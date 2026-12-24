use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};

use crate::charts::ChartEntry;
use crate::engine::Engine;
use crate::error::{Result, RumpError};
use crate::model::{
    EQUALIZER_BAND_COUNT, HistoryEntry, PlaybackStatus, PlayerSnapshot, QueueSnapshot, RepeatMode,
    SearchResponse, Track, TrackSource,
};
use crate::providers::yandex::auth::{TOKEN_ENV_VARS, TokenSource};
use crate::util::encode_path_segment;

/// Typed dispatch payload. Big values (queue, history, search results) are serialized
/// directly from their structured form instead of materializing an intermediate JSON tree.
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum DispatchReply {
    Value(Value),
    State(PlayerSnapshot),
    Queue(QueueSnapshot),
    History(Vec<HistoryEntry>),
    Search(SearchResponse),
    Tracks(Vec<Track>),
    PlayWithQueue {
        count: usize,
        state: PlayerSnapshot,
        queue: QueueSnapshot,
    },
    TracksWithQueue {
        state: PlayerSnapshot,
        queue: QueueSnapshot,
    },
    AppendWithQueue {
        added: usize,
        state: PlayerSnapshot,
        queue: QueueSnapshot,
    },
}

impl DispatchReply {
    pub fn into_value(self) -> Result<Value> {
        serde_json::to_value(self).map_err(RumpError::from)
    }
}

