use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use clap::{Parser, Subcommand};
use rump_cli::{
    format_albums, format_artists, format_auth, format_history, format_playlists, format_queue,
    format_search, format_snapshot, format_stations, parse_position, pretty_json, print_stdout,
};
use rump_core::{
    AlbumSummary, ArtistSummary, HistoryEntry, IpcClient, PlayerSnapshot, QueueSnapshot, RumpError,
    SearchResponse, Station,
};
use serde_json::{Value, json};

/// Control the headless Rump audio daemon over its Unix socket IPC.
#[derive(Debug, Parser)]
#[command(name = "rump", version, about)]
struct Cli {
    /// Unix socket path of the rumpd IPC API.
    #[arg(long, global = true, env = "RUMP_SOCKET", value_name = "PATH")]
    socket: Option<PathBuf>,
    /// Print raw JSON responses instead of formatted text.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Show current playback status and metadata.
    Status,
    /// Play local files/directories, or resume the current queue when no paths are given.
    Play {
        #[arg(value_name = "PATH")]
        paths: Vec<PathBuf>,
    },
    /// Pause playback.
    Pause,
    /// Toggle between play and pause.
    Toggle,
    /// Stop playback and clear the current track.
    Stop,
    /// Skip to the next track in the queue.
    Next,
    /// Go back to the previous track in the queue.
    Prev,
    /// Seek to a position (`90`, `1:30`, `2.5s`, `1500ms`).
    Seek { position: String },
    /// Set the playback volume (0-100).
    Volume { value: i64 },
    /// Set the repeat mode (off, all, one, toggle).
    Repeat { mode: String },
    /// Toggle shuffled playback of the queue (on, off, toggle).
    Shuffle {
        #[arg(default_value = "toggle")]
        state: String,
    },
    /// Show the queue.
    Queue,
    /// Play the queue entry at a 1-based index.
    PlayIndex { index: usize },
    /// Remove the queue entry at a 1-based index.
    Remove { index: usize },
    /// Search catalog entities and local music directories.
    Search {
        query: String,
        #[arg(long)]
        limit: Option<usize>,
    },
    /// Start the Yandex Music "My Wave" radio.
    Mywave,
    /// Load and play liked Yandex Music tracks.
    Liked,
    /// Start a Yandex Music radio station by id/tag.
    Radio { station_id: String },
    /// Play tracks by Yandex Music artist id.
    Artist { id: String },
    /// Play a Yandex Music album by id.
    Album { id: String },
    /// Play a Yandex Music playlist by user id and kind.
    Playlist { uid: String, kind: String },
    /// Like the currently playing track.
    Like,
    /// Dislike the currently playing track.
    Dislike,
    /// Show play history.
    History,
    /// Clear play history.
    ClearHistory,
    /// List available Yandex Music radio stations.
    Stations,
    /// List the user's Yandex Music playlists.
    Playlists,
    /// List the user's liked Yandex Music artists.
    Artists,
    /// List the user's liked Yandex Music albums.
    Albums,
    /// Manage the Yandex Music token.
    Auth {
        #[command(subcommand)]
        command: AuthCommand,
    },
}

#[derive(Debug, Subcommand)]
enum AuthCommand {
    /// Log in through a browser window (the token is captured automatically).
    Login,
    /// Store a token in the private token file (reads stdin when omitted).
    Set { token: Option<String> },
    /// Show whether a token is configured and where it comes from.
    Status,
    /// Remove the stored token file (environment variables are not affected).
    Clear,
}

