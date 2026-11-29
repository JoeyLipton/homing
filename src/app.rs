//! The daemon: owns the X connection, the settings and whatever mode is
//! active, and runs a single-threaded event loop over the X socket, the
//! command socket and the config file.

use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::xproto::*;

use crate::a11y::{self, A11y, Rect};
use crate::cmd::{self, Cmd};
use crate::config::{Action, Config, ImageDetection, PointerAfter};
use crate::hints::{self, Hints, Outcome, Setup, Target};
use crate::i3;
use crate::ipc;
use crate::labels;
use crate::notify;
use crate::overview::{self, Overview, Pick, Thumbs, Win};
use crate::scene::LabelStyle;
use crate::screens;
use crate::scroll::{ScrollMode, Step};
use crate::setup;
use crate::sound::{Player, Sound};
use crate::stats::{self, Stats};
use crate::ui::{self, Fonts, Painter};
use crate::views::settings::{self, Page, Settings};
use crate::views::{Ctx, StatsView, Status, UiCmd, menu};
use crate::vision;
use crate::watch::FileWatch;
use crate::x11::hyper;
use crate::x11::input::{self, ClickKind};
use crate::x11::keys::{self, Grabs, Key, KeyMap};
use crate::x11::overlay::Overlay;
use crate::x11::surface::Surface;
use crate::x11::tray::Tray;
use crate::x11::{self, Monitor, Res, Xc};

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

/// The focused window when a mode started.
#[derive(Debug, Clone)]
struct Focus {
    win: Option<Window>,
    class: String,
    /// The window's content area, or the monitor when nothing is focused.
    rect: Rect,
}

enum Mode {
    Idle,
    Click {
        hints: Hints,
        focus: Focus,
        chain: bool,
    },
    Scroll {
        scroll: ScrollMode,
        focus: Focus,
        /// Where the pointer was before we parked it in the scroll area.
        pointer: (i16, i16),
    },
    /// Every window as a card.
    Windows {
        overview: Overview,
        focus: Focus,
    },
    /// Click anywhere: pick a cell, then a spot inside it.
    Grid {
        hints: Hints,
        focus: Focus,
        /// The cell picked first, once there is one.
        cell: Option<Rect>,
        forced: Option<ClickKind>,
    },
}

impl Mode {
    fn name(&self) -> &'static str {
        match self {
            Mode::Idle => "idle",
            Mode::Click { .. } => "click",
            Mode::Scroll { .. } => "scroll",
            Mode::Grid { .. } => "grid",
            Mode::Windows { .. } => "windows",
        }
    }

    fn focus(&self) -> Option<&Focus> {
        match self {
            Mode::Idle => None,
            Mode::Click { focus, .. }
            | Mode::Scroll { focus, .. }
            | Mode::Grid { focus, .. }
            | Mode::Windows { focus, .. } => Some(focus),
        }
    }
}

pub struct App {
    xc: Xc,
    cfg: Config,
    fonts: Fonts,
    /// Device pixels per logical pixel, from Xft.dpi.
    scale: f32,
    monitors: Vec<Monitor>,
    overlay: Overlay,
    keymap: KeyMap,
    grabs: Grabs,
    ipc: ipc::Server,
    watch: Option<FileWatch>,
    /// What we last wrote to (or read from) the config file, so our own
    /// saves don't count as edits.
    last_written: Option<String>,
    a11y: Option<A11y>,
    mode: Mode,
    paused: bool,
    store: labels::Store,
    modifier_codes: Vec<u8>,
    /// When to show click labels again (click chains).
    chain_at: Option<Instant>,
    /// Window snapshots for the overview.
    thumbs: Thumbs,
    /// When to snapshot the focused window.
    thumb_at: Option<Instant>,
    /// When to ask the focused window's app for its buttons ahead of time.
    warm_at: Option<Instant>,
    stats: Stats,
    sound: Player,
    tray: Tray,
    tray_dirty: bool,
    /// When to check that the tray took our icon, and how long to wait
    /// after that if it didn't.
    redock_at: Option<Instant>,
    redock_wait: Duration,
    menu: Option<Surface>,
    settings: Option<(Surface, Settings)>,
    ui_cmds: Vec<UiCmd>,
    /// What the settings window shows that's slow to work out (the Apps
    /// page), refreshed on request.
    view_status: Status,
    /// When Caps Lock was last turned (back) into Hyper.
    hyper_at: Option<Instant>,
    /// A modifier pressed on its own, maybe about to be a tap shortcut.
    tap: Option<(u8, Instant)>,
    /// Apps already told they need a restart to share their buttons.
    told_restart: std::collections::HashSet<u32>,
    /// XTEST devices: their events are our own clicks and keys.
    xtest_devices: Vec<u16>,
    running: bool,
}

const TRAY_SIZE: u16 = 22;
/// i3bar rebuilds its bars when monitors change, which can drop our icon
/// without the tray itself going away. Waits double up to the last one.
const REDOCK_FIRST_WAIT: Duration = Duration::from_millis(500);
const REDOCK_LAST_WAIT: Duration = Duration::from_secs(16);

impl App {
    pub fn new(ipc: ipc::Server) -> Res<App> {
        let xc = Xc::connect()?;
        if !input::has_xtest(&xc) {
            return Err("the X server has no XTEST extension, so Homing can't click".into());
        }
        let cfg = Config::load();
        let scale = if cfg.ui_scale > 0.0 {
            cfg.ui_scale
        } else {
            xc.xft_dpi().map_or(1.0, |d| (d / 96.0).clamp(1.0, 3.0))
        };
        xc.conn.change_window_attributes(
            xc.root,
            &ChangeWindowAttributesAux::new()
                .event_mask(EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY),
        )?;
        xc.conn.randr_select_input(
            xc.root,
            randr::NotifyMask::SCREEN_CHANGE
                | randr::NotifyMask::CRTC_CHANGE
                | randr::NotifyMask::OUTPUT_CHANGE,
        )?;
        xc.watch_selection(xc.cm_selection)?;
        xc.watch_selection(xc.tray_selection)?;
        // Held keys then send one release at the end instead of a
        // release/press pair per repeat, so scroll mode knows when you let go.
        xc.detectable_autorepeat();
        let keymap = KeyMap::load(&xc)?;
        let watch = FileWatch::new(&Config::path())
            .map_err(|e| eprintln!("homing: not watching the config file for edits: {e}"))
            .ok();
        let last_written = std::fs::read_to_string(Config::path()).ok();
        let modifier_codes = input::modifier_keycodes(&xc);
        let mut app = App {
            xc,
            cfg,
            fonts: Fonts::new(),
            scale,
            monitors: Vec::new(),
            overlay: Overlay::new(),
            keymap,
            grabs: Grabs::default(),
            ipc,
            watch,
            last_written,
            a11y: None,
            mode: Mode::Idle,
            paused: false,
            store: labels::Store::load(),
            modifier_codes,
            chain_at: None,
            thumbs: Thumbs::default(),
            thumb_at: None,
            warm_at: None,
            stats: Stats::load(),
            sound: Player::new(),
            tray: Tray::new(),
            tray_dirty: true,
            redock_at: None,
            redock_wait: REDOCK_FIRST_WAIT,
            menu: None,
            settings: None,
            ui_cmds: Vec::new(),
            view_status: Status::default(),
            hyper_at: None,
            tap: None,
            told_restart: std::collections::HashSet::new(),
            xtest_devices: Vec::new(),
            running: true,
        };
        app.xtest_devices = app.xc.raw_input();
        app.apply_hyper();
        app.refresh_monitors()?;
        app.regrab();
        app.ensure_accessibility();
        app.dock_tray();
        Ok(app)
    }