/// Execute one IPC/CLI action against the engine and return its payload.
pub async fn dispatch(engine: &Engine, action: &str, params: &Value) -> Result<DispatchReply> {
    let params = Params::new(params);
    match action {
        "ping" => Ok(Reply::Value(
            json!({ "pong": true, "version": env!("CARGO_PKG_VERSION") }),
        )),
        "state" | "status" => Ok(Reply::State(engine.snapshot())),
        "queue" => Ok(Reply::Queue(engine.queue_snapshot())),
        "viz" => to_json(&engine.viz_snapshot()),
        "history" => Ok(Reply::History(engine.history_entries())),
        "clear_history" => {
            engine.clear_history().await?;
            Ok(Reply::Value(json!({ "history": [] })))
        }

        "play" => {
            if let Some(paths) = params.optional_paths()? {
                let tracks = engine.play_paths(&paths, true).await?;
                Ok(Reply::PlayWithQueue {
                    count: tracks.len(),
                    state: engine.snapshot(),
                    queue: engine.queue_snapshot(),
                })
            } else {
                engine.play().await?;
                Ok(Reply::State(engine.snapshot()))
            }
        }
        "play_paths" => {
            let paths = params.required_paths()?;
            let play = params.bool("play", true);
            let tracks = engine.play_paths(&paths, play).await?;
            Ok(Reply::PlayWithQueue {
                count: tracks.len(),
                state: engine.snapshot(),
                queue: engine.queue_snapshot(),
            })
        }
        "pause" => {
            engine.pause().await?;
            Ok(Reply::State(engine.snapshot()))
        }
        "toggle" | "playpause" | "play_pause" => {
            engine.toggle().await?;
            Ok(Reply::State(engine.snapshot()))
        }
        "stop" => {
            engine.stop().await?;
            Ok(Reply::State(engine.snapshot()))
        }
        "next" => {
            engine.next().await?;
            Ok(Reply::State(engine.snapshot()))
        }
        "prev" | "previous" => {
            engine.previous().await?;
            Ok(Reply::State(engine.snapshot()))
        }
        "seek" => {
            let ms = params
                .u64("ms")
                .or_else(|| params.u64("position_ms"))
                .or_else(|| params.u64("position"))
                .ok_or_else(|| RumpError::Invalid("missing numeric parameter 'ms'".into()))?;
            engine.seek(ms).await?;
            Ok(Reply::State(engine.snapshot()))
        }
        "volume" => {
            let value = params
                .get("value")
                .or_else(|| params.get("volume"))
                .ok_or_else(|| RumpError::Invalid("missing parameter 'value'".into()))?;
            let volume = match value {
                Value::Number(number) => number.as_f64().unwrap_or(0.0).round() as i64,
                Value::String(text) => text
                    .trim()
                    .parse::<f64>()
                    .map_err(|_| RumpError::Invalid("volume must be numeric".into()))?
                    .round() as i64,
                _ => return Err(RumpError::Invalid("volume must be numeric".into())),
            };
            let volume = volume.clamp(0, 100) as u8;
            engine.set_volume(volume)?;
            Ok(Reply::State(engine.snapshot()))
        }
        "repeat" => {
            let mode = params
                .str("mode")
                .or_else(|| params.str("value"))
                .ok_or_else(|| RumpError::Invalid("missing parameter 'mode'".into()))?;
            let mode = if mode == "toggle" {
                engine.snapshot().repeat.cycle()
            } else {
                RepeatMode::parse(mode)
                    .ok_or_else(|| RumpError::Invalid(format!("unknown repeat mode '{mode}'")))?
            };
            engine.set_repeat(mode)?;
            Ok(Reply::State(engine.snapshot()))
        }
        "shuffle" => {
            let enabled = match params
                .get("enabled")
                .or_else(|| params.get("value"))
                .or_else(|| params.get("shuffle"))
                .or_else(|| params.get("mode"))
            {
                None => !engine.snapshot().shuffle,
                Some(Value::Bool(enabled)) => *enabled,
                Some(Value::String(text)) => match text.trim().to_ascii_lowercase().as_str() {
                    "toggle" => !engine.snapshot().shuffle,
                    "on" | "true" | "1" | "yes" => true,
                    "off" | "false" | "0" | "no" => false,
                    _ => {
                        return Err(RumpError::Invalid(format!(
                            "unknown shuffle state '{text}'"
                        )));
                    }
                },
                Some(_) => {
                    return Err(RumpError::Invalid(
                        "shuffle value must be a boolean or 'toggle'".into(),
                    ));
                }
            };
            engine.set_shuffle(enabled)?;
            Ok(Reply::State(engine.snapshot()))
        }
        "remember_last_played" => {
            let enabled = params
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or_else(|| RumpError::Invalid("missing boolean parameter 'enabled'".into()))?;
            engine.set_remember_last_played(enabled)?;
            Ok(Reply::State(engine.snapshot()))
        }
        "mcp" | "mcp_enabled" | "mcp_status" | "set_mcp_enabled" => {
            let enabled = match params.get("enabled").or_else(|| params.get("value")) {
                Some(Value::Bool(enabled)) => Some(*enabled),
                Some(Value::String(text)) => match text.trim().to_ascii_lowercase().as_str() {
                    "on" | "true" | "1" | "yes" => Some(true),
                    "off" | "false" | "0" | "no" => Some(false),
                    _ => {
                        return Err(RumpError::Invalid(format!("unknown MCP state '{text}'")));
                    }
                },
                Some(_) => {
                    return Err(RumpError::Invalid(
                        "MCP 'enabled' value must be a boolean".into(),
                    ));
                }
                None => None,
            };
            if let Some(enabled) = enabled {
                engine.set_mcp_enabled(enabled)?;
            }
            Ok(Reply::Value(json!({ "enabled": engine.mcp_enabled() })))
        }
        "equalizer" | "eq" => {
            let mut next = engine.equalizer();
            let mut changed = false;
            if let Some(enabled) = params.get("enabled").and_then(Value::as_bool) {
                next.enabled = enabled;
                changed = true;
            }
            if let Some(preamp) = params.f32("preamp_db").or_else(|| params.f32("preamp")) {
                next.preamp_db = preamp;
                changed = true;
            }
            if let Some(value) = params.get("bands") {
                let bands = value
                    .as_array()
                    .ok_or_else(|| RumpError::Invalid("equalizer bands must be an array".into()))?;
                if bands.len() != EQUALIZER_BAND_COUNT {
                    return Err(RumpError::Invalid(format!(
                        "equalizer expects {EQUALIZER_BAND_COUNT} band gains"
                    )));
                }
                next.bands = bands
                    .iter()
                    .map(|value| {
                        value.as_f64().map(|v| v as f32).ok_or_else(|| {
                            RumpError::Invalid("equalizer gains must be numeric".into())
                        })
                    })
                    .collect::<Result<Vec<_>>>()?;
                changed = true;
            }
            if changed {
                engine.set_equalizer(next)?;
            }
            to_json(&engine.equalizer())
        }
        "play_tracks" => {
            let tracks: Vec<Track> = params
                .get("tracks")
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .map_err(|e| RumpError::Invalid(format!("invalid tracks: {e}")))?
                .unwrap_or_default();
            let start = params.u64("start").map(|v| v as usize);
            let source = params.str("source").map(String::from);
            let title = params
                .str("title")
                .or_else(|| params.str("name"))
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .map(str::to_string);
            apply_play_tracks(
                engine,
                tracks,
                start,
                source,
                title,
                params.bool("replace_queue", true),
            )
            .await
        }
        "queue_play" => {
            let index = params.required_index("index")?;
            engine.queue_play(index).await?;
            Ok(Reply::TracksWithQueue {
                state: engine.snapshot(),
                queue: engine.queue_snapshot(),
            })
        }
        "queue_remove" => {
            let index = params.required_index("index")?;
            engine.queue_remove(index).await?;
            Ok(Reply::TracksWithQueue {
                state: engine.snapshot(),
                queue: engine.queue_snapshot(),
            })
        }
        "queue_append" | "append_tracks" => {
            let tracks: Vec<Track> = params
                .get("tracks")
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .map_err(|e| RumpError::Invalid(format!("invalid tracks: {e}")))?
                .unwrap_or_default();
            apply_queue_append(engine, tracks).await
        }

        "search" => {
            let query = params
                .str("query")
                .or_else(|| params.str("q"))
                .or_else(|| params.str("text"))
                .unwrap_or("");
            let limit = params.u64("limit").map(|v| v as usize);
            let response: SearchResponse = engine.search(query, limit).await?;
            Ok(Reply::Search(response))
        }
        "play_query" | "play_search_query" => {
            let query = params
                .str("query")
                .or_else(|| params.str("q"))
                .or_else(|| params.str("text"))
                .map(str::trim)
                .filter(|query| !query.is_empty())
                .ok_or_else(|| RumpError::Invalid("missing parameter 'query'".into()))?;
            let limit = params
                .u64("limit")
                .map(|value| value as usize)
                .unwrap_or(10);
            let tracks = engine.play_query(query, limit).await?;
            Ok(Reply::Value(json!({
                "query": query,
                "tracks": tracks,
                "state": engine.snapshot(),
                "queue": engine.queue_snapshot(),
            })))
        }
        "liked" | "myloved" | "my_loved" => {
            if params.bool("autoplay", true) {
                engine.liked().await?;
            } else {
                engine.load_liked().await?;
            }
            Ok(Reply::State(engine.snapshot()))
        }
        "disliked" | "dislike_list" => {
            if params.bool("autoplay", true) {
                engine.disliked().await?;
            } else {
                engine.load_disliked().await?;
            }
            Ok(Reply::State(engine.snapshot()))
        }
        "mywave" | "my_wave" | "setMywave" => {
            if params.bool("autoplay", true) {
                engine.mywave().await?;
            } else {
                engine.load_mywave().await?;
            }
            Ok(Reply::State(engine.snapshot()))
        }
        "wave" | "wave_by_track" | "wave_by_song" => {
            let track_id = params
                .id_str("track_id")
                .or_else(|| params.id_str("id"))
                .ok_or_else(|| RumpError::Invalid("missing parameter 'track_id'".into()))?;
            if params.bool("autoplay", true) {
                engine.wave_by_track(&track_id).await?;
            } else {
                engine.load_wave_by_track(&track_id).await?;
            }
            Ok(Reply::State(engine.snapshot()))
        }
        "wave_seeds" | "wave_by_seeds" | "preset_wave" => {
            let seeds = params.seeds()?;
            if params.bool("autoplay", true) {
                engine.wave_by_seeds(&seeds).await?;
            } else {
                engine.load_wave_by_seeds(&seeds).await?;
            }
            Ok(Reply::State(engine.snapshot()))
        }
        "waves" | "wheel_waves" | "yandex_waves" => to_json(&engine.wheel_waves().await?),
        "radio" | "setRotor" | "station" => {
            let station_id = params
                .id_str("id")
                .or_else(|| params.id_str("station_id"))
                .or_else(|| params.id_str("station"))
                .ok_or_else(|| RumpError::Invalid("missing parameter 'id'".into()))?;
            engine.radio(&station_id).await?;
            Ok(Reply::State(engine.snapshot()))
        }
        "artist" | "setArtist" => {
            let artist_id = params
                .id_str("id")
                .or_else(|| params.id_str("artist_id"))
                .ok_or_else(|| RumpError::Invalid("missing parameter 'id'".into()))?;
            if params.bool("replace_queue", true) {
                engine.artist(&artist_id).await?;
            } else {
                engine.artist_transient(&artist_id).await?;
            }
            Ok(Reply::State(engine.snapshot()))
        }
        "album" | "setAlbum" => {
            let album_id = params
                .id_str("id")
                .or_else(|| params.id_str("album_id"))
                .ok_or_else(|| RumpError::Invalid("missing parameter 'id'".into()))?;
            if params.bool("replace_queue", true) {
                engine.album(&album_id).await?;
            } else {
                engine.album_transient(&album_id).await?;
            }
            Ok(Reply::State(engine.snapshot()))
        }
        "artist_albums" | "artistAlbums" => {
            let artist_id = params
                .id_str("id")
                .or_else(|| params.id_str("artist_id"))
                .ok_or_else(|| RumpError::Invalid("missing parameter 'id'".into()))?;
            to_json(&engine.artist_albums(&artist_id).await?)
        }
        "album_tracks" | "albumTracks" => {
            let album_id = params
                .id_str("id")
                .or_else(|| params.id_str("album_id"))
                .ok_or_else(|| RumpError::Invalid("missing parameter 'id'".into()))?;
            Ok(Reply::Tracks(engine.album_tracks(&album_id).await?))
        }
        "playlist" | "setPlaylist" => {
            let uid = params
                .id_str("uid")
                .or_else(|| params.id_str("user_id"))
                .ok_or_else(|| RumpError::Invalid("missing parameter 'uid'".into()))?;
            let kind = params
                .id_str("kind")
                .ok_or_else(|| RumpError::Invalid("missing parameter 'kind'".into()))?;
            if params.bool("autoplay", true) {
                engine.playlist(&uid, &kind).await?;
            } else {
                engine.load_playlist(&uid, &kind).await?;
            }
            Ok(Reply::State(engine.snapshot()))
        }
        "playlists" | "user_playlists" => to_json(&engine.user_playlists().await?),
        "chart" | "setChart" => {
            let chart_type = params
                .str("chart_type")
                .or_else(|| params.str("type"))
                .or_else(|| params.str("chart"))
                .map(str::trim)
                .filter(|chart_type| !chart_type.is_empty())
                .ok_or_else(|| RumpError::Invalid("missing parameter 'chart_type'".into()))?;
            if params.bool("autoplay", true) {
                engine.chart(chart_type).await?;
            } else {
                engine.load_chart(chart_type).await?;
            }
            Ok(Reply::State(engine.snapshot()))
        }
        "chart_sources" | "list_chart_sources" => to_json(&crate::charts::sources()),
        "chart_fetch" | "get_chart" => {
            let source = params
                .str("source")
                .map(str::trim)
                .filter(|source| !source.is_empty())
                .ok_or_else(|| RumpError::Invalid("missing parameter 'source'".into()))?;
            let region = params.str("region").or_else(|| params.str("country"));
            let limit = params.u64("limit").map(|value| value as usize);
            let chart = engine.fetch_chart(source, region, limit).await?;
            to_json(&chart)
        }
        "chart_import" | "import_chart" => {
            let source = params
                .str("source")
                .map(str::trim)
                .filter(|source| !source.is_empty())
                .ok_or_else(|| RumpError::Invalid("missing parameter 'source'".into()))?;
            let region = params.str("region").or_else(|| params.str("country"));
            let limit = params.u64("limit").map(|value| value as usize);
            let mode = params.str("mode").unwrap_or("append");
            let chart = engine.fetch_chart(source, region, limit).await?;
            let outcome = engine
                .import_song_list(
                    &chart.entries,
                    mode,
                    Some("chart".into()),
                    Some(chart.name.clone()),
                )
                .await?;
            Ok(Reply::Value(json!({
                "source": chart.source,
                "region": chart.region,
                "name": chart.name,
                "matched": outcome.matched,
                "unresolved": outcome.unresolved,
                "added": outcome.added,
                "state": engine.snapshot(),
                "queue": engine.queue_snapshot(),
            })))
        }
        "queue_song_list" | "queue_songs" | "import_song_list" => {
            let entries = parse_song_entries(&params)?;
            let title = params
                .str("name")
                .or_else(|| params.str("title"))
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .map(str::to_string);
            let mode = params.str("mode").unwrap_or("append");
            let outcome = engine
                .import_song_list(&entries, mode, Some("song-list".into()), title)
                .await?;
            Ok(Reply::Value(json!({
                "matched": outcome.matched,
                "unresolved": outcome.unresolved,
                "added": outcome.added,
                "state": engine.snapshot(),
                "queue": engine.queue_snapshot(),
            })))
        }
        "playlist_add_track" | "add_to_playlist" => {
            let uid = params
                .id_str("uid")
                .ok_or_else(|| RumpError::Invalid("missing parameter 'uid'".into()))?;
            let kind = params
                .id_str("kind")
                .ok_or_else(|| RumpError::Invalid("missing parameter 'kind'".into()))?;
            let tracks = params.tracks()?;
            engine.add_tracks_to_playlist(&uid, &kind, &tracks).await?;
            Ok(Reply::Value(json!({ "added": true })))
        }
        "playlist_create" | "create_playlist" => {
            let title = params
                .str("title")
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .ok_or_else(|| RumpError::Invalid("missing parameter 'title'".into()))?;
            let tracks = params.tracks()?;
            let playlist = engine.create_playlist_with_tracks(title, &tracks).await?;
            to_json(&playlist)
        }
        "playlist_delete" | "delete_playlist" | "playlist_remove" => {
            let uid = params
                .id_str("uid")
                .ok_or_else(|| RumpError::Invalid("missing parameter 'uid'".into()))?;
            let kind = params
                .id_str("kind")
                .ok_or_else(|| RumpError::Invalid("missing parameter 'kind'".into()))?;
            engine.delete_playlist(&uid, &kind).await?;
            Ok(Reply::Value(json!({ "deleted": true })))
        }
        "artists" | "user_artists" => to_json(&engine.user_artists().await?),
        "albums" | "user_albums" => to_json(&engine.user_albums().await?),
        "stations" => to_json(&engine.stations().await?),

        "like" | "setLike" => {
            engine.like_current().await?;
            Ok(Reply::State(engine.snapshot()))
        }
        "dislike" | "setDislike" => {
            engine.dislike_current().await?;
            Ok(Reply::State(engine.snapshot()))
        }
        "like_artist" | "artist_like" | "setArtistLike" => {
            let artist_id = params
                .id_str("id")
                .or_else(|| params.id_str("artist_id"))
                .ok_or_else(|| RumpError::Invalid("missing parameter 'id'".into()))?;
            engine.like_artist(&artist_id).await?;
            Ok(Reply::State(engine.snapshot()))
        }
        "dislike_artist" | "artist_dislike" | "setArtistDislike" => {
            let artist_id = params
                .id_str("id")
                .or_else(|| params.id_str("artist_id"))
                .ok_or_else(|| RumpError::Invalid("missing parameter 'id'".into()))?;
            engine.dislike_artist(&artist_id).await?;
            Ok(Reply::State(engine.snapshot()))
        }
        "undislike" | "dislike_remove" | "remove_disliked" => {
            let tracks = params.tracks()?;
            let removed = engine.remove_disliked(&tracks).await?;
            Ok(Reply::Value(json!({ "removed": removed })))
        }
        "lyrics" | "lyric" => {
            let lyrics = engine.lyrics_current().await?;
            Ok(Reply::Value(json!({ "lyrics": lyrics })))
        }

        "auth_set" => {
            let token = params
                .str("token")
                .ok_or_else(|| RumpError::Invalid("missing parameter 'token'".into()))?;
            let source = engine.set_token(token).await?;
            Ok(Reply::Value(auth_status_json(engine, Some(source))?))
        }
        "auth_clear" => {
            let removed = engine.clear_token().await?;
            let source = engine.token_source()?;
            let mut value = auth_status_json(engine, Some(source))?;
            if let Value::Object(map) = &mut value {
                map.insert("removed".into(), Value::Bool(removed));
            }
            Ok(Reply::Value(value))
        }
        "auth_status" => Ok(Reply::Value(auth_status_json(engine, None)?)),
        "auth_login_start" | "auth_login" => {
            engine.start_browser_login().await?;
            Ok(Reply::Value(auth_login_status_json(engine)?))
        }
        "auth_login_status" => Ok(Reply::Value(auth_login_status_json(engine)?)),
        "auth_login_cancel" => {
            let cancelled = engine.cancel_browser_login();
            let mut value = auth_login_status_json(engine)?;
            if let Value::Object(map) = &mut value {
                map.insert("cancelled".into(), Value::Bool(cancelled));
            }
            Ok(Reply::Value(value))
        }

        other => Err(RumpError::Invalid(format!("unknown action '{other}'"))),
    }
}

