use std::path::{Path, PathBuf};

use async_trait::async_trait;

use crate::audio::probe_duration_ms;
use crate::error::{Result, RumpError};
use crate::model::{StreamSource, Track};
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
}
