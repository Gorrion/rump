use std::collections::HashSet;

use serde_json::Value;

use crate::model::{AlbumSummary, SearchResult, SearchResultKind, Track, WaveSummary};
use crate::providers::yandex::client::value_to_string;

use super::{ARTIST_ALBUMS_LIMIT, SEARCH_CATALOG_LIMIT};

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
pub(super) fn parse_lyrics(value: &Value) -> Option<String> {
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

pub(super) fn normalize_lyrics_text(text: &str) -> Option<String> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

pub(super) fn parse_timed_lyrics_url(value: &Value) -> Option<&str> {
    value
        .get("downloadUrl")
        .or_else(|| value.get("download_url"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|url| !url.is_empty())
}

pub(super) fn parse_chart_tracks(value: &Value) -> Vec<Track> {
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

pub(super) fn parse_chart_track_ids(value: &Value) -> Vec<String> {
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

pub(super) fn parse_sequence_tracks(value: &Value) -> Vec<Track> {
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

pub(super) fn parse_wheel_waves(value: &Value) -> Vec<WaveSummary> {
    let mut seen = HashSet::new();
    value
        .get("items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("WAVE"))
        .filter_map(|item| {
            let wave = item.pointer("/data/wave")?;
            let name = wave
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())?;
            let seeds: Vec<String> = wave
                .get("seeds")
                .and_then(Value::as_array)?
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|seed| !seed.is_empty())
                .map(String::from)
                .collect();
            if seeds.is_empty() {
                return None;
            }
            let id = item
                .get("id")
                .or_else(|| wave.get("id"))
                .and_then(value_to_string)
                .map(|id| id.trim().to_string())
                .filter(|id| !id.is_empty())
                .unwrap_or_else(|| seeds[0].clone());
            if !seen.insert(id.clone()) {
                return None;
            }
            let description = wave
                .get("description")
                .and_then(Value::as_str)
                .or_else(|| item.get("description").and_then(Value::as_str))
                .unwrap_or("")
                .trim()
                .to_string();
            Some(WaveSummary {
                id,
                name: name.to_string(),
                description,
                seeds,
            })
        })
        .collect()
}

pub(super) fn parse_playlist_track_ids(value: &Value) -> Vec<String> {
    value
        .get("tracks")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    value_to_string(item).or_else(|| item.get("id").and_then(value_to_string))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Playlist entries sometimes carry `trackId:albumId`; compare the track id part only.
pub(super) fn track_ids_match(candidate: &str, target: &str) -> bool {
    fn base(id: &str) -> &str {
        id.split(':').next().unwrap_or(id).trim()
    }
    base(candidate) == base(target)
}

pub(super) fn parse_track(value: &Value) -> Option<Track> {
    let track_id = value
        .get("id")
        .or_else(|| value.get("realId"))
        .and_then(value_to_string)?;
    let title = value
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("Unknown")
        .to_string();
    let artist_entries = value.get("artists").and_then(Value::as_array);
    let artists = artist_entries
        .map(|items| {
            items
                .iter()
                .filter_map(|artist| artist.get("name").and_then(Value::as_str).map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let artist_id = artist_entries
        .and_then(|items| items.first())
        .and_then(|artist| artist.get("id"))
        .and_then(value_to_string);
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
        artist_id,
        album,
        album_id,
        duration_ms,
        cover_url,
    ))
}

pub(super) fn parse_library_track_ids(value: &Value) -> Vec<String> {
    let mut seen = HashSet::new();
    value
        .pointer("/library/tracks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            value_to_string(item).or_else(|| item.get("id").and_then(value_to_string))
        })
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

pub(super) fn dedup_tracks(tracks: Vec<Track>) -> Vec<Track> {
    let mut seen = HashSet::new();
    tracks
        .into_iter()
        .filter(|track| seen.insert(track.id.clone()))
        .collect()
}

pub(super) fn extract_track_ids(value: &Value) -> Vec<String> {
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
pub(super) fn parse_artist_albums(value: &Value) -> Vec<AlbumSummary> {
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

pub(super) fn search_section<'a>(value: &'a Value, key: &str) -> &'a [Value] {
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

pub(super) fn parse_suggest_best(value: &Value) -> Option<SearchResult> {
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
pub(super) fn parse_search_results(value: &Value) -> Vec<SearchResult> {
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

pub(super) fn merge_catalog(
    suggest: Option<SearchResult>,
    search: Vec<SearchResult>,
) -> Vec<SearchResult> {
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
