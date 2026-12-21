use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::Value;

use crate::error::{Result, RumpError};
use crate::providers::yandex::auth::{YANDEX_OAUTH_AUTHORIZE_URL, token_from_redirect};

#[cfg(unix)]
const BROWSER_CANDIDATES: [&str; 12] = [
    "google-chrome",
    "google-chrome-stable",
    "chromium",
    "chromium-browser",
    "brave-browser",
    "brave",
    "microsoft-edge",
    "microsoft-edge-stable",
    "vivaldi",
    "vivaldi-stable",
    "yandex-browser",
    "yandex-browser-stable",
];

#[cfg(windows)]
const WINDOWS_BROWSER_EXES: [&str; 6] = [
    "chrome.exe",
    "msedge.exe",
    "brave.exe",
    "vivaldi.exe",
    "browser.exe",
    "yandex.exe",
];

#[cfg(target_os = "macos")]
const MACOS_BROWSER_BUNDLES: [&str; 7] = [
    "Google Chrome.app/Contents/MacOS/Google Chrome",
    "Chromium.app/Contents/MacOS/Chromium",
    "Brave Browser.app/Contents/MacOS/Brave Browser",
    "Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    "Vivaldi.app/Contents/MacOS/Vivaldi",
    "Yandex.app/Contents/MacOS/Yandex",
    "Yandex Browser.app/Contents/MacOS/Yandex",
];

const DEVTOOLS_READY_TIMEOUT: Duration = Duration::from_secs(20);
const POLL_INTERVAL: Duration = Duration::from_millis(250);
const CDP_REQUEST_TIMEOUT: Duration = Duration::from_millis(800);

/// A running browser window opened for Yandex sign-in.
///
/// The browser runs with a dedicated profile and a loopback-only DevTools port. Once
/// Yandex redirects to `music.yandex.ru/#access_token=...`, the token is read from the
/// DevTools page list and the browser is closed automatically.
pub struct BrowserLogin {
    child: Option<Child>,
    port: u16,
    log_path: PathBuf,
}

impl BrowserLogin {
    /// Whether the browser process is still running (reaps it when it has exited).
    fn exited(&mut self) -> bool {
        let Some(child) = self.child.as_mut() else {
            return true;
        };
        match child.try_wait() {
            Ok(Some(_)) => {
                self.child = None;
                true
            }
            Ok(None) => false,
            Err(_) => true,
        }
    }

