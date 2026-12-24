use super::*;

impl Inner {
    pub(super) fn lock_state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    pub(super) fn next_playback_id(&self) -> u64 {
        self.load_seq.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub(super) fn send(&self, command: AudioCommand) {
        let tx = lock(&self.audio_tx);
        if tx.send(command).is_err() {
            tracing::warn!("audio worker channel is closed");
        }
    }

    pub(super) fn snapshot(&self) -> PlayerSnapshot {
        let state = self.lock_state();
        let has_track = state.current.is_some();
        let position = if has_track {
            self.progress.position_ms()
        } else {
            0
        };
        let progress_duration = self.progress.duration_ms();
        let duration_ms = state
            .current
            .as_ref()
            .map(|track| track.duration_ms.max(progress_duration))
            .unwrap_or(0);
        let position_ms = if duration_ms > 0 {
            position.min(duration_ms)
        } else {
            position
        };
        let port = self.http_port.load(Ordering::Relaxed);
        let (equalizer, remember_last_played, mcp_enabled) = {
            let settings = lock(&self.settings);
            (
                settings.equalizer.clone().clamped(),
                settings.remember_last_played,
                settings.mcp.enabled,
            )
        };
        PlayerSnapshot {
            status: state.status,
            track: state.current.clone(),
            position_ms,
            duration_ms,
            volume: state.volume,
            queue_index: state.queue.current_index(),
            queue_len: state.queue.len(),
            repeat: state.repeat,
            shuffle: state.shuffle,
            source: state.source.clone(),
            queue_title: state.queue_title.clone(),
            error: state.error.clone(),
            audio_backend: state.audio_backend.clone(),
            yandex_configured: self.yandex.is_configured(),
            yandex_login_pending: lock(&self.login).cancel.is_some(),
            disliked_track_ids: lock(&self.disliked).yandex_ids(),
            http_port: (port > 0).then_some(port),
            equalizer,
            remember_last_played,
            mcp_enabled,
        }
    }

    pub(super) fn queue_snapshot(&self) -> QueueSnapshot {
        self.lock_state().queue.snapshot()
    }

    pub(super) fn emit_state(&self) {
        if self.events.receiver_count() == 0 {
            return;
        }
        let snapshot = self.snapshot();
        let _ = self.events.send(Event::State(Box::new(snapshot)));
    }

    pub(super) fn emit_queue(&self) {
        if self.events.receiver_count() == 0 {
            return;
        }
        let snapshot = self.queue_snapshot();
        let _ = self.events.send(Event::Queue(Box::new(snapshot)));
    }

    pub(super) fn emit_history(&self) {
        if self.events.receiver_count() == 0 {
            return;
        }
        let entries = lock(&self.history).entries().to_vec();
        let _ = self.events.send(Event::History(entries));
    }

    pub(super) fn emit_message(&self, level: MessageLevel, text: impl Into<String>) {
        let _ = self.events.send(Event::Message(Message {
            level,
            text: text.into(),
        }));
    }

    pub(super) fn record_history(&self, track: &Track) -> bool {
        let mut history = lock(&self.history);
        let changed = history.record(track);
        if changed {
            if let Err(err) = history.save(&self.paths.history_path()) {
                tracing::warn!(error = %err, "failed to save history");
            }
        }
        changed
    }

    pub(super) fn remember_dislike(&self, track: &Track) -> bool {
        if yandex_id_of(track).is_none() {
            return false;
        }
        let mut disliked = lock(&self.disliked);
        if !disliked.insert_track(track) {
            return false;
        }
        if let Err(err) = disliked.save(&self.paths.disliked_tracks_path()) {
            tracing::warn!(error = %err, "failed to save disliked tracks");
        }
        true
    }

    pub(super) fn without_disliked(&self, tracks: Vec<Track>) -> Vec<Track> {
        let disliked = lock(&self.disliked);
        if disliked.is_empty() {
            return tracks;
        }
        tracks
            .into_iter()
            .filter(|track| {
                yandex_id_of(track).is_none_or(|track_id| !disliked.contains(&track_id))
            })
            .collect()
    }

    pub(super) fn clear_history(&self) {
        let mut history = lock(&self.history);
        let changed = history.clear();
        if changed {
            if let Err(err) = history.save(&self.paths.history_path()) {
                tracing::warn!(error = %err, "failed to save history");
            }
        }
        drop(history);
        if changed {
            self.emit_history();
        }
    }
}