type Reply = DispatchReply;

async fn apply_play_tracks(
    engine: &Engine,
    tracks: Vec<Track>,
    start: Option<usize>,
    source: Option<String>,
    title: Option<String>,
    replace_queue: bool,
) -> Result<DispatchReply> {
    if replace_queue {
        engine
            .play_tracks_with_title(tracks, start, source, title)
            .await?;
    } else {
        engine.play_tracks_transient(tracks, start, source).await?;
    }
    Ok(Reply::TracksWithQueue {
        state: engine.snapshot(),
        queue: engine.queue_snapshot(),
    })
}

async fn apply_queue_append(engine: &Engine, tracks: Vec<Track>) -> Result<DispatchReply> {
    let added = engine.queue_append(tracks).await?;
    Ok(Reply::AppendWithQueue {
        added,
        state: engine.snapshot(),
        queue: engine.queue_snapshot(),
    })
}

fn parse_song_entries(params: &Params) -> Result<Vec<ChartEntry>> {
    let value = params
        .get("songs")
        .or_else(|| params.get("entries"))
        .or_else(|| params.get("tracks"))
        .ok_or_else(|| RumpError::Invalid("missing parameter 'songs'".into()))?;
    let items = value
        .as_array()
        .ok_or_else(|| RumpError::Invalid("parameter 'songs' must be an array".into()))?;
    let mut entries = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let entry = match item {
            Value::Object(map) => {
                let title = map
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|title| !title.is_empty())
                    .ok_or_else(|| {
                        RumpError::Invalid(format!("song #{} is missing 'title'", index + 1))
                    })?;
                let artist = map
                    .get("artist")
                    .or_else(|| map.get("artistName"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                ChartEntry {
                    rank: index + 1,
                    title: title.to_string(),
                    artist: artist.to_string(),
                }
            }
            Value::String(text) => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    return Err(RumpError::Invalid(format!("song #{} is empty", index + 1)));
                }
                let (artist, title) = match trimmed.split_once(" - ") {
                    Some((artist, title))
                        if !artist.trim().is_empty() && !title.trim().is_empty() =>
                    {
                        (artist.trim(), title.trim())
                    }
                    _ => ("", trimmed),
                };
                ChartEntry {
                    rank: index + 1,
                    title: title.to_string(),
                    artist: artist.to_string(),
                }
            }
            _ => {
                return Err(RumpError::Invalid(format!(
                    "song #{} must be an object with title/artist or a string",
                    index + 1
                )));
            }
        };
        entries.push(entry);
    }
    if entries.is_empty() {
        return Err(RumpError::Invalid("parameter 'songs' is empty".into()));
    }
    Ok(entries)
}

