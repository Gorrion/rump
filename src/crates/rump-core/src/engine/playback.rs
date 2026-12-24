use super::*;

impl Inner {
    pub(super) async fn handle_notice(self: &Arc<Inner>, notice: AudioNotice) {
        match notice {
            AudioNotice::Started {
                playback_id,
                backend,
                duration_ms,
            } => {
                let (current, accepted) = {
                    let mut state = self.lock_state();
                    if state.playback_id != playback_id {
                        (None, false)
                    } else {
                        state.audio_backend = Some(backend);
                        if state.status == PlaybackStatus::Loading {
                            state.status = PlaybackStatus::Playing;
                        }
                        if duration_ms > 0 && self.progress.duration_ms() == 0 {
                            self.progress.set_duration(duration_ms);
                        }
                        (state.current.clone(), true)
                    }
                };
                if !accepted {
                    return;
                }
                self.persist_last_playback();
                self.save_external_queue();
                self.emit_state();
                if let Some(track) = current {
                    if self.record_history(&track) {
                        self.emit_history();
                    }
                }
            }
            AudioNotice::Ended { playback_id } => {
                self.on_track_ended(playback_id).await;
            }
            AudioNotice::Error {
                playback_id,
                message,
            } => {
                let accepted = {
                    let mut state = self.lock_state();
                    if state.playback_id != playback_id {
                        false
                    } else {
                        state.status = PlaybackStatus::Stopped;
                        state.error = Some(message.clone());
                        state.current = None;
                        true
                    }
                };
                if accepted {
                    self.progress.reset();
                    self.tap.reset();
                    self.emit_state();
                    self.emit_message(MessageLevel::Error, message);
                }
            }
        }
    }

    pub(super) async fn on_track_ended(self: &Arc<Inner>, playback_id: u64) {
        let next_index = {
            let mut state = self.lock_state();
            if state.playback_id != playback_id {
                return;
            }
            match state.repeat {
                RepeatMode::One => state.active_list().current_index(),
                RepeatMode::All => state.next_index(true),
                RepeatMode::Off => state.next_index(false),
            }
        };
        match next_index {
            Some(index) => {
                if let Err(err) = self.load_and_play(index).await {
                    tracing::warn!(error = %err, "failed to auto-advance to next track");
                }
            }
            None => {
                let accepted = {
                    let mut state = self.lock_state();
                    if state.playback_id != playback_id {
                        false
                    } else {
                        state.status = PlaybackStatus::Stopped;
                        state.current = None;
                        true
                    }
                };
                if accepted {
                    self.progress.reset();
                    self.tap.reset();
                    self.save_external_queue();
                    self.emit_state();
                }
            }
        }
    }

    pub(super) async fn resolve_playable_path(&self, track: &Track) -> Result<PathBuf> {
        match &track.source {
            TrackSource::Local { path } => {
                if !path.is_file() {
                    return Err(RumpError::NotFound(format!(
                        "local file not found: {}",
                        path.display()
                    )));
                }
                Ok(path.clone())
            }
            TrackSource::Yandex { track_id } => {
                let url = self.yandex.fetch_stream_url(track_id).await?;
                self.cache.ensure_remote(&track.id, &url, &[], "mp3").await
            }
            TrackSource::Url { url } => self.cache.ensure_remote(&track.id, url, &[], "mp3").await,
            TrackSource::Unavailable => Err(RumpError::NotFound(format!(
                "track '{}' is unavailable on Yandex Music",
                track.title
            ))),
        }
    }

    pub(super) async fn load_and_play(&self, index: usize) -> Result<()> {
        self.load_and_play_at(index, 0).await
    }

