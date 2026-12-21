use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui::{self, AtomExt as _, Color32};
use rump_core::util::format_duration;
use rump_core::{
    AlbumSummary, EqualizerSettings, HistoryEntry, HotkeysSettings, MessageLevel, PlaybackStatus,
    PlayerSnapshot, PlaylistSummary, QueueSnapshot, RepeatMode, SearchResponse, SearchResult,
    SearchResultKind, Track, TrackSource, VizFrame,
};
use serde_json::{Value, json};

use crate::equalizer::equalizer_ui;
use crate::hotkeys::{self, HotkeyAction, IN_APP_HOTKEYS};
use crate::icons::{Icon, IconButton, paint_icon};
use crate::prefs::{Language, RecentWave, SelectedPlaylist, UiState};
use crate::state::{
    Notice, Reply, SharedModel, SpawnedDaemon, UiCommand, Versions, lock_model,
};
use crate::theme::*;
use crate::tray::WindowAction;

const PANEL_MARGIN: f32 = 0.0;
const MIN_PLAYLIST_HEIGHT: f32 = 132.0;
const VIZ_HEIGHT: f32 = 120.0;
const VIZ_FRAME_ESTIMATE: f32 = 155.0;
const EQ_FRAME_ESTIMATE: f32 = 151.0;
const MIN_VIZ_HEIGHT: f32 = 48.0;
const MAX_VIZ_HEIGHT: f32 = 320.0;
// Keep the visualizer compact while the equalizer is open so both fit in the default window.
const VIZ_HEIGHT_WITH_EQ: f32 = 64.0;
const PLAYLIST_GAP: f32 = 6.0;
const WINDOW_SIZE_DEBOUNCE: Duration = Duration::from_millis(400);
const EQ_SEND_INTERVAL: Duration = Duration::from_millis(80);
const QUEUE_ROW_HEIGHT: f32 = 18.0;
const HISTORY_ROW_HEIGHT: f32 = 20.0;
const TREE_ROW_HEIGHT: f32 = 17.0;
/// Height and font multiplier for the currently playing row.
const CURRENT_ROW_SCALE: f32 = 1.2;
const ROW_FONT_SIZE: f32 = 10.5;
const CURRENT_ROW_FONT_SIZE: f32 = ROW_FONT_SIZE * CURRENT_ROW_SCALE;
const SETTINGS_SIDEBAR_WIDTH: f32 = 136.0;
const SETTINGS_LANGUAGE_MATCH: &str = "Language Interface interface language locale translation";
const SETTINGS_YANDEX_MATCH: &str =
    "Yandex Music YM account connected connection logout log out sign in token";
const SETTINGS_IN_APP_HEADER: &str = "In-app (window focused)";
const SETTINGS_GLOBAL_HEADER: &str = "Global (X11)";
const SETTINGS_GLOBAL_NOTE_ENABLED: &str = "Configured in settings.json (hotkeys)";
const SETTINGS_GLOBAL_NOTE_DISABLED: &str = "Disabled in settings.json";
const SETTINGS_NO_BINDINGS: &str = "No bindings configured";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Queue,
    Search,
    History,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    Interface,
    Hotkeys,
    Yandex,
}

impl SettingsTab {
    const ALL: [Self; 3] = [Self::Interface, Self::Hotkeys, Self::Yandex];

    fn label(self) -> &'static str {
        match self {
            Self::Interface => "Interface",
            Self::Hotkeys => "Hotkeys",
            Self::Yandex => "Yandex",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Service {
    Yandex,
    Local,
}

/// Identifies an expandable/collapsible node in the search result tree.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum SearchNodeKey {
    GroupArtists,
    GroupAlbums,
    GroupSongs,
    GroupLocal,
    Artist(String),
    Album(String),
}

/// Async lazy-load state for tree children fetched over IPC.
#[derive(Debug, Clone, PartialEq)]
enum LoadState<T> {
    Loading,
    Loaded(T),
    Failed(String),
}

enum PendingLoadKind {
    ArtistAlbums(String),
    AlbumTracks(String),
}

struct PendingSearchLoad {
    generation: u64,
    kind: PendingLoadKind,
    rx: Receiver<Reply>,
}

enum SearchAction {
    Toggle(SearchNodeKey),
    PlayArtist(String),
    PlayAlbum(String),
    SelectAlbum(String),
    PlayTracks {
        tracks: Vec<Track>,
        start: usize,
        source: &'static str,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AddToPlaylistPending {
    Add,
    Create,
}

struct AddToPlaylistDialog {
    tracks: Vec<Track>,
    filter: String,
    new_title: String,
    pending: Option<(AddToPlaylistPending, Receiver<Reply>)>,
    error: Option<String>,
}

impl AddToPlaylistDialog {
    fn new(tracks: Vec<Track>) -> Self {
        Self {
            tracks,
            filter: String::new(),
            new_title: String::new(),
            pending: None,
            error: None,
        }
    }
}

enum PlaylistDialogAction {
    Add(PlaylistSummary),
    Create(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SongContextMenuAction {
    AddToPlaylist,
    Wave,
}

#[derive(Debug, Clone)]
struct SongContextMenuState {
    tracks: Vec<Track>,
    pos: egui::Pos2,
    item_rects: Vec<egui::Rect>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SelectionScope {
    Queue,
    SearchSongs,
    SearchLocal,
    AlbumTracks(String),
    History,
}

#[derive(Debug, Default)]
struct SongSelectionState {
    scope: Option<SelectionScope>,
    anchor: Option<usize>,
    selected: HashSet<usize>,
}

impl SongSelectionState {
    fn clear(&mut self) {
        self.scope = None;
        self.anchor = None;
        self.selected.clear();
    }

    fn is_selected(&self, scope: &SelectionScope, pos: usize) -> bool {
        self.scope.as_ref() == Some(scope) && self.selected.contains(&pos)
    }

    fn select_positions(
        &mut self,
        scope: &SelectionScope,
        anchor: usize,
        positions: impl IntoIterator<Item = usize>,
    ) {
        self.scope = Some(scope.clone());
        self.anchor = Some(anchor);
        self.selected = positions.into_iter().collect();
    }

    fn primary_click(&mut self, scope: &SelectionScope, pos: usize, shift: bool, ctrl: bool) {
        if ctrl {
            if self.scope.as_ref() != Some(scope) {
                self.scope = Some(scope.clone());
                self.selected.clear();
                self.selected.insert(pos);
            } else if !self.selected.remove(&pos) {
                self.selected.insert(pos);
            }
            self.anchor = Some(pos);
        } else if shift && self.scope.as_ref() == Some(scope) {
            let anchor = self.anchor.unwrap_or(pos);
            let (low, high) = if anchor <= pos {
                (anchor, pos)
            } else {
                (pos, anchor)
            };
            self.selected = (low..=high).collect();
            self.anchor = Some(anchor);
        } else {
            self.scope = Some(scope.clone());
            self.anchor = Some(pos);
            self.selected.clear();
            if shift {
                self.selected.insert(pos);
            }
        }
    }

    fn right_click(&mut self, scope: &SelectionScope, pos: usize) -> Vec<usize> {
        if self.is_selected(scope, pos) {
            let mut positions: Vec<usize> = self.selected.iter().copied().collect();
            positions.sort_unstable();
            positions
        } else {
            self.scope = Some(scope.clone());
            self.anchor = Some(pos);
            self.selected.clear();
            self.selected.insert(pos);
            vec![pos]
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LyricLine {
    time_ms: u64,
    text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ParsedLyrics {
    timed: bool,
    lines: Vec<LyricLine>,
}

const LYRICS_SCROLL_DURATION: Duration = Duration::from_millis(320);
const LYRICS_FONT_MAX: f32 = 26.0;
const LYRICS_FONT_MIN: f32 = 11.0;
const LYRICS_NEXT_FONT_RATIO: f32 = 0.8;
const LYRICS_NEXT_FONT_MIN: f32 = 9.5;
const LYRICS_LINE_HEIGHT_EM: f32 = 1.3;
const LYRICS_PANEL_MARGIN: f32 = 8.0;
const LYRICS_PANEL_PADDING: egui::Vec2 = egui::vec2(14.0, 8.0);
const LYRICS_ACTION_SIZE: f32 = 18.0;
const LYRICS_ACTION_GAP: f32 = 8.0;
const LYRICS_ACTION_WIDTH: f32 = LYRICS_ACTION_SIZE + LYRICS_ACTION_GAP;

#[derive(Debug, Clone, Default)]
struct LyricsAnimation {
    last_index: Option<usize>,
    transition: Option<LyricsTransition>,
}

#[derive(Debug, Clone)]
struct LyricsTransition {
    from: usize,
    to: usize,
    started_at: Instant,
}

pub struct RumpApp {
    socket: PathBuf,
    shared: SharedModel,
    command_tx: Sender<UiCommand>,
    spawned_daemon: Option<SpawnedDaemon>,

    synced: Versions,
    snapshot: PlayerSnapshot,
    queue: QueueSnapshot,
    history: Vec<HistoryEntry>,
    viz: VizFrame,
    connected: bool,
    connection_error: Option<String>,
    notices: VecDeque<Notice>,

    tab: Tab,
    service: Service,
    viz_height: f32,
    queue_follow_track: Option<String>,
    queue_scroll_target: Option<f32>,
    search_query: String,
    searching: bool,
    search_results: Option<SearchResponse>,
    search_error: Option<String>,
    search_rx: Option<Receiver<Reply>>,
    search_tree_expanded: HashSet<SearchNodeKey>,
    search_tree_initialized: bool,
    artist_albums: HashMap<String, LoadState<Vec<AlbumSummary>>>,
    album_tracks: HashMap<String, LoadState<Vec<Track>>>,
    search_loads: Vec<PendingSearchLoad>,
    search_generation: u64,
    pending_album_select: Option<String>,

    playlists: Vec<PlaylistSummary>,
    playlists_rx: Option<Receiver<Reply>>,
    playlists_loaded: bool,
    selected_playlist: Option<SelectedPlaylist>,
    playlist_filter: String,
    add_to_playlist: Option<AddToPlaylistDialog>,
    selection: SongSelectionState,
    ui_state: UiState,
    ui_state_path: PathBuf,
    restore_pending: bool,
    yandex_configured_seen: bool,



    seek_preview: Option<f32>,
    volume_preview: Option<u8>,
    show_controls: bool,
    show_playlist: bool,
    show_viz: bool,
    show_eq: bool,
    show_lyrics: bool,
    show_lyrics_window: bool,
    show_settings: bool,
    settings_tab: SettingsTab,
    settings_filter: String,
    lyrics_parsed: ParsedLyrics,
    lyrics_track_id: Option<String>,
    lyrics_pending: Option<(String, Receiver<Reply>)>,
    lyrics_anim: LyricsAnimation,
    lyrics_window_active: Option<usize>,
    state_updated_at: Instant,

    eq_draft: EqualizerSettings,
    eq_synced_snapshot: EqualizerSettings,
    eq_last_sent: Option<EqualizerSettings>,
    eq_pending_send: Option<EqualizerSettings>,
    eq_last_send_at: Instant,
    eq_was_dragging: bool,

    last_window_size: Option<[f32; 2]>,
    pending_window_size: Option<[f32; 2]>,
    window_size_deadline: Option<Instant>,

    window_rx: Receiver<WindowAction>,
    window_visible: bool,
    hotkeys: HotkeysSettings,
}

impl RumpApp {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        socket: PathBuf,
        shared: SharedModel,
        command_tx: Sender<UiCommand>,
        spawned_daemon: Option<SpawnedDaemon>,
        window_rx: Receiver<WindowAction>,
        hotkeys: HotkeysSettings,
        ui_state: UiState,
    ) -> Self {
        apply_visuals(&cc.egui_ctx);
        let ui_state_path = UiState::path();
        let selected_playlist = ui_state.last_playlist.clone();
        let show_controls = ui_state.show_controls;
        let show_playlist = ui_state.show_playlist;
        let show_viz = ui_state.show_viz;
        let show_eq = ui_state.show_eq;
        let show_lyrics = ui_state.show_lyrics;
        let restore_pending = selected_playlist.is_some();
        let eq_draft = EqualizerSettings::default();
        Self {
            socket,
            shared,
            command_tx,
            spawned_daemon,
            synced: Versions::default(),
            snapshot: PlayerSnapshot::default(),
            queue: QueueSnapshot::default(),
            history: Vec::new(),
            viz: VizFrame::default(),
            connected: false,
            connection_error: None,
            notices: VecDeque::new(),
            tab: Tab::Queue,
            service: Service::Yandex,
            viz_height: VIZ_HEIGHT,
            queue_follow_track: None,
            queue_scroll_target: None,
            search_query: String::new(),
            searching: false,
            search_results: None,
            search_error: None,
            search_rx: None,
            search_tree_expanded: HashSet::new(),
            search_tree_initialized: false,
            artist_albums: HashMap::new(),
            album_tracks: HashMap::new(),
            search_loads: Vec::new(),
            search_generation: 0,
            pending_album_select: None,
            playlists: Vec::new(),
            playlists_rx: None,
            playlists_loaded: false,
            selected_playlist,
            playlist_filter: String::new(),
            add_to_playlist: None,
            selection: SongSelectionState::default(),
            ui_state,
            ui_state_path,
            restore_pending,
            yandex_configured_seen: false,

            seek_preview: None,
            volume_preview: None,
            show_controls,
            show_playlist,
            show_viz,
            show_eq,
            show_lyrics,
            show_lyrics_window: false,
            show_settings: false,
            settings_tab: SettingsTab::Interface,
            settings_filter: String::new(),
            lyrics_parsed: ParsedLyrics::default(),
            lyrics_track_id: None,
            lyrics_pending: None,
            lyrics_anim: LyricsAnimation::default(),
            lyrics_window_active: None,
            state_updated_at: Instant::now(),
            eq_draft: eq_draft.clone(),
            eq_synced_snapshot: eq_draft,
            eq_last_sent: None,
            eq_pending_send: None,
            eq_last_send_at: Instant::now() - EQ_SEND_INTERVAL,
            eq_was_dragging: false,
            last_window_size: None,
            pending_window_size: None,
            window_size_deadline: None,
            window_rx,
            window_visible: true,
            hotkeys,
        }
    }

    fn sync_model(&mut self) {
        let mut model = lock_model(&self.shared);
        self.connected = model.connected;
        self.connection_error = model.connection_error.clone();
        let versions = model.versions;
        if versions.state != self.synced.state {
            self.snapshot = model.snapshot.clone();
            self.synced.state = versions.state;
            self.state_updated_at = Instant::now();
            if self.volume_preview == Some(self.snapshot.volume) {
                self.volume_preview = None;
            }
        }
        if versions.queue != self.synced.queue {
            self.queue = model.queue.clone();
            self.synced.queue = versions.queue;
            if matches!(self.selection.scope, Some(SelectionScope::Queue)) {
                self.selection.clear();
            }
        }
        if versions.history != self.synced.history {
            self.history = model.history.clone();
            self.synced.history = versions.history;
            if matches!(self.selection.scope, Some(SelectionScope::History)) {
                self.selection.clear();
            }
        }
        if versions.viz != self.synced.viz {
            self.viz = model.viz.clone();
            self.synced.viz = versions.viz;
        }
        while let Some(notice) = model.notices.pop_front() {
            self.notices.push_back(notice);
        }
        drop(model);
        self.sync_equalizer_snapshot();

        let now = Instant::now();
        while self
            .notices
            .front()
            .is_some_and(|notice| now.duration_since(notice.at) > Duration::from_secs(8))
        {
            self.notices.pop_front();
        }

        let polled = self.search_rx.as_ref().and_then(|rx| match rx.try_recv() {
            Ok(reply) => Some(Ok(reply)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("search worker stopped".to_string())),
        });
        if let Some(polled) = polled {
            self.search_rx = None;
            self.searching = false;
            match polled {
                Ok(Ok(value)) => match serde_json::from_value::<SearchResponse>(value) {
                    Ok(response) => {
                        self.reset_search_tree();
                        self.search_results = Some(response);
                        self.search_error = None;
                    }
                    Err(err) => {
                        self.search_results = None;
                        self.search_error = Some(format!("invalid search response: {err}"));
                    }
                },
                Ok(Err(err)) => {
                    self.search_results = None;
                    self.search_error = Some(err);
                }
                Err(err) => {
                    self.search_results = None;
                    self.search_error = Some(err);
                }
            }
        }

        self.poll_playlists_reply();
        self.poll_add_to_playlist();
        self.poll_search_loads();

        let yandex = self.snapshot.yandex_configured;
        if self.yandex_configured_seen && !yandex {
            self.reset_playlists();
        }
        self.yandex_configured_seen = yandex;
        if yandex && !self.playlists_loaded && self.playlists_rx.is_none() {
            self.fetch_playlists();
        }
        if self.connected && yandex && self.restore_pending {
            self.restore_last_playlist();
        }

        self.poll_lyrics();
        self.ensure_lyrics();
    }

    fn poll_lyrics(&mut self) {
        let Some((track_id, rx)) = self.lyrics_pending.as_ref() else {
            return;
        };
        let reply = match rx.try_recv() {
            Ok(reply) => Some(Ok(reply)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("lyrics worker stopped".to_string())),
        };
        let Some(reply) = reply else {
            return;
        };
        let track_id = track_id.clone();
        self.lyrics_pending = None;
        let text = match reply {
            Ok(Ok(value)) => value
                .get("lyrics")
                .and_then(Value::as_str)
                .map(String::from),
            Ok(Err(_)) | Err(_) => None,
        };
        self.lyrics_track_id = Some(track_id);
        self.lyrics_parsed = parse_lyrics(text.as_deref().unwrap_or(""));
        self.lyrics_anim = LyricsAnimation::default();
        self.lyrics_window_active = None;
    }

    fn ensure_lyrics(&mut self) {
        let Some(track_id) = self.snapshot.track.as_ref().map(|track| track.id.clone()) else {
            self.lyrics_parsed = ParsedLyrics::default();
            self.lyrics_track_id = None;
            self.lyrics_pending = None;
            self.lyrics_anim = LyricsAnimation::default();
            self.lyrics_window_active = None;
            return;
        };
        if !self.show_lyrics && !self.show_lyrics_window {
            return;
        }
        if self.lyrics_track_id.as_deref() == Some(track_id.as_str())
            || self
                .lyrics_pending
                .as_ref()
                .is_some_and(|(pending, _)| pending == &track_id)
        {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.lyrics_pending = Some((track_id, rx));
        self.lyrics_parsed = ParsedLyrics::default();
        self.lyrics_track_id = None;
        self.lyrics_anim = LyricsAnimation::default();
        self.lyrics_window_active = None;
        let _ = self.command_tx.send(UiCommand {
            action: "lyrics".to_string(),
            params: json!({}),
            reply: Some(tx),
        });
    }

    fn reset_playlists(&mut self) {
        self.playlists.clear();
        self.playlists_rx = None;
        self.playlists_loaded = false;
    }

    fn fetch_playlists(&mut self) {
        if self.playlists_rx.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.playlists_rx = Some(rx);
        let _ = self.command_tx.send(UiCommand {
            action: "playlists".to_string(),
            params: json!({}),
            reply: Some(tx),
        });
    }

    fn poll_playlists_reply(&mut self) {
        let polled = self
            .playlists_rx
            .as_ref()
            .and_then(|rx| match rx.try_recv() {
                Ok(reply) => Some(Ok(reply)),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    Some(Err("playlists worker stopped".to_string()))
                }
            });
        let Some(polled) = polled else {
            return;
        };
        self.playlists_rx = None;
        self.playlists_loaded = true;
        match polled {
            Ok(Ok(value)) => match serde_json::from_value::<Vec<PlaylistSummary>>(value) {
                Ok(playlists) => self.playlists = playlists,
                Err(err) => self.add_notice(
                    MessageLevel::Error,
                    format!("Failed to load playlists: {err}"),
                ),
            },
            Ok(Err(err)) => self.add_notice(
                MessageLevel::Error,
                format!("Failed to load playlists: {err}"),
            ),
            Err(err) => self.add_notice(
                MessageLevel::Error,
                format!("Failed to load playlists: {err}"),
            ),
        }
    }

    fn open_add_to_playlist(&mut self, tracks: &[Track]) {
        let tracks: Vec<Track> = tracks
            .iter()
            .filter(|track| track_yandex_id(track).is_some())
            .cloned()
            .collect();
        if tracks.is_empty() {
            return;
        }
        self.add_to_playlist = Some(AddToPlaylistDialog::new(tracks));
        self.fetch_playlists();
    }

    fn poll_add_to_playlist(&mut self) {
        let polled = self
            .add_to_playlist
            .as_ref()
            .and_then(|dialog| dialog.pending.as_ref())
            .and_then(|(_, rx)| match rx.try_recv() {
                Ok(reply) => Some(Ok(reply)),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err("playlist worker stopped".to_string())),
            });
        let Some(polled) = polled else {
            return;
        };
        let Some((pending, _)) = self
            .add_to_playlist
            .as_mut()
            .and_then(|dialog| dialog.pending.take())
        else {
            return;
        };
        let outcome: std::result::Result<Option<PlaylistSummary>, String> = match polled {
            Ok(Ok(value)) => {
                let created = if pending == AddToPlaylistPending::Create {
                    serde_json::from_value::<PlaylistSummary>(value).ok()
                } else {
                    None
                };
                Ok(created)
            }
            Ok(Err(err)) => Err(format!(
                "{}: {err}",
                match pending {
                    AddToPlaylistPending::Add => "Failed to add to playlist",
                    AddToPlaylistPending::Create => "Failed to create playlist",
                }
            )),
            Err(err) => Err(err),
        };
        match outcome {
            Ok(created) => {
                if let Some(playlist) = created
                    && !self.playlists.iter().any(|existing| {
                        existing.uid == playlist.uid && existing.kind == playlist.kind
                    })
                {
                    self.playlists.insert(0, playlist);
                }
                self.add_to_playlist = None;
            }
            Err(error) => {
                if let Some(dialog) = self.add_to_playlist.as_mut() {
                    dialog.error = Some(error);
                }
            }
        }
    }

    fn add_to_playlist_window(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.add_to_playlist.take() else {
            return;
        };
        let playlists = self.playlists.clone();
        let loading = self.playlists_rx.is_some();
        let tx = self.command_tx.clone();
        let mut open = true;
        let mut cancel_clicked = false;
        let mut requested: Option<PlaylistDialogAction> = None;
        egui::Window::new("Add to playlist")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(280.0)
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
            .show(ctx, |ui| {
                ui.set_min_width(260.0);
                ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                let heading = if dialog.tracks.len() == 1 {
                    truncate(&track_display(&dialog.tracks[0]), 48)
                } else {
                    format!("{} songs", dialog.tracks.len())
                };
                ui.label(egui::RichText::new(heading).size(11.0).strong());
                ui.label(egui::RichText::new("Choose a playlist:").weak().size(10.0));
                let busy = dialog.pending.is_some();
                if !playlists.is_empty() {
                    ui.add_enabled(
                        !busy,
                        egui::TextEdit::singleline(&mut dialog.filter)
                            .hint_text("Filter playlists")
                            .desired_width(f32::INFINITY)
                            .font(egui::TextStyle::Small),
                    );
                }
                let query = dialog.filter.trim().to_lowercase();
                let matching: Vec<&PlaylistSummary> = playlists
                    .iter()
                    .filter(|playlist| playlist_matches(&playlist.title, &query))
                    .collect();
                let row_width = (ui.available_width() - 4.0).max(120.0);
                egui::ScrollArea::vertical()
                    .id_salt("add_to_playlist_list")
                    .max_height(180.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        if loading && playlists.is_empty() {
                            ui.horizontal(|ui| {
                                ui.add(egui::Spinner::new().size(10.0));
                                ui.label(
                                    egui::RichText::new("Loading playlists...")
                                        .weak()
                                        .size(10.0),
                                );
                            });
                        } else if playlists.is_empty() {
                            ui.label(
                                egui::RichText::new("No user playlists yet.")
                                    .weak()
                                    .size(10.0),
                            );
                        } else if matching.is_empty() {
                            ui.label(
                                egui::RichText::new("No matching playlists.")
                                    .weak()
                                    .size(10.0),
                            );
                        } else {
                            for playlist in matching {
                                let label =
                                    egui::RichText::new(truncate(&playlist.title, 40)).size(10.5);
                                if ui
                                    .add_enabled(
                                        !busy,
                                        egui::Button::new(label)
                                            .min_size(egui::vec2(row_width, 19.0))
                                            .small(),
                                    )
                                    .clicked()
                                {
                                    requested = Some(PlaylistDialogAction::Add(playlist.clone()));
                                }
                            }
                        }
                    });
                ui.separator();
                ui.label(egui::RichText::new("Create new playlist").weak().size(10.0));
                let edit = ui.add_enabled(
                    !busy,
                    egui::TextEdit::singleline(&mut dialog.new_title)
                        .hint_text("Playlist name")
                        .desired_width(f32::INFINITY)
                        .font(egui::TextStyle::Small),
                );
                let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let can_create = !busy && !dialog.new_title.trim().is_empty();
                let create_clicked = ui
                    .add_enabled(
                        can_create,
                        egui::Button::new(egui::RichText::new("Create and add").size(10.5)).small(),
                    )
                    .clicked();
                if (create_clicked || entered) && can_create {
                    requested = Some(PlaylistDialogAction::Create(
                        dialog.new_title.trim().to_string(),
                    ));
                }
                if busy {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(10.0));
                        let text = match dialog.pending.as_ref().map(|(kind, _)| *kind) {
                            Some(AddToPlaylistPending::Create) => "Creating playlist...",
                            _ => "Adding to playlist...",
                        };
                        ui.label(egui::RichText::new(text).weak().size(10.0));
                    });
                }
                if let Some(error) = &dialog.error {
                    ui.label(
                        egui::RichText::new(truncate(error, 120))
                            .size(10.0)
                            .color(ERROR_COLOR),
                    );
                }
                if ui
                    .add_enabled(
                        !busy,
                        egui::Button::new(egui::RichText::new("Cancel").size(10.5)).small(),
                    )
                    .clicked()
                {
                    cancel_clicked = true;
                }
            });
        if cancel_clicked {
            open = false;
        }
        match requested {
            Some(PlaylistDialogAction::Add(playlist)) => {
                dialog.error = None;
                let (reply_tx, reply_rx) = std::sync::mpsc::channel();
                dialog.pending = Some((AddToPlaylistPending::Add, reply_rx));
                let _ = tx.send(UiCommand {
                    action: "playlist_add_track".to_string(),
                    params: json!({
                        "uid": playlist.uid,
                        "kind": playlist.kind,
                        "tracks": dialog.tracks.clone(),
                    }),
                    reply: Some(reply_tx),
                });
            }
            Some(PlaylistDialogAction::Create(title)) => {
                dialog.error = None;
                let (reply_tx, reply_rx) = std::sync::mpsc::channel();
                dialog.pending = Some((AddToPlaylistPending::Create, reply_rx));
                let _ = tx.send(UiCommand {
                    action: "playlist_create".to_string(),
                    params: json!({
                        "title": title,
                        "tracks": dialog.tracks.clone(),
                    }),
                    reply: Some(reply_tx),
                });
            }
            None => {}
        }
        if open {
            self.add_to_playlist = Some(dialog);
        }
    }

    fn yandex_playlist_title(&self) -> String {
        match self.snapshot.source.as_deref() {
            Some("mywave") => "My Wave".to_string(),
            Some("liked") => "Liked".to_string(),
            Some("playlist") => self
                .selected_playlist
                .as_ref()
                .map(|playlist| playlist.title().to_string())
                .unwrap_or_else(|| "Playlist".to_string()),
            Some("wave") => self
                .selected_playlist
                .as_ref()
                .map(|playlist| playlist.title().to_string())
                .unwrap_or_else(|| "Wave".to_string()),
            Some("chart") => self
                .selected_playlist
                .as_ref()
                .map(|playlist| playlist.title().to_string())
                .unwrap_or_else(|| "Chart".to_string()),
            _ => self
                .selected_playlist
                .as_ref()
                .map(|playlist| playlist.title().to_string())
                .unwrap_or_else(|| "My Wave".to_string()),
        }
    }

    fn restore_last_playlist(&mut self) {
        self.restore_pending = false;
        if let Some(playlist) = self.selected_playlist.clone() {
            self.send_playlist_command(&playlist, false);
        }
    }

    fn select_playlist(&mut self, playlist: SelectedPlaylist) {
        self.selected_playlist = Some(playlist.clone());
        self.restore_pending = false;
        self.ui_state
            .set_last_playlist(&self.ui_state_path, Some(playlist.clone()));
        if let SelectedPlaylist::Wave { track_id, label } = &playlist {
            self.ui_state.push_recent_wave(
                &self.ui_state_path,
                RecentWave {
                    track_id: track_id.clone(),
                    label: label.clone(),
                },
            );
        }
        self.send_playlist_command(&playlist, true);
    }

    fn send_playlist_command(&self, playlist: &SelectedPlaylist, autoplay: bool) {
        match playlist {
            SelectedPlaylist::MyWave => {
                send_cmd(&self.command_tx, "mywave", json!({ "autoplay": autoplay }))
            }
            SelectedPlaylist::Liked => {
                send_cmd(&self.command_tx, "liked", json!({ "autoplay": autoplay }))
            }
            SelectedPlaylist::User { uid, kind, .. } => send_cmd(
                &self.command_tx,
                "playlist",
                json!({ "uid": uid, "kind": kind, "autoplay": autoplay }),
            ),
            SelectedPlaylist::Wave { track_id, .. } => send_cmd(
                &self.command_tx,
                "wave",
                json!({ "track_id": track_id, "autoplay": autoplay }),
            ),
            SelectedPlaylist::Chart { chart_type, .. } => send_cmd(
                &self.command_tx,
                "chart",
                json!({ "chart_type": chart_type, "autoplay": autoplay }),
            ),
        }
    }

    fn start_wave_by_track(&mut self, track: &Track) {
        let Some(track_id) = track_yandex_id(track) else {
            return;
        };
        self.select_playlist(SelectedPlaylist::Wave {
            track_id: track_id.to_string(),
            label: wave_by_song_label(track),
        });
    }

    fn logout_yandex(&mut self) {
        self.reset_playlists();
        self.reset_search_tree();
        self.playlists_loaded = true;
        self.selected_playlist = None;
        self.restore_pending = false;
        self.ui_state.set_last_playlist(&self.ui_state_path, None);
        send_cmd(&self.command_tx, "auth_clear", json!({}));
    }

    fn add_notice(&mut self, level: MessageLevel, text: impl Into<String>) {
        self.notices.push_back(Notice {
            level,
            text: text.into(),
            at: Instant::now(),
        });
        while self.notices.len() > 12 {
            self.notices.pop_front();
        }
    }

    fn start_search(&mut self) {
        let query = self.search_query.trim().to_string();
        if query.is_empty() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.search_rx = Some(rx);
        self.searching = true;
        self.search_error = None;
        self.reset_search_tree();
        let _ = self.command_tx.send(UiCommand {
            action: "search".to_string(),
            params: json!({ "query": query }),
            reply: Some(tx),
        });
    }

    /// Reconcile the local equalizer draft with snapshots coming from the core.
    ///
    /// Snapshots that simply echo our own most recent edit are ignored so the
    /// slider does not snap back while the user is still dragging. External
    /// changes (e.g. presets applied by another client) are adopted.
    fn sync_equalizer_snapshot(&mut self) {
        let incoming = self.snapshot.equalizer.clone().clamped();
        if incoming == self.eq_synced_snapshot {
            return;
        }
        self.eq_synced_snapshot = incoming.clone();
        match &self.eq_last_sent {
            Some(last_sent) if *last_sent == incoming => {
                self.eq_last_sent = None;
            }
            Some(_) => {
                // Stale echo of an earlier edit; keep the newer local draft.
            }
            None => {
                self.eq_draft = incoming;
            }
        }
    }

    fn flush_eq_send(&mut self) {
        let Some(pending) = self.eq_pending_send.take() else {
            return;
        };
        let settings = pending.clamped();
        self.eq_last_sent = Some(settings.clone());
        self.eq_last_send_at = Instant::now();
        send_cmd(
            &self.command_tx,
            "equalizer",
            json!({
                "enabled": settings.enabled,
                "preamp_db": settings.preamp_db,
                "bands": settings.bands,
            }),
        );
    }

    fn equalizer_widget_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let result = equalizer_ui(ui, &mut self.eq_draft);
        if result.changed {
            self.eq_pending_send = Some(self.eq_draft.clone());
        }
        if self.eq_pending_send.is_some() {
            let now = Instant::now();
            let throttle_ok = now.duration_since(self.eq_last_send_at) >= EQ_SEND_INTERVAL;
            let released = self.eq_was_dragging && !result.dragging;
            if !result.dragging || released || throttle_ok {
                self.flush_eq_send();
            } else {
                ui.ctx().request_repaint_after(
                    EQ_SEND_INTERVAL.saturating_sub(now.duration_since(self.eq_last_send_at)),
                );
            }
        }
        self.eq_was_dragging = result.dragging;
        result.changed
    }