/// IPC entry point that parses large track arrays directly from the raw request JSON,
/// avoiding the heavy intermediate `serde_json::Value` tree.
pub async fn dispatch_raw(
    engine: &Engine,
    action: &str,
    params: Option<&RawValue>,
) -> Result<DispatchReply> {
    match action {
        "play_tracks" => {
            let raw: PlayTracksParams = parse_raw_params(params)?;
            apply_play_tracks(
                engine,
                raw.tracks,
                raw.start.as_ref().and_then(NumOrStr::as_usize),
                raw.source,
                raw.title
                    .map(|title| title.trim().to_string())
                    .filter(|title| !title.is_empty()),
                raw.replace_queue.unwrap_or(true),
            )
            .await
        }
        "queue_append" | "append_tracks" => {
            let raw: QueueAppendParams = parse_raw_params(params)?;
            apply_queue_append(engine, raw.tracks).await
        }
        _ => {
            let params: Value = match params {
                Some(raw) => serde_json::from_str(raw.get()).map_err(|err| {
                    RumpError::Invalid(format!("invalid request parameters: {err}"))
                })?,
                None => Value::Null,
            };
            dispatch(engine, action, &params).await
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum NumOrStr {
    U64(u64),
    I64(i64),
    F64(f64),
    Str(String),
}

impl NumOrStr {
    fn as_usize(&self) -> Option<usize> {
        match self {
            Self::U64(v) => Some(*v as usize),
            Self::I64(v) => (*v >= 0).then_some(*v as usize),
            Self::F64(v) => Some(v.max(0.0).round() as usize),
            Self::Str(text) => text.trim().parse::<usize>().ok(),
        }
    }
}

#[derive(Deserialize)]
struct PlayTracksParams {
    #[serde(default)]
    tracks: Vec<Track>,
    #[serde(default)]
    start: Option<NumOrStr>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default, alias = "name")]
    title: Option<String>,
    #[serde(default)]
    replace_queue: Option<bool>,
}

#[derive(Deserialize)]
struct QueueAppendParams {
    #[serde(default)]
    tracks: Vec<Track>,
}

fn parse_raw_params<T: for<'de> Deserialize<'de>>(params: Option<&RawValue>) -> Result<T> {
    let text = params.map(RawValue::get).unwrap_or("null");
    let text = if text.trim() == "null" { "{}" } else { text };
    serde_json::from_str(text)
        .map_err(|err| RumpError::Invalid(format!("invalid parameters: {err}")))
}

/// Build the HTTP API view of the current snapshot (yaamp-compatible fields added).
pub fn snapshot_json(snapshot: &PlayerSnapshot) -> Value {
    let track = snapshot.track.as_ref();
    let track_id = track.and_then(|t| match &t.source {
        TrackSource::Yandex { track_id } => Some(track_id.as_str()),
        _ => None,
    });
    json!({
        "status": match snapshot.status {
            PlaybackStatus::Stopped => "stopped",
            PlaybackStatus::Loading => "loading",
            PlaybackStatus::Playing => "playing",
            PlaybackStatus::Paused => "paused",
        },
        "playing": snapshot.status == PlaybackStatus::Playing,
        "paused": snapshot.status == PlaybackStatus::Paused,
        "track": snapshot.track,
        "trackId": track_id,
        "positionMs": snapshot.position_ms,
        "position": snapshot.position_ms / 1000,
        "durationMs": snapshot.duration_ms,
        "volume": snapshot.volume,
        "queueIndex": snapshot.queue_index,
        "queueLen": snapshot.queue_len,
        "repeat": snapshot.repeat.as_str(),
        "shuffle": snapshot.shuffle,
        "source": snapshot.source,
        "error": snapshot.error,
        "audioBackend": snapshot.audio_backend,
        "yandexConfigured": snapshot.yandex_configured,
        "yandexLoginPending": snapshot.yandex_login_pending,
        "httpPort": snapshot.http_port,
        "mcpEnabled": snapshot.mcp_enabled,
        "equalizer": snapshot.equalizer,
    })
}

fn auth_status_json(engine: &Engine, source: Option<TokenSource>) -> Result<Value> {
    let source = match source {
        Some(source) => source,
        None => engine.token_source()?,
    };
    let (source_label, configured) = match &source {
        TokenSource::Env(name) => (format!("env:{name}"), true),
        TokenSource::File(path) => (format!("file:{}", path.display()), true),
        TokenSource::Missing => ("none".to_string(), false),
    };
    Ok(json!({
        "configured": configured,
        "source": source_label,
        "tokenPath": engine.token_store().path(),
        "envVars": TOKEN_ENV_VARS,
    }))
}

fn auth_login_status_json(engine: &Engine) -> Result<Value> {
    let (pending, error) = engine.browser_login_status();
    let mut value = auth_status_json(engine, None)?;
    if let Value::Object(map) = &mut value {
        map.insert("pending".into(), Value::Bool(pending));
        map.insert(
            "error".into(),
            error.map(Value::String).unwrap_or(Value::Null),
        );
    }
    Ok(value)
}

fn to_json<T: serde::Serialize>(value: &T) -> Result<DispatchReply> {
    serde_json::to_value(value)
        .map(DispatchReply::Value)
        .map_err(RumpError::from)
}

struct Params<'a>(Option<&'a Map<String, Value>>);

