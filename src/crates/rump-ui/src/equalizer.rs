//! Winamp-style 10-band graphic equalizer widget.

use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2,
};
use rump_core::{
    EQUALIZER_BAND_COUNT, EQUALIZER_BAND_FREQS, EQUALIZER_GAIN_MAX_DB, EQUALIZER_GAIN_MIN_DB,
    EqualizerSettings,
};

use crate::i18n::{tr, tr_fmt};
use crate::prefs::Language;
use crate::theme::*;

const SLIDER_AREA_HEIGHT: f32 = 92.0;
const HANDLE_HEIGHT: f32 = 6.0;
const VALUE_FONT_SIZE: f32 = 8.0;
const LABEL_FONT_SIZE: f32 = 8.0;

/// Result of one equalizer widget frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EqUiResult {
    /// The user changed enabled state, preamp, bands, or picked a preset.
    pub changed: bool,
    /// A slider is currently being dragged (used to throttle IPC sends).
    pub dragging: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EqPreset {
    Flat,
    Rock,
    Pop,
    Jazz,
    Classical,
    Dance,
    Bass,
    Treble,
}

impl EqPreset {
    pub const ALL: [EqPreset; 8] = [
        Self::Flat,
        Self::Rock,
        Self::Pop,
        Self::Jazz,
        Self::Classical,
        Self::Dance,
        Self::Bass,
        Self::Treble,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Flat => "Flat",
            Self::Rock => "Rock",
            Self::Pop => "Pop",
            Self::Jazz => "Jazz",
            Self::Classical => "Classical",
            Self::Dance => "Dance",
            Self::Bass => "Bass",
            Self::Treble => "Treble",
        }
    }

    pub fn preamp_db(self) -> f32 {
        match self {
            // Leave a little headroom on heavily boosted curves.
            Self::Bass | Self::Dance => -2.0,
            _ => 0.0,
        }
    }

    /// Winamp-like 10-band curves in dB (60 Hz .. 16 kHz).
    pub fn bands(self) -> [f32; EQUALIZER_BAND_COUNT] {
        match self {
            Self::Flat => [0.0; EQUALIZER_BAND_COUNT],
            Self::Rock => [5.0, 4.0, 3.0, 1.5, -1.0, -1.5, 0.5, 2.5, 3.5, 4.0],
            Self::Pop => [-1.0, 2.0, 4.0, 4.5, 3.0, 0.0, -1.5, -1.5, -1.0, -1.0],
            Self::Jazz => [3.5, 2.5, 1.0, 2.0, -1.5, -1.5, 0.0, 1.5, 2.5, 3.0],
            Self::Classical => [4.0, 3.0, 2.0, 1.5, -1.0, -1.0, 0.0, 1.5, 2.5, 3.5],
            Self::Dance => [5.5, 4.5, 2.5, 0.0, 0.0, -2.0, 3.0, 4.0, 4.5, 4.0],
            Self::Bass => [8.0, 6.0, 4.0, 2.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0],
            Self::Treble => [-1.0, -0.5, 0.0, 0.5, 1.0, 2.5, 4.5, 6.0, 6.5, 7.0],
        }
    }
}

/// Apply a preset curve, keeping the current enabled flag.
pub fn apply_preset(settings: &mut EqualizerSettings, preset: EqPreset) {
    settings.preamp_db = preset.preamp_db();
    settings.bands = preset.bands().to_vec();
    *settings = settings.clone().clamped();
}

/// Return the preset matching the current gains, if any.
pub fn current_preset(settings: &EqualizerSettings) -> Option<EqPreset> {
    let matches = |a: f32, b: f32| (a - b).abs() < 0.05;
    EqPreset::ALL.into_iter().find(|&preset| {
        matches(settings.preamp_db, preset.preamp_db())
            && (0..EQUALIZER_BAND_COUNT).all(|index| {
                let band = settings.bands.get(index).copied().unwrap_or(0.0);
                matches(band, preset.bands()[index])
            })
    })
}

/// Compact dB label, e.g. `+3`, `-2.5`, `0`.
pub fn format_db(value: f32) -> String {
    let value = if value.is_finite() { value } else { 0.0 };
    let rounded = (value * 10.0).round() / 10.0;
    if rounded.fract().abs() < 0.05 {
        let int = rounded.round() as i32;
        if int == 0 {
            "0".to_string()
        } else {
            format!("{int:+}")
        }
    } else {
        format!("{rounded:+.1}")
    }
}

