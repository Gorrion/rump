use super::text::{playlist_matches, track_yandex_id, truncate_to_width, wave_by_song_label};
use super::*;

impl RumpApp {
    pub(super) fn reset_playlists(&mut self) {
        self.playlists.clear();
        self.playlists_rx = None;
        self.playlists_loaded = false;
        self.playlists_refresh_pending = false;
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
                    Some(Err("playlists worker stopped".to_string()))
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
            Some("disliked") => "Disliked".to_string(),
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
        let active = matches!(
            self.snapshot.status,
            PlaybackStatus::Playing | PlaybackStatus::Paused | PlaybackStatus::Loading
        );
        if reselect_reloads_playlist(self.selected_playlist.as_ref(), &playlist, active) {
            // Re-selecting the active playlist reloads it without restarting playback;
            // the engine keeps the current track when it is still in the refreshed list.
            self.refresh_playlists();
            self.send_playlist_command(&playlist, false);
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
                let label_font = egui::FontId::proportional(10.5);
                let selected_label =
                    truncate_to_width(ui, &title, &label_font, (combo_width - 28.0).max(20.0));
                egui::ComboBox::from_id_salt("yandex_playlist")
                    .width(combo_width)
                    .truncate()
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .selected_text(egui::RichText::new(selected_label).size(10.5))
                    .show_ui(ui, |ui| {
                        let item_width = (ui.available_width() - 14.0).max(40.0);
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
                                        egui::RichText::new(truncate_to_width(
                                            ui,
                                            &wave.label,
                                            &label_font,
                                            item_width,
                                        ))
                                        .size(10.5),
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
                        let dislike_shown = playlist_matches("Disliked", &query);
                        let user_section_shown = !matching.is_empty()
                            || (loading && playlists.is_empty())
                            || (playlists.is_empty() && query.is_empty() && !waves_shown);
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
                                        egui::RichText::new(truncate_to_width(
                                            ui,
                                            &playlist.title,
                                            &label_font,
                                            item_width,
                                        ))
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
                        } else if !primary_shown && !charts_shown && !waves_shown && !dislike_shown
                        {
                            ui.label(
                                egui::RichText::new("No matching playlists")
                                    .weak()
                                    .size(10.0),
                            );
                        }

                        if dislike_shown {
                            let has_above =
                                primary_shown || charts_shown || waves_shown || user_section_shown;
                            if has_above {
                                ui.separator();
                            }
                            let disliked_selected = title == "Disliked";
                            if ui
                                .selectable_label(
                                    disliked_selected,
                                    egui::RichText::new("Disliked").size(10.5),
                                )
                                .clicked()
                            {
                                pick = Some(SelectedPlaylist::Disliked);
                                ui.close();
                            }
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
            self.refresh_playlists();
            if let Some(playlist) = self.selected_playlist.clone()
                && reloads_playlist_on_refresh(&playlist)
            {
                self.send_playlist_command(&playlist, false);
            }
        }
    }
}

/// My Wave is a live radio; refreshing it would replace the stream, so only the
/// playlist list is refreshed for it.
pub(super) fn reloads_playlist_on_refresh(playlist: &SelectedPlaylist) -> bool {
    !matches!(playlist, SelectedPlaylist::MyWave)
}

/// Re-selecting the active playlist reloads it in place instead of restarting
/// playback from the first track.
pub(super) fn reselect_reloads_playlist(
    selected: Option<&SelectedPlaylist>,
    playlist: &SelectedPlaylist,
    active: bool,
) -> bool {
    active && selected == Some(playlist) && reloads_playlist_on_refresh(playlist)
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