impl<'a> Params<'a> {
    fn new(value: &'a Value) -> Self {
        Self(value.as_object())
    }

    fn get(&self, key: &str) -> Option<&'a Value> {
        self.0.and_then(|map| map.get(key)).filter(|v| !v.is_null())
    }

    fn str(&self, key: &str) -> Option<&'a str> {
        self.get(key).and_then(Value::as_str)
    }

    fn u64(&self, key: &str) -> Option<u64> {
        self.get(key).and_then(|value| match value {
            Value::Number(number) => number
                .as_u64()
                .or_else(|| number.as_f64().map(|f| f.max(0.0).round() as u64)),
            Value::String(text) => text.trim().parse::<u64>().ok(),
            _ => None,
        })
    }

    fn bool(&self, key: &str, default: bool) -> bool {
        self.get(key).and_then(Value::as_bool).unwrap_or(default)
    }

    fn f32(&self, key: &str) -> Option<f32> {
        self.get(key).and_then(|value| match value {
            Value::Number(number) => number.as_f64().map(|v| v as f32),
            Value::String(text) => text.trim().parse::<f32>().ok(),
            _ => None,
        })
    }

    fn track(&self, key: &str) -> Result<Track> {
        let value = self
            .get(key)
            .ok_or_else(|| RumpError::Invalid(format!("missing parameter '{key}'")))?;
        serde_json::from_value(value.clone())
            .map_err(|err| RumpError::Invalid(format!("invalid parameter '{key}': {err}")))
    }

    fn tracks(&self) -> Result<Vec<Track>> {
        if let Some(value) = self.get("tracks") {
            let tracks: Vec<Track> = serde_json::from_value(value.clone())
                .map_err(|err| RumpError::Invalid(format!("invalid parameter 'tracks': {err}")))?;
            if tracks.is_empty() {
                return Err(RumpError::Invalid("parameter 'tracks' is empty".into()));
            }
            return Ok(tracks);
        }
        Ok(vec![self.track("track")?])
    }

    /// Accepts string ids and numeric ids (Yandex often returns numbers).
    fn id_str(&self, key: &str) -> Option<String> {
        self.get(key).and_then(|value| match value {
            Value::String(text) => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        })
    }

    fn required_index(&self, key: &str) -> Result<usize> {
        self.u64(key)
            .map(|v| v as usize)
            .ok_or_else(|| RumpError::Invalid(format!("missing numeric parameter '{key}'")))
    }

    fn seeds(&self) -> Result<Vec<String>> {
        let value = self
            .get("seeds")
            .ok_or_else(|| RumpError::Invalid("missing parameter 'seeds'".into()))?;
        let items = value
            .as_array()
            .ok_or_else(|| RumpError::Invalid("seeds must be an array".into()))?;
        let seeds: Vec<String> = items
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|seed| !seed.is_empty())
            .map(String::from)
            .collect();
        if seeds.is_empty() {
            return Err(RumpError::Invalid(
                "parameter 'seeds' must contain at least one seed".into(),
            ));
        }
        Ok(seeds)
    }

    fn optional_paths(&self) -> Result<Option<Vec<PathBuf>>> {
        match self.get("paths") {
            Some(value) => self.paths_value(value).map(Some),
            None => {
                if let Some(path) = self.str("path") {
                    Ok(Some(vec![PathBuf::from(path)]))
                } else {
                    Ok(None)
                }
            }
        }
    }

    fn required_paths(&self) -> Result<Vec<PathBuf>> {
        match self.get("paths") {
            Some(value) => self.paths_value(value),
            None => self
                .str("path")
                .map(|p| vec![PathBuf::from(p)])
                .ok_or_else(|| RumpError::Invalid("missing parameter 'paths'".into())),
        }
    }

    fn paths_value(&self, value: &Value) -> Result<Vec<PathBuf>> {
        let items: Vec<String> = match value {
            Value::Array(items) => items
                .iter()
                .map(|item| {
                    item.as_str()
                        .map(String::from)
                        .ok_or_else(|| RumpError::Invalid("paths must be strings".into()))
                })
                .collect::<Result<_>>()?,
            Value::String(text) => vec![text.clone()],
            _ => return Err(RumpError::Invalid("paths must be an array".into())),
        };
        Ok(items.into_iter().map(PathBuf::from).collect())
    }
}

