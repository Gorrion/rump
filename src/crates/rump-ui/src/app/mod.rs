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
    SearchResultKind, Track, TrackSource, VizFrame, WaveSummary,
};
use serde_json::{Value, json};

use crate::app::dialogs::{artist_context_menu_ui, song_context_menu_ui};
use crate::app::lyrics::{LyricsAnimation, ParsedLyrics};
use crate::app::widgets::{apply_visuals, clamp_tooltip_width};
use crate::equalizer::equalizer_ui;
use crate::hotkeys::{self, HotkeyAction, IN_APP_HOTKEYS};
use crate::i18n::{search_terms, tr, tr_fmt, tr_named};
use crate::icons::{Icon, IconButton, paint_icon};
use crate::prefs::{Language, RecentWave, SelectedPlaylist, UiState, clamp_window_size};
use crate::state::{Notice, Reply, SharedModel, SpawnedDaemon, UiCommand, Versions, lock_model};
use crate::theme::*;
use crate::tray::WindowAction;
use crate::visualizer::{VisualizerRuntime, VisualizerSettings, VizEngine};

mod dialogs;
mod lyrics;
mod playlist;
mod search;
mod settings;
#[cfg(test)]
mod tests;
mod text;
mod toolbar;
mod viz_window;
mod widgets;
mod yandex;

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
    Playing,
    Visualizer,
    Hotkeys,
    Yandex,
    Mcp,
}

impl SettingsTab {
    const ALL: [Self; 6] = [
        Self::Interface,
        Self::Playing,
        Self::Visualizer,
        Self::Hotkeys,
        Self::Yandex,
        Self::Mcp,
    ];

    fn label(self, language: Language) -> &'static str {
        match self {
            Self::Interface => tr(language, "Interface"),
            Self::Playing => tr(language, "Playback"),
            Self::Visualizer => tr(language, "Visualizer"),
            Self::Hotkeys => tr(language, "Hotkeys"),
            Self::Yandex => tr(language, "Yandex"),
            Self::Mcp => tr(language, "MCP"),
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

#[derive(Debug, Clone, PartialEq, Eq)]
enum AddToPlaylistPending {
    Add { uid: String, kind: String },
    Create,
}

struct AddToPlaylistDialog {
    tracks: Vec<Track>,
    filter: String,
    new_title: String,
    pending: Option<(AddToPlaylistPending, Receiver<Reply>)>,
    error: Option<String>,
}

struct PendingPlaylistDelete {
    uid: String,
    kind: String,
    title: String,
    rx: Receiver<Reply>,
}

struct PendingPlaylistPick {
    playlist: SelectedPlaylist,
    deadline: Instant,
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
    GoToArtist,
    GoToAlbum,
    RemoveFromDisliked,
}

#[derive(Debug, Clone)]
struct SongContextMenuState {
    tracks: Vec<Track>,
    pos: egui::Pos2,
    item_rects: Vec<egui::Rect>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArtistContextMenuAction {
    Wave,
    Like,
    Dislike,
}

#[derive(Debug, Clone)]
struct ArtistContextMenuState {
    artist_id: String,
    artist_name: String,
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
    viz_anim: VisualizerRuntime,
    viz_settings: VisualizerSettings,
    viz_window_anim: VisualizerRuntime,
    connected: bool,
    connection_error: Option<String>,
    notices: VecDeque<Notice>,

    tab: Tab,
    service: Service,
    viz_height: f32,
    layout_viz_height: f32,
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
    playlists_refresh_pending: bool,
    waves: Vec<WaveSummary>,
    waves_rx: Option<Receiver<Reply>>,
    waves_loaded: bool,
    waves_refresh_pending: bool,
    waves_error: Option<String>,
    waves_expanded: bool,
    playlist_picker_open: bool,
    wave_scroll_pending: bool,
    selected_playlist: Option<SelectedPlaylist>,
    pending_playlist_pick: Option<PendingPlaylistPick>,
    playlist_filter: String,
    add_to_playlist: Option<AddToPlaylistDialog>,
    playlist_deletes: Vec<PendingPlaylistDelete>,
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
    show_viz_window: bool,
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
    window_fit_active: bool,
    window_height_before_fit: Option<f32>,
    last_fit_content_height: f32,
    last_inner_size_request: Option<[f32; 2]>,

    window_rx: Receiver<WindowAction>,
    window_visible: bool,
    hotkeys: HotkeysSettings,
}

impl RumpApp {
    pub(super) fn language(&self) -> Language {
        self.ui_state.language
    }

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
        let show_viz_window = ui_state.show_viz_window;
        let show_lyrics_window = ui_state.show_lyrics_window;
        let viz_height = ui_state
            .viz_height
            .filter(|value| value.is_finite())
            .unwrap_or(VIZ_HEIGHT)
            .clamp(MIN_VIZ_HEIGHT, MAX_VIZ_HEIGHT);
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
            viz_anim: VisualizerRuntime::default(),
            viz_settings: VisualizerSettings::default(),
            viz_window_anim: VisualizerRuntime::default(),
            connected: false,
            connection_error: None,
            notices: VecDeque::new(),
            tab: Tab::Queue,
            service: Service::Yandex,
            viz_height,
            layout_viz_height: viz_height,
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
            playlists_refresh_pending: false,
            waves: Vec::new(),
            waves_rx: None,
            waves_loaded: false,
            waves_refresh_pending: false,
            waves_error: None,
            waves_expanded: false,
            playlist_picker_open: false,
            wave_scroll_pending: false,
            selected_playlist,
            pending_playlist_pick: None,
            playlist_filter: String::new(),
            add_to_playlist: None,
            playlist_deletes: Vec::new(),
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
            show_lyrics_window,
            show_viz_window,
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
            window_fit_active: false,
            window_height_before_fit: None,
            last_fit_content_height: 0.0,
            last_inner_size_request: None,
            window_rx,
            window_visible: true,
            hotkeys,
        }
    }

    fn sync_model(&mut self, ctx: &egui::Context) {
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
            Err(TryRecvError::Disconnected) => {
                Some(Err(tr(self.language(), "search worker stopped").to_string()))
            }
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
                        self.search_error = Some(tr_fmt(
                            self.language(),
                            "invalid search response: {}",
                            &[&err.to_string()],
                        ));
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
        self.poll_waves_reply();
        self.poll_add_to_playlist();
        self.poll_search_loads();
        self.poll_playlist_deletes();
        self.poll_pending_playlist_pick(ctx);

        let yandex = self.snapshot.yandex_configured;
        if self.yandex_configured_seen && !yandex {
            self.reset_playlists();
        }
        self.yandex_configured_seen = yandex;
        if yandex && !self.playlists_loaded && self.playlists_rx.is_none() {
            self.fetch_playlists();
        }
        if yandex && !self.waves_loaded && self.waves_rx.is_none() {
            self.fetch_waves();
        }
        if self.connected && yandex && self.restore_pending {
            if self.snapshot.track.is_some() {
                self.restore_pending = false;
            } else {
                self.restore_last_playlist();
            }
        }

        self.poll_lyrics();
        self.ensure_lyrics();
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

    fn observed_window_size(ctx: &egui::Context) -> Option<[f32; 2]> {
        ctx.input(|input| input.viewport().inner_rect)
            .map(|rect| [rect.width(), rect.height()])
            .filter(|size| size[0] >= 1.0 && size[1] >= 1.0)
            .or_else(|| {
                // Wayland does not expose window position, so `inner_rect` is
                // None there; the content rect always reflects the inner size.
                let rect = ctx.content_rect();
                (rect.width() >= 1.0 && rect.height() >= 1.0)
                    .then_some([rect.width(), rect.height()])
            })
    }

    fn track_window_size(&mut self, ctx: &egui::Context) {
        let observed = Self::observed_window_size(ctx);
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

    fn request_inner_size(&mut self, ctx: &egui::Context, width: f32, height: f32) {
        let size = [width.round(), height.round()];
        if self.last_inner_size_request == Some(size) {
            return;
        }
        self.last_inner_size_request = Some(size);
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
            size[0], size[1],
        )));
    }

