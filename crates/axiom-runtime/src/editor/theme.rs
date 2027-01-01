//! Editor look: one palette. Panels take their colours from here instead of defining their own.
use crate::ui_shell::Color32;

/// Window background behind the panels (menu row, gaps between docked panels).
pub(crate) const BACKDROP: Color32 = Color32::from_rgb(13, 15, 21);
/// Top bar, tab bars, status bar.
pub(crate) const HEADER: Color32 = Color32::from_rgb(17, 20, 27);
/// Panel bodies.
pub(crate) const SURFACE: Color32 = Color32::from_rgb(21, 25, 33);
/// Cards, toolbars and grouped rows inside a panel.
pub(crate) const CARD: Color32 = Color32::from_rgb(28, 33, 43);
/// Text fields and other sunken areas.
pub(crate) const FIELD: Color32 = Color32::from_rgb(14, 17, 23);
/// Buttons at rest.
pub(crate) const CONTROL: Color32 = Color32::from_rgb(35, 41, 53);
pub(crate) const CONTROL_HOVER: Color32 = Color32::from_rgb(46, 53, 68);
pub(crate) const BORDER: Color32 = Color32::from_rgb(44, 50, 63);
pub(crate) const TEXT: Color32 = Color32::from_rgb(228, 231, 238);
pub(crate) const MUTED: Color32 = Color32::from_rgb(140, 149, 166);
/// Brand accent (#ff4d6d): selection, the active tab, Run, focus.
pub(crate) const ACCENT: Color32 = Color32::from_rgb(255, 77, 109);
/// Accent fill under selected rows / toggled buttons.
pub(crate) const ACCENT_SOFT: Color32 = Color32::from_rgb(86, 31, 45);
/// Outline of accent pills (active tab, Run).
pub(crate) const ACCENT_EDGE: Color32 = Color32::from_rgb(150, 48, 70);
/// Prefab instances in the Hierarchy.
pub(crate) const PREFAB: Color32 = Color32::from_rgb(122, 170, 255);
pub(crate) const WARNING: Color32 = Color32::from_rgb(255, 178, 111);
pub(crate) const SUCCESS: Color32 = Color32::from_rgb(88, 214, 141);
pub(crate) const ERROR: Color32 = Color32::from_rgb(240, 96, 96);
/// Corner radius of cards, buttons and fields.
pub(crate) const RADIUS: u8 = 5;
