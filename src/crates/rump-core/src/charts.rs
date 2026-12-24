//! External music charts (Apple Music, Deezer, Spotify) and matching against
//! Yandex Music.
//!
//! Spotify has no public charts API (its charts site requires authenticated
//! internal endpoints), so Spotify charts are read from Kworb's public daily
//! chart pages. Apple Music's official most-played RSS feed and Deezer's
//! public global chart are also supported.

use std::time::Duration;

use reqwest::header::{ACCEPT, ACCEPT_ENCODING, RANGE};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Result, RumpError};
use crate::model::Track;

pub const DEFAULT_CHART_LIMIT: usize = 100;
pub const MAX_CHART_LIMIT: usize = 100;

const APPLE_REGIONS: &[&str] = &[
    "us", "gb", "ca", "au", "nz", "de", "fr", "it", "es", "pt", "nl", "be", "ch", "at", "se", "no",
    "dk", "fi", "pl", "cz", "ro", "hu", "gr", "ru", "ua", "kz", "tr", "il", "ae", "sa", "za", "in",
    "id", "jp", "kr", "tw", "hk", "br", "mx", "ar", "cl",
];

const NOISE_TOKENS: &[&str] = &[
    "the",
    "a",
    "an",
    "and",
    "with",
    "of",
    "feat",
    "ft",
    "featuring",
    "remastered",
    "remaster",
    "version",
    "edit",
    "deluxe",
    "bonus",
    "track",
    "explicit",
    "clean",
];

/// One requested song from an external chart or caller-provided song list.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChartEntry {
    #[serde(default)]
    pub rank: usize,
    pub title: String,
    #[serde(default)]
    pub artist: String,
}

/// Fetched chart metadata plus its ordered song list.
#[derive(Debug, Clone, Serialize)]
pub struct Chart {
    pub source: String,
    pub region: String,
    pub name: String,
    pub entries: Vec<ChartEntry>,
}

/// Description of a supported chart source for listings and tool discovery.
#[derive(Debug, Clone, Serialize)]
pub struct ChartSourceInfo {
    pub source: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub regions: Vec<&'static str>,
    pub default_region: &'static str,
    pub max_limit: usize,
}

/// A requested chart entry paired with the Yandex Music track it resolved to.
#[derive(Debug, Clone, Serialize)]
pub struct ChartMatch {
    pub requested: ChartEntry,
    pub track: Track,
}

/// Result of resolving a song list against the Yandex Music catalog and
/// applying it to the queue.
#[derive(Debug, Clone, Serialize)]
pub struct ChartImportOutcome {
    pub matched: Vec<ChartMatch>,
    pub unresolved: Vec<ChartEntry>,
    pub added: usize,
}

pub fn sources() -> Vec<ChartSourceInfo> {
    let mut spotify_regions = Vec::with_capacity(APPLE_REGIONS.len() + 1);
    spotify_regions.push("global");
    spotify_regions.extend_from_slice(APPLE_REGIONS);
    vec![
        ChartSourceInfo {
            source: "apple",
            name: "Apple Music Top Songs",
            description: "Official Apple Music daily most-played songs chart for a storefront/country. Pass any two-letter storefront code as region (for example us, gb, ru, jp, de).",
            regions: APPLE_REGIONS.to_vec(),
            default_region: "us",
            max_limit: MAX_CHART_LIMIT,
        },
        ChartSourceInfo {
            source: "deezer",
            name: "Deezer Global Top Tracks",
            description: "Deezer's public global top tracks chart (no region required).",
            regions: vec!["global"],
            default_region: "global",
            max_limit: MAX_CHART_LIMIT,
        },
        ChartSourceInfo {
            source: "spotify",
            name: "Spotify Daily Chart",
            description: "Spotify's daily top songs chart (via Kworb), global or per country. Pass 'global' or a two-letter country code as region (for example us, gb, ru, jp).",
            regions: spotify_regions,
            default_region: "global",
            max_limit: MAX_CHART_LIMIT,
        },
    ]
}