/// Short frequency label (60, 170, 310, 600, 1K, 3K, 6K, 12K, 14K, 16K).
pub fn short_freq_label(freq: f32) -> String {
    if freq >= 1000.0 {
        let k = freq / 1000.0;
        if (k - k.round()).abs() < 0.05 {
            format!("{}K", k.round() as i32)
        } else {
            format!("{k:.1}K")
        }
    } else {
        format!("{}", freq.round() as i32)
    }
}

fn normalize(settings: &mut EqualizerSettings) {
    if settings.bands.len() != EQUALIZER_BAND_COUNT {
        settings.bands.resize(EQUALIZER_BAND_COUNT, 0.0);
    }
    if !settings.preamp_db.is_finite() {
        settings.preamp_db = 0.0;
    }
    settings.preamp_db = settings
        .preamp_db
        .clamp(EQUALIZER_GAIN_MIN_DB, EQUALIZER_GAIN_MAX_DB);
    for band in &mut settings.bands {
        *band = if band.is_finite() {
            band.clamp(EQUALIZER_GAIN_MIN_DB, EQUALIZER_GAIN_MAX_DB)
        } else {
            0.0
        };
    }
}

/// Draw the equalizer panel contents and edit `settings` in place.
pub fn equalizer_ui(
    ui: &mut Ui,
    settings: &mut EqualizerSettings,
    language: Language,
) -> EqUiResult {
    normalize(settings);
    let mut changed = false;

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(4.0, 2.0);
        ui.spacing_mut().button_padding = egui::vec2(5.0, 2.0);
        let on = settings.enabled;
        let label = if on {
            tr(language, "EQ ON")
        } else {
            tr(language, "EQ OFF")
        };
        let color = if on { ROW_SELECTED_TEXT } else { MUTED_COLOR };
        let button = egui::Button::new(
            egui::RichText::new(label)
                .monospace()
                .strong()
                .size(10.0)
                .color(color),
        )
        .selected(on)
        .small();
        if ui
            .add(button)
            .on_hover_text(tr(language, "Enable or bypass the equalizer"))
            .clicked()
        {
            settings.enabled = !settings.enabled;
            changed = true;
        }

        let selected_preset = current_preset(settings);
        let selected_text = selected_preset
            .map(|preset| tr(language, preset.label()))
            .unwrap_or_else(|| tr(language, "Custom"));
        egui::ComboBox::from_id_salt("eq_preset")
            .width(88.0)
            .selected_text(egui::RichText::new(selected_text).monospace().size(10.0))
            .show_ui(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                for preset in EqPreset::ALL {
                    let selected = selected_preset == Some(preset);
                    if ui
                        .selectable_label(
                            selected,
                            egui::RichText::new(tr(language, preset.label()))
                                .monospace()
                                .size(10.0),
                        )
                        .clicked()
                    {
                        apply_preset(settings, preset);
                        changed = true;
                        ui.close();
                    }
                }
            });

        if ui
            .add(
                egui::Button::new(
                    egui::RichText::new(tr(language, "RESET"))
                        .monospace()
                        .size(9.5),
                )
                .small(),
            )
            .on_hover_text(tr(language, "Reset preamp and all bands to flat"))
            .clicked()
        {
            apply_preset(settings, EqPreset::Flat);
            changed = true;
        }
    });

    ui.add_space(2.0);
    let mut dragging = false;
    let total_width = ui.available_width().max(120.0);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(total_width, SLIDER_AREA_HEIGHT), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2.0, LCD_BG);
    painter.rect_stroke(rect, 2.0, Stroke::new(1.0, LCD_BORDER), StrokeKind::Inside);

    let count = EQUALIZER_BAND_COUNT + 1;
    let gap = 2.0;
    let inner_margin = 4.0;
    let slot_width =
        ((rect.width() - inner_margin * 2.0 - gap * (count - 1) as f32) / count as f32).max(12.0);
    let track_top = rect.top() + 16.0;
    let track_bottom = rect.bottom() - 14.0;
    let track_width = (slot_width * 0.42).clamp(6.0, 10.0);
    let handle_width = (slot_width - 3.0).clamp(8.0, 16.0);
    let travel_top = track_top + HANDLE_HEIGHT * 0.5;
    let travel_bottom = track_bottom - HANDLE_HEIGHT * 0.5;
    let travel = (travel_bottom - travel_top).max(1.0);
    let enabled = settings.enabled;

    for index in 0..count {
        let slot_left = rect.left() + inner_margin + index as f32 * (slot_width + gap);
        let center_x = slot_left + slot_width * 0.5;
        let is_preamp = index == 0;
        let label = if is_preamp {
            tr(language, "PRE").to_string()
        } else {
            short_freq_label(EQUALIZER_BAND_FREQS[index - 1])
        };
        let target = if is_preamp {
            &mut settings.preamp_db
        } else {
            &mut settings.bands[index - 1]
        };

        let interact_rect = Rect::from_min_max(
            Pos2::new(slot_left, track_top - 6.0),
            Pos2::new(slot_left + slot_width, track_bottom + 6.0),
        );
        let id = ui.scope_id().with(("eq_slider", index));
        let response = ui.interact(interact_rect, id, Sense::click_and_drag());
        let active = response.dragged() || response.is_pointer_button_down_on();
        if active {
            dragging = true;
            if let Some(pointer) = response.interact_pointer_pos() {
                let t = ((travel_bottom - pointer.y) / travel).clamp(0.0, 1.0);
                let raw =
                    EQUALIZER_GAIN_MIN_DB + t * (EQUALIZER_GAIN_MAX_DB - EQUALIZER_GAIN_MIN_DB);
                let quantized =
                    ((raw * 2.0).round() / 2.0).clamp(EQUALIZER_GAIN_MIN_DB, EQUALIZER_GAIN_MAX_DB);
                if (*target - quantized).abs() > f32::EPSILON {
                    *target = quantized;
                    changed = true;
                }
            }
            ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
        } else if response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
        }

        let value = *target;
        let hover = response.hovered() || active;
        let t = ((value - EQUALIZER_GAIN_MIN_DB) / (EQUALIZER_GAIN_MAX_DB - EQUALIZER_GAIN_MIN_DB))
            .clamp(0.0, 1.0);
        let handle_y = travel_bottom - t * travel;
        let zero_t =
            (0.0 - EQUALIZER_GAIN_MIN_DB) / (EQUALIZER_GAIN_MAX_DB - EQUALIZER_GAIN_MIN_DB);
        let zero_y = travel_bottom - zero_t * travel;

        // Groove.
        let track_rect = Rect::from_min_max(
            Pos2::new(center_x - track_width * 0.5, track_top),
            Pos2::new(center_x + track_width * 0.5, track_bottom),
        );
        let groove_fill = Color32::from_rgb(2, 8, 5);
        painter.rect_filled(track_rect, 2.0, groove_fill);
        painter.rect_stroke(
            track_rect,
            2.0,
            Stroke::new(1.0, if enabled { LCD_BORDER } else { CARD_STROKE }),
            StrokeKind::Inside,
        );
        let zero_y = zero_y.clamp(track_top, track_bottom);
        painter.line_segment(
            [
                Pos2::new(track_rect.left() + 1.0, zero_y),
                Pos2::new(track_rect.right() - 1.0, zero_y),
            ],
            Stroke::new(1.0, Color32::from_rgb(18, 56, 36)),
        );

        // Active level fill from 0 dB to the handle.
        let fill_color = if enabled {
            if hover { LCD_GREEN } else { LCD_ARTIST }
        } else {
            DISABLED_COLOR
        };
        let (fill_top, fill_bottom) = if handle_y <= zero_y {
            (handle_y, zero_y)
        } else {
            (zero_y, handle_y)
        };
        if fill_bottom - fill_top > 0.5 {
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(track_rect.left() + 1.5, fill_top),
                    Pos2::new(track_rect.right() - 1.5, fill_bottom),
                ),
                1.0,
                fill_color,
            );
        }

        // Handle.
        let handle_rect = Rect::from_center_size(
            Pos2::new(center_x, handle_y),
            Vec2::new(handle_width, HANDLE_HEIGHT),
        );
        let handle_fill = if !enabled {
            DISABLED_COLOR
        } else if hover {
            LCD_TITLE
        } else {
            LCD_GREEN
        };
        painter.rect_filled(handle_rect, 1.5, handle_fill);
        painter.rect_stroke(
            handle_rect,
            1.5,
            Stroke::new(1.0, CARD_STROKE),
            StrokeKind::Inside,
        );
        let handle_line = if hover {
            Color32::from_rgb(10, 40, 24)
        } else {
            CARD_STROKE
        };
        painter.line_segment(
            [
                Pos2::new(handle_rect.left() + 2.0, handle_y),
                Pos2::new(handle_rect.right() - 2.0, handle_y),
            ],
            Stroke::new(1.0, handle_line),
        );

        // Value readout above the groove.
        let value_color = if hover {
            ROW_SELECTED_TEXT
        } else if enabled {
            LCD_GREEN
        } else {
            LCD_DIM
        };
        painter.text(
            Pos2::new(center_x, rect.top() + 2.0),
            Align2::CENTER_TOP,
            format_db(value),
            FontId::monospace(VALUE_FONT_SIZE),
            value_color,
        );

        // Band label below the groove.
        painter.text(
            Pos2::new(center_x, rect.bottom() - 2.0),
            Align2::CENTER_BOTTOM,
            label.clone(),
            FontId::monospace(LABEL_FONT_SIZE),
            if hover { TEXT_COLOR } else { LCD_DIM },
        );

        let tip = if is_preamp {
            tr_fmt(language, "Preamp: {} dB", &[&format_db(value)])
        } else {
            tr_fmt(
                language,
                "{} Hz: {} dB",
                &[
                    &short_freq_label(EQUALIZER_BAND_FREQS[index - 1]),
                    &format_db(value),
                ],
            )
        };
        let _ = response.on_hover_text(tip);
    }

    EqUiResult { changed, dragging }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_are_in_range_and_normalized() {
        for preset in EqPreset::ALL {
            assert!(
                (EQUALIZER_GAIN_MIN_DB..=EQUALIZER_GAIN_MAX_DB).contains(&preset.preamp_db()),
                "preamp out of range for {}",
                preset.label()
            );
            let bands = preset.bands();
            assert_eq!(bands.len(), EQUALIZER_BAND_COUNT);
            for band in bands {
                assert!(
                    (EQUALIZER_GAIN_MIN_DB..=EQUALIZER_GAIN_MAX_DB).contains(&band),
                    "band out of range for {}",
                    preset.label()
                );
            }
        }
        assert_eq!(EqPreset::Flat.bands(), [0.0; EQUALIZER_BAND_COUNT]);
        assert_eq!(EqPreset::Flat.preamp_db(), 0.0);
    }

    #[test]
    fn apply_preset_keeps_enabled_and_resets_flat() {
        let mut settings = EqualizerSettings {
            enabled: true,
            preamp_db: 6.0,
            bands: vec![3.0; EQUALIZER_BAND_COUNT],
        };
        apply_preset(&mut settings, EqPreset::Rock);
        assert!(settings.enabled);
        assert_eq!(settings.bands, EqPreset::Rock.bands().to_vec());
        assert_eq!(settings.preamp_db, EqPreset::Rock.preamp_db());

        apply_preset(&mut settings, EqPreset::Flat);
        assert!(settings.enabled);
        assert_eq!(settings.preamp_db, 0.0);
        assert_eq!(settings.bands, vec![0.0; EQUALIZER_BAND_COUNT]);
    }

    #[test]
    fn detects_current_preset_and_custom() {
        let mut settings = EqualizerSettings::default();
        assert_eq!(current_preset(&settings), Some(EqPreset::Flat));
        apply_preset(&mut settings, EqPreset::Pop);
        assert_eq!(current_preset(&settings), Some(EqPreset::Pop));
        settings.bands[0] += 1.0;
        assert_eq!(current_preset(&settings), None);
    }

    #[test]
    fn short_frequency_labels() {
        let labels: Vec<String> = EQUALIZER_BAND_FREQS
            .iter()
            .map(|&freq| short_freq_label(freq))
            .collect();
        assert_eq!(
            labels,
            vec![
                "60", "170", "310", "600", "1K", "3K", "6K", "12K", "14K", "16K"
            ]
        );
    }

    #[test]
    fn db_formatting() {
        assert_eq!(format_db(0.0), "0");
        assert_eq!(format_db(-0.0), "0");
        assert_eq!(format_db(3.0), "+3");
        assert_eq!(format_db(-2.5), "-2.5");
        assert_eq!(format_db(12.0), "+12");
        assert_eq!(format_db(f32::NAN), "0");
    }
}
