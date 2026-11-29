//! Thin helpers over an x11rb connection shared by the overlay, tray and UI.

pub mod hyper;
pub mod input;
pub mod keys;
pub mod overlay;
pub mod surface;
pub mod tray;

use std::error::Error;

use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::render::{self, ConnectionExt as _, PictType, Pictformat};
use x11rb::protocol::xfixes::ConnectionExt as _;
use x11rb::protocol::xproto::*;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::a11y::Rect;

pub type Res<T> = Result<T, Box<dyn Error>>;

x11rb::atom_manager! {
    pub Atoms: AtomsCookie {
        WM_PROTOCOLS,
        WM_DELETE_WINDOW,
        WM_STATE,
        UTF8_STRING,
        _NET_WM_NAME,
        _NET_WM_PID,
        _NET_WM_ICON,
        _NET_WM_WINDOW_TYPE,
        _NET_WM_WINDOW_TYPE_DIALOG,
        _NET_WM_WINDOW_TYPE_NOTIFICATION,
        _NET_WM_WINDOW_TYPE_POPUP_MENU,
        _NET_WM_WINDOW_TYPE_DOCK,
        _NET_WM_STATE,
        _NET_WM_STATE_ABOVE,
        _NET_WM_STATE_STICKY,
        _NET_WM_STATE_SKIP_TASKBAR,
        _NET_WM_STATE_SKIP_PAGER,
        _NET_WM_STATE_FULLSCREEN,
        _NET_WM_STATE_HIDDEN,
        _NET_ACTIVE_WINDOW,
        _NET_CLIENT_LIST,
        _NET_CLIENT_LIST_STACKING,
        _NET_WM_BYPASS_COMPOSITOR,
        _COMPTON_SHADOW,
        _MOTIF_WM_HINTS,
        _NET_SYSTEM_TRAY_OPCODE,
        _NET_SYSTEM_TRAY_VISUAL,
        _XEMBED_INFO,
        RESOURCE_MANAGER,
        AT_SPI_BUS,
        I3_SOCKET_PATH,
        _NET_WM_DESKTOP,
        _NET_DESKTOP_NAMES,
        _NET_CURRENT_DESKTOP,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Monitor {
    /// The output (eDP-1, HDMI-1…), which changes with the port.
    pub name: String,
    /// What the monitor calls itself ("LG HDR 4K"), the same on any port.
    pub id: String,
    pub x: i16,
    pub y: i16,
    pub w: u16,
    pub h: u16,
    pub primary: bool,
}

impl Monitor {
    pub fn rect(&self) -> Rect {
        Rect::new(self.x as i32, self.y as i32, self.w as i32, self.h as i32)
    }
}

pub struct Xc {
    pub conn: RustConnection,
    pub root: Window,
    pub root_visual: Visualid,
    pub root_depth: u8,
    pub atoms: Atoms,
    /// 32-bit TrueColor visual for translucent windows.
    pub argb_visual: Visualid,
    pub argb_colormap: Colormap,
    pub argb_format: Pictformat,
    pub formats: render::QueryPictFormatsReply,
    /// `_NET_WM_CM_Sn`: owned while a compositing manager runs.
    pub cm_selection: Atom,
    /// `_NET_SYSTEM_TRAY_Sn`: owned by the system tray (i3bar, polybar, …).
    pub tray_selection: Atom,
    pub image_lsb_first: bool,
    max_request_bytes: usize,
}

impl Xc {
    pub fn connect() -> Res<Xc> {
        let (conn, screen_num) = x11rb::connect(None)?;
        let screen = conn.setup().roots[screen_num].clone();
        let image_lsb_first = conn.setup().image_byte_order == ImageOrder::LSB_FIRST;
        let atoms = Atoms::new(&conn)?.reply()?;
        let cm_selection = intern(&conn, &format!("_NET_WM_CM_S{screen_num}"))?;
        let tray_selection = intern(&conn, &format!("_NET_SYSTEM_TRAY_S{screen_num}"))?;

        conn.xfixes_query_version(5, 0)?.reply()?;
        conn.render_query_version(0, 11)?.reply()?;
        conn.randr_query_version(1, 5)?.reply()?;

        let argb_visual = screen
            .allowed_depths
            .iter()
            .filter(|d| d.depth == 32)
            .flat_map(|d| d.visuals.iter())
            .find(|v| v.class == VisualClass::TRUE_COLOR)
            .map(|v| v.visual_id)
            .ok_or("the X server offers no 32-bit TrueColor visual")?;
        let argb_colormap = conn.generate_id()?;
        conn.create_colormap(ColormapAlloc::NONE, argb_colormap, screen.root, argb_visual)?;

        let formats = conn.render_query_pict_formats()?.reply()?;
        let argb_format = formats
            .formats
            .iter()
            .find(|f| {
                f.type_ == PictType::DIRECT
                    && f.depth == 32
                    && f.direct.alpha_mask == 0xff
                    && f.direct.alpha_shift == 24
                    && f.direct.red_shift == 16
            })
            .map(|f| f.id)
            .ok_or("no ARGB32 picture format")?;

        let max_request_bytes = conn.maximum_request_bytes();
        Ok(Xc {
            root: screen.root,
            root_visual: screen.root_visual,
            root_depth: screen.root_depth,
            conn,
            atoms,
            argb_visual,
            argb_colormap,
            argb_format,
            formats,
            cm_selection,
            tray_selection,
            image_lsb_first,
            max_request_bytes,
        })
    }

    /// Picture format matching a visual.
    pub fn visual_format(&self, visual: Visualid) -> Option<Pictformat> {
        self.formats
            .screens
            .iter()
            .flat_map(|s| s.depths.iter())
            .flat_map(|d| d.visuals.iter())
            .find(|v| v.visual == visual)
            .map(|v| v.format)
    }

    pub fn compositor_running(&self) -> bool {
        self.conn
            .get_selection_owner(self.cm_selection)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some_and(|r| r.owner != x11rb::NONE)
    }

    pub fn set_title(&self, win: Window, title: &str) -> Res<()> {
        self.conn.change_property8(
            PropMode::REPLACE,
            win,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            title.as_bytes(),
        )?;
        self.conn.change_property8(
            PropMode::REPLACE,
            win,
            self.atoms._NET_WM_NAME,
            self.atoms.UTF8_STRING,
            title.as_bytes(),
        )?;
        Ok(())
    }

    pub fn set_class(&self, win: Window, instance: &str, class: &str) -> Res<()> {
        let v = format!("{instance}\0{class}\0");
        self.conn.change_property8(
            PropMode::REPLACE,
            win,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            v.as_bytes(),
        )?;
        self.conn.change_property32(
            PropMode::REPLACE,
            win,
            self.atoms._NET_WM_PID,
            AtomEnum::CARDINAL,
            &[std::process::id()],
        )?;
        Ok(())
    }

    pub fn set_atoms(&self, win: Window, prop: Atom, values: &[Atom]) -> Res<()> {
        self.conn.change_property32(PropMode::REPLACE, win, prop, AtomEnum::ATOM, values)?;
        Ok(())
    }

    /// Uploads premultiplied BGRA pixels, split into requests the server accepts.
    #[allow(clippy::too_many_arguments)]
    pub fn put_bgra(
        &self,
        drawable: Drawable,
        gc: Gcontext,
        x: i16,
        y: i16,
        w: u16,
        h: u16,
        data: &[u8],
    ) -> Res<()> {
        let stride = w as usize * 4;
        if stride == 0 || h == 0 {
            return Ok(());
        }
        let rows_per = ((self.max_request_bytes.saturating_sub(64)) / stride).clamp(1, h as usize);
        let mut row = 0usize;
        while row < h as usize {
            let n = rows_per.min(h as usize - row);
            let chunk = &data[row * stride..(row + n) * stride];
            let swapped;
            let bytes = if self.image_lsb_first {
                chunk
            } else {
                swapped = chunk
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|p| [p[3], p[2], p[1], p[0]])
                    .collect::<Vec<u8>>();
                &swapped
            };
            self.conn.put_image(
                ImageFormat::Z_PIXMAP,
                drawable,
                gc,
                w,
                n as u16,
                x,
                y + row as i16,
                0,
                32,
                bytes,
            )?;
            row += n;
        }
        Ok(())
    }

    pub fn get_window_prop(&self, win: Window, prop: Atom) -> Option<Window> {
        let r =
            self.conn.get_property(false, win, prop, AtomEnum::WINDOW, 0, 1).ok()?.reply().ok()?;
        r.value32().and_then(|mut v| v.next()).filter(|&w| w != 0)
    }

    pub fn active_window(&self) -> Option<Window> {
        self.get_window_prop(self.root, self.atoms._NET_ACTIVE_WINDOW)
    }

    /// `(instance, class)` from WM_CLASS.
    pub fn wm_class(&self, win: Window) -> Option<(String, String)> {
        let r = self
            .conn
            .get_property(false, win, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)
            .ok()?
            .reply()
            .ok()?;
        let mut parts = r.value.split(|&b| b == 0).map(|s| String::from_utf8_lossy(s).into_owned());
        let instance = parts.next().unwrap_or_default();
        let class = parts.next().unwrap_or_default();
        (!instance.is_empty() || !class.is_empty()).then_some((instance, class))
    }

    pub fn pid(&self, win: Window) -> Option<u32> {
        let r = self
            .conn
            .get_property(false, win, self.atoms._NET_WM_PID, AtomEnum::CARDINAL, 0, 1)
            .ok()?
            .reply()
            .ok()?;
        r.value32().and_then(|mut v| v.next()).filter(|&p| p != 0)
    }

    /// `_NET_WM_NAME`, or `WM_NAME` for old programs.
    pub fn title(&self, win: Window) -> String {
        let get = |prop: Atom, ty: Atom| {
            self.conn
                .get_property(false, win, prop, ty, 0, 1024)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|r| String::from_utf8_lossy(&r.value).into_owned())
                .filter(|s| !s.is_empty())
        };
        get(self.atoms._NET_WM_NAME, self.atoms.UTF8_STRING)
            .or_else(|| get(AtomEnum::WM_NAME.into(), AtomEnum::STRING.into()))
            .unwrap_or_default()
    }

    /// Where a window's content is on screen, if it's mapped.
    pub fn window_rect(&self, win: Window) -> Option<Rect> {
        let attrs = self.conn.get_window_attributes(win).ok()?;
        let geom = self.conn.get_geometry(win).ok()?;
        let pos = self.conn.translate_coordinates(win, self.root, 0, 0).ok()?;
        if attrs.reply().ok()?.map_state != MapState::VIEWABLE {
            return None;
        }
        let (g, p) = (geom.reply().ok()?, pos.reply().ok()?);
        Some(Rect::new(p.dst_x as i32, p.dst_y as i32, g.width as i32, g.height as i32))
    }

    /// Every window the window manager manages (`_NET_CLIENT_LIST`).
    pub fn clients(&self) -> Vec<Window> {
        self.conn
            .get_property(false, self.root, self.atoms._NET_CLIENT_LIST, AtomEnum::WINDOW, 0, 4096)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().map(Iterator::collect))
            .unwrap_or_default()
    }

    /// i3's IPC socket, from the root window.
    pub fn i3_socket(&self) -> Option<String> {
        let r = self
            .conn
            .get_property(false, self.root, self.atoms.I3_SOCKET_PATH, AtomEnum::ANY, 0, 1024)
            .ok()?
            .reply()
            .ok()?;
        let s = String::from_utf8_lossy(&r.value).trim_end_matches('\0').to_string();
        (!s.is_empty()).then_some(s)
    }

    /// The raw `_NET_WM_ICON` value of a window.
    pub fn icon_data(&self, win: Window) -> Vec<u32> {
        self.conn
            .get_property(false, win, self.atoms._NET_WM_ICON, AtomEnum::CARDINAL, 0, 1 << 20)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().map(Iterator::collect))
            .unwrap_or_default()
    }

    /// Asks the window manager to switch to a window (EWMH).
    pub fn activate(&self, win: Window) -> Res<()> {
        let msg = ClientMessageEvent::new(
            32,
            win,
            self.atoms._NET_ACTIVE_WINDOW,
            [2, x11rb::CURRENT_TIME, 0, 0, 0],
        );
        self.conn.send_event(
            false,
            self.root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            msg,
        )?;
        self.conn.flush()?;
        Ok(())
    }

    /// The name of the desktop (workspace) a window is on (EWMH).
    pub fn desktop_name(&self, win: Window) -> String {
        let idx = self
            .conn
            .get_property(false, win, self.atoms._NET_WM_DESKTOP, AtomEnum::CARDINAL, 0, 1)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().and_then(|mut v| v.next()));
        let Some(idx) = idx else { return String::new() };
        let names = self
            .conn
            .get_property(
                false,
                self.root,
                self.atoms._NET_DESKTOP_NAMES,
                self.atoms.UTF8_STRING,
                0,
                4096,
            )
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.value)
            .unwrap_or_default();
        names
            .split(|&b| b == 0)
            .nth(idx as usize)
            .map(|n| String::from_utf8_lossy(n).into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| (idx + 1).to_string())
    }

    /// The `AT_SPI_BUS` property at-spi-bus-launcher puts on the root window.
    pub fn at_spi_bus(&self) -> Option<String> {
        let r = self
            .conn
            .get_property(false, self.root, self.atoms.AT_SPI_BUS, AtomEnum::ANY, 0, 1024)
            .ok()?
            .reply()
            .ok()?;
        let s = String::from_utf8_lossy(&r.value).trim_end_matches('\0').to_string();
        (!s.is_empty()).then_some(s)
    }

    /// `Xft.dpi` from the RESOURCE_MANAGER string, if set.
    pub fn xft_dpi(&self) -> Option<f32> {
        let r = self
            .conn
            .get_property(
                false,
                self.root,
                self.atoms.RESOURCE_MANAGER,
                AtomEnum::STRING,
                0,
                1 << 16,
            )
            .ok()?
            .reply()
            .ok()?;
        let text = String::from_utf8_lossy(&r.value);
        text.lines()
            .filter_map(|l| l.split_once(':'))
            .find(|(k, _)| k.trim() == "Xft.dpi")
            .and_then(|(_, v)| v.trim().parse::<f32>().ok())
    }

    pub fn monitors(&self) -> Vec<Monitor> {
        // For tests: Xvfb has one monitor, so pretend, like i3's
        // fake-outputs. NAME=WxH+X+Y, comma-separated.
        if let Some(fake) =
            std::env::var("HOMING_FAKE_MONITORS").ok().and_then(|v| fake_monitors(&v))
        {
            return fake;
        }
        let Some(reply) =
            self.conn.randr_get_monitors(self.root, true).ok().and_then(|c| c.reply().ok())
        else {
            return self.root_monitor();
        };
        let mut out = Vec::new();
        for (i, m) in reply.monitors.iter().enumerate() {
            let name = self
                .conn
                .get_atom_name(m.name)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|r| String::from_utf8_lossy(&r.name).into_owned())
                .unwrap_or_else(|| format!("monitor-{i}"));
            let edid = m.outputs.first().and_then(|&o| self.edid(o)).unwrap_or_default();
            let id = monitor_id(&name, &edid);
            out.push(Monitor {
                name,
                id,
                x: m.x,
                y: m.y,
                w: m.width,
                h: m.height,
                primary: m.primary,
            });
        }
        if out.is_empty() {
            return self.root_monitor();
        }
        let mut out = distinct_monitors(out);
        // Two of the same model: tell them apart by port.
        for i in 0..out.len() {
            if out.iter().filter(|m| m.id == out[i].id).count() > 1 {
                out[i].id = format!("{} ({})", out[i].id, out[i].name);
            }
        }
        out
    }

    /// The EDID block an output's monitor sent, if any.
    fn edid(&self, output: u32) -> Option<Vec<u8>> {
        let atom = self.conn.intern_atom(true, b"EDID").ok()?.reply().ok()?.atom;
        if atom == 0 {
            return None;
        }
        let r = self
            .conn
            .randr_get_output_property(output, atom, AtomEnum::ANY, 0, 64, false, false)
            .ok()?
            .reply()
            .ok()?;
        (r.data.len() >= 128).then_some(r.data)
    }

    /// No RandR monitors (e.g. some Xvfb setups): the root window is one display.
    fn root_monitor(&self) -> Vec<Monitor> {
        match self.conn.get_geometry(self.root).map(|c| c.reply()) {
            Ok(Ok(g)) => vec![Monitor {
                name: "screen".into(),
                id: "screen".into(),
                x: 0,
                y: 0,
                w: g.width,
                h: g.height,
                primary: true,
            }],
            _ => Vec::new(),
        }
    }

    pub fn pointer(&self) -> (i16, i16) {
        self.conn
            .query_pointer(self.root)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| (r.root_x, r.root_y))
            .unwrap_or((0, 0))
    }

    /// A picture of part of the screen, as 32-bit pixels in the server's
    /// byte order. Returns (pixels, width, height).
    pub fn capture(&self, r: Rect) -> Option<(Vec<u8>, usize, usize)> {
        if self.root_depth != 24 && self.root_depth != 32 {
            return None;
        }
        let screen = self.window_rect(self.root)?;
        let r = r.intersect(&screen)?;
        let img = self
            .conn
            .get_image(
                ImageFormat::Z_PIXMAP,
                self.root,
                r.x as i16,
                r.y as i16,
                r.w as u16,
                r.h as u16,
                !0,
            )
            .ok()?
            .reply()
            .ok()?;
        let (w, h) = (r.w as usize, r.h as usize);
        (img.data.len() >= w * h * 4).then_some((img.data, w, h))
    }

    /// A picture of a window's own contents rather than of the screen
    /// where it is. A see-through window's background comes out as its own
    /// flat colour instead of whatever shows through it (and, with a
    /// compositor, windows on top of it don't get in the way).
    pub fn capture_window(&self, win: Window) -> Option<(Vec<u8>, usize, usize)> {
        let g = self.conn.get_geometry(win).ok()?.reply().ok()?;
        if g.depth != 24 && g.depth != 32 {
            return None;
        }
        let img = self
            .conn
            .get_image(ImageFormat::Z_PIXMAP, win, 0, 0, g.width, g.height, !0)
            .ok()?
            .reply()
            .ok()?;
        let (w, h) = (g.width as usize, g.height as usize);
        (img.data.len() >= w * h * 4).then_some((img.data, w, h))
    }

    /// Where the system tray icons are (i3bar, polybar…): mapped windows a
    /// few levels below the root that carry `_XEMBED_INFO`.
    pub fn tray_icons(&self) -> Vec<Rect> {
        let mut out = Vec::new();
        let mut level = vec![self.root];
        for _ in 0..4 {
            let trees: Vec<_> = level.iter().map(|&w| self.conn.query_tree(w).ok()).collect();
            let mut next = Vec::new();
            for t in trees.into_iter().flatten() {
                if let Ok(r) = t.reply() {
                    next.extend(r.children);
                }
            }
            if next.is_empty() {
                break;
            }
            let props: Vec<_> = next
                .iter()
                .map(|&w| {
                    self.conn
                        .get_property(false, w, self.atoms._XEMBED_INFO, AtomEnum::ANY, 0, 2)
                        .ok()
                })
                .collect();
            for (&w, p) in next.iter().zip(props) {
                let embedded = p
                    .and_then(|c| c.reply().ok())
                    .is_some_and(|r| r.format == 32 && !r.value.is_empty());
                if embedded
                    && self.wm_class(w).is_none_or(|(_, c)| !c.eq_ignore_ascii_case("homing"))
                    && let Some(rect) = self.window_rect(w)
                    && rect.w > 4
                    && rect.h > 4
                {
                    out.push(rect);
                }
            }
            level = next;
        }
        out
    }

    /// Asks for raw key and button events from every keyboard and mouse, for
    /// tap shortcuts and for noticing clicks. Returns the ids of the XTEST
    /// devices, whose events are Homing's own.
    pub fn raw_input(&self) -> Vec<u16> {
        use x11rb::protocol::xinput::{self, ConnectionExt as _};
        let ok =
            self.conn.xinput_xi_query_version(2, 2).ok().and_then(|c| c.reply().ok()).is_some();
        if !ok {
            return Vec::new();
        }
        let mask = xinput::XIEventMask::RAW_KEY_PRESS
            | xinput::XIEventMask::RAW_KEY_RELEASE
            | xinput::XIEventMask::RAW_BUTTON_PRESS;
        let _ = self.conn.xinput_xi_select_events(
            self.root,
            &[xinput::EventMask { deviceid: xinput::Device::ALL_MASTER.into(), mask: vec![mask] }],
        );
        self.conn
            .xinput_xi_query_device(xinput::Device::ALL)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| {
                r.infos
                    .into_iter()
                    .filter(|d| String::from_utf8_lossy(&d.name).contains("XTEST"))
                    .map(|d| d.deviceid)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Asks XKB to report a held key as presses followed by one release,
    /// rather than a release/press pair for every repeat.
    pub fn detectable_autorepeat(&self) {
        use x11rb::protocol::xkb::{self, ConnectionExt as _};
        let ok = self
            .conn
            .xkb_use_extension(1, 0)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some_and(|r| r.supported);
        if !ok {
            return;
        }
        let flag = xkb::PerClientFlag::DETECTABLE_AUTO_REPEAT;
        let _ = self
            .conn
            .xkb_per_client_flags(
                xkb::ID::USE_CORE_KBD.into(),
                flag,
                flag,
                0u32.into(),
                0u32.into(),
                0u32.into(),
            )
            .map(|c| c.reply());
    }

    pub fn watch_selection(&self, selection: Atom) -> Res<()> {
        use x11rb::protocol::xfixes::SelectionEventMask as M;
        self.conn.xfixes_select_selection_input(
            self.root,
            selection,
            M::SET_SELECTION_OWNER | M::SELECTION_WINDOW_DESTROY | M::SELECTION_CLIENT_CLOSE,
        )?;
        Ok(())
    }
}

/// The monitor a point is on (or the closest one).
pub fn monitor_at(monitors: &[Monitor], x: i32, y: i32) -> Option<&Monitor> {
    monitor_index(monitors, x, y).map(|i| &monitors[i])
}

/// Which of `monitors` a point is on (or the closest one).
pub fn monitor_index(monitors: &[Monitor], x: i32, y: i32) -> Option<usize> {
    monitors.iter().position(|m| m.rect().contains_point(x, y)).or_else(|| {
        (0..monitors.len()).min_by_key(|&i| {
            let r = monitors[i].rect();
            let dx = (r.cx() - x).abs() as i64;
            let dy = (r.cy() - y).abs() as i64;
            dx * dx + dy * dy
        })
    })
}

fn fake_monitors(spec: &str) -> Option<Vec<Monitor>> {
    let out: Vec<Monitor> = spec
        .split(',')
        .filter_map(|m| {
            let (name, geo) = m.trim().split_once('=')?;
            let (size, pos) = geo.split_once('+')?;
            let (w, h) = size.split_once('x')?;
            let (x, y) = pos.split_once('+')?;
            Some(Monitor {
                name: name.into(),
                id: name.into(),
                x: x.parse().ok()?,
                y: y.parse().ok()?,
                w: w.parse().ok()?,
                h: h.parse().ok()?,
                primary: false,
            })
        })
        .collect();
    (!out.is_empty()).then_some(out)
}

/// A name for a monitor that stays the same whichever port it's on: the
/// built-in screen is "Built-in screen", others use the name in their EDID
/// ("LG HDR 4K"), or the maker and model code, or else the port.
fn monitor_id(output: &str, edid: &[u8]) -> String {
    let built_in = ["eDP", "LVDS", "DSI"].iter().any(|p| output.starts_with(p));
    if built_in {
        return "Built-in screen".into();
    }
    if edid.len() < 128 || edid[..8] != [0, 255, 255, 255, 255, 255, 255, 0] {
        return output.to_string();
    }
    // Display descriptors: 0xFC holds the monitor's name.
    for d in edid[54..126].chunks(18) {
        if d[..3] == [0, 0, 0] && d[3] == 0xfc {
            let name: String = d[5..18]
                .iter()
                .take_while(|&&b| b != b'\n')
                .map(|&b| b as char)
                .filter(|c| c.is_ascii_graphic() || *c == ' ')
                .collect();
            let name = name.trim();
            if !name.is_empty() {
                return name.to_string();
            }
        }
    }
    let m = u16::from_be_bytes([edid[8], edid[9]]);
    let letter = |shift: u16| (b'A' - 1 + ((m >> shift) & 31) as u8) as char;
    let product = u16::from_le_bytes([edid[10], edid[11]]);
    format!("{}{}{} {product:04X}", letter(10), letter(5), letter(0))
}

/// Drops monitors that lie entirely inside another one (mirrored outputs,
/// virtual monitors), so no part of the screen gets two overlays.
fn distinct_monitors(monitors: Vec<Monitor>) -> Vec<Monitor> {
    let mut keep: Vec<Monitor> = Vec::new();
    let mut sorted = monitors;
    sorted.sort_by_key(|m| (std::cmp::Reverse(m.w as u32 * m.h as u32), !m.primary));
    for m in sorted {
        if !keep.iter().any(|k| k.rect().contains(&m.rect())) {
            keep.push(m);
        }
    }
    keep.sort_by_key(|m| (m.x, m.y));
    keep
}

fn intern(conn: &RustConnection, name: &str) -> Res<Atom> {
    Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(name: &str, x: i16, y: i16, w: u16, h: u16, primary: bool) -> Monitor {
        Monitor { name: name.into(), id: name.into(), x, y, w, h, primary }
    }

    #[test]
    fn monitors_are_known_by_their_own_name() {
        let mut edid = vec![0u8; 128];
        edid[..8].copy_from_slice(&[0, 255, 255, 255, 255, 255, 255, 0]);
        // "GSM" (LG), product 0x5B09.
        edid[8..10].copy_from_slice(&0x1e6du16.to_be_bytes());
        edid[10..12].copy_from_slice(&0x5b09u16.to_le_bytes());
        assert_eq!(monitor_id("HDMI-1", &edid), "GSM 5B09");
        let d = 72;
        edid[d + 3] = 0xfc;
        edid[d + 5..d + 15].copy_from_slice(b"LG HDR 4K\n");
        assert_eq!(monitor_id("DP-2", &edid), "LG HDR 4K");
        assert_eq!(monitor_id("eDP-1", &edid), "Built-in screen");
        assert_eq!(monitor_id("screen", &[]), "screen");
    }

    #[test]
    fn mirrored_monitors_keep_the_primary() {
        let m = vec![mon("HDMI-1", 0, 0, 1920, 1080, false), mon("eDP-1", 0, 0, 1920, 1080, true)];
        let out = distinct_monitors(m);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].name, "eDP-1");
    }

    #[test]
    fn points_find_their_monitor() {
        let m = vec![mon("L", 0, 0, 1920, 1080, true), mon("R", 1920, 0, 2560, 1440, false)];
        assert_eq!(monitor_at(&m, 2000, 10).unwrap().name, "R");
        assert_eq!(monitor_at(&m, 10, 10).unwrap().name, "L");
        // Off every screen: the nearest one.
        assert_eq!(monitor_at(&m, 5000, 1300).unwrap().name, "R");
    }
}
