//! Reads windows ahead of time.
//!
//! Click mode labels every window on screen. Asking each app for its
//! buttons and looking at each picture takes a moment per window, and with
//! a few monitors those moments add up. So a helper thread keeps a reading
//! of every window on screen except the one you're in, and the shortcut
//! only has to read that one.
//!
//! The X server says when a window's picture changes (the Damage
//! extension), and the window is read again once it has been still for a
//! moment. A window that never stops changing (a video, a scrolling log)
//! keeps its last reading, which is used as it is: a video's buttons don't
//! move.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::damage::{ConnectionExt as _, ReportLevel};
use x11rb::protocol::xproto::{ChangeWindowAttributesAux, ConnectionExt as _, EventMask, Window};

use crate::a11y::{self, A11y, Rect};
use crate::app::Focus;
use crate::config::ImageDetection;
use crate::hints::Target;
use crate::i3::I3;
use crate::vision;
use crate::x11::Xc;

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// How long a window has to stay the same before it's read again.
const STILL: Duration = Duration::from_millis(300);
/// A window that keeps changing every so often (a clock, `top`) is read
/// at most this often.
const GAP: Duration = Duration::from_secs(2);
/// How long to wait after windows open, close or move before listing them.
const SETTLE: Duration = Duration::from_millis(100);

/// What reading a window depends on.
#[derive(Debug, Clone, PartialEq)]
pub struct Opts {
    pub detection: ImageDetection,
    pub scale: f32,
    /// Each monitor: things off every one of them are left out.
    pub screens: Vec<Rect>,
    /// Apps (WM_CLASS) to leave alone.
    pub ignored: Vec<String>,
}

impl Opts {
    pub fn ignores(&self, class: &str) -> bool {
        !class.is_empty() && self.ignored.iter().any(|a| a.eq_ignore_ascii_case(class))
    }
}

/// What was found in one window.
#[derive(Debug, Clone)]
pub struct Reading {
    /// Where the window was.
    pub rect: Rect,
    /// Its app shared its buttons (rather than only a picture).
    pub shared: bool,
    pub targets: Vec<Target>,
}

impl Reading {
    /// The targets, moved to where the window is now. None if it has
    /// changed size since, which moves things around inside it.
    pub fn at(&self, rect: Rect) -> Option<Vec<Target>> {
        if (rect.w, rect.h) != (self.rect.w, self.rect.h) {
            return None;
        }
        let (dx, dy) = (rect.x - self.rect.x, rect.y - self.rect.y);
        Some(
            self.targets
                .iter()
                .map(|t| Target { rect: t.rect.offset(dx, dy), window: rect, ..t.clone() })
                .collect(),
        )
    }
}

/// Asks apps for their buttons and looks at pictures of windows.
#[derive(Default)]
pub struct Reader {
    a11y: Option<A11y>,
    /// Don't say why the bus can't be reached (the helper asks often).
    quiet: bool,
}

impl Reader {
    /// The accessibility bus, connected on first use.
    pub fn a11y(&mut self, xc: &Xc) -> Option<&mut A11y> {
        if self.a11y.is_none() {
            match a11y::bus_address(xc.at_spi_bus()).and_then(|a| A11y::connect(&a)) {
                Ok(a) => self.a11y = Some(a),
                Err(e) => {
                    if !self.quiet {
                        eprintln!("homing: can't reach the accessibility bus: {e}");
                    }
                    return None;
                }
            }
        }
        self.a11y.as_mut()
    }

    fn info(xc: &Xc, v: &Focus) -> Option<a11y::WindowInfo> {
        let win = v.win?;
        Some(a11y::WindowInfo {
            pid: xc.pid(win),
            title: xc.title(win),
            rect: v.rect,
            focused: xc.active_window() == Some(win),
        })
    }

