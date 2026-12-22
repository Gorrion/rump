use std::path::Path;

use crate::error::Result;
use crate::model::{HistoryEntry, Track};
use crate::settings::atomic_write;
use crate::util::now_ms;

pub const MAX_HISTORY_ENTRIES: usize = 500;

#[derive(Debug, Default, Clone)]
pub struct History {
    entries: Vec<HistoryEntry>,
}

impl History {
    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(raw) => match serde_json::from_str::<Vec<HistoryEntry>>(&raw) {
                Ok(mut entries) => {
                    entries.truncate(MAX_HISTORY_ENTRIES);
                    Self { entries }
                }
                Err(err) => {
                    tracing::warn!(path = %path.display(), error = %err, "invalid history file, starting empty");
                    Self::default()
                }
            },
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let bytes = serde_json::to_vec(&self.entries)?;
        atomic_write(path, &bytes)
    }

    /// Record a played track at the front of the history.
    /// Returns `true` when the history changed.
    pub fn record(&mut self, track: &Track) -> bool {
        if track.id.is_empty() {
            return false;
        }
        let entry = HistoryEntry {
            track: track.clone(),
            played_at_ms: now_ms(),
        };
        if self
            .entries
            .first()
            .is_some_and(|first| first.track.id == entry.track.id)
        {
            self.entries[0] = entry;
        } else {
            self.entries.insert(0, entry);
            self.entries.truncate(MAX_HISTORY_ENTRIES);
        }
        true
    }

    pub fn clear(&mut self) -> bool {
        let changed = !self.entries.is_empty();
        self.entries.clear();
        changed
    }

    pub fn entries(&self) -> &[HistoryEntry] {
        &self.entries
    }

    pub fn into_entries(self) -> Vec<HistoryEntry> {
        self.entries
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{TrackData, TrackSource};
    use std::path::PathBuf;

    fn track(id: &str) -> Track {
        Track::from(TrackData {
            id: id.to_string(),
            title: format!("Title {id}"),
            artists: vec!["Artist".into()],
            artist_id: None,
            album: None,
            album_id: None,
            duration_ms: 1000,
            cover_url: None,
            source: TrackSource::Local {
                path: PathBuf::from(format!("/tmp/{id}.mp3")),
            },
        })
    }

    #[test]
    fn dedupes_consecutive_and_caps() {
        let mut history = History::default();
        assert!(history.record(&track("a")));
        assert!(history.record(&track("a")));
        assert_eq!(history.entries().len(), 1);
        assert!(history.record(&track("b")));
        assert_eq!(history.entries().len(), 2);
        for i in 0..MAX_HISTORY_ENTRIES + 10 {
            history.record(&track(&format!("t{i}")));
        }
        assert_eq!(history.entries().len(), MAX_HISTORY_ENTRIES);
        assert_eq!(
            history.entries()[0].track.id,
            format!("t{}", MAX_HISTORY_ENTRIES + 9)
        );
    }

    #[test]
    fn round_trips_through_disk() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("history.json");
        let mut history = History::default();
        history.record(&track("a"));
        history.save(&path).expect("save");
        let loaded = History::load(&path);
        assert_eq!(loaded.entries().len(), 1);
        assert_eq!(loaded.entries()[0].track.id, "a");
    }
}
