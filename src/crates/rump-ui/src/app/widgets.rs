use super::text::{truncate, truncate_to_width};
use super::*;

/// Virtualized vertical list where the currently playing row may be taller
/// than the rest, keeping row geometry consistent with scroll extents.
pub(super) fn show_current_row_list(
    scroll: egui::ScrollArea,
    ui: &mut egui::Ui,
    len: usize,
    current: Option<usize>,
    row_height: f32,
    current_row_height: f32,
    mut add_row: impl FnMut(&mut egui::Ui, usize, bool, f32),
) -> egui::scroll_area::ScrollAreaOutput<()> {
    let spacing = ui.spacing().item_spacing.y;
    let step = row_height + spacing;
    let extra = (current_row_height - row_height).max(0.0);
    let current = current.filter(|pos| *pos < len);
    let content_height =
        (step * len as f32 - spacing + if current.is_some() { extra } else { 0.0 }).max(0.0);
    scroll.show_viewport(ui, |ui, viewport| {
        ui.set_height(content_height);
        let top = ui.max_rect().top();
        let row_at = |y: f32| -> usize {
            let y = y.max(0.0);
            if let Some(c) = current {
                let current_top = c as f32 * step;
                if y >= current_top + extra {
                    return c + ((y - current_top - extra) / step).floor() as usize;
                }
            }
            (y / step).floor() as usize
        };
        let row_top = |pos: usize| -> f32 {
            pos as f32 * step
                + if current.is_some_and(|c| pos > c) {
                    extra
                } else {
                    0.0
                }
        };
        let min_row = row_at(viewport.min.y).min(len);
        let max_row = row_at(viewport.max.y).saturating_add(1).min(len);
        let y_min = top + row_top(min_row);
        let y_max = if max_row < len {
            top + row_top(max_row)
        } else {
            top + content_height
        };
        let rect = egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), y_min..=y_max);
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            ui.skip_ahead_auto_ids(min_row);
            for pos in min_row..max_row {
                let is_current = current == Some(pos);
                let height = if is_current {
                    current_row_height
                } else {
                    row_height
                };
                add_row(ui, pos, is_current, height);
            }
        });
    })
}

/// Offset that keeps the followed queue row visible with the smallest scroll
/// step, or `None` when the row is already fully inside the viewport.
pub(super) fn queue_follow_scroll_offset(
    row: usize,
    row_step: f32,
    row_height: f32,
    offset_y: f32,
    viewport_height: f32,
    content_height: f32,
) -> Option<f32> {
    if row_step <= 0.0 || viewport_height <= 0.0 {
        return None;
    }
    let row_top = row as f32 * row_step;
    let row_bottom = row_top + row_height;
    let target = if row_bottom > offset_y + viewport_height + 0.5 {
        row_bottom - viewport_height
    } else if row_top < offset_y - 0.5 {
        row_top
    } else {
        return None;
    };
    let max_offset = (content_height - viewport_height).max(0.0);
    let target = target.clamp(0.0, max_offset);
    ((target - offset_y).abs() > 0.5).then_some(target)
}

pub(super) fn widget_frame<R>(
    ui: &mut egui::Ui,
    title: &str,
    language: Language,
    led: Option<Color32>,
    header: impl FnOnce(&mut egui::Ui),
    header_actions: impl FnOnce(&mut egui::Ui),
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> (R, bool, egui::Rect) {
    let mut hide = false;
    let frame = egui::Frame::new()
        .fill(CARD_FILL)
        .stroke(egui::Stroke::new(1.0, CARD_STROKE))
        .corner_radius(4.0)
        .inner_margin(egui::Margin::same(5));
    let inner = frame.show(ui, |ui| {
        ui.take_available_width();
        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
        ui.horizontal(|ui| {
            if let Some(color) = led {
                let (dot_rect, _) =
                    ui.allocate_exact_size(egui::vec2(7.0, 7.0), egui::Sense::hover());
                ui.painter().circle_filled(dot_rect.center(), 3.0, color);
            }
            ui.label(
                egui::RichText::new(title)
                    .strong()
                    .size(10.5)
                    .color(MUTED_COLOR),
            );
            header(ui);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(
                        IconButton::new(Icon::Hide, egui::vec2(18.0, 15.0))
                            .tooltip(tr(language, "Hide widget")),
                    )
                    .clicked()
                {
                    hide = true;
                }
                header_actions(ui);
            });
        });
        ui.add_space(1.0);
        add_contents(ui)
    });
    paint_bevel(ui, inner.response.rect);
    (inner.inner, hide, inner.response.rect)
}

