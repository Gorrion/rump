use serde::{Deserialize, Serialize};

use super::*;

/// Persisted playback position for the last song played from a user playlist.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct SavedPlayback {
    #[serde(default)]
    pub queue: QueueSnapshot,
    #[serde(default)]
    pub queue_playlist: Option<PlaylistOrigin>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub track: Option<Track>,
    #[serde(default)]
    pub position_ms: u64,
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

    /// Restores the saved user-playlist track into `state`; returns the position to set.
    pub(super) fn restore_into(self, state: &mut State) -> Option<u64> {
        let track = self.track?;
        let playlist = self.queue_playlist?;
        let tracks = if self.queue.tracks.is_empty() {
            vec![track.clone()]
        } else {
            self.queue.tracks
        };
        let (tracks, index) = match tracks.iter().position(|entry| entry.id == track.id) {
            Some(index) => (tracks, index),
            None => (vec![track.clone()], 0),
        };
        let mut queue = Queue::new();
        queue.set(tracks, Some(index));
        let duration = track.duration_ms;
        let position = if duration > 0 {
            self.position_ms.min(duration)
        } else {
            self.position_ms
        };
        state.queue = queue;
        state.queue_playlist = Some(playlist);
        state.transient = None;
        state.current = Some(track);
        state.source = self.source.or_else(|| Some("playlist".into()));
        state.status = PlaybackStatus::Paused;
        state.resume_ms = Some(position);
        Some(position)
    }
}

impl Inner {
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
                queue: state.queue.snapshot(),
                queue_playlist: state.queue_playlist.clone(),
                source: state.source.clone(),
                track: Some(track),
                position_ms: self.progress.position_ms(),
            }
        };
        if let Err(err) = saved.save(&self.paths.last_playback_path()) {
            tracing::warn!(error = %err, "failed to save last playback");
        }
    }
}
