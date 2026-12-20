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

/// Minimum and maximum inner window size persisted across runs (matches the
/// `ViewportBuilder` min size and keeps restored values sane).
pub const MIN_WINDOW_WIDTH: f32 = 300.0;
pub const MIN_WINDOW_HEIGHT: f32 = 64.0;
pub const MAX_WINDOW_WIDTH: f32 = 2000.0;
pub const MAX_WINDOW_HEIGHT: f32 = 1600.0;
pub const DEFAULT_WINDOW_WIDTH: f32 = 340.0;
pub const DEFAULT_WINDOW_HEIGHT: f32 = 700.0;

/// Clamp a window size to sane bounds, falling back to defaults for non-finite input.
pub fn clamp_window_size(width: f32, height: f32) -> [f32; 2] {
    let width = if width.is_finite() {
        width.clamp(MIN_WINDOW_WIDTH, MAX_WINDOW_WIDTH)
    } else {
        DEFAULT_WINDOW_WIDTH
    };
    let height = if height.is_finite() {
        height.clamp(MIN_WINDOW_HEIGHT, MAX_WINDOW_HEIGHT)
    } else {
        DEFAULT_WINDOW_HEIGHT
    };
    [width, height]
}

/// UI-owned preferences kept separate from core `settings.json` so daemon saves cannot clobber them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiState {
    pub last_playlist: Option<SelectedPlaylist>,
    /// Last persisted inner window width in points.
    pub window_width: Option<f32>,
    /// Last persisted inner window height in points.
    pub window_height: Option<f32>,
    /// Whether the equalizer widget was visible.
    pub show_eq: bool,
}

impl UiState {
    pub fn path() -> PathBuf {
        Paths::resolve().config_dir.join("ui-state.json")
    }

    /// Saved window size clamped to sane bounds, using the default size for missing values.
    pub fn window_size_or_default(&self) -> [f32; 2] {
        clamp_window_size(
            self.window_width.unwrap_or(DEFAULT_WINDOW_WIDTH),
            self.window_height.unwrap_or(DEFAULT_WINDOW_HEIGHT),
        )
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

    /// Clamp and persist the window size. Returns `true` when the stored value changed.
    pub fn set_window_size(&mut self, path: &Path, width: f32, height: f32) -> bool {
        if !width.is_finite() || !height.is_finite() {
            return false;
        }
        let [width, height] = clamp_window_size(width, height);
        if self.window_width == Some(width) && self.window_height == Some(height) {
            return false;
        }
        self.window_width = Some(width);
        self.window_height = Some(height);
        if let Err(err) = self.save(path) {
            tracing::warn!(
                path = %path.display(),
                error = %err,
                "failed to save UI state"
            );
        }
        true
    }

    pub fn set_show_eq(&mut self, path: &Path, show_eq: bool) {
        if self.show_eq == show_eq {
            return;
        }
        self.show_eq = show_eq;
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

    #[test]
    fn window_size_roundtrip_and_backward_compat() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("ui-state.json");

        let legacy = dir.path().join("legacy.json");
        std::fs::write(&legacy, r#"{"last_playlist":null}"#).expect("write");
        let loaded = UiState::load(&legacy);
        assert_eq!(loaded.window_width, None);
        assert_eq!(loaded.window_height, None);
        assert_eq!(
            loaded.window_size_or_default(),
            [DEFAULT_WINDOW_WIDTH, DEFAULT_WINDOW_HEIGHT]
        );
        assert!(!loaded.show_eq);

        let mut state = UiState::default();
        assert!(state.set_window_size(&path, 420.0, 810.0));
        assert!(!state.set_window_size(&path, 420.0, 810.0));
        let loaded = UiState::load(&path);
        assert_eq!(loaded.window_width, Some(420.0));
        assert_eq!(loaded.window_height, Some(810.0));
        assert_eq!(loaded.window_size_or_default(), [420.0, 810.0]);

        state.set_show_eq(&path, true);
        assert!(UiState::load(&path).show_eq);
    }

    #[test]
    fn window_size_clamps_extremes() {
        assert_eq!(
            clamp_window_size(10.0, 5.0),
            [MIN_WINDOW_WIDTH, MIN_WINDOW_HEIGHT]
        );
        assert_eq!(
            clamp_window_size(9000.0, 9000.0),
            [MAX_WINDOW_WIDTH, MAX_WINDOW_HEIGHT]
        );
        assert_eq!(
            clamp_window_size(f32::NAN, f32::INFINITY),
            [DEFAULT_WINDOW_WIDTH, DEFAULT_WINDOW_HEIGHT]
        );

        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("ui-state.json");
        let mut state = UiState::default();
        assert!(!state.set_window_size(&path, f32::NAN, 500.0));
        assert!(state.set_window_size(&path, 50.0, 5000.0));
        let loaded = UiState::load(&path);
        assert_eq!(
            loaded.window_size_or_default(),
            [MIN_WINDOW_WIDTH, MAX_WINDOW_HEIGHT]
        );

        // Partially saved values fall back to the default per dimension.
        let partial = dir.path().join("partial.json");
        std::fs::write(&partial, r#"{"window_width":450.0}"#).expect("write");
        let loaded = UiState::load(&partial);
        assert_eq!(
            loaded.window_size_or_default(),
            [450.0, DEFAULT_WINDOW_HEIGHT]
        );
    }
}