    pub fn run(&mut self) -> Res<()> {
        // SAFETY: installing a handler that only stores to an atomic.
        unsafe {
            libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
            libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
            libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        }
        let xfd = self.xc.conn.stream().as_raw_fd();
        let ifd = self.ipc.fd();
        let wfd = self.watch.as_ref().map_or(-1, FileWatch::fd);
        while self.running && !STOP.load(Ordering::SeqCst) {
            // Writing to the X server can pull pending events into x11rb's
            // buffer, where poll() can't see them. Keep going until a round
            // handles nothing, so no event waits for the next wake-up.
            self.drain()?;
            loop {
                self.tick();
                self.process_ui();
                self.xc.conn.flush()?;
                if !self.drain()? {
                    break;
                }
            }
            if !self.running {
                break;
            }
            let mut fds: Vec<libc::pollfd> = [xfd, ifd, wfd]
                .into_iter()
                .map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 })
                .collect();
            let timeout = self.timeout_ms();
            // SAFETY: `fds` holds `fds.len()` initialised pollfd structs.
            unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
            if fds[0].revents & (libc::POLLHUP | libc::POLLERR) != 0 {
                return Err("lost the connection to the X server".into());
            }
            if fds[1].revents & libc::POLLIN != 0 {
                self.handle_ipc();
            }
            if fds[2].revents & libc::POLLIN != 0
                && self.watch.as_ref().is_some_and(FileWatch::changed)
            {
                self.config_file_changed();
            }
        }
        self.shutdown();
        Ok(())
    }

    /// Handles every event already received. Returns whether there were any.
    fn drain(&mut self) -> Res<bool> {
        let mut any = false;
        while let Some(ev) = self.xc.conn.poll_for_event()? {
            self.handle_event(ev)?;
            any = true;
        }
        Ok(any)
    }

    fn shutdown(&mut self) {
        self.leave_mode();
        self.close_menu();
        if let Some((s, _)) = self.settings.take() {
            s.destroy(&self.xc);
        }
        self.tray.undock(&self.xc);
        if let Err(e) = hyper::disable(&self.xc) {
            eprintln!("homing: couldn't give Caps Lock back: {e}");
        }
        self.grabs.release(&self.xc, &self.keymap);
        self.overlay.destroy(&self.xc);
        self.store.save();
        self.stats.save();
        let _ = self.xc.conn.flush();
    }

    fn timeout_ms(&self) -> i32 {
        let mut next =
            [self.chain_at, self.thumb_at, self.warm_at, self.stats.save_due(), self.redock_at]
                .into_iter()
                .flatten()
                .min();
        if let Mode::Scroll { scroll, .. } = &self.mode {
            for t in [scroll.next_tick(), scroll.auto_exit_at()].into_iter().flatten() {
                next = Some(next.map_or(t, |n| n.min(t)));
            }
        }
        match next {
            Some(t) => t.saturating_duration_since(Instant::now()).as_millis().min(60_000) as i32,
            None => 60_000,
        }
    }

    fn tick(&mut self) {
        let now = Instant::now();
        if let Some(t) = self.chain_at
            && now >= t
        {
            self.chain_at = None;
            if matches!(self.mode, Mode::Idle) {
                self.start_click(None, false, true);
            }
        }
        if self.redock_at.is_some_and(|t| now >= t) {
            self.check_dock();
        }
        if self.stats.save_due().is_some_and(|t| now >= t) {
            self.stats.save();
        }
        self.sound.reap();
        if self.warm_at.is_some_and(|t| now >= t) {
            self.warm_at = None;
            self.warm_up();
        }
        if let Some(t) = self.thumb_at
            && now >= t
        {
            self.thumb_at = None;
            self.snapshot_focused();
        }
        if let Mode::Scroll { scroll, .. } = &mut self.mode {
            if let Some((dx, dy)) = scroll.tick(now) {
                let _ = input::wheel(&self.xc, dx, dy);
            }
            if scroll.auto_exit_at().is_some_and(|t| now >= t) {
                self.leave_mode();
            }
        }
    }

    // ---- settings -------------------------------------------------------

    fn config_file_changed(&mut self) {
        let Ok(text) = std::fs::read_to_string(Config::path()) else { return };
        if self.last_written.as_deref() == Some(text.as_str()) {
            return;
        }
        self.last_written = Some(text.clone());
        match Config::parse(&text) {
            Ok(c) => {
                self.cfg = c;
                if self.cfg.caps_lock_hyper != hyper::active() {
                    self.apply_hyper();
                }
                self.regrab();
                eprintln!("homing: reloaded {}", Config::path().display());
            }
            Err(e) => eprintln!("homing: ignoring the edit to {}: {e}", Config::path().display()),
        }
    }

    fn regrab(&mut self) {
        self.grabs.regrab(&self.xc, &self.keymap, &self.cfg.shortcuts);
        let failed: Vec<String> = self
            .grabs
            .failed
            .iter()
            .map(|a| {
                format!("{} ({})", a.label(), crate::x11::keys::pretty(self.cfg.shortcuts.get(*a)))
            })
            .collect();
        if !failed.is_empty() {
            notify::send(
                "Some shortcuts are taken",
                &format!(
                    "Another program already uses {}. Pick other keys in Settings › Shortcuts, or bind `homing click` in your i3 config.",
                    failed.join(", ")
                ),
                false,
            );
        }
    }

    fn refresh_monitors(&mut self) -> Res<()> {
        self.monitors = self.xc.monitors();
        let compositor = self.xc.compositor_running();
        self.overlay.configure(&self.xc, &self.monitors, compositor)
    }

    /// Turns on the session's accessibility flag if it's off. Apps read it
    /// when they start, so the ones already open need a restart.
    fn ensure_accessibility(&mut self) {
        match a11y::status() {
            Ok(s) if s.enabled => {}
            Ok(_) => match a11y::set_enabled(true) {
                Ok(()) => notify::send(
                    "Accessibility is now on",
                    "Apps that were already open need a restart before Homing can see their buttons. Run `homing check` to see which.",
                    false,
                ),
                Err(e) => eprintln!("homing: couldn't turn on accessibility: {e}"),
            },
            Err(e) => eprintln!("homing: can't reach the accessibility service: {e}"),
        }
    }

    // ---- events ---------------------------------------------------------

    fn handle_event(&mut self, ev: Event) -> Res<()> {
        match ev {
            Event::KeyPress(e) => self.on_key(e),
            // Keys from any device count, including XTEST (our own fake key
            // events are only modifier releases, which can't complete a tap).
            // While a mode holds the keyboard these don't come; on_key and
            // KeyRelease handle taps then.
            Event::XinputRawKeyPress(e) => self.tap_press(e.detail as u8),
            Event::XinputRawKeyRelease(e) => self.tap_release(e.detail as u8),
            Event::XinputRawButtonPress(e) if !self.xtest_devices.contains(&e.sourceid) => {
                self.tap = None;
                // A real click while labels are up: they're out of date.
                if !matches!(self.mode, Mode::Idle) {
                    self.chain_at = None;
                    self.leave_mode();
                }
            }
            Event::ButtonPress(e) => {
                self.on_button(e.event, e.detail, e.event_x, e.event_y, e.root_x, e.root_y, true)
            }
            Event::ButtonRelease(e) => {
                self.on_button(e.event, e.detail, e.event_x, e.event_y, e.root_x, e.root_y, false)
            }
            Event::MotionNotify(e) => {
                if let Some(s) = self.surface_mut(e.event) {
                    let (x, y) = s.logical(e.event_x, e.event_y);
                    if s.input.motion(x, y) {
                        s.dirty = true;
                    }
                }
            }
            Event::LeaveNotify(e) => {
                if let Some(s) = self.surface_mut(e.event)
                    && s.input.leave()
                {
                    s.dirty = true;
                }
            }
            Event::ReparentNotify(e) if self.tray.owns(e.window) => {
                self.tray.reparented(&self.xc, e.parent);
                if self.tray.docked() {
                    self.redock_at = None;
                    self.redock_wait = REDOCK_FIRST_WAIT;
                    self.tray_dirty = true;
                } else {
                    self.tray_lost();
                }
            }
            Event::DestroyNotify(e) => {
                if self.tray.owns(e.window) {
                    self.tray_lost();
                }
                if self.settings.as_ref().is_some_and(|s| s.0.win == e.window) {
                    self.ui_cmds.push(UiCmd::CloseSettings);
                }
                if self.menu.as_ref().is_some_and(|s| s.win == e.window) {
                    self.ui_cmds.push(UiCmd::CloseMenu);
                }
            }
            Event::ClientMessage(e) => {
                if self.settings.as_ref().is_some_and(|s| s.0.win == e.window)
                    && e.type_ == self.xc.atoms.WM_PROTOCOLS
                    && e.data.as_data32()[0] == self.xc.atoms.WM_DELETE_WINDOW
                {
                    self.ui_cmds.push(UiCmd::CloseSettings);
                }
            }
            Event::Expose(e) if self.tray.owns(e.window) => self.tray_dirty = true,
            Event::Expose(e) if e.count == 0 && self.surface_mut(e.window).is_some() => {
                if let Some(s) = self.surface_mut(e.window) {
                    s.dirty = true;
                }
            }
            Event::ConfigureNotify(e) if self.tray.owns(e.window) => {
                if (e.width, e.height) != (self.tray.w, self.tray.h) {
                    self.tray.w = e.width;
                    self.tray.h = e.height;
                    self.tray_dirty = true;
                }
            }
            Event::KeyRelease(e) => {
                if let Mode::Scroll { scroll, .. } = &mut self.mode {
                    scroll.key_release(e.detail);
                }
                if !matches!(self.mode, Mode::Idle) {
                    self.tap_release(e.detail);
                }
            }
            Event::Expose(e) if self.overlay.owns(e.window) => {
                self.overlay.expose(&self.xc, e.window)?
            }
            Event::PropertyNotify(e)
                if e.window == self.xc.root && e.atom == self.xc.atoms._NET_ACTIVE_WINDOW =>
            {
                // Focus moved while a mode was up: it'd be for the wrong window.
                if let Some(focus) = self.mode.focus()
                    && self.xc.active_window() != focus.win
                {
                    self.leave_mode();
                }
                if matches!(self.mode, Mode::Idle) {
                    self.warm_at = Some(Instant::now() + Duration::from_millis(300));
                }
                // Snapshot the newly focused window once it has settled.
                if self.cfg.windows.thumbnails {
                    self.thumb_at = Some(Instant::now() + Duration::from_millis(700));
                }
            }
            Event::MappingNotify(_) => {
                // Something (setxkbmap, a new keyboard) reset the layout and
                // took Hyper away: put it back, but not in a loop.
                if self.cfg.caps_lock_hyper
                    && hyper::active()
                    && !hyper::still_mapped(&self.xc)
                    && self.hyper_at.is_none_or(|t| t.elapsed() > Duration::from_secs(2))
                {
                    hyper::forget();
                    self.apply_hyper();
                }
                self.keymap = KeyMap::load(&self.xc)?;
                self.modifier_codes = input::modifier_keycodes(&self.xc);
                self.regrab();
            }
            Event::RandrScreenChangeNotify(_)
            | Event::RandrNotify(_)
            | Event::ConfigureNotify(_) => {
                self.refresh_monitors()?;
            }
            Event::XfixesSelectionNotify(e) if e.selection == self.xc.tray_selection => {
                self.redock_wait = REDOCK_FIRST_WAIT;
                self.dock_tray();
            }
            Event::XfixesSelectionNotify(_) => {
                self.leave_mode();
                self.refresh_monitors()?;
            }
            _ => {}
        }
        Ok(())
    }

    fn on_key(&mut self, e: KeyPressEvent) {
        let key = Key::decode(&self.keymap, e.detail, u16::from(e.state));
        if matches!(self.mode, Mode::Idle) {
            let hotkey = self.grabs.lookup(e.detail, u16::from(e.state));
            let recording = self.settings.as_ref().is_some_and(|s| s.1.recording.is_some());
            if recording && let Some((s, _)) = &mut self.settings {
                s.input.key(ui_key(&key));
                s.dirty = true;
                return;
            }
            if self.menu.is_some() {
                if key.base == keys::sym::ESCAPE {
                    self.ui_cmds.push(UiCmd::CloseMenu);
                } else if let Some(a) = hotkey {
                    self.close_menu();
                    self.action(a);
                }
                return;
            }
            if let Some(a) = hotkey {
                self.action(a);
                return;
            }
            if let Some(s) = self.surface_mut(e.event) {
                s.input.key(ui_key(&key));
                s.dirty = true;
            }
            return;
        }
        self.tap_press(e.detail);
        if self.grabs.tap(e.detail).is_some() {
            return;
        }
        // A mode's own shortcut closes it again.
        if let Some(a) = self.grabs.lookup(e.detail, u16::from(e.state))
            && self.mode_action() == Some(a)
        {
            self.chain_at = None;
            self.leave_mode();
            return;
        }
        match &mut self.mode {
            Mode::Idle => {}
            Mode::Click { hints, .. } => match hints.key(key) {
                Outcome::Nothing => {}
                Outcome::Redraw => self.redraw(),
                Outcome::Bump => self.bump(),
                Outcome::Cancel => {
                    self.chain_at = None;
                    self.leave_mode();
                }
                Outcome::Click(i, kind) => self.click_target(i, kind),
                Outcome::Grid => {
                    let focus = self.mode.focus().cloned();
                    self.start_grid(focus, None);
                }
            },
            Mode::Grid { .. } => self.grid_key(key),
            Mode::Windows { overview, .. } => match overview.key(key) {
                Pick::Nothing => {}
                Pick::Redraw => self.redraw(),
                Pick::Cancel => self.leave_mode(),
                Pick::Focus(i) => {
                    let w = overview.wins[i].clone();
                    self.leave_mode();
                    self.go_to(&w, false);
                }
                Pick::Bring(i) => {
                    let w = overview.wins[i].clone();
                    self.leave_mode();
                    self.go_to(&w, true);
                }
            },
            Mode::Scroll { scroll, .. } => match scroll.key_press(key) {
                Step::Nothing => {}
                Step::Wheel { dx, dy } => {
                    let _ = input::wheel(&self.xc, dx, dy);
                }
                Step::Moved => {
                    let (x, y) = scroll.park_point();
                    let _ = input::warp(&self.xc, x, y);
                    self.redraw();
                }
                Step::Exit => self.leave_mode(),
            },
        }
    }

    /// A key went down: a tap shortcut's modifier starts a tap, anything
    /// else spoils it.
    fn tap_press(&mut self, code: u8) {
        self.tap = self.grabs.tap(code).map(|_| (code, Instant::now()));
    }

    /// A key came up: if it's the tapped modifier, with no other key in
    /// between and quickly enough, that's the shortcut.
    fn tap_release(&mut self, code: u8) {
        let Some((down, at)) = self.tap else { return };
        if down != code {
            return;
        }
        self.tap = None;
        if at.elapsed() >= Duration::from_millis(450) {
            return;
        }
        let Some(a) = self.grabs.tap(code) else { return };
        if self.mode_action() == Some(a) {
            self.chain_at = None;
            self.leave_mode();
        } else if self.menu.is_none() {
            self.action(a);
        }
    }

    fn mode_action(&self) -> Option<Action> {
        match self.mode {
            Mode::Idle => None,
            Mode::Click { .. } => Some(Action::Click),
            Mode::Scroll { .. } => Some(Action::Scroll),
            Mode::Grid { .. } => Some(Action::Grid),
            Mode::Windows { .. } => Some(Action::Windows),
        }
    }

    fn action(&mut self, a: Action) {
        if self.paused {
            return;
        }
        match a {
            Action::Click => self.start_click(None, false, false),
            Action::Search => self.start_click(None, true, false),
            Action::Scroll => self.start_scroll(),
            Action::Grid => self.start_grid(None, None),
            Action::Windows => self.start_windows(),
        }
    }

    // ---- modes ----------------------------------------------------------

    fn focus(&self) -> Focus {
        let win = self.xc.active_window();
        let class = win.and_then(|w| self.xc.wm_class(w)).map(|(_, c)| c).unwrap_or_default();
        let rect = win.and_then(|w| self.xc.window_rect(w)).unwrap_or_else(|| {
            let (px, py) = self.xc.pointer();
            x11::monitor_at(&self.monitors, px as i32, py as i32)
                .map(Monitor::rect)
                .unwrap_or_default()
        });
        Focus { win, class, rect }
    }

    /// Takes the keyboard, so typed labels come to us. The key that opened
    /// the mode may still be held (and grabbed by i3 when it ran us), so
    /// retry for a moment.
    fn grab_keyboard(&self) -> bool {
        for _ in 0..30 {
            let ok = self
                .xc
                .conn
                .grab_keyboard(
                    false,
                    self.xc.root,
                    x11rb::CURRENT_TIME,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                )
                .ok()
                .and_then(|c| c.reply().ok())
                .is_some_and(|r| r.status == GrabStatus::SUCCESS);
            if ok {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    fn leave_mode(&mut self) {
        let old = std::mem::replace(&mut self.mode, Mode::Idle);
        if matches!(old, Mode::Idle) {
            return;
        }
        self.overlay.hide(&self.xc);
        let _ = self.xc.conn.ungrab_keyboard(x11rb::CURRENT_TIME);
        if let Mode::Scroll { pointer, .. } = old {
            let _ = input::warp(&self.xc, pointer.0 as i32, pointer.1 as i32);
            input::show_cursor(&self.xc);
        }
        let _ = self.xc.conn.flush();
    }

    fn label_style(&self) -> LabelStyle {
        LabelStyle {
            theme: self.cfg.labels.theme,
            size: (self.cfg.labels.size * self.scale).round(),
        }
    }

    fn a11y(&mut self) -> Option<&mut A11y> {
        if self.a11y.is_none() {
            match a11y::bus_address(self.xc.at_spi_bus()).and_then(|a| A11y::connect(&a)) {
                Ok(a) => self.a11y = Some(a),
                Err(e) => {
                    eprintln!("homing: can't reach the accessibility bus: {e}");
                    return None;
                }
            }
        }
        self.a11y.as_mut()
    }

    /// What the focused window's app reports: clickable and scrollable
    /// things.
    fn a11y_found(&mut self, focus: &Focus) -> Option<a11y::Found> {
        let win = focus.win?;
        let info = a11y::WindowInfo {
            pid: self.xc.pid(win),
            title: self.xc.title(win),
            rect: focus.rect,
            focused: self.xc.active_window() == Some(win),
        };
        for attempt in 0..2 {
            let a = self.a11y()?;
            let result = a.find_frame(&info).and_then(|f| match f {
                Some(f) => a.collect(&f, &info).map(Some),
                None => Ok(None),
            });
            match result {
                Ok(found) => {
                    if let Some(f) = &found
                        && std::env::var_os("HOMING_DEBUG").is_some()
                    {
                        eprintln!(
                            "homing: {} clickable, {} scrollable via {} in {:?}",
                            f.elements.len(),
                            f.scrollables.len(),
                            f.method.name(),
                            f.took
                        );
                    }
                    return found;
                }
                // The bus went away (at-spi restarted): reconnect once.
                Err(crate::dbus::Error::Io(_)) if attempt == 0 => self.a11y = None,
                Err(e) => {
                    eprintln!("homing: couldn't read the window's buttons: {e}");
                    return None;
                }
            }
        }
        None
    }

    /// Asks the focused window's app for its buttons ahead of time: browsers
    /// build a page's tree only when something asks, and the first answer
    /// would otherwise be just the toolbar.
    fn warm_up(&mut self) {
        if !matches!(self.mode, Mode::Idle) {
            return;
        }
        let focus = self.focus();
        if focus.class.is_empty() || self.cfg.ignores(&focus.class) {
            return;
        }
        let Some(win) = focus.win else { return };
        let info = a11y::WindowInfo {
            pid: self.xc.pid(win),
            title: self.xc.title(win),
            rect: focus.rect,
            focused: true,
        };
        if let Some(a) = self.a11y()
            && let Ok(Some(frame)) = a.find_frame(&info)
        {
            a.warm_up(&frame, &info);
        }
    }

    /// Clickable things in a window, from the app itself. None when the
    /// window's app isn't on the accessibility bus at all.
    fn a11y_targets(&mut self, focus: &Focus) -> Option<Vec<Target>> {
        let found = self.a11y_found(focus)?;
        Some(
            found
                .elements
                .into_iter()
                .map(|e| Target {
                    rect: e.rect,
                    name: e.name,
                    role: e.role,
                    window: focus.rect,
                    app: focus.class.clone(),
                    ..Default::default()
                })
                .collect(),
        )
    }

    /// The windows click mode labels, from the bottom of the stack to the
    /// top: with i3, every window on screen, on every monitor; otherwise
    /// just the focused one. Each comes with its whole frame, title bar
    /// and all, for working out what covers what.
    fn views(&self, focus: &Focus) -> Vec<(Focus, Rect)> {
        let shown = i3::I3::find(self.xc.i3_socket()).and_then(|i3| i3.showing().ok());
        let mut out: Vec<(Focus, Rect)> = shown
            .unwrap_or_default()
            .into_iter()
            .filter_map(|s| {
                let rect = self.xc.window_rect(s.xid)?;
                let class = self.xc.wm_class(s.xid).map(|(_, c)| c).unwrap_or_default();
                Some((Focus { win: Some(s.xid), class, rect }, s.rect))
            })
            .collect();
        if focus.win.is_some() && !out.iter().any(|(v, _)| v.win == focus.win) {
            out.push((focus.clone(), focus.rect));
        }
        out
    }

    /// The keys each connected monitor's labels start with, in the order
    /// of `self.monitors`. Monitors without keys yet get some, and the
    /// config is updated (not saved).
    fn refresh_screen_keys(&mut self) -> Vec<Vec<char>> {
        let alphabet: Vec<char> = self.cfg.labels.characters.chars().collect();
        let names: Vec<String> = self.monitors.iter().map(|m| m.id.clone()).collect();
        let keymap = &self.keymap;
        let column = |c: char| {
            keymap
                .keycode(c as u32)
                .and_then(screens::keycode_column)
                .unwrap_or_else(|| screens::qwerty_column(c))
        };
        let (keys, remember) = screens::keys_for(&names, &alphabet, &column, &self.cfg.screens);
        if let Some(r) = remember {
            self.cfg.screens = r;
        }
        keys
    }

    /// Which screen each target is on, the keys each screen's labels start
    /// with, each screen's name, and how many keys labels have at least
    /// (two with more than one screen, so they're always two).
    fn screen_keys(
        &mut self,
        targets: &[Target],
    ) -> (Vec<usize>, Vec<Vec<char>>, Vec<String>, usize) {
        let before = self.cfg.screens.clone();
        let keys = self.refresh_screen_keys();
        if self.cfg.screens != before {
            self.config_changed();
        }
        let screen = targets
            .iter()
            .map(|t| {
                let (x, y) = t.click_point();
                x11::monitor_index(&self.monitors, x, y).unwrap_or(0)
            })
            .collect();
        if keys.len() < 2 {
            let alphabet = self.cfg.labels.characters.chars().collect();
            let name = self.monitors.first().map(|m| m.id.clone()).unwrap_or_default();
            return (screen, vec![alphabet], vec![name], 1);
        }
        let names = self.monitors.iter().map(|m| m.id.clone()).collect();
        (screen, keys, names, 2)
    }

    /// The focused app could share its buttons but doesn't: it was opened
    /// before accessibility was on. Says so, once per app, rather than
    /// leaving you to wonder why its labels are only guesses.
    fn suggest_restart(&mut self, focus: &Focus) {
        let Some(pid) = focus.win.and_then(|w| self.xc.pid(w)) else { return };
        if !setup::uses_accessible_toolkit(pid) || !self.told_restart.insert(pid) {
            return;
        }
        let name =
            if focus.class.is_empty() { "This app".to_string() } else { focus.class.clone() };
        notify::send(
            &format!("{name} isn't sharing its buttons"),
            "It was opened before accessibility was turned on, so Homing is guessing from a picture of it. Restart it and Homing will label its real buttons.",
            false,
        );
    }

    fn start_scroll(&mut self) {
        self.leave_mode();
        let focus = self.focus();
        if !focus.class.is_empty() && self.cfg.ignores(&focus.class) {
            return;
        }
        if !self.grab_keyboard() {
            notify::send(
                "Homing couldn't take the keyboard",
                "Another program is holding it. Try again in a moment.",
                false,
            );
            return;
        }
        let areas: Vec<Rect> = self
            .a11y_found(&focus)
            .map(|f| f.scrollables.into_iter().map(|e| e.rect).collect())
            .unwrap_or_default();
        let pointer = self.xc.pointer();
        let hint = (self.cfg.labels.size * self.scale * 0.95).round();
        let hint_area = self.hint_area(focus.rect);
        let scroll = ScrollMode::new(
            areas,
            focus.rect,
            hint_area,
            (pointer.0 as i32, pointer.1 as i32),
            self.cfg.scroll.clone(),
            self.scale,
            hint,
        );
        let (x, y) = scroll.park_point();
        let _ = input::warp(&self.xc, x, y);
        input::hide_cursor(&self.xc);
        if self.cfg.stats {
            self.stats.record(stats::Event::Scroll, &focus.class);
        }
        self.mode = Mode::Scroll { scroll, focus, pointer };
        self.redraw();
    }

    fn start_click(&mut self, forced: Option<ClickKind>, search: bool, chain: bool) {
        self.leave_mode();
        let focus = self.focus();
        if !focus.class.is_empty() && self.cfg.ignores(&focus.class) {
            return;
        }
        if !self.grab_keyboard() {
            notify::send(
                "Homing couldn't take the keyboard",
                "Another program is holding it. Try again in a moment.",
                false,
            );
            return;
        }
        let views: Vec<(Focus, Rect)> = self
            .views(&focus)
            .into_iter()
            .filter(|(v, _)| v.class.is_empty() || !self.cfg.ignores(&v.class))
            .collect();
        if std::env::var_os("HOMING_DEBUG").is_some() {
            for (v, frame) in &views {
                eprintln!("homing: window {} at {:?} in {:?}", v.class, v.rect, frame);
            }
        }
        let mut targets: Vec<Target> = Vec::new();
        let mut look: Vec<&Focus> = Vec::new();
        for (v, _) in &views {
            let shared = self.a11y_targets(v);
            if shared.is_none() && v.win == focus.win {
                self.suggest_restart(&focus);
            }
            let found = shared.unwrap_or_default();
            let wanted = match self.cfg.click.image_detection {
                ImageDetection::Always => true,
                ImageDetection::Auto => found.is_empty(),
                ImageDetection::Never => false,
            };
            if wanted {
                look.push(v);
            }
            targets.extend(found);
        }
        let seen = self.image_targets(&look, &targets);
        targets.extend(seen);
        // Leave out what's hidden under a window higher up the stack.
        targets.retain(|t| {
            let (x, y) = t.click_point();
            let Some(k) = views.iter().position(|(v, _)| v.rect == t.window) else { return true };
            !views[k + 1..].iter().any(|(_, frame)| frame.contains_point(x, y))
        });
        let in_window = !targets.is_empty();
        if self.cfg.click.tray_icons {
            targets.extend(self.tray_targets());
        }
        if !in_window {
            // Nothing found in any window: the grid can still click
            // anywhere in the focused one.
            if chain {
                let _ = self.xc.conn.ungrab_keyboard(x11rb::CURRENT_TIME);
                return;
            }
            self.start_grid(Some(focus), forced);
            return;
        }
        let (screen, first, names, min_len) = self.screen_keys(&targets);
        let rest: Vec<char> = self.cfg.labels.characters.chars().collect();
        let stable = self.cfg.labels.stable.then_some((&mut self.store, names.as_slice()));
        let labels =
            hints::label_targets(&mut targets, &screen, &first, &rest, min_len, focus.rect, stable);
        let setup = Setup {
            alphabet: self.cfg.labels.characters.chars().collect(),
            style: self.label_style(),
            hide_until_typed: self.cfg.labels.hide_until_typed,
            forced,
            start_in_search: search,
            grid: false,
            screens: self.monitors.iter().map(Monitor::rect).collect(),
            hint_area: self.hint_area(focus.rect),
        };
        let hints = Hints::new(&mut self.fonts, targets, labels, setup);
        self.mode = Mode::Click { hints, focus, chain };
        self.redraw();
    }

    /// Where the hint bar goes for a window: the bottom of its monitor,
    /// over a bar at the bottom rather than over the window.
    fn hint_area(&self, rect: Rect) -> Rect {
        x11::monitor_at(&self.monitors, rect.cx(), rect.cy()).map(Monitor::rect).unwrap_or(rect)
    }

    /// Things that look clickable in pictures of `windows`, minus what
    /// the apps already told us about. The pictures are taken one after
    /// another and looked at side by side.
    fn image_targets(&mut self, windows: &[&Focus], known: &[Target]) -> Vec<Target> {
        // The window's own picture, so nothing behind or on top of it gets
        // in; the screen if that doesn't work.
        let shots: Vec<(&Focus, Vec<u8>, usize, usize)> = windows
            .iter()
            .filter_map(|v| {
                let own = v
                    .win
                    .and_then(|w| self.xc.capture_window(w))
                    .filter(|(_, w, h)| (*w as i32, *h as i32) == (v.rect.w, v.rect.h));
                own.or_else(|| self.xc.capture(v.rect)).map(|(data, w, h)| (*v, data, w, h))
            })
            .collect();
        let start = Instant::now();
        let params = vision::Params { scale: self.scale };
        let lsb = self.xc.image_lsb_first;
        let found: Vec<Vec<Rect>> = std::thread::scope(|scope| {
            let jobs: Vec<_> = shots
                .iter()
                .map(|(_, data, w, h)| {
                    let params = &params;
                    scope.spawn(move || {
                        vision::detect(&vision::Gray::from_bgrx(*w, *h, data, lsb), params)
                    })
                })
                .collect();
            jobs.into_iter().map(|j| j.join().unwrap_or_default()).collect()
        });
        let debug = std::env::var_os("HOMING_DEBUG").is_some();
        if debug {
            let n: usize = found.iter().map(Vec::len).sum();
            eprintln!(
                "homing: {n} things found in {} pictures in {:?}",
                shots.len(),
                start.elapsed()
            );
        }
        let mut out = Vec::new();
        for ((v, ..), boxes) in shots.iter().zip(found) {
            for b in boxes {
                let b = b.offset(v.rect.x, v.rect.y);
                if debug {
                    eprintln!("homing:   {},{} {}x{}", b.x, b.y, b.w, b.h);
                }
                // Off every screen (a window hanging over the edge).
                if !self.monitors.iter().any(|m| m.rect().contains_point(b.cx(), b.cy())) {
                    continue;
                }
                let known_here = known.iter().any(|t| {
                    t.rect
                        .intersect(&b)
                        .is_some_and(|i| i.area() * 2 >= b.area().min(t.rect.area()))
                });
                if !known_here {
                    out.push(Target {
                        rect: b,
                        window: v.rect,
                        app: v.class.clone(),
                        ..Default::default()
                    });
                }
            }
        }
        out
    }

    fn tray_targets(&self) -> Vec<Target> {
        self.xc
            .tray_icons()
            .into_iter()
            .map(|rect| Target {
                rect,
                name: "tray icon".into(),
                role: a11y::roles::role::PUSH_BUTTON,
                ..Default::default()
            })
            .collect()
    }

    /// Grid mode over the focused window (or the monitor, with nothing
    /// focused). Keeps the keyboard if click mode already has it.
    fn start_grid(&mut self, focus: Option<Focus>, forced: Option<ClickKind>) {
        let had_keyboard = !matches!(self.mode, Mode::Idle) || focus.is_some();
        let focus = match focus {
            Some(f) => f,
            None => {
                self.leave_mode();
                self.focus()
            }
        };
        if !matches!(self.mode, Mode::Idle) {
            // Keep the grab: just swap the mode.
            self.mode = Mode::Idle;
        }
        if !had_keyboard && !self.grab_keyboard() {
            return;
        }
        let alphabet: Vec<char> = self.cfg.labels.characters.chars().collect();
        let max = alphabet.len() * alphabet.len();
        let cells = hints::grid_cells(focus.rect, 110.0 * self.scale, max);
        let hints = self.grid_hints(cells, alphabet, &focus, forced);
        self.mode = Mode::Grid { hints, focus, cell: None, forced };
        self.redraw();
    }

    fn grid_hints(
        &mut self,
        cells: Vec<Rect>,
        alphabet: Vec<char>,
        focus: &Focus,
        forced: Option<ClickKind>,
    ) -> Hints {
        // The second step's cells are small; smaller labels hide less.
        let fine = cells.first().is_some_and(|c| c.w < (60.0 * self.scale) as i32);
        let targets: Vec<Target> = cells
            .into_iter()
            .map(|rect| Target { rect, window: focus.rect, ..Default::default() })
            .collect();
        let labels = crate::labels::codes(targets.len(), &alphabet, 1);
        let mut style = self.label_style();
        if fine {
            style.size = (style.size * 0.85).round();
        }
        let setup = Setup {
            alphabet,
            style,
            hide_until_typed: false,
            forced,
            start_in_search: false,
            grid: true,
            screens: self.monitors.iter().map(Monitor::rect).collect(),
            hint_area: self.hint_area(focus.rect),
        };
        Hints::new(&mut self.fonts, targets, labels, setup)
    }

    fn grid_key(&mut self, key: Key) {
        let Mode::Grid { hints, cell, .. } = &mut self.mode else { return };
        use crate::x11::keys::sym;
        // In the second step, Return clicks the middle of the cell and
        // Backspace goes back to the first.
        if let Some(c) = *cell {
            if matches!(key.keysym, sym::RETURN | sym::KP_ENTER) {
                let kind = hints.kind_for(&key);
                self.click_point(c.cx(), c.cy(), kind, false, false, None);
                return;
            }
            if key.keysym == sym::BACKSPACE && hints.typed().is_empty() {
                let Mode::Grid { focus, forced, .. } = &self.mode else { return };
                let (focus, forced) = (focus.clone(), *forced);
                self.mode = Mode::Idle;
                self.start_grid(Some(focus), forced);
                return;
            }
        }
        match hints.key(key) {
            Outcome::Bump => self.bump(),
            Outcome::Nothing | Outcome::Grid => {}
            Outcome::Redraw => self.redraw(),
            Outcome::Cancel => self.leave_mode(),
            Outcome::Click(i, kind) => {
                let rect = hints.targets[i].rect;
                if cell.is_some() {
                    self.click_point(rect.cx(), rect.cy(), kind, false, false, None);
                    return;
                }
                let Mode::Grid { focus, forced, .. } = &self.mode else { return };
                let (focus, forced) = (focus.clone(), *forced);
                let alphabet: Vec<char> = self.cfg.labels.characters.chars().collect();
                let subs = hints::sub_cells(rect, self.scale, alphabet.len());
                let hints = self.grid_hints(subs, alphabet, &focus, forced);
                self.mode = Mode::Grid { hints, focus, cell: Some(rect), forced };
                self.redraw();
            }
        }
    }

    fn redraw(&mut self) {
        let sprites = match &self.mode {
            Mode::Idle => return,
            Mode::Click { hints, .. } => hints.sprites(&mut self.fonts),
            Mode::Scroll { scroll, .. } => scroll.sprites(&mut self.fonts),
            Mode::Grid { hints, .. } => hints.sprites(&mut self.fonts),
            Mode::Windows { overview, .. } => overview.sprites(&mut self.fonts),
        };
        if let Err(e) = self.overlay.present(&self.xc, &mut self.fonts, &sprites) {
            eprintln!("homing: couldn't draw the labels: {e}");
        }
    }

    fn i3(&self) -> Option<i3::I3> {
        i3::I3::find(self.xc.i3_socket())
    }

    /// Every window, from i3 or else from the EWMH client list.
    fn list_windows(&self) -> Vec<Win> {
        if let Some(i3) = self.i3()
            && let Ok(ws) = i3.windows()
        {
            let ws: Vec<Win> = ws
                .into_iter()
                .filter(|w| self.cfg.windows.all_workspaces || w.visible)
                .map(|w| Win {
                    xid: w.xid,
                    con_id: Some(w.con_id),
                    title: w.title,
                    class: w.class,
                    workspace: w.workspace,
                    focused: w.focused,
                    urgent: w.urgent,
                })
                .collect();
            return ws;
        }
        let active = self.xc.active_window();
        self.xc
            .clients()
            .into_iter()
            .filter(|&w| self.cfg.windows.all_workspaces || self.xc.window_rect(w).is_some())
            .map(|w| Win {
                xid: w,
                con_id: None,
                title: self.xc.title(w),
                class: self.xc.wm_class(w).map(|c| c.1).unwrap_or_default(),
                workspace: self.xc.desktop_name(w),
                focused: Some(w) == active,
                urgent: false,
            })
            .collect()
    }

    /// Keeps a small picture of the focused window for the overview.
    fn snapshot_focused(&mut self) {
        if !matches!(self.mode, Mode::Idle) || !self.cfg.windows.thumbnails {
            return;
        }
        if let Some(w) = self.xc.active_window() {
            self.snapshot(w);
        }
    }

    fn snapshot(&mut self, w: Window) {
        let Some(rect) = self.xc.window_rect(w) else { return };
        if let Some((data, iw, ih)) = self.xc.capture(rect) {
            let max = (440.0 * self.scale) as usize;
            let px = overview::shrink(&data, iw, ih, self.xc.image_lsb_first, max, max);
            self.thumbs.put(w, px);
        }
    }

    fn start_windows(&mut self) {
        self.leave_mode();
        let wins = self.list_windows();
        if wins.is_empty() {
            return;
        }
        let focus = self.focus();
        if !self.grab_keyboard() {
            return;
        }
        // Fresh pictures of whatever is on screen right now.
        let xids: Vec<u32> = wins.iter().map(|w| w.xid).collect();
        self.thumbs.keep_only(&xids);
        if self.cfg.windows.thumbnails {
            for &x in &xids {
                if self.xc.window_rect(x).is_some() {
                    self.snapshot(x);
                }
            }
        } else {
            self.thumbs.clear();
        }
        let thumbs: Vec<_> = xids.iter().map(|&x| self.thumbs.get(x)).collect();
        let want = (64.0 * self.scale) as u32;
        let icons: Vec<_> = xids
            .iter()
            .map(|&x| {
                let xc = &self.xc;
                self.thumbs.icon(x, || overview::pick_icon(&xc.icon_data(x), want))
            })
            .collect();
        let monitor = x11::monitor_at(&self.monitors, focus.rect.cx(), focus.rect.cy())
            .map(Monitor::rect)
            .unwrap_or(focus.rect);
        let alphabet: Vec<char> = self.cfg.labels.characters.chars().collect();
        let mut style = self.label_style();
        style.size = (style.size * 1.1).round();
        let overview = Overview::new(
            &mut self.fonts,
            wins,
            thumbs,
            icons,
            monitor,
            alphabet,
            style,
            self.scale,
        );
        self.mode = Mode::Windows { overview, focus };
        self.redraw();
    }

    /// Switches to a window, or brings it to the current workspace first.
    fn go_to(&mut self, w: &Win, bring: bool) {
        if self.cfg.stats {
            self.stats.record(stats::Event::Window, &w.class);
        }
        if let (Some(i3), Some(con)) = (self.i3(), w.con_id) {
            let cmd = match (bring, i3.focused_workspace()) {
                (true, Some(ws)) => {
                    format!(
                        "[con_id={con}] move container to workspace {}; [con_id={con}] focus",
                        i3::quote(&ws)
                    )
                }
                _ => format!("[con_id={con}] focus"),
            };
            if let Err(e) = i3.command(&cmd) {
                eprintln!("homing: {e}");
            }
            return;
        }
        if let Err(e) = self.xc.activate(w.xid) {
            eprintln!("homing: couldn't switch windows: {e}");
        }
    }

    // ---- tray, menu and settings ------------------------------------

    fn dock_tray(&mut self) {
        if !self.cfg.tray_icon {
            self.tray.undock(&self.xc);
            return;
        }
        let size = (TRAY_SIZE as f32 * self.scale).round() as u16;
        if let Err(e) = self.tray.refresh(&self.xc, size) {
            eprintln!("homing: couldn't dock in the tray: {e}");
        }
        self.tray_dirty = true;
        if self.tray.has_manager() && !self.tray.docked() {
            self.redock_at = Some(Instant::now() + self.redock_wait);
        }
    }

    fn check_dock(&mut self) {
        self.redock_at = None;
        if self.tray.docked() || !self.cfg.tray_icon {
            return;
        }
        self.tray.undock(&self.xc);
        self.redock_wait = (self.redock_wait * 2).min(REDOCK_LAST_WAIT);
        self.dock_tray();
    }

    fn tray_lost(&mut self) {
        self.tray.lost(&self.xc);
        self.redock_at = Some(Instant::now() + self.redock_wait);
    }

    fn draw_tray(&mut self) -> Res<()> {
        self.tray_dirty = false;
        let (w, h) = (self.tray.w as u32, self.tray.h as u32);
        if self.tray.win.is_none() || w == 0 || h == 0 {
            return Ok(());
        }
        let Some(mut pm) = tiny_skia::Pixmap::new(w, h) else { return Ok(()) };
        {
            let mut p = Painter::new(&mut pm, &mut self.fonts, 1.0);
            let size = w.min(h) as f32;
            let col = if self.paused { ui::style::WHITE.fade(0.45) } else { ui::style::WHITE };
            ui::icons::draw(
                &mut p,
                ui::icons::Icon::Mark,
                w as f32 / 2.0,
                h as f32 / 2.0,
                size * 0.92,
                col,
            );
        }
        let mut bgra = pm.take();
        for px in bgra.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        self.tray.present(&self.xc, &bgra)
    }

    fn surface_mut(&mut self, w: Window) -> Option<&mut Surface> {
        if let Some(m) = &mut self.menu
            && m.win == w
        {
            return Some(m);
        }
        match &mut self.settings {
            Some((s, _)) if s.win == w => Some(s),
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn on_button(
        &mut self,
        win: Window,
        button: u8,
        ex: i16,
        ey: i16,
        rx: i16,
        ry: i16,
        press: bool,
    ) {
        if self.tray.owns(win) {
            if press {
                match button {
                    1 | 3 => self.open_menu(rx, ry),
                    2 => self.ui_cmds.push(UiCmd::TogglePause),
                    _ => {}
                }
            }
            return;
        }
        // A press outside the open menu closes it.
        if press
            && let Some(m) = &self.menu
            && (win != m.win
                || ex < 0
                || ey < 0
                || ex as f32 >= m.w * m.scale
                || ey as f32 >= m.h * m.scale)
        {
            self.ui_cmds.push(UiCmd::CloseMenu);
            return;
        }
        if let Some(s) = self.surface_mut(win) {
            let (x, y) = s.logical(ex, ey);
            let changed =
                if press { s.input.press(button, x, y) } else { s.input.release(button, x, y) };
            if changed {
                s.dirty = true;
            }
        }
    }

    fn open_menu(&mut self, rx: i16, ry: i16) {
        self.close_menu();
        self.leave_mode();
        let st = self.view_snapshot();
        let h = menu::height(&self.cfg, &st);
        let anchor = self.tray.root_rect(&self.xc).unwrap_or((rx, ry, 1, 1));
        let (x, y) = place(&self.monitors, self.scale, anchor, menu::WIDTH, h);
        match Surface::popup(&self.xc, x, y, menu::WIDTH, h, self.scale) {
            Ok(s) => {
                s.grab(&self.xc);
                self.menu = Some(s);
            }
            Err(e) => eprintln!("homing: couldn't open the menu: {e}"),
        }
    }

    fn close_menu(&mut self) {
        if let Some(m) = self.menu.take() {
            m.destroy(&self.xc);
        }
    }

    fn open_settings(&mut self, page: Option<Page>) {
        if let Some((s, view)) = &mut self.settings {
            if let Some(p) = page {
                view.show(p, &mut self.ui_cmds);
            }
            s.dirty = true;
            let raise = ConfigureWindowAux::new().stack_mode(StackMode::ABOVE);
            let _ = self.xc.conn.configure_window(s.win, &raise);
            let _ = self.xc.activate(s.win);
            return;
        }
        let m = self
            .monitors
            .iter()
            .find(|m| m.primary)
            .or(self.monitors.first())
            .cloned()
            .unwrap_or_default();
        let (w, h) = (settings::WIDTH * self.scale, settings::HEIGHT * self.scale);
        let x = m.x as i32 + (m.w as i32 - w as i32) / 2;
        let y = m.y as i32 + (m.h as i32 - h as i32) / 2;
        match Surface::dialog(
            &self.xc,
            x as i16,
            y as i16,
            settings::WIDTH,
            settings::HEIGHT,
            self.scale,
            "Homing Settings",
        ) {
            Ok(s) => {
                let mut view = Settings::new(page.unwrap_or(Page::General));
                let p = view.page;
                view.show(p, &mut self.ui_cmds);
                self.refresh_view_status(false);
                self.settings = Some((s, view));
            }
            Err(e) => eprintln!("homing: couldn't open settings: {e}"),
        }
    }

    /// Fills in the slow parts of the settings window's status. `apps`
    /// also checks every open window, which takes a moment.
    fn refresh_view_status(&mut self, apps: bool) {
        self.view_status.accessibility = a11y::status().ok().map(|s| s.enabled);
        self.view_status.chromium_pending = setup::pending();
        if apps {
            let xc = &self.xc;
            if self.a11y.is_none()
                && let Ok(a) = a11y::bus_address(xc.at_spi_bus()).and_then(|a| A11y::connect(&a))
            {
                self.a11y = Some(a);
            }
            if let Some(bus) = &mut self.a11y {
                self.view_status.apps = setup::report(&self.xc, bus);
            }
        }
    }

    /// The settings window and menu's view of things.
    fn view_snapshot(&self) -> Status {
        let s = &self.stats;
        Status {
            paused: self.paused,
            shortcuts_failed: self.grabs.failed.clone(),
            stats: StatsView {
                today: s.day(&stats::today()),
                all: s.all_time(),
                streak: s.streak(),
                recent: s.recent(16 * 7).into_iter().map(|(_, n)| n).collect(),
                top: s.top_apps(30),
            },
            remembered_labels: self.store.count(),
            screens: self.monitors.iter().map(|m| m.id.clone()).collect(),
            sound_player: self.sound.available(),
            config_path: Config::path().display().to_string(),
            ..self.view_status.clone()
        }
    }

    /// Draws open windows and the tray, and carries out what they asked for.
    fn process_ui(&mut self) {
        for _ in 0..4 {
            if let Err(e) = self.render_surfaces() {
                eprintln!("homing: couldn't draw a window: {e}");
            }
            if self.tray_dirty
                && let Err(e) = self.draw_tray()
            {
                eprintln!("homing: couldn't draw the tray icon: {e}");
            }
            let cmds = std::mem::take(&mut self.ui_cmds);
            if cmds.is_empty() {
                break;
            }
            for c in cmds {
                self.ui_cmd(c);
            }
        }
    }

    fn render_surfaces(&mut self) -> Res<()> {
        let dirty = self.menu.as_ref().is_some_and(|s| s.dirty)
            || self.settings.as_ref().is_some_and(|s| s.0.dirty);
        if !dirty {
            return Ok(());
        }
        let st = self.view_snapshot();
        let mut cmds = Vec::new();
        let mut changed = false;
        if let Some(m) = &mut self.menu
            && m.dirty
        {
            let mut ctx = Ctx { cfg: &mut self.cfg, st: &st, cmds: &mut cmds, changed: false };
            ui::frame(&mut m.pixmap, &mut m.input, &mut self.fonts, m.scale, |ui| {
                menu::view(ui, &mut ctx)
            });
            changed |= ctx.changed;
            m.present(&self.xc)?;
            m.dirty = false;
        }
        if let Some((s, view)) = &mut self.settings
            && s.dirty
        {
            let mut ctx = Ctx { cfg: &mut self.cfg, st: &st, cmds: &mut cmds, changed: false };
            ui::frame(&mut s.pixmap, &mut s.input, &mut self.fonts, s.scale, |ui| {
                view.view(ui, &mut ctx)
            });
            changed |= ctx.changed;
            s.present(&self.xc)?;
            s.dirty = false;
        }
        if changed {
            self.config_changed();
        }
        self.ui_cmds.extend(cmds);
        Ok(())
    }

    /// Makes Caps Lock Hyper or not, as the settings say.
    fn apply_hyper(&mut self) {
        let result = if self.cfg.caps_lock_hyper {
            hyper::enable(&self.xc)
        } else {
            hyper::disable(&self.xc)
        };
        if let Err(e) = result {
            notify::send("Caps Lock as Hyper", &e.to_string(), false);
            if self.cfg.caps_lock_hyper {
                self.cfg.caps_lock_hyper = false;
            }
        }
        if self.cfg.caps_lock_hyper {
            self.hyper_at = Some(Instant::now());
        }
        if let Ok(km) = KeyMap::load(&self.xc) {
            self.keymap = km;
        }
        self.modifier_codes = input::modifier_keycodes(&self.xc);
    }

    /// The settings window changed something: save it and apply it.
    fn config_changed(&mut self) {
        // Screens whose keys were cleared (reordered, say) get new ones.
        self.refresh_screen_keys();
        if self.cfg.caps_lock_hyper != hyper::active() {
            self.apply_hyper();
            self.regrab();
        }
        match self.cfg.save() {
            Ok(text) => self.last_written = Some(text),
            Err(e) => eprintln!("homing: couldn't save settings: {e}"),
        }
        if self.cfg.tray_icon != self.tray.win.is_some() {
            self.dock_tray();
        }
        if let Some((s, _)) = &mut self.settings {
            s.dirty = true;
        }
    }

    fn ui_cmd(&mut self, c: UiCmd) {
        let mut redraw = true;
        match c {
            UiCmd::Start(a) => {
                self.close_menu();
                let _ = self.xc.conn.flush();
                self.action(a);
                redraw = false;
            }
            UiCmd::OpenSettings(p) => self.open_settings(p),
            UiCmd::CloseSettings => {
                if let Some((s, _)) = self.settings.take() {
                    s.destroy(&self.xc);
                }
                redraw = false;
            }
            UiCmd::CloseMenu => {
                self.close_menu();
                redraw = false;
            }
            UiCmd::TogglePause => {
                self.paused = !self.paused;
                self.leave_mode();
                self.tray_dirty = true;
            }
            UiCmd::Quit => self.running = false,
            UiCmd::Regrab => self.regrab(),
            UiCmd::SetAccessibility(on) => {
                if let Err(e) = a11y::set_enabled(on) {
                    self.view_status.note = Some(format!("Couldn't change it: {e}"));
                }
                self.refresh_view_status(false);
            }
            UiCmd::SetupChromium => {
                self.view_status.note = Some(match setup::apply() {
                    Ok(n) => format!("Done ({n}). Restart those apps."),
                    Err(e) => format!("Couldn't: {e}"),
                });
                self.refresh_view_status(false);
            }
            UiCmd::UndoChromium => {
                let n = setup::undo_all();
                self.view_status.note = Some(if n == 0 {
                    "Nothing to undo.".into()
                } else {
                    format!("Took the flag out of {n} files.")
                });
                self.refresh_view_status(false);
            }
            UiCmd::RefreshApps => self.refresh_view_status(true),
            UiCmd::ClearLabels => self.store.clear(),
            UiCmd::ClearThumbs => self.thumbs.clear(),
            UiCmd::ResetStats => self.stats.reset(),
            UiCmd::OpenUrl(url) => {
                let _ = std::process::Command::new("xdg-open")
                    .arg(url)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn();
            }
        }
        if redraw && let Some((s, _)) = &mut self.settings {
            s.dirty = true;
        }
    }

    /// A key that matched nothing.
    fn bump(&mut self) {
        if self.cfg.sounds {
            self.sound.play(Sound::Bump);
        }
    }

    fn click_target(&mut self, i: usize, kind: ClickKind) {
        let Mode::Click { hints, chain, .. } = &self.mode else { return };
        let Some(t) = hints.targets.get(i).cloned() else { return };
        let chain = *chain || self.cfg.click.chain;
        let (x, y) = t.click_point();
        self.click_point(x, y, kind, t.is_text_input(), chain, Some(t.app));
    }

    /// Leaves the mode and clicks at (x, y), in `app` (the focused one if
    /// not given).
    fn click_point(
        &mut self,
        x: i32,
        y: i32,
        kind: ClickKind,
        text_input: bool,
        chain: bool,
        app: Option<String>,
    ) {
        let class = app
            .filter(|a| !a.is_empty())
            .or_else(|| self.mode.focus().map(|f| f.class.clone()))
            .unwrap_or_default();
        self.leave_mode();
        if self.cfg.stats {
            self.stats.record(stats::Event::Click, &class);
        }
        if self.cfg.sounds {
            self.sound.play(Sound::Click);
        }
        input::release_modifiers(&self.xc, &self.modifier_codes);
        let before = self.xc.pointer();
        if let Err(e) = input::click(&self.xc, x, y, kind) {
            eprintln!("homing: click failed: {e}");
            return;
        }
        match self.cfg.click.pointer_after {
            PointerAfter::Stay => {}
            PointerAfter::Return => {
                std::thread::sleep(Duration::from_millis(40));
                let _ = input::warp(&self.xc, before.0 as i32, before.1 as i32);
            }
            PointerAfter::Hide => {
                if let Some(m) = x11::monitor_at(&self.monitors, x, y) {
                    let r = m.rect();
                    let _ = input::warp(&self.xc, r.right() - 1, r.bottom() - 1);
                }
            }
        }
        let _ = self.xc.conn.flush();
        if self.cfg.labels.stable {
            self.store.save();
        }
        // Keep going, unless the click was into a text field (you'll want to type).
        if chain && !text_input && kind.button == input::Button::Left {
            self.chain_at = Some(Instant::now() + Duration::from_millis(260));
        }
    }

    // ---- commands -------------------------------------------------------

    fn handle_ipc(&mut self) {
        for (stream, line) in self.ipc.accept() {
            let reply = match cmd::parse(&line) {
                Ok(c) => self.exec(c),
                Err(e) => format!("error: {e}"),
            };
            ipc::reply(&stream, &reply);
        }
    }

    fn exec(&mut self, c: Cmd) -> String {
        match c {
            Cmd::Click(kind) => {
                if !self.paused {
                    self.start_click(kind, false, false);
                }
                String::new()
            }
            Cmd::Search => {
                self.action(Action::Search);
                String::new()
            }
            Cmd::Scroll => {
                self.action(Action::Scroll);
                String::new()
            }
            Cmd::Grid => {
                self.action(Action::Grid);
                String::new()
            }
            Cmd::Windows => {
                self.action(Action::Windows);
                String::new()
            }
            Cmd::Settings(page) => {
                let page = page.as_deref().and_then(Page::parse);
                self.ui_cmds.push(UiCmd::OpenSettings(page));
                String::new()
            }
            Cmd::Pause => {
                self.paused = true;
                self.leave_mode();
                "paused".into()
            }
            Cmd::Resume => {
                self.paused = false;
                "running".into()
            }
            Cmd::Toggle => {
                self.paused = !self.paused;
                self.leave_mode();
                if self.paused { "paused".into() } else { "running".into() }
            }
            Cmd::Status { json } => self.status(json),
            Cmd::Stats => {
                self.stats.save();
                self.stats.summary().trim_end().to_string()
            }
            Cmd::Reload => {
                self.last_written = None;
                self.config_file_changed();
                "reloaded".into()
            }
            Cmd::Quit => {
                self.running = false;
                "bye".into()
            }
        }
    }

    fn status(&self, json: bool) -> String {
        let state = if self.paused { "paused" } else { "running" };
        if !json {
            return format!("{state}, {}", self.mode.name());
        }
        let labels: Vec<serde_json::Value> = match &self.mode {
            Mode::Click { hints, .. } | Mode::Grid { hints, .. } => hints
                .listing()
                .into_iter()
                .map(|(label, name, role)| serde_json::json!({"label": label, "name": name, "role": role}))
                .collect(),
            Mode::Windows { overview, .. } => overview
                .listing()
                .into_iter()
                .map(|(label, title)| serde_json::json!({"label": label, "name": title, "role": "window"}))
                .collect(),
            _ => Vec::new(),
        };
        serde_json::json!({
            "running": true,
            "version": crate::version(),
            "paused": self.paused,
            "mode": self.mode.name(),
            "compositor": self.overlay.compositor,
            "tray": self.tray.docked(),
            "accessibility": a11y::status().ok().map(|s| s.enabled),
            "shortcuts_in_use": self.grabs.failed.iter().map(|a| a.label()).collect::<Vec<_>>(),
            "labels": labels,
        })
        .to_string()
    }
}

/// A key event in the form the settings window's widgets want.
fn ui_key(k: &Key) -> ui::Key {
    ui::Key { keysym: k.keysym, base: k.base, ch: k.ch, mods: k.mods }
}

/// Where to put a popup of `w`×`h` (logical) next to `anchor` (root
/// pixels): above it on a bottom bar, below it on a top bar, kept on screen.
fn place(
    monitors: &[Monitor],
    scale: f32,
    anchor: (i16, i16, u16, u16),
    w: f32,
    h: f32,
) -> (i16, i16) {
    let (dw, dh) = ((w * scale) as i32, (h * scale) as i32);
    let (x, y, aw, ah) = (anchor.0 as i32, anchor.1 as i32, anchor.2 as i32, anchor.3 as i32);
    let (ax, ay) = (x + aw / 2, y + ah / 2);
    let m =
        x11::monitor_at(monitors, ax, ay).map(Monitor::rect).unwrap_or(Rect::new(0, 0, 1920, 1080));
    let margin = (8.0 * scale) as i32;
    let px = (ax - dw / 2).clamp(m.x + margin, (m.right() - dw - margin).max(m.x + margin));
    let gap = (6.0 * scale) as i32;
    let py = if ay > m.cy() { y - dh - gap } else { y + ah + gap };
    let py = py.clamp(m.y + margin, (m.bottom() - dh - margin).max(m.y + margin));
    (px as i16, py as i16)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(x: i16, y: i16, w: u16, h: u16) -> Monitor {
        Monitor { name: String::new(), id: String::new(), x, y, w, h, primary: false }
    }

    #[test]
    fn menus_open_above_a_bottom_bar() {
        let mons = [monitor(0, 0, 1600, 900)];
        let (_, y) = place(&mons, 1.0, (1580, 880, 20, 20), 200.0, 300.0);
        assert!(y as i32 + 300 <= 880);
        let (x, _) = place(&mons, 1.0, (1580, 880, 20, 20), 200.0, 300.0);
        assert!(x as i32 + 200 <= 1600, "kept on screen");
    }

    #[test]
    fn menus_open_below_a_top_bar() {
        let mons = [monitor(0, 0, 1600, 900), monitor(1600, 0, 1920, 1080)];
        let (x, y) = place(&mons, 1.0, (1700, 2, 20, 20), 200.0, 300.0);
        assert!(y >= 22);
        assert!(x >= 1600);
    }
}
