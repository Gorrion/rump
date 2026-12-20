use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::Result;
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
pub struct Settings {
    pub volume: u8,
    pub music_dirs: Vec<PathBuf>,
    pub audio_device: Option<String>,
    pub http: HttpSettings,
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
