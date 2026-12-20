use std::fs::{self, OpenOptions};
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::error::{Result, RumpError};

/// Environment variables checked (in order) before the token file.
pub const TOKEN_ENV_VARS: [&str; 2] = ["RUMP_YM_TOKEN", "YANDEX_MUSIC_TOKEN"];

/// Yandex Music browser OAuth URL (implicit flow). The public client id identifies the
/// Yandex Music mobile app; after login Yandex redirects with `#access_token=...`.
pub const YANDEX_OAUTH_AUTHORIZE_URL: &str = "https://oauth.yandex.ru/authorize?response_type=token&client_id=23cabbbdc6cd418abb4b39c32c41195d";

/// Where the active token came from (safe to display; never contains the token).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenSource {
    Env(&'static str),
    File(PathBuf),
    Missing,
}

/// Stores the Yandex Music OAuth token outside versioned files with 0600 permissions.
#[derive(Debug, Clone)]
pub struct TokenStore {
    path: PathBuf,
}

impl TokenStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Active token: environment override first, then the token file.
    pub fn load(&self) -> Result<Option<String>> {
        if let Some((_, token)) = Self::env_token() {
            return Ok(Some(token));
        }
        self.load_file()
    }

    pub fn load_file(&self) -> Result<Option<String>> {
        match fs::read_to_string(&self.path) {
            Ok(contents) => {
                let token = parse_token_content(&contents);
                Ok((!token.is_empty()).then_some(token))
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(RumpError::Config(format!(
                "failed to read token file {}: {err}",
                self.path.display()
            ))),
        }
    }

    pub fn env_token() -> Option<(&'static str, String)> {
        for name in TOKEN_ENV_VARS {
            if let Ok(value) = std::env::var(name) {
                let token = normalize_token_input(&value);
                if !token.is_empty() {
                    return Some((name, token));
                }
            }
        }
        None
    }

    pub fn save(&self, token: &str) -> Result<()> {
        let token = normalize_token_input(token);
        if token.is_empty() {
            return Err(RumpError::Auth("token must not be empty".into()));
        }
        if token.chars().any(char::is_whitespace) {
            return Err(RumpError::Auth("token must not contain whitespace".into()));
        }
        if token.contains("://") {
            return Err(RumpError::Auth(
                "that link does not contain an access_token; copy the redirect URL right after login or paste the token itself".into(),
            ));
        }
        let parent = self
            .path
            .parent()
            .ok_or_else(|| RumpError::Config("token path has no parent directory".into()))?;
        fs::create_dir_all(parent).map_err(|e| {
            RumpError::Config(format!(
                "failed to create config dir {}: {e}",
                parent.display()
            ))
        })?;
        // Best effort: keep the config directory private as well.
        #[cfg(unix)]
        {
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }

        let tmp_path = self.path.with_extension("json.tmp");
        let write_result = (|| -> std::io::Result<()> {
            let mut options = OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            options.mode(0o600);
            let mut file = options.open(&tmp_path)?;
            file.write_all(token.as_bytes())?;
            file.write_all(b"\n")?;
            file.sync_all()?;
            drop(file);
            #[cfg(unix)]
            fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))?;
            #[cfg(windows)]
            if self.path.exists() {
                let _ = fs::remove_file(&self.path);
            }
            fs::rename(&tmp_path, &self.path)?;
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(RumpError::Config(format!(
                "failed to write token file {}: {err}",
                self.path.display()
            )));
        }
        Ok(())
    }

    /// Removes the token file. Returns whether a file existed.
    pub fn clear(&self) -> Result<bool> {
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(true),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(RumpError::Config(format!(
                "failed to remove token file {}: {err}",
                self.path.display()
            ))),
        }
    }

    pub fn source(&self) -> Result<TokenSource> {
        if let Some((name, _)) = Self::env_token() {
            return Ok(TokenSource::Env(name));
        }
        if self.load_file()?.is_some() {
            Ok(TokenSource::File(self.path.clone()))
        } else {
            Ok(TokenSource::Missing)
        }
    }
}

