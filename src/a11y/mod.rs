//! Finding clickable things through AT-SPI, the Linux accessibility API.
//!
//! Apps publish a tree of what's on screen (buttons, links, text fields)
//! on a dedicated "accessibility bus". Homing asks the app that owns the
//! focused window for the visible, clickable part of that tree.
//!
//! Three ways to get it, fastest first:
//!
//! 1. `Collection.GetMatches`: the app filters its own tree and sends back
//!    just the matches. Firefox, Chromium and GTK 3 apps support it.
//! 2. `Cache.GetItems`: the app sends its whole tree in one message and we
//!    filter it here. GTK 4 and Qt support this one.
//! 3. Walking the tree level by level, with every level's calls sent at
//!    once.
//!
//! Then the position of every match is fetched, again all at once.

pub mod roles;

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::dbus::{self, Conn, Value, Writer};
use roles::state::States;
use roles::{role, state};

const REGISTRY: &str = "org.a11y.atspi.Registry";
const ROOT: &str = "/org/a11y/atspi/accessible/root";
const NULL_PATH: &str = "/org/a11y/atspi/null";
const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const COMPONENT: &str = "org.a11y.atspi.Component";
const COLLECTION: &str = "org.a11y.atspi.Collection";
const PROPS: &str = "org.freedesktop.DBus.Properties";
const TEXT: &str = "org.a11y.atspi.Text";

/// Screen rectangle in root-window pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn right(&self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
    pub fn cx(&self) -> i32 {
        self.x + self.w / 2
    }
    pub fn cy(&self) -> i32 {
        self.y + self.h / 2
    }
    pub fn area(&self) -> i64 {
        self.w.max(0) as i64 * self.h.max(0) as i64
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
    pub fn contains_point(&self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
    pub fn contains(&self, o: &Rect) -> bool {
        o.x >= self.x && o.y >= self.y && o.right() <= self.right() && o.bottom() <= self.bottom()
    }
    pub fn intersect(&self, o: &Rect) -> Option<Rect> {
        let x0 = self.x.max(o.x);
        let y0 = self.y.max(o.y);
        let x1 = self.right().min(o.right());
        let y1 = self.bottom().min(o.bottom());
        (x1 > x0 && y1 > y0).then(|| Rect::new(x0, y0, x1 - x0, y1 - y0))
    }
    pub fn offset(&self, dx: i32, dy: i32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.w, self.h)
    }
}

/// A reference to an accessible object: the app's bus name and the path.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Obj {
    pub bus: String,
    pub path: String,
}

impl Obj {
    fn parse(v: &Value) -> Option<Obj> {
        let f = v.items();
        let (bus, path) = (f.first()?.str()?, f.get(1)?.str()?);
        (path != NULL_PATH && !bus.is_empty())
            .then(|| Obj { bus: bus.to_string(), path: path.to_string() })
    }
}

/// Something on screen that can be clicked, typed into or scrolled.
#[derive(Debug, Clone)]
pub struct Element {
    pub obj: Obj,
    pub role: u32,
    pub name: String,
    pub rect: Rect,
}

/// How the elements were found, for `homing dump` and the logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Collection,
    Cache,
    Walk,
}

impl Method {
    pub fn name(self) -> &'static str {
        match self {
            Method::Collection => "collection",
            Method::Cache => "cache",
            Method::Walk => "tree walk",
        }
    }
}

pub struct Found {
    pub elements: Vec<Element>,
    pub scrollables: Vec<Element>,
    pub method: Method,
    pub took: Duration,
}

