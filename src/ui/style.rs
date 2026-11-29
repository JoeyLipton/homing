//! The graphite-and-blue palette shared by every window.

use super::paint::Col;

pub const PANEL_TOP: Col = Col(42, 44, 52, 255);
pub const PANEL_BOTTOM: Col = Col(28, 30, 36, 255);
pub const PANEL_EDGE: Col = Col(255, 255, 255, 26);
pub const CONTENT_SHADE: Col = Col(0, 0, 0, 38);

pub const TILE: Col = Col(255, 255, 255, 14);
pub const TILE_HOVER: Col = Col(255, 255, 255, 24);
pub const TILE_ACTIVE: Col = Col(74, 140, 255, 60);
pub const TILE_EDGE: Col = Col(255, 255, 255, 16);
pub const ROW: Col = Col(255, 255, 255, 10);

pub const TEXT: Col = Col(238, 240, 245, 255);
pub const MUTED: Col = Col(238, 240, 245, 165);
pub const FAINT: Col = Col(238, 240, 245, 100);
pub const WHITE: Col = Col(255, 255, 255, 255);

pub const ACCENT: Col = Col(74, 140, 255, 255);
pub const ACCENT_DEEP: Col = Col(36, 82, 170, 255);
pub const GOOD: Col = Col(102, 204, 136, 255);
pub const WARN: Col = Col(242, 192, 104, 255);
pub const DANGER: Col = Col(239, 108, 96, 255);
pub const TRACK: Col = Col(0, 0, 0, 90);
pub const KNOB: Col = Col(250, 250, 252, 255);