    /// What a window's app reports: clickable and scrollable things. None
    /// when the app isn't on the accessibility bus.
    pub fn found(&mut self, xc: &Xc, v: &Focus) -> Option<a11y::Found> {
        let info = Self::info(xc, v)?;
        for attempt in 0..2 {
            let a = self.a11y(xc)?;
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
                    if !self.quiet {
                        eprintln!("homing: couldn't read the window's buttons: {e}");
                    }
                    return None;
                }
            }
        }
        None
    }

    /// Asks a window's app for its buttons and throws the answer away:
    /// browsers build a page's tree only when something asks, and the
    /// first answer would otherwise be just the toolbar.
    pub fn warm_up(&mut self, xc: &Xc, v: &Focus) {
        let Some(info) = Self::info(xc, v) else { return };
        if let Some(a) = self.a11y(xc)
            && let Ok(Some(frame)) = a.find_frame(&info)
        {
            a.warm_up(&frame, &info);
        }
    }

    /// Reads windows: what their apps share, then, where that isn't
    /// enough, what their pictures show. The pictures are taken one after
    /// another and looked at side by side.
    pub fn read(&mut self, xc: &Xc, views: &[&Focus], opts: &Opts) -> Vec<Reading> {
        let mut out = Vec::with_capacity(views.len());
        let mut look = Vec::new();
        for (i, v) in views.iter().enumerate() {
            let shared = self.found(xc, v).map(|f| {
                f.elements
                    .into_iter()
                    .map(|e| Target {
                        rect: e.rect,
                        name: e.name,
                        role: e.role,
                        window: v.rect,
                        app: v.class.clone(),
                        ..Default::default()
                    })
                    .collect::<Vec<_>>()
            });
            let wanted = match opts.detection {
                ImageDetection::Always => true,
                ImageDetection::Auto => shared.as_ref().is_none_or(Vec::is_empty),
                ImageDetection::Never => false,
            };
            if wanted {
                look.push(i);
            }
            out.push(Reading {
                rect: v.rect,
                shared: shared.is_some(),
                targets: shared.unwrap_or_default(),
            });
        }
        let windows: Vec<&Focus> = look.iter().map(|&i| views[i]).collect();
        for (i, boxes) in look.into_iter().zip(look_at(xc, &windows, opts)) {
            let r = &mut out[i];
            let seen: Vec<Target> = boxes
                .into_iter()
                // Leave out what the app already told us about.
                .filter(|b| {
                    !r.targets.iter().any(|t| {
                        t.rect
                            .intersect(b)
                            .is_some_and(|i| i.area() * 2 >= b.area().min(t.rect.area()))
                    })
                })
                .map(|b| Target {
                    rect: b,
                    window: views[i].rect,
                    app: views[i].class.clone(),
                    ..Default::default()
                })
                .collect();
            r.targets.extend(seen);
        }
        out
    }
}

/// Things that look clickable in pictures of `windows`, in screen pixels,
/// one list per window.
fn look_at(xc: &Xc, windows: &[&Focus], opts: &Opts) -> Vec<Vec<Rect>> {
    // The window's own picture, so nothing behind or on top of it gets in;
    // the screen if that doesn't work.
    let shots: Vec<Option<(Vec<u8>, usize, usize)>> = windows
        .iter()
        .map(|v| {
            let own = v
                .win
                .and_then(|w| xc.capture_window(w))
                .filter(|(_, w, h)| (*w as i32, *h as i32) == (v.rect.w, v.rect.h));
            own.or_else(|| xc.capture(v.rect))
        })
        .collect();
    let start = Instant::now();
    let params = vision::Params { scale: opts.scale };
    let lsb = xc.image_lsb_first;
    let found: Vec<Vec<Rect>> = std::thread::scope(|scope| {
        let jobs: Vec<_> = shots
            .iter()
            .map(|shot| {
                let params = &params;
                scope.spawn(move || {
                    let Some((data, w, h)) = shot else { return Vec::new() };
                    vision::detect(&vision::Gray::from_bgrx(*w, *h, data, lsb), params)
                })
            })
            .collect();
        jobs.into_iter().map(|j| j.join().unwrap_or_default()).collect()
    });
    let debug = std::env::var_os("HOMING_DEBUG").is_some();
    if debug {
        let n: usize = found.iter().map(Vec::len).sum();
        eprintln!("homing: {n} things found in {} pictures in {:?}", shots.len(), start.elapsed());
    }
    windows
        .iter()
        .zip(found)
        .map(|(v, boxes)| {
            boxes
                .into_iter()
                .map(|b| b.offset(v.rect.x, v.rect.y))
                .inspect(|b| {
                    if debug {
                        eprintln!("homing:   {},{} {}x{}", b.x, b.y, b.w, b.h);
                    }
                })
                // Off every screen (a window hanging over the edge).
                .filter(|b| opts.screens.iter().any(|s| s.contains_point(b.cx(), b.cy())))
                .collect()
        })
        .collect()
}

/// A reading, and when it was started: a change after that makes it old.
struct Kept {
    reading: Reading,
    taken: Instant,
}

type Store = Arc<Mutex<HashMap<Window, Kept>>>;

fn lock(store: &Store) -> MutexGuard<'_, HashMap<Window, Kept>> {
    store.lock().unwrap_or_else(PoisonError::into_inner)
}

