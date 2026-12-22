use eframe::egui::{
    self, Color32, CursorIcon, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2, Widget,
};

use crate::theme::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Play,
    Pause,
    Prev,
    Next,
    Stop,
    Repeat,
    RepeatOne,
    Shuffle,
    Heart,
    HeartBroken,
    Search,
    Refresh,
    Close,
    Hide,
    Artist,
    Album,
    Song,
    ChevronRight,
    ChevronDown,
    Folder,
    Settings,
    PopOut,
}

pub fn paint_icon(
    painter: &egui::Painter,
    rect: Rect,
    icon: Icon,
    color: Color32,
    cutout: Color32,
) {
    let c = rect.center();
    let s = rect.width().min(rect.height());
    let p = |x: f32, y: f32| Pos2::new(c.x + x * s, c.y + y * s);
    let lw = (s * 0.095).max(1.2);
    let line = |a: (f32, f32), b: (f32, f32)| {
        painter.line_segment([p(a.0, a.1), p(b.0, b.1)], Stroke::new(lw, color));
    };
    let poly = |pts: &[(f32, f32)]| {
        let pts: Vec<Pos2> = pts.iter().map(|&(x, y)| p(x, y)).collect();
        painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
    };
    let heart = || {
        painter.circle_filled(p(-0.125, -0.065), 0.135 * s, color);
        painter.circle_filled(p(0.125, -0.065), 0.135 * s, color);
        poly(&[(-0.25, -0.01), (0.25, -0.01), (0.0, 0.29)]);
    };

    match icon {
        Icon::Play => poly(&[(-0.24, -0.30), (-0.24, 0.30), (0.30, 0.0)]),
        Icon::Pause => {
            painter.rect_filled(
                Rect::from_min_max(p(-0.26, -0.28), p(-0.08, 0.28)),
                1.0,
                color,
            );
            painter.rect_filled(
                Rect::from_min_max(p(0.08, -0.28), p(0.26, 0.28)),
                1.0,
                color,
            );
        }
        Icon::Prev => {
            painter.rect_filled(
                Rect::from_min_max(p(-0.28, -0.26), p(-0.18, 0.26)),
                1.0,
                color,
            );
            poly(&[(-0.14, 0.0), (0.04, -0.28), (0.04, 0.28)]);
        }
        Icon::Next => {
            painter.rect_filled(
                Rect::from_min_max(p(0.18, -0.26), p(0.28, 0.26)),
                1.0,
                color,
            );
            poly(&[(0.14, 0.0), (-0.04, -0.28), (-0.04, 0.28)]);
        }
        Icon::Stop => {
            painter.rect_filled(
                Rect::from_min_max(p(-0.24, -0.24), p(0.24, 0.24)),
                1.0,
                color,
            );
        }
        Icon::Repeat | Icon::RepeatOne => {
            line((-0.24, -0.14), (0.20, -0.14));
            line((0.20, -0.14), (0.08, -0.25));
            line((0.20, -0.14), (0.08, -0.03));
            line((0.24, 0.14), (-0.20, 0.14));
            line((-0.20, 0.14), (-0.08, 0.03));
            line((-0.20, 0.14), (-0.08, 0.25));
            if icon == Icon::RepeatOne {
                line((0.0, -0.07), (0.0, 0.07));
                line((-0.05, -0.02), (0.0, -0.07));
            }
        }
        Icon::Shuffle => {
            line((-0.27, -0.19), (-0.12, -0.19));
            line((-0.12, -0.19), (0.12, 0.19));
            line((0.12, 0.19), (0.27, 0.19));
            line((0.19, 0.11), (0.27, 0.19));
            line((0.19, 0.27), (0.27, 0.19));
            line((-0.27, 0.19), (-0.12, 0.19));
            line((-0.12, 0.19), (0.12, -0.19));
            line((0.12, -0.19), (0.27, -0.19));
            line((0.19, -0.27), (0.27, -0.19));
            line((0.19, -0.11), (0.27, -0.19));
        }
        Icon::Heart => heart(),
        Icon::HeartBroken => {
            heart();
            let crack = vec![
                p(0.03, -0.27),
                p(-0.05, -0.11),
                p(0.06, 0.0),
                p(-0.05, 0.13),
                p(0.02, 0.30),
            ];
            painter.add(egui::Shape::line(
                crack,
                Stroke::new((lw * 1.2).max(1.4), cutout),
            ));
        }
        Icon::Search => {
            painter.circle_stroke(p(-0.06, -0.06), 0.20 * s, Stroke::new(lw, color));
            line((0.09, 0.09), (0.27, 0.27));
        }
        Icon::Refresh => {
            let radius = 0.21;
            let start = -30.0_f32.to_radians();
            let end = 270.0_f32.to_radians();
            let steps = 24;
            let pts: Vec<Pos2> = (0..=steps)
                .map(|step| {
                    let angle = start + (end - start) * (step as f32 / steps as f32);
                    p(radius * angle.cos(), radius * angle.sin())
                })
                .collect();
            painter.add(egui::Shape::line(pts, Stroke::new(lw, color)));
            poly(&[(0.11, -0.21), (-0.03, -0.30), (-0.03, -0.12)]);
        }
        Icon::Close => {
            line((-0.22, -0.22), (0.22, 0.22));
            line((-0.22, 0.22), (0.22, -0.22));
        }
        Icon::Hide => line((-0.22, 0.0), (0.22, 0.0)),
        Icon::Artist => {
            // Head + shoulders bust.
            painter.circle_filled(p(0.0, -0.16), 0.155 * s, color);
            poly(&[
                (-0.30, 0.34),
                (-0.26, 0.16),
                (-0.13, 0.06),
                (0.13, 0.06),
                (0.26, 0.16),
                (0.30, 0.34),
            ]);
        }
        Icon::Album => {
            // Vinyl disc: outer ring + groove + center hole.
            painter.circle_stroke(p(0.0, 0.0), 0.30 * s, Stroke::new(lw, color));
            painter.circle_stroke(p(0.0, 0.0), 0.16 * s, Stroke::new(lw * 0.8, color));
            painter.circle_filled(p(0.0, 0.0), 0.065 * s, color);
        }
        Icon::Song => {
            // Eighth note: head, stem, flag.
            painter.circle_filled(p(-0.12, 0.23), 0.135 * s, color);
            line((0.005, 0.23), (0.005, -0.29));
            let flag = vec![p(0.005, -0.29), p(0.10, -0.23), p(0.22, -0.12)];
            painter.add(egui::Shape::line(
                flag,
                Stroke::new((lw * 1.1).max(1.3), color),
            ));
            line((0.22, -0.12), (0.20, 0.03));
        }
        Icon::ChevronRight => {
            let pts = vec![p(-0.13, -0.24), p(0.12, 0.0), p(-0.13, 0.24)];
            painter.add(egui::Shape::line(
                pts,
                Stroke::new((lw * 1.25).max(1.5), color),
            ));
        }
        Icon::ChevronDown => {
            let pts = vec![p(-0.24, -0.12), p(0.0, 0.13), p(0.24, -0.12)];
            painter.add(egui::Shape::line(
                pts,
                Stroke::new((lw * 1.25).max(1.5), color),
            ));
        }
        Icon::Folder => {
            // Tab + body.
            painter.rect_filled(
                Rect::from_min_max(p(-0.32, -0.24), p(-0.02, -0.08)),
                1.0,
                color,
            );
            painter.rect_filled(
                Rect::from_min_max(p(-0.32, -0.14), p(0.32, 0.26)),
                1.0,
                color,
            );
        }
        Icon::PopOut => {
            line((-0.26, -0.06), (-0.26, 0.26));
            line((-0.26, 0.26), (0.10, 0.26));
            line((0.10, 0.10), (0.10, 0.26));
            line((-0.26, -0.06), (-0.10, -0.06));
            line((-0.04, 0.04), (0.27, -0.27));
            line((0.27, -0.27), (0.09, -0.27));
            line((0.27, -0.27), (0.27, -0.09));
        }
        Icon::Settings => {
            // Gear: ring, radial teeth and an empty hub.
            let ring_radius = 0.16;
            let tooth_inner = 0.19;
            let tooth_outer = 0.31;
            painter.circle_stroke(c, ring_radius * s, Stroke::new((lw * 1.4).max(1.4), color));
            for tooth in 0..8 {
                let angle = tooth as f32 * std::f32::consts::TAU / 8.0;
                let (sin, cos) = angle.sin_cos();
                painter.line_segment(
                    [
                        p(tooth_inner * cos, tooth_inner * sin),
                        p(tooth_outer * cos, tooth_outer * sin),
                    ],
                    Stroke::new((lw * 1.5).max(1.5), color),
                );
            }
        }
    }
}

