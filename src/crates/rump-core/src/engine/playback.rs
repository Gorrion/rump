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
            let state = self.lock_state();
            if state.playback_id != playback_id {
                return;
            }
            match state.repeat {
                RepeatMode::One => state.active_list().current_index(),
                RepeatMode::All => state.active_list().next_index(true),
                RepeatMode::Off => state.active_list().next_index(false),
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
        }
    }

    pub(super) async fn load_and_play(&self, index: usize) -> Result<()> {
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
                track
            };
            state.radio_generation = state.radio_generation.wrapping_add(1);
            state.active_list_mut().set_current(Some(index));
            state.current = Some(track.clone());
            state.status = PlaybackStatus::Loading;
            state.error = None;
            let playback_id = self.next_playback_id();
            state.playback_id = playback_id;
            (playback_id, track)
        };
        self.progress.reset();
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
                    start_ms: 0,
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
            Load(Option<usize>),
        }
        let action = {
            let mut state = self.lock_state();
            match state.status {
                PlaybackStatus::Playing => Action::None,
                PlaybackStatus::Paused | PlaybackStatus::Loading => {
                    state.status = PlaybackStatus::Playing;
                    Action::Resume
                }
                PlaybackStatus::Stopped => {
                    let active = state.active_list();
                    let index = active
                        .current_index()
                        .or_else(|| (!active.is_empty()).then_some(0));
                    Action::Load(index)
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
            Action::Load(Some(index)) => self.load_and_play(index).await,
            Action::Load(None) => Ok(()),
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
        }
        Ok(())
    }

    pub(super) async fn stop(&self) {
        {
            let mut state = self.lock_state();
            state.playback_id = self.next_playback_id();
            state.radio_generation = state.radio_generation.wrapping_add(1);
            state.status = PlaybackStatus::Stopped;
            state.current = None;
            state.error = None;
        }
        self.progress.reset();
        self.tap.reset();
        self.send(AudioCommand::Stop);
        self.emit_state();
    }

    pub(super) async fn queue_play(&self, index: usize) -> Result<()> {
        {
            let mut state = self.lock_state();
            if index >= state.queue.len() {
                return Err(RumpError::Invalid(format!(
                    "queue index {index} out of range (len {})",
                    state.queue.len()
                )));
            }
            state.transient = None;
        }
        self.load_and_play(index).await
    }

    pub(super) async fn next(&self) -> Result<()> {
        let next_index = {
            let state = self.lock_state();
            let wrap = state.repeat == RepeatMode::All;
            state.active_list().next_index(wrap)
        };
        if let Some(index) = next_index {
            self.load_and_play(index).await?;
        }
        Ok(())
    }

    pub(super) async fn previous(&self) -> Result<()> {
        let previous_index = {
            let state = self.lock_state();
            let wrap = state.repeat == RepeatMode::All;
            state.active_list().previous_index(wrap)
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
        self.progress.set_position(target);
        self.send(AudioCommand::Seek { ms: target });
        self.emit_state();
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
        self.play_tracks_mode(tracks, start, source, true).await
    }

    pub(super) async fn play_tracks_transient(
        &self,
        tracks: Vec<Track>,
        start: Option<usize>,
        source: Option<String>,
    ) -> Result<()> {
        self.play_tracks_mode(tracks, start, source, false).await
    }

    pub(super) async fn play_tracks_mode(
        &self,
        tracks: Vec<Track>,
        start: Option<usize>,
        source: Option<String>,
        replace_queue: bool,
    ) -> Result<()> {
        if tracks.is_empty() {
            return Err(RumpError::Invalid("no tracks to play".into()));
        }
        let start_index = start.unwrap_or(0).min(tracks.len() - 1);
        if replace_queue {
            self.replace_queue(tracks, start_index, source);
        } else {
            self.replace_transient(tracks, start_index, source);
        }
        self.emit_queue();
        self.load_and_play(start_index).await
    }
}
