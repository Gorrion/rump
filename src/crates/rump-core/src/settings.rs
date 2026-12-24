use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::model::{EqualizerSettings, RepeatMode};
use crate::paths::Paths;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct HttpSettings {
    pub enabled: bool,
    pub port: u16,
}

impl Default for HttpSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            port: 8080,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct McpSettings {
    pub enabled: bool,
}

impl Default for McpSettings {
    fn default() -> Self {
        Self { enabled: false }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct HotkeysSettings {
    pub enabled: bool,
    pub toggle: String,
    pub next: String,
    pub previous: String,
    pub stop: String,
    pub repeat: String,
    pub volume_up: String,
    pub volume_down: String,
    pub seek_forward: String,
    pub seek_backward: String,
}

impl Default for HotkeysSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            toggle: "Ctrl+Alt+Space".to_string(),
            next: "Ctrl+Alt+Right".to_string(),
            previous: "Ctrl+Alt+Left".to_string(),
            stop: "Ctrl+Alt+S".to_string(),
            repeat: "Ctrl+Alt+R".to_string(),
            volume_up: "Ctrl+Alt+Up".to_string(),
            volume_down: "Ctrl+Alt+Down".to_string(),
            seek_forward: "Ctrl+Alt+Shift+Right".to_string(),
            seek_backward: "Ctrl+Alt+Shift+Left".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub volume: u8,
    pub music_dirs: Vec<PathBuf>,
    pub audio_device: Option<String>,
    pub http: HttpSettings,
    pub mcp: McpSettings,
    pub hotkeys: HotkeysSettings,
    pub equalizer: EqualizerSettings,
    /// Remember the last song and position played from a user playlist.
    pub remember_last_played: bool,
    /// Repeat mode restored on startup.
    pub repeat: RepeatMode,
    /// Shuffle mode restored on startup.
    pub shuffle: bool,
}

impl Default for Settings {
    fn default() -> Self {
        let mut music_dirs = Vec::new();
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            let music = home.join("Music");
            if music.is_dir() {
                music_dirs.push(music);
            }
        }
        Self {
            volume: 70,
            music_dirs,
            audio_device: None,
            http: HttpSettings::default(),
            mcp: McpSettings::default(),
            hotkeys: HotkeysSettings::default(),
            equalizer: EqualizerSettings::default(),
            remember_last_played: true,
            repeat: RepeatMode::Off,
            shuffle: false,
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(raw) => match serde_json::from_str::<Self>(&raw) {
                Ok(settings) => settings.clamped(),
                Err(err) => {
                    tracing::warn!(path = %path.display(), error = %err, "invalid settings file, using defaults");
                    Self::default()
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "failed to read settings, using defaults");
                Self::default()
            }
        }
    }

    pub fn load_from(paths: &Paths) -> Self {
        Self::load(&paths.settings_path())
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(self)?;
        atomic_write(path, &bytes)
    }

    pub fn save_to(&self, paths: &Paths) -> Result<()> {
        self.save(&paths.settings_path())
    }

    fn clamped(mut self) -> Self {
        if self.volume > 100 {
            self.volume = 100;
        }
        if self.http.port == 0 {
            self.http.port = 8080;
        }
        self.equalizer = self.equalizer.clamped();
        self
    }
}

/// Write bytes atomically via a sibling temporary file.
pub fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{EQUALIZER_BAND_COUNT, EQUALIZER_GAIN_MAX_DB, EQUALIZER_GAIN_MIN_DB};

    #[test]
    fn equalizer_settings_roundtrip_through_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = Paths::with_base(dir.path());
        let mut settings = Settings::default();
        settings.equalizer.enabled = true;
        settings.equalizer.preamp_db = 3.5;
        settings.equalizer.bands = vec![-4.0, -2.0, 0.0, 1.5, 5.0, 4.0, 2.0, 0.0, -1.0, -3.0];
        settings.save_to(&paths).expect("save");

        let loaded = Settings::load_from(&paths);
        assert_eq!(loaded.equalizer, settings.equalizer);
    }

    #[test]
    fn equalizer_settings_are_clamped_on_load() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        let raw = r#"{
            "equalizer": {
                "enabled": true,
                "preamp_db": 99.0,
                "bands": [80.0, -80.0]
            }
        }"#;
        std::fs::write(&path, raw).expect("write");

        let loaded = Settings::load(&path);
        assert!(loaded.equalizer.enabled);
        assert_eq!(loaded.equalizer.preamp_db, EQUALIZER_GAIN_MAX_DB);
        assert_eq!(loaded.equalizer.bands.len(), EQUALIZER_BAND_COUNT);
        assert_eq!(loaded.equalizer.bands[0], EQUALIZER_GAIN_MAX_DB);
        assert_eq!(loaded.equalizer.bands[1], EQUALIZER_GAIN_MIN_DB);
        assert!(loaded.equalizer.bands[2..].iter().all(|&g| g == 0.0));
    }
}
