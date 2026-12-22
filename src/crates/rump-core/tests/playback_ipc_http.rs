use std::f32::consts::TAU;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rump_core::{Engine, EngineOptions, IpcClient, Paths, PlaybackStatus, Track};
use serde_json::{Value, json};
use tempfile::TempDir;

fn write_test_wav(path: &Path, seconds: f32, freq: f32) {
    let sample_rate = 44_100u32;
    let channels = 2u16;
    let frames = (sample_rate as f32 * seconds) as u32;
    let data_len = frames * channels as u32 * 2;

    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    let byte_rate = sample_rate * channels as u32 * 2;
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&(channels * 2).to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..frames {
        let value = (0.5 * (TAU * freq * i as f32 / sample_rate as f32).sin() * 32767.0) as i16;
        for _ in 0..channels {
            out.extend_from_slice(&value.to_le_bytes());
        }
    }
    std::fs::write(path, out).expect("write wav");
}

async fn test_engine(dir: &TempDir, http_port: Option<u16>) -> (Engine, PathBuf) {
    let paths = Paths::with_base(dir.path());
    paths.ensure_dirs().expect("dirs");
    let music = dir.path().join("music");
    std::fs::create_dir_all(&music).expect("music dir");
    let audio = music.join("sample.wav");
    write_test_wav(&audio, 0.6, 440.0);
    let settings = json!({
        "volume": 70,
        "music_dirs": [music],
        "http": { "enabled": false, "port": 8080 }
    });
    std::fs::write(
        paths.settings_path(),
        serde_json::to_vec(&settings).expect("settings json"),
    )
    .expect("write settings");
    let mut options = EngineOptions::new(paths);
    options.force_null_audio = true;
    options.http_port = http_port;
    let engine = Engine::new(options).await.expect("engine");
    (engine, audio)
}