/// The window we want elements for, as X knows it.
#[derive(Debug, Clone)]
pub struct WindowInfo {
    pub pid: Option<u32>,
    pub title: String,
    /// Where the client window's content is on screen.
    pub rect: Rect,
    /// Whether it has the keyboard. An app marks its focused window
    /// "active", which helps tell its windows apart.
    pub focused: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Status {
    pub enabled: bool,
    pub screen_reader: bool,
}

/// Reads `org.a11y.Status` from the session bus. Older at-spi versions
/// have no `ScreenReaderEnabled`, so it's read with GetAll and treated as
/// optional.
pub fn status() -> dbus::Res<Status> {
    let mut s = Conn::session()?;
    let mut w = Writer::new();
    w.str("org.a11y.Status");
    let m = s.call(
        "org.a11y.Bus",
        "/org/a11y/bus",
        PROPS,
        "GetAll",
        "s",
        &w.buf,
        Duration::from_secs(2),
    )?;
    let mut st = Status::default();
    let mut seen = false;
    if let Some(Value::Dict(props)) = m.arg(0) {
        for (k, v) in props {
            match k.str() {
                Some("IsEnabled") => {
                    st.enabled = v.bool().unwrap_or(false);
                    seen = true;
                }
                Some("ScreenReaderEnabled") => st.screen_reader = v.bool().unwrap_or(false),
                _ => {}
            }
        }
    }
    if seen {
        Ok(st)
    } else {
        Err(dbus::Error::Protocol("org.a11y.Status has no IsEnabled".into()))
    }
}

/// Turns the accessibility flag on or off for the whole session. Apps check
/// it when they start, so already-running apps need a restart to notice.
/// at-spi-bus-launcher also saves it to the GSettings key
/// `org.gnome.desktop.interface toolkit-accessibility`, so it survives a
/// reboot.
pub fn set_enabled(on: bool) -> dbus::Res<()> {
    let mut s = Conn::session()?;
    let body = dbus::prop_set_bool_body("org.a11y.Status", "IsEnabled", on);
    s.call("org.a11y.Bus", "/org/a11y/bus", PROPS, "Set", "ssv", &body, Duration::from_secs(2))?;
    Ok(())
}

/// Where the accessibility bus is: `$AT_SPI_BUS_ADDRESS`, the `AT_SPI_BUS`
/// property on the X root window (`x_prop`), or org.a11y.Bus on the session
/// bus, in that order.
pub fn bus_address(x_prop: Option<String>) -> dbus::Res<String> {
    if let Ok(a) = std::env::var("AT_SPI_BUS_ADDRESS")
        && !a.is_empty()
    {
        return Ok(a);
    }
    if let Some(a) = x_prop.filter(|a| usable_address(a)) {
        return Ok(a);
    }
    let mut s = Conn::session()?;
    let m = s.call(
        "org.a11y.Bus",
        "/org/a11y/bus",
        "org.a11y.Bus",
        "GetAddress",
        "",
        &[],
        Duration::from_secs(3),
    )?;
    let a = m.arg(0).and_then(Value::str).unwrap_or_default().to_string();
    if usable_address(&a) {
        Ok(a)
    } else {
        Err(dbus::Error::Protocol(format!("the accessibility bus has no usable address ({a:?})")))
    }
}

fn usable_address(a: &str) -> bool {
    a.split(';').any(|part| {
        part.split(',').any(|kv| {
            matches!(kv.split_once('='), Some((k, v)) if k.ends_with("path") && !v.is_empty()
                || k.ends_with("abstract") && !v.is_empty())
        })
    })
}

pub struct A11y {
    conn: Conn,
    /// Bus name → process id, for matching apps to X windows.
    pids: HashMap<String, Option<u32>>,
    /// Bus names that don't support Collection.
    no_collection: HashSet<String>,
    /// Bus names that don't support Cache either.
    no_cache: HashSet<String>,
    toolkits: HashMap<String, String>,
    /// Windows we've asked about before.
    warmed: HashSet<Obj>,
}

/// How long one round of calls may take before we give up on an app.
const ROUND: Duration = Duration::from_millis(700);
/// The registry is started on demand by the first call, which can take a
/// moment; it gets longer.
const REGISTRY_WAIT: Duration = Duration::from_millis(3000);

impl A11y {
    pub fn connect(address: &str) -> dbus::Res<A11y> {
        Ok(A11y {
            conn: Conn::connect(address)?,
            pids: HashMap::new(),
            no_collection: HashSet::new(),
            no_cache: HashSet::new(),
            toolkits: HashMap::new(),
            warmed: HashSet::new(),
        })
    }

    /// Every app registered on the bus.
    pub fn apps(&mut self) -> dbus::Res<Vec<Obj>> {
        let m =
            self.conn.call(REGISTRY, ROOT, ACCESSIBLE, "GetChildren", "", &[], REGISTRY_WAIT)?;
        Ok(m.arg(0).map(|v| v.items().iter().filter_map(Obj::parse).collect()).unwrap_or_default())
    }

    /// Process ids of `apps`, asked of the bus itself, so a program can't
    /// pass itself off as another one.
    fn pids_of(&mut self, apps: &[Obj]) -> Vec<Option<u32>> {
        let unknown: Vec<&Obj> = apps.iter().filter(|a| !self.pids.contains_key(&a.bus)).collect();
        let serials: Vec<u32> = unknown
            .iter()
            .map(|a| {
                let mut w = Writer::new();
                w.str(&a.bus);
                self.conn.send(
                    "org.freedesktop.DBus",
                    "/org/freedesktop/DBus",
                    "org.freedesktop.DBus",
                    "GetConnectionUnixProcessID",
                    "s",
                    &w.buf,
                )
            })
            .collect();
        let replies = self.conn.wait_all(&serials, Instant::now() + ROUND);
        for (a, r) in unknown.iter().zip(replies) {
            let pid = r.ok().and_then(|m| m.arg(0).and_then(Value::u32));
            self.pids.insert(a.bus.clone(), pid);
        }
        apps.iter().map(|a| self.pids.get(&a.bus).copied().flatten()).collect()
    }

