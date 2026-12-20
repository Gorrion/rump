use std::path::PathBuf;

use clap::Parser;
use rump_cli::init_tracing;
use rump_core::{Engine, EngineOptions, Paths};

/// Headless Rump audio daemon: audio engine, local IPC and optional HTTP API.
#[derive(Debug, Parser)]
#[command(name = "rumpd", version, about)]
struct Args {
    /// IPC endpoint path (Unix socket on Linux, loopback port file on Windows).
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
    /// Shut down when stdin reaches EOF (used when spawned by rump-ui).
    #[arg(long)]
    exit_with_parent: bool,
    /// Disable the MPRIS D-Bus service (org.mpris.MediaPlayer2.rump).
    #[arg(long)]
    no_mpris: bool,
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

    #[cfg(target_os = "linux")]
    let mpris = if args.no_mpris {
        None
    } else {
        match rump_core::mpris::spawn(engine.clone()).await {
            Ok(Some(handle)) => {
                tracing::info!(bus = rump_core::mpris::BUS_NAME, "MPRIS service registered");
                Some(handle)
            }
            Ok(None) => None,
            Err(err) => {
                tracing::warn!(error = %err, "MPRIS service unavailable");
                None
            }
        }
    };
    #[cfg(not(target_os = "linux"))]
    let _ = args.no_mpris;

    let serve = rump_core::ipc::serve(&socket_path, engine.clone());
    tokio::pin!(serve);
    let result = tokio::select! {
        result = &mut serve => result,
        _ = shutdown_signal(args.exit_with_parent) => {
            tracing::info!("shutdown signal received");
            Ok(())
        }
    };

    rump_core::ipc::cleanup_socket(&socket_path);
    #[cfg(target_os = "linux")]
    if let Some(handle) = mpris {
        handle.shutdown().await;
    }
    engine.shutdown().await;
    result?;
    Ok(())
}

#[cfg(unix)]
async fn shutdown_signal(watch_stdin: bool) {
    use tokio::io::AsyncReadExt;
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
    let stdin_eof = async {
        if !watch_stdin {
            std::future::pending::<()>().await;
        }
        let mut stdin = tokio::io::stdin();
        let mut buffer = [0u8; 64];
        loop {
            match stdin.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
    };
    tokio::select! {
        _ = terminate.recv() => {}
        _ = interrupt.recv() => {}
        _ = stdin_eof => {}
    }
}

#[cfg(windows)]
async fn shutdown_signal(watch_stdin: bool) {
    use tokio::io::AsyncReadExt;
    let stdin_eof = async {
        if !watch_stdin {
            std::future::pending::<()>().await;
        }
        let mut stdin = tokio::io::stdin();
        let mut buffer = [0u8; 64];
        loop {
            match stdin.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = stdin_eof => {}
    }
}
