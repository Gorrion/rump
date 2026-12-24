use std::sync::mpsc::Sender;

use eframe::egui;
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{StandardItem, SubMenu};
use ksni::{Category, Icon, MenuItem, Orientation, ToolTip, Tray};
use rump_core::util::format_duration;
use rump_core::{PlaybackStatus, RepeatMode, TrackSource};
use serde_json::{Value, json};

use crate::brand::render_icon_argb;
use crate::i18n::{tr, tr_fmt};
use crate::prefs::Language;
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
    shuffle: bool,
    connected: bool,
    can_rate: bool,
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
            shuffle: false,
            connected: false,
            can_rate: false,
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
        self.shuffle = model.snapshot.shuffle;
        self.connected = model.connected;
        self.can_rate = model.snapshot.yandex_configured
            && matches!(
                model.snapshot.track.as_ref().map(|track| &track.source),
                Some(TrackSource::Yandex { .. })
            );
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
        let language = lock_model(&self.shared).language;
        if !self.connected {
            return tr(language, "Connecting to rumpd...").to_string();
        }
        if self.title.is_empty() {
            return tr(language, "Idle").to_string();
        }
        let subtitle = if self.subtitle.is_empty() {
            tr(language, "Unknown artist").to_string()
        } else {
            self.subtitle.clone()
        };
        let state = match self.status {
            PlaybackStatus::Stopped => tr(language, "Stopped"),
            PlaybackStatus::Loading => tr(language, "Loading"),
            PlaybackStatus::Playing => tr(language, "Playing"),
            PlaybackStatus::Paused => tr(language, "Paused"),
        };
        let position = if self.duration_ms > 0 {
            format!(
                " · {} / {}",
                format_duration(self.position_ms),
                format_duration(self.duration_ms)
            )
        } else if self.position_ms > 0 {
            format!(" · {}", format_duration(self.position_ms))
        } else {
            String::new()
        };
        format!("{subtitle} — {} ({state}){position}", self.title)
    }
}

impl Tray for RumpTray {
    const MENU_ON_ACTIVATE: bool = true;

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
        let language = lock_model(&self.shared).language;
        let playing = self.status == PlaybackStatus::Playing;
        let has_duration = self.duration_ms > 0;
        let position_line = if has_duration {
            tr_fmt(
                language,
                "Position: {} / {}",
                &[
                    &format_duration(self.position_ms),
                    &format_duration(self.duration_ms),
                ],
            )
        } else {
            format!(
                "{} {}",
                tr(language, "Position:"),
                format_duration(self.position_ms)
            )
        };
        let mut items: Vec<MenuItem<Self>> = Vec::new();
        if !self.title.is_empty() {
            let subtitle = if self.subtitle.is_empty() {
                tr(language, "Unknown artist")
            } else {
                self.subtitle.as_str()
            };
            let now_playing = format!("{subtitle} — {}", self.title);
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
                label: tr(language, if playing { "Pause" } else { "Play" }).to_string(),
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
                label: tr(language, "Previous").to_string(),
                icon_name: "media-skip-backward".to_string(),
                activate: Box::new(|tray: &mut Self| tray.send_command("prev", json!({}))),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: tr(language, "Next").to_string(),
                icon_name: "media-skip-forward".to_string(),
                activate: Box::new(|tray: &mut Self| tray.send_command("next", json!({}))),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: tr(language, "Stop").to_string(),
                icon_name: "media-playback-stop".to_string(),
                activate: Box::new(|tray: &mut Self| tray.send_command("stop", json!({}))),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: tr(language, "Like").to_string(),
                icon_name: "favorite".to_string(),
                enabled: self.can_rate,
                activate: Box::new(|tray: &mut Self| tray.send_command("like", json!({}))),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: tr(language, "Dislike").to_string(),
                icon_name: "face-sad".to_string(),
                enabled: self.can_rate,
                activate: Box::new(|tray: &mut Self| tray.send_command("dislike", json!({}))),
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
                label: tr(language, "Seek backward 10s").to_string(),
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
                label: tr(language, "Seek forward 10s").to_string(),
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
            label: tr(language, "Seek to").to_string(),
            icon_name: "media-seek-forward".to_string(),
            enabled: has_duration,
            submenu: build_seek_submenu(self.duration_ms),
            ..Default::default()
        }));
        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: tr_fmt(
                    language,
                    "Repeat: {} (click to cycle)",
                    &[repeat_mode_label(self.repeat, language)],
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
                label: tr_fmt(
                    language,
                    "Shuffle: {}",
                    &[tr(language, if self.shuffle { "On" } else { "Off" })],
                ),
                icon_name: "media-playlist-shuffle".to_string(),
                activate: Box::new(|tray: &mut Self| {
                    tray.send_command("shuffle", json!({ "enabled": !tray.shuffle }));
                }),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: tr(language, "Volume +5%").to_string(),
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
                label: tr(language, "Volume -5%").to_string(),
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
                label: tr(language, "Show / Hide Window").to_string(),
                icon_name: "view-restore".to_string(),
                activate: Box::new(|tray: &mut Self| tray.request_window(WindowAction::Toggle)),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: tr(language, "Quit Rump").to_string(),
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

/// Clamp a relative seek target into `0..=duration_ms` (`0` when no track is loaded).
fn seek_target_ms(position_ms: u64, delta_ms: i64, duration_ms: u64) -> u64 {
    if duration_ms == 0 {
        return 0;
    }
    let target = position_ms as i128 + delta_ms as i128;
    target.clamp(0, duration_ms as i128) as u64
}

fn repeat_mode_label(mode: RepeatMode, language: Language) -> &'static str {
    match mode {
        RepeatMode::Off => tr(language, "Off"),
        RepeatMode::All => tr(language, "All"),
        RepeatMode::One => tr(language, "One"),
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
    fn seek_target_clamps_to_track_bounds() {
        assert_eq!(seek_target_ms(5_000, -10_000, 120_000), 0);
        assert_eq!(seek_target_ms(5_000, 10_000, 120_000), 15_000);
        assert_eq!(seek_target_ms(115_000, 10_000, 120_000), 120_000);
        assert_eq!(seek_target_ms(5_000, 10_000, 0), 0);
        assert_eq!(seek_target_ms(0, -1, 10), 0);
    }

    #[test]
    fn repeated_cycle_labels_cover_all_modes() {
        assert_eq!(repeat_mode_label(RepeatMode::Off, Language::English), "Off");
        assert_eq!(repeat_mode_label(RepeatMode::All, Language::English), "All");
        assert_eq!(repeat_mode_label(RepeatMode::One, Language::English), "One");
        assert_eq!(
            repeat_mode_label(RepeatMode::Off, Language::Russian),
            "Выкл"
        );
    }
}
