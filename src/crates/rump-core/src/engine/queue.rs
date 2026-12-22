use super::*;

impl Inner {
    /// Replaces the queue without starting playback.
    pub(super) fn load_tracks(&self, tracks: Vec<Track>, source: &str) -> Result<()> {
        if tracks.is_empty() {
            return Err(RumpError::Invalid("no tracks to load".into()));
        }
        self.replace_queue(tracks, 0, Some(source.to_string()));
        let stopped = {
            let mut state = self.lock_state();
            state.error = None;
            if state.status == PlaybackStatus::Stopped {
                state.current = None;
                true
            } else {
                false
            }
        };
        if stopped {
            self.progress.reset();
            self.tap.reset();
        }
        self.emit_queue();
        self.emit_state();
        Ok(())
    }

    pub(super) fn replace_queue(&self, tracks: Vec<Track>, start_index: usize, source: Option<String>) {
        let mut state = self.lock_state();
        state.radio_generation = state.radio_generation.wrapping_add(1);
        state.transient = None;
        state.queue.set(tracks, Some(start_index));
        state.source = source;
    }

    pub(super) fn replace_transient(&self, tracks: Vec<Track>, start_index: usize, source: Option<String>) {
        let mut state = self.lock_state();
        state.radio_generation = state.radio_generation.wrapping_add(1);
        let mut list = Queue::new();
        list.set(tracks, Some(start_index));
        state.transient = Some(list);
        state.source = source;
        state.queue.set_current(None);
    }

    pub(super) fn append_tracks(&self, tracks: Vec<Track>) -> Result<usize> {
        if tracks.is_empty() {
            return Ok(0);
        }
        let added = self.lock_state().queue.append(tracks);
        self.emit_queue();
        self.emit_state();
        Ok(added)
    }

    pub(super) async fn queue_remove(&self, index: usize) -> Result<()> {
        let was_current = {
            let mut state = self.lock_state();
            let was_current = state.queue.current_index() == Some(index);
            state.queue.remove(index)?;
            was_current
        };
        if was_current {
            self.stop().await;
        }
        self.emit_queue();
        self.emit_state();
        Ok(())
    }
}