    /// The accessible frame (top-level window) that matches `win`.
    pub fn find_frame(&mut self, win: &WindowInfo) -> dbus::Res<Option<Obj>> {
        let apps = self.apps()?;
        let pids = self.pids_of(&apps);
        let mut candidates: Vec<Obj> = match win.pid {
            Some(pid) => apps
                .iter()
                .zip(&pids)
                .filter(|(_, p)| **p == Some(pid))
                .map(|(a, _)| a.clone())
                .collect(),
            None => Vec::new(),
        };
        let by_pid = !candidates.is_empty();
        if !by_pid {
            // Sandboxed apps (Flatpak) live in their own pid namespace. Fall
            // back to looking at every app's windows, but only trust an
            // exact title match: otherwise a window with no accessibility
            // (a terminal, say) would get another app's buttons.
            candidates = apps;
        }
        // Each candidate app's top-level windows.
        let serials: Vec<u32> = candidates
            .iter()
            .map(|a| self.conn.send(&a.bus, &a.path, ACCESSIBLE, "GetChildren", "", &[]))
            .collect();
        let frames: Vec<Obj> = self
            .conn
            .wait_all(&serials, Instant::now() + ROUND)
            .into_iter()
            .filter_map(Result::ok)
            .flat_map(|m| {
                m.arg(0)
                    .map(|v| v.items().iter().filter_map(Obj::parse).collect::<Vec<_>>())
                    .unwrap_or_default()
            })
            .collect();
        if frames.is_empty() {
            return Ok(None);
        }
        // Score each window on title, size and whether the app calls it active.
        let name_body = dbus::prop_get_body(ACCESSIBLE, "Name");
        let mut serials = Vec::with_capacity(frames.len() * 3);
        for f in &frames {
            serials.push(self.conn.send(&f.bus, &f.path, PROPS, "Get", "ss", &name_body));
            serials.push(self.conn.send(&f.bus, &f.path, ACCESSIBLE, "GetState", "", &[]));
            serials.push(self.conn.send(
                &f.bus,
                &f.path,
                COMPONENT,
                "GetExtents",
                "u",
                &0u32.to_le_bytes(),
            ));
        }
        let replies = self.conn.wait_all(&serials, Instant::now() + ROUND);
        let mut best: Option<(i32, Obj)> = None;
        for (f, r) in frames.into_iter().zip(replies.chunks(3)) {
            let name = r[0]
                .as_ref()
                .ok()
                .and_then(|m| m.arg(0).and_then(Value::str).map(str::to_string))
                .unwrap_or_default();
            let st = r[1].as_ref().ok().map(states_of).unwrap_or_default();
            let ext = r[2].as_ref().ok().and_then(rect_of);
            let mut score = 0;
            if !name.is_empty() && name == win.title {
                score += 8;
            } else if !name.is_empty()
                && !win.title.is_empty()
                && (win.title.contains(&name) || name.contains(&win.title))
            {
                score += 3;
            }
            if st.has(state::ACTIVE) {
                score += if win.focused { 4 } else { -3 };
            }
            if st.has(state::SHOWING) {
                score += 1;
            }
            if st.has(state::ICONIFIED) {
                score -= 4;
            }
            if let Some(e) = ext
                && (e.w - win.rect.w).abs() <= 4
                && (e.h - win.rect.h).abs() <= 4
            {
                score += 2;
                // In the same place too (GTK 4 doesn't know where it is).
                if (e.x - win.rect.x).abs() <= 4 && (e.y - win.rect.y).abs() <= 4 {
                    score += 3;
                }
            }
            if best.as_ref().is_none_or(|(s, _)| score > *s) {
                best = Some((score, f));
            }
        }
        Ok(best.filter(|(s, _)| by_pid || *s >= 8).map(|(_, f)| f))
    }

    /// The toolkit an app is built with ("gtk" is GTK 3, "GTK" is GTK 4).
    fn toolkit(&mut self, bus: &str) -> String {
        if let Some(t) = self.toolkits.get(bus) {
            return t.clone();
        }
        let body = dbus::prop_get_body("org.a11y.atspi.Application", "ToolkitName");
        let t = self
            .conn
            .call(bus, ROOT, PROPS, "Get", "ss", &body, ROUND)
            .ok()
            .and_then(|m| m.arg(0).and_then(Value::str).map(str::to_string))
            .unwrap_or_default();
        self.toolkits.insert(bus.to_string(), t.clone());
        t
    }

    /// Whether an app is built on Chromium (Chrome, Electron, CEF).
    pub fn is_chromium(&mut self, bus: &str) -> bool {
        self.toolkit(bus).eq_ignore_ascii_case("chromium")
    }

