use std::path::PathBuf;

use clap::Parser;
use rump_cli::init_tracing;
use rump_core::{Engine, EngineOptions, Paths};

/// Headless Rump audio daemon: audio engine, local IPC and optional HTTP API.
#[derive(Debug, Parser)]
#[command(name = "rumpd", version, about)]
struct Args {
    /// Unix socket path for the local IPC API (defaults to $XDG_RUNTIME_DIR/rump/rumpd.sock).
    #[arg(long, env = "RUMP_SOCKET", value_name = "PATH")]
    socket: Option<PathBuf>,
    /// Enable the local HTTP API on this port (0 picks a free port).
    #[arg(long, value_name = "PORT")]
    http_port: Option<u16>,
    /// ALSA PCM device name (falls back to the null sink if opening fails).
    #[arg(long, env = "RUMP_AUDIO_DEVICE", value_name = "DEVICE")]
    audio_device: Option<String>,
    /// Never touch audio hardware; pace playback with the null sink.
    #[arg(long)]
    null_audio: bool,
}

#[tokio::main]
async fn main() {
    init_tracing();
    if let Err(err) = run().await {
        eprintln!("rumpd: {err:#}");
        std::process::exit(1);
    }
}

async fn run() -> anyhow::Result<()> {
    let args = Args::parse();
    let mut paths = Paths::resolve();
    if let Some(socket) = args.socket {
        if let Some(parent) = socket.parent().filter(|p| !p.as_os_str().is_empty()) {
            paths.runtime_dir = parent.to_path_buf();
        }
        paths.socket_path = socket;
    }
    paths.ensure_dirs()?;
    let socket_path = paths.socket_path.clone();

    let engine = Engine::new(EngineOptions {
        paths,
        audio_device: args.audio_device,
        force_null_audio: args.null_audio,
        http_port: args.http_port,
    })
    .await?;

    tracing::info!(socket = %socket_path.display(), "rumpd listening");
    if let Some(port) = engine.snapshot().http_port {
        tracing::info!("HTTP API listening on http://127.0.0.1:{port}/");
    }

    let serve = rump_core::ipc::serve(&socket_path, engine.clone());
    tokio::pin!(serve);
    let result = tokio::select! {
        result = &mut serve => result,
        _ = shutdown_signal() => {
            tracing::info!("shutdown signal received");
            Ok(())
        }
    };

    rump_core::ipc::cleanup_socket(&socket_path);
    engine.shutdown().await;
    result?;
    Ok(())
}

#[cfg(unix)]
async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = match signal(SignalKind::terminate()) {
        Ok(stream) => stream,
        Err(err) => {
            tracing::warn!(error = %err, "failed to install SIGTERM handler");
            let _ = tokio::signal::ctrl_c().await;
            return;
        }
    };
    let mut interrupt = match signal(SignalKind::interrupt()) {
        Ok(stream) => stream,
        Err(err) => {
            tracing::warn!(error = %err, "failed to install SIGINT handler");
            let _ = terminate.recv().await;
            return;
        }
    };
    tokio::select! {
        _ = terminate.recv() => {}
        _ = interrupt.recv() => {}
    }
}

#[cfg(not(unix))]
async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}