pub async fn fetch_chart(
    http: &reqwest::Client,
    source: &str,
    region: Option<&str>,
    limit: Option<usize>,
) -> Result<Chart> {
    let source = source.trim().to_ascii_lowercase();
    let limit = limit.unwrap_or(DEFAULT_CHART_LIMIT);
    if limit == 0 || limit > MAX_CHART_LIMIT {
        return Err(RumpError::Invalid(format!(
            "chart limit must be between 1 and {MAX_CHART_LIMIT}"
        )));
    }
    match source.as_str() {
        "apple" | "apple_music" | "apple-music" => fetch_apple(http, region, limit).await,
        "deezer" => fetch_deezer(http, region, limit).await,
        "spotify" => fetch_spotify(http, region, limit).await,
        "" => Err(RumpError::Invalid(
            "missing parameter 'source' (supported: apple, deezer, spotify)".into(),
        )),
        other => Err(RumpError::Invalid(format!(
            "unknown chart source '{other}'; supported sources: apple, deezer, spotify"
        ))),
    }
}

async fn fetch_apple(http: &reqwest::Client, region: Option<&str>, limit: usize) -> Result<Chart> {
    let region = region
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "us".to_string());
    if region.len() != 2 || !region.chars().all(|ch| ch.is_ascii_alphanumeric()) {
        return Err(RumpError::Invalid(format!(
            "Apple Music chart region must be a two-letter country code such as 'us', 'gb' or 'ru' (got '{region}')"
        )));
    }
    let url = format!(
        "https://rss.marketingtools.apple.com/api/v2/{region}/music/most-played/{limit}/songs.json"
    );
    let value = get_json(http, &url).await?;
    let entries = parse_apple_chart(&value);
    if entries.is_empty() {
        return Err(RumpError::Provider(format!(
            "Apple Music chart for region '{region}' returned no songs"
        )));
    }
    Ok(Chart {
        source: "apple".to_string(),
        name: format!("Apple Music Top Songs — {}", region.to_uppercase()),
        region,
        entries,
    })
}

async fn fetch_deezer(http: &reqwest::Client, region: Option<&str>, limit: usize) -> Result<Chart> {
    if let Some(region) = region.map(str::trim).filter(|value| !value.is_empty())
        && !region.eq_ignore_ascii_case("global")
    {
        return Err(RumpError::Invalid(format!(
            "Deezer charts are global only; omit 'region' or use 'global' (got '{region}')"
        )));
    }
    let url = format!("https://api.deezer.com/chart/0/tracks?limit={limit}");
    let value = get_json(http, &url).await?;
    if let Some(error) = value.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("unknown error");
        return Err(RumpError::Provider(format!(
            "Deezer chart request failed: {message}"
        )));
    }
    let entries = parse_deezer_chart(&value);
    if entries.is_empty() {
        return Err(RumpError::Provider(
            "Deezer global chart returned no songs".into(),
        ));
    }
    Ok(Chart {
        source: "deezer".to_string(),
        region: "global".to_string(),
        name: "Deezer Global Top Tracks".to_string(),
        entries,
    })
}

async fn fetch_spotify(
    http: &reqwest::Client,
    region: Option<&str>,
    limit: usize,
) -> Result<Chart> {
    let region = normalize_spotify_region(region)?;
    let url = if region == "global" {
        "https://kworb.net/spotify/country/global_daily.html".to_string()
    } else {
        format!("https://kworb.net/spotify/country/{region}_daily.html")
    };
    let mut html = Vec::new();
    let mut entries = Vec::new();
    let mut start = 0usize;
    while entries.len() < limit && start < SPOTIFY_MAX_BYTES {
        let end = start + SPOTIFY_RANGE_BYTES - 1;
        let chunk = fetch_spotify_range(http, &url, &region, start, end).await?;
        if chunk.is_empty() {
            break;
        }
        let complete = chunk.len() < SPOTIFY_RANGE_BYTES;
        html.extend_from_slice(&chunk);
        let text = String::from_utf8_lossy(&html);
        entries = parse_spotify_chart(&text, limit);
        if complete || text.contains("</table>") {
            break;
        }
        start += SPOTIFY_RANGE_BYTES;
    }
    if entries.is_empty() {
        return Err(RumpError::Provider(format!(
            "Spotify chart for region '{region}' is unavailable or returned no songs"
        )));
    }
    let label = if region == "global" {
        "Global".to_string()
    } else {
        region.to_uppercase()
    };
    Ok(Chart {
        source: "spotify".to_string(),
        name: format!("Spotify Daily Chart — {label}"),
        region,
        entries,
    })
}