/// Accepts a raw token, an `OAuth ` prefixed value, a Yandex OAuth redirect URL
/// (with `#access_token=...` or `?access_token=...`), or a token pasted together with
/// its trailing `&token_type=...` fragment parameters, and returns the token itself.
pub fn normalize_token_input(raw: &str) -> String {
    let trimmed = raw.trim();
    let trimmed = trimmed
        .strip_prefix("OAuth ")
        .or_else(|| trimmed.strip_prefix("oauth "))
        .unwrap_or(trimmed);
    let trimmed = trimmed.trim().trim_matches('"');
    token_from_redirect(trimmed).unwrap_or_else(|| {
        trimmed
            .split(['&', '?', '#'])
            .next()
            .unwrap_or(trimmed)
            .trim()
            .trim_matches('"')
            .to_string()
    })
}

pub(crate) fn token_from_redirect(text: &str) -> Option<String> {
    let (_, value) = text.split_once("access_token=")?;
    let token = value
        .split(['&', '#', '?', ' ', '\t', '\r', '\n'])
        .next()
        .unwrap_or(value)
        .trim()
        .trim_matches('"');
    (!token.is_empty()).then(|| token.to_string())
}

/// Accepts either a raw token, a line starting with `OAuth `, or a small JSON file
/// (`{"token": "..."}` / `{"access_token": "..."}`) to stay compatible with yaamp's token.json.
fn parse_token_content(contents: &str) -> String {
    let trimmed = contents.trim();
    if trimmed.starts_with('{') {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) {
            for key in ["token", "access_token", "accessToken"] {
                if let Some(token) = value.get(key).and_then(|v| v.as_str()) {
                    return normalize_token_input(token);
                }
            }
        }
    }
    normalize_token_input(trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_with_private_permissions_and_roundtrips() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("nested").join("token");
        let store = TokenStore::new(path.clone());
        assert_eq!(store.load_file().expect("load"), None);

        store.save("  OAuth abc123  ").expect("save");
        assert_eq!(store.load_file().expect("load"), Some("abc123".into()));
        let mode = fs::metadata(&path).expect("metadata").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        assert!(store.clear().expect("clear"));
        assert!(!store.clear().expect("clear again"));
        assert_eq!(store.load_file().expect("load"), None);
    }

    #[test]
    fn rejects_empty_or_whitespace_tokens() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = TokenStore::new(dir.path().join("token"));
        assert!(store.save("   ").is_err());
        assert!(store.save("bad token").is_err());
        assert!(store.save("https://music.yandex.ru/").is_err());
    }

    #[test]
    fn parses_json_and_raw_token_files() {
        assert_eq!(parse_token_content("OAuth raw-token\n"), "raw-token");
        assert_eq!(parse_token_content("\"quoted\""), "quoted");
        assert_eq!(
            parse_token_content(r#"{"token":"json-token"}"#),
            "json-token"
        );
        assert_eq!(parse_token_content("  "), "");
    }

    #[test]
    fn extracts_tokens_from_redirect_urls() {
        assert_eq!(
            normalize_token_input(
                "https://music.yandex.ru/#access_token=AQAAAA123&token_type=bearer&expires_in=10"
            ),
            "AQAAAA123"
        );
        assert_eq!(
            normalize_token_input("https://music.yandex.ru/?access_token=query-token&x=1"),
            "query-token"
        );
        assert_eq!(
            normalize_token_input("#access_token=fragment-token&expires_in=10"),
            "fragment-token"
        );
        assert_eq!(
            normalize_token_input("  OAuth prefixed-token  "),
            "prefixed-token"
        );
        assert_eq!(
            normalize_token_input("access_token=bare-key-token&token_type=bearer"),
            "bare-key-token"
        );
        assert_eq!(
            normalize_token_input("y0_AgAAAAtoken&token_type=bearer&expires_in=31536000&cid=abc"),
            "y0_AgAAAAtoken"
        );
    }
}
