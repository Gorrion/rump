use std::path::{Path, PathBuf};

use rump_core::Paths;
use rump_core::settings::atomic_write;
use serde::{Deserialize, Serialize};

use crate::visualizer::VisualizerSettings;

/// Playlist selected in the Yandex service dropdown (also persisted between runs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SelectedPlaylist {
    MyWave,
    Liked,
    Disliked,
    User {
        uid: String,
        kind: String,
        title: String,
    },
    Wave {
        track_id: String,
        label: String,
    },
    PresetWave {
        id: String,
        title: String,
        seeds: Vec<String>,
    },
    Chart {
        chart_type: String,
        title: String,
    },
}

impl SelectedPlaylist {
    pub fn title(&self) -> &str {
        match self {
            Self::MyWave => "My Wave",
            Self::Liked => "Liked",
            Self::Disliked => "Disliked",
            Self::User { title, .. } => title,
            Self::Wave { label, .. } => label,
            Self::PresetWave { title, .. } => title,
            Self::Chart { title, .. } => title,
        }
    }
}

/// Number of recently started song-seeded waves remembered in the UI.
pub const RECENT_WAVES_LIMIT: usize = 10;

/// A wave generated from a song, remembered for the playlist dropdown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentWave {
    pub track_id: String,
    pub label: String,
}

/// Minimum and maximum inner window size persisted across runs (matches the
/// `ViewportBuilder` min size and keeps restored values sane).
pub const MIN_WINDOW_WIDTH: f32 = 300.0;
pub const MIN_WINDOW_HEIGHT: f32 = 20.0;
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

/// Interface language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    English,
    Russian,
}

impl Language {
    pub const ALL: [Language; 2] = [Language::English, Language::Russian];

    pub fn label(self) -> &'static str {
        crate::i18n::language_label(self)
    }

    pub fn from_locale(locale: &str) -> Option<Self> {
        let base = locale.split(['.', '@']).next().unwrap_or(locale);
        let primary = base.split(['-', '_']).next().unwrap_or_default();
        match primary.to_ascii_lowercase().as_str() {
            "ru" => Some(Self::Russian),
            "en" => Some(Self::English),
            _ => None,
        }
    }

    pub fn system() -> Self {
        sys_locale::get_locale()
            .and_then(|locale| Self::from_locale(&locale))
            .unwrap_or(Self::English)
    }
}

