pub mod auth;
pub mod browser_login;
pub mod client;

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine as _;
use md5::{Digest, Md5};
use serde_json::{Value, json};

use crate::error::{Result, RumpError};
use crate::model::{
    AlbumSummary, ArtistSummary, PlaylistSummary, SearchResult, SearchResultKind, Station,
    StreamSource, Track,
};
use crate::providers::MusicProvider;
use crate::providers::yandex::auth::{TokenSource, TokenStore};
use crate::providers::yandex::client::{YandexClient, build_http_client, value_to_string};
use crate::providers::yandex_track_id;
use crate::util::{encode_path_segment, iso8601_utc_now, now_ms};
use tokio::sync::Mutex;
use uuid::Uuid;

/// Secret used by the Yandex Music desktop clients to sign stream URLs.
const DOWNLOAD_SECRET: &str = "XGRlBW9FXlekgbPRRHuSiA";
/// Secret used to sign timed LRC lyrics requests (same as yaamp/desktop clients).
const LYRICS_SECRET: &str = "p93jhgh689SBReK6ghtw62";
/// Android client UA required by the timed lyrics endpoint.
const LYRICS_USER_AGENT: &str = "YandexMusicAndroid/24023621";
const RADIO_FROM: &str = "web-main-rup-radio-main";
const TRACKS_CHUNK: usize = 100;
const ARTIST_ALBUMS_LIMIT: usize = 100;
const SEARCH_CATALOG_LIMIT: usize = 8;

/// Station id of "My Wave" (same as yaamp).
pub const MY_WAVE_STATION: &str = "user:onyourwave";

/// Yandex Music provider. Holds no token itself; the token is loaded from the
/// environment or the 0600 token file on demand and cached per token value.
pub struct YandexProvider {
    store: TokenStore,
    http: reqwest::Client,
    cached: Mutex<Option<(String, Arc<YandexClient>)>>,
}

impl YandexProvider {
    pub fn new(store: TokenStore) -> Result<Self> {
        Ok(Self {
            store,
            http: build_http_client()?,
            cached: Mutex::new(None),
        })
    }

    pub fn with_http(store: TokenStore, http: reqwest::Client) -> Self {
        Self {
            store,
            http,
            cached: Mutex::new(None),
        }
    }

    pub fn token_store(&self) -> &TokenStore {
        &self.store
    }

    pub fn token_source(&self) -> Result<TokenSource> {
        self.store.source()
    }

    pub fn is_configured(&self) -> bool {
        self.store
            .source()
            .map(|s| s != TokenSource::Missing)
            .unwrap_or(false)
    }

    pub fn http_client(&self) -> reqwest::Client {
        self.http.clone()
    }

    /// Drops any cached authenticated client (call after changing/clearing the token).
    pub async fn reload(&self) {
        *self.cached.lock().await = None;
    }

    async fn client(&self) -> Result<Option<Arc<YandexClient>>> {
        let Some(token) = self.store.load()? else {
            return Ok(None);
        };
        let mut guard = self.cached.lock().await;
        if let Some((cached_token, client)) = guard.as_ref() {
            if *cached_token == token {
                return Ok(Some(client.clone()));
            }
        }
        let client = Arc::new(YandexClient::new(self.http.clone(), token.clone()));
        *guard = Some((token, client.clone()));
        Ok(Some(client))
    }

    async fn require_client(&self) -> Result<Arc<YandexClient>> {
        self.client().await?.ok_or_else(|| {
            RumpError::Auth(
                "Yandex Music token is not configured; run `rump auth login` (or `rump auth set <token>`) or set RUMP_YM_TOKEN"
                    .into(),
            )
        })
    }

    pub async fn fetch_tracks(&self, ids: &[String]) -> Result<Vec<Track>> {
        let client = self.require_client().await?;
        self.fetch_tracks_with(&client, ids).await
    }

