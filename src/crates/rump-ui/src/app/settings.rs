use super::*;

impl RumpApp {
    pub(super) fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.show_settings {
            return;
        }
        let viewport_id = egui::ViewportId::from_hash_of("rump_settings_viewport");
        let builder = egui::ViewportBuilder::default()
            .with_title("Rump Settings")
            .with_app_id("rump-settings")
            .with_icon(Arc::new(crate::brand::window_icon()))
            .with_inner_size([620.0, 560.0])
            .with_min_inner_size([420.0, 300.0]);
        let close_requested = ctx.show_viewport_immediate(viewport_id, builder, |ui, class| {
            let close_requested = ui.input(|input| input.viewport().close_requested());
            match class {
                egui::ViewportClass::EmbeddedWindow => {
                    egui::Frame::new()
                        .inner_margin(10.0)
                        .show(ui, |ui| self.settings_ui(ui));
                }
                _ => {
                    egui::CentralPanel::default().show(ui, |ui| self.settings_ui(ui));
                }
            }
            close_requested
        });
        if close_requested {
            self.show_settings = false;
        }
    }

    pub(super) fn settings_ui(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 0.0);
                ui.horizontal(|ui| {
                    let (icon_rect, _) =
                        ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                    paint_icon(
                        ui.painter(),
                        icon_rect.shrink(1.0),
                        Icon::Search,
                        MUTED_COLOR,
                        PANEL_BG,
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings_filter)
                            .hint_text("Search settings")
                            .desired_width(f32::INFINITY)
                            .margin(egui::Margin::symmetric(6, 3)),
                    );
                });
            });
        ui.separator();

        let body_height = ui.available_height().max(80.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
            egui::Frame::new()
                .fill(SETTINGS_SIDEBAR)
                .inner_margin(egui::Margin::symmetric(0, 6))
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.set_min_size(egui::vec2(
                            SETTINGS_SIDEBAR_WIDTH,
                            (body_height - 12.0).max(0.0),
                        ));
                        ui.set_max_width(SETTINGS_SIDEBAR_WIDTH);
                        ui.spacing_mut().item_spacing = egui::vec2(0.0, 1.0);
                        self.settings_sidebar_ui(ui);
                    });
                });
            let (divider_rect, _) =
                ui.allocate_exact_size(egui::vec2(1.0, body_height), egui::Sense::hover());
            ui.painter().rect_filled(divider_rect, 0.0, CARD_STROKE);
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), body_height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                    egui::ScrollArea::vertical()
                        .id_salt("settings_scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            egui::Frame::new()
                                .inner_margin(egui::Margin::symmetric(12, 10))
                                .show(ui, |ui| {
                                    ui.spacing_mut().item_spacing = egui::vec2(4.0, 6.0);
                                    self.settings_content_ui(ui);
                                });
                        });
                },
            );
        });
    }

    pub(super) fn settings_sidebar_ui(&mut self, ui: &mut egui::Ui) {
        let searching = !self.settings_filter.trim().is_empty();
        for tab in SettingsTab::ALL {
            let selected = !searching && self.settings_tab == tab;
            if settings_tab_row(ui, tab.label(), selected).clicked() {
                self.settings_tab = tab;
                self.settings_filter.clear();
            }
        }
    }

    pub(super) fn settings_content_ui(&mut self, ui: &mut egui::Ui) {
        let query = self.settings_filter.trim().to_lowercase();
        let terms: Option<Vec<String>> = if query.is_empty() {
            None
        } else {
            Some(query.split_whitespace().map(str::to_string).collect())
        };

        let Some(terms) = terms.as_deref() else {
            settings_category_title(ui, self.settings_tab.label());
            match self.settings_tab {
                SettingsTab::Interface => self.settings_interface_ui(ui, None),
                SettingsTab::Hotkeys => self.settings_hotkeys_ui(ui, None),
                SettingsTab::Yandex => self.settings_yandex_ui(ui),
            }
            return;
        };

        let mut any = false;
        for tab in SettingsTab::ALL {
            if !self.settings_tab_matches(tab, terms) {
                continue;
            }
            any = true;
            let filter = if terms_match(terms, tab.label()) {
                None
            } else {
                Some(terms)
            };
            settings_category_title(ui, tab.label());
            match tab {
                SettingsTab::Interface => self.settings_interface_ui(ui, filter),
                SettingsTab::Hotkeys => self.settings_hotkeys_ui(ui, filter),
                SettingsTab::Yandex => self.settings_yandex_ui(ui),
            }
            ui.add_space(4.0);
        }
        if !any {
            ui.label(egui::RichText::new("No settings found").weak().size(11.0));
        }
    }

    pub(super) fn settings_tab_matches(&self, tab: SettingsTab, terms: &[String]) -> bool {
        if terms_match(terms, tab.label()) {
            return true;
        }
        match tab {
            SettingsTab::Interface => terms_match(terms, SETTINGS_LANGUAGE_MATCH),
            SettingsTab::Yandex => terms_match(terms, SETTINGS_YANDEX_MATCH),
            SettingsTab::Hotkeys => {
                let in_app = terms_match(terms, SETTINGS_IN_APP_HEADER)
                    || IN_APP_HOTKEYS
                        .iter()
                        .any(|(keys, description)| hotkey_matches(terms, keys, description));
                let global = if self.hotkeys.enabled {
                    let bindings = hotkeys::describe_bindings(&self.hotkeys);
                    let no_bindings = bindings.is_empty();
                    terms_match(terms, SETTINGS_GLOBAL_HEADER)
                        || terms_match(terms, SETTINGS_GLOBAL_NOTE_ENABLED)
                        || (no_bindings && terms_match(terms, SETTINGS_NO_BINDINGS))
                        || bindings
                            .iter()
                            .any(|(description, combo)| hotkey_matches(terms, combo, description))
                } else {
                    terms_match(terms, SETTINGS_GLOBAL_HEADER)
                        || terms_match(terms, SETTINGS_GLOBAL_NOTE_DISABLED)
                };
                in_app || global
            }
        }
    }

    pub(super) fn settings_interface_ui(&mut self, ui: &mut egui::Ui, filter: Option<&[String]>) {
        let show_language = filter.is_none_or(|terms| terms_match(terms, SETTINGS_LANGUAGE_MATCH));
        if show_language {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(4.0, 1.0);
                    ui.label(egui::RichText::new("Language").size(11.5));
                    ui.label(
                        egui::RichText::new("Interface language")
                            .size(9.5)
                            .color(MUTED_COLOR),
                    );
                });
                let mut language = self.ui_state.language;
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    egui::ComboBox::from_id_salt("settings_language")
                        .selected_text(language.label())
                        .show_ui(ui, |ui| {
                            for option in Language::ALL {
                                ui.selectable_value(&mut language, option, option.label());
                            }
                        });
                });
                if language != self.ui_state.language {
                    self.ui_state.set_language(&self.ui_state_path, language);
                }
            });
        }
    }

    pub(super) fn settings_yandex_ui(&mut self, ui: &mut egui::Ui) {
        let configured = self.snapshot.yandex_configured;
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(4.0, 1.0);
                ui.label(egui::RichText::new("Yandex Music").size(11.5));
                let (status, color) = if configured {
                    ("YM connected", OK_COLOR)
                } else {
                    ("Not connected", MUTED_COLOR)
                };
                ui.label(egui::RichText::new(status).size(9.5).color(color));
            });
            if configured {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(egui::Button::new(egui::RichText::new("Log out").size(10.0)).small())
                        .clicked()
                    {
                        self.logout_yandex();
                    }
                });
            }
        });
    }

    pub(super) fn settings_hotkeys_ui(&mut self, ui: &mut egui::Ui, filter: Option<&[String]>) {
        let in_app: Vec<(&str, &str)> = IN_APP_HOTKEYS
            .iter()
            .copied()
            .filter(|(keys, description)| {
                filter.is_none_or(|terms| {
                    terms_match(terms, SETTINGS_IN_APP_HEADER)
                        || hotkey_matches(terms, keys, description)
                })
            })
            .collect();
        if !in_app.is_empty() {
            settings_section_title(ui, SETTINGS_IN_APP_HEADER);
            for (keys, description) in in_app {
                hotkey_setting_row(ui, keys, description);
            }
            ui.add_space(4.0);
        }

        let global_header = filter.is_none_or(|terms| terms_match(terms, SETTINGS_GLOBAL_HEADER));
        if self.hotkeys.enabled {
            let all_bindings = hotkeys::describe_bindings(&self.hotkeys);
            let no_bindings = all_bindings.is_empty();
            let bindings: Vec<(&str, &str)> = if global_header {
                all_bindings.clone()
            } else {
                all_bindings
                    .iter()
                    .copied()
                    .filter(|(description, combo)| {
                        filter.is_none_or(|terms| hotkey_matches(terms, combo, description))
                    })
                    .collect()
            };
            let show_no_bindings = no_bindings
                && (global_header
                    || filter.is_none_or(|terms| terms_match(terms, SETTINGS_NO_BINDINGS)));
            let show_note = global_header
                || filter.is_none_or(|terms| terms_match(terms, SETTINGS_GLOBAL_NOTE_ENABLED));
            if !bindings.is_empty() || show_no_bindings || show_note {
                settings_section_title(ui, SETTINGS_GLOBAL_HEADER);
                if show_no_bindings {
                    ui.label(egui::RichText::new(SETTINGS_NO_BINDINGS).weak().size(10.5));
                }
                for (description, combo) in bindings {
                    hotkey_setting_row(ui, combo, description);
                }
                if show_note {
                    ui.label(
                        egui::RichText::new(SETTINGS_GLOBAL_NOTE_ENABLED)
                            .weak()
                            .small(),
                    );
                }
            }
        } else {
            let show = global_header
                || filter.is_none_or(|terms| terms_match(terms, SETTINGS_GLOBAL_NOTE_DISABLED));
            if show {
                settings_section_title(ui, SETTINGS_GLOBAL_HEADER);
                ui.label(
                    egui::RichText::new(SETTINGS_GLOBAL_NOTE_DISABLED)
                        .weak()
                        .size(10.5),
                );
            }
        }
    }
}

