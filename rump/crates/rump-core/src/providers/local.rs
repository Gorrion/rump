use std::fs::File;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::{MetadataOptions, StandardTagKey, Value as MetaValue};
use symphonia::core::probe::Hint;

use crate::audio::probe_duration_ms;
use crate::error::{Result, RumpError};
use crate::model::{StreamSource, Track, TrackSource};
use crate::providers::MusicProvider;
use crate::util::is_audio_path;

const MAX_SCAN_DEPTH: usize = 8;
const MAX_SCAN_FILES: usize = 5000;
const DEFAULT_SEARCH_LIMIT: usize = 300;

/// Local filesystem provider: resolves local paths and browses configured music directories.
#[derive(Debug, Clone, Default)]
pub struct LocalProvider {
    dirs: Vec<PathBuf>,
}

impl LocalProvider {
    pub fn new(dirs: Vec<PathBuf>) -> Self {
        Self {
            dirs: dirs
                .into_iter()
                .filter(|dir| !dir.as_os_str().is_empty())
                .collect(),
        }
    }

    pub fn dirs(&self) -> &[PathBuf] {
        &self.dirs
    }

    pub fn track_from_path(path: &Path) -> Track {
        let title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Unknown")
            .to_string();
        let duration_ms = probe_duration_ms(path).unwrap_or(0);
        Track::local(path.to_path_buf(), title, duration_ms)
    }

    /// Expand explicit files/directories into local tracks (directories are walked recursively).
    pub fn tracks_from_paths(&self, paths: &[PathBuf], limit: usize) -> Vec<Track> {
        let mut files = Vec::new();
        for path in paths {
            if path.is_dir() {
                collect_audio_files(path, 0, &mut files);
            } else if path.is_file() && is_audio_path(path) {
                files.push(path.clone());
            }
            if files.len() >= MAX_SCAN_FILES {
                break;
            }
        }
        let mut seen = std::collections::HashSet::new();
        let mut tracks = Vec::new();
        for path in files {
            if !seen.insert(path.clone()) {
                continue;
            }
            tracks.push(Self::track_from_path(&path));
            if tracks.len() >= limit.max(1) {
                break;
            }
        }
        tracks
    }

    /// Search local music directories. An empty query lists everything (up to `limit`).
    pub fn search(&self, query: &str, limit: Option<usize>) -> Vec<Track> {
        let limit = limit.unwrap_or(DEFAULT_SEARCH_LIMIT).max(1);
        let needle = query.trim().to_lowercase();
        let mut paths = Vec::new();
        for dir in &self.dirs {
            collect_audio_files(dir, 0, &mut paths);
            if paths.len() >= MAX_SCAN_FILES {
                break;
            }
        }
        let mut seen = std::collections::HashSet::new();
        let mut tracks = Vec::new();
        for path in paths {
            if !seen.insert(path.clone()) {
                continue;
            }
            if !needle.is_empty() {
                let haystack = path.to_string_lossy().to_lowercase();
                if !haystack.contains(&needle) {
                    continue;
                }
            }
            if !path.is_file() {
                continue;
            }
            tracks.push(Self::track_from_path(&path));
            if tracks.len() >= limit {
                break;
            }
        }
        tracks
    }
}

fn collect_audio_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > MAX_SCAN_DEPTH || out.len() >= MAX_SCAN_FILES {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| !name.starts_with('.'))
        })
        .collect();
    children.sort();
    for path in children {
        if out.len() >= MAX_SCAN_FILES {
            return;
        }
        if path.is_dir() {
            collect_audio_files(&path, depth + 1, out);
        } else if is_audio_path(&path) {
            out.push(path);
        }
    }
}

#[async_trait]
impl MusicProvider for LocalProvider {
    fn id(&self) -> &'static str {
        "local"
    }

    fn is_configured(&self) -> bool {
        !self.dirs.is_empty()
    }

    async fn resolve(&self, track: &Track) -> Result<StreamSource> {
        match &track.source {
            crate::model::TrackSource::Local { path } => {
                if !path.is_file() {
                    return Err(RumpError::NotFound(format!(
                        "local file not found: {}",
                        path.display()
                    )));
                }
                Ok(StreamSource::Local(path.clone()))
            }
            _ => Err(RumpError::Unsupported(
                "local provider can only resolve local tracks".into(),
            )),
        }
    }

    async fn search_tracks(&self, query: &str) -> Result<Vec<Track>> {
        Ok(self.search(query, None))
    }

    async fn lyrics(&self, track: &Track) -> Result<Option<String>> {
        let TrackSource::Local { path } = &track.source else {
            return Ok(None);
        };
        Ok(read_local_lyrics(path))
    }
}

/// Read lyrics from a sidecar `.lrc`/`.txt` file, falling back to embedded metadata tags.
pub fn read_local_lyrics(path: &Path) -> Option<String> {
    for ext in ["lrc", "LRC", "txt", "TXT"] {
        let sidecar = path.with_extension(ext);
        if sidecar == path {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&sidecar) else {
            continue;
        };
        let cleaned = if ext.eq_ignore_ascii_case("lrc") {
            clean_lrc(&raw)
        } else {
            raw
        };
        if let Some(text) = normalize_lyrics(&cleaned) {
            return Some(text);
        }
    }
    read_embedded_lyrics(path)
}

