use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::model::{Track, TrackSource};
use crate::settings::atomic_write;

/// Persisted list of Yandex tracks the user disliked.
///
/// Disliked tracks are kept out of generated Wave/radio queues regardless of
/// what the provider returns, and back the `Disliked` playlist in the UI.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DislikedTracks {
    entries: Vec<DislikedEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
enum DislikedEntry {
    Track(Track),
    LegacyId(String),
}

impl DislikedTracks {
    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(raw) => match serde_json::from_str::<Vec<DislikedEntry>>(&raw) {
                Ok(entries) => {
                    let mut disliked = Self::default();
                    for entry in entries {
                        match entry {
                            DislikedEntry::Track(track) => {
                                disliked.insert_track(&track);
                            }
                            DislikedEntry::LegacyId(id) => {
                                disliked.insert_legacy(&id);
                            }
                        }
                    }
                    disliked
                }
                Err(err) => {
                    tracing::warn!(
                        path = %path.display(),
                        error = %err,
                        "invalid disliked tracks file, starting empty"
                    );
                    Self::default()
                }
            },
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(&self.entries)?;
        atomic_write(path, &bytes)
    }

    fn insert_legacy(&mut self, id: &str) -> bool {
        let id = id.trim();
        if id.is_empty() || self.contains(id) {
            return false;
        }
        self.entries.push(DislikedEntry::LegacyId(id.to_string()));
        true
    }

    /// Returns `true` when the track was not already present.
    pub fn insert_track(&mut self, track: &Track) -> bool {
        let Some(id) = yandex_id(track) else {
            return false;
        };
        if self.contains(id) {
            return false;
        }
        self.entries.push(DislikedEntry::Track(track.clone()));
        true
    }

    /// Replaces the stored entries with the given tracks. Returns `true` when changed.
    pub fn replace_tracks(&mut self, tracks: &[Track]) -> bool {
        let mut replacement = Self::default();
        for track in tracks {
            replacement.insert_track(track);
        }
        if replacement.entries == self.entries {
            return false;
        }
        *self = replacement;
        true
    }

    /// Removes a track by its Yandex id. Returns `true` when it was present.
    pub fn remove(&mut self, track_id: &str) -> bool {
        let track_id = track_id.trim();
        let before = self.entries.len();
        self.entries.retain(|entry| match entry {
            DislikedEntry::Track(track) => yandex_id(track) != Some(track_id),
            DislikedEntry::LegacyId(id) => id != track_id,
        });
        self.entries.len() != before
    }

    pub fn contains(&self, track_id: &str) -> bool {
        let track_id = track_id.trim();
        self.entries.iter().any(|entry| match entry {
            DislikedEntry::Track(track) => yandex_id(track) == Some(track_id),
            DislikedEntry::LegacyId(id) => id == track_id,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Yandex track ids of every disliked entry, in insertion order.
    pub fn yandex_ids(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter_map(|entry| match entry {
                DislikedEntry::Track(track) => yandex_id(track).map(str::to_string),
                DislikedEntry::LegacyId(id) => Some(id.clone()),
            })
            .collect()
    }

    /// Persisted track records; legacy ids without metadata are skipped.
    pub fn tracks(&self) -> Vec<Track> {
        self.entries
            .iter()
            .filter_map(|entry| match entry {
                DislikedEntry::Track(track) => Some(track.clone()),
                DislikedEntry::LegacyId(_) => None,
            })
            .collect()
    }

    /// Legacy ids that still need provider metadata before they can be played.
    pub fn legacy_ids(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter_map(|entry| match entry {
                DislikedEntry::LegacyId(id) => Some(id.clone()),
                DislikedEntry::Track(_) => None,
            })
            .collect()
    }

    /// Replaces legacy id entries with resolved tracks from the provider.
    /// Returns `true` when at least one entry was upgraded.
    pub fn resolve_legacy(&mut self, tracks: &[Track]) -> bool {
        let mut changed = false;
        for entry in &mut self.entries {
            let DislikedEntry::LegacyId(id) = entry else {
                continue;
            };
            let Some(track) = tracks
                .iter()
                .find(|track| yandex_id(track) == Some(id.as_str()))
            else {
                continue;
            };
            *entry = DislikedEntry::Track(track.clone());
            changed = true;
        }
        changed
    }
}

fn yandex_id(track: &Track) -> Option<&str> {
    match &track.source {
        TrackSource::Yandex { track_id } => Some(track_id.as_str()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str) -> Track {
        Track::yandex(
            id,
            format!("Song {id}"),
            vec!["Artist".into()],
            None,
            None,
            None,
            1000,
            None,
        )
    }

    #[test]
    fn dedupes_and_round_trips_through_disk() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("disliked_tracks.json");

        let mut disliked = DislikedTracks::default();
        assert!(disliked.insert_track(&track("101")));
        assert!(!disliked.insert_track(&track("101")));
        assert!(disliked.insert_track(&track("202")));
        assert!(!disliked.insert_track(&Track::local(Path::new("/tmp/a.mp3").into(), "Local", 0)));
        assert!(disliked.contains("101"));
        assert!(disliked.contains("202"));
        assert!(!disliked.is_empty());
        assert_eq!(disliked.tracks(), vec![track("101"), track("202")]);
        assert_eq!(disliked.yandex_ids(), vec!["101", "202"]);

        disliked.save(&path).expect("save");
        let loaded = DislikedTracks::load(&path);
        assert_eq!(loaded, disliked);
    }

    #[test]
    fn removes_entries_by_yandex_id() {
        let mut disliked = DislikedTracks::default();
        assert!(disliked.insert_track(&track("101")));
        assert!(disliked.insert_track(&track("202")));
        assert!(disliked.remove("101"));
        assert!(!disliked.remove("101"));
        assert!(!disliked.contains("101"));
        assert!(disliked.contains("202"));
        assert_eq!(disliked.yandex_ids(), vec!["202"]);
    }

    #[test]
    fn loads_legacy_id_lists_and_resolves_them() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("disliked_tracks.json");
        std::fs::write(&path, br#"["101", " 202 ", "", "101"]"#).expect("write legacy");

        let mut loaded = DislikedTracks::load(&path);
        assert_eq!(loaded.legacy_ids(), vec!["101", "202"]);
        assert!(loaded.tracks().is_empty());
        assert!(loaded.contains("202"));

        assert!(loaded.resolve_legacy(&[track("101"), track("202")]));
        assert!(!loaded.resolve_legacy(&[track("101")]));
        assert!(loaded.legacy_ids().is_empty());
        assert_eq!(loaded.tracks(), vec![track("101"), track("202")]);
    }

    #[test]
    fn invalid_or_missing_file_starts_empty() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("disliked_tracks.json");
        assert!(DislikedTracks::load(&path).is_empty());

        std::fs::write(&path, b"not json").expect("write invalid");
        assert!(DislikedTracks::load(&path).is_empty());
    }
}