    async fn fetch_tracks_with(
        &self,
        client: &Arc<YandexClient>,
        ids: &[String],
    ) -> Result<Vec<Track>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut tracks = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(TRACKS_CHUNK) {
            let fields: Vec<(&str, String)> =
                chunk.iter().map(|id| ("track-ids", id.clone())).collect();
            let value = client.post_form("/tracks/", &fields).await?;
            for item in value.as_array().into_iter().flatten() {
                if let Some(track) = parse_track(item) {
                    tracks.push(track);
                }
            }
        }
        Ok(tracks)
    }

    /// Resolve a direct signed stream URL for a Yandex track id.
    pub async fn fetch_stream_url(&self, track_id: &str) -> Result<String> {
        let client = self.require_client().await?;
        let path = YandexClient::path("/tracks/{trackId}/download-info", &[("trackId", track_id)]);
        let value = client.get(&path).await?;
        let candidates = value.as_array().cloned().unwrap_or_default();
        let picked = candidates
            .iter()
            .find(|c| {
                c.get("codec").and_then(Value::as_str) == Some("mp3")
                    && !c.get("preview").and_then(Value::as_bool).unwrap_or(false)
            })
            .or_else(|| {
                candidates
                    .iter()
                    .find(|c| !c.get("preview").and_then(Value::as_bool).unwrap_or(false))
            })
            .or_else(|| candidates.first())
            .ok_or_else(|| {
                RumpError::Provider(format!(
                    "no download info available for Yandex track {track_id}"
                ))
            })?;
        let info_url = picked
            .get("downloadInfoUrl")
            .and_then(Value::as_str)
            .ok_or_else(|| RumpError::Provider("download info has no URL".into()))?;
        let separator = if info_url.contains('?') { '&' } else { '?' };
        let info = client
            .get_raw(&format!("{info_url}{separator}format=json"))
            .await?;
        let host = info
            .get("host")
            .and_then(Value::as_str)
            .ok_or_else(|| RumpError::Provider("download info missing host".into()))?;
        let path = info
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| RumpError::Provider("download info missing path".into()))?;
        let timestamp = info
            .get("ts")
            .and_then(value_to_string)
            .ok_or_else(|| RumpError::Provider("download info missing ts".into()))?;
        let signature_seed = info
            .get("s")
            .and_then(Value::as_str)
            .ok_or_else(|| RumpError::Provider("download info missing s".into()))?;
        Ok(build_signed_stream_url(
            host,
            path,
            &timestamp,
            signature_seed,
        ))
    }

    pub async fn fetch_liked_tracks(&self) -> Result<Vec<Track>> {
        let client = self.require_client().await?;
        let uid = client.uid().await?.to_string();
        let path = YandexClient::path("/users/{userId}/likes/tracks", &[("userId", &uid)]);
        let value = client.get(&path).await?;
        let ids: Vec<String> = value
            .pointer("/library/tracks")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        value_to_string(item).or_else(|| item.get("id").and_then(value_to_string))
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.fetch_tracks_with(&client, &ids).await
    }

    pub async fn send_radio_started(&self, station_id: &str) -> Result<()> {
        let client = self.require_client().await?;
        let path = format!(
            "/rotor/station/{}/feedback",
            encode_path_segment(station_id)
        );
        let body = json!({
            "type": "radioStarted",
            "from": RADIO_FROM,
            "timestamp": iso8601_utc_now(),
        });
        client.post_json(&path, &body).await?;
        Ok(())
    }

    pub async fn fetch_radio_batch(
        &self,
        station_id: &str,
        last_track_id: Option<&str>,
    ) -> Result<Vec<Track>> {
        let client = self.require_client().await?;
        let mut path = format!(
            "/rotor/station/{}/tracks?settings2=true",
            encode_path_segment(station_id)
        );
        if let Some(last) = last_track_id {
            path.push_str("&queue=");
            path.push_str(&encode_path_segment(last));
        }
        let value = client.get(&path).await?;
        Ok(parse_sequence_tracks(&value))
    }

    /// Starts an interactive rotor session seeded by a track and returns the
    /// session id together with its first batch of tracks.
    pub async fn start_wave_session(&self, track_id: &str) -> Result<(String, Vec<Track>)> {
        let client = self.require_client().await?;
        let body = json!({
            "seeds": [format!("track:{track_id}")],
            "includeTracksInResponse": true,
            "includeWaveModel": true,
            "interactive": true,
        });
        let value = client.post_json("/rotor/session/new", &body).await?;
        let session_id = value
            .get("radioSessionId")
            .or_else(|| value.get("sessionId"))
            .and_then(value_to_string)
            .ok_or_else(|| {
                RumpError::Provider("wave session response did not include radioSessionId".into())
            })?;
        Ok((session_id, parse_sequence_tracks(&value)))
    }

    /// Fetches the next batch of a seeded wave session.
    pub async fn fetch_wave_batch(
        &self,
        session_id: &str,
        first_track_id: Option<&str>,
    ) -> Result<Vec<Track>> {
        let client = self.require_client().await?;
        let path = YandexClient::path(
            "/rotor/session/{radioSessionId}/tracks",
            &[("radioSessionId", session_id)],
        );
        let body = match first_track_id {
            Some(id) => json!({ "queue": [id] }),
            None => json!({ "queue": [] }),
        };
        let value = client.post_json(&path, &body).await?;
        Ok(parse_sequence_tracks(&value))
    }

    pub async fn fetch_artist_tracks(&self, artist_id: &str) -> Result<Vec<Track>> {
        let client = self.require_client().await?;
        let path = YandexClient::path(
            "/artists/{artistId}/track-ids-by-rating",
            &[("artistId", artist_id)],
        );
        let value = client.get(&path).await?;
        let ids = extract_track_ids(&value);
        self.fetch_tracks_with(&client, &ids).await
    }

    pub async fn fetch_album_tracks(&self, album_id: &str) -> Result<Vec<Track>> {
        let client = self.require_client().await?;
        let path = YandexClient::path("/albums/{albumId}/with-tracks", &[("albumId", album_id)]);
        let value = client.get(&path).await?;
        let mut tracks = Vec::new();
        if let Some(volumes) = value.get("volumes").and_then(Value::as_array) {
            for volume in volumes {
                for item in volume.as_array().into_iter().flatten() {
                    if let Some(track) = parse_track(item) {
                        tracks.push(track);
                    }
                }
            }
        }
        if tracks.is_empty() {
            let ids = extract_track_ids(&value);
            if !ids.is_empty() {
                tracks = self.fetch_tracks_with(&client, &ids).await?;
            }
        }
        Ok(tracks)
    }

    pub async fn fetch_artist_albums(&self, artist_id: &str) -> Result<Vec<AlbumSummary>> {
        let client = self.require_client().await?;
        let path = YandexClient::path(
            "/artists/{artistId}/direct-albums",
            &[("artistId", artist_id)],
        );
        let value = client.get(&path).await?;
        Ok(parse_artist_albums(&value))
    }

    pub async fn fetch_playlist_tracks(&self, uid: &str, kind: &str) -> Result<Vec<Track>> {
        let client = self.require_client().await?;
        let path = YandexClient::path(
            "/users/{userId}/playlists/{kind}",
            &[("userId", uid), ("kind", kind)],
        );
        let value = client.get(&path).await?;
        let mut ids = Vec::new();
        if let Some(items) = value.get("tracks").and_then(Value::as_array) {
            for item in items {
                if let Some(id) =
                    value_to_string(item).or_else(|| item.get("id").and_then(value_to_string))
                {
                    ids.push(id);
                }
            }
        }
        self.fetch_tracks_with(&client, &ids).await
    }

    pub async fn fetch_chart_tracks(&self, chart_type: &str) -> Result<Vec<Track>> {
        let chart_type = chart_type.trim();
        if chart_type.is_empty() {
            return Err(RumpError::Invalid("chart type is required".into()));
        }
        let client = self.require_client().await?;
        let path = format!("/landing3/chart/{}", encode_path_segment(chart_type));
        let value = client.get(&path).await?;
        let tracks = parse_chart_tracks(&value);
        if !tracks.is_empty() {
            return Ok(tracks);
        }
        let ids = parse_chart_track_ids(&value);
        self.fetch_tracks_with(&client, &ids).await
    }

    pub async fn fetch_user_playlists(&self) -> Result<Vec<PlaylistSummary>> {
        let client = self.require_client().await?;
        let uid = client.uid().await?.to_string();
        let path = YandexClient::path("/users/{userId}/playlists/list", &[("userId", &uid)]);
        let value = client.get(&path).await?;
        let mut out = Vec::new();
        for item in value.as_array().into_iter().flatten() {
            let (Some(uid_value), Some(kind), Some(title)) = (
                item.get("uid").and_then(value_to_string),
                item.get("kind").and_then(value_to_string),
                item.get("title").and_then(Value::as_str),
            ) else {
                continue;
            };
            out.push(PlaylistSummary {
                uid: uid_value,
                kind,
                title: title.to_string(),
            });
        }
        Ok(out)
    }

    pub async fn create_playlist(&self, title: &str) -> Result<PlaylistSummary> {
        let client = self.require_client().await?;
        let uid = client.uid().await?.to_string();
        let path = YandexClient::path("/users/{userId}/playlists/create", &[("userId", &uid)]);
        let value = client
            .post_urlencoded(
                &path,
                &[
                    ("title", title.to_string()),
                    ("visibility", "private".to_string()),
                ],
            )
            .await?;
        let uid = value.get("uid").and_then(value_to_string).unwrap_or(uid);
        let kind = value.get("kind").and_then(value_to_string).ok_or_else(|| {
            RumpError::Provider("Yandex API did not return a playlist kind".into())
        })?;
        let title = value
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or(title)
            .to_string();
        Ok(PlaylistSummary { uid, kind, title })
    }

    pub async fn add_track_to_playlist(&self, uid: &str, kind: &str, track: &Track) -> Result<()> {
        let track_id = yandex_track_id(track).ok_or_else(|| {
            RumpError::Invalid("only Yandex tracks can be added to playlists".into())
        })?;
        let client = self.require_client().await?;
        let album_id = match track.album_id.clone() {
            Some(album_id) => album_id,
            None => self
                .fetch_tracks_with(&client, &[track_id.to_string()])
                .await?
                .into_iter()
                .find_map(|fetched| fetched.album_id.clone())
                .ok_or_else(|| {
                    RumpError::Provider(format!("track {track_id} is missing an album id"))
                })?,
        };
        let playlist_path = YandexClient::path(
            "/users/{userId}/playlists/{kind}",
            &[("userId", uid), ("kind", kind)],
        );
        let playlist = client.get(&playlist_path).await?;
        let revision = playlist
            .get("revision")
            .and_then(value_to_string)
            .unwrap_or_else(|| "0".to_string());
        let at = playlist
            .get("tracks")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let diff = playlist_insert_diff(track_id, &album_id, at);
        let change_path = YandexClient::path(
            "/users/{userId}/playlists/{kind}/change",
            &[("userId", uid), ("kind", kind)],
        );
        client
            .post_urlencoded(
                &change_path,
                &[
                    ("kind", kind.to_string()),
                    ("revision", revision),
                    ("diff", diff),
                ],
            )
            .await?;
        Ok(())
    }

    pub async fn fetch_user_artists(&self) -> Result<Vec<ArtistSummary>> {
        let client = self.require_client().await?;
        let uid = client.uid().await?.to_string();
        let path = YandexClient::path("/users/{userId}/likes/artists", &[("userId", &uid)]);
        let value = client.get(&path).await?;
        let mut out = Vec::new();
        for item in value.as_array().into_iter().flatten() {
            let artist = item.get("artist").unwrap_or(item);
            let (Some(id), Some(name)) = (
                artist.get("id").and_then(value_to_string),
                artist.get("name").and_then(Value::as_str),
            ) else {
                continue;
            };
            out.push(ArtistSummary {
                id,
                name: name.to_string(),
            });
        }
        Ok(out)
    }

    pub async fn fetch_user_albums(&self) -> Result<Vec<AlbumSummary>> {
        let client = self.require_client().await?;
        let uid = client.uid().await?.to_string();
        let path = YandexClient::path("/users/{userId}/likes/albums", &[("userId", &uid)]);
        let value = client.get(&path).await?;
        let mut ids = Vec::new();
        for item in value.as_array().into_iter().flatten() {
            if let Some(id) =
                value_to_string(item).or_else(|| item.get("id").and_then(value_to_string))
            {
                ids.push(id);
            }
        }
        let mut out = Vec::new();
        for chunk in ids.chunks(TRACKS_CHUNK) {
            let fields: Vec<(&str, String)> =
                chunk.iter().map(|id| ("album-ids", id.clone())).collect();
            let albums = client.post_form("/albums", &fields).await?;
            for album in albums.as_array().into_iter().flatten() {
                if album.get("type").and_then(Value::as_str) == Some("podcast") {
                    continue;
                }
                let Some(id) = album.get("id").and_then(value_to_string) else {
                    continue;
                };
                let title = album
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("Unknown album");
                let artist = album
                    .get("artists")
                    .and_then(Value::as_array)
                    .and_then(|artists| artists.first())
                    .and_then(|artist| artist.get("name"))
                    .and_then(Value::as_str);
                let display = match artist {
                    Some(name) if !name.is_empty() => format!("{name} - {title}"),
                    _ => title.to_string(),
                };
                out.push(AlbumSummary { id, title: display });
            }
        }
        Ok(out)
    }

    pub async fn fetch_stations(&self) -> Result<Vec<Station>> {
        let client = self.require_client().await?;
        let value = client.get("/rotor/stations/list?language=ru").await?;
        let mut out = Vec::new();
        for item in value.as_array().into_iter().flatten() {
            let station = item.get("station").unwrap_or(item);
            let name = station
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Station")
                .to_string();
            let id = station.get("id").and_then(|id| {
                if let Some(text) = id.as_str() {
                    return Some(text.to_string());
                }
                let kind = id.get("type").and_then(Value::as_str)?;
                let tag = id.get("tag").and_then(Value::as_str)?;
                Some(format!("{kind}:{tag}"))
            });
            if let Some(id) = id {
                out.push(Station { id, name });
            }
        }
        Ok(out)
    }

    pub async fn send_like(&self, track: &Track) -> Result<()> {
        self.send_like_or_dislike(track, "likes").await
    }

    pub async fn send_dislike(&self, track: &Track) -> Result<()> {
        self.send_like_or_dislike(track, "dislikes").await
    }

    async fn send_like_or_dislike(&self, track: &Track, bucket: &str) -> Result<()> {
        let track_id = yandex_track_id(track)
            .ok_or_else(|| RumpError::Invalid("only Yandex tracks can be liked/disliked".into()))?;
        let client = self.require_client().await?;
        let uid = client.uid().await?.to_string();
        let path = YandexClient::path(
            "/users/{userId}/likes/tracks/add-multiple",
            &[("userId", &uid)],
        )
        .replace("/likes/", &format!("/{bucket}/"));
        client
            .post_form(&path, &[("track-ids", track_id.to_string())])
            .await?;
        Ok(())
    }

    pub async fn send_play_report(&self, track: &Track) -> Result<()> {
        let Some(track_id) = yandex_track_id(track) else {
            return Ok(());
        };
        let Some(client) = self.client().await? else {
            return Ok(());
        };
        let uid = client.uid().await?.to_string();
        let fields = vec![
            ("track-id", track_id.to_string()),
            ("from", RADIO_FROM.to_string()),
            ("timestamp", iso8601_utc_now()),
            ("uid", uid),
            ("play-id", Uuid::new_v4().to_string()),
        ];
        client.post_form("/play-audio", &fields).await?;
        Ok(())
    }

    pub async fn fetch_lyrics(&self, track_id: &str) -> Result<Option<String>> {
        let client = self.require_client().await?;
        let timestamp = now_ms() / 1000;
        match fetch_timed_lyrics(&client, track_id, timestamp).await {
            Ok(Some(text)) => return Ok(Some(text)),
            Ok(None) => {}
            Err(err) => {
                tracing::debug!(
                    track_id,
                    error = %err,
                    "timed Yandex lyrics unavailable; falling back to plain lyrics"
                );
            }
        }
        let path = YandexClient::path("/tracks/{trackId}/supplement", &[("trackId", track_id)]);
        match client.get(&path).await {
            Ok(value) => Ok(parse_lyrics(&value)),
            Err(RumpError::Provider(message))
                if message.contains("404")
                    || message.to_ascii_lowercase().contains("not found")
                    || message.to_ascii_lowercase().contains("not-found") =>
            {
                Ok(None)
            }
            Err(err) => Err(err),
        }
    }

    pub async fn fetch_search_catalog(&self, query: &str) -> Result<Vec<SearchResult>> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let client = self.require_client().await?;
        let suggest_path = format!("/search/suggest?part={}", encode_path_segment(trimmed));
        let suggest = match client.get(&suggest_path).await {
            Ok(value) => parse_suggest_best(&value),
            Err(err) => {
                tracing::debug!(
                    error = %err,
                    "Yandex search suggest failed; continuing with full-text search"
                );
                None
            }
        };
        let search_path = format!(
            "/search?text={}&type=all&nocorrect=false&page=0",
            encode_path_segment(trimmed)
        );
        let search_results = match client.get(&search_path).await {
            Ok(value) => parse_search_results(&value),
            Err(err) => match suggest {
                Some(best) => {
                    tracing::debug!(
                        error = %err,
                        "Yandex full-text search failed; returning suggest match"
                    );
                    return Ok(vec![best]);
                }
                None => return Err(err),
            },
        };
        Ok(merge_catalog(suggest, search_results))
    }

    pub async fn fetch_search_tracks(&self, query: &str) -> Result<Vec<Track>> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let client = self.require_client().await?;
        let search_path = format!(
            "/search?text={}&type=all&nocorrect=false&page=0",
            encode_path_segment(trimmed)
        );
        let value = client.get(&search_path).await?;
        let items = value
            .pointer("/tracks/results")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut tracks = Vec::new();
        let mut missing_ids = Vec::new();
        for item in &items {
            if let Some(track) = parse_track(item) {
                tracks.push(track);
            } else if let Some(id) =
                value_to_string(item).or_else(|| item.get("id").and_then(value_to_string))
            {
                missing_ids.push(id);
            }
        }
        if !missing_ids.is_empty() {
            tracks.extend(self.fetch_tracks_with(&client, &missing_ids).await?);
        }
        Ok(tracks)
    }
}