    /// Without the playlist widget nothing stretches, so shrink the window to
    /// the visible widgets instead of leaving empty background below them.
    fn fit_window_to_content(&mut self, ctx: &egui::Context, content_height: f32) {
        let viewport = ctx.input(|input| input.viewport().clone());
        if viewport.minimized == Some(true)
            || viewport.maximized == Some(true)
            || viewport.fullscreen == Some(true)
        {
            return;
        }
        let Some([width, height]) = Self::observed_window_size(ctx) else {
            return;
        };
        if let Some(requested) = self.last_inner_size_request
            && (width - requested[0]).abs() <= 1.5
            && (height - requested[1]).abs() <= 1.5
        {
            self.last_inner_size_request = None;
        }
        if !self.show_playlist {
            if !self.window_fit_active {
                self.window_fit_active = true;
                self.window_height_before_fit = Some(height);
            }
            self.last_fit_content_height = content_height;
            let target = clamp_window_size(width, content_height)[1].round();
            if (height - target).abs() > 1.0 {
                self.request_inner_size(ctx, width, target);
            }
        } else if self.window_fit_active {
            self.window_fit_active = false;
            let min_height = self.last_fit_content_height + 6.0 + MIN_PLAYLIST_HEIGHT;
            let restored = self.window_height_before_fit.take().unwrap_or(0.0);
            let target = clamp_window_size(width, restored.max(min_height))[1].round();
            if (height - target).abs() > 1.0 {
                self.request_inner_size(ctx, width, target);
            }
        } else if content_height > height + 1.5 {
            // Showing widgets after a collapsed layout can overflow the window;
            // grow so the playlist and other widgets are not clipped.
            let target = clamp_window_size(width, content_height)[1].round();
            if (height - target).abs() > 1.0 {
                self.request_inner_size(ctx, width, target);
            }
        }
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

    fn persist_viz_height(&mut self) {
        self.ui_state
            .set_viz_height(&self.ui_state_path, self.viz_height);
    }

    fn persist_windows(&mut self) {
        self.ui_state.set_windows(
            &self.ui_state_path,
            self.show_viz_window,
            self.show_lyrics_window,
        );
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
}

impl eframe::App for RumpApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.sync_model(&ctx);
        // Render the settings window before resolving visualizer settings so
        // edits apply in the same frame instead of lagging behind by one frame.
        self.settings_window(&ctx);
        let track_id = self.snapshot.track.as_ref().map(|track| track.id.clone());
        let previous_viz_settings = self.viz_settings.clone();
        self.viz_settings = self
            .viz_anim
            .effective(&self.ui_state.visualizer, track_id.as_deref());
        if self.viz_settings != previous_viz_settings {
            ctx.request_repaint();
        }
        clamp_tooltip_width(&ctx);
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.selection.clear();
        }
        for action in hotkeys::poll_in_app(&ctx) {
            self.apply_hotkey(action);
        }
        self.apply_window_actions(&ctx);
        let panel_frame = egui::Frame::new().inner_margin(PANEL_MARGIN);
        let mut content_height = 0.0;
        egui::CentralPanel::default()
            .frame(panel_frame)
            .show(ui, |ui| {
                let content = ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                    ui.take_available_width();
                    self.toolbar_ui(ui);
                    self.widgets_ui(ui);
                });
                content_height = content.response.rect.height();
            });
        self.fit_window_to_content(&ctx, content_height);
        self.add_to_playlist_window(&ctx);
        self.lyrics_window(&ctx);
        self.viz_window(&ctx);
        if let Some((action, tracks)) =
            song_context_menu_ui(&ctx, &self.snapshot.disliked_track_ids, self.language())
        {
            match action {
                SongContextMenuAction::AddToPlaylist => self.open_add_to_playlist(&tracks),
                SongContextMenuAction::Wave => {
                    if let Some(track) = tracks.first() {
                        self.start_wave_by_track(track);
                    }
                }
                SongContextMenuAction::GoToArtist => {
                    if let Some(track) = tracks.first() {
                        self.go_to_artist(track);
                    }
                }
                SongContextMenuAction::GoToAlbum => {
                    if let Some(track) = tracks.first() {
                        self.go_to_album(track);
                    }
                }
                SongContextMenuAction::RemoveFromDisliked => {
                    send_cmd(&self.command_tx, "undislike", json!({ "tracks": tracks }));
                }
            }
        }
        if let Some((action, artist_id, artist_name)) =
            artist_context_menu_ui(&ctx, self.language())
        {
            match action {
                ArtistContextMenuAction::Wave => {
                    self.start_wave_by_artist(&artist_id, &artist_name);
                }
                ArtistContextMenuAction::Like => {
                    send_cmd(&self.command_tx, "like_artist", json!({ "id": artist_id }));
                }
                ArtistContextMenuAction::Dislike => {
                    send_cmd(
                        &self.command_tx,
                        "dislike_artist",
                        json!({ "id": artist_id }),
                    );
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
            || self.waves_rx.is_some()
            || !self.search_loads.is_empty()
            || !self.playlist_deletes.is_empty()
            || self
                .add_to_playlist
                .as_ref()
                .is_some_and(|dialog| dialog.pending.is_some());
        let engine = self.viz_anim.resolved_engine(&self.ui_state.visualizer);
        let widget_interval = self.ui_state.visualizer.widget_frame_interval();
        let window_interval = self.ui_state.visualizer.window_frame_interval();
        let mut viz_interval: Option<Duration> = None;
        let mut schedule = |interval: Duration| {
            viz_interval = Some(viz_interval.map_or(interval, |current| current.min(interval)));
        };
        match engine {
            VizEngine::Winamp => {
                if self.show_viz && (active || self.viz_anim.is_animating()) {
                    schedule(widget_interval);
                }
                if self.show_viz_window && (active || self.viz_window_anim.is_animating()) {
                    schedule(window_interval);
                }
            }
            VizEngine::Milkdrop => {
                if self.show_viz {
                    schedule(if active {
                        widget_interval
                    } else {
                        widget_interval.max(Duration::from_millis(50))
                    });
                }
                if self.show_viz_window {
                    schedule(if active {
                        window_interval
                    } else {
                        window_interval.max(Duration::from_millis(50))
                    });
                }
            }
            _ => {}
        }
        if let Some(interval) = viz_interval {
            ctx.request_repaint_after(interval);
        } else if active || busy {
            ctx.request_repaint_after(Duration::from_millis(60));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.flush_window_size();
        self.persist_visibility();
        self.persist_viz_height();
        self.persist_windows();
    }
}

impl Drop for RumpApp {
    fn drop(&mut self) {
        self.flush_window_size();
        self.persist_visibility();
        self.persist_viz_height();
        self.persist_windows();
        // Closing the UI must silence an independently running daemon as well,
        // but pause (not stop) so the current track stays selected on reopen.
        let _ = rump_core::call_discard(&self.socket, "pause", &Value::Null);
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
