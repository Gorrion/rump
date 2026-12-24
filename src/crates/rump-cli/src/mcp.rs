//! MCP (Model Context Protocol) stdio server exposing the Rump music player to
//! agent harnesses (Claude Code, Codex, Cursor, ...).
//!
//! The server speaks newline-delimited JSON-RPC 2.0 on stdin/stdout and proxies
//! every tool call to the already-running `rumpd` daemon over its IPC socket.

use std::io::{BufRead, Write};
use std::path::PathBuf;

use anyhow::{Context, Result, anyhow, bail};
use rump_core::{IpcClient, RumpError};
use serde_json::{Value, json};

const SERVER_NAME: &str = "rump";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
const DEFAULT_PROTOCOL_VERSION: &str = "2025-06-18";
const SUPPORTED_PROTOCOL_VERSIONS: &[&str] =
    &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const SERVER_INSTRUCTIONS: &str = "Controls the Rump music player daemon (rumpd) over its local IPC socket. \
MCP access must be enabled in Rump Settings -> MCP. Use get_status/get_queue to inspect playback, \
search to find music, play_query to play a natural-language request, and list_chart_sources/get_chart/import_chart \
to load world charts (Apple Music Top Songs by country, Deezer global chart, Spotify Daily Chart global or by country). Songs from charts or queue_song_list \
are matched against the Yandex Music catalog and loaded into the queue; entries not found in Yandex Music stay in \
the playlist as disabled placeholders and are skipped during playback.";

/// Run the MCP server over stdin/stdout until stdin closes.
pub fn run_stdio(socket: PathBuf) -> Result<()> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut server = McpServer::new(socket, stdout.lock());
    let mut reader = stdin.lock();
    let mut line = String::new();
    loop {
        line.clear();
        let read = reader
            .read_line(&mut line)
            .context("failed to read MCP message from stdin")?;
        if read == 0 {
            break;
        }
        server.handle_line(&line);
    }
    Ok(())
}

pub struct McpServer<W: Write> {
    socket: PathBuf,
    client: Option<IpcClient>,
    out: W,
}

impl<W: Write> McpServer<W> {
    pub fn new(socket: PathBuf, out: W) -> Self {
        Self {
            socket,
            client: None,
            out,
        }
    }

