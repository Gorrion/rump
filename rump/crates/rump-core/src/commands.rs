use std::path::PathBuf;

use serde_json::{Map, Value, json};

use crate::engine::Engine;
use crate::error::{Result, RumpError};
use crate::model::{
    EQUALIZER_BAND_COUNT, PlaybackStatus, PlayerSnapshot, RepeatMode, SearchResponse, Track,
    TrackSource,
};
use crate::providers::yandex::auth::{TOKEN_ENV_VARS, TokenSource};
use crate::util::encode_path_segment;

/// Execute one IPC/CLI action against the engine and return its JSON payload.
pub async fn dispatch(engine: &Engine, action: &str, params: &Value) -> Result<Value> {
    let params = Params::new(params);
    match action {
        "ping" => Ok(json!({ "pong": true, "version": env!("CARGO_PKG_VERSION") })),
        "state" | "status" => to_json(&engine.snapshot()),
        "queue" => to_json(&engine.queue_snapshot()),
        "viz" => to_json(&engine.viz_snapshot()),
        "history" => to_json(&engine.history_entries()),
        "clear_history" => {
            engine.clear_history().await?;
            Ok(json!({ "history": [] }))
        }

        "play" => {
            if let Some(paths) = params.optional_paths()? {
                let tracks = engine.play_paths(&paths, true).await?;
                Ok(json!({
                    "count": tracks.len(),
                    "state": engine.snapshot(),
                    "queue": engine.queue_snapshot(),
                }))
            } else {
                engine.play().await?;
                to_json(&engine.snapshot())
            }
        }
        "play_paths" => {
            let paths = params.required_paths()?;
            let play = params.bool("play", true);
            let tracks = engine.play_paths(&paths, play).await?;
            Ok(json!({
                "count": tracks.len(),
                "state": engine.snapshot(),
                "queue": engine.queue_snapshot(),
            }))
        }
        "pause" => {
            engine.pause().await?;
            to_json(&engine.snapshot())
        }
        "toggle" | "playpause" | "play_pause" => {
            engine.toggle().await?;
            to_json(&engine.snapshot())
        }
        "stop" => {
            engine.stop().await?;
            to_json(&engine.snapshot())
        }
        "next" => {
            engine.next().await?;
            to_json(&engine.snapshot())
        }
        "prev" | "previous" => {
            engine.previous().await?;
            to_json(&engine.snapshot())
        }
        "seek" => {
            let ms = params
                .u64("ms")
                .or_else(|| params.u64("position_ms"))
                .or_else(|| params.u64("position"))
                .ok_or_else(|| RumpError::Invalid("missing numeric parameter 'ms'".into()))?;
            engine.seek(ms).await?;
            to_json(&engine.snapshot())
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
            to_json(&engine.snapshot())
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
            to_json(&engine.snapshot())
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
                        value
                            .as_f64()
                            .map(|v| v as f32)
                            .ok_or_else(|| RumpError::Invalid("equalizer gains must be numeric".into()))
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
            engine.play_tracks(tracks, start, source).await?;
            Ok(json!({
                "state": engine.snapshot(),
                "queue": engine.queue_snapshot(),
            }))
        }
        "queue_play" => {
            let index = params.required_index("index")?;
            engine.queue_play(index).await?;
            Ok(json!({
                "state": engine.snapshot(),
                "queue": engine.queue_snapshot(),
            }))
        }
        "queue_remove" => {
            let index = params.required_index("index")?;
            engine.queue_remove(index).await?;
            Ok(json!({
                "state": engine.snapshot(),
                "queue": engine.queue_snapshot(),
            }))
        }
        "queue_append" | "append_tracks" => {
            let tracks: Vec<Track> = params
                .get("tracks")
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .map_err(|e| RumpError::Invalid(format!("invalid tracks: {e}")))?
                .unwrap_or_default();
            let added = engine.queue_append(tracks).await?;
            Ok(json!({
                "added": added,
                "state": engine.snapshot(),
                "queue": engine.queue_snapshot(),
            }))
        }

        "search" => {
            let query = params
                .str("query")
                .or_else(|| params.str("q"))
                .or_else(|| params.str("text"))
                .unwrap_or("");
            let limit = params.u64("limit").map(|v| v as usize);
            let response: SearchResponse = engine.search(query, limit).await?;
            to_json(&response)
        }
        "liked" | "myloved" | "my_loved" => {
            if params.bool("autoplay", true) {
                engine.liked().await?;
            } else {
                engine.load_liked().await?;
            }
            to_json(&engine.snapshot())
        }
        "mywave" | "my_wave" | "setMywave" => {
            if params.bool("autoplay", true) {
                engine.mywave().await?;
            } else {
                engine.load_mywave().await?;
            }
            to_json(&engine.snapshot())
        }
        "radio" | "setRotor" | "station" => {
            let station_id = params
                .id_str("id")
                .or_else(|| params.id_str("station_id"))
                .or_else(|| params.id_str("station"))
                .ok_or_else(|| RumpError::Invalid("missing parameter 'id'".into()))?;
            engine.radio(&station_id).await?;
            to_json(&engine.snapshot())
        }
        "artist" | "setArtist" => {
            let artist_id = params
                .id_str("id")
                .or_else(|| params.id_str("artist_id"))
                .ok_or_else(|| RumpError::Invalid("missing parameter 'id'".into()))?;
            engine.artist(&artist_id).await?;
            to_json(&engine.snapshot())
        }
        "album" | "setAlbum" => {
            let album_id = params
                .id_str("id")
                .or_else(|| params.id_str("album_id"))
                .ok_or_else(|| RumpError::Invalid("missing parameter 'id'".into()))?;
            engine.album(&album_id).await?;
            to_json(&engine.snapshot())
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
            to_json(&engine.album_tracks(&album_id).await?)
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
            to_json(&engine.snapshot())
        }
        "playlists" | "user_playlists" => to_json(&engine.user_playlists().await?),
        "artists" | "user_artists" => to_json(&engine.user_artists().await?),
        "albums" | "user_albums" => to_json(&engine.user_albums().await?),
        "stations" => to_json(&engine.stations().await?),

        "like" | "setLike" => {
            engine.like_current().await?;
            to_json(&engine.snapshot())
        }
        "dislike" | "setDislike" => {
            engine.dislike_current().await?;
            to_json(&engine.snapshot())
        }

        "auth_set" => {
            let token = params
                .str("token")
                .ok_or_else(|| RumpError::Invalid("missing parameter 'token'".into()))?;
            let source = engine.set_token(token).await?;
            Ok(auth_status_json(engine, Some(source))?)
        }
        "auth_clear" => {
            let removed = engine.clear_token().await?;
            let source = engine.token_source()?;
            let mut value = auth_status_json(engine, Some(source))?;
            if let Value::Object(map) = &mut value {
                map.insert("removed".into(), Value::Bool(removed));
            }
            Ok(value)
        }
        "auth_status" => auth_status_json(engine, None),

        other => Err(RumpError::Invalid(format!("unknown action '{other}'"))),
    }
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
        "source": snapshot.source,
        "error": snapshot.error,
        "audioBackend": snapshot.audio_backend,
        "yandexConfigured": snapshot.yandex_configured,
        "httpPort": snapshot.http_port,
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

fn to_json<T: serde::Serialize>(value: &T) -> Result<Value> {
    serde_json::to_value(value).map_err(RumpError::from)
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
}
