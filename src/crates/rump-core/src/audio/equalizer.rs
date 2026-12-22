use crate::model::{EQUALIZER_BAND_COUNT, EQUALIZER_BAND_FREQS, EqualizerSettings};

/// Reasonable musical Q for a 10-band graphic EQ (octave-ish spacing).
const FILTER_Q: f64 = 1.4;
/// Upper limit for center frequencies relative to the sample rate (below Nyquist).
const MAX_FREQ_RATIO: f64 = 0.45;
/// Flush magnitudes below this to zero to avoid denormal slowdowns in f64 state.
const DENORMAL_THRESHOLD: f64 = 1e-30;

#[derive(Clone, Copy, Default)]
struct BiquadCoeffs {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

#[derive(Clone, Copy, Default)]
struct BiquadState {
    z1: f64,
    z2: f64,
}

/// Graphic equalizer DSP applied to decoded interleaved PCM before analysis/output.
pub struct Equalizer {
    settings: EqualizerSettings,
    band_coeffs: [BiquadCoeffs; EQUALIZER_BAND_COUNT],
    active_bands: [bool; EQUALIZER_BAND_COUNT],
    preamp_gain: f64,
    bypass: bool,
    sample_rate: u32,
    coeffs_dirty: bool,
    channels: usize,
    /// One transposed Direct Form II state per (channel, band).
    state: Vec<BiquadState>,
}

impl Equalizer {
    pub fn new(settings: EqualizerSettings) -> Self {
        Self {
            settings: settings.clamped(),
            band_coeffs: [BiquadCoeffs::default(); EQUALIZER_BAND_COUNT],
            active_bands: [false; EQUALIZER_BAND_COUNT],
            preamp_gain: 1.0,
            bypass: true,
            sample_rate: 0,
            coeffs_dirty: true,
            channels: 0,
            state: Vec::new(),
        }
    }

    pub fn settings(&self) -> &EqualizerSettings {
        &self.settings
    }

    pub fn set_settings(&mut self, settings: EqualizerSettings) {
        let settings = settings.clamped();
        if self.settings == settings {
            return;
        }
        self.settings = settings;
        self.coeffs_dirty = true;
        self.reset_state();
    }

    /// Process interleaved f32 samples in place.
    pub fn process_interleaved(&mut self, samples: &mut [f32], channels: usize, sample_rate: u32) {
        if samples.is_empty() || channels == 0 {
            return;
        }
        let frames = samples.len() / channels;
        if frames == 0 {
            return;
        }

        self.prepare(sample_rate);
        if self.bypass {
            return;
        }

        if self.channels != channels {
            self.channels = channels;
            self.state.clear();
            self.state
                .resize(channels * EQUALIZER_BAND_COUNT, BiquadState::default());
        }

        self.process_frames(samples, channels, frames);
    }

    /// Clear filter history (call on load/seek/stop).
    pub fn reset(&mut self) {
        self.reset_state();
    }

    fn reset_state(&mut self) {
        for state in &mut self.state {
            *state = BiquadState::default();
        }
    }

    fn prepare(&mut self, sample_rate: u32) {
        if sample_rate == self.sample_rate && !self.coeffs_dirty {
            return;
        }
        self.sample_rate = sample_rate;
        self.coeffs_dirty = false;
        self.reset_state();

        self.band_coeffs = [BiquadCoeffs::default(); EQUALIZER_BAND_COUNT];
        self.active_bands = [false; EQUALIZER_BAND_COUNT];
        self.preamp_gain = 1.0;
        self.bypass = true;

        if !self.settings.enabled || sample_rate == 0 {
            return;
        }

        let preamp_db = self.settings.preamp_db as f64;
        let bands = &self.settings.bands;
        let any_band = bands.iter().any(|&gain| gain != 0.0);
        if preamp_db == 0.0 && !any_band {
            return;
        }

        self.preamp_gain = 10.0_f64.powf(preamp_db / 20.0);
        let rate = sample_rate as f64;
        for (index, (&freq, &gain_db)) in EQUALIZER_BAND_FREQS.iter().zip(bands.iter()).enumerate()
        {
            if gain_db == 0.0 {
                continue;
            }
            self.band_coeffs[index] = peaking_coeffs(freq as f64, gain_db as f64, FILTER_Q, rate);
            self.active_bands[index] = true;
        }
        self.bypass = false;
    }