    pub fn handle_line(&mut self, line: &str) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return;
        }
        let message: Value = match serde_json::from_str(trimmed) {
            Ok(message) => message,
            Err(err) => {
                self.write_message(&json_error(
                    Value::Null,
                    -32700,
                    format!("Parse error: {err}"),
                ));
                return;
            }
        };
        if let Some(response) = self.handle_message(&message) {
            self.write_message(&response);
        }
    }

    pub fn handle_message(&mut self, message: &Value) -> Option<Value> {
        let id = message.get("id").cloned();
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            return id.map(|id| json_error(id, -32600, "Invalid Request: missing method"));
        };
        if method.starts_with("notifications/") {
            return None;
        }
        let id = id?;
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match method {
            "initialize" => Some(json_result(id, initialize_result(&params))),
            "ping" => Some(json_result(id, json!({}))),
            "tools/list" => Some(json_result(id, json!({ "tools": tools() }))),
            "tools/call" => Some(self.handle_tool_call(id, &params)),
            other => Some(json_error(id, -32601, format!("Method not found: {other}"))),
        }
    }

    fn handle_tool_call(&mut self, id: Value, params: &Value) -> Value {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return json_error(id, -32602, "Invalid params: missing tool name");
        };
        let arguments = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        if !arguments.is_object() {
            return json_result(
                id,
                tool_error_result("tool arguments must be a JSON object"),
            );
        }
        match self.call_tool(name, &arguments) {
            Ok(value) => {
                let text = render_tool_result(&value);
                let mut result = json!({
                    "content": [{ "type": "text", "text": text }],
                    "isError": false,
                });
                if value.is_object() {
                    result["structuredContent"] = value;
                }
                json_result(id, result)
            }
            Err(err) => json_result(id, tool_error_result(&format!("Error: {err:#}"))),
        }
    }

    fn call_tool(&mut self, name: &str, args: &Value) -> Result<Value> {
        match name {
            "get_status" => self.daemon_call("state", json!({})),
            "get_queue" => {
                let queue = self.daemon_call("queue", json!({}))?;
                let state = self.daemon_call("state", json!({}))?;
                Ok(json!({ "queue": queue, "state": state }))
            }
            "get_history" => self.daemon_call("history", json!({})),
            "search" => {
                let query = required_str(args, "query")?;
                let mut params = json!({ "query": query });
                if let Some(limit) = optional_u64(args, "limit")? {
                    params["limit"] = json!(limit);
                }
                self.daemon_call("search", params)
            }
            "play_query" => {
                let query = required_str(args, "query")?;
                let limit = optional_u64(args, "limit")?.unwrap_or(10);
                if limit == 0 {
                    bail!("argument 'limit' must be at least 1");
                }
                self.daemon_call("play_query", json!({ "query": query, "limit": limit }))
            }
            "play" => self.daemon_call("play", json!({})),
            "pause" => self.daemon_call("pause", json!({})),
            "toggle" => self.daemon_call("toggle", json!({})),
            "stop" => self.daemon_call("stop", json!({})),
            "next" => self.daemon_call("next", json!({})),
            "previous" => self.daemon_call("prev", json!({})),
            "seek" => {
                let seconds = required_f64(args, "seconds")?;
                if seconds < 0.0 || !seconds.is_finite() {
                    bail!("argument 'seconds' must be a non-negative number");
                }
                let ms = (seconds * 1000.0).round() as u64;
                self.daemon_call("seek", json!({ "ms": ms }))
            }
            "set_volume" => {
                let volume = required_u64(args, "volume")?;
                if volume > 100 {
                    bail!("argument 'volume' must be between 0 and 100");
                }
                self.daemon_call("volume", json!({ "value": volume }))
            }
            "set_repeat" => {
                let mode = required_str(args, "mode")?;
                if !matches!(mode.as_str(), "off" | "all" | "one" | "toggle") {
                    bail!("argument 'mode' must be one of: off, all, one, toggle");
                }
                self.daemon_call("repeat", json!({ "mode": mode }))
            }
            "set_shuffle" => {
                let enabled = args
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| anyhow!("missing boolean argument 'enabled'"))?;
                self.daemon_call("shuffle", json!({ "enabled": enabled }))
            }
            "play_queue_index" => {
                let index = required_u64(args, "index")?;
                let index = index
                    .checked_sub(1)
                    .ok_or_else(|| anyhow!("index is 1-based"))?;
                self.daemon_call("queue_play", json!({ "index": index }))
            }
            "remove_queue_index" => {
                let index = required_u64(args, "index")?;
                let index = index
                    .checked_sub(1)
                    .ok_or_else(|| anyhow!("index is 1-based"))?;
                self.daemon_call("queue_remove", json!({ "index": index }))
            }
            "like_current" => self.daemon_call("like", json!({})),
            "dislike_current" => self.daemon_call("dislike", json!({})),
            "list_chart_sources" => self.daemon_call("chart_sources", json!({})),
            "get_chart" => {
                let source = required_str(args, "source")?;
                let mut params = json!({ "source": source });
                if let Some(region) = optional_str(args, "region")? {
                    params["region"] = json!(region);
                }
                if let Some(limit) = optional_u64(args, "limit")? {
                    params["limit"] = json!(limit);
                }
                self.daemon_call("chart_fetch", params)
            }
            "import_chart" => {
                let source = required_str(args, "source")?;
                let mut params = json!({ "source": source });
                if let Some(region) = optional_str(args, "region")? {
                    params["region"] = json!(region);
                }
                if let Some(limit) = optional_u64(args, "limit")? {
                    params["limit"] = json!(limit);
                }
                if let Some(mode) = optional_str(args, "mode")? {
                    params["mode"] = json!(mode);
                }
                self.daemon_call("chart_import", params)
            }
            "queue_song_list" => {
                let songs = args
                    .get("songs")
                    .cloned()
                    .ok_or_else(|| anyhow!("missing required argument 'songs'"))?;
                if !songs.is_array() {
                    bail!("argument 'songs' must be an array");
                }
                let mut params = json!({ "songs": songs });
                if let Some(name) = optional_str(args, "name")? {
                    params["name"] = json!(name);
                }
                if let Some(mode) = optional_str(args, "mode")? {
                    params["mode"] = json!(mode);
                }
                self.daemon_call("queue_song_list", params)
            }
            "yandex_chart" => {
                let chart_type = required_str(args, "chart_type")?;
                let autoplay = args
                    .get("autoplay")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                self.daemon_call(
                    "chart",
                    json!({ "chart_type": chart_type, "autoplay": autoplay }),
                )
            }
            other => bail!("unknown tool '{other}'"),
        }
    }

    fn daemon_call(&mut self, action: &str, params: Value) -> Result<Value> {
        if action != "mcp_status" && !self.mcp_enabled()? {
            bail!("MCP access is disabled in Rump. Enable it in Rump Settings -> MCP.");
        }
        self.raw_daemon_call(action, params)
    }

    fn mcp_enabled(&mut self) -> Result<bool> {
        let value = self.raw_daemon_call("mcp_status", json!({}))?;
        Ok(value
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false))
    }

    fn raw_daemon_call(&mut self, action: &str, params: Value) -> Result<Value> {
        for attempt in 0..2 {
            if self.client.is_none() {
                let client = IpcClient::connect(&self.socket).map_err(|err| match err {
                    RumpError::DaemonUnavailable { path, .. } => anyhow!(
                        "rumpd is not running at {} (start `rumpd` first)",
                        path.display()
                    ),
                    other => anyhow!(other),
                })?;
                self.client = Some(client);
            }
            let client = self.client.as_mut().expect("client connected above");
            match client.call(action, params.clone()) {
                Ok(value) => return Ok(value),
                Err(err) => {
                    let can_retry = attempt == 0
                        && match &err {
                            RumpError::Io(_) | RumpError::DaemonUnavailable { .. } => true,
                            RumpError::Remote(message) => {
                                message == "daemon closed the IPC connection"
                            }
                            _ => false,
                        };
                    self.client = None;
                    if can_retry {
                        continue;
                    }
                    return Err(match err {
                        RumpError::DaemonUnavailable { path, .. } => anyhow!(
                            "rumpd is not running at {} (start `rumpd` first)",
                            path.display()
                        ),
                        other => anyhow!(other),
                    });
                }
            }
        }
        bail!("rumpd request failed after reconnect")
    }

    fn write_message(&mut self, message: &Value) {
        if let Ok(line) = serde_json::to_string(message) {
            let _ = self.out.write_all(line.as_bytes());
            let _ = self.out.write_all(b"\n");
            let _ = self.out.flush();
        }
    }
}

