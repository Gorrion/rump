use std::sync::mpsc::Sender;

use eframe::egui;
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{StandardItem, SubMenu};
use ksni::{Category, Icon, MenuItem, Orientation, ToolTip, Tray};
use rump_core::util::format_duration;
use rump_core::{PlaybackStatus, RepeatMode};
use serde_json::{Value, json};

use crate::state::{SharedModel, UiCommand, lock_model};

const ICON_SIZES: [i32; 4] = [22, 32, 48, 64];

pub type TrayHandle = Handle<RumpTray>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowAction {
    Toggle,
    Quit,
}

pub struct RumpTray {
    shared: SharedModel,
    command_tx: Sender<UiCommand>,
    window_tx: Sender<WindowAction>,
    ctx: egui::Context,
    status: PlaybackStatus,
    title: String,
    subtitle: String,
    position_ms: u64,
    duration_ms: u64,
    volume: u8,
    repeat: RepeatMode,
    connected: bool,
    playing_icons: Vec<Icon>,
    idle_icons: Vec<Icon>,
}

impl RumpTray {
    pub fn new(
        shared: SharedModel,
        command_tx: Sender<UiCommand>,
        window_tx: Sender<WindowAction>,
        ctx: egui::Context,
    ) -> Self {
        let mut tray = Self {
            shared,
            command_tx,
            window_tx,
            ctx,
            status: PlaybackStatus::Stopped,
            title: String::new(),
            subtitle: String::new(),
            position_ms: 0,
            duration_ms: 0,
            volume: 0,
            repeat: RepeatMode::Off,
            connected: false,
            playing_icons: build_icons(true),
            idle_icons: build_icons(false),
        };
        tray.refresh();
        tray
    }

    /// Copy the latest core snapshot into cached fields used by the tray menu/tooltip.
    pub fn refresh(&mut self) {
        let model = lock_model(&self.shared);
        self.status = model.snapshot.status;
        self.position_ms = model.snapshot.position_ms;
        self.duration_ms = model.snapshot.duration_ms;
        self.volume = model.snapshot.volume;
        self.repeat = model.snapshot.repeat;
        self.connected = model.connected;
        if let Some(track) = &model.snapshot.track {
            self.title = track.title.clone();
            self.subtitle = track.artist_line();
        } else {
            self.title.clear();
            self.subtitle.clear();
        }
    }

    fn send_command(&self, action: &str, params: Value) {
        let _ = self.command_tx.send(UiCommand {
            action: action.to_string(),
            params,
            reply: None,
        });
        self.ctx.request_repaint();
    }

    fn request_window(&self, action: WindowAction) {
        let _ = self.window_tx.send(action);
        self.ctx.request_repaint();
    }

    fn tooltip_description(&self) -> String {
        if !self.connected {
            return "Connecting to rumpd...".to_string();
        }
        if self.title.is_empty() {
            return "Idle".to_string();
        }
        let state = match self.status {
            PlaybackStatus::Stopped => "Stopped",
            PlaybackStatus::Loading => "Loading",
            PlaybackStatus::Playing => "Playing",
            PlaybackStatus::Paused => "Paused",
        };
        if self.subtitle.is_empty() {
            format!("{} ({state})", self.title)
        } else {
            format!("{} — {} ({state})", self.title, self.subtitle)
        }
    }
}

impl Tray for RumpTray {
    fn id(&self) -> String {
        "rump".to_string()
    }

    fn category(&self) -> Category {
        Category::ApplicationStatus
    }

    fn title(&self) -> String {
        if self.title.is_empty() {
            "Rump".to_string()
        } else {
            format!("Rump — {}", self.title)
        }
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        if self.status == PlaybackStatus::Playing {
            self.playing_icons.clone()
        } else {
            self.idle_icons.clone()
        }
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            icon_name: String::new(),
            icon_pixmap: self.icon_pixmap(),
            title: self.title(),
            description: self.tooltip_description(),
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.request_window(WindowAction::Toggle);
    }

    fn secondary_activate(&mut self, _x: i32, _y: i32) {
        self.send_command("toggle", json!({}));
    }

