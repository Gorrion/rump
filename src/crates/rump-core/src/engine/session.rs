use serde::{Deserialize, Serialize};

use super::*;

fn is_external_queue_source(source: Option<&str>) -> bool {
    matches!(source, Some("chart") | Some("song-list"))
}

/// Persisted playback position for the last song played from a user playlist.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct SavedPlayback {
    #[serde(default)]
    pub queue_playlist: Option<PlaylistOrigin>,
    #[serde(default)]
    pub track: Option<Track>,
    #[serde(default)]
    pub position_ms: u64,
}

/// Locally persisted external queue (charts, MCP song lists) so it can be
/// restored on the next daemon start without re-fetching or re-matching.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct SavedQueue {
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub current_index: Option<usize>,
    #[serde(default)]
    pub position_ms: u64,
}

pub(super) struct RestoredQueue {
    pub source: String,
    pub title: Option<String>,
    pub tracks: Vec<Track>,
    pub current_index: Option<usize>,
    pub current: Option<(usize, Track, u64)>,
}

impl SavedQueue {
    pub(super) fn load(path: &std::path::Path) -> Option<Self> {
        let raw = match std::fs::read_to_string(path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "failed to read saved queue");
                return None;
            }
        };
        match serde_json::from_str::<Self>(&raw) {
            Ok(saved) => Some(saved),
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "invalid saved queue file");
                None
            }
        }
    }

    pub(super) fn save(&self, path: &std::path::Path) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(self)?;
        crate::settings::atomic_write(path, &bytes)
    }

    pub(super) fn into_restored(self) -> Option<RestoredQueue> {
        let source = self.source?;
        if !is_external_queue_source(Some(&source)) || self.tracks.is_empty() {
            return None;
        }
        let current = self.current_index.and_then(|index| {
            let track = self.tracks.get(index)?;
            track.is_playable().then(|| {
                let duration = track.duration_ms;
                let position = if duration > 0 {
                    self.position_ms.min(duration)
                } else {
                    self.position_ms
                };
                (index, track.clone(), position)
            })
        });
        Some(RestoredQueue {
            source,
            title: self.title,
            tracks: self.tracks,
            current_index: self.current_index,
            current,
        })
    }
}

impl SavedPlayback {
    pub(super) fn load(path: &std::path::Path) -> Option<Self> {
        let raw = match std::fs::read_to_string(path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "failed to read last playback");
                return None;
            }
        };
        match serde_json::from_str::<Self>(&raw) {
            Ok(saved) => Some(saved),
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "invalid last playback file");
                None
            }
        }
    }

    pub(super) fn save(&self, path: &std::path::Path) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(self)?;
        crate::settings::atomic_write(path, &bytes)
    }

    /// Restores the saved track when loading the user playlist it belongs to.
    pub(super) fn restore_for_tracks(
        self,
        tracks: &[Track],
        playlist: &PlaylistOrigin,
    ) -> Option<(usize, Track, u64)> {
        if self.queue_playlist.as_ref() != Some(playlist) {
            return None;
        }
        let track = self.track?;
        let index = tracks.iter().position(|entry| entry.id == track.id)?;
        let track = tracks[index].clone();
        let duration = track.duration_ms;
        let position = if duration > 0 {
            self.position_ms.min(duration)
        } else {
            self.position_ms
        };
        Some((index, track, position))
    }
}

impl State {
    pub(super) fn restore_saved_queue(&mut self, restored: RestoredQueue) -> Option<u64> {
        let (index, current, position) = match restored.current {
            Some((index, track, position)) => (Some(index), Some(track), Some(position)),
            None => (restored.current_index, None, None),
        };
        self.transient = None;
        self.queue.set(restored.tracks, index);
        self.source = Some(restored.source);
        self.queue_title = restored.title;
        self.queue_playlist = None;
        self.status = if current.is_some() {
            PlaybackStatus::Paused
        } else {
            PlaybackStatus::Stopped
        };
        self.current = current;
        self.resume_ms = position;
        self.reset_shuffle_for_active();
        position
    }
}

impl Inner {
    pub(super) fn take_pending_playback(&self) -> Option<SavedPlayback> {
        lock(&self.pending_playback).take()
    }

    pub(super) fn clear_pending_playback(&self) {
        lock(&self.pending_playback).take();
    }

    /// Persists the current song and position when playing from a user playlist.
    pub(super) fn persist_last_playback(&self) {
        if !lock(&self.settings).remember_last_played {
            return;
        }
        let saved = {
            let state = self.lock_state();
            if state.transient.is_some() || state.queue_playlist.is_none() {
                return;
            }
            let Some(track) = state.current.clone() else {
                return;
            };
            SavedPlayback {
                queue_playlist: state.queue_playlist.clone(),
                track: Some(track),
                position_ms: self.progress.position_ms(),
            }
        };
        if let Err(err) = saved.save(&self.paths.last_playback_path()) {
            tracing::warn!(error = %err, "failed to save last playback");
        }
    }

    pub(super) fn save_external_queue(&self) {
        if !lock(&self.settings).remember_last_played {
            return;
        }
        let saved = {
            let state = self.lock_state();
            if state.transient.is_some() || !is_external_queue_source(state.source.as_deref()) {
                return;
            }
            if state.queue.is_empty() {
                None
            } else {
                let position_ms = if state.current.is_some() {
                    self.progress.position_ms()
                } else {
                    0
                };
                Some(SavedQueue {
                    source: state.source.clone(),
                    title: state.queue_title.clone(),
                    tracks: state.queue.tracks().to_vec(),
                    current_index: state.queue.current_index(),
                    position_ms,
                })
            }
        };
        match saved {
            Some(saved) => {
                if let Err(err) = saved.save(&self.paths.last_queue_path()) {
                    tracing::warn!(error = %err, "failed to save queue");
                }
            }
            None => self.clear_saved_queue(),
        }
    }

    pub(super) fn clear_saved_queue(&self) {
        match std::fs::remove_file(self.paths.last_queue_path()) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => tracing::warn!(error = %err, "failed to remove saved queue"),
        }
    }

    pub(super) fn sync_saved_queue(&self) {
        let external = {
            let state = self.lock_state();
            is_external_queue_source(state.source.as_deref())
        };
        if external {
            self.save_external_queue();
        } else {
            self.clear_saved_queue();
        }
    }
}