    fn track_window_size(&mut self, ctx: &egui::Context) {
        let observed = ctx
            .input(|input| input.viewport().inner_rect)
            .map(|rect| [rect.width(), rect.height()])
            .filter(|size| size[0] >= 1.0 && size[1] >= 1.0)
            .or_else(|| {
                // Wayland does not expose window position, so `inner_rect` is
                // None there; the content rect always reflects the inner size.
                let rect = ctx.content_rect();
                (rect.width() >= 1.0 && rect.height() >= 1.0)
                    .then_some([rect.width(), rect.height()])
            });
        if let Some(size) = observed {
            let changed = match self.last_window_size {
                None => true,
                Some(last) => (last[0] - size[0]).abs() > 0.5 || (last[1] - size[1]).abs() > 0.5,
            };
            if changed {
                self.last_window_size = Some(size);
                self.pending_window_size = Some(size);
                self.window_size_deadline = Some(Instant::now() + WINDOW_SIZE_DEBOUNCE);
            }
        }
        if let Some(deadline) = self.window_size_deadline {
            let now = Instant::now();
            if now >= deadline {
                self.flush_window_size();
            } else {
                ctx.request_repaint_after(deadline.saturating_duration_since(now));
            }
        }
    }

    fn flush_window_size(&mut self) {
        self.window_size_deadline = None;
        let Some(size) = self.pending_window_size.take() else {
            return;
        };
        let _ = self
            .ui_state
            .set_window_size(&self.ui_state_path, size[0], size[1]);
    }

    fn persist_visibility(&mut self) {
        self.ui_state.set_visibility(
            &self.ui_state_path,
            self.show_controls,
            self.show_playlist,
            self.show_viz,
            self.show_eq,
            self.show_lyrics,
        );
    }

    fn reset_search_tree(&mut self) {
        self.search_generation = self.search_generation.wrapping_add(1);
        self.search_tree_expanded.clear();
        self.search_tree_initialized = false;
        self.artist_albums.clear();
        self.album_tracks.clear();
        self.search_loads.clear();
        self.pending_album_select = None;
        self.selection.clear();
    }

    fn poll_search_loads(&mut self) {
        if self.search_loads.is_empty() {
            return;
        }
        let generation = self.search_generation;
        let loads = std::mem::take(&mut self.search_loads);
        let mut remaining = Vec::new();
        for load in loads {
            if load.generation != generation {
                continue;
            }
            match load.rx.try_recv() {
                Ok(reply) => {
                    if load.generation != self.search_generation {
                        continue;
                    }
                    match load.kind {
                        PendingLoadKind::ArtistAlbums(id) => {
                            let state = match reply {
                                Ok(value) => {
                                    match serde_json::from_value::<Vec<AlbumSummary>>(value) {
                                        Ok(albums) => LoadState::Loaded(albums),
                                        Err(err) => {
                                            LoadState::Failed(format!("invalid albums: {err}"))
                                        }
                                    }
                                }
                                Err(err) => LoadState::Failed(err),
                            };
                            self.artist_albums.insert(id, state);
                        }
                        PendingLoadKind::AlbumTracks(id) => {
                            let state = match reply {
                                Ok(value) => match serde_json::from_value::<Vec<Track>>(value) {
                                    Ok(tracks) => LoadState::Loaded(tracks),
                                    Err(err) => LoadState::Failed(format!("invalid tracks: {err}")),
                                },
                                Err(err) => LoadState::Failed(err),
                            };
                            self.album_tracks.insert(id.clone(), state);
                            if self.pending_album_select.as_deref() == Some(id.as_str()) {
                                if let Some(LoadState::Loaded(tracks)) =
                                    self.album_tracks.get(&id)
                                {
                                    let len = tracks.len();
                                    self.selection.select_positions(
                                        &SelectionScope::AlbumTracks(id),
                                        0,
                                        0..len,
                                    );
                                }
                                self.pending_album_select = None;
                            }
                        }
                    }
                }
                Err(TryRecvError::Empty) => remaining.push(load),
                Err(TryRecvError::Disconnected) => {
                    let message = "request cancelled".to_string();
                    match load.kind {
                        PendingLoadKind::ArtistAlbums(id) => {
                            self.artist_albums.insert(id, LoadState::Failed(message));
                        }
                        PendingLoadKind::AlbumTracks(id) => {
                            self.album_tracks.insert(id.clone(), LoadState::Failed(message));
                            if self.pending_album_select.as_deref() == Some(id.as_str()) {
                                self.pending_album_select = None;
                            }
                        }
                    }
                }
            }
        }
        self.search_loads = remaining;
    }

