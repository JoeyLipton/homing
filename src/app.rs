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
use crate::scroll::{ScrollMode, Step};
use crate::sound::{Player, Sound};
use crate::stats::{self, Stats};
use crate::ui::Fonts;
use crate::vision;
use crate::watch::FileWatch;
use crate::x11::input::{self, ClickKind};
use crate::x11::keys::{Grabs, Key, KeyMap};
use crate::x11::overlay::Overlay;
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
    stats: Stats,
    sound: Player,
    running: bool,
}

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
            stats: Stats::load(),
            sound: Player::new(),
            running: true,
        };
        app.refresh_monitors()?;
        app.regrab();
        app.ensure_accessibility();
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
            while let Some(ev) = self.xc.conn.poll_for_event()? {
                self.handle_event(ev)?;
            }
            self.tick();
            self.xc.conn.flush()?;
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

    fn shutdown(&mut self) {
        self.leave_mode();
        self.grabs.release(&self.xc, &self.keymap);
        self.overlay.destroy(&self.xc);
        self.store.save();
        self.stats.save();
        let _ = self.xc.conn.flush();
    }

    fn timeout_ms(&self) -> i32 {
        let mut next =
            [self.chain_at, self.thumb_at, self.stats.save_due()].into_iter().flatten().min();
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
        if self.stats.save_due().is_some_and(|t| now >= t) {
            self.stats.save();
        }
        self.sound.reap();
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
            Event::KeyRelease(e) => {
                if let Mode::Scroll { scroll, .. } = &mut self.mode {
                    scroll.key_release(e.detail);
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
                // Snapshot the newly focused window once it has settled.
                if self.cfg.windows.thumbnails {
                    self.thumb_at = Some(Instant::now() + Duration::from_millis(700));
                }
            }
            Event::MappingNotify(_) => {
                self.keymap = KeyMap::load(&self.xc)?;
                self.modifier_codes = input::modifier_keycodes(&self.xc);
                self.regrab();
            }
            Event::RandrScreenChangeNotify(_)
            | Event::RandrNotify(_)
            | Event::ConfigureNotify(_) => {
                self.refresh_monitors()?;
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
            if let Some(a) = self.grabs.lookup(e.detail, u16::from(e.state)) {
                self.action(a);
            }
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
                Step::Redraw => self.redraw(),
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
        let info =
            a11y::WindowInfo { pid: self.xc.pid(win), title: self.xc.title(win), rect: focus.rect };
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

    /// Clickable things in the focused window, from the app itself.
    fn a11y_targets(&mut self, focus: &Focus) -> Vec<Target> {
        let Some(found) = self.a11y_found(focus) else { return Vec::new() };
        found
            .elements
            .into_iter()
            .map(|e| Target {
                rect: e.rect,
                name: e.name,
                role: e.role,
                label: String::new(),
                label_rect: Rect::default(),
            })
            .collect()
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
        let scroll = ScrollMode::new(
            areas,
            focus.rect,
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
        let mut targets = self.a11y_targets(&focus);
        let look = match self.cfg.click.image_detection {
            ImageDetection::Always => true,
            ImageDetection::Auto => targets.is_empty(),
            ImageDetection::Never => false,
        };
        if look {
            let found = self.image_targets(&focus, &targets);
            targets.extend(found);
        }
        let in_window = !targets.is_empty();
        if self.cfg.click.tray_icons {
            targets.extend(self.tray_targets());
        }
        if !in_window {
            // Nothing found in the window itself: the grid can still click
            // anywhere in it.
            if chain {
                let _ = self.xc.conn.ungrab_keyboard(x11rb::CURRENT_TIME);
                return;
            }
            self.start_grid(Some(focus), forced);
            return;
        }
        let alphabet: Vec<char> = self.cfg.labels.characters.chars().collect();
        let stable = self.cfg.labels.stable.then_some((&mut self.store, focus.class.as_str()));
        let labels = hints::label_targets(&mut targets, &alphabet, stable, focus.rect);
        let setup = Setup {
            alphabet,
            style: self.label_style(),
            window: focus.rect,
            hide_until_typed: self.cfg.labels.hide_until_typed,
            forced,
            start_in_search: search,
            grid: false,
            bounds: self.screen(),
        };
        let hints = Hints::new(&mut self.fonts, targets, labels, setup);
        self.mode = Mode::Click { hints, focus, chain };
        self.redraw();
    }

    /// The whole screen, all monitors.
    fn screen(&self) -> Rect {
        let mut it = self.monitors.iter().map(Monitor::rect);
        let first = it.next().unwrap_or(Rect::new(0, 0, 1 << 14, 1 << 14));
        it.fold(first, |a, b| {
            let x = a.x.min(b.x);
            let y = a.y.min(b.y);
            Rect::new(x, y, a.right().max(b.right()) - x, a.bottom().max(b.bottom()) - y)
        })
    }

    /// Things that look clickable in a picture of the window, minus what
    /// the app already told us about.
    fn image_targets(&mut self, focus: &Focus, known: &[Target]) -> Vec<Target> {
        let Some((data, w, h)) = self.xc.capture(focus.rect) else { return Vec::new() };
        let start = Instant::now();
        let img = vision::Gray::from_bgrx(w, h, &data, self.xc.image_lsb_first);
        let boxes = vision::detect(&img, &vision::Params { scale: self.scale });
        if std::env::var_os("HOMING_DEBUG").is_some() {
            eprintln!(
                "homing: {} things found in the picture in {:?}",
                boxes.len(),
                start.elapsed()
            );
        }
        boxes
            .into_iter()
            .map(|b| b.offset(focus.rect.x, focus.rect.y))
            .filter(|b| {
                !known.iter().any(|t| {
                    t.rect.intersect(b).is_some_and(|i| i.area() * 2 >= b.area().min(t.rect.area()))
                })
            })
            .map(|rect| Target {
                rect,
                name: String::new(),
                role: 0,
                label: String::new(),
                label_rect: Rect::default(),
            })
            .collect()
    }

    fn tray_targets(&self) -> Vec<Target> {
        self.xc
            .tray_icons()
            .into_iter()
            .map(|rect| Target {
                rect,
                name: "tray icon".into(),
                role: a11y::roles::role::PUSH_BUTTON,
                label: String::new(),
                label_rect: Rect::default(),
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
            .map(|rect| Target {
                rect,
                name: String::new(),
                role: 0,
                label: String::new(),
                label_rect: Rect::default(),
            })
            .collect();
        let labels = crate::labels::codes(targets.len(), &alphabet, 1);
        let mut style = self.label_style();
        if fine {
            style.size = (style.size * 0.85).round();
        }
        let setup = Setup {
            alphabet,
            style,
            window: focus.rect,
            hide_until_typed: false,
            forced,
            start_in_search: false,
            grid: true,
            bounds: self.screen(),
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
                self.click_point(c.cx(), c.cy(), kind, false, false);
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
                    self.click_point(rect.cx(), rect.cy(), kind, false, false);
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
        self.click_point(x, y, kind, t.is_text_input(), chain);
    }

    /// Leaves the mode and clicks at (x, y).
    fn click_point(&mut self, x: i32, y: i32, kind: ClickKind, text_input: bool, chain: bool) {
        let class = self.mode.focus().map(|f| f.class.clone()).unwrap_or_default();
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
            Cmd::Settings(_) => String::new(),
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
        if json {
            serde_json::json!({
                "running": true,
                "paused": self.paused,
                "mode": self.mode.name(),
                "compositor": self.overlay.compositor,
            })
            .to_string()
        } else {
            format!("{state}, {}", self.mode.name())
        }
    }
}
