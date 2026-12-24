use super::*;

fn local_track(n: usize) -> Track {
    Track::from(crate::model::TrackData {
        id: format!("t{n}"),
        title: format!("Track {n}"),
        artists: vec![],
        artist_id: None,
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
    Track::yandex(id, format!("Track {id}"), vec![], None, None, None, 0, None)
}

fn unavailable_track(n: usize) -> Track {
    Track::unavailable(format!("Missing {n}"), vec!["Artist".into()])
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
async fn artist_like_and_dislike_require_artist_id() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut options = EngineOptions::new(Paths::with_base(dir.path()));
    options.force_null_audio = true;
    let engine = Engine::new(options).await.expect("engine");

    assert!(engine.like_artist("").await.is_err());
    assert!(engine.dislike_artist("  ").await.is_err());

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
async fn queue_title_is_exposed_and_cleared_when_other_queue_loads() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut options = EngineOptions::new(Paths::with_base(dir.path()));
    options.force_null_audio = true;
    let engine = Engine::new(options).await.expect("engine");

    engine
        .inner
        .load_tracks_with_title(
            vec![local_track(1)],
            "chart",
            Some("Apple Music Top Songs — US".into()),
        )
        .expect("load chart");
    let snapshot = engine.snapshot();
    assert_eq!(snapshot.source.as_deref(), Some("chart"));
    assert_eq!(
        snapshot.queue_title.as_deref(),
        Some("Apple Music Top Songs — US")
    );

    engine
        .inner
        .load_playlist_tracks(vec![local_track(2)], "42", "7")
        .expect("load playlist");
    assert_eq!(engine.snapshot().queue_title, None);

    engine
        .inner
        .load_tracks(vec![local_track(3)], "chart")
        .expect("load untitled chart");
    assert_eq!(engine.snapshot().queue_title, None);
    engine.shutdown().await;
}

#[tokio::test]
async fn unavailable_tracks_are_skipped_for_navigation_and_start_playback() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut options = EngineOptions::new(Paths::with_base(dir.path()));
    options.force_null_audio = true;
    let engine = Engine::new(options).await.expect("engine");

    let missing = dir.path().join("missing.mp3");
    engine
        .inner
        .load_tracks(
            vec![
                unavailable_track(0),
                Track::local(missing.clone(), "Playable 1", 0),
                unavailable_track(2),
                local_track(3),
            ],
            "chart",
        )
        .expect("load tracks");

    let snapshot = engine.snapshot();
    assert_eq!(snapshot.status, PlaybackStatus::Stopped);
    assert_eq!(snapshot.queue_len, 4);
    assert_eq!(snapshot.queue_index, Some(1));

    {
        let mut state = lock(&engine.inner.state);
        state.queue.set_current(Some(1));
        assert_eq!(state.next_index(false), Some(3));
        state.queue.set_current(Some(3));
        assert_eq!(state.next_index(false), None);
        assert_eq!(state.next_index(true), Some(1));
        state.queue.set_current(Some(1));
        assert_eq!(state.previous_index(false), None);
        assert_eq!(state.previous_index(true), Some(3));
        assert_eq!(state.playable_index_from(0), Some(1));
        assert_eq!(state.playable_index_from(2), Some(3));
        assert_eq!(State::playable_index_in(&[unavailable_track(7)], 0), None);

        state.shuffle = true;
        state.queue.set_current(Some(1));
        state.reset_shuffle_for_active();
        let mut seen = vec![1];
        while let Some(next) = state.next_index(false) {
            assert!(
                state.queue.track(next).is_some_and(Track::is_playable),
                "shuffle returned unavailable index {next}"
            );
            state.queue.set_current(Some(next));
            state.sync_shuffle_current(next);
            seen.push(next);
        }
        assert_eq!(seen.len(), 2);
        assert!(seen.contains(&3));
        let wrapped = state.next_index(true).expect("wrap to playable track");
        assert!(
            state.queue.track(wrapped).is_some_and(Track::is_playable),
            "shuffle wrap returned unavailable index {wrapped}"
        );

        state.queue.set_current(None);
        state.shuffle_cursor.reset(4, Some(0));
        let from_start = state
            .previous_index(false)
            .expect("find playable after unavailable first shuffle entry");
        assert!(
            state
                .queue
                .track(from_start)
                .is_some_and(Track::is_playable),
            "shuffle previous returned unavailable index {from_start}"
        );
    }

    let err = engine
        .queue_play(0)
        .await
        .expect_err("playable local file is missing");
    assert!(err.to_string().contains("missing.mp3"), "{err}");
    assert!(
        !err.to_string().contains("unavailable on Yandex Music"),
        "{err}"
    );

    engine.shutdown().await;
}

#[tokio::test]
async fn shuffle_plays_every_queue_track_once_before_stopping() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut options = EngineOptions::new(Paths::with_base(dir.path()));
    options.force_null_audio = true;
    let engine = Engine::new(options).await.expect("engine");

    engine
        .inner
        .load_tracks((0..6).map(local_track).collect(), "playlist")
        .expect("load tracks");
    engine.set_shuffle(true).expect("enable shuffle");
    assert!(engine.snapshot().shuffle);

    let (seen, wrapped) = {
        let mut state = lock(&engine.inner.state);
        let mut seen = vec![state.active_list().current_index().expect("current")];
        while seen.len() < 6 {
            let next = state.next_index(false).expect("next in shuffle cycle");
            assert!(!seen.contains(&next), "track {next} repeated early");
            state.active_list_mut().set_current(Some(next));
            state.sync_shuffle_current(next);
            seen.push(next);
        }
        assert_eq!(state.next_index(false), None);
        let wrapped = state
            .next_index(true)
            .expect("repeat all wraps shuffle cycle");
        (seen, wrapped)
    };
    let mut sorted = seen.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted, (0..6).collect::<Vec<_>>());
    assert_ne!(wrapped, seen[5]);

    engine.set_shuffle(false).expect("disable shuffle");
    assert!(!engine.snapshot().shuffle);
    engine.shutdown().await;
}

