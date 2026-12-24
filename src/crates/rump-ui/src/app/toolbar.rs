use super::lyrics::{
    LyricsAnimation, ParsedLyrics, lyrics_full_button_ui, paint_lyrics_overlay,
    with_estimated_timing,
};
use super::search::service_tabs_ui;
use super::text::{artist_line, truncate};
use super::widgets::widget_frame;
use super::*;

impl RumpApp {
    /// Reconcile the local equalizer draft with snapshots coming from the core.
    ///
    /// Snapshots that simply echo our own most recent edit are ignored so the
    /// slider does not snap back while the user is still dragging. External
    /// changes (e.g. presets applied by another client) are adopted.
    pub(super) fn sync_equalizer_snapshot(&mut self) {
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

    pub(super) fn flush_eq_send(&mut self) {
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

    pub(super) fn equalizer_widget_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let language = self.language();
        let result = equalizer_ui(ui, &mut self.eq_draft, language);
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

    pub(super) fn toolbar_ui(&mut self, ui: &mut egui::Ui) {
        let language = self.language();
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
                    (tr(language, "on"), OK_COLOR)
                } else {
                    (tr(language, "off"), ERROR_COLOR)
                };
                ui.label(egui::RichText::new(text).color(color).size(9.5));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            IconButton::new(Icon::Settings, egui::vec2(18.0, 18.0))
                                .active(self.show_settings)
                                .tooltip(tr(language, "Settings")),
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
                        tr(language, "Lyrics"),
                        tr(language, "Show/hide lyrics in visualizer"),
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
                    toggle(
                        ui,
                        &mut self.show_viz,
                        tr(language, "Viz"),
                        tr(language, "Show/hide visualizer"),
                    );
                    toggle(
                        ui,
                        &mut self.show_playlist,
                        tr(language, "Playlist"),
                        tr(language, "Show/hide playlist"),
                    );
                    toggle(
                        ui,
                        &mut self.show_eq,
                        tr(language, "EQ"),
                        tr(language, "Show/hide equalizer"),
                    );
                    toggle(
                        ui,
                        &mut self.show_controls,
                        tr(language, "Controls"),
                        tr(language, "Show/hide playback controls"),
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

    pub(super) fn widgets_ui(&mut self, ui: &mut egui::Ui) {
        let language = self.language();
        self.layout_viz_height = self.viz_content_height();
        if self.show_controls {
            let led = if self.connected {
                OK_COLOR
            } else {
                ERROR_COLOR
            };
            let (_, hide, _) = widget_frame(
                ui,
                tr(language, "RUMP PLAYER"),
                language,
                Some(led),
                |_| {},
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
                tr(language, "PLAYLIST"),
                language,
                None,
                |ui| {
                    ui.add_space(6.0);
                    requested_service =
                        service_tabs_ui(ui, current_service, yandex_configured, language);
                },
                |_| {},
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
            let viz_window_open = self.show_viz_window;
            let mut toggle_viz_window = false;
            let (_, hide, _) = widget_frame(
                ui,
                tr(language, "VISUALIZER"),
                language,
                None,
                |_| {},
                |ui| {
                    if ui
                        .add(
                            IconButton::new(Icon::PopOut, egui::vec2(18.0, 15.0))
                                .active(viz_window_open)
                                .tooltip(tr(language, "Open visualizer in a new window")),
                        )
                        .clicked()
                    {
                        toggle_viz_window = true;
                    }
                },
                |ui| self.viz_ui(ui),
            );
            if toggle_viz_window {
                self.show_viz_window = !self.show_viz_window;
                self.persist_windows();
            }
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
            let (_, hide, _) = widget_frame(
                ui,
                tr(language, "EQUALIZER"),
                language,
                Some(led),
                |_| {},
                |_| {},
                |ui| self.equalizer_widget_ui(ui),
            );
            if hide {
                self.show_eq = false;
                self.persist_visibility();
            }
        }
    }

    pub(super) fn lcd_ui(&self, ui: &mut egui::Ui) {
        let language = self.language();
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
                    truncate(&artist_line(track, language), artist_chars),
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
                    tr(language, "NO TRACK"),
                    egui::FontId::monospace(11.5),
                    LCD_ARTIST,
                );
            }
        }
        let status = match self.snapshot.status {
            PlaybackStatus::Stopped => tr(language, "STOPPED"),
            PlaybackStatus::Loading => tr(language, "LOADING"),
            PlaybackStatus::Playing => tr(language, "PLAYING"),
            PlaybackStatus::Paused => tr(language, "PAUSED"),
        };
        let repeat = match self.snapshot.repeat {
            RepeatMode::Off => "",
            RepeatMode::All => tr(language, " · REPEAT ALL"),
            RepeatMode::One => tr(language, " · REPEAT ONE"),
        };
        let shuffle = if self.snapshot.shuffle {
            tr(language, " · SHUFFLE")
        } else {
            ""
        };
        painter.text(
            egui::pos2(right_x, rect.bottom() - 5.0),
            egui::Align2::LEFT_BOTTOM,
            format!("{status}{repeat}{shuffle}"),
            egui::FontId::monospace(9.0),
            LCD_DIM,
        );
    }

    pub(super) fn controls_ui(&mut self, ui: &mut egui::Ui) {
        let language = self.language();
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
                .add(IconButton::new(Icon::Prev, btn).tooltip(tr(language, "Previous")))
                .clicked()
            {
                send_cmd(&tx, "prev", json!({}));
            }
            let (icon, tip) = match self.snapshot.status {
                PlaybackStatus::Playing => (Icon::Pause, tr(language, "Pause")),
                _ => (Icon::Play, tr(language, "Play")),
            };
            if ui.add(IconButton::new(icon, btn).tooltip(tip)).clicked() {
                send_cmd(&tx, "toggle", json!({}));
            }
            if ui
                .add(IconButton::new(Icon::Stop, btn).tooltip(tr(language, "Stop")))
                .clicked()
            {
                send_cmd(&tx, "stop", json!({}));
            }
            if ui
                .add(IconButton::new(Icon::Next, btn).tooltip(tr(language, "Next")))
                .clicked()
            {
                send_cmd(&tx, "next", json!({}));
            }
            let shuffle_tip = if self.snapshot.shuffle {
                tr(language, "Shuffle: on (click to disable)")
            } else {
                tr(language, "Shuffle: off (click to enable)")
            };
            if ui
                .add(
                    IconButton::new(Icon::Shuffle, btn)
                        .active(self.snapshot.shuffle)
                        .tooltip(shuffle_tip),
                )
                .clicked()
            {
                send_cmd(&tx, "shuffle", json!({ "enabled": !self.snapshot.shuffle }));
            }
            let repeat_icon = match self.snapshot.repeat {
                RepeatMode::One => Icon::RepeatOne,
                _ => Icon::Repeat,
            };
            let repeat_on = self.snapshot.repeat != RepeatMode::Off;
            let repeat_label = match self.snapshot.repeat {
                RepeatMode::Off => tr(language, "Off"),
                RepeatMode::All => tr(language, "All"),
                RepeatMode::One => tr(language, "One"),
            };
            let repeat_tip = tr_fmt(language, "Repeat: {} (click to cycle)", &[repeat_label]);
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
                egui::RichText::new(tr(language, "VOL"))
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
                        .tooltip(tr(language, "Like")),
                )
                .clicked()
            {
                send_cmd(&tx, "like", json!({}));
            }
            if ui
                .add(
                    IconButton::new(Icon::HeartBroken, btn)
                        .enabled(yandex && yandex_track)
                        .tooltip(tr(language, "Dislike")),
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
                None => tr_fmt(
                    language,
                    "Connecting to {}...",
                    &[&self.socket.display().to_string()],
                ),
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

    pub(super) fn viz_content_height(&self) -> f32 {
        if self.show_eq {
            self.viz_height.min(VIZ_HEIGHT_WITH_EQ)
        } else {
            self.viz_height
        }
    }

    pub(super) fn effective_position_ms(&self) -> u64 {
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

    pub(super) fn lyrics_overlay_ui(
        &mut self,
        ui: &mut egui::Ui,
        painter: &egui::Painter,
        inner: egui::Rect,
        scale: f32,
    ) {
        let show_lyrics =
            self.show_lyrics
                && self.snapshot.track.as_ref().is_some_and(|track| {
                    self.lyrics_track_id.as_deref() == Some(track.id.as_str())
                });
        if !show_lyrics {
            return;
        }
        let position_ms = self.effective_position_ms();
        let parsed = with_estimated_timing(&self.lyrics_parsed, self.snapshot.duration_ms);
        if let Some(panel) = paint_lyrics_overlay(
            ui,
            painter,
            inner,
            &parsed,
            position_ms,
            &mut self.lyrics_anim,
            scale,
        ) && lyrics_full_button_ui(ui, panel, scale, self.language())
        {
            self.show_lyrics_window = true;
            self.lyrics_window_active = None;
            self.persist_windows();
        }
        if self.lyrics_anim.transition.is_some() {
            ui.ctx().request_repaint();
        }
    }

    pub(super) fn viz_ui(&mut self, ui: &mut egui::Ui) {
        let settings = self.viz_settings.clone();
        let size = egui::vec2(ui.available_width(), self.layout_viz_height);
        let fps = self.ui_state.visualizer.fps_widget;
        let language = self.language();
        let (inner, painter) = render_visualizer(
            ui,
            size,
            &settings,
            &self.viz,
            &mut self.viz_anim,
            fps,
            language,
        );
        self.lyrics_overlay_ui(ui, &painter, inner, 1.0);
    }
}

pub(super) fn render_visualizer(
    ui: &mut egui::Ui,
    size: egui::Vec2,
    settings: &crate::visualizer::VisualizerSettings,
    viz: &VizFrame,
    runtime: &mut VisualizerRuntime,
    fps: u32,
    language: Language,
) -> (egui::Rect, egui::Painter) {
    match settings.engine {
        VizEngine::Rump => paint_rump_visualizer(ui, size, viz, language),
        VizEngine::Winamp => {
            let (response, painter) = ui.allocate_painter(size, egui::Sense::hover());
            let now = Instant::now();
            runtime.advance(viz, settings, now);
            let time = ui.input(|input| input.time);
            crate::visualizer::paint_visualizer(&painter, response.rect, runtime, settings, time);
            (response.rect.shrink(4.0), painter)
        }
        VizEngine::Milkdrop | VizEngine::Random => {
            let (response, painter) = ui.allocate_painter(size, egui::Sense::hover());
            let now = Instant::now();
            crate::visualizer::paint_milkdrop(
                &painter,
                response.rect,
                runtime,
                settings,
                viz,
                now,
                fps,
            );
            (response.rect.shrink(4.0), painter)
        }
    }
}

/// Original Rump visualizer: spectrum bars with an overlaid waveform.
fn paint_rump_visualizer(
    ui: &mut egui::Ui,
    size: egui::Vec2,
    viz: &VizFrame,
    language: Language,
) -> (egui::Rect, egui::Painter) {
    let (response, painter) = ui.allocate_painter(size, egui::Sense::hover());
    let rect = response.rect;
    painter.rect_filled(rect, 2.0, LCD_BG);
    let inner = rect.shrink2(egui::vec2(8.0, 8.0));
    let bands = &viz.bands;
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
    let waveform = &viz.waveform;
    if waveform.len() >= 2 {
        let midline = inner.top() + inner.height() * 0.35;
        let amplitude = inner.height() * 0.18;
        let points: Vec<egui::Pos2> = waveform
            .iter()
            .enumerate()
            .map(|(index, &sample)| {
                let x = inner.left() + inner.width() * index as f32 / (waveform.len() - 1) as f32;
                let y = midline - sample.clamp(-1.0, 1.0) * amplitude;
                egui::pos2(x, y)
            })
            .collect();
        painter.add(egui::Shape::line(
            points,
            egui::Stroke::new(1.5, Color32::from_rgb(120, 220, 255)),
        ));
    }
    let peak = viz.peak.clamp(0.0, 1.0);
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
        tr_fmt(language, "peak {:.2}", &[&format!("{:.2}", viz.peak)]),
        egui::FontId::monospace(10.0),
        Color32::from_rgba_unmultiplied(200, 210, 230, 150),
    );
    (inner, painter)
}