    fn request_artist_albums(&mut self, artist_id: &str) {
        if self.artist_albums.contains_key(artist_id) {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.artist_albums
            .insert(artist_id.to_string(), LoadState::Loading);
        self.search_loads.push(PendingSearchLoad {
            generation: self.search_generation,
            kind: PendingLoadKind::ArtistAlbums(artist_id.to_string()),
            rx,
        });
        let _ = self.command_tx.send(UiCommand {
            action: "artist_albums".to_string(),
            params: json!({ "id": artist_id }),
            reply: Some(tx),
        });
    }

    fn request_album_tracks(&mut self, album_id: &str) {
        if self.album_tracks.contains_key(album_id) {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.album_tracks
            .insert(album_id.to_string(), LoadState::Loading);
        self.search_loads.push(PendingSearchLoad {
            generation: self.search_generation,
            kind: PendingLoadKind::AlbumTracks(album_id.to_string()),
            rx,
        });
        let _ = self.command_tx.send(UiCommand {
            action: "album_tracks".to_string(),
            params: json!({ "id": album_id }),
            reply: Some(tx),
        });
    }

    fn apply_search_action(&mut self, action: SearchAction) {
        match action {
            SearchAction::Toggle(key) => {
                if self.search_tree_expanded.remove(&key) {
                    return;
                }
                self.search_tree_expanded.insert(key.clone());
                match key {
                    SearchNodeKey::Artist(id) => self.request_artist_albums(&id),
                    SearchNodeKey::Album(id) => self.request_album_tracks(&id),
                    _ => {}
                }
            }
            SearchAction::PlayArtist(id) => {
                send_cmd(
                    &self.command_tx,
                    "artist",
                    json!({ "id": id, "replace_queue": false }),
                );
            }
            SearchAction::PlayAlbum(id) => {
                send_cmd(
                    &self.command_tx,
                    "album",
                    json!({ "id": id, "replace_queue": false }),
                );
            }
            SearchAction::SelectAlbum(id) => {
                self.search_tree_expanded
                    .insert(SearchNodeKey::Album(id.clone()));
                self.request_album_tracks(&id);
                if let Some(LoadState::Loaded(tracks)) = self.album_tracks.get(&id) {
                    let len = tracks.len();
                    self.selection.select_positions(
                        &SelectionScope::AlbumTracks(id),
                        0,
                        0..len,
                    );
                    self.pending_album_select = None;
                } else {
                    self.pending_album_select = Some(id);
                }
            }
            SearchAction::PlayTracks {
                tracks,
                start,
                source,
            } => {
                send_cmd(
                    &self.command_tx,
                    "play_tracks",
                    json!({
                        "tracks": tracks,
                        "start": start,
                        "source": source,
                        "replace_queue": false
                    }),
                );
            }
        }
    }

    fn ensure_search_groups_expanded(&mut self, response: &SearchResponse, service: Service) {
        if self.search_tree_initialized {
            return;
        }
        self.search_tree_initialized = true;
        if service == Service::Yandex {
            if response
                .catalog
                .iter()
                .any(|item| item.kind == SearchResultKind::Artist)
            {
                self.search_tree_expanded
                    .insert(SearchNodeKey::GroupArtists);
            }
            if response
                .catalog
                .iter()
                .any(|item| item.kind == SearchResultKind::Album)
            {
                self.search_tree_expanded.insert(SearchNodeKey::GroupAlbums);
            }
            if !response.tracks.is_empty() {
                self.search_tree_expanded.insert(SearchNodeKey::GroupSongs);
            }
        }
        if !response.local.is_empty() {
            self.search_tree_expanded.insert(SearchNodeKey::GroupLocal);
        }
    }

    fn toolbar_ui(&mut self, ui: &mut egui::Ui) {
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(4.0, 2.0);
            ui.spacing_mut().button_padding = egui::vec2(5.0, 2.0);
            ui.horizontal(|ui| {
                let (icon_rect, _) =
                    ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                crate::brand::paint_app_icon(ui.painter(), icon_rect);
                ui.label(
                    egui::RichText::new("RUMP")
                        .strong()
                        .size(14.0)
                        .color(LCD_GREEN),
                );
                let (text, color) = if self.connected {
                    ("on", OK_COLOR)
                } else {
                    ("off", ERROR_COLOR)
                };
                ui.label(egui::RichText::new(text).color(color).size(9.5));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            IconButton::new(Icon::Settings, egui::vec2(18.0, 18.0))
                                .active(self.show_settings)
                                .tooltip("Settings"),
                        )
                        .clicked()
                    {
                        self.show_settings = !self.show_settings;
                        if self.show_settings {
                            self.settings_filter.clear();
                        }
                    }
                    let visibility_before = (
                        self.show_controls,
                        self.show_playlist,
                        self.show_viz,
                        self.show_eq,
                        self.show_lyrics,
                    );
                    let toggle = |ui: &mut egui::Ui, on: &mut bool, label: &str, tip: &str| {
                        let button = egui::Button::new(egui::RichText::new(label).size(10.0))
                            .selected(*on)
                            .small();
                        if ui.add(button).on_hover_text(tip).clicked() {
                            *on = !*on;
                        }
                    };
                    let lyrics_before = self.show_lyrics;
                    toggle(
                        ui,
                        &mut self.show_lyrics,
                        "Lyrics",
                        "Show/hide lyrics in visualizer",
                    );
                    if self.show_lyrics != lyrics_before {
                        if self.show_lyrics {
                            self.show_viz = true;
                            self.ensure_lyrics();
                        } else if !self.show_lyrics_window {
                            self.lyrics_parsed = ParsedLyrics::default();
                            self.lyrics_track_id = None;
                            self.lyrics_pending = None;
                            self.lyrics_anim = LyricsAnimation::default();
                            self.lyrics_window_active = None;
                        }
                    }
                    toggle(ui, &mut self.show_viz, "Viz", "Show/hide visualizer");
                    toggle(
                        ui,
                        &mut self.show_playlist,
                        "Playlist",
                        "Show/hide playlist",
                    );
                    toggle(ui, &mut self.show_eq, "EQ", "Show/hide equalizer");
                    toggle(
                        ui,
                        &mut self.show_controls,
                        "Controls",
                        "Show/hide playback controls",
                    );
                    let visibility_after = (
                        self.show_controls,
                        self.show_playlist,
                        self.show_viz,
                        self.show_eq,
                        self.show_lyrics,
                    );
                    if visibility_before != visibility_after {
                        self.persist_visibility();
                    }
                });
            });
        });
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.show_settings {
            return;
        }
        let viewport_id = egui::ViewportId::from_hash_of("rump_settings_viewport");
        let builder = egui::ViewportBuilder::default()
            .with_title("Rump Settings")
            .with_app_id("rump-settings")
            .with_icon(Arc::new(crate::brand::window_icon()))
            .with_inner_size([620.0, 560.0])
            .with_min_inner_size([420.0, 300.0]);
        let close_requested = ctx.show_viewport_immediate(viewport_id, builder, |ui, class| {
            let close_requested = ui.input(|input| input.viewport().close_requested());
            match class {
                egui::ViewportClass::EmbeddedWindow => {
                    egui::Frame::new()
                        .inner_margin(10.0)
                        .show(ui, |ui| self.settings_ui(ui));
                }
                _ => {
                    egui::CentralPanel::default().show(ui, |ui| self.settings_ui(ui));
                }
            }
            close_requested
        });
        if close_requested {
            self.show_settings = false;
        }
    }

    fn lyrics_window(&mut self, ctx: &egui::Context) {
        if !self.show_lyrics_window {
            return;
        }
        let viewport_id = egui::ViewportId::from_hash_of("rump_lyrics_viewport");
        let builder = egui::ViewportBuilder::default()
            .with_title("Rump Lyrics")
            .with_app_id("rump-lyrics")
            .with_icon(Arc::new(crate::brand::window_icon()))
            .with_inner_size([420.0, 560.0])
            .with_min_inner_size([260.0, 220.0]);
        let close_requested = ctx.show_viewport_immediate(viewport_id, builder, |ui, class| {
            let close_requested = ui.input(|input| input.viewport().close_requested());
            match class {
                egui::ViewportClass::EmbeddedWindow => {
                    egui::Frame::new()
                        .inner_margin(10.0)
                        .show(ui, |ui| self.lyrics_window_ui(ui));
                }
                _ => {
                    egui::CentralPanel::default().show(ui, |ui| self.lyrics_window_ui(ui));
                }
            }
            close_requested
        });
        if close_requested {
            self.show_lyrics_window = false;
            if !self.show_lyrics {
                self.lyrics_parsed = ParsedLyrics::default();
                self.lyrics_track_id = None;
                self.lyrics_pending = None;
                self.lyrics_anim = LyricsAnimation::default();
                self.lyrics_window_active = None;
            }
        }
    }

    fn lyrics_window_ui(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
        let track = self.snapshot.track.clone();
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(14, 10))
            .show(ui, |ui| match &track {
                Some(track) => {
                    ui.label(
                        egui::RichText::new(&track.title)
                            .strong()
                            .size(14.0)
                            .color(TEXT_COLOR),
                    );
                    let artist = track.artist_line();
                    if !artist.is_empty() {
                        ui.add_space(2.0);
                        ui.label(egui::RichText::new(artist).size(11.0).color(MUTED_COLOR));
                    }
                }
                None => {
                    ui.label(
                        egui::RichText::new("No track playing")
                            .size(12.0)
                            .color(MUTED_COLOR),
                    );
                }
            });
        ui.separator();

        let parsed = self.lyrics_parsed.clone();
        if parsed.lines.is_empty() {
            let message = if self.lyrics_pending.is_some() {
                "Loading lyrics..."
            } else {
                "No lyrics for this track"
            };
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(14, 14))
                .show(ui, |ui| {
                    ui.label(egui::RichText::new(message).size(12.0).color(MUTED_COLOR));
                });
            self.lyrics_window_active = None;
            return;
        }

        let parsed = with_estimated_timing(&parsed, self.snapshot.duration_ms);
        let position_ms = self.effective_position_ms();
        let active = if parsed.timed {
            lyric_line_index(&parsed.lines, position_ms)
        } else {
            None
        };
        let upcoming = if parsed.timed {
            upcoming_lyric_line(&parsed.lines, position_ms)
        } else {
            None
        };
        let scroll_to_active = active.is_some() && active != self.lyrics_window_active;
        egui::ScrollArea::vertical()
            .id_salt("lyrics_window_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(0.0, 3.0);
                        for (index, line) in parsed.lines.iter().enumerate() {
                            let is_active = Some(index) == active;
                            let underline = upcoming
                                .filter(|(upcoming_index, _)| *upcoming_index == index)
                                .map(|(_, remaining)| remaining);
                            let row = egui::Frame::new()
                                .fill(if is_active {
                                    ACCENT
                                } else {
                                    Color32::TRANSPARENT
                                })
                                .corner_radius(4.0)
                                .inner_margin(egui::Margin::symmetric(9, 5))
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    let size = if is_active { 14.5 } else { 12.5 };
                                    let color = if is_active {
                                        ROW_SELECTED_TEXT
                                    } else {
                                        TEXT_COLOR
                                    };
                                    let label_rect = ui
                                        .vertical_centered(|ui| {
                                            let mut job = egui::text::LayoutJob::simple(
                                                line.text.clone(),
                                                egui::FontId::proportional(size),
                                                color,
                                                ui.available_width(),
                                            );
                                            job.halign = egui::Align::Center;
                                            ui.add(egui::Label::new(job).selectable(true)).rect
                                        })
                                        .inner;
                                    if let Some(remaining) = underline {
                                        paint_lyric_underline(
                                            ui.painter(),
                                            label_rect.left(),
                                            label_rect.bottom(),
                                            label_rect.width(),
                                            remaining,
                                        );
                                    }
                                });
                            if is_active && scroll_to_active {
                                ui.scroll_to_rect(row.response.rect, Some(egui::Align::Center));
                            }
                        }
                    });
            });
        self.lyrics_window_active = active;
    }

    fn settings_ui(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 0.0);
                ui.horizontal(|ui| {
                    let (icon_rect, _) =
                        ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                    paint_icon(
                        ui.painter(),
                        icon_rect.shrink(1.0),
                        Icon::Search,
                        MUTED_COLOR,
                        PANEL_BG,
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings_filter)
                            .hint_text("Search settings")
                            .desired_width(f32::INFINITY)
                            .margin(egui::Margin::symmetric(6, 3)),
                    );
                });
            });
        ui.separator();

        let body_height = ui.available_height().max(80.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
            egui::Frame::new()
                .fill(SETTINGS_SIDEBAR)
                .inner_margin(egui::Margin::symmetric(0, 6))
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.set_min_size(egui::vec2(
                            SETTINGS_SIDEBAR_WIDTH,
                            (body_height - 12.0).max(0.0),
                        ));
                        ui.set_max_width(SETTINGS_SIDEBAR_WIDTH);
                        ui.spacing_mut().item_spacing = egui::vec2(0.0, 1.0);
                        self.settings_sidebar_ui(ui);
                    });
                });
            let (divider_rect, _) =
                ui.allocate_exact_size(egui::vec2(1.0, body_height), egui::Sense::hover());
            ui.painter().rect_filled(divider_rect, 0.0, CARD_STROKE);
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), body_height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                    egui::ScrollArea::vertical()
                        .id_salt("settings_scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            egui::Frame::new()
                                .inner_margin(egui::Margin::symmetric(12, 10))
                                .show(ui, |ui| {
                                    ui.spacing_mut().item_spacing = egui::vec2(4.0, 6.0);
                                    self.settings_content_ui(ui);
                                });
                        });
                },
            );
        });
    }

    fn settings_sidebar_ui(&mut self, ui: &mut egui::Ui) {
        let searching = !self.settings_filter.trim().is_empty();
        for tab in SettingsTab::ALL {
            let selected = !searching && self.settings_tab == tab;
            if settings_tab_row(ui, tab.label(), selected).clicked() {
                self.settings_tab = tab;
                self.settings_filter.clear();
            }
        }
    }

    fn settings_content_ui(&mut self, ui: &mut egui::Ui) {
        let query = self.settings_filter.trim().to_lowercase();
        let terms: Option<Vec<String>> = if query.is_empty() {
            None
        } else {
            Some(query.split_whitespace().map(str::to_string).collect())
        };

        let Some(terms) = terms.as_deref() else {
            settings_category_title(ui, self.settings_tab.label());
            match self.settings_tab {
                SettingsTab::Interface => self.settings_interface_ui(ui, None),
                SettingsTab::Hotkeys => self.settings_hotkeys_ui(ui, None),
                SettingsTab::Yandex => self.settings_yandex_ui(ui),
            }
            return;
        };

        let mut any = false;
        for tab in SettingsTab::ALL {
            if !self.settings_tab_matches(tab, terms) {
                continue;
            }
            any = true;
            let filter = if terms_match(terms, tab.label()) {
                None
            } else {
                Some(terms)
            };
            settings_category_title(ui, tab.label());
            match tab {
                SettingsTab::Interface => self.settings_interface_ui(ui, filter),
                SettingsTab::Hotkeys => self.settings_hotkeys_ui(ui, filter),
                SettingsTab::Yandex => self.settings_yandex_ui(ui),
            }
            ui.add_space(4.0);
        }
        if !any {
            ui.label(egui::RichText::new("No settings found").weak().size(11.0));
        }
    }

    fn settings_tab_matches(&self, tab: SettingsTab, terms: &[String]) -> bool {
        if terms_match(terms, tab.label()) {
            return true;
        }
        match tab {
            SettingsTab::Interface => terms_match(terms, SETTINGS_LANGUAGE_MATCH),
            SettingsTab::Yandex => terms_match(terms, SETTINGS_YANDEX_MATCH),
            SettingsTab::Hotkeys => {
                let in_app = terms_match(terms, SETTINGS_IN_APP_HEADER)
                    || IN_APP_HOTKEYS
                        .iter()
                        .any(|(keys, description)| hotkey_matches(terms, keys, description));
                let global = if self.hotkeys.enabled {
                    let bindings = hotkeys::describe_bindings(&self.hotkeys);
                    let no_bindings = bindings.is_empty();
                    terms_match(terms, SETTINGS_GLOBAL_HEADER)
                        || terms_match(terms, SETTINGS_GLOBAL_NOTE_ENABLED)
                        || (no_bindings && terms_match(terms, SETTINGS_NO_BINDINGS))
                        || bindings
                            .iter()
                            .any(|(description, combo)| hotkey_matches(terms, combo, description))
                } else {
                    terms_match(terms, SETTINGS_GLOBAL_HEADER)
                        || terms_match(terms, SETTINGS_GLOBAL_NOTE_DISABLED)
                };
                in_app || global
            }
        }
    }

    fn settings_interface_ui(&mut self, ui: &mut egui::Ui, filter: Option<&[String]>) {
        let show_language = filter.is_none_or(|terms| terms_match(terms, SETTINGS_LANGUAGE_MATCH));
        if show_language {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(4.0, 1.0);
                    ui.label(egui::RichText::new("Language").size(11.5));
                    ui.label(
                        egui::RichText::new("Interface language")
                            .size(9.5)
                            .color(MUTED_COLOR),
                    );
                });
                let mut language = self.ui_state.language;
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    egui::ComboBox::from_id_salt("settings_language")
                        .selected_text(language.label())
                        .show_ui(ui, |ui| {
                            for option in Language::ALL {
                                ui.selectable_value(&mut language, option, option.label());
                            }
                        });
                });
                if language != self.ui_state.language {
                    self.ui_state.set_language(&self.ui_state_path, language);
                }
            });
        }
    }

    fn settings_yandex_ui(&mut self, ui: &mut egui::Ui) {
        let configured = self.snapshot.yandex_configured;
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(4.0, 1.0);
                ui.label(egui::RichText::new("Yandex Music").size(11.5));
                let (status, color) = if configured {
                    ("YM connected", OK_COLOR)
                } else {
                    ("Not connected", MUTED_COLOR)
                };
                ui.label(egui::RichText::new(status).size(9.5).color(color));
            });
            if configured {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(egui::Button::new(egui::RichText::new("Log out").size(10.0)).small())
                        .clicked()
                    {
                        self.logout_yandex();
                    }
                });
            }
        });
    }

    fn settings_hotkeys_ui(&mut self, ui: &mut egui::Ui, filter: Option<&[String]>) {
        let in_app: Vec<(&str, &str)> = IN_APP_HOTKEYS
            .iter()
            .copied()
            .filter(|(keys, description)| {
                filter.is_none_or(|terms| {
                    terms_match(terms, SETTINGS_IN_APP_HEADER)
                        || hotkey_matches(terms, keys, description)
                })
            })
            .collect();
        if !in_app.is_empty() {
            settings_section_title(ui, SETTINGS_IN_APP_HEADER);
            for (keys, description) in in_app {
                hotkey_setting_row(ui, keys, description);
            }
            ui.add_space(4.0);
        }

        let global_header = filter.is_none_or(|terms| terms_match(terms, SETTINGS_GLOBAL_HEADER));
        if self.hotkeys.enabled {
            let all_bindings = hotkeys::describe_bindings(&self.hotkeys);
            let no_bindings = all_bindings.is_empty();
            let bindings: Vec<(&str, &str)> = if global_header {
                all_bindings.clone()
            } else {
                all_bindings
                    .iter()
                    .copied()
                    .filter(|(description, combo)| {
                        filter.is_none_or(|terms| hotkey_matches(terms, combo, description))
                    })
                    .collect()
            };
            let show_no_bindings = no_bindings
                && (global_header
                    || filter.is_none_or(|terms| terms_match(terms, SETTINGS_NO_BINDINGS)));
            let show_note = global_header
                || filter.is_none_or(|terms| terms_match(terms, SETTINGS_GLOBAL_NOTE_ENABLED));
            if !bindings.is_empty() || show_no_bindings || show_note {
                settings_section_title(ui, SETTINGS_GLOBAL_HEADER);
                if show_no_bindings {
                    ui.label(egui::RichText::new(SETTINGS_NO_BINDINGS).weak().size(10.5));
                }
                for (description, combo) in bindings {
                    hotkey_setting_row(ui, combo, description);
                }
                if show_note {
                    ui.label(
                        egui::RichText::new(SETTINGS_GLOBAL_NOTE_ENABLED)
                            .weak()
                            .small(),
                    );
                }
            }
        } else {
            let show = global_header
                || filter.is_none_or(|terms| terms_match(terms, SETTINGS_GLOBAL_NOTE_DISABLED));
            if show {
                settings_section_title(ui, SETTINGS_GLOBAL_HEADER);
                ui.label(
                    egui::RichText::new(SETTINGS_GLOBAL_NOTE_DISABLED)
                        .weak()
                        .size(10.5),
                );
            }
        }
    }

    fn apply_hotkey(&mut self, action: HotkeyAction) {
        let mut snapshot = self.snapshot.clone();
        if let Some(volume) = self.volume_preview {
            snapshot.volume = volume;
        }
        if action == HotkeyAction::VolumeUp || action == HotkeyAction::VolumeDown {
            let current = snapshot.volume;
            let volume = if action == HotkeyAction::VolumeUp {
                current.saturating_add(hotkeys::VOLUME_STEP).min(100)
            } else {
                current.saturating_sub(hotkeys::VOLUME_STEP)
            };
            self.volume_preview = Some(volume);
        }
        let Some((name, params)) = hotkeys::command_for_action(action, &snapshot) else {
            return;
        };
        send_cmd(&self.command_tx, &name, params);
    }

    fn apply_window_actions(&mut self, ctx: &egui::Context) {
        loop {
            match self.window_rx.try_recv() {
                Ok(WindowAction::Toggle) => {
                    let visible = !self.window_visible;
                    self.set_window_visible(ctx, visible);
                }
                Ok(WindowAction::Quit) => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
            }
        }
    }

    fn set_window_visible(&mut self, ctx: &egui::Context, visible: bool) {
        self.window_visible = visible;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(visible));
        if visible {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        ctx.request_repaint();
    }

    fn widgets_ui(&mut self, ui: &mut egui::Ui) {
        if self.show_controls {
            let led = if self.connected {
                OK_COLOR
            } else {
                ERROR_COLOR
            };
            let (_, hide, _) = widget_frame(
                ui,
                "RUMP PLAYER",
                Some(led),
                |_| {},
                |ui| self.controls_ui(ui),
            );
            if hide {
                self.show_controls = false;
                self.persist_visibility();
            }
        }
        if self.show_playlist {
            let mut requested_service = None;
            let current_service = self.service;
            let yandex_configured = self.snapshot.yandex_configured;
            let (_, hide, _) = widget_frame(
                ui,
                "PLAYLIST",
                None,
                |ui| {
                    ui.add_space(6.0);
                    requested_service = service_tabs_ui(ui, current_service, yandex_configured);
                },
                |ui| self.playlist_ui(ui),
            );
            if let Some(service) = requested_service {
                self.service = service;
                self.selection.clear();
                self.reset_search_tree();
            }
            if hide {
                self.show_playlist = false;
                self.persist_visibility();
            }
        }
        if self.show_viz {
            let (_, hide, _) =
                widget_frame(ui, "VISUALIZER", None, |_| {}, |ui| self.viz_ui(ui));
            if hide {
                self.show_viz = false;
                self.persist_visibility();
            }
        }
        if self.show_eq {
            let led = if self.eq_draft.enabled {
                LCD_GREEN
            } else {
                BUTTON_DISABLED
            };
            let (_, hide, _) = widget_frame(ui, "EQUALIZER", Some(led), |_| {}, |ui| {
                self.equalizer_widget_ui(ui)
            });
            if hide {
                self.show_eq = false;
                self.persist_visibility();
            }
        }
    }

    fn lcd_ui(&self, ui: &mut egui::Ui) {
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 54.0), egui::Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 2.0, LCD_BG);
        painter.rect_stroke(
            rect,
            2.0,
            egui::Stroke::new(1.0, LCD_BORDER),
            egui::StrokeKind::Inside,
        );
        painter.line_segment(
            [
                rect.left_top() + egui::vec2(1.0, 1.0),
                rect.right_top() + egui::vec2(-1.0, 1.0),
            ],
            egui::Stroke::new(1.0, Color32::from_rgb(2, 8, 5)),
        );

        let has_track = self.snapshot.track.is_some();
        let time_color = if has_track { LCD_GREEN } else { LCD_DIM };
        let time_text = format_duration(self.snapshot.position_ms);
        let time_size = if time_text.len() > 5 { 19.0 } else { 25.0 };
        painter.text(
            rect.left_top() + egui::vec2(8.0, 4.0),
            egui::Align2::LEFT_TOP,
            time_text,
            egui::FontId::monospace(time_size),
            time_color,
        );
        painter.text(
            rect.left_bottom() + egui::vec2(8.0, -5.0),
            egui::Align2::LEFT_BOTTOM,
            format!("/ {}", format_duration(self.snapshot.duration_ms)),
            egui::FontId::monospace(10.0),
            LCD_DIM,
        );

        let right_x = rect.left() + 88.0;
        let right_w = (rect.right() - right_x - 8.0).max(40.0);
        let artist_chars = ((right_w / 6.1).floor() as usize).max(4);
        let title_chars = (((right_w - 12.0) / 7.2).floor() as usize).max(4);
        match &self.snapshot.track {
            Some(track) => {
                painter.text(
                    egui::pos2(right_x, rect.top() + 4.0),
                    egui::Align2::LEFT_TOP,
                    truncate(&track.artist_line(), artist_chars),
                    egui::FontId::monospace(10.0),
                    LCD_ARTIST,
                );
                // Dark inset panel with an accent bar and a brighter, larger,
                // slightly emboldened (double-painted) title for readability.
                let title_panel = egui::Rect::from_min_max(
                    egui::pos2(right_x - 2.0, rect.top() + 18.0),
                    egui::pos2(rect.right() - 5.0, rect.top() + 36.0),
                );
                painter.rect_filled(title_panel, 2.0, LCD_INSET);
                painter.rect_stroke(
                    title_panel,
                    2.0,
                    egui::Stroke::new(1.0, LCD_BORDER),
                    egui::StrokeKind::Inside,
                );
                let accent_bar = egui::Rect::from_min_max(
                    egui::pos2(title_panel.left() + 1.0, title_panel.top() + 2.0),
                    egui::pos2(title_panel.left() + 3.5, title_panel.bottom() - 2.0),
                );
                painter.rect_filled(accent_bar, 1.0, LCD_GREEN);

                let title = truncate(&track.title, title_chars);
                let title_pos = egui::pos2(title_panel.left() + 7.0, title_panel.center().y);
                let title_font = egui::FontId::monospace(12.5);
                painter.text(
                    title_pos,
                    egui::Align2::LEFT_CENTER,
                    &title,
                    title_font.clone(),
                    LCD_TITLE,
                );
                painter.text(
                    title_pos + egui::vec2(0.45, 0.0),
                    egui::Align2::LEFT_CENTER,
                    &title,
                    title_font,
                    LCD_TITLE,
                );
                painter.line_segment(
                    [
                        egui::pos2(title_panel.left() + 7.0, title_panel.bottom() - 1.5),
                        egui::pos2(title_panel.right() - 3.0, title_panel.bottom() - 1.5),
                    ],
                    egui::Stroke::new(1.0, ACCENT),
                );
            }
            None => {
                painter.text(
                    egui::pos2(right_x, rect.top() + 6.0),
                    egui::Align2::LEFT_TOP,
                    "NO TRACK",
                    egui::FontId::monospace(11.5),
                    LCD_ARTIST,
                );
            }
        }
        let status = match self.snapshot.status {
            PlaybackStatus::Stopped => "STOPPED",
            PlaybackStatus::Loading => "LOADING",
            PlaybackStatus::Playing => "PLAYING",
            PlaybackStatus::Paused => "PAUSED",
        };
        let repeat = match self.snapshot.repeat {
            RepeatMode::Off => "",
            RepeatMode::All => " · REPEAT ALL",
            RepeatMode::One => " · REPEAT ONE",
        };
        painter.text(
            egui::pos2(right_x, rect.bottom() - 5.0),
            egui::Align2::LEFT_BOTTOM,
            format!("{status}{repeat}"),
            egui::FontId::monospace(9.0),
            LCD_DIM,
        );
    }

    fn controls_ui(&mut self, ui: &mut egui::Ui) {
        let tx = self.command_tx.clone();
        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);

        self.lcd_ui(ui);

        let duration_secs = self.snapshot.duration_ms as f32 / 1000.0;
        let max_secs = duration_secs.max(0.01);
        let mut position = self
            .seek_preview
            .unwrap_or(self.snapshot.position_ms as f32 / 1000.0)
            .clamp(0.0, max_secs);
        ui.scope(|ui| {
            ui.spacing_mut().interact_size.y = 14.0;
            ui.spacing_mut().slider_width = (ui.available_width() - 4.0).max(40.0);
            let slider = egui::Slider::new(&mut position, 0.0..=max_secs)
                .show_value(false)
                .handle_shape(egui::style::HandleShape::Rect { aspect_ratio: 0.5 })
                .trailing_fill(true);
            let progress = ui.add_enabled(self.snapshot.duration_ms > 0, slider);
            if progress.dragged() {
                self.seek_preview = Some(position);
            }
            if progress.drag_stopped() {
                self.seek_preview = None;
                let ms = (position * 1000.0).round() as u64;
                send_cmd(&tx, "seek", json!({ "ms": ms }));
            }
        });

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(3.0, 2.0);
            ui.spacing_mut().interact_size.y = 14.0;
            let btn = egui::vec2(30.0, 24.0);
            if ui
                .add(IconButton::new(Icon::Prev, btn).tooltip("Previous"))
                .clicked()
            {
                send_cmd(&tx, "prev", json!({}));
            }
            let (icon, tip) = match self.snapshot.status {
                PlaybackStatus::Playing => (Icon::Pause, "Pause"),
                _ => (Icon::Play, "Play"),
            };
            if ui.add(IconButton::new(icon, btn).tooltip(tip)).clicked() {
                send_cmd(&tx, "toggle", json!({}));
            }
            if ui
                .add(IconButton::new(Icon::Stop, btn).tooltip("Stop"))
                .clicked()
            {
                send_cmd(&tx, "stop", json!({}));
            }
            if ui
                .add(IconButton::new(Icon::Next, btn).tooltip("Next"))
                .clicked()
            {
                send_cmd(&tx, "next", json!({}));
            }
            let repeat_icon = match self.snapshot.repeat {
                RepeatMode::One => Icon::RepeatOne,
                _ => Icon::Repeat,
            };
            let repeat_on = self.snapshot.repeat != RepeatMode::Off;
            let repeat_tip = format!("Repeat: {} (click to cycle)", self.snapshot.repeat.as_str());
            if ui
                .add(
                    IconButton::new(repeat_icon, btn)
                        .active(repeat_on)
                        .tooltip(&repeat_tip),
                )
                .clicked()
            {
                send_cmd(&tx, "repeat", json!({ "mode": "toggle" }));
            }

            ui.add_space(2.0);
            ui.label(
                egui::RichText::new("VOL")
                    .monospace()
                    .size(9.5)
                    .color(LCD_DIM),
            );
            let pct_width = 30.0;
            ui.spacing_mut().slider_width = (ui.available_width() - pct_width - 10.0).max(28.0);
            let mut volume = self.volume_preview.unwrap_or(self.snapshot.volume);
            let slider = egui::Slider::new(&mut volume, 0..=100)
                .show_value(false)
                .handle_shape(egui::style::HandleShape::Rect { aspect_ratio: 0.5 })
                .trailing_fill(true);
            if ui.add(slider).changed() {
                self.volume_preview = Some(volume);
                send_cmd(&tx, "volume", json!({ "value": volume }));
            }
            ui.label(
                egui::RichText::new(format!("{volume:>3}%"))
                    .monospace()
                    .size(9.5)
                    .color(LCD_GREEN),
            );
        });

        let yandex = self.snapshot.yandex_configured;
        let yandex_track = matches!(
            self.snapshot.track.as_ref().map(|track| &track.source),
            Some(TrackSource::Yandex { .. })
        );
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let btn = egui::vec2(30.0, 22.0);
            if ui
                .add(
                    IconButton::new(Icon::Heart, btn)
                        .enabled(yandex && yandex_track)
                        .tooltip("Like"),
                )
                .clicked()
            {
                send_cmd(&tx, "like", json!({}));
            }
            if ui
                .add(
                    IconButton::new(Icon::HeartBroken, btn)
                        .enabled(yandex && yandex_track)
                        .tooltip("Dislike"),
                )
                .clicked()
            {
                send_cmd(&tx, "dislike", json!({}));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let color = if yandex { OK_COLOR } else { DISABLED_COLOR };
                ui.label(egui::RichText::new("YM").size(10.0).color(color));
            });
        });

        if let Some(err) = &self.snapshot.error {
            ui.label(
                egui::RichText::new(truncate(err, 80))
                    .size(10.0)
                    .color(ERROR_COLOR),
            );
        }
        if !self.connected {
            let message = match &self.connection_error {
                Some(err) => truncate(err, 70),
                None => format!("Connecting to {}...", self.socket.display()),
            };
            ui.label(egui::RichText::new(message).size(10.0).color(ERROR_COLOR));
        }
        for notice in self.notices.iter().rev().take(2).rev() {
            let color = match notice.level {
                MessageLevel::Error => ERROR_COLOR,
                MessageLevel::Info => MUTED_COLOR,
            };
            ui.label(
                egui::RichText::new(truncate(&notice.text, 80))
                    .size(10.0)
                    .color(color),
            );
        }
    }

    fn playlist_ui(&mut self, ui: &mut egui::Ui) {
        ui.style_mut()
            .text_styles
            .insert(egui::TextStyle::Body, egui::FontId::proportional(11.0));
        ui.spacing_mut().item_spacing = egui::vec2(3.0, 3.0);
        ui.spacing_mut().button_padding = egui::vec2(5.0, 2.0);
        let width = ui.available_width();
        let show_grip = self.show_viz;
        let grip_height = if show_grip { 8.0 } else { 0.0 };
        let mut reserved = if show_grip {
            let viz_chrome = VIZ_FRAME_ESTIMATE - VIZ_HEIGHT;
            PLAYLIST_GAP + self.viz_content_height() + viz_chrome
        } else {
            0.0
        };
        if self.show_eq {
            reserved += PLAYLIST_GAP + EQ_FRAME_ESTIMATE;
        }
        let height = (ui.available_height() - reserved).max(MIN_PLAYLIST_HEIGHT);
        ui.allocate_ui_with_layout(
            egui::vec2(width, height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_min_size(egui::vec2(width, height));
                ui.set_max_height(height);
                let show_tabs = self.service == Service::Local || self.snapshot.yandex_configured;
                if show_tabs {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        let service = self.service;
                        let queue_len = self
                            .queue
                            .tracks
                            .iter()
                            .filter(|track| track_matches_service(track, service))
                            .count();
                        let tabs = [
                            (Tab::Queue, format!("Queue ({queue_len})")),
                            (Tab::Search, "Search".to_string()),
                            (Tab::History, "History".to_string()),
                        ];
                        for (tab, label) in tabs {
                            if ui
                                .add(
                                    egui::Button::new(egui::RichText::new(label).size(10.5))
                                        .selected(self.tab == tab)
                                        .small(),
                                )
                                .clicked()
                            {
                                self.tab = tab;
                                self.pending_album_select = None;
                                self.selection.clear();
                            }
                        }
                    });
                    ui.separator();
                }
                let spacing = ui.spacing().item_spacing.y;
                let content_height = (ui.available_height() - grip_height - spacing).max(16.0);
                let content_width = ui.available_width();
                ui.allocate_ui_with_layout(
                    egui::vec2(content_width, content_height),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_min_height(content_height);
                        ui.set_max_height(content_height);
                        if show_tabs {
                            match self.tab {
                                Tab::Queue => self.queue_tab(ui),
                                Tab::Search => self.search_tab(ui),
                                Tab::History => self.history_tab(ui),
                            }
                        } else {
                            self.yandex_login_ui(ui);
                        }
                    },
                );
                if show_grip {
                    self.playlist_resize_grip_ui(ui, grip_height);
                }
            },
        );
    }

    fn yandex_login_ui(&mut self, ui: &mut egui::Ui) {
        let login_pending = self.snapshot.yandex_login_pending;
        if login_pending {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.add(egui::Spinner::new().size(12.0));
                ui.label(
                    egui::RichText::new("Waiting for browser sign-in...")
                        .size(10.0)
                        .color(MUTED_COLOR),
                );
                if ui
                    .add(egui::Button::new(egui::RichText::new("Cancel").size(10.0)).small())
                    .on_hover_text("Cancel the browser sign-in")
                    .clicked()
                {
                    send_cmd(&self.command_tx, "auth_login_cancel", json!({}));
                }
            });
            return;
        }
        if ui
            .add(
                egui::Button::new(egui::RichText::new("Log In").size(11.5).strong())
                    .min_size(egui::vec2(84.0, 24.0)),
            )
            .on_hover_text("Opens a browser window for Yandex sign-in and connects automatically")
            .clicked()
        {
            send_cmd(&self.command_tx, "auth_login_start", json!({}));
            self.add_notice(
                MessageLevel::Info,
                "Opening Yandex sign-in in a browser window...",
            );
        }
    }

    fn yandex_playlist_picker_ui(&mut self, ui: &mut egui::Ui, configured: bool) {
        let title = self.yandex_playlist_title();
        let mut filter = std::mem::take(&mut self.playlist_filter);
        let playlists = &self.playlists;
        let recent_waves = &self.ui_state.recent_waves;
        let selected = self.selected_playlist.as_ref();
        let source = self.snapshot.source.as_deref();
        let loading = self.playlists_rx.is_some();
        let mut pick: Option<SelectedPlaylist> = None;
        let mut refresh_clicked = false;
        ui.add_enabled_ui(configured, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.spacing_mut().button_padding = egui::vec2(4.0, 1.5);
                let refresh_width = 24.0;
                let combo_width = (ui.available_width() - refresh_width - 4.0).max(80.0);
                egui::ComboBox::from_id_salt("yandex_playlist")
                    .width(combo_width)
                    .truncate()
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .selected_text(egui::RichText::new(truncate(&title, 30)).size(10.5))
                    .show_ui(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.add(
                            egui::TextEdit::singleline(&mut filter)
                                .hint_text("Filter playlists")
                                .desired_width((combo_width - 12.0).max(96.0))
                                .font(egui::TextStyle::Small),
                        );
                        ui.add_space(2.0);
                        let query = filter.trim().to_lowercase();
                        let mut primary_shown = false;

                        if playlist_matches("My Wave", &query) {
                            primary_shown = true;
                            let mywave_selected = title == "My Wave";
                            if ui
                                .selectable_label(
                                    mywave_selected,
                                    egui::RichText::new("My Wave").size(10.5),
                                )
                                .clicked()
                            {
                                pick = Some(SelectedPlaylist::MyWave);
                                ui.close();
                            }
                        }
                        if playlist_matches("Liked", &query) {
                            primary_shown = true;
                            let liked_selected = title == "Liked";
                            if ui
                                .selectable_label(
                                    liked_selected,
                                    egui::RichText::new("Liked").size(10.5),
                                )
                                .clicked()
                            {
                                pick = Some(SelectedPlaylist::Liked);
                                ui.close();
                            }
                        }

                        let chart_items = [("russia", "Chart: Russia"), ("world", "Chart: World")];
                        let matching_charts: Vec<(&str, &str)> = chart_items
                            .into_iter()
                            .filter(|(_, label)| playlist_matches(label, &query))
                            .collect();
                        let charts_shown = !matching_charts.is_empty();
                        if charts_shown {
                            if primary_shown {
                                ui.separator();
                            }
                            ui.label(egui::RichText::new("Charts").weak().size(9.5));
                            for (chart_type, label) in matching_charts {
                                let selected_chart = matches!(
                                    selected,
                                    Some(SelectedPlaylist::Chart { chart_type: kind, .. })
                                        if kind == chart_type
                                ) || (source == Some("chart")
                                    && title.as_str() == label);
                                if ui
                                    .selectable_label(
                                        selected_chart,
                                        egui::RichText::new(label).size(10.5),
                                    )
                                    .clicked()
                                {
                                    pick = Some(SelectedPlaylist::Chart {
                                        chart_type: chart_type.to_string(),
                                        title: label.to_string(),
                                    });
                                    ui.close();
                                }
                            }
                        }

                        let matching_waves: Vec<&RecentWave> = recent_waves
                            .iter()
                            .filter(|wave| playlist_matches(&wave.label, &query))
                            .collect();
                        let waves_shown = !matching_waves.is_empty();
                        if waves_shown {
                            if primary_shown || charts_shown {
                                ui.separator();
                            }
                            ui.label(egui::RichText::new("Recent waves").weak().size(9.5));
                            for wave in matching_waves {
                                let selected_wave = matches!(
                                    selected,
                                    Some(SelectedPlaylist::Wave { track_id, .. })
                                        if track_id == &wave.track_id
                                ) || (source == Some("wave")
                                    && title == wave.label);
                                if ui
                                    .selectable_label(
                                        selected_wave,
                                        egui::RichText::new(truncate(&wave.label, 34)).size(10.5),
                                    )
                                    .clicked()
                                {
                                    pick = Some(SelectedPlaylist::Wave {
                                        track_id: wave.track_id.clone(),
                                        label: wave.label.clone(),
                                    });
                                    ui.close();
                                }
                            }
                        }

                        let matching: Vec<&PlaylistSummary> = playlists
                            .iter()
                            .filter(|playlist| playlist_matches(&playlist.title, &query))
                            .collect();
                        if !matching.is_empty() {
                            if primary_shown || charts_shown || waves_shown {
                                ui.separator();
                            }
                            for playlist in matching {
                                let selected_user = selected.is_some_and(|pick| match pick {
                                    SelectedPlaylist::User { uid, kind, .. } => {
                                        uid == &playlist.uid && kind == &playlist.kind
                                    }
                                    _ => false,
                                }) || (source == Some("playlist")
                                    && title == playlist.title);
                                if ui
                                    .selectable_label(
                                        selected_user,
                                        egui::RichText::new(truncate(&playlist.title, 34))
                                            .size(10.5),
                                    )
                                    .clicked()
                                {
                                    pick = Some(SelectedPlaylist::User {
                                        uid: playlist.uid.clone(),
                                        kind: playlist.kind.clone(),
                                        title: playlist.title.clone(),
                                    });
                                    ui.close();
                                }
                            }
                        } else if loading && playlists.is_empty() {
                            if primary_shown || charts_shown || waves_shown {
                                ui.separator();
                            }
                            ui.label(
                                egui::RichText::new("Loading playlists...")
                                    .weak()
                                    .size(10.0),
                            );
                        } else if playlists.is_empty() && query.is_empty() && !waves_shown {
                            if primary_shown || charts_shown {
                                ui.separator();
                            }
                            ui.label(egui::RichText::new("No user playlists").weak().size(10.0));
                        } else if !primary_shown && !charts_shown && !waves_shown {
                            ui.label(
                                egui::RichText::new("No matching playlists")
                                    .weak()
                                    .size(10.0),
                            );
                        }
                    });
                refresh_clicked = ui
                    .add(
                        IconButton::new(Icon::Refresh, egui::vec2(24.0, 18.0))
                            .enabled(!loading)
                            .tooltip("Reload Yandex playlists"),
                    )
                    .clicked();
            });
        });
        self.playlist_filter = filter;
        if let Some(pick) = pick {
            self.playlist_filter.clear();
            self.select_playlist(pick);
        }
        if refresh_clicked {
            self.fetch_playlists();
        }
    }

    fn playlist_resize_grip_ui(&mut self, ui: &mut egui::Ui, height: f32) {
        let width = ui.available_width();
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click_and_drag());
        let response = response.on_hover_cursor(egui::CursorIcon::ResizeVertical);
        if response.double_clicked() {
            self.viz_height = VIZ_HEIGHT;
        } else if response.dragged() {
            let delta = ui.input(|input| input.pointer.delta().y);
            self.viz_height = (self.viz_height - delta).clamp(MIN_VIZ_HEIGHT, MAX_VIZ_HEIGHT);
        }
        let color = if response.hovered() || response.dragged() {
            MUTED_COLOR
        } else {
            BEVEL_LIGHT
        };
        let painter = ui.painter();
        let cx = rect.center().x;
        let cy = rect.center().y;
        for offset in [-1.5_f32, 1.5] {
            let y = cy + offset;
            painter.line_segment(
                [egui::pos2(cx - 12.0, y), egui::pos2(cx + 12.0, y)],
                egui::Stroke::new(1.0, color),
            );
        }
    }

    fn queue_tab(&mut self, ui: &mut egui::Ui) {
        let service = self.service;
        if service == Service::Yandex {
            let configured = self.snapshot.yandex_configured;
            self.yandex_playlist_picker_ui(ui, configured);
        }
        {
            let entries: Vec<(usize, &Track)> = self
                .queue
                .tracks
                .iter()
                .enumerate()
                .filter(|(_, track)| track_matches_service(track, service))
                .collect();
            if entries.is_empty() {
                self.queue_follow_track = None;
                self.queue_scroll_target = None;
                ui.label(
                    egui::RichText::new("Queue is empty for this service.")
                        .weak()
                        .size(10.5),
                );
                return;
            }
            let tx = self.command_tx.clone();
            let current = self.snapshot.queue_index.or(self.queue.current_index);
            let current_track_id = current
                .and_then(|idx| self.queue.tracks.get(idx))
                .map(|track| track.id.clone());
            let current_pos =
                current.and_then(|idx| entries.iter().position(|(index, _)| *index == idx));
            let current_changed = current_track_id != self.queue_follow_track;
            self.queue_follow_track = current_track_id;
            let len = entries.len();
            let row_step = QUEUE_ROW_HEIGHT + ui.spacing().item_spacing.y;
            let current_row_height = QUEUE_ROW_HEIGHT * CURRENT_ROW_SCALE;
            let mut scroll = egui::ScrollArea::vertical()
                .max_height(ui.available_height())
                .auto_shrink([false, false]);
            if let Some(offset) = self.queue_scroll_target.take() {
                scroll = scroll.vertical_scroll_offset(offset);
            }
            let scope = SelectionScope::Queue;
            let selection = &mut self.selection;
            let output = show_current_row_list(
                scroll,
                ui,
                len,
                current_pos,
                QUEUE_ROW_HEIGHT,
                current_row_height,
                |ui, pos, is_current_pos, row_height| {
                    let Some(&(index, track)) = entries.get(pos) else {
                        return;
                    };
                    let is_current = is_current_pos;
                    let is_selected = selection.is_selected(&scope, pos);
                    let font_size = if is_current {
                        CURRENT_ROW_FONT_SIZE
                    } else {
                        ROW_FONT_SIZE
                    };
                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), row_height),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_height(row_height);
                            ui.spacing_mut().item_spacing.x = 2.0;
                            let width = (ui.available_width() - 20.0).max(120.0);
                            let font = egui::FontId::proportional(font_size);
                            let text = fit_song_row_text(
                                ui,
                                &format!("{}. ", index + 1),
                                &track.artist_line(),
                                &track.title,
                                &font,
                                (width - 10.0).max(40.0),
                            );
                            let rich = if is_current {
                                egui::RichText::new(&text)
                                    .size(font_size)
                                    .color(Color32::TRANSPARENT)
                            } else if is_selected {
                                egui::RichText::new(&text)
                                    .size(font_size)
                                    .color(ROW_SELECTED_TEXT)
                            } else {
                                egui::RichText::new(&text).size(font_size)
                            };
                            let text_rich =
                                rich.atom_grow(true).atom_align(egui::Align2::LEFT_CENTER);
                            let mut row_button = egui::Button::new(text_rich)
                                .min_size(egui::vec2(width, row_height))
                                .selected(is_current || is_selected)
                                .small()
                                .truncate();
                            if is_selected && !is_current {
                                row_button = row_button.fill(ROW_SELECTION_FILL);
                            }
                            let row = ui.add(row_button).on_hover_text(song_tooltip(track));
                            if is_current && is_selected {
                                paint_current_selected_fill(ui, &row);
                            }
                            if is_current {
                                paint_bold_button_text(
                                    ui,
                                    &row,
                                    &text,
                                    ROW_SELECTED_TEXT,
                                    font_size,
                                );
                            }
                            if song_row_interaction(ui, &row, selection, &scope, pos, |p| {
                                entries.get(p).map(|(_, track)| (*track).clone())
                            }) {
                                send_cmd(&tx, "queue_play", json!({ "index": index }));
                            }
                            if ui
                                .add(
                                    IconButton::new(Icon::Close, egui::vec2(18.0, 18.0))
                                        .tooltip("Remove from queue"),
                                )
                                .clicked()
                            {
                                send_cmd(&tx, "queue_remove", json!({ "index": index }));
                            }
                        },
                    );
                },
            );
            if current_changed
                && let Some(pos) = current_pos
                && let Some(target) = queue_follow_scroll_offset(
                    pos,
                    row_step,
                    current_row_height,
                    output.state.clamped_offset().y,
                    output.inner_rect.height(),
                    output.content_size.y,
                )
            {
                self.queue_scroll_target = Some(target);
                ui.ctx().request_repaint();
            }
        }
    }

    fn search_tab(&mut self, ui: &mut egui::Ui) {
        let service = self.service;
        let yandex = self.snapshot.yandex_configured;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let width = (ui.available_width() - 26.0).max(80.0);
            let hint = match service {
                Service::Yandex => "Search Yandex Music",
                Service::Local => "Search local tracks",
            };
            let edit = ui.add(
                egui::TextEdit::singleline(&mut self.search_query)
                    .hint_text(hint)
                    .desired_width(width)
                    .font(egui::TextStyle::Small),
            );
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let clicked = ui
                .add(
                    IconButton::new(Icon::Search, egui::vec2(22.0, 18.0))
                        .enabled(!self.searching)
                        .tooltip("Search"),
                )
                .clicked();
            if (enter || clicked) && !self.search_query.trim().is_empty() {
                self.start_search();
            }
        });
        if self.searching {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(11.0));
                ui.label(egui::RichText::new("Searching...").weak().size(10.0));
            });
        }
        if let Some(err) = &self.search_error {
            ui.label(
                egui::RichText::new(truncate(err, 80))
                    .size(10.0)
                    .color(ERROR_COLOR),
            );
        }
        if service == Service::Yandex && !yandex {
            ui.label(
                egui::RichText::new("Yandex Music is not connected. Log in to search.")
                    .weak()
                    .size(10.5),
            );
            return;
        }
        let Some(response) = self.search_results.take() else {
            return;
        };
        self.ensure_search_groups_expanded(&response, service);
        let mut actions = Vec::new();
        let mut selection = std::mem::take(&mut self.selection);
        egui::ScrollArea::vertical()
            .max_height(ui.available_height())
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.search_tree_ui(ui, service, &response, &mut actions, &mut selection);
            });
        self.selection = selection;
        self.search_results = Some(response);
        for action in actions {
            self.apply_search_action(action);
        }
    }

    fn search_tree_ui(
        &self,
        ui: &mut egui::Ui,
        service: Service,
        response: &SearchResponse,
        actions: &mut Vec<SearchAction>,
        selection: &mut SongSelectionState,
    ) {
        let artists: Vec<&SearchResult> = response
            .catalog
            .iter()
            .filter(|item| item.kind == SearchResultKind::Artist)
            .collect();
        let albums: Vec<&SearchResult> = response
            .catalog
            .iter()
            .filter(|item| item.kind == SearchResultKind::Album)
            .collect();
        let mut any_group = false;

        if service == Service::Yandex {
            if !artists.is_empty() {
                any_group = true;
                self.search_group_ui(
                    ui,
                    SearchNodeKey::GroupArtists,
                    "Artists",
                    artists.len(),
                    actions,
                    |ui, actions| {
                        for artist in &artists {
                            self.search_artist_row_ui(
                                ui,
                                &artist.id,
                                &artist.name,
                                1,
                                actions,
                                selection,
                            );
                        }
                    },
                );
            }
            if !albums.is_empty() {
                any_group = true;
                self.search_group_ui(
                    ui,
                    SearchNodeKey::GroupAlbums,
                    "Albums",
                    albums.len(),
                    actions,
                    |ui, actions| {
                        for album in &albums {
                            self.search_album_row_ui(
                                ui,
                                &album.id,
                                &album.name,
                                1,
                                actions,
                                selection,
                            );
                        }
                    },
                );
            }
            if !response.tracks.is_empty() {
                any_group = true;
                self.search_group_ui(
                    ui,
                    SearchNodeKey::GroupSongs,
                    "Songs",
                    response.tracks.len(),
                    actions,
                    |ui, actions| {
                        let scope = SelectionScope::SearchSongs;
                        for (index, track) in response.tracks.iter().enumerate() {
                            let label = track_display(track);
                            let is_current = is_current_track(self.snapshot.track.as_ref(), track);
                            let is_selected = selection.is_selected(&scope, index);
                            let row = tree_song_row(
                                ui,
                                1,
                                &label,
                                is_current,
                                is_selected,
                            );
                            if song_row_interaction(
                                ui,
                                &row,
                                selection,
                                &scope,
                                index,
                                |p| response.tracks.get(p).cloned(),
                            ) {
                                actions.push(SearchAction::PlayTracks {
                                    tracks: response.tracks.clone(),
                                    start: index,
                                    source: "search",
                                });
                            }
                        }
                    },
                );
            }
            if !response.local.is_empty() {
                any_group = true;
                self.search_local_group_ui(ui, response, actions, selection);
            }
        } else if !response.local.is_empty() {
            any_group = true;
            self.search_local_group_ui(ui, response, actions, selection);
        }

        if !any_group {
            ui.label(egui::RichText::new("No matches.").weak().size(10.5));
        }
    }

    fn search_local_group_ui(
        &self,
        ui: &mut egui::Ui,
        response: &SearchResponse,
        actions: &mut Vec<SearchAction>,
        selection: &mut SongSelectionState,
    ) {
        self.search_group_ui(
            ui,
            SearchNodeKey::GroupLocal,
            "Local",
            response.local.len(),
            actions,
            |ui, actions| {
                let scope = SelectionScope::SearchLocal;
                for (index, track) in response.local.iter().enumerate() {
                    let is_current = is_current_track(self.snapshot.track.as_ref(), track);
                    let is_selected = selection.is_selected(&scope, index);
                    let row = tree_song_row(ui, 1, &track.title, is_current, is_selected);
                    if song_row_interaction(
                        ui,
                        &row,
                        selection,
                        &scope,
                        index,
                        |p| response.local.get(p).cloned(),
                    ) {
                        actions.push(SearchAction::PlayTracks {
                            tracks: response.local.clone(),
                            start: index,
                            source: "local",
                        });
                    }
                }
            },
        );
    }

    fn search_group_ui(
        &self,
        ui: &mut egui::Ui,
        key: SearchNodeKey,
        label: &str,
        count: usize,
        actions: &mut Vec<SearchAction>,
        add_children: impl FnOnce(&mut egui::Ui, &mut Vec<SearchAction>),
    ) {
        let expanded = self.search_tree_expanded.contains(&key);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(2.0, 1.0);
            tree_expand_button(ui, &key, expanded, actions);
            tree_icon(ui, Icon::Folder, MUTED_COLOR);
            let text = format!("{label} ({count})");
            if tree_label_button(ui, &text, false, false)
                .on_hover_text("Show/hide results")
                .clicked()
            {
                actions.push(SearchAction::Toggle(key.clone()));
            }
        });
        if expanded {
            add_children(ui, actions);
        }
    }

    fn search_artist_row_ui(
        &self,
        ui: &mut egui::Ui,
        id: &str,
        name: &str,
        depth: usize,
        actions: &mut Vec<SearchAction>,
        selection: &mut SongSelectionState,
    ) {
        let key = SearchNodeKey::Artist(id.to_string());
        let expanded = self.search_tree_expanded.contains(&key);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(2.0, 1.0);
            tree_indent(ui, depth);
            tree_expand_button(ui, &key, expanded, actions);
            tree_icon(ui, Icon::Artist, MUTED_COLOR);
            if tree_label_button(ui, name, false, false)
                .on_hover_text("Play artist top tracks")
                .clicked()
            {
                actions.push(SearchAction::PlayArtist(id.to_string()));
            }
        });
        if !expanded {
            return;
        }
        match self.artist_albums.get(id) {
            None | Some(LoadState::Loading) => tree_loading_row(ui, depth + 1),
            Some(LoadState::Failed(err)) => tree_error_row(ui, depth + 1, err),
            Some(LoadState::Loaded(albums)) => {
                if albums.is_empty() {
                    tree_note_row(ui, depth + 1, "No albums");
                } else {
                    for album in albums {
                        self.search_album_row_ui(
                            ui,
                            &album.id,
                            &album.title,
                            depth + 1,
                            actions,
                            selection,
                        );
                    }
                }
            }
        }
    }

    fn search_album_row_ui(
        &self,
        ui: &mut egui::Ui,
        id: &str,
        title: &str,
        depth: usize,
        actions: &mut Vec<SearchAction>,
        selection: &mut SongSelectionState,
    ) {
        let key = SearchNodeKey::Album(id.to_string());
        let expanded = self.search_tree_expanded.contains(&key);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(2.0, 1.0);
            tree_indent(ui, depth);
            tree_expand_button(ui, &key, expanded, actions);
            tree_icon(ui, Icon::Album, MUTED_COLOR);
            let label = tree_label_button(ui, title, false, false)
                .on_hover_text("Play album (Shift+click selects all songs)");
            if label.clicked() {
                let shift = ui.input(|input| input.modifiers.shift);
                if shift {
                    actions.push(SearchAction::SelectAlbum(id.to_string()));
                } else {
                    actions.push(SearchAction::PlayAlbum(id.to_string()));
                }
            }
        });
        if !expanded {
            return;
        }
        match self.album_tracks.get(id) {
            None | Some(LoadState::Loading) => tree_loading_row(ui, depth + 1),
            Some(LoadState::Failed(err)) => tree_error_row(ui, depth + 1, err),
            Some(LoadState::Loaded(tracks)) => {
                if tracks.is_empty() {
                    tree_note_row(ui, depth + 1, "No tracks");
                } else {
                    let scope = SelectionScope::AlbumTracks(id.to_string());
                    for (index, track) in tracks.iter().enumerate() {
                        let label = track_display(track);
                        let is_current = is_current_track(self.snapshot.track.as_ref(), track);
                        let is_selected = selection.is_selected(&scope, index);
                        let row = tree_song_row(
                            ui,
                            depth + 1,
                            &label,
                            is_current,
                            is_selected,
                        );
                        if song_row_interaction(
                            ui,
                            &row,
                            selection,
                            &scope,
                            index,
                            |p| tracks.get(p).cloned(),
                        ) {
                            actions.push(SearchAction::PlayTracks {
                                tracks: tracks.clone(),
                                start: index,
                                source: "search",
                            });
                        }
                    }
                }
            }
        }
    }

    fn history_tab(&mut self, ui: &mut egui::Ui) {
        let service = self.service;
        let current_track = self.snapshot.track.as_ref();
        {
            let entries: Vec<&HistoryEntry> = self
                .history
                .iter()
                .filter(|entry| track_matches_service(&entry.track, service))
                .collect();
            if entries.is_empty() {
                ui.label(
                    egui::RichText::new("No play history for this service.")
                        .weak()
                        .size(10.5),
                );
                return;
            }
            let tx = self.command_tx.clone();
            let len = entries.len();
            let current_pos = entries
                .iter()
                .position(|entry| is_current_track(current_track, &entry.track));
            let scope = SelectionScope::History;
            let selection = &mut self.selection;
            let scroll = egui::ScrollArea::vertical()
                .max_height(ui.available_height())
                .auto_shrink([false, false]);
            show_current_row_list(
                scroll,
                ui,
                len,
                current_pos,
                HISTORY_ROW_HEIGHT,
                HISTORY_ROW_HEIGHT * CURRENT_ROW_SCALE,
                |ui, pos, is_current_pos, row_height| {
                    let Some(entry) = entries.get(pos).copied() else {
                        return;
                    };
                    let is_current =
                        is_current_pos && is_current_track(current_track, &entry.track);
                    let is_selected = selection.is_selected(&scope, pos);
                    let font_size = if is_current {
                        CURRENT_ROW_FONT_SIZE
                    } else {
                        ROW_FONT_SIZE
                    };
                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), row_height),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_height(row_height);
                            let font = egui::FontId::proportional(font_size);
                            let label = fit_song_row_text(
                                ui,
                                "",
                                &entry.track.artist_line(),
                                &entry.track.title,
                                &font,
                                (ui.available_width() - 10.0).max(40.0),
                            );
                            let rich = if is_current {
                                egui::RichText::new(&label)
                                    .size(font_size)
                                    .color(Color32::TRANSPARENT)
                            } else if is_selected {
                                egui::RichText::new(&label)
                                    .size(font_size)
                                    .color(ROW_SELECTED_TEXT)
                            } else {
                                egui::RichText::new(&label).size(font_size)
                            };
                            let mut row_button = egui::Button::new(rich)
                                .selected(is_current || is_selected)
                                .small()
                                .truncate()
                                .min_size(egui::vec2(0.0, row_height));
                            if is_selected && !is_current {
                                row_button = row_button.fill(ROW_SELECTION_FILL);
                            }
                            let row = ui.add(row_button).on_hover_text(song_tooltip(&entry.track));
                            if is_current && is_selected {
                                paint_current_selected_fill(ui, &row);
                            }
                            if is_current {
                                paint_bold_button_text(
                                    ui,
                                    &row,
                                    &label,
                                    ROW_SELECTED_TEXT,
                                    font_size,
                                );
                            }
                            if song_row_interaction(
                                ui,
                                &row,
                                selection,
                                &scope,
                                pos,
                                |p| entries.get(p).map(|entry| entry.track.clone()),
                            ) {
                                let tracks: Vec<Track> =
                                    entries.iter().map(|entry| entry.track.clone()).collect();
                                send_cmd(
                                    &tx,
                                    "play_tracks",
                                    json!({
                                        "tracks": tracks,
                                        "start": pos,
                                        "source": "history",
                                        "replace_queue": false
                                    }),
                                );
                            }
                        },
                    );
                },
            );
        }
    }

    fn viz_content_height(&self) -> f32 {
        if self.show_eq {
            self.viz_height.min(VIZ_HEIGHT_WITH_EQ)
        } else {
            self.viz_height
        }
    }

    fn effective_position_ms(&self) -> u64 {
        let base = self.snapshot.position_ms;
        if self.snapshot.status != PlaybackStatus::Playing {
            return base;
        }
        let elapsed = self
            .state_updated_at
            .elapsed()
            .as_millis()
            .min(u64::MAX as u128) as u64;
        let position = base.saturating_add(elapsed);
        if self.snapshot.duration_ms > 0 {
            position.min(self.snapshot.duration_ms)
        } else {
            position
        }
    }

    fn viz_ui(&mut self, ui: &mut egui::Ui) {
        let height = self.viz_content_height();
        let size = egui::vec2(ui.available_width(), height);
        let (response, painter) = ui.allocate_painter(size, egui::Sense::hover());
        let rect = response.rect;
        painter.rect_filled(rect, 2.0, LCD_BG);
        let inner = rect.shrink2(egui::vec2(8.0, 8.0));
        let bands = &self.viz.bands;
        if !bands.is_empty() {
            let gap = 2.0_f32;
            let bar_width =
                ((inner.width() - gap * (bands.len() - 1) as f32) / bands.len() as f32).max(0.5);
            let max_height = inner.height() * 0.82;
            let base_y = inner.bottom();
            for (index, &value) in bands.iter().enumerate() {
                let value = value.clamp(0.0, 1.0);
                let height = if value > 0.001 {
                    (value * max_height).max(1.5)
                } else {
                    0.0
                };
                let x = inner.left() + index as f32 * (bar_width + gap);
                let color = Color32::from_rgb(
                    (70.0 + 185.0 * value) as u8,
                    (225.0 - 90.0 * value) as u8,
                    (130.0 + 90.0 * (1.0 - value)) as u8,
                );
                let bar = egui::Rect::from_min_max(
                    egui::pos2(x, base_y - height),
                    egui::pos2(x + bar_width, base_y),
                );
                painter.rect_filled(bar, 1.0, color);
            }
        }
        let waveform = &self.viz.waveform;
        if waveform.len() >= 2 {
            let midline = inner.top() + inner.height() * 0.35;
            let amplitude = inner.height() * 0.18;
            let points: Vec<egui::Pos2> = waveform
                .iter()
                .enumerate()
                .map(|(index, &sample)| {
                    let x =
                        inner.left() + inner.width() * index as f32 / (waveform.len() - 1) as f32;
                    let y = midline - sample.clamp(-1.0, 1.0) * amplitude;
                    egui::pos2(x, y)
                })
                .collect();
            painter.add(egui::Shape::line(
                points,
                egui::Stroke::new(1.5, Color32::from_rgb(120, 220, 255)),
            ));
        }
        let peak = self.viz.peak.clamp(0.0, 1.0);
        if peak > 0.0 {
            let y = inner.bottom() - peak * inner.height();
            painter.line_segment(
                [egui::pos2(inner.left(), y), egui::pos2(inner.right(), y)],
                egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 90, 90, 140)),
            );
        }
        painter.text(
            inner.left_top() + egui::vec2(2.0, 0.0),
            egui::Align2::LEFT_TOP,
            format!("peak {:.2}", self.viz.peak),
            egui::FontId::monospace(10.0),
            Color32::from_rgba_unmultiplied(200, 210, 230, 150),
        );
        let show_lyrics =
            self.show_lyrics
                && self.snapshot.track.as_ref().is_some_and(|track| {
                    self.lyrics_track_id.as_deref() == Some(track.id.as_str())
                });
        if show_lyrics {
            let position_ms = self.effective_position_ms();
            let parsed = with_estimated_timing(&self.lyrics_parsed, self.snapshot.duration_ms);
            if let Some(panel) = paint_lyrics_overlay(
                ui,
                &painter,
                inner,
                &parsed,
                position_ms,
                &mut self.lyrics_anim,
            ) && lyrics_full_button_ui(ui, panel)
            {
                self.show_lyrics_window = true;
            }
            if self.lyrics_anim.transition.is_some() {
                ui.ctx().request_repaint();
            }
        }
    }
}