fn initialize_result(params: &Value) -> Value {
    let requested = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .filter(|version| !version.is_empty());
    let protocol_version = match requested {
        Some(version) if SUPPORTED_PROTOCOL_VERSIONS.contains(&version) => version,
        _ => DEFAULT_PROTOCOL_VERSION,
    };
    json!({
        "protocolVersion": protocol_version,
        "capabilities": { "tools": { "listChanged": false } },
        "serverInfo": { "name": SERVER_NAME, "version": SERVER_VERSION },
        "instructions": SERVER_INSTRUCTIONS,
    })
}

fn render_tool_result(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_else(|_| other.to_string()),
    }
}

fn tool_error_result(message: &str) -> Value {
    json!({
        "content": [{ "type": "text", "text": message }],
        "isError": true,
    })
}

fn json_result(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn json_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message.into() },
    })
}

fn required_str(args: &Value, key: &str) -> Result<String> {
    match args.get(key) {
        Some(Value::String(text)) if !text.trim().is_empty() => Ok(text.trim().to_string()),
        Some(_) => bail!("argument '{key}' must be a non-empty string"),
        None => bail!("missing required argument '{key}'"),
    }
}

fn optional_str(args: &Value, key: &str) -> Result<Option<String>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            Ok((!trimmed.is_empty()).then(|| trimmed.to_string()))
        }
        Some(_) => bail!("argument '{key}' must be a string"),
    }
}