    pub(super) async fn load_and_play_at(&self, index: usize, start_ms: u64) -> Result<()> {
        self.clear_pending_playback();
        let (playback_id, track) = {
            let mut state = self.lock_state();
            let track = {
                let list = state.active_list();
                let Some(track) = list.track(index).cloned() else {
                    return Err(RumpError::Invalid(format!(
                        "queue index {index} out of range (len {})",
                        list.len()
                    )));
                };
                if !track.is_playable() {
                    return Err(RumpError::NotFound(format!(
                        "track '{}' is unavailable on Yandex Music",
                        track.title
                    )));
                }
                track
            };
            state.radio_generation = state.radio_generation.wrapping_add(1);
            state.active_list_mut().set_current(Some(index));
            state.sync_shuffle_current(index);
            state.current = Some(track.clone());
            state.status = PlaybackStatus::Loading;
            state.error = None;
            state.resume_ms = None;
            let playback_id = self.next_playback_id();
            state.playback_id = playback_id;
            (playback_id, track)
        };
        self.progress.reset();
        if start_ms > 0 {
            self.progress.set_position(start_ms);
        }
        self.tap.reset();
        self.emit_state();

        match self.resolve_playable_path(&track).await {
            Ok(path) => {
                let Some(autoplay) = ({
                    let state = self.lock_state();
                    if state.playback_id == playback_id {
                        Some(state.status != PlaybackStatus::Paused)
                    } else {
                        None
                    }
                }) else {
                    return Ok(());
                };
                self.send(AudioCommand::Load {
                    playback_id,
                    track: track.clone(),
                    path,
                    start_ms,
                    autoplay,
                });
                if yandex_track_id(&track).is_some() {
                    let yandex = self.yandex.clone();
                    let track = track.clone();
                    tokio::spawn(async move {
                        if let Err(err) = yandex.send_play_report(&track).await {
                            tracing::debug!(error = %err, "play report failed");
                        }
                    });
                }
                Ok(())
            }
            Err(err) => {
                let accepted = {
                    let mut state = self.lock_state();
                    if state.playback_id == playback_id {
                        state.status = PlaybackStatus::Stopped;
                        state.error = Some(err.to_string());
                        state.current = None;
                        true
                    } else {
                        false
                    }
                };
                if accepted {
                    self.progress.reset();
                    self.tap.reset();
                    self.emit_state();
                    self.emit_message(MessageLevel::Error, err.to_string());
                }
                Err(err)
            }
        }
    }

    pub(super) async fn play(&self) -> Result<()> {
        enum Action {
            None,
            Resume,
            Load(Option<usize>, u64),
        }
        let action = {
            let mut state = self.lock_state();
            match state.status {
                PlaybackStatus::Playing => Action::None,
                PlaybackStatus::Paused | PlaybackStatus::Loading => {
                    if let Some(start_ms) = state.resume_ms
                        && let Some(index) = state.active_list().current_index()
                        && state
                            .active_list()
                            .track(index)
                            .is_some_and(Track::is_playable)
                    {
                        state.status = PlaybackStatus::Loading;
                        Action::Load(Some(index), start_ms)
                    } else {
                        state.status = PlaybackStatus::Playing;
                        Action::Resume
                    }
                }
                PlaybackStatus::Stopped => {
                    let current_index = state.active_list().current_index();
                    let start =
                        current_index.or_else(|| (!state.active_list().is_empty()).then_some(0));
                    let index = start.and_then(|start| state.playable_index_from(start));
                    let start_ms = if index == current_index {
                        state.resume_ms.unwrap_or(0)
                    } else {
                        0
                    };
                    Action::Load(index, start_ms)
                }
            }
        };
        match action {
            Action::None => Ok(()),
            Action::Resume => {
                self.send(AudioCommand::Play);
                self.emit_state();
                Ok(())
            }
            Action::Load(Some(index), start_ms) => self.load_and_play_at(index, start_ms).await,
            Action::Load(None, _) => Ok(()),
        }
    }

    pub(super) async fn pause(&self) -> Result<()> {
        let changed = {
            let mut state = self.lock_state();
            if matches!(
                state.status,
                PlaybackStatus::Playing | PlaybackStatus::Loading
            ) {
                state.status = PlaybackStatus::Paused;
                true
            } else {
                false
            }
        };
        if changed {
            self.send(AudioCommand::Pause);
            self.emit_state();
            self.persist_last_playback();
            self.save_external_queue();
        }
        Ok(())
    }

    pub(super) async fn stop(&self) {
        self.persist_last_playback();
        self.save_external_queue();
        {
            let mut state = self.lock_state();
            state.playback_id = self.next_playback_id();
            state.radio_generation = state.radio_generation.wrapping_add(1);
            state.status = PlaybackStatus::Stopped;
            state.current = None;
            state.error = None;
            state.resume_ms = None;
        }
        self.progress.reset();
        self.tap.reset();
        self.send(AudioCommand::Stop);
        self.emit_state();
    }

    pub(super) async fn queue_play(&self, index: usize) -> Result<()> {
        let target = {
            let mut state = self.lock_state();
            if index >= state.queue.len() {
                return Err(RumpError::Invalid(format!(
                    "queue index {index} out of range (len {})",
                    state.queue.len()
                )));
            }
            state.transient = None;
            state
                .playable_index_from(index)
                .ok_or_else(|| RumpError::NotFound("no playable tracks in the queue".into()))?
        };
        self.load_and_play(target).await
    }

    pub(super) async fn next(&self) -> Result<()> {
        let next_index = {
            let mut state = self.lock_state();
            let wrap = state.repeat == RepeatMode::All;
            state.next_index(wrap)
        };
        if let Some(index) = next_index {
            self.load_and_play(index).await?;
        }
        Ok(())
    }

    pub(super) async fn previous(&self) -> Result<()> {
        let previous_index = {
            let mut state = self.lock_state();
            let wrap = state.repeat == RepeatMode::All;
            state.previous_index(wrap)
        };
        if let Some(index) = previous_index {
            self.load_and_play(index).await?;
        }
        Ok(())
    }

