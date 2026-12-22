use super::*;
use super::text::{playlist_matches, track_yandex_id, truncate, wave_by_song_label};

impl RumpApp {
    pub(super) fn reset_playlists(&mut self) {
        self.playlists.clear();
        self.playlists_rx = None;
        self.playlists_loaded = false;
    }

    pub(super) fn fetch_playlists(&mut self) {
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

    pub(super) fn poll_playlists_reply(&mut self) {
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

    pub(super) fn yandex_playlist_title(&self) -> String {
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

    pub(super) fn restore_last_playlist(&mut self) {
        self.restore_pending = false;
        if let Some(playlist) = self.selected_playlist.clone() {
            self.send_playlist_command(&playlist, false);
        }
    }

    pub(super) fn select_playlist(&mut self, playlist: SelectedPlaylist) {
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

    pub(super) fn send_playlist_command(&self, playlist: &SelectedPlaylist, autoplay: bool) {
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

    pub(super) fn start_wave_by_track(&mut self, track: &Track) {
        let Some(track_id) = track_yandex_id(track) else {
            return;
        };
        self.select_playlist(SelectedPlaylist::Wave {
            track_id: track_id.to_string(),
            label: wave_by_song_label(track),
        });
    }

    pub(super) fn logout_yandex(&mut self) {
        self.reset_playlists();
        self.reset_search_tree();
        self.playlists_loaded = true;
        self.selected_playlist = None;
        self.restore_pending = false;
        self.ui_state.set_last_playlist(&self.ui_state_path, None);
        send_cmd(&self.command_tx, "auth_clear", json!({}));
    }

    pub(super) fn yandex_login_ui(&mut self, ui: &mut egui::Ui) {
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

    pub(super) fn yandex_playlist_picker_ui(&mut self, ui: &mut egui::Ui, configured: bool) {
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
}