fn read_embedded_lyrics(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .ok()?;
    let mut format = probed.format;
    let mut metadata = format.metadata();
    let revision = metadata.skip_to_latest()?;
    for tag in revision.tags() {
        let is_lyrics = tag.std_key == Some(StandardTagKey::Lyrics)
            || tag.key.to_ascii_lowercase().contains("lyric")
            || tag.key.eq_ignore_ascii_case("USLT");
        if !is_lyrics {
            continue;
        }
        let MetaValue::String(raw) = &tag.value else {
            continue;
        };
        if let Some(text) = normalize_lyrics(raw) {
            return Some(text);
        }
    }
    None
}

/// Drop LRC metadata tags while preserving `[mm:ss.xx]` timestamps and lyric text.
pub fn clean_lrc(raw: &str) -> String {
    let mut lines = Vec::new();
    for line in raw.lines() {
        let mut rest = line.trim();
        let mut timestamps = String::new();
        while rest.starts_with('[') {
            let Some(end) = rest.find(']') else {
                break;
            };
            let content = &rest[1..end];
            if is_lrc_timestamp(content) {
                timestamps.push_str(&rest[..=end]);
                rest = rest[end + 1..].trim_start();
            } else if is_lrc_metadata(content) {
                rest = rest[end + 1..].trim_start();
            } else {
                break;
            }
        }
        let text = rest.trim_end();
        if text.is_empty() {
            continue;
        }
        if timestamps.is_empty() {
            lines.push(text.to_string());
        } else {
            lines.push(format!("{timestamps}{text}"));
        }
    }
    lines.join("\n")
}

fn is_lrc_timestamp(content: &str) -> bool {
    content
        .trim()
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit())
}

fn is_lrc_metadata(content: &str) -> bool {
    let content = content.trim();
    if content.is_empty() {
        return false;
    }
    let lower = content.to_ascii_lowercase();
    let Some((key, _)) = lower.split_once(':') else {
        return false;
    };
    matches!(
        key.trim(),
        "ar" | "al" | "ti" | "by" | "offset" | "re" | "ve" | "length" | "au" | "lyricist"
    )
}

fn normalize_lyrics(text: &str) -> Option<String> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches_music_dirs_and_skips_hidden() {
        let dir = tempfile::tempdir().expect("tempdir");
        let nested = dir.path().join("album");
        std::fs::create_dir_all(&nested).expect("create nested dir");
        std::fs::write(dir.path().join("alpha.mp3"), b"not really audio").expect("write");
        std::fs::write(nested.join("beta.flac"), b"not really audio").expect("write");
        std::fs::write(nested.join("notes.txt"), b"text").expect("write");
        let hidden = dir.path().join(".hidden");
        std::fs::create_dir_all(&hidden).expect("create hidden dir");
        std::fs::write(hidden.join("secret.mp3"), b"x").expect("write");

        let provider = LocalProvider::new(vec![dir.path().to_path_buf()]);
        let all = provider.search("", None);
        assert_eq!(all.len(), 2);
        assert!(all.iter().all(|t| !t.title.contains("secret")));

        let filtered = provider.search("BETA", None);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].title, "beta");
    }

    #[tokio::test]
    async fn resolves_existing_local_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("song.mp3");
        std::fs::write(&path, b"x").expect("write");
        let provider = LocalProvider::default();
        let track = Track::local(path.clone(), "song", 0);
        let source = provider.resolve(&track).await.expect("resolve");
        assert_eq!(source, StreamSource::Local(path));
    }

    #[tokio::test]
    async fn reads_lrc_sidecar_lyrics() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("song.mp3");
        std::fs::write(&path, b"not really audio").expect("write audio");
        std::fs::write(
            dir.path().join("song.lrc"),
            "[ar:Artist]\n[00:01.00]First line\n[00:05.50][00:09.00]Second line\n[Chorus]\n",
        )
        .expect("write lrc");
        let provider = LocalProvider::default();
        let track = Track::local(path, "song", 0);
        let lyrics = provider.lyrics(&track).await.expect("lyrics");
        assert_eq!(
            lyrics.as_deref(),
            Some("[00:01.00]First line\n[00:05.50][00:09.00]Second line\n[Chorus]")
        );
    }

    #[test]
    fn cleans_lrc_metadata_while_preserving_timestamps_and_sections() {
        assert_eq!(
            clean_lrc("[ti:Song]\n[00:10.12]Hello\n[Chorus] sing\n[00:20]World"),
            "[00:10.12]Hello\n[Chorus] sing\n[00:20]World"
        );
        assert_eq!(
            clean_lrc("[ar:Artist]\n[offset:250]\n[00:01.00]First"),
            "[00:01.00]First"
        );
        assert_eq!(clean_lrc("[ar:Only metadata]"), "");
    }
}
