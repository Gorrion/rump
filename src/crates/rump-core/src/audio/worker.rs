use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;

use crate::audio::decoder::FileDecoder;
use crate::audio::equalizer::Equalizer;
use crate::audio::output::{AudioOutput, NullOutput};
use crate::audio::viz::{Analyzer, VizTap};
use crate::audio::{AudioCommand, AudioConfig, AudioNotice, Progress, open_platform_output};

const IDLE_DECAY_INTERVAL: Duration = Duration::from_millis(33);

struct Active {
    playback_id: u64,
    decoder: FileDecoder,
    position_ms: u64,
    duration_ms: u64,
}

struct Worker {
    rx: Receiver<AudioCommand>,
    notices: UnboundedSender<AudioNotice>,
    progress: Arc<Progress>,
    tap: Arc<VizTap>,
    analyzer: Analyzer,
    config: AudioConfig,
    output: Option<Box<dyn AudioOutput>>,
    output_rate: u32,
    backend: String,
    active: Option<Active>,
    paused: bool,
    volume: f32,
    equalizer: Equalizer,
    f32_buf: Vec<f32>,
    i16_buf: Vec<i16>,
    /// Interleaved samples waiting for their queued-for-playback delay to elapse
    /// before being handed to the visualizer analyzer.
    viz_delay: VecDeque<f32>,
    viz_buf: Vec<f32>,
}

pub fn run(
    rx: Receiver<AudioCommand>,
    notices: UnboundedSender<AudioNotice>,
    progress: Arc<Progress>,
    tap: Arc<VizTap>,
    config: AudioConfig,
) {
    let mut worker = Worker {
        rx,
        notices,
        progress,
        tap,
        analyzer: Analyzer::new(),
        config,
        output: None,
        output_rate: 0,
        backend: "none".into(),
        active: None,
        paused: false,
        volume: 0.7,
        equalizer: Equalizer::default(),
        f32_buf: Vec::new(),
        i16_buf: Vec::new(),
        viz_delay: VecDeque::new(),
        viz_buf: Vec::new(),
    };
    worker.run_loop();
    worker.close_output();
}

