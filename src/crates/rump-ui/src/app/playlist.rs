use super::dialogs::song_row_interaction;
use super::search::track_matches_service;
use super::text::{artist_line, fit_song_row_text, is_current_track, song_tooltip};
use super::widgets::{
    paint_bold_button_text, paint_current_selected_fill, queue_follow_scroll_offset,
    show_current_row_list,
};
use super::*;

impl RumpApp {
    pub(super) fn playlist_ui(&mut self, ui: &mut egui::Ui) {
        let language = self.language();
        ui.style_mut()
            .text_styles
            .insert(egui::TextStyle::Body, egui::FontId::proportional(11.0));
        ui.spacing_mut().item_spacing = egui::vec2(3.0, 3.0);
        ui.spacing_mut().button_padding = egui::vec2(5.0, 2.0);
        let width = ui.available_width();
        let show_grip = self.show_viz;
        let grip_height = if show_grip { 8.0 } else { 0.0 };
        let available = ui.available_height();
        let effective_viz = Self::fitted_viz_height(
            available,
            self.viz_content_height(),
            show_grip,
            self.show_eq,
        );
        self.layout_viz_height = effective_viz;
        let mut reserved = if show_grip {
            let viz_chrome = VIZ_FRAME_ESTIMATE - VIZ_HEIGHT;
            PLAYLIST_GAP + effective_viz + viz_chrome
        } else {
            0.0
        };
        if self.show_eq {
            reserved += PLAYLIST_GAP + EQ_FRAME_ESTIMATE;
        }
        let height = (available - reserved).max(MIN_PLAYLIST_HEIGHT);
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
                            (
                                Tab::Queue,
                                tr_fmt(language, "Queue ({})", &[&queue_len.to_string()]),
                            ),
                            (Tab::Search, tr(language, "Search").to_string()),
                            (Tab::History, tr(language, "History").to_string()),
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
                                self.pending_playlist_pick = None;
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

    pub(super) fn fitted_viz_height(
        available_height: f32,
        desired_viz: f32,
        show_viz: bool,
        show_eq: bool,
    ) -> f32 {
        if !show_viz {
            return 0.0;
        }
        let mut fixed_reserved = PLAYLIST_GAP + (VIZ_FRAME_ESTIMATE - VIZ_HEIGHT);
        if show_eq {
            fixed_reserved += PLAYLIST_GAP + EQ_FRAME_ESTIMATE;
        }
        let max_viz = (available_height - fixed_reserved - MIN_PLAYLIST_HEIGHT).max(MIN_VIZ_HEIGHT);
        desired_viz.min(max_viz)
    }

    pub(super) fn playlist_resize_grip_ui(&mut self, ui: &mut egui::Ui, height: f32) {
        let width = ui.available_width();
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click_and_drag());
        let response = response.on_hover_cursor(egui::CursorIcon::ResizeVertical);
        let resized = response.double_clicked() || response.drag_stopped();
        if response.double_clicked() {
            self.viz_height = VIZ_HEIGHT;
        } else if response.dragged() {
            let delta = ui.input(|input| input.pointer.delta().y);
            self.viz_height = (self.viz_height - delta).clamp(MIN_VIZ_HEIGHT, MAX_VIZ_HEIGHT);
        }
        if resized {
            self.persist_viz_height();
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

    pub(super) fn queue_tab(&mut self, ui: &mut egui::Ui) {
        let language = self.language();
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
                    egui::RichText::new(tr(language, "Queue is empty for this service."))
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
                    let available = track.is_playable();
                    let is_selected = available && selection.is_selected(&scope, pos);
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
                                &artist_line(track, language),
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
                            } else if !available {
                                egui::RichText::new(&text)
                                    .size(font_size)
                                    .color(MUTED_COLOR)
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
                            let row = if available {
                                ui.add(row_button)
                                    .on_hover_text(song_tooltip(track, language))
                            } else {
                                ui.add_enabled(false, row_button)
                                    .on_disabled_hover_text(song_tooltip(track, language))
                            };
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
                            if available
                                && song_row_interaction(ui, &row, selection, &scope, pos, |p| {
                                    entries.get(p).map(|(_, track)| (*track).clone())
                                })
                            {
                                send_cmd(&tx, "queue_play", json!({ "index": index }));
                            }
                            if ui
                                .add(
                                    IconButton::new(Icon::Close, egui::vec2(18.0, 18.0))
                                        .tooltip(tr(language, "Remove from queue")),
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

    pub(super) fn history_tab(&mut self, ui: &mut egui::Ui) {
        let language = self.language();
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
                    egui::RichText::new(tr(language, "No play history for this service."))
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
                                &artist_line(&entry.track, language),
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
                            let row = ui
                                .add(row_button)
                                .on_hover_text(song_tooltip(&entry.track, language));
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
                            if song_row_interaction(ui, &row, selection, &scope, pos, |p| {
                                entries.get(p).map(|entry| entry.track.clone())
                            }) {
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
}