    pub(super) fn seek(&self, ms: u64) {
        let duration_ms = {
            let state = self.lock_state();
            let Some(current) = state.current.as_ref() else {
                return;
            };
            current.duration_ms.max(self.progress.duration_ms())
        };
        let target = if duration_ms > 0 {
            ms.min(duration_ms)
        } else {
            ms
        };
        {
            let mut state = self.lock_state();
            if state.resume_ms.is_some() {
                state.resume_ms = Some(target);
            }
        }
        self.progress.set_position(target);
        self.send(AudioCommand::Seek { ms: target });
        self.emit_state();
        self.save_external_queue();
    }

    pub(super) fn set_volume(&self, volume: u8) {
        let volume = volume.min(100);
        {
            let mut state = self.lock_state();
            state.volume = volume;
        }
        self.send(AudioCommand::SetVolume {
            volume: volume as f32 / 100.0,
        });
        {
            let mut settings = lock(&self.settings);
            if settings.volume != volume {
                settings.volume = volume;
                if let Err(err) = settings.save_to(&self.paths) {
                    tracing::warn!(error = %err, "failed to save settings");
                }
            }
        }
        self.emit_state();
    }

    pub(super) fn set_repeat(&self, mode: RepeatMode) {
        lock(&self.state).repeat = mode;
        {
            let mut settings = lock(&self.settings);
            if settings.repeat != mode {
                settings.repeat = mode;
                if let Err(err) = settings.save_to(&self.paths) {
                    tracing::warn!(error = %err, "failed to save settings");
                }
            }
        }
        self.emit_state();
    }

    pub(super) fn set_shuffle(&self, enabled: bool) {
        {
            let mut state = self.lock_state();
            state.shuffle = enabled;
            if enabled {
                state.reset_shuffle_for_active();
            } else {
                state.shuffle_cursor.clear();
            }
        }
        {
            let mut settings = lock(&self.settings);
            if settings.shuffle != enabled {
                settings.shuffle = enabled;
                if let Err(err) = settings.save_to(&self.paths) {
                    tracing::warn!(error = %err, "failed to save settings");
                }
            }
        }
        self.emit_state();
    }

    pub(super) fn set_equalizer(&self, equalizer: EqualizerSettings) {
        let equalizer = equalizer.clamped();
        self.send(AudioCommand::SetEqualizer {
            equalizer: equalizer.clone(),
        });
        {
            let mut settings = lock(&self.settings);
            if settings.equalizer != equalizer {
                settings.equalizer = equalizer;
                if let Err(err) = settings.save_to(&self.paths) {
                    tracing::warn!(error = %err, "failed to save settings");
                }
            }
        }
        self.emit_state();
    }

    pub(super) async fn play_tracks(
        &self,
        tracks: Vec<Track>,
        start: Option<usize>,
        source: Option<String>,
    ) -> Result<()> {
        self.play_tracks_mode(tracks, start, source, None, None, true)
            .await
    }

    pub(super) async fn play_tracks_with_title(
        &self,
        tracks: Vec<Track>,
        start: Option<usize>,
        source: Option<String>,
        title: Option<String>,
    ) -> Result<()> {
        self.play_tracks_mode(tracks, start, source, title, None, true)
            .await
    }

    pub(super) async fn play_tracks_transient(
        &self,
        tracks: Vec<Track>,
        start: Option<usize>,
        source: Option<String>,
    ) -> Result<()> {
        self.play_tracks_mode(tracks, start, source, None, None, false)
            .await
    }

    pub(super) async fn play_playlist_tracks(
        &self,
        tracks: Vec<Track>,
        start: Option<usize>,
        uid: &str,
        kind: &str,
    ) -> Result<()> {
        self.play_tracks_mode(
            tracks,
            start,
            Some("playlist".into()),
            None,
            Some(PlaylistOrigin::new(uid, kind)),
            true,
        )
        .await
    }

    pub(super) async fn play_tracks_mode(
        &self,
        tracks: Vec<Track>,
        start: Option<usize>,
        source: Option<String>,
        title: Option<String>,
        playlist: Option<PlaylistOrigin>,
        replace_queue: bool,
    ) -> Result<()> {
        if tracks.is_empty() {
            return Err(RumpError::Invalid("no tracks to play".into()));
        }
        let requested = start.unwrap_or(0).min(tracks.len() - 1);
        let Some(start_index) = State::playable_index_in(&tracks, requested) else {
            return Err(RumpError::NotFound("no playable tracks to play".into()));
        };
        if replace_queue {
            self.replace_queue(tracks, start_index, source, title, playlist);
        } else {
            self.replace_transient(tracks, start_index, source);
        }
        self.emit_queue();
        self.load_and_play(start_index).await
    }
}