    /// Which coordinates to ask for, and how to turn them into screen
    /// positions. GTK 4 doesn't know where its window is on X11: it reports
    /// (0, 0) for every screen position, but window-relative ones are fine.
    /// Other apps get a correction only if their window is plainly off.
    fn coords(&mut self, frame: &Obj, win: &WindowInfo) -> (u32, i32, i32) {
        const SCREEN: u32 = 0;
        const WINDOW: u32 = 1;
        let gtk4 = self.toolkit(&frame.bus) == "GTK";
        let kind = if gtk4 { WINDOW } else { SCREEN };
        let r = self.conn.call(
            &frame.bus,
            &frame.path,
            COMPONENT,
            "GetExtents",
            "u",
            &kind.to_le_bytes(),
            ROUND,
        );
        let Some(e) = r.ok().as_ref().and_then(rect_of_any) else {
            return (kind, 0, 0);
        };
        if gtk4 {
            return (WINDOW, win.rect.x - e.x, win.rect.y - e.y);
        }
        let same_size = (e.w - win.rect.w).abs() <= 8 && (e.h - win.rect.h).abs() <= 8;
        let moved = (e.x - win.rect.x).abs() > 8 || (e.y - win.rect.y).abs() > 8;
        if same_size && moved {
            (SCREEN, win.rect.x - e.x, win.rect.y - e.y)
        } else {
            (SCREEN, 0, 0)
        }
    }

    /// Everything clickable and scrollable that's visible in `frame`.
    ///
    /// Browsers build the tree for a page only once something asks for it,
    /// so the first answer from a new browser window can be just the
    /// toolbar. The first time we see a window, a browser answer without a
    /// page gets asked again, briefly.
    pub fn collect(&mut self, frame: &Obj, win: &WindowInfo) -> dbus::Res<Found> {
        let start = Instant::now();
        let mut found = self.collect_once(frame, win)?;
        if self.warmed.insert(frame.clone()) {
            let toolkit = self.toolkit(&frame.bus).to_ascii_lowercase();
            let browser = toolkit == "gecko" || toolkit == "chromium";
            for _ in 0..3 {
                if !browser || found.scrollables.iter().any(|e| e.role == role::DOCUMENT_WEB) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(120));
                found = self.collect_once(frame, win)?;
            }
        }
        found.took = start.elapsed();
        Ok(found)
    }

    /// Asks a window for its buttons once and throws the answer away, so a
    /// browser builds its page tree before it's needed.
    pub fn warm_up(&mut self, frame: &Obj, win: &WindowInfo) {
        let _ = self.collect_once(frame, win);
    }

    fn collect_once(&mut self, frame: &Obj, win: &WindowInfo) -> dbus::Res<Found> {
        let start = Instant::now();
        self.conn.discard_stale();
        let (coord, dx, dy) = self.coords(frame, win);

        let mut method = Method::Collection;
        let mut raw: Vec<(Obj, Option<u32>, Option<String>)> = Vec::new();
        let mut done = false;
        if !self.no_collection.contains(&frame.bus) {
            match self.get_matches(frame) {
                Ok(objs) => {
                    raw = objs.into_iter().map(|o| (o, None, None)).collect();
                    done = true;
                }
                Err(dbus::Error::Remote(e)) if unsupported(&e) => {
                    self.no_collection.insert(frame.bus.clone());
                }
                Err(e) => return Err(e),
            }
        }
        if !done && !self.no_cache.contains(&frame.bus) {
            method = Method::Cache;
            match self.cached_items(frame) {
                // Qt only caches what it has already been asked about, so
                // an empty answer doesn't mean an empty window.
                Ok(items) if !items.is_empty() => {
                    raw = items.into_iter().map(|(o, r, n)| (o, Some(r), Some(n))).collect();
                    done = true;
                }
                Ok(_) => {}
                Err(dbus::Error::Remote(e)) if unsupported(&e) => {
                    self.no_cache.insert(frame.bus.clone());
                }
                Err(e) => return Err(e),
            }
        }
        if !done {
            method = Method::Walk;
            raw = self.walk(frame)?.into_iter().map(|(o, r, n)| (o, Some(r), Some(n))).collect();
        }

        // Fetch what we don't know yet, all in one go.
        let name_body = dbus::prop_get_body(ACCESSIBLE, "Name");
        let mut serials = Vec::with_capacity(raw.len() * 3);
        for (o, r, n) in &raw {
            serials.push(self.conn.send(
                &o.bus,
                &o.path,
                COMPONENT,
                "GetExtents",
                "u",
                &coord.to_le_bytes(),
            ));
            serials.push(if r.is_none() {
                self.conn.send(&o.bus, &o.path, ACCESSIBLE, "GetRole", "", &[])
            } else {
                0
            });
            serials.push(if n.is_none() {
                self.conn.send(&o.bus, &o.path, PROPS, "Get", "ss", &name_body)
            } else {
                0
            });
        }
        let wanted: Vec<u32> = serials.iter().copied().filter(|&s| s != 0).collect();
        let mut replies: HashMap<u32, dbus::Res<dbus::Message>> = wanted
            .iter()
            .copied()
            .zip(self.conn.wait_all(&wanted, Instant::now() + ROUND * 2))
            .collect();
        let clip = win.rect;
        let mut elements = Vec::new();
        let mut scrollables = Vec::new();
        for ((o, r, n), s) in raw.into_iter().zip(serials.chunks(3)) {
            let Some(rect) = replies.remove(&s[0]).and_then(Result::ok).as_ref().and_then(rect_of)
            else {
                continue;
            };
            let role = r.or_else(|| {
                replies
                    .remove(&s[1])
                    .and_then(Result::ok)
                    .and_then(|m| m.arg(0).and_then(Value::u32))
            });
            let Some(role) = role else { continue };
            let name = n
                .or_else(|| {
                    replies
                        .remove(&s[2])
                        .and_then(Result::ok)
                        .and_then(|m| m.arg(0).and_then(Value::str).map(str::to_string))
                })
                .unwrap_or_default();
            let rect = rect.offset(dx, dy);
            let Some(visible) = rect.intersect(&clip) else { continue };
            if visible.w < 3 || visible.h < 3 {
                continue;
            }
            let e = Element { obj: o, role, name, rect: visible };
            if role::SCROLLABLE.contains(&role) {
                scrollables.push(e);
            } else {
                elements.push(e);
            }
        }
        // Terminals built on VTE share the text on screen: label its words,
        // rather than guessing them from a picture.
        let terminals: Vec<Obj> = scrollables
            .iter()
            .filter(|e| e.role == role::TERMINAL)
            .map(|e| e.obj.clone())
            .collect();
        for t in &terminals {
            elements.extend(self.terminal_words(t, coord, (dx, dy), clip));
        }
        Ok(Found { elements: dedupe(elements), scrollables, method, took: start.elapsed() })
    }