const SPOTIFY_RANGE_BYTES: usize = 16_000;
const SPOTIFY_MAX_BYTES: usize = 128_000;

async fn fetch_spotify_range(
    http: &reqwest::Client,
    url: &str,
    region: &str,
    start: usize,
    end: usize,
) -> Result<Vec<u8>> {
    let range = format!("bytes={start}-{end}");
    let mut last_error = None;
    for attempt in 0..3 {
        let response = http
            .get(url)
            .header(ACCEPT, "text/html")
            .header(ACCEPT_ENCODING, "identity")
            .header(RANGE, &range)
            .timeout(Duration::from_secs(8))
            .send()
            .await;
        match response {
            Ok(response) => {
                let status = response.status();
                if !status.is_success() {
                    return Err(RumpError::Http(format!(
                        "Spotify chart for region '{region}' failed with HTTP {status}"
                    )));
                }
                match response.bytes().await {
                    Ok(bytes) if !bytes.is_empty() => return Ok(bytes.to_vec()),
                    Ok(_) => last_error = Some("empty response".to_string()),
                    Err(err) => last_error = Some(err.to_string()),
                }
            }
            Err(err) => last_error = Some(err.to_string()),
        }
        if attempt < 2 {
            tokio::time::sleep(Duration::from_millis(250 * (attempt + 1))).await;
        }
    }
    Err(RumpError::Http(format!(
        "Spotify chart request failed: {}",
        last_error.unwrap_or_else(|| "unknown error".to_string())
    )))
}

fn normalize_spotify_region(region: Option<&str>) -> Result<String> {
    let region = region
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "global".to_string());
    if region != "global"
        && (region.len() != 2 || !region.chars().all(|ch| ch.is_ascii_alphabetic()))
    {
        return Err(RumpError::Invalid(format!(
            "Spotify chart region must be 'global' or a two-letter country code such as 'us', 'gb' or 'ru' (got '{region}')"
        )));
    }
    Ok(region)
}

fn parse_spotify_chart(html: &str, limit: usize) -> Vec<ChartEntry> {
    const CELL_OPEN: &str = "<td class=\"text mp\"><div>";
    const CELL_CLOSE: &str = "</div></td>";
    let mut entries = Vec::new();
    let mut cursor = html;
    while entries.len() < limit {
        let Some(start) = cursor.find(CELL_OPEN) else {
            break;
        };
        let after_open = &cursor[start + CELL_OPEN.len()..];
        let Some(end) = after_open.find(CELL_CLOSE) else {
            break;
        };
        let cell = &after_open[..end];
        cursor = &after_open[end + CELL_CLOSE.len()..];
        let Some(title) = anchor_text(cell, "../track/") else {
            continue;
        };
        let artist = anchor_text(cell, "../artist/").unwrap_or_default();
        if title.is_empty() {
            continue;
        }
        entries.push(ChartEntry {
            rank: entries.len() + 1,
            title,
            artist,
        });
    }
    entries
}

fn anchor_text(fragment: &str, marker: &str) -> Option<String> {
    let start = fragment.find(marker)?;
    let after = &fragment[start..];
    let open_end = after.find('>')?;
    let content = &after[open_end + 1..];
    let close = content.find("</a>")?;
    let text = clean_html_text(&content[..close]);
    (!text.is_empty()).then_some(text)
}

fn clean_html_text(raw: &str) -> String {
    let mut without_tags = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => without_tags.push(ch),
            _ => {}
        }
    }
    decode_html_entities(&without_tags).trim().to_string()
}

fn decode_html_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(position) = rest.find('&') {
        out.push_str(&rest[..position]);
        let after = &rest[position + 1..];
        let Some(semicolon) = after.find(';') else {
            out.push('&');
            rest = after;
            continue;
        };
        let entity = &after[..semicolon];
        let decoded = match entity {
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" | "#39" | "#039" => Some('\''),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "nbsp" => Some(' '),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| {
                    entity
                        .strip_prefix('#')
                        .and_then(|dec| dec.parse::<u32>().ok())
                })
                .and_then(char::from_u32),
        };
        if let Some(ch) = decoded {
            out.push(ch);
            rest = &after[semicolon + 1..];
        } else {
            out.push('&');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

async fn get_json(http: &reqwest::Client, url: &str) -> Result<Value> {
    let response = http
        .get(url)
        .send()
        .await
        .map_err(|err| RumpError::Http(format!("chart request failed: {err}")))?;
    let status = response.status();
    if !status.is_success() {
        return Err(RumpError::Http(format!(
            "chart request failed with HTTP {status}"
        )));
    }
    response
        .json::<Value>()
        .await
        .map_err(|err| RumpError::Http(format!("invalid chart response: {err}")))
}

fn parse_apple_chart(value: &Value) -> Vec<ChartEntry> {
    let Some(items) = value.pointer("/feed/results").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let title = item
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|title| !title.is_empty())?;
            let artist = item
                .get("artistName")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            Some(ChartEntry {
                rank: index + 1,
                title: title.to_string(),
                artist: artist.to_string(),
            })
        })
        .collect()
}