fn track_matches_service(track: &Track, service: Service) -> bool {
    match service {
        Service::Local => matches!(track.source, TrackSource::Local { .. }),
        Service::Yandex => matches!(track.source, TrackSource::Yandex { .. }),
    }
}

/// Splits LRC/plain lyrics into timed rows (multiple timestamps per line expanded).
fn parse_lyrics(text: &str) -> ParsedLyrics {
    let text = text.trim_start_matches('\u{feff}');
    let mut timed = Vec::new();
    let mut plain = Vec::new();
    for raw in text.lines() {
        let mut rest = raw.trim();
        let mut timestamps = Vec::new();
        while rest.starts_with('[') {
            let Some(end) = rest.find(']') else {
                break;
            };
            let content = &rest[1..end];
            if let Some(time_ms) = parse_lrc_timestamp(content) {
                timestamps.push(time_ms);
                rest = rest[end + 1..].trim_start();
            } else if is_lyrics_metadata_tag(content) {
                rest = rest[end + 1..].trim_start();
            } else {
                break;
            }
        }
        let line = rest.trim();
        if line.is_empty() {
            continue;
        }
        if timestamps.is_empty() {
            plain.push(line.to_string());
        } else {
            for time_ms in timestamps {
                timed.push(LyricLine {
                    time_ms,
                    text: line.to_string(),
                });
            }
        }
    }
    if !timed.is_empty() {
        timed.sort_by_key(|line| line.time_ms);
        return ParsedLyrics {
            timed: true,
            lines: timed,
        };
    }
    ParsedLyrics {
        timed: false,
        lines: plain
            .into_iter()
            .map(|text| LyricLine { time_ms: 0, text })
            .collect(),
    }
}

