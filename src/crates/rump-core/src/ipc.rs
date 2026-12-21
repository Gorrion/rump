#[cfg(windows)]
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::broadcast;

use crate::commands::{DispatchReply, dispatch_raw};
use crate::engine::Engine;
use crate::error::{Result, RumpError};
use crate::events::Event;
use crate::protocol::{Request, Response};

#[cfg(windows)]
const WINDOWS_IPC_HOST: &str = "127.0.0.1";

/// Blocking IPC stream used by the synchronous CLI client, UI and tests.
#[cfg(unix)]
pub type BlockingStream = std::os::unix::net::UnixStream;

/// On Windows the daemon listens on a loopback TCP port and publishes the port in the
/// IPC path file; the blocking client reads that file and connects over loopback.
#[cfg(windows)]
pub struct BlockingStream {
    inner: std::net::TcpStream,
}

#[cfg(windows)]
impl BlockingStream {
    pub fn try_clone(&self) -> std::io::Result<Self> {
        Ok(Self {
            inner: self.inner.try_clone()?,
        })
    }
}

#[cfg(windows)]
impl Read for BlockingStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf)
    }
}

#[cfg(windows)]
impl Write for BlockingStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// Connect to the daemon's blocking IPC endpoint.
pub fn connect_blocking(socket_path: &Path) -> std::io::Result<BlockingStream> {
    #[cfg(unix)]
    {
        std::os::unix::net::UnixStream::connect(socket_path)
    }
    #[cfg(windows)]
    {
        let port = read_windows_port(socket_path)?;
        let stream = std::net::TcpStream::connect((WINDOWS_IPC_HOST, port))?;
        let _ = stream.set_nodelay(true);
        Ok(BlockingStream { inner: stream })
    }
}

#[cfg(windows)]
fn read_windows_port(socket_path: &Path) -> std::io::Result<u16> {
    let text = std::fs::read_to_string(socket_path)?;
    text.trim().parse::<u16>().map_err(|err| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("invalid rumpd port file: {err}"),
        )
    })
}

fn ensure_parent_dir(socket_path: &Path) -> Result<()> {
    if let Some(parent) = socket_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| {
            RumpError::Config(format!(
                "failed to create runtime dir {}: {e}",
                parent.display()
            ))
        })?;
    }
    Ok(())
}

/// Bind the IPC endpoint and serve requests/events until the task is cancelled.
/// Removes stale endpoint files left behind by a crashed daemon.
pub async fn serve(socket_path: &Path, engine: Engine) -> Result<()> {
    ensure_parent_dir(socket_path)?;
    #[cfg(unix)]
    {
        serve_unix(socket_path, engine).await
    }
    #[cfg(windows)]
    {
        serve_windows(socket_path, engine).await
    }
}