#[tokio::test]
async fn repeat_and_shuffle_persist_across_restart() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::with_base(dir.path());
    let mut options = EngineOptions::new(paths.clone());
    options.force_null_audio = true;
    let engine = Engine::new(options).await.expect("engine");
    engine.set_repeat(RepeatMode::All).expect("repeat");
    engine.set_shuffle(true).expect("shuffle");
    engine.shutdown().await;

    let mut options = EngineOptions::new(paths);
    options.force_null_audio = true;
    let engine = Engine::new(options).await.expect("engine");
    let snapshot = engine.snapshot();
    assert_eq!(snapshot.repeat, RepeatMode::All);
    assert!(snapshot.shuffle);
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

#[tokio::test]
async fn queue_playlist_origin_tracks_queue_and_removal_skips_non_yandex_tracks() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut options = EngineOptions::new(Paths::with_base(dir.path()));
    options.force_null_audio = true;
    let engine = Engine::new(options).await.expect("engine");

    engine
        .inner
        .load_playlist_tracks(vec![local_track(1), local_track(2)], "42", "7")
        .expect("load playlist");
    let origin = PlaylistOrigin::new("42", "7");
    assert_eq!(
        lock(&engine.inner.state).queue_playlist,
        Some(origin.clone())
    );

    engine
        .inner
        .replace_transient(vec![local_track(3)], 0, Some("history".into()));
    assert_eq!(lock(&engine.inner.state).queue_playlist, Some(origin));

    engine.queue_remove(0).await.expect("remove local track");
    assert_eq!(engine.queue_snapshot().tracks, vec![local_track(2)]);
    assert_eq!(
        lock(&engine.inner.state).queue_playlist,
        Some(PlaylistOrigin::new("42", "7"))
    );

    engine
        .inner
        .load_tracks(vec![local_track(4)], "liked")
        .expect("load liked");
    assert_eq!(lock(&engine.inner.state).queue_playlist, None);

    engine.shutdown().await;
}

#[tokio::test]
async fn remove_disliked_drops_tracks_from_store_snapshot_and_playlist_queue() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::with_base(dir.path());
    let mut options = EngineOptions::new(paths);
    options.force_null_audio = true;
    let engine = Engine::new(options).await.expect("engine");

    let first = yandex_track("301");
    let second = yandex_track("302");
    assert!(engine.inner.remember_dislike(&first));
    assert!(engine.inner.remember_dislike(&second));
    assert_eq!(
        engine.snapshot().disliked_track_ids,
        vec!["301".to_string(), "302".to_string()]
    );

    engine
        .inner
        .load_tracks(vec![first.clone(), second.clone()], "disliked")
        .expect("load disliked playlist");
    assert_eq!(engine.inner.queue_snapshot().tracks.len(), 2);

    let removed = engine
        .remove_disliked(&[first.clone()])
        .await
        .expect("remove");
    assert_eq!(removed, 1);
    assert_eq!(
        engine.snapshot().disliked_track_ids,
        vec!["302".to_string()]
    );
    assert_eq!(engine.inner.queue_snapshot().tracks, vec![second.clone()]);
    assert_eq!(
        engine
            .inner
            .without_disliked(vec![first.clone(), second.clone()]),
        vec![first]
    );
    assert!(engine.remove_disliked(&[]).await.is_err());

    engine.shutdown().await;
}

