use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::broadcast;

use crate::commands::dispatch;
use crate::engine::Engine;
use crate::error::{Result, RumpError};
use crate::events::Event;
use crate::protocol::{Request, Response, ServerMessage, parse_server_message};

/// Bind the IPC socket and serve requests/events until the task is cancelled.
/// Removes stale socket files left behind by a crashed daemon.
pub async fn serve(socket_path: &Path, engine: Engine) -> Result<()> {
    prepare_socket(socket_path).await?;
    let listener = UnixListener::bind(socket_path).map_err(|e| {
        RumpError::Config(format!(
            "failed to bind IPC socket {}: {e}",
            socket_path.display()
        ))
    })?;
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

/// Remove the socket file created by this daemon on shutdown.
pub fn cleanup_socket(socket_path: &Path) {
    let _ = std::fs::remove_file(socket_path);
}

async fn prepare_socket(socket_path: &Path) -> Result<()> {
    if let Some(parent) = socket_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            RumpError::Config(format!(
                "failed to create runtime dir {}: {e}",
                parent.display()
            ))
        })?;
    }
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
    Ok(())
}

fn set_socket_permissions(socket_path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o600)).map_err(
            |e| {
                RumpError::Config(format!(
                    "failed to set permissions on {}: {e}",
                    socket_path.display()
                ))
            },
        )?;
    }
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

async fn handle_connection(stream: UnixStream, engine: Engine) -> Result<()> {
    let (reader, mut writer) = stream.into_split();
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

        let request = match serde_json::from_str::<Request>(line) {
            Ok(request) => request,
            Err(err) => {
                let response = Response::err(None, format!("invalid request JSON: {err}"));
                if send_line(&mut writer, &response).await.is_err() {
                    break;
                }
                continue;
            }
        };

        if request.action == "subscribe" {
            let response = Response::ok(request.id, Some(json!({ "subscribed": true })));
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

        let response = match dispatch(&engine, &request.action, &request.params).await {
            Ok(data) => Response::ok(request.id, Some(data)),
            Err(err) => Response::err(request.id, err.to_string()),
        };
        if send_line(&mut writer, &response).await.is_err() {
            break;
        }
    }
    Ok(())
}

/// Blocking IPC client used by the CLI and tests.
pub struct IpcClient {
    stream: std::os::unix::net::UnixStream,
    reader: std::io::BufReader<std::os::unix::net::UnixStream>,
    next_id: u64,
}

impl IpcClient {
    pub fn connect(socket_path: &Path) -> Result<Self> {
        use std::io::BufReader as StdBufReader;
        let stream = std::os::unix::net::UnixStream::connect(socket_path).map_err(|source| {
            RumpError::DaemonUnavailable {
                path: socket_path.to_path_buf(),
                source,
            }
        })?;
        let reader_stream = stream.try_clone().map_err(RumpError::Io)?;
        Ok(Self {
            stream,
            reader: StdBufReader::new(reader_stream),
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
            match parse_server_message(trimmed)? {
                ServerMessage::Response(response) => {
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
                ServerMessage::Event(_) => continue,
            }
        }
    }

    pub fn call_typed<T: DeserializeOwned>(&mut self, action: &str, params: Value) -> Result<T> {
        let data = self.call(action, params)?;
        serde_json::from_value(data).map_err(RumpError::from)
    }
}

/// One-shot IPC call: connects, sends one request, returns the response payload.
pub fn call(socket_path: &Path, action: &str, params: Value) -> Result<Value> {
    let mut client = IpcClient::connect(socket_path)?;
    client.call(action, params)
}

/// Default socket location, honoring RUMP_SOCKET.
pub fn default_socket_path() -> PathBuf {
    match std::env::var_os("RUMP_SOCKET").filter(|v| !v.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => crate::paths::Paths::resolve().socket_path,
    }
}
