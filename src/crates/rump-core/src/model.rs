use std::fmt;
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Origin of a track, used to pick the right provider and cache key.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TrackSource {
    Local {
        path: PathBuf,
    },
    Yandex {
        track_id: String,
    },
    Url {
        url: String,
    },
    /// Placeholder for a requested song that no provider can play.
    Unavailable,
}

/// Shared, immutable track payload backing [`Track`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrackData {
    /// Globally unique id, prefixed by source (`ym:`, `local:`, `url:`).
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub artists: Vec<String>,
    #[serde(default)]
    pub artist_id: Option<String>,
    #[serde(default)]
    pub album: Option<String>,
    #[serde(default)]
    pub album_id: Option<String>,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub cover_url: Option<String>,
    pub source: TrackSource,
}

/// A playable track regardless of where it comes from.
///
/// Cloning is O(1): snapshots, queue events and history entries share the same
/// immutable payload instead of duplicating all strings.
#[derive(Clone, PartialEq, Eq)]
pub struct Track(Arc<TrackData>);

impl fmt::Debug for Track {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl Deref for Track {
    type Target = TrackData;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Serialize for Track {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Track {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        TrackData::deserialize(deserializer).map(|data| Self(Arc::new(data)))
    }
}

impl From<TrackData> for Track {
    fn from(data: TrackData) -> Self {
        Self(Arc::new(data))
    }
}

impl Track {
    #[allow(clippy::too_many_arguments)]
    pub fn yandex(
        track_id: impl Into<String>,
        title: impl Into<String>,
        artists: Vec<String>,
        artist_id: Option<String>,
        album: Option<String>,
        album_id: Option<String>,
        duration_ms: u64,
        cover_url: Option<String>,
    ) -> Self {
        let track_id = track_id.into();
        Self::from(TrackData {
            id: format!("ym:{track_id}"),
            title: title.into(),
            artists,
            artist_id,
            album,
            album_id,
            duration_ms,
            cover_url,
            source: TrackSource::Yandex { track_id },
        })
    }

    pub fn local(path: PathBuf, title: impl Into<String>, duration_ms: u64) -> Self {
        Self::from(TrackData {
            id: format!("local:{}", path.display()),
            title: title.into(),
            artists: Vec::new(),
            artist_id: None,
            album: None,
            album_id: None,
            duration_ms,
            cover_url: None,
            source: TrackSource::Local { path },
        })
    }

    pub fn unavailable(title: impl Into<String>, artists: Vec<String>) -> Self {
        let title = title.into();
        let id = format!("unavailable:{}:{}", artists.join(" "), title);
        Self::from(TrackData {
            id,
            title,
            artists,
            artist_id: None,
            album: None,
            album_id: None,
            duration_ms: 0,
            cover_url: None,
            source: TrackSource::Unavailable,
        })
    }

    pub fn is_playable(&self) -> bool {
        !matches!(&self.source, TrackSource::Unavailable)
    }

    pub fn artist_line(&self) -> String {
        if self.artists.is_empty() {
            "Unknown artist".to_string()
        } else {
            self.artists.join(", ")
        }
    }
}

/// High-level playback status shown in snapshots and events.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackStatus {
    #[default]
    Stopped,
    Loading,
    Playing,
    Paused,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum RepeatMode {
    #[default]
    Off,
    All,
    One,
}

impl RepeatMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "off" | "none" => Some(Self::Off),
            "all" | "queue" => Some(Self::All),
            "one" | "track" => Some(Self::One),
            _ => None,
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            Self::Off => Self::All,
            Self::All => Self::One,
            Self::One => Self::Off,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::All => "all",
            Self::One => "one",
        }
    }
}