    fn process_frames(&mut self, samples: &mut [f32], channels: usize, frames: usize) {
        let preamp = self.preamp_gain;
        let coeffs = self.band_coeffs;
        let active = self.active_bands;

        for frame in 0..frames {
            let base = frame * channels;
            for channel in 0..channels {
                let state_base = channel * EQUALIZER_BAND_COUNT;
                let raw = samples[base + channel];
                let mut x = if raw.is_finite() { raw as f64 } else { 0.0 };
                x *= preamp;

                for band in 0..EQUALIZER_BAND_COUNT {
                    if !active[band] {
                        continue;
                    }
                    let coeff = coeffs[band];
                    let state = &mut self.state[state_base + band];
                    let y = coeff.b0 * x + state.z1;
                    let z1 = coeff.b1 * x - coeff.a1 * y + state.z2;
                    let z2 = coeff.b2 * x - coeff.a2 * y;
                    state.z1 = flush_denormal(z1);
                    state.z2 = flush_denormal(z2);
                    x = y;
                }

                let value = if x.is_finite() {
                    x.clamp(f32::MIN as f64, f32::MAX as f64) as f32
                } else {
                    for band in 0..EQUALIZER_BAND_COUNT {
                        self.state[state_base + band] = BiquadState::default();
                    }
                    0.0
                };
                samples[base + channel] = value;
            }
        }
    }
}

impl Default for Equalizer {
    fn default() -> Self {
        Self::new(EqualizerSettings::default())
    }
}

/// RBJ cookbook peaking EQ biquad, normalized by a0.
fn peaking_coeffs(freq_hz: f64, gain_db: f64, q: f64, sample_rate: f64) -> BiquadCoeffs {
    let f0 = freq_hz.min(sample_rate * MAX_FREQ_RATIO);
    let a = 10.0_f64.powf(gain_db / 40.0);
    let w0 = 2.0 * std::f64::consts::PI * f0 / sample_rate;
    let sin = w0.sin();
    let cos = w0.cos();
    let alpha = sin / (2.0 * q);

    let b0 = 1.0 + alpha * a;
    let b1 = -2.0 * cos;
    let b2 = 1.0 - alpha * a;
    let a0 = 1.0 + alpha / a;
    let a1 = -2.0 * cos;
    let a2 = 1.0 - alpha / a;
    let inv_a0 = 1.0 / a0;

    BiquadCoeffs {
        b0: b0 * inv_a0,
        b1: b1 * inv_a0,
        b2: b2 * inv_a0,
        a1: a1 * inv_a0,
        a2: a2 * inv_a0,
    }
}

fn flush_denormal(value: f64) -> f64 {
    if value.is_finite() && value.abs() < DENORMAL_THRESHOLD {
        0.0
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{EQUALIZER_GAIN_MAX_DB, EQUALIZER_GAIN_MIN_DB};

    const SR: u32 = 48_000;
    const KHZ_BAND: usize = 4;

    fn sine(freq: f64, sample_rate: u32, frames: usize, amplitude: f64) -> Vec<f32> {
        (0..frames)
            .map(|i| {
                let t = i as f64 / sample_rate as f64;
                (amplitude * (2.0 * std::f64::consts::PI * freq * t).sin()) as f32
            })
            .collect()
    }

    fn rms(samples: &[f32]) -> f64 {
        let sum: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
        (sum / samples.len() as f64).sqrt()
    }

    fn band_only(index: usize, gain_db: f32) -> EqualizerSettings {
        let mut bands = vec![0.0; EQUALIZER_BAND_COUNT];
        bands[index] = gain_db;
        EqualizerSettings {
            enabled: true,
            preamp_db: 0.0,
            bands,
        }
    }

    #[test]
    fn disabled_settings_leave_samples_unchanged() {
        let settings = EqualizerSettings {
            enabled: false,
            preamp_db: 6.0,
            bands: vec![12.0; EQUALIZER_BAND_COUNT],
        };
        let input = sine(1000.0, SR, 4096, 0.25);
        let mut buffer = input.clone();
        let mut eq = Equalizer::new(settings);
        eq.process_interleaved(&mut buffer, 1, SR);
        assert_eq!(buffer, input);
    }

    #[test]
    fn flat_enabled_settings_leave_samples_unchanged() {
        let settings = EqualizerSettings {
            enabled: true,
            preamp_db: 0.0,
            bands: vec![0.0; EQUALIZER_BAND_COUNT],
        };
        let input = sine(1000.0, SR, 4096, 0.25);
        let mut buffer = input.clone();
        let mut eq = Equalizer::new(settings);
        eq.process_interleaved(&mut buffer, 1, SR);
        assert_eq!(buffer, input);
    }

    #[test]
    fn boosting_1khz_band_increases_sine_rms() {
        let frames = 48_000;
        let input = sine(1000.0, SR, frames, 0.25);
        let baseline = rms(&input[frames / 2..]);

        let settings = band_only(KHZ_BAND, 12.0);
        assert_eq!(EQUALIZER_BAND_FREQS[KHZ_BAND], 1000.0);
        let mut buffer = input;
        let mut eq = Equalizer::new(settings);
        eq.process_interleaved(&mut buffer, 1, SR);

        let boosted = rms(&buffer[frames / 2..]);
        let ratio = boosted / baseline;
        assert!(ratio > 2.5, "expected clear boost, ratio was {ratio}");
        assert!(ratio < 5.5, "unexpected overshoot, ratio was {ratio}");
    }

    #[test]
    fn cutting_1khz_band_decreases_sine_rms() {
        let frames = 48_000;
        let input = sine(1000.0, SR, frames, 0.25);
        let baseline = rms(&input[frames / 2..]);

        let mut buffer = input;
        let mut eq = Equalizer::new(band_only(KHZ_BAND, -12.0));
        eq.process_interleaved(&mut buffer, 1, SR);

        let cut = rms(&buffer[frames / 2..]);
        let ratio = cut / baseline;
        assert!(ratio < 0.5, "expected clear cut, ratio was {ratio}");
        assert!(
            ratio > 0.1,
            "unexpected over-attenuation, ratio was {ratio}"
        );
    }

    #[test]
    fn preamp_boost_scales_amplitude() {
        let frames = 48_000;
        let input = sine(440.0, SR, frames, 0.25);
        let baseline = rms(&input[frames / 2..]);

        let settings = EqualizerSettings {
            enabled: true,
            preamp_db: 6.0,
            bands: vec![0.0; EQUALIZER_BAND_COUNT],
        };
        let mut buffer = input;
        let mut eq = Equalizer::new(settings);
        eq.process_interleaved(&mut buffer, 1, SR);

        let ratio = rms(&buffer[frames / 2..]) / baseline;
        let expected = 10.0_f64.powf(6.0 / 20.0);
        assert!(
            (ratio - expected).abs() < 0.02,
            "expected gain ~{expected}, got {ratio}"
        );
    }

    #[test]
    fn settings_are_clamped_on_new_and_set() {
        let settings = EqualizerSettings {
            enabled: true,
            preamp_db: 99.0,
            bands: vec![-99.0, 99.0, f32::NAN, f32::INFINITY],
        };
        let mut eq = Equalizer::new(settings);
        assert_eq!(eq.settings().preamp_db, EQUALIZER_GAIN_MAX_DB);
        assert_eq!(eq.settings().bands.len(), EQUALIZER_BAND_COUNT);
        assert_eq!(eq.settings().bands[0], EQUALIZER_GAIN_MIN_DB);
        assert_eq!(eq.settings().bands[1], EQUALIZER_GAIN_MAX_DB);
        assert_eq!(eq.settings().bands[2], 0.0);
        assert_eq!(eq.settings().bands[3], 0.0);
        assert!(eq.settings().bands[4..].iter().all(|&g| g == 0.0));

        eq.set_settings(EqualizerSettings {
            enabled: true,
            preamp_db: -99.0,
            bands: vec![50.0],
        });
        assert_eq!(eq.settings().preamp_db, EQUALIZER_GAIN_MIN_DB);
        assert_eq!(eq.settings().bands.len(), EQUALIZER_BAND_COUNT);
        assert_eq!(eq.settings().bands[0], EQUALIZER_GAIN_MAX_DB);
        assert!(eq.settings().bands[1..].iter().all(|&g| g == 0.0));
    }

    #[test]
    fn channels_are_processed_independently_and_resize_safely() {
        let frames = 48_000;
        let input = sine(1000.0, SR, frames, 0.25);
        let mut stereo = vec![0.0_f32; frames * 2];
        for (i, &sample) in input.iter().enumerate() {
            stereo[i * 2] = sample;
        }

        let mut eq = Equalizer::new(band_only(KHZ_BAND, 12.0));
        eq.process_interleaved(&mut stereo, 2, SR);

        let left: Vec<f32> = stereo.chunks_exact(2).map(|frame| frame[0]).collect();
        let right: Vec<f32> = stereo.chunks_exact(2).map(|frame| frame[1]).collect();
        let baseline = rms(&input[frames / 2..]);
        assert!(rms(&left[frames / 2..]) > baseline * 2.5);
        assert!(
            right.iter().all(|s| s.abs() < 1e-6),
            "silent right channel should stay silent"
        );

        let mut mono = vec![0.1_f32; 64];
        eq.process_interleaved(&mut mono, 1, SR);
        assert!(mono.iter().all(|s| s.is_finite()));

        let mut quad = vec![0.1_f32; 64 * 4];
        eq.process_interleaved(&mut quad, 4, SR);
        assert!(quad.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn reset_clears_filter_state() {
        let mut eq = Equalizer::new(band_only(KHZ_BAND, 12.0));
        let mut impulse = vec![0.0_f32; 64];
        impulse[0] = 1.0;
        eq.process_interleaved(&mut impulse, 1, SR);
        assert!(
            impulse.iter().skip(1).any(|s| s.abs() > 1e-6),
            "expected filter ringing after impulse"
        );

        eq.reset();
        let mut tail = vec![0.0_f32; 256];
        eq.process_interleaved(&mut tail, 1, SR);
        assert!(
            tail.iter().all(|s| s.abs() < 1e-12),
            "expected silence after reset"
        );
    }

    #[test]
    fn extreme_sample_rates_and_invalid_inputs_are_safe() {
        let mut settings = band_only(9, 12.0);
        settings.bands[8] = 12.0;
        settings.preamp_db = 6.0;
        let mut eq = Equalizer::new(settings);

        for &rate in &[48_000_u32, 32_000, 16_000, 8_000, 1] {
            let mut buffer = sine(1000.0, SR, 2048, 0.5);
            eq.process_interleaved(&mut buffer, 1, rate);
            assert!(
                buffer.iter().all(|s| s.is_finite()),
                "non-finite output at rate {rate}"
            );
        }

        let input = sine(1000.0, SR, 1024, 0.5);
        let mut zero_rate = input.clone();
        eq.process_interleaved(&mut zero_rate, 1, 0);
        assert_eq!(zero_rate, input, "rate 0 should bypass");

        let mut non_finite = vec![f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.5, 0.25];
        eq.process_interleaved(&mut non_finite, 1, SR);
        assert!(non_finite.iter().all(|s| s.is_finite()));

        let mut empty: Vec<f32> = Vec::new();
        eq.process_interleaved(&mut empty, 2, SR);

        let mut no_channels = vec![0.5_f32; 6];
        eq.process_interleaved(&mut no_channels, 0, SR);
        assert_eq!(no_channels, vec![0.5_f32; 6]);

        let mut too_many_channels = vec![0.5_f32; 3];
        eq.process_interleaved(&mut too_many_channels, 4, SR);
        assert_eq!(too_many_channels, vec![0.5_f32; 3]);

        let mut odd_stereo = vec![0.25_f32; 5];
        eq.process_interleaved(&mut odd_stereo, 2, SR);
        assert!(odd_stereo.iter().all(|s| s.is_finite()));
    }
}
