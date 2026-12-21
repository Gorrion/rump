use crate::error::{Result, RumpError};
use crate::model::{QueueSnapshot, Track};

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
}
