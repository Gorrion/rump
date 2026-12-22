use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::{Result, RumpError};
use crate::model::{QueueSnapshot, Track};

/// Playback order for shuffle mode: a random permutation of queue indices
/// with a cursor tracking the current position.
#[derive(Debug, Clone)]
pub struct ShuffleCursor {
    order: Vec<usize>,
    position: Option<usize>,
    rng: u64,
}

impl Default for ShuffleCursor {
    fn default() -> Self {
        Self::new()
    }
}

impl ShuffleCursor {
    pub fn new() -> Self {
        Self {
            order: Vec::new(),
            position: None,
            rng: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0x9e37_79b9_7f4a_7c15),
        }
    }

    pub fn clear(&mut self) {
        self.order.clear();
        self.position = None;
    }

    /// Rebuilds a fresh random order over `0..len`, anchoring `current` first.
    pub fn reset(&mut self, len: usize, current: Option<usize>) {
        self.order.clear();
        self.position = None;
        if len == 0 {
            return;
        }
        let current = current.filter(|&index| index < len);
        let mut rest: Vec<usize> = (0..len).filter(|&index| Some(index) != current).collect();
        self.shuffle(&mut rest);
        match current {
            Some(index) => {
                self.order.push(index);
                self.order.extend(rest);
                self.position = Some(0);
            }
            None => self.order = rest,
        }
    }

    /// Moves the cursor to `current`, rebuilding the order if it is stale.
    pub fn sync_current(&mut self, len: usize, current: usize) {
        if self.is_permutation(len)
            && let Some(position) = self.order.iter().position(|&index| index == current)
        {
            self.position = Some(position);
            return;
        }
        self.reset(len, Some(current));
    }

    /// Adjusts the order after the queue entry at `index` was removed.
    pub fn on_remove(&mut self, old_len: usize, index: usize) {
        if !self.is_permutation(old_len) {
            self.clear();
            return;
        }
        let Some(removed) = self.order.iter().position(|&entry| entry == index) else {
            return;
        };
        self.order.remove(removed);
        for entry in &mut self.order {
            if *entry > index {
                *entry -= 1;
            }
        }
        self.position = match self.position {
            Some(position) if position == removed => None,
            Some(position) if position > removed => Some(position - 1),
            other => other,
        };
    }

    /// Adds newly appended queue indices to the pending (unplayed) part.
    pub fn on_append(&mut self, old_len: usize, new_len: usize) {
        if !self.is_permutation(old_len) {
            self.clear();
            return;
        }
        if new_len <= old_len {
            return;
        }
        let start = match self.position {
            Some(position) => position + 1,
            None => 0,
        };
        let mut pending: Vec<usize> = self.order[start..].to_vec();
        pending.extend(old_len..new_len);
        self.shuffle(&mut pending);
        self.order.truncate(start);
        self.order.extend(pending);
    }

    pub fn next_index(&mut self, len: usize, current: Option<usize>, wrap: bool) -> Option<usize> {
        if len == 0 {
            return None;
        }
        self.ensure_current(len, current);
        if self.order.is_empty() {
            return None;
        }
        match self.position {
            Some(position) if position + 1 < self.order.len() => {
                let next = position + 1;
                self.position = Some(next);
                Some(self.order[next])
            }
            Some(position) if wrap => {
                let last = self.order[position];
                self.reshuffle_cycle(len, Some(last));
                self.position = Some(0);
                Some(self.order[0])
            }
            Some(_) => None,
            None => {
                self.position = Some(0);
                Some(self.order[0])
            }
        }
    }

    pub fn previous_index(
        &mut self,
        len: usize,
        current: Option<usize>,
        wrap: bool,
    ) -> Option<usize> {
        if len == 0 {
            return None;
        }
        self.ensure_current(len, current);
        if self.order.is_empty() {
            return None;
        }
        match self.position {
            Some(position) if position > 0 => {
                let previous = position - 1;
                self.position = Some(previous);
                Some(self.order[previous])
            }
            Some(_) if wrap => {
                let last = self.order.len() - 1;
                self.position = Some(last);
                Some(self.order[last])
            }
            Some(_) => None,
            None => {
                self.position = Some(0);
                Some(self.order[0])
            }
        }
    }

    fn ensure_current(&mut self, len: usize, current: Option<usize>) {
        if !self.is_permutation(len) {
            self.reset(len, current);
        } else if let Some(current) = current {
            if self.position.and_then(|position| self.order.get(position)) != Some(&current) {
                self.sync_current(len, current);
            }
        } else if self.position.is_some() {
            self.position = None;
        }
    }

    fn reshuffle_cycle(&mut self, len: usize, avoid: Option<usize>) {
        let mut order: Vec<usize> = (0..len).collect();
        self.shuffle(&mut order);
        if let Some(avoid) = avoid
            && len > 1
            && order[0] == avoid
        {
            order.swap(0, 1);
        }
        self.order = order;
        self.position = None;
    }

    fn is_permutation(&self, len: usize) -> bool {
        if self.order.len() != len {
            return false;
        }
        let mut seen = vec![false; len];
        for &index in &self.order {
            if index >= len || seen[index] {
                return false;
            }
            seen[index] = true;
        }
        true
    }

    fn shuffle<T>(&mut self, items: &mut [T]) {
        for index in (1..items.len()).rev() {
            let swap = (self.next_u64() % (index as u64 + 1)) as usize;
            items.swap(index, swap);
        }
    }

    fn next_u64(&mut self) -> u64 {
        self.rng = self.rng.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.rng;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }
}

