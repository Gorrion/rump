use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui::{self, AtomExt as _, Color32};
use rump_core::util::format_duration;
use rump_core::{
    HistoryEntry, HotkeysSettings, MessageLevel, PlaybackStatus, PlayerSnapshot, PlaylistSummary,
    QueueSnapshot, RepeatMode, SearchResponse, SearchResultKind, Track, TrackSource, VizFrame,
    YANDEX_OAUTH_AUTHORIZE_URL, normalize_token_input,
};
use serde_json::{Value, json};

use crate::hotkeys::{self, HotkeyAction, IN_APP_HOTKEYS};
use crate::icons::{Icon, IconButton};
use crate::prefs::{SelectedPlaylist, UiState};
use crate::state::{
    Notice, Reply, SharedModel, SpawnedDaemon, UiCommand, Versions, lock_model, open_in_browser,
};
use crate::theme::*;
use crate::tray::WindowAction;

const PANEL_MARGIN: f32 = 6.0;
const MIN_PLAYLIST_HEIGHT: f32 = 132.0;
const VIZ_HEIGHT: f32 = 120.0;
const VIZ_FRAME_ESTIMATE: f32 = 154.0;
const MIN_VIZ_HEIGHT: f32 = 48.0;
const MAX_VIZ_HEIGHT: f32 = 320.0;
const PLAYLIST_GAP: f32 = 6.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Queue,
    Search,
    History,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Service {
    Yandex,
    Local,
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
    last_viz_frame_height: f32,
    search_query: String,
    searching: bool,
    search_results: Option<SearchResponse>,
    search_error: Option<String>,
    search_rx: Option<Receiver<Reply>>,

    playlists: Vec<PlaylistSummary>,
    playlists_rx: Option<Receiver<Reply>>,
    playlists_loaded: bool,
    selected_playlist: Option<SelectedPlaylist>,
    playlist_filter: String,
    ui_state: UiState,
    ui_state_path: PathBuf,
    restore_pending: bool,
    yandex_configured_seen: bool,

    login_rx: Option<Receiver<Reply>>,
    login_prompt: bool,
    login_input: String,

    seek_preview: Option<f32>,
    volume_preview: Option<u8>,
    show_controls: bool,
    show_playlist: bool,
    show_viz: bool,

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
    ) -> Self {
        apply_visuals(&cc.egui_ctx);
        let ui_state_path = UiState::path();
        let ui_state = UiState::load(&ui_state_path);
        let selected_playlist = ui_state.last_playlist.clone();
        let restore_pending = selected_playlist.is_some();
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
            last_viz_frame_height: VIZ_FRAME_ESTIMATE,
            search_query: String::new(),
            searching: false,
            search_results: None,
            search_error: None,
            search_rx: None,
            playlists: Vec::new(),
            playlists_rx: None,
            playlists_loaded: false,
            selected_playlist,
            playlist_filter: String::new(),
            ui_state,
            ui_state_path,
            restore_pending,
            yandex_configured_seen: false,
            login_rx: None,
            login_prompt: false,
            login_input: String::new(),
            seek_preview: None,
            volume_preview: None,
            show_controls: true,
            show_playlist: true,
            show_viz: true,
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
            if self.volume_preview == Some(self.snapshot.volume) {
                self.volume_preview = None;
            }
        }
        if versions.queue != self.synced.queue {
            self.queue = model.queue.clone();
            self.synced.queue = versions.queue;
        }
        if versions.history != self.synced.history {
            self.history = model.history.clone();
            self.synced.history = versions.history;
        }
        if versions.viz != self.synced.viz {
            self.viz = model.viz.clone();
            self.synced.viz = versions.viz;
        }
        while let Some(notice) = model.notices.pop_front() {
            self.notices.push_back(notice);
        }
        drop(model);

        let now = Instant::now();
        while self
            .notices
            .front()
            .is_some_and(|notice| now.duration_since(notice.at) > Duration::from_secs(8))
        {
            self.notices.pop_front();
        }

        if self.snapshot.yandex_configured && self.login_prompt {
            self.login_prompt = false;
            self.login_input.clear();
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

        self.poll_login_reply();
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

    fn yandex_playlist_title(&self) -> String {
        match self.snapshot.source.as_deref() {
            Some("mywave") => "My Wave".to_string(),
            Some("liked") => "Liked".to_string(),
            Some("playlist") => self
                .selected_playlist
                .as_ref()
                .map(|playlist| playlist.title().to_string())
                .unwrap_or_else(|| "Playlist".to_string()),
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
        }
    }

    fn logout_yandex(&mut self) {
        self.reset_playlists();
        self.playlists_loaded = true;
        self.selected_playlist = None;
        self.restore_pending = false;
        self.ui_state.set_last_playlist(&self.ui_state_path, None);
        send_cmd(&self.command_tx, "auth_clear", json!({}));
    }

    fn poll_login_reply(&mut self) {
        let polled = self.login_rx.as_ref().and_then(|rx| match rx.try_recv() {
            Ok(reply) => Some(reply),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("login worker stopped".to_string())),
        });
        let Some(polled) = polled else {
            return;
        };
        self.login_rx = None;
        match polled {
            Ok(_) => {
                self.login_prompt = false;
                self.login_input.clear();
                self.add_notice(MessageLevel::Info, "Yandex Music connected");
                self.reset_playlists();
                self.fetch_playlists();
            }
            Err(err) => {
                self.add_notice(
                    MessageLevel::Error,
                    format!("Failed to save Yandex token: {err}"),
                );
            }
        }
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

    fn open_login_page(&mut self) {
        match open_in_browser(YANDEX_OAUTH_AUTHORIZE_URL) {
            Ok(()) => self.add_notice(
                MessageLevel::Info,
                "Log in in the browser, then paste the link or token here",
            ),
            Err(err) => self.add_notice(
                MessageLevel::Error,
                format!("{err}; open {YANDEX_OAUTH_AUTHORIZE_URL}"),
            ),
        }
    }

    fn save_login_token(&mut self) {
        if self.login_rx.is_some() {
            return;
        }
        let token = normalize_token_input(&self.login_input);
        if token.is_empty() {
            self.add_notice(
                MessageLevel::Error,
                "Paste the Yandex redirect link or token first",
            );
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.login_rx = Some(rx);
        let _ = self.command_tx.send(UiCommand {
            action: "auth_set".to_string(),
            params: json!({ "token": token }),
            reply: Some(tx),
        });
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
        let _ = self.command_tx.send(UiCommand {
            action: "search".to_string(),
            params: json!({ "query": query }),
            reply: Some(tx),
        });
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
                    ui.menu_button(egui::RichText::new("Keys").size(10.0), |ui| {
                        self.hotkeys_help_ui(ui)
                    });
                    let toggle = |ui: &mut egui::Ui, on: &mut bool, label: &str, tip: &str| {
                        let button = egui::Button::new(egui::RichText::new(label).size(10.0))
                            .selected(*on)
                            .small();
                        if ui.add(button).on_hover_text(tip).clicked() {
                            *on = !*on;
                        }
                    };
                    toggle(ui, &mut self.show_viz, "Viz", "Show/hide visualizer");
                    toggle(
                        ui,
                        &mut self.show_playlist,
                        "Playlist",
                        "Show/hide playlist",
                    );
                    toggle(
                        ui,
                        &mut self.show_controls,
                        "Controls",
                        "Show/hide playback controls",
                    );
                });
            });
        });
    }

    fn hotkeys_help_ui(&mut self, ui: &mut egui::Ui) {
        ui.set_min_width(250.0);
        ui.label(egui::RichText::new("In-app (window focused)").strong());
        for (keys, description) in IN_APP_HOTKEYS {
            ui.horizontal(|ui| {
                ui.monospace(*keys);
                ui.label(*description);
            });
        }
        ui.separator();
        ui.label(egui::RichText::new("Global (X11)").strong());
        if self.hotkeys.enabled {
            let bindings = hotkeys::describe_bindings(&self.hotkeys);
            if bindings.is_empty() {
                ui.label(egui::RichText::new("No bindings configured").weak());
            }
            for (description, combo) in bindings {
                ui.horizontal(|ui| {
                    ui.monospace(combo);
                    ui.label(description);
                });
            }
            ui.label(
                egui::RichText::new("Configured in settings.json → hotkeys")
                    .weak()
                    .small(),
            );
        } else {
            ui.label(egui::RichText::new("Disabled in settings.json").weak());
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
            let (_, hide, _) =
                widget_frame(ui, "RUMP PLAYER", Some(led), |ui| self.controls_ui(ui));
            if hide {
                self.show_controls = false;
            }
        }
        if self.show_playlist {
            let (_, hide, _) = widget_frame(ui, "PLAYLIST", None, |ui| self.playlist_ui(ui));
            if hide {
                self.show_playlist = false;
            }
        }
        if self.show_viz {
            let (_, hide, rect) = widget_frame(ui, "VISUALIZER", None, |ui| self.viz_ui(ui));
            self.last_viz_frame_height = rect.height();
            if hide {
                self.show_viz = false;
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
        let max_chars = ((right_w / 6.1).floor() as usize).max(4);
        match &self.snapshot.track {
            Some(track) => {
                painter.text(
                    egui::pos2(right_x, rect.top() + 6.0),
                    egui::Align2::LEFT_TOP,
                    truncate(&track.artist_line(), max_chars),
                    egui::FontId::monospace(10.0),
                    LCD_DIM,
                );
                painter.text(
                    egui::pos2(right_x, rect.top() + 23.0),
                    egui::Align2::LEFT_TOP,
                    truncate(&track.title, max_chars),
                    egui::FontId::monospace(11.5),
                    LCD_GREEN,
                );
            }
            None => {
                painter.text(
                    egui::pos2(right_x, rect.top() + 6.0),
                    egui::Align2::LEFT_TOP,
                    "NO TRACK",
                    egui::FontId::monospace(11.5),
                    LCD_DIM,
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
        let reserved = if show_grip {
            PLAYLIST_GAP + self.last_viz_frame_height
        } else {
            0.0
        };
        let height = (ui.available_height() - reserved).max(MIN_PLAYLIST_HEIGHT);
        ui.allocate_ui_with_layout(
            egui::vec2(width, height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_min_size(egui::vec2(width, height));
                ui.set_max_height(height);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for (service, label) in [(Service::Yandex, "Yandex"), (Service::Local, "Local")]
                    {
                        if ui
                            .add(
                                egui::Button::new(egui::RichText::new(label).size(10.5))
                                    .selected(self.service == service)
                                    .small(),
                            )
                            .clicked()
                        {
                            self.service = service;
                        }
                    }
                });
                ui.separator();
                if self.service == Service::Yandex {
                    self.yandex_service_ui(ui);
                    ui.separator();
                }
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let service = self.service;
                    let queue_len = self
                        .queue
                        .tracks
                        .iter()
                        .filter(|track| track_matches_service(track, service))
                        .count();
                    let history_len = self
                        .history
                        .iter()
                        .filter(|entry| track_matches_service(&entry.track, service))
                        .count();
                    let tabs = [
                        (Tab::Queue, format!("Queue ({queue_len})")),
                        (Tab::Search, "Search".to_string()),
                        (Tab::History, format!("History ({history_len})")),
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
                        }
                    }
                });
                ui.separator();
                let spacing = ui.spacing().item_spacing.y;
                let content_height = (ui.available_height() - grip_height - spacing).max(16.0);
                let content_width = ui.available_width();
                ui.allocate_ui_with_layout(
                    egui::vec2(content_width, content_height),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_min_height(content_height);
                        ui.set_max_height(content_height);
                        match self.tab {
                            Tab::Queue => self.queue_tab(ui),
                            Tab::Search => self.search_tab(ui),
                            Tab::History => self.history_tab(ui),
                        }
                    },
                );
                if show_grip {
                    self.playlist_resize_grip_ui(ui, grip_height);
                }
            },
        );
    }

    fn yandex_service_ui(&mut self, ui: &mut egui::Ui) {
        let configured = self.snapshot.yandex_configured;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if configured {
                if ui
                    .add(egui::Button::new(egui::RichText::new("Log out").size(10.0)).small())
                    .clicked()
                {
                    self.logout_yandex();
                }
                ui.label(
                    egui::RichText::new("YM connected")
                        .size(10.0)
                        .color(OK_COLOR),
                );
            } else {
                let login_clicked = ui
                    .add(egui::Button::new(egui::RichText::new("Login").size(10.0)).small())
                    .on_hover_text("Opens Yandex login, then paste the redirect link or token")
                    .clicked();
                if login_clicked {
                    self.login_prompt = true;
                    self.open_login_page();
                } else {
                    ui.label(
                        egui::RichText::new("YM not connected")
                            .size(10.0)
                            .color(DISABLED_COLOR),
                    );
                }
            }
        });
        if !configured && self.login_prompt {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.spacing_mut().button_padding = egui::vec2(4.0, 2.0);
                let width = (ui.available_width() - 80.0).max(80.0);
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut self.login_input)
                        .hint_text("Paste redirect link or token")
                        .desired_width(width)
                        .font(egui::TextStyle::Small),
                );
                let mut submit = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui
                    .add_enabled(
                        self.login_rx.is_none(),
                        egui::Button::new(egui::RichText::new("Save").size(10.0)).small(),
                    )
                    .clicked()
                {
                    submit = true;
                }
                if ui
                    .add(egui::Button::new(egui::RichText::new("Open").size(10.0)).small())
                    .on_hover_text("Open the Yandex login page in your browser")
                    .clicked()
                {
                    self.open_login_page();
                }
                if submit {
                    self.save_login_token();
                }
            });
        }
        self.yandex_playlist_picker_ui(ui, configured);
    }

    fn yandex_playlist_picker_ui(&mut self, ui: &mut egui::Ui, configured: bool) {
        let title = self.yandex_playlist_title();
        let playlists = self.playlists.clone();
        let selected = self.selected_playlist.clone();
        let source = self.snapshot.source.clone();
        let loading = self.playlists_rx.is_some();
        let mut filter = self.playlist_filter.clone();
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

                        let matching: Vec<&PlaylistSummary> = playlists
                            .iter()
                            .filter(|playlist| playlist_matches(&playlist.title, &query))
                            .collect();
                        if !matching.is_empty() {
                            if primary_shown {
                                ui.separator();
                            }
                            for playlist in matching {
                                let selected_user =
                                    selected.as_ref().is_some_and(|pick| match pick {
                                        SelectedPlaylist::User { uid, kind, .. } => {
                                            uid == &playlist.uid && kind == &playlist.kind
                                        }
                                        _ => false,
                                    }) || (source.as_deref() == Some("playlist")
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
                            if primary_shown {
                                ui.separator();
                            }
                            ui.label(
                                egui::RichText::new("Loading playlists...")
                                    .weak()
                                    .size(10.0),
                            );
                        } else if playlists.is_empty() && query.is_empty() {
                            if primary_shown {
                                ui.separator();
                            }
                            ui.label(egui::RichText::new("No user playlists").weak().size(10.0));
                        } else if !primary_shown {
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
        let entries: Vec<(usize, &Track)> = self
            .queue
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, track)| track_matches_service(track, service))
            .collect();
        if entries.is_empty() {
            ui.label(
                egui::RichText::new("Queue is empty for this service.")
                    .weak()
                    .size(10.5),
            );
            return;
        }
        let tx = self.command_tx.clone();
        let current = self.snapshot.queue_index.or(self.queue.current_index);
        let len = entries.len();
        egui::ScrollArea::vertical()
            .max_height(ui.available_height())
            .auto_shrink([false, false])
            .show_rows(ui, 21.0, len, |ui, range| {
                for pos in range {
                    let Some(&(index, track)) = entries.get(pos) else {
                        continue;
                    };
                    let is_current = Some(index) == current;
                    let text = format!(
                        "{}. {} - {}",
                        index + 1,
                        truncate(&track.artist_line(), 20),
                        truncate(&track.title, 28)
                    );
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        let width = (ui.available_width() - 20.0).max(120.0);
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(text)
                                        .size(10.5)
                                        .atom_grow(true)
                                        .atom_align(egui::Align2::LEFT_CENTER),
                                )
                                .min_size(egui::vec2(width, 18.0))
                                .selected(is_current)
                                .small(),
                            )
                            .clicked()
                        {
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
                    });
                }
            });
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
        let Some(response) = self.search_results.clone() else {
            return;
        };
        let tx = self.command_tx.clone();
        egui::ScrollArea::vertical()
            .max_height(ui.available_height())
            .auto_shrink([false, false])
            .show(ui, |ui| match service {
                Service::Yandex => {
                    if response.catalog.is_empty() {
                        ui.label(egui::RichText::new("No matches.").weak().size(10.5));
                    } else {
                        ui.label(
                            egui::RichText::new("Catalog")
                                .strong()
                                .size(10.0)
                                .color(MUTED_COLOR),
                        );
                        for item in &response.catalog {
                            let kind = match item.kind {
                                SearchResultKind::Artist => "Artist",
                                SearchResultKind::Album => "Album",
                            };
                            let label = format!("[{kind}] {}", truncate(&item.name, 40));
                            if ui
                                .add(
                                    egui::Button::new(egui::RichText::new(label).size(10.5))
                                        .selected(false)
                                        .small(),
                                )
                                .clicked()
                            {
                                let action = match item.kind {
                                    SearchResultKind::Artist => "artist",
                                    SearchResultKind::Album => "album",
                                };
                                send_cmd(&tx, action, json!({ "id": item.id }));
                            }
                        }
                    }
                }
                Service::Local => {
                    if response.local.is_empty() {
                        ui.label(egui::RichText::new("No matches.").weak().size(10.5));
                    } else {
                        for track in &response.local {
                            let label = format!(
                                "{} - {}",
                                truncate(&track.artist_line(), 20),
                                truncate(&track.title, 32)
                            );
                            if ui
                                .add(
                                    egui::Button::new(egui::RichText::new(label).size(10.5))
                                        .selected(false)
                                        .small(),
                                )
                                .clicked()
                            {
                                send_cmd(
                                    &tx,
                                    "play_tracks",
                                    json!({ "tracks": [track], "start": 0, "source": "local" }),
                                );
                            }
                        }
                    }
                }
            });
    }

    fn history_tab(&mut self, ui: &mut egui::Ui) {
        let service = self.service;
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
        egui::ScrollArea::vertical()
            .max_height(ui.available_height())
            .auto_shrink([false, false])
            .show_rows(ui, 20.0, len, |ui, range| {
                for pos in range {
                    let Some(entry) = entries.get(pos).copied() else {
                        continue;
                    };
                    let label = format!(
                        "{} - {}",
                        truncate(&entry.track.artist_line(), 20),
                        truncate(&entry.track.title, 30)
                    );
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new(label).size(10.5))
                                .selected(false)
                                .small(),
                        )
                        .clicked()
                    {
                        send_cmd(
                            &tx,
                            "play_tracks",
                            json!({ "tracks": [entry.track], "start": 0, "source": "history" }),
                        );
                    }
                }
            });
    }

    fn viz_ui(&mut self, ui: &mut egui::Ui) {
        let size = egui::vec2(ui.available_width(), self.viz_height);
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
    }
}

fn track_matches_service(track: &Track, service: Service) -> bool {
    match service {
        Service::Local => matches!(track.source, TrackSource::Local { .. }),
        Service::Yandex => matches!(track.source, TrackSource::Yandex { .. }),
    }
}

fn widget_frame<R>(
    ui: &mut egui::Ui,
    title: &str,
    led: Option<Color32>,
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
        ctx.request_repaint_after(Duration::from_millis(60));
    }
}

impl Drop for RumpApp {
    fn drop(&mut self) {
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
}
