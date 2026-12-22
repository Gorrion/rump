use base64::Engine as _;
use md5::{Digest, Md5};
use serde_json::json;

use crate::error::Result;
use crate::providers::yandex::client::YandexClient;
use crate::util::encode_path_segment;

use super::parse::{normalize_lyrics_text, parse_timed_lyrics_url};

/// Secret used by the Yandex Music desktop clients to sign stream URLs.
const DOWNLOAD_SECRET: &str = "XGRlBW9FXlekgbPRRHuSiA";

/// Secret used to sign timed LRC lyrics requests (same as yaamp/desktop clients).
const LYRICS_SECRET: &str = "p93jhgh689SBReK6ghtw62";

/// Android client UA required by the timed lyrics endpoint.
const LYRICS_USER_AGENT: &str = "YandexMusicAndroid/24023621";

pub(super) fn build_signed_stream_url(
    host: &str,
    path: &str,
    timestamp: &str,
    signature: &str,
) -> String {
    let trimmed_path = path.strip_prefix('/').unwrap_or(path);
    let seed = format!("{DOWNLOAD_SECRET}{trimmed_path}{signature}");
    let sign = md5_hex(seed.as_bytes());
    format!("https://{host}/get-mp3/{sign}/{timestamp}{path}")
}

pub(super) fn md5_hex(data: &[u8]) -> String {
    let mut hasher = Md5::new();
    hasher.update(data);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(super) fn lyrics_signature(track_id: &str, timestamp: u64) -> String {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, LYRICS_SECRET.as_bytes());
    let tag = ring::hmac::sign(&key, format!("{track_id}{timestamp}").as_bytes());
    base64::engine::general_purpose::STANDARD.encode(tag.as_ref())
}

pub(super) fn timed_lyrics_path(track_id: &str, timestamp: u64) -> Option<String> {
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

pub(super) async fn fetch_timed_lyrics(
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

pub(super) fn playlist_insert_diff(track_id: &str, album_id: &str, at: usize) -> String {
    json!([{
        "op": "insert",
        "at": at,
        "tracks": [{ "id": track_id, "albumId": album_id }],
    }])
    .to_string()
}

pub(super) fn playlist_delete_diff(from: usize, to: usize) -> String {
    json!([{
        "op": "delete",
        "from": from,
        "to": to,
    }])
    .to_string()
}
