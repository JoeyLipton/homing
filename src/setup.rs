//! `homing check` and `homing setup`: getting apps to show Homing their
//! buttons.
//!
//! Two things have to be true for an app:
//!
//! 1. The session's accessibility flag was on when the app started. GTK and
//!    Qt apps look at it, as do Firefox and Chromium.
//! 2. For apps built on Chromium (Chrome, Electron apps like Discord,
//!    Obsidian, VS Code and Spotify), the app was started with
//!    `--force-renderer-accessibility`. Without it Chromium registers on the
//!    bus but keeps its tree empty. Most of these apps read extra flags from
//!    a file in ~/.config, so `homing setup` adds the flag there.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::a11y::{self, A11y, WindowInfo};
use crate::config::{Config, config_home};
use crate::x11::Xc;

pub const FLAG: &str = "--force-renderer-accessibility";
const MARK: &str = "# Added by `homing setup` so Homing can see this app's buttons";

/// A Chromium-based app and where it reads extra flags from.
struct ChromiumApp {
    name: &'static str,
    /// Any of these on PATH (or as a file) means it's installed.
    commands: &'static [&'static str],
    target: Target,
}

enum Target {
    /// One flag per line (or space separated) in this file under ~/.config.
    FlagsFile(&'static str),
    /// No flags file: override the desktop entry with this id instead.
    Desktop(&'static str),
}

const APPS: &[ChromiumApp] = &[
    ChromiumApp {
        name: "Chromium",
        commands: &["chromium"],
        target: Target::FlagsFile("chromium-flags.conf"),
    },
    ChromiumApp {
        name: "Google Chrome",
        commands: &["google-chrome-stable", "google-chrome"],
        target: Target::FlagsFile("chrome-flags.conf"),
    },
    ChromiumApp {
        name: "Brave",
        commands: &["brave"],
        target: Target::FlagsFile("brave-flags.conf"),
    },
    ChromiumApp {
        name: "Vivaldi",
        commands: &["vivaldi-stable"],
        target: Target::FlagsFile("vivaldi-stable.conf"),
    },
    ChromiumApp {
        name: "Electron apps",
        commands: &["electron"],
        target: Target::FlagsFile("electron-flags.conf"),
    },
    ChromiumApp {
        name: "VS Code",
        commands: &["code"],
        target: Target::FlagsFile("code-flags.conf"),
    },
    ChromiumApp {
        name: "Spotify",
        commands: &["spotify"],
        target: Target::FlagsFile("spotify-flags.conf"),
    },
    ChromiumApp {
        name: "Obsidian",
        commands: &["obsidian"],
        target: Target::FlagsFile("obsidian/user-flags.conf"),
    },
    ChromiumApp { name: "Discord", commands: &["discord"], target: Target::Desktop("discord") },
    ChromiumApp { name: "Slack", commands: &["slack"], target: Target::Desktop("slack") },
    ChromiumApp {
        name: "Signal",
        commands: &["signal-desktop"],
        target: Target::Desktop("signal-desktop"),
    },
];

fn on_path(cmd: &str) -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file()))
        .unwrap_or(false)
}

