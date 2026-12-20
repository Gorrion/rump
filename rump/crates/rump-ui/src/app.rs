use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Child;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui;
use egui::Color32;
use rump_core::util::format_duration;
use rump_core::{
    HistoryEntry, MessageLevel, PlaybackStatus, PlayerSnapshot, QueueSnapshot, SearchResponse,
    SearchResultKind, TrackSource, VizFrame, YANDEX_OAUTH_AUTHORIZE_URL, normalize_token_input,
};
use serde_json::{Value, json};

use crate::state::{Notice, Reply, SharedModel, UiCommand, Versions, lock_model, open_in_browser};

const ERROR_COLOR: Color32 = Color32::from_rgb(240, 120, 120);
const OK_COLOR: Color32 = Color32::from_rgb(110, 220, 130);
const CARD_FILL: Color32 = Color32::from_rgb(24, 27, 36);
const CARD_STROKE: Color32 = Color32::from_rgb(45, 50, 62);

const WINDOW_WIDTH: f32 = 380.0;
const MIN_WINDOW_WIDTH: f32 = 320.0;
const MIN_WINDOW_HEIGHT: f32 = 64.0;
const PANEL_MARGIN: f32 = 8.0;
const PLAYLIST_HEIGHT: f32 = 230.0;
const VIZ_HEIGHT: f32 = 140.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Queue,
    Search,
    History,
}

pub struct RumpApp {
    socket: PathBuf,
    shared: SharedModel,
    command_tx: Sender<UiCommand>,
    spawned_daemon: Option<Child>,

    synced: Versions,
    snapshot: PlayerSnapshot,
    queue: QueueSnapshot,
    history: Vec<HistoryEntry>,
    viz: VizFrame,
    connected: bool,
    connection_error: Option<String>,
    notices: VecDeque<Notice>,

    tab: Tab,
    search_query: String,
    searching: bool,
    search_results: Option<SearchResponse>,
    search_error: Option<String>,
    search_rx: Option<Receiver<Reply>>,

    login_rx: Option<Receiver<Reply>>,
    login_prompt: bool,
    login_input: String,

    seek_preview: Option<f32>,
    volume_preview: Option<u8>,
    show_controls: bool,
    show_playlist: bool,
    show_viz: bool,
    last_window_height: f32,
}