enum Msg {
    Opts(Opts),
    /// Labels or cards are on screen: wait. Without a compositor, a
    /// picture of a window can have them in it.
    Hold(bool),
    Stop,
}

/// The helper thread that reads windows ahead of time, and what it found.
pub struct Ahead {
    store: Store,
    tx: Sender<Msg>,
    /// Wakes the helper when a message is waiting.
    wake: Option<UnixStream>,
}

impl Ahead {
    pub fn start(opts: Opts) -> Ahead {
        let store: Store = Arc::default();
        let (tx, rx) = mpsc::channel();
        let pair = UnixStream::pair().ok();
        let (wake, theirs) = match pair {
            Some((a, b)) => (Some(a), Some(b)),
            None => (None, None),
        };
        if let Some(w) = &wake {
            let _ = w.set_nonblocking(true);
        }
        let mine = store.clone();
        let spawned = std::thread::Builder::new().name("read ahead".into()).spawn(move || {
            let Some(theirs) = theirs else { return };
            match Helper::new(opts, mine) {
                Ok(Some(h)) => {
                    if let Err(e) = h.run(rx, theirs) {
                        eprintln!("homing: stopped reading windows ahead: {e}");
                    }
                }
                // Not i3: only the focused window gets labels anyway.
                Ok(None) => {}
                Err(e) => eprintln!("homing: can't read windows ahead: {e}"),
            }
        });
        if let Err(e) = spawned {
            eprintln!("homing: can't read windows ahead: {e}");
        }
        Ahead { store, tx, wake }
    }

    /// What was found in a window earlier, moved to where it is now. None
    /// when it hasn't been read, or has changed size since.
    pub fn targets(&self, win: Window, rect: Rect) -> Option<Vec<Target>> {
        lock(&self.store).get(&win)?.reading.at(rect)
    }

    /// Keeps what was found in a window at a key press, started at
    /// `taken`, so the next press can use it.
    pub fn keep(&self, win: Window, reading: Reading, taken: Instant) {
        lock(&self.store).insert(win, Kept { reading, taken });
    }

    /// The windows that have a reading.
    pub fn windows(&self) -> Vec<Window> {
        let mut w: Vec<Window> = lock(&self.store).keys().copied().collect();
        w.sort_unstable();
        w
    }

    pub fn set(&self, opts: Opts) {
        self.send(Msg::Opts(opts));
    }

    /// Stops reading while one of Homing's modes is on screen, or starts
    /// again.
    pub fn hold(&self, on: bool) {
        self.send(Msg::Hold(on));
    }

    fn send(&self, m: Msg) {
        if self.tx.send(m).is_ok()
            && let Some(mut w) = self.wake.as_ref()
        {
            let _ = w.write(&[1]);
        }
    }
}

impl Drop for Ahead {
    fn drop(&mut self) {
        self.send(Msg::Stop);
    }
}

/// A window on screen that the helper watches.
struct Watched {
    damage: u32,
    view: Focus,
    /// When it last changed, if it has since the helper started watching.
    changed: Option<Instant>,
    /// When the helper last read it.
    read_at: Option<Instant>,
}

/// Whether to read a window again: it has changed since its last reading
/// (`taken`), has been still for a moment, and wasn't read in the last
/// couple of seconds.
fn due(
    changed: Option<Instant>,
    taken: Option<Instant>,
    read_at: Option<Instant>,
    now: Instant,
) -> bool {
    when_due(changed, taken, read_at).is_some_and(|t| now >= t)
}

/// When a window will be due, if it has changed since its last reading.
fn when_due(
    changed: Option<Instant>,
    taken: Option<Instant>,
    read_at: Option<Instant>,
) -> Option<Instant> {
    let c = changed?;
    if taken.is_some_and(|t| t >= c) {
        return None;
    }
    let still = c + STILL;
    Some(read_at.map_or(still, |r| still.max(r + GAP)))
}

struct Helper {
    xc: Xc,
    i3: I3,
    reader: Reader,
    opts: Opts,
    store: Store,
    watched: HashMap<Window, Watched>,
    /// Windows whose app has been asked once already.
    warmed: HashSet<Window>,
    focused: Option<Window>,
    list_at: Option<Instant>,
    held: bool,
    debug: bool,
}