/// Every versioned Arch electron (electron37, electron43…) installed.
fn versioned_electrons() -> Vec<String> {
    let mut out = Vec::new();
    for dir in ["/usr/bin", "/usr/local/bin"] {
        let Ok(rd) = std::fs::read_dir(dir) else { continue };
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if let Some(v) = n.strip_prefix("electron")
                && !v.is_empty()
                && v.chars().all(|c| c.is_ascii_digit())
            {
                out.push(n);
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// What `homing setup` would change: (app name, file, the new contents).
fn plan() -> Vec<(String, PathBuf, String)> {
    let cfg = config_home();
    let mut out = Vec::new();
    for app in APPS {
        if !app.commands.iter().any(|c| on_path(c)) {
            continue;
        }
        let change = match app.target {
            Target::FlagsFile(f) => with_flag(&cfg.join(f)).map(|t| (cfg.join(f), t)),
            Target::Desktop(id) => desktop_override(id),
        };
        if let Some((path, text)) = change {
            out.push((app.name.to_string(), path, text));
        }
    }
    for e in versioned_electrons() {
        let path = cfg.join(format!("{e}-flags.conf"));
        if let Some(text) = with_flag(&path) {
            out.push((format!("Electron apps ({e})"), path, text));
        }
    }
    out
}

/// A flags file's contents with the flag added, or None if it's there.
fn with_flag(path: &Path) -> Option<String> {
    let old = std::fs::read_to_string(path).unwrap_or_default();
    if old.split_whitespace().any(|w| w == FLAG) {
        return None;
    }
    let mut new = old;
    if !new.is_empty() && !new.ends_with('\n') {
        new.push('\n');
    }
    new.push_str(MARK);
    new.push('\n');
    new.push_str(FLAG);
    new.push('\n');
    Some(new)
}

fn data_dirs() -> Vec<PathBuf> {
    let dirs =
        std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    dirs.split(':').filter(|d| !d.is_empty()).map(PathBuf::from).collect()
}

fn data_home() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(
        || PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"),
    )
}

/// A copy of the system desktop entry `id` with the flag added to every
/// Exec line, for ~/.local/share/applications. None if there's no entry or
/// the user's own copy already has the flag.
fn desktop_override(id: &str) -> Option<(PathBuf, String)> {
    let user = data_home().join("applications").join(format!("{id}.desktop"));
    let source = if user.exists() {
        user.clone()
    } else {
        data_dirs()
            .into_iter()
            .map(|d| d.join("applications").join(format!("{id}.desktop")))
            .find(|p| p.exists())?
    };
    let text = std::fs::read_to_string(&source).ok()?;
    if text.contains(FLAG) {
        return None;
    }
    let mut out = String::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Exec=") {
            out.push_str(&format!("Exec={}\n", add_to_exec(rest)));
        } else {
            out.push_str(line);
            out.push('\n');
        }
        if line.trim() == "[Desktop Entry]" {
            out.push_str(MARK);
            out.push('\n');
        }
    }
    Some((user, out))
}

/// Puts the flag right after the program in an Exec line, before field
/// codes like %U.
fn add_to_exec(exec: &str) -> String {
    let mut words = exec.split(' ');
    let prog = words.next().unwrap_or_default();
    let rest: Vec<&str> = words.collect();
    if rest.is_empty() {
        format!("{prog} {FLAG}")
    } else {
        format!("{prog} {FLAG} {}", rest.join(" "))
    }
}

/// Removes what `homing setup` added.
fn undo() -> Vec<PathBuf> {
    let cfg = config_home();
    let mut changed = Vec::new();
    let mut files: Vec<PathBuf> = APPS
        .iter()
        .filter_map(|a| match a.target {
            Target::FlagsFile(f) => Some(cfg.join(f)),
            Target::Desktop(_) => None,
        })
        .collect();
    files.extend(versioned_electrons().into_iter().map(|e| cfg.join(format!("{e}-flags.conf"))));
    for f in files {
        let Ok(text) = std::fs::read_to_string(&f) else { continue };
        if !text.contains(MARK) {
            continue;
        }
        let mut out = String::new();
        let mut skip_next_flag = false;
        for line in text.lines() {
            if line == MARK {
                skip_next_flag = true;
                continue;
            }
            if skip_next_flag && line.trim() == FLAG {
                skip_next_flag = false;
                continue;
            }
            skip_next_flag = false;
            out.push_str(line);
            out.push('\n');
        }
        let ok =
            if out.trim().is_empty() { std::fs::remove_file(&f) } else { std::fs::write(&f, out) };
        if ok.is_ok() {
            changed.push(f);
        }
    }
    for a in APPS {
        if let Target::Desktop(id) = a.target {
            let p = data_home().join("applications").join(format!("{id}.desktop"));
            if std::fs::read_to_string(&p).is_ok_and(|t| t.contains(MARK))
                && std::fs::remove_file(&p).is_ok()
            {
                changed.push(p);
            }
        }
    }
    changed
}

fn ask(question: &str) -> bool {
    print!("{question} [Y/n] ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    if std::io::stdin().lock().read_line(&mut line).is_err() {
        return false;
    }
    let a = line.trim().to_ascii_lowercase();
    a.is_empty() || a == "y" || a == "yes"
}

fn short(p: &Path) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    match p.to_string_lossy().strip_prefix(&home) {
        Some(rest) if !home.is_empty() => format!("~{rest}"),
        _ => p.display().to_string(),
    }
}

