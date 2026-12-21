use eframe::egui::Color32;

pub const PANEL_BG: Color32 = Color32::from_rgb(12, 14, 19);
pub const SETTINGS_SIDEBAR: Color32 = Color32::from_rgb(20, 23, 30);
pub const CARD_FILL: Color32 = Color32::from_rgb(38, 42, 54);
pub const CARD_STROKE: Color32 = Color32::from_rgb(8, 9, 13);
pub const BEVEL_LIGHT: Color32 = Color32::from_rgb(104, 112, 140);
pub const BEVEL_DARK: Color32 = Color32::from_rgb(14, 16, 22);

pub const LCD_BG: Color32 = Color32::from_rgb(5, 18, 11);
pub const LCD_BORDER: Color32 = Color32::from_rgb(16, 46, 30);
pub const LCD_GREEN: Color32 = Color32::from_rgb(62, 236, 128);
pub const LCD_DIM: Color32 = Color32::from_rgb(58, 166, 100);
/// High-contrast near-white title text on the LCD panel.
pub const LCD_TITLE: Color32 = Color32::from_rgb(236, 255, 242);
/// Secondary artist line on the LCD panel (brighter than the old dark dim green).
pub const LCD_ARTIST: Color32 = Color32::from_rgb(96, 206, 140);
/// Darker inset behind the song title.
pub const LCD_INSET: Color32 = Color32::from_rgb(2, 10, 6);
/// Text color for the selected/current playlist row on the accent backgrounds.
pub const ROW_SELECTED_TEXT: Color32 = Color32::from_rgb(248, 255, 250);
/// Background for multi-selected rows, distinct from the green currently playing row.
pub const ROW_SELECTION_FILL: Color32 = Color32::from_rgb(42, 92, 148);
/// Background for the currently playing row.
pub const ROW_CURRENT_FILL: Color32 = ACCENT;

pub const BUTTON_FILL: Color32 = Color32::from_rgb(56, 62, 80);
pub const BUTTON_HOVER: Color32 = Color32::from_rgb(74, 82, 106);
pub const BUTTON_DOWN: Color32 = Color32::from_rgb(28, 32, 44);
pub const BUTTON_ACTIVE: Color32 = Color32::from_rgb(30, 74, 50);
pub const BUTTON_DISABLED: Color32 = Color32::from_rgb(42, 46, 58);

pub const TEXT_COLOR: Color32 = Color32::from_rgb(224, 230, 242);
pub const MUTED_COLOR: Color32 = Color32::from_rgb(140, 150, 172);
pub const DISABLED_COLOR: Color32 = Color32::from_rgb(92, 100, 120);
pub const OK_COLOR: Color32 = Color32::from_rgb(110, 220, 130);
pub const ERROR_COLOR: Color32 = Color32::from_rgb(240, 120, 120);
pub const ACCENT: Color32 = Color32::from_rgb(34, 118, 74);
