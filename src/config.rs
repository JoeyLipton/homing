//! Settings, stored as TOML in `$XDG_CONFIG_HOME/homing/homing.toml`.
//!
//! Every field has a default, so partial or hand-edited files are fine.
//! Values that don't make sense fall back to the default instead of
//! rejecting the whole file.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Deserializer, Serialize};

/// What a shortcut does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    Click,
    Scroll,
    Windows,
    Grid,
    Search,
}

impl Action {
    pub const ALL: [Action; 5] =
        [Action::Click, Action::Scroll, Action::Windows, Action::Grid, Action::Search];

    pub fn label(self) -> &'static str {
        match self {
            Action::Click => "Click mode",
            Action::Scroll => "Scroll mode",
            Action::Windows => "Window overview",
            Action::Grid => "Grid mode",
            Action::Search => "Search",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Shortcuts {
    /// Set to false to leave all keys to your window manager (and bind
    /// `homing click` and friends there instead).
    pub enabled: bool,
    pub click: String,
    pub scroll: String,
    pub windows: String,
    pub grid: String,
    pub search: String,
}

impl Default for Shortcuts {
    fn default() -> Self {
        Shortcuts {
            enabled: true,
            click: "Super+c".into(),
            scroll: "Super+Shift+s".into(),
            windows: "Super+o".into(),
            grid: String::new(),
            search: String::new(),
        }
    }
}

impl Shortcuts {
    pub fn get(&self, a: Action) -> &str {
        match a {
            Action::Click => &self.click,
            Action::Scroll => &self.scroll,
            Action::Windows => &self.windows,
            Action::Grid => &self.grid,
            Action::Search => &self.search,
        }
    }

    pub fn set(&mut self, a: Action, v: String) {
        match a {
            Action::Click => self.click = v,
            Action::Scroll => self.scroll = v,
            Action::Windows => self.windows = v,
            Action::Grid => self.grid = v,
            Action::Search => self.search = v,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Theme {
    #[default]
    Dark,
    Light,
    /// Bright yellow, like the browser extensions that made hints popular.
    Classic,
    /// See-through, picks light or dark text from what's behind it.
    Glass,
}

impl Theme {
    pub const ALL: [Theme; 4] = [Theme::Dark, Theme::Light, Theme::Classic, Theme::Glass];

    pub fn label(self) -> &'static str {
        match self {
            Theme::Dark => "Dark",
            Theme::Light => "Light",
            Theme::Classic => "Classic",
            Theme::Glass => "Glass",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ImageDetection {
    /// Only when the app shows nothing to the accessibility system.
    #[default]
    Auto,
    /// Always add what's found in the picture to what the app reports.
    Always,
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PointerAfter {
    /// Leave the pointer where the click happened, like a real click.
    #[default]
    Stay,
    /// Put it back where it was.
    Return,
    /// Park it in the bottom-right corner of the screen.
    Hide,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Labels {
    /// Keys used for labels, most comfortable first.
    #[serde(deserialize_with = "label_chars")]
    pub characters: String,
    /// Label text size in pixels (before HiDPI scaling).
    pub size: f32,
    pub theme: Theme,
    /// The same keys for the same buttons, every time.
    pub stable: bool,
    /// Hide labels until you type something (search first).
    pub hide_until_typed: bool,
}

pub const DEFAULT_CHARS: &str = "asdfjklghqweruiopzxcvnmtyb";

impl Default for Labels {
    fn default() -> Self {
        Labels {
            characters: DEFAULT_CHARS.into(),
            size: 13.0,
            theme: Theme::Dark,
            stable: false,
            hide_until_typed: false,
        }
    }
}

/// Label characters must be unique lowercase letters or digits; at least
/// two of them, or every label would be the same.
fn label_chars<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let s = String::deserialize(d)?;
    Ok(clean_label_chars(&s).unwrap_or_else(|| DEFAULT_CHARS.into()))
}

pub fn clean_label_chars(s: &str) -> Option<String> {
    let mut out = String::new();
    for c in s.chars().map(|c| c.to_ascii_lowercase()) {
        if (c.is_ascii_lowercase() || c.is_ascii_digit()) && !out.contains(c) {
            out.push(c);
        }
    }
    (out.chars().count() >= 2).then_some(out)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Click {
    /// Keep clicking: show labels again after each click, until Escape.
    pub chain: bool,
    pub pointer_after: PointerAfter,
    pub image_detection: ImageDetection,
    /// Also label the i3bar tray icons.
    pub tray_icons: bool,
    /// Read the windows you're not in while you work, so labels show at
    /// once.
    pub read_ahead: bool,
}

impl Default for Click {
    fn default() -> Self {
        Click {
            chain: false,
            pointer_after: PointerAfter::Stay,
            image_detection: ImageDetection::Auto,
            tray_icons: true,
            read_ahead: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Scroll {
    /// 1 (slow) to 10 (fast).
    pub speed: u8,
    /// Speed while holding Shift.
    pub dash_speed: u8,
    /// Leave scroll mode after this many seconds without a key press (0: never).
    pub auto_exit: u32,
    /// Number each scrollable area so you can pick one.
    pub show_numbers: bool,
    pub keys: ScrollKeys,
}

impl Default for Scroll {
    fn default() -> Self {
        Scroll {
            speed: 5,
            dash_speed: 9,
            auto_exit: 0,
            show_numbers: true,
            keys: ScrollKeys::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ScrollKeys {
    pub down: String,
    pub up: String,
    pub left: String,
    pub right: String,
    pub half_down: String,
    pub half_up: String,
    pub top: String,
    pub bottom: String,
}

impl Default for ScrollKeys {
    fn default() -> Self {
        ScrollKeys {
            down: "j".into(),
            up: "k".into(),
            left: "h".into(),
            right: "l".into(),
            half_down: "d".into(),
            half_up: "u".into(),
            top: "gg".into(),
            bottom: "G".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Windows {
    /// Show windows from every workspace, not just the visible ones.
    pub all_workspaces: bool,
    /// Keep small pictures of windows to show for hidden workspaces.
    pub thumbnails: bool,
}

impl Default for Windows {
    fn default() -> Self {
        Windows { all_workspaces: true, thumbnails: true }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    /// Show an icon in the system tray.
    pub tray_icon: bool,
    /// Play a soft click when clicking, and a bump when nothing matches.
    pub sounds: bool,
    /// Count clicks per day and per app (kept on this computer only).
    pub stats: bool,
    /// Turn Caps Lock into a Hyper key for your own shortcuts.
    pub caps_lock_hyper: bool,
    /// UI scale for the settings window; 0 works it out from Xft.dpi.
    pub ui_scale: f32,
    pub shortcuts: Shortcuts,
    pub labels: Labels,
    pub click: Click,
    pub scroll: Scroll,
    pub windows: Windows,
    /// WM_CLASS names of apps Homing stays out of.
    pub ignored_apps: Vec<String>,
    /// Monitors, most important first. With more than one connected, each
    /// one's labels start with keys of its own. Filled in the first time
    /// Homing sees more than one.
    #[serde(deserialize_with = "screen_list")]
    pub screens: Vec<Screen>,
}

/// A monitor, and the keys its labels start with.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct Screen {
    /// The name the monitor gives itself ("LG HDR 4K"), or
    /// "Built-in screen".
    pub name: String,
    /// Labels on this monitor start with one of these. Empty: Homing picks.
    pub keys: String,
}

/// The list of screens, or the name = "keys" table that came before it.
fn screen_list<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Screen>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either {
        List(Vec<Screen>),
        Table(BTreeMap<String, String>),
    }
    Ok(match Either::deserialize(d)? {
        Either::List(v) => v,
        Either::Table(t) => t.into_iter().map(|(name, keys)| Screen { name, keys }).collect(),
    })
}

impl Default for Config {
    fn default() -> Self {
        Config {
            tray_icon: true,
            sounds: false,
            stats: true,
            caps_lock_hyper: false,
            ui_scale: 0.0,
            shortcuts: Shortcuts::default(),
            labels: Labels::default(),
            click: Click::default(),
            scroll: Scroll::default(),
            windows: Windows::default(),
            ignored_apps: Vec::new(),
            screens: Vec::new(),
        }
    }
}

pub fn config_home() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

pub fn state_home() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("homing")
}

impl Config {
    pub fn path() -> PathBuf {
        config_home().join("homing").join("homing.toml")
    }

    pub fn parse(text: &str) -> Result<Config, toml::de::Error> {
        let mut c: Config = toml::from_str(text)?;
        c.fix();
        Ok(c)
    }

    /// Clamps values that came from a hand-edited file.
    fn fix(&mut self) {
        let d = Config::default();
        if !(8.0..=32.0).contains(&self.labels.size) {
            self.labels.size = d.labels.size;
        }
        self.scroll.speed = self.scroll.speed.clamp(1, 10);
        self.scroll.dash_speed = self.scroll.dash_speed.clamp(1, 10);
        if !(self.ui_scale == 0.0 || (0.5..=4.0).contains(&self.ui_scale)) {
            self.ui_scale = 0.0;
        }
        self.ignored_apps.retain(|a| !a.trim().is_empty());
        self.ignored_apps.dedup();
        let mut seen = std::collections::HashSet::new();
        self.screens.retain(|s| !s.name.trim().is_empty() && seen.insert(s.name.clone()));
        for s in &mut self.screens {
            s.keys = clean_label_chars(&s.keys).unwrap_or_default();
        }
    }

    pub fn load() -> Config {
        let path = Self::path();
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Config::default();
        };
        match Self::parse(&text) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("homing: {} is invalid ({e}); using defaults", path.display());
                let _ = std::fs::rename(&path, path.with_extension("toml.broken"));
                Config::default()
            }
        }
    }

    /// Writes the file atomically and returns what was written.
    pub fn save(&self) -> std::io::Result<String> {
        let path = Self::path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, &text)?;
        std::fs::rename(tmp, path)?;
        Ok(text)
    }

    /// Adds or removes an app from the ignored list. Returns true if it's
    /// now ignored.
    pub fn toggle_ignored(&mut self, class: &str) -> bool {
        if let Some(i) = self.ignored_apps.iter().position(|a| a.eq_ignore_ascii_case(class)) {
            self.ignored_apps.remove(i);
            false
        } else {
            self.ignored_apps.push(class.to_string());
            true
        }
    }

    pub fn ignores(&self, class: &str) -> bool {
        self.ignored_apps.iter().any(|a| a.eq_ignore_ascii_case(class))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_file_is_defaults() {
        assert_eq!(Config::parse("").unwrap(), Config::default());
    }

    #[test]
    fn round_trips() {
        let mut c = Config::default();
        c.labels.theme = Theme::Classic;
        c.shortcuts.grid = "Super+g".into();
        c.ignored_apps.push("Steam".into());
        let text = toml::to_string_pretty(&c).unwrap();
        assert_eq!(Config::parse(&text).unwrap(), c);
    }

    #[test]
    fn screens_keep_their_order() {
        let text = "[[screens]]\nname = \"LG HDR 4K\"\nkeys = \"asdf\"\n\n[[screens]]\nname = \"Built-in screen\"\nkeys = \"\"\n";
        let c = Config::parse(text).unwrap();
        let names: Vec<&str> = c.screens.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["LG HDR 4K", "Built-in screen"]);
        assert_eq!(Config::parse(&toml::to_string_pretty(&c).unwrap()).unwrap(), c);
        // The older table still loads.
        let c = Config::parse("[screens]\nLEFT = \"asdf\"\n").unwrap();
        assert_eq!(c.screens, [Screen { name: "LEFT".into(), keys: "asdf".into() }]);
    }

    #[test]
    fn bad_values_fall_back() {
        let c =
            Config::parse("[labels]\ncharacters = \"aaa\"\nsize = 200.0\n[scroll]\nspeed = 40\n")
                .unwrap();
        assert_eq!(c.labels.characters, DEFAULT_CHARS);
        assert_eq!(c.labels.size, 13.0);
        assert_eq!(c.scroll.speed, 10);
    }

    #[test]
    fn label_characters_are_cleaned() {
        assert_eq!(clean_label_chars("A S d;f").as_deref(), Some("asdf"));
        assert_eq!(clean_label_chars("x"), None);
    }

    #[test]
    fn ignoring_is_case_insensitive() {
        let mut c = Config::default();
        c.ignored_apps.push("Gimp".into());
        assert!(c.ignores("gimp"));
        assert!(!c.ignores("Inkscape"));
    }
}
