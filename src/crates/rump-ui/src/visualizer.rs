use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Rect, Shape, pos2, vec2};
use rump_core::VizFrame;
use serde::{Deserialize, Serialize};

#[allow(unsafe_code)]
mod milkdrop_gpu;
use milkdrop_gpu::{GpuFrame, MilkdropGpu};

/// Number of meter columns in the Winamp-style visualizer.
pub const VIZ_COLUMNS: usize = 75;
/// Vertical resolution in "pixels" (LED rows) of the classic Winamp visualizer.
pub const VIZ_ROWS: usize = 16;

const PEAK_BASE_VELOCITY: f32 = 3.0 / (256.0 * (VIZ_ROWS - 1) as f32);
const TAU: f32 = std::f32::consts::TAU;
/// Internal render height (rows) for the Milkdrop-style feedback visualizer.
const MILK_RENDER_HEIGHT: usize = 56;

/// Default frame rate for the compact visualizer widget.
pub const DEFAULT_VIZ_FPS_WIDGET: u32 = 24;
/// Default frame rate for the detached visualizer window.
pub const DEFAULT_VIZ_FPS_WINDOW: u32 = 60;
const MIN_VIZ_FPS: u32 = 1;
const MAX_VIZ_FPS: u32 = 144;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VizEngine {
    Milkdrop,
    Winamp,
    Rump,
    #[default]
    Random,
}

impl VizEngine {
    pub const ALL: [Self; 3] = [Self::Milkdrop, Self::Winamp, Self::Rump];

    pub fn label(self) -> &'static str {
        match self {
            Self::Milkdrop => "Milkdrop",
            Self::Winamp => "Winamp",
            Self::Rump => "Rump",
            Self::Random => "Random",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Milkdrop => "Colorful audio-reactive Winamp Milkdrop-style animations",
            Self::Winamp => "Classic LED spectrum analyzer and oscilloscope",
            Self::Rump => "Original bars with overlaid waveform",
            Self::Random => "Picks a new visualizer on every new track",
        }
    }
}

/// Procedural animation presets for the Milkdrop-style engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MilkPreset {
    Plasma,
    Vortex,
    Kaleido,
    Static,
    Reaction,
    Ooze,
    Tides,
    Pond,
    Curve,
    Drag,
    Orbs,
    Glow,
    Matrix,
    Fractal,
    #[default]
    Random,
}

impl MilkPreset {
    pub const ALL: [Self; 14] = [
        Self::Plasma,
        Self::Vortex,
        Self::Kaleido,
        Self::Static,
        Self::Reaction,
        Self::Ooze,
        Self::Tides,
        Self::Pond,
        Self::Curve,
        Self::Drag,
        Self::Orbs,
        Self::Glow,
        Self::Matrix,
        Self::Fractal,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Plasma => "Plasma",
            Self::Vortex => "Vortex",
            Self::Kaleido => "Kaleido",
            Self::Static => "Static",
            Self::Reaction => "Reaction",
            Self::Ooze => "Ooze",
            Self::Tides => "Tides",
            Self::Pond => "Pond",
            Self::Curve => "Curve",
            Self::Drag => "Drag",
            Self::Orbs => "Orbs",
            Self::Glow => "Glow",
            Self::Matrix => "Matrix",
            Self::Fractal => "Fractal",
            Self::Random => "Random",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Plasma => "Flowing organic color blobs",
            Self::Vortex => "Spinning tunnel of pulsing rings",
            Self::Kaleido => "Mirrored waveform rays",
            Self::Static => "Glitchy pixel noise and interference",
            Self::Reaction => "Spreading chemical spots and veins",
            Self::Ooze => "Melting neon drips sliding down",
            Self::Tides => "Dark rolling fluid waves",
            Self::Pond => "Rippling rings on an alien pond",
            Self::Curve => "Bent curved-space grid warp",
            Self::Drag => "Smearing streaks dragged sideways",
            Self::Orbs => "Bouncing glowing neon spheres",
            Self::Glow => "Swinging neon glowsticks",
            Self::Matrix => "Falling columns of digital rain",
            Self::Fractal => "Glowing escape-time fractal filaments",
            Self::Random => "New random preset on every new track",
        }
    }

    #[cfg(test)]
    pub fn next(self) -> Self {
        let index = Self::ALL
            .iter()
            .position(|&option| option == self)
            .unwrap_or(Self::ALL.len() - 1);
        Self::ALL[(index + 1) % Self::ALL.len()]
    }
}

/// Color ramps for the Milkdrop-style engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MilkPaletteId {
    Aurora,
    Rainbow,
    Fire,
    Ocean,
    Neon,
    Mono,
    Sunset,
    #[default]
    Random,
}

const AURORA_RAMP: [[f32; 3]; 6] = [
    [0.0, 0.0, 0.08],
    [0.0, 0.18, 0.50],
    [0.0, 0.58, 0.86],
    [0.0, 0.92, 0.70],
    [0.42, 1.0, 0.50],
    [0.88, 1.0, 0.88],
];
const FIRE_RAMP: [[f32; 3]; 6] = [
    [0.02, 0.0, 0.0],
    [0.30, 0.02, 0.0],
    [0.72, 0.12, 0.0],
    [1.0, 0.38, 0.04],
    [1.0, 0.78, 0.24],
    [1.0, 1.0, 0.82],
];
const OCEAN_RAMP: [[f32; 3]; 6] = [
    [0.0, 0.0, 0.06],
    [0.0, 0.10, 0.34],
    [0.0, 0.36, 0.72],
    [0.0, 0.68, 0.92],
    [0.52, 0.90, 1.0],
    [0.92, 1.0, 1.0],
];
const NEON_RAMP: [[f32; 3]; 6] = [
    [0.04, 0.0, 0.12],
    [0.28, 0.0, 0.55],
    [0.78, 0.0, 0.86],
    [1.0, 0.20, 0.62],
    [0.32, 0.70, 1.0],
    [0.86, 1.0, 1.0],
];
const MONO_RAMP: [[f32; 3]; 6] = [
    [0.0, 0.0, 0.0],
    [0.14, 0.14, 0.14],
    [0.38, 0.38, 0.38],
    [0.64, 0.64, 0.64],
    [0.86, 0.86, 0.86],
    [1.0, 1.0, 1.0],
];
const SUNSET_RAMP: [[f32; 3]; 6] = [
    [0.08, 0.0, 0.16],
    [0.35, 0.04, 0.35],
    [0.78, 0.12, 0.40],
    [1.0, 0.35, 0.24],
    [1.0, 0.66, 0.20],
    [1.0, 0.94, 0.62],
];

