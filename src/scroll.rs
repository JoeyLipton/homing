//! Scroll mode: scroll whatever is under the blue outline from the keyboard.
//!
//! Keys (the letters can be changed in settings):
//! - `j` / `k`: down / up, `h` / `l`: left / right. Tap for one step, hold
//!   to keep going. Hold Shift to go faster.
//! - `d` / `u`: half a page down / up.
//! - `gg` / `G`: top / bottom.
//! - `1`–`9` or Tab: pick another scrollable area.
//! - Escape, `q` or Return: done.
//!
//! Scrolling sends the same wheel clicks a mouse would, with the pointer
//! parked inside the chosen area (and hidden while you scroll).

use std::time::{Duration, Instant};

use crate::a11y::Rect;
use crate::config::{Scroll as ScrollCfg, ScrollKeys};
use crate::hints;
use crate::scene::{self, HintPart, Kind, Sprite};
use crate::ui::{Col, Fonts};
use crate::x11::keys::{Key, SHIFT, sym};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Down,
    Up,
    Left,
    Right,
}

impl Dir {
    /// Wheel clicks for one step: (dx, dy).
    pub fn delta(self) -> (i32, i32) {
        match self {
            Dir::Down => (0, 1),
            Dir::Up => (0, -1),
            Dir::Left => (-1, 0),
            Dir::Right => (1, 0),
        }
    }
}

/// What the daemon should do after a key.
#[derive(Debug, PartialEq)]
pub enum Step {
    Nothing,
    /// Send this many wheel clicks now.
    Wheel {
        dx: i32,
        dy: i32,
    },
    /// Moved to another area: park the pointer there and redraw.
    Moved,
    Exit,
}

/// Wheel clicks per second at a speed setting (1–10).
pub fn rate(speed: u8) -> f32 {
    2.0 * 1.38f32.powi(speed.clamp(1, 10) as i32)
}

pub struct ScrollMode {
    pub areas: Vec<Rect>,
    pub selected: usize,
    /// The direction being held, whether Shift was down, and when the next
    /// click is due.
    held: Option<(Dir, u8, bool, Instant)>,
    /// A `g` waiting for its second `g`.
    pending_g: bool,
    pub last_key: Instant,
    cfg: ScrollCfg,
    /// Where the hint bar goes: the usable part of the screen.
    hint_area: Rect,
    /// Roughly how far one wheel click scrolls, in pixels.
    click_px: f32,
    hint_size: f32,
}

impl ScrollMode {
    pub fn new(
        mut areas: Vec<Rect>,
        window: Rect,
        hint_area: Rect,
        pointer: (i32, i32),
        cfg: ScrollCfg,
        scale: f32,
        hint_size: f32,
    ) -> ScrollMode {
        if areas.is_empty() {
            areas.push(window);
        }
        areas = dedupe(areas);
        let order = crate::labels::reading_order(&areas);
        let areas: Vec<Rect> = order.into_iter().map(|i| areas[i]).collect();
        // Start with the area under the pointer, or else the biggest.
        let selected = areas
            .iter()
            .enumerate()
            .filter(|(_, a)| a.contains_point(pointer.0, pointer.1))
            .min_by_key(|(_, a)| a.area())
            .or_else(|| areas.iter().enumerate().max_by_key(|(_, a)| a.area()))
            .map_or(0, |(i, _)| i);
        ScrollMode {
            areas,
            selected,
            held: None,
            pending_g: false,
            last_key: Instant::now(),
            cfg,
            hint_area,
            click_px: 50.0 * scale,
            hint_size,
        }
    }

    pub fn area(&self) -> Rect {
        self.areas[self.selected]
    }

    /// Where to park the pointer: just inside the right edge, left of the
    /// scroll bar, where pages usually have empty margin rather than links.
    pub fn park_point(&self) -> (i32, i32) {
        let a = self.area();
        let x = if a.w > 120 { a.right() - 28 } else { a.cx() };
        (x, a.cy())
    }

    fn dir_for(&self, k: &Key) -> Option<Dir> {
        let keys = &self.cfg.keys;
        let c = keysym_text(k)?;
        let is = |bind: &str| !bind.is_empty() && bind.eq_ignore_ascii_case(&c);
        if is(&keys.down) || k.keysym == sym::DOWN {
            Some(Dir::Down)
        } else if is(&keys.up) || k.keysym == sym::UP {
            Some(Dir::Up)
        } else if is(&keys.left) || k.keysym == sym::LEFT {
            Some(Dir::Left)
        } else if is(&keys.right) || k.keysym == sym::RIGHT {
            Some(Dir::Right)
        } else {
            None
        }
    }

