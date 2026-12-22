use super::*;

fn local_track(n: usize) -> Track {
    Track::from(crate::model::TrackData {
        id: format!("t{n}"),
        title: format!("Track {n}"),
        artists: vec![],
        album: None,
        album_id: None,
        duration_ms: 0,
        cover_url: None,
        source: TrackSource::Local {
            path: PathBuf::from(format!("/tmp/{n}.mp3")),
        },
    })
}

fn yandex_track(id: &str) -> Track {
    Track::yandex(id, format!("Track {id}"), vec![], None, None, 0, None)
}

#[tokio::test]
async fn load_tracks_populates_queue_without_playback() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut options = EngineOptions::new(Paths::with_base(dir.path()));
    options.force_null_audio = true;
    let engine = Engine::new(options).await.expect("engine");

    let generation = {
        let mut state = lock(&engine.inner.state);
        state.error = Some("stale error".into());
        state.current = Some(local_track(9));
        state.radio_generation
    };

    engine
        .inner
        .load_tracks(vec![local_track(1), local_track(2)], "playlist")
        .expect("load_tracks");

    let snapshot = engine.snapshot();
    assert_eq!(snapshot.status, PlaybackStatus::Stopped);
    assert!(snapshot.track.is_none());
    assert_eq!(snapshot.error, None);
    assert_eq!(snapshot.source.as_deref(), Some("playlist"));
    assert_eq!(snapshot.queue_index, Some(0));
    assert_eq!(snapshot.queue_len, 2);
    assert_eq!(
        lock(&engine.inner.state).radio_generation,
        generation.wrapping_add(1)
    );
    assert!(engine.inner.load_tracks(Vec::new(), "liked").is_err());

    engine.shutdown().await;
}

#[tokio::test]
async fn equalizer_updates_snapshot_and_persists_clamped_settings() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::with_base(dir.path());
    let mut options = EngineOptions::new(paths.clone());
    options.force_null_audio = true;
    let engine = Engine::new(options).await.expect("engine");

    let mut equalizer = engine.equalizer();
    equalizer.enabled = true;
    equalizer.preamp_db = 99.0;
    equalizer.bands[0] = 42.0;
    equalizer.bands[1] = -42.0;
    engine.set_equalizer(equalizer).expect("set equalizer");

    let snapshot = engine.snapshot();
    assert!(snapshot.equalizer.enabled);
    assert_eq!(snapshot.equalizer.preamp_db, 12.0);
    assert_eq!(snapshot.equalizer.bands[0], 12.0);
    assert_eq!(snapshot.equalizer.bands[1], -12.0);

    let saved = Settings::load_from(&paths);
    assert_eq!(saved.equalizer, snapshot.equalizer);
    engine.shutdown().await;
}

#[tokio::test]
async fn disliked_tracks_are_persisted_and_filtered_from_wave_batches() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::with_base(dir.path());
    let mut options = EngineOptions::new(paths.clone());
    options.force_null_audio = true;
    let engine = Engine::new(options).await.expect("engine");

    let keep = yandex_track("101");
    let disliked = yandex_track("202");
    let local = local_track(1);

    assert!(!engine.inner.remember_dislike(&local));
    assert!(engine.inner.remember_dislike(&disliked));
    assert!(!engine.inner.remember_dislike(&disliked));

    let batch = vec![keep.clone(), disliked, local.clone()];
    assert_eq!(
        engine.inner.without_disliked(batch.clone()),
        vec![keep.clone(), local.clone()]
    );
    engine.shutdown().await;

    let mut options = EngineOptions::new(paths);
    options.force_null_audio = true;
    let engine = Engine::new(options).await.expect("engine");
    assert_eq!(engine.inner.without_disliked(batch), vec![keep, local]);
    engine.shutdown().await;
}