#[async_trait]
impl MusicProvider for YandexProvider {
    fn id(&self) -> &'static str {
        "yandex"
    }

    fn is_configured(&self) -> bool {
        YandexProvider::is_configured(self)
    }

    async fn resolve(&self, track: &Track) -> Result<StreamSource> {
        let track_id = yandex_track_id(track)
            .ok_or_else(|| RumpError::Invalid("track is not a Yandex track".into()))?;
        let url = self.fetch_stream_url(track_id).await?;
        Ok(StreamSource::Remote {
            url,
            headers: Vec::new(),
        })
    }

    async fn search_tracks(&self, query: &str) -> Result<Vec<Track>> {
        self.fetch_search_tracks(query).await
    }

    async fn search_catalog(&self, query: &str) -> Result<Vec<SearchResult>> {
        self.fetch_search_catalog(query).await
    }

    async fn liked_tracks(&self) -> Result<Vec<Track>> {
        self.fetch_liked_tracks().await
    }

    async fn radio_started(&self, station_id: &str) -> Result<()> {
        self.send_radio_started(station_id).await
    }

    async fn radio_batch(
        &self,
        station_id: &str,
        last_track_id: Option<&str>,
    ) -> Result<Vec<Track>> {
        self.fetch_radio_batch(station_id, last_track_id).await
    }

    async fn artist_tracks(&self, artist_id: &str) -> Result<Vec<Track>> {
        self.fetch_artist_tracks(artist_id).await
    }

    async fn album_tracks(&self, album_id: &str) -> Result<Vec<Track>> {
        self.fetch_album_tracks(album_id).await
    }

    async fn artist_albums(&self, artist_id: &str) -> Result<Vec<AlbumSummary>> {
        self.fetch_artist_albums(artist_id).await
    }

    async fn playlist_tracks(&self, uid: &str, kind: &str) -> Result<Vec<Track>> {
        self.fetch_playlist_tracks(uid, kind).await
    }

    async fn user_playlists(&self) -> Result<Vec<PlaylistSummary>> {
        self.fetch_user_playlists().await
    }

    async fn create_playlist(&self, title: &str) -> Result<PlaylistSummary> {
        YandexProvider::create_playlist(self, title).await
    }

    async fn add_track_to_playlist(&self, uid: &str, kind: &str, track: &Track) -> Result<()> {
        YandexProvider::add_track_to_playlist(self, uid, kind, track).await
    }

    async fn user_artists(&self) -> Result<Vec<ArtistSummary>> {
        self.fetch_user_artists().await
    }

    async fn user_albums(&self) -> Result<Vec<AlbumSummary>> {
        self.fetch_user_albums().await
    }

    async fn stations(&self) -> Result<Vec<Station>> {
        self.fetch_stations().await
    }

    async fn like(&self, track: &Track) -> Result<()> {
        self.send_like(track).await
    }

    async fn dislike(&self, track: &Track) -> Result<()> {
        self.send_dislike(track).await
    }

    async fn report_play(&self, track: &Track) -> Result<()> {
        self.send_play_report(track).await
    }

    async fn lyrics(&self, track: &Track) -> Result<Option<String>> {
        let track_id = yandex_track_id(track)
            .ok_or_else(|| RumpError::Invalid("track is not a Yandex track".into()))?;
        self.fetch_lyrics(track_id).await
    }
}

