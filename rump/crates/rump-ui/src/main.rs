mod app;
mod state;

use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use clap::Parser;
use rump_core::default_socket_path;

use crate::app::RumpApp;
use crate::state::{
    Model, SharedModel, UiCommand, socket_connectable, spawn_command_thread, spawn_daemon,
    spawn_event_thread,
};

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
    /// Keep all windows above other windows (handy for a compact side panel).
    #[arg(long)]
    always_on_top: bool,
}

fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}

fn main() {
    init_tracing();
    let args = Args::parse();
    let socket = args.socket.unwrap_or_else(default_socket_path);
    let always_on_top = args.always_on_top;

    let spawned_daemon = if !args.no_spawn && !socket_connectable(&socket) {
        let child = spawn_daemon(&socket);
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

    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title("Rump")
        .with_app_id("rump")
        .with_position([24.0, 40.0])
        .with_inner_size([360.0, 330.0])
        .with_min_inner_size([320.0, 300.0]);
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
            spawn_event_thread(socket.clone(), shared.clone(), ctx.clone());
            spawn_command_thread(socket.clone(), command_rx, shared.clone(), ctx);
            Ok(Box::new(RumpApp::new(
                cc,
                socket,
                shared,
                command_tx,
                spawned_daemon,
                always_on_top,
            )))
        }),
    );
    if let Err(err) = result {
        eprintln!("rump-ui: {err}");
        std::process::exit(1);
    }
}
