use std::collections::BTreeSet;
use std::path::Path;

use crate::error::Result;
use crate::settings::atomic_write;

/// Persisted set of Yandex track ids the user disliked.
///
/// Disliked tracks are kept out of generated Wave/radio queues regardless of
/// what the provider returns.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DislikedTracks {
    ids: BTreeSet<String>,
}

impl DislikedTracks {
    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(raw) => match serde_json::from_str::<Vec<String>>(&raw) {
                Ok(ids) => Self {
                    ids: ids
                        .into_iter()
                        .map(|id| id.trim().to_string())
                        .filter(|id| !id.is_empty())
                        .collect(),
                },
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
        let ids: Vec<&String> = self.ids.iter().collect();
        let bytes = serde_json::to_vec_pretty(&ids)?;
        atomic_write(path, &bytes)
    }

    /// Returns `true` when the id was not already present.
    pub fn insert(&mut self, id: impl AsRef<str>) -> bool {
        let id = id.as_ref().trim();
        if id.is_empty() {
            return false;
        }
        self.ids.insert(id.to_string())
    }

    pub fn contains(&self, id: &str) -> bool {
        self.ids.contains(id)
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedupes_and_round_trips_through_disk() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("disliked_tracks.json");

        let mut disliked = DislikedTracks::default();
        assert!(disliked.insert("101"));
        assert!(!disliked.insert("101"));
        assert!(disliked.insert(" 202 "));
        assert!(!disliked.insert("   "));
        assert!(disliked.contains("101"));
        assert!(disliked.contains("202"));
        assert!(!disliked.is_empty());

        disliked.save(&path).expect("save");
        let loaded = DislikedTracks::load(&path);
        assert_eq!(loaded, disliked);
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
