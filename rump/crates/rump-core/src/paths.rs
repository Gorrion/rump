use std::path::{Path, PathBuf};

use crate::error::Result;

/// Resolved XDG paths used by the core.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub runtime_dir: PathBuf,
    pub socket_path: PathBuf,
}

impl Paths {
    pub fn resolve() -> Self {
        let config_dir = xdg_dir("XDG_CONFIG_HOME", ".config").join("rump");
        let cache_dir = xdg_dir("XDG_CACHE_HOME", ".cache").join("rump");
        let runtime_dir = match std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
            Some(dir) => PathBuf::from(dir).join("rump"),
            None => std::env::temp_dir().join(format!("rump-{}", current_uid())),
        };
        let socket_path = runtime_dir.join("rumpd.sock");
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
        let socket_path = runtime_dir.join("rumpd.sock");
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

    pub fn streams_cache_dir(&self) -> PathBuf {
        self.cache_dir.join("streams")
    }

    /// Private browser profile used for interactive Yandex sign-in.
    pub fn browser_login_profile_dir(&self) -> PathBuf {
        self.config_dir.join("browser-login-profile")
    }
}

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

#[allow(unsafe_code)]
fn current_uid() -> u32 {
    // SAFETY: getuid has no preconditions and never fails.
    unsafe { libc::getuid() }
}