    fn scroll(&mut self, delta: i32, orientation: Orientation) {
        if orientation != Orientation::Vertical || delta == 0 {
            return;
        }
        let volume = lock_model(&self.shared).snapshot.volume;
        let value = if delta > 0 {
            volume.saturating_add(5).min(100)
        } else {
            volume.saturating_sub(5)
        };
        self.send_command("volume", json!({ "value": value }));
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let playing = self.status == PlaybackStatus::Playing;
        let has_duration = self.duration_ms > 0;
        let position_line = if has_duration {
            format!(
                "Position: {} / {}",
                format_duration(self.position_ms),
                format_duration(self.duration_ms)
            )
        } else {
            format!("Position: {}", format_duration(self.position_ms))
        };
        let mut items: Vec<MenuItem<Self>> = Vec::new();
        if !self.title.is_empty() {
            let now_playing = if self.subtitle.is_empty() {
                self.title.clone()
            } else {
                format!("{} — {}", self.title, self.subtitle)
            };
            items.push(
                StandardItem {
                    label: shorten(&now_playing, 42),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
            );
            items.push(MenuItem::Separator);
        }
        items.push(
            StandardItem {
                label: if playing { "Pause" } else { "Play" }.to_string(),
                icon_name: if playing {
                    "media-playback-pause"
                } else {
                    "media-playback-start"
                }
                .to_string(),
                activate: Box::new(|tray: &mut Self| tray.send_command("toggle", json!({}))),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: "Previous".to_string(),
                icon_name: "media-skip-backward".to_string(),
                activate: Box::new(|tray: &mut Self| tray.send_command("prev", json!({}))),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: "Next".to_string(),
                icon_name: "media-skip-forward".to_string(),
                activate: Box::new(|tray: &mut Self| tray.send_command("next", json!({}))),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: "Stop".to_string(),
                icon_name: "media-playback-stop".to_string(),
                activate: Box::new(|tray: &mut Self| tray.send_command("stop", json!({}))),
                ..Default::default()
            }
            .into(),
        );
        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: position_line,
                enabled: false,
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: "Seek backward 10s".to_string(),
                icon_name: "media-seek-backward".to_string(),
                enabled: has_duration,
                activate: Box::new(|tray: &mut Self| {
                    let target = seek_target_ms(tray.position_ms, -10_000, tray.duration_ms);
                    tray.send_command("seek", json!({ "ms": target }));
                }),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: "Seek forward 10s".to_string(),
                icon_name: "media-seek-forward".to_string(),
                enabled: has_duration,
                activate: Box::new(|tray: &mut Self| {
                    let target = seek_target_ms(tray.position_ms, 10_000, tray.duration_ms);
                    tray.send_command("seek", json!({ "ms": target }));
                }),
                ..Default::default()
            }
            .into(),
        );
        items.push(MenuItem::SubMenu(SubMenu {
            label: "Seek to".to_string(),
            icon_name: "media-seek-forward".to_string(),
            enabled: has_duration,
            submenu: build_seek_submenu(self.duration_ms),
            ..Default::default()
        }));
        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: format!(
                    "Repeat: {} (click to cycle)",
                    repeat_mode_label(self.repeat)
                ),
                icon_name: "media-playlist-repeat".to_string(),
                activate: Box::new(|tray: &mut Self| {
                    tray.send_command("repeat", json!({ "mode": "toggle" }));
                }),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: "Volume +5%".to_string(),
                icon_name: "audio-volume-high".to_string(),
                activate: Box::new(|tray: &mut Self| {
                    let value = tray.volume.saturating_add(5).min(100);
                    tray.send_command("volume", json!({ "value": value }));
                }),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: "Volume -5%".to_string(),
                icon_name: "audio-volume-low".to_string(),
                activate: Box::new(|tray: &mut Self| {
                    let value = tray.volume.saturating_sub(5);
                    tray.send_command("volume", json!({ "value": value }));
                }),
                ..Default::default()
            }
            .into(),
        );
        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: "Show / Hide Window".to_string(),
                icon_name: "view-restore".to_string(),
                activate: Box::new(|tray: &mut Self| tray.request_window(WindowAction::Toggle)),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: "Quit Rump".to_string(),
                icon_name: "application-exit".to_string(),
                activate: Box::new(|tray: &mut Self| tray.request_window(WindowAction::Quit)),
                ..Default::default()
            }
            .into(),
        );
        items
    }
}