fn build_signed_stream_url(host: &str, path: &str, timestamp: &str, signature: &str) -> String {
    let trimmed_path = path.strip_prefix('/').unwrap_or(path);
    let seed = format!("{DOWNLOAD_SECRET}{trimmed_path}{signature}");
    let sign = md5_hex(seed.as_bytes());
    format!("https://{host}/get-mp3/{sign}/{timestamp}{path}")
}

fn md5_hex(data: &[u8]) -> String {
    let mut hasher = Md5::new();
    hasher.update(data);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn parse_cover_url(raw: &str) -> String {
    let sized = raw.replacen("%%", "200x200", 1);
    if sized.starts_with("//") {
        format!("https:{sized}")
    } else if sized.starts_with("http://") || sized.starts_with("https://") {
        sized
    } else {
        format!("https://{sized}")
    }
}

/// Extracts full lyrics from a `/tracks/{id}/supplement` result (tolerates older shapes).
fn parse_lyrics(value: &Value) -> Option<String> {
    let lyrics = value.get("lyrics")?;
    let text = match lyrics {
        Value::String(text) => text.as_str(),
        Value::Object(map) => ["fullLyrics", "full_lyrics", "lyrics", "text"]
            .iter()
            .find_map(|key| map.get(*key).and_then(Value::as_str))?,
        _ => return None,
    };
    normalize_lyrics_text(text)
}

fn normalize_lyrics_text(text: &str) -> Option<String> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn lyrics_signature(track_id: &str, timestamp: u64) -> String {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, LYRICS_SECRET.as_bytes());
    let tag = ring::hmac::sign(&key, format!("{track_id}{timestamp}").as_bytes());
    base64::engine::general_purpose::STANDARD.encode(tag.as_ref())
}