fn parse_lrc_timestamp(content: &str) -> Option<u64> {
    let parts: Vec<&str> = content.trim().split(':').collect();
    let (hours, minutes, seconds_part) = match parts.as_slice() {
        [minutes, seconds] => (0u64, minutes.parse::<u64>().ok()?, *seconds),
        [hours, minutes, seconds] => (
            hours.parse::<u64>().ok()?,
            minutes.parse::<u64>().ok()?,
            *seconds,
        ),
        _ => return None,
    };
    let (seconds_part, fraction) = seconds_part
        .split_once('.')
        .or_else(|| seconds_part.split_once(','))
        .unwrap_or((seconds_part, ""));
    let seconds = seconds_part.parse::<u64>().ok()?;
    let millis = match fraction.len() {
        0 => 0,
        1 => fraction.parse::<u64>().ok()? * 100,
        2 => fraction.parse::<u64>().ok()? * 10,
        _ => fraction.get(..3)?.parse::<u64>().ok()?,
    };
    Some(hours * 3_600_000 + minutes * 60_000 + seconds * 1000 + millis)
}

fn is_lyrics_metadata_tag(content: &str) -> bool {
    let lower = content.trim().to_ascii_lowercase();
    let Some((key, _)) = lower.split_once(':') else {
        return false;
    };
    matches!(
        key.trim(),
        "ar" | "al" | "ti" | "by" | "offset" | "re" | "ve" | "length" | "au" | "lyricist"
    )
}

