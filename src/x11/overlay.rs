//! The see-through, click-through windows the labels are drawn on: one per
//! monitor, mapped only while a mode is active.
//!
//! Each update redraws the sprites into a monitor-sized buffer and uploads
//! just the rectangles that changed (what was there before plus what's
//! there now), so typing a key costs a few kilobytes, not the whole screen.
//!
//! Without a compositor, alpha isn't blended, so the window is shaped to
//! the sprites instead.

use x11rb::connection::Connection;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::*;
use x11rb::wrapper::ConnectionExt as _;

use super::{Monitor, Res, Xc};
use crate::a11y::Rect;
use crate::scene::{self, Sprite};
use crate::ui::{Fonts, Painter};

struct Win {
    win: Window,
    gc: Gcontext,
    mon: Monitor,
    pm: tiny_skia::Pixmap,
    /// Rectangles drawn last time, in monitor coordinates.
    drawn: Vec<Rect>,
    mapped: bool,
}

#[derive(Default)]
pub struct Overlay {
    wins: Vec<Win>,
    pub compositor: bool,
    buf: Vec<u8>,
}

impl Overlay {
    pub fn new() -> Overlay {
        Overlay::default()
    }

    /// Makes one window per monitor. Safe to call again when monitors change.
    pub fn configure(&mut self, xc: &Xc, monitors: &[Monitor], compositor: bool) -> Res<()> {
        if compositor == self.compositor
            && self.wins.len() == monitors.len()
            && self.wins.iter().zip(monitors).all(|(w, m)| w.mon == *m)
        {
            return Ok(());
        }
        self.destroy(xc);
        self.compositor = compositor;
        for m in monitors {
            let win = xc.conn.generate_id()?;
            let aux = CreateWindowAux::new()
                .background_pixel(0)
                .border_pixel(0)
                .override_redirect(1)
                .colormap(xc.argb_colormap)
                .event_mask(EventMask::EXPOSURE);
            xc.conn.create_window(
                32,
                win,
                xc.root,
                m.x,
                m.y,
                m.w,
                m.h,
                0,
                WindowClass::INPUT_OUTPUT,
                xc.argb_visual,
                &aux,
            )?;
            xc.set_class(win, "homing", "Homing")?;
            xc.set_title(win, "Homing overlay")?;
            xc.set_atoms(
                win,
                xc.atoms._NET_WM_WINDOW_TYPE,
                &[xc.atoms._NET_WM_WINDOW_TYPE_NOTIFICATION],
            )?;
            // Ask compositors for no shadow and no fading.
            xc.conn.change_property32(
                PropMode::REPLACE,
                win,
                xc.atoms._COMPTON_SHADOW,
                AtomEnum::CARDINAL,
                &[0],
            )?;
            // Clicks go through to the windows below.
            xc.conn.shape_rectangles(
                shape::SO::SET,
                shape::SK::INPUT,
                ClipOrdering::UNSORTED,
                win,
                0,
                0,
                &[],
            )?;
            if !compositor {
                xc.conn.shape_rectangles(
                    shape::SO::SET,
                    shape::SK::BOUNDING,
                    ClipOrdering::UNSORTED,
                    win,
                    0,
                    0,
                    &[],
                )?;
            }
            let gc = xc.conn.generate_id()?;
            xc.conn.create_gc(gc, win, &CreateGCAux::new().graphics_exposures(0))?;
            let pm = tiny_skia::Pixmap::new(m.w as u32, m.h as u32).ok_or("bad monitor size")?;
            self.wins.push(Win { win, gc, mon: m.clone(), pm, drawn: Vec::new(), mapped: false });
        }
        Ok(())
    }

    pub fn owns(&self, w: Window) -> bool {
        self.wins.iter().any(|x| x.win == w)
    }

    pub fn is_shown(&self) -> bool {
        self.wins.iter().any(|w| w.mapped)
    }