fn main() {
    if let Err(err) = run() {
        eprintln!("rump: {err:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let socket = cli.socket.unwrap_or_else(rump_core::default_socket_path);
    let mut client = IpcClient::connect(&socket).map_err(|err| match err {
        RumpError::DaemonUnavailable { path, .. } => anyhow!(
            "rumpd is not running at {} (start `rumpd` first)",
            path.display()
        ),
        other => anyhow!(other),
    })?;

    let output = execute(&mut client, cli.command)?;
    if cli.json {
        print_stdout(&format!("{}\n", pretty_json(&output.value)));
    } else {
        print_stdout(&output.text);
    }
    Ok(())
}

struct Output {
    value: Value,
    text: String,
}

fn execute(client: &mut IpcClient, command: Command) -> Result<Output> {
    let (value, text) = match command {
        Command::Status => {
            let value = client.call("state", json!({}))?;
            let text = format_snapshot(&decode_snapshot(&value)?);
            (value, text)
        }
        Command::Play { paths } => {
            if paths.is_empty() {
                let value = client.call("play", json!({}))?;
                let text = format_snapshot(&decode_snapshot(&value)?);
                (value, text)
            } else {
                let value = client.call("play", json!({ "paths": paths }))?;
                let count = value.get("count").and_then(Value::as_u64).unwrap_or(0);
                let state = value
                    .get("state")
                    .cloned()
                    .context("daemon response missing state")?;
                let text = format!(
                    "Loaded {count} track(s).\n{}",
                    format_snapshot(&decode_snapshot(&state)?)
                );
                (value, text)
            }
        }
        Command::Pause => action_snapshot(client, "pause", json!({}))?,
        Command::Toggle => action_snapshot(client, "toggle", json!({}))?,
        Command::Stop => action_snapshot(client, "stop", json!({}))?,
        Command::Next => action_snapshot(client, "next", json!({}))?,
        Command::Prev => action_snapshot(client, "prev", json!({}))?,
        Command::Seek { position } => {
            let ms = parse_position(&position)
                .ok_or_else(|| anyhow!("invalid position '{position}'"))?;
            action_snapshot(client, "seek", json!({ "ms": ms }))?
        }
        Command::Volume { value } => action_snapshot(client, "volume", json!({ "value": value }))?,
        Command::Repeat { mode } => {
            let mode = mode.to_ascii_lowercase();
            if !matches!(mode.as_str(), "off" | "all" | "one" | "toggle") {
                bail!("repeat mode must be one of: off, all, one, toggle");
            }
            action_snapshot(client, "repeat", json!({ "mode": mode }))?
        }
        Command::Shuffle { state } => {
            let state = state.to_ascii_lowercase();
            if !matches!(state.as_str(), "on" | "off" | "toggle") {
                bail!("shuffle state must be one of: on, off, toggle");
            }
            action_snapshot(client, "shuffle", json!({ "value": state }))?
        }
        Command::Queue => {
            let queue_value = client.call("queue", json!({}))?;
            let state_value = client.call("state", json!({}))?;
            let queue: QueueSnapshot = decode(&queue_value)?;
            let state: PlayerSnapshot = decode(&state_value)?;
            let text = format_queue(&queue, state.queue_index);
            (queue_value, text)
        }
        Command::PlayIndex { index } => {
            let index = index.checked_sub(1).context("index is 1-based")?;
            let value = client.call("queue_play", json!({ "index": index }))?;
            let state = value.get("state").cloned().unwrap_or_else(|| value.clone());
            let text = format_snapshot(&decode_snapshot(&state)?);
            (value, text)
        }
        Command::Remove { index } => {
            let index = index.checked_sub(1).context("index is 1-based")?;
            let value = client.call("queue_remove", json!({ "index": index }))?;
            let queue = value
                .get("queue")
                .cloned()
                .map(|q| decode::<QueueSnapshot>(&q))
                .transpose()?;
            let state = value
                .get("state")
                .cloned()
                .map(|s| decode::<PlayerSnapshot>(&s))
                .transpose()?;
            let mut text = String::new();
            if let Some(snapshot) = &state {
                text.push_str(&format_snapshot(snapshot));
            }
            if let Some(queue) = &queue {
                text.push('\n');
                text.push_str(&format_queue(queue, None));
            }
            (value, text)
        }
        Command::Search { query, limit } => {
            let params = match limit {
                Some(limit) => json!({ "query": query, "limit": limit }),
                None => json!({ "query": query }),
            };
            let value = client.call("search", params)?;
            let response: SearchResponse = decode(&value)?;
            let text = format_search(&response);
            (value, text)
        }
        Command::Mywave => action_snapshot(client, "mywave", json!({}))?,
        Command::Liked => action_snapshot(client, "liked", json!({}))?,
        Command::Radio { station_id } => {
            action_snapshot(client, "radio", json!({ "id": station_id }))?
        }
        Command::Artist { id } => action_snapshot(client, "artist", json!({ "id": id }))?,
        Command::Album { id } => action_snapshot(client, "album", json!({ "id": id }))?,
        Command::Playlist { uid, kind } => {
            action_snapshot(client, "playlist", json!({ "uid": uid, "kind": kind }))?
        }
        Command::Like => action_snapshot(client, "like", json!({}))?,
        Command::Dislike => action_snapshot(client, "dislike", json!({}))?,
        Command::History => {
            let value = client.call("history", json!({}))?;
            let entries: Vec<HistoryEntry> = decode(&value)?;
            let text = format_history(&entries);
            (value, text)
        }
        Command::ClearHistory => {
            let value = client.call("clear_history", json!({}))?;
            (value, "History cleared.\n".to_string())
        }
        Command::Stations => {
            let value = client.call("stations", json!({}))?;
            let stations: Vec<Station> = decode(&value)?;
            let text = format_stations(&stations);
            (value, text)
        }
        Command::Playlists => {
            let value = client.call("playlists", json!({}))?;
            let playlists: Vec<rump_core::PlaylistSummary> = decode(&value)?;
            let text = format_playlists(&playlists);
            (value, text)
        }
        Command::Artists => {
            let value = client.call("artists", json!({}))?;
            let artists: Vec<ArtistSummary> = decode(&value)?;
            let text = format_artists(&artists);
            (value, text)
        }
        Command::Albums => {
            let value = client.call("albums", json!({}))?;
            let albums: Vec<AlbumSummary> = decode(&value)?;
            let text = format_albums(&albums);
            (value, text)
        }
        Command::Auth { command } => match command {
            AuthCommand::Login => {
                let mut value = client.call("auth_login_start", json!({}))?;
                eprintln!(
                    "Opened a browser window for Yandex sign-in. Finish the login there and rump will connect automatically..."
                );
                loop {
                    if value
                        .get("configured")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                    {
                        break;
                    }
                    let pending = value
                        .get("pending")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if !pending {
                        if let Some(error) = value.get("error").and_then(Value::as_str) {
                            bail!("login failed: {error}");
                        }
                        bail!("login did not complete (browser window closed or cancelled)");
                    }
                    std::thread::sleep(Duration::from_millis(500));
                    value = client.call("auth_login_status", json!({}))?;
                }
                let text = format!("Logged in.\n{}", format_auth(&value));
                (value, text)
            }
            AuthCommand::Set { token } => {
                let token = match token {
                    Some(token) => token,
                    None => read_token_from_stdin()?,
                };
                let value = client.call("auth_set", json!({ "token": token }))?;
                let text = format!("Token saved.\n{}", format_auth(&value));
                (value, text)
            }
            AuthCommand::Status => {
                let value = client.call("auth_status", json!({}))?;
                let text = format_auth(&value);
                (value, text)
            }
            AuthCommand::Clear => {
                let value = client.call("auth_clear", json!({}))?;
                let text = format!("Token cleared.\n{}", format_auth(&value));
                (value, text)
            }
        },
    };
    Ok(Output { value, text })
}

fn action_snapshot(client: &mut IpcClient, action: &str, params: Value) -> Result<(Value, String)> {
    let value = client.call(action, params)?;
    let snapshot: PlayerSnapshot = decode(&value)?;
    Ok((value, format_snapshot(&snapshot)))
}

fn decode_snapshot(value: &Value) -> Result<PlayerSnapshot> {
    decode(value)
}

fn decode<T: serde::de::DeserializeOwned>(value: &Value) -> Result<T> {
    serde_json::from_value(value.clone()).with_context(|| "unexpected daemon response shape")
}

fn read_token_from_stdin() -> Result<String> {
    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .context("failed to read token from stdin")?;
    let token = input.trim();
    if token.is_empty() {
        bail!("no token provided (pass it as an argument or pipe it on stdin)");
    }
    Ok(token.to_string())
}
