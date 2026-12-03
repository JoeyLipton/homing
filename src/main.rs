//! Homing: click, scroll and switch windows from the keyboard on X11.
//!
//! `homing` with no arguments starts the daemon (or opens settings if one
//! is already running). Most other commands are sent to the daemon over a
//! socket; see `homing help`.

mod a11y;
mod ahead;
mod app;
mod cmd;
mod config;
mod dbus;
mod hints;
mod i3;
mod ipc;
mod labels;
mod notify;
mod overview;
mod scene;
mod screens;
mod scroll;
mod setup;
mod sound;
mod stats;
mod ui;
mod views;
mod vision;
mod watch;
mod x11;

use std::process::ExitCode;
use std::time::Instant;

/// "0.1.0 (068bfb1)": the version and the commit it was built from.
pub fn version() -> String {
    let build = env!("HOMING_BUILD");
    if build.is_empty() {
        env!("CARGO_PKG_VERSION").to_string()
    } else {
        format!("{} ({build})", env!("CARGO_PKG_VERSION"))
    }
}

fn main() -> ExitCode {
    // Commands piped into `head` should just stop when it has enough, not
    // panic on the broken pipe. The daemon ignores SIGPIPE again later.
    // SAFETY: restoring a signal's default action has no preconditions.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("-h" | "--help" | "help") => {
            print!("{}", cmd::HELP);
            return ExitCode::SUCCESS;
        }
        Some("-V" | "--version" | "version") => {
            println!("homing {}", version());
            return ExitCode::SUCCESS;
        }
        Some("daemon") => return daemon(),
        Some("dump") => return dump(args.iter().any(|a| a == "--json")),
        Some("accessibility" | "a11y") => return accessibility(args.get(1).map(String::as_str)),
        Some("check" | "doctor") => return setup::check(),
        Some("setup") => return setup::setup(&args[1..]),
        _ => {}
    }

    let line = args.join(" ");
    if !line.is_empty()
        && let Err(e) = cmd::parse(&line)
    {
        eprintln!("homing: {e}");
        return ExitCode::from(2);
    }
    let text_status = args.first().map(String::as_str) == Some("status") && args.len() == 1;
    let request = if line.is_empty() {
        "settings"
    } else if text_status {
        // Asked as JSON, so the running daemon's build can be checked.
        "status --json"
    } else {
        line.as_str()
    };
    match ipc::send(request) {
        Ok(reply) => {
            let reply = reply.trim_end();
            if let Some(err) = reply.strip_prefix("error: ") {
                eprintln!("homing: {err}");
                return ExitCode::FAILURE;
            }
            if text_status {
                return print_status(reply);
            }
            if !reply.is_empty() && !line.is_empty() {
                println!("{reply}");
            }
            ExitCode::SUCCESS
        }
        Err(_) if line.is_empty() => daemon(),
        Err(_) if args[0] == "status" => {
            let json = args.iter().any(|a| a.contains("json"));
            println!("{}", if json { "{\"running\":false}" } else { "not running" });
            ExitCode::from(3)
        }
        Err(_) => {
            eprintln!("homing: it isn't running (start it with `homing`)");
            ExitCode::FAILURE
        }
    }
}

/// `homing status`: one line for status bars, plus a note when the running
/// Homing is a different build from this one (installed but not restarted).
fn print_status(json: &str) -> ExitCode {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    let state = if v["paused"].as_bool() == Some(true) { "paused" } else { "running" };
    println!("{state}, {}", v["mode"].as_str().unwrap_or("idle"));
    let running = v["version"].as_str().unwrap_or("an older build");
    if running != version() {
        eprintln!(
            "note: the running Homing is {running}, but this is {}. Restart it to use this one: homing quit, then homing",
            version()
        );
    }
    ExitCode::SUCCESS
}

fn daemon() -> ExitCode {
    let server = match ipc::Server::bind() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("homing: {e}");
            return ExitCode::FAILURE;
        }
    };
    match app::App::new(server).and_then(|mut a| a.run()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("homing: {e}");
            ExitCode::FAILURE
        }
    }
}

fn accessibility(arg: Option<&str>) -> ExitCode {
    let result = match arg {
        Some("on") => a11y::set_enabled(true).map(|()| "on"),
        Some("off") => a11y::set_enabled(false).map(|()| "off"),
        None | Some("status") => a11y::status().map(|s| if s.enabled { "on" } else { "off" }),
        Some(o) => {
            eprintln!("homing: unknown option `{o}` (on, off or status)");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(s) => {
            println!("accessibility: {s}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("homing: can't reach the accessibility service: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `homing dump`: what Homing sees in the focused window, and how long it
/// took to find out.
fn dump(json: bool) -> ExitCode {
    let xc = match x11::Xc::connect() {
        Ok(x) => x,
        Err(e) => {
            eprintln!("homing: can't open the display: {e}");
            return ExitCode::FAILURE;
        }
    };
    let Some(win) = xc.active_window() else {
        eprintln!("homing: no window is focused");
        return ExitCode::FAILURE;
    };
    let Some(rect) = xc.window_rect(win) else {
        eprintln!("homing: the focused window isn't on screen");
        return ExitCode::FAILURE;
    };
    let info = a11y::WindowInfo { pid: xc.pid(win), title: xc.title(win), rect, focused: true };
    let start = Instant::now();
    let result = a11y::bus_address(xc.at_spi_bus()).and_then(|a| a11y::A11y::connect(&a)).and_then(
        |mut a| {
            let frame = a.find_frame(&info)?;
            match frame {
                Some(f) => a.collect(&f, &info).map(Some),
                None => Ok(None),
            }
        },
    );
    let found = match result {
        Ok(Some(f)) => f,
        Ok(None) => {
            eprintln!(
                "homing: \"{}\" isn't on the accessibility bus. Run `homing check` to see why.",
                info.title
            );
            return ExitCode::FAILURE;
        }
        Err(e) => {
            eprintln!("homing: {e}");
            return ExitCode::FAILURE;
        }
    };
    let total = start.elapsed();
    if json {
        let els: Vec<_> = found
            .elements
            .iter()
            .chain(&found.scrollables)
            .map(|e| {
                serde_json::json!({
                    "role": a11y::roles::role::name(e.role),
                    "name": e.name,
                    "x": e.rect.x, "y": e.rect.y, "w": e.rect.w, "h": e.rect.h,
                    "scrollable": a11y::roles::role::SCROLLABLE.contains(&e.role),
                    "bus": e.obj.bus, "path": e.obj.path,
                })
            })
            .collect();
        let out = serde_json::json!({
            "window": info.title,
            "method": found.method.name(),
            "ms": total.as_secs_f64() * 1000.0,
            "elements": els,
        });
        println!("{out}");
        return ExitCode::SUCCESS;
    }
    println!(
        "{} — {} clickable, {} scrollable, found by {} in {:.1} ms",
        info.title,
        found.elements.len(),
        found.scrollables.len(),
        found.method.name(),
        total.as_secs_f64() * 1000.0
    );
    for e in found.elements.iter().chain(&found.scrollables) {
        let name: String = e.name.chars().take(48).collect();
        println!(
            "  {:<14} {:>5},{:<5} {:>4}x{:<4} {}",
            a11y::roles::role::name(e.role),
            e.rect.x,
            e.rect.y,
            e.rect.w,
            e.rect.h,
            name
        );
    }
    ExitCode::SUCCESS
}