    /// The words on screen in a terminal, each with its box and named by
    /// itself. Words with no letter or digit in them ($, |, ->) are left
    /// out: nobody wants to click a prompt.
    fn terminal_words(
        &mut self,
        term: &Obj,
        coord: u32,
        (dx, dy): (i32, i32),
        clip: Rect,
    ) -> Vec<Element> {
        const MOST: usize = 1200;
        let mut w = Writer::new();
        w.i32(0).i32(-1);
        let text = match self.conn.call(&term.bus, &term.path, TEXT, "GetText", "ii", &w.buf, ROUND)
        {
            Ok(m) => m.arg(0).and_then(Value::str).map(str::to_string).unwrap_or_default(),
            Err(_) => return Vec::new(),
        };
        let words: Vec<(i32, i32, String)> = words_in(&text).into_iter().take(MOST).collect();
        let serials: Vec<u32> = words
            .iter()
            .map(|(start, end, _)| {
                let mut w = Writer::new();
                w.i32(*start).i32(*end).u32(coord);
                self.conn.send(&term.bus, &term.path, TEXT, "GetRangeExtents", "iiu", &w.buf)
            })
            .collect();
        let replies = self.conn.wait_all(&serials, Instant::now() + ROUND * 2);
        words
            .into_iter()
            .zip(replies)
            .filter_map(|((_, _, word), r)| {
                let rect = r.ok().as_ref().and_then(rect_of_args)?.offset(dx, dy);
                let visible = rect.intersect(&clip)?;
                (visible.w >= 3 && visible.h >= 3).then(|| Element {
                    obj: term.clone(),
                    role: 0,
                    name: word,
                    rect: visible,
                })
            })
            .collect()
    }

    /// Collection.GetMatches with a rule for "visible and clickable or
    /// scrollable".
    fn get_matches(&mut self, frame: &Obj) -> dbus::Res<Vec<Obj>> {
        const SIG: &str = "(aiia{ss}iaiiasib)uib";
        let mut roles: Vec<u32> = role::CLICKABLE.to_vec();
        roles.extend_from_slice(role::SCROLLABLE);
        let shown = [state::SHOWING, state::VISIBLE];
        let clickable = match_rule_body(&shown, &roles);
        // GTK 3 text fields have the plain "text" role; ask for the
        // editable ones separately, in the same round trip.
        let fields =
            match_rule_body(&[state::SHOWING, state::VISIBLE, state::EDITABLE], &[role::TEXT]);
        let a = self.conn.send(&frame.bus, &frame.path, COLLECTION, "GetMatches", SIG, &clickable);
        let b = self.conn.send(&frame.bus, &frame.path, COLLECTION, "GetMatches", SIG, &fields);
        let mut replies = self.conn.wait_all(&[a, b], Instant::now() + ROUND).into_iter();
        let first = match replies.next() {
            Some(Ok(m)) => m,
            Some(Err(dbus::Error::Timeout)) | None => {
                return Err(dbus::Error::Slow(format!("GetMatches on {}", frame.bus)));
            }
            Some(Err(e)) => return Err(e),
        };
        let mut out: Vec<Obj> = first
            .arg(0)
            .map(|v| v.items().iter().filter_map(Obj::parse).collect())
            .unwrap_or_default();
        if let Some(Ok(m)) = replies.next()
            && let Some(v) = m.arg(0)
        {
            for o in v.items().iter().filter_map(Obj::parse) {
                if !out.contains(&o) {
                    out.push(o);
                }
            }
        }
        Ok(out)
    }

