use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;

use crate::audio::{AudioCommand, AudioConfig, AudioNotice, Progress, VizTap, spawn_audio_worker};
use crate::cache::StreamCache;
use crate::dislikes::DislikedTracks;
use crate::error::{Result, RumpError};
use crate::events::Event;
use crate::history::History;
use crate::model::{
    AlbumSummary, ArtistSummary, EqualizerSettings, Message, MessageLevel, PlaybackStatus,
    PlayerSnapshot, PlaylistSummary, QueueSnapshot, RepeatMode, SearchResponse, Station, Track,
    TrackSource, VizFrame, WaveSummary,
};
use crate::paths::Paths;
use crate::providers::yandex::auth::TokenSource;
use crate::providers::yandex::browser_login;
use crate::providers::yandex_track_id;
use crate::providers::{LocalProvider, MY_WAVE_STATION, MusicProvider, TokenStore, YandexProvider};
use crate::queue::{Queue, ShuffleCursor};
use crate::settings::Settings;

const EVENT_BUFFER: usize = 512;
const VIZ_TICK: Duration = Duration::from_millis(40);
const STATE_TICKS: u32 = 12;
const LOCAL_PLAY_LIMIT: usize = 1000;
const LYRICS_CACHE_LIMIT: usize = 256;
const BROWSER_LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

/// Construction options for the headless engine.
#[derive(Debug, Clone)]
pub struct EngineOptions {
    pub paths: Paths,
    pub audio_device: Option<String>,
    pub force_null_audio: bool,
    /// When set, starts the local HTTP API on this port (`0` picks a free port).
    pub http_port: Option<u16>,
}

impl EngineOptions {
    pub fn new(paths: Paths) -> Self {
        Self {
            paths,
            audio_device: None,
            force_null_audio: false,
            http_port: None,
        }
    }
}

/// User playlist backing the queue, so removals can be saved back to Yandex.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct PlaylistOrigin {
    uid: String,
    kind: String,
}

impl PlaylistOrigin {
    fn new(uid: &str, kind: &str) -> Self {
        Self {
            uid: uid.to_string(),
            kind: kind.to_string(),
        }
    }
}

struct State {
    queue: Queue,
    /// Playlist the queue was loaded from, if any.
    queue_playlist: Option<PlaylistOrigin>,
    /// Playback list for views that play without touching the user queue
    /// (history, search). When `Some`, playback navigation uses this list.
    transient: Option<Queue>,
    status: PlaybackStatus,
    current: Option<Track>,
    volume: u8,
    repeat: RepeatMode,
    shuffle: bool,
    shuffle_cursor: ShuffleCursor,
    source: Option<String>,
    queue_title: Option<String>,
    error: Option<String>,
    audio_backend: Option<String>,
    playback_id: u64,
    radio_generation: u64,
    /// Position to start from when playing a restored, not-yet-loaded track.
    resume_ms: Option<u64>,
}

impl State {
    fn active_list(&self) -> &Queue {
        self.transient.as_ref().unwrap_or(&self.queue)
    }

    fn active_list_mut(&mut self) -> &mut Queue {
        self.transient.as_mut().unwrap_or(&mut self.queue)
    }

    fn reset_shuffle_for_active(&mut self) {
        if !self.shuffle {
            return;
        }
        let len = self.active_list().len();
        let current = self.active_list().current_index();
        self.shuffle_cursor.reset(len, current);
    }

    fn sync_shuffle_current(&mut self, index: usize) {
        if !self.shuffle {
            return;
        }
        let len = self.active_list().len();
        self.shuffle_cursor.sync_current(len, index);
    }

    fn next_index(&mut self, wrap: bool) -> Option<usize> {
        if self.shuffle {
            let len = self.active_list().len();
            if len == 0 {
                return None;
            }
            let mut current = self.active_list().current_index();
            for _ in 0..len.saturating_mul(2).max(1) {
                let index = self.shuffle_cursor.next_index(len, current, wrap)?;
                if self
                    .active_list()
                    .track(index)
                    .is_some_and(Track::is_playable)
                {
                    return Some(index);
                }
                current = Some(index);
            }
            None
        } else {
            let list = self.active_list();
            let len = list.len();
            if len == 0 {
                return None;
            }
            let current = list.current_index();
            if wrap {
                let start = current.map_or(0, |index| (index + 1) % len);
                (0..len)
                    .map(|offset| (start + offset) % len)
                    .find(|&index| list.track(index).is_some_and(Track::is_playable))
            } else {
                let start = current.map_or(0, |index| index + 1);
                (start..len).find(|&index| list.track(index).is_some_and(Track::is_playable))
            }
        }
    }