fn optional_u64(args: &Value, key: &str) -> Result<Option<u64>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number
            .as_u64()
            .map(Some)
            .ok_or_else(|| anyhow!("argument '{key}' must be a non-negative integer")),
        Some(Value::String(text)) => text
            .trim()
            .parse::<u64>()
            .map(Some)
            .map_err(|_| anyhow!("argument '{key}' must be a non-negative integer")),
        Some(_) => bail!("argument '{key}' must be a non-negative integer"),
    }
}

fn required_u64(args: &Value, key: &str) -> Result<u64> {
    optional_u64(args, key)?.ok_or_else(|| anyhow!("missing required argument '{key}'"))
}

fn required_f64(args: &Value, key: &str) -> Result<f64> {
    match args.get(key) {
        Some(Value::Number(number)) => number
            .as_f64()
            .ok_or_else(|| anyhow!("argument '{key}' must be a number")),
        Some(Value::String(text)) => text
            .trim()
            .parse::<f64>()
            .map_err(|_| anyhow!("argument '{key}' must be a number")),
        Some(_) => bail!("argument '{key}' must be a number"),
        None => bail!("missing required argument '{key}'"),
    }
}

fn tools() -> Vec<Value> {
    vec![
        tool(
            "get_status",
            "Get the current Rump playback state: status, current track, position, volume, queue position, repeat and shuffle.",
            empty_schema(),
            true,
        ),
        tool(
            "get_queue",
            "Get the current play queue together with the playback state.",
            empty_schema(),
            true,
        ),
        tool(
            "get_history",
            "Get recently played tracks.",
            empty_schema(),
            true,
        ),
        tool(
            "search",
            "Search Yandex Music (artists, albums, tracks) and local music directories.",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Search text, e.g. 'christmas music' or an artist name." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "description": "Maximum number of local results." }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
            true,
        ),
        tool(
            "play_query",
            "Search and immediately play tracks matching a natural-language request such as 'play christmas music'. Replaces the queue with the top matches. Requires Yandex Music auth; falls back to local files when Yandex is not configured.",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Natural-language search query." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "default": 10, "description": "Max number of tracks to queue and play." }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
            false,
        ),
        tool(
            "play",
            "Resume playback (or start playing the current queue track).",
            empty_schema(),
            false,
        ),
        tool("pause", "Pause playback.", empty_schema(), false),
        tool("toggle", "Toggle play/pause.", empty_schema(), false),
        tool(
            "stop",
            "Stop playback and clear the current track.",
            empty_schema(),
            false,
        ),
        tool(
            "next",
            "Skip to the next queue track.",
            empty_schema(),
            false,
        ),
        tool(
            "previous",
            "Go back to the previous queue track.",
            empty_schema(),
            false,
        ),
        tool(
            "seek",
            "Seek to a position in the current track.",
            json!({
                "type": "object",
                "properties": {
                    "seconds": { "type": "number", "minimum": 0, "description": "Target position in seconds." }
                },
                "required": ["seconds"],
                "additionalProperties": false
            }),
            false,
        ),
        tool(
            "set_volume",
            "Set playback volume (0-100).",
            json!({
                "type": "object",
                "properties": {
                    "volume": { "type": "integer", "minimum": 0, "maximum": 100 }
                },
                "required": ["volume"],
                "additionalProperties": false
            }),
            false,
        ),
        tool(
            "set_repeat",
            "Set the repeat mode.",
            json!({
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["off", "all", "one", "toggle"] }
                },
                "required": ["mode"],
                "additionalProperties": false
            }),
            false,
        ),
        tool(
            "set_shuffle",
            "Enable or disable shuffled playback of the queue.",
            json!({
                "type": "object",
                "properties": {
                    "enabled": { "type": "boolean" }
                },
                "required": ["enabled"],
                "additionalProperties": false
            }),
            false,
        ),
        tool(
            "play_queue_index",
            "Play the queue entry at a 1-based index.",
            json!({
                "type": "object",
                "properties": {
                    "index": { "type": "integer", "minimum": 1, "description": "1-based queue position." }
                },
                "required": ["index"],
                "additionalProperties": false
            }),
            false,
        ),
        tool(
            "remove_queue_index",
            "Remove the queue entry at a 1-based index.",
            json!({
                "type": "object",
                "properties": {
                    "index": { "type": "integer", "minimum": 1, "description": "1-based queue position." }
                },
                "required": ["index"],
                "additionalProperties": false
            }),
            false,
        ),
        tool(
            "like_current",
            "Like the currently playing Yandex Music track.",
            empty_schema(),
            false,
        ),
        tool(
            "dislike_current",
            "Dislike the currently playing Yandex Music track.",
            empty_schema(),
            false,
        ),
        tool(
            "list_chart_sources",
            "List supported external world-chart sources with their regions and limits. Sources: 'apple' (Apple Music Top Songs per country/region), 'deezer' (global chart) and 'spotify' (Spotify Daily Chart, global or per country).",
            empty_schema(),
            true,
        ),
        tool(
            "get_chart",
            "Fetch a chart song list from an external source without modifying the queue. Use list_chart_sources to see available sources and regions.",
            json!({
                "type": "object",
                "properties": {
                    "source": { "type": "string", "description": "Chart source id: 'apple' (Apple Music Top Songs), 'deezer' (global) or 'spotify' (Spotify Daily Chart)." },
                    "region": { "type": "string", "description": "Two-letter country code such as 'us', 'gb', 'ru', 'jp'. Apple defaults to 'us'; Spotify defaults to 'global' and also accepts 'global'. Omit for Deezer." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "default": 100, "description": "Number of chart positions to fetch." }
                },
                "required": ["source"],
                "additionalProperties": false
            }),
            true,
        ),
        tool(
            "import_chart",
            "Fetch a world chart, find each song in the Yandex Music catalog, and load the chart into the queue. Songs not found in Yandex Music remain in the queue as disabled placeholders in chart order and are skipped during playback. Reports matched tracks and unresolved songs. Default mode appends to the existing queue.",
            json!({
                "type": "object",
                "properties": {
                    "source": { "type": "string", "description": "Chart source id: 'apple' (Apple Music Top Songs), 'deezer' (global) or 'spotify' (Spotify Daily Chart)." },
                    "region": { "type": "string", "description": "Two-letter country code such as 'us', 'gb', 'ru', 'jp'. Apple defaults to 'us'; Spotify defaults to 'global' and also accepts 'global'. Omit for Deezer." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "default": 100, "description": "Number of chart positions to import." },
                    "mode": { "type": "string", "enum": ["append", "load", "play"], "default": "append", "description": "append: add matched tracks to the current queue; load: replace the queue without playing; play: replace the queue and start playback." }
                },
                "required": ["source"],
                "additionalProperties": false
            }),
            false,
        ),
        tool(
            "queue_song_list",
            "Resolve a caller-provided song list (for example copied from a Spotify chart or playlist) in the Yandex Music catalog and load it into the queue. Songs not found in Yandex Music stay in the playlist as disabled placeholders and are skipped during playback. Returns matched tracks and unresolved songs.",
            json!({
                "type": "object",
                "properties": {
                    "songs": {
                        "type": "array",
                        "minItems": 1,
                        "description": "Songs to resolve. Each item is an object {title, artist} or a string 'Artist - Title' (or just 'Title').",
                        "items": {
                            "oneOf": [
                                {
                                    "type": "object",
                                    "properties": {
                                        "title": { "type": "string" },
                                        "artist": { "type": "string" }
                                    },
                                    "required": ["title"]
                                },
                                { "type": "string" }
                            ]
                        }
                    },
                    "name": { "type": "string", "description": "Optional playlist name shown in Rump; defaults to 'MCP playlist'." },
                    "mode": { "type": "string", "enum": ["append", "load", "play"], "default": "append", "description": "append: add matched tracks to the current queue; load: replace the queue without playing; play: replace the queue and start playback." }
                },
                "required": ["songs"],
                "additionalProperties": false
            }),
            false,
        ),
        tool(
            "yandex_chart",
            "Load or play a native Yandex Music chart ('world' or 'russia').",
            json!({
                "type": "object",
                "properties": {
                    "chart_type": { "type": "string", "description": "Yandex chart type, e.g. 'world' or 'russia'." },
                    "autoplay": { "type": "boolean", "default": true, "description": "true replaces the queue and starts playback; false replaces the queue without starting playback." }
                },
                "required": ["chart_type"],
                "additionalProperties": false
            }),
            false,
        ),
    ]
}

