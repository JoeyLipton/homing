//! Commands, from the command line or the socket.

use crate::x11::input::ClickKind;

pub const HELP: &str = "\
homing: click, scroll and switch windows from the keyboard.

Usage:
  homing                       start, or open settings if it's running
  homing click [right|middle|double]
                               show labels and click one
  homing search                show labels and search their text
  homing scroll                scroll with the keyboard
  homing windows               pick a window from every workspace
  homing grid                  click anywhere using a grid
  homing settings [page]       open settings (general, clicking, scrolling,
                               windows, shortcuts, apps, stats, about)
  homing pause | resume | toggle
  homing status [--json]
  homing check                 check that everything Homing needs is set up
  homing setup                 turn on accessibility so apps show their buttons
  homing accessibility on|off  turn the accessibility flag on or off
  homing dump [--json]         list what Homing sees in the focused window
  homing stats                 usage totals
  homing reload | quit
  homing version

Keys in click mode:
  letters        type a label (Shift: right click, Ctrl: middle, Alt: double)
  /              search the text of buttons and links
  Tab            switch to the grid
  Backspace      undo a letter
  Escape         close
";

#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    Click(Option<ClickKind>),
    Search,
    Scroll,
    Windows,
    Grid,
    Settings(Option<String>),
    Pause,
    Resume,
    Toggle,
    Status { json: bool },
    Stats,
    Reload,
    Quit,
}

pub const PAGES: &[&str] =
    &["general", "clicking", "scrolling", "windows", "shortcuts", "apps", "stats", "about"];

pub fn parse(line: &str) -> Result<Cmd, String> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let (first, rest) = words.split_first().ok_or("no command given")?;
    let arg = rest.first().copied();
    let none_expected = |c: Cmd| {
        if rest.is_empty() { Ok(c) } else { Err(format!("`{first}` takes no arguments")) }
    };
    match *first {
        "click" => match arg {
            None => Ok(Cmd::Click(None)),
            Some("left") => Ok(Cmd::Click(Some(ClickKind::LEFT))),
            Some("right") => Ok(Cmd::Click(Some(ClickKind::RIGHT))),
            Some("middle") => Ok(Cmd::Click(Some(ClickKind::MIDDLE))),
            Some("double") => Ok(Cmd::Click(Some(ClickKind::DOUBLE))),
            Some(o) => Err(format!("unknown click `{o}` (try left, right, middle or double)")),
        },
        "search" => none_expected(Cmd::Search),
        "scroll" => none_expected(Cmd::Scroll),
        "windows" | "overview" => none_expected(Cmd::Windows),
        "grid" => none_expected(Cmd::Grid),
        "settings" | "prefs" => match arg {
            None => Ok(Cmd::Settings(None)),
            Some(p) if PAGES.contains(&p) => Ok(Cmd::Settings(Some(p.to_string()))),
            Some(p) => Err(format!("unknown settings page `{p}` (pages: {})", PAGES.join(", "))),
        },
        "pause" => none_expected(Cmd::Pause),
        "resume" => none_expected(Cmd::Resume),
        "toggle" => none_expected(Cmd::Toggle),
        "status" => match arg {
            None => Ok(Cmd::Status { json: false }),
            Some("--json" | "json") => Ok(Cmd::Status { json: true }),
            Some(o) => Err(format!("unknown option `{o}`")),
        },
        "stats" => none_expected(Cmd::Stats),
        "reload" => none_expected(Cmd::Reload),
        "quit" | "stop" => none_expected(Cmd::Quit),
        other => Err(format!("unknown command `{other}` (see `homing help`)")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses() {
        assert_eq!(parse("click"), Ok(Cmd::Click(None)));
        assert_eq!(parse("click right"), Ok(Cmd::Click(Some(ClickKind::RIGHT))));
        assert_eq!(parse("settings shortcuts"), Ok(Cmd::Settings(Some("shortcuts".into()))));
        assert_eq!(parse("status --json"), Ok(Cmd::Status { json: true }));
        assert!(parse("click sideways").is_err());
        assert!(parse("scroll now").is_err());
        assert!(parse("dance").is_err());
        assert!(parse("").is_err());
    }
}