    async fn wait_for_devtools(&mut self, http: &reqwest::Client) -> Result<()> {
        let deadline = tokio::time::Instant::now() + DEVTOOLS_READY_TIMEOUT;
        loop {
            if self.exited() {
                return Err(RumpError::Auth(format!(
                    "browser exited before the login page opened{}",
                    self.log_hint()
                )));
            }
            if let Ok(response) = http
                .get(format!("http://127.0.0.1:{}/json/list", self.port))
                .timeout(CDP_REQUEST_TIMEOUT)
                .send()
                .await
                && response.status().is_success()
            {
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(RumpError::Auth(
                    "browser did not open its local debugging port in time".into(),
                ));
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    }

    async fn poll_redirect(&self, http: &reqwest::Client) -> Option<LoginRedirect> {
        let response = http
            .get(format!("http://127.0.0.1:{}/json/list", self.port))
            .timeout(CDP_REQUEST_TIMEOUT)
            .send()
            .await
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        let body = response.text().await.ok()?;
        extract_login_result(&body)
    }

    /// Polls the browser until Yandex redirects with a token, the user cancels,
    /// the browser is closed, or the timeout elapses.
    pub async fn wait_for_token(
        &mut self,
        http: &reqwest::Client,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<String> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            match self.poll_redirect(http).await {
                Some(LoginRedirect::Token(token)) => return Ok(token),
                Some(LoginRedirect::Denied(message)) => {
                    return Err(RumpError::Auth(format!(
                        "Yandex rejected the sign-in: {message}"
                    )));
                }
                None => {}
            }
            if cancel.load(Ordering::SeqCst) {
                return Err(RumpError::Auth("login cancelled".into()));
            }
            if self.exited() {
                return Err(RumpError::Auth(
                    "browser window was closed before sign-in completed".into(),
                ));
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(RumpError::Auth(
                    "browser sign-in timed out; run the login again".into(),
                ));
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }

    fn log_hint(&self) -> String {
        let Ok(mut file) = File::open(&self.log_path) else {
            return String::new();
        };
        let _ = file.seek(SeekFrom::End(-1024));
        let mut text = String::new();
        let _ = file.read_to_string(&mut text);
        let line = text
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.starts_with('['))
            .or_else(|| {
                text.lines()
                    .rev()
                    .map(str::trim)
                    .find(|line| !line.is_empty())
            });
        match line {
            Some(line) => format!(": {}", sanitize_log_line(line)),
            None => String::new(),
        }
    }
}

impl Drop for BrowserLogin {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        #[cfg(unix)]
        {
            #[allow(unsafe_code)]
            // SAFETY: child.id() belongs to the browser process we spawned and it has not
            // been reaped yet, so the pid is still ours to signal.
            unsafe {
                libc::kill(child.id() as i32, libc::SIGTERM);
            }
            std::thread::spawn(move || {
                let deadline = std::time::Instant::now() + Duration::from_secs(2);
                loop {
                    match child.try_wait() {
                        Ok(Some(_)) => return,
                        Ok(None) if std::time::Instant::now() < deadline => {
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        _ => break,
                    }
                }
                let _ = child.kill();
                let _ = child.wait();
            });
        }
        #[cfg(not(unix))]
        {
            // Terminate the browser process (and its child process tree) immediately.
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Launches a Chromium-family browser with a dedicated profile at the Yandex OAuth page.
pub async fn start(profile_dir: &Path, http: &reqwest::Client) -> Result<BrowserLogin> {
    let browser = find_browser().ok_or_else(|| {
        RumpError::Auth(
            "no Chromium-based browser found (Chrome, Chromium, Brave, Edge, Vivaldi, Yandex Browser); \
             install one, set RUMP_LOGIN_BROWSER, or paste a token manually"
                .into(),
        )
    })?;
    prepare_profile_dir(profile_dir)?;
    let log_path = profile_dir.join("browser.log");
    let log_file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&log_path)
        .ok();

    let port = free_port()?;
    let mut command = Command::new(&browser);
    command
        .arg(format!("--user-data-dir={}", profile_dir.display()))
        .arg("--remote-debugging-address=127.0.0.1")
        .arg(format!("--remote-debugging-port={port}"))
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--disable-search-engine-choice-screen")
        .arg("--password-store=basic")
        .arg("--disable-extensions")
        .arg("--disable-background-mode")
        // Keep the post-login redirect URL (which carries the token fragment) observable
        // instead of letting the Yandex Music web app load and strip the fragment.
        .arg("--host-resolver-rules=MAP music.yandex.ru 0.0.0.0")
        .arg("--new-window")
        .arg(YANDEX_OAUTH_AUTHORIZE_URL)
        .stdin(Stdio::null());
    #[cfg(target_os = "macos")]
    command.arg("--use-mock-keychain");
    command.stdout(Stdio::null()).stderr(match log_file {
        Some(file) => Stdio::from(file),
        None => Stdio::null(),
    });
    let child = command.spawn().map_err(|err| {
        RumpError::Auth(format!(
            "failed to launch browser {}: {err}",
            browser.display()
        ))
    })?;
    let mut login = BrowserLogin {
        child: Some(child),
        port,
        log_path,
    };
    login.wait_for_devtools(http).await?;
    Ok(login)
}

fn free_port() -> Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|err| {
        RumpError::Config(format!("failed to reserve a local debugging port: {err}"))
    })?;
    let port = listener
        .local_addr()
        .map_err(|err| RumpError::Config(format!("failed to read local port: {err}")))?
        .port();
    Ok(port)
}

fn prepare_profile_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir).map_err(|err| {
        RumpError::Config(format!(
            "failed to create browser profile dir {}: {err}",
            dir.display()
        ))
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

pub fn find_browser() -> Option<PathBuf> {
    if let Some(custom) = std::env::var_os("RUMP_LOGIN_BROWSER").filter(|value| !value.is_empty()) {
        let text = custom.to_string_lossy();
        if text.contains('/') || text.contains('\\') {
            let path = PathBuf::from(custom);
            return is_executable(&path).then_some(path);
        }
        if let Some(path) = find_in_path(&custom) {
            return Some(path);
        }
        let path = PathBuf::from(custom);
        return is_executable(&path).then_some(path);
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        BROWSER_CANDIDATES
            .iter()
            .find_map(|name| find_in_path(OsStr::new(name)))
    }
    #[cfg(target_os = "macos")]
    {
        macos_browser_candidates()
            .into_iter()
            .chain(
                BROWSER_CANDIDATES
                    .iter()
                    .filter_map(|name| find_in_path(OsStr::new(name))),
            )
            .find(|path| is_executable(path))
    }
    #[cfg(windows)]
    {
        windows_browser_candidates()
            .into_iter()
            .chain(
                WINDOWS_BROWSER_EXES
                    .iter()
                    .filter_map(|name| find_in_path(OsStr::new(name))),
            )
            .find(|path| is_executable(path))
    }
}

#[cfg(target_os = "macos")]
fn macos_browser_candidates() -> Vec<PathBuf> {
    let mut roots = vec![PathBuf::from("/Applications")];
    if let Some(home) = std::env::var_os("HOME").filter(|value| !value.is_empty()) {
        roots.push(PathBuf::from(home).join("Applications"));
    }
    roots
        .into_iter()
        .flat_map(|root| {
            MACOS_BROWSER_BUNDLES
                .iter()
                .map(move |bundle| root.join(bundle))
        })
        .collect()
}

#[cfg(windows)]
fn windows_browser_candidates() -> Vec<PathBuf> {
    const RELATIVE: [&str; 5] = [
        r"Google\Chrome\Application\chrome.exe",
        r"Microsoft\Edge\Application\msedge.exe",
        r"BraveSoftware\Brave-Browser\Application\brave.exe",
        r"Vivaldi\Application\vivaldi.exe",
        r"Yandex\YandexBrowser\Application\browser.exe",
    ];
    let mut roots = Vec::new();
    for var in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
        if let Some(dir) = std::env::var_os(var).filter(|value| !value.is_empty()) {
            roots.push(PathBuf::from(dir));
        }
    }
    let mut candidates = Vec::with_capacity(roots.len() * RELATIVE.len());
    for root in &roots {
        for rel in RELATIVE {
            candidates.push(root.join(rel));
        }
    }
    candidates
}

fn find_in_path(name: &OsStr) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable(candidate))
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path)
            .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

