use super::*;
use crate::visualizer::{
    MilkPaletteId, MilkPreset, VizBandwidth, VizColoring, VizEngine, VizFalloff, VizMode,
    VizOscStyle, VizPaletteId,
};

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
                SettingsTab::Playing => self.settings_playing_ui(ui, None),
                SettingsTab::Visualizer => self.settings_visualizer_ui(ui, None),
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
                SettingsTab::Playing => self.settings_playing_ui(ui, filter),
                SettingsTab::Visualizer => self.settings_visualizer_ui(ui, filter),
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
            SettingsTab::Playing => terms_match(terms, SETTINGS_PLAYING_MATCH),
            SettingsTab::Visualizer => terms_match(terms, SETTINGS_VISUALIZER_MATCH),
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

    pub(super) fn settings_playing_ui(&mut self, ui: &mut egui::Ui, filter: Option<&[String]>) {
        let visible = filter.is_none_or(|terms| terms_match(terms, SETTINGS_PLAYING_MATCH));
        if !visible {
            return;
        }
        let options = [(true, "On"), (false, "Off")];
        if let Some(value) = settings_choice_row(
            ui,
            "settings_remember_last_played",
            "Remember last played song",
            "Restore the song and playback position from your playlist on startup",
            self.snapshot.remember_last_played,
            &options,
        ) {
            send_cmd(
                &self.command_tx,
                "remember_last_played",
                json!({ "enabled": value }),
            );
        }
    }

    pub(super) fn settings_visualizer_ui(&mut self, ui: &mut egui::Ui, filter: Option<&[String]>) {
        let mut visualizer = self.ui_state.visualizer.clone();
        let visible = |needle: &str| filter.is_none_or(|terms| terms_match(terms, needle));

        if visible("Visualizer engine style Milkdrop Winamp Rump choose Random") {
            let mut options: Vec<(VizEngine, &'static str)> = VizEngine::ALL
                .iter()
                .map(|engine| (*engine, engine.label()))
                .collect();
            options.push((VizEngine::Random, VizEngine::Random.label()));
            if let Some(value) = settings_choice_row(
                ui,
                "settings_viz_engine",
                "Visualizer",
                visualizer.engine.description(),
                visualizer.engine,
                &options,
            ) {
                visualizer.engine = value;
            }
        }

        if visible(
            "Frame rate FPS frames per second animation refresh rate CPU speed Widget Window",
        ) {
            let options = [
                (12u32, "12 fps"),
                (15, "15 fps"),
                (24, "24 fps"),
                (30, "30 fps"),
                (60, "60 fps"),
            ];
            if let Some(value) = settings_choice_row(
                ui,
                "settings_viz_fps_widget",
                "Widget frame rate",
                "Animation rate in the main visualizer widget",
                visualizer.fps_widget,
                &options,
            ) {
                visualizer.fps_widget = value;
            }
            if let Some(value) = settings_choice_row(
                ui,
                "settings_viz_fps_window",
                "Window frame rate",
                "Animation rate in the detached visualizer window",
                visualizer.fps_window,
                &options,
            ) {
                visualizer.fps_window = value;
            }
        }

        let show_milk_preset = visible(
            "Milkdrop preset animation Plasma Vortex Kaleido Static Reaction Ooze Tides Pond Curve Drag Orbs Glow Matrix Fractal Random",
        );
        let show_milk_palette = visible(
            "Milkdrop colors scheme palette Aurora Rainbow Fire Ocean Neon Mono Sunset Random",
        );
        if show_milk_preset || show_milk_palette {
            ui.add_space(4.0);
            settings_section_title(ui, "Milkdrop visualizer");
        }
        if show_milk_preset {
            let mut options: Vec<(MilkPreset, &'static str)> = MilkPreset::ALL
                .iter()
                .map(|preset| (*preset, preset.label()))
                .collect();
            options.push((MilkPreset::Random, MilkPreset::Random.label()));
            if let Some(value) = settings_choice_row(
                ui,
                "settings_viz_milk_preset",
                "Preset",
                visualizer.milk_preset.description(),
                visualizer.milk_preset,
                &options,
            ) {
                visualizer.milk_preset = value;
            }
        }
        if show_milk_palette {
            let mut options: Vec<(MilkPaletteId, &'static str)> = MilkPaletteId::ALL
                .iter()
                .map(|palette| (*palette, palette.label()))
                .collect();
            options.push((MilkPaletteId::Random, MilkPaletteId::Random.label()));
            let subtitle = if visualizer.milk_palette == MilkPaletteId::Random {
                "New random color scheme on every new track"
            } else {
                "Animated palette ramp for Milkdrop presets"
            };
            if let Some(value) = settings_choice_row(
                ui,
                "settings_viz_milk_palette",
                "Color scheme",
                subtitle,
                visualizer.milk_palette,
                &options,
            ) {
                visualizer.milk_palette = value;
            }
        }

        let show_mode = visible("Mode Spectrum Oscilloscope Off display Random");
        let show_palette =
            visible("Palette colors theme Classic Fire Ice Neon Matrix Amber Mono Sunset Random");
        let show_coloring = visible("Bar style coloring Normal Fire Line Random");
        let show_bandwidth = visible("Bandwidth Wide Thin bars width Random");
        let show_peaks = visible("Peak markers dots peaks falling");
        let show_osc_style = visible("Oscilloscope trace style Lines Solid Dots waveform Random");
        let show_falloff = visible("Analyzer falloff speed bar decay animation");
        let show_peak_falloff = visible("Peak falloff speed marker decay animation");
        let any_winamp = show_mode
            || show_palette
            || show_coloring
            || show_bandwidth
            || show_peaks
            || show_osc_style
            || show_falloff
            || show_peak_falloff;
        if any_winamp {
            ui.add_space(4.0);
            settings_section_title(ui, "Winamp visualizer");
        }
        if show_mode {
            let mut options: Vec<(VizMode, &'static str)> = VizMode::ALL
                .iter()
                .map(|mode| (*mode, mode.label()))
                .collect();
            options.push((VizMode::Random, VizMode::Random.label()));
            if let Some(value) = settings_choice_row(
                ui,
                "settings_viz_mode",
                "Mode",
                "Spectrum analyzer, oscilloscope, or off",
                visualizer.mode,
                &options,
            ) {
                visualizer.mode = value;
            }
        }
        if show_palette {
            let mut options: Vec<(VizPaletteId, &'static str)> = VizPaletteId::ALL
                .iter()
                .map(|palette| (*palette, palette.label()))
                .collect();
            options.push((VizPaletteId::Random, VizPaletteId::Random.label()));
            if let Some(value) = settings_choice_row(
                ui,
                "settings_viz_palette",
                "Color palette",
                "LED colors for bars, scope, and peaks",
                visualizer.palette,
                &options,
            ) {
                visualizer.palette = value;
            }
        }
        if show_coloring {
            let mut options: Vec<(VizColoring, &'static str)> = VizColoring::ALL
                .iter()
                .map(|coloring| (*coloring, coloring.label()))
                .collect();
            options.push((VizColoring::Random, VizColoring::Random.label()));
            if let Some(value) = settings_choice_row(
                ui,
                "settings_viz_coloring",
                "Bar style",
                "Classic gradient, hot fire tips, or thin lines",
                visualizer.coloring,
                &options,
            ) {
                visualizer.coloring = value;
            }
        }
        if show_bandwidth {
            let mut options: Vec<(VizBandwidth, &'static str)> = VizBandwidth::ALL
                .iter()
                .map(|bandwidth| (*bandwidth, bandwidth.label()))
                .collect();
            options.push((VizBandwidth::Random, VizBandwidth::Random.label()));
            if let Some(value) = settings_choice_row(
                ui,
                "settings_viz_bandwidth",
                "Bandwidth",
                "Wide chunky bars or thin individual bars",
                visualizer.bandwidth,
                &options,
            ) {
                visualizer.bandwidth = value;
            }
        }
        if show_peaks {
            let options = [(true, "On"), (false, "Off")];
            if let Some(value) = settings_choice_row(
                ui,
                "settings_viz_peaks",
                "Peak markers",
                "Falling peak dots above each bar",
                visualizer.peaks,
                &options,
            ) {
                visualizer.peaks = value;
            }
        }
        if show_osc_style {
            let mut options: Vec<(VizOscStyle, &'static str)> = VizOscStyle::ALL
                .iter()
                .map(|style| (*style, style.label()))
                .collect();
            options.push((VizOscStyle::Random, VizOscStyle::Random.label()));
            if let Some(value) = settings_choice_row(
                ui,
                "settings_viz_osc_style",
                "Oscilloscope trace",
                "Connected lines, solid fill, or dots",
                visualizer.osc_style,
                &options,
            ) {
                visualizer.osc_style = value;
            }
        }
        if show_falloff {
            let options: Vec<(VizFalloff, &'static str)> = VizFalloff::ALL
                .iter()
                .map(|falloff| (*falloff, falloff.label()))
                .collect();
            if let Some(value) = settings_choice_row(
                ui,
                "settings_viz_falloff",
                "Analyzer falloff",
                "How quickly spectrum bars fall",
                visualizer.falloff,
                &options,
            ) {
                visualizer.falloff = value;
            }
        }
        if show_peak_falloff {
            let options: Vec<(VizFalloff, &'static str)> = VizFalloff::ALL
                .iter()
                .map(|falloff| (*falloff, falloff.label()))
                .collect();
            if let Some(value) = settings_choice_row(
                ui,
                "settings_viz_peak_falloff",
                "Peak falloff",
                "How quickly peak markers drop",
                visualizer.peak_falloff,
                &options,
            ) {
                visualizer.peak_falloff = value;
            }
        }
        if visible("Random new track song shuffle") {
            ui.add_space(2.0);
            ui.label(
                egui::RichText::new("Tip: values set to Random are re-picked on every new track.")
                    .weak()
                    .small(),
            );
        }

        if visualizer != self.ui_state.visualizer {
            self.ui_state
                .set_visualizer(&self.ui_state_path, visualizer);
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

fn settings_choice_row<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id_salt: &str,
    title: &str,
    subtitle: &str,
    current: T,
    options: &[(T, &'static str)],
) -> Option<T> {
    let mut selected = current;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(4.0, 1.0);
            ui.label(egui::RichText::new(title).size(11.5));
            if !subtitle.is_empty() {
                ui.label(egui::RichText::new(subtitle).size(9.5).color(MUTED_COLOR));
            }
        });
        let selected_label = options
            .iter()
            .find(|(value, _)| *value == current)
            .map(|(_, label)| *label)
            .unwrap_or_default();
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            egui::ComboBox::from_id_salt(id_salt)
                .selected_text(selected_label)
                .show_ui(ui, |ui| {
                    for &(value, label) in options {
                        ui.selectable_value(&mut selected, value, label);
                    }
                });
        });
    });
    (selected != current).then_some(selected)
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
