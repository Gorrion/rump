use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use rump_core::{
    AlbumSummary, ArtistSummary, HistoryEntry, PlaybackStatus, PlayerSnapshot, PlaylistSummary,
    QueueSnapshot, SearchResponse, SearchResultKind, Station, Track, TrackSource,
};
use serde_json::Value;

pub mod mcp;

/// Configure stderr logging based on `RUST_LOG` (defaults to `info`).
pub fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}

pub fn format_duration(ms: u64) -> String {
    let total_seconds = ms / 1000;
    let hours = total_seconds / 3600;
    let minutes = (total_seconds % 3600) / 60;
    let seconds = total_seconds % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

pub fn format_track(track: &Track) -> String {
    let mut line = track.title.clone();
    if !track.artists.is_empty() {
        line.push_str(" — ");
        line.push_str(&track.artists.join(", "));
    }
    if let Some(album) = track.album.as_ref().filter(|a| !a.is_empty()) {
        line.push_str(&format!(" [{album}]"));
    }
    if track.duration_ms > 0 {
        line.push_str(&format!(" ({})", format_duration(track.duration_ms)));
    }
    line
}

pub fn format_snapshot(snapshot: &PlayerSnapshot) -> String {
    let status = match snapshot.status {
        PlaybackStatus::Stopped => "stopped",
        PlaybackStatus::Loading => "loading",
        PlaybackStatus::Playing => "playing",
        PlaybackStatus::Paused => "paused",
    };
    let mut out = String::new();
    out.push_str(&format!("Status:    {status}\n"));
    match &snapshot.track {
        Some(track) => out.push_str(&format!("Track:     {}\n", format_track(track))),
        None => out.push_str("Track:     (none)\n"),
    }
    out.push_str(&format!(
        "Position:  {} / {}\n",
        format_duration(snapshot.position_ms),
        format_duration(snapshot.duration_ms)
    ));
    out.push_str(&format!("Volume:    {}%\n", snapshot.volume));
    out.push_str(&format!(
        "Equalizer: {}\n",
        if snapshot.equalizer.enabled {
            format!("on (preamp {:+.1} dB)", snapshot.equalizer.preamp_db)
        } else {
            "off".to_string()
        }
    ));
    out.push_str(&format!("Repeat:    {}\n", snapshot.repeat.as_str()));
    out.push_str(&format!(
        "Shuffle:   {}\n",
        if snapshot.shuffle { "on" } else { "off" }
    ));
    let queue = match snapshot.queue_index {
        Some(index) => format!("{}/{}", index + 1, snapshot.queue_len),
        None => format!("- /{}", snapshot.queue_len),
    };
    out.push_str(&format!("Queue:     {queue}\n"));
    if let Some(source) = &snapshot.source {
        out.push_str(&format!("Source:    {source}\n"));
    }
    if let Some(title) = &snapshot.queue_title {
        out.push_str(&format!("Playlist:  {title}\n"));
    }
    if let Some(backend) = &snapshot.audio_backend {
        out.push_str(&format!("Audio:     {backend}\n"));
    }
    out.push_str(&format!(
        "Yandex:    {}\n",
        if snapshot.yandex_configured {
            "configured"
        } else {
            "not configured"
        }
    ));
    if let Some(port) = snapshot.http_port {
        out.push_str(&format!("HTTP API:  http://127.0.0.1:{port}/\n"));
    }
    if let Some(error) = &snapshot.error {
        out.push_str(&format!("Error:     {error}\n"));
    }
    out
}

pub fn format_queue(queue: &QueueSnapshot, current_index: Option<usize>) -> String {
    if queue.tracks.is_empty() {
        return "Queue is empty.\n".to_string();
    }
    let current = queue.current_index.or(current_index);
    let mut out = String::new();
    for (index, track) in queue.tracks.iter().enumerate() {
        let marker = if Some(index) == current { '>' } else { ' ' };
        let location = match &track.source {
            TrackSource::Local { path } => format!(" — {}", path.display()),
            TrackSource::Yandex { track_id } => format!(" — ym:{track_id}"),
            TrackSource::Url { url } => format!(" — {url}"),
            TrackSource::Unavailable => " — unavailable".to_string(),
        };
        out.push_str(&format!(
            "{marker} {:>3}. {}{}\n",
            index + 1,
            format_track(track),
            location
        ));
    }
    out
}

pub fn format_history(entries: &[HistoryEntry]) -> String {
    if entries.is_empty() {
        return "History is empty.\n".to_string();
    }
    let mut out = String::new();
    for (index, entry) in entries.iter().enumerate() {
        out.push_str(&format!(
            "{:>3}. [{}] {}\n",
            index + 1,
            format_unix_time(entry.played_at_ms),
            format_track(&entry.track)
        ));
    }
    out
}

pub fn format_search(response: &SearchResponse) -> String {
    let mut out = String::new();
    out.push_str("Catalog:\n");
    if response.catalog.is_empty() {
        out.push_str("  (no catalog results)\n");
    }
    for item in &response.catalog {
        let kind = match item.kind {
            SearchResultKind::Artist => "artist",
            SearchResultKind::Album => "album",
        };
        out.push_str(&format!("  {kind:<6} {}  [id={}]\n", item.name, item.id));
    }
    out.push_str("Tracks:\n");
    if response.tracks.is_empty() {
        out.push_str("  (no streaming matches)\n");
    }
    for track in &response.tracks {
        out.push_str(&format!("  {}\n", format_track(track)));
    }
    out.push_str("Local tracks:\n");
    if response.local.is_empty() {
        out.push_str("  (no local matches)\n");
    }
    for track in &response.local {
        out.push_str(&format!("  {}\n", format_track(track)));
    }
    out
}

pub fn format_stations(stations: &[Station]) -> String {
    if stations.is_empty() {
        return "No stations available.\n".to_string();
    }
    stations
        .iter()
        .map(|station| format!(" {} — {}\n", station.id, station.name))
        .collect()
}

pub fn format_playlists(playlists: &[PlaylistSummary]) -> String {
    if playlists.is_empty() {
        return "No playlists found.\n".to_string();
    }
    playlists
        .iter()
        .map(|p| format!(" {} / {} — {}\n", p.uid, p.kind, p.title))
        .collect()
}

pub fn format_artists(artists: &[ArtistSummary]) -> String {
    if artists.is_empty() {
        return "No artists found.\n".to_string();
    }
    artists
        .iter()
        .map(|a| format!(" {} — {}\n", a.id, a.name))
        .collect()
}

pub fn format_albums(albums: &[AlbumSummary]) -> String {
    if albums.is_empty() {
        return "No albums found.\n".to_string();
    }
    albums
        .iter()
        .map(|a| format!(" {} — {}\n", a.id, a.title))
        .collect()
}

pub fn format_auth(value: &Value) -> String {
    let configured = value
        .get("configured")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let source = value
        .get("source")
        .and_then(Value::as_str)
        .unwrap_or("none");
    let token_path = value
        .get("tokenPath")
        .and_then(Value::as_str)
        .unwrap_or("(unknown)");
    let mut out = String::new();
    out.push_str(&format!(
        "Yandex Music: {}\n",
        if configured {
            "configured"
        } else {
            "not configured"
        }
    ));
    out.push_str(&format!("Source:       {source}\n"));
    out.push_str(&format!("Token file:   {token_path}\n"));
    if let Some(removed) = value.get("removed").and_then(Value::as_bool) {
        out.push_str(&format!("Removed file: {removed}\n"));
    }
    out
}

pub fn pretty_json(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

pub fn print_stdout(text: &str) {
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(text.as_bytes());
    let _ = stdout.flush();
}

/// Parse a seek position given as `m:ss`, `h:mm:ss`, plain seconds, or values with `s`/`ms` suffixes.
pub fn parse_position(input: &str) -> Option<u64> {
    let text = input.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(raw) = text.strip_suffix("ms") {
        let value: f64 = raw.trim().parse().ok()?;
        return (value >= 0.0 && value.is_finite()).then_some(value.round() as u64);
    }
    if let Some(raw) = text.strip_suffix('s') {
        let value: f64 = raw.trim().parse().ok()?;
        return (value >= 0.0 && value.is_finite()).then_some((value * 1000.0).round() as u64);
    }
    if text.contains(':') {
        let parts: Vec<&str> = text.split(':').collect();
        if parts.len() > 3 {
            return None;
        }
        let mut seconds = 0.0_f64;
        for (index, part) in parts.iter().enumerate() {
            let value: f64 = part.trim().parse().ok()?;
            if value < 0.0 || !value.is_finite() {
                return None;
            }
            let remaining = parts.len() - 1 - index;
            seconds += value * 60_f64.powi(remaining as i32);
        }
        return Some((seconds * 1000.0).round() as u64);
    }
    let value: f64 = text.parse().ok()?;
    (value >= 0.0 && value.is_finite()).then_some((value * 1000.0).round() as u64)
}

fn format_unix_time(ms: u64) -> String {
    let duration = SystemTime::UNIX_EPOCH
        .checked_add(std::time::Duration::from_millis(ms))
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok());
    let seconds = duration.map(|d| d.as_secs()).unwrap_or(0);
    let hours = (seconds / 3600) % 24;
    let minutes = (seconds / 60) % 60;
    let secs = seconds % 60;
    format!("{hours:02}:{minutes:02}:{secs:02} UTC")
}

/// Opens an HTTPS URL in the user's default browser.
/// Returns whether a launcher process could be spawned.
pub fn open_browser(url: &str) -> bool {
    if !url.starts_with("https://") {
        return false;
    }
    use std::process::{Command, Stdio};
    #[cfg(all(unix, not(target_os = "macos")))]
    let spawned = Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .or_else(|_| {
            Command::new("gio")
                .arg("open")
                .arg(url)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
        });
    #[cfg(target_os = "macos")]
    let spawned = Command::new("open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    #[cfg(windows)]
    let spawned = Command::new("cmd")
        .args(["/C", "start", "", url])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    match spawned {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            true
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_seek_positions() {
        assert_eq!(parse_position("90"), Some(90_000));
        assert_eq!(parse_position("1:30"), Some(90_000));
        assert_eq!(parse_position("1:00:00"), Some(3_600_000));
        assert_eq!(parse_position("2.5s"), Some(2_500));
        assert_eq!(parse_position("1500ms"), Some(1_500));
        assert_eq!(parse_position("-1"), None);
        assert_eq!(parse_position("abc"), None);
    }
}