/// Gives plain (untimed) lyrics a coarse timeline spread over the track
/// duration so the overlay and lyrics window can still follow the song.
fn with_estimated_timing(parsed: &ParsedLyrics, duration_ms: u64) -> ParsedLyrics {
    if parsed.timed || duration_ms == 0 || parsed.lines.is_empty() {
        return parsed.clone();
    }
    let lyric_lines: Vec<&LyricLine> = parsed
        .lines
        .iter()
        .filter(|line| !is_section_header(&line.text))
        .collect();
    let source = if lyric_lines.is_empty() {
        parsed.lines.iter().collect::<Vec<_>>()
    } else {
        lyric_lines
    };
    let count = source.len() as u64;
    let lines = source
        .into_iter()
        .enumerate()
        .map(|(index, line)| LyricLine {
            time_ms: duration_ms.saturating_mul(index as u64) / count,
            text: line.text.clone(),
        })
        .collect();
    ParsedLyrics { timed: true, lines }
}

fn is_section_header(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.len() > 2 && trimmed.starts_with('[') && trimmed.ends_with(']')
}

fn lyric_line_index(lines: &[LyricLine], position_ms: u64) -> Option<usize> {
    if lines.is_empty() {
        return None;
    }
    let next = lines.partition_point(|line| line.time_ms <= position_ms);
    Some(next.saturating_sub(1))
}

/// Returns the line that is about to become current and how much of its
/// waiting interval is still left (1.0 at the start, 0.0 when it starts).
fn upcoming_lyric_line(lines: &[LyricLine], position_ms: u64) -> Option<(usize, f32)> {
    let first = lines.first()?;
    if position_ms < first.time_ms {
        let remaining = (first.time_ms - position_ms) as f32 / first.time_ms.max(1) as f32;
        return Some((0, remaining.clamp(0.0, 1.0)));
    }
    let current = lyric_line_index(lines, position_ms)?;
    let next_index = current + 1;
    let next = lines.get(next_index)?;
    let start = lines[current].time_ms;
    let span = next.time_ms.saturating_sub(start).max(1);
    let remaining = next.time_ms.saturating_sub(position_ms) as f32 / span as f32;
    Some((next_index, remaining.clamp(0.0, 1.0)))
}

fn paint_lyric_underline(
    painter: &egui::Painter,
    left: f32,
    bottom: f32,
    full_width: f32,
    remaining: f32,
) {
    let width = full_width * remaining.clamp(0.0, 1.0);
    if width <= 0.5 {
        return;
    }
    let thickness = 2.0_f32;
    let rect = egui::Rect::from_min_size(
        egui::pos2(left, bottom + 2.0),
        egui::vec2(width, thickness),
    );
    painter.rect_filled(rect, thickness / 2.0, LCD_GREEN);
}

/// Virtualized vertical list where the currently playing row may be taller
/// than the rest, keeping row geometry consistent with scroll extents.
fn show_current_row_list(
    scroll: egui::ScrollArea,
    ui: &mut egui::Ui,
    len: usize,
    current: Option<usize>,
    row_height: f32,
    current_row_height: f32,
    mut add_row: impl FnMut(&mut egui::Ui, usize, bool, f32),
) -> egui::scroll_area::ScrollAreaOutput<()> {
    let spacing = ui.spacing().item_spacing.y;
    let step = row_height + spacing;
    let extra = (current_row_height - row_height).max(0.0);
    let current = current.filter(|pos| *pos < len);
    let content_height =
        (step * len as f32 - spacing + if current.is_some() { extra } else { 0.0 }).max(0.0);
    scroll.show_viewport(ui, |ui, viewport| {
        ui.set_height(content_height);
        let top = ui.max_rect().top();
        let row_at = |y: f32| -> usize {
            let y = y.max(0.0);
            if let Some(c) = current {
                let current_top = c as f32 * step;
                if y >= current_top + extra {
                    return c + ((y - current_top - extra) / step).floor() as usize;
                }
            }
            (y / step).floor() as usize
        };
        let row_top = |pos: usize| -> f32 {
            pos as f32 * step
                + if current.is_some_and(|c| pos > c) {
                    extra
                } else {
                    0.0
                }
        };
        let min_row = row_at(viewport.min.y).min(len);
        let max_row = row_at(viewport.max.y).saturating_add(1).min(len);
        let y_min = top + row_top(min_row);
        let y_max = if max_row < len {
            top + row_top(max_row)
        } else {
            top + content_height
        };
        let rect = egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), y_min..=y_max);
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            ui.skip_ahead_auto_ids(min_row);
            for pos in min_row..max_row {
                let is_current = current == Some(pos);
                let height = if is_current {
                    current_row_height
                } else {
                    row_height
                };
                add_row(ui, pos, is_current, height);
            }
        });
    })
}

/// Offset that keeps the followed queue row visible with the smallest scroll
/// step, or `None` when the row is already fully inside the viewport.
fn queue_follow_scroll_offset(
    row: usize,
    row_step: f32,
    row_height: f32,
    offset_y: f32,
    viewport_height: f32,
    content_height: f32,
) -> Option<f32> {
    if row_step <= 0.0 || viewport_height <= 0.0 {
        return None;
    }
    let row_top = row as f32 * row_step;
    let row_bottom = row_top + row_height;
    let target = if row_bottom > offset_y + viewport_height + 0.5 {
        row_bottom - viewport_height
    } else if row_top < offset_y - 0.5 {
        row_top
    } else {
        return None;
    };
    let max_offset = (content_height - viewport_height).max(0.0);
    let target = target.clamp(0.0, max_offset);
    ((target - offset_y).abs() > 0.5).then_some(target)
}

fn paint_lyrics_panel(clip: &egui::Painter, panel: egui::Rect) {
    for (expand, radius, alpha) in [(6.0, 12.0, 22u8), (4.0, 10.0, 32), (2.0, 8.0, 44)] {
        clip.rect_filled(
            panel.expand(expand),
            radius,
            Color32::from_rgba_unmultiplied(0, 0, 0, alpha),
        );
    }
    clip.rect_filled(
        panel,
        6.0,
        Color32::from_rgba_unmultiplied(9, 24, 17, 232),
    );
    clip.rect_stroke(
        panel,
        6.0,
        egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(96, 206, 140, 110)),
        egui::StrokeKind::Inside,
    );
}

/// Draws the lyrics panel over the visualizer: timed lyrics show the current
/// line plus the next one on a frosted backdrop. Returns the panel rect when drawn.
fn paint_lyrics_overlay(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    inner: egui::Rect,
    parsed: &ParsedLyrics,
    position_ms: u64,
    anim: &mut LyricsAnimation,
) -> Option<egui::Rect> {
    if inner.width() < 24.0 || inner.height() < 16.0 || parsed.lines.is_empty() {
        return None;
    }
    if parsed.timed {
        return paint_timed_lyrics(painter, inner, parsed, position_ms, anim);
    }
    let text = parsed
        .lines
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    paint_plain_lyrics(ui, painter, inner, &text)
}

/// Small button in the trailing gutter of the lyrics panel that opens the
/// full lyrics window.
fn lyrics_full_button_ui(ui: &mut egui::Ui, panel: egui::Rect) -> bool {
    let content = panel.shrink2(LYRICS_PANEL_PADDING);
    let size = LYRICS_ACTION_SIZE;
    let top = (content.center().y - size / 2.0)
        .clamp(content.top(), (content.bottom() - size).max(content.top()));
    let rect = egui::Rect::from_min_size(
        egui::pos2(content.right() - size, top),
        egui::vec2(size, size),
    );
    let response = ui.interact(
        rect,
        ui.scope_id().with("lyrics_full_button"),
        egui::Sense::click(),
    );
    let hovered = response.hovered();
    let pressed = response.is_pointer_button_down_on();
    let fill = if pressed {
        Color32::from_rgba_unmultiplied(24, 84, 54, 250)
    } else if hovered {
        ACCENT
    } else {
        Color32::from_rgba_unmultiplied(38, 58, 47, 225)
    };
    let border_alpha = if hovered { 200 } else { 110 };
    let painter = ui.painter();
    painter.rect_filled(rect, 4.0, fill);
    painter.rect_stroke(
        rect,
        4.0,
        egui::Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(96, 206, 140, border_alpha),
        ),
        egui::StrokeKind::Inside,
    );
    let c = rect.center();
    let d = size * 0.24;
    let stroke = egui::Stroke::new(1.4, LCD_TITLE);
    let a = c + egui::vec2(-d, d);
    let b = c + egui::vec2(d, -d);
    painter.line_segment([a, b], stroke);
    painter.line_segment([b, b + egui::vec2(-d * 0.75, 0.0)], stroke);
    painter.line_segment([b, b + egui::vec2(0.0, d * 0.75)], stroke);
    painter.line_segment([a, a + egui::vec2(d * 0.75, 0.0)], stroke);
    painter.line_segment([a, a + egui::vec2(0.0, -d * 0.75)], stroke);
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Open full lyrics")
        .clicked()
}

fn lyric_color(alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(236, 255, 242, alpha)
}

/// Largest font size for a lyric line, driven by its length: short lines grow
/// toward `max_size`, long lines shrink so they stay on one line.
fn lyric_font_size(text: &str, available_width: f32, max_size: f32, min_size: f32) -> f32 {
    let min_size = min_size.min(max_size);
    let chars = text.chars().count().max(1) as f32;
    let by_length = max_size - (chars - 1.0) * 0.32;
    let by_width = available_width / (chars * 0.52);
    by_length.min(by_width).clamp(min_size, max_size)
}

fn lyric_bold_offset(font_size: f32) -> f32 {
    (font_size * 0.045).clamp(0.4, 0.9)
}

/// Paints a lyric galley twice with a small offset to thicken the strokes
/// (egui ships without a bold proportional face).
fn paint_lyric_galley(
    painter: &egui::Painter,
    top_left: egui::Pos2,
    galley: &Arc<egui::Galley>,
    color: Color32,
    font_size: f32,
) {
    let delta = egui::vec2(lyric_bold_offset(font_size) * 0.5, 0.0);
    painter.galley(top_left - delta, galley.clone(), color);
    painter.galley(top_left + delta, galley.clone(), color);
}

fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    1.0 - inv * inv * inv
}

fn lerp_f32(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t
}

