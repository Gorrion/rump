#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

#[cfg(target_os = "linux")]
use std::collections::HashMap;
use std::sync::mpsc::Sender;

use eframe::egui::{self, Key, Modifiers};
use rump_core::{HotkeysSettings, PlaybackStatus, PlayerSnapshot};
use serde_json::{Value, json};

use crate::state::{SharedModel, UiCommand, lock_model};

pub const SEEK_STEP_MS: u64 = 5_000;
pub const VOLUME_STEP: u8 = 5;

const MOD_SHIFT: u16 = 1 << 0;
const MOD_LOCK: u16 = 1 << 1;
const MOD_CONTROL: u16 = 1 << 2;
const MOD_ALT: u16 = 1 << 3;
const MOD_NUM_LOCK: u16 = 1 << 4;
const MOD_SUPER: u16 = 1 << 6;
const MOD_USED_MASK: u16 = MOD_SHIFT | MOD_CONTROL | MOD_ALT | MOD_SUPER;

pub const IN_APP_HOTKEYS: &[(&str, &str)] = &[
    ("Space", "Play / pause"),
    ("N / P", "Next / previous track"),
    ("Left / Right", "Seek back / forward 5s"),
    ("Up / Down", "Volume +5 / -5"),
    ("S", "Stop"),
    ("R", "Cycle repeat mode"),
    ("H", "Toggle shuffle"),
    ("Media keys", "Play/pause, next, previous, stop, volume"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeyAction {
    Toggle,
    Next,
    Previous,
    Stop,
    Repeat,
    Shuffle,
    VolumeUp,
    VolumeDown,
    SeekForward,
    SeekBackward,
}

impl HotkeyAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Toggle => "play / pause",
            Self::Next => "next track",
            Self::Previous => "previous track",
            Self::Stop => "stop",
            Self::Repeat => "cycle repeat mode",
            Self::Shuffle => "toggle shuffle",
            Self::VolumeUp => "volume up",
            Self::VolumeDown => "volume down",
            Self::SeekForward => "seek forward",
            Self::SeekBackward => "seek backward",
        }
    }
}

/// Human-readable list of the configured global bindings for the UI help popup.
pub fn describe_bindings(settings: &HotkeysSettings) -> Vec<(&'static str, &str)> {
    if !settings.enabled {
        return Vec::new();
    }
    let entries = [
        ("Play / pause", settings.toggle.as_str()),
        ("Next track", settings.next.as_str()),
        ("Previous track", settings.previous.as_str()),
        ("Stop", settings.stop.as_str()),
        ("Cycle repeat mode", settings.repeat.as_str()),
        ("Volume up", settings.volume_up.as_str()),
        ("Volume down", settings.volume_down.as_str()),
        ("Seek forward", settings.seek_forward.as_str()),
        ("Seek backward", settings.seek_backward.as_str()),
    ];
    entries
        .into_iter()
        .filter(|(_, combo)| !combo.trim().is_empty())
        .collect()
}

/// Poll in-app keyboard shortcuts. Text input (search, login) takes precedence.
pub fn poll_in_app(ctx: &egui::Context) -> Vec<HotkeyAction> {
    if ctx.text_edit_focused() {
        return Vec::new();
    }
    let mut actions = Vec::new();
    ctx.input_mut(|input| {
        let mut hit = |mods: Modifiers, key: Key, action: HotkeyAction| {
            if input.consume_key(mods, key) {
                actions.push(action);
            }
        };
        let none = Modifiers::NONE;
        hit(none, Key::Space, HotkeyAction::Toggle);
        hit(none, Key::MediaPlayPause, HotkeyAction::Toggle);

        hit(none, Key::N, HotkeyAction::Next);
        hit(none, Key::MediaTrackNext, HotkeyAction::Next);
        hit(Modifiers::CTRL, Key::ArrowRight, HotkeyAction::Next);

        hit(none, Key::P, HotkeyAction::Previous);
        hit(none, Key::MediaTrackPrevious, HotkeyAction::Previous);
        hit(Modifiers::CTRL, Key::ArrowLeft, HotkeyAction::Previous);

        hit(none, Key::S, HotkeyAction::Stop);
        hit(none, Key::MediaStop, HotkeyAction::Stop);
        hit(none, Key::R, HotkeyAction::Repeat);
        hit(none, Key::H, HotkeyAction::Shuffle);

        hit(none, Key::ArrowUp, HotkeyAction::VolumeUp);
        hit(none, Key::AudioVolumeUp, HotkeyAction::VolumeUp);
        hit(none, Key::ArrowDown, HotkeyAction::VolumeDown);
        hit(none, Key::AudioVolumeDown, HotkeyAction::VolumeDown);

        hit(none, Key::ArrowRight, HotkeyAction::SeekForward);
        hit(none, Key::ArrowLeft, HotkeyAction::SeekBackward);
    });
    actions
}

