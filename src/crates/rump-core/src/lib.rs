//! Headless core for Rump: audio engine, queue, providers, FFT tap, IPC and HTTP API.
//!
//! This crate intentionally has no GUI dependencies so it can be embedded in the
//! daemon/CLI or driven by any visual frontend over the IPC event stream.

pub mod audio;
pub mod cache;
pub mod charts;
pub mod commands;
pub mod dislikes;
pub mod engine;
pub mod error;
pub mod events;
pub mod history;
pub mod http_api;
pub mod ipc;
pub mod model;
#[cfg(target_os = "linux")]
pub mod mpris;
pub mod paths;
pub mod protocol;
pub mod providers;
pub mod queue;
pub mod settings;
pub mod util;

pub use crate::audio::{AudioConfig, Progress, VizTap};
pub use crate::charts::{
    Chart, ChartEntry, ChartImportOutcome, ChartMatch, ChartSourceInfo, DEFAULT_CHART_LIMIT,
    MAX_CHART_LIMIT,
};
pub use crate::commands::{dispatch, snapshot_json};
pub use crate::dislikes::DislikedTracks;
pub use crate::engine::{Engine, EngineOptions};
pub use crate::error::{Result, RumpError};
pub use crate::events::Event;
pub use crate::history::History;
pub use crate::ipc::{IpcClient, call, call_discard, default_socket_path};
pub use crate::model::{
    AlbumSummary, ArtistSummary, EQUALIZER_BAND_COUNT, EQUALIZER_BAND_FREQS, EQUALIZER_GAIN_MAX_DB,
    EQUALIZER_GAIN_MIN_DB, EqualizerSettings, HistoryEntry, Message, MessageLevel, PlaybackStatus,
    PlayerSnapshot, PlaylistSummary, QueueSnapshot, RepeatMode, SearchResponse, SearchResult,
    SearchResultKind, Station, Track, TrackSource, VIZ_BANDS, VIZ_WAVEFORM_POINTS, VizFrame,
    WaveSummary,
};
pub use crate::paths::Paths;
pub use crate::protocol::{Request, Response, ServerMessage};
pub use crate::providers::{
    LocalProvider, MY_WAVE_STATION, MusicProvider, TokenSource, TokenStore,
    YANDEX_OAUTH_AUTHORIZE_URL, YandexProvider, normalize_token_input,
};
pub use crate::queue::Queue;
pub use crate::settings::{HotkeysSettings, HttpSettings, McpSettings, Settings};