/// Snapshot of the player state, broadcast as an event and returned by queries.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PlayerSnapshot {
    #[serde(default)]
    pub status: PlaybackStatus,
    #[serde(default)]
    pub track: Option<Track>,
    #[serde(default)]
    pub position_ms: u64,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub volume: u8,
    #[serde(default)]
    pub queue_index: Option<usize>,
    #[serde(default)]
    pub queue_len: usize,
    #[serde(default)]
    pub repeat: RepeatMode,
    #[serde(default)]
    pub shuffle: bool,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub queue_title: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub audio_backend: Option<String>,
    #[serde(default)]
    pub yandex_configured: bool,
    #[serde(default)]
    pub yandex_login_pending: bool,
    /// Yandex track ids currently in the local dislike playlist.
    #[serde(default)]
    pub disliked_track_ids: Vec<String>,
    #[serde(default)]
    pub http_port: Option<u16>,
    #[serde(default)]
    pub equalizer: EqualizerSettings,
    #[serde(default)]
    pub remember_last_played: bool,
    #[serde(default)]
    pub mcp_enabled: bool,
}

pub const EQUALIZER_BAND_COUNT: usize = 10;
pub const EQUALIZER_GAIN_MIN_DB: f32 = -12.0;
pub const EQUALIZER_GAIN_MAX_DB: f32 = 12.0;
/// Classic Winamp 10-band center frequencies (Hz).
pub const EQUALIZER_BAND_FREQS: [f32; EQUALIZER_BAND_COUNT] = [
    60.0, 170.0, 310.0, 600.0, 1000.0, 3000.0, 6000.0, 12000.0, 14000.0, 16000.0,
];

/// Winamp-style 10-band graphic equalizer configuration.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct EqualizerSettings {
    pub enabled: bool,
    pub preamp_db: f32,
    pub bands: Vec<f32>,
}

impl Default for EqualizerSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            preamp_db: 0.0,
            bands: vec![0.0; EQUALIZER_BAND_COUNT],
        }
    }
}

impl EqualizerSettings {
    pub fn flat() -> Self {
        Self::default()
    }

    /// Clamp preamp/band gains to the Winamp range and normalize the band count.
    pub fn clamped(mut self) -> Self {
        self.preamp_db = clamp_eq_gain(self.preamp_db);
        self.bands.resize(EQUALIZER_BAND_COUNT, 0.0);
        self.bands = self.bands.into_iter().map(clamp_eq_gain).collect();
        self
    }
}

fn clamp_eq_gain(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(EQUALIZER_GAIN_MIN_DB, EQUALIZER_GAIN_MAX_DB)
    } else {
        0.0
    }
}

/// Full queue contents.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct QueueSnapshot {
    #[serde(default)]
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub current_index: Option<usize>,
}

/// Visualization frame computed from live PCM samples.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VizFrame {
    /// Logarithmically spaced spectrum bands, normalized to 0..=1.
    pub bands: Vec<f32>,
    /// Downsampled waveform in -1..=1.
    pub waveform: Vec<f32>,
    /// Peak amplitude of the analysis window, 0..=1.
    pub peak: f32,
}

pub const VIZ_BANDS: usize = 64;
pub const VIZ_WAVEFORM_POINTS: usize = 128;

impl Default for VizFrame {
    fn default() -> Self {
        Self {
            bands: vec![0.0; VIZ_BANDS],
            waveform: vec![0.0; VIZ_WAVEFORM_POINTS],
            peak: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SearchResultKind {
    #[default]
    Artist,
    Album,
}

/// Catalog entity returned by search (kept compatible with yaamp's `/search`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SearchResult {
    #[serde(rename = "type")]
    pub kind: SearchResultKind,
    pub id: String,
    pub name: String,
}

/// Combined search response: catalog entities, Yandex tracks, and local tracks.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct SearchResponse {
    #[serde(default)]
    pub catalog: Vec<SearchResult>,
    #[serde(default)]
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub local: Vec<Track>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Station {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlaylistSummary {
    pub uid: String,
    pub kind: String,
    pub title: String,
}

/// Personalized Yandex wave offered by the wheel (`/wheel/new`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WaveSummary {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub seeds: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArtistSummary {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AlbumSummary {
    pub id: String,
    pub title: String,
}

/// One entry in the play history, capped and de-duplicated consecutively.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HistoryEntry {
    pub track: Track,
    pub played_at_ms: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MessageLevel {
    Info,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Message {
    pub level: MessageLevel,
    pub text: String,
}

/// Stream location resolved for a track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamSource {
    Local(PathBuf),
    Remote {
        url: String,
        headers: Vec<(String, String)>,
    },
}
