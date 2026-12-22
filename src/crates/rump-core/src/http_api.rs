use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::Html;
use axum::routing::{get, post};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use crate::commands::{dispatch, snapshot_json};
use crate::engine::Engine;
use crate::error::{Result, RumpError};
use crate::model::RepeatMode;

const CONTROL_HTML: &str = include_str!("../assets/control.html");

const ENDPOINTS: &[&str] = &[
    "/next",
    "/prev",
    "/play",
    "/pause",
    "/playpause",
    "/toggle",
    "/stop",
    "/volume?value=50",
    "/seek?ms=60000",
    "/repeat?mode=all",
    "/shuffle?enabled=true",
    "/mywave",
    "/myloved",
    "/search?query=...",
    "/setArtist?id=...",
    "/setAlbum?id=...",
    "/setPlaylist?uid=...&kind=...",
    "/radio?id=user:onyourwave",
    "/wave?track_id=...",
    "/status",
    "/state",
    "/api/state",
    "/api/queue",
    "/api/viz",
    "/api/history",
    "/api/action",
];

type ApiResponse = (StatusCode, Json<Value>);

/// Bind the local HTTP API (127.0.0.1 only) and return the actual port and task handle.
pub async fn spawn(engine: Engine, port: u16) -> Result<(u16, JoinHandle<()>)> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = TcpListener::bind(addr)
        .await
        .map_err(|e| RumpError::Config(format!("failed to bind HTTP API on {addr}: {e}")))?;
    let actual_port = listener
        .local_addr()
        .map_err(|e| RumpError::Http(format!("failed to read HTTP listen address: {e}")))?
        .port();
    let app = router(engine);
    let handle = tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, app).await {
            tracing::warn!(error = %err, "HTTP API server stopped unexpectedly");
        }
    });
    tracing::info!(port = actual_port, "HTTP API listening on 127.0.0.1");
    Ok((actual_port, handle))
}

pub fn router(engine: Engine) -> Router {
    Router::new()
        .route("/", get(h_index))
        .route("/next", get(h_next))
        .route("/prev", get(h_prev))
        .route("/play", get(h_play))
        .route("/pause", get(h_pause))
        .route("/playpause", get(h_playpause))
        .route("/toggle", get(h_playpause))
        .route("/stop", get(h_stop))
        .route("/volume", get(h_volume))
        .route("/seek", get(h_seek))
        .route("/repeat", get(h_repeat))
        .route("/shuffle", get(h_shuffle))
        .route("/mywave", get(h_mywave))
        .route("/myloved", get(h_myloved))
        .route("/search", get(h_search))
        .route("/setArtist", get(h_set_artist))
        .route("/setAlbum", get(h_set_album))
        .route("/setPlaylist", get(h_set_playlist))
        .route("/radio", get(h_radio))
        .route("/wave", get(h_wave))
        .route("/like", get(h_like))
        .route("/dislike", get(h_dislike))
        .route("/status", get(h_status))
        .route("/state", get(h_state))
        .route("/api/state", get(h_state))
        .route("/api/queue", get(h_queue))
        .route("/playlist", get(h_queue))
        .route("/queue", get(h_queue))
        .route("/api/viz", get(h_viz))
        .route("/api/history", get(h_history))
        .route("/api/action", post(h_action))
        .with_state(Arc::new(engine))
}

fn ok(message: Option<&str>, extra: Value) -> ApiResponse {
    let mut map = serde_json::Map::new();
    map.insert("success".into(), Value::Bool(true));
    if let Some(message) = message {
        map.insert("message".into(), Value::String(message.to_string()));
    }
    match extra {
        Value::Object(extra_map) => {
            for (key, value) in extra_map {
                map.insert(key, value);
            }
        }
        Value::Null => {}
        other => {
            map.insert("data".into(), other);
        }
    }
    (StatusCode::OK, Json(Value::Object(map)))
}

fn fail(status: StatusCode, error: impl Into<String>) -> ApiResponse {
    (
        status,
        Json(json!({ "success": false, "error": error.into() })),
    )
}