impl Helper {
    fn new(opts: Opts, store: Store) -> Res<Option<Helper>> {
        let xc = Xc::connect()?;
        let Some(i3) = I3::find(xc.i3_socket()) else { return Ok(None) };
        xc.conn.damage_query_version(1, 1)?.reply()?;
        // Windows opening, closing and moving (i3's frames are the root's
        // children), and focus moving.
        let mask = EventMask::SUBSTRUCTURE_NOTIFY | EventMask::PROPERTY_CHANGE;
        xc.conn
            .change_window_attributes(xc.root, &ChangeWindowAttributesAux::new().event_mask(mask))?
            .check()?;
        Ok(Some(Helper {
            xc,
            i3,
            reader: Reader { a11y: None, quiet: true },
            opts,
            store,
            watched: HashMap::new(),
            warmed: HashSet::new(),
            focused: None,
            list_at: Some(Instant::now()),
            held: false,
            debug: std::env::var_os("HOMING_DEBUG").is_some(),
        }))
    }

    fn run(mut self, rx: Receiver<Msg>, wake: UnixStream) -> Res<()> {
        wake.set_nonblocking(true)?;
        let xfd = self.xc.conn.stream().as_raw_fd();
        loop {
            loop {
                match rx.try_recv() {
                    Ok(Msg::Opts(o)) => self.set_opts(o),
                    Ok(Msg::Hold(on)) => self.held = on,
                    Ok(Msg::Stop) | Err(TryRecvError::Disconnected) => return Ok(()),
                    Err(TryRecvError::Empty) => break,
                }
            }
            while (&wake).read(&mut [0; 64]).is_ok_and(|n| n > 0) {}
            self.drain()?;
            if self.list_at.is_some_and(|t| Instant::now() >= t) {
                self.list();
            }
            self.read_due();
            self.xc.conn.flush()?;
            // Replies can pull events into x11rb's buffer, where poll()
            // can't see them.
            if self.drain()? {
                continue;
            }
            let mut fds = [xfd, wake.as_raw_fd()].map(|fd| libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            });
            let timeout = self.next().map_or(-1, |t| {
                t.saturating_duration_since(Instant::now()).as_millis().min(60_000) as i32 + 1
            });
            // SAFETY: `fds` holds `fds.len()` initialised pollfd structs.
            unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
            if fds[0].revents & (libc::POLLHUP | libc::POLLERR) != 0 {
                return Err("lost the connection to the X server".into());
            }
        }
    }

    /// Handles every event already received. Returns whether there were any.
    fn drain(&mut self) -> Res<bool> {
        let mut any = false;
        while let Some(ev) = self.xc.conn.poll_for_event()? {
            any = true;
            match ev {
                Event::DamageNotify(e) => {
                    if let Some(w) = self.watched.get_mut(&e.drawable) {
                        w.changed = Some(Instant::now());
                    }
                    // Report the next change too.
                    self.xc.conn.damage_subtract(e.damage, x11rb::NONE, x11rb::NONE)?;
                }
                Event::MapNotify(_)
                | Event::UnmapNotify(_)
                | Event::ConfigureNotify(_)
                | Event::DestroyNotify(_) => {
                    // Once things settle: a window being dragged sends
                    // lots of these.
                    self.list_at = Some(Instant::now() + SETTLE);
                }
                Event::PropertyNotify(e) if e.atom == self.xc.atoms._NET_ACTIVE_WINDOW => {
                    let was = self.focused;
                    self.focused = self.xc.active_window();
                    // The window you just left may have changed while you
                    // were in it: read it as soon as it's still.
                    if was != self.focused
                        && let Some(w) = was.and_then(|w| self.watched.get_mut(&w))
                    {
                        w.read_at = None;
                    }
                }
                _ => {}
            }
        }
        Ok(any)
    }

    /// Finds the windows on screen: watches new ones and lets go of the
    /// ones that have gone.
    fn list(&mut self) {
        self.list_at = None;
        self.focused = self.xc.active_window();
        let Ok(shown) = self.i3.showing() else { return };
        let now = Instant::now();
        let mut here = HashSet::new();
        for s in shown {
            let Some(rect) = self.xc.window_rect(s.xid) else { continue };
            let class = self.xc.wm_class(s.xid).map(|(_, c)| c).unwrap_or_default();
            if self.opts.ignores(&class) {
                continue;
            }
            here.insert(s.xid);
            let view = Focus { win: Some(s.xid), class, rect };
            if let Some(w) = self.watched.get_mut(&s.xid) {
                if (w.view.rect.w, w.view.rect.h) != (rect.w, rect.h) {
                    w.changed = Some(now);
                }
                w.view = view;
                continue;
            }
            let Ok(damage) = self.xc.conn.generate_id() else { continue };
            if self.xc.conn.damage_create(damage, s.xid, ReportLevel::NON_EMPTY).is_err() {
                continue;
            }
            // New on screen: what it showed before may be long gone.
            let w = Watched { damage, view, changed: Some(now), read_at: None };
            self.watched.insert(s.xid, w);
        }
        let gone: Vec<Window> =
            self.watched.keys().filter(|w| !here.contains(w)).copied().collect();
        for w in gone {
            if let Some(x) = self.watched.remove(&w) {
                // An error if the window was closed, which is fine.
                let _ = self.xc.conn.damage_destroy(x.damage);
            }
        }
        // Forget windows that were closed. Ones on a hidden workspace keep
        // their reading for when they're back.
        let hidden: Vec<Window> =
            lock(&self.store).keys().filter(|w| !here.contains(w)).copied().collect();
        let closed: Vec<Window> =
            hidden.into_iter().filter(|&w| self.xc.window_rect(w).is_none()).collect();
        if !closed.is_empty() {
            let mut store = lock(&self.store);
            for w in &closed {
                store.remove(w);
                self.warmed.remove(w);
            }
        }
    }

    fn set_opts(&mut self, opts: Opts) {
        if opts == self.opts {
            return;
        }
        self.opts = opts;
        lock(&self.store).clear();
        let now = Instant::now();
        for w in self.watched.values_mut() {
            w.changed = Some(now);
            w.read_at = None;
        }
        // The apps to leave alone may have changed.
        self.list_at = Some(now);
    }

    /// When something next needs doing.
    fn next(&self) -> Option<Instant> {
        if self.held {
            return self.list_at;
        }
        let store = lock(&self.store);
        self.watched
            .iter()
            .filter(|(w, _)| Some(**w) != self.focused)
            .filter_map(|(w, x)| when_due(x.changed, store.get(w).map(|k| k.taken), x.read_at))
            .chain(self.list_at)
            .min()
    }

    /// Reads the windows that have changed and gone still. The focused
    /// one is left for the key press: it's read then anyway.
    fn read_due(&mut self) {
        if self.held {
            return;
        }
        let now = Instant::now();
        let views: Vec<Focus> = {
            let store = lock(&self.store);
            self.watched
                .iter()
                .filter(|(w, _)| Some(**w) != self.focused)
                .filter(|(w, x)| due(x.changed, store.get(w).map(|k| k.taken), x.read_at, now))
                .map(|(_, x)| x.view.clone())
                .collect()
        };
        if views.is_empty() {
            return;
        }
        for v in &views {
            if let Some(w) = v.win
                && self.warmed.insert(w)
            {
                self.reader.warm_up(&self.xc, v);
            }
        }
        let refs: Vec<&Focus> = views.iter().collect();
        let readings = self.reader.read(&self.xc, &refs, &self.opts);
        let done = Instant::now();
        if self.debug {
            let names: Vec<&str> = views.iter().map(|v| v.class.as_str()).collect();
            eprintln!("homing: read {} ahead in {:?}", names.join(", "), done - now);
        }
        let mut store = lock(&self.store);
        for (v, reading) in views.iter().zip(readings) {
            let Some(win) = v.win else { continue };
            store.insert(win, Kept { reading, taken: now });
            if let Some(w) = self.watched.get_mut(&win) {
                w.read_at = Some(done);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readings_follow_the_window() {
        let t = Target { rect: Rect::new(110, 120, 30, 20), ..Default::default() };
        let r = Reading { rect: Rect::new(100, 100, 400, 300), shared: true, targets: vec![t] };
        // Moved: the targets move with it.
        let moved = r.at(Rect::new(1380, 50, 400, 300)).expect("same size");
        assert_eq!(moved[0].rect, Rect::new(1390, 70, 30, 20));
        assert_eq!(moved[0].window, Rect::new(1380, 50, 400, 300));
        // Resized: things inside have moved around, so it's no good.
        assert!(r.at(Rect::new(100, 100, 500, 300)).is_none());
    }

    #[test]
    fn windows_are_read_once_they_are_still() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        // Never changed: nothing to do.
        assert!(!due(None, None, None, ms(5000)));
        // Changed, but not still for long enough yet.
        assert!(!due(Some(t0), None, None, ms(100)));
        assert!(due(Some(t0), None, None, ms(300)));
        // Read after the change (at a key press, say): nothing to do.
        assert!(!due(Some(t0), Some(ms(10)), None, ms(1000)));
        // Read a moment ago, changed again since: not before the gap.
        assert!(!due(Some(ms(1000)), Some(ms(500)), Some(ms(600)), ms(1400)));
        assert!(due(Some(ms(1000)), Some(ms(500)), Some(ms(600)), ms(2600)));
        assert_eq!(when_due(Some(ms(1000)), Some(ms(500)), Some(ms(600))), Some(ms(2600)));
    }
}