fn paint_timed_lyrics(
    painter: &egui::Painter,
    inner: egui::Rect,
    parsed: &ParsedLyrics,
    position_ms: u64,
    anim: &mut LyricsAnimation,
) -> Option<egui::Rect> {
    let Some(index) = lyric_line_index(&parsed.lines, position_ms) else {
        anim.last_index = None;
        anim.transition = None;
        return None;
    };
    if anim.last_index != Some(index) {
        if let Some(last) = anim.last_index
            && index == last + 1
        {
            anim.transition = Some(LyricsTransition {
                from: last,
                to: index,
                started_at: Instant::now(),
            });
        } else {
            anim.transition = None;
        }
        anim.last_index = Some(index);
    }
    let now = Instant::now();
    let active = anim.transition.clone();
    let transition = active.and_then(|tr| {
        if tr.to != index || tr.from >= index {
            anim.transition = None;
            return None;
        }
        let elapsed = now.saturating_duration_since(tr.started_at);
        if elapsed >= LYRICS_SCROLL_DURATION {
            anim.transition = None;
            None
        } else {
            Some((
                tr.from,
                elapsed.as_secs_f32() / LYRICS_SCROLL_DURATION.as_secs_f32(),
            ))
        }
    });
    let current_text = &parsed.lines[index].text;
    let next_line = parsed.lines.get(index + 1);
    let upcoming = upcoming_lyric_line(&parsed.lines, position_ms);
    let row_gap = 3.0_f32;
    let bounds = inner.shrink2(egui::vec2(LYRICS_PANEL_MARGIN, LYRICS_PANEL_MARGIN));
    let padding = LYRICS_PANEL_PADDING;
    let max_size = bounds.size();
    let content_max = egui::vec2(
        (max_size.x - padding.x * 2.0 - LYRICS_ACTION_WIDTH).max(24.0),
        (max_size.y - padding.y * 2.0).max(18.0),
    );
    let lines_in_panel = if next_line.is_some() {
        1.0 + LYRICS_NEXT_FONT_RATIO
    } else {
        1.0
    };
    let height_cap = ((content_max.y - if next_line.is_some() { row_gap } else { 0.0 })
        / (LYRICS_LINE_HEIGHT_EM * lines_in_panel))
        .max(6.0);
    let current_max = LYRICS_FONT_MAX.min(height_cap);
    let current_font = lyric_font_size(current_text, content_max.x, current_max, LYRICS_FONT_MIN);
    let next_font = next_line.map(|line| {
        let desired = (current_font * LYRICS_NEXT_FONT_RATIO).max(LYRICS_NEXT_FONT_MIN);
        lyric_font_size(&line.text, content_max.x, desired, LYRICS_NEXT_FONT_MIN)
    });
    let wrap_width = content_max.x;
    let current_color = lyric_color(255);
    let next_color = lyric_color(155);
    let layout_line = |text: &str, size: f32, color: Color32| {
        let job = egui::text::LayoutJob::simple(
            text.to_string(),
            egui::FontId::proportional(size),
            color,
            wrap_width,
        );
        painter.layout_job(job)
    };
    let current_galley = layout_line(current_text, current_font, current_color);
    let next_galley = next_line
        .zip(next_font)
        .map(|(line, font)| layout_line(&line.text, font, next_color));
    let current_size = current_galley.size();
    let next_size = next_galley.as_ref().map(|galley| galley.size());
    let animated = transition
        .zip(transition.and_then(|(from, _)| parsed.lines.get(from)))
        .map(|((_, raw), prev_line)| {
            let progress = ease_out_cubic(raw);
            let prev_color = lyric_color((255.0 * (1.0 - progress)).round() as u8);
            let prev_font =
                lyric_font_size(&prev_line.text, content_max.x, current_max, LYRICS_FONT_MIN);
            let prev_galley = layout_line(&prev_line.text, prev_font, prev_color);
            (progress, prev_galley, prev_font)
        });
    let end_width = current_size.x.max(next_size.map_or(0.0, |size| size.x));
    let end_height = current_size.y + next_size.map_or(0.0, |size| row_gap + size.y);
    let (content_width, content_height) = match &animated {
        Some((progress, prev_galley, _)) => {
            let prev_size = prev_galley.size();
            let start_width = prev_size.x.max(current_size.x);
            let start_height = prev_size.y + row_gap + current_size.y;
            (
                lerp_f32(start_width, end_width, *progress),
                lerp_f32(start_height, end_height, *progress),
            )
        }
        None => (end_width, end_height),
    };
    let panel_size = egui::vec2(
        (content_width + padding.x * 2.0 + LYRICS_ACTION_WIDTH)
            .min(max_size.x)
            .max(24.0),
        (content_height + padding.y * 2.0).min(max_size.y).max(18.0),
    );
    let panel = egui::Rect::from_min_size(
        egui::pos2(bounds.center().x - panel_size.x / 2.0, bounds.top()),
        panel_size,
    );
    let clip = painter.with_clip_rect(inner);
    paint_lyrics_panel(&clip, panel);
    let content_rect = panel.shrink2(padding);
    let text_rect = egui::Rect::from_min_max(
        content_rect.min,
        egui::pos2(content_rect.right() - LYRICS_ACTION_WIDTH, content_rect.bottom()),
    );
    let text_clip = painter.with_clip_rect(inner.intersect(text_rect));
    let underline_clip = painter.with_clip_rect(inner.intersect(panel));
    let center_x = text_rect.center().x;
    let top_y = text_rect.top();
    if let Some((progress, prev_galley, prev_font)) = animated {
        let prev_size = prev_galley.size();
        let delta = prev_size.y + row_gap;
        let prev_color = lyric_color((255.0 * (1.0 - progress)).round() as u8);
        let incoming_color = lyric_color((155.0 + 100.0 * progress).round() as u8);
        let incoming_galley = layout_line(current_text, current_font, incoming_color);
        let incoming_y = top_y + (1.0 - progress) * delta;
        paint_lyric_galley(
            &text_clip,
            egui::pos2(center_x - prev_size.x / 2.0, top_y - progress * delta),
            &prev_galley,
            prev_color,
            prev_font,
        );
        paint_lyric_galley(
            &text_clip,
            egui::pos2(center_x - current_size.x / 2.0, incoming_y),
            &incoming_galley,
            incoming_color,
            current_font,
        );
        if let (Some(next_line), Some(next_font), Some(next_size)) =
            (next_line, next_font, next_size)
        {
            let next_anim_color = lyric_color((155.0 * progress).round() as u8);
            let entering = layout_line(&next_line.text, next_font, next_anim_color);
            let entering_y = incoming_y + current_size.y + row_gap;
            let entering_x = center_x - next_size.x / 2.0;
            paint_lyric_galley(
                &text_clip,
                egui::pos2(entering_x, entering_y),
                &entering,
                next_anim_color,
                next_font,
            );
            if let Some((upcoming_index, remaining)) = upcoming
                && upcoming_index == index + 1
            {
                paint_lyric_underline(
                    &underline_clip,
                    entering_x,
                    entering_y + next_size.y,
                    next_size.x,
                    remaining,
                );
            }
        }
        return Some(panel);
    }
    let current_x = center_x - current_size.x / 2.0;
    paint_lyric_galley(
        &text_clip,
        egui::pos2(current_x, top_y),
        &current_galley,
        current_color,
        current_font,
    );
    if let Some((upcoming_index, remaining)) = upcoming
        && upcoming_index == index
    {
        paint_lyric_underline(
            &underline_clip,
            current_x,
            top_y + current_size.y,
            current_size.x,
            remaining,
        );
    }
    if let (Some(next_galley), Some(next_font), Some(next_size)) = (next_galley, next_font, next_size)
        && top_y + current_size.y + row_gap < text_rect.bottom()
    {
        let next_y = top_y + current_size.y + row_gap;
        let next_x = center_x - next_size.x / 2.0;
        paint_lyric_galley(
            &text_clip,
            egui::pos2(next_x, next_y),
            &next_galley,
            next_color,
            next_font,
        );
        if let Some((upcoming_index, remaining)) = upcoming
            && upcoming_index == index + 1
        {
            paint_lyric_underline(
                &underline_clip,
                next_x,
                next_y + next_size.y,
                next_size.x,
                remaining,
            );
        }
    }
    Some(panel)
}

fn paint_plain_lyrics(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    inner: egui::Rect,
    text: &str,
) -> Option<egui::Rect> {
    let text_color = lyric_color(255);
    let bounds = inner.shrink2(egui::vec2(LYRICS_PANEL_MARGIN, LYRICS_PANEL_MARGIN));
    let padding = LYRICS_PANEL_PADDING;
    let max_size = bounds.size();
    let wrap_width = (max_size.x - padding.x * 2.0 - LYRICS_ACTION_WIDTH).max(24.0);
    let longest = text
        .lines()
        .max_by_key(|line| line.chars().count())
        .unwrap_or(text);
    let font_size = lyric_font_size(longest, wrap_width, LYRICS_FONT_MAX, LYRICS_FONT_MIN);
    let font = egui::FontId::proportional(font_size);
    let job = egui::text::LayoutJob::simple(text.to_string(), font, text_color, wrap_width);
    let galley = painter.layout_job(job);
    let galley_size = galley.size();
    let desired = galley_size + padding * 2.0 + egui::vec2(LYRICS_ACTION_WIDTH, 0.0);
    let panel_size = egui::vec2(
        desired.x.min(max_size.x).max(24.0),
        desired.y.min(max_size.y).max(18.0),
    );
    let panel = egui::Rect::from_min_size(
        egui::pos2(bounds.center().x - panel_size.x / 2.0, bounds.top()),
        panel_size,
    );
    let clip = painter.with_clip_rect(inner);
    paint_lyrics_panel(&clip, panel);
    let content_rect = panel.shrink2(padding);
    let text_rect = egui::Rect::from_min_max(
        content_rect.min,
        egui::pos2(content_rect.right() - LYRICS_ACTION_WIDTH, content_rect.bottom()),
    );
    let text_clip = painter.with_clip_rect(inner.intersect(text_rect));
    if galley_size.y <= text_rect.height() + 0.5 && galley_size.x <= text_rect.width() + 0.5 {
        let pos = egui::pos2(text_rect.center().x - galley_size.x / 2.0, text_rect.top());
        paint_lyric_galley(&text_clip, pos, &galley, text_color, font_size);
    } else {
        ui.scope_builder(egui::UiBuilder::new().max_rect(text_rect), |ui| {
            ui.set_clip_rect(text_rect);
            egui::ScrollArea::vertical()
                .id_salt("viz_lyrics_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let row_width = ui.available_width();
                    let (rect, _) = ui.allocate_exact_size(
                        egui::vec2(row_width, galley_size.y),
                        egui::Sense::hover(),
                    );
                    let pos = egui::pos2(rect.center().x - galley_size.x / 2.0, rect.top());
                    paint_lyric_galley(ui.painter(), pos, &galley, text_color, font_size);
                });
        });
    }
    Some(panel)
}

fn widget_frame<R>(
    ui: &mut egui::Ui,
    title: &str,
    led: Option<Color32>,
    header: impl FnOnce(&mut egui::Ui),
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> (R, bool, egui::Rect) {
    let mut hide = false;
    let frame = egui::Frame::new()
        .fill(CARD_FILL)
        .stroke(egui::Stroke::new(1.0, CARD_STROKE))
        .corner_radius(4.0)
        .inner_margin(egui::Margin::same(5));
    let inner = frame.show(ui, |ui| {
        ui.take_available_width();
        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
        ui.horizontal(|ui| {
            if let Some(color) = led {
                let (dot_rect, _) =
                    ui.allocate_exact_size(egui::vec2(7.0, 7.0), egui::Sense::hover());
                ui.painter().circle_filled(dot_rect.center(), 3.0, color);
            }
            ui.label(
                egui::RichText::new(title)
                    .strong()
                    .size(10.5)
                    .color(MUTED_COLOR),
            );
            header(ui);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(IconButton::new(Icon::Hide, egui::vec2(18.0, 15.0)).tooltip("Hide widget"))
                    .clicked()
                {
                    hide = true;
                }
            });
        });
        ui.add_space(1.0);
        add_contents(ui)
    });
    paint_bevel(ui, inner.response.rect);
    (inner.inner, hide, inner.response.rect)
}

fn paint_bevel(ui: &egui::Ui, rect: egui::Rect) {
    let painter = ui.painter_at(rect);
    let inner = rect.shrink(1.0);
    let light = egui::Stroke::new(1.0, BEVEL_LIGHT);
    let dark = egui::Stroke::new(1.0, BEVEL_DARK);
    painter.line_segment([inner.left_top(), inner.right_top()], light);
    painter.line_segment([inner.left_top(), inner.left_bottom()], light);
    painter.line_segment([inner.left_bottom(), inner.right_bottom()], dark);
    painter.line_segment([inner.right_top(), inner.right_bottom()], dark);
}

fn apply_visuals(ctx: &egui::Context) {
    let widget = |fill: Color32, stroke: Color32, fg: Color32| egui::style::WidgetVisuals {
        bg_fill: fill,
        weak_bg_fill: fill,
        bg_stroke: egui::Stroke::new(1.0, stroke),
        corner_radius: egui::CornerRadius::same(2),
        fg_stroke: egui::Stroke::new(1.0, fg),
        expansion: 0.0,
    };

    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = PANEL_BG;
    visuals.window_fill = CARD_FILL;
    visuals.extreme_bg_color = Color32::from_rgb(10, 12, 16);
    visuals.faint_bg_color = Color32::from_rgb(28, 31, 41);
    visuals.window_stroke = egui::Stroke::new(1.0, CARD_STROKE);
    visuals.window_corner_radius = egui::CornerRadius::same(4);
    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = egui::Stroke::new(1.0, LCD_GREEN);
    visuals.hyperlink_color = LCD_GREEN;
    visuals.slider_trailing_fill = true;
    visuals.handle_shape = egui::style::HandleShape::Rect { aspect_ratio: 0.5 };
    visuals.widgets.noninteractive = widget(CARD_FILL, CARD_STROKE, TEXT_COLOR);
    visuals.widgets.inactive = widget(BUTTON_FILL, CARD_STROKE, TEXT_COLOR);
    visuals.widgets.hovered = widget(BUTTON_HOVER, BEVEL_LIGHT, TEXT_COLOR);
    visuals.widgets.active = widget(BUTTON_DOWN, CARD_STROKE, TEXT_COLOR);
    visuals.widgets.open = widget(BUTTON_FILL, CARD_STROKE, LCD_GREEN);

    ctx.set_visuals(visuals);
    ctx.all_styles_mut(|style| {
        style
            .text_styles
            .insert(egui::TextStyle::Body, egui::FontId::proportional(12.0));
        style
            .text_styles
            .insert(egui::TextStyle::Button, egui::FontId::proportional(12.0));
        style
            .text_styles
            .insert(egui::TextStyle::Small, egui::FontId::proportional(10.0));
        style.spacing.item_spacing = egui::vec2(4.0, 4.0);
        style.spacing.button_padding = egui::vec2(6.0, 2.0);
        style.spacing.interact_size = egui::vec2(24.0, 18.0);
        style.spacing.slider_rail_height = 4.0;
    });
}

impl eframe::App for RumpApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.sync_model();
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.selection.clear();
        }
        for action in hotkeys::poll_in_app(&ctx) {
            self.apply_hotkey(action);
        }
        self.apply_window_actions(&ctx);
        let panel_frame = egui::Frame::new().inner_margin(PANEL_MARGIN);
        egui::CentralPanel::default()
            .frame(panel_frame)
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                    ui.take_available_width();
                    self.toolbar_ui(ui);
                    self.widgets_ui(ui);
                });
            });
        self.add_to_playlist_window(&ctx);
        self.settings_window(&ctx);
        self.lyrics_window(&ctx);
        if let Some((action, tracks)) = song_context_menu_ui(&ctx) {
            match action {
                SongContextMenuAction::AddToPlaylist => self.open_add_to_playlist(&tracks),
                SongContextMenuAction::Wave => {
                    if let Some(track) = tracks.first() {
                        self.start_wave_by_track(track);
                    }
                }
            }
        }
        self.track_window_size(&ctx);
        let active = matches!(
            self.snapshot.status,
            PlaybackStatus::Playing | PlaybackStatus::Loading
        );
        let busy = self.seek_preview.is_some()
            || self.volume_preview.is_some()
            || self.searching
            || !self.notices.is_empty()
            || self.playlists_rx.is_some()
            || !self.search_loads.is_empty()
            || self
                .add_to_playlist
                .as_ref()
                .is_some_and(|dialog| dialog.pending.is_some());
        if active || busy {
            ctx.request_repaint_after(Duration::from_millis(60));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.flush_window_size();
        self.persist_visibility();
    }
}

impl Drop for RumpApp {
    fn drop(&mut self) {
        self.flush_window_size();
        self.persist_visibility();
        // Closing the UI must silence an independently running daemon as well.
        let _ = rump_core::call_discard(&self.socket, "stop", &Value::Null);
        // Explicitly drop the spawned daemon first so it shuts down before the rest of the UI.
        self.spawned_daemon.take();
    }
}

fn send_cmd(tx: &Sender<UiCommand>, action: &str, params: Value) {
    let _ = tx.send(UiCommand {
        action: action.to_string(),
        params,
        reply: None,
    });
}

fn playlist_matches(title: &str, query_lower: &str) -> bool {
    query_lower.is_empty() || title.to_lowercase().contains(query_lower)
}

fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut truncated: String = text.chars().take(max_chars.saturating_sub(3)).collect();
    truncated.push_str("...");
    truncated
}

fn measure_text(ui: &egui::Ui, text: &str, font: &egui::FontId) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), font.clone(), TEXT_COLOR)
        .size()
        .x
}

/// Truncates `text` with a trailing `...` so it fits in `max_width` pixels.
fn truncate_to_width(ui: &egui::Ui, text: &str, font: &egui::FontId, max_width: f32) -> String {
    if measure_text(ui, text, font) <= max_width {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let prefix: String = chars[..mid].iter().collect();
        if measure_text(ui, &format!("{prefix}..."), font) <= max_width {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    if lo == 0 {
        return "...".to_string();
    }
    let prefix: String = chars[..lo].iter().collect();
    format!("{prefix}...")
}

/// Builds a `prefix + artist - title` row label that fills the available row
/// width, giving the title priority when the text has to be truncated.
fn fit_song_row_text(
    ui: &egui::Ui,
    prefix: &str,
    artist: &str,
    title: &str,
    font: &egui::FontId,
    max_width: f32,
) -> String {
    let full = format!("{prefix}{artist} - {title}");
    if measure_text(ui, &full, font) <= max_width {
        return full;
    }
    let sep = " - ";
    let available =
        (max_width - measure_text(ui, prefix, font) - measure_text(ui, sep, font)).max(0.0);
    if available <= 0.0 {
        return truncate_to_width(ui, &full, font, max_width);
    }
    let artist_reserve = if artist.is_empty() {
        0.0
    } else {
        measure_text(ui, artist, font).min(available * 0.35)
    };
    let title_part = truncate_to_width(ui, title, font, available - artist_reserve);
    let title_width = measure_text(ui, &title_part, font);
    let artist_part = truncate_to_width(ui, artist, font, (available - title_width).max(0.0));
    format!("{prefix}{artist_part}{sep}{title_part}")
}

fn terms_match(terms: &[String], haystack: &str) -> bool {
    let haystack = haystack.to_lowercase();
    terms.iter().all(|term| haystack.contains(term))
}

fn hotkey_matches(terms: &[String], keys: &str, description: &str) -> bool {
    terms_match(terms, &format!("{keys} {description}"))
}

fn service_tabs_ui(
    ui: &mut egui::Ui,
    current: Service,
    yandex_configured: bool,
) -> Option<Service> {
    let mut requested = None;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for (service, label) in [(Service::Yandex, "Yandex"), (Service::Local, "Local")] {
            let response = ui.add(
                egui::Button::new(egui::RichText::new(label).size(10.0))
                    .selected(current == service)
                    .small(),
            );
            let response = if service == Service::Yandex {
                if yandex_configured {
                    response.on_hover_text("YM connected")
                } else {
                    response.on_hover_text("Yandex Music is not connected")
                }
            } else {
                response
            };
            if response.clicked() && current != service {
                requested = Some(service);
            }
        }
    });
    requested
}

fn settings_tab_row(ui: &mut egui::Ui, label: &str, selected: bool) -> egui::Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 24.0), egui::Sense::click());
    let hovered = response.hovered();
    if selected {
        ui.painter().rect_filled(rect, 0.0, ACCENT);
        let bar = egui::Rect::from_min_size(rect.min, egui::vec2(3.0, rect.height()));
        ui.painter().rect_filled(bar, 0.0, LCD_GREEN);
    } else if hovered {
        ui.painter().rect_filled(rect, 0.0, BUTTON_HOVER);
    }
    let color = if selected {
        ROW_SELECTED_TEXT
    } else {
        TEXT_COLOR
    };
    ui.painter().text(
        egui::pos2(rect.left() + 12.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(11.5),
        color,
    );
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn settings_category_title(ui: &mut egui::Ui, title: &str) {
    ui.add_space(1.0);
    ui.label(
        egui::RichText::new(title)
            .strong()
            .size(13.0)
            .color(TEXT_COLOR),
    );
    ui.add_space(1.0);
}

fn settings_section_title(ui: &mut egui::Ui, title: &str) {
    ui.label(
        egui::RichText::new(title)
            .strong()
            .size(10.5)
            .color(MUTED_COLOR),
    );
}

fn hotkey_setting_row(ui: &mut egui::Ui, keys: &str, description: &str) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(description).size(11.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            egui::Frame::new()
                .fill(LCD_BG)
                .stroke(egui::Stroke::new(1.0, LCD_BORDER))
                .corner_radius(3)
                .inner_margin(egui::Margin::symmetric(5, 2))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(keys)
                            .monospace()
                            .size(9.5)
                            .color(LCD_GREEN),
                    );
                });
        });
    });
}

fn track_display(track: &Track) -> String {
    if track.artists.is_empty() {
        track.title.clone()
    } else {
        format!("{} — {}", track.title, track.artist_line())
    }
}

fn song_tooltip(track: &Track) -> String {
    format!("{} — {}", track.artist_line(), track.title)
}

fn is_current_track(current: Option<&Track>, track: &Track) -> bool {
    current.is_some_and(|current| current.id == track.id)
}

fn track_yandex_id(track: &Track) -> Option<&str> {
    match &track.source {
        TrackSource::Yandex { track_id } => Some(track_id.as_str()),
        _ => None,
    }
}

fn wave_by_song_label(track: &Track) -> String {
    let artist = track.artist_line();
    if artist.is_empty() {
        format!("Wave by the {}", track.title)
    } else {
        format!("Wave by the {} - {}", track.title, artist)
    }
}

fn song_context_menu_id() -> egui::Id {
    egui::Id::unique("rump_song_context_menu_state")
}

fn request_song_context_menu(ui: &egui::Ui, response: &egui::Response, tracks: Vec<Track>) {
    if !response.secondary_clicked() || tracks.is_empty() {
        return;
    }
    let pos = response
        .interact_pointer_pos()
        .or_else(|| ui.input(|i| i.pointer.hover_pos()))
        .unwrap_or_else(|| response.rect.left_bottom());
    ui.ctx().data_mut(|data| {
        data.insert_temp(
            song_context_menu_id(),
            SongContextMenuState {
                tracks,
                pos,
                item_rects: Vec::new(),
            },
        );
    });
}

/// Handles Ctrl+click selection toggling, Shift+click range selection and
/// right-click menu requests for one song row. Returns true when a plain click
/// should activate (play) the row.
fn song_row_interaction(
    ui: &egui::Ui,
    row: &egui::Response,
    selection: &mut SongSelectionState,
    scope: &SelectionScope,
    pos: usize,
    track_at: impl Fn(usize) -> Option<Track>,
) -> bool {
    let mut activate = false;
    if song_row_clicked(ui.ctx(), row) {
        let (shift, ctrl) = ui.input(|input| {
            (
                input.modifiers.shift,
                input.modifiers.ctrl || input.modifiers.command,
            )
        });
        selection.primary_click(scope, pos, shift, ctrl);
        activate = !shift && !ctrl;
    }
    if row.secondary_clicked() {
        let positions = selection.right_click(scope, pos);
        let tracks: Vec<Track> = positions
            .into_iter()
            .filter_map(&track_at)
            .collect();
        request_song_context_menu(ui, row, tracks);
    }
    activate
}

