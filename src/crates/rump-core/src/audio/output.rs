use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use crate::audio::alsa::AlsaOutput;
use crate::error::Result;

/// Blocking audio sink abstraction used by the audio worker.
pub trait AudioOutput {
    fn open(&mut self, sample_rate: u32) -> Result<()>;
    fn write(&mut self, samples: &[i16]) -> Result<()>;
    fn pause(&mut self, paused: bool) -> Result<()>;
    fn resume(&mut self) -> Result<()>;
    fn flush(&mut self) -> Result<()>;
    fn drain(&mut self) -> Result<()>;
    fn close(&mut self);
    /// Frames currently queued in the device that have not been played yet.
    fn queued_frames(&self) -> usize {
        0
    }
}

#[cfg(target_os = "linux")]
impl AudioOutput for AlsaOutput {
    fn open(&mut self, _sample_rate: u32) -> Result<()> {
        Ok(())
    }

    fn write(&mut self, samples: &[i16]) -> Result<()> {
        self.write_samples(samples)
    }

    fn pause(&mut self, paused: bool) -> Result<()> {
        self.pause_playback(paused);
        Ok(())
    }

    fn resume(&mut self) -> Result<()> {
        self.pause_playback(false);
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        self.flush_playback();
        Ok(())
    }

    fn drain(&mut self) -> Result<()> {
        self.drain_playback();
        Ok(())
    }

    fn close(&mut self) {
        self.close_pcm();
    }

    fn queued_frames(&self) -> usize {
        AlsaOutput::queued_frames(self)
    }
}

/// Fallback sink that consumes samples in real time without touching audio hardware.
pub struct NullOutput {
    sample_rate: u32,
    started: Option<Instant>,
    frames: u64,
}

impl NullOutput {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate.max(1),
            started: None,
            frames: 0,
        }
    }
}

impl AudioOutput for NullOutput {
    fn open(&mut self, sample_rate: u32) -> Result<()> {
        self.sample_rate = sample_rate.max(1);
        Ok(())
    }

    fn write(&mut self, samples: &[i16]) -> Result<()> {
        let frames = (samples.len() / 2) as u64;
        let started = *self.started.get_or_insert_with(Instant::now);
        self.frames += frames;
        let due = started + Duration::from_secs_f64(self.frames as f64 / self.sample_rate as f64);
        let now = Instant::now();
        if due > now {
            std::thread::sleep(due - now);
        }
        Ok(())
    }

    fn pause(&mut self, _paused: bool) -> Result<()> {
        Ok(())
    }

    fn resume(&mut self) -> Result<()> {
        self.started = None;
        self.frames = 0;
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        self.started = None;
        self.frames = 0;
        Ok(())
    }

    fn drain(&mut self) -> Result<()> {
        Ok(())
    }

    fn close(&mut self) {}
}
