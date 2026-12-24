use super::text::{
    playlist_matches, track_yandex_id, truncate, truncate_to_width, wave_by_artist_label,
    wave_by_song_label,
};
use super::*;

const PLAYLIST_PICK_DELAY: Duration = Duration::from_millis(550);

impl RumpApp {
    pub(super) fn reset_playlists(&mut self) {
        self.playlists.clear();
        self.playlists_rx = None;
        self.playlists_loaded = false;
        self.playlists_refresh_pending = false;
        self.pending_playlist_pick = None;
        self.waves.clear();
        self.waves_rx = None;
        self.waves_loaded = false;
        self.waves_refresh_pending = false;
        self.waves_error = None;
    }

    pub(super) fn fetch_playlists(&mut self) {
        if self.playlists_rx.is_some() {
            return;
        }
        self.start_playlists_fetch();
    }

    fn start_playlists_fetch(&mut self) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.playlists_rx = Some(rx);
        let _ = self.command_tx.send(UiCommand {
            action: "playlists".to_string(),
            params: json!({}),
            reply: Some(tx),
        });
    }

    /// Requests a fresh playlist list; queues another fetch when one is already in flight so the
    /// final result cannot be clobbered by an older response.
    pub(super) fn refresh_playlists(&mut self) {
        if self.playlists_rx.is_some() {
            self.playlists_refresh_pending = true;
        } else {
            self.start_playlists_fetch();
        }
    }

    pub(super) fn poll_playlists_reply(&mut self) {
        let polled = self
            .playlists_rx
            .as_ref()
            .and_then(|rx| match rx.try_recv() {
                Ok(reply) => Some(Ok(reply)),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    Some(Err(
                        tr(self.language(), "playlists worker stopped").to_string()
                    ))
                }
            });
        let Some(polled) = polled else {
            return;
        };
        self.playlists_rx = None;
        self.playlists_loaded = true;
        if self.playlists_refresh_pending {
            // A newer refresh was requested while this response was in flight;
            // drop the stale list and fetch again.
            self.playlists_refresh_pending = false;
            self.start_playlists_fetch();
            return;
        }
        match polled {
            Ok(Ok(value)) => match serde_json::from_value::<Vec<PlaylistSummary>>(value) {
                Ok(playlists) => self.playlists = playlists,
                Err(err) => {
                    let message = tr_fmt(
                        self.language(),
                        "Failed to load playlists: {}",
                        &[&err.to_string()],
                    );
                    self.add_notice(MessageLevel::Error, message);
                }
            },
            Ok(Err(err)) => {
                let message = tr_fmt(self.language(), "Failed to load playlists: {}", &[&err]);
                self.add_notice(MessageLevel::Error, message);
            }
            Err(err) => {
                let message = tr_fmt(self.language(), "Failed to load playlists: {}", &[&err]);
                self.add_notice(MessageLevel::Error, message);
            }
        }
    }

    pub(super) fn fetch_waves(&mut self) {
        if self.waves_rx.is_some() {
            return;
        }
        self.start_waves_fetch();
    }

    fn start_waves_fetch(&mut self) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.waves_rx = Some(rx);
        self.waves_error = None;
        let _ = self.command_tx.send(UiCommand {
            action: "waves".to_string(),
            params: json!({}),
            reply: Some(tx),
        });
    }

    pub(super) fn refresh_waves(&mut self) {
        if self.waves_rx.is_some() {
            self.waves_refresh_pending = true;
        } else {
            self.start_waves_fetch();
        }
    }

    pub(super) fn poll_waves_reply(&mut self) {
        let polled = self.waves_rx.as_ref().and_then(|rx| match rx.try_recv() {
            Ok(reply) => Some(Ok(reply)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                Some(Err(tr(self.language(), "waves worker stopped").to_string()))
            }
        });
        let Some(polled) = polled else {
            return;
        };
        self.waves_rx = None;
        self.waves_loaded = true;
        if self.waves_refresh_pending {
            self.waves_refresh_pending = false;
            self.start_waves_fetch();
            return;
        }
        match polled {
            Ok(Ok(value)) => match serde_json::from_value::<Vec<WaveSummary>>(value) {
                Ok(waves) => {
                    self.waves = waves;
                    self.waves_error = None;
                }
                Err(err) => {
                    let error = tr_fmt(
                        self.language(),
                        "Failed to load waves: {}",
                        &[&err.to_string()],
                    );
                    self.waves_error = Some(error.clone());
                    self.add_notice(MessageLevel::Error, error);
                }
            },
            Ok(Err(err)) => {
                let error = tr_fmt(self.language(), "Failed to load waves: {}", &[&err]);
                self.waves_error = Some(error.clone());
                self.add_notice(MessageLevel::Error, error);
            }
            Err(err) => {
                self.waves_error = Some(err.clone());
                let message = tr_fmt(self.language(), "Failed to load waves: {}", &[&err]);
                self.add_notice(MessageLevel::Error, message);
            }
        }
    }

    pub(super) fn request_playlist_delete(&mut self, playlist: &PlaylistSummary) {
        if self
            .playlist_deletes
            .iter()
            .any(|pending| pending.uid == playlist.uid && pending.kind == playlist.kind)
        {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.playlist_deletes.push(PendingPlaylistDelete {
            uid: playlist.uid.clone(),
            kind: playlist.kind.clone(),
            title: playlist.title.clone(),
            rx,
        });
        let _ = self.command_tx.send(UiCommand {
            action: "playlist_delete".to_string(),
            params: json!({ "uid": playlist.uid, "kind": playlist.kind }),
            reply: Some(tx),
        });
    }

    pub(super) fn poll_playlist_deletes(&mut self) {
        let mut index = 0;
        while index < self.playlist_deletes.len() {
            let polled = match self.playlist_deletes[index].rx.try_recv() {
                Ok(reply) => Some(Ok(reply)),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    Some(Err(
                        tr(self.language(), "playlist worker stopped").to_string()
                    ))
                }
            };
            let Some(polled) = polled else {
                index += 1;
                continue;
            };
            let pending = self.playlist_deletes.remove(index);
            match polled {
                Ok(Ok(_)) => {
                    self.playlists.retain(|playlist| {
                        !(playlist.uid == pending.uid && playlist.kind == pending.kind)
                    });
                    let selected_same = matches!(
                        &self.selected_playlist,
                        Some(SelectedPlaylist::User { uid, kind, .. })
                            if uid == &pending.uid && kind == &pending.kind
                    );
                    if selected_same {
                        self.selected_playlist = None;
                        self.restore_pending = false;
                        self.ui_state.set_last_playlist(&self.ui_state_path, None);
                    }
                }
                Ok(Err(err)) => {
                    let message = tr_fmt(
                        self.language(),
                        "Failed to remove playlist \"{}\": {}",
                        &[&pending.title, &err],
                    );
                    self.add_notice(MessageLevel::Error, message);
                }
                Err(err) => {
                    let message = tr_fmt(
                        self.language(),
                        "Failed to remove playlist \"{}\": {}",
                        &[&pending.title, &err],
                    );
                    self.add_notice(MessageLevel::Error, message);
                }
            }
        }
    }

    pub(super) fn poll_pending_playlist_pick(&mut self, ctx: &egui::Context) {
        let Some(pending) = &self.pending_playlist_pick else {
            return;
        };
        let now = Instant::now();
        if now < pending.deadline {
            ctx.request_repaint_after(pending.deadline - now);
            return;
        }
        let Some(pending) = self.pending_playlist_pick.take() else {
            return;
        };
        self.playlist_filter.clear();
        self.select_playlist(pending.playlist);
        egui::Popup::close_all(ctx);
    }

    pub(super) fn yandex_playlist_title(&self) -> String {
        let language = self.language();
        if let Some(title) = self.queue_external_title(language) {
            return title;
        }
        let selected = self.selected_playlist.as_ref();
        match self.snapshot.source.as_deref() {
            Some("mywave") => tr(language, "My Wave").to_string(),
            Some("liked") => tr(language, "Liked").to_string(),
            Some("disliked") => tr(language, "Disliked").to_string(),
            Some("search") => tr(language, "Search").to_string(),
            Some("local") => tr(language, "Local").to_string(),
            Some("playlist") => selected
                .filter(|playlist| matches!(playlist, SelectedPlaylist::User { .. }))
                .map(|playlist| playlist_display_title(playlist, language))
                .unwrap_or_else(|| tr(language, "Playlist").to_string()),
            Some("wave") => selected
                .filter(|playlist| {
                    matches!(
                        playlist,
                        SelectedPlaylist::Wave { .. } | SelectedPlaylist::PresetWave { .. }
                    )
                })
                .map(|playlist| playlist_display_title(playlist, language))
                .unwrap_or_else(|| tr(language, "Wave").to_string()),
            Some("chart") => selected
                .filter(|playlist| matches!(playlist, SelectedPlaylist::Chart { .. }))
                .map(|playlist| playlist_display_title(playlist, language))
                .unwrap_or_else(|| tr(language, "Chart").to_string()),
            _ => selected
                .map(|playlist| playlist_display_title(playlist, language))
                .unwrap_or_else(|| tr(language, "My Wave").to_string()),
        }
    }

    pub(super) fn queue_external_title(&self, language: Language) -> Option<String> {
        external_queue_title(
            self.snapshot.source.as_deref(),
            self.snapshot.queue_title.as_deref(),
            language,
        )
    }

    pub(super) fn restore_last_playlist(&mut self) {
        self.restore_pending = false;
        if let Some(playlist) = self.selected_playlist.clone() {
            self.send_playlist_command(&playlist, false);
        }
    }

    pub(super) fn select_playlist(&mut self, playlist: SelectedPlaylist) {
        self.pending_playlist_pick = None;
        let active = matches!(
            self.snapshot.status,
            PlaybackStatus::Playing | PlaybackStatus::Paused | PlaybackStatus::Loading
        );
        if reselect_reloads_playlist(self.selected_playlist.as_ref(), &playlist, active) {
            // Re-selecting the active playlist reloads it without restarting playback;
            // the engine keeps the current track when it is still in the refreshed list.
            self.refresh_playlists();
            let autoplay = refresh_playlist_autoplay(&playlist, active);
            self.send_playlist_command(&playlist, autoplay);
            return;
        }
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

    /// Reloads the playlist currently shown in the player after its tracks were edited.
    pub(super) fn reload_edited_playlist(&mut self, uid: &str, kind: &str) {
        if let Some(playlist) = self.selected_playlist.clone()
            && add_targets_selected_playlist(Some(&playlist), uid, kind)
        {
            self.send_playlist_command(&playlist, false);
        }
    }

    pub(super) fn send_playlist_command(&self, playlist: &SelectedPlaylist, autoplay: bool) {
        match playlist {
            SelectedPlaylist::MyWave => {
                send_cmd(&self.command_tx, "mywave", json!({ "autoplay": autoplay }))
            }
            SelectedPlaylist::Liked => {
                send_cmd(&self.command_tx, "liked", json!({ "autoplay": autoplay }))
            }
            SelectedPlaylist::Disliked => send_cmd(
                &self.command_tx,
                "disliked",
                json!({ "autoplay": autoplay }),
            ),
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
            SelectedPlaylist::PresetWave { seeds, .. } => send_cmd(
                &self.command_tx,
                "wave_seeds",
                json!({ "seeds": seeds, "autoplay": autoplay }),
            ),
            SelectedPlaylist::Chart { chart_type, .. } => send_cmd(
                &self.command_tx,
                "chart",
                json!({ "chart_type": chart_type, "autoplay": autoplay }),
            ),
        }
    }

    pub(super) fn start_wave_by_track(&mut self, track: &Track) {
        let Some(track_id) = track_yandex_id(track) else {
            return;
        };
        self.select_playlist(SelectedPlaylist::Wave {
            track_id: track_id.to_string(),
            label: wave_by_song_label(track, self.language()),
        });
    }

    pub(super) fn start_wave_by_artist(&mut self, artist_id: &str, artist_name: &str) {
        let artist_id = artist_id.trim();
        if artist_id.is_empty() {
            return;
        }
        let language = self.language();
        let seed = format!("artist:{artist_id}");
        let name = if artist_name.trim().is_empty() {
            tr(language, "artist")
        } else {
            artist_name.trim()
        };
        self.select_playlist(SelectedPlaylist::PresetWave {
            id: seed.clone(),
            title: wave_by_artist_label(name, language),
            seeds: vec![seed],
        });
    }

    pub(super) fn logout_yandex(&mut self) {
        self.reset_playlists();
        self.reset_search_tree();
        self.playlists_loaded = true;
        self.waves_loaded = true;
        self.selected_playlist = None;
        self.restore_pending = false;
        self.ui_state.set_last_playlist(&self.ui_state_path, None);
        send_cmd(&self.command_tx, "auth_clear", json!({}));
    }

    pub(super) fn yandex_login_ui(&mut self, ui: &mut egui::Ui) {
        let language = self.language();
        let login_pending = self.snapshot.yandex_login_pending;
        if login_pending {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.add(egui::Spinner::new().size(12.0));
                ui.label(
                    egui::RichText::new(tr(language, "Waiting for browser sign-in..."))
                        .size(10.0)
                        .color(MUTED_COLOR),
                );
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new(tr(language, "Cancel")).size(10.0))
                            .small(),
                    )
                    .on_hover_text(tr(language, "Cancel the browser sign-in"))
                    .clicked()
                {
                    send_cmd(&self.command_tx, "auth_login_cancel", json!({}));
                }
            });
            return;
        }
        if ui
            .add(
                egui::Button::new(
                    egui::RichText::new(tr(language, "Log In"))
                        .size(11.5)
                        .strong(),
                )
                .min_size(egui::vec2(84.0, 24.0)),
            )
            .on_hover_text(tr(
                language,
                "Opens a browser window for Yandex sign-in and connects automatically",
            ))
            .clicked()
        {
            send_cmd(&self.command_tx, "auth_login_start", json!({}));
            self.add_notice(
                MessageLevel::Info,
                tr(language, "Opening Yandex sign-in in a browser window..."),
            );
        }
    }

    pub(super) fn yandex_playlist_picker_ui(&mut self, ui: &mut egui::Ui, configured: bool) {
        let language = self.language();
        let external_title = self.queue_external_title(language);
        let title = external_title
            .clone()
            .unwrap_or_else(|| self.yandex_playlist_title());
        let mut filter = std::mem::take(&mut self.playlist_filter);
        let playlists = &self.playlists;
        let waves = &self.waves;
        let recent_waves = &self.ui_state.recent_waves;
        let selected = if external_title.is_some() {
            None
        } else {
            self.selected_playlist.as_ref()
        };
        let source = self.snapshot.source.as_deref();
        let loading = self.playlists_rx.is_some();
        let waves_loading = self.waves_rx.is_some();
        let waves_error = self.waves_error.as_deref();
        let mut waves_expanded = self.waves_expanded;
        let picker_was_open = self.playlist_picker_open;
        let mut picker_open = false;
        let mut scroll_selected_wave = self.wave_scroll_pending;
        let mut scroll_consumed = false;
        let selected_wave_id = match selected {
            Some(SelectedPlaylist::PresetWave { id, .. }) => Some(id.as_str()),
            _ => None,
        };
        let mut pick: Option<SelectedPlaylist> = None;
        let mut pending_pick: Option<SelectedPlaylist> = None;
        let mut delete_target: Option<PlaylistSummary> = None;
        let mut refresh_clicked = false;
        ui.add_enabled_ui(configured, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.spacing_mut().button_padding = egui::vec2(4.0, 1.5);
                let refresh_width = 24.0;
                let combo_width = (ui.available_width() - refresh_width - 4.0).max(80.0);
                let label_font = egui::FontId::proportional(10.5);
                let selected_label =
                    truncate_to_width(ui, &title, &label_font, (combo_width - 28.0).max(20.0));
                let truncated = selected_label != title;
                let combo = egui::ComboBox::from_id_salt("yandex_playlist")
                    .width(combo_width)
                    .height(360.0)
                    .truncate()
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .selected_text(egui::RichText::new(selected_label).size(10.5))
                    .show_ui(ui, |ui| {
                        picker_open = true;
                        if !picker_was_open && selected_wave_id.is_some() {
                            waves_expanded = true;
                            scroll_selected_wave = true;
                        }
                        let item_width = (ui.available_width() - 14.0).max(40.0);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.add(
                            egui::TextEdit::singleline(&mut filter)
                                .hint_text(tr(language, "Filter playlists"))
                                .desired_width((combo_width - 12.0).max(96.0))
                                .font(egui::TextStyle::Small),
                        );
                        ui.add_space(2.0);
                        let query = filter.trim().to_lowercase();
                        let mut primary_shown = false;
                        let mut external_shown = false;
                        if let Some(external_label) = external_title
                            .as_deref()
                            .filter(|label| playlist_matches(label, &query))
                        {
                            external_shown = true;
                            let label = truncate_to_width(
                                ui,
                                external_label,
                                &label_font,
                                (item_width - 10.0).max(40.0),
                            );
                            let row = ui
                                .add(
                                    egui::Button::selectable(
                                        true,
                                        egui::RichText::new(label).size(10.5),
                                    )
                                    .min_size(egui::vec2(item_width, 18.0))
                                    .truncate(),
                                )
                                .on_hover_text(external_label);
                            if row.clicked() {
                                ui.close();
                            }
                            ui.separator();
                        }

                        let my_wave = tr(language, "My Wave");
                        if playlist_matches(my_wave, &query) || playlist_matches("My Wave", &query)
                        {
                            primary_shown = true;
                            let mywave_selected = title == my_wave || title == "My Wave";
                            if ui
                                .selectable_label(
                                    mywave_selected,
                                    egui::RichText::new(my_wave).size(10.5),
                                )
                                .clicked()
                            {
                                pick = Some(SelectedPlaylist::MyWave);
                                ui.close();
                            }
                        }
                        let liked = tr(language, "Liked");
                        if playlist_matches(liked, &query) || playlist_matches("Liked", &query) {
                            primary_shown = true;
                            let liked_selected = title == liked || title == "Liked";
                            if ui
                                .selectable_label(
                                    liked_selected,
                                    egui::RichText::new(liked).size(10.5),
                                )
                                .clicked()
                            {
                                pick = Some(SelectedPlaylist::Liked);
                                ui.close();
                            }
                        }

                        let matching_waves: Vec<&WaveSummary> = waves
                            .iter()
                            .filter(|wave| {
                                playlist_matches(&wave.name, &query)
                                    || playlist_matches(&wave.description, &query)
                            })
                            .collect();
                        let waves_loading_row =
                            waves_loading && waves.is_empty() && query.is_empty();
                        let waves_error_row = waves_error.is_some() && waves.is_empty();
                        let waves_group_shown = !matching_waves.is_empty()
                            || waves_loading_row
                            || (waves_error_row && query.is_empty());
                        if waves_group_shown {
                            if primary_shown {
                                ui.separator();
                            }
                            let expanded_now = waves_expanded || !query.is_empty();
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                let icon = if expanded_now {
                                    Icon::ChevronDown
                                } else {
                                    Icon::ChevronRight
                                };
                                let tip = if expanded_now {
                                    tr(language, "Collapse waves")
                                } else {
                                    tr(language, "Expand waves")
                                };
                                if ui
                                    .add(IconButton::new(icon, egui::vec2(14.0, 14.0)).tooltip(tip))
                                    .clicked()
                                {
                                    waves_expanded = !waves_expanded;
                                }
                                let heading = if waves.is_empty() {
                                    tr(language, "Waves").to_string()
                                } else {
                                    tr_fmt(language, "Waves ({})", &[&waves.len().to_string()])
                                };
                                if ui
                                    .add(
                                        egui::Label::new(
                                            egui::RichText::new(heading).weak().size(9.5),
                                        )
                                        .sense(egui::Sense::click()),
                                    )
                                    .clicked()
                                {
                                    waves_expanded = !waves_expanded;
                                }
                            });
                            if expanded_now {
                                let indent = 16.0;
                                if waves_loading_row {
                                    ui.horizontal(|ui| {
                                        ui.add_space(indent);
                                        ui.add(egui::Spinner::new().size(10.0));
                                        ui.label(
                                            egui::RichText::new(tr(language, "Loading waves..."))
                                                .weak()
                                                .size(10.0),
                                        );
                                    });
                                } else if waves_error_row {
                                    if let Some(error) = waves_error {
                                        ui.horizontal(|ui| {
                                            ui.add_space(indent);
                                            ui.label(
                                                egui::RichText::new(truncate(error, 120))
                                                    .size(9.5)
                                                    .color(ERROR_COLOR),
                                            );
                                        });
                                    }
                                } else {
                                    for wave in matching_waves {
                                        let selected_wave = matches!(
                                            selected,
                                            Some(SelectedPlaylist::PresetWave { id, .. })
                                                if id == &wave.id
                                        );
                                        let label = truncate_to_width(
                                            ui,
                                            &wave.name,
                                            &label_font,
                                            (item_width - indent).max(40.0),
                                        );
                                        let tooltip = if wave.description.is_empty() {
                                            wave.name.clone()
                                        } else {
                                            format!("{}\n{}", wave.name, wave.description)
                                        };
                                        let indent_atom = egui::Atom::custom(
                                            egui::IdSalt::new(("wave_indent", wave.id.as_str())),
                                            egui::vec2(indent, 0.0),
                                        );
                                        let row = ui
                                            .add(
                                                egui::Button::selectable(
                                                    selected_wave,
                                                    (
                                                        indent_atom,
                                                        egui::RichText::new(label)
                                                            .size(10.5)
                                                            .atom_grow(true)
                                                            .atom_align(egui::Align2::LEFT_CENTER),
                                                    ),
                                                )
                                                .min_size(egui::vec2(item_width, 0.0))
                                                .gap(0.0)
                                                .truncate(),
                                            )
                                            .on_hover_text(tooltip);
                                        if selected_wave && scroll_selected_wave {
                                            row.scroll_to_me(Some(egui::Align::Center));
                                            scroll_consumed = true;
                                        }
                                        if row.clicked() {
                                            pick = Some(SelectedPlaylist::PresetWave {
                                                id: wave.id.clone(),
                                                title: wave.name.clone(),
                                                seeds: wave.seeds.clone(),
                                            });
                                            ui.close();
                                        }
                                    }
                                }
                            }
                        }

                        let chart_items = [
                            ("russia", tr(language, "Chart: Russia")),
                            ("world", tr(language, "Chart: World")),
                        ];
                        let matching_charts: Vec<(&str, &str)> = chart_items
                            .into_iter()
                            .filter(|(_, label)| {
                                playlist_matches(label, &query)
                                    || playlist_matches("Chart", &query)
                                    || playlist_matches(tr(language, "Chart"), &query)
                            })
                            .collect();
                        let charts_shown = !matching_charts.is_empty();
                        if charts_shown {
                            if primary_shown || waves_group_shown {
                                ui.separator();
                            }
                            ui.label(egui::RichText::new(tr(language, "Charts")).weak().size(9.5));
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
                            if primary_shown || waves_group_shown || charts_shown {
                                ui.separator();
                            }
                            ui.label(
                                egui::RichText::new(tr(language, "Recent waves"))
                                    .weak()
                                    .size(9.5),
                            );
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
                                        egui::RichText::new(truncate_to_width(
                                            ui,
                                            &wave.label,
                                            &label_font,
                                            (item_width - 10.0).max(40.0),
                                        ))
                                        .size(10.5),
                                    )
                                    .on_hover_text(&wave.label)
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
                        let disliked = tr(language, "Disliked");
                        let dislike_shown = playlist_matches(disliked, &query)
                            || playlist_matches("Disliked", &query);
                        let no_user_playlists_shown = playlists.is_empty()
                            && query.is_empty()
                            && !waves_shown
                            && !waves_group_shown;
                        let user_section_shown = !matching.is_empty()
                            || (loading && playlists.is_empty())
                            || no_user_playlists_shown;
                        if !matching.is_empty() {
                            if primary_shown || waves_group_shown || charts_shown || waves_shown {
                                ui.separator();
                            }
                            let remove_width = 18.0;
                            let row_width = item_width.max(40.0);
                            let row_gap = 2.0;
                            let label_width = (row_width - remove_width - row_gap).max(40.0);
                            for playlist in matching {
                                let selected_user = selected.is_some_and(|pick| match pick {
                                    SelectedPlaylist::User { uid, kind, .. } => {
                                        uid == &playlist.uid && kind == &playlist.kind
                                    }
                                    _ => false,
                                }) || (source == Some("playlist")
                                    && title == playlist.title);
                                let (label_row, remove_row) = ui
                                    .allocate_ui_with_layout(
                                        egui::vec2(row_width, 18.0),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.set_min_size(egui::vec2(row_width, 18.0));
                                            ui.set_max_size(egui::vec2(row_width, 18.0));
                                            ui.spacing_mut().item_spacing.x = row_gap;
                                            let label = truncate_to_width(
                                                ui,
                                                &playlist.title,
                                                &label_font,
                                                (label_width - 10.0).max(20.0),
                                            );
                                            let label_row = ui
                                                .add(
                                                    egui::Button::selectable(
                                                        selected_user,
                                                        egui::RichText::new(label)
                                                            .size(10.5)
                                                            .atom_grow(true)
                                                            .atom_align(egui::Align2::LEFT_CENTER),
                                                    )
                                                    .min_size(egui::vec2(label_width, 18.0))
                                                    .truncate(),
                                                )
                                                .on_hover_text(format!(
                                                    "{}\n{}",
                                                    playlist.title,
                                                    tr(
                                                        language,
                                                        "Double-click to remove from Yandex",
                                                    )
                                                ));
                                            let remove_row = ui.add(
                                                IconButton::new(
                                                    Icon::Close,
                                                    egui::vec2(remove_width, 16.0),
                                                )
                                                .tooltip(tr(
                                                    language,
                                                    "Double-click to remove playlist from Yandex",
                                                )),
                                            );
                                            (label_row, remove_row)
                                        },
                                    )
                                    .inner;
                                if label_row.double_clicked() || remove_row.double_clicked() {
                                    delete_target = Some(playlist.clone());
                                    pending_pick = None;
                                    ui.close();
                                } else if label_row.clicked() {
                                    pending_pick = Some(SelectedPlaylist::User {
                                        uid: playlist.uid.clone(),
                                        kind: playlist.kind.clone(),
                                        title: playlist.title.clone(),
                                    });
                                }
                            }
                        } else if loading && playlists.is_empty() {
                            if primary_shown || waves_group_shown || charts_shown || waves_shown {
                                ui.separator();
                            }
                            ui.label(
                                egui::RichText::new(tr(language, "Loading playlists..."))
                                    .weak()
                                    .size(10.0),
                            );
                        } else if no_user_playlists_shown {
                            if primary_shown || waves_group_shown || charts_shown {
                                ui.separator();
                            }
                            ui.label(
                                egui::RichText::new(tr(language, "No user playlists"))
                                    .weak()
                                    .size(10.0),
                            );
                        } else if !primary_shown
                            && !external_shown
                            && !waves_group_shown
                            && !charts_shown
                            && !waves_shown
                            && !dislike_shown
                        {
                            ui.label(
                                egui::RichText::new(tr(language, "No matching playlists"))
                                    .weak()
                                    .size(10.0),
                            );
                        }

                        if dislike_shown {
                            let has_above = primary_shown
                                || waves_group_shown
                                || charts_shown
                                || waves_shown
                                || user_section_shown;
                            if has_above {
                                ui.separator();
                            }
                            let disliked_selected = title == disliked || title == "Disliked";
                            if ui
                                .selectable_label(
                                    disliked_selected,
                                    egui::RichText::new(disliked).size(10.5),
                                )
                                .clicked()
                            {
                                pick = Some(SelectedPlaylist::Disliked);
                                ui.close();
                            }
                        }
                    });
                if truncated && !picker_open {
                    combo.response.on_hover_text(&title);
                }
                refresh_clicked = ui
                    .add(
                        IconButton::new(Icon::Refresh, egui::vec2(24.0, 18.0))
                            .enabled(!loading)
                            .tooltip(tr(language, "Reload Yandex playlists and waves")),
                    )
                    .clicked();
            });
        });
        self.waves_expanded = waves_expanded;
        self.playlist_picker_open = picker_open;
        self.wave_scroll_pending = picker_open && scroll_selected_wave && !scroll_consumed;
        self.playlist_filter = filter;
        if picker_was_open && !picker_open {
            self.pending_playlist_pick = None;
        }
        if let Some(playlist) = delete_target {
            self.pending_playlist_pick = None;
            self.request_playlist_delete(&playlist);
        } else if let Some(pick) = pick {
            self.pending_playlist_pick = None;
            self.playlist_filter.clear();
            self.select_playlist(pick);
        } else if let Some(pick) = pending_pick {
            self.pending_playlist_pick = Some(PendingPlaylistPick {
                playlist: pick,
                deadline: Instant::now() + PLAYLIST_PICK_DELAY,
            });
            ui.ctx().request_repaint_after(PLAYLIST_PICK_DELAY);
        }
        if refresh_clicked {
            self.refresh_playlists();
            self.refresh_waves();
            let playlist = if external_title.is_some() {
                None
            } else {
                self.selected_playlist.clone().or_else(|| {
                    (self.snapshot.source.as_deref() == Some("mywave"))
                        .then_some(SelectedPlaylist::MyWave)
                })
            };
            if let Some(playlist) = playlist {
                let playing = matches!(
                    self.snapshot.status,
                    PlaybackStatus::Playing | PlaybackStatus::Loading
                );
                let autoplay = refresh_playlist_autoplay(&playlist, playing);
                self.send_playlist_command(&playlist, autoplay);
            }
        }
    }
}