/// Encodes an arbitrary text as a path/query-safe string (used by HTTP handlers).
pub fn url_encode(text: &str) -> String {
    encode_path_segment(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn params_accept_numbers_and_strings() {
        let params = json!({"id": 123, "ms": "1500", "paths": ["/a.mp3"], "value": 0.5});
        let params = Params::new(&params);
        assert_eq!(params.id_str("id").as_deref(), Some("123"));
        assert_eq!(params.u64("ms"), Some(1500));
        assert_eq!(
            params.required_paths().expect("paths"),
            vec![PathBuf::from("/a.mp3")]
        );
    }

    #[test]
    fn autoplay_param_defaults_to_true() {
        let empty = json!({});
        assert!(Params::new(&empty).bool("autoplay", true));
        let disabled = json!({"autoplay": false});
        assert!(!Params::new(&disabled).bool("autoplay", true));
    }

    #[test]
    fn seeds_param_trims_and_rejects_empty_values() {
        let params = json!({"seeds": [" diversity:discover ", "", "activity:road-trip"]});
        assert_eq!(
            Params::new(&params).seeds().expect("seeds"),
            vec!["diversity:discover", "activity:road-trip"]
        );
        assert!(Params::new(&json!({"seeds": ["  "]})).seeds().is_err());
        assert!(Params::new(&json!({})).seeds().is_err());
        assert!(
            Params::new(&json!({"seeds": "diversity:discover"}))
                .seeds()
                .is_err()
        );
    }
}
