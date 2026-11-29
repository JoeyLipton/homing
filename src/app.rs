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
use crate::config::{Action, Config, PointerAfter};
use crate::hints::{self, Hints, Outcome, Setup, Target};
use crate::ipc;
use crate::labels;
use crate::notify;
use crate::scene::LabelStyle;
use crate::scroll::{ScrollMode, Step};
use crate::ui::Fonts;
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
}

impl Mode {
    fn name(&self) -> &'static str {
        match self {
            Mode::Idle => "idle",
            Mode::Click { .. } => "click",
            Mode::Scroll { .. } => "scroll",
        }
    }

    fn focus(&self) -> Option<&Focus> {
        match self {
            Mode::Idle => None,
            Mode::Click { focus, .. } | Mode::Scroll { focus, .. } => Some(focus),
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
        let _ = self.xc.conn.flush();
    }

    fn timeout_ms(&self) -> i32 {
        let mut next = self.chain_at;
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
                Outcome::Bump => {}
                Outcome::Cancel => {
                    self.chain_at = None;
                    self.leave_mode();
                }
                Outcome::Click(i, kind) => self.click_target(i, kind),
                Outcome::Grid => {}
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
            Action::Windows | Action::Grid => {}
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
        if targets.is_empty() {
            let _ = self.xc.conn.ungrab_keyboard(x11rb::CURRENT_TIME);
            if !chain {
                notify::send(
                    "Nothing to click here",
                    "This window isn't showing Homing any buttons. `homing check` can tell you why.",
                    false,
                );
            }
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
        };
        let hints = Hints::new(&mut self.fonts, targets, labels, setup);
        self.mode = Mode::Click { hints, focus, chain };
        self.redraw();
    }

    fn redraw(&mut self) {
        let sprites = match &self.mode {
            Mode::Idle => return,
            Mode::Click { hints, .. } => hints.sprites(&mut self.fonts),
            Mode::Scroll { scroll, .. } => scroll.sprites(&mut self.fonts),
        };
        if let Err(e) = self.overlay.present(&self.xc, &mut self.fonts, &sprites) {
            eprintln!("homing: couldn't draw the labels: {e}");
        }
    }

    fn click_target(&mut self, i: usize, kind: ClickKind) {
        let Mode::Click { hints, chain, .. } = &self.mode else { return };
        let Some(t) = hints.targets.get(i).cloned() else { return };
        let chain = *chain || self.cfg.click.chain;
        self.leave_mode();
        input::release_modifiers(&self.xc, &self.modifier_codes);
        let before = self.xc.pointer();
        let (x, y) = t.click_point();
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
        if chain && !t.is_text_input() && kind.button == input::Button::Left {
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
            Cmd::Windows | Cmd::Grid | Cmd::Settings(_) => String::new(),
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
            Cmd::Stats => String::new(),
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
