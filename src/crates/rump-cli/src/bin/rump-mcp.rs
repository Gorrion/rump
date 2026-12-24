use std::path::PathBuf;

use clap::Parser;
use rump_cli::{init_tracing, mcp};

/// MCP (Model Context Protocol) stdio server for the Rump music player.
#[derive(Debug, Parser)]
#[command(name = "rump-mcp", version, about)]
struct Args {
    /// Unix socket path of the rumpd IPC API.
    #[arg(long, env = "RUMP_SOCKET", value_name = "PATH")]
    socket: Option<PathBuf>,
}

fn main() {
    init_tracing();
    let args = Args::parse();
    let socket = args.socket.unwrap_or_else(rump_core::default_socket_path);
    if let Err(err) = mcp::run_stdio(socket) {
        eprintln!("rump-mcp: {err:#}");
        std::process::exit(1);
    }
}