/// UI-owned preferences kept separate from core `settings.json` so daemon saves cannot clobber them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiState {
    pub last_playlist: Option<SelectedPlaylist>,
    /// Interface language.
    pub language: Language,
    /// Last persisted inner window width in points.
    pub window_width: Option<f32>,
    /// Last persisted inner window height in points.
    pub window_height: Option<f32>,
    /// Saved height of the visualizer widget (playlist resize grip).
    pub viz_height: Option<f32>,
    /// Whether the detached visualizer window was open.
    pub show_viz_window: bool,
    /// Whether the detached lyrics window was open.
    pub show_lyrics_window: bool,
    /// Whether the playback controls widget was visible.
    pub show_controls: bool,
    /// Whether the playlist widget was visible.
    pub show_playlist: bool,
    /// Whether the visualizer widget was visible.
    pub show_viz: bool,
    /// Whether the equalizer widget was visible.
    pub show_eq: bool,
    /// Whether lyrics are shown in the visualizer.
    pub show_lyrics: bool,
    /// Visualizer engine and Winamp-style visualizer options.
    pub visualizer: VisualizerSettings,
    /// Last song-seeded waves, most recent first.
    pub recent_waves: Vec<RecentWave>,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            last_playlist: None,
            language: Language::English,
            window_width: None,
            window_height: None,
            viz_height: None,
            show_viz_window: false,
            show_lyrics_window: false,
            show_controls: true,
            show_playlist: true,
            show_viz: true,
            show_eq: false,
            show_lyrics: false,
            visualizer: VisualizerSettings::default(),
            recent_waves: Vec::new(),
        }
    }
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

    #[cfg(test)]
    pub fn load(path: &Path) -> Self {
        Self::load_with_default_language(path, Language::English)
    }

    pub fn load_for_startup(path: &Path) -> Self {
        Self::load_with_default_language(path, Language::system())
    }

    fn load_with_default_language(path: &Path, default_language: Language) -> Self {
        let defaults = || Self {
            language: default_language,
            ..Self::default()
        };
        match std::fs::read_to_string(path) {
            Ok(raw) => match serde_json::from_str::<serde_json::Value>(&raw) {
                Ok(value) => {
                    let has_language = value.get("language").is_some();
                    match serde_json::from_value::<Self>(value) {
                        Ok(mut state) => {
                            if !has_language {
                                state.language = default_language;
                            }
                            state
                        }
                        Err(err) => {
                            tracing::warn!(
                                path = %path.display(),
                                error = %err,
                                "invalid UI state file, using defaults"
                            );
                            defaults()
                        }
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        path = %path.display(),
                        error = %err,
                        "invalid UI state file, using defaults"
                    );
                    defaults()
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => defaults(),
            Err(err) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %err,
                    "failed to read UI state, using defaults"
                );
                defaults()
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

    pub fn set_language(&mut self, path: &Path, language: Language) {
        if self.language == language {
            return;
        }
        self.language = language;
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

    pub fn set_viz_height(&mut self, path: &Path, height: f32) {
        if !height.is_finite() || self.viz_height == Some(height) {
            return;
        }
        self.viz_height = Some(height);
        if let Err(err) = self.save(path) {
            tracing::warn!(
                path = %path.display(),
                error = %err,
                "failed to save UI state"
            );
        }
    }

    pub fn set_windows(&mut self, path: &Path, show_viz_window: bool, show_lyrics_window: bool) {
        if self.show_viz_window == show_viz_window && self.show_lyrics_window == show_lyrics_window
        {
            return;
        }
        self.show_viz_window = show_viz_window;
        self.show_lyrics_window = show_lyrics_window;
        if let Err(err) = self.save(path) {
            tracing::warn!(
                path = %path.display(),
                error = %err,
                "failed to save UI state"
            );
        }
    }

    /// Records a wave as most recent, deduping by track id and keeping only the last 10.
    pub fn push_recent_wave(&mut self, path: &Path, wave: RecentWave) {
        self.recent_waves
            .retain(|existing| existing.track_id != wave.track_id);
        self.recent_waves.insert(0, wave);
        self.recent_waves.truncate(RECENT_WAVES_LIMIT);
        if let Err(err) = self.save(path) {
            tracing::warn!(
                path = %path.display(),
                error = %err,
                "failed to save UI state"
            );
        }
    }

    pub fn set_visualizer(&mut self, path: &Path, visualizer: VisualizerSettings) {
        if self.visualizer == visualizer {
            return;
        }
        self.visualizer = visualizer;
        if let Err(err) = self.save(path) {
            tracing::warn!(
                path = %path.display(),
                error = %err,
                "failed to save UI state"
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_visibility(
        &mut self,
        path: &Path,
        show_controls: bool,
        show_playlist: bool,
        show_viz: bool,
        show_eq: bool,
        show_lyrics: bool,
    ) {
        if self.show_controls == show_controls
            && self.show_playlist == show_playlist
            && self.show_viz == show_viz
            && self.show_eq == show_eq
            && self.show_lyrics == show_lyrics
        {
            return;
        }
        self.show_controls = show_controls;
        self.show_playlist = show_playlist;
        self.show_viz = show_viz;
        self.show_eq = show_eq;
        self.show_lyrics = show_lyrics;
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

        let disliked = SelectedPlaylist::Disliked;
        state.set_last_playlist(&path, Some(disliked.clone()));
        assert_eq!(UiState::load(&path).last_playlist, Some(disliked));

        let user = SelectedPlaylist::User {
            uid: "123".into(),
            kind: "7".into(),
            title: "Road trip".into(),
        };
        state.set_last_playlist(&path, Some(user.clone()));
        let loaded = UiState::load(&path);
        assert_eq!(loaded.last_playlist, Some(user));

        let preset = SelectedPlaylist::PresetWave {
            id: "diversity:discover".into(),
            title: "Незнакомое".into(),
            seeds: vec!["diversity:discover".into()],
        };
        state.set_last_playlist(&path, Some(preset.clone()));
        assert_eq!(UiState::load(&path).last_playlist, Some(preset));

        state.set_last_playlist(&path, None);
        assert_eq!(UiState::load(&path).last_playlist, None);

        state.set_language(&path, Language::Russian);
        assert_eq!(UiState::load(&path).language, Language::Russian);
        state.set_language(&path, Language::English);
        assert_eq!(UiState::load(&path).language, Language::English);
    }

    #[test]
    fn system_language_detection_supports_russian_and_defaults_to_english() {
        assert_eq!(
            Language::from_locale("ru_RU.UTF-8"),
            Some(Language::Russian)
        );
        assert_eq!(Language::from_locale("ru-RU"), Some(Language::Russian));
        assert_eq!(Language::from_locale("RU"), Some(Language::Russian));
        assert_eq!(
            Language::from_locale("en_US.UTF-8"),
            Some(Language::English)
        );
        assert_eq!(Language::from_locale("de_DE.UTF-8"), None);
        assert_eq!(Language::from_locale("C"), None);
    }

    #[test]
    fn startup_language_uses_system_only_without_saved_language() {
        let dir = tempfile::tempdir().expect("temp dir");
        let missing = dir.path().join("missing.json");
        assert_eq!(
            UiState::load_with_default_language(&missing, Language::Russian).language,
            Language::Russian
        );

        let legacy = dir.path().join("legacy.json");
        std::fs::write(&legacy, r#"{"show_eq":true}"#).expect("write");
        let loaded = UiState::load_with_default_language(&legacy, Language::Russian);
        assert!(loaded.show_eq);
        assert_eq!(loaded.language, Language::Russian);

        let invalid = dir.path().join("invalid.json");
        std::fs::write(&invalid, "not json").expect("write");
        assert_eq!(
            UiState::load_with_default_language(&invalid, Language::Russian).language,
            Language::Russian
        );

        let saved = dir.path().join("saved.json");
        std::fs::write(&saved, r#"{"language":"english"}"#).expect("write");
        assert_eq!(
            UiState::load_with_default_language(&saved, Language::Russian).language,
            Language::English
        );
        std::fs::write(&saved, r#"{"language":"russian"}"#).expect("write");
        assert_eq!(
            UiState::load_with_default_language(&saved, Language::English).language,
            Language::Russian
        );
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
        assert_eq!(SelectedPlaylist::Disliked.title(), "Disliked");
        assert_eq!(
            SelectedPlaylist::User {
                uid: "1".into(),
                kind: "2".into(),
                title: "Focus".into(),
            }
            .title(),
            "Focus"
        );
        assert_eq!(
            SelectedPlaylist::Wave {
                track_id: "42".into(),
                label: "Wave by the Song - Artist".into(),
            }
            .title(),
            "Wave by the Song - Artist"
        );
        assert_eq!(
            SelectedPlaylist::PresetWave {
                id: "diversity:discover".into(),
                title: "Незнакомое".into(),
                seeds: vec!["diversity:discover".into()],
            }
            .title(),
            "Незнакомое"
        );
        assert_eq!(
            SelectedPlaylist::Chart {
                chart_type: "russia".into(),
                title: "Chart: Russia".into(),
            }
            .title(),
            "Chart: Russia"
        );
    }

    #[test]
    fn recent_waves_dedupe_limit_and_roundtrip() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("ui-state.json");
        let mut state = UiState::default();
        let wave = |id: usize| RecentWave {
            track_id: format!("{id}"),
            label: format!("Wave by the Song {id} - Artist"),
        };

        state.push_recent_wave(&path, wave(0));
        for id in 1..=RECENT_WAVES_LIMIT + 2 {
            state.push_recent_wave(&path, wave(id));
        }
        assert_eq!(state.recent_waves.len(), RECENT_WAVES_LIMIT);
        assert_eq!(
            state.recent_waves[0].track_id,
            (RECENT_WAVES_LIMIT + 2).to_string()
        );
        assert!(state.recent_waves.iter().all(|w| w.track_id != "0"));

        // Re-selecting an older wave moves it to the front without duplicating it.
        let older = state.recent_waves[4].clone();
        state.push_recent_wave(&path, older.clone());
        assert_eq!(state.recent_waves.len(), RECENT_WAVES_LIMIT);
        assert_eq!(state.recent_waves[0], older);
        assert_eq!(
            state
                .recent_waves
                .iter()
                .filter(|w| w.track_id == older.track_id)
                .count(),
            1
        );

        let loaded = UiState::load(&path);
        assert_eq!(loaded.recent_waves, state.recent_waves);
    }

    #[test]
    fn widget_visibility_roundtrip_and_defaults() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("ui-state.json");

        let defaults = UiState::default();
        assert!(defaults.show_controls);
        assert!(defaults.show_playlist);
        assert!(defaults.show_viz);
        assert!(!defaults.show_eq);
        assert!(!defaults.show_lyrics);

        let legacy = dir.path().join("legacy.json");
        std::fs::write(&legacy, r#"{"show_eq":true}"#).expect("write");
        let loaded = UiState::load(&legacy);
        assert!(loaded.show_controls);
        assert!(loaded.show_playlist);
        assert!(loaded.show_viz);
        assert!(loaded.show_eq);
        assert!(!loaded.show_lyrics);

        let mut state = UiState::default();
        state.set_visibility(&path, true, false, true, false, true);
        let loaded = UiState::load(&path);
        assert!(loaded.show_controls);
        assert!(!loaded.show_playlist);
        assert!(loaded.show_viz);
        assert!(!loaded.show_eq);
        assert!(loaded.show_lyrics);

        state.set_visibility(&path, false, false, true, true, false);
        let loaded = UiState::load(&path);
        assert!(!loaded.show_controls);
        assert!(!loaded.show_playlist);
        assert!(loaded.show_viz);
        assert!(loaded.show_eq);
        assert!(!loaded.show_lyrics);
    }

    #[test]
    fn layout_and_detached_windows_roundtrip() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("ui-state.json");
        let defaults = UiState::default();
        assert_eq!(defaults.viz_height, None);
        assert!(!defaults.show_viz_window);
        assert!(!defaults.show_lyrics_window);

        let legacy = dir.path().join("legacy.json");
        std::fs::write(&legacy, r#"{"show_eq":true}"#).expect("write");
        let loaded = UiState::load(&legacy);
        assert_eq!(loaded.viz_height, None);
        assert!(!loaded.show_viz_window);
        assert!(!loaded.show_lyrics_window);

        let mut state = UiState::default();
        state.set_viz_height(&path, 184.5);
        state.set_windows(&path, true, true);
        let loaded = UiState::load(&path);
        assert_eq!(loaded.viz_height, Some(184.5));
        assert!(loaded.show_viz_window);
        assert!(loaded.show_lyrics_window);

        state.set_viz_height(&path, f32::NAN);
        assert_eq!(UiState::load(&path).viz_height, Some(184.5));
        state.set_windows(&path, false, true);
        let loaded = UiState::load(&path);
        assert!(!loaded.show_viz_window);
        assert!(loaded.show_lyrics_window);
    }

    #[test]
    fn visualizer_settings_roundtrip_and_defaults() {
        use crate::visualizer::{
            MilkPaletteId, MilkPreset, VizBandwidth, VizColoring, VizEngine, VizMode, VizOscStyle,
            VizPaletteId,
        };

        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("ui-state.json");
        let defaults = UiState::default();
        assert_eq!(defaults.visualizer.engine, VizEngine::Random);
        assert_eq!(defaults.visualizer.mode, VizMode::Random);
        assert_eq!(defaults.visualizer.palette, VizPaletteId::Random);
        assert_eq!(defaults.visualizer.coloring, VizColoring::Random);
        assert_eq!(defaults.visualizer.osc_style, VizOscStyle::Random);
        assert_eq!(defaults.visualizer.bandwidth, VizBandwidth::Random);
        assert_eq!(defaults.visualizer.milk_preset, MilkPreset::Random);
        assert_eq!(defaults.visualizer.milk_palette, MilkPaletteId::Random);
        assert_eq!(defaults.visualizer.fps_widget, 24);
        assert_eq!(defaults.visualizer.fps_window, 60);

        let legacy = dir.path().join("legacy.json");
        std::fs::write(&legacy, r#"{"show_eq":true}"#).expect("write");
        assert_eq!(UiState::load(&legacy).visualizer, defaults.visualizer);

        let mut state = UiState::default();
        let mut settings = state.visualizer.clone();
        settings.engine = VizEngine::Winamp;
        settings.mode = VizMode::Oscilloscope;
        settings.palette = VizPaletteId::Neon;
        settings.milk_preset = crate::visualizer::MilkPreset::Kaleido;
        settings.milk_palette = crate::visualizer::MilkPaletteId::Neon;
        settings.fps_widget = 12;
        settings.fps_window = 30;
        state.set_visualizer(&path, settings.clone());
        assert_eq!(UiState::load(&path).visualizer, settings);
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

        state.set_visibility(&path, true, true, true, true, false);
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