pub fn setup(args: &[String]) -> ExitCode {
    let yes = args.iter().any(|a| a == "--yes" || a == "-y");
    if args.iter().any(|a| a == "--undo") {
        let changed = undo();
        if changed.is_empty() {
            println!("Nothing to undo.");
        }
        for p in changed {
            println!("Removed the flag from {}", short(&p));
        }
        println!("Accessibility stays on; `homing accessibility off` turns it off.");
        return ExitCode::SUCCESS;
    }

    match a11y::status() {
        Ok(s) if s.enabled => println!("Accessibility is on."),
        Ok(_) => match a11y::set_enabled(true) {
            Ok(()) => {
                println!("Turned accessibility on. Apps that are already open need a restart.")
            }
            Err(e) => {
                eprintln!("homing: couldn't turn accessibility on: {e}");
                return ExitCode::FAILURE;
            }
        },
        Err(e) => {
            eprintln!(
                "homing: can't reach the accessibility service (is at-spi2-core installed?): {e}"
            );
            return ExitCode::FAILURE;
        }
    }

    let changes = plan();
    if changes.is_empty() {
        println!("Chromium-based apps are already set up (or none are installed).");
        return ExitCode::SUCCESS;
    }
    println!("\nApps built on Chromium only show their buttons when started with");
    println!("{FLAG}. Homing can add it for:\n");
    for (name, path, _) in &changes {
        println!("  {name:<24} {}", short(path));
    }
    println!(
        "\nIt makes these apps use a little more memory. `homing setup --undo` takes it out again."
    );
    if !yes && !ask("\nAdd the flag?") {
        println!("Left them as they are.");
        return ExitCode::SUCCESS;
    }
    let mut failed = false;
    for (name, path, text) in changes {
        let r = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&path, text));
        match r {
            Ok(()) => println!("  ✓ {name}"),
            Err(e) => {
                failed = true;
                eprintln!("  ✗ {name}: {e}");
            }
        }
    }
    println!("\nRestart those apps (close every window) for it to take effect.");
    if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}

/// Whether a process is built on a toolkit that talks to the accessibility
/// system (GTK, Qt, Firefox's engine). If such an app isn't on the bus, it
/// was opened before accessibility was turned on and needs a restart.
pub fn uses_accessible_toolkit(pid: u32) -> bool {
    const LIBS: &[&str] = &[
        "libgtk-3.so",
        "libgtk-4.so",
        "libQt5Gui.so",
        "libQt6Gui.so",
        "libxul.so",
        "libatk-bridge-2.0.so",
    ];
    std::fs::read_to_string(format!("/proc/{pid}/maps"))
        .map(|maps| maps.lines().any(|l| LIBS.iter().any(|lib| l.contains(lib))))
        .unwrap_or(false)
}

/// Whether a running process was started with the flag.
fn has_flag(pid: u32) -> bool {
    std::fs::read(format!("/proc/{pid}/cmdline"))
        .map(|c| c.split(|&b| b == 0).any(|a| a == FLAG.as_bytes()))
        .unwrap_or(false)
}

/// How Homing sees one open window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WinState {
    /// This many things to click.
    Ok(usize),
    /// On the bus, but on a workspace that isn't showing.
    Hidden,
    /// Not on the accessibility bus: started before accessibility was on.
    NotOnBus,
    /// Built on Chromium and started without the flag.
    NeedsFlag,
    /// On the bus but showing nothing (Homing falls back to the picture).
    NoButtons,
}

#[derive(Debug, Clone)]
pub struct WinReport {
    pub class: String,
    pub state: WinState,
}

/// Checks every open window.
pub fn report(xc: &Xc, bus: &mut A11y) -> Vec<WinReport> {
    let mut out: Vec<WinReport> = Vec::new();
    let active = xc.active_window();
    for w in xc.clients() {
        let Some((_, class)) = xc.wm_class(w) else { continue };
        if class.eq_ignore_ascii_case("homing") {
            continue;
        }
        let pid = xc.pid(w);
        // Windows on hidden workspaces are unmapped and show nothing, so
        // there's nothing to count for them.
        let visible = xc.window_rect(w);
        let info = WindowInfo {
            pid,
            title: xc.title(w),
            rect: visible.unwrap_or_default(),
            focused: active == Some(w),
        };
        let found = bus.find_frame(&info).ok().flatten();
        let state = match found {
            None => WinState::NotOnBus,
            Some(frame) => {
                let unflagged = bus.is_chromium(&frame.bus) && !pid.is_some_and(has_flag);
                if visible.is_none() {
                    if unflagged { WinState::NeedsFlag } else { WinState::Hidden }
                } else {
                    let n = bus.collect(&frame, &info).map(|f| f.elements.len()).unwrap_or(0);
                    match (n, unflagged) {
                        (0, true) => WinState::NeedsFlag,
                        (0, false) => WinState::NoButtons,
                        (n, _) => WinState::Ok(n),
                    }
                }
            }
        };
        out.push(WinReport { class, state });
    }
    out
}