/// Translate a hotkey action into the IPC action/params it should issue.
pub fn command_for_action(
    action: HotkeyAction,
    snapshot: &PlayerSnapshot,
) -> Option<(String, Value)> {
    match action {
        HotkeyAction::Toggle => Some(("toggle".to_string(), json!({}))),
        HotkeyAction::Next => Some(("next".to_string(), json!({}))),
        HotkeyAction::Previous => Some(("prev".to_string(), json!({}))),
        HotkeyAction::Stop => Some(("stop".to_string(), json!({}))),
        HotkeyAction::Repeat => Some(("repeat".to_string(), json!({ "mode": "toggle" }))),
        HotkeyAction::Shuffle => Some((
            "shuffle".to_string(),
            json!({ "enabled": !snapshot.shuffle }),
        )),
        HotkeyAction::VolumeUp => {
            let value = snapshot.volume.saturating_add(VOLUME_STEP).min(100);
            Some(("volume".to_string(), json!({ "value": value })))
        }
        HotkeyAction::VolumeDown => {
            let value = snapshot.volume.saturating_sub(VOLUME_STEP);
            Some(("volume".to_string(), json!({ "value": value })))
        }
        HotkeyAction::SeekForward => {
            if snapshot.duration_ms == 0 || snapshot.status == PlaybackStatus::Stopped {
                return None;
            }
            let ms = snapshot
                .position_ms
                .saturating_add(SEEK_STEP_MS)
                .min(snapshot.duration_ms);
            Some(("seek".to_string(), json!({ "ms": ms })))
        }
        HotkeyAction::SeekBackward => {
            if snapshot.duration_ms == 0 || snapshot.status == PlaybackStatus::Stopped {
                return None;
            }
            let ms = snapshot.position_ms.saturating_sub(SEEK_STEP_MS);
            Some(("seek".to_string(), json!({ "ms": ms })))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalBinding {
    pub action: HotkeyAction,
    pub combo: String,
    pub modifiers: u16,
    pub keysym: u32,
}

pub fn parse_global_bindings(settings: &HotkeysSettings) -> Vec<GlobalBinding> {
    let entries = [
        (HotkeyAction::Toggle, settings.toggle.as_str()),
        (HotkeyAction::Next, settings.next.as_str()),
        (HotkeyAction::Previous, settings.previous.as_str()),
        (HotkeyAction::Stop, settings.stop.as_str()),
        (HotkeyAction::Repeat, settings.repeat.as_str()),
        (HotkeyAction::VolumeUp, settings.volume_up.as_str()),
        (HotkeyAction::VolumeDown, settings.volume_down.as_str()),
        (HotkeyAction::SeekForward, settings.seek_forward.as_str()),
        (HotkeyAction::SeekBackward, settings.seek_backward.as_str()),
    ];
    let mut bindings = Vec::new();
    for (action, combo) in entries {
        let combo = combo.trim();
        if combo.is_empty() {
            continue;
        }
        match parse_combo(combo) {
            Ok((modifiers, keysym)) => bindings.push(GlobalBinding {
                action,
                combo: combo.to_string(),
                modifiers,
                keysym,
            }),
            Err(err) => tracing::warn!(combo, error = %err, "ignoring invalid hotkey binding"),
        }
    }
    bindings
}

pub fn parse_combo(combo: &str) -> Result<(u16, u32), String> {
    let parts: Vec<&str> = combo
        .split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    let Some((key, modifier_parts)) = parts.split_last() else {
        return Err("empty hotkey".to_string());
    };
    let mut modifiers = 0_u16;
    for part in modifier_parts {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => modifiers |= MOD_CONTROL,
            "alt" | "mod1" => modifiers |= MOD_ALT,
            "shift" => modifiers |= MOD_SHIFT,
            "super" | "meta" | "win" | "mod4" => modifiers |= MOD_SUPER,
            other => return Err(format!("unknown modifier '{other}'")),
        }
    }
    let keysym = lookup_keysym(key).ok_or_else(|| format!("unknown key '{key}'"))?;
    Ok((modifiers, keysym))
}

fn lookup_keysym(key: &str) -> Option<u32> {
    let lower = key.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix('f')
        && let Ok(number) = rest.parse::<u32>()
        && (1..=35).contains(&number)
    {
        return Some(0xFFBE + number - 1);
    }
    let named = match lower.as_str() {
        "space" => 0x0020,
        "tab" => 0xFF09,
        "enter" | "return" => 0xFF0D,
        "esc" | "escape" => 0xFF1B,
        "backspace" => 0xFF08,
        "insert" => 0xFF63,
        "delete" | "del" => 0xFFFF,
        "home" => 0xFF50,
        "end" => 0xFF57,
        "pageup" | "prior" => 0xFF55,
        "pagedown" | "next_page" => 0xFF56,
        "left" | "arrowleft" => 0xFF51,
        "up" | "arrowup" => 0xFF52,
        "right" | "arrowright" => 0xFF53,
        "down" | "arrowdown" => 0xFF54,
        "print" | "printscreen" => 0xFF61,
        "pause" => 0xFF13,
        "menu" => 0xFF67,
        "mediaplaypause" | "xf86audioplay" | "audioplay" | "play" => 0x1008FF14,
        "mediastop" | "xf86audiostop" | "audiostop" => 0x1008FF15,
        "mediaprev" | "mediaprevious" | "xf86audioprev" | "audioprev" => 0x1008FF16,
        "medianext" | "xf86audionext" | "audionext" => 0x1008FF17,
        "mute" | "volumemute" | "audiomute" | "xf86audiomute" => 0x1008FF12,
        "volumedown" | "audiolowervolume" | "xf86audiolowervolume" => 0x1008FF11,
        "volumeup" | "audioraisevolume" | "xf86audioraisevolume" => 0x1008FF13,
        "minus" => 0x002D,
        "plus" => 0x002B,
        "equal" | "equals" => 0x003D,
        "comma" => 0x002C,
        "period" => 0x002E,
        "slash" => 0x002F,
        "semicolon" => 0x003B,
        _ => 0,
    };
    if named != 0 {
        return Some(named);
    }
    if key.chars().count() == 1 {
        let ch = key.chars().next()?;
        if ch.is_ascii_graphic() {
            return Some(u32::from(ch.to_ascii_lowercase()));
        }
    }
    None
}

/// Spawn the X11 global hotkey listener. Fails soft when there is no X11 display.
#[cfg(target_os = "linux")]
pub fn spawn_global_hotkeys(
    settings: HotkeysSettings,
    shared: SharedModel,
    command_tx: Sender<UiCommand>,
    ctx: egui::Context,
) {
    if !settings.enabled {
        tracing::info!("global hotkeys disabled in settings.json");
        return;
    }
    let bindings = parse_global_bindings(&settings);
    if bindings.is_empty() {
        return;
    }
    if std::env::var_os("DISPLAY").is_none_or(|value| value.is_empty()) {
        tracing::info!("DISPLAY is not set; global hotkeys require an X11 session");
        return;
    }
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty()) {
        tracing::info!(
            "Wayland session detected; X11 global hotkeys only reach XWayland apps, use in-app hotkeys or desktop keybindings"
        );
    }
    let _ = std::thread::Builder::new()
        .name("rump-ui-hotkeys".to_string())
        .spawn(move || {
            if let Err(err) = run_x11_hotkeys(bindings, shared, command_tx, ctx) {
                tracing::warn!(error = %err, "global hotkeys unavailable");
            }
        });
}

/// Global hotkeys are only implemented for X11; in-app shortcuts still work elsewhere.
#[cfg(not(target_os = "linux"))]
pub fn spawn_global_hotkeys(
    _settings: HotkeysSettings,
    _shared: SharedModel,
    _command_tx: Sender<UiCommand>,
    _ctx: egui::Context,
) {
    tracing::info!(
        "global hotkeys are not supported on this platform; in-app shortcuts still work"
    );
}

#[cfg(target_os = "linux")]
fn run_x11_hotkeys(
    bindings: Vec<GlobalBinding>,
    shared: SharedModel,
    command_tx: Sender<UiCommand>,
    ctx: egui::Context,
) -> Result<(), String> {
    use x11rb::connection::Connection;
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::{ConnectionExt, GrabMode};
    use x11rb::rust_connection::RustConnection;

    let (conn, screen_num) =
        RustConnection::connect(None).map_err(|err| format!("X11 connect failed: {err}"))?;
    let root = conn
        .setup()
        .roots
        .get(screen_num)
        .map(|screen| screen.root)
        .ok_or_else(|| "invalid X11 screen".to_string())?;
    let min_keycode = conn.setup().min_keycode;
    let max_keycode = conn.setup().max_keycode;
    let mapping = conn
        .get_keyboard_mapping(min_keycode, max_keycode - min_keycode + 1)
        .map_err(|err| format!("keyboard mapping request failed: {err}"))?
        .reply()
        .map_err(|err| format!("keyboard mapping reply failed: {err}"))?;
    let per_keycode = usize::from(mapping.keysyms_per_keycode.max(1));
    let find_keycode = |keysym: u32| -> Option<u8> {
        mapping
            .keysyms
            .chunks(per_keycode)
            .enumerate()
            .find_map(|(index, chunk)| chunk.contains(&keysym).then_some(min_keycode + index as u8))
    };

    let mut grabbed: HashMap<(u8, u16), HotkeyAction> = HashMap::new();
    let lock_masks = [0_u16, MOD_LOCK, MOD_NUM_LOCK, MOD_LOCK | MOD_NUM_LOCK];
    for binding in &bindings {
        let Some(keycode) = find_keycode(binding.keysym) else {
            tracing::warn!(
                combo = %binding.combo,
                "hotkey key is not present in the X11 keyboard mapping"
            );
            continue;
        };
        let mut inserted = Vec::new();
        let mut conflict = None;
        for lock in lock_masks {
            let modmask = binding.modifiers | lock;
            let cookie = conn
                .grab_key(
                    false,
                    root,
                    modmask.into(),
                    keycode,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                )
                .map_err(|err| format!("grab_key request failed: {err}"))?;
            match cookie.check() {
                Ok(()) => {
                    grabbed.insert((keycode, modmask), binding.action);
                    inserted.push((keycode, modmask));
                }
                Err(err) => {
                    conflict = Some(err);
                    break;
                }
            }
        }
        if let Some(err) = conflict {
            for (key, mask) in inserted {
                let _ = conn.ungrab_key(key, root, mask.into());
                grabbed.remove(&(key, mask));
            }
            tracing::warn!(
                combo = %binding.combo,
                error = %err,
                "could not grab global hotkey (already bound by another application?)"
            );
        } else {
            tracing::info!(
                combo = %binding.combo,
                action = binding.action.label(),
                "global hotkey bound"
            );
        }
    }
    if grabbed.is_empty() {
        return Ok(());
    }
    conn.flush()
        .map_err(|err| format!("X11 flush failed: {err}"))?;

    loop {
        let event = conn
            .wait_for_event()
            .map_err(|err| format!("X11 event loop stopped: {err}"))?;
        if let Event::KeyPress(key) = event {
            let mods = u16::from(key.state) & MOD_USED_MASK;
            if let Some(&action) = grabbed.get(&(key.detail, mods)) {
                dispatch_action(action, &shared, &command_tx, &ctx);
            }
        }
    }
}

fn dispatch_action(
    action: HotkeyAction,
    shared: &SharedModel,
    command_tx: &Sender<UiCommand>,
    ctx: &egui::Context,
) {
    let snapshot = lock_model(shared).snapshot.clone();
    let Some((name, params)) = command_for_action(action, &snapshot) else {
        return;
    };
    let _ = command_tx.send(UiCommand {
        action: name,
        params,
        reply: None,
    });
    ctx.request_repaint();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modifier_combos() {
        assert_eq!(
            parse_combo("Ctrl+Alt+Space"),
            Ok((MOD_CONTROL | MOD_ALT, 0x0020))
        );
        assert_eq!(
            parse_combo("super + shift + F5"),
            Ok((MOD_SUPER | MOD_SHIFT, 0xFFC2))
        );
        assert_eq!(parse_combo("XF86AudioPlay"), Ok((0, 0x1008FF14)));
        assert!(parse_combo("Ctrl+Nope").is_err());
        assert!(parse_combo("Hyper+Space").is_err());
    }

    #[test]
    fn default_bindings_are_valid() {
        let bindings = parse_global_bindings(&HotkeysSettings::default());
        assert_eq!(bindings.len(), 9);
        assert!(bindings.iter().any(|b| b.action == HotkeyAction::Toggle));
    }

    #[test]
    fn builds_volume_and_seek_commands() {
        let mut snapshot = PlayerSnapshot {
            volume: 98,
            position_ms: 3_000,
            duration_ms: 10_000,
            status: PlaybackStatus::Playing,
            ..Default::default()
        };
        let (action, params) =
            command_for_action(HotkeyAction::VolumeUp, &snapshot).expect("volume command");
        assert_eq!(action, "volume");
        assert_eq!(params["value"], 100);
        let (_, params) =
            command_for_action(HotkeyAction::SeekBackward, &snapshot).expect("seek command");
        assert_eq!(params["ms"], 0);
        snapshot.position_ms = 9_500;
        let (_, params) =
            command_for_action(HotkeyAction::SeekForward, &snapshot).expect("seek command");
        assert_eq!(params["ms"], 10_000);
        snapshot.status = PlaybackStatus::Stopped;
        assert!(command_for_action(HotkeyAction::SeekForward, &snapshot).is_none());
    }
}