fn song_context_menu_blocks_pointer(ctx: &egui::Context) -> bool {
    ctx.data(|data| {
        data.get_temp::<SongContextMenuState>(song_context_menu_id())
            .is_some()
    })
}

fn song_row_clicked(ctx: &egui::Context, response: &egui::Response) -> bool {
    response.clicked() && !song_context_menu_blocks_pointer(ctx)
}

/// Draws the app-owned song context menu. It is intentionally non-interactable
/// so its items can be hit-tested manually while row clicks are suppressed
/// until the dismissing click completes.
fn song_context_menu_ui(ctx: &egui::Context) -> Option<(SongContextMenuAction, Vec<Track>)> {
    let mut state =
        ctx.data(|data| data.get_temp::<SongContextMenuState>(song_context_menu_id()))?;
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        ctx.data_mut(|data| data.remove::<SongContextMenuState>(song_context_menu_id()));
        return None;
    }

    let all_yandex = !state.tracks.is_empty()
        && state
            .tracks
            .iter()
            .all(|track| track_yandex_id(track).is_some());
    let single = state.tracks.len() == 1;
    let items = [
        ("Add to the playlist", SongContextMenuAction::AddToPlaylist),
        ("Wave by the song", SongContextMenuAction::Wave),
    ];
    let item_enabled = |action: SongContextMenuAction| match action {
        SongContextMenuAction::AddToPlaylist => all_yandex,
        SongContextMenuAction::Wave => all_yandex && single,
    };
    let font = egui::FontId::proportional(10.5);
    let item_height = 20.0_f32;
    let item_pad_x = 8.0_f32;
    let item_gap = 1.0_f32;
    let panel_pad = egui::vec2(4.0, 4.0);
    let text_width = items
        .iter()
        .map(|(label, _)| {
            ctx.fonts_mut(|fonts| {
                fonts
                    .layout_no_wrap((*label).to_string(), font.clone(), Color32::WHITE)
                    .rect
                    .width()
            })
        })
        .fold(0.0_f32, f32::max);
    let item_width = text_width + item_pad_x * 2.0;
    let panel_size = egui::vec2(
        item_width + panel_pad.x * 2.0,
        panel_pad.y * 2.0 + item_height * 2.0 + item_gap,
    );

    let screen = ctx.content_rect();
    let mut pos = state.pos;
    pos.x = pos
        .x
        .min(screen.right() - panel_size.x - 2.0)
        .max(screen.left() + 2.0);
    pos.y = pos
        .y
        .min(screen.bottom() - panel_size.y - 2.0)
        .max(screen.top() + 2.0);

    let pointer = ctx.pointer_latest_pos();
    let hover_pos = ctx.pointer_hover_pos();
    let primary_released = ctx.input(|i| i.pointer.primary_released());
    let primary_clicked = ctx.input(|i| i.pointer.primary_clicked());
    let secondary_clicked = ctx.input(|i| i.pointer.secondary_clicked());

    let mut item_rects = Vec::with_capacity(items.len());
    let mut clicked_action: Option<SongContextMenuAction> = None;
    egui::Area::new(egui::Id::unique("rump_song_context_menu_area"))
        .order(egui::Order::Tooltip)
        .fixed_pos(pos)
        .interactable(false)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(panel_size, egui::Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(rect, 3.0, CARD_FILL);
            painter.rect_stroke(
                rect,
                3.0,
                egui::Stroke::new(1.0, BEVEL_DARK),
                egui::StrokeKind::Inside,
            );
            for (index, (label, action)) in items.iter().enumerate() {
                let enabled = item_enabled(*action);
                let item_rect = egui::Rect::from_min_size(
                    egui::pos2(
                        rect.left() + panel_pad.x,
                        rect.top() + panel_pad.y + index as f32 * (item_height + item_gap),
                    ),
                    egui::vec2(item_width, item_height),
                );
                item_rects.push(item_rect);
                let hovered = enabled && hover_pos.is_some_and(|p| item_rect.contains(p));
                if hovered {
                    painter.rect_filled(item_rect, 2.0, BUTTON_HOVER);
                }
                let color = if !enabled {
                    DISABLED_COLOR
                } else if hovered {
                    ROW_SELECTED_TEXT
                } else {
                    TEXT_COLOR
                };
                painter.text(
                    egui::pos2(item_rect.left() + item_pad_x, item_rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    *label,
                    font.clone(),
                    color,
                );
                if enabled && primary_clicked && pointer.is_some_and(|p| item_rect.contains(p)) {
                    clicked_action = Some(*action);
                }
            }
        });

    let over_item = pointer.is_some_and(|p| item_rects.iter().any(|rect| rect.contains(p)));
    if let Some(action) = clicked_action {
        ctx.data_mut(|data| data.remove::<SongContextMenuState>(song_context_menu_id()));
        return Some((action, state.tracks.clone()));
    }
    let close = if primary_released && !over_item {
        true
    } else if secondary_clicked && !state.item_rects.is_empty() && !over_item {
        true
    } else {
        false
    };
    if close {
        ctx.data_mut(|data| data.remove::<SongContextMenuState>(song_context_menu_id()));
        return None;
    }
    state.item_rects = item_rects;
    ctx.data_mut(|data| data.insert_temp(song_context_menu_id(), state));
    None
}

fn tree_indent(ui: &mut egui::Ui, depth: usize) {
    ui.add_space(depth as f32 * 10.0);
}

fn tree_expand_button(
    ui: &mut egui::Ui,
    key: &SearchNodeKey,
    expanded: bool,
    actions: &mut Vec<SearchAction>,
) {
    let icon = if expanded {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    let tip = if expanded { "Collapse" } else { "Expand" };
    if ui
        .add(IconButton::new(icon, egui::vec2(16.0, 16.0)).tooltip(tip))
        .clicked()
    {
        actions.push(SearchAction::Toggle(key.clone()));
    }
}

fn tree_icon(ui: &mut egui::Ui, icon: Icon, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
    paint_icon(ui.painter(), rect.shrink(1.0), icon, color, CARD_FILL);
}

fn tree_label_button(
    ui: &mut egui::Ui,
    text: &str,
    current: bool,
    selected: bool,
) -> egui::Response {
    let width = (ui.available_width() - 2.0).max(40.0);
    let font_size = if current {
        CURRENT_ROW_FONT_SIZE
    } else {
        ROW_FONT_SIZE
    };
    let font = egui::FontId::proportional(font_size);
    let label = truncate_to_width(ui, text, &font, (width - 10.0).max(20.0));
    let height = if current {
        TREE_ROW_HEIGHT * CURRENT_ROW_SCALE
    } else {
        TREE_ROW_HEIGHT
    };
    let mut rich = egui::RichText::new(&label).size(font_size);
    if current {
        rich = rich.color(Color32::TRANSPARENT);
    } else if selected {
        rich = rich.color(ROW_SELECTED_TEXT);
    }
    let mut button = egui::Button::new(rich.atom_grow(true).atom_align(egui::Align2::LEFT_CENTER))
        .min_size(egui::vec2(width, height))
        .selected(current || selected)
        .small();
    if selected && !current {
        button = button.fill(ROW_SELECTION_FILL);
    }
    let row = ui.add(button);
    if current && selected {
        paint_current_selected_fill(ui, &row);
    }
    if current {
        paint_bold_button_text(ui, &row, &label, ROW_SELECTED_TEXT, font_size);
    }
    row
}

fn tree_song_row(
    ui: &mut egui::Ui,
    depth: usize,
    label: &str,
    current: bool,
    selected: bool,
) -> egui::Response {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(2.0, 1.0);
        tree_indent(ui, depth);
        ui.add_space(18.0);
        tree_icon(ui, Icon::Song, MUTED_COLOR);
        tree_label_button(ui, label, current, selected).on_hover_text(label)
    })
    .inner
}

/// Paints a row that is both currently playing and selected: the top half takes
/// the selection color and the bottom half keeps the playing color.
fn paint_current_selected_fill(ui: &egui::Ui, row: &egui::Response) {
    let rect = row.rect;
    let mid_y = rect.center().y;
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(
        egui::Rect::from_min_max(rect.min, egui::pos2(rect.max.x, mid_y)),
        egui::CornerRadius {
            nw: 2,
            ne: 2,
            sw: 0,
            se: 0,
        },
        ROW_SELECTION_FILL,
    );
    painter.rect_filled(
        egui::Rect::from_min_max(egui::pos2(rect.min.x, mid_y), rect.max),
        egui::CornerRadius {
            nw: 0,
            ne: 0,
            sw: 2,
            se: 2,
        },
        ROW_CURRENT_FILL,
    );
}

/// egui's bundled fonts have no bold face, so bold is synthesized by
/// overpainting the label with a sub-pixel offset.
fn paint_bold_button_text(
    ui: &egui::Ui,
    row: &egui::Response,
    text: &str,
    color: Color32,
    font_size: f32,
) {
    let rect = row.rect;
    let pos = egui::pos2(
        rect.left() + ui.spacing().button_padding.x,
        rect.center().y,
    );
    let font = egui::FontId::proportional(font_size);
    let painter = ui.painter().with_clip_rect(rect);
    painter.text(pos, egui::Align2::LEFT_CENTER, text, font.clone(), color);
    painter.text(
        pos + egui::vec2(0.45, 0.0),
        egui::Align2::LEFT_CENTER,
        text,
        font,
        color,
    );
}

fn tree_loading_row(ui: &mut egui::Ui, depth: usize) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(2.0, 1.0);
        tree_indent(ui, depth);
        ui.add_space(18.0);
        ui.add(egui::Spinner::new().size(9.0));
        ui.label(egui::RichText::new("Loading...").weak().size(9.5));
    });
}

fn tree_note_row(ui: &mut egui::Ui, depth: usize, text: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(2.0, 1.0);
        tree_indent(ui, depth);
        ui.add_space(18.0);
        ui.label(egui::RichText::new(text).weak().size(9.5));
    });
}

fn tree_error_row(ui: &mut egui::Ui, depth: usize, error: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(2.0, 1.0);
        tree_indent(ui, depth);
        ui.add_space(18.0);
        ui.label(
            egui::RichText::new(truncate(error, 44))
                .size(9.5)
                .color(ERROR_COLOR),
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlist_filter_matches_case_insensitively() {
        assert!(playlist_matches("Road Trip", ""));
        assert!(playlist_matches("Road Trip", "road"));
        assert!(playlist_matches("Road Trip", "trip"));
        assert!(!playlist_matches("Road Trip", "jazz"));
        assert!(playlist_matches("Любимое", "люб"));
    }

    #[test]
    fn track_display_uses_artist_only_when_present() {
        let local = Track::local(PathBuf::from("/music/song.flac"), "Song", 1000);
        assert_eq!(track_display(&local), "Song");
        let yandex = Track::yandex("1", "Song", vec!["Artist".into()], None, None, 1000, None);
        assert_eq!(track_display(&yandex), "Song — Artist");
    }

    #[test]
    fn parses_timed_lrc_with_multiple_timestamps_and_metadata() {
        let parsed = parse_lyrics(
            "[ar:Artist]\n[ti:Song]\n[00:01.00]First line\n[00:05.50][00:09.00]Second line\n[Chorus]\n[01:02:03.250]Late",
        );
        assert!(parsed.timed);
        assert_eq!(
            parsed.lines,
            vec![
                LyricLine {
                    time_ms: 1_000,
                    text: "First line".into()
                },
                LyricLine {
                    time_ms: 5_500,
                    text: "Second line".into()
                },
                LyricLine {
                    time_ms: 9_000,
                    text: "Second line".into()
                },
                LyricLine {
                    time_ms: 3_723_250,
                    text: "Late".into()
                },
            ]
        );
    }

    #[test]
    fn falls_back_to_plain_lyrics_without_timestamps() {
        let parsed = parse_lyrics("[ar:Artist]\nLine one\n[Chorus]\nLine two");
        assert!(!parsed.timed);
        assert_eq!(
            parsed
                .lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>(),
            vec!["Line one", "[Chorus]", "Line two"]
        );
    }

    #[test]
    fn estimates_timing_for_plain_lyrics_from_duration() {
        let parsed = parse_lyrics("One\n[Verse 1]\nTwo\n[Chorus]\nThree");
        let timed = with_estimated_timing(&parsed, 12_000);
        assert!(timed.timed);
        assert_eq!(
            timed
                .lines
                .iter()
                .map(|line| (line.time_ms, line.text.as_str()))
                .collect::<Vec<_>>(),
            vec![(0, "One"), (4_000, "Two"), (8_000, "Three")]
        );
        assert_eq!(lyric_line_index(&timed.lines, 4_500), Some(1));
        assert_eq!(lyric_line_index(&timed.lines, 11_000), Some(2));
    }

    #[test]
    fn keeps_plain_lyrics_when_duration_unknown_or_already_timed() {
        let plain = parse_lyrics("One\nTwo");
        assert!(!with_estimated_timing(&plain, 0).timed);
        let timed = parse_lyrics("[00:01.00]One\n[00:03.00]Two");
        assert_eq!(with_estimated_timing(&timed, 10_000), timed);
    }

    #[test]
    fn selects_current_lyric_line_by_position() {
        let lines = parse_lyrics("[00:01.00]One\n[00:05.50]Two\n[00:09.00]Three").lines;
        assert_eq!(lyric_line_index(&lines, 0), Some(0));
        assert_eq!(lyric_line_index(&lines, 1_000), Some(0));
        assert_eq!(lyric_line_index(&lines, 5_499), Some(0));
        assert_eq!(lyric_line_index(&lines, 5_500), Some(1));
        assert_eq!(lyric_line_index(&lines, 9_000), Some(2));
        assert_eq!(lyric_line_index(&lines, 60_000), Some(2));
        assert_eq!(lyric_line_index(&[], 1_000), None);
    }

    #[test]
    fn underlines_only_the_upcoming_lyric_line() {
        let lines = parse_lyrics("[00:01.00]One\n[00:05.50]Two\n[00:09.00]Three").lines;
        assert_eq!(upcoming_lyric_line(&lines, 0).map(|(i, _)| i), Some(0));
        assert!((upcoming_lyric_line(&lines, 500).unwrap().1 - 0.5).abs() < 0.01);
        assert_eq!(upcoming_lyric_line(&lines, 1_000).map(|(i, _)| i), Some(1));
        assert!((upcoming_lyric_line(&lines, 3_250).unwrap().1 - 0.5).abs() < 0.01);
        assert_eq!(upcoming_lyric_line(&lines, 5_500).map(|(i, _)| i), Some(2));
        assert!(upcoming_lyric_line(&lines, 8_999).unwrap().1 < 0.01);
        assert_eq!(upcoming_lyric_line(&lines, 9_000), None);
        assert_eq!(upcoming_lyric_line(&lines, 60_000), None);
        assert_eq!(upcoming_lyric_line(&[], 0), None);
    }

    #[test]
    fn lyric_font_size_grows_for_shorter_lines() {
        let width = 276.0;
        let short = lyric_font_size("Hi", width, LYRICS_FONT_MAX, LYRICS_FONT_MIN);
        let medium = lyric_font_size(
            "Never gonna give you up",
            width,
            LYRICS_FONT_MAX,
            LYRICS_FONT_MIN,
        );
        let long = lyric_font_size(
            "A very long lyric line that keeps going and going forever",
            width,
            LYRICS_FONT_MAX,
            LYRICS_FONT_MIN,
        );
        assert!(short > medium);
        assert!(medium > long);
        assert!(short <= LYRICS_FONT_MAX);
        assert!(long >= LYRICS_FONT_MIN);
    }

    #[test]
    fn queue_follow_scrolls_down_one_row_when_next_song_leaves_view() {
        let step = 25.0;
        let height = 21.0;
        assert_eq!(
            queue_follow_scroll_offset(2, step, height, 0.0, 100.0, 500.0),
            None
        );
        let target = queue_follow_scroll_offset(4, step, height, 0.0, 100.0, 500.0)
            .expect("row just below the view scrolls into view");
        assert_eq!(target, 21.0);
        assert_eq!(
            queue_follow_scroll_offset(4, step, height, target, 100.0, 500.0),
            None
        );
        let next = queue_follow_scroll_offset(5, step, height, target, 100.0, 500.0)
            .expect("following row scrolls again");
        assert_eq!(next, 46.0);
        assert_eq!(
            queue_follow_scroll_offset(0, step, height, 50.0, 100.0, 500.0),
            Some(0.0)
        );
    }

    #[test]
    fn current_track_matches_by_id() {
        let track = Track::yandex("42", "Song", vec!["Artist".into()], None, None, 1000, None);
        let other = Track::yandex("43", "Other", Vec::new(), None, None, 1000, None);
        assert!(is_current_track(Some(&track), &track));
        assert!(!is_current_track(Some(&other), &track));
        assert!(!is_current_track(None, &track));
    }

    #[test]
    fn shift_click_selects_range_from_anchor() {
        let mut selection = SongSelectionState::default();
        let scope = SelectionScope::Queue;
        selection.primary_click(&scope, 3, false, false);
        assert!(!selection.is_selected(&scope, 3));
        selection.primary_click(&scope, 1, true, false);
        assert!(selection.is_selected(&scope, 1));
        assert!(selection.is_selected(&scope, 2));
        assert!(selection.is_selected(&scope, 3));
        assert!(!selection.is_selected(&scope, 0));
        assert!(!selection.is_selected(&scope, 4));
    }

    #[test]
    fn right_click_keeps_selection_or_selects_single_row() {
        let mut selection = SongSelectionState::default();
        let scope = SelectionScope::History;
        selection.primary_click(&scope, 2, true, false);
        selection.primary_click(&scope, 4, true, false);
        assert_eq!(selection.right_click(&scope, 3), vec![2, 3, 4]);
        assert_eq!(selection.right_click(&scope, 0), vec![0]);
        assert!(!selection.is_selected(&scope, 3));
        assert!(selection.is_selected(&scope, 0));
    }

    #[test]
    fn selection_does_not_span_scopes() {
        let mut selection = SongSelectionState::default();
        let queue = SelectionScope::Queue;
        let search = SelectionScope::SearchSongs;
        selection.primary_click(&queue, 1, true, false);
        selection.primary_click(&search, 3, true, false);
        assert!(!selection.is_selected(&queue, 1));
        assert!(selection.is_selected(&search, 3));
    }

    #[test]
    fn ctrl_click_toggles_selection_and_keeps_other_rows() {
        let mut selection = SongSelectionState::default();
        let scope = SelectionScope::Queue;
        selection.primary_click(&scope, 2, false, true);
        selection.primary_click(&scope, 5, false, true);
        assert!(selection.is_selected(&scope, 2));
        assert!(selection.is_selected(&scope, 5));
        selection.primary_click(&scope, 2, false, true);
        assert!(!selection.is_selected(&scope, 2));
        assert!(selection.is_selected(&scope, 5));
        let search = SelectionScope::SearchSongs;
        selection.primary_click(&search, 1, false, true);
        assert!(!selection.is_selected(&scope, 5));
        assert!(selection.is_selected(&search, 1));
    }

    #[test]
    fn shift_click_without_anchor_selects_single_row() {
        let mut selection = SongSelectionState::default();
        let scope = SelectionScope::SearchSongs;
        selection.primary_click(&scope, 3, true, false);
        assert!(selection.is_selected(&scope, 3));
        assert!(!selection.is_selected(&scope, 2));
        assert!(!selection.is_selected(&scope, 4));
    }

    #[test]
    fn select_positions_replaces_selection_in_scope() {
        let mut selection = SongSelectionState::default();
        let queue = SelectionScope::Queue;
        let search = SelectionScope::SearchSongs;
        selection.primary_click(&queue, 1, false, false);
        selection.select_positions(&search, 2, [0, 2, 3]);
        assert!(!selection.is_selected(&queue, 1));
        assert!(selection.is_selected(&search, 0));
        assert!(!selection.is_selected(&search, 1));
        assert!(selection.is_selected(&search, 2));
        assert!(selection.is_selected(&search, 3));
        assert_eq!(selection.anchor, Some(2));
    }
}