async fn wait_for<F>(mut predicate: F, timeout: Duration, label: &str)
where
    F: FnMut() -> bool,
{
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if predicate() {
            return;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("timed out waiting for {label}");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_playback_pipeline_with_null_output() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (engine, audio) = test_engine(&dir, None).await;

    let tracks = engine.play_paths(&[audio], true).await.expect("play_paths");
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].title, "sample");
    assert!(tracks[0].duration_ms > 0);

    wait_for(
        || engine.snapshot().status == PlaybackStatus::Playing,
        Duration::from_secs(3),
        "playing",
    )
    .await;
    assert_eq!(engine.snapshot().audio_backend.as_deref(), Some("null"));

    wait_for(
        || engine.viz_snapshot().bands.iter().any(|&b| b > 0.05),
        Duration::from_secs(3),
        "viz activity",
    )
    .await;
    wait_for(
        || engine.snapshot().position_ms > 50,
        Duration::from_secs(3),
        "progress",
    )
    .await;

    engine.pause().await.expect("pause");
    assert_eq!(engine.snapshot().status, PlaybackStatus::Paused);
    engine.play().await.expect("resume");
    assert_eq!(engine.snapshot().status, PlaybackStatus::Playing);

    engine.seek(100).await.expect("seek");
    assert!(engine.snapshot().position_ms <= 100);

    wait_for(
        || engine.snapshot().status == PlaybackStatus::Stopped,
        Duration::from_secs(5),
        "track end",
    )
    .await;
    let history = engine.history_entries();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].track.title, "sample");

    engine.set_volume(35).expect("volume");
    assert_eq!(engine.snapshot().volume, 35);
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transient_playback_keeps_queue_and_advances_within_context() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (engine, audio) = test_engine(&dir, None).await;
    let music = dir.path().join("music");
    let second = music.join("second.wav");
    let third = music.join("third.wav");
    write_test_wav(&second, 5.0, 550.0);
    write_test_wav(&third, 5.0, 660.0);

    let queue_track = Track::local(audio.clone(), "Sample", 5000);
    engine
        .play_tracks(vec![queue_track.clone()], Some(0), Some("playlist".into()))
        .await
        .expect("queue play");
    wait_for(
        || engine.snapshot().status == PlaybackStatus::Playing,
        Duration::from_secs(3),
        "queue track playing",
    )
    .await;
    assert_eq!(engine.snapshot().queue_index, Some(0));

    let context = vec![
        Track::local(second.clone(), "Second", 5000),
        Track::local(third.clone(), "Third", 5000),
    ];
    rump_core::dispatch(
        &engine,
        "play_tracks",
        &json!({
            "tracks": context,
            "start": 0,
            "source": "history",
            "replace_queue": false
        }),
    )
    .await
    .expect("transient play");
    wait_for(
        || {
            engine.snapshot().status == PlaybackStatus::Playing
                && engine
                    .snapshot()
                    .track
                    .is_some_and(|track| track.title == "Second")
        },
        Duration::from_secs(3),
        "transient track playing",
    )
    .await;
    let snapshot = engine.snapshot();
    assert_eq!(snapshot.source.as_deref(), Some("history"));
    assert_eq!(snapshot.queue_len, 1);
    assert_eq!(snapshot.queue_index, None);
    let queue = engine.queue_snapshot();
    assert_eq!(queue.tracks, vec![queue_track.clone()]);
    assert_eq!(queue.current_index, None);

    engine.next().await.expect("next in context");
    wait_for(
        || {
            engine.snapshot().status == PlaybackStatus::Playing
                && engine
                    .snapshot()
                    .track
                    .is_some_and(|track| track.title == "Third")
        },
        Duration::from_secs(3),
        "next transient track",
    )
    .await;
    assert_eq!(engine.snapshot().queue_index, None);
    assert_eq!(engine.queue_snapshot().tracks, vec![queue_track.clone()]);

    engine.previous().await.expect("previous in context");
    wait_for(
        || {
            engine.snapshot().status == PlaybackStatus::Playing
                && engine
                    .snapshot()
                    .track
                    .is_some_and(|track| track.title == "Second")
        },
        Duration::from_secs(3),
        "previous transient track",
    )
    .await;

    engine.queue_play(0).await.expect("queue_play");
    wait_for(
        || {
            engine.snapshot().status == PlaybackStatus::Playing
                && engine
                    .snapshot()
                    .track
                    .is_some_and(|track| track.title == "Sample")
        },
        Duration::from_secs(3),
        "queue playback restored",
    )
    .await;
    assert_eq!(engine.snapshot().queue_index, Some(0));
    assert_eq!(engine.queue_snapshot().current_index, Some(0));

    engine.stop().await.expect("stop");
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ipc_server_roundtrip_and_events() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (engine, audio) = test_engine(&dir, None).await;
    let socket = engine.paths().socket_path.clone();

    let serve_engine = engine.clone();
    let serve_socket = socket.clone();
    let server = tokio::spawn(async move {
        let _ = rump_core::ipc::serve(&serve_socket, serve_engine).await;
    });

    let client_socket = socket.clone();
    wait_for(
        move || IpcClient::connect(&client_socket).is_ok(),
        Duration::from_secs(3),
        "ipc socket",
    )
    .await;

    let audio_path = audio.to_string_lossy().into_owned();
    let client = tokio::task::spawn_blocking(move || {
        let mut client = IpcClient::connect(&socket).expect("connect");
        let ping = client.call("ping", json!({})).expect("ping");
        assert_eq!(ping["pong"], json!(true));

        let state = client.call("state", json!({})).expect("state");
        assert_eq!(state["status"], json!("stopped"));

        let played = client
            .call("play", json!({ "paths": [audio_path] }))
            .expect("play");
        assert_eq!(played["count"], json!(1));

        let volume = client
            .call("volume", json!({ "value": "42" }))
            .expect("volume");
        assert_eq!(volume["volume"], json!(42));

        let repeat = client
            .call("repeat", json!({ "mode": "toggle" }))
            .expect("repeat");
        assert_eq!(repeat["repeat"], json!("all"));

        let shuffle = client
            .call("shuffle", json!({ "enabled": true }))
            .expect("shuffle");
        assert_eq!(shuffle["shuffle"], json!(true));

        let search = client
            .call("search", json!({ "query": "sample" }))
            .expect("search");
        assert!(
            search["local"]
                .as_array()
                .is_some_and(|items| items.len() == 1)
        );

        let queue = client.call("queue", json!({})).expect("queue");
        assert_eq!(queue["tracks"].as_array().map(Vec::len), Some(1));

        let bad = client.call("definitely-not-an-action", json!({}));
        assert!(bad.is_err());
        client
    })
    .await
    .expect("blocking client");

    wait_for(
        || engine.snapshot().status == PlaybackStatus::Playing,
        Duration::from_secs(3),
        "ipc playback start",
    )
    .await;
    assert_eq!(engine.snapshot().volume, 42);

    // Raw subscriber sees the initial snapshot events.
    let raw_socket = engine.paths().socket_path.clone();
    let first_event = tokio::task::spawn_blocking(move || {
        use std::io::{BufRead, BufReader, Write};
        let stream = rump_core::ipc::connect_blocking(&raw_socket).expect("connect");
        let mut writer = stream.try_clone().expect("clone");
        writer
            .write_all(b"{\"action\":\"subscribe\",\"params\":{}}\n")
            .expect("subscribe");
        let mut reader = BufReader::new(stream);
        let mut lines = Vec::new();
        for _ in 0..6 {
            let mut line = String::new();
            if reader.read_line(&mut line).expect("read") == 0 {
                break;
            }
            lines.push(line);
        }
        lines
    })
    .await
    .expect("subscribe");
    assert!(first_event.iter().any(|line| line.contains("\"ok\":true")));
    assert!(
        first_event
            .iter()
            .any(|line| line.contains("\"event\":\"state\""))
    );
    assert!(
        first_event
            .iter()
            .any(|line| line.contains("\"event\":\"queue\""))
    );
    assert!(
        first_event
            .iter()
            .any(|line| line.contains("\"event\":\"viz\""))
    );

    engine.stop().await.expect("stop");
    engine.shutdown().await;
    server.abort();
    let _ = client;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_api_yaamp_compatibility_endpoints() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (engine, audio) = test_engine(&dir, Some(0)).await;
    let port = engine.snapshot().http_port.expect("http port");
    assert!(port > 0, "ephemeral HTTP port should be reported");
    let base = format!("http://127.0.0.1:{port}");
    let http = reqwest::Client::new();

    let status: Value = http
        .get(format!("{base}/status"))
        .send()
        .await
        .expect("status")
        .json()
        .await
        .expect("status json");
    assert_eq!(status["success"], json!(true));
    assert_eq!(status["message"], json!("API server is running"));
    let endpoints = status["endpoints"].as_array().expect("endpoints");
    assert!(endpoints.iter().any(|e| e == &json!("/volume?value=50")));
    assert!(endpoints.iter().any(|e| e == &json!("/mywave")));

    let html = http
        .get(format!("{base}/"))
        .send()
        .await
        .expect("index")
        .text()
        .await
        .expect("html");
    assert!(html.contains("<html"));

    let volume: Value = http
        .get(format!("{base}/volume?value=25"))
        .send()
        .await
        .expect("volume")
        .json()
        .await
        .expect("volume json");
    assert_eq!(volume["success"], json!(true));
    assert_eq!(volume["volume"], json!(25));

    let invalid_volume = http
        .get(format!("{base}/volume?value=200"))
        .send()
        .await
        .expect("invalid volume");
    assert_eq!(invalid_volume.status().as_u16(), 400);
    let invalid_volume: Value = invalid_volume.json().await.expect("json");
    assert_eq!(invalid_volume["success"], json!(false));
    assert!(
        invalid_volume["error"]
            .as_str()
            .is_some_and(|e| e.contains("between 0 and 100"))
    );

    let missed_search = http
        .get(format!("{base}/search"))
        .send()
        .await
        .expect("search missing");
    assert_eq!(missed_search.status().as_u16(), 400);

    let search: Value = http
        .get(format!("{base}/search?query=sample"))
        .send()
        .await
        .expect("search")
        .json()
        .await
        .expect("search json");
    assert_eq!(search["success"], json!(true));
    assert_eq!(search["local"].as_array().map(Vec::len), Some(1));
    assert!(search["results"].as_array().is_some());

    let played: Value = http
        .post(format!("{base}/api/action"))
        .json(&json!({
            "action": "play",
            "params": { "paths": [audio.to_string_lossy()] }
        }))
        .send()
        .await
        .expect("action")
        .json()
        .await
        .expect("action json");
    assert_eq!(played["success"], json!(true));
    assert_eq!(played["result"]["count"], json!(1));

    let state: Value = http
        .get(format!("{base}/state"))
        .send()
        .await
        .expect("state")
        .json()
        .await
        .expect("state json");
    assert_eq!(state["volume"], json!(25));
    assert_eq!(state["queueLen"], json!(1));

    let action_ok: Value = http
        .post(format!("{base}/api/action"))
        .json(&json!({"action": "repeat", "params": {"mode": "one"}}))
        .send()
        .await
        .expect("repeat")
        .json()
        .await
        .expect("repeat json");
    assert_eq!(action_ok["success"], json!(true));
    assert_eq!(action_ok["result"]["repeat"], json!("one"));

    let shuffle: Value = http
        .get(format!("{base}/shuffle?enabled=true"))
        .send()
        .await
        .expect("shuffle")
        .json()
        .await
        .expect("shuffle json");
    assert_eq!(shuffle["success"], json!(true));
    assert_eq!(shuffle["state"]["shuffle"], json!(true));

    let missing_action = http
        .post(format!("{base}/api/action"))
        .json(&json!({}))
        .send()
        .await
        .expect("missing action");
    assert_eq!(missing_action.status().as_u16(), 400);

    wait_for(
        || engine.snapshot().status == PlaybackStatus::Playing,
        Duration::from_secs(3),
        "http playback start",
    )
    .await;

    engine.shutdown().await;
}