pub(super) fn terms_match(terms: &[String], haystack: &str) -> bool {
    let haystack = haystack.to_lowercase();
    terms.iter().all(|term| haystack.contains(term))
}

pub(super) fn hotkey_matches(terms: &[String], keys: &str, description: &str) -> bool {
    terms_match(terms, &format!("{keys} {description}"))
}

pub(super) fn settings_tab_row(ui: &mut egui::Ui, label: &str, selected: bool) -> egui::Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 24.0), egui::Sense::click());
    let hovered = response.hovered();
    if selected {
        ui.painter().rect_filled(rect, 0.0, ACCENT);
        let bar = egui::Rect::from_min_size(rect.min, egui::vec2(3.0, rect.height()));
        ui.painter().rect_filled(bar, 0.0, LCD_GREEN);
    } else if hovered {
        ui.painter().rect_filled(rect, 0.0, BUTTON_HOVER);
    }
    let color = if selected {
        ROW_SELECTED_TEXT
    } else {
        TEXT_COLOR
    };
    ui.painter().text(
        egui::pos2(rect.left() + 12.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(11.5),
        color,
    );
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(super) fn settings_category_title(ui: &mut egui::Ui, title: &str) {
    ui.add_space(1.0);
    ui.label(
        egui::RichText::new(title)
            .strong()
            .size(13.0)
            .color(TEXT_COLOR),
    );
    ui.add_space(1.0);
}

pub(super) fn settings_section_title(ui: &mut egui::Ui, title: &str) {
    ui.label(
        egui::RichText::new(title)
            .strong()
            .size(10.5)
            .color(MUTED_COLOR),
    );
}

pub(super) fn hotkey_setting_row(ui: &mut egui::Ui, keys: &str, description: &str) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(description).size(11.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            egui::Frame::new()
                .fill(LCD_BG)
                .stroke(egui::Stroke::new(1.0, LCD_BORDER))
                .corner_radius(3)
                .inner_margin(egui::Margin::symmetric(5, 2))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(keys)
                            .monospace()
                            .size(9.5)
                            .color(LCD_GREEN),
                    );
                });
        });
    });
}