    fn previous_index(&mut self, wrap: bool) -> Option<usize> {
        if self.shuffle {
            let len = self.active_list().len();
            if len == 0 {
                return None;
            }
            if self.active_list().current_index().is_none() {
                return self.next_index(wrap);
            }
            let mut current = self.active_list().current_index();
            for _ in 0..len.saturating_mul(2).max(1) {
                let index = self.shuffle_cursor.previous_index(len, current, wrap)?;
                if self
                    .active_list()
                    .track(index)
                    .is_some_and(Track::is_playable)
                {
                    return Some(index);
                }
                current = Some(index);
            }
            None
        } else {
            let list = self.active_list();
            let len = list.len();
            if len == 0 {
                return None;
            }
            match list.current_index() {
                Some(current) if wrap => {
                    let start = current + len - 1;
                    (0..len)
                        .map(|offset| (start - offset) % len)
                        .find(|&index| list.track(index).is_some_and(Track::is_playable))
                }
                Some(current) => (0..current)
                    .rev()
                    .find(|&index| list.track(index).is_some_and(Track::is_playable)),
                None => (0..len).find(|&index| list.track(index).is_some_and(Track::is_playable)),
            }
        }
    }

    fn playable_index_from(&self, start: usize) -> Option<usize> {
        Self::playable_index_in(self.active_list().tracks(), start)
    }

    fn playable_index_in(tracks: &[Track], start: usize) -> Option<usize> {
        if tracks.is_empty() {
            return None;
        }
        let start = start.min(tracks.len() - 1);
        (0..tracks.len())
            .map(|offset| (start + offset) % tracks.len())
            .find(|&index| tracks.get(index).is_some_and(Track::is_playable))
    }
}

#[derive(Default)]
struct LoginState {
    cancel: Option<Arc<AtomicBool>>,
    error: Option<String>,
}

struct Inner {
    paths: Paths,
    state: Mutex<State>,
    settings: Mutex<Settings>,
    /// Saved user-playlist song waiting for that playlist to be loaded on startup.
    pending_playback: Mutex<Option<SavedPlayback>>,
    history: Mutex<History>,
    disliked: Mutex<DislikedTracks>,
    yandex: Arc<YandexProvider>,
    local: Arc<LocalProvider>,
    cache: Arc<StreamCache>,
    audio_tx: Mutex<Sender<AudioCommand>>,
    audio_join: Mutex<Option<std::thread::JoinHandle<()>>>,
    events: broadcast::Sender<Event>,
    tap: Arc<VizTap>,
    progress: Arc<Progress>,
    load_seq: AtomicU64,
    http_port: AtomicU16,
    lyrics_cache: Mutex<HashMap<String, Option<String>>>,
    login: Mutex<LoginState>,
    login_task: Mutex<Option<JoinHandle<()>>>,
    viz_task: Mutex<Option<JoinHandle<()>>>,
    http_task: Mutex<Option<JoinHandle<()>>>,
}

/// Headless audio engine: queue, playback pipeline, providers, history and events.
/// Cloning is cheap; all clones share the same state.
#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

mod charts;
mod playback;
mod providers;
mod queue;
mod radio;
mod session;
mod state;
use session::{SavedPlayback, SavedQueue};
#[cfg(test)]
mod tests;