    pub fn key_press(&mut self, k: Key) -> Step {
        self.last_key = Instant::now();
        let text = keysym_text(&k);
        let keys: &ScrollKeys = &self.cfg.keys;
        if matches!(k.keysym, sym::ESCAPE | sym::RETURN | sym::KP_ENTER)
            || text.as_deref() == Some("q")
        {
            return Step::Exit;
        }
        if matches!(k.keysym, sym::TAB | sym::ISO_LEFT_TAB) {
            let n = self.areas.len();
            if n < 2 {
                return Step::Nothing;
            }
            let back = k.keysym == sym::ISO_LEFT_TAB || k.mods & SHIFT != 0;
            self.selected =
                if back { (self.selected + n - 1) % n } else { (self.selected + 1) % n };
            self.held = None;
            return Step::Moved;
        }
        if let Some(d) = text.as_deref().and_then(|t| t.parse::<usize>().ok())
            && (1..=self.areas.len()).contains(&d)
        {
            self.selected = d - 1;
            self.held = None;
            return Step::Moved;
        }
        if let Some(dir) = self.dir_for(&k) {
            let dash = k.mods & SHIFT != 0;
            // Auto-repeat sends more presses while the key is held; the
            // motor is already running then.
            if matches!(self.held, Some((d, code, s, _)) if d == dir && code == k.code && s == dash)
            {
                return Step::Nothing;
            }
            let first_repeat = Instant::now() + Duration::from_millis(170);
            self.held = Some((dir, k.code, dash, first_repeat));
            let (dx, dy) = dir.delta();
            return Step::Wheel { dx, dy };
        }
        let Some(t) = text else { return Step::Nothing };
        let page = ((self.area().h as f32 * 0.5) / self.click_px).round().max(1.0) as i32;
        // "gg" is two presses of g; anything else cancels a waiting g.
        let was_g = std::mem::take(&mut self.pending_g);
        if keys.top.len() == 2 && keys.top.chars().all(|c| c.to_string() == t) {
            if was_g {
                return Step::Wheel { dx: 0, dy: -400 };
            }
            self.pending_g = true;
            return Step::Nothing;
        }
        if t == keys.top {
            return Step::Wheel { dx: 0, dy: -400 };
        }
        if t == keys.bottom {
            return Step::Wheel { dx: 0, dy: 400 };
        }
        if t == keys.half_down {
            return Step::Wheel { dx: 0, dy: page };
        }
        if t == keys.half_up {
            return Step::Wheel { dx: 0, dy: -page };
        }
        Step::Nothing
    }

    pub fn key_release(&mut self, code: u8) {
        if matches!(self.held, Some((_, c, _, _)) if c == code) {
            self.held = None;
        }
    }

    /// When the held key next needs a wheel click.
    pub fn next_tick(&self) -> Option<Instant> {
        self.held.map(|(_, _, _, t)| t)
    }

    /// Wheel clicks due now for a held key.
    pub fn tick(&mut self, now: Instant) -> Option<(i32, i32)> {
        let (dir, code, dash, due) = self.held?;
        if now < due {
            return None;
        }
        let speed = if dash { self.cfg.dash_speed } else { self.cfg.speed };
        let interval = Duration::from_secs_f32(1.0 / rate(speed));
        self.held = Some((dir, code, dash, due + interval));
        // If we fell behind (a slow redraw), don't send a burst.
        if now > due + interval * 3 {
            self.held = Some((dir, code, dash, now + interval));
        }
        Some(dir.delta())
    }

    pub fn auto_exit_at(&self) -> Option<Instant> {
        (self.cfg.auto_exit > 0 && self.held.is_none())
            .then(|| self.last_key + Duration::from_secs(self.cfg.auto_exit as u64))
    }

