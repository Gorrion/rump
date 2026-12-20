use std::path::{Path, PathBuf};

use rump_core::Paths;
use rump_core::settings::atomic_write;
use serde::{Deserialize, Serialize};

/// Playlist selected in the Yandex service dropdown (also persisted between runs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SelectedPlaylist {
    MyWave,
    Liked,
    User {
        uid: String,
        kind: String,
        title: String,
    },
}

impl SelectedPlaylist {
    pub fn title(&self) -> &str {
        match self {
            Self::MyWave => "My Wave",
            Self::Liked => "Liked",
            Self::User { title, .. } => title,
        }
    }
}

/// UI-owned preferences kept separate from core `settings.json` so daemon saves cannot clobber them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiState {
    pub last_playlist: Option<SelectedPlaylist>,
}

impl UiState {
    pub fn path() -> PathBuf {
        Paths::resolve().config_dir.join("ui-state.json")
    }

    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(raw) => match serde_json::from_str(&raw) {
                Ok(state) => state,
                Err(err) => {
                    tracing::warn!(
                        path = %path.display(),
                        error = %err,
                        "invalid UI state file, using defaults"
                    );
                    Self::default()
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(err) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %err,
                    "failed to read UI state, using defaults"
                );
                Self::default()
            }
        }
    }

    pub fn save(&self, path: &Path) -> rump_core::Result<()> {
        let bytes = serde_json::to_vec_pretty(self)?;
        atomic_write(path, &bytes)
    }

    pub fn set_last_playlist(&mut self, path: &Path, playlist: Option<SelectedPlaylist>) {
        if self.last_playlist == playlist {
            return;
        }
        self.last_playlist = playlist;
        if let Err(err) = self.save(path) {
            tracing::warn!(
                path = %path.display(),
                error = %err,
                "failed to save UI state"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_through_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("ui-state.json");
        let mut state = UiState::default();
        assert_eq!(state.last_playlist, None);

        let liked = SelectedPlaylist::Liked;
        state.set_last_playlist(&path, Some(liked.clone()));
        assert_eq!(UiState::load(&path).last_playlist, Some(liked));

        let user = SelectedPlaylist::User {
            uid: "123".into(),
            kind: "7".into(),
            title: "Road trip".into(),
        };
        state.set_last_playlist(&path, Some(user.clone()));
        let loaded = UiState::load(&path);
        assert_eq!(loaded.last_playlist, Some(user));

        state.set_last_playlist(&path, None);
        assert_eq!(UiState::load(&path).last_playlist, None);
    }

    #[test]
    fn missing_or_invalid_file_uses_defaults() {
        let dir = tempfile::tempdir().expect("temp dir");
        assert_eq!(
            UiState::load(&dir.path().join("missing.json")),
            UiState::default()
        );

        let path = dir.path().join("broken.json");
        std::fs::write(&path, "not json").expect("write");
        assert_eq!(UiState::load(&path), UiState::default());
    }

    #[test]
    fn selected_playlist_titles() {
        assert_eq!(SelectedPlaylist::MyWave.title(), "My Wave");
        assert_eq!(SelectedPlaylist::Liked.title(), "Liked");
        assert_eq!(
            SelectedPlaylist::User {
                uid: "1".into(),
                kind: "2".into(),
                title: "Focus".into(),
            }
            .title(),
            "Focus"
        );
    }
}