#[tokio::test]
async fn loading_playlist_during_transient_playback_keeps_navigation_context() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut options = EngineOptions::new(Paths::with_base(dir.path()));
    options.force_null_audio = true;
    let engine = Engine::new(options).await.expect("engine");

    {
        let mut state = lock(&engine.inner.state);
        let mut list = Queue::new();
        list.set(
            vec![local_track(1), local_track(2), local_track(3)],
            Some(0),
        );
        state.transient = Some(list);
        state.current = Some(local_track(1));
        state.status = PlaybackStatus::Playing;
        state.source = Some("search".into());
    }

    engine
        .inner
        .load_playlist_tracks(vec![local_track(7), local_track(8)], "42", "7")
        .expect("load playlist");

    let snapshot = engine.snapshot();
    assert_eq!(snapshot.source.as_deref(), Some("search"));
    {
        let mut state = lock(&engine.inner.state);
        assert!(state.transient.is_some());
        assert_eq!(state.queue.len(), 2);
        assert_eq!(state.queue.current_index(), None);
        assert_eq!(state.queue_playlist, Some(PlaylistOrigin::new("42", "7")));
        assert_eq!(state.next_index(false), Some(1));
        assert_eq!(state.active_list().track(1), Some(&local_track(2)));
    }

    engine.shutdown().await;
}

#[tokio::test]
async fn loading_playlist_while_playing_from_queue_keeps_current_track_index() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut options = EngineOptions::new(Paths::with_base(dir.path()));
    options.force_null_audio = true;
    let engine = Engine::new(options).await.expect("engine");

    {
        let mut state = lock(&engine.inner.state);
        state.queue.set(
            vec![local_track(1), local_track(2), local_track(3)],
            Some(1),
        );
        state.current = Some(local_track(2));
        state.status = PlaybackStatus::Playing;
        state.source = Some("playlist".into());
    }

    engine
        .inner
        .load_playlist_tracks(
            vec![local_track(2), local_track(3), local_track(4)],
            "42",
            "7",
        )
        .expect("load playlist");

    {
        let state = lock(&engine.inner.state);
        assert!(state.transient.is_none());
        assert_eq!(state.status, PlaybackStatus::Playing);
        assert_eq!(state.current, Some(local_track(2)));
        assert_eq!(state.source.as_deref(), Some("playlist"));
        assert_eq!(state.queue.len(), 3);
        assert_eq!(state.queue.current_index(), Some(0));
        assert_eq!(state.queue.track(0), Some(&local_track(2)));
    }

    engine.shutdown().await;
}

#[tokio::test]
async fn restores_saved_chart_queue_and_position_across_restart() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::with_base(dir.path());
    let mut options = EngineOptions::new(paths.clone());
    options.force_null_audio = true;
    let engine = Engine::new(options).await.expect("engine");

    engine
        .inner
        .load_tracks_with_title(
            vec![local_track(1), local_track(2)],
            "chart",
            Some("Apple Music Top Songs — US".into()),
        )
        .expect("load chart");
    {
        let mut state = lock(&engine.inner.state);
        state.queue.set_current(Some(1));
        state.current = Some(local_track(2));
        state.status = PlaybackStatus::Paused;
    }
    engine.inner.progress.set_position(4_321);
    engine.shutdown().await;
    assert!(paths.last_queue_path().exists());

    let mut options = EngineOptions::new(paths.clone());
    options.force_null_audio = true;
    let restored = Engine::new(options).await.expect("restored engine");
    let snapshot = restored.snapshot();
    assert_eq!(snapshot.status, PlaybackStatus::Paused);
    assert_eq!(snapshot.track, Some(local_track(2)));
    assert_eq!(snapshot.position_ms, 4_321);
    assert_eq!(snapshot.queue_index, Some(1));
    assert_eq!(snapshot.queue_len, 2);
    assert_eq!(snapshot.source.as_deref(), Some("chart"));
    assert_eq!(
        snapshot.queue_title.as_deref(),
        Some("Apple Music Top Songs — US")
    );
    assert_eq!(
        restored.queue_snapshot().tracks,
        vec![local_track(1), local_track(2)]
    );

    restored
        .inner
        .load_playlist_tracks(vec![local_track(3)], "42", "7")
        .expect("load playlist");
    assert!(!paths.last_queue_path().exists());
    restored.shutdown().await;
}