    pub fn sprites(&self, fonts: &mut Fonts) -> Vec<Sprite> {
        let mut out = Vec::new();
        for (i, a) in self.areas.iter().enumerate() {
            let sel = i == self.selected;
            if !sel && self.areas.len() < 2 {
                continue;
            }
            out.push(Sprite {
                rect: Rect::new(a.x + 1, a.y + 1, a.w - 2, a.h - 2),
                kind: Kind::Ring {
                    color: if sel { scene::ACCENT } else { Col(255, 255, 255, 70) },
                    width: if sel { 3.0 } else { 1.5 },
                    radius: 6.0,
                    fill: None,
                },
            });
            if self.cfg.show_numbers && self.areas.len() > 1 && i < 9 {
                let s = (self.hint_size * 1.9).round() as i32;
                out.push(Sprite {
                    rect: Rect::new(a.x + 10, a.y + 10, s, s),
                    kind: Kind::Badge {
                        text: (i + 1).to_string(),
                        size: self.hint_size,
                        active: sel,
                    },
                });
            }
        }
        let k = &self.cfg.keys;
        let mut parts = vec![
            HintPart::Key(format!("{} {}", k.down.to_uppercase(), k.up.to_uppercase())),
            HintPart::Text("scroll".into()),
            HintPart::Key(format!("{} {}", k.half_down.to_uppercase(), k.half_up.to_uppercase())),
            HintPart::Text("half page".into()),
            HintPart::Key(format!("{} {}", k.top, k.bottom)),
            HintPart::Text("top, bottom".into()),
            HintPart::Key("Shift".into()),
            HintPart::Text("faster".into()),
        ];
        if self.areas.len() > 1 {
            parts.push(HintPart::Key(format!("1–{}", self.areas.len().min(9))));
            parts.push(HintPart::Text("area".into()));
        }
        parts.push(HintPart::Key("Esc".into()));
        out.push(hints::hint_bar(fonts, self.hint_area, parts, self.hint_size, &[]));
        out
    }
}

/// The key as typed text, honouring Shift ("G" for Shift+g).
fn keysym_text(k: &Key) -> Option<String> {
    let c = crate::x11::keys::keysym_char(k.keysym)?;
    (!c.is_control()).then(|| c.to_string())
}

/// Drops areas that are nearly the same box as another (a scroll pane and
/// the web page inside it), and tiny ones.
fn dedupe(mut areas: Vec<Rect>) -> Vec<Rect> {
    areas.retain(|a| a.w >= 60 && a.h >= 40);
    areas.sort_by_key(|a| std::cmp::Reverse(a.area()));
    let mut out: Vec<Rect> = Vec::new();
    for a in areas {
        let same = out
            .iter()
            .any(|o| o.intersect(&a).is_some_and(|i| i.area() * 10 >= o.area().max(a.area()) * 9));
        if !same {
            out.push(a);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(c: char, mods: u16) -> Key {
        Key {
            code: c as u8,
            keysym: c as u32,
            base: c.to_ascii_lowercase() as u32,
            ch: Some(c),
            mods,
        }
    }

    fn mode() -> ScrollMode {
        let areas = vec![
            Rect::new(0, 100, 800, 800),
            Rect::new(1, 101, 799, 799),
            Rect::new(0, 0, 200, 90),
        ];
        ScrollMode::new(
            areas,
            Rect::new(0, 0, 800, 900),
            Rect::new(0, 0, 800, 900),
            (400, 500),
            ScrollCfg::default(),
            1.0,
            12.0,
        )
    }

    #[test]
    fn nearly_identical_areas_merge() {
        let m = mode();
        assert_eq!(m.areas.len(), 2);
        // The pointer was over the big one.
        assert_eq!(m.area(), Rect::new(0, 100, 800, 800));
    }

    #[test]
    fn keys_scroll() {
        let mut m = mode();
        assert_eq!(m.key_press(key('j', 0)), Step::Wheel { dx: 0, dy: 1 });
        // Auto-repeat of the same key: the motor handles it.
        assert_eq!(m.key_press(key('j', 0)), Step::Nothing);
        m.key_release(b'j');
        assert_eq!(m.key_press(key('d', 0)), Step::Wheel { dx: 0, dy: 8 });
        assert_eq!(m.key_press(key('G', SHIFT)), Step::Wheel { dx: 0, dy: 400 });
        assert_eq!(m.key_press(key('g', 0)), Step::Nothing);
        assert_eq!(m.key_press(key('g', 0)), Step::Wheel { dx: 0, dy: -400 });
        assert_eq!(m.key_press(key('2', 0)), Step::Moved);
        assert_eq!(m.selected, 1);
        assert_eq!(m.key_press(key('q', 0)), Step::Exit);
    }

    #[test]
    fn holding_keeps_scrolling() {
        let mut m = mode();
        m.key_press(key('k', 0));
        let start = Instant::now();
        assert_eq!(m.tick(start), None, "not before the first repeat");
        let later = start + Duration::from_millis(200);
        assert_eq!(m.tick(later), Some((0, -1)));
        m.key_release(b'k');
        assert_eq!(m.tick(later + Duration::from_secs(1)), None);
    }

    #[test]
    fn faster_is_faster() {
        assert!(rate(9) > rate(5) * 2.0);
        assert!(rate(1) >= 2.0);
    }
}
