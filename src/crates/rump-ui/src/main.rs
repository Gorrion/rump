#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod app;
mod brand;
#[cfg(target_os = "linux")]
mod desktop;
mod equalizer;
mod hotkeys;
mod i18n;
mod icons;
mod prefs;
mod state;
mod theme;
#[cfg(target_os = "linux")]
mod tray;
#[cfg(not(target_os = "linux"))]
#[path = "tray_stub.rs"]
mod tray;
mod visualizer;

use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use clap::Parser;
use rump_core::{Paths, Settings, default_socket_path};

use crate::app::RumpApp;
use crate::hotkeys::spawn_global_hotkeys;
use crate::prefs::{MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH, UiState};
use crate::state::{
    Model, SharedModel, SpawnedDaemon, UiCommand, lock_model, socket_connectable,
    spawn_command_thread, spawn_event_thread,
};
use crate::tray::{WindowAction, spawn_tray};

/// Minimal visual frontend for the headless Rump audio daemon.
#[derive(Debug, Parser)]
#[command(name = "rump-ui", version, about)]
struct Args {
    /// Unix socket path of the rumpd IPC API.
    #[arg(long, env = "RUMP_SOCKET", value_name = "PATH")]
    socket: Option<PathBuf>,
    /// Never attempt to spawn rumpd automatically.
    #[arg(long)]
    no_spawn: bool,
    /// Keep the window above other windows (handy for a compact side panel).
    #[arg(long)]
    always_on_top: bool,
    /// Disable the Linux system tray / status-notifier menu.
    #[arg(long)]
    no_tray: bool,
    /// Disable global X11 hotkeys (in-app keyboard shortcuts still work).
    #[arg(long)]
    no_global_hotkeys: bool,
}

fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}

/// NVIDIA's Wayland explicit-sync present path leaks host memory on every swap
/// (one libwayland-client event closure per frame). Disabling it falls back to
/// implicit sync and stops the leak; re-exec once so the driver sees the variable
/// before EGL initializes.
#[cfg(target_os = "linux")]
fn apply_nvidia_wayland_workaround() {
    use std::ffi::OsString;
    use std::os::unix::process::CommandExt;

    let on_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty());
    if !on_wayland
        || std::env::var_os("__NV_DISABLE_EXPLICIT_SYNC").is_some()
        || !std::path::Path::new("/proc/driver/nvidia/version").exists()
    {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let err = std::process::Command::new(exe)
        .args(args)
        .env("__NV_DISABLE_EXPLICIT_SYNC", "1")
        .exec();
    tracing::warn!(error = %err, "failed to enable NVIDIA Wayland explicit-sync workaround");
}

fn main() {
    init_tracing();
    let args = Args::parse();
    #[cfg(target_os = "linux")]
    apply_nvidia_wayland_workaround();
    #[cfg(target_os = "linux")]
    desktop::ensure_desktop_entry();
    let socket = args.socket.unwrap_or_else(default_socket_path);
    let always_on_top = args.always_on_top;
    let no_spawn = args.no_spawn;
    let no_tray = args.no_tray;
    let no_global_hotkeys = args.no_global_hotkeys;
    let hotkeys = Settings::load_from(&Paths::resolve()).hotkeys;

    let spawned_daemon = if !no_spawn && !socket_connectable(&socket) {
        let child = SpawnedDaemon::spawn(&socket);
        if child.is_none() {
            tracing::warn!(
                socket = %socket.display(),
                "could not spawn rumpd; start it manually or use --no-spawn"
            );
        }
        child
    } else {
        None
    };

    let shared: SharedModel = Arc::new(Mutex::new(Model::default()));
    let (command_tx, command_rx) = mpsc::channel::<UiCommand>();
    let (window_tx, window_rx) = mpsc::channel::<WindowAction>();

    // Load persisted UI state before building the viewport so the last window size is restored.
    let ui_state = UiState::load_for_startup(&UiState::path());
    lock_model(&shared).language = ui_state.language;
    let window_size = ui_state.window_size_or_default();

    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title("Rump")
        .with_app_id("rump")
        .with_icon(Arc::new(brand::window_icon()))
        .with_position([24.0, 40.0])
        .with_inner_size(window_size)
        .with_min_inner_size([MIN_WINDOW_WIDTH, MIN_WINDOW_HEIGHT]);
    if always_on_top {
        viewport = viewport.with_always_on_top();
    }
    let native_options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let result = eframe::run_native(
        "Rump",
        native_options,
        Box::new(move |cc| {
            let ctx = cc.egui_ctx.clone();
            let tray_handle = if no_tray {
                None
            } else {
                spawn_tray(
                    shared.clone(),
                    command_tx.clone(),
                    window_tx.clone(),
                    ctx.clone(),
                )
            };
            if !no_global_hotkeys {
                spawn_global_hotkeys(
                    hotkeys.clone(),
                    shared.clone(),
                    command_tx.clone(),
                    ctx.clone(),
                );
            }
            spawn_event_thread(socket.clone(), shared.clone(), ctx.clone(), tray_handle);
            spawn_command_thread(socket.clone(), command_rx, shared.clone(), ctx);
            Ok(Box::new(RumpApp::new(
                cc,
                socket,
                shared,
                command_tx,
                spawned_daemon,
                window_rx,
                hotkeys,
                ui_state,
            )))
        }),
    );
    if let Err(err) = result {
        eprintln!("rump-ui: {err}");
        std::process::exit(1);
    }
}
