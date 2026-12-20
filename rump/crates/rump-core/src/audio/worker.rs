use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;

use crate::audio::alsa::AlsaOutput;
use crate::audio::decoder::FileDecoder;
use crate::audio::equalizer::Equalizer;
use crate::audio::output::{AudioOutput, NullOutput};
use crate::audio::viz::{Analyzer, VizTap};
use crate::audio::{AudioCommand, AudioConfig, AudioNotice, Progress};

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
            match AlsaOutput::open(&device, rate) {
                Ok(output) => {
                    self.output = Some(Box::new(output));
                    self.output_rate = rate;
                    self.backend = "alsa".into();
                    return Ok(());
                }
                Err(err) => {
                    tracing::warn!(error = %err, device = %device, "ALSA output unavailable; using silent null output");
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
                self.analyzer
                    .push_interleaved(&self.f32_buf, channels, rate, &self.tap);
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