impl MilkPaletteId {
    pub const ALL: [Self; 7] = [
        Self::Aurora,
        Self::Rainbow,
        Self::Fire,
        Self::Ocean,
        Self::Neon,
        Self::Mono,
        Self::Sunset,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Aurora => "Aurora",
            Self::Rainbow => "Rainbow",
            Self::Fire => "Fire",
            Self::Ocean => "Ocean",
            Self::Neon => "Neon",
            Self::Mono => "Mono",
            Self::Sunset => "Sunset",
            Self::Random => "Random",
        }
    }

    #[cfg(test)]
    pub fn next(self) -> Self {
        let index = Self::ALL
            .iter()
            .position(|&option| option == self)
            .unwrap_or(Self::ALL.len() - 1);
        Self::ALL[(index + 1) % Self::ALL.len()]
    }

    fn stops(self) -> &'static [[f32; 3]; 6] {
        match self {
            Self::Aurora | Self::Rainbow | Self::Random => &AURORA_RAMP,
            Self::Fire => &FIRE_RAMP,
            Self::Ocean => &OCEAN_RAMP,
            Self::Neon => &NEON_RAMP,
            Self::Mono => &MONO_RAMP,
            Self::Sunset => &SUNSET_RAMP,
        }
    }

    /// Linearly interpolated color for a cyclic phase in `0..1`.
    fn sample(self, phase: f32) -> [f32; 3] {
        let p = phase - (phase as i64) as f32;
        let p = if p < 0.0 { p + 1.0 } else { p };
        if matches!(self, Self::Rainbow) {
            return hsv_to_rgb(p, 0.82, 1.0);
        }
        let stops = self.stops();
        let last = stops.len() - 1;
        let scaled = p * last as f32;
        let index = (scaled as usize).min(last - 1);
        let frac = scaled - index as f32;
        let a = stops[index];
        let b = stops[index + 1];
        [
            a[0] + (b[0] - a[0]) * frac,
            a[1] + (b[1] - a[1]) * frac,
            a[2] + (b[2] - a[2]) * frac,
        ]
    }
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [f32; 3] {
    let h6 = h * 6.0;
    let sector = h6 as i32;
    let frac = h6 - sector as f32;
    let p = v * (1.0 - s);
    let q = v * (1.0 - s * frac);
    let t = v * (1.0 - s * (1.0 - frac));
    match sector.rem_euclid(6) {
        0 => [v, t, p],
        1 => [q, v, p],
        2 => [p, v, t],
        3 => [p, q, v],
        4 => [t, p, v],
        _ => [v, p, q],
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VizMode {
    Spectrum,
    Oscilloscope,
    Off,
    #[default]
    Random,
}

impl VizMode {
    pub const ALL: [Self; 3] = [Self::Spectrum, Self::Oscilloscope, Self::Off];

    pub fn label(self) -> &'static str {
        match self {
            Self::Spectrum => "Spectrum",
            Self::Oscilloscope => "Oscilloscope",
            Self::Off => "Off",
            Self::Random => "Random",
        }
    }

    #[cfg(test)]
    pub fn next(self) -> Self {
        match self {
            Self::Spectrum => Self::Oscilloscope,
            Self::Oscilloscope => Self::Off,
            Self::Off | Self::Random => Self::Spectrum,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VizColoring {
    Normal,
    Fire,
    Line,
    #[default]
    Random,
}

impl VizColoring {
    pub const ALL: [Self; 3] = [Self::Normal, Self::Fire, Self::Line];

    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Fire => "Fire",
            Self::Line => "Line",
            Self::Random => "Random",
        }
    }

    #[cfg(test)]
    pub fn next(self) -> Self {
        match self {
            Self::Normal => Self::Fire,
            Self::Fire => Self::Line,
            Self::Line | Self::Random => Self::Normal,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VizOscStyle {
    Lines,
    Solid,
    Dots,
    #[default]
    Random,
}

impl VizOscStyle {
    pub const ALL: [Self; 3] = [Self::Lines, Self::Solid, Self::Dots];

    pub fn label(self) -> &'static str {
        match self {
            Self::Lines => "Lines",
            Self::Solid => "Solid",
            Self::Dots => "Dots",
            Self::Random => "Random",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VizBandwidth {
    Wide,
    Thin,
    #[default]
    Random,
}

impl VizBandwidth {
    pub const ALL: [Self; 2] = [Self::Wide, Self::Thin];

    pub fn label(self) -> &'static str {
        match self {
            Self::Wide => "Wide",
            Self::Thin => "Thin",
            Self::Random => "Random",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VizFalloff {
    Slower,
    Slow,
    #[default]
    Moderate,
    Fast,
    Faster,
}

impl VizFalloff {
    pub const ALL: [Self; 5] = [
        Self::Slower,
        Self::Slow,
        Self::Moderate,
        Self::Fast,
        Self::Faster,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Slower => "Slower",
            Self::Slow => "Slow",
            Self::Moderate => "Moderate",
            Self::Fast => "Fast",
            Self::Faster => "Faster",
        }
    }

    /// Normalized bar height lost per second.
    fn bar_rate(self) -> f32 {
        match self {
            Self::Slower => 0.75,
            Self::Slow => 1.5,
            Self::Moderate => 3.0,
            Self::Fast => 4.0,
            Self::Faster => 8.0,
        }
    }

    /// Per-frame velocity multiplier for falling peak markers.
    fn peak_accel(self) -> f32 {
        match self {
            Self::Slower => 1.05,
            Self::Slow => 1.1,
            Self::Moderate => 1.2,
            Self::Fast => 1.4,
            Self::Faster => 1.6,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VizPaletteId {
    Classic,
    Fire,
    Ice,
    Neon,
    Matrix,
    Amber,
    Mono,
    Sunset,
    #[default]
    Random,
}

impl VizPaletteId {
    pub const ALL: [Self; 8] = [
        Self::Classic,
        Self::Fire,
        Self::Ice,
        Self::Neon,
        Self::Matrix,
        Self::Amber,
        Self::Mono,
        Self::Sunset,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Classic => "Classic",
            Self::Fire => "Fire",
            Self::Ice => "Ice",
            Self::Neon => "Neon",
            Self::Matrix => "Matrix",
            Self::Amber => "Amber",
            Self::Mono => "Mono",
            Self::Sunset => "Sunset",
            Self::Random => "Random",
        }
    }

    #[cfg(test)]
    pub fn next(self) -> Self {
        let index = Self::ALL
            .iter()
            .position(|&option| option == self)
            .unwrap_or(Self::ALL.len() - 1);
        Self::ALL[(index + 1) % Self::ALL.len()]
    }

    pub fn palette(self) -> &'static VizPalette {
        let index = self.concrete_index().unwrap_or(0);
        &PALETTES[index]
    }

    fn concrete_index(self) -> Option<usize> {
        Self::ALL.iter().position(|&option| option == self)
    }
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// Colors mirror Winamp's `VISCOLOR.TXT` layout: 16 spectrum shades from hot
/// (top) to cool (bottom), 5 oscilloscope shades and a peak marker color.
pub struct VizPalette {
    pub background: Color32,
    pub grid: Color32,
    pub spectrum: [Color32; 16],
    pub scope: [Color32; 5],
    pub peak: Color32,
}

const PALETTES: [VizPalette; 8] = [
    VizPalette {
        background: rgb(0, 0, 0),
        grid: rgb(24, 33, 41),
        spectrum: [
            rgb(239, 49, 16),
            rgb(206, 41, 16),
            rgb(214, 90, 0),
            rgb(214, 102, 0),
            rgb(214, 115, 0),
            rgb(198, 123, 8),
            rgb(222, 165, 24),
            rgb(214, 181, 33),
            rgb(189, 222, 41),
            rgb(148, 222, 33),
            rgb(41, 206, 16),
            rgb(50, 190, 16),
            rgb(57, 181, 16),
            rgb(49, 156, 8),
            rgb(41, 148, 0),
            rgb(24, 132, 8),
        ],
        scope: [
            rgb(255, 255, 255),
            rgb(214, 214, 222),
            rgb(181, 189, 189),
            rgb(160, 170, 175),
            rgb(148, 156, 165),
        ],
        peak: rgb(150, 150, 150),
    },
    VizPalette {
        background: rgb(6, 2, 0),
        grid: rgb(42, 14, 4),
        spectrum: [
            rgb(255, 245, 200),
            rgb(255, 230, 140),
            rgb(255, 210, 80),
            rgb(255, 180, 36),
            rgb(255, 150, 16),
            rgb(255, 120, 0),
            rgb(245, 90, 0),
            rgb(225, 64, 0),
            rgb(200, 40, 0),
            rgb(170, 26, 0),
            rgb(140, 16, 0),
            rgb(112, 10, 0),
            rgb(86, 6, 0),
            rgb(64, 4, 0),
            rgb(44, 2, 0),
            rgb(28, 1, 0),
        ],
        scope: [
            rgb(255, 250, 230),
            rgb(255, 225, 170),
            rgb(255, 190, 110),
            rgb(230, 150, 70),
            rgb(190, 110, 50),
        ],
        peak: rgb(255, 240, 190),
    },
    VizPalette {
        background: rgb(2, 4, 10),
        grid: rgb(16, 30, 48),
        spectrum: [
            rgb(230, 250, 255),
            rgb(185, 240, 255),
            rgb(130, 225, 255),
            rgb(80, 205, 255),
            rgb(40, 180, 255),
            rgb(10, 150, 250),
            rgb(0, 120, 235),
            rgb(0, 95, 210),
            rgb(0, 72, 180),
            rgb(0, 54, 150),
            rgb(0, 40, 120),
            rgb(0, 30, 95),
            rgb(0, 22, 74),
            rgb(0, 16, 56),
            rgb(0, 11, 40),
            rgb(0, 7, 28),
        ],
        scope: [
            rgb(240, 252, 255),
            rgb(190, 235, 255),
            rgb(140, 210, 240),
            rgb(100, 170, 220),
            rgb(70, 130, 190),
        ],
        peak: rgb(220, 248, 255),
    },
    VizPalette {
        background: rgb(8, 2, 16),
        grid: rgb(34, 14, 52),
        spectrum: [
            rgb(255, 80, 220),
            rgb(255, 60, 200),
            rgb(240, 50, 210),
            rgb(200, 50, 235),
            rgb(160, 55, 250),
            rgb(120, 60, 255),
            rgb(85, 75, 255),
            rgb(55, 105, 255),
            rgb(35, 150, 255),
            rgb(20, 195, 245),
            rgb(10, 230, 220),
            rgb(10, 245, 170),
            rgb(30, 245, 110),
            rgb(80, 230, 70),
            rgb(140, 220, 40),
            rgb(180, 200, 20),
        ],
        scope: [
            rgb(255, 255, 255),
            rgb(255, 210, 250),
            rgb(220, 180, 255),
            rgb(160, 200, 255),
            rgb(100, 230, 255),
        ],
        peak: rgb(255, 255, 255),
    },
    VizPalette {
        background: rgb(0, 6, 2),
        grid: rgb(8, 30, 12),
        spectrum: [
            rgb(220, 255, 220),
            rgb(160, 255, 170),
            rgb(100, 250, 120),
            rgb(50, 235, 80),
            rgb(20, 210, 55),
            rgb(10, 180, 40),
            rgb(5, 155, 32),
            rgb(0, 130, 26),
            rgb(0, 110, 22),
            rgb(0, 90, 18),
            rgb(0, 74, 15),
            rgb(0, 58, 12),
            rgb(0, 44, 9),
            rgb(0, 32, 7),
            rgb(0, 22, 5),
            rgb(0, 14, 3),
        ],
        scope: [
            rgb(220, 255, 220),
            rgb(170, 250, 180),
            rgb(120, 230, 140),
            rgb(80, 200, 105),
            rgb(50, 160, 75),
        ],
        peak: rgb(190, 255, 200),
    },
    VizPalette {
        background: rgb(8, 5, 0),
        grid: rgb(40, 26, 6),
        spectrum: [
            rgb(255, 248, 210),
            rgb(255, 235, 150),
            rgb(255, 215, 90),
            rgb(255, 190, 40),
            rgb(255, 165, 10),
            rgb(245, 140, 0),
            rgb(220, 115, 0),
            rgb(190, 95, 0),
            rgb(160, 76, 0),
            rgb(130, 60, 0),
            rgb(105, 46, 0),
            rgb(82, 35, 0),
            rgb(62, 25, 0),
            rgb(45, 17, 0),
            rgb(30, 11, 0),
            rgb(18, 6, 0),
        ],
        scope: [
            rgb(255, 250, 220),
            rgb(255, 230, 160),
            rgb(245, 200, 100),
            rgb(220, 165, 60),
            rgb(180, 125, 40),
        ],
        peak: rgb(255, 240, 180),
    },
    VizPalette {
        background: rgb(0, 0, 0),
        grid: rgb(32, 32, 32),
        spectrum: [
            rgb(245, 245, 245),
            rgb(224, 224, 224),
            rgb(204, 204, 204),
            rgb(184, 184, 184),
            rgb(164, 164, 164),
            rgb(146, 146, 146),
            rgb(128, 128, 128),
            rgb(112, 112, 112),
            rgb(96, 96, 96),
            rgb(82, 82, 82),
            rgb(68, 68, 68),
            rgb(56, 56, 56),
            rgb(45, 45, 45),
            rgb(35, 35, 35),
            rgb(26, 26, 26),
            rgb(18, 18, 18),
        ],
        scope: [
            rgb(255, 255, 255),
            rgb(215, 215, 215),
            rgb(180, 180, 180),
            rgb(150, 150, 150),
            rgb(120, 120, 120),
        ],
        peak: rgb(255, 255, 255),
    },
    VizPalette {
        background: rgb(10, 2, 8),
        grid: rgb(44, 16, 28),
        spectrum: [
            rgb(255, 240, 180),
            rgb(255, 215, 120),
            rgb(255, 180, 75),
            rgb(255, 140, 45),
            rgb(255, 100, 35),
            rgb(245, 70, 50),
            rgb(225, 50, 75),
            rgb(200, 40, 100),
            rgb(170, 35, 120),
            rgb(140, 32, 135),
            rgb(115, 30, 145),
            rgb(90, 28, 145),
            rgb(68, 25, 135),
            rgb(50, 22, 115),
            rgb(35, 18, 90),
            rgb(22, 12, 60),
        ],
        scope: [
            rgb(255, 240, 220),
            rgb(255, 205, 170),
            rgb(250, 165, 140),
            rgb(220, 120, 130),
            rgb(180, 90, 130),
        ],
        peak: rgb(255, 235, 200),
    },
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VisualizerSettings {
    pub engine: VizEngine,
    pub mode: VizMode,
    pub palette: VizPaletteId,
    pub coloring: VizColoring,
    pub osc_style: VizOscStyle,
    pub bandwidth: VizBandwidth,
    pub peaks: bool,
    pub falloff: VizFalloff,
    pub peak_falloff: VizFalloff,
    pub milk_preset: MilkPreset,
    pub milk_palette: MilkPaletteId,
    pub fps_widget: u32,
    pub fps_window: u32,
}

fn fps_interval(fps: u32) -> Duration {
    let fps = fps.clamp(MIN_VIZ_FPS, MAX_VIZ_FPS);
    Duration::from_secs_f32(1.0 / fps as f32)
}

impl VisualizerSettings {
    pub fn widget_frame_interval(&self) -> Duration {
        fps_interval(self.fps_widget)
    }

    pub fn window_frame_interval(&self) -> Duration {
        fps_interval(self.fps_window)
    }
}

impl Default for VisualizerSettings {
    fn default() -> Self {
        Self {
            engine: VizEngine::Random,
            mode: VizMode::Random,
            palette: VizPaletteId::Random,
            coloring: VizColoring::Random,
            osc_style: VizOscStyle::Random,
            bandwidth: VizBandwidth::Random,
            peaks: true,
            falloff: VizFalloff::Moderate,
            peak_falloff: VizFalloff::Slow,
            milk_preset: MilkPreset::Random,
            milk_palette: MilkPaletteId::Random,
            fps_widget: DEFAULT_VIZ_FPS_WIDGET,
            fps_window: DEFAULT_VIZ_FPS_WINDOW,
        }
    }
}

/// Mutable animation state for the Winamp-style visualizer, driven from the
/// 25 Hz core viz frames and advanced at display refresh rate.
pub struct VisualizerRuntime {
    bars: [f32; VIZ_COLUMNS],
    peaks: [f32; VIZ_COLUMNS],
    peak_velocity: [f32; VIZ_COLUMNS],
    samples: [f32; VIZ_COLUMNS],
    wide: [f32; VIZ_COLUMNS],
    wave: Vec<f32>,
    last_tick: Option<Instant>,
    milk: MilkdropRuntime,
    rng: u64,
    raw_settings: Option<VisualizerSettings>,
    resolved_settings: Option<VisualizerSettings>,
    last_track_id: Option<String>,
}

impl Default for VisualizerRuntime {
    fn default() -> Self {
        Self {
            bars: [0.0; VIZ_COLUMNS],
            peaks: [0.0; VIZ_COLUMNS],
            peak_velocity: [0.0; VIZ_COLUMNS],
            samples: [0.0; VIZ_COLUMNS],
            wide: [0.0; VIZ_COLUMNS],
            wave: Vec::new(),
            last_tick: None,
            milk: MilkdropRuntime::default(),
            rng: seed_rng(),
            raw_settings: None,
            resolved_settings: None,
            last_track_id: None,
        }
    }
}

fn seed_rng() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15)
        | 1
}

impl VisualizerRuntime {
    /// Resolve any `Random` visualizer settings to concrete values, re-rolling them
    /// whenever the playing track changes. Choices stay stable between tracks.
    pub fn effective(
        &mut self,
        settings: &VisualizerSettings,
        track_id: Option<&str>,
    ) -> VisualizerSettings {
        let new_track = match (track_id, self.last_track_id.as_deref()) {
            (Some(id), Some(previous)) => id != previous,
            (Some(_), None) => true,
            _ => false,
        };
        self.last_track_id = track_id.map(str::to_owned);

        let prev_raw = self.raw_settings.clone();
        let prev_resolved = self.resolved_settings.clone();
        let raw = prev_raw.as_ref();
        let resolved = prev_resolved.as_ref();

        let mut out = settings.clone();
        out.engine = self.resolve(
            settings.engine,
            raw.map(|value| value.engine),
            resolved.map(|value| value.engine),
            new_track,
            |value| value == VizEngine::Random,
            &VizEngine::ALL,
        );
        out.mode = self.resolve(
            settings.mode,
            raw.map(|value| value.mode),
            resolved.map(|value| value.mode),
            new_track,
            |value| value == VizMode::Random,
            &[VizMode::Spectrum, VizMode::Oscilloscope],
        );
        out.palette = self.resolve(
            settings.palette,
            raw.map(|value| value.palette),
            resolved.map(|value| value.palette),
            new_track,
            |value| value == VizPaletteId::Random,
            &VizPaletteId::ALL,
        );
        out.coloring = self.resolve(
            settings.coloring,
            raw.map(|value| value.coloring),
            resolved.map(|value| value.coloring),
            new_track,
            |value| value == VizColoring::Random,
            &VizColoring::ALL,
        );
        out.osc_style = self.resolve(
            settings.osc_style,
            raw.map(|value| value.osc_style),
            resolved.map(|value| value.osc_style),
            new_track,
            |value| value == VizOscStyle::Random,
            &VizOscStyle::ALL,
        );
        out.bandwidth = self.resolve(
            settings.bandwidth,
            raw.map(|value| value.bandwidth),
            resolved.map(|value| value.bandwidth),
            new_track,
            |value| value == VizBandwidth::Random,
            &VizBandwidth::ALL,
        );
        out.milk_preset = self.resolve(
            settings.milk_preset,
            raw.map(|value| value.milk_preset),
            resolved.map(|value| value.milk_preset),
            new_track,
            |value| value == MilkPreset::Random,
            &MilkPreset::ALL,
        );
        out.milk_palette = self.resolve(
            settings.milk_palette,
            raw.map(|value| value.milk_palette),
            resolved.map(|value| value.milk_palette),
            new_track,
            |value| value == MilkPaletteId::Random,
            &MilkPaletteId::ALL,
        );

        self.raw_settings = Some(settings.clone());
        self.resolved_settings = Some(out.clone());
        out
    }

    pub fn resolved_engine(&self, settings: &VisualizerSettings) -> VizEngine {
        match settings.engine {
            VizEngine::Random => self
                .resolved_settings
                .as_ref()
                .map(|resolved| resolved.engine)
                .filter(|engine| *engine != VizEngine::Random)
                .unwrap_or(VizEngine::Milkdrop),
            engine => engine,
        }
    }

    fn resolve<T: Copy + PartialEq>(
        &mut self,
        raw: T,
        prev_raw: Option<T>,
        prev_resolved: Option<T>,
        reroll: bool,
        is_random: impl Fn(T) -> bool,
        options: &[T],
    ) -> T {
        if !is_random(raw) {
            return raw;
        }
        let was_random = prev_raw.is_some_and(&is_random);
        let current = if was_random {
            prev_resolved.filter(|value| !is_random(*value))
        } else {
            None
        };
        if reroll || current.is_none() {
            self.pick(options, current)
        } else {
            current.unwrap_or(options[0])
        }
    }

    fn pick<T: Copy + PartialEq>(&mut self, options: &[T], current: Option<T>) -> T {
        if options.len() <= 1 {
            return options[0];
        }
        loop {
            let index = (self.next_rand() % options.len() as u64) as usize;
            let candidate = options[index];
            if Some(candidate) != current {
                return candidate;
            }
        }
    }

    fn next_rand(&mut self) -> u64 {
        let mut value = self.rng.max(1);
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.rng = value;
        value
    }

    pub fn advance(
        &mut self,
        frame: &VizFrame,
        settings: &VisualizerSettings,
        now: Instant,
    ) -> bool {
        let dt = match self.last_tick {
            Some(last) => (now - last).as_secs_f32(),
            None => 1.0 / 60.0,
        };
        self.last_tick = Some(now);
        let dt = dt.clamp(0.001, 0.1);

        resample(&frame.bands, &mut self.samples);
        let wide = matches!(settings.bandwidth, VizBandwidth::Wide);
        if wide {
            for group in (0..VIZ_COLUMNS).step_by(4) {
                let end = (group + 4).min(VIZ_COLUMNS);
                let average = self.samples[group..end].iter().sum::<f32>() / (end - group) as f32;
                self.wide[group..end].fill(average);
            }
        }

        let fall_rate = settings.falloff.bar_rate();
        let peak_rate = settings.peak_falloff.peak_accel();
        let frames = dt * 60.0;
        for x in 0..VIZ_COLUMNS {
            let target = (if wide { self.wide[x] } else { self.samples[x] }).clamp(0.0, 1.0);
            let current = self.bars[x];
            // Classic Winamp behavior: snap up immediately, fall at a fixed rate.
            let next = if target >= current {
                target
            } else {
                (current - fall_rate * dt).max(target)
            };
            self.bars[x] = next;

            if next >= self.peaks[x] {
                self.peaks[x] = next;
                self.peak_velocity[x] = PEAK_BASE_VELOCITY;
            } else {
                let velocity = self.peak_velocity[x].max(PEAK_BASE_VELOCITY);
                self.peaks[x] = (self.peaks[x] - velocity * frames).max(next);
                self.peak_velocity[x] = (velocity * peak_rate.powf(frames)).min(1.0);
            }
        }

        if self.wave.len() != frame.waveform.len() {
            self.wave.resize(frame.waveform.len(), 0.0);
        }
        let alpha = 1.0 - (-dt * 30.0).exp();
        for (smoothed, target) in self.wave.iter_mut().zip(frame.waveform.iter()) {
            *smoothed += (target.clamp(-1.0, 1.0) - *smoothed) * alpha;
        }

        self.is_animating()
    }

    pub fn is_animating(&self) -> bool {
        self.bars.iter().any(|value| *value > 0.0005)
            || self.peaks.iter().any(|value| *value > 0.0005)
            || self.wave.iter().any(|value| value.abs() > 0.0005)
    }
}

struct MilkdropRuntime {
    width: usize,
    height: usize,
    front: Vec<f32>,
    back: Vec<f32>,
    texture: Option<egui::TextureHandle>,
    last_tick: Option<Instant>,
    last_present: Option<Instant>,
    time: f32,
    bass: f32,
    mid: f32,
    treble: f32,
    level: f32,
    bass_slow: f32,
    beat: f32,
    beat_cooldown: f32,
    wave: Vec<f32>,
    bands: Vec<f32>,
    last_look: Option<(MilkPreset, MilkPaletteId)>,
    frame_index: u64,
    gpu: MilkdropGpu,
}

impl Default for MilkdropRuntime {
    fn default() -> Self {
        Self {
            width: 0,
            height: 0,
            front: Vec::new(),
            back: Vec::new(),
            texture: None,
            last_tick: None,
            last_present: None,
            time: 0.0,
            bass: 0.0,
            mid: 0.0,
            treble: 0.0,
            level: 0.0,
            bass_slow: 0.0,
            beat: 0.0,
            beat_cooldown: 0.0,
            wave: Vec::new(),
            bands: Vec::new(),
            last_look: None,
            frame_index: 0,
            gpu: MilkdropGpu::default(),
        }
    }
}

struct MilkFrame<'a> {
    w: usize,
    h: usize,
    aspect: f32,
    dt: f32,
    time: f32,
    bass: f32,
    mid: f32,
    treble: f32,
    level: f32,
    beat: f32,
    frame_index: u64,
    wave: &'a [f32],
    bands: &'a [f32],
    palette: MilkPaletteId,
}

impl MilkFrame<'_> {
    fn wave_at(&self, t01: f32) -> f32 {
        if self.wave.is_empty() {
            return 0.0;
        }
        let position = t01.clamp(0.0, 1.0) * (self.wave.len() - 1) as f32;
        let index = ((position + 0.5) as usize).min(self.wave.len() - 1);
        self.wave[index]
    }

    fn band_at(&self, t01: f32) -> f32 {
        if self.bands.is_empty() {
            return 0.0;
        }
        let position = t01.clamp(0.0, 1.0) * (self.bands.len() - 1) as f32;
        let index = ((position + 0.5) as usize).min(self.bands.len() - 1);
        self.bands[index].clamp(0.0, 1.0)
    }

    /// Bilinear sample of the previous frame at aspect-corrected coordinates
    /// (`px` in `-aspect..aspect`, `py` in `-1..1`).
    #[inline]
    fn sample(&self, src: &[f32], px: f32, py: f32) -> [f32; 3] {
        let u = px / (2.0 * self.aspect) + 0.5;
        let v = py * 0.5 + 0.5;
        if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
            return [0.0; 3];
        }
        let fx = (u * self.w as f32 - 0.5).max(0.0);
        let fy = (v * self.h as f32 - 0.5).max(0.0);
        let x0 = (fx as usize).min(self.w - 1);
        let y0 = (fy as usize).min(self.h - 1);
        let x1 = (x0 + 1).min(self.w - 1);
        let y1 = (y0 + 1).min(self.h - 1);
        let tx = (fx - x0 as f32).clamp(0.0, 1.0);
        let ty = (fy - y0 as f32).clamp(0.0, 1.0);
        let top = (y0 * self.w + x0) * 3;
        let top_right = (y0 * self.w + x1) * 3;
        let bottom = (y1 * self.w + x0) * 3;
        let bottom_right = (y1 * self.w + x1) * 3;
        let mut out = [0.0; 3];
        for channel in 0..3 {
            let top_value = src[top + channel] * (1.0 - tx) + src[top_right + channel] * tx;
            let bottom_value =
                src[bottom + channel] * (1.0 - tx) + src[bottom_right + channel] * tx;
            out[channel] = top_value * (1.0 - ty) + bottom_value * ty;
        }
        out
    }
}

impl MilkdropRuntime {
    fn advance(
        &mut self,
        frame: &VizFrame,
        settings: &VisualizerSettings,
        now: Instant,
        width: usize,
        height: usize,
    ) -> f32 {
        let dt = match self.last_tick {
            Some(last) => (now - last).as_secs_f32(),
            None => 1.0 / 30.0,
        };
        self.last_tick = Some(now);
        let dt = dt.clamp(0.001, 0.1);
        self.frame_index = self.frame_index.wrapping_add(1);

        if self.width != width || self.height != height {
            self.width = width;
            self.height = height;
            self.front = vec![0.0; width * height * 3];
            self.back = vec![0.0; width * height * 3];
        }
        let look = (settings.milk_preset, settings.milk_palette);
        if self.last_look != Some(look) {
            self.last_look = Some(look);
            self.front.fill(0.0);
            self.back.fill(0.0);
        }

        let bands = &frame.bands;
        let bass_target = band_average(bands, 0.0, 0.18);
        let mid_target = band_average(bands, 0.18, 0.5);
        let treble_target = band_average(bands, 0.5, 1.0);
        let level_target = band_average(bands, 0.0, 1.0);
        let smooth = 1.0 - (-dt * 14.0).exp();
        self.bass += (bass_target - self.bass) * smooth;
        self.mid += (mid_target - self.mid) * smooth;
        self.treble += (treble_target - self.treble) * smooth;
        self.level += (level_target - self.level) * smooth;

        let slow = 1.0 - (-dt * 2.0).exp();
        self.bass_slow += (self.bass - self.bass_slow) * slow;
        self.beat_cooldown = (self.beat_cooldown - dt).max(0.0);
        if self.bass > self.bass_slow * 1.22 + 0.025 && self.bass > 0.1 && self.beat_cooldown <= 0.0
        {
            self.beat = 1.0;
            self.beat_cooldown = 0.18;
        }
        self.beat *= (-dt * 5.0).exp();

        // Animation speed follows the music: near-frozen when silent, full speed
        // with loud passages and beat kicks.
        let drive = ((self.level - 0.06) / 0.40).clamp(0.0, 1.0);
        let flow = 0.10 + drive * 1.5 + self.beat * 0.8;
        self.time += dt * flow;

        if self.wave.len() != frame.waveform.len() {
            self.wave.resize(frame.waveform.len(), 0.0);
        }
        let wave_alpha = 1.0 - (-dt * 30.0).exp();
        for (smoothed, target) in self.wave.iter_mut().zip(frame.waveform.iter()) {
            *smoothed += (target.clamp(-1.0, 1.0) - *smoothed) * wave_alpha;
        }
        if self.bands.len() != bands.len() {
            self.bands.resize(bands.len(), 0.0);
        }
        let band_alpha = 1.0 - (-dt * 20.0).exp();
        for (smoothed, target) in self.bands.iter_mut().zip(bands.iter()) {
            *smoothed += (target.clamp(0.0, 1.0) - *smoothed) * band_alpha;
        }
        dt
    }

    fn render_frame(&mut self, settings: &VisualizerSettings, dt: f32) {
        if self.width == 0 || self.height == 0 {
            return;
        }
        let milk_frame = MilkFrame {
            w: self.width,
            h: self.height,
            aspect: self.width as f32 / self.height as f32,
            dt,
            time: self.time,
            bass: self.bass,
            mid: self.mid,
            treble: self.treble,
            level: self.level,
            beat: self.beat,
            frame_index: self.frame_index,
            wave: &self.wave,
            bands: &self.bands,
            palette: settings.milk_palette,
        };
        match settings.milk_preset {
            MilkPreset::Plasma => render_plasma(&self.front, &mut self.back, &milk_frame),
            MilkPreset::Vortex => render_vortex(&self.front, &mut self.back, &milk_frame),
            MilkPreset::Kaleido => render_kaleido(&self.front, &mut self.back, &milk_frame),
            MilkPreset::Static => render_static(&self.front, &mut self.back, &milk_frame),
            MilkPreset::Reaction => render_reaction(&self.front, &mut self.back, &milk_frame),
            MilkPreset::Ooze => render_ooze(&self.front, &mut self.back, &milk_frame),
            MilkPreset::Tides => render_tides(&self.front, &mut self.back, &milk_frame),
            MilkPreset::Pond => render_pond(&self.front, &mut self.back, &milk_frame),
            MilkPreset::Curve => render_curve(&self.front, &mut self.back, &milk_frame),
            MilkPreset::Drag => render_drag(&self.front, &mut self.back, &milk_frame),
            MilkPreset::Orbs => render_orbs(&self.front, &mut self.back, &milk_frame),
            MilkPreset::Glow => render_glow(&self.front, &mut self.back, &milk_frame),
            MilkPreset::Matrix => render_matrix(&self.front, &mut self.back, &milk_frame),
            MilkPreset::Fractal => render_fractal(&self.front, &mut self.back, &milk_frame),
            MilkPreset::Random => render_plasma(&self.front, &mut self.back, &milk_frame),
        }
        std::mem::swap(&mut self.front, &mut self.back);
    }

    fn present(&mut self, ctx: &egui::Context) -> egui::TextureId {
        let lut = tone_lut();
        let mut pixels = Vec::with_capacity(self.width * self.height);
        for rgb in self.front.chunks_exact(3) {
            pixels.push(Color32::from_rgb(
                tone_u8(lut, rgb[0]),
                tone_u8(lut, rgb[1]),
                tone_u8(lut, rgb[2]),
            ));
        }
        let image = egui::ColorImage::new([self.width, self.height], pixels);
        if let Some(texture) = &mut self.texture {
            texture.set(image, egui::TextureOptions::LINEAR);
            texture.id()
        } else {
            let texture =
                ctx.load_texture("milkdrop-visualizer", image, egui::TextureOptions::LINEAR);
            let id = texture.id();
            self.texture = Some(texture);
            id
        }
    }

    fn gpu_frame(&self, settings: &VisualizerSettings, dt: f32) -> GpuFrame {
        GpuFrame {
            preset: settings.milk_preset,
            palette: settings.milk_palette,
            time: self.time,
            dt,
            bass: self.bass,
            mid: self.mid,
            treble: self.treble,
            level: self.level,
            beat: self.beat,
            frame_index: self.frame_index,
            wave: self.wave.clone(),
            bands: self.bands.clone(),
        }
    }

    #[cfg(test)]
    fn luminance_sum(&self) -> f32 {
        self.front.iter().sum()
    }
}

const TONE_SCALE: f32 = 256.0;
const TONE_MAX: f32 = 6.0;
const TONE_LUT_LEN: usize = (TONE_MAX * TONE_SCALE) as usize + 1;

fn tone_lut() -> &'static [u8; TONE_LUT_LEN] {
    static LUT: std::sync::OnceLock<[u8; TONE_LUT_LEN]> = std::sync::OnceLock::new();
    LUT.get_or_init(|| {
        let mut lut = [0u8; TONE_LUT_LEN];
        for (index, slot) in lut.iter_mut().enumerate() {
            let value = index as f32 / TONE_SCALE;
            *slot = (((value * 1.3) / (1.0 + value * 0.85)).clamp(0.0, 1.0) * 255.0) as u8;
        }
        lut
    })
}

#[inline]
fn tone_u8(lut: &[u8; TONE_LUT_LEN], value: f32) -> u8 {
    let index = (value.clamp(0.0, TONE_MAX) * TONE_SCALE) as usize;
    lut[index.min(TONE_LUT_LEN - 1)]
}

#[inline]
fn fast_sin(x: f32) -> f32 {
    const PI: f32 = std::f32::consts::PI;
    const INV_PI: f32 = std::f32::consts::FRAC_1_PI;
    let k = (x * INV_PI) as i64;
    let p = x - k as f32 * PI;
    let p2 = p * p;
    let s = p
        * (1.0
            + p2 * (-1.0 / 6.0
                + p2 * (1.0 / 120.0
                    + p2 * (-1.0 / 5040.0 + p2 * (1.0 / 362880.0 + p2 * (-1.0 / 39916800.0))))));
    if k & 1 != 0 { -s } else { s }
}

#[inline]
fn fast_cos(x: f32) -> f32 {
    fast_sin(x + std::f32::consts::FRAC_PI_2)
}

#[inline]
fn fast_exp_neg(x: f32) -> f32 {
    let x = x.clamp(0.0, 12.0);
    1.0 / (1.0 + x * (1.0 + x * (0.5 + x * (0.166_666_67 + x * 0.041_666_668))))
}

#[inline]
fn fast_atan2(y: f32, x: f32) -> f32 {
    const PI: f32 = std::f32::consts::PI;
    let abs_y = y.abs() + 1e-6;
    let (r, base) = if x >= 0.0 {
        ((x - abs_y) / (x + abs_y), PI * 0.25)
    } else {
        ((x + abs_y) / (abs_y - x), PI * 0.75)
    };
    let angle = base + r * (0.1963 * r * r - 0.9817);
    if y < 0.0 { -angle } else { angle }
}

fn band_average(bands: &[f32], lo: f32, hi: f32) -> f32 {
    if bands.is_empty() {
        return 0.0;
    }
    let len = bands.len();
    let start = ((lo * len as f32).floor() as usize).min(len - 1);
    let end = ((hi * len as f32).ceil() as usize).clamp(start + 1, len);
    let slice = &bands[start..end];
    (slice.iter().sum::<f32>() / slice.len() as f32).clamp(0.0, 1.0)
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn hash01(x: u32, y: u32) -> f32 {
    let mut h = x
        .wrapping_mul(374_761_393)
        .wrapping_add(y.wrapping_mul(668_265_263));
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    h ^= h >> 16;
    (h & 0x00ff_ffff) as f32 / 16_777_216.0
}

#[inline]
fn frac(value: f32) -> f32 {
    value - value.floor()
}

#[inline]
fn tri_wave(value: f32) -> f32 {
    1.0 - (frac(value) * 2.0 - 1.0).abs()
}

fn render_rows(
    f: &MilkFrame,
    back: &mut [f32],
    row_fn: impl Fn(&MilkFrame, usize, &mut [f32]) + Sync,
) {
    let stride = f.w * 3;
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(8);
    if f.w * f.h < 24_000 || threads <= 1 {
        for (y, row) in back.chunks_mut(stride).enumerate() {
            row_fn(f, y, row);
        }
        return;
    }
    let rows_per_chunk = f.h.div_ceil(threads);
    std::thread::scope(|scope| {
        let mut start = 0;
        for chunk in back.chunks_mut(rows_per_chunk * stride) {
            let row_start = start;
            let row_fn = &row_fn;
            scope.spawn(move || {
                for (offset, row) in chunk.chunks_mut(stride).enumerate() {
                    row_fn(f, row_start + offset, row);
                }
            });
            start += rows_per_chunk;
        }
    });
}

fn render_plasma(front: &[f32], back: &mut [f32], f: &MilkFrame) {
    let t = f.time;
    let decay = (-f.dt * 1.15).exp();
    let zoom = (-f.dt * (0.03 + f.bass * 0.55 + f.beat * 0.55)).exp();
    let angle = f.dt * (0.03 + f.mid * 0.9 + f.beat * 0.35);
    let (sin_a, cos_a) = angle.sin_cos();
    let warp = 0.03 + f.bass * 0.10 + f.beat * 0.06;
    let boost = f.level * 2.2 + f.beat * 0.9;
    render_rows(f, back, move |f, y, row| {
        let py = (y as f32 + 0.5) / f.h as f32 * 2.0 - 1.0;
        for x in 0..f.w {
            let px = ((x as f32 + 0.5) / f.w as f32 * 2.0 - 1.0) * f.aspect;
            let x01 = (x as f32 + 0.5) / f.w as f32;
            let band = f.band_at(x01);
            let wave = f.wave_at(x01);
            let rx = px * cos_a + py * sin_a;
            let ry = -px * sin_a + py * cos_a;
            let sx = rx * zoom
                + fast_sin(ry * 3.1 + t * 0.9 + band * 2.4 + wave * 1.6) * (warp + band * 0.10);
            let sy = ry * zoom + fast_sin(rx * 2.7 - t * 0.7 + band * 1.6) * warp;
            let prev = f.sample(front, sx, sy);

            let r = (px * px + py * py).sqrt();
            let field = ((fast_sin(px * 2.15 + t * 0.75)
                + fast_sin(py * 1.95 - t * 0.62)
                + fast_sin((px + py) * 1.55 + t * 0.48)
                + fast_sin(r * 2.7 - t * 1.5 + f.bass * 2.2 + band * 3.0))
                * 0.25
                + 0.5
                + (band - 0.35) * 0.30)
                .clamp(0.0, 1.0);
            let blobs = smoothstep(0.5, 0.86, field);
            let center = fast_exp_neg(r * r * 1.6) * (0.05 + f.bass * 0.9 + f.beat * 0.85);
            let intensity = (blobs * (0.25 + band * 0.9 + f.level * 0.35) + center) * boost * 0.17;
            let emit = f
                .palette
                .sample(field * 0.62 + t * 0.045 + f.bass * 0.12 + band * 0.22 + wave.abs() * 0.15);
            let index = x * 3;
            row[index] = (prev[0] * decay + emit[0] * intensity).clamp(0.0, 6.0);
            row[index + 1] = (prev[1] * decay + emit[1] * intensity).clamp(0.0, 6.0);
            row[index + 2] = (prev[2] * decay + emit[2] * intensity).clamp(0.0, 6.0);
        }
    });
}

fn render_vortex(front: &[f32], back: &mut [f32], f: &MilkFrame) {
    let t = f.time;
    let decay = (-f.dt * 7.0).exp();
    let zoom = (-f.dt * (0.03 + f.bass * 0.45 + f.beat * 0.7)).exp();
    let spin = f.dt * (0.05 + f.treble * 1.4 + f.beat * 0.9);
    let boost = f.level * 2.2 + f.beat;
    render_rows(f, back, move |f, y, row| {
        let py = (y as f32 + 0.5) / f.h as f32 * 2.0 - 1.0;
        for x in 0..f.w {
            let px = ((x as f32 + 0.5) / f.w as f32 * 2.0 - 1.0) * f.aspect;
            let r2 = px * px + py * py;
            let r = r2.sqrt();
            let a = fast_atan2(py, px);
            let twist = spin + r * f.dt * 0.35;
            let (sin_a, cos_a) = (fast_sin(twist), fast_cos(twist));
            let sx = (px * cos_a + py * sin_a) * zoom;
            let sy = (-px * sin_a + py * cos_a) * zoom;
            let prev = f.sample(front, sx, sy);

            let ring_band = f.band_at((r * 0.55).min(1.0));
            let wave = f.wave_at((a / TAU + 0.5).clamp(0.0, 1.0)).abs();
            let spoke_gate = smoothstep(0.04, 0.2, r);
            let spiral = a * 3.0 * spoke_gate;
            let ring = (fast_sin(r * 11.0 + spiral - t * 4.5 + f.bass * 2.0 + ring_band * 4.0)
                * 0.5
                + 0.5)
                .powi(8);
            let spokes = (fast_sin(a * 6.0 + r * 2.5 + t * 1.2 + wave * 2.5) * 0.5 + 0.5).powi(2)
                * spoke_gate;
            let center = fast_exp_neg(r2 * 6.0) * (0.05 + f.beat * 1.2 + f.bass * 0.5);
            let depth = 1.0 / (1.0 + r2 * 0.2);
            let intensity = (ring * (0.25 + ring_band * 1.0) * (0.55 + spokes * 0.45)
                + spokes * (wave * 0.55 + ring_band * 0.3)
                + center)
                * boost
                * 0.3
                * depth;
            let emit = f
                .palette
                .sample(r * 0.42 - t * 0.09 + a * 0.16 + f.bass * 0.18 + ring_band * 0.25);
            let index = x * 3;
            row[index] = (prev[0] * decay + emit[0] * intensity).clamp(0.0, 6.0);
            row[index + 1] = (prev[1] * decay + emit[1] * intensity).clamp(0.0, 6.0);
            row[index + 2] = (prev[2] * decay + emit[2] * intensity).clamp(0.0, 6.0);
        }
    });
}

fn render_kaleido(front: &[f32], back: &mut [f32], f: &MilkFrame) {
    let t = f.time;
    let half = TAU / 12.0;
    let decay = (-f.dt * 1.0).exp();
    let zoom = (-f.dt * (0.03 + f.bass * 0.5 + f.beat * 0.6)).exp();
    let spin = t * 0.25;
    let boost = f.level * 2.2 + f.beat;
    render_rows(f, back, move |f, y, row| {
        let py = (y as f32 + 0.5) / f.h as f32 * 2.0 - 1.0;
        for x in 0..f.w {
            let px = ((x as f32 + 0.5) / f.w as f32 * 2.0 - 1.0) * f.aspect;
            let r = (px * px + py * py).sqrt();
            let a = fast_atan2(py, px);
            let period = half * 2.0;
            let mut folded = a - ((a * period.recip()) as i32) as f32 * period;
            if folded < 0.0 {
                folded += period;
            }
            if folded > half {
                folded = half * 2.0 - folded;
            }
            let sample_angle = folded + spin;
            let sx = fast_cos(sample_angle) * r * zoom;
            let sy = fast_sin(sample_angle) * r * zoom;
            let prev = f.sample(front, sx, sy);

            let t01 = (folded / half).clamp(0.0, 1.0);
            let wave = f.wave_at(t01).abs();
            let band = f.band_at(t01);
            let rays = (fast_sin(folded * 14.0 + t * 1.2 + band * 2.5) * 0.5 + 0.5).powi(2);
            let rings = (fast_sin(r * 4.2 - t * 1.8 + band * 2.0) * 0.5 + 0.5).powi(4);
            let intensity = (rings * (0.15 + band * 0.9) + rays * (0.10 + wave * 1.3 + band * 0.8))
                * boost
                * 0.15;
            let emit = f
                .palette
                .sample(t01 * 0.55 + r * 0.3 + t * 0.055 + f.beat * 0.08 + band * 0.15);
            let index = x * 3;
            row[index] = (prev[0] * decay + emit[0] * intensity).clamp(0.0, 6.0);
            row[index + 1] = (prev[1] * decay + emit[1] * intensity).clamp(0.0, 6.0);
            row[index + 2] = (prev[2] * decay + emit[2] * intensity).clamp(0.0, 6.0);
        }
    });
}

fn render_static(front: &[f32], back: &mut [f32], f: &MilkFrame) {
    const BLOCK: usize = 4;
    let blocks_w = f.w.div_ceil(BLOCK).max(1);
    let frame_slot = (f.frame_index / 2) as u32;
    let row_slot = (f.frame_index / 3) as u32;
    let global_shift = (hash01(frame_slot, 7) - 0.5) * 0.08;
    let decay = (-f.dt * 1.9).exp();
    let boost = f.level * 1.7 + f.beat * 1.0;
    render_rows(f, back, move |f, y, row| {
        let py = (y as f32 + 0.5) / f.h as f32 * 2.0 - 1.0;
        let by = y / BLOCK;
        let row_jitter =
            (hash01((by as u32).wrapping_mul(2_654_435_761) ^ row_slot, 3) - 0.5) * 0.05;
        for x in 0..f.w {
            let px = ((x as f32 + 0.5) / f.w as f32 * 2.0 - 1.0) * f.aspect;
            let bx = x / BLOCK;
            let noise = hash01(
                (by as u32).wrapping_mul(9_277) ^ (bx as u32).wrapping_mul(26_699),
                frame_slot,
            );
            let band = if f.bands.is_empty() {
                0.0
            } else {
                let index = (bx * f.bands.len() / blocks_w).min(f.bands.len() - 1);
                f.bands[index].clamp(0.0, 1.0)
            };
            let active = noise < (band * 0.95 + f.level * 0.35 + f.beat * 0.3).min(1.0);
            let block_emit = if active {
                (0.25 + noise * 1.25) * boost
            } else {
                0.0
            };
            let wave = f.wave_at(x as f32 / f.w as f32).abs();
            let wave_emit = if wave > 0.32 {
                (wave - 0.32) * 1.8
            } else {
                0.0
            };
            let intensity = (block_emit + wave_emit * 0.8) * 0.16;
            let emit = f.palette.sample(noise * 0.85 + wave * 0.15);
            let prev = f.sample(front, px + global_shift, py + row_jitter);
            let index = x * 3;
            row[index] = (prev[0] * decay + emit[0] * intensity).clamp(0.0, 6.0);
            row[index + 1] = (prev[1] * decay + emit[1] * intensity).clamp(0.0, 6.0);
            row[index + 2] = (prev[2] * decay + emit[2] * intensity).clamp(0.0, 6.0);
        }
    });
}

fn render_reaction(front: &[f32], back: &mut [f32], f: &MilkFrame) {
    let t = f.time;
    let decay = (-f.dt * 0.85).exp();
    let zoom = (-f.dt * (0.02 + f.bass * 0.4 + f.beat * 0.5)).exp();
    let boost = f.level * 2.2 + f.beat * 0.8;
    let step = 2.0 / f.h as f32;
    render_rows(f, back, move |f, y, row| {
        let py = (y as f32 + 0.5) / f.h as f32 * 2.0 - 1.0;
        for x in 0..f.w {
            let px = ((x as f32 + 0.5) / f.w as f32 * 2.0 - 1.0) * f.aspect;
            let x01 = (x as f32 + 0.5) / f.w as f32;
            let band = f.band_at(x01);
            let wave = f.wave_at(x01);
            let qx = px * zoom + wave * 0.22;
            let qy = py * zoom + band * 0.20;
            let c0 = f.sample(front, qx, qy);
            let cx1 = f.sample(front, qx + step, qy);
            let cx2 = f.sample(front, qx - step, qy);
            let cy1 = f.sample(front, qx, qy + step);
            let cy2 = f.sample(front, qx, qy - step);
            let field = fast_sin(qx * 3.1 + fast_sin(qy * 2.3 + t * 0.4) * 1.4 + t * 0.3)
                * fast_sin(qy * 3.7 - fast_sin(qx * 2.8 - t * 0.35) * 1.2 - t * 0.22);
            let spots = smoothstep(0.35, 0.85, field + f.bass * 0.35 + band * 0.55);
            let intensity = spots * boost * 0.13;
            let emit = f.palette.sample(field * 0.5 + t * 0.04 + band * 0.25);
            let index = x * 3;
            for channel in 0..3 {
                let blurred =
                    (c0[channel] * 2.0 + cx1[channel] + cx2[channel] + cy1[channel] + cy2[channel])
                        / 6.0;
                row[index + channel] =
                    (blurred * decay + emit[channel] * intensity).clamp(0.0, 6.0);
            }
        }
    });
}

fn render_ooze(front: &[f32], back: &mut [f32], f: &MilkFrame) {
    let t = f.time;
    let decay = (-f.dt * 2.6).exp();
    let boost = f.level * 2.2 + f.beat * 0.7;
    let dt = f.dt;
    render_rows(f, back, move |f, y, row| {
        let py = (y as f32 + 0.5) / f.h as f32 * 2.0 - 1.0;
        for x in 0..f.w {
            let px = ((x as f32 + 0.5) / f.w as f32 * 2.0 - 1.0) * f.aspect;
            let x01 = (x as f32 + 0.5) / f.w as f32;
            let band = f.band_at(x01);
            let wave = f.wave_at(x01).abs();
            let speed = (0.10 + 0.30 * fast_sin(px * 2.3 + t * 0.45)).max(0.05)
                + f.bass * 0.7
                + band * 0.9
                + f.beat * 0.5;
            let sx = px
                + fast_sin(py * 4.0 + t * 0.6 + wave * 2.0) * (0.03 + band * 0.08)
                + fast_sin(px * 3.6 + t * 0.7) * (0.04 + f.bass * 0.05 + band * 0.06);
            let sy = py + dt * speed;
            let prev = f.sample(front, sx, sy);

            let stream =
                (fast_sin(px * 6.0 + fast_sin(py * 2.4 + t * 0.5) * 0.9) * 0.5 + 0.5).powi(4);
            let bead =
                (fast_sin(py * 10.0 + t * 1.1 + fast_sin(px * 3.0) * 1.2) * 0.5 + 0.5).powi(12);
            let intensity = (stream * (0.20 + band * 0.9)
                + bead * (0.25 + wave * 1.1)
                + wave * (0.10 + band * 0.35))
                * boost
                * 0.16;
            let emit = f
                .palette
                .sample(py * 0.35 + px * 0.15 + t * 0.06 + band * 0.18);
            let index = x * 3;
            row[index] = (prev[0] * decay + emit[0] * intensity).clamp(0.0, 6.0);
            row[index + 1] = (prev[1] * decay + emit[1] * intensity).clamp(0.0, 6.0);
            row[index + 2] = (prev[2] * decay + emit[2] * intensity).clamp(0.0, 6.0);
        }
    });
}

fn render_tides(front: &[f32], back: &mut [f32], f: &MilkFrame) {
    let t = f.time;
    let decay = (-f.dt * 1.35).exp();
    let zoom = (-f.dt * (0.02 + f.bass * 0.25 + f.beat * 0.4)).exp();
    let boost = f.level * 2.2 + f.beat * 0.7;
    render_rows(f, back, move |f, y, row| {
        let py = (y as f32 + 0.5) / f.h as f32 * 2.0 - 1.0;
        for x in 0..f.w {
            let px = ((x as f32 + 0.5) / f.w as f32 * 2.0 - 1.0) * f.aspect;
            let x01 = (x as f32 + 0.5) / f.w as f32;
            let band = f.band_at(x01);
            let wave = f.wave_at(x01).abs();
            let wave_x = fast_sin(px * 2.2 + t * 0.85 + wave * 1.5)
                * (0.02 + f.bass * 0.10 + band * 0.12 + wave * 0.10);
            let wave_y = fast_sin(py * 3.1 - t * 0.7 + band * 2.0) * (0.02 + band * 0.06);
            let prev = f.sample(front, (px + wave_y) * zoom, (py + wave_x) * zoom);

            let field = fast_sin(px * 1.8 + fast_sin(py * 2.1 + t * 0.5) * 1.3 + t * 0.4) * 0.5
                + fast_sin(py * 2.6 - t * 0.33 + px * 0.8) * 0.5;
            let foam = smoothstep(0.55, 0.92, field * 0.5 + 0.5 + band * 0.25);
            let crest = (field * 0.5 + 0.5).powi(6);
            let intensity =
                (foam * (0.25 + band * 0.9) + crest * (0.15 + wave * 0.8) + wave * foam * 0.5)
                    * boost
                    * 0.14;
            let emit = f
                .palette
                .sample(field * 0.3 + py * 0.12 + t * 0.035 + band * 0.2);
            let index = x * 3;
            row[index] = (prev[0] * decay + emit[0] * intensity).clamp(0.0, 6.0);
            row[index + 1] = (prev[1] * decay + emit[1] * intensity).clamp(0.0, 6.0);
            row[index + 2] = (prev[2] * decay + emit[2] * intensity).clamp(0.0, 6.0);
        }
    });
}

fn render_pond(front: &[f32], back: &mut [f32], f: &MilkFrame) {
    let t = f.time;
    let decay = (-f.dt * 1.25).exp();
    let zoom = (-f.dt * (0.02 + f.bass * 0.3 + f.beat * 0.5)).exp();
    let boost = f.level * 2.2 + f.beat * 0.7;
    let cx = fast_sin(t * 0.5) * f.aspect * 0.35;
    let cy = fast_cos(t * 0.37) * 0.35;
    render_rows(f, back, move |f, y, row| {
        let py = (y as f32 + 0.5) / f.h as f32 * 2.0 - 1.0;
        for x in 0..f.w {
            let px = ((x as f32 + 0.5) / f.w as f32 * 2.0 - 1.0) * f.aspect;
            let x01 = (x as f32 + 0.5) / f.w as f32;
            let band = f.band_at(x01);
            let wave = f.wave_at(x01).abs();
            let dx = px - cx;
            let dy = py - cy;
            let dist = (dx * dx + dy * dy).sqrt();
            let ripple = fast_sin(dist * 16.0 - t * 4.5 + f.bass * 2.5 + band * 3.0)
                * fast_exp_neg(dist * 1.2);
            let bend = ripple * (0.02 + f.mid * 0.05 + band * 0.08 + wave * 0.05) / (dist + 0.0001);
            let prev = f.sample(front, px * zoom + dx * bend, py * zoom + dy * bend);

            let rings = (fast_sin(dist * 14.0 - t * 4.2 + band * 2.5) * 0.5 + 0.5).powi(8)
                * fast_exp_neg(dist * 0.9);
            let blob = smoothstep(
                0.45,
                0.85,
                fast_sin(px * 2.4 + t * 0.6) * fast_sin(py * 2.8 - t * 0.5) * 0.5 + 0.5,
            );
            let intensity = (rings * (0.25 + f.bass * 0.5 + band * 0.9)
                + blob * (0.08 + wave * 0.5 + band * 0.25))
                * boost
                * 0.16;
            let emit = f
                .palette
                .sample(dist * 0.28 - t * 0.05 + blob * 0.22 + band * 0.18);
            let index = x * 3;
            row[index] = (prev[0] * decay + emit[0] * intensity).clamp(0.0, 6.0);
            row[index + 1] = (prev[1] * decay + emit[1] * intensity).clamp(0.0, 6.0);
            row[index + 2] = (prev[2] * decay + emit[2] * intensity).clamp(0.0, 6.0);
        }
    });
}

fn render_curve(front: &[f32], back: &mut [f32], f: &MilkFrame) {
    let t = f.time;
    let decay = (-f.dt * 1.0).exp();
    let boost = f.level * 2.2 + f.beat * 0.7;
    let dt = f.dt;
    render_rows(f, back, move |f, y, row| {
        let py = (y as f32 + 0.5) / f.h as f32 * 2.0 - 1.0;
        for x in 0..f.w {
            let px = ((x as f32 + 0.5) / f.w as f32 * 2.0 - 1.0) * f.aspect;
            let x01 = (x as f32 + 0.5) / f.w as f32;
            let band = f.band_at(x01);
            let wave = f.wave_at(x01).abs();
            let r2 = px * px + py * py;
            let r = r2.sqrt() + 0.0001;
            let twist = dt * (0.03 + f.mid * 0.7 + f.beat * 0.4) * (0.35 + r * 0.65);
            let (sin_a, cos_a) = (fast_sin(twist), fast_cos(twist));
            let rx = px * cos_a + py * sin_a;
            let ry = -px * sin_a + py * cos_a;
            let lens = 1.0 / (1.0 + r2 * (0.20 + f.bass * 0.25 + f.beat * 0.2));
            let zoom = (-dt * (0.02 + f.bass * 0.25 + f.beat * 0.4)).exp();
            let bend = zoom * (0.85 + 0.25 * lens);
            let prev = f.sample(front, rx * bend + wave * 0.15, ry * bend + band * 0.12);

            let angle = fast_atan2(py, px);
            let sweep = fast_sin(r * 9.0 - t * 1.3 + angle * 2.0 + band * 3.0) * 0.5 + 0.5;
            let rings = sweep.powi(10);
            let grid = (fast_sin(px * 4.0 + t * 0.4 + band * 2.0) * fast_sin(py * 4.0 - t * 0.3))
                .clamp(0.0, 1.0)
                .powi(4);
            let intensity =
                (rings * (0.2 + band * 1.1) + grid * (0.15 + wave * 0.9)) * boost * 0.15;
            let emit = f
                .palette
                .sample(r * 0.3 + angle * 0.08 + t * 0.04 + band * 0.2);
            let index = x * 3;
            row[index] = (prev[0] * decay + emit[0] * intensity).clamp(0.0, 6.0);
            row[index + 1] = (prev[1] * decay + emit[1] * intensity).clamp(0.0, 6.0);
            row[index + 2] = (prev[2] * decay + emit[2] * intensity).clamp(0.0, 6.0);
        }
    });
}

fn render_drag(front: &[f32], back: &mut [f32], f: &MilkFrame) {
    let t = f.time;
    let decay = (-f.dt * 2.2).exp();
    let boost = f.level * 2.2 + f.beat * 0.7;
    let dt = f.dt;
    render_rows(f, back, move |f, y, row| {
        let py = (y as f32 + 0.5) / f.h as f32 * 2.0 - 1.0;
        for x in 0..f.w {
            let px = ((x as f32 + 0.5) / f.w as f32 * 2.0 - 1.0) * f.aspect;
            let x01 = (x as f32 + 0.5) / f.w as f32;
            let band = f.band_at(x01);
            let wave = f.wave_at(x01).abs();
            let row_speed = (0.10
                + 0.55 * fast_sin(py * 5.0 + t * 0.6 + fast_sin(px * 1.5) * 0.8 + wave * 1.5))
            .max(0.05)
                + band * 1.1
                + f.beat * 0.6;
            let sx = px + dt * row_speed * (1.0 + f.bass * 1.3);
            let prev = f.sample(front, sx, py);

            let streak =
                (fast_sin(py * 22.0 + fast_sin(px * 2.2 + t * 0.5) * 2.5 + t * 1.5 + band * 2.0)
                    * 0.5
                    + 0.5)
                    .powi(10);
            let intensity = (streak * (0.15 + wave * 1.0 + band * 0.8)
                + wave * (0.10 + band * 0.4))
                * boost
                * 0.17;
            let emit = f
                .palette
                .sample(py * 0.3 + t * 0.08 + wave * 0.18 + band * 0.12);
            let index = x * 3;
            row[index] = (prev[0] * decay + emit[0] * intensity).clamp(0.0, 6.0);
            row[index + 1] = (prev[1] * decay + emit[1] * intensity).clamp(0.0, 6.0);
            row[index + 2] = (prev[2] * decay + emit[2] * intensity).clamp(0.0, 6.0);
        }
    });
}

fn render_orbs(front: &[f32], back: &mut [f32], f: &MilkFrame) {
    let t = f.time;
    let decay = (-f.dt * 2.2).exp();
    let intensity = (f.level * 1.9 + f.beat * 0.6) * 0.32;
    let orbs: [(f32, f32, f32, [f32; 3], f32); 8] = std::array::from_fn(|index| {
        let fi = index as f32;
        let vx = 0.24 + frac(fi * 0.137 + 0.11) * 0.32;
        let vy = 0.20 + frac(fi * 0.311 + 0.43) * 0.34;
        let ox = frac(fi * 0.618 + 0.07);
        let oy = frac(fi * 0.414 + 0.53);
        let hue = frac(fi * 0.193 + 0.21);
        let base_radius = 0.055 + frac(fi * 0.271 + 0.33) * 0.035;
        let band = f.band_at(fi / 7.0);
        let cx = (tri_wave(t * (vx + band * 0.25) + ox) * 2.0 - 1.0) * f.aspect * 0.9;
        let cy = (tri_wave(t * (vy + band * 0.20) + oy) * 2.0 - 1.0) * 0.9;
        let radius = (base_radius + f.bass * 0.045 + f.beat * 0.035 + band * 0.055).max(0.02);
        let color = f.palette.sample(hue + t * 0.02 + band * 0.1);
        (cx, cy, radius, color, band)
    });
    render_rows(f, back, move |f, y, row| {
        let py = (y as f32 + 0.5) / f.h as f32 * 2.0 - 1.0;
        for x in 0..f.w {
            let px = ((x as f32 + 0.5) / f.w as f32 * 2.0 - 1.0) * f.aspect;
            let prev = f.sample(front, px, py);
            let mut emit = [0.0f32; 3];
            for &(cx, cy, radius, color, band) in &orbs {
                let dx = px - cx;
                let dy = py - cy;
                let dist2 = dx * dx + dy * dy;
                let glow = fast_exp_neg(dist2 * 2.6 / (radius * radius));
                let core = 1.0 - smoothstep(radius * 0.35, radius, dist2.sqrt());
                let weight = (glow * 0.3 + core * 0.85) * (0.25 + band * 1.15);
                emit[0] += color[0] * weight;
                emit[1] += color[1] * weight;
                emit[2] += color[2] * weight;
            }
            let index = x * 3;
            row[index] = (prev[0] * decay + emit[0] * intensity).clamp(0.0, 6.0);
            row[index + 1] = (prev[1] * decay + emit[1] * intensity).clamp(0.0, 6.0);
            row[index + 2] = (prev[2] * decay + emit[2] * intensity).clamp(0.0, 6.0);
        }
    });
}

fn segment_distance(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let bax = ax - bx;
    let bay = ay - by;
    let pax = px - bx;
    let pay = py - by;
    let denom = bax * bax + bay * bay;
    let h = if denom > 1e-6 {
        ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dx = pax - bax * h;
    let dy = pay - bay * h;
    (dx * dx + dy * dy).sqrt()
}

fn render_glow(front: &[f32], back: &mut [f32], f: &MilkFrame) {
    let t = f.time;
    let decay = (-f.dt * 1.5).exp();
    let intensity = (f.level * 2.0 + f.beat * 0.7) * 0.26;
    let sticks: [(f32, f32, f32, f32, [f32; 3], f32); 6] = std::array::from_fn(|index| {
        let fi = index as f32;
        let band = f.band_at(fi / 5.0);
        let cx = fast_sin(t * (0.21 + 0.05 * frac(fi * 0.3)) + fi * 1.7) * f.aspect * 0.32;
        let cy = fast_cos(t * (0.27 + 0.04 * frac(fi * 0.43)) + fi * 2.3) * 0.32;
        let angle = t * (0.35 + 0.25 * frac(fi * 0.57)) + fi * 0.9 + f.mid * 0.8 + band * 1.2;
        let length = 0.18 + 0.22 * frac(fi * 0.71) + f.treble * 0.25 + band * 0.45 + f.beat * 0.15;
        let dx = fast_cos(angle) * length;
        let dy = fast_sin(angle) * length;
        let color = f
            .palette
            .sample(frac(fi * 0.17 + 0.1 + t * 0.015) + band * 0.12);
        (cx + dx, cy + dy, cx - dx, cy - dy, color, band)
    });
    render_rows(f, back, move |f, y, row| {
        let py = (y as f32 + 0.5) / f.h as f32 * 2.0 - 1.0;
        for x in 0..f.w {
            let px = ((x as f32 + 0.5) / f.w as f32 * 2.0 - 1.0) * f.aspect;
            let prev = f.sample(front, px, py);
            let mut emit = [0.0f32; 3];
            for &(ax, ay, bx, by, color, band) in &sticks {
                let dist = segment_distance(px, py, ax, ay, bx, by);
                let glow = fast_exp_neg(dist * dist * 70.0);
                let core = 1.0 - smoothstep(0.0, 0.035, dist);
                let weight = (glow * 0.4 + core * 0.75) * (0.25 + band * 1.15);
                emit[0] += color[0] * weight;
                emit[1] += color[1] * weight;
                emit[2] += color[2] * weight;
            }
            let index = x * 3;
            row[index] = (prev[0] * decay + emit[0] * intensity).clamp(0.0, 6.0);
            row[index + 1] = (prev[1] * decay + emit[1] * intensity).clamp(0.0, 6.0);
            row[index + 2] = (prev[2] * decay + emit[2] * intensity).clamp(0.0, 6.0);
        }
    });
}

fn render_matrix(front: &[f32], back: &mut [f32], f: &MilkFrame) {
    let t = f.time;
    let decay = (-f.dt * 2.8).exp();
    let boost = f.level * 1.9 + f.beat * 0.8;
    let cols = 18.0f32;
    render_rows(f, back, move |f, y, row| {
        let py = (y as f32 + 0.5) / f.h as f32 * 2.0 - 1.0;
        let vt = 0.5 - py * 0.5;
        let cell_row = (vt * 28.0).floor().max(0.0);
        let cell_v = (cell_row + 0.5) / 28.0;
        let cell_u = cell_row as u32;
        for x in 0..f.w {
            let px = ((x as f32 + 0.5) / f.w as f32 * 2.0 - 1.0) * f.aspect;
            let uv_x = (px / (2.0 * f.aspect) + 0.5).clamp(0.0, 1.0);
            let ci = (uv_x * cols).floor().min(cols - 1.0);
            let in_col = frac(uv_x * cols);
            let ci_u = ci as u32;
            let band = if f.bands.is_empty() {
                0.0
            } else {
                let index = ((ci as usize) * f.bands.len() / cols as usize).min(f.bands.len() - 1);
                f.bands[index].clamp(0.0, 1.0)
            };
            let speed = 0.15 + hash01(ci_u, 11) * 0.4 + f.mid * 0.5 + band * 1.3;
            let fall = frac(t * speed * 0.22 + hash01(ci_u, 23)) * 1.5 - 0.25;
            let d = fall - cell_v;
            let trail = if (0.0..0.65).contains(&d) {
                (1.0 - d / 0.65).powi(2)
            } else {
                0.0
            };
            let head = if (0.0..0.06).contains(&d) { 1.0 } else { 0.0 };
            let gate = hash01(
                ci_u.wrapping_mul(73_856_093) ^ cell_u.wrapping_mul(19_349_663),
                3,
            );
            let cell_on = if gate > 0.3 { 1.0 } else { 0.0 };
            let gap = if in_col > 0.16 && in_col < 0.84 {
                1.0
            } else {
                0.0
            };
            let intensity =
                ((trail * (0.15 + band * 1.3) + head * (0.3 + band * 1.2)) * cell_on * gap)
                    * boost
                    * 0.34;
            let emit = f
                .palette
                .sample(0.15 + ci * 0.043 + d.max(0.0) * 0.35 + band * 0.15);
            let prev = f.sample(front, px, py);
            let index = x * 3;
            row[index] = (prev[0] * decay + emit[0] * intensity).clamp(0.0, 6.0);
            row[index + 1] = (prev[1] * decay + emit[1] * intensity).clamp(0.0, 6.0);
            row[index + 2] = (prev[2] * decay + emit[2] * intensity).clamp(0.0, 6.0);
        }
    });
}

fn render_fractal(front: &[f32], back: &mut [f32], f: &MilkFrame) {
    let t = f.time;
    let decay = (-f.dt * 1.5).exp();
    let boost = f.level * 2.2 + f.beat * 0.7;
    let cx = 0.36 + 0.08 * fast_sin(t * 0.23) + (f.bass - 0.3) * 0.12 + f.beat * 0.06;
    let cy = 0.42 * fast_cos(t * 0.19) - 0.12 + (f.mid - 0.3) * 0.12;
    let rot = t * 0.06;
    let (sin_r, cos_r) = (fast_sin(rot), fast_cos(rot));
    let scale = (1.45 - f.bass * 0.35 - f.beat * 0.25).max(0.9);
    render_rows(f, back, move |f, y, row| {
        let py = (y as f32 + 0.5) / f.h as f32 * 2.0 - 1.0;
        for x in 0..f.w {
            let px = ((x as f32 + 0.5) / f.w as f32 * 2.0 - 1.0) * f.aspect;
            let x01 = (x as f32 + 0.5) / f.w as f32;
            let band = f.band_at(x01);
            let wave = f.wave_at(x01);
            let mut zx = (px * cos_r + py * sin_r) / scale + wave * 0.22;
            let mut zy = (-px * sin_r + py * cos_r) / scale + band * 0.20;
            let mut trap = 1.0f32;
            let mut orbit = 0.0f32;
            let mut escaped = 10.0f32;
            for iter in 0..10 {
                let nx = zx * zx - zy * zy + cx;
                let ny = 2.0 * zx * zy + cy;
                zx = nx;
                zy = ny;
                let magnitude = zx * zx + zy * zy;
                trap = trap.min((zx * zy).abs());
                orbit += 1.0 / (1.0 + magnitude);
                if magnitude > 16.0 {
                    escaped = (iter + 1) as f32;
                    break;
                }
            }
            let smooth = escaped / 10.0;
            let filaments = 1.0 - smoothstep(0.0, 0.16, trap);
            let intensity =
                (filaments * 0.7 + (orbit / 10.0).min(1.0) * 0.5 + smooth * (1.0 - smooth) * 2.0)
                    * (0.35 + band * 1.0 + f.level * 0.5)
                    * boost
                    * 0.16;
            let emit = f
                .palette
                .sample(0.12 + smooth * 0.5 + trap * 0.1 + t * 0.03 + band * 0.2);
            let prev = f.sample(front, px, py);
            let index = x * 3;
            row[index] = (prev[0] * decay + emit[0] * intensity).clamp(0.0, 6.0);
            row[index + 1] = (prev[1] * decay + emit[1] * intensity).clamp(0.0, 6.0);
            row[index + 2] = (prev[2] * decay + emit[2] * intensity).clamp(0.0, 6.0);
        }
    });
}

/// Internal render size for the Milkdrop feedback buffer: scales with the
/// viewport for sharper animation in large windows while capping the pixel
/// count so the CPU renderer keeps its frame rate.
fn milk_render_size(bounds: Rect) -> (usize, usize) {
    const MAX_PIXELS: f32 = 420_000.0;
    let aspect = (bounds.width() / bounds.height().max(1.0)).clamp(0.25, 6.0);
    let desired_height = (bounds.height() / 2.0).round() as usize;
    let budget_height = (MAX_PIXELS / aspect).sqrt() as usize;
    let height = desired_height.clamp(MILK_RENDER_HEIGHT, budget_height.max(MILK_RENDER_HEIGHT));
    let width = ((height as f32 * aspect).round() as usize).max(32);
    (width, height)
}

/// Paints the Milkdrop-style feedback visualizer inside `bounds`.
pub fn paint_milkdrop(
    painter: &egui::Painter,
    bounds: Rect,
    runtime: &mut VisualizerRuntime,
    settings: &VisualizerSettings,
    frame: &VizFrame,
    now: Instant,
    fps: u32,
) {
    painter.rect_filled(bounds, 2.0, Color32::BLACK);
    if bounds.width() < 8.0 || bounds.height() < 8.0 {
        return;
    }
    let (width, height) = milk_render_size(bounds);
    let milk = &mut runtime.milk;
    let size_changed = milk.width != width || milk.height != height;
    let look_changed = milk.last_look != Some((settings.milk_preset, settings.milk_palette));
    let due = milk
        .last_present
        .is_none_or(|last| now.saturating_duration_since(last) >= fps_interval(fps))
        || size_changed
        || look_changed;
    let use_gpu = !milk.gpu.is_failed();
    if due {
        let dt = milk.advance(frame, settings, now, width, height);
        if use_gpu {
            milk.gpu.submit(milk.gpu_frame(settings, dt));
        } else {
            milk.render_frame(settings, dt);
            milk.present(painter.ctx());
        }
        milk.last_present = Some(now);
    }
    if use_gpu {
        painter.add(Shape::Callback(milk.gpu.callback(bounds)));
    } else if let Some(texture) = &milk.texture {
        painter.image(
            texture.id(),
            bounds,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    }
    painter.rect_stroke(
        bounds,
        2.0,
        egui::Stroke::new(1.0, Color32::from_rgb(10, 12, 16)),
        egui::StrokeKind::Inside,
    );
}

fn resample(source: &[f32], output: &mut [f32]) {
    if source.is_empty() {
        output.fill(0.0);
        return;
    }
    let last_source = (source.len() - 1) as f32;
    let last_output = output.len().saturating_sub(1).max(1) as f32;
    for (index, value) in output.iter_mut().enumerate() {
        let position = index as f32 * last_source / last_output;
        let low = position.floor() as usize;
        let high = (low + 1).min(source.len() - 1);
        let fraction = position - low as f32;
        *value = source[low] * (1.0 - fraction) + source[high] * fraction;
    }
}

fn shade(color: Color32, factor: f32) -> Color32 {
    let factor = factor.clamp(0.0, 1.5);
    Color32::from_rgb(
        (color.r() as f32 * factor).clamp(0.0, 255.0) as u8,
        (color.g() as f32 * factor).clamp(0.0, 255.0) as u8,
        (color.b() as f32 * factor).clamp(0.0, 255.0) as u8,
    )
}

#[allow(clippy::too_many_arguments)]
fn push_cell(
    shapes: &mut Vec<Shape>,
    bounds: Rect,
    column: usize,
    row: usize,
    cell_w: f32,
    cell_h: f32,
    gap_x: f32,
    gap_y: f32,
    color: Color32,
) {
    if column >= VIZ_COLUMNS || row >= VIZ_ROWS {
        return;
    }
    let left = bounds.left() + column as f32 * cell_w + gap_x;
    let right = bounds.left() + (column + 1) as f32 * cell_w - gap_x;
    let bottom = bounds.bottom() - row as f32 * cell_h - gap_y;
    let top = bounds.bottom() - (row + 1) as f32 * cell_h + gap_y;
    if right > left && bottom > top {
        shapes.push(Shape::rect_filled(
            Rect::from_min_max(pos2(left, top), pos2(right, bottom)),
            0.0,
            color,
        ));
    }
}

fn scope_color(palette: &VizPalette, row: usize) -> Color32 {
    let center = (VIZ_ROWS as f32 - 1.0) / 2.0;
    let distance = (row as f32 - center).abs() / center.max(1.0);
    let index = (distance * 4.0).round().clamp(0.0, 4.0) as usize;
    palette.scope[index]
}

/// Paints the Winamp-style visualizer inside `bounds`.
pub fn paint_visualizer(
    painter: &egui::Painter,
    bounds: Rect,
    runtime: &VisualizerRuntime,
    settings: &VisualizerSettings,
    time: f64,
) {
    let palette = settings.palette.palette();
    painter.rect_filled(bounds, 2.0, palette.background);
    if bounds.width() < 8.0 || bounds.height() < 8.0 {
        return;
    }
    painter.rect_stroke(
        bounds,
        2.0,
        egui::Stroke::new(1.0, Color32::from_rgb(10, 12, 16)),
        egui::StrokeKind::Inside,
    );

    let cell_w = bounds.width() / VIZ_COLUMNS as f32;
    let cell_h = bounds.height() / VIZ_ROWS as f32;
    let mut shapes: Vec<Shape> = Vec::with_capacity(2048);

    let dot = (cell_w.min(cell_h) * 0.32).clamp(1.0, 2.0);
    for column in (0..VIZ_COLUMNS).step_by(2) {
        for row_from_top in (1..VIZ_ROWS).step_by(2) {
            let center = pos2(
                bounds.left() + (column as f32 + 0.5) * cell_w,
                bounds.top() + (row_from_top as f32 + 0.5) * cell_h,
            );
            shapes.push(Shape::rect_filled(
                Rect::from_center_size(center, vec2(dot, dot)),
                0.0,
                palette.grid,
            ));
        }
    }

    match settings.mode {
        VizMode::Off | VizMode::Random => {}
        VizMode::Spectrum => {
            paint_spectrum(
                &mut shapes,
                bounds,
                runtime,
                settings,
                palette,
                time,
                cell_w,
                cell_h,
            );
        }
        VizMode::Oscilloscope => {
            paint_oscilloscope(
                &mut shapes,
                bounds,
                runtime,
                settings,
                palette,
                cell_w,
                cell_h,
            );
        }
    }

    painter.extend(shapes);
}

#[allow(clippy::too_many_arguments)]
fn paint_spectrum(
    shapes: &mut Vec<Shape>,
    bounds: Rect,
    runtime: &VisualizerRuntime,
    settings: &VisualizerSettings,
    palette: &VizPalette,
    time: f64,
    cell_w: f32,
    cell_h: f32,
) {
    let gap_x = (cell_w * 0.12).clamp(0.5, 1.4);
    let gap_y = (cell_h * 0.10).clamp(0.4, 1.0);
    let wide = matches!(settings.bandwidth, VizBandwidth::Wide);

    for column in 0..VIZ_COLUMNS {
        // Wide bandwidth mirrors Winamp's 3-bar clusters separated by one column.
        if wide && column % 4 == 3 {
            continue;
        }
        let value = runtime.bars[column].clamp(0.0, 1.0);
        let units = (value * VIZ_ROWS as f32)
            .round()
            .clamp(0.0, VIZ_ROWS as f32) as usize;
        let flicker = if matches!(settings.coloring, VizColoring::Fire) {
            0.86 + 0.14 * ((time * 10.0 + column as f64 * 0.71).sin() as f32 * 0.5 + 0.5)
        } else {
            1.0
        };

        match settings.coloring {
            VizColoring::Normal | VizColoring::Random => {
                for row in 0..units {
                    let color = palette.spectrum[VIZ_ROWS - 1 - row];
                    push_cell(
                        shapes, bounds, column, row, cell_w, cell_h, gap_x, gap_y, color,
                    );
                }
            }
            VizColoring::Fire => {
                let tip = units.saturating_sub(1) as f32;
                for row in 0..units {
                    let fraction = if tip <= 0.0 { 1.0 } else { row as f32 / tip };
                    let index = ((1.0 - fraction) * (VIZ_ROWS - 1) as f32).round() as usize;
                    let color = shade(palette.spectrum[index.min(VIZ_ROWS - 1)], flicker);
                    push_cell(
                        shapes, bounds, column, row, cell_w, cell_h, gap_x, gap_y, color,
                    );
                }
            }
            VizColoring::Line => {
                let center_x = bounds.left() + (column as f32 + 0.5) * cell_w;
                let half_width = (cell_w * 0.14).clamp(0.75, 1.6);
                for row in 0..units {
                    let color = palette.spectrum[VIZ_ROWS - 1 - row];
                    let bottom = bounds.bottom() - row as f32 * cell_h;
                    let top = bounds.bottom() - (row + 1) as f32 * cell_h;
                    shapes.push(Shape::rect_filled(
                        Rect::from_min_max(
                            pos2(center_x - half_width, top),
                            pos2(center_x + half_width, bottom),
                        ),
                        0.0,
                        color,
                    ));
                }
            }
        }

        if settings.peaks {
            let peak_units =
                (runtime.peaks[column].clamp(0.0, 1.0) * VIZ_ROWS as f32).round() as usize;
            if peak_units >= 1 {
                let row = (peak_units - 1).min(VIZ_ROWS - 1);
                if matches!(settings.coloring, VizColoring::Line) {
                    let center_x = bounds.left() + (column as f32 + 0.5) * cell_w;
                    let half_width = (cell_w * 0.30).clamp(1.0, 2.5);
                    let center_y = bounds.bottom() - (row as f32 + 0.5) * cell_h;
                    let half_height = (cell_h * 0.22).clamp(1.0, 2.0);
                    shapes.push(Shape::rect_filled(
                        Rect::from_min_max(
                            pos2(center_x - half_width, center_y - half_height),
                            pos2(center_x + half_width, center_y + half_height),
                        ),
                        0.0,
                        palette.peak,
                    ));
                } else {
                    push_cell(
                        shapes,
                        bounds,
                        column,
                        row,
                        cell_w,
                        cell_h,
                        gap_x * 2.0,
                        gap_y * 1.5,
                        palette.peak,
                    );
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_oscilloscope(
    shapes: &mut Vec<Shape>,
    bounds: Rect,
    runtime: &VisualizerRuntime,
    settings: &VisualizerSettings,
    palette: &VizPalette,
    cell_w: f32,
    cell_h: f32,
) {
    let mut samples = [0.0_f32; VIZ_COLUMNS];
    resample(&runtime.wave, &mut samples);

    let gap_x = (cell_w * 0.08).clamp(0.3, 1.0);
    let dot_gap_y = (cell_h * 0.16).clamp(0.5, 1.4);
    let mut previous_row: Option<usize> = None;

    for (column, &sample) in samples.iter().enumerate() {
        let row = ((sample.clamp(-1.0, 1.0) * 0.5 + 0.5) * (VIZ_ROWS - 1) as f32)
            .round()
            .clamp(0.0, (VIZ_ROWS - 1) as f32) as usize;

        match settings.osc_style {
            VizOscStyle::Lines | VizOscStyle::Random => {
                let (low, high) = match previous_row {
                    Some(previous) if previous < row => (previous, row),
                    Some(previous) => (row, previous),
                    None => (row, row),
                };
                for span_row in low..=high {
                    push_cell(
                        shapes,
                        bounds,
                        column,
                        span_row,
                        cell_w,
                        cell_h,
                        gap_x,
                        0.0,
                        scope_color(palette, span_row),
                    );
                }
            }
            VizOscStyle::Solid => {
                let center_low = 7;
                let center_high = 8;
                let low = row.min(center_low);
                let high = row.max(center_high).min(VIZ_ROWS - 1);
                for span_row in low..=high {
                    push_cell(
                        shapes,
                        bounds,
                        column,
                        span_row,
                        cell_w,
                        cell_h,
                        gap_x,
                        0.0,
                        scope_color(palette, span_row),
                    );
                }
            }
            VizOscStyle::Dots => {
                push_cell(
                    shapes,
                    bounds,
                    column,
                    row,
                    cell_w,
                    cell_h,
                    gap_x,
                    dot_gap_y,
                    scope_color(palette, row),
                );
            }
        }
        previous_row = Some(row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(bands: Vec<f32>, waveform: Vec<f32>) -> VizFrame {
        VizFrame {
            bands,
            waveform,
            peak: 0.0,
        }
    }

    #[test]
    fn palettes_have_full_winamp_color_sets() {
        assert_eq!(PALETTES.len(), VizPaletteId::ALL.len());
        for palette in &PALETTES {
            assert_eq!(palette.spectrum.len(), 16);
            assert_eq!(palette.scope.len(), 5);
        }
    }

    #[test]
    fn cycle_enums_wrap_around() {
        let mut mode = VizMode::Spectrum;
        for _ in 0..3 {
            mode = mode.next();
        }
        assert_eq!(mode, VizMode::Spectrum);

        let mut palette = VizPaletteId::Classic;
        for _ in 0..VizPaletteId::ALL.len() {
            palette = palette.next();
        }
        assert_eq!(palette, VizPaletteId::Classic);

        let mut coloring = VizColoring::Normal;
        for _ in 0..3 {
            coloring = coloring.next();
        }
        assert_eq!(coloring, VizColoring::Normal);
    }

    #[test]
    fn bars_snap_up_and_fall_smoothly() {
        let settings = VisualizerSettings {
            falloff: VizFalloff::Moderate,
            ..VisualizerSettings::default()
        };
        let mut runtime = VisualizerRuntime::default();
        let start = Instant::now();
        let active = frame(vec![1.0; 64], vec![0.0; 128]);
        runtime.advance(&active, &settings, start);
        assert!(runtime.bars.iter().all(|value| *value > 0.99));

        let silent = frame(vec![0.0; 64], vec![0.0; 128]);
        let mut now = start + std::time::Duration::from_millis(16);
        runtime.advance(&silent, &settings, now);
        let fallen = runtime.bars[0];
        assert!(
            fallen < 0.99 && fallen > 0.9,
            "bars should fall gradually: {fallen}"
        );
        for _ in 0..200 {
            now += std::time::Duration::from_millis(16);
            runtime.advance(&silent, &settings, now);
        }
        assert!(runtime.bars.iter().all(|value| *value < 0.01));
        assert!(runtime.peaks.iter().all(|value| *value < 0.01));
    }

    #[test]
    fn peaks_lag_behind_falling_bars() {
        let settings = VisualizerSettings::default();
        let mut runtime = VisualizerRuntime::default();
        let start = Instant::now();
        runtime.advance(&frame(vec![0.8; 64], vec![]), &settings, start);
        let peak = runtime.peaks[0];
        let silent = frame(vec![0.0; 64], vec![]);
        runtime.advance(
            &silent,
            &settings,
            start + std::time::Duration::from_millis(16),
        );
        assert!(runtime.bars[0] < peak);
        assert!(runtime.peaks[0] <= peak);
        assert!(runtime.peaks[0] > runtime.bars[0]);
    }

    #[test]
    fn wide_bandwidth_groups_neighboring_columns() {
        let settings = VisualizerSettings {
            bandwidth: VizBandwidth::Wide,
            ..VisualizerSettings::default()
        };
        let mut runtime = VisualizerRuntime::default();
        let mut bands = vec![0.0; 64];
        bands[0] = 1.0;
        runtime.advance(&frame(bands, vec![]), &settings, Instant::now());
        // First four columns share the averaged group height.
        assert!(runtime.bars[0] > 0.0);
        assert!((runtime.bars[0] - runtime.bars[3]).abs() < 0.001);
    }

    #[test]
    fn waveform_smoothing_moves_towards_new_samples() {
        let settings = VisualizerSettings::default();
        let mut runtime = VisualizerRuntime::default();
        let start = Instant::now();
        runtime.advance(&frame(vec![], vec![1.0; 128]), &settings, start);
        let first = runtime.wave[0];
        assert!(first > 0.0 && first < 1.0);
        runtime.advance(
            &frame(vec![], vec![1.0; 128]),
            &settings,
            start + std::time::Duration::from_millis(16),
        );
        assert!(runtime.wave[0] > first);
    }

    #[test]
    fn settings_roundtrip_through_json() {
        let settings = VisualizerSettings {
            engine: VizEngine::Winamp,
            mode: VizMode::Oscilloscope,
            palette: VizPaletteId::Neon,
            coloring: VizColoring::Fire,
            osc_style: VizOscStyle::Dots,
            bandwidth: VizBandwidth::Thin,
            peaks: false,
            falloff: VizFalloff::Faster,
            peak_falloff: VizFalloff::Slower,
            milk_preset: MilkPreset::Vortex,
            milk_palette: MilkPaletteId::Sunset,
            fps_widget: 15,
            fps_window: 30,
        };
        let encoded = serde_json::to_string(&settings).expect("serialize");
        let decoded: VisualizerSettings = serde_json::from_str(&encoded).expect("deserialize");
        assert_eq!(decoded, settings);
    }

    #[test]
    fn visualizer_fps_defaults_and_clamps_interval() {
        let defaults = VisualizerSettings::default();
        assert_eq!(defaults.fps_widget, 24);
        assert_eq!(defaults.fps_window, 60);
        assert_eq!(
            defaults.widget_frame_interval(),
            Duration::from_secs_f32(1.0 / 24.0)
        );
        assert_eq!(
            defaults.window_frame_interval(),
            Duration::from_secs_f32(1.0 / 60.0)
        );

        let legacy: VisualizerSettings =
            serde_json::from_str(r#"{"peaks":false}"#).expect("deserialize legacy settings");
        assert_eq!(legacy.fps_widget, 24);
        assert_eq!(legacy.fps_window, 60);
        assert!(!legacy.peaks);

        let clamped = VisualizerSettings {
            fps_widget: 0,
            fps_window: 10_000,
            ..VisualizerSettings::default()
        };
        assert_eq!(clamped.widget_frame_interval(), Duration::from_secs(1));
        assert_eq!(
            clamped.window_frame_interval(),
            Duration::from_secs_f32(1.0 / 144.0)
        );
    }

    #[test]
    fn milk_presets_and_palettes_cycle_and_sample() {
        let mut preset = MilkPreset::Plasma;
        for _ in 0..MilkPreset::ALL.len() {
            preset = preset.next();
        }
        assert_eq!(preset, MilkPreset::Plasma);

        let mut palette = MilkPaletteId::Aurora;
        for _ in 0..MilkPaletteId::ALL.len() {
            palette = palette.next();
        }
        assert_eq!(palette, MilkPaletteId::Aurora);

        for palette in MilkPaletteId::ALL {
            for phase in [0.0, 0.25, 0.5, 0.75, 1.0, 1.5, -0.3] {
                let color = palette.sample(phase);
                assert!(
                    color.iter().all(|channel| (0.0..=1.0).contains(channel)),
                    "{palette:?} produced out-of-range color {color:?} at phase {phase}"
                );
            }
        }
    }

    #[test]
    fn milk_renderer_produces_visuals_for_every_preset() {
        for preset in MilkPreset::ALL {
            let settings = VisualizerSettings {
                milk_preset: preset,
                milk_palette: MilkPaletteId::Aurora,
                ..VisualizerSettings::default()
            };
            let mut runtime = VisualizerRuntime::default();
            let active = frame(
                vec![0.8; 64],
                (0..128).map(|index| (index as f32 * 0.2).sin()).collect(),
            );
            let start = Instant::now();
            let mut now = start;
            for _ in 0..12 {
                now += std::time::Duration::from_millis(33);
                let dt = runtime
                    .milk
                    .advance(&active, &settings, now, 160, MILK_RENDER_HEIGHT);
                runtime.milk.render_frame(&settings, dt);
            }
            assert!(
                runtime.milk.luminance_sum() > 1.0,
                "preset {preset:?} rendered an almost black frame"
            );
        }
    }

    #[test]
    fn milk_renderer_reacts_to_audio_energy() {
        let settings = VisualizerSettings {
            milk_preset: MilkPreset::Plasma,
            milk_palette: MilkPaletteId::Aurora,
            ..VisualizerSettings::default()
        };
        let run = |input: VizFrame| {
            let mut runtime = VisualizerRuntime::default();
            let start = Instant::now();
            let mut now = start;
            for _ in 0..12 {
                now += std::time::Duration::from_millis(33);
                let dt = runtime
                    .milk
                    .advance(&input, &settings, now, 160, MILK_RENDER_HEIGHT);
                runtime.milk.render_frame(&settings, dt);
            }
            (runtime.milk.luminance_sum(), runtime.milk.time)
        };
        let silent = frame(vec![0.0; 64], vec![0.0; 128]);
        let active = frame(
            vec![0.8; 64],
            (0..128).map(|index| (index as f32 * 0.2).sin()).collect(),
        );
        let (silent_lum, silent_time) = run(silent);
        let (active_lum, active_time) = run(active);
        assert!(
            active_lum > silent_lum * 2.0,
            "active frame {active_lum} should be much brighter than silent {silent_lum}"
        );
        assert!(
            active_time > silent_time * 2.0,
            "animation should run faster with music ({active_time} vs {silent_time})"
        );
        assert!(silent_lum < 5.0, "silence should fade out: {silent_lum}");
    }

    #[test]
    fn milk_render_size_scales_with_viewport_and_caps_pixels() {
        let size =
            |w: f32, h: f32| milk_render_size(Rect::from_min_size(pos2(0.0, 0.0), vec2(w, h)));
        let small = size(300.0, 112.0);
        let medium = size(712.0, 397.0);
        let full = size(1920.0, 1080.0);
        assert_eq!(small.1, MILK_RENDER_HEIGHT);
        assert!(medium.0 > small.0 && medium.1 > small.1);
        assert!(full.1 > medium.1);
        assert!(full.0 * full.1 <= 425_000);
        assert!((full.0 as f32 / full.1 as f32 - 1920.0 / 1080.0).abs() < 0.05);
    }

    #[test]
    fn random_settings_resolve_and_reroll_on_new_track() {
        let random = VisualizerSettings {
            engine: VizEngine::Random,
            mode: VizMode::Random,
            palette: VizPaletteId::Random,
            coloring: VizColoring::Random,
            osc_style: VizOscStyle::Random,
            bandwidth: VizBandwidth::Random,
            milk_preset: MilkPreset::Random,
            milk_palette: MilkPaletteId::Random,
            ..VisualizerSettings::default()
        };
        let mut runtime = VisualizerRuntime::default();

        let first = runtime.effective(&random, Some("track-1"));
        assert!(VizEngine::ALL.contains(&first.engine));
        assert!(first.mode == VizMode::Spectrum || first.mode == VizMode::Oscilloscope);
        assert!(VizPaletteId::ALL.contains(&first.palette));
        assert!(VizColoring::ALL.contains(&first.coloring));
        assert!(VizOscStyle::ALL.contains(&first.osc_style));
        assert!(VizBandwidth::ALL.contains(&first.bandwidth));
        assert!(MilkPreset::ALL.contains(&first.milk_preset));
        assert!(MilkPaletteId::ALL.contains(&first.milk_palette));

        // Repeated frames for the same track keep the same resolved choices.
        assert_eq!(runtime.effective(&random, Some("track-1")), first);

        // A new track re-rolls every random choice to a different value.
        let second = runtime.effective(&random, Some("track-2"));
        assert_ne!(second.engine, first.engine);
        assert_ne!(second.mode, first.mode);
        assert_ne!(second.palette, first.palette);
        assert_ne!(second.coloring, first.coloring);
        assert_ne!(second.osc_style, first.osc_style);
        assert_ne!(second.bandwidth, first.bandwidth);
        assert_ne!(second.milk_preset, first.milk_preset);
        assert_ne!(second.milk_palette, first.milk_palette);

        // Concrete settings are never overridden.
        let concrete = VisualizerSettings {
            engine: VizEngine::Winamp,
            mode: VizMode::Spectrum,
            palette: VizPaletteId::Neon,
            coloring: VizColoring::Normal,
            osc_style: VizOscStyle::Lines,
            bandwidth: VizBandwidth::Wide,
            milk_preset: MilkPreset::Vortex,
            milk_palette: MilkPaletteId::Ocean,
            ..VisualizerSettings::default()
        };
        let mut runtime = VisualizerRuntime::default();
        assert_eq!(runtime.effective(&concrete, Some("track-1")), concrete);
        assert_eq!(runtime.effective(&concrete, Some("track-2")), concrete);
    }

    #[test]
    fn setting_changes_apply_immediately_on_the_same_track() {
        let initial = VisualizerSettings {
            engine: VizEngine::Winamp,
            mode: VizMode::Spectrum,
            palette: VizPaletteId::Classic,
            coloring: VizColoring::Normal,
            osc_style: VizOscStyle::Lines,
            bandwidth: VizBandwidth::Thin,
            milk_preset: MilkPreset::Plasma,
            milk_palette: MilkPaletteId::Aurora,
            ..VisualizerSettings::default()
        };
        let mut runtime = VisualizerRuntime::default();
        assert_eq!(runtime.effective(&initial, Some("track-1")), initial);

        let changed = VisualizerSettings {
            engine: VizEngine::Milkdrop,
            mode: VizMode::Oscilloscope,
            palette: VizPaletteId::Neon,
            milk_preset: MilkPreset::Vortex,
            milk_palette: MilkPaletteId::Fire,
            ..initial
        };
        let applied = runtime.effective(&changed, Some("track-1"));
        assert_eq!(applied.engine, VizEngine::Milkdrop);
        assert_eq!(applied.mode, VizMode::Oscilloscope);
        assert_eq!(applied.palette, VizPaletteId::Neon);
        assert_eq!(applied.milk_preset, MilkPreset::Vortex);
        assert_eq!(applied.milk_palette, MilkPaletteId::Fire);

        // Switching a concrete option to Random picks a concrete value right away,
        // then keeps it stable for the rest of the same track.
        let randomized = VisualizerSettings {
            engine: VizEngine::Random,
            ..changed.clone()
        };
        let picked = runtime.effective(&randomized, Some("track-1"));
        assert!(VizEngine::ALL.contains(&picked.engine));
        assert_eq!(runtime.effective(&randomized, Some("track-1")), picked);
    }

    #[test]
    fn milk_palette_change_resets_feedback_immediately() {
        let mut settings = VisualizerSettings {
            engine: VizEngine::Milkdrop,
            milk_preset: MilkPreset::Plasma,
            milk_palette: MilkPaletteId::Aurora,
            ..VisualizerSettings::default()
        };
        let mut runtime = VisualizerRuntime::default();
        let active = frame(
            vec![0.8; 64],
            (0..128).map(|index| (index as f32 * 0.2).sin()).collect(),
        );
        let mut now = Instant::now();
        for _ in 0..6 {
            now += std::time::Duration::from_millis(33);
            let dt = runtime
                .milk
                .advance(&active, &settings, now, 160, MILK_RENDER_HEIGHT);
            runtime.milk.render_frame(&settings, dt);
        }
        assert!(runtime.milk.luminance_sum() > 0.0);

        settings.milk_palette = MilkPaletteId::Fire;
        now += std::time::Duration::from_millis(33);
        runtime
            .milk
            .advance(&active, &settings, now, 160, MILK_RENDER_HEIGHT);
        assert_eq!(
            runtime.milk.luminance_sum(),
            0.0,
            "palette change should clear the previous feedback frame"
        );
    }
}