#[cfg(unix)]
async fn serve_unix(socket_path: &Path, engine: Engine) -> Result<()> {
    use tokio::net::{UnixListener, UnixStream};

    if socket_path.exists() {
        match UnixStream::connect(socket_path).await {
            Ok(_) => {
                return Err(RumpError::Config(format!(
                    "another rumpd is already listening on {}",
                    socket_path.display()
                )));
            }
            Err(_) => {
                std::fs::remove_file(socket_path).map_err(|e| {
                    RumpError::Config(format!(
                        "failed to remove stale socket {}: {e}",
                        socket_path.display()
                    ))
                })?;
            }
        }
    }
    let listener = UnixListener::bind(socket_path).map_err(|e| {
        RumpError::Config(format!(
            "failed to bind IPC socket {}: {e}",
            socket_path.display()
        ))
    })?;
    let _guard = SocketFileGuard(socket_path.to_path_buf());
    set_socket_permissions(socket_path)?;

    loop {
        match listener.accept().await {
            Ok((stream, _addr)) => {
                let engine = engine.clone();
                tokio::spawn(async move {
                    if let Err(err) = handle_connection(stream, engine).await {
                        tracing::debug!(error = %err, "IPC connection ended");
                    }
                });
            }
            Err(err) => {
                tracing::warn!(error = %err, "IPC accept failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

#[cfg(windows)]
async fn serve_windows(socket_path: &Path, engine: Engine) -> Result<()> {
    if socket_path.exists() {
        let connectable = read_windows_port(socket_path).ok().is_some_and(|port| {
            std::net::TcpStream::connect_timeout(
                &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
                Duration::from_millis(300),
            )
            .is_ok()
        });
        if connectable {
            return Err(RumpError::Config(format!(
                "another rumpd is already listening on {}",
                socket_path.display()
            )));
        }
        std::fs::remove_file(socket_path).map_err(|e| {
            RumpError::Config(format!(
                "failed to remove stale IPC file {}: {e}",
                socket_path.display()
            ))
        })?;
    }

    let listener = tokio::net::TcpListener::bind((WINDOWS_IPC_HOST, 0))
        .await
        .map_err(|e| RumpError::Config(format!("failed to bind IPC listener: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| RumpError::Config(format!("failed to read IPC listener address: {e}")))?
        .port();
    std::fs::write(socket_path, format!("{port}\n")).map_err(|e| {
        RumpError::Config(format!(
            "failed to write IPC port file {}: {e}",
            socket_path.display()
        ))
    })?;
    let _guard = SocketFileGuard(socket_path.to_path_buf());
    tracing::info!(port, file = %socket_path.display(), "IPC loopback listener ready");

    loop {
        match listener.accept().await {
            Ok((stream, _addr)) => {
                let _ = stream.set_nodelay(true);
                let engine = engine.clone();
                tokio::spawn(async move {
                    if let Err(err) = handle_connection(stream, engine).await {
                        tracing::debug!(error = %err, "IPC connection ended");
                    }
                });
            }
            Err(err) => {
                tracing::warn!(error = %err, "IPC accept failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

/// Removes the socket/port file only when the process that bound it exits or is cancelled.
struct SocketFileGuard(PathBuf);

impl Drop for SocketFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(unix)]
fn set_socket_permissions(socket_path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o600)).map_err(|e| {
        RumpError::Config(format!(
            "failed to set permissions on {}: {e}",
            socket_path.display()
        ))
    })?;
    Ok(())
}

async fn send_line<W, T>(writer: &mut W, message: &T) -> std::io::Result<()>
where
    W: AsyncWriteExt + Unpin,
    T: Serialize,
{
    let mut bytes = serde_json::to_vec(message).map_err(std::io::Error::other)?;
    bytes.push(b'\n');
    writer.write_all(&bytes).await?;
    writer.flush().await
}

#[derive(Deserialize)]
struct WireRequest<'a> {
    #[serde(default)]
    id: Option<u64>,
    action: String,
    #[serde(borrow, default)]
    params: Option<&'a RawValue>,
}

#[derive(Serialize)]
struct WireResponse<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<u64>,
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<&'a DispatchReply>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a str>,
}

async fn handle_connection<S>(stream: S, engine: Engine) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (reader, mut writer) = tokio::io::split(stream);
    let mut lines = BufReader::new(reader).lines();
    let mut events_rx: Option<broadcast::Receiver<Event>> = None;

    loop {
        let line_result = if let Some(rx) = events_rx.as_mut() {
            tokio::select! {
                line = lines.next_line() => line,
                event = rx.recv() => {
                    match event {
                        Ok(event) => {
                            if send_line(&mut writer, &event).await.is_err() {
                                break;
                            }
                            continue;
                        }
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            tracing::debug!(skipped, "IPC subscriber lagged behind events");
                            continue;
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        } else {
            lines.next_line().await
        };

        let Some(line) = line_result? else {
            break;
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }

        let request = match serde_json::from_str::<WireRequest<'_>>(line) {
            Ok(request) => request,
            Err(err) => {
                let message = format!("invalid request JSON: {err}");
                let response = WireResponse {
                    id: None,
                    ok: false,
                    data: None,
                    error: Some(&message),
                };
                if send_line(&mut writer, &response).await.is_err() {
                    break;
                }
                continue;
            }
        };

        if request.action == "subscribe" {
            let data = DispatchReply::Value(json!({ "subscribed": true }));
            let response = WireResponse {
                id: request.id,
                ok: true,
                data: Some(&data),
                error: None,
            };
            if send_line(&mut writer, &response).await.is_err() {
                break;
            }
            if events_rx.is_none() {
                // Subscribe before snapshotting so no event is lost in between.
                events_rx = Some(engine.subscribe());
            }
            let initial = [
                Event::State(Box::new(engine.snapshot())),
                Event::Queue(Box::new(engine.queue_snapshot())),
                Event::History(engine.history_entries()),
                Event::Viz(engine.viz_snapshot()),
            ];
            let mut failed = false;
            for event in initial {
                if send_line(&mut writer, &event).await.is_err() {
                    failed = true;
                    break;
                }
            }
            if failed {
                break;
            }
            continue;
        }

        match dispatch_raw(&engine, &request.action, request.params).await {
            Ok(data) => {
                let response = WireResponse {
                    id: request.id,
                    ok: true,
                    data: Some(&data),
                    error: None,
                };
                if send_line(&mut writer, &response).await.is_err() {
                    break;
                }
            }
            Err(err) => {
                let message = err.to_string();
                let response = WireResponse {
                    id: request.id,
                    ok: false,
                    data: None,
                    error: Some(&message),
                };
                if send_line(&mut writer, &response).await.is_err() {
                    break;
                }
            }
        }
    }
    Ok(())
}

/// Blocking IPC client used by the CLI and tests.
pub struct IpcClient {
    stream: BlockingStream,
    reader: std::io::BufReader<BlockingStream>,
    next_id: u64,
}

impl IpcClient {
    pub fn connect(socket_path: &Path) -> Result<Self> {
        let stream = connect_blocking(socket_path).map_err(|source| {
            RumpError::DaemonUnavailable {
                path: socket_path.to_path_buf(),
                source,
            }
        })?;
        let reader_stream = stream.try_clone().map_err(RumpError::Io)?;
        Ok(Self {
            stream,
            reader: std::io::BufReader::new(reader_stream),
            next_id: 0,
        })
    }

    pub fn call(&mut self, action: &str, params: Value) -> Result<Value> {
        use std::io::{BufRead, Write};
        self.next_id = self.next_id.wrapping_add(1);
        let id = self.next_id;
        let request = Request::new(Some(id), action, params);
        let mut line = request.to_line()?;
        line.push('\n');
        self.stream.write_all(line.as_bytes())?;
        self.stream.flush()?;

        let mut buffer = String::new();
        loop {
            buffer.clear();
            let read = self.reader.read_line(&mut buffer)?;
            if read == 0 {
                return Err(RumpError::Remote(
                    "daemon closed the IPC connection".to_string(),
                ));
            }
            let trimmed = buffer.trim();
            if trimmed.is_empty() {
                continue;
            }
            // One-shot call connections are not subscribed, so replies are always plain responses.
            let response: Response = serde_json::from_str(trimmed)?;
            if response.id.is_some_and(|response_id| response_id != id) {
                continue;
            }
            if response.ok {
                return Ok(response.data.unwrap_or(Value::Null));
            }
            return Err(RumpError::Remote(
                response
                    .error
                    .unwrap_or_else(|| "daemon returned an error".into()),
            ));
        }
    }

    pub fn call_typed<T: DeserializeOwned>(&mut self, action: &str, params: Value) -> Result<T> {
        let data = self.call(action, params)?;
        serde_json::from_value(data).map_err(RumpError::from)
    }

    /// Send a request and validate only the response envelope, skipping the payload.
    pub fn call_discard(&mut self, action: &str, params: &Value) -> Result<()> {
        use std::io::{BufRead, Write};
        self.next_id = self.next_id.wrapping_add(1);
        let id = self.next_id;
        let request = RequestRef {
            id: Some(id),
            action,
            params,
        };
        let mut line = serde_json::to_string(&request)?;
        line.push('\n');
        self.stream.write_all(line.as_bytes())?;
        self.stream.flush()?;

        let mut buffer = String::new();
        loop {
            buffer.clear();
            let read = self.reader.read_line(&mut buffer)?;
            if read == 0 {
                return Err(RumpError::Remote(
                    "daemon closed the IPC connection".to_string(),
                ));
            }
            let trimmed = buffer.trim();
            if trimmed.is_empty() {
                continue;
            }
            let meta: ResponseMeta = serde_json::from_str(trimmed)?;
            if meta.id.is_some_and(|response_id| response_id != id) {
                continue;
            }
            if meta.ok {
                return Ok(());
            }
            return Err(RumpError::Remote(
                meta.error
                    .unwrap_or_else(|| "daemon returned an error".into()),
            ));
        }
    }
}

#[derive(Serialize)]
struct RequestRef<'a> {
    id: Option<u64>,
    action: &'a str,
    #[serde(skip_serializing_if = "Value::is_null")]
    params: &'a Value,
}

#[derive(Deserialize)]
struct ResponseMeta {
    #[serde(default)]
    id: Option<u64>,
    ok: bool,
    #[serde(default)]
    error: Option<String>,
}

/// One-shot IPC call: connects, sends one request, returns the response payload.
pub fn call(socket_path: &Path, action: &str, params: Value) -> Result<Value> {
    let mut client = IpcClient::connect(socket_path)?;
    client.call(action, params)
}

/// One-shot IPC call that skips deserializing the response payload.
pub fn call_discard(socket_path: &Path, action: &str, params: &Value) -> Result<()> {
    let mut client = IpcClient::connect(socket_path)?;
    client.call_discard(action, params)
}

/// Default IPC endpoint location, honoring RUMP_SOCKET.
pub fn default_socket_path() -> PathBuf {
    match std::env::var_os("RUMP_SOCKET").filter(|v| !v.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => crate::paths::Paths::resolve().socket_path,
    }
}