    /// Cache.GetItems, filtered down to what's under `frame`.
    fn cached_items(&mut self, frame: &Obj) -> dbus::Res<Vec<(Obj, u32, String)>> {
        let m = self.conn.call(
            &frame.bus,
            "/org/a11y/atspi/cache",
            "org.a11y.atspi.Cache",
            "GetItems",
            "",
            &[],
            ROUND,
        )?;
        let Some(items) = m.arg(0) else { return Ok(Vec::new()) };
        // ((so) ref, (so) app, (so) parent, i index, i children, as interfaces,
        //  s name, u role, s description, au states)
        struct Item {
            obj: Obj,
            parent: Option<String>,
            name: String,
            role: u32,
            states: States,
        }
        let mut all: Vec<Item> = Vec::new();
        for it in items.items() {
            let f = it.items();
            if f.len() < 10 {
                continue;
            }
            let Some(obj) = Obj::parse(&f[0]) else { continue };
            let parent = f[2].items().get(1).and_then(Value::str).map(str::to_string);
            let words: Vec<u32> = f[9].items().iter().filter_map(Value::u32).collect();
            all.push(Item {
                obj,
                parent,
                name: f[6].str().unwrap_or_default().to_string(),
                role: f[7].u32().unwrap_or(0),
                states: States::from_words(&words),
            });
        }
        let index: HashMap<&str, usize> =
            all.iter().enumerate().map(|(i, it)| (it.obj.path.as_str(), i)).collect();
        // Which items sit under the frame (memoised walk up the parents).
        let mut under: Vec<Option<bool>> = vec![None; all.len()];
        fn is_under(
            i: usize,
            all: &[Item],
            index: &HashMap<&str, usize>,
            under: &mut [Option<bool>],
            frame: &str,
        ) -> bool {
            let mut chain = Vec::new();
            let mut cur = Some(i);
            let mut result = false;
            while let Some(c) = cur {
                if let Some(v) = under[c] {
                    result = v;
                    break;
                }
                if all[c].obj.path == frame {
                    result = true;
                    break;
                }
                chain.push(c);
                if chain.len() > 256 {
                    break;
                }
                cur = all[c].parent.as_deref().and_then(|p| index.get(p).copied());
            }
            for c in chain {
                under[c] = Some(result);
            }
            result
        }
        let mut out = Vec::new();
        for i in 0..all.len() {
            let it = &all[i];
            if !role::wanted(it.role, it.states) || !it.states.shown() {
                continue;
            }
            if is_under(i, &all, &index, &mut under, &frame.path) {
                out.push((it.obj.clone(), it.role, it.name.clone()));
            }
        }
        Ok(out)
    }

    /// Breadth-first walk, one round of calls per level. Hidden subtrees are
    /// skipped.
    fn walk(&mut self, frame: &Obj) -> dbus::Res<Vec<(Obj, u32, String)>> {
        const MAX_NODES: usize = 6000;
        const MAX_DEPTH: usize = 48;
        let deadline = Instant::now() + Duration::from_millis(1500);
        let name_body = dbus::prop_get_body(ACCESSIBLE, "Name");
        let mut out = Vec::new();
        let mut level = vec![frame.clone()];
        let mut seen = 0usize;
        for _ in 0..MAX_DEPTH {
            if level.is_empty() || Instant::now() > deadline {
                break;
            }
            let mut serials = Vec::with_capacity(level.len() * 4);
            for o in &level {
                serials.push(self.conn.send(&o.bus, &o.path, ACCESSIBLE, "GetChildren", "", &[]));
                serials.push(self.conn.send(&o.bus, &o.path, ACCESSIBLE, "GetState", "", &[]));
                serials.push(self.conn.send(&o.bus, &o.path, ACCESSIBLE, "GetRole", "", &[]));
                serials.push(self.conn.send(&o.bus, &o.path, PROPS, "Get", "ss", &name_body));
            }
            let replies = self.conn.wait_all(&serials, deadline);
            let mut next = Vec::new();
            for (o, r) in level.iter().zip(replies.chunks(4)) {
                let st = r[1].as_ref().ok().map(states_of).unwrap_or_default();
                if o != frame && !st.shown() {
                    continue;
                }
                let role =
                    r[2].as_ref().ok().and_then(|m| m.arg(0).and_then(Value::u32)).unwrap_or(0);
                if o != frame && role::wanted(role, st) {
                    let name = r[3]
                        .as_ref()
                        .ok()
                        .and_then(|m| m.arg(0).and_then(Value::str).map(str::to_string))
                        .unwrap_or_default();
                    out.push((o.clone(), role, name));
                }
                if let Ok(m) = &r[0]
                    && let Some(v) = m.arg(0)
                {
                    next.extend(v.items().iter().filter_map(Obj::parse));
                }
            }
            seen += next.len();
            if seen > MAX_NODES {
                next.truncate(MAX_NODES.saturating_sub(seen - next.len()));
            }
            level = next;
        }
        Ok(out)
    }
}