fn timed_lyrics_path(track_id: &str, timestamp: u64) -> Option<String> {
    let numeric = track_id.split(':').next()?.trim();
    if numeric.is_empty() || !numeric.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let signature = lyrics_signature(numeric, timestamp);
    Some(format!(
        "/tracks/{}/lyrics?format=LRC&timeStamp={timestamp}&sign={}",
        encode_path_segment(track_id),
        encode_path_segment(&signature)
    ))
}

fn parse_timed_lyrics_url(value: &Value) -> Option<&str> {
    value
        .get("downloadUrl")
        .or_else(|| value.get("download_url"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|url| !url.is_empty())
}

async fn fetch_timed_lyrics(
    client: &YandexClient,
    track_id: &str,
    timestamp: u64,
) -> Result<Option<String>> {
    let Some(path) = timed_lyrics_path(track_id, timestamp) else {
        return Ok(None);
    };
    let value = client.get_with_user_agent(&path, LYRICS_USER_AGENT).await?;
    let Some(url) = parse_timed_lyrics_url(&value) else {
        return Ok(None);
    };
    let raw = client.get_text_unauthenticated(url).await?;
    Ok(normalize_lyrics_text(&raw))
}

fn playlist_insert_diff(track_id: &str, album_id: &str, at: usize) -> String {
    json!([{
        "op": "insert",
        "at": at,
        "tracks": [{ "id": track_id, "albumId": album_id }],
    }])
    .to_string()
}

fn parse_chart_tracks(value: &Value) -> Vec<Track> {
    value
        .pointer("/chart/tracks")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("track").and_then(parse_track))
                .collect()
        })
        .unwrap_or_default()
}

fn parse_chart_track_ids(value: &Value) -> Vec<String> {
    value
        .pointer("/chart/tracks")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    item.pointer("/track/id")
                        .and_then(value_to_string)
                        .or_else(|| item.get("id").and_then(value_to_string))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_sequence_tracks(value: &Value) -> Vec<Track> {
    value
        .get("sequence")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("track").and_then(parse_track))
                .collect()
        })
        .unwrap_or_default()
}

