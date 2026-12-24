use super::text::{playlist_matches, track_display, track_yandex_id, truncate, truncate_to_width};
use super::*;

impl RumpApp {
    pub(super) fn open_add_to_playlist(&mut self, tracks: &[Track]) {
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

    pub(super) fn poll_add_to_playlist(&mut self) {
        let polled = self
            .add_to_playlist
            .as_ref()
            .and_then(|dialog| dialog.pending.as_ref())
            .and_then(|(_, rx)| match rx.try_recv() {
                Ok(reply) => Some(Ok(reply)),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    Some(Err(
                        tr(self.language(), "playlist worker stopped").to_string()
                    ))
                }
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
            Ok(Err(err)) => {
                let action = match &pending {
                    AddToPlaylistPending::Add { .. } => {
                        tr(self.language(), "Failed to add to playlist")
                    }
                    AddToPlaylistPending::Create => {
                        tr(self.language(), "Failed to create playlist")
                    }
                };
                Err(format!("{action}: {err}"))
            }
            Err(err) => Err(err),
        };
        match outcome {
            Ok(created) => {
                if let Some(playlist) = created {
                    if let Some(existing) = self.playlists.iter_mut().find(|existing| {
                        existing.uid == playlist.uid && existing.kind == playlist.kind
                    }) {
                        existing.title = playlist.title;
                    } else {
                        self.playlists.insert(0, playlist);
                    }
                    self.playlists_loaded = true;
                }
                if let AddToPlaylistPending::Add { uid, kind } = &pending {
                    self.reload_edited_playlist(uid, kind);
                }
                if pending == AddToPlaylistPending::Create {
                    self.refresh_playlists();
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

    pub(super) fn add_to_playlist_window(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.add_to_playlist.take() else {
            return;
        };
        let language = self.language();
        let playlists = self.playlists.clone();
        let loading = self.playlists_rx.is_some();
        let tx = self.command_tx.clone();
        let mut open = true;
        let mut cancel_clicked = false;
        let mut requested: Option<PlaylistDialogAction> = None;
        egui::Window::new(tr(language, "Add to playlist"))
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
                    truncate(&track_display(&dialog.tracks[0], language), 48)
                } else {
                    tr_fmt(language, "{} songs", &[&dialog.tracks.len().to_string()])
                };
                ui.label(egui::RichText::new(heading).size(11.0).strong());
                ui.label(
                    egui::RichText::new(tr(language, "Choose a playlist:"))
                        .weak()
                        .size(10.0),
                );
                let busy = dialog.pending.is_some();
                if !playlists.is_empty() {
                    ui.add_enabled(
                        !busy,
                        egui::TextEdit::singleline(&mut dialog.filter)
                            .hint_text(tr(language, "Filter playlists"))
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
                                    egui::RichText::new(tr(language, "Loading playlists..."))
                                        .weak()
                                        .size(10.0),
                                );
                            });
                        } else if playlists.is_empty() {
                            ui.label(
                                egui::RichText::new(tr(language, "No user playlists yet."))
                                    .weak()
                                    .size(10.0),
                            );
                        } else if matching.is_empty() {
                            ui.label(
                                egui::RichText::new(tr(language, "No matching playlists."))
                                    .weak()
                                    .size(10.0),
                            );
                        } else {
                            let label_font = egui::FontId::proportional(10.5);
                            for playlist in matching {
                                let label = truncate_to_width(
                                    ui,
                                    &playlist.title,
                                    &label_font,
                                    (row_width - 12.0).max(40.0),
                                );
                                let label = egui::RichText::new(label).size(10.5);
                                if ui
                                    .add_enabled(
                                        !busy,
                                        egui::Button::new(label)
                                            .min_size(egui::vec2(row_width, 19.0))
                                            .small()
                                            .truncate(),
                                    )
                                    .on_hover_text(&playlist.title)
                                    .clicked()
                                {
                                    requested = Some(PlaylistDialogAction::Add(playlist.clone()));
                                }
                            }
                        }
                    });
                ui.separator();
                ui.label(
                    egui::RichText::new(tr(language, "Create new playlist"))
                        .weak()
                        .size(10.0),
                );
                let edit = ui.add_enabled(
                    !busy,
                    egui::TextEdit::singleline(&mut dialog.new_title)
                        .hint_text(tr(language, "Playlist name"))
                        .desired_width(f32::INFINITY)
                        .font(egui::TextStyle::Small),
                );
                let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let can_create = !busy && !dialog.new_title.trim().is_empty();
                let create_clicked = ui
                    .add_enabled(
                        can_create,
                        egui::Button::new(
                            egui::RichText::new(tr(language, "Create and add")).size(10.5),
                        )
                        .small(),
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
                        let text = match dialog.pending.as_ref().map(|(kind, _)| kind) {
                            Some(AddToPlaylistPending::Create) => {
                                tr(language, "Creating playlist...")
                            }
                            _ => tr(language, "Adding to playlist..."),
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
                        egui::Button::new(egui::RichText::new(tr(language, "Cancel")).size(10.5))
                            .small(),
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
                dialog.pending = Some((
                    AddToPlaylistPending::Add {
                        uid: playlist.uid.clone(),
                        kind: playlist.kind.clone(),
                    },
                    reply_rx,
                ));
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
}

pub(super) fn song_context_menu_id() -> egui::Id {
    egui::Id::unique("rump_song_context_menu_state")
}

pub(super) fn request_song_context_menu(
    ui: &egui::Ui,
    response: &egui::Response,
    tracks: Vec<Track>,
) {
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
pub(super) fn song_row_interaction(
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
        let tracks: Vec<Track> = positions.into_iter().filter_map(&track_at).collect();
        request_song_context_menu(ui, row, tracks);
    }
    activate
}

pub(super) fn song_context_menu_blocks_pointer(ctx: &egui::Context) -> bool {
    ctx.data(|data| {
        data.get_temp::<SongContextMenuState>(song_context_menu_id())
            .is_some()
    })
}

pub(super) fn artist_context_menu_blocks_pointer(ctx: &egui::Context) -> bool {
    ctx.data(|data| {
        data.get_temp::<ArtistContextMenuState>(artist_context_menu_id())
            .is_some()
    })
}

pub(super) fn context_menu_blocks_pointer(ctx: &egui::Context) -> bool {
    song_context_menu_blocks_pointer(ctx) || artist_context_menu_blocks_pointer(ctx)
}

pub(super) fn song_row_clicked(ctx: &egui::Context, response: &egui::Response) -> bool {
    response.clicked() && !context_menu_blocks_pointer(ctx)
}

struct ContextMenuRender {
    item_rects: Vec<egui::Rect>,
    clicked_item: Option<usize>,
    close: bool,
}

fn context_menu_render_ui(
    ctx: &egui::Context,
    area_id: egui::Id,
    pos: egui::Pos2,
    items: &[(&str, bool)],
    had_item_rects: bool,
) -> ContextMenuRender {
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
    let items_height =
        item_height * items.len() as f32 + item_gap * items.len().saturating_sub(1) as f32;
    let panel_size = egui::vec2(
        item_width + panel_pad.x * 2.0,
        panel_pad.y * 2.0 + items_height,
    );

    let screen = ctx.content_rect();
    let mut pos = pos;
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
    let mut clicked_item: Option<usize> = None;
    egui::Area::new(area_id)
        .order(egui::Order::Tooltip)
        .fixed_pos(pos)
        .interactable(true)
        .sense(egui::Sense::hover())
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
            for (index, (label, enabled)) in items.iter().enumerate() {
                let item_rect = egui::Rect::from_min_size(
                    egui::pos2(
                        rect.left() + panel_pad.x,
                        rect.top() + panel_pad.y + index as f32 * (item_height + item_gap),
                    ),
                    egui::vec2(item_width, item_height),
                );
                item_rects.push(item_rect);
                let hovered = *enabled && hover_pos.is_some_and(|p| item_rect.contains(p));
                if hovered {
                    painter.rect_filled(item_rect, 2.0, BUTTON_HOVER);
                }
                let color = if !*enabled {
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
                if *enabled && primary_clicked && pointer.is_some_and(|p| item_rect.contains(p)) {
                    clicked_item = Some(index);
                }
            }
        });

    let over_item = pointer.is_some_and(|p| item_rects.iter().any(|rect| rect.contains(p)));
    let close = !over_item && (primary_released || (secondary_clicked && had_item_rects));
    ContextMenuRender {
        item_rects,
        clicked_item,
        close,
    }
}

/// Draws the app-owned song context menu. Its items are hit-tested manually,
/// while the interactable area keeps hover and clicks from passing through to
/// widgets underneath.
pub(super) fn song_context_menu_ui(
    ctx: &egui::Context,
    disliked_track_ids: &[String],
    language: Language,
) -> Option<(SongContextMenuAction, Vec<Track>)> {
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
    let any_disliked = state.tracks.iter().any(|track| {
        track_yandex_id(track)
            .is_some_and(|id| disliked_track_ids.iter().any(|disliked| disliked == id))
    });
    let single = state.tracks.len() == 1;
    let mut items = vec![
        (
            tr(language, "Add to the playlist"),
            SongContextMenuAction::AddToPlaylist,
        ),
        (
            tr(language, "Wave by the song"),
            SongContextMenuAction::Wave,
        ),
        (
            tr(language, "Go to Artist"),
            SongContextMenuAction::GoToArtist,
        ),
        (
            tr(language, "Go to Album"),
            SongContextMenuAction::GoToAlbum,
        ),
    ];
    if any_disliked {
        items.push((
            tr(language, "Remove from dislike playlist"),
            SongContextMenuAction::RemoveFromDisliked,
        ));
    }
    let item_enabled = |action: SongContextMenuAction| match action {
        SongContextMenuAction::AddToPlaylist => all_yandex,
        SongContextMenuAction::Wave => all_yandex && single,
        SongContextMenuAction::GoToArtist => single && state.tracks[0].artist_id.is_some(),
        SongContextMenuAction::GoToAlbum => single && state.tracks[0].album_id.is_some(),
        SongContextMenuAction::RemoveFromDisliked => any_disliked,
    };
    let render_items: Vec<(&str, bool)> = items
        .iter()
        .map(|(label, action)| (*label, item_enabled(*action)))
        .collect();
    let render = context_menu_render_ui(
        ctx,
        egui::Id::unique("rump_song_context_menu_area"),
        state.pos,
        &render_items,
        !state.item_rects.is_empty(),
    );
    if let Some(index) = render.clicked_item {
        ctx.data_mut(|data| data.remove::<SongContextMenuState>(song_context_menu_id()));
        return Some((items[index].1, state.tracks.clone()));
    }
    if render.close {
        ctx.data_mut(|data| data.remove::<SongContextMenuState>(song_context_menu_id()));
        return None;
    }
    state.item_rects = render.item_rects;
    ctx.data_mut(|data| data.insert_temp(song_context_menu_id(), state));
    None
}

pub(super) fn artist_context_menu_id() -> egui::Id {
    egui::Id::unique("rump_artist_context_menu_state")
}

pub(super) fn request_artist_context_menu(
    ui: &egui::Ui,
    response: &egui::Response,
    artist_id: &str,
    artist_name: &str,
) {
    if !response.secondary_clicked() || artist_id.trim().is_empty() {
        return;
    }
    let pos = response
        .interact_pointer_pos()
        .or_else(|| ui.input(|i| i.pointer.hover_pos()))
        .unwrap_or_else(|| response.rect.left_bottom());
    ui.ctx().data_mut(|data| {
        data.insert_temp(
            artist_context_menu_id(),
            ArtistContextMenuState {
                artist_id: artist_id.to_string(),
                artist_name: artist_name.to_string(),
                pos,
                item_rects: Vec::new(),
            },
        );
    });
}

pub(super) fn artist_context_menu_ui(
    ctx: &egui::Context,
    language: Language,
) -> Option<(ArtistContextMenuAction, String, String)> {
    let mut state =
        ctx.data(|data| data.get_temp::<ArtistContextMenuState>(artist_context_menu_id()))?;
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        ctx.data_mut(|data| data.remove::<ArtistContextMenuState>(artist_context_menu_id()));
        return None;
    }
    let items = [
        (
            tr(language, "Wave by the artist"),
            ArtistContextMenuAction::Wave,
        ),
        (
            tr(language, "Like the artist"),
            ArtistContextMenuAction::Like,
        ),
        (
            tr(language, "Dislike the artist"),
            ArtistContextMenuAction::Dislike,
        ),
    ];
    let render_items: Vec<(&str, bool)> = items.iter().map(|(label, _)| (*label, true)).collect();
    let render = context_menu_render_ui(
        ctx,
        egui::Id::unique("rump_artist_context_menu_area"),
        state.pos,
        &render_items,
        !state.item_rects.is_empty(),
    );
    if let Some(index) = render.clicked_item {
        ctx.data_mut(|data| data.remove::<ArtistContextMenuState>(artist_context_menu_id()));
        return Some((
            items[index].1,
            state.artist_id.clone(),
            state.artist_name.clone(),
        ));
    }
    if render.close {
        ctx.data_mut(|data| data.remove::<ArtistContextMenuState>(artist_context_menu_id()));
        return None;
    }
    state.item_rects = render.item_rects;
    ctx.data_mut(|data| data.insert_temp(artist_context_menu_id(), state));
    None
}