fn parse_deezer_chart(value: &Value) -> Vec<ChartEntry> {
    let Some(items) = value.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|title| !title.is_empty())?;
            let artist = item
                .pointer("/artist/name")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            Some(ChartEntry {
                rank: index + 1,
                title: title.to_string(),
                artist: artist.to_string(),
            })
        })
        .collect()
}

/// Picks the Yandex Music search candidate that best matches a requested song,
/// rejecting results with a different title or artist.
pub fn best_match(entry: &ChartEntry, candidates: &[Track]) -> Option<Track> {
    let artist_query = entry.artist.trim();
    let mut best: Option<(f32, &Track)> = None;
    for track in candidates {
        let title_score = text_score(&entry.title, &track.title);
        if title_score < 0.6 {
            continue;
        }
        let score = if artist_query.is_empty() {
            if title_score < 0.75 {
                continue;
            }
            title_score
        } else {
            let artist_score = text_score(artist_query, &track.artists.join(" "));
            if artist_score < 0.4 {
                continue;
            }
            title_score + 0.6 * artist_score
        };
        if best
            .as_ref()
            .is_none_or(|(best_score, _)| score > *best_score)
        {
            best = Some((score, track));
        }
    }
    best.map(|(_, track)| track.clone())
}

fn text_score(query: &str, candidate: &str) -> f32 {
    let query_tokens = normalize_tokens(query);
    let candidate_tokens = normalize_tokens(candidate);
    if query_tokens.is_empty() || candidate_tokens.is_empty() {
        return 0.0;
    }
    if query_tokens == candidate_tokens {
        return 1.0;
    }
    if contains_tokens(&candidate_tokens, &query_tokens)
        || contains_tokens(&query_tokens, &candidate_tokens)
    {
        let shorter = query_tokens.len().min(candidate_tokens.len()) as f32;
        let longer = query_tokens.len().max(candidate_tokens.len()) as f32;
        return 0.75 + 0.15 * (shorter / longer);
    }
    token_overlap(&query_tokens, &candidate_tokens) * 0.8
}

fn normalize_tokens(text: &str) -> Vec<String> {
    let mut cleaned = String::with_capacity(text.len());
    let mut depth = 0usize;
    for raw in text.chars() {
        match raw {
            '(' | '[' | '{' => {
                depth += 1;
                continue;
            }
            ')' | ']' | '}' => {
                depth = depth.saturating_sub(1);
                continue;
            }
            _ => {}
        }
        if depth > 0 {
            continue;
        }
        for ch in fold_char(raw).to_lowercase() {
            if ch.is_alphanumeric() {
                cleaned.push(ch);
            } else {
                cleaned.push(' ');
            }
        }
    }
    cleaned
        .split_whitespace()
        .filter(|token| !NOISE_TOKENS.contains(token))
        .map(String::from)
        .collect()
}

fn fold_char(ch: char) -> char {
    match ch {
        'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' | 'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
        'Ç' | 'ç' => 'c',
        'È' | 'É' | 'Ê' | 'Ë' | 'è' | 'é' | 'ê' | 'ë' => 'e',
        'Ì' | 'Í' | 'Î' | 'Ï' | 'ì' | 'í' | 'î' | 'ï' => 'i',
        'Ñ' | 'ñ' => 'n',
        'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' | 'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' => 'o',
        'Ù' | 'Ú' | 'Û' | 'Ü' | 'ù' | 'ú' | 'û' | 'ü' => 'u',
        'Ý' | 'Ÿ' | 'ý' | 'ÿ' => 'y',
        'Ё' | 'ё' => 'е',
        other => other,
    }
}

