use super::dialogs::{
    context_menu_blocks_pointer, request_artist_context_menu, song_row_interaction,
};
use super::text::{is_current_track, track_display, truncate};
use super::widgets::{
    tree_error_row, tree_expand_button, tree_icon, tree_indent, tree_label_button,
    tree_loading_row, tree_note_row, tree_song_row,
};
use super::*;

impl RumpApp {
    pub(super) fn start_search(&mut self) {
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

    pub(super) fn go_to_artist(&mut self, track: &Track) {
        let Some(id) = track.artist_id.clone() else {
            return;
        };
        let name = track
            .artists
            .first()
            .cloned()
            .unwrap_or_else(|| tr(self.language(), "Unknown artist").to_string());
        self.open_search_entity(SearchResult {
            kind: SearchResultKind::Artist,
            id,
            name,
        });
    }

    pub(super) fn go_to_album(&mut self, track: &Track) {
        let Some(id) = track.album_id.clone() else {
            return;
        };
        let name = track
            .album
            .clone()
            .unwrap_or_else(|| tr(self.language(), "Unknown album").to_string());
        self.open_search_entity(SearchResult {
            kind: SearchResultKind::Album,
            id,
            name,
        });
    }

    fn open_search_entity(&mut self, result: SearchResult) {
        self.tab = Tab::Search;
        self.service = Service::Yandex;
        self.search_rx = None;
        self.searching = false;
        self.search_error = None;
        self.reset_search_tree();
        self.search_query = result.name.clone();
        self.search_tree_initialized = true;
        let id = result.id.clone();
        match result.kind {
            SearchResultKind::Artist => {
                self.search_tree_expanded
                    .insert(SearchNodeKey::GroupArtists);
                self.search_tree_expanded
                    .insert(SearchNodeKey::Artist(id.clone()));
                self.search_results = Some(SearchResponse {
                    catalog: vec![result],
                    tracks: Vec::new(),
                    local: Vec::new(),
                });
                self.request_artist_albums(&id);
            }
            SearchResultKind::Album => {
                self.search_tree_expanded.insert(SearchNodeKey::GroupAlbums);
                self.search_tree_expanded
                    .insert(SearchNodeKey::Album(id.clone()));
                self.search_results = Some(SearchResponse {
                    catalog: vec![result],
                    tracks: Vec::new(),
                    local: Vec::new(),
                });
                self.request_album_tracks(&id);
            }
        }
    }

    pub(super) fn reset_search_tree(&mut self) {
        self.search_generation = self.search_generation.wrapping_add(1);
        self.search_tree_expanded.clear();
        self.search_tree_initialized = false;
        self.artist_albums.clear();
        self.album_tracks.clear();
        self.search_loads.clear();
        self.pending_album_select = None;
        self.selection.clear();
    }

    pub(super) fn poll_search_loads(&mut self) {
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
                                        Err(err) => LoadState::Failed(tr_fmt(
                                            self.language(),
                                            "invalid albums: {}",
                                            &[&err.to_string()],
                                        )),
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
                                    Err(err) => LoadState::Failed(tr_fmt(
                                        self.language(),
                                        "invalid tracks: {}",
                                        &[&err.to_string()],
                                    )),
                                },
                                Err(err) => LoadState::Failed(err),
                            };
                            self.album_tracks.insert(id.clone(), state);
                            if self.pending_album_select.as_deref() == Some(id.as_str()) {
                                if let Some(LoadState::Loaded(tracks)) = self.album_tracks.get(&id)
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
                    let message = tr(self.language(), "request cancelled").to_string();
                    match load.kind {
                        PendingLoadKind::ArtistAlbums(id) => {
                            self.artist_albums.insert(id, LoadState::Failed(message));
                        }
                        PendingLoadKind::AlbumTracks(id) => {
                            self.album_tracks
                                .insert(id.clone(), LoadState::Failed(message));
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

    pub(super) fn request_artist_albums(&mut self, artist_id: &str) {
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

    pub(super) fn request_album_tracks(&mut self, album_id: &str) {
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

    pub(super) fn apply_search_action(&mut self, action: SearchAction) {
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
                    self.selection
                        .select_positions(&SelectionScope::AlbumTracks(id), 0, 0..len);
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

    pub(super) fn ensure_search_groups_expanded(
        &mut self,
        response: &SearchResponse,
        service: Service,
    ) {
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

    pub(super) fn search_tab(&mut self, ui: &mut egui::Ui) {
        let language = self.language();
        let service = self.service;
        let yandex = self.snapshot.yandex_configured;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let width = (ui.available_width() - 26.0).max(80.0);
            let hint = match service {
                Service::Yandex => tr(language, "Search Yandex Music"),
                Service::Local => tr(language, "Search local tracks"),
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
                        .tooltip(tr(language, "Search")),
                )
                .clicked();
            if (enter || clicked) && !self.search_query.trim().is_empty() {
                self.start_search();
            }
        });
        if self.searching {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(11.0));
                ui.label(
                    egui::RichText::new(tr(language, "Searching..."))
                        .weak()
                        .size(10.0),
                );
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
                egui::RichText::new(tr(
                    language,
                    "Yandex Music is not connected. Log in to search.",
                ))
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

    pub(super) fn search_tree_ui(
        &self,
        ui: &mut egui::Ui,
        service: Service,
        response: &SearchResponse,
        actions: &mut Vec<SearchAction>,
        selection: &mut SongSelectionState,
    ) {
        let language = self.language();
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
                    tr(language, "Artists"),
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
                    tr(language, "Albums"),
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
                    tr(language, "Songs"),
                    response.tracks.len(),
                    actions,
                    |ui, actions| {
                        let scope = SelectionScope::SearchSongs;
                        for (index, track) in response.tracks.iter().enumerate() {
                            let label = track_display(track, language);
                            let is_current = is_current_track(self.snapshot.track.as_ref(), track);
                            let is_selected = selection.is_selected(&scope, index);
                            let row = tree_song_row(ui, 1, &label, is_current, is_selected);
                            if song_row_interaction(ui, &row, selection, &scope, index, |p| {
                                response.tracks.get(p).cloned()
                            }) {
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
            ui.label(
                egui::RichText::new(tr(language, "No matches."))
                    .weak()
                    .size(10.5),
            );
        }
    }

    pub(super) fn search_local_group_ui(
        &self,
        ui: &mut egui::Ui,
        response: &SearchResponse,
        actions: &mut Vec<SearchAction>,
        selection: &mut SongSelectionState,
    ) {
        self.search_group_ui(
            ui,
            SearchNodeKey::GroupLocal,
            tr(self.language(), "Local"),
            response.local.len(),
            actions,
            |ui, actions| {
                let scope = SelectionScope::SearchLocal;
                for (index, track) in response.local.iter().enumerate() {
                    let is_current = is_current_track(self.snapshot.track.as_ref(), track);
                    let is_selected = selection.is_selected(&scope, index);
                    let row = tree_song_row(ui, 1, &track.title, is_current, is_selected);
                    if song_row_interaction(ui, &row, selection, &scope, index, |p| {
                        response.local.get(p).cloned()
                    }) {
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

    pub(super) fn search_group_ui(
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
            tree_expand_button(ui, &key, expanded, self.language(), actions);
            tree_icon(ui, Icon::Folder, MUTED_COLOR);
            let text = format!("{label} ({count})");
            if tree_label_button(ui, &text, false, false)
                .on_hover_text(tr(self.language(), "Show/hide results"))
                .clicked()
            {
                actions.push(SearchAction::Toggle(key.clone()));
            }
        });
        if expanded {
            add_children(ui, actions);
        }
    }

    pub(super) fn search_artist_row_ui(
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
            tree_expand_button(ui, &key, expanded, self.language(), actions);
            tree_icon(ui, Icon::Artist, MUTED_COLOR);
            let label = tree_label_button(ui, name, false, false).on_hover_text(tr(
                self.language(),
                "Play artist top tracks\nRight-click for artist actions",
            ));
            if label.secondary_clicked() {
                request_artist_context_menu(ui, &label, id, name);
            }
            if label.clicked() && !context_menu_blocks_pointer(ui.ctx()) {
                actions.push(SearchAction::PlayArtist(id.to_string()));
            }
        });
        if !expanded {
            return;
        }
        match self.artist_albums.get(id) {
            None | Some(LoadState::Loading) => tree_loading_row(ui, depth + 1, self.language()),
            Some(LoadState::Failed(err)) => tree_error_row(ui, depth + 1, err),
            Some(LoadState::Loaded(albums)) => {
                if albums.is_empty() {
                    tree_note_row(ui, depth + 1, tr(self.language(), "No albums"));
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

    pub(super) fn search_album_row_ui(
        &self,
        ui: &mut egui::Ui,
        id: &str,
        title: &str,
        depth: usize,
        actions: &mut Vec<SearchAction>,
        selection: &mut SongSelectionState,
    ) {
        let language = self.language();
        let key = SearchNodeKey::Album(id.to_string());
        let expanded = self.search_tree_expanded.contains(&key);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(2.0, 1.0);
            tree_indent(ui, depth);
            tree_expand_button(ui, &key, expanded, self.language(), actions);
            tree_icon(ui, Icon::Album, MUTED_COLOR);
            let label = tree_label_button(ui, title, false, false).on_hover_text(tr(
                self.language(),
                "Play album (Shift+click selects all songs)",
            ));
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
            None | Some(LoadState::Loading) => tree_loading_row(ui, depth + 1, self.language()),
            Some(LoadState::Failed(err)) => tree_error_row(ui, depth + 1, err),
            Some(LoadState::Loaded(tracks)) => {
                if tracks.is_empty() {
                    tree_note_row(ui, depth + 1, tr(self.language(), "No tracks"));
                } else {
                    let scope = SelectionScope::AlbumTracks(id.to_string());
                    for (index, track) in tracks.iter().enumerate() {
                        let label = track_display(track, language);
                        let is_current = is_current_track(self.snapshot.track.as_ref(), track);
                        let is_selected = selection.is_selected(&scope, index);
                        let row = tree_song_row(ui, depth + 1, &label, is_current, is_selected);
                        if song_row_interaction(ui, &row, selection, &scope, index, |p| {
                            tracks.get(p).cloned()
                        }) {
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
}

pub(super) fn track_matches_service(track: &Track, service: Service) -> bool {
    match service {
        Service::Local => matches!(track.source, TrackSource::Local { .. }),
        Service::Yandex => matches!(
            track.source,
            TrackSource::Yandex { .. } | TrackSource::Unavailable
        ),
    }
}

pub(super) fn service_tabs_ui(
    ui: &mut egui::Ui,
    current: Service,
    yandex_configured: bool,
    language: Language,
) -> Option<Service> {
    let mut requested = None;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for (service, label) in [
            (Service::Yandex, tr(language, "Yandex")),
            (Service::Local, tr(language, "Local")),
        ] {
            let response = ui.add(
                egui::Button::new(egui::RichText::new(label).size(10.0))
                    .selected(current == service)
                    .small(),
            );
            let response = if service == Service::Yandex {
                if yandex_configured {
                    response.on_hover_text(tr(language, "YM connected"))
                } else {
                    response.on_hover_text(tr(language, "Yandex Music is not connected"))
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