/// Register the StatusNotifierItem tray menu. Returns `None` when D-Bus is unavailable.
pub fn spawn_tray(
    shared: SharedModel,
    command_tx: Sender<UiCommand>,
    window_tx: Sender<WindowAction>,
    ctx: egui::Context,
) -> Option<TrayHandle> {
    let tray = RumpTray::new(shared, command_tx, window_tx, ctx);
    match tray.assume_sni_available(true).spawn() {
        Ok(handle) => {
            tracing::info!("system tray menu registered via StatusNotifierItem");
            Some(handle)
        }
        Err(err) => {
            tracing::warn!(error = %err, "system tray unavailable; continuing without tray menu");
            None
        }
    }
}

/// RGBA icon for the main window title bar / task switcher.
pub fn window_icon() -> egui::IconData {
    let size = 64;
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

fn build_icons(playing: bool) -> Vec<Icon> {
    ICON_SIZES
        .iter()
        .map(|&size| Icon {
            width: size,
            height: size,
            data: render_icon_argb(size, playing),
        })
        .collect()
}

fn render_icon_argb(size: i32, playing: bool) -> Vec<u8> {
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
                    if let Some((r, g, b)) = icon_sample(px, py, s, playing) {
                        weighted[0] += r;
                        weighted[1] += g;
                        weighted[2] += b;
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

fn icon_sample(px: f32, py: f32, s: f32, playing: bool) -> Option<(f32, f32, f32)> {
    let center = s / 2.0;
    let half = s * 0.44;
    let radius = s * 0.22;
    let qx = (px - center).abs() - (half - radius);
    let qy = (py - center).abs() - (half - radius);
    let distance =
        (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - radius;
    if distance > 0.0 {
        return None;
    }
    if glyph_contains(px, py, s, playing) {
        return Some((245.0, 248.0, 255.0));
    }
    let t = (py / s).clamp(0.0, 1.0);
    let r = 48.0 + (34.0 - 48.0) * t;
    let g = 126.0 + (196.0 - 126.0) * t;
    let b = 224.0 + (148.0 - 224.0) * t;
    Some((r, g, b))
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

/// Clamp a relative seek target into `0..=duration_ms` (`0` when no track is loaded).
fn seek_target_ms(position_ms: u64, delta_ms: i64, duration_ms: u64) -> u64 {
    if duration_ms == 0 {
        return 0;
    }
    let target = position_ms as i128 + delta_ms as i128;
    target.clamp(0, duration_ms as i128) as u64
}

fn repeat_mode_label(mode: RepeatMode) -> &'static str {
    match mode {
        RepeatMode::Off => "Off",
        RepeatMode::All => "All",
        RepeatMode::One => "One",
    }
}

/// Build the `Seek to` submenu for fixed percentages of the current duration.
fn build_seek_submenu(duration_ms: u64) -> Vec<MenuItem<RumpTray>> {
    const STOPS: [u64; 4] = [0, 25, 50, 75];
    let enabled = duration_ms > 0;
    STOPS
        .into_iter()
        .map(|percent| {
            let target = duration_ms.saturating_mul(percent) / 100;
            let label = format!("{percent}% — {}", format_duration(target));
            StandardItem {
                label,
                enabled,
                activate: Box::new(move |tray: &mut RumpTray| {
                    tray.send_command("seek", json!({ "ms": target }));
                }),
                ..Default::default()
            }
            .into()
        })
        .collect()
}

fn shorten(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut truncated: String = text.chars().take(max_chars.saturating_sub(3)).collect();
    truncated.push_str("...");
    truncated
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_argb_icons_for_all_sizes() {
        for playing in [false, true] {
            for size in ICON_SIZES {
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
    fn window_icon_converts_to_rgba() {
        let icon = window_icon();
        assert_eq!(icon.width, 64);
        assert_eq!(icon.height, 64);
        assert_eq!(icon.rgba.len(), 64 * 64 * 4);
    }

    #[test]
    fn seek_target_clamps_to_track_bounds() {
        assert_eq!(seek_target_ms(5_000, -10_000, 120_000), 0);
        assert_eq!(seek_target_ms(5_000, 10_000, 120_000), 15_000);
        assert_eq!(seek_target_ms(115_000, 10_000, 120_000), 120_000);
        assert_eq!(seek_target_ms(5_000, 10_000, 0), 0);
        assert_eq!(seek_target_ms(0, -1, 10), 0);
    }

    #[test]
    fn repeated_cycle_labels_cover_all_modes() {
        assert_eq!(repeat_mode_label(RepeatMode::Off), "Off");
        assert_eq!(repeat_mode_label(RepeatMode::All), "All");
        assert_eq!(repeat_mode_label(RepeatMode::One), "One");
    }
}