impl RumpApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        socket: PathBuf,
        shared: SharedModel,
        command_tx: Sender<UiCommand>,
        spawned_daemon: Option<Child>,
    ) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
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
            search_query: String::new(),
            searching: false,
            search_results: None,
            search_error: None,
            search_rx: None,
            login_rx: None,
            login_prompt: false,
            login_input: String::new(),
            seek_preview: None,
            volume_preview: None,
            show_controls: true,
            show_playlist: true,
            show_viz: true,
            last_window_height: 0.0,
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

        self.poll_login_reply();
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
        ui.horizontal(|ui| {
            ui.heading("Rump");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (text, color) = if self.connected {
                    ("connected", OK_COLOR)
                } else {
                    ("offline", ERROR_COLOR)
                };
                ui.label(egui::RichText::new(text).color(color).small());
            });
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new("Widgets:").weak().small());
            ui.toggle_value(&mut self.show_controls, "Controls");
            ui.toggle_value(&mut self.show_playlist, "Playlist");
            ui.toggle_value(&mut self.show_viz, "Visualizer");
        });
    }

    fn widgets_ui(&mut self, ui: &mut egui::Ui) {
        if self.show_controls {
            let (_, hide) = widget_frame(ui, "Playback controls", |ui| self.controls_ui(ui));
            if hide {
                self.show_controls = false;
            }
        }
        if self.show_playlist {
            let (_, hide) = widget_frame(ui, "Playlist", |ui| self.playlist_ui(ui));
            if hide {
                self.show_playlist = false;
            }
        }
        if self.show_viz {
            let (_, hide) = widget_frame(ui, "Visualizer", |ui| self.viz_ui(ui));
            if hide {
                self.show_viz = false;
            }
        }
    }

    fn sync_window_height(&mut self, ctx: &egui::Context, content_height: f32) {
        let height = content_height.max(MIN_WINDOW_HEIGHT);
        if (height - self.last_window_height).abs() < 0.5 {
            return;
        }
        let width = ctx.input(|input| {
            input
                .viewport()
                .inner_rect
                .map_or(WINDOW_WIDTH, |rect| rect.width())
        });
        let width = width.max(MIN_WINDOW_WIDTH);
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(width, height)));
        self.last_window_height = height;
    }

    fn controls_ui(&mut self, ui: &mut egui::Ui) {
        let tx = self.command_tx.clone();

        match &self.snapshot.track {
            Some(track) => {
                ui.label(
                    egui::RichText::new(truncate(&track.title, 40))
                        .strong()
                        .size(16.0),
                );
                ui.label(truncate(&track.artist_line(), 48));
                if let Some(album) = track.album.as_ref().filter(|a| !a.is_empty()) {
                    ui.label(egui::RichText::new(truncate(album, 48)).weak().small());
                }
            }
            None => {
                ui.label(egui::RichText::new("Nothing playing").weak());
            }
        }
        if let Some(err) = &self.snapshot.error {
            ui.colored_label(ERROR_COLOR, truncate(err, 90));
        }

        let duration_secs = self.snapshot.duration_ms as f32 / 1000.0;
        let max_secs = duration_secs.max(0.01);
        let mut position = self
            .seek_preview
            .unwrap_or(self.snapshot.position_ms as f32 / 1000.0)
            .clamp(0.0, max_secs);
        let slider = egui::Slider::new(&mut position, 0.0..=max_secs).show_value(false);
        let progress = ui.add_enabled(self.snapshot.duration_ms > 0, slider);
        if progress.dragged() {
            self.seek_preview = Some(position);
        }
        if progress.drag_stopped() {
            self.seek_preview = None;
            let ms = (position * 1000.0).round() as u64;
            send_cmd(&tx, "seek", json!({ "ms": ms }));
        }
        ui.horizontal(|ui| {
            ui.label(format_duration(self.snapshot.position_ms));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(format_duration(self.snapshot.duration_ms));
            });
        });

        ui.horizontal(|ui| {
            if ui.button("Prev").clicked() {
                send_cmd(&tx, "prev", json!({}));
            }
            let label = match self.snapshot.status {
                PlaybackStatus::Playing => "Pause",
                _ => "Play",
            };
            if ui.button(label).clicked() {
                send_cmd(&tx, "toggle", json!({}));
            }
            if ui.button("Next").clicked() {
                send_cmd(&tx, "next", json!({}));
            }
            if ui.button("Stop").clicked() {
                send_cmd(&tx, "stop", json!({}));
            }
        });

        let yandex = self.snapshot.yandex_configured;
        let yandex_track = matches!(
            self.snapshot.track.as_ref().map(|track| &track.source),
            Some(TrackSource::Yandex { .. })
        );
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(yandex, egui::Button::new("My Wave"))
                .clicked()
            {
                send_cmd(&tx, "mywave", json!({}));
            }
            if ui.add_enabled(yandex, egui::Button::new("Liked")).clicked() {
                send_cmd(&tx, "liked", json!({}));
            }
            if ui
                .add_enabled(yandex && yandex_track, egui::Button::new("Like"))
                .clicked()
            {
                send_cmd(&tx, "like", json!({}));
            }
            if ui
                .add_enabled(yandex && yandex_track, egui::Button::new("Dislike"))
                .clicked()
            {
                send_cmd(&tx, "dislike", json!({}));
            }
        });

        ui.horizontal(|ui| {
            if yandex {
                ui.label(
                    egui::RichText::new("Yandex Music connected")
                        .color(OK_COLOR)
                        .small(),
                );
                if ui.small_button("Log out").clicked() {
                    send_cmd(&tx, "auth_clear", json!({}));
                }
            } else if self.login_prompt {
                let width = (ui.available_width() - 104.0).max(120.0);
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut self.login_input)
                        .hint_text("Paste redirect link or token")
                        .desired_width(width),
                );
                let mut submit = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui
                    .add_enabled(self.login_rx.is_none(), egui::Button::new("Save"))
                    .clicked()
                {
                    submit = true;
                }
                if ui
                    .small_button("Open")
                    .on_hover_text("Open the Yandex login page in your browser")
                    .clicked()
                {
                    self.open_login_page();
                }
                if submit {
                    self.save_login_token();
                }
            } else if ui
                .button("Login to Yandex Music")
                .on_hover_text("Opens Yandex login, then paste the redirect link or token")
                .clicked()
            {
                self.login_prompt = true;
                self.open_login_page();
            }
        });

        let mut volume = self.volume_preview.unwrap_or(self.snapshot.volume);
        if ui
            .add(egui::Slider::new(&mut volume, 0..=100).text("Volume"))
            .changed()
        {
            self.volume_preview = Some(volume);
            send_cmd(&tx, "volume", json!({ "value": volume }));
        }

        let repeat_label = format!("Repeat: {}", self.snapshot.repeat.as_str());
        if ui.button(repeat_label).clicked() {
            send_cmd(&tx, "repeat", json!({ "mode": "toggle" }));
        }

        if !self.connected {
            if let Some(err) = &self.connection_error {
                ui.colored_label(ERROR_COLOR, truncate(err, 100));
            } else {
                ui.colored_label(
                    ERROR_COLOR,
                    format!("Connecting to {}...", self.socket.display()),
                );
            }
        }
        for notice in self.notices.iter().rev().take(2).rev() {
            match notice.level {
                MessageLevel::Error => ui.colored_label(ERROR_COLOR, truncate(&notice.text, 100)),
                MessageLevel::Info => {
                    ui.label(egui::RichText::new(truncate(&notice.text, 100)).weak())
                }
            };
        }
    }

    fn playlist_ui(&mut self, ui: &mut egui::Ui) {
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), PLAYLIST_HEIGHT),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_min_size(egui::vec2(ui.available_width(), PLAYLIST_HEIGHT));
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(
                            self.tab == Tab::Queue,
                            format!("Queue ({})", self.queue.tracks.len()),
                        )
                        .clicked()
                    {
                        self.tab = Tab::Queue;
                    }
                    if ui
                        .selectable_label(self.tab == Tab::Search, "Search")
                        .clicked()
                    {
                        self.tab = Tab::Search;
                    }
                    if ui
                        .selectable_label(
                            self.tab == Tab::History,
                            format!("History ({})", self.history.len()),
                        )
                        .clicked()
                    {
                        self.tab = Tab::History;
                    }
                });
                ui.separator();
                match self.tab {
                    Tab::Queue => self.queue_tab(ui),
                    Tab::Search => self.search_tab(ui),
                    Tab::History => self.history_tab(ui),
                }
            },
        );
    }

    fn queue_tab(&mut self, ui: &mut egui::Ui) {
        if self.queue.tracks.is_empty() {
            ui.label(egui::RichText::new("Queue is empty.").weak());
            return;
        }
        let tx = self.command_tx.clone();
        let current = self.snapshot.queue_index.or(self.queue.current_index);
        let len = self.queue.tracks.len();
        egui::ScrollArea::vertical()
            .max_height(ui.available_height())
            .auto_shrink([false, false])
            .show_rows(ui, 26.0, len, |ui, range| {
                for index in range {
                    let Some(track) = self.queue.tracks.get(index) else {
                        continue;
                    };
                    let is_current = Some(index) == current;
                    let text = format!(
                        "{:>3}. {} — {}",
                        index + 1,
                        truncate(&track.title, 32),
                        truncate(&track.artist_line(), 24)
                    );
                    ui.horizontal(|ui| {
                        let width = (ui.available_width() - 32.0).max(120.0);
                        if ui
                            .add_sized([width, 24.0], egui::Button::selectable(is_current, text))
                            .clicked()
                        {
                            send_cmd(&tx, "queue_play", json!({ "index": index }));
                        }
                        if ui.small_button("x").clicked() {
                            send_cmd(&tx, "queue_remove", json!({ "index": index }));
                        }
                    });
                }
            });
    }

    fn search_tab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 84.0).max(100.0);
            let edit = ui.add(
                egui::TextEdit::singleline(&mut self.search_query)
                    .hint_text("Track, artist or album")
                    .desired_width(width),
            );
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let clicked = ui
                .add_enabled(
                    !self.searching,
                    egui::Button::new(if self.searching { "..." } else { "Search" }),
                )
                .clicked();
            if (enter || clicked) && !self.search_query.trim().is_empty() {
                self.start_search();
            }
        });
        if self.searching {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Searching...");
            });
        }
        if let Some(err) = &self.search_error {
            ui.colored_label(ERROR_COLOR, truncate(err, 100));
        }
        let Some(response) = self.search_results.clone() else {
            return;
        };
        let tx = self.command_tx.clone();
        egui::ScrollArea::vertical()
            .max_height(ui.available_height())
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if !response.catalog.is_empty() {
                    ui.label(egui::RichText::new("Catalog").strong());
                    for item in &response.catalog {
                        let kind = match item.kind {
                            SearchResultKind::Artist => "Artist",
                            SearchResultKind::Album => "Album",
                        };
                        let label = format!("[{kind}] {}", truncate(&item.name, 44));
                        if ui.add(egui::Button::selectable(false, label)).clicked() {
                            let action = match item.kind {
                                SearchResultKind::Artist => "artist",
                                SearchResultKind::Album => "album",
                            };
                            send_cmd(&tx, action, json!({ "id": item.id }));
                        }
                    }
                }
                if !response.local.is_empty() {
                    ui.separator();
                    ui.label(egui::RichText::new("Local tracks").strong());
                    for track in &response.local {
                        let label = format!(
                            "{} — {}",
                            truncate(&track.title, 36),
                            truncate(&track.artist_line(), 24)
                        );
                        if ui.add(egui::Button::selectable(false, label)).clicked() {
                            send_cmd(
                                &tx,
                                "play_tracks",
                                json!({ "tracks": [track], "start": 0, "source": "local" }),
                            );
                        }
                    }
                }
                if response.catalog.is_empty() && response.local.is_empty() {
                    ui.label(egui::RichText::new("No matches.").weak());
                }
            });
    }

    fn history_tab(&mut self, ui: &mut egui::Ui) {
        if self.history.is_empty() {
            ui.label(egui::RichText::new("No play history yet.").weak());
            return;
        }
        let tx = self.command_tx.clone();
        let len = self.history.len();
        egui::ScrollArea::vertical()
            .max_height(ui.available_height())
            .auto_shrink([false, false])
            .show_rows(ui, 26.0, len, |ui, range| {
                for index in range {
                    let Some(entry) = self.history.get(index) else {
                        continue;
                    };
                    let label = format!(
                        "{} — {}",
                        truncate(&entry.track.title, 34),
                        truncate(&entry.track.artist_line(), 24)
                    );
                    if ui.add(egui::Button::selectable(false, label)).clicked() {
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
        let size = egui::vec2(ui.available_width(), VIZ_HEIGHT);
        let (response, painter) = ui.allocate_painter(size, egui::Sense::hover());
        let rect = response.rect;
        painter.rect_filled(rect, 6.0, Color32::from_rgb(10, 12, 18));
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

fn widget_frame<R>(
    ui: &mut egui::Ui,
    title: &str,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> (R, bool) {
    let mut hide = false;
    let frame = egui::Frame::new()
        .fill(CARD_FILL)
        .stroke(egui::Stroke::new(1.0, CARD_STROKE))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::same(8));
    let inner = frame.show(ui, |ui| {
        ui.take_available_width();
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(title).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Hide").clicked() {
                    hide = true;
                }
            });
        });
        ui.add_space(2.0);
        add_contents(ui)
    });
    (inner.inner, hide)
}

impl eframe::App for RumpApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.sync_model();
        let ctx = ui.ctx().clone();
        let panel_frame = egui::Frame::new().inner_margin(PANEL_MARGIN);
        let content_height = egui::CentralPanel::default()
            .frame(panel_frame)
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                    ui.take_available_width();
                    self.toolbar_ui(ui);
                    self.widgets_ui(ui);
                    ui.min_rect().height()
                })
                .inner
            })
            .inner
            + 2.0 * PANEL_MARGIN;
        self.sync_window_height(&ctx, content_height);
        ctx.request_repaint_after(Duration::from_millis(60));
    }
}

impl Drop for RumpApp {
    fn drop(&mut self) {
        if let Some(mut child) = self.spawned_daemon.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn send_cmd(tx: &Sender<UiCommand>, action: &str, params: Value) {
    let _ = tx.send(UiCommand {
        action: action.to_string(),
        params,
        reply: None,
    });
}

fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut truncated: String = text.chars().take(max_chars.saturating_sub(3)).collect();
    truncated.push_str("...");
    truncated
}