pub(super) fn paint_bevel(ui: &egui::Ui, rect: egui::Rect) {
    let painter = ui.painter_at(rect);
    let inner = rect.shrink(1.0);
    let light = egui::Stroke::new(1.0, BEVEL_LIGHT);
    let dark = egui::Stroke::new(1.0, BEVEL_DARK);
    painter.line_segment([inner.left_top(), inner.right_top()], light);
    painter.line_segment([inner.left_top(), inner.left_bottom()], light);
    painter.line_segment([inner.left_bottom(), inner.right_bottom()], dark);
    painter.line_segment([inner.right_top(), inner.right_bottom()], dark);
}

/// Keeps tooltips inside the window: egui wraps tooltip text at
/// `spacing.tooltip_width` (500px by default), which is wider than the compact
/// panel and gets clipped at the window edges.
pub(super) fn clamp_tooltip_width(ctx: &egui::Context) {
    let max_width = (ctx.content_rect().width() - 16.0).max(80.0);
    if (ctx.global_style().spacing.tooltip_width - max_width).abs() > 0.5 {
        ctx.all_styles_mut(|style| style.spacing.tooltip_width = max_width);
    }
}

pub(super) fn apply_visuals(ctx: &egui::Context) {
    let widget = |fill: Color32, stroke: Color32, fg: Color32| egui::style::WidgetVisuals {
        bg_fill: fill,
        weak_bg_fill: fill,
        bg_stroke: egui::Stroke::new(1.0, stroke),
        corner_radius: egui::CornerRadius::same(2),
        fg_stroke: egui::Stroke::new(1.0, fg),
        expansion: 0.0,
    };

    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = PANEL_BG;
    visuals.window_fill = CARD_FILL;
    visuals.extreme_bg_color = Color32::from_rgb(10, 12, 16);
    visuals.faint_bg_color = Color32::from_rgb(28, 31, 41);
    visuals.window_stroke = egui::Stroke::new(1.0, CARD_STROKE);
    visuals.window_corner_radius = egui::CornerRadius::same(4);
    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = egui::Stroke::new(1.0, LCD_GREEN);
    visuals.hyperlink_color = LCD_GREEN;
    visuals.slider_trailing_fill = true;
    visuals.handle_shape = egui::style::HandleShape::Rect { aspect_ratio: 0.5 };
    visuals.widgets.noninteractive = widget(CARD_FILL, CARD_STROKE, TEXT_COLOR);
    visuals.widgets.inactive = widget(BUTTON_FILL, CARD_STROKE, TEXT_COLOR);
    visuals.widgets.hovered = widget(BUTTON_HOVER, BEVEL_LIGHT, TEXT_COLOR);
    visuals.widgets.active = widget(BUTTON_DOWN, CARD_STROKE, TEXT_COLOR);
    visuals.widgets.open = widget(BUTTON_FILL, CARD_STROKE, LCD_GREEN);

    ctx.set_visuals(visuals);
    ctx.options_mut(|options| {
        options.input_options.max_double_click_delay = 0.5;
    });
    ctx.all_styles_mut(|style| {
        style
            .text_styles
            .insert(egui::TextStyle::Body, egui::FontId::proportional(12.0));
        style
            .text_styles
            .insert(egui::TextStyle::Button, egui::FontId::proportional(12.0));
        style
            .text_styles
            .insert(egui::TextStyle::Small, egui::FontId::proportional(10.0));
        style.spacing.item_spacing = egui::vec2(4.0, 4.0);
        style.spacing.button_padding = egui::vec2(6.0, 2.0);
        style.spacing.interact_size = egui::vec2(24.0, 18.0);
        style.spacing.slider_rail_height = 4.0;
    });
}

pub(super) fn tree_indent(ui: &mut egui::Ui, depth: usize) {
    ui.add_space(depth as f32 * 10.0);
}