pub struct IconButton<'a> {
    icon: Icon,
    size: Vec2,
    active: bool,
    enabled: bool,
    tooltip: &'a str,
}

impl<'a> IconButton<'a> {
    pub fn new(icon: Icon, size: Vec2) -> Self {
        Self {
            icon,
            size,
            active: false,
            enabled: true,
            tooltip: "",
        }
    }

    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn tooltip(mut self, tooltip: &'a str) -> Self {
        self.tooltip = tooltip;
        self
    }
}

impl Widget for IconButton<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let sense = if self.enabled && ui.is_enabled() {
            Sense::click()
        } else {
            Sense::hover()
        };
        let (rect, response) = ui.allocate_exact_size(self.size, sense);
        let enabled = self.enabled && ui.is_enabled();
        let hovered = enabled && response.hovered();
        let pressed = enabled && response.is_pointer_button_down_on();
        let fill = if !enabled {
            BUTTON_DISABLED
        } else if pressed {
            BUTTON_DOWN
        } else if self.active {
            BUTTON_ACTIVE
        } else if hovered {
            BUTTON_HOVER
        } else {
            BUTTON_FILL
        };

        let painter = ui.painter();
        painter.rect_filled(rect, 2.0, fill);
        painter.rect_stroke(rect, 2.0, Stroke::new(1.0, CARD_STROKE), StrokeKind::Inside);

        let inner = rect.shrink(1.5);
        let (light, dark) = if pressed {
            (BEVEL_DARK, BEVEL_LIGHT)
        } else {
            (BEVEL_LIGHT, BEVEL_DARK)
        };
        let (light, dark) = if self.enabled && ui.is_enabled() {
            (light, dark)
        } else {
            (CARD_STROKE, CARD_STROKE)
        };
        let bevel = |a: Pos2, b: Pos2, c: Color32| {
            painter.line_segment([a, b], Stroke::new(1.0, c));
        };
        bevel(inner.left_top(), inner.right_top(), light);
        bevel(inner.left_top(), inner.left_bottom(), light);
        bevel(inner.left_bottom(), inner.right_bottom(), dark);
        bevel(inner.right_top(), inner.right_bottom(), dark);

        let icon_color = if !self.enabled || !ui.is_enabled() {
            DISABLED_COLOR
        } else if self.active && !pressed {
            LCD_GREEN
        } else {
            TEXT_COLOR
        };
        let icon_size = (self.size.x.min(self.size.y) * 0.58).max(8.0);
        let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(icon_size));
        paint_icon(painter, icon_rect, self.icon, icon_color, fill);

        let response = if self.enabled && ui.is_enabled() {
            response.on_hover_cursor(CursorIcon::PointingHand)
        } else {
            response
        };
        if self.tooltip.is_empty() {
            response
        } else {
            response.on_hover_text(self.tooltip)
        }
    }
}