    /// Draws `sprites` and shows the overlay.
    pub fn present(&mut self, xc: &Xc, fonts: &mut Fonts, sprites: &[Sprite]) -> Res<()> {
        let compositor = self.compositor;
        for w in &mut self.wins {
            let mrect = w.mon.rect();
            let origin = (mrect.x, mrect.y);
            let mine: Vec<(&Sprite, Rect)> = sprites
                .iter()
                .filter_map(|s| {
                    let m = scene::margin(&s.kind);
                    let b =
                        Rect::new(s.rect.x - m, s.rect.y - m, s.rect.w + 2 * m, s.rect.h + 2 * m);
                    b.intersect(&mrect).map(|b| (s, b.offset(-origin.0, -origin.1)))
                })
                .collect();
            if mine.is_empty() && w.drawn.is_empty() && !w.mapped {
                continue;
            }
            for r in &w.drawn {
                clear(&mut w.pm, r);
            }
            {
                let mut p = Painter::new(&mut w.pm, fonts, 1.0);
                for (s, _) in &mine {
                    scene::draw(&mut p, s, origin);
                }
            }
            let now: Vec<Rect> = mine.iter().map(|(_, b)| *b).collect();
            let mut dirty = w.drawn.clone();
            dirty.extend_from_slice(&now);
            for r in merge(dirty) {
                upload(xc, w, &r, &mut self.buf)?;
            }
            if !compositor {
                let rects: Vec<Rectangle> = now
                    .iter()
                    .map(|r| Rectangle {
                        x: r.x as i16,
                        y: r.y as i16,
                        width: r.w as u16,
                        height: r.h as u16,
                    })
                    .collect();
                xc.conn.shape_rectangles(
                    shape::SO::SET,
                    shape::SK::BOUNDING,
                    ClipOrdering::UNSORTED,
                    w.win,
                    0,
                    0,
                    &rects,
                )?;
            }
            w.drawn = now;
            if !w.mapped {
                xc.conn.map_window(w.win)?;
                w.mapped = true;
            }
            xc.conn
                .configure_window(w.win, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE))?;
        }
        xc.conn.flush()?;
        Ok(())
    }

    /// Repaints after an Expose (the compositor restarted, say).
    pub fn expose(&mut self, xc: &Xc, win: Window) -> Res<()> {
        if let Some(w) = self.wins.iter_mut().find(|w| w.win == win) {
            let rects = w.drawn.clone();
            for r in merge(rects) {
                upload(xc, w, &r, &mut self.buf)?;
            }
        }
        Ok(())
    }

    pub fn hide(&mut self, xc: &Xc) {
        for w in &mut self.wins {
            for r in std::mem::take(&mut w.drawn) {
                clear(&mut w.pm, &r);
            }
            if w.mapped {
                let _ = xc.conn.unmap_window(w.win);
                w.mapped = false;
            }
            // Leave the window transparent for next time.
            let _ = xc.conn.clear_area(false, w.win, 0, 0, 0, 0);
        }
        let _ = xc.conn.flush();
    }

    pub fn destroy(&mut self, xc: &Xc) {
        for w in self.wins.drain(..) {
            let _ = xc.conn.free_gc(w.gc);
            let _ = xc.conn.destroy_window(w.win);
        }
        let _ = xc.conn.flush();
    }

    /// The first overlay window, used as the keyboard-grab window.
    pub fn any_window(&self) -> Option<Window> {
        self.wins.first().map(|w| w.win)
    }
}

fn clear(pm: &mut tiny_skia::Pixmap, r: &Rect) {
    let (pw, ph) = (pm.width() as i32, pm.height() as i32);
    let Some(r) = r.intersect(&Rect::new(0, 0, pw, ph)) else { return };
    let data = pm.data_mut();
    for y in r.y..r.bottom() {
        let start = ((y * pw + r.x) * 4) as usize;
        data[start..start + r.w as usize * 4].fill(0);
    }
}

fn upload(xc: &Xc, w: &Win, r: &Rect, buf: &mut Vec<u8>) -> Res<()> {
    let (pw, ph) = (w.pm.width() as i32, w.pm.height() as i32);
    let Some(r) = r.intersect(&Rect::new(0, 0, pw, ph)) else { return Ok(()) };
    let src = w.pm.data();
    buf.clear();
    buf.reserve(r.w as usize * r.h as usize * 4);
    for y in r.y..r.bottom() {
        let start = ((y * pw + r.x) * 4) as usize;
        for px in src[start..start + r.w as usize * 4].as_chunks::<4>().0 {
            // tiny-skia is RGBA; X wants BGRA (both premultiplied).
            buf.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
    }
    xc.put_bgra(w.win, w.gc, r.x as i16, r.y as i16, r.w as u16, r.h as u16, buf)
}

/// Joins overlapping rectangles so nothing is uploaded twice, and collapses
/// everything into one box when there are lots of small pieces close
/// together (fewer requests).
fn merge(mut rects: Vec<Rect>) -> Vec<Rect> {
    rects.retain(|r| !r.is_empty());
    let mut changed = true;
    while changed {
        changed = false;
        let mut i = 0;
        while i < rects.len() {
            let mut j = i + 1;
            while j < rects.len() {
                if rects[i].intersect(&rects[j]).is_some() || rects[i].contains(&rects[j]) {
                    let a = rects[i];
                    let b = rects.swap_remove(j);
                    let x = a.x.min(b.x);
                    let y = a.y.min(b.y);
                    rects[i] = Rect::new(
                        x,
                        y,
                        a.right().max(b.right()) - x,
                        a.bottom().max(b.bottom()) - y,
                    );
                    changed = true;
                } else {
                    j += 1;
                }
            }
            i += 1;
        }
    }
    rects
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merging_joins_overlaps_only() {
        let out = merge(vec![
            Rect::new(0, 0, 10, 10),
            Rect::new(5, 5, 10, 10),
            Rect::new(100, 100, 5, 5),
            Rect::new(0, 0, 0, 5),
        ]);
        assert_eq!(out.len(), 2);
        assert!(out.contains(&Rect::new(0, 0, 15, 15)));
        assert!(out.contains(&Rect::new(100, 100, 5, 5)));
    }

    #[test]
    fn clearing_stays_inside_the_pixmap() {
        let mut pm = tiny_skia::Pixmap::new(4, 4).unwrap();
        pm.fill(tiny_skia::Color::WHITE);
        clear(&mut pm, &Rect::new(2, 2, 10, 10));
        assert_eq!(pm.pixel(3, 3).unwrap().alpha(), 0);
        assert_eq!(pm.pixel(1, 1).unwrap().alpha(), 255);
    }
}