/// Ordered playback queue with a cursor.
#[derive(Debug, Default, Clone)]
pub struct Queue {
    tracks: Vec<Track>,
    current: Option<usize>,
}

impl Queue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, tracks: Vec<Track>, current: Option<usize>) {
        self.tracks = tracks;
        self.current = match current {
            Some(index) if index < self.tracks.len() => Some(index),
            Some(_) if !self.tracks.is_empty() => Some(0),
            _ => None,
        };
    }

    pub fn append(&mut self, tracks: impl IntoIterator<Item = Track>) -> usize {
        let before = self.tracks.len();
        self.tracks.extend(tracks);
        self.tracks.len() - before
    }

    pub fn clear(&mut self) {
        self.tracks.clear();
        self.current = None;
    }

    pub fn len(&self) -> usize {
        self.tracks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }

    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    pub fn track(&self, index: usize) -> Option<&Track> {
        self.tracks.get(index)
    }

    pub fn current_index(&self) -> Option<usize> {
        self.current
    }

    pub fn current_track(&self) -> Option<&Track> {
        self.current.and_then(|index| self.tracks.get(index))
    }

    pub fn set_current(&mut self, index: Option<usize>) {
        self.current = index.filter(|&index| index < self.tracks.len());
    }

    pub fn next_index(&self, wrap: bool) -> Option<usize> {
        if self.tracks.is_empty() {
            return None;
        }
        match self.current {
            Some(index) if index + 1 < self.tracks.len() => Some(index + 1),
            Some(_) if wrap => Some(0),
            Some(_) => None,
            None => Some(0),
        }
    }

    pub fn previous_index(&self, wrap: bool) -> Option<usize> {
        if self.tracks.is_empty() {
            return None;
        }
        match self.current {
            Some(index) if index > 0 => Some(index - 1),
            Some(_) if wrap => Some(self.tracks.len() - 1),
            Some(_) => None,
            None => Some(0),
        }
    }

    pub fn remove(&mut self, index: usize) -> Result<Track> {
        if index >= self.tracks.len() {
            return Err(RumpError::Invalid(format!(
                "queue index {index} out of range (len {})",
                self.tracks.len()
            )));
        }
        let removed = self.tracks.remove(index);
        self.current = match self.current {
            Some(current) if current == index => None,
            Some(current) if current > index => Some(current - 1),
            other => other,
        };
        Ok(removed)
    }

    pub fn snapshot(&self) -> QueueSnapshot {
        QueueSnapshot {
            tracks: self.tracks.clone(),
            current_index: self.current,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{TrackData, TrackSource};
    use std::path::PathBuf;

    fn track(n: usize) -> Track {
        Track::from(TrackData {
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

    fn queue_of(n: usize) -> Queue {
        let mut queue = Queue::new();
        queue.set((0..n).map(track).collect(), Some(0));
        queue
    }

    #[test]
    fn navigates_with_and_without_wrap() {
        let mut queue = queue_of(3);
        assert_eq!(queue.current_index(), Some(0));
        assert_eq!(queue.next_index(false), Some(1));
        queue.set_current(Some(2));
        assert_eq!(queue.next_index(false), None);
        assert_eq!(queue.next_index(true), Some(0));
        assert_eq!(queue.previous_index(false), Some(1));
        queue.set_current(Some(0));
        assert_eq!(queue.previous_index(false), None);
        assert_eq!(queue.previous_index(true), Some(2));
    }

    #[test]
    fn empty_queue_has_no_next() {
        let queue = Queue::new();
        assert_eq!(queue.next_index(true), None);
        assert_eq!(queue.previous_index(true), None);
    }

    #[test]
    fn remove_adjusts_current() {
        let mut queue = queue_of(3);
        queue.set_current(Some(2));
        queue.remove(0).expect("remove before current");
        assert_eq!(queue.current_index(), Some(1));
        assert_eq!(queue.current_track().map(|t| t.id.as_str()), Some("t2"));
        queue.remove(1).expect("remove current");
        assert_eq!(queue.current_index(), None);
        assert!(queue.remove(5).is_err());
    }

    #[test]
    fn set_clamps_start_index() {
        let mut queue = Queue::new();
        queue.set(vec![track(1), track(2)], Some(99));
        assert_eq!(queue.current_index(), Some(0));
        queue.set(vec![], Some(0));
        assert_eq!(queue.current_index(), None);
    }

    fn shuffled_cursor(len: usize, current: Option<usize>, seed: u64) -> ShuffleCursor {
        let mut cursor = ShuffleCursor::new();
        cursor.rng = seed;
        cursor.reset(len, current);
        cursor
    }

    #[test]
    fn shuffle_visits_every_track_once_before_stopping() {
        let mut cursor = shuffled_cursor(6, Some(2), 0x1234_5678);
        let mut seen = vec![2usize];
        let mut current = Some(2);
        loop {
            match cursor.next_index(6, current, false) {
                Some(next) => {
                    assert!(!seen.contains(&next), "duplicate track {next}");
                    seen.push(next);
                    current = Some(next);
                }
                None => break,
            }
        }
        let mut sorted = seen.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..6).collect::<Vec<_>>());
        // With wrap enabled a new cycle starts instead of stopping.
        assert!(cursor.next_index(6, current, true).is_some());
    }

    #[test]
    fn shuffle_previous_walks_the_played_order() {
        let mut cursor = shuffled_cursor(5, Some(0), 0xfeed_beef);
        let first = cursor.next_index(5, Some(0), false).expect("next");
        let second = cursor.next_index(5, Some(first), false).expect("next 2");
        assert_eq!(cursor.previous_index(5, Some(second), false), Some(first));
        assert_eq!(cursor.previous_index(5, Some(first), false), Some(0));
        assert_eq!(cursor.previous_index(5, Some(0), false), None);
    }

    #[test]
    fn shuffle_tracks_queue_removals_and_appends() {
        let mut cursor = shuffled_cursor(4, Some(1), 0x0bad_cafe);
        cursor.next_index(4, Some(1), false).expect("next");
        cursor.on_remove(4, 0);
        // Every remaining index still appears exactly once in the adjusted order.
        let mut seen = Vec::new();
        let mut current = None;
        while let Some(index) = cursor.next_index(3, current, false) {
            assert!(!seen.contains(&index));
            seen.push(index);
            current = Some(index);
        }
        seen.sort_unstable();
        assert_eq!(seen, (0..3).collect::<Vec<_>>());

        cursor.reset(3, Some(1));
        cursor.on_append(3, 7);
        let mut order = vec![1usize];
        let mut current = Some(1);
        while let Some(index) = cursor.next_index(7, current, false) {
            assert!(!order.contains(&index));
            order.push(index);
            current = Some(index);
        }
        order.sort_unstable();
        assert_eq!(order, (0..7).collect::<Vec<_>>());
    }
}