fn unsupported(e: &str) -> bool {
    e.contains("UnknownMethod")
        || e.contains("UnknownInterface")
        || e.contains("UnknownObject")
        || e.contains("No such")
        || e.contains("NotSupported")
}

fn states_of(m: &dbus::Message) -> States {
    let words: Vec<u32> =
        m.arg(0).map(|v| v.items().iter().filter_map(Value::u32).collect()).unwrap_or_default();
    States::from_words(&words)
}

fn rect_of(m: &dbus::Message) -> Option<Rect> {
    let r = rect_of_any(m)?;
    // Apps report -1s (or huge values) for things that aren't laid out.
    (r.w > 0 && r.h > 0 && r.w < 1 << 15 && r.h < 1 << 15 && r.x > -(1 << 15) && r.y > -(1 << 15))
        .then_some(r)
}

/// Any rectangle at all, including the negative offsets of a window frame.
fn rect_of_any(m: &dbus::Message) -> Option<Rect> {
    let f = m.arg(0)?.items();
    Some(Rect::new(f.first()?.i32()?, f.get(1)?.i32()?, f.get(2)?.i32()?, f.get(3)?.i32()?))
}

/// A rectangle given as four separate numbers (Text.GetRangeExtents),
/// rather than one group of four.
fn rect_of_args(m: &dbus::Message) -> Option<Rect> {
    let n = |i: usize| m.arg(i).and_then(Value::i32);
    let r = Rect::new(n(0)?, n(1)?, n(2)?, n(3)?);
    (r.w > 0 && r.h > 0 && r.w < 1 << 15 && r.h < 1 << 15).then_some(r)
}

/// The body of `Collection.GetMatches(rule, sortby, count, traverse)`.
fn match_rule_body(states: &[u32], roles: &[u32]) -> Vec<u8> {
    const ALL: i32 = 1;
    const ANY: i32 = 2;
    const NONE: i32 = 3;
    const CANONICAL: u32 = 1;
    let mut w = Writer::new();
    w.begin_struct();
    let st = state::words(states);
    w.array(4, |w| {
        w.i32(st[0]).i32(st[1]);
    });
    w.i32(ALL);
    w.array(8, |_| {});
    w.i32(NONE);
    let rb = role::bitset(roles);
    w.array(4, |w| {
        for v in rb {
            w.i32(v);
        }
    });
    w.i32(ANY);
    w.array(4, |_| {});
    w.i32(NONE);
    w.bool(false);
    w.u32(CANONICAL).i32(0).bool(true);
    w.buf
}

/// The words in `text`: runs of characters without spaces that have a
/// letter or digit in them, with their start and end, counted in
/// characters.
fn words_in(text: &str) -> Vec<(i32, i32, String)> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut start = 0;
    for (i, c) in text.chars().chain(std::iter::once(' ')).enumerate() {
        if c.is_whitespace() {
            if word.chars().any(char::is_alphanumeric) {
                out.push((start as i32, i as i32, std::mem::take(&mut word)));
            }
            word.clear();
        } else {
            if word.is_empty() {
                start = i;
            }
            word.push(c);
        }
    }
    out
}

/// Drops a container when a child covers almost all of it (a list item
/// wrapping a link, a cell wrapping a button): one label is enough.
///
/// A drop-down you can also type into is the exception: the text box fills
/// most of it, but the arrow beside it opens the list, and apps don't
/// report the arrow on its own. The drop-down stays, cut down to the part
/// the text box leaves (the arrow), so each gets a label.
pub fn dedupe(mut els: Vec<Element>) -> Vec<Element> {
    let n = els.len();
    let mut drop = vec![false; n];
    let mut arrows: Vec<(usize, Rect)> = Vec::new();
    // Sort by area so containers come after what they contain.
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by_key(|&i| els[i].rect.area());
    for (a_pos, &a) in order.iter().enumerate() {
        if drop[a] {
            continue;
        }
        for &b in &order[a_pos + 1..] {
            if drop[b] {
                continue;
            }
            let (small, big) = (&els[a].rect, &els[b].rect);
            if big.area() > small.area() * 2 {
                break;
            }
            let Some(i) = small.intersect(big) else { continue };
            // Nearly the same box.
            if i.area() * 10 >= big.area() * 8 {
                if els[b].role == role::COMBO_BOX
                    && role::is_text_input(els[a].role)
                    && let Some(arrow) = beside(big, small)
                {
                    arrows.push((b, arrow));
                } else {
                    drop[b] = true;
                }
            }
        }
    }
    for (b, arrow) in arrows {
        els[b].rect = arrow;
    }
    let mut i = 0;
    els.retain(|_| {
        let keep = !drop[i];
        i += 1;
        keep
    });
    els
}