impl Engine {
    pub async fn new(options: EngineOptions) -> Result<Self> {
        options.paths.ensure_dirs()?;
        let settings = Settings::load_from(&options.paths);
        let saved_playback = if settings.remember_last_played {
            SavedPlayback::load(&options.paths.last_playback_path())
        } else {
            None
        };
        let saved_queue = if settings.remember_last_played {
            SavedQueue::load(&options.paths.last_queue_path())
        } else {
            None
        };
        let history = History::load(&options.paths.history_path());
        let disliked = DislikedTracks::load(&options.paths.disliked_tracks_path());
        let local = Arc::new(LocalProvider::new(settings.music_dirs.clone()));
        let token_store = TokenStore::new(options.paths.token_path());
        let yandex = Arc::new(YandexProvider::new(token_store)?);
        let cache = Arc::new(StreamCache::new(
            options.paths.streams_cache_dir(),
            yandex.http_client(),
        ));
        let tap = Arc::new(VizTap::new());
        let progress = Arc::new(Progress::new());
        let volume = settings.volume.min(100);
        let repeat = settings.repeat;
        let shuffle = settings.shuffle;

        let force_null = options.force_null_audio || env_flag("RUMP_AUDIO_NULL");
        let device = options
            .audio_device
            .clone()
            .or_else(|| env_non_empty("RUMP_AUDIO_DEVICE"))
            .or_else(|| {
                settings
                    .audio_device
                    .clone()
                    .filter(|d| !d.trim().is_empty())
            });

        let (notices_tx, mut notices_rx) = mpsc::unbounded_channel::<AudioNotice>();
        let (audio_tx, audio_join) = spawn_audio_worker(
            AudioConfig { device, force_null },
            progress.clone(),
            tap.clone(),
            notices_tx,
        );
        let _ = audio_tx.send(AudioCommand::SetVolume {
            volume: volume as f32 / 100.0,
        });
        let _ = audio_tx.send(AudioCommand::SetEqualizer {
            equalizer: settings.equalizer.clone().clamped(),
        });
        let (events, _) = broadcast::channel(EVENT_BUFFER);

        let mut state = State {
            queue: Queue::new(),
            queue_playlist: None,
            transient: None,
            status: PlaybackStatus::Stopped,
            current: None,
            volume,
            repeat,
            shuffle,
            shuffle_cursor: ShuffleCursor::new(),
            source: None,
            queue_title: None,
            error: None,
            audio_backend: None,
            playback_id: 0,
            radio_generation: 0,
            resume_ms: None,
        };
        if let Some(restored) = saved_queue.and_then(SavedQueue::into_restored)
            && let Some(position) = state.restore_saved_queue(restored)
        {
            progress.set_position(position);
        }

        let inner = Arc::new(Inner {
            paths: options.paths,
            state: Mutex::new(state),
            settings: Mutex::new(settings),
            pending_playback: Mutex::new(saved_playback),
            history: Mutex::new(history),
            disliked: Mutex::new(disliked),
            yandex,
            local,
            cache,
            audio_tx: Mutex::new(audio_tx),
            audio_join: Mutex::new(Some(audio_join)),
            events,
            tap,
            progress,
            load_seq: AtomicU64::new(0),
            http_port: AtomicU16::new(0),
            lyrics_cache: Mutex::new(HashMap::new()),
            login: Mutex::new(LoginState::default()),
            login_task: Mutex::new(None),
            viz_task: Mutex::new(None),
            http_task: Mutex::new(None),
        });

        let weak = Arc::downgrade(&inner);
        tokio::spawn(async move {
            while let Some(notice) = notices_rx.recv().await {
                let Some(inner) = weak.upgrade() else {
                    break;
                };
                inner.handle_notice(notice).await;
            }
        });

        let weak = Arc::downgrade(&inner);
        let viz_task = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(VIZ_TICK);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut ticks: u32 = 0;
            let mut last_viz: Option<VizFrame> = None;
            loop {
                ticker.tick().await;
                let Some(inner) = weak.upgrade() else {
                    break;
                };
                let active = matches!(
                    lock(&inner.state).status,
                    PlaybackStatus::Playing | PlaybackStatus::Loading
                );
                if inner.events.receiver_count() > 0 {
                    let frame = inner.tap.snapshot();
                    // Stay silent while idle so subscribers (including the UI) do not
                    // repaint at 25 Hz for unchanged silent frames.
                    if active || last_viz.as_ref() != Some(&frame) {
                        let _ = inner.events.send(Event::Viz(frame.clone()));
                        last_viz = Some(frame);
                    }
                }
                ticks = ticks.wrapping_add(1);
                if ticks % STATE_TICKS == 0 && active {
                    inner.emit_state();
                }
            }
        });
        *lock(&inner.viz_task) = Some(viz_task);

        let engine = Engine { inner };
        let http_port = options.http_port.or_else(|| {
            let settings = lock(&engine.inner.settings);
            settings.http.enabled.then_some(settings.http.port)
        });
        if let Some(port) = http_port {
            match crate::http_api::spawn(engine.clone(), port).await {
                Ok((actual_port, handle)) => {
                    engine.inner.http_port.store(actual_port, Ordering::Relaxed);
                    *lock(&engine.inner.http_task) = Some(handle);
                }
                Err(err) => {
                    tracing::warn!(error = %err, port, "failed to start HTTP API");
                }
            }
        }
        Ok(engine)
    }

    pub fn snapshot(&self) -> PlayerSnapshot {
        self.inner.snapshot()
    }

    pub fn queue_snapshot(&self) -> QueueSnapshot {
        self.inner.queue_snapshot()
    }

    pub fn viz_snapshot(&self) -> VizFrame {
        self.inner.tap.snapshot()
    }

    pub fn history_entries(&self) -> Vec<crate::model::HistoryEntry> {
        lock(&self.inner.history).entries().to_vec()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.inner.events.subscribe()
    }

    pub fn token_source(&self) -> Result<TokenSource> {
        self.inner.yandex.token_source()
    }

    pub fn token_store(&self) -> &TokenStore {
        self.inner.yandex.token_store()
    }

    pub fn paths(&self) -> &Paths {
        &self.inner.paths
    }

    pub async fn play(&self) -> Result<()> {
        self.inner.play().await
    }

    pub async fn pause(&self) -> Result<()> {
        self.inner.pause().await
    }

    pub async fn toggle(&self) -> Result<()> {
        let status = lock(&self.inner.state).status;
        match status {
            PlaybackStatus::Playing | PlaybackStatus::Loading => self.pause().await,
            PlaybackStatus::Paused | PlaybackStatus::Stopped => self.play().await,
        }
    }

    pub async fn stop(&self) -> Result<()> {
        self.inner.stop().await;
        Ok(())
    }

    pub async fn next(&self) -> Result<()> {
        self.inner.next().await
    }

    pub async fn previous(&self) -> Result<()> {
        self.inner.previous().await
    }

    pub async fn seek(&self, ms: u64) -> Result<()> {
        self.inner.seek(ms);
        Ok(())
    }

    pub fn set_volume(&self, volume: u8) -> Result<()> {
        self.inner.set_volume(volume);
        Ok(())
    }

    pub fn equalizer(&self) -> EqualizerSettings {
        lock(&self.inner.settings).equalizer.clone().clamped()
    }

    pub fn set_equalizer(&self, equalizer: EqualizerSettings) -> Result<()> {
        self.inner.set_equalizer(equalizer);
        Ok(())
    }

    pub fn remember_last_played(&self) -> bool {
        lock(&self.inner.settings).remember_last_played
    }

    pub fn set_remember_last_played(&self, enabled: bool) -> Result<()> {
        let changed = {
            let mut settings = lock(&self.inner.settings);
            if settings.remember_last_played == enabled {
                false
            } else {
                settings.remember_last_played = enabled;
                settings.save_to(&self.inner.paths)?;
                true
            }
        };
        if !enabled {
            self.inner.clear_pending_playback();
            let _ = std::fs::remove_file(self.inner.paths.last_playback_path());
            self.inner.clear_saved_queue();
        }
        if changed {
            self.inner.emit_state();
        }
        Ok(())
    }

    pub fn mcp_enabled(&self) -> bool {
        lock(&self.inner.settings).mcp.enabled
    }

    pub fn set_mcp_enabled(&self, enabled: bool) -> Result<()> {
        let changed = {
            let mut settings = lock(&self.inner.settings);
            if settings.mcp.enabled == enabled {
                false
            } else {
                settings.mcp.enabled = enabled;
                settings.save_to(&self.inner.paths)?;
                true
            }
        };
        if changed {
            self.inner.emit_state();
        }
        Ok(())
    }

    pub fn set_repeat(&self, mode: RepeatMode) -> Result<()> {
        self.inner.set_repeat(mode);
        Ok(())
    }

    pub fn set_shuffle(&self, enabled: bool) -> Result<()> {
        self.inner.set_shuffle(enabled);
        Ok(())
    }

    pub async fn queue_play(&self, index: usize) -> Result<()> {
        self.inner.queue_play(index).await
    }

    pub async fn queue_remove(&self, index: usize) -> Result<()> {
        self.inner.queue_remove(index).await
    }

    pub async fn queue_append(&self, tracks: Vec<Track>) -> Result<usize> {
        self.inner.append_tracks(tracks)
    }

    pub async fn play_tracks(
        &self,
        tracks: Vec<Track>,
        start: Option<usize>,
        source: Option<String>,
    ) -> Result<()> {
        self.inner.play_tracks(tracks, start, source).await
    }

    pub async fn play_tracks_with_title(
        &self,
        tracks: Vec<Track>,
        start: Option<usize>,
        source: Option<String>,
        title: Option<String>,
    ) -> Result<()> {
        self.inner
            .play_tracks_with_title(tracks, start, source, title)
            .await
    }

    /// Plays `tracks` song by song without modifying the user queue.
    pub async fn play_tracks_transient(
        &self,
        tracks: Vec<Track>,
        start: Option<usize>,
        source: Option<String>,
    ) -> Result<()> {
        self.inner
            .play_tracks_transient(tracks, start, source)
            .await
    }

    pub async fn append_tracks(&self, tracks: Vec<Track>) -> Result<usize> {
        self.inner.append_tracks(tracks)
    }

    pub async fn play_paths(&self, paths: &[PathBuf], play: bool) -> Result<Vec<Track>> {
        let tracks = self.inner.local.tracks_from_paths(paths, LOCAL_PLAY_LIMIT);
        if tracks.is_empty() {
            return Err(RumpError::Invalid(
                "no supported audio files found in the given paths".into(),
            ));
        }
        if play {
            self.inner
                .play_tracks(tracks.clone(), Some(0), Some("local".into()))
                .await?;
        } else {
            self.inner.append_tracks(tracks.clone())?;
        }
        Ok(tracks)
    }

    pub fn search_local(&self, query: &str, limit: Option<usize>) -> Vec<Track> {
        self.inner.local.search(query, limit)
    }

    pub async fn search(&self, query: &str, limit: Option<usize>) -> Result<SearchResponse> {
        let (catalog, tracks) = if self.inner.yandex.is_configured() {
            let catalog = self.inner.yandex.fetch_search_catalog(query).await?;
            let tracks = self.inner.yandex.fetch_search_tracks(query).await?;
            (catalog, tracks)
        } else {
            (Vec::new(), Vec::new())
        };
        let local = self.inner.local.search(query, limit);
        Ok(SearchResponse {
            catalog,
            tracks,
            local,
        })
    }

    /// Searches Yandex Music (falling back to local tracks) and replaces the
    /// queue with the top matches, starting playback immediately.
    pub async fn play_query(&self, query: &str, limit: usize) -> Result<Vec<Track>> {
        let query = query.trim();
        if query.is_empty() {
            return Err(RumpError::Invalid("query is required".into()));
        }
        let limit = limit.clamp(1, 50);
        let mut tracks = if self.inner.yandex.is_configured() {
            self.inner.yandex.fetch_search_tracks(query).await?
        } else {
            Vec::new()
        };
        if tracks.is_empty() {
            tracks = self.inner.local.search(query, Some(limit));
        }
        let mut tracks = self.inner.without_disliked(tracks);
        tracks.truncate(limit);
        if tracks.is_empty() {
            return Err(RumpError::NotFound(format!(
                "no tracks found for query '{query}'"
            )));
        }
        self.play_tracks(tracks.clone(), Some(0), Some("search".into()))
            .await?;
        Ok(tracks)
    }

    pub async fn liked(&self) -> Result<()> {
        self.inner.start_liked(true).await
    }

    pub async fn load_liked(&self) -> Result<()> {
        self.inner.start_liked(false).await
    }

    pub async fn disliked(&self) -> Result<()> {
        self.inner.start_disliked(true).await
    }

    pub async fn load_disliked(&self) -> Result<()> {
        self.inner.start_disliked(false).await
    }

    pub async fn mywave(&self) -> Result<()> {
        self.inner
            .start_radio(MY_WAVE_STATION, "mywave", 25, true)
            .await
    }

    pub async fn load_mywave(&self) -> Result<()> {
        self.inner
            .start_radio(MY_WAVE_STATION, "mywave", 25, false)
            .await
    }

    pub async fn radio(&self, station_id: &str) -> Result<()> {
        self.inner.start_radio(station_id, "radio", 15, true).await
    }

    pub async fn wave_by_track(&self, track_id: &str) -> Result<()> {
        self.inner.start_wave(track_id, true).await
    }

    pub async fn load_wave_by_track(&self, track_id: &str) -> Result<()> {
        self.inner.start_wave(track_id, false).await
    }

    pub async fn wave_by_seeds(&self, seeds: &[String]) -> Result<()> {
        self.inner.start_wave_seeds(seeds, true).await
    }

    pub async fn load_wave_by_seeds(&self, seeds: &[String]) -> Result<()> {
        self.inner.start_wave_seeds(seeds, false).await
    }

    pub async fn wheel_waves(&self) -> Result<Vec<WaveSummary>> {
        self.inner.yandex.fetch_wheel_waves().await
    }

    pub async fn stations(&self) -> Result<Vec<Station>> {
        self.inner.yandex.fetch_stations().await
    }

    pub async fn artist(&self, artist_id: &str) -> Result<()> {
        self.play_artist(artist_id, false).await
    }

    pub async fn artist_transient(&self, artist_id: &str) -> Result<()> {
        self.play_artist(artist_id, true).await
    }

    async fn play_artist(&self, artist_id: &str, transient: bool) -> Result<()> {
        let tracks = self.inner.yandex.fetch_artist_tracks(artist_id).await?;
        if tracks.is_empty() {
            return Err(RumpError::NotFound("artist has no popular tracks".into()));
        }
        let source = Some("artist".into());
        if transient {
            self.inner
                .play_tracks_transient(tracks, Some(0), source)
                .await
        } else {
            self.inner.play_tracks(tracks, Some(0), source).await
        }
    }

    pub async fn artist_albums(&self, artist_id: &str) -> Result<Vec<AlbumSummary>> {
        MusicProvider::artist_albums(self.inner.yandex.as_ref(), artist_id).await
    }

    pub async fn album_tracks(&self, album_id: &str) -> Result<Vec<Track>> {
        MusicProvider::album_tracks(self.inner.yandex.as_ref(), album_id).await
    }

    pub async fn album(&self, album_id: &str) -> Result<()> {
        self.play_album(album_id, false).await
    }

    pub async fn album_transient(&self, album_id: &str) -> Result<()> {
        self.play_album(album_id, true).await
    }

    async fn play_album(&self, album_id: &str, transient: bool) -> Result<()> {
        let tracks = self.inner.yandex.fetch_album_tracks(album_id).await?;
        if tracks.is_empty() {
            return Err(RumpError::NotFound("album has no playable tracks".into()));
        }
        let source = Some("album".into());
        if transient {
            self.inner
                .play_tracks_transient(tracks, Some(0), source)
                .await
        } else {
            self.inner.play_tracks(tracks, Some(0), source).await
        }
    }

    pub async fn playlist(&self, uid: &str, kind: &str) -> Result<()> {
        let tracks = self.inner.playlist_tracks(uid, kind).await?;
        self.inner
            .play_playlist_tracks(tracks, Some(0), uid, kind)
            .await
    }

    pub async fn load_playlist(&self, uid: &str, kind: &str) -> Result<()> {
        let tracks = self.inner.playlist_tracks(uid, kind).await?;
        self.inner.load_playlist_tracks(tracks, uid, kind)
    }

    pub async fn chart(&self, chart_type: &str) -> Result<()> {
        let tracks = self.inner.chart_tracks(chart_type).await?;
        self.inner
            .play_tracks(tracks, Some(0), Some("chart".into()))
            .await
    }

    pub async fn load_chart(&self, chart_type: &str) -> Result<()> {
        let tracks = self.inner.chart_tracks(chart_type).await?;
        self.inner.load_tracks(tracks, "chart")
    }

    pub async fn user_playlists(&self) -> Result<Vec<PlaylistSummary>> {
        self.inner.yandex.fetch_user_playlists().await
    }

    pub async fn delete_playlist(&self, uid: &str, kind: &str) -> Result<()> {
        let uid = uid.trim();
        let kind = kind.trim();
        if uid.is_empty() || kind.is_empty() {
            return Err(RumpError::Invalid(
                "playlist uid and kind are required".into(),
            ));
        }
        self.inner.yandex.delete_playlist(uid, kind).await?;
        {
            let mut state = self.inner.lock_state();
            if state
                .queue_playlist
                .as_ref()
                .is_some_and(|origin| origin.uid == uid && origin.kind == kind)
            {
                state.queue_playlist = None;
            }
        }
        self.inner
            .emit_message(MessageLevel::Info, "Removed playlist from Yandex");
        Ok(())
    }

    pub async fn add_track_to_playlist(&self, uid: &str, kind: &str, track: &Track) -> Result<()> {
        self.add_tracks_to_playlist(uid, kind, std::slice::from_ref(track))
            .await
    }

    pub async fn add_tracks_to_playlist(
        &self,
        uid: &str,
        kind: &str,
        tracks: &[Track],
    ) -> Result<()> {
        if tracks.is_empty() {
            return Err(RumpError::Invalid("no tracks to add".into()));
        }
        for track in tracks {
            self.inner
                .yandex
                .add_track_to_playlist(uid, kind, track)
                .await?;
        }
        let message = if tracks.len() == 1 {
            "Added to playlist".to_string()
        } else {
            format!("Added {} tracks to playlist", tracks.len())
        };
        self.inner.emit_message(MessageLevel::Info, message);
        Ok(())
    }

    pub async fn create_playlist_with_track(
        &self,
        title: &str,
        track: &Track,
    ) -> Result<PlaylistSummary> {
        self.create_playlist_with_tracks(title, std::slice::from_ref(track))
            .await
    }

    pub async fn create_playlist_with_tracks(
        &self,
        title: &str,
        tracks: &[Track],
    ) -> Result<PlaylistSummary> {
        let title = title.trim();
        if title.is_empty() {
            return Err(RumpError::Invalid("playlist title is required".into()));
        }
        if tracks.is_empty() {
            return Err(RumpError::Invalid("no tracks to add".into()));
        }
        if tracks.iter().any(|track| yandex_track_id(track).is_none()) {
            return Err(RumpError::Invalid(
                "only Yandex tracks can be added to playlists".into(),
            ));
        }
        let playlist = self.inner.yandex.create_playlist(title).await?;
        for track in tracks {
            self.inner
                .yandex
                .add_track_to_playlist(&playlist.uid, &playlist.kind, track)
                .await?;
        }
        let message = if tracks.len() == 1 {
            format!("Added to \"{}\"", playlist.title)
        } else {
            format!("Added {} tracks to \"{}\"", tracks.len(), playlist.title)
        };
        self.inner.emit_message(MessageLevel::Info, message);
        Ok(playlist)
    }

    pub async fn user_artists(&self) -> Result<Vec<ArtistSummary>> {
        self.inner.yandex.fetch_user_artists().await
    }

    pub async fn user_albums(&self) -> Result<Vec<AlbumSummary>> {
        self.inner.yandex.fetch_user_albums().await
    }

    pub async fn like_current(&self) -> Result<()> {
        let track = lock(&self.inner.state).current.clone();
        let track = track.ok_or_else(|| RumpError::Invalid("no current track".into()))?;
        self.inner.yandex.like(&track).await?;
        self.inner
            .emit_message(MessageLevel::Info, "Added to \"Мне нравится\"");
        Ok(())
    }

    pub async fn dislike_current(&self) -> Result<()> {
        let track = lock(&self.inner.state).current.clone();
        let track = track.ok_or_else(|| RumpError::Invalid("no current track".into()))?;
        self.inner.yandex.dislike(&track).await?;
        self.inner.remember_dislike(&track);
        self.inner.emit_state();
        self.inner.emit_message(MessageLevel::Info, "Dislike sent");
        Ok(())
    }

    pub async fn like_artist(&self, artist_id: &str) -> Result<()> {
        let artist_id = artist_id.trim();
        if artist_id.is_empty() {
            return Err(RumpError::Invalid("artist id is required".into()));
        }
        self.inner.yandex.send_like_artist(artist_id).await?;
        self.inner.emit_message(MessageLevel::Info, "Liked artist");
        Ok(())
    }

    pub async fn dislike_artist(&self, artist_id: &str) -> Result<()> {
        let artist_id = artist_id.trim();
        if artist_id.is_empty() {
            return Err(RumpError::Invalid("artist id is required".into()));
        }
        self.inner.yandex.send_dislike_artist(artist_id).await?;
        self.inner
            .emit_message(MessageLevel::Info, "Disliked artist");
        Ok(())
    }

    /// Removes Yandex tracks from the dislike playlist, locally and on Yandex.
    pub async fn remove_disliked(&self, tracks: &[Track]) -> Result<usize> {
        if tracks.is_empty() {
            return Err(RumpError::Invalid("no tracks to remove".into()));
        }
        let ids: Vec<String> = {
            let disliked = lock(&self.inner.disliked);
            let mut ids: Vec<String> = Vec::new();
            for id in tracks.iter().filter_map(yandex_id_of) {
                if disliked.contains(&id) && !ids.contains(&id) {
                    ids.push(id);
                }
            }
            ids
        };
        if ids.is_empty() {
            return Ok(0);
        }
        if self.inner.yandex.is_configured() {
            self.inner.yandex.remove_disliked_tracks(&ids).await?;
        }
        let mut removed_ids = Vec::new();
        let mut removed = 0usize;
        {
            let mut disliked = lock(&self.inner.disliked);
            for id in &ids {
                if disliked.remove(id) {
                    removed += 1;
                    removed_ids.push(id.clone());
                }
            }
            if removed > 0
                && let Err(err) = disliked.save(&self.inner.paths.disliked_tracks_path())
            {
                tracing::warn!(error = %err, "failed to save disliked tracks");
            }
        }
        if removed == 0 {
            return Ok(0);
        }
        let mut dropped_current = false;
        let mut queue_changed = false;
        {
            let mut state = lock(&self.inner.state);
            if state.source.as_deref() == Some("disliked") {
                for index in (0..state.queue.len()).rev() {
                    let matches = state
                        .queue
                        .track(index)
                        .and_then(yandex_id_of)
                        .is_some_and(|id| removed_ids.iter().any(|removed| *removed == id));
                    if !matches {
                        continue;
                    }
                    let was_current = state.queue.current_index() == Some(index);
                    let old_len = state.queue.len();
                    if state.queue.remove(index).is_ok() {
                        queue_changed = true;
                        dropped_current |= was_current;
                        if state.transient.is_none() && state.shuffle {
                            state.shuffle_cursor.on_remove(old_len, index);
                        }
                    }
                }
            }
        }
        if dropped_current {
            self.inner.stop().await;
        }
        if queue_changed {
            self.inner.emit_queue();
        }
        self.inner.emit_state();
        let message = if removed == 1 {
            "Removed from dislike playlist".to_string()
        } else {
            format!("Removed {removed} tracks from dislike playlist")
        };
        self.inner.emit_message(MessageLevel::Info, message);
        Ok(removed)
    }

    pub async fn clear_history(&self) -> Result<()> {
        self.inner.clear_history();
        Ok(())
    }

    pub async fn set_token(&self, token: &str) -> Result<TokenSource> {
        self.inner.yandex.token_store().save(token)?;
        self.inner.yandex.reload().await;
        self.inner.emit_state();
        self.inner.yandex.token_source()
    }

    pub async fn clear_token(&self) -> Result<bool> {
        let removed = self.inner.yandex.token_store().clear()?;
        self.inner.yandex.reload().await;
        self.inner.emit_state();
        Ok(removed)
    }

    /// Opens the Yandex sign-in page in a browser window and captures the token
    /// automatically once the user finishes signing in.
    pub async fn start_browser_login(&self) -> Result<()> {
        if self.inner.yandex.is_configured() {
            return Err(RumpError::Auth(
                "Yandex Music is already connected; log out first to sign in with another account"
                    .into(),
            ));
        }
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut login = lock(&self.inner.login);
            if login.cancel.is_some() {
                return Err(RumpError::Auth(
                    "Yandex Music login is already in progress".into(),
                ));
            }
            login.cancel = Some(cancel.clone());
            login.error = None;
        }
        self.inner.emit_state();

        let profile_dir = self.inner.paths.browser_login_profile_dir();
        let http = self.inner.yandex.http_client();
        let session = match browser_login::start(&profile_dir, &http).await {
            Ok(session) => session,
            Err(err) => {
                let mut login = lock(&self.inner.login);
                login.cancel = None;
                login.error = Some(err.to_string());
                drop(login);
                self.inner.emit_state();
                return Err(err);
            }
        };

        if let Some(previous) = lock(&self.inner.login_task).take() {
            previous.abort();
        }
        let engine = self.clone();
        let handle = tokio::spawn(async move {
            let mut session = session;
            let http = engine.inner.yandex.http_client();
            let result = session
                .wait_for_token(&http, BROWSER_LOGIN_TIMEOUT, &cancel)
                .await;
            drop(session);
            engine.finish_browser_login(result, &cancel).await;
        });
        *lock(&self.inner.login_task) = Some(handle);
        Ok(())
    }

    async fn finish_browser_login(&self, result: Result<String>, cancel: &AtomicBool) {
        let cancelled = cancel.load(Ordering::SeqCst);
        let (error, notice): (Option<String>, (MessageLevel, String)) = match result {
            Ok(token) => match self.inner.yandex.token_store().save(&token) {
                Ok(()) => {
                    self.inner.yandex.reload().await;
                    (
                        None,
                        (MessageLevel::Info, "Yandex Music connected".to_string()),
                    )
                }
                Err(err) => {
                    let message = format!("Yandex Music login failed: {err}");
                    (Some(err.to_string()), (MessageLevel::Error, message))
                }
            },
            Err(_) if cancelled => (
                None,
                (
                    MessageLevel::Info,
                    "Yandex Music login cancelled".to_string(),
                ),
            ),
            Err(err) => {
                let message = format!("Yandex Music login failed: {err}");
                (Some(err.to_string()), (MessageLevel::Error, message))
            }
        };
        {
            let mut login = lock(&self.inner.login);
            login.cancel = None;
            login.error = error;
        }
        self.inner.emit_state();
        self.inner.emit_message(notice.0, notice.1);
    }

    pub fn cancel_browser_login(&self) -> bool {
        let login = lock(&self.inner.login);
        match &login.cancel {
            Some(cancel) => {
                cancel.store(true, Ordering::SeqCst);
                true
            }
            None => false,
        }
    }

    /// Returns whether a browser login is pending and the last login error, if any.
    pub fn browser_login_status(&self) -> (bool, Option<String>) {
        let login = lock(&self.inner.login);
        (login.cancel.is_some(), login.error.clone())
    }

    pub async fn lyrics_current(&self) -> Result<Option<String>> {
        self.inner.lyrics_current().await
    }

    pub async fn shutdown(&self) {
        self.inner.persist_last_playback();
        self.inner.save_external_queue();
        self.inner.send(AudioCommand::Shutdown);
        if let Some(handle) = lock(&self.inner.login_task).take() {
            handle.abort();
        }
        if let Some(handle) = lock(&self.inner.viz_task).take() {
            handle.abort();
        }
        if let Some(handle) = lock(&self.inner.http_task).take() {
            handle.abort();
        }
        let audio_join = lock(&self.inner.audio_join).take();
        if let Some(handle) = audio_join {
            let _ = tokio::task::spawn_blocking(move || {
                let _ = handle.join();
            })
            .await;
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn env_non_empty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn env_flag(name: &str) -> bool {
    env_non_empty(name).is_some_and(|value| {
        !matches!(
            value.to_ascii_lowercase().as_str(),
            "0" | "false" | "no" | "off"
        )
    })
}

fn yandex_id_of(track: &Track) -> Option<String> {
    match &track.source {
        TrackSource::Yandex { track_id } => Some(track_id.clone()),
        _ => None,
    }
}