pub(super) fn tree_expand_button(
    ui: &mut egui::Ui,
    key: &SearchNodeKey,
    expanded: bool,
    language: Language,
    actions: &mut Vec<SearchAction>,
) {
    let icon = if expanded {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    let tip = if expanded {
        tr(language, "Collapse")
    } else {
        tr(language, "Expand")
    };
    if ui
        .add(IconButton::new(icon, egui::vec2(16.0, 16.0)).tooltip(tip))
        .clicked()
    {
        actions.push(SearchAction::Toggle(key.clone()));
    }
}

pub(super) fn tree_icon(ui: &mut egui::Ui, icon: Icon, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
    paint_icon(ui.painter(), rect.shrink(1.0), icon, color, CARD_FILL);
}

pub(super) fn tree_label_button(
    ui: &mut egui::Ui,
    text: &str,
    current: bool,
    selected: bool,
) -> egui::Response {
    let width = (ui.available_width() - 2.0).max(40.0);
    let font_size = if current {
        CURRENT_ROW_FONT_SIZE
    } else {
        ROW_FONT_SIZE
    };
    let font = egui::FontId::proportional(font_size);
    let label = truncate_to_width(ui, text, &font, (width - 10.0).max(20.0));
    let height = if current {
        TREE_ROW_HEIGHT * CURRENT_ROW_SCALE
    } else {
        TREE_ROW_HEIGHT
    };
    let mut rich = egui::RichText::new(&label).size(font_size);
    if current {
        rich = rich.color(Color32::TRANSPARENT);
    } else if selected {
        rich = rich.color(ROW_SELECTED_TEXT);
    }
    let mut button = egui::Button::new(rich.atom_grow(true).atom_align(egui::Align2::LEFT_CENTER))
        .min_size(egui::vec2(width, height))
        .selected(current || selected)
        .small();
    if selected && !current {
        button = button.fill(ROW_SELECTION_FILL);
    }
    let row = ui.add(button);
    if current && selected {
        paint_current_selected_fill(ui, &row);
    }
    if current {
        paint_bold_button_text(ui, &row, &label, ROW_SELECTED_TEXT, font_size);
    }
    row
}

pub(super) fn tree_song_row(
    ui: &mut egui::Ui,
    depth: usize,
    label: &str,
    current: bool,
    selected: bool,
) -> egui::Response {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(2.0, 1.0);
        tree_indent(ui, depth);
        ui.add_space(18.0);
        tree_icon(ui, Icon::Song, MUTED_COLOR);
        tree_label_button(ui, label, current, selected).on_hover_text(label)
    })
    .inner
}

/// Paints a row that is both currently playing and selected: the top half takes
/// the selection color and the bottom half keeps the playing color.
pub(super) fn paint_current_selected_fill(ui: &egui::Ui, row: &egui::Response) {
    let rect = row.rect;
    let mid_y = rect.center().y;
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(
        egui::Rect::from_min_max(rect.min, egui::pos2(rect.max.x, mid_y)),
        egui::CornerRadius {
            nw: 2,
            ne: 2,
            sw: 0,
            se: 0,
        },
        ROW_SELECTION_FILL,
    );
    painter.rect_filled(
        egui::Rect::from_min_max(egui::pos2(rect.min.x, mid_y), rect.max),
        egui::CornerRadius {
            nw: 0,
            ne: 0,
            sw: 2,
            se: 2,
        },
        ROW_CURRENT_FILL,
    );
}

/// egui's bundled fonts have no bold face, so bold is synthesized by
/// overpainting the label with a sub-pixel offset.
pub(super) fn paint_bold_button_text(
    ui: &egui::Ui,
    row: &egui::Response,
    text: &str,
    color: Color32,
    font_size: f32,
) {
    let rect = row.rect;
    let pos = egui::pos2(rect.left() + ui.spacing().button_padding.x, rect.center().y);
    let font = egui::FontId::proportional(font_size);
    let painter = ui.painter().with_clip_rect(rect);
    painter.text(pos, egui::Align2::LEFT_CENTER, text, font.clone(), color);
    painter.text(
        pos + egui::vec2(0.45, 0.0),
        egui::Align2::LEFT_CENTER,
        text,
        font,
        color,
    );
}

pub(super) fn tree_loading_row(ui: &mut egui::Ui, depth: usize, language: Language) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(2.0, 1.0);
        tree_indent(ui, depth);
        ui.add_space(18.0);
        ui.add(egui::Spinner::new().size(9.0));
        ui.label(
            egui::RichText::new(tr(language, "Loading..."))
                .weak()
                .size(9.5),
        );
    });
}

pub(super) fn tree_note_row(ui: &mut egui::Ui, depth: usize, text: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(2.0, 1.0);
        tree_indent(ui, depth);
        ui.add_space(18.0);
        ui.label(egui::RichText::new(text).weak().size(9.5));
    });
}

pub(super) fn tree_error_row(ui: &mut egui::Ui, depth: usize, error: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(2.0, 1.0);
        tree_indent(ui, depth);
        ui.add_space(18.0);
        ui.label(
            egui::RichText::new(truncate(error, 44))
                .size(9.5)
                .color(ERROR_COLOR),
        );
    });
}
