use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use md5::{Digest, Md5};
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;

use crate::error::{Result, RumpError};
use crate::util::sanitize_name;

const PART_SUFFIX: &str = ".part";
const KNOWN_AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "flac", "wav", "ogg", "oga", "m4a", "mp4", "aac", "opus",
];

/// Content-addressed-ish cache for remote audio streams backed by local files.
pub struct StreamCache {
    dir: PathBuf,
    client: reqwest::Client,
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl StreamCache {
    pub fn new(dir: PathBuf, client: reqwest::Client) -> Self {
        Self {
            dir,
            client,
            locks: Mutex::new(HashMap::new()),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn path_for(&self, key: &str, extension: &str) -> PathBuf {
        let safe_name = sanitize_name(key);
        let short: String = safe_name.replace("..", "_").chars().take(64).collect();
        let digest = md5_hex(key.as_bytes());
        let ext = normalize_extension(extension);
        self.dir.join(format!("{short}-{}.{ext}", &digest[..12]))
    }

    /// Download `url` into the cache unless an entry for `key` already exists.
    pub async fn ensure_remote(
        &self,
        key: &str,
        url: &str,
        headers: &[(String, String)],
        default_ext: &str,
    ) -> Result<PathBuf> {
        let ext: String = extension_from_url(url)
            .map(String::from)
            .unwrap_or_else(|| normalize_extension(default_ext));
        let path = self.path_for(key, &ext);
        if path.is_file() {
            return Ok(path);
        }

        let lock = {
            let mut locks = self.locks.lock().await;
            locks
                .entry(path.to_string_lossy().into_owned())
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone()
        };
        let _guard = lock.lock().await;

        if path.is_file() {
            return Ok(path);
        }
        tokio::fs::create_dir_all(&self.dir)
            .await
            .map_err(|e| RumpError::Remote(format!("failed to create cache dir: {e}")))?;

        let mut request = self.client.get(url);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let mut response = request
            .send()
            .await
            .map_err(|e| RumpError::Remote(format!("stream download request failed: {e}")))?;
        let status = response.status();
        if !status.is_success() {
            return Err(RumpError::Remote(format!(
                "stream download failed with HTTP {status}"
            )));
        }

        let part_path = with_part_suffix(&path);
        let mut file = tokio::fs::File::create(&part_path)
            .await
            .map_err(|e| RumpError::Remote(format!("failed to create cache file: {e}")))?;
        let mut total = 0u64;
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    total += chunk.len() as u64;
                    if let Err(err) = file.write_all(&chunk).await {
                        drop(file);
                        let _ = tokio::fs::remove_file(&part_path).await;
                        return Err(RumpError::Remote(format!(
                            "failed to write cache file: {err}"
                        )));
                    }
                }
                Ok(None) => break,
                Err(err) => {
                    drop(file);
                    let _ = tokio::fs::remove_file(&part_path).await;
                    return Err(RumpError::Remote(format!(
                        "stream download interrupted: {err}"
                    )));
                }
            }
        }
        file.flush()
            .await
            .map_err(|e| RumpError::Remote(format!("failed to flush cache file: {e}")))?;
        drop(file);
        if total == 0 {
            let _ = tokio::fs::remove_file(&part_path).await;
            return Err(RumpError::Remote("stream download returned no data".into()));
        }
        tokio::fs::rename(&part_path, &path)
            .await
            .map_err(|e| RumpError::Remote(format!("failed to finalize cached stream: {e}")))?;
        Ok(path)
    }
}

fn with_part_suffix(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(PART_SUFFIX);
    PathBuf::from(os)
}

fn md5_hex(data: &[u8]) -> String {
    let mut hasher = Md5::new();
    hasher.update(data);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn normalize_extension(ext: &str) -> String {
    let trimmed = ext.trim().trim_start_matches('.');
    let cleaned: String = trimmed
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    if cleaned.is_empty() {
        "mp3".to_string()
    } else {
        cleaned
    }
}

fn extension_from_url(url: &str) -> Option<&'static str> {
    let without_query = url.split(['?', '#']).next().unwrap_or(url);
    let ext = without_query.rsplit('.').next()?.to_ascii_lowercase();
    KNOWN_AUDIO_EXTENSIONS
        .iter()
        .find(|known| **known == ext)
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_paths_are_stable_and_safe() {
        let client = reqwest::Client::new();
        let cache = StreamCache::new(PathBuf::from("/tmp/rump-test-cache"), client);
        let a = cache.path_for("ym:123/../evil track", "mp3");
        let b = cache.path_for("ym:123/../evil track", "mp3");
        assert_eq!(a, b);
        assert_eq!(a.extension().and_then(|e| e.to_str()), Some("mp3"));
        let name = a.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        assert!(!name.contains('/'));
        assert!(!name.contains(".."));
    }

    #[test]
    fn detects_extensions_from_urls() {
        assert_eq!(
            extension_from_url("https://example.com/a/b.mp3?x=1"),
            Some("mp3")
        );
        assert_eq!(
            extension_from_url("https://example.com/a/b.FLAC"),
            Some("flac")
        );
        assert_eq!(extension_from_url("https://example.com/a/b.bin"), None);
    }
}
