use super::*;

impl Inner {
    /// Replaces the queue without starting playback.
    pub(super) fn load_tracks(&self, tracks: Vec<Track>, source: &str) -> Result<()> {
        self.load_tracks_with_title(tracks, source, None)
    }

    pub(super) fn load_tracks_with_title(
        &self,
        tracks: Vec<Track>,
        source: &str,
        title: Option<String>,
    ) -> Result<()> {
        self.load_tracks_with_origin(tracks, source, None, title)
    }

    pub(super) fn load_playlist_tracks(
        &self,
        tracks: Vec<Track>,
        uid: &str,
        kind: &str,
    ) -> Result<()> {
        self.load_tracks_with_origin(
            tracks,
            "playlist",
            Some(PlaylistOrigin::new(uid, kind)),
            None,
        )
    }

    fn load_tracks_with_origin(
        &self,
        tracks: Vec<Track>,
        source: &str,
        playlist: Option<PlaylistOrigin>,
        title: Option<String>,
    ) -> Result<()> {
        if tracks.is_empty() {
            return Err(RumpError::Invalid("no tracks to load".into()));
        }
        let restore = match (self.take_pending_playback(), playlist.as_ref()) {
            (Some(saved), Some(origin)) => saved.restore_for_tracks(&tracks, origin),
            _ => None,
        };
        let mut stop_audio = false;
        let mut restore_position = None;
        let reset_transport = {
            let mut state = self.lock_state();
            state.error = None;
            if let Some((index, track, position)) = restore
                && state.transient.is_none()
                && state.status == PlaybackStatus::Stopped
            {
                state.radio_generation = state.radio_generation.wrapping_add(1);
                state.queue.set(tracks, Some(index));
                state.source = Some(source.to_string());
                state.queue_title = title;
                state.queue_playlist = playlist;
                state.reset_shuffle_for_active();
                state.current = Some(track);
                state.status = PlaybackStatus::Paused;
                state.resume_ms = Some(position);
                restore_position = Some(position);
                true
            } else if state.transient.is_some() && state.status != PlaybackStatus::Stopped {
                // Reload the queue without interrupting Search/History playback:
                // navigation must stay inside the transient list.
                state.radio_generation = state.radio_generation.wrapping_add(1);
                state.queue.set(tracks, None);
                state.queue_title = title;
                state.queue_playlist = playlist;
                false
            } else {
                let playing = state.status != PlaybackStatus::Stopped;
                let current_index = if playing {
                    state
                        .current
                        .as_ref()
                        .and_then(|current| tracks.iter().position(|track| track.id == current.id))
                } else {
                    None
                };
                let initial_index = current_index.or_else(|| State::playable_index_in(&tracks, 0));
                let stop_current = playing && current_index.is_none();
                state.radio_generation = state.radio_generation.wrapping_add(1);
                state.transient = None;
                state.queue.set(tracks, initial_index);
                state.source = Some(source.to_string());
                state.queue_title = title;
                state.queue_playlist = playlist;
                state.reset_shuffle_for_active();
                if stop_current {
                    // The playing track is no longer part of the reloaded list.
                    state.playback_id = self.next_playback_id();
                    state.status = PlaybackStatus::Stopped;
                    state.current = None;
                    stop_audio = true;
                    true
                } else if !playing {
                    state.current = None;
                    true
                } else {
                    false
                }
            }
        };
        if stop_audio {
            self.send(AudioCommand::Stop);
        }
        if let Some(position) = restore_position {
            self.progress.reset();
            self.progress.set_position(position);
            self.tap.reset();
        } else if reset_transport {
            self.progress.reset();
            self.tap.reset();
        }
        self.emit_queue();
        self.emit_state();
        self.sync_saved_queue();
        Ok(())
    }

    pub(super) fn replace_queue(
        &self,
        tracks: Vec<Track>,
        start_index: usize,
        source: Option<String>,
        title: Option<String>,
        playlist: Option<PlaylistOrigin>,
    ) {
        self.clear_pending_playback();
        {
            let mut state = self.lock_state();
            state.radio_generation = state.radio_generation.wrapping_add(1);
            state.transient = None;
            state.queue.set(tracks, Some(start_index));
            state.source = source;
            state.queue_title = title;
            state.queue_playlist = playlist;
            state.reset_shuffle_for_active();
        }
        self.sync_saved_queue();
    }

    pub(super) fn replace_transient(
        &self,
        tracks: Vec<Track>,
        start_index: usize,
        source: Option<String>,
    ) {
        self.clear_pending_playback();
        let mut state = self.lock_state();
        state.radio_generation = state.radio_generation.wrapping_add(1);
        let mut list = Queue::new();
        list.set(tracks, Some(start_index));
        state.transient = Some(list);
        state.source = source;
        state.queue.set_current(None);
        state.reset_shuffle_for_active();
    }

    pub(super) fn append_tracks(&self, tracks: Vec<Track>) -> Result<usize> {
        if tracks.is_empty() {
            return Ok(0);
        }
        let added = {
            let mut state = self.lock_state();
            let old_len = state.queue.len();
            let added = state.queue.append(tracks);
            let new_len = state.queue.len();
            if state.transient.is_none() && state.shuffle {
                state.shuffle_cursor.on_append(old_len, new_len);
            }
            added
        };
        self.emit_queue();
        self.emit_state();
        self.save_external_queue();
        Ok(added)
    }

    pub(super) async fn queue_remove(&self, index: usize) -> Result<()> {
        let (removed, was_current, playlist) = {
            let mut state = self.lock_state();
            let was_current = state.queue.current_index() == Some(index);
            let old_len = state.queue.len();
            let removed = state.queue.remove(index)?;
            if state.transient.is_none() && state.shuffle {
                state.shuffle_cursor.on_remove(old_len, index);
            }
            let playlist = state.queue_playlist.clone();
            (removed, was_current, playlist)
        };
        if was_current {
            self.stop().await;
        }
        self.emit_queue();
        self.emit_state();
        self.save_external_queue();
        if let Some(playlist) = playlist
            && yandex_id_of(&removed).is_some()
        {
            let saved = self
                .yandex
                .remove_track_from_playlist(&playlist.uid, &playlist.kind, &removed)
                .await
                .map_err(|err| {
                    RumpError::Provider(format!(
                        "removed from queue, but failed to update playlist: {err}"
                    ))
                })?;
            if saved {
                self.emit_message(MessageLevel::Info, "Removed from playlist");
            }
        }
        Ok(())
    }
}