fn sanitize_log_line(line: &str) -> String {
    let sanitized = match line.find("access_token=") {
        Some(index) => &line[..index],
        None => line,
    };
    let trimmed = sanitized.trim();
    if trimmed.chars().count() > 160 {
        let cut: String = trimmed.chars().take(157).collect();
        format!("{cut}...")
    } else {
        trimmed.to_string()
    }
}

#[derive(Debug, PartialEq, Eq)]
enum LoginRedirect {
    Token(String),
    Denied(String),
}

fn extract_login_result(pages_json: &str) -> Option<LoginRedirect> {
    let pages: Vec<Value> = serde_json::from_str(pages_json).ok()?;
    for page in pages {
        if page.get("type").and_then(Value::as_str) != Some("page") {
            continue;
        }
        let Some(url) = page.get("url").and_then(Value::as_str) else {
            continue;
        };
        if let Some(token) = token_from_redirect(url) {
            return Some(LoginRedirect::Token(token));
        }
        if (url.starts_with("https://music.yandex.") || url.starts_with("http://music.yandex."))
            && (url.contains("#error=") || url.contains("?error="))
        {
            let message = fragment_param(url, "error_description")
                .or_else(|| fragment_param(url, "error"))
                .unwrap_or_else(|| "access denied".to_string());
            return Some(LoginRedirect::Denied(message));
        }
    }
    None
}

fn fragment_param(url: &str, key: &str) -> Option<String> {
    let params = url
        .split_once('#')
        .map(|(_, params)| params)
        .or_else(|| url.split_once('?').map(|(_, params)| params))?;
    for pair in params.split('&') {
        let Some((name, value)) = pair.split_once('=') else {
            continue;
        };
        if name == key && !value.is_empty() {
            return Some(value.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_token_from_redirect_page() {
        let pages = r#"[
            {"type":"background_page","url":"chrome-extension://abc/background.html"},
            {"type":"page","url":"https://music.yandex.ru/#access_token=AQAAAA123&token_type=bearer&expires_in=10"}
        ]"#;
        assert_eq!(
            extract_login_result(pages),
            Some(LoginRedirect::Token("AQAAAA123".into()))
        );
    }

    #[test]
    fn ignores_login_pages_without_token() {
        let pages = r#"[
            {"type":"page","url":"https://passport.yandex.ru/auth?retpath=oauth"}
        ]"#;
        assert_eq!(extract_login_result(pages), None);
    }

    #[test]
    fn extracts_oauth_error_from_redirect_page() {
        let pages = r#"[
            {"type":"page","url":"https://music.yandex.ru/#error=access_denied&error_description=denied_by_user"}
        ]"#;
        assert_eq!(
            extract_login_result(pages),
            Some(LoginRedirect::Denied("denied_by_user".into()))
        );
    }

    #[test]
    fn redacts_tokens_from_log_lines() {
        assert_eq!(
            sanitize_log_line("navigating https://music.yandex.ru/#access_token=SECRET"),
            "navigating https://music.yandex.ru/#"
        );
        assert_eq!(sanitize_log_line("Missing X server"), "Missing X server");
    }
}
