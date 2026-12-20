pub mod auth;
pub mod client;

use std::sync::Arc;

use async_trait::async_trait;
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
use crate::util::{encode_path_segment, iso8601_utc_now};
use tokio::sync::Mutex;
use uuid::Uuid;

/// Secret used by the Yandex Music desktop clients to sign stream URLs.
const DOWNLOAD_SECRET: &str = "XGRlBW9FXlekgbPRRHuSiA";
const RADIO_FROM: &str = "web-main-rup-radio-main";
const TRACKS_CHUNK: usize = 100;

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
                "Yandex Music token is not configured; run `rump auth set <token>` or set RUMP_YM_TOKEN"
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
        let tracks = value
            .get("sequence")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.get("track").and_then(parse_track))
                    .collect()
            })
            .unwrap_or_default();
        Ok(tracks)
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

    pub async fn fetch_search_catalog(&self, query: &str) -> Result<Vec<SearchResult>> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let client = self.require_client().await?;
        let suggest_path = format!("/search/suggest?part={}", encode_path_segment(trimmed));
        let value = client.get(&suggest_path).await?;
        if let Some(best) = value.get("best").filter(|v| !v.is_null()) {
            let kind = best.get("type").and_then(Value::as_str).unwrap_or("");
            let result = best.get("result").cloned().unwrap_or(Value::Null);
            let id = result.get("id").and_then(value_to_string);
            match (kind, id) {
                ("artist", Some(id)) => {
                    let name = result
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("Unknown artist")
                        .to_string();
                    return Ok(vec![SearchResult {
                        kind: SearchResultKind::Artist,
                        id,
                        name,
                    }]);
                }
                ("album", Some(id)) => {
                    let name = result
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("Unknown album")
                        .to_string();
                    return Ok(vec![SearchResult {
                        kind: SearchResultKind::Album,
                        id,
                        name,
                    }]);
                }
                _ => {}
            }
        }
        // Deviation from yaamp: fall back to the full-text search when suggest has no best match.
        let search_path = format!(
            "/search?text={}&type=all&nocorrect=false&page=0",
            encode_path_segment(trimmed)
        );
        let value = client.get(&search_path).await?;
        let mut out = Vec::new();
        if let Some(artists) = value.pointer("/artists/results").and_then(Value::as_array) {
            for item in artists.iter().take(5) {
                if let (Some(id), Some(name)) = (
                    item.get("id").and_then(value_to_string),
                    item.get("name").and_then(Value::as_str),
                ) {
                    out.push(SearchResult {
                        kind: SearchResultKind::Artist,
                        id,
                        name: name.to_string(),
                    });
                }
            }
        }
        if let Some(albums) = value.pointer("/albums/results").and_then(Value::as_array) {
            for item in albums.iter().take(5) {
                if let (Some(id), Some(title)) = (
                    item.get("id").and_then(value_to_string),
                    item.get("title").and_then(Value::as_str),
                ) {
                    out.push(SearchResult {
                        kind: SearchResultKind::Album,
                        id,
                        name: title.to_string(),
                    });
                }
            }
        }
        Ok(out)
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

    async fn playlist_tracks(&self, uid: &str, kind: &str) -> Result<Vec<Track>> {
        self.fetch_playlist_tracks(uid, kind).await
    }

    async fn user_playlists(&self) -> Result<Vec<PlaylistSummary>> {
        self.fetch_user_playlists().await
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_matches_known_vectors() {
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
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
    fn parses_yandex_track_json() {
        let value = json!({
            "id": 12345,
            "title": "Song",
            "artists": [{"name": "Artist A"}, {"name": "Artist B"}],
            "albums": [{"title": "Album X", "coverUri": "avatars.yandex.net/x%%"}],
            "durationMs": 210000,
            "coverUri": "//avatars.yandex.net/cover/%%"
        });
        let track = parse_track(&value).expect("track");
        assert_eq!(track.id, "ym:12345");
        assert_eq!(track.title, "Song");
        assert_eq!(track.artists, vec!["Artist A", "Artist B"]);
        assert_eq!(track.album.as_deref(), Some("Album X"));
        assert_eq!(track.duration_ms, 210_000);
        assert_eq!(
            track.cover_url.as_deref(),
            Some("https://avatars.yandex.net/cover/200x200")
        );
        assert_eq!(yandex_track_id(&track), Some("12345"));
    }

    #[test]
    fn extracts_ids_from_shapes() {
        assert_eq!(extract_track_ids(&json!(["1", 2])), vec!["1", "2"]);
        assert_eq!(
            extract_track_ids(&json!({"tracks": [11, {"id": "12"}]})),
            vec!["11", "12"]
        );
    }
}