#[tokio::test]
async fn remembers_last_played_user_playlist_song_and_position() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::with_base(dir.path());
    let mut options = EngineOptions::new(paths.clone());
    options.force_null_audio = true;
    let engine = Engine::new(options).await.expect("engine");

    {
        let mut state = lock(&engine.inner.state);
        let mut list = Queue::new();
        list.set(vec![local_track(1), local_track(2)], Some(1));
        state.queue = list;
        state.queue_playlist = Some(PlaylistOrigin::new("42", "7"));
        state.current = Some(local_track(2));
        state.status = PlaybackStatus::Paused;
        state.source = Some("playlist".into());
    }
    engine.inner.progress.set_position(1_234);
    engine.shutdown().await;

    let mut options = EngineOptions::new(paths.clone());
    options.force_null_audio = true;
    let restored = Engine::new(options).await.expect("restored engine");
    let snapshot = restored.snapshot();
    assert_eq!(snapshot.status, PlaybackStatus::Stopped);
    assert!(snapshot.track.is_none());
    assert_eq!(snapshot.queue_len, 0);

    restored
        .inner
        .load_playlist_tracks(vec![local_track(1), local_track(2)], "42", "7")
        .expect("load playlist");
    let snapshot = restored.snapshot();
    assert_eq!(snapshot.status, PlaybackStatus::Paused);
    assert_eq!(snapshot.track, Some(local_track(2)));
    assert_eq!(snapshot.position_ms, 1_234);
    assert_eq!(snapshot.queue_index, Some(1));
    assert_eq!(snapshot.queue_len, 2);
    assert_eq!(snapshot.source.as_deref(), Some("playlist"));
    assert!(snapshot.remember_last_played);
    assert_eq!(
        lock(&restored.inner.state).queue_playlist,
        Some(PlaylistOrigin::new("42", "7"))
    );

    restored
        .set_remember_last_played(false)
        .expect("disable remember");
    restored.shutdown().await;

    let mut options = EngineOptions::new(paths.clone());
    options.force_null_audio = true;
    let fresh = Engine::new(options).await.expect("fresh engine");
    let snapshot = fresh.snapshot();
    assert_eq!(snapshot.status, PlaybackStatus::Stopped);
    assert!(snapshot.track.is_none());
    assert!(!snapshot.remember_last_played);
    fresh.shutdown().await;
}

#[tokio::test]
async fn mcp_toggle_updates_snapshot_and_persists() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::with_base(dir.path());
    let mut options = EngineOptions::new(paths.clone());
    options.force_null_audio = true;
    let engine = Engine::new(options).await.expect("engine");

    assert!(!engine.mcp_enabled());
    assert!(!engine.snapshot().mcp_enabled);

    engine.set_mcp_enabled(true).expect("enable mcp");
    assert!(engine.mcp_enabled());
    assert!(engine.snapshot().mcp_enabled);
    engine.shutdown().await;

    let mut options = EngineOptions::new(paths.clone());
    options.force_null_audio = true;
    let restored = Engine::new(options).await.expect("restored engine");
    assert!(restored.mcp_enabled());
    assert!(restored.snapshot().mcp_enabled);

    restored.set_mcp_enabled(false).expect("disable mcp");
    assert!(!restored.mcp_enabled());
    restored.shutdown().await;

    let mut options = EngineOptions::new(paths);
    options.force_null_audio = true;
    let fresh = Engine::new(options).await.expect("fresh engine");
    assert!(!fresh.snapshot().mcp_enabled);
    fresh.shutdown().await;
}

#[tokio::test]
async fn restores_remembered_song_only_when_current_playlist_matches() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::with_base(dir.path());
    let mut options = EngineOptions::new(paths.clone());
    options.force_null_audio = true;
    let engine = Engine::new(options).await.expect("engine");

    {
        let mut state = lock(&engine.inner.state);
        let mut list = Queue::new();
        list.set(vec![local_track(1), local_track(2)], Some(1));
        state.queue = list;
        state.queue_playlist = Some(PlaylistOrigin::new("42", "7"));
        state.current = Some(local_track(2));
        state.status = PlaybackStatus::Paused;
        state.source = Some("playlist".into());
    }
    engine.inner.progress.set_position(1_234);
    engine.shutdown().await;

    let mut options = EngineOptions::new(paths.clone());
    options.force_null_audio = true;
    let restored = Engine::new(options).await.expect("restored engine");
    restored
        .inner
        .load_playlist_tracks(vec![local_track(1), local_track(2)], "43", "8")
        .expect("load other playlist");
    let snapshot = restored.snapshot();
    assert_eq!(snapshot.status, PlaybackStatus::Stopped);
    assert!(snapshot.track.is_none());
    assert_eq!(snapshot.position_ms, 0);
    assert_eq!(snapshot.queue_len, 2);
    assert_eq!(
        lock(&restored.inner.state).queue_playlist,
        Some(PlaylistOrigin::new("43", "8"))
    );

    restored
        .inner
        .load_playlist_tracks(vec![local_track(1), local_track(2)], "42", "7")
        .expect("load remembered playlist later");
    assert!(restored.snapshot().track.is_none());

    restored.shutdown().await;

    let mut options = EngineOptions::new(paths);
    options.force_null_audio = true;
    let missing_song = Engine::new(options).await.expect("restored engine again");
    missing_song
        .inner
        .load_playlist_tracks(vec![local_track(1)], "42", "7")
        .expect("load playlist without remembered song");
    let snapshot = missing_song.snapshot();
    assert_eq!(snapshot.status, PlaybackStatus::Stopped);
    assert!(snapshot.track.is_none());
    assert_eq!(snapshot.position_ms, 0);
    assert_eq!(snapshot.queue_len, 1);
    missing_song.shutdown().await;
}

