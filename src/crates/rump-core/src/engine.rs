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
    TrackSource, VizFrame,
};
use crate::paths::Paths;
use crate::providers::yandex::auth::TokenSource;
use crate::providers::yandex::browser_login;
use crate::providers::yandex_track_id;
use crate::providers::{LocalProvider, MY_WAVE_STATION, MusicProvider, TokenStore, YandexProvider};
use crate::queue::Queue;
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

struct State {
    queue: Queue,
    /// Playback list for views that play without touching the user queue
    /// (history, search). When `Some`, playback navigation uses this list.
    transient: Option<Queue>,
    status: PlaybackStatus,
    current: Option<Track>,
    volume: u8,
    repeat: RepeatMode,
    source: Option<String>,
    error: Option<String>,
    audio_backend: Option<String>,
    playback_id: u64,
    radio_generation: u64,
}

impl State {
    fn active_list(&self) -> &Queue {
        self.transient.as_ref().unwrap_or(&self.queue)
    }

    fn active_list_mut(&mut self) -> &mut Queue {
        self.transient.as_mut().unwrap_or(&mut self.queue)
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

impl Engine {
    pub async fn new(options: EngineOptions) -> Result<Self> {
        options.paths.ensure_dirs()?;
        let settings = Settings::load_from(&options.paths);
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

        let inner = Arc::new(Inner {
            paths: options.paths,
            state: Mutex::new(State {
                queue: Queue::new(),
                transient: None,
                status: PlaybackStatus::Stopped,
                current: None,
                volume,
                repeat: RepeatMode::Off,
                source: None,
                error: None,
                audio_backend: None,
                playback_id: 0,
                radio_generation: 0,
            }),
            settings: Mutex::new(settings),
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
            loop {
                ticker.tick().await;
                let Some(inner) = weak.upgrade() else {
                    break;
                };
                if inner.events.receiver_count() > 0 {
                    let frame = inner.tap.snapshot();
                    let _ = inner.events.send(Event::Viz(frame));
                }
                ticks = ticks.wrapping_add(1);
                if ticks % STATE_TICKS == 0 {
                    let active = matches!(
                        lock(&inner.state).status,
                        PlaybackStatus::Playing | PlaybackStatus::Loading
                    );
                    if active {
                        inner.emit_state();
                    }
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

    pub fn set_repeat(&self, mode: RepeatMode) -> Result<()> {
        self.inner.set_repeat(mode);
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

    pub async fn liked(&self) -> Result<()> {
        self.inner.start_liked(true).await
    }

    pub async fn load_liked(&self) -> Result<()> {
        self.inner.start_liked(false).await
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
            .play_tracks(tracks, Some(0), Some("playlist".into()))
            .await
    }

    pub async fn load_playlist(&self, uid: &str, kind: &str) -> Result<()> {
        let tracks = self.inner.playlist_tracks(uid, kind).await?;
        self.inner.load_tracks(tracks, "playlist")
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
        self.inner.emit_message(MessageLevel::Info, "Dislike sent");
        Ok(())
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

impl Inner {
    fn lock_state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    fn next_playback_id(&self) -> u64 {
        self.load_seq.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn send(&self, command: AudioCommand) {
        let tx = lock(&self.audio_tx);
        if tx.send(command).is_err() {
            tracing::warn!("audio worker channel is closed");
        }
    }

    fn snapshot(&self) -> PlayerSnapshot {
        let state = self.lock_state();
        let has_track = state.current.is_some();
        let position = if has_track {
            self.progress.position_ms()
        } else {
            0
        };
        let progress_duration = self.progress.duration_ms();
        let duration_ms = state
            .current
            .as_ref()
            .map(|track| track.duration_ms.max(progress_duration))
            .unwrap_or(0);
        let position_ms = if duration_ms > 0 {
            position.min(duration_ms)
        } else {
            position
        };
        let port = self.http_port.load(Ordering::Relaxed);
        let equalizer = lock(&self.settings).equalizer.clone().clamped();
        PlayerSnapshot {
            status: state.status,
            track: state.current.clone(),
            position_ms,
            duration_ms,
            volume: state.volume,
            queue_index: state.queue.current_index(),
            queue_len: state.queue.len(),
            repeat: state.repeat,
            source: state.source.clone(),
            error: state.error.clone(),
            audio_backend: state.audio_backend.clone(),
            yandex_configured: self.yandex.is_configured(),
            yandex_login_pending: lock(&self.login).cancel.is_some(),
            http_port: (port > 0).then_some(port),
            equalizer,
        }
    }

    fn queue_snapshot(&self) -> QueueSnapshot {
        self.lock_state().queue.snapshot()
    }

    fn emit_state(&self) {
        if self.events.receiver_count() == 0 {
            return;
        }
        let snapshot = self.snapshot();
        let _ = self.events.send(Event::State(Box::new(snapshot)));
    }

    fn emit_queue(&self) {
        if self.events.receiver_count() == 0 {
            return;
        }
        let snapshot = self.queue_snapshot();
        let _ = self.events.send(Event::Queue(Box::new(snapshot)));
    }

    fn emit_history(&self) {
        if self.events.receiver_count() == 0 {
            return;
        }
        let entries = lock(&self.history).entries().to_vec();
        let _ = self.events.send(Event::History(entries));
    }

    fn emit_message(&self, level: MessageLevel, text: impl Into<String>) {
        let _ = self.events.send(Event::Message(Message {
            level,
            text: text.into(),
        }));
    }

    fn record_history(&self, track: &Track) -> bool {
        let mut history = lock(&self.history);
        let changed = history.record(track);
        if changed {
            if let Err(err) = history.save(&self.paths.history_path()) {
                tracing::warn!(error = %err, "failed to save history");
            }
        }
        changed
    }

    fn remember_dislike(&self, track: &Track) -> bool {
        let Some(track_id) = yandex_id_of(track) else {
            return false;
        };
        let mut disliked = lock(&self.disliked);
        if !disliked.insert(track_id) {
            return false;
        }
        if let Err(err) = disliked.save(&self.paths.disliked_tracks_path()) {
            tracing::warn!(error = %err, "failed to save disliked tracks");
        }
        true
    }

    fn without_disliked(&self, tracks: Vec<Track>) -> Vec<Track> {
        let disliked = lock(&self.disliked);
        if disliked.is_empty() {
            return tracks;
        }
        tracks
            .into_iter()
            .filter(|track| {
                yandex_id_of(track).is_none_or(|track_id| !disliked.contains(&track_id))
            })
            .collect()
    }

    fn clear_history(&self) {
        let mut history = lock(&self.history);
        let changed = history.clear();
        if changed {
            if let Err(err) = history.save(&self.paths.history_path()) {
                tracing::warn!(error = %err, "failed to save history");
            }
        }
        drop(history);
        if changed {
            self.emit_history();
        }
    }

    async fn handle_notice(self: &Arc<Inner>, notice: AudioNotice) {
        match notice {
            AudioNotice::Started {
                playback_id,
                backend,
                duration_ms,
            } => {
                let (current, accepted) = {
                    let mut state = self.lock_state();
                    if state.playback_id != playback_id {
                        (None, false)
                    } else {
                        state.audio_backend = Some(backend);
                        if state.status == PlaybackStatus::Loading {
                            state.status = PlaybackStatus::Playing;
                        }
                        if duration_ms > 0 && self.progress.duration_ms() == 0 {
                            self.progress.set_duration(duration_ms);
                        }
                        (state.current.clone(), true)
                    }
                };
                if !accepted {
                    return;
                }
                self.emit_state();
                if let Some(track) = current {
                    if self.record_history(&track) {
                        self.emit_history();
                    }
                }
            }
            AudioNotice::Ended { playback_id } => {
                self.on_track_ended(playback_id).await;
            }
            AudioNotice::Error {
                playback_id,
                message,
            } => {
                let accepted = {
                    let mut state = self.lock_state();
                    if state.playback_id != playback_id {
                        false
                    } else {
                        state.status = PlaybackStatus::Stopped;
                        state.error = Some(message.clone());
                        state.current = None;
                        true
                    }
                };
                if accepted {
                    self.progress.reset();
                    self.tap.reset();
                    self.emit_state();
                    self.emit_message(MessageLevel::Error, message);
                }
            }
        }
    }

    async fn on_track_ended(self: &Arc<Inner>, playback_id: u64) {
        let next_index = {
            let state = self.lock_state();
            if state.playback_id != playback_id {
                return;
            }
            match state.repeat {
                RepeatMode::One => state.active_list().current_index(),
                RepeatMode::All => state.active_list().next_index(true),
                RepeatMode::Off => state.active_list().next_index(false),
            }
        };
        match next_index {
            Some(index) => {
                if let Err(err) = self.load_and_play(index).await {
                    tracing::warn!(error = %err, "failed to auto-advance to next track");
                }
            }
            None => {
                let accepted = {
                    let mut state = self.lock_state();
                    if state.playback_id != playback_id {
                        false
                    } else {
                        state.status = PlaybackStatus::Stopped;
                        state.current = None;
                        true
                    }
                };
                if accepted {
                    self.progress.reset();
                    self.tap.reset();
                    self.emit_state();
                }
            }
        }
    }

    async fn lyrics_current(&self) -> Result<Option<String>> {
        let track = self.lock_state().current.clone();
        let Some(track) = track else {
            return Ok(None);
        };
        if let Some(cached) = lock(&self.lyrics_cache).get(&track.id).cloned() {
            return Ok(cached);
        }
        let lyrics = match &track.source {
            TrackSource::Local { .. } => self.local.lyrics(&track).await?,
            TrackSource::Yandex { .. } => self.yandex.lyrics(&track).await?,
            TrackSource::Url { .. } => None,
        };
        let mut cache = lock(&self.lyrics_cache);
        if cache.len() >= LYRICS_CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(track.id.clone(), lyrics.clone());
        Ok(lyrics)
    }

    async fn resolve_playable_path(&self, track: &Track) -> Result<PathBuf> {
        match &track.source {
            TrackSource::Local { path } => {
                if !path.is_file() {
                    return Err(RumpError::NotFound(format!(
                        "local file not found: {}",
                        path.display()
                    )));
                }
                Ok(path.clone())
            }
            TrackSource::Yandex { track_id } => {
                let url = self.yandex.fetch_stream_url(track_id).await?;
                self.cache.ensure_remote(&track.id, &url, &[], "mp3").await
            }
            TrackSource::Url { url } => self.cache.ensure_remote(&track.id, url, &[], "mp3").await,
        }
    }

    async fn load_and_play(&self, index: usize) -> Result<()> {
        let (playback_id, track) = {
            let mut state = self.lock_state();
            let track = {
                let list = state.active_list();
                let Some(track) = list.track(index).cloned() else {
                    return Err(RumpError::Invalid(format!(
                        "queue index {index} out of range (len {})",
                        list.len()
                    )));
                };
                track
            };
            state.radio_generation = state.radio_generation.wrapping_add(1);
            state.active_list_mut().set_current(Some(index));
            state.current = Some(track.clone());
            state.status = PlaybackStatus::Loading;
            state.error = None;
            let playback_id = self.next_playback_id();
            state.playback_id = playback_id;
            (playback_id, track)
        };
        self.progress.reset();
        self.tap.reset();
        self.emit_state();

        match self.resolve_playable_path(&track).await {
            Ok(path) => {
                let Some(autoplay) = ({
                    let state = self.lock_state();
                    if state.playback_id == playback_id {
                        Some(state.status != PlaybackStatus::Paused)
                    } else {
                        None
                    }
                }) else {
                    return Ok(());
                };
                self.send(AudioCommand::Load {
                    playback_id,
                    track: track.clone(),
                    path,
                    start_ms: 0,
                    autoplay,
                });
                if yandex_track_id(&track).is_some() {
                    let yandex = self.yandex.clone();
                    let track = track.clone();
                    tokio::spawn(async move {
                        if let Err(err) = yandex.send_play_report(&track).await {
                            tracing::debug!(error = %err, "play report failed");
                        }
                    });
                }
                Ok(())
            }
            Err(err) => {
                let accepted = {
                    let mut state = self.lock_state();
                    if state.playback_id == playback_id {
                        state.status = PlaybackStatus::Stopped;
                        state.error = Some(err.to_string());
                        state.current = None;
                        true
                    } else {
                        false
                    }
                };
                if accepted {
                    self.progress.reset();
                    self.tap.reset();
                    self.emit_state();
                    self.emit_message(MessageLevel::Error, err.to_string());
                }
                Err(err)
            }
        }
    }

    async fn play(&self) -> Result<()> {
        enum Action {
            None,
            Resume,
            Load(Option<usize>),
        }
        let action = {
            let mut state = self.lock_state();
            match state.status {
                PlaybackStatus::Playing => Action::None,
                PlaybackStatus::Paused | PlaybackStatus::Loading => {
                    state.status = PlaybackStatus::Playing;
                    Action::Resume
                }
                PlaybackStatus::Stopped => {
                    let active = state.active_list();
                    let index = active
                        .current_index()
                        .or_else(|| (!active.is_empty()).then_some(0));
                    Action::Load(index)
                }
            }
        };
        match action {
            Action::None => Ok(()),
            Action::Resume => {
                self.send(AudioCommand::Play);
                self.emit_state();
                Ok(())
            }
            Action::Load(Some(index)) => self.load_and_play(index).await,
            Action::Load(None) => Ok(()),
        }
    }

    async fn pause(&self) -> Result<()> {
        let changed = {
            let mut state = self.lock_state();
            if matches!(
                state.status,
                PlaybackStatus::Playing | PlaybackStatus::Loading
            ) {
                state.status = PlaybackStatus::Paused;
                true
            } else {
                false
            }
        };
        if changed {
            self.send(AudioCommand::Pause);
            self.emit_state();
        }
        Ok(())
    }

    async fn stop(&self) {
        {
            let mut state = self.lock_state();
            state.playback_id = self.next_playback_id();
            state.radio_generation = state.radio_generation.wrapping_add(1);
            state.status = PlaybackStatus::Stopped;
            state.current = None;
            state.error = None;
        }
        self.progress.reset();
        self.tap.reset();
        self.send(AudioCommand::Stop);
        self.emit_state();
    }

    async fn queue_play(&self, index: usize) -> Result<()> {
        {
            let mut state = self.lock_state();
            if index >= state.queue.len() {
                return Err(RumpError::Invalid(format!(
                    "queue index {index} out of range (len {})",
                    state.queue.len()
                )));
            }
            state.transient = None;
        }
        self.load_and_play(index).await
    }

    async fn next(&self) -> Result<()> {
        let next_index = {
            let state = self.lock_state();
            let wrap = state.repeat == RepeatMode::All;
            state.active_list().next_index(wrap)
        };
        if let Some(index) = next_index {
            self.load_and_play(index).await?;
        }
        Ok(())
    }

    async fn previous(&self) -> Result<()> {
        let previous_index = {
            let state = self.lock_state();
            let wrap = state.repeat == RepeatMode::All;
            state.active_list().previous_index(wrap)
        };
        if let Some(index) = previous_index {
            self.load_and_play(index).await?;
        }
        Ok(())
    }

    fn seek(&self, ms: u64) {
        let duration_ms = {
            let state = self.lock_state();
            let Some(current) = state.current.as_ref() else {
                return;
            };
            current.duration_ms.max(self.progress.duration_ms())
        };
        let target = if duration_ms > 0 {
            ms.min(duration_ms)
        } else {
            ms
        };
        self.progress.set_position(target);
        self.send(AudioCommand::Seek { ms: target });
        self.emit_state();
    }

    fn set_volume(&self, volume: u8) {
        let volume = volume.min(100);
        {
            let mut state = self.lock_state();
            state.volume = volume;
        }
        self.send(AudioCommand::SetVolume {
            volume: volume as f32 / 100.0,
        });
        {
            let mut settings = lock(&self.settings);
            if settings.volume != volume {
                settings.volume = volume;
                if let Err(err) = settings.save_to(&self.paths) {
                    tracing::warn!(error = %err, "failed to save settings");
                }
            }
        }
        self.emit_state();
    }

    fn set_repeat(&self, mode: RepeatMode) {
        lock(&self.state).repeat = mode;
        self.emit_state();
    }

    fn set_equalizer(&self, equalizer: EqualizerSettings) {
        let equalizer = equalizer.clamped();
        self.send(AudioCommand::SetEqualizer {
            equalizer: equalizer.clone(),
        });
        {
            let mut settings = lock(&self.settings);
            if settings.equalizer != equalizer {
                settings.equalizer = equalizer;
                if let Err(err) = settings.save_to(&self.paths) {
                    tracing::warn!(error = %err, "failed to save settings");
                }
            }
        }
        self.emit_state();
    }

    async fn play_tracks(
        &self,
        tracks: Vec<Track>,
        start: Option<usize>,
        source: Option<String>,
    ) -> Result<()> {
        self.play_tracks_mode(tracks, start, source, true).await
    }

    async fn play_tracks_transient(
        &self,
        tracks: Vec<Track>,
        start: Option<usize>,
        source: Option<String>,
    ) -> Result<()> {
        self.play_tracks_mode(tracks, start, source, false).await
    }

    async fn play_tracks_mode(
        &self,
        tracks: Vec<Track>,
        start: Option<usize>,
        source: Option<String>,
        replace_queue: bool,
    ) -> Result<()> {
        if tracks.is_empty() {
            return Err(RumpError::Invalid("no tracks to play".into()));
        }
        let start_index = start.unwrap_or(0).min(tracks.len() - 1);
        if replace_queue {
            self.replace_queue(tracks, start_index, source);
        } else {
            self.replace_transient(tracks, start_index, source);
        }
        self.emit_queue();
        self.load_and_play(start_index).await
    }

    /// Replaces the queue without starting playback.
    fn load_tracks(&self, tracks: Vec<Track>, source: &str) -> Result<()> {
        if tracks.is_empty() {
            return Err(RumpError::Invalid("no tracks to load".into()));
        }
        self.replace_queue(tracks, 0, Some(source.to_string()));
        let stopped = {
            let mut state = self.lock_state();
            state.error = None;
            if state.status == PlaybackStatus::Stopped {
                state.current = None;
                true
            } else {
                false
            }
        };
        if stopped {
            self.progress.reset();
            self.tap.reset();
        }
        self.emit_queue();
        self.emit_state();
        Ok(())
    }

    fn replace_queue(&self, tracks: Vec<Track>, start_index: usize, source: Option<String>) {
        let mut state = self.lock_state();
        state.radio_generation = state.radio_generation.wrapping_add(1);
        state.transient = None;
        state.queue.set(tracks, Some(start_index));
        state.source = source;
    }

    fn replace_transient(&self, tracks: Vec<Track>, start_index: usize, source: Option<String>) {
        let mut state = self.lock_state();
        state.radio_generation = state.radio_generation.wrapping_add(1);
        let mut list = Queue::new();
        list.set(tracks, Some(start_index));
        state.transient = Some(list);
        state.source = source;
        state.queue.set_current(None);
    }

    fn append_tracks(&self, tracks: Vec<Track>) -> Result<usize> {
        if tracks.is_empty() {
            return Ok(0);
        }
        let added = self.lock_state().queue.append(tracks);
        self.emit_queue();
        self.emit_state();
        Ok(added)
    }

    async fn queue_remove(&self, index: usize) -> Result<()> {
        let was_current = {
            let mut state = self.lock_state();
            let was_current = state.queue.current_index() == Some(index);
            state.queue.remove(index)?;
            was_current
        };
        if was_current {
            self.stop().await;
        }
        self.emit_queue();
        self.emit_state();
        Ok(())
    }

    async fn playlist_tracks(&self, uid: &str, kind: &str) -> Result<Vec<Track>> {
        let tracks = self.yandex.fetch_playlist_tracks(uid, kind).await?;
        if tracks.is_empty() {
            return Err(RumpError::NotFound("playlist is empty".into()));
        }
        Ok(tracks)
    }

    async fn chart_tracks(&self, chart_type: &str) -> Result<Vec<Track>> {
        let tracks = self.yandex.fetch_chart_tracks(chart_type).await?;
        if tracks.is_empty() {
            return Err(RumpError::NotFound("chart is empty".into()));
        }
        Ok(tracks)
    }

    async fn start_liked(&self, autoplay: bool) -> Result<()> {
        let tracks = self.yandex.fetch_liked_tracks().await?;
        if tracks.is_empty() {
            return Err(RumpError::NotFound("no liked tracks found".into()));
        }
        if autoplay {
            self.play_tracks(tracks, Some(0), Some("liked".into()))
                .await
        } else {
            self.load_tracks(tracks, "liked")
        }
    }

    async fn start_wave(self: &Arc<Inner>, track_id: &str, autoplay: bool) -> Result<()> {
        const WAVE_BATCHES: usize = 10;
        let (session_id, first) = self.yandex.start_wave_session(track_id).await?;
        if first.is_empty() {
            return Err(RumpError::Provider("wave returned no tracks".into()));
        }
        let mut queue_track = first.first().and_then(yandex_id_of);
        let mut seen: HashSet<String> = first.iter().map(|track| track.id.clone()).collect();
        let mut initial = self.without_disliked(first);
        let mut fetched = 1;
        while initial.is_empty() && fetched < WAVE_BATCHES {
            let Some(first_id) = queue_track.clone() else {
                break;
            };
            let batch = self
                .yandex
                .fetch_wave_batch(&session_id, Some(&first_id))
                .await?;
            fetched += 1;
            if batch.is_empty() {
                break;
            }
            queue_track = batch.first().and_then(yandex_id_of);
            seen.extend(batch.iter().map(|track| track.id.clone()));
            initial = self.without_disliked(batch);
        }
        if initial.is_empty() {
            return Err(RumpError::Provider("wave returned no tracks".into()));
        }
        if autoplay {
            self.play_tracks(initial, Some(0), Some("wave".to_string()))
                .await?;
        } else {
            self.load_tracks(initial, "wave")?;
        }

        let generation = self.lock_state().radio_generation;
        let inner = self.clone();
        tokio::spawn(async move {
            for _ in fetched..WAVE_BATCHES {
                if inner.lock_state().radio_generation != generation {
                    break;
                }
                let Some(first_id) = queue_track.clone() else {
                    break;
                };
                let batch = match inner
                    .yandex
                    .fetch_wave_batch(&session_id, Some(&first_id))
                    .await
                {
                    Ok(batch) => batch,
                    Err(err) => {
                        tracing::warn!(error = %err, "wave batch fetch failed");
                        break;
                    }
                };
                if batch.is_empty() {
                    break;
                }
                queue_track = batch.first().and_then(yandex_id_of);
                let fresh: Vec<Track> = batch
                    .into_iter()
                    .filter(|track| seen.insert(track.id.clone()))
                    .collect();
                let fresh = inner.without_disliked(fresh);
                if fresh.is_empty() {
                    continue;
                }
                let added = {
                    let mut state = inner.lock_state();
                    if state.radio_generation != generation
                        || state.source.as_deref() != Some("wave")
                    {
                        0
                    } else {
                        state.queue.append(fresh)
                    }
                };
                if added == 0 {
                    break;
                }
                inner.emit_queue();
                inner.emit_state();
            }
        });
        Ok(())
    }

    async fn start_radio(
        self: &Arc<Inner>,
        station_id: &str,
        source: &str,
        batches: usize,
        autoplay: bool,
    ) -> Result<()> {
        self.yandex.send_radio_started(station_id).await?;
        let mut last: Option<String> = None;
        let mut first = Vec::new();
        let mut fetched = 0;
        while fetched < batches {
            let batch = self
                .yandex
                .fetch_radio_batch(station_id, last.as_deref())
                .await?;
            fetched += 1;
            if batch.is_empty() {
                break;
            }
            last = batch.last().and_then(yandex_id_of);
            first = self.without_disliked(batch);
            if !first.is_empty() {
                break;
            }
        }
        if first.is_empty() {
            return Err(RumpError::Provider(
                "radio station returned no tracks".into(),
            ));
        }
        if autoplay {
            self.play_tracks(first, Some(0), Some(source.to_string()))
                .await?;
        } else {
            self.load_tracks(first, source)?;
        }

        let generation = self.lock_state().radio_generation;
        let inner = self.clone();
        let station = station_id.to_string();
        let source_label = source.to_string();
        tokio::spawn(async move {
            for _ in fetched..batches {
                if inner.lock_state().radio_generation != generation {
                    break;
                }
                let batch = match inner
                    .yandex
                    .fetch_radio_batch(&station, last.as_deref())
                    .await
                {
                    Ok(batch) => batch,
                    Err(err) => {
                        tracing::warn!(error = %err, "radio batch fetch failed");
                        break;
                    }
                };
                if batch.is_empty() {
                    break;
                }
                last = batch.last().and_then(yandex_id_of);
                let batch = inner.without_disliked(batch);
                if batch.is_empty() {
                    continue;
                }
                let added = {
                    let mut state = inner.lock_state();
                    if state.radio_generation != generation
                        || state.source.as_deref() != Some(source_label.as_str())
                    {
                        0
                    } else {
                        state.queue.append(batch)
                    }
                };
                if added == 0 {
                    break;
                }
                inner.emit_queue();
                inner.emit_state();
            }
        });
        Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    fn local_track(n: usize) -> Track {
        Track::from(crate::model::TrackData {
            id: format!("t{n}"),
            title: format!("Track {n}"),
            artists: vec![],
            album: None,
            album_id: None,
            duration_ms: 0,
            cover_url: None,
            source: TrackSource::Local {
                path: PathBuf::from(format!("/tmp/{n}.mp3")),
            },
        })
    }

    fn yandex_track(id: &str) -> Track {
        Track::yandex(id, format!("Track {id}"), vec![], None, None, 0, None)
    }

    #[tokio::test]
    async fn load_tracks_populates_queue_without_playback() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut options = EngineOptions::new(Paths::with_base(dir.path()));
        options.force_null_audio = true;
        let engine = Engine::new(options).await.expect("engine");

        let generation = {
            let mut state = lock(&engine.inner.state);
            state.error = Some("stale error".into());
            state.current = Some(local_track(9));
            state.radio_generation
        };

        engine
            .inner
            .load_tracks(vec![local_track(1), local_track(2)], "playlist")
            .expect("load_tracks");

        let snapshot = engine.snapshot();
        assert_eq!(snapshot.status, PlaybackStatus::Stopped);
        assert!(snapshot.track.is_none());
        assert_eq!(snapshot.error, None);
        assert_eq!(snapshot.source.as_deref(), Some("playlist"));
        assert_eq!(snapshot.queue_index, Some(0));
        assert_eq!(snapshot.queue_len, 2);
        assert_eq!(
            lock(&engine.inner.state).radio_generation,
            generation.wrapping_add(1)
        );
        assert!(engine.inner.load_tracks(Vec::new(), "liked").is_err());

        engine.shutdown().await;
    }

    #[tokio::test]
    async fn equalizer_updates_snapshot_and_persists_clamped_settings() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = Paths::with_base(dir.path());
        let mut options = EngineOptions::new(paths.clone());
        options.force_null_audio = true;
        let engine = Engine::new(options).await.expect("engine");

        let mut equalizer = engine.equalizer();
        equalizer.enabled = true;
        equalizer.preamp_db = 99.0;
        equalizer.bands[0] = 42.0;
        equalizer.bands[1] = -42.0;
        engine.set_equalizer(equalizer).expect("set equalizer");

        let snapshot = engine.snapshot();
        assert!(snapshot.equalizer.enabled);
        assert_eq!(snapshot.equalizer.preamp_db, 12.0);
        assert_eq!(snapshot.equalizer.bands[0], 12.0);
        assert_eq!(snapshot.equalizer.bands[1], -12.0);

        let saved = Settings::load_from(&paths);
        assert_eq!(saved.equalizer, snapshot.equalizer);
        engine.shutdown().await;
    }

    #[tokio::test]
    async fn disliked_tracks_are_persisted_and_filtered_from_wave_batches() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = Paths::with_base(dir.path());
        let mut options = EngineOptions::new(paths.clone());
        options.force_null_audio = true;
        let engine = Engine::new(options).await.expect("engine");

        let keep = yandex_track("101");
        let disliked = yandex_track("202");
        let local = local_track(1);

        assert!(!engine.inner.remember_dislike(&local));
        assert!(engine.inner.remember_dislike(&disliked));
        assert!(!engine.inner.remember_dislike(&disliked));

        let batch = vec![keep.clone(), disliked, local.clone()];
        assert_eq!(
            engine.inner.without_disliked(batch.clone()),
            vec![keep.clone(), local.clone()]
        );
        engine.shutdown().await;

        let mut options = EngineOptions::new(paths);
        options.force_null_audio = true;
        let engine = Engine::new(options).await.expect("engine");
        assert_eq!(engine.inner.without_disliked(batch), vec![keep, local]);
        engine.shutdown().await;
    }
}