fn tool(name: &str, description: &str, input_schema: Value, read_only: bool) -> Value {
    let mut value = json!({
        "name": name,
        "description": description,
        "inputSchema": input_schema,
    });
    if read_only {
        value["annotations"] = json!({ "readOnlyHint": true });
    }
    value
}

fn empty_schema() -> Value {
    json!({
        "type": "object",
        "properties": {},
        "additionalProperties": false
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialize_echoes_supported_protocol_version() {
        let mut server = McpServer::new(PathBuf::from("/nonexistent"), Vec::new());
        let response = server
            .handle_message(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": {},
                    "clientInfo": { "name": "test", "version": "0" }
                }
            }))
            .expect("response");
        assert_eq!(response["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(response["result"]["serverInfo"]["name"], "rump");
        assert!(response["result"]["capabilities"]["tools"].is_object());
    }

    #[test]
    fn initialize_falls_back_for_unknown_protocol_version() {
        let mut server = McpServer::new(PathBuf::from("/nonexistent"), Vec::new());
        let response = server
            .handle_message(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "1999-01-01" }
            }))
            .expect("response");
        assert_eq!(
            response["result"]["protocolVersion"],
            DEFAULT_PROTOCOL_VERSION
        );
    }

    #[test]
    fn notifications_get_no_response() {
        let mut server = McpServer::new(PathBuf::from("/nonexistent"), Vec::new());
        assert!(
            server
                .handle_message(&json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/initialized"
                }))
                .is_none()
        );
    }

    #[test]
    fn lists_chart_and_playback_tools() {
        let mut server = McpServer::new(PathBuf::from("/nonexistent"), Vec::new());
        let response = server
            .handle_message(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }))
            .expect("response");
        let names: Vec<&str> = response["result"]["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        for expected in [
            "get_status",
            "get_queue",
            "search",
            "play_query",
            "list_chart_sources",
            "get_chart",
            "import_chart",
            "queue_song_list",
            "yandex_chart",
        ] {
            assert!(names.contains(&expected), "missing tool {expected}");
        }
    }

    #[test]
    fn unknown_method_returns_json_rpc_error() {
        let mut server = McpServer::new(PathBuf::from("/nonexistent"), Vec::new());
        let response = server
            .handle_message(&json!({ "jsonrpc": "2.0", "id": 3, "method": "resources/list" }))
            .expect("response");
        assert_eq!(response["error"]["code"], -32601);
    }

    #[test]
    fn tool_call_reports_missing_daemon_as_tool_error() {
        let socket =
            std::env::temp_dir().join(format!("rump-mcp-missing-{}.sock", std::process::id()));
        let mut server = McpServer::new(socket, Vec::new());
        let response = server
            .handle_message(&json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": { "name": "get_status", "arguments": {} }
            }))
            .expect("response");
        assert_eq!(response["result"]["isError"], true);
        let text = response["result"]["content"][0]["text"]
            .as_str()
            .expect("text content");
        assert!(text.contains("rumpd is not running"), "unexpected: {text}");
    }

    #[test]
    fn validates_tool_arguments_before_calling_daemon() {
        let mut server = McpServer::new(PathBuf::from("/nonexistent"), Vec::new());
        let response = server
            .handle_message(&json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": { "name": "set_volume", "arguments": { "volume": 150 } }
            }))
            .expect("response");
        assert_eq!(response["result"]["isError"], true);
    }
}