fn parse_track(value: &Value) -> Option<Track> {
    let track_id = value
        .get("id")
        .or_else(|| value.get("realId"))
        .and_then(value_to_string)?;
    let title = value
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("Unknown")
        .to_string();
    let artists = value
        .get("artists")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|artist| artist.get("name").and_then(Value::as_str).map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let albums = value.get("albums").and_then(Value::as_array);
    let album = albums
        .and_then(|items| items.first())
        .and_then(|album| album.get("title"))
        .and_then(Value::as_str)
        .map(String::from);
    let album_id = albums
        .and_then(|items| items.first())
        .and_then(|album| album.get("id"))
        .and_then(value_to_string);
    let duration_ms = value
        .get("durationMs")
        .or_else(|| value.get("duration_ms"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cover_url = value
        .get("coverUri")
        .and_then(Value::as_str)
        .or_else(|| {
            albums
                .and_then(|items| items.first())
                .and_then(|album| album.get("coverUri"))
                .and_then(Value::as_str)
        })
        .map(parse_cover_url);
    Some(Track::yandex(
        track_id,
        title,
        artists,
        album,
        album_id,
        duration_ms,
        cover_url,
    ))
}

fn extract_track_ids(value: &Value) -> Vec<String> {
    let candidate = value.get("tracks").unwrap_or(value);
    let Some(items) = candidate.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            value_to_string(item)
                .or_else(|| item.get("id").and_then(value_to_string))
                .or_else(|| item.pointer("/track/id").and_then(value_to_string))
        })
        .collect()
}

/// Parses album entries from `/artists/{id}/direct-albums` (or similar album lists).
fn parse_artist_albums(value: &Value) -> Vec<AlbumSummary> {
    let candidates = value
        .pointer("/result/albums")
        .and_then(Value::as_array)
        .or_else(|| value.pointer("/result").and_then(Value::as_array))
        .or_else(|| value.get("albums").and_then(Value::as_array))
        .or_else(|| value.as_array());
    let Some(items) = candidates else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        let id = item
            .get("id")
            .or_else(|| item.get("album_id"))
            .or_else(|| item.get("albumId"))
            .and_then(value_to_string);
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .or_else(|| item.get("name").and_then(Value::as_str))
            .or_else(|| item.pointer("/album/title").and_then(Value::as_str))
            .map(str::trim)
            .filter(|text| !text.is_empty());
        let (Some(id), Some(title)) = (id, title) else {
            continue;
        };
        if !seen.insert(id.clone()) {
            continue;
        }
        out.push(AlbumSummary {
            id,
            title: title.to_string(),
        });
        if out.len() >= ARTIST_ALBUMS_LIMIT {
            break;
        }
    }
    out
}

fn search_section<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .pointer(&format!("/{key}/results"))
        .and_then(Value::as_array)
        .or_else(|| {
            value
                .pointer(&format!("/result/{key}/results"))
                .and_then(Value::as_array)
        })
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn parse_suggest_best(value: &Value) -> Option<SearchResult> {
    let best = value.get("best").filter(|v| !v.is_null())?;
    let kind = best.get("type").and_then(Value::as_str)?;
    let result = best.get("result")?;
    let id = result.get("id").and_then(value_to_string)?;
    match kind {
        "artist" => {
            let name = result
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())?;
            Some(SearchResult {
                kind: SearchResultKind::Artist,
                id,
                name: name.to_string(),
            })
        }
        "album" => {
            let name = result
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())?;
            Some(SearchResult {
                kind: SearchResultKind::Album,
                id,
                name: name.to_string(),
            })
        }
        _ => None,
    }
}

/// Parses artists and albums from a `/search` response, capped per kind.
fn parse_search_results(value: &Value) -> Vec<SearchResult> {
    let mut out = Vec::new();
    let mut seen_artists = HashSet::new();
    for item in search_section(value, "artists")
        .iter()
        .take(SEARCH_CATALOG_LIMIT)
    {
        let Some(id) = item
            .get("id")
            .or_else(|| item.get("artist_id"))
            .and_then(value_to_string)
        else {
            continue;
        };
        let Some(name) = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
        else {
            continue;
        };
        if seen_artists.insert(id.clone()) {
            out.push(SearchResult {
                kind: SearchResultKind::Artist,
                id,
                name: name.to_string(),
            });
        }
    }
    let mut seen_albums = HashSet::new();
    for item in search_section(value, "albums")
        .iter()
        .take(SEARCH_CATALOG_LIMIT)
    {
        let Some(id) = item
            .get("id")
            .or_else(|| item.get("album_id"))
            .and_then(value_to_string)
        else {
            continue;
        };
        let Some(name) = item
            .get("title")
            .and_then(Value::as_str)
            .or_else(|| item.get("name").and_then(Value::as_str))
            .map(str::trim)
            .filter(|text| !text.is_empty())
        else {
            continue;
        };
        if seen_albums.insert(id.clone()) {
            out.push(SearchResult {
                kind: SearchResultKind::Album,
                id,
                name: name.to_string(),
            });
        }
    }
    out
}

