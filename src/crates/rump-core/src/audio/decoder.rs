use std::fs::File;
use std::path::Path;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{Decoder, DecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

use crate::error::{Result, RumpError};

fn audio_err(err: impl std::fmt::Display) -> RumpError {
    RumpError::Audio(err.to_string())
}

/// Pull-based decoder over a local audio file using Symphonia.
pub struct FileDecoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    sample_rate: u32,
    channels: usize,
    duration_ms: u64,
    sample_buf: Option<SampleBuffer<f32>>,
}

impl FileDecoder {
    pub fn open(path: &Path, start_ms: u64) -> Result<Self> {
        let file = File::open(path).map_err(audio_err)?;
        let mss = MediaSourceStream::new(Box::new(file), Default::default());

        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }

        let format_opts = FormatOptions {
            enable_gapless: true,
            ..Default::default()
        };
        let metadata_opts = MetadataOptions::default();

        let probed = symphonia::default::get_probe()
            .format(&hint, mss, &format_opts, &metadata_opts)
            .map_err(|e| audio_err(format!("unsupported or invalid audio: {e}")))?;
        let mut format = probed.format;

        let track = format
            .default_track()
            .ok_or_else(|| RumpError::Audio("no audio track found".into()))?;
        let track_id = track.id;
        let codec_params = track.codec_params.clone();

        let sample_rate = codec_params
            .sample_rate
            .ok_or_else(|| RumpError::Audio("audio track has no sample rate".into()))?;
        let channels = codec_params
            .channels
            .map(|c| c.count())
            .filter(|&c| c > 0)
            .unwrap_or(2);

        let duration_ms = compute_duration_ms(&codec_params, sample_rate);

        let mut decoder = symphonia::default::get_codecs()
            .make(&codec_params, &DecoderOptions { verify: false })
            .map_err(|e| audio_err(format!("unsupported codec: {e}")))?;

        if start_ms > 0 {
            let seek_to = SeekTo::Time {
                time: Time::new(start_ms / 1000, (start_ms % 1000) as f64 / 1000.0),
                track_id: Some(track_id),
            };
            format
                .seek(SeekMode::Accurate, seek_to)
                .map_err(|e| audio_err(format!("seek failed: {e}")))?;
            decoder.reset();
        }

        Ok(Self {
            format,
            decoder,
            track_id,
            sample_rate,
            channels,
            duration_ms,
            sample_buf: None,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn duration_ms(&self) -> u64 {
        self.duration_ms
    }

    pub fn seek(&mut self, ms: u64) -> Result<()> {
        let seek_to = SeekTo::Time {
            time: Time::new(ms / 1000, (ms % 1000) as f64 / 1000.0),
            track_id: Some(self.track_id),
        };
        self.format
            .seek(SeekMode::Accurate, seek_to)
            .map_err(|e| audio_err(format!("seek failed: {e}")))?;
        self.decoder.reset();
        Ok(())
    }

    /// Decode the next audio packet into `out` as interleaved f32 samples.
    /// Returns `Ok(false)` at end of stream.
    pub fn next_samples(&mut self, out: &mut Vec<f32>) -> Result<bool> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(packet) => packet,
                Err(SymphoniaError::IoError(err))
                    if err.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(false);
                }
                Err(SymphoniaError::ResetRequired) => {
                    self.decoder.reset();
                    continue;
                }
                Err(err) => return Err(audio_err(format!("decode failed: {err}"))),
            };

            if packet.track_id() != self.track_id {
                continue;
            }

            match self.decoder.decode(&packet) {
                Ok(decoded) => {
                    let spec = *decoded.spec();
                    if spec.rate > 0 {
                        self.sample_rate = spec.rate;
                    }
                    let channel_count = spec.channels.count();
                    if channel_count > 0 {
                        self.channels = channel_count;
                    }
                    let needed = decoded.capacity() as usize * channel_count.max(1);
                    let needs_new = self
                        .sample_buf
                        .as_ref()
                        .is_none_or(|buf| buf.capacity() < needed);
                    if needs_new {
                        self.sample_buf =
                            Some(SampleBuffer::<f32>::new(decoded.capacity() as u64, spec));
                    }
                    let sample_buf = self.sample_buf.as_mut().expect("sample buffer");
                    sample_buf.copy_interleaved_ref(decoded);
                    out.clear();
                    out.extend_from_slice(sample_buf.samples());
                    return Ok(true);
                }
                Err(SymphoniaError::DecodeError(err)) => {
                    tracing::debug!(error = %err, "skipping undecodable packet");
                    continue;
                }
                Err(SymphoniaError::IoError(err))
                    if err.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(false);
                }
                Err(SymphoniaError::ResetRequired) => {
                    self.decoder.reset();
                    continue;
                }
                Err(err) => return Err(audio_err(format!("decode failed: {err}"))),
            }
        }
    }
}

fn compute_duration_ms(
    codec_params: &symphonia::core::codecs::CodecParameters,
    sample_rate: u32,
) -> u64 {
    let Some(frames) = codec_params.n_frames else {
        return 0;
    };
    if frames == 0 || sample_rate == 0 {
        return 0;
    }
    if let Some(tb) = codec_params.time_base {
        if tb.denom > 0 && tb.numer > 0 {
            let seconds = frames as f64 * tb.numer as f64 / tb.denom as f64;
            return (seconds * 1000.0).round() as u64;
        }
    }
    frames.saturating_mul(1000) / sample_rate as u64
}

/// Best-effort duration probe used for local files before playback.
pub fn probe_duration_ms(path: &Path) -> Option<u64> {
    let file = File::open(path).ok()?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let format_opts = FormatOptions::default();
    let metadata_opts = MetadataOptions::default();
    let probed = symphonia::default::get_probe()
        .format(&hint, mss, &format_opts, &metadata_opts)
        .ok()?;
    let track = probed.format.default_track()?;
    let params = &track.codec_params;
    let rate = params.sample_rate?;
    let ms = compute_duration_ms(params, rate);
    (ms > 0).then_some(ms)
}