/// The part of `outer` to the right (or left) of `inner`, if it's wide
/// enough to be a button.
fn beside(outer: &Rect, inner: &Rect) -> Option<Rect> {
    let right = outer.right() - inner.right();
    let left = inner.x - outer.x;
    if right >= 8 && right >= left {
        Some(Rect::new(inner.right(), outer.y, right, outer.h))
    } else if left >= 8 {
        Some(Rect::new(outer.x, outer.y, left, outer.h))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dbus::wire::Reader;

    fn el(x: i32, y: i32, w: i32, h: i32) -> Element {
        Element {
            obj: Obj { bus: ":1.1".into(), path: format!("/{x}/{y}/{w}") },
            role: role::PUSH_BUTTON,
            name: String::new(),
            rect: Rect::new(x, y, w, h),
        }
    }

    #[test]
    fn match_rule_matches_libatspi() {
        let body = match_rule_body(&[state::SHOWING, state::VISIBLE], &[role::PUSH_BUTTON]);
        let v = Reader::new(&body, 0).read_all("(aiia{ss}iaiiasib)uib").unwrap();
        let rule = v[0].items();
        assert_eq!(rule[0].items(), &[Value::I32(1107296256), Value::I32(0)]);
        assert_eq!(rule[1], Value::I32(1));
        assert_eq!(rule[4].items().len(), 5);
        assert_eq!(rule[5], Value::I32(2));
        assert_eq!(v[1], Value::U32(1));
        assert_eq!(v[2], Value::I32(0));
        assert_eq!(v[3], Value::Bool(true));
    }

    #[test]
    fn role_words_match_a_libatspi_capture() {
        // Captured from libatspi with dbus-monitor for this list of roles.
        let roles = [43, 62, 7, 44, 88, 35, 37, 11, 79, 32, 91, 33, 40, 52, 51, 56, 8, 45, 63];
        assert_eq!(role::bitset(&roles), [2432, -1055377109, 151027712, 0, 0]);
    }

    #[test]
    fn dedupe_drops_wrappers_only() {
        let els = vec![
            el(0, 0, 100, 20), // list item
            el(1, 1, 98, 18),  // link filling it
            el(0, 30, 300, 40),
            el(5, 35, 30, 30), // small button inside a big row: both stay
        ];
        let out = dedupe(els);
        let rects: Vec<Rect> = out.iter().map(|e| e.rect).collect();
        assert_eq!(
            rects,
            [Rect::new(1, 1, 98, 18), Rect::new(0, 30, 300, 40), Rect::new(5, 35, 30, 30)]
        );
    }

    #[test]
    fn a_drop_down_you_can_type_into_keeps_its_arrow() {
        let mut combo = el(576, 312, 250, 34);
        combo.role = role::COMBO_BOX;
        let mut entry = el(576, 312, 214, 34);
        entry.role = role::TEXT;
        let out = dedupe(vec![combo, entry]);
        let rects: Vec<(u32, Rect)> = out.iter().map(|e| (e.role, e.rect)).collect();
        assert_eq!(
            rects,
            [
                (role::COMBO_BOX, Rect::new(790, 312, 36, 34)),
                (role::TEXT, Rect::new(576, 312, 214, 34))
            ]
        );
        // A text box that fills it all leaves nothing to click: one label.
        let mut combo = el(0, 0, 200, 30);
        combo.role = role::COMBO_BOX;
        let mut entry = el(0, 0, 196, 30);
        entry.role = role::TEXT;
        assert_eq!(dedupe(vec![combo, entry]).len(), 1);
    }

    #[test]
    fn terminal_words_are_counted_in_characters() {
        let w = words_in("$ ls\nCargo.toml  héllo |  -> src\n");
        let got: Vec<(i32, i32, &str)> = w.iter().map(|(a, b, s)| (*a, *b, s.as_str())).collect();
        assert_eq!(got, [(2, 4, "ls"), (5, 15, "Cargo.toml"), (17, 22, "héllo"), (29, 32, "src")]);
    }

    #[test]
    fn addresses() {
        assert!(usable_address("unix:path=/tmp/dbus-abc,guid=1"));
        assert!(usable_address("unix:abstract=/tmp/dbus-x"));
        assert!(!usable_address("unix:abstract="));
        assert!(!usable_address(""));
    }

    #[test]
    fn rects() {
        let a = Rect::new(0, 0, 10, 10);
        assert_eq!(a.intersect(&Rect::new(5, 5, 10, 10)), Some(Rect::new(5, 5, 5, 5)));
        assert_eq!(a.intersect(&Rect::new(10, 0, 5, 5)), None);
        assert!(a.contains(&Rect::new(2, 2, 3, 3)));
    }
}