fn contains_tokens(haystack: &[String], needle: &[String]) -> bool {
    if needle.is_empty() {
        return false;
    }
    let mut remaining: Vec<&str> = haystack.iter().map(String::as_str).collect();
    for token in needle {
        let Some(position) = remaining.iter().position(|item| *item == token.as_str()) else {
            return false;
        };
        remaining.swap_remove(position);
    }
    true
}

fn token_overlap(left: &[String], right: &[String]) -> f32 {
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    let mut remaining: Vec<&str> = right.iter().map(String::as_str).collect();
    let mut hits = 0usize;
    for token in left {
        if let Some(position) = remaining.iter().position(|item| *item == token.as_str()) {
            remaining.swap_remove(position);
            hits += 1;
        }
    }
    let union = left.len() + right.len() - hits;
    hits as f32 / union as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn track(id: &str, title: &str, artists: &[&str]) -> Track {
        Track::yandex(
            id,
            title,
            artists.iter().map(|name| (*name).to_string()).collect(),
            None,
            None,
            None,
            0,
            None,
        )
    }

    #[test]
    fn parses_apple_chart_entries() {
        let value = json!({
            "feed": {
                "results": [
                    {"artistName": "Mariah Carey", "name": "All I Want for Christmas Is You"},
                    {"artistName": "The Clash", "name": "Should I Stay or Should I Go"}
                ]
            }
        });
        let entries = parse_apple_chart(&value);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].rank, 1);
        assert_eq!(entries[0].artist, "Mariah Carey");
        assert_eq!(entries[0].title, "All I Want for Christmas Is You");
        assert_eq!(entries[1].rank, 2);
        assert_eq!(entries[1].artist, "The Clash");
    }

    #[test]
    fn parses_deezer_chart_entries() {
        let value = json!({
            "data": [
                {"title": "Should I Stay or Should I Go (Remastered)", "artist": {"name": "The Clash"}},
                {"title": "Christmas Time Is Here", "artist": {"name": "Vince Guaraldi Trio"}}
            ]
        });
        let entries = parse_deezer_chart(&value);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].rank, 1);
        assert_eq!(
            entries[0].title,
            "Should I Stay or Should I Go (Remastered)"
        );
        assert_eq!(entries[0].artist, "The Clash");
        assert_eq!(entries[1].rank, 2);
    }

    #[test]
    fn parses_spotify_chart_entries() {
        let html = r#"
            <table id="spotifydaily">
            <tr><td class="np">1</td><td class="np">=</td>
            <td class="text mp"><div><a href="../artist/5lpH0xAS4fVfLkACg9DAuM.html">Wham!</a> - <a href="../track/2FRnf9qhLbvw8fu4IBXx78.html">Last Christmas</a></div></td></tr>
            <tr><td class="np">2</td><td class="np">+1</td>
            <td class="text mp"><div><a href="../artist/1gR0gsQYfi6joyO1dlp76N.html">Justice</a> - <a href="../track/4HCOHRCSQelz2GPX8iTamO.html">Flower In A Hurricane</a> (w/ <a href="../artist/5INjqkS1o8h1imAzPqGZBb.html">Tame Impala</a>)</div></td></tr>
            <tr><td class="np">3</td><td class="np">-1</td>
            <td class="text mp"><div><a href="../artist/4iHNK0tOyZPYnBU7nGAgpQ.html">Mariah Carey</a> - <a href="../track/0bYg9bo50gSsH3LtXe2SQn.html">All I Want for Christmas Is You</a></div></td></tr>
            <tr><td class="text mp"><div><a href="../artist/1.html">Tate &amp; Co</a> - <a href="../track/2.html">Rock &amp; Roll</a></div></td></tr>
            </table>
        "#;
        let entries = parse_spotify_chart(html, 10);
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].rank, 1);
        assert_eq!(entries[0].artist, "Wham!");
        assert_eq!(entries[0].title, "Last Christmas");
        assert_eq!(entries[1].artist, "Justice");
        assert_eq!(entries[1].title, "Flower In A Hurricane");
        assert_eq!(entries[2].artist, "Mariah Carey");
        assert_eq!(entries[3].artist, "Tate & Co");
        assert_eq!(entries[3].title, "Rock & Roll");
        assert_eq!(parse_spotify_chart(html, 2).len(), 2);
    }

    #[test]
    fn lists_chart_sources() {
        let sources = sources();
        assert!(sources.iter().any(|source| source.source == "apple"));
        assert!(sources.iter().any(|source| source.source == "deezer"));
        assert!(sources.iter().any(|source| source.source == "spotify"));
    }

    #[test]
    fn matches_remastered_title_and_artist() {
        let entry = ChartEntry {
            rank: 1,
            title: "Should I Stay or Should I Go (Remastered)".into(),
            artist: "The Clash".into(),
        };
        let candidates = vec![
            track("2", "Something Else", &["The Clash"]),
            track("1", "Should I Stay or Should I Go", &["The Clash"]),
        ];
        let matched = best_match(&entry, &candidates).expect("match");
        assert_eq!(matched.id, "ym:1");
    }

    #[test]
    fn matches_featured_artist_and_strips_parenthetical() {
        let entry = ChartEntry {
            rank: 1,
            title: "Carol of the Bells (From \"Home Alone\" Soundtrack)".into(),
            artist: "John Williams".into(),
        };
        let candidates = vec![
            track("8", "Carol of the Bells", &["John Williams"]),
            track("9", "Some Other Christmas Song", &["John Williams"]),
        ];
        let matched = best_match(&entry, &candidates).expect("match");
        assert_eq!(matched.id, "ym:8");

        let entry = ChartEntry {
            rank: 2,
            title: "Die With A Smile".into(),
            artist: "Lady Gaga & Bruno Mars".into(),
        };
        let candidates = vec![track(
            "10",
            "Die With A Smile",
            &["Lady Gaga", "Bruno Mars"],
        )];
        assert_eq!(best_match(&entry, &candidates).expect("match").id, "ym:10");
    }

    #[test]
    fn rejects_wrong_artist_or_title() {
        let entry = ChartEntry {
            rank: 1,
            title: "Christmas".into(),
            artist: "Mariah Carey".into(),
        };
        let candidates = vec![track("1", "Christmas", &["Michael Bublé"])];
        assert!(best_match(&entry, &candidates).is_none());

        let entry = ChartEntry {
            rank: 2,
            title: "All I Want for Christmas Is You".into(),
            artist: "Mariah Carey".into(),
        };
        let candidates = vec![track("2", "Totally Different Song", &["Mariah Carey"])];
        assert!(best_match(&entry, &candidates).is_none());
    }

    #[test]
    fn matches_without_artist_by_title_only() {
        let entry = ChartEntry {
            rank: 1,
            title: "All I Want for Christmas Is You".into(),
            artist: String::new(),
        };
        let candidates = vec![track(
            "1",
            "All I Want for Christmas Is You",
            &["Mariah Carey"],
        )];
        assert_eq!(best_match(&entry, &candidates).expect("match").id, "ym:1");
    }

    #[test]
    fn folds_accents_and_cyrillic_yo() {
        let entry = ChartEntry {
            rank: 1,
            title: "Rosalía".into(),
            artist: "Beyoncé".into(),
        };
        let candidates = vec![track("1", "Rosalia", &["Beyonce"])];
        assert!(best_match(&entry, &candidates).is_some());

        let entry = ChartEntry {
            rank: 2,
            title: "Ёлка".into(),
            artist: "Елка".into(),
        };
        let candidates = vec![track("2", "Елка", &["Елка"])];
        assert!(best_match(&entry, &candidates).is_some());
    }

    #[tokio::test]
    async fn validates_chart_requests_before_network() {
        let http = reqwest::Client::new();
        assert!(fetch_chart(&http, "billboard", None, None).await.is_err());
        assert!(fetch_chart(&http, "", None, None).await.is_err());
        assert!(
            fetch_chart(&http, "apple", Some("global"), None)
                .await
                .is_err()
        );
        assert!(fetch_chart(&http, "apple", None, Some(0)).await.is_err());
        assert!(
            fetch_chart(&http, "apple", None, Some(MAX_CHART_LIMIT + 1))
                .await
                .is_err()
        );
        assert!(
            fetch_chart(&http, "deezer", Some("us"), None)
                .await
                .is_err()
        );
        assert!(
            fetch_chart(&http, "spotify", Some("usa"), None)
                .await
                .is_err()
        );
    }
}