fn merge_catalog(suggest: Option<SearchResult>, search: Vec<SearchResult>) -> Vec<SearchResult> {
    let mut artists = Vec::new();
    let mut albums = Vec::new();
    if let Some(best) = suggest {
        match best.kind {
            SearchResultKind::Artist => artists.push(best),
            SearchResultKind::Album => albums.push(best),
        }
    }
    for item in search {
        let bucket = match item.kind {
            SearchResultKind::Artist => &mut artists,
            SearchResultKind::Album => &mut albums,
        };
        if !bucket.iter().any(|existing| existing.id == item.id) {
            bucket.push(item);
        }
    }
    artists.truncate(SEARCH_CATALOG_LIMIT);
    albums.truncate(SEARCH_CATALOG_LIMIT);
    artists.extend(albums);
    artists
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_matches_known_vectors() {
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
    }

    #[test]
    fn playlist_insert_diff_matches_api_shape() {
        let diff = playlist_insert_diff("20599729", "2347459", 3);
        let parsed: Value = serde_json::from_str(&diff).expect("diff json");
        assert_eq!(
            parsed,
            json!([{
                "op": "insert",
                "at": 3,
                "tracks": [{ "id": "20599729", "albumId": "2347459" }],
            }])
        );
    }

    #[test]
    fn signed_url_matches_yaamp_algorithm() {
        let url = build_signed_stream_url("example.com", "/media/123.mp3", "1700000000", "sig");
        let expected_sign = md5_hex(b"XGRlBW9FXlekgbPRRHuSiAmedia/123.mp3sig");
        assert_eq!(
            url,
            format!("https://example.com/get-mp3/{expected_sign}/1700000000/media/123.mp3")
        );
    }

    #[test]
    fn lyrics_hmac_matches_reference() {
        assert_eq!(
            lyrics_signature("178499", 1_700_000_000),
            "qndY6ImJJK7q0trli8We9RroWgmarnLxTRF6tmgXIx8="
        );
        assert_eq!(
            lyrics_signature("178499", 1_700_000_001),
            "UBeQwyq/nmTE27hBsxI3dKCCcAvEMVJeJRMhf71bh9g="
        );
    }

    #[test]
    fn timed_lyrics_path_encodes_signature_and_rejects_non_numeric() {
        let path = timed_lyrics_path("178499", 1_700_000_001).expect("path");
        assert!(path.starts_with("/tracks/178499/lyrics?format=LRC&timeStamp=1700000001&sign="));
        assert!(path.contains("UBeQwyq%2FnmTE27hBsxI3dKCCcAvEMVJeJRMhf71bh9g%3D"));
        assert!(timed_lyrics_path("abc", 1).is_none());
        assert!(timed_lyrics_path("", 1).is_none());
    }

    #[test]
    fn parses_timed_lyrics_download_url() {
        assert_eq!(
            parse_timed_lyrics_url(&json!({"downloadUrl": "https://s3.example/lrc"})),
            Some("https://s3.example/lrc")
        );
        assert_eq!(
            parse_timed_lyrics_url(&json!({"download_url": " https://s3.example/other "})),
            Some("https://s3.example/other")
        );
        assert_eq!(parse_timed_lyrics_url(&json!({})), None);
        assert_eq!(parse_timed_lyrics_url(&json!({"downloadUrl": "  "})), None);
    }

    #[test]
    fn parses_track_lyrics_supplement() {
        let value = json!({
            "lyrics": {
                "lyrics": "preview line",
                "hasRights": true,
                "fullLyrics": "full line one\nfull line two",
                "textLanguage": "en"
            }
        });
        assert_eq!(
            parse_lyrics(&value).as_deref(),
            Some("full line one\nfull line two")
        );
        assert_eq!(
            parse_lyrics(&json!({"lyrics": "plain string"})).as_deref(),
            Some("plain string")
        );
        assert_eq!(
            parse_lyrics(&json!({"lyrics": {"lyrics": "preview"}})).as_deref(),
            Some("preview")
        );
        assert_eq!(parse_lyrics(&json!({"lyrics": null})), None);
        assert_eq!(parse_lyrics(&json!({})), None);
        assert_eq!(
            parse_lyrics(&json!({"lyrics": {"fullLyrics": "   "}})),
            None
        );
    }

    #[test]
    fn parses_yandex_track_json() {
        let value = json!({
            "id": 12345,
            "title": "Song",
            "artists": [{"name": "Artist A"}, {"name": "Artist B"}],
            "albums": [{"id": 777, "title": "Album X", "coverUri": "avatars.yandex.net/x%%"}],
            "durationMs": 210000,
            "coverUri": "//avatars.yandex.net/cover/%%"
        });
        let track = parse_track(&value).expect("track");
        assert_eq!(track.id, "ym:12345");
        assert_eq!(track.title, "Song");
        assert_eq!(track.artists, vec!["Artist A", "Artist B"]);
        assert_eq!(track.album.as_deref(), Some("Album X"));
        assert_eq!(track.album_id.as_deref(), Some("777"));
        assert_eq!(track.duration_ms, 210_000);
        assert_eq!(
            track.cover_url.as_deref(),
            Some("https://avatars.yandex.net/cover/200x200")
        );
        assert_eq!(yandex_track_id(&track), Some("12345"));
    }

    #[test]
    fn parses_chart_tracks_and_ids() {
        let value = json!({
            "chart": {
                "tracks": [
                    {
                        "id": 1,
                        "track": {
                            "id": "111",
                            "title": "First",
                            "artists": [{"name": "Artist"}],
                            "durationMs": 1000
                        }
                    },
                    {"id": 2, "track": null}
                ]
            }
        });
        let tracks = parse_chart_tracks(&value);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, "ym:111");
        assert_eq!(tracks[0].title, "First");
        assert_eq!(yandex_track_id(&tracks[0]), Some("111"));
        assert_eq!(parse_chart_track_ids(&value), vec!["111", "2"]);
    }

    #[test]
    fn extracts_ids_from_shapes() {
        assert_eq!(extract_track_ids(&json!(["1", 2])), vec!["1", "2"]);
        assert_eq!(
            extract_track_ids(&json!({"tracks": [11, {"id": "12"}]})),
            vec!["11", "12"]
        );
    }

    #[test]
    fn parses_artist_albums_across_shapes() {
        // Unwrapped `result` object with an `albums` array.
        let value = json!({
            "albums": [
                {"id": 1, "title": "First"},
                {"id": "2", "name": "Second"},
                {"album_id": 3, "album": {"title": "Third"}},
                {"albumId": "4", "title": "Fourth"},
                {"id": 1, "title": "Duplicate"},
                {"title": "No id"},
                {"id": 5},
                {"id": 6, "title": "   "},
            ]
        });
        let albums = parse_artist_albums(&value);
        assert_eq!(
            albums,
            vec![
                AlbumSummary {
                    id: "1".into(),
                    title: "First".into()
                },
                AlbumSummary {
                    id: "2".into(),
                    title: "Second".into()
                },
                AlbumSummary {
                    id: "3".into(),
                    title: "Third".into()
                },
                AlbumSummary {
                    id: "4".into(),
                    title: "Fourth".into()
                },
            ]
        );

        // Raw array / bare result shapes.
        assert_eq!(
            parse_artist_albums(&json!([{"id": 10, "title": "Direct"}])),
            vec![AlbumSummary {
                id: "10".into(),
                title: "Direct".into()
            }]
        );
        assert_eq!(
            parse_artist_albums(&json!({"result": [{"id": "11", "title": "Wrapped"}]})),
            vec![AlbumSummary {
                id: "11".into(),
                title: "Wrapped".into()
            }]
        );
        assert_eq!(
            parse_artist_albums(&json!({"result": {"albums": [{"id": 12, "title": "Nested"}]}})),
            vec![AlbumSummary {
                id: "12".into(),
                title: "Nested".into()
            }]
        );

        // Missing or malformed payloads yield an empty list.
        assert!(parse_artist_albums(&json!({})).is_empty());
        assert!(parse_artist_albums(&json!(null)).is_empty());
        assert!(parse_artist_albums(&json!({"albums": "nope"})).is_empty());
    }

    #[test]
    fn caps_artist_albums() {
        let items: Vec<Value> = (0..150)
            .map(|i| json!({"id": i, "title": format!("Album {i}")}))
            .collect();
        let albums = parse_artist_albums(&json!({ "albums": items }));
        assert_eq!(albums.len(), ARTIST_ALBUMS_LIMIT);
        assert_eq!(albums[0].id, "0");
        assert_eq!(albums[albums.len() - 1].id, "99");
    }

    #[test]
    fn parses_and_merges_search_results() {
        let search = json!({
            "artists": {
                "results": [
                    {"id": 1, "name": "Artist One"},
                    {"id": "1", "name": "Duplicate"},
                    {"id": 2, "name": "Artist Two"},
                    {"name": "No id"},
                    {"id": 3},
                ]
            },
            "albums": {
                "results": [
                    {"id": 10, "title": "Album One"},
                    {"album_id": "11", "name": "Album Two"},
                    {"id": 10, "title": "Duplicate"},
                    {"id": 12},
                ]
            }
        });
        let parsed = parse_search_results(&search);
        assert_eq!(
            parsed,
            vec![
                SearchResult {
                    kind: SearchResultKind::Artist,
                    id: "1".into(),
                    name: "Artist One".into()
                },
                SearchResult {
                    kind: SearchResultKind::Artist,
                    id: "2".into(),
                    name: "Artist Two".into()
                },
                SearchResult {
                    kind: SearchResultKind::Album,
                    id: "10".into(),
                    name: "Album One".into()
                },
                SearchResult {
                    kind: SearchResultKind::Album,
                    id: "11".into(),
                    name: "Album Two".into()
                },
            ]
        );

        // Missing sections are tolerated.
        assert!(parse_search_results(&json!({})).is_empty());
        assert_eq!(
            parse_search_results(&json!({"artists": {"results": [{"id": 7, "name": "Solo"}]}})),
            vec![SearchResult {
                kind: SearchResultKind::Artist,
                id: "7".into(),
                name: "Solo".into()
            }]
        );
    }

    #[test]
    fn parses_suggest_best_and_merges_deduped_catalog() {
        let suggest_artist = parse_suggest_best(&json!({
            "best": {"type": "artist", "result": {"id": 2, "name": "Artist Two"}}
        }))
        .expect("artist suggest");
        assert_eq!(suggest_artist.kind, SearchResultKind::Artist);
        assert_eq!(suggest_artist.id, "2");

        let suggest_album = parse_suggest_best(&json!({
            "best": {"type": "album", "result": {"id": "20", "title": "Album Twenty"}}
        }))
        .expect("album suggest");
        assert_eq!(suggest_album.kind, SearchResultKind::Album);

        assert!(parse_suggest_best(&json!({"best": null})).is_none());
        assert!(parse_suggest_best(&json!({})).is_none());
        assert!(
            parse_suggest_best(&json!({"best": {"type": "track", "result": {"id": 1}}})).is_none()
        );
        assert!(
            parse_suggest_best(&json!({"best": {"type": "artist", "result": {"id": 1}}})).is_none()
        );

        let search = vec![
            SearchResult {
                kind: SearchResultKind::Artist,
                id: "1".into(),
                name: "Artist One".into(),
            },
            SearchResult {
                kind: SearchResultKind::Artist,
                id: "2".into(),
                name: "Artist Two".into(),
            },
            SearchResult {
                kind: SearchResultKind::Album,
                id: "20".into(),
                name: "Album Twenty".into(),
            },
        ];

        // Suggest match already present in search is not duplicated.
        let merged = merge_catalog(Some(suggest_album.clone()), search.clone());
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].id, "1");
        assert_eq!(merged[2], suggest_album);

        // Suggest album missing from search is inserted first within its kind.
        let merged = merge_catalog(
            Some(suggest_album),
            vec![SearchResult {
                kind: SearchResultKind::Artist,
                id: "1".into(),
                name: "Artist One".into(),
            }],
        );
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].kind, SearchResultKind::Artist);
        assert_eq!(merged[1].kind, SearchResultKind::Album);
        assert_eq!(merged[1].id, "20");

        // Per-kind cap is enforced while preserving order.
        let many: Vec<SearchResult> = (0..12)
            .map(|i| SearchResult {
                kind: SearchResultKind::Artist,
                id: i.to_string(),
                name: format!("Artist {i}"),
            })
            .collect();
        let merged = merge_catalog(None, many);
        assert_eq!(merged.len(), SEARCH_CATALOG_LIMIT);
        assert_eq!(merged[0].id, "0");
        assert_eq!(merged[SEARCH_CATALOG_LIMIT - 1].id, "7");
    }
}
