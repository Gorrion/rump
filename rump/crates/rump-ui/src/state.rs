use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::{Child, Command as ProcessCommand, Stdio};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use eframe::egui;
use rump_core::protocol::parse_server_message;
use rump_core::{
    Event, HistoryEntry, MessageLevel, PlayerSnapshot, QueueSnapshot, ServerMessage, VizFrame,
};
use serde_json::Value;

pub type Reply = Result<Value, String>;

/// Latest core data mirrored from the IPC event stream, plus UI-notification state.
#[derive(Default)]
pub struct Model {
    pub snapshot: PlayerSnapshot,
    pub queue: QueueSnapshot,
    pub history: Vec<HistoryEntry>,
    pub viz: VizFrame,
    pub connected: bool,
    pub connection_error: Option<String>,
    pub versions: Versions,
    pub notices: VecDeque<Notice>,
}

pub struct Notice {
    pub level: MessageLevel,
    pub text: String,
    pub at: Instant,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Versions {
    pub state: u64,
    pub queue: u64,
    pub history: u64,
    pub viz: u64,
}

/// One fire-and-forget (or reply-carrying) IPC command issued by the UI.
pub struct UiCommand {
    pub action: String,
    pub params: Value,
    pub reply: Option<Sender<Reply>>,
}

pub type SharedModel = Arc<Mutex<Model>>;

pub fn lock_model(shared: &SharedModel) -> MutexGuard<'_, Model> {
    shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn push_notice(shared: &SharedModel, level: MessageLevel, text: impl Into<String>) {
    let mut model = lock_model(shared);
    model.notices.push_back(Notice {
        level,
        text: text.into(),
        at: Instant::now(),
    });
    while model.notices.len() > 12 {
        model.notices.pop_front();
    }
}

/// Background thread that keeps a subscribed IPC connection alive and mirrors events.
pub fn spawn_event_thread(socket: PathBuf, shared: SharedModel, ctx: egui::Context) {
    let _ = std::thread::Builder::new()
        .name("rump-ui-events".to_string())
        .spawn(move || {
            loop {
                match connect_subscribed(&socket) {
                    Ok(stream) => {
                        {
                            let mut model = lock_model(&shared);
                            model.connected = true;
                            model.connection_error = None;
                            model.versions.state = model.versions.state.wrapping_add(1);
                        }
                        ctx.request_repaint();
                        read_events(stream, &shared, &ctx);
                        {
                            let mut model = lock_model(&shared);
                            model.connected = false;
                            model.versions.state = model.versions.state.wrapping_add(1);
                        }
                        ctx.request_repaint();
                    }
                    Err(err) => {
                        let message = format!("rumpd unreachable at {}: {err}", socket.display());
                        let mut model = lock_model(&shared);
                        let changed = model.connection_error.as_deref() != Some(message.as_str());
                        model.connected = false;
                        model.connection_error = Some(message);
                        if changed {
                            model.versions.state = model.versions.state.wrapping_add(1);
                            drop(model);
                            ctx.request_repaint();
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(600));
            }
        });
}

fn connect_subscribed(socket: &Path) -> std::io::Result<std::os::unix::net::UnixStream> {
    use std::io::Write;
    let mut stream = std::os::unix::net::UnixStream::connect(socket)?;
    stream.write_all(b"{\"action\":\"subscribe\",\"params\":{}}\n")?;
    stream.flush()?;
    Ok(stream)
}

fn read_events(stream: std::os::unix::net::UnixStream, shared: &SharedModel, ctx: &egui::Context) {
    use std::io::BufRead;
    let mut reader = std::io::BufReader::new(stream);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match parse_server_message(trimmed) {
            Ok(ServerMessage::Event(event)) => {
                apply_event(shared, event);
                ctx.request_repaint();
            }
            Ok(ServerMessage::Response(_)) => {}
            Err(_) => {}
        }
    }
}

fn apply_event(shared: &SharedModel, event: Event) {
    let mut model = lock_model(shared);
    match event {
        Event::State(snapshot) => {
            model.snapshot = *snapshot;
            model.versions.state = model.versions.state.wrapping_add(1);
        }
        Event::Queue(queue) => {
            model.queue = *queue;
            model.versions.queue = model.versions.queue.wrapping_add(1);
        }
        Event::History(history) => {
            model.history = history;
            model.versions.history = model.versions.history.wrapping_add(1);
        }
        Event::Viz(frame) => {
            model.viz = frame;
            model.versions.viz = model.versions.viz.wrapping_add(1);
        }
        Event::Message(message) => {
            model.notices.push_back(Notice {
                level: message.level,
                text: message.text,
                at: Instant::now(),
            });
            while model.notices.len() > 12 {
                model.notices.pop_front();
            }
        }
    }
}

/// Background thread that executes UI commands against the daemon, one connection per call.
pub fn spawn_command_thread(
    socket: PathBuf,
    rx: Receiver<UiCommand>,
    shared: SharedModel,
    ctx: egui::Context,
) {
    let _ = std::thread::Builder::new()
        .name("rump-ui-commands".to_string())
        .spawn(move || {
            while let Ok(command) = rx.recv() {
                let result = rump_core::call(&socket, &command.action, command.params.clone())
                    .map_err(|err| err.to_string());
                if let Err(err) = &result
                    && command.reply.is_none()
                {
                    push_notice(&shared, MessageLevel::Error, err.clone());
                    ctx.request_repaint();
                }
                if let Some(reply) = command.reply {
                    let _ = reply.send(result);
                }
            }
        });
}

/// Spawn a sibling/`PATH` `rumpd` pointed at the same socket. Returns `None` if not found.
pub fn spawn_daemon(socket: &Path) -> Option<Child> {
    let sibling = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("rumpd")))
        .filter(|path| path.is_file());
    let program = sibling.unwrap_or_else(|| PathBuf::from("rumpd"));
    let mut command = ProcessCommand::new(program);
    command
        .arg("--socket")
        .arg(socket)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    command.spawn().ok()
}

pub fn socket_connectable(socket: &Path) -> bool {
    std::os::unix::net::UnixStream::connect(socket).is_ok()
}

/// Opens an HTTPS URL in the default browser via `xdg-open`/`gio`.
pub fn open_in_browser(url: &str) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("refusing to open a non-HTTPS URL".to_string());
    }
    let spawned = ProcessCommand::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .or_else(|_| {
            ProcessCommand::new("gio")
                .arg("open")
                .arg(url)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
        });
    match spawned {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(())
        }
        Err(err) => Err(format!("could not launch a browser: {err}")),
    }
}