/// Chromium-based apps that `apply` would set up.
pub fn pending() -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for (n, _, _) in plan() {
        // All the versioned Electrons count as one.
        let n = if n.starts_with("Electron apps") { "Electron apps".to_string() } else { n };
        if !names.contains(&n) {
            names.push(n);
        }
    }
    names
}

/// Adds the flag for every installed Chromium-based app. Returns how many
/// files were written.
pub fn apply() -> Result<usize, String> {
    let mut n = 0;
    for (name, path, text) in plan() {
        path.parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&path, text))
            .map_err(|e| format!("{name}: {e}"))?;
        n += 1;
    }
    Ok(n)
}

/// Takes the flag out again. Returns how many files were changed.
pub fn undo_all() -> usize {
    undo().len()
}

pub fn check() -> ExitCode {
    let mut ok = true;
    let xc = match Xc::connect() {
        Ok(x) => x,
        Err(e) => {
            println!("✗ X display: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("✓ X display {}", std::env::var("DISPLAY").unwrap_or_default());
    if crate::x11::input::has_xtest(&xc) {
        println!("✓ XTEST (for clicking)");
    } else {
        ok = false;
        println!("✗ No XTEST extension: Homing can't click");
    }
    if xc.compositor_running() {
        println!("✓ Compositor running (labels are see-through)");
    } else {
        println!("! No compositor: labels still work, with square corners");
    }
    let daemon = crate::ipc::send("status --json").ok();
    match &daemon {
        Some(s) if s.contains("\"running\":true") => println!("✓ Homing is running"),
        _ => println!("! Homing isn't running (start it with `homing`)"),
    }
    let cfg = Config::load();
    let keys: Vec<String> = crate::config::Action::ALL
        .iter()
        .filter(|a| !cfg.shortcuts.get(**a).is_empty())
        .map(|a| {
            format!(
                "{} {}",
                crate::x11::keys::pretty(cfg.shortcuts.get(*a)),
                a.label().to_lowercase()
            )
        })
        .collect();
    println!("  Shortcuts: {}", keys.join(", "));

    match a11y::status() {
        Ok(s) if s.enabled => println!("✓ Accessibility is on"),
        Ok(_) => {
            ok = false;
            println!("✗ Accessibility is off: run `homing setup`");
        }
        Err(e) => {
            ok = false;
            println!("✗ Can't reach the accessibility service: {e}");
        }
    }
    let mut bus = match a11y::bus_address(xc.at_spi_bus()).and_then(|a| A11y::connect(&a)) {
        Ok(b) => b,
        Err(e) => {
            println!("✗ Can't connect to the accessibility bus: {e}");
            return ExitCode::FAILURE;
        }
    };

    println!("\nOpen windows:");
    let rows = report(&xc, &mut bus);
    let need_restart = rows.iter().any(|r| r.state == WinState::NotOnBus);
    let need_flag = rows.iter().any(|r| r.state == WinState::NeedsFlag);
    for r in &rows {
        let ignored = if cfg.ignores(&r.class) { " (ignored in settings)" } else { "" };
        let (mark, text) = match r.state {
            WinState::Ok(n) => ("✓", format!("{n} things to click")),
            WinState::Hidden => ("✓", "on the bus (on another workspace)".into()),
            WinState::NotOnBus => ("✗", "not on the accessibility bus: restart it".into()),
            WinState::NeedsFlag => ("!", format!("built on Chromium and started without {FLAG}")),
            WinState::NoButtons => {
                ("!", "shows no buttons (Homing will look at the picture instead)".into())
            }
        };
        println!("  {mark} {:<22} {text}{ignored}", r.class);
    }
    if need_flag {
        println!("\nRun `homing setup` to add {FLAG} to Chromium-based apps, then restart them.");
    }
    if need_restart {
        println!("\nApps started before accessibility was turned on need a restart.");
    }
    if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_goes_before_field_codes() {
        assert_eq!(add_to_exec("/usr/bin/discord %U"), format!("/usr/bin/discord {FLAG} %U"));
        assert_eq!(add_to_exec("slack"), format!("slack {FLAG}"));
    }
}