fn from_result(result: Result<()>, message: &str, engine: &Engine) -> ApiResponse {
    match result {
        Ok(()) => ok(Some(message), state_extra(engine)),
        Err(err) => fail(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

fn state_extra(engine: &Engine) -> Value {
    json!({ "state": snapshot_json(&engine.snapshot()) })
}

async fn h_index() -> Html<&'static str> {
    Html(CONTROL_HTML)
}

async fn h_next(State(engine): State<Arc<Engine>>) -> ApiResponse {
    from_result(engine.next().await, "Next track", &engine)
}

async fn h_prev(State(engine): State<Arc<Engine>>) -> ApiResponse {
    from_result(engine.previous().await, "Previous track", &engine)
}

async fn h_play(State(engine): State<Arc<Engine>>) -> ApiResponse {
    from_result(engine.play().await, "Play", &engine)
}

async fn h_pause(State(engine): State<Arc<Engine>>) -> ApiResponse {
    from_result(engine.pause().await, "Pause", &engine)
}

async fn h_playpause(State(engine): State<Arc<Engine>>) -> ApiResponse {
    from_result(engine.toggle().await, "Play/Pause", &engine)
}

async fn h_stop(State(engine): State<Arc<Engine>>) -> ApiResponse {
    from_result(engine.stop().await, "Stopped", &engine)
}

async fn h_volume(
    State(engine): State<Arc<Engine>>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResponse {
    let raw = query.get("value").map(String::as_str).unwrap_or("50");
    let Ok(parsed) = raw.trim().parse::<i64>() else {
        return fail(StatusCode::BAD_REQUEST, "Volume must be a number");
    };
    if !(0..=100).contains(&parsed) {
        return fail(StatusCode::BAD_REQUEST, "Volume must be between 0 and 100");
    }
    let volume = parsed as u8;
    if let Err(err) = engine.set_volume(volume) {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
    }
    ok(
        Some(&format!("Volume set to {volume}%")),
        json!({ "volume": volume, "state": snapshot_json(&engine.snapshot()) }),
    )
}

async fn h_seek(
    State(engine): State<Arc<Engine>>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResponse {
    let ms = if let Some(raw) = query.get("ms") {
        match raw.trim().parse::<u64>() {
            Ok(ms) => ms,
            Err(_) => return fail(StatusCode::BAD_REQUEST, "ms must be a non-negative integer"),
        }
    } else if let Some(raw) = query.get("seconds").or_else(|| query.get("value")) {
        match raw.trim().parse::<f64>() {
            Ok(seconds) if seconds >= 0.0 && seconds.is_finite() => (seconds * 1000.0) as u64,
            _ => {
                return fail(
                    StatusCode::BAD_REQUEST,
                    "seconds must be a non-negative number",
                );
            }
        }
    } else {
        return fail(StatusCode::BAD_REQUEST, "Missing ?ms= parameter");
    };
    match engine.seek(ms).await {
        Ok(()) => ok(Some("Seek"), state_extra(&engine)),
        Err(err) => fail(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn h_repeat(
    State(engine): State<Arc<Engine>>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResponse {
    let raw = query
        .get("mode")
        .or_else(|| query.get("value"))
        .map(String::as_str)
        .unwrap_or("");
    let mode = if raw.eq_ignore_ascii_case("toggle") {
        engine.snapshot().repeat.cycle()
    } else {
        match RepeatMode::parse(raw) {
            Some(mode) => mode,
            None => {
                return fail(
                    StatusCode::BAD_REQUEST,
                    "repeat mode must be off, all, one or toggle",
                );
            }
        }
    };
    if let Err(err) = engine.set_repeat(mode) {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
    }
    ok(
        Some(&format!("Repeat {}", mode.as_str())),
        state_extra(&engine),
    )
}

async fn h_shuffle(
    State(engine): State<Arc<Engine>>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResponse {
    let raw = query
        .get("enabled")
        .or_else(|| query.get("value"))
        .or_else(|| query.get("state"));
    let enabled = match raw.map(|value| value.trim().to_ascii_lowercase()) {
        None => !engine.snapshot().shuffle,
        Some(value) if value == "toggle" => !engine.snapshot().shuffle,
        Some(value) if matches!(value.as_str(), "on" | "true" | "1" | "yes") => true,
        Some(value) if matches!(value.as_str(), "off" | "false" | "0" | "no") => false,
        Some(_) => return fail(StatusCode::BAD_REQUEST, "shuffle must be on, off or toggle"),
    };
    if let Err(err) = engine.set_shuffle(enabled) {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
    }
    ok(
        Some(&format!("Shuffle {}", if enabled { "on" } else { "off" })),
        state_extra(&engine),
    )
}

async fn h_mywave(State(engine): State<Arc<Engine>>) -> ApiResponse {
    from_result(engine.mywave().await, "My Wave started", &engine)
}

async fn h_myloved(State(engine): State<Arc<Engine>>) -> ApiResponse {
    from_result(engine.liked().await, "Liked tracks loaded", &engine)
}

async fn h_radio(
    State(engine): State<Arc<Engine>>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResponse {
    let id = query
        .get("id")
        .or_else(|| query.get("station"))
        .or_else(|| query.get("stationId"))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let Some(id) = id else {
        return fail(StatusCode::BAD_REQUEST, "Missing ?id= station id");
    };
    from_result(engine.radio(id).await, "Radio started", &engine)
}

async fn h_wave(
    State(engine): State<Arc<Engine>>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResponse {
    let track_id = query
        .get("track_id")
        .or_else(|| query.get("id"))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let Some(track_id) = track_id else {
        return fail(StatusCode::BAD_REQUEST, "Missing ?track_id= track id");
    };
    from_result(
        engine.wave_by_track(track_id).await,
        "Wave started",
        &engine,
    )
}

async fn h_search(
    State(engine): State<Arc<Engine>>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResponse {
    let text = query
        .get("query")
        .or_else(|| query.get("q"))
        .map(|s| s.trim())
        .unwrap_or("");
    if text.is_empty() {
        return fail(
            StatusCode::BAD_REQUEST,
            "Query parameter is required. Use ?query=... or ?q=...",
        );
    }
    match engine.search(text, None).await {
        Ok(response) => ok(
            None,
            json!({ "results": response.catalog, "local": response.local }),
        ),
        Err(err) => {
            let mut response = fail(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
            if let Value::Object(map) = &mut response.1.0 {
                map.insert("results".into(), Value::Array(Vec::new()));
            }
            response
        }
    }
}

async fn h_set_artist(
    State(engine): State<Arc<Engine>>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResponse {
    let id = query
        .get("id")
        .or_else(|| query.get("artistId"))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let Some(id) = id else {
        return fail(
            StatusCode::BAD_REQUEST,
            "Artist ID parameter is required. Use ?id=... or ?artistId=...",
        );
    };
    from_result(engine.artist(id).await, "Artist loaded", &engine)
}

async fn h_set_album(
    State(engine): State<Arc<Engine>>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResponse {
    let id = query
        .get("id")
        .or_else(|| query.get("albumId"))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let Some(id) = id else {
        return fail(
            StatusCode::BAD_REQUEST,
            "Album ID parameter is required. Use ?id=... or ?albumId=...",
        );
    };
    from_result(engine.album(id).await, "Album loaded", &engine)
}

async fn h_set_playlist(
    State(engine): State<Arc<Engine>>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResponse {
    let uid = query
        .get("uid")
        .or_else(|| query.get("user_id"))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let kind = query
        .get("kind")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let (Some(uid), Some(kind)) = (uid, kind) else {
        return fail(
            StatusCode::BAD_REQUEST,
            "Playlist parameters are required. Use ?uid=...&kind=...",
        );
    };
    from_result(engine.playlist(uid, kind).await, "Playlist loaded", &engine)
}

async fn h_like(State(engine): State<Arc<Engine>>) -> ApiResponse {
    from_result(engine.like_current().await, "Liked", &engine)
}

async fn h_dislike(State(engine): State<Arc<Engine>>) -> ApiResponse {
    from_result(engine.dislike_current().await, "Disliked", &engine)
}

async fn h_status(State(engine): State<Arc<Engine>>) -> Json<Value> {
    Json(json!({
        "success": true,
        "message": "API server is running",
        "endpoints": ENDPOINTS,
        "state": snapshot_json(&engine.snapshot()),
    }))
}

async fn h_state(State(engine): State<Arc<Engine>>) -> Json<Value> {
    Json(snapshot_json(&engine.snapshot()))
}

async fn h_queue(State(engine): State<Arc<Engine>>) -> Json<Value> {
    Json(json!({
        "queue": engine.queue_snapshot(),
        "state": snapshot_json(&engine.snapshot()),
    }))
}

async fn h_viz(State(engine): State<Arc<Engine>>) -> Json<Value> {
    Json(json!(engine.viz_snapshot()))
}

async fn h_history(State(engine): State<Arc<Engine>>) -> Json<Value> {
    Json(json!(engine.history_entries()))
}

async fn h_action(State(engine): State<Arc<Engine>>, Json(mut body): Json<Value>) -> ApiResponse {
    let action = body
        .get("action")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let Some(action) = action else {
        return fail(StatusCode::BAD_REQUEST, "Missing 'action' field");
    };
    let params = body
        .as_object_mut()
        .and_then(|map| map.remove("params"))
        .unwrap_or(Value::Null);
    match dispatch(&engine, &action, &params).await {
        Ok(data) => match data.into_value() {
            Ok(result) => ok(None, json!({ "result": result })),
            Err(err) => fail(StatusCode::BAD_REQUEST, err.to_string()),
        },
        Err(err) => fail(StatusCode::BAD_REQUEST, err.to_string()),
    }
}
