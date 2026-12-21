use std::sync::{Arc, Mutex};

use rustfft::FftPlanner;
use rustfft::num_complex::Complex;

use crate::model::{VIZ_BANDS, VIZ_WAVEFORM_POINTS, VizFrame};

const FFT_SIZE: usize = 2048;
const HOP_SIZE: usize = 1024;
const WAVEFORM_SOURCE_SAMPLES: usize = 1024;

/// Thread-safe holder for the latest visualization frame.
#[derive(Debug, Default)]
pub struct VizTap {
    frame: Mutex<VizFrame>,
}

impl VizTap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn snapshot(&self) -> VizFrame {
        self.lock().clone()
    }

    pub fn set(&self, frame: VizFrame) {
        *self.lock() = frame;
    }

    /// Copy a freshly computed frame into the shared slot, reusing its buffers.
    pub fn update(&self, bands: &[f32], waveform: &[f32], peak: f32) {
        let mut frame = self.lock();
        frame.bands.clear();
        frame.bands.extend_from_slice(bands);
        frame.waveform.clear();
        frame.waveform.extend_from_slice(waveform);
        frame.peak = peak;
    }

    pub fn reset(&self) {
        *self.lock() = VizFrame::default();
    }

    pub fn decay(&self) {
        let mut frame = self.lock();
        for band in &mut frame.bands {
            *band *= 0.82;
            if *band < 0.001 {
                *band = 0.0;
            }
        }
        for point in &mut frame.waveform {
            *point *= 0.7;
            if point.abs() < 0.001 {
                *point = 0.0;
            }
        }
        frame.peak *= 0.85;
        if frame.peak < 0.001 {
            frame.peak = 0.0;
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, VizFrame> {
        self.frame.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Streaming PCM -> spectrum/waveform analyzer. Not thread-safe; owned by the audio worker.
pub struct Analyzer {
    fft: Arc<dyn rustfft::Fft<f32>>,
    window: Vec<f32>,
    coherent_gain: f32,
    ring: Vec<f32>,
    write_pos: usize,
    since_fft: usize,
    smoothed: Vec<f32>,
    scratch: Vec<Complex<f32>>,
    bands_buf: Vec<f32>,
    waveform_buf: Vec<f32>,
    sample_rate: u32,
    band_edges: Vec<(usize, usize)>,
}

impl Default for Analyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl Analyzer {
    pub fn new() -> Self {
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FFT_SIZE);
        let mut window = Vec::with_capacity(FFT_SIZE);
        for i in 0..FFT_SIZE {
            let x = std::f32::consts::TAU * i as f32 / (FFT_SIZE - 1) as f32;
            window.push(0.54 - 0.46 * x.cos());
        }
        let coherent_gain = window.iter().sum::<f32>() / FFT_SIZE as f32;
        Self {
            fft,
            window,
            coherent_gain,
            ring: vec![0.0; FFT_SIZE],
            write_pos: 0,
            since_fft: 0,
            smoothed: vec![0.0; VIZ_BANDS],
            scratch: vec![Complex::new(0.0, 0.0); FFT_SIZE],
            bands_buf: vec![0.0; VIZ_BANDS],
            waveform_buf: vec![0.0; VIZ_WAVEFORM_POINTS],
            sample_rate: 0,
            band_edges: vec![(0, 1); VIZ_BANDS],
        }
    }

    pub fn reset(&mut self) {
        self.ring.fill(0.0);
        self.write_pos = 0;
        self.since_fft = 0;
        self.smoothed.fill(0.0);
    }

    /// Feed interleaved PCM samples (pre-volume) and update the tap as FFT hops complete.
    pub fn push_interleaved(
        &mut self,
        interleaved: &[f32],
        channels: usize,
        sample_rate: u32,
        tap: &VizTap,
    ) {
        if channels == 0 || interleaved.is_empty() {
            return;
        }
        if sample_rate != self.sample_rate {
            self.sample_rate = sample_rate;
            self.band_edges = compute_band_edges(sample_rate);
        }
        let channels = channels.max(1);
        let inv_channels = 1.0 / channels as f32;
        for frame in interleaved.chunks_exact(channels) {
            let mono: f32 = frame.iter().sum::<f32>() * inv_channels;
            self.ring[self.write_pos] = mono;
            self.write_pos = (self.write_pos + 1) % FFT_SIZE;
            self.since_fft += 1;
            if self.since_fft >= HOP_SIZE {
                self.since_fft = 0;
                self.compute(tap);
            }
        }
    }

    pub fn decay(&mut self, tap: &VizTap) {
        for band in &mut self.smoothed {
            *band *= 0.80;
            if *band < 0.001 {
                *band = 0.0;
            }
        }
        tap.decay();
    }

    fn compute(&mut self, tap: &VizTap) {
        if self.sample_rate == 0 {
            return;
        }

        let mut peak = 0.0_f32;
        let ring = &self.ring;
        let write_pos = self.write_pos;
        for (i, slot) in self.scratch.iter_mut().enumerate() {
            let sample = ring[(write_pos + i) % FFT_SIZE];
            peak = peak.max(sample.abs());
            *slot = Complex::new(sample * self.window[i], 0.0);
        }
        let fft = self.fft.clone();
        fft.process(&mut self.scratch);

        let half = FFT_SIZE / 2;
        let scale = 1.0 / ((half as f32) * self.coherent_gain);

        for (band_index, &(start, end)) in self.band_edges.iter().enumerate() {
            let start = start.min(half.saturating_sub(1));
            let end = end.clamp(start + 1, half);
            let mut sum = 0.0_f32;
            for c in &self.scratch[start..end] {
                sum += (c.re * c.re + c.im * c.im).sqrt() * scale;
            }
            let magnitude = (sum / (end - start) as f32).clamp(1e-6, 1.0);
            let db = 20.0 * magnitude.log10();
            let linear = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
            let prev = self.smoothed[band_index];
            let next = if linear > prev {
                prev + (linear - prev) * 0.55
            } else {
                prev * 0.72 + linear * 0.28
            };
            self.smoothed[band_index] = next;
            self.bands_buf[band_index] = next;
        }

        let samples_per_point = WAVEFORM_SOURCE_SAMPLES / VIZ_WAVEFORM_POINTS;
        for (point, slot) in self.waveform_buf.iter_mut().enumerate() {
            let mut sum = 0.0_f32;
            for j in 0..samples_per_point {
                let age = WAVEFORM_SOURCE_SAMPLES - (point * samples_per_point + j) - 1;
                let idx = (self.write_pos + FFT_SIZE - 1 - age) % FFT_SIZE;
                sum += self.ring[idx];
            }
            *slot = (sum / samples_per_point as f32).clamp(-1.0, 1.0);
        }

        tap.update(&self.bands_buf, &self.waveform_buf, peak.clamp(0.0, 1.0));
    }
}

fn compute_band_edges(sample_rate: u32) -> Vec<(usize, usize)> {
    let nyquist = sample_rate as f32 / 2.0;
    let max_freq = 16_000.0_f32.min(nyquist * 0.95);
    let min_freq = 40.0_f32.min(max_freq * 0.5).max(1.0);
    let nyquist = nyquist.max(1.0);
    let mut edges = Vec::with_capacity(VIZ_BANDS);
    let mut previous = 0usize;
    for band in 0..VIZ_BANDS {
        let t1 = (band + 1) as f32 / VIZ_BANDS as f32;
        let freq = min_freq * (max_freq / min_freq).powf(t1);
        let bin = ((freq / nyquist) * (FFT_SIZE / 2) as f32).floor() as usize;
        let bin = bin.clamp(previous + 1, FFT_SIZE / 2);
        edges.push((previous, bin));
        previous = bin;
    }
    edges
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_sine(analyzer: &mut Analyzer, tap: &VizTap, freq: f32, rate: u32, frames: usize) {
        let mut samples = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let value = (std::f32::consts::TAU * freq * i as f32 / rate as f32).sin();
            samples.push(value);
            samples.push(value);
        }
        analyzer.push_interleaved(&samples, 2, rate, tap);
    }

    #[test]
    fn sine_wave_peaks_near_its_band() {
        let tap = VizTap::new();
        let mut analyzer = Analyzer::new();
        feed_sine(&mut analyzer, &tap, 1000.0, 44_100, 8192);
        let frame = tap.snapshot();
        assert_eq!(frame.bands.len(), VIZ_BANDS);
        assert_eq!(frame.waveform.len(), VIZ_WAVEFORM_POINTS);
        let (peak_band, _) = frame
            .bands
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
            .expect("bands not empty");
        // 1000 Hz lies in the upper-middle part of the 40..16000 log range.
        assert!(
            (28..44).contains(&peak_band),
            "unexpected peak band {peak_band}"
        );
        assert!(
            frame.bands[peak_band] > 0.45,
            "peak too low: {:?}",
            frame.bands[peak_band]
        );
        assert!(frame.peak > 0.5);
    }

    #[test]
    fn decay_fades_to_silence() {
        let tap = VizTap::new();
        let mut analyzer = Analyzer::new();
        feed_sine(&mut analyzer, &tap, 440.0, 44_100, 4096);
        let initial = tap.snapshot();
        assert!(initial.bands.iter().any(|&b| b > 0.1));
        for _ in 0..200 {
            analyzer.decay(&tap);
        }
        let faded = tap.snapshot();
        assert!(faded.bands.iter().all(|&b| b < 0.01));
        assert!(faded.peak < 0.01);
    }

    #[test]
    fn band_edges_are_monotonic() {
        for rate in [8_000, 22_050, 44_100, 48_000, 96_000] {
            let edges = compute_band_edges(rate);
            assert_eq!(edges.len(), VIZ_BANDS);
            let mut prev = 0;
            for (start, end) in edges {
                assert_eq!(start, prev);
                assert!(end > start);
                prev = end;
            }
        }
    }
}
