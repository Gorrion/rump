use eframe::egui::{self, Color32, Mesh, Pos2, Rect, Stroke};

const ICON_TOP: [f32; 3] = [48.0, 126.0, 224.0];
const ICON_BOTTOM: [f32; 3] = [34.0, 196.0, 148.0];
const GLYPH: [f32; 3] = [245.0, 248.0, 255.0];

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn icon_gradient(t: f32) -> [f32; 3] {
    mix(ICON_TOP, ICON_BOTTOM, t)
}

fn to_color(rgb: [f32; 3]) -> Color32 {
    Color32::from_rgb(
        rgb[0].round().clamp(0.0, 255.0) as u8,
        rgb[1].round().clamp(0.0, 255.0) as u8,
        rgb[2].round().clamp(0.0, 255.0) as u8,
    )
}

fn rounded_square_distance(px: f32, py: f32, s: f32) -> f32 {
    let center = s / 2.0;
    let half = s * 0.44;
    let radius = s * 0.22;
    let qx = (px - center).abs() - (half - radius);
    let qy = (py - center).abs() - (half - radius);
    (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - radius
}

fn glyph_contains(px: f32, py: f32, s: f32, playing: bool) -> bool {
    let nx = px / s;
    let ny = py / s;
    if playing {
        let bar = |x0: f32, x1: f32| nx >= x0 && nx <= x1 && (0.30..=0.70).contains(&ny);
        bar(0.36, 0.46) || bar(0.54, 0.64)
    } else {
        let (ax, ay) = (0.40_f32, 0.29_f32);
        let (bx, by) = (0.40_f32, 0.71_f32);
        let (cx, cy) = (0.72_f32, 0.50_f32);
        let d1 = (nx - bx) * (ay - by) - (ax - bx) * (ny - by);
        let d2 = (nx - cx) * (by - cy) - (bx - cx) * (ny - cy);
        let d3 = (nx - ax) * (cy - ay) - (cx - ax) * (ny - ay);
        let has_neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
        let has_pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
        !(has_neg && has_pos)
    }
}

fn icon_sample(px: f32, py: f32, s: f32, playing: bool) -> Option<[f32; 3]> {
    if rounded_square_distance(px, py, s) > 0.0 {
        return None;
    }
    if glyph_contains(px, py, s, playing) {
        return Some(GLYPH);
    }
    Some(icon_gradient(py / s))
}

/// CPU-rasterized ARGB32 (network byte order) icon with 4x4 supersampling.
pub fn render_icon_argb(size: i32, playing: bool) -> Vec<u8> {
    let s = size as f32;
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let mut weighted = [0.0_f32; 3];
            let mut hits = 0.0_f32;
            for sy in 0..4 {
                for sx in 0..4 {
                    let px = x as f32 + (sx as f32 + 0.5) / 4.0;
                    let py = y as f32 + (sy as f32 + 0.5) / 4.0;
                    if let Some(rgb) = icon_sample(px, py, s, playing) {
                        weighted[0] += rgb[0];
                        weighted[1] += rgb[1];
                        weighted[2] += rgb[2];
                        hits += 1.0;
                    }
                }
            }
            if hits == 0.0 {
                data.extend_from_slice(&[0, 0, 0, 0]);
                continue;
            }
            let alpha = (hits / 16.0 * 255.0).round() as u8;
            let r = (weighted[0] / hits).round() as u8;
            let g = (weighted[1] / hits).round() as u8;
            let b = (weighted[2] / hits).round() as u8;
            // StatusNotifierItem expects ARGB32 in network byte order.
            data.extend_from_slice(&[alpha, r, g, b]);
        }
    }
    data
}

/// RGBA icon for the main window title bar / task switcher.
pub fn window_icon() -> egui::IconData {
    let size = 128;
    let argb = render_icon_argb(size, false);
    let mut rgba = Vec::with_capacity(argb.len());
    for pixel in argb.chunks_exact(4) {
        rgba.extend_from_slice(&[pixel[1], pixel[2], pixel[3], pixel[0]]);
    }
    egui::IconData {
        rgba,
        width: size as u32,
        height: size as u32,
    }
}

/// Vector version of the app icon for inline use inside the egui interface.
pub fn paint_app_icon(painter: &egui::Painter, rect: Rect) {
    let center = rect.center();
    let s = rect.width().min(rect.height());
    let half = s * 0.44;
    let radius = s * 0.22;
    let inner = half - radius;

    let mut boundary = Vec::with_capacity(20);
    let corners = [
        (inner, -inner, -90.0_f32),
        (inner, inner, 0.0),
        (-inner, inner, 90.0),
        (-inner, -inner, 180.0),
    ];
    for (ox, oy, start_deg) in corners {
        for step in 0..=4 {
            let angle = (start_deg + step as f32 * 22.5).to_radians();
            boundary.push(Pos2::new(
                center.x + ox + angle.cos() * radius,
                center.y + oy + angle.sin() * radius,
            ));
        }
    }

    let mut mesh = Mesh::default();
    mesh.colored_vertex(center, to_color(icon_gradient(0.5)));
    for &pos in &boundary {
        let t = ((pos.y - (center.y - half)) / (half * 2.0)).clamp(0.0, 1.0);
        mesh.colored_vertex(pos, to_color(icon_gradient(t)));
    }
    for i in 0..boundary.len() {
        let a = (i + 1) as u32;
        let b = ((i + 1) % boundary.len() + 1) as u32;
        mesh.add_triangle(0, a, b);
    }
    painter.add(egui::Shape::mesh(mesh));

    let glyph = |nx: f32, ny: f32| Pos2::new(center.x + (nx - 0.5) * s, center.y + (ny - 0.5) * s);
    let triangle = vec![glyph(0.40, 0.29), glyph(0.40, 0.71), glyph(0.72, 0.50)];
    painter.add(egui::Shape::convex_polygon(
        triangle,
        to_color(GLYPH),
        Stroke::NONE,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_argb_icons_for_all_sizes() {
        for playing in [false, true] {
            for size in [22, 32, 48, 64] {
                let data = render_icon_argb(size, playing);
                assert_eq!(data.len(), (size * size * 4) as usize);
                let opaque = data.chunks_exact(4).filter(|px| px[0] > 0).count();
                assert!(opaque > 0, "icon should not be empty");
            }
        }
        let idle = render_icon_argb(32, false);
        let playing = render_icon_argb(32, true);
        assert_ne!(idle, playing);
    }

    #[test]
    fn icon_is_blue_rounded_square_with_white_glyph() {
        let size = 64;
        let data = render_icon_argb(size, false);
        let pixel = |x: usize, y: usize| {
            let i = (y * size as usize + x) * 4;
            (data[i + 1], data[i + 2], data[i + 3], data[i])
        };
        assert_eq!(pixel(0, 0).3, 0, "corners should be transparent");
        let blue = pixel(16, 32);
        assert!(
            blue.3 > 200 && blue.2 > 170 && blue.2 > blue.0 && blue.1 > blue.0,
            "background should be blue"
        );
        let glyph = pixel(32, 32);
        assert!(
            glyph.3 > 200 && glyph.0 > 220 && glyph.1 > 220 && glyph.2 > 220,
            "play glyph should be near-white"
        );
    }

    #[test]
    fn window_icon_converts_to_rgba() {
        let icon = window_icon();
        assert_eq!(icon.width, 128);
        assert_eq!(icon.height, 128);
        assert_eq!(icon.rgba.len(), 128 * 128 * 4);
    }
}