pub(super) fn external_queue_title(
    source: Option<&str>,
    queue_title: Option<&str>,
    language: Language,
) -> Option<String> {
    let title = queue_title.map(str::trim).filter(|title| !title.is_empty());
    match source {
        Some("song-list") => Some(match title {
            Some(name) => tr_fmt(language, "MCP playlist: {}", &[name]),
            None => tr(language, "MCP playlist").to_string(),
        }),
        Some("chart") => title.map(str::to_string),
        _ => None,
    }
}

fn playlist_display_title(playlist: &SelectedPlaylist, language: Language) -> String {
    match playlist {
        SelectedPlaylist::MyWave => tr(language, "My Wave").to_string(),
        SelectedPlaylist::Liked => tr(language, "Liked").to_string(),
        SelectedPlaylist::Disliked => tr(language, "Disliked").to_string(),
        SelectedPlaylist::Chart { chart_type, title } => match chart_type.as_str() {
            "russia" => tr(language, "Chart: Russia").to_string(),
            "world" => tr(language, "Chart: World").to_string(),
            _ => title.clone(),
        },
        _ => playlist.title().to_string(),
    }
}

/// Wave playlists fetch an entirely new track list on refresh, so when one is
/// playing, start the fresh wave instead of stopping playback.
pub(super) fn refresh_playlist_autoplay(playlist: &SelectedPlaylist, playing: bool) -> bool {
    playing
        && matches!(
            playlist,
            SelectedPlaylist::MyWave
                | SelectedPlaylist::Wave { .. }
                | SelectedPlaylist::PresetWave { .. }
        )
}

/// Re-selecting the active playlist reloads it in place instead of restarting
/// playback from the first track.
pub(super) fn reselect_reloads_playlist(
    selected: Option<&SelectedPlaylist>,
    playlist: &SelectedPlaylist,
    active: bool,
) -> bool {
    active && selected == Some(playlist)
}

/// Adding a track to the playlist currently selected in the player should refresh it.
pub(super) fn add_targets_selected_playlist(
    selected: Option<&SelectedPlaylist>,
    uid: &str,
    kind: &str,
) -> bool {
    matches!(
        selected,
        Some(SelectedPlaylist::User {
            uid: selected_uid,
            kind: selected_kind,
            ..
        }) if selected_uid == uid && selected_kind == kind
    )
}
