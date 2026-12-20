use std::sync::mpsc::Sender;

use eframe::egui;

use crate::state::{SharedModel, UiCommand};

#[allow(dead_code)]
pub struct TrayHandle;

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowAction {
    Toggle,
    Quit,
}

pub fn spawn_tray(
    _shared: SharedModel,
    _command_tx: Sender<UiCommand>,
    _window_tx: Sender<WindowAction>,
    _ctx: egui::Context,
) -> Option<TrayHandle> {
    None
}