#[tokio::test]
async fn pausing_keeps_current_track_and_persists_position() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::with_base(dir.path());
    let mut options = EngineOptions::new(paths.clone());
    options.force_null_audio = true;
    let engine = Engine::new(options).await.expect("engine");

    {
        let mut state = lock(&engine.inner.state);
        let mut list = Queue::new();
        list.set(vec![local_track(1), local_track(2)], Some(1));
        state.queue = list;
        state.queue_playlist = Some(PlaylistOrigin::new("42", "7"));
        state.current = Some(local_track(2));
        state.status = PlaybackStatus::Playing;
        state.source = Some("playlist".into());
    }
    engine.inner.progress.set_position(2_500);
    engine.pause().await.expect("pause");

    let live = engine.snapshot();
    assert_eq!(live.status, PlaybackStatus::Paused);
    assert_eq!(live.track, Some(local_track(2)));
    assert_eq!(live.queue_index, Some(1));

    let mut options = EngineOptions::new(paths);
    options.force_null_audio = true;
    let restored = Engine::new(options).await.expect("restored engine");
    restored
        .inner
        .load_playlist_tracks(vec![local_track(1), local_track(2)], "42", "7")
        .expect("load playlist");
    let snapshot = restored.snapshot();
    assert_eq!(snapshot.status, PlaybackStatus::Paused);
    assert_eq!(snapshot.track, Some(local_track(2)));
    assert_eq!(snapshot.position_ms, 2_500);
    assert_eq!(snapshot.queue_index, Some(1));

    restored.shutdown().await;
    engine.shutdown().await;
}

#[tokio::test]
async fn does_not_remember_tracks_played_outside_user_playlists() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::with_base(dir.path());
    let mut options = EngineOptions::new(paths.clone());
    options.force_null_audio = true;
    let engine = Engine::new(options).await.expect("engine");

    {
        let mut state = lock(&engine.inner.state);
        let mut list = Queue::new();
        list.set(vec![local_track(1)], Some(0));
        state.queue = list;
        state.current = Some(local_track(1));
        state.status = PlaybackStatus::Playing;
        state.source = Some("search".into());
    }
    engine.inner.progress.set_position(5_000);
    engine.shutdown().await;

    let mut options = EngineOptions::new(paths);
    options.force_null_audio = true;
    let restored = Engine::new(options).await.expect("restored engine");
    let snapshot = restored.snapshot();
    assert_eq!(snapshot.status, PlaybackStatus::Stopped);
    assert!(snapshot.track.is_none());
    restored.shutdown().await;
}

#[tokio::test]
async fn loading_playlist_while_playing_stops_when_current_track_is_gone() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut options = EngineOptions::new(Paths::with_base(dir.path()));
    options.force_null_audio = true;
    let engine = Engine::new(options).await.expect("engine");

    {
        let mut state = lock(&engine.inner.state);
        state.queue.set(
            vec![local_track(1), local_track(2), local_track(3)],
            Some(1),
        );
        state.current = Some(local_track(2));
        state.status = PlaybackStatus::Playing;
        state.source = Some("playlist".into());
    }

    engine
        .inner
        .load_playlist_tracks(vec![local_track(1), local_track(3)], "42", "7")
        .expect("load playlist");

    let snapshot = engine.snapshot();
    assert_eq!(snapshot.status, PlaybackStatus::Stopped);
    assert!(snapshot.track.is_none());
    assert_eq!(snapshot.queue_len, 2);

    engine.shutdown().await;
}
