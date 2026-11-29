//! The tray menu and the settings window.

pub mod menu;
pub mod settings;

use crate::config::{Action, Config};
use crate::setup::WinReport;
use crate::stats::Day;
use crate::ui::icons::{self, Icon};
use crate::ui::style::*;
use crate::ui::{FontKind, R, Ui};

/// Something a view wants the daemon to do.
#[derive(Debug, Clone, PartialEq)]
pub enum UiCmd {
    Start(Action),
    OpenSettings(Option<settings::Page>),
    CloseSettings,
    CloseMenu,
    TogglePause,
    Quit,
    /// Shortcuts changed: grab the new keys.
    Regrab,
    SetAccessibility(bool),
    SetupChromium,
    UndoChromium,
    /// Look at every open window again (Apps page).
    RefreshApps,
    ClearLabels,
    ClearThumbs,
    ResetStats,
    OpenUrl(String),
}

/// Usage numbers for the Stats page.
#[derive(Debug, Clone, Default)]
pub struct StatsView {
    pub today: Day,
    pub all: Day,
    pub streak: u32,
    /// Daily totals, oldest first, ending today.
    pub recent: Vec<u32>,
    pub top: Vec<(String, u32)>,
}

/// What the views show about the daemon.
#[derive(Debug, Clone, Default)]
pub struct Status {
    pub paused: bool,
    pub shortcuts_failed: Vec<Action>,
    /// None while unknown.
    pub accessibility: Option<bool>,
    pub apps: Vec<WinReport>,
    /// Chromium-based apps that aren't set up yet.
    pub chromium_pending: Vec<String>,
    pub stats: StatsView,
    pub remembered_labels: usize,
    /// The monitors connected now, by name.
    pub screens: Vec<String>,
    pub sound_player: bool,
    pub config_path: String,
    /// A message from the last thing the user did, like "Set up 3 apps".
    pub note: Option<String>,
}

/// What a view works with during a frame.
pub struct Ctx<'a> {
    pub cfg: &'a mut Config,
    pub st: &'a Status,
    pub cmds: &'a mut Vec<UiCmd>,
    /// Set after changing `cfg`, so it gets applied and saved.
    pub changed: bool,
}

impl Ctx<'_> {
    pub fn send(&mut self, c: UiCmd) {
        self.cmds.push(c);
    }
}

/// The Homing mark: a blue rounded square with a keycap in it.
pub fn app_mark(ui: &mut Ui, cx: f32, cy: f32, size: f32, on: bool) {
    let r = R::new(cx - size / 2.0, cy - size / 2.0, size, size);
    let bg = if on { ACCENT } else { crate::ui::Col(255, 255, 255, 30) };
    ui.p.rrect_vgrad(r, size * 0.24, bg, if on { ACCENT_DEEP } else { bg });
    icons::draw(&mut ui.p, Icon::Mark, cx, cy, size * 0.7, WHITE);
}

/// "Homing" in the bold face, starting at `x`.
pub fn wordmark(ui: &mut Ui, x: f32, top: f32, size: f32) -> f32 {
    ui.p.text(x, top, "Homing", FontKind::Bold, size, TEXT)
}
