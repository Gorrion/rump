use std::path::{Path, PathBuf};

use crate::error::Result;

#[cfg(unix)]
const IPC_FILE_NAME: &str = "rumpd.sock";
#[cfg(windows)]
const IPC_FILE_NAME: &str = "rumpd.port";

/// Resolved per-user paths used by the core.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub runtime_dir: PathBuf,
    pub socket_path: PathBuf,
}

impl Paths {
    pub fn resolve() -> Self {
        #[cfg(all(unix, not(target_os = "macos")))]
        let (config_dir, cache_dir, runtime_dir) = {
            let config_dir = xdg_dir("XDG_CONFIG_HOME", ".config").join("rump");
            let cache_dir = xdg_dir("XDG_CACHE_HOME", ".cache").join("rump");
            let runtime_dir = match std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
                Some(dir) => PathBuf::from(dir).join("rump"),
                None => std::env::temp_dir().join(format!("rump-{}", current_uid())),
            };
            (config_dir, cache_dir, runtime_dir)
        };
        #[cfg(target_os = "macos")]
        let (config_dir, cache_dir, runtime_dir) = {
            let home = env_dir("HOME").unwrap_or_else(|| PathBuf::from("."));
            let config_dir = home.join("Library/Application Support").join("Rump");
            let cache_dir = home.join("Library/Caches").join("Rump");
            let runtime_dir = std::env::temp_dir().join(format!("rump-{}", current_uid()));
            (config_dir, cache_dir, runtime_dir)
        };
        #[cfg(windows)]
        let (config_dir, cache_dir, runtime_dir) = {
            let config_dir = env_dir("APPDATA")
                .or_else(|| env_dir("USERPROFILE").map(|home| home.join("AppData/Roaming")))
                .unwrap_or_else(|| PathBuf::from("."))
                .join("Rump");
            let cache_dir = env_dir("LOCALAPPDATA")
                .or_else(|| env_dir("USERPROFILE").map(|home| home.join("AppData/Local")))
                .unwrap_or_else(std::env::temp_dir)
                .join("Rump");
            let runtime_dir = std::env::temp_dir().join("rump");
            (config_dir, cache_dir, runtime_dir)
        };
        let socket_path = runtime_dir.join(IPC_FILE_NAME);
        Self {
            config_dir,
            cache_dir,
            runtime_dir,
            socket_path,
        }
    }

    /// Construct isolated paths under a base directory (used by tests).
    pub fn with_base(base: impl AsRef<Path>) -> Self {
        let base = base.as_ref();
        let config_dir = base.join("config");
        let cache_dir = base.join("cache");
        let runtime_dir = base.join("run");
        let socket_path = runtime_dir.join(IPC_FILE_NAME);
        Self {
            config_dir,
            cache_dir,
            runtime_dir,
            socket_path,
        }
    }

    pub fn ensure_dirs(&self) -> Result<()> {
        std::fs::create_dir_all(&self.config_dir)?;
        std::fs::create_dir_all(&self.cache_dir)?;
        std::fs::create_dir_all(&self.runtime_dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ =
                std::fs::set_permissions(&self.runtime_dir, std::fs::Permissions::from_mode(0o700));
        }
        Ok(())
    }

    pub fn token_path(&self) -> PathBuf {
        self.config_dir.join("token")
    }

    pub fn settings_path(&self) -> PathBuf {
        self.config_dir.join("settings.json")
    }

    pub fn history_path(&self) -> PathBuf {
        self.config_dir.join("history.json")
    }

    pub fn disliked_tracks_path(&self) -> PathBuf {
        self.config_dir.join("disliked_tracks.json")
    }

    pub fn last_playback_path(&self) -> PathBuf {
        self.config_dir.join("last_playback.json")
    }

    pub fn last_queue_path(&self) -> PathBuf {
        self.config_dir.join("last_queue.json")
    }

    pub fn streams_cache_dir(&self) -> PathBuf {
        self.cache_dir.join("streams")
    }

    /// Private browser profile used for interactive Yandex sign-in.
    pub fn browser_login_profile_dir(&self) -> PathBuf {
        self.config_dir.join("browser-login-profile")
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn xdg_dir(var: &str, fallback: &str) -> PathBuf {
    match std::env::var_os(var).filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            home.join(fallback)
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn current_uid() -> u32 {
    // SAFETY: getuid has no preconditions and never fails.
    unsafe { libc::getuid() }
}