impl Worker {
    fn run_loop(&mut self) {
        loop {
            let mut shutdown = false;
            loop {
                match self.rx.try_recv() {
                    Ok(command) => {
                        if self.handle_command(command) {
                            shutdown = true;
                            break;
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        shutdown = true;
                        break;
                    }
                }
            }
            if shutdown {
                break;
            }

            if self.active.is_some() && !self.paused {
                self.step_playback();
            } else {
                match self.rx.recv_timeout(IDLE_DECAY_INTERVAL) {
                    Ok(command) => {
                        if self.handle_command(command) {
                            break;
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        self.analyzer.decay(&self.tap);
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        }
    }

    /// Returns `true` when the worker should shut down.
    fn handle_command(&mut self, command: AudioCommand) -> bool {
        match command {
            AudioCommand::Load {
                playback_id,
                track: _,
                path,
                start_ms,
                autoplay,
            } => {
                self.load(playback_id, &path, start_ms, autoplay);
            }
            AudioCommand::Play => {
                if self.active.is_some() && self.paused {
                    self.paused = false;
                    if let Some(output) = self.output.as_mut() {
                        if let Err(err) = output.resume() {
                            tracing::warn!(error = %err, "failed to resume audio output");
                        }
                    }
                }
            }
            AudioCommand::Pause => {
                if self.active.is_some() && !self.paused {
                    self.paused = true;
                    if let Some(output) = self.output.as_mut() {
                        if let Err(err) = output.pause(true) {
                            tracing::warn!(error = %err, "failed to pause audio output");
                        }
                    }
                }
            }
            AudioCommand::Seek { ms } => {
                self.seek(ms);
            }
            AudioCommand::SetVolume { volume } => {
                self.volume = volume.clamp(0.0, 1.0);
            }
            AudioCommand::SetEqualizer { equalizer } => {
                self.equalizer.set_settings(equalizer);
            }
            AudioCommand::Stop => {
                self.active = None;
                self.paused = false;
                self.progress.reset();
                self.analyzer.reset();
                self.tap.reset();
                self.viz_delay.clear();
                self.equalizer.reset();
                if let Some(output) = self.output.as_mut() {
                    if let Err(err) = output.flush() {
                        tracing::warn!(error = %err, "failed to flush audio output");
                    }
                }
            }
            AudioCommand::Shutdown => {
                self.active = None;
                self.paused = false;
                return true;
            }
        }
        false
    }

    fn load(&mut self, playback_id: u64, path: &std::path::Path, start_ms: u64, autoplay: bool) {
        self.active = None;
        self.paused = false;
        self.analyzer.reset();
        self.tap.reset();
        self.viz_delay.clear();
        self.progress.reset();
        self.equalizer.reset();

        let decoder = match FileDecoder::open(path, start_ms) {
            Ok(decoder) => decoder,
            Err(err) => {
                let _ = self.notices.send(AudioNotice::Error {
                    playback_id,
                    message: err.to_string(),
                });
                return;
            }
        };

        let rate = decoder.sample_rate().max(1);
        if let Err(err) = self.ensure_output(rate) {
            let _ = self.notices.send(AudioNotice::Error {
                playback_id,
                message: err.to_string(),
            });
            return;
        }

        let duration_ms = decoder.duration_ms();
        self.progress.set_position(start_ms);
        self.progress.set_duration(duration_ms);
        if let Some(output) = self.output.as_mut() {
            let _ = output.flush();
        }

        self.active = Some(Active {
            playback_id,
            decoder,
            position_ms: start_ms,
            duration_ms,
        });
        self.paused = !autoplay;
        let _ = self.notices.send(AudioNotice::Started {
            playback_id,
            backend: self.backend.clone(),
            duration_ms,
        });
    }

    fn seek(&mut self, ms: u64) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        match active.decoder.seek(ms) {
            Ok(()) => {
                active.position_ms = ms;
                if active.duration_ms > 0 {
                    active.position_ms = active.position_ms.min(active.duration_ms);
                }
                self.progress.set_position(active.position_ms);
                self.f32_buf.clear();
                self.viz_delay.clear();
                self.equalizer.reset();
                if let Some(output) = self.output.as_mut() {
                    if let Err(err) = output.flush() {
                        tracing::warn!(error = %err, "failed to flush audio output on seek");
                    }
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, position_ms = ms, "seek failed");
            }
        }
    }

    fn ensure_output(&mut self, rate: u32) -> crate::error::Result<()> {
        if self.output.is_some() && self.output_rate == rate {
            return Ok(());
        }
        self.close_output();

        let force_null = self.config.force_null
            || self
                .config
                .device
                .as_deref()
                .is_some_and(|d| d.eq_ignore_ascii_case("null"));
        if !force_null {
            let device = self
                .config
                .device
                .clone()
                .unwrap_or_else(|| "default".into());
            match open_platform_output(&device, rate) {
                Ok((output, backend)) => {
                    self.output = Some(output);
                    self.output_rate = rate;
                    self.backend = backend.into();
                    return Ok(());
                }
                Err(err) => {
                    tracing::warn!(error = %err, device = %device, "audio output unavailable; using silent null output");
                }
            }
        }
        self.output = Some(Box::new(NullOutput::new(rate)));
        self.output_rate = rate;
        self.backend = "null".into();
        Ok(())
    }

    fn close_output(&mut self) {
        if let Some(mut output) = self.output.take() {
            output.close();
        }
        self.output_rate = 0;
    }

    fn step_playback(&mut self) {
        let (playback_id, rate, channels, decoded) = {
            let Some(active) = self.active.as_mut() else {
                return;
            };
            let decoded = active.decoder.next_samples(&mut self.f32_buf);
            (
                active.playback_id,
                active.decoder.sample_rate().max(1),
                active.decoder.channels().max(1),
                decoded,
            )
        };

        match decoded {
            Ok(true) => {
                let frames = self.f32_buf.len() / channels;
                self.equalizer
                    .process_interleaved(&mut self.f32_buf, channels, rate);
                self.feed_analyzer(channels, rate);
                let write_result = self.write_stereo(channels, rate);
                if let Some(active) = self.active.as_mut() {
                    let delta_ms = frames as u64 * 1000 / rate as u64;
                    let mut next = active.position_ms.saturating_add(delta_ms);
                    if active.duration_ms > 0 {
                        next = next.min(active.duration_ms);
                    }
                    active.position_ms = next;
                    self.progress.set_position(next);
                }
                if let Err(err) = write_result {
                    tracing::warn!(error = %err, playback_id, "audio output write failed");
                    self.active = None;
                    self.paused = false;
                    self.progress.set_position(0);
                    let _ = self.notices.send(AudioNotice::Error {
                        playback_id,
                        message: err.to_string(),
                    });
                }
            }
            Ok(false) => {
                self.active = None;
                self.paused = false;
                let duration = self.progress.duration_ms();
                self.progress.set_position(duration);
                self.analyzer.reset();
                self.tap.reset();
                let _ = self.notices.send(AudioNotice::Ended { playback_id });
            }
            Err(err) => {
                tracing::warn!(error = %err, playback_id, "audio decode failed");
                self.active = None;
                self.paused = false;
                self.progress.set_position(0);
                let _ = self.notices.send(AudioNotice::Error {
                    playback_id,
                    message: err.to_string(),
                });
            }
        }
    }

    /// Hand the analyzer the decoded samples that are becoming audible right now.
    /// Decoded audio sits in the output device queue for a while, so analysis is
    /// delayed by the number of frames still queued there.
    fn feed_analyzer(&mut self, channels: usize, rate: u32) {
        let channels = channels.max(1);
        let queued = self
            .output
            .as_ref()
            .map_or(0, |output| output.queued_frames());
        let delay_len = queued.saturating_mul(channels);
        match delay_len.cmp(&self.viz_delay.len()) {
            std::cmp::Ordering::Less => {
                let excess = self.viz_delay.len() - delay_len;
                self.viz_delay.drain(..excess);
            }
            std::cmp::Ordering::Greater => {
                let pad = delay_len - self.viz_delay.len();
                self.viz_delay.reserve(pad);
                for _ in 0..pad {
                    self.viz_delay.push_front(0.0);
                }
            }
            std::cmp::Ordering::Equal => {}
        }
        if self.viz_delay.is_empty() {
            self.analyzer
                .push_interleaved(&self.f32_buf, channels, rate, &self.tap);
            return;
        }
        let mut viz_buf = std::mem::take(&mut self.viz_buf);
        viz_buf.clear();
        viz_buf.reserve(self.f32_buf.len());
        for &sample in &self.f32_buf {
            self.viz_delay.push_back(sample);
            if let Some(delayed) = self.viz_delay.pop_front() {
                viz_buf.push(delayed);
            }
        }
        self.analyzer
            .push_interleaved(&viz_buf, channels, rate, &self.tap);
        self.viz_buf = viz_buf;
    }

    fn write_stereo(&mut self, channels: usize, rate: u32) -> crate::error::Result<()> {
        let frames = self.f32_buf.len() / channels;
        let scale = 32767.0_f32 * self.volume;
        self.i16_buf.clear();
        self.i16_buf.reserve(frames * 2);
        for frame in 0..frames {
            let base = frame * channels;
            let (left, right) = if channels == 1 {
                let value = self.f32_buf[base];
                (value, value)
            } else {
                (self.f32_buf[base], self.f32_buf[base + 1])
            };
            self.i16_buf
                .push((left.clamp(-1.0, 1.0) * scale).round() as i16);
            self.i16_buf
                .push((right.clamp(-1.0, 1.0) * scale).round() as i16);
        }
        if self.output.is_none() || self.output_rate != rate {
            self.ensure_output(rate)?;
        }
        if let Some(output) = self.output.as_mut() {
            output.write(&self.i16_buf)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::model::VIZ_WAVEFORM_POINTS;

    struct QueuedOutput {
        queued: Cell<usize>,
    }

    impl AudioOutput for QueuedOutput {
        fn open(&mut self, _sample_rate: u32) -> crate::error::Result<()> {
            Ok(())
        }
        fn write(&mut self, _samples: &[i16]) -> crate::error::Result<()> {
            Ok(())
        }
        fn pause(&mut self, _paused: bool) -> crate::error::Result<()> {
            Ok(())
        }
        fn resume(&mut self) -> crate::error::Result<()> {
            Ok(())
        }
        fn flush(&mut self) -> crate::error::Result<()> {
            Ok(())
        }
        fn drain(&mut self) -> crate::error::Result<()> {
            Ok(())
        }
        fn close(&mut self) {}
        fn queued_frames(&self) -> usize {
            self.queued.get()
        }
    }

    fn test_worker(tap: Arc<VizTap>, queued: usize) -> Worker {
        let (_tx, rx) = std::sync::mpsc::channel();
        let (notices, _notices_rx) = tokio::sync::mpsc::unbounded_channel();
        Worker {
            rx,
            notices,
            progress: Arc::new(Progress::new()),
            tap,
            analyzer: Analyzer::new(),
            config: AudioConfig::default(),
            output: Some(Box::new(QueuedOutput {
                queued: Cell::new(queued),
            })),
            output_rate: 48_000,
            backend: "test".into(),
            active: None,
            paused: false,
            volume: 1.0,
            equalizer: Equalizer::default(),
            f32_buf: Vec::new(),
            i16_buf: Vec::new(),
            viz_delay: VecDeque::new(),
            viz_buf: Vec::new(),
        }
    }

    #[test]
    fn analyzer_feed_matches_queued_output_delay() {
        let tap = Arc::new(VizTap::new());
        let mut worker = test_worker(Arc::clone(&tap), 512);

        worker.f32_buf = vec![1.0; 1024];
        worker.feed_analyzer(1, 48_000);
        let frame = tap.snapshot();
        let half = VIZ_WAVEFORM_POINTS / 2;
        assert!(frame.waveform[..half].iter().all(|&v| v.abs() < 0.01));
        assert!(frame.waveform[half..].iter().all(|&v| v > 0.99));

        worker.f32_buf = vec![0.0; 1024];
        worker.feed_analyzer(1, 48_000);
        let frame = tap.snapshot();
        assert!(frame.waveform[..half].iter().all(|&v| v > 0.99));
        assert!(frame.waveform[half..].iter().all(|&v| v.abs() < 0.01));
    }
}
