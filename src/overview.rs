//! The window overview: every window on every workspace as a card with a
//! picture, its title and a label. Type a label to go to that window, or
//! hold Shift to bring it to the workspace you're on.
//!
//! i3 unmaps the windows on hidden workspaces, so there's no live picture
//! of them. Homing keeps a small snapshot of each window from the last time
//! it was focused on screen, and shows the app's icon for windows it hasn't
//! seen yet.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use crate::a11y::Rect;
use crate::hints::{self, Hints, Outcome, Setup, Target};
use crate::scene::{Card, HintPart, Kind, LabelStyle, Sprite};
use crate::ui::{Col, Fonts};
use crate::x11::input::ClickKind;
use crate::x11::keys::Key;

/// A window in the overview.
#[derive(Debug, Clone)]
pub struct Win {
    pub xid: u32,
    /// i3's container id, when running under i3.
    pub con_id: Option<u64>,
    pub title: String,
    pub class: String,
    pub workspace: String,
    pub focused: bool,
    pub urgent: bool,
}

/// A picture: premultiplied RGBA, width, height.
pub type Pixels = (Arc<Vec<u8>>, u32, u32);

/// Snapshots of windows, kept between overviews.
#[derive(Default)]
pub struct Thumbs {
    map: HashMap<u32, (Pixels, Instant)>,
    icons: HashMap<u32, Option<Pixels>>,
}

impl Thumbs {
    pub fn put(&mut self, xid: u32, px: Pixels) {
        self.map.insert(xid, (px, Instant::now()));
    }

    pub fn get(&self, xid: u32) -> Option<Pixels> {
        self.map.get(&xid).map(|(p, _)| p.clone())
    }

    pub fn icon(&mut self, xid: u32, load: impl FnOnce() -> Option<Pixels>) -> Option<Pixels> {
        self.icons.entry(xid).or_insert_with(load).clone()
    }

    /// Forgets windows that are gone.
    pub fn keep_only(&mut self, xids: &[u32]) {
        self.map.retain(|k, _| xids.contains(k));
        self.icons.retain(|k, _| xids.contains(k));
    }

    pub fn clear(&mut self) {
        self.map.clear();
    }
}

/// Shrinks a screen grab (X's 32-bit pixels) to fit `max_w` × `max_h`,
/// averaging each block of pixels. Returns premultiplied RGBA.
pub fn shrink(
    data: &[u8],
    w: usize,
    h: usize,
    lsb_first: bool,
    max_w: usize,
    max_h: usize,
) -> Pixels {
    let s = (max_w as f32 / w as f32).min(max_h as f32 / h as f32).min(1.0);
    let dw = ((w as f32 * s).round() as usize).max(1);
    let dh = ((h as f32 * s).round() as usize).max(1);
    let mut out = vec![0u8; dw * dh * 4];
    for dy in 0..dh {
        let y0 = dy * h / dh;
        let y1 = ((dy + 1) * h / dh).max(y0 + 1);
        for dx in 0..dw {
            let x0 = dx * w / dw;
            let x1 = ((dx + 1) * w / dw).max(x0 + 1);
            let (mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32);
            // Sample at most 4×4 points per block: plenty for a thumbnail.
            let sy = ((y1 - y0) / 4).max(1);
            let sx = ((x1 - x0) / 4).max(1);
            for y in (y0..y1).step_by(sy) {
                for x in (x0..x1).step_by(sx) {
                    let i = (y * w + x) * 4;
                    let p = &data[i..i + 4];
                    let (pb, pg, pr) =
                        if lsb_first { (p[0], p[1], p[2]) } else { (p[3], p[2], p[1]) };
                    r += pr as u32;
                    g += pg as u32;
                    b += pb as u32;
                    n += 1;
                }
            }
            let o = (dy * dw + dx) * 4;
            out[o] = (r / n) as u8;
            out[o + 1] = (g / n) as u8;
            out[o + 2] = (b / n) as u8;
            out[o + 3] = 255;
        }
    }
    (Arc::new(out), dw as u32, dh as u32)
}

/// Picks the icon closest to `want` pixels from a `_NET_WM_ICON` value
/// (width, height, then ARGB pixels, repeated) and makes it premultiplied
/// RGBA.
pub fn pick_icon(data: &[u32], want: u32) -> Option<Pixels> {
    let mut best: Option<(u32, u32, usize)> = None;
    let mut i = 0;
    while i + 2 <= data.len() {
        let (w, h) = (data[i], data[i + 1]);
        let n = (w as usize).saturating_mul(h as usize);
        if w == 0 || h == 0 || w > 1024 || h > 1024 || i + 2 + n > data.len() {
            break;
        }
        let better = match best {
            None => true,
            // Prefer the smallest one at least `want`, else the biggest.
            Some((bw, _, _)) => (w >= want && (bw < want || w < bw)) || (bw < want && w > bw),
        };
        if better {
            best = Some((w, h, i + 2));
        }
        i += 2 + n;
    }
    let (w, h, start) = best?;
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for &p in &data[start..start + (w * h) as usize] {
        let a = p >> 24;
        let pre = |c: u32| ((c * a + 127) / 255) as u8;
        out.extend_from_slice(&[
            pre((p >> 16) & 0xff),
            pre((p >> 8) & 0xff),
            pre(p & 0xff),
            a as u8,
        ]);
    }
    Some((Arc::new(out), w, h))
}

/// Card rectangles for `n` windows in `area`, as big as fits (up to a
/// limit), centred.
pub fn layout(n: usize, area: Rect, scale: f32) -> Vec<Rect> {
    if n == 0 {
        return Vec::new();
    }
    let gap = (18.0 * scale) as i32;
    let max_w = (420.0 * scale) as i32;
    let ratio = 0.78; // height / width, with room for the title
    let mut best: Option<(i32, i32, i32)> = None; // (card_w, cols, rows)
    for cols in 1..=n as i32 {
        let rows = (n as i32 + cols - 1) / cols;
        let w_fit = (area.w - gap * (cols - 1)) / cols;
        let h_fit = ((area.h - gap * (rows - 1)) as f32 / rows as f32 / ratio) as i32;
        let w = w_fit.min(h_fit).min(max_w);
        if w > 0 && best.is_none_or(|(bw, _, _)| w > bw) {
            best = Some((w, cols, rows));
        }
    }
    let Some((w, cols, rows)) = best else { return Vec::new() };
    let h = (w as f32 * ratio) as i32;
    let total_h = rows * h + (rows - 1) * gap;
    let mut out = Vec::with_capacity(n);
    for i in 0..n as i32 {
        let row = i / cols;
        let in_row = if row == rows - 1 { n as i32 - row * cols } else { cols };
        let row_w = in_row * w + (in_row - 1) * gap;
        let x0 = area.x + (area.w - row_w) / 2;
        let y0 = area.y + (area.h - total_h) / 2;
        out.push(Rect::new(x0 + (i % cols) * (w + gap), y0 + row * (h + gap), w, h));
    }
    out
}

pub enum Pick {
    Nothing,
    Redraw,
    Cancel,
    /// Go to window `i`.
    Focus(usize),
    /// Bring window `i` to this workspace.
    Bring(usize),
}

pub struct Overview {
    pub wins: Vec<Win>,
    hints: Hints,
    thumbs: Vec<Option<Pixels>>,
    icons: Vec<Option<Pixels>>,
    monitor: Rect,
    style: LabelStyle,
    hint_size: f32,
}

impl Overview {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        fonts: &mut Fonts,
        wins: Vec<Win>,
        thumbs: Vec<Option<Pixels>>,
        icons: Vec<Option<Pixels>>,
        monitor: Rect,
        alphabet: Vec<char>,
        style: LabelStyle,
        scale: f32,
    ) -> Overview {
        let margin = (monitor.w.min(monitor.h) as f32 * 0.06) as i32;
        let bottom = (style.size * 4.5) as i32;
        let area = Rect::new(
            monitor.x + margin,
            monitor.y + margin,
            monitor.w - 2 * margin,
            monitor.h - 2 * margin - bottom,
        );
        let cards = layout(wins.len(), area, scale);
        let targets: Vec<Target> = wins
            .iter()
            .zip(&cards)
            .map(|(w, &rect)| Target {
                rect,
                name: format!("{} {} {}", w.title, w.class, w.workspace),
                role: 0,
                label: String::new(),
                label_rect: rect,
                ..Default::default()
            })
            .collect();
        // Labels in card order (workspace order), not reading order.
        let labels = crate::labels::codes(targets.len(), &alphabet, 1);
        let setup = Setup {
            alphabet,
            style,
            hide_until_typed: false,
            forced: None,
            start_in_search: false,
            grid: true,
            screens: vec![monitor],
            hint_area: monitor,
        };
        let hints = Hints::new(fonts, targets, labels, setup);
        Overview {
            wins,
            hints,
            thumbs,
            icons,
            monitor,
            style,
            hint_size: (style.size * 0.95).round(),
        }
    }

    /// (label, title) of every window, for `homing status --json`.
    pub fn listing(&self) -> Vec<(String, String)> {
        self.hints
            .targets
            .iter()
            .zip(&self.wins)
            .map(|(t, w)| (t.label.clone(), w.title.clone()))
            .collect()
    }

    pub fn key(&mut self, k: Key) -> Pick {
        match self.hints.key(k) {
            Outcome::Nothing | Outcome::Bump | Outcome::Grid => Pick::Nothing,
            Outcome::Redraw => Pick::Redraw,
            Outcome::Cancel => Pick::Cancel,
            Outcome::Click(i, kind) if kind == ClickKind::RIGHT => Pick::Bring(i),
            Outcome::Click(i, _) => Pick::Focus(i),
        }
    }

    pub fn sprites(&self, fonts: &mut Fonts) -> Vec<Sprite> {
        let mut out = vec![Sprite { rect: self.monitor, kind: Kind::Dim(Col(6, 6, 10, 200)) }];
        let typed = self.hints.typed().len();
        for (i, selected) in self.hints.showing() {
            let w = &self.wins[i];
            let t = &self.hints.targets[i];
            let ws = if w.workspace.is_empty() {
                String::new()
            } else {
                format!("Workspace {} · ", w.workspace)
            };
            out.push(Sprite {
                rect: t.rect,
                kind: Kind::Card(Box::new(Card {
                    title: if w.title.is_empty() { w.class.clone() } else { w.title.clone() },
                    subtitle: format!("{ws}{}", w.class),
                    label: t.label.clone(),
                    typed: if self.hints.query().is_some() { 0 } else { typed },
                    style: self.style,
                    focused: w.focused || selected,
                    urgent: w.urgent,
                    thumb: self.thumbs[i].clone(),
                    icon: self.icons[i].clone(),
                })),
            });
        }
        let parts = match self.hints.query() {
            Some(q) => vec![
                HintPart::Query(q.to_string()),
                HintPart::Key("Tab".into()),
                HintPart::Text("next".into()),
                HintPart::Key("Return".into()),
                HintPart::Text("go".into()),
                HintPart::Key("Esc".into()),
            ],
            None => vec![
                HintPart::Text("Type a label to go there".into()),
                HintPart::Key("Shift".into()),
                HintPart::Text("bring it here".into()),
                HintPart::Key("/".into()),
                HintPart::Text("search".into()),
                HintPart::Key("Esc".into()),
            ],
        };
        out.push(hints::hint_bar(fonts, self.monitor, parts, self.hint_size, &[]));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_fit_and_do_not_overlap() {
        let area = Rect::new(0, 0, 1600, 900);
        for n in [1, 2, 5, 12, 40] {
            let cards = layout(n, area, 1.0);
            assert_eq!(cards.len(), n);
            for (i, a) in cards.iter().enumerate() {
                assert!(area.contains(a), "{n}: {a:?}");
                for b in &cards[i + 1..] {
                    assert!(a.intersect(b).is_none(), "{n}: {a:?} {b:?}");
                }
            }
        }
        // One window doesn't fill the screen.
        assert!(layout(1, area, 1.0)[0].w <= 420);
    }

    #[test]
    fn icons_pick_a_good_size() {
        // A 2x2 and a 4x4 icon, all opaque red.
        let mut data = vec![2, 2];
        data.extend(std::iter::repeat_n(0xffff0000u32, 4));
        data.extend([4, 4]);
        data.extend(std::iter::repeat_n(0xffff0000u32, 16));
        let (px, w, _) = pick_icon(&data, 3).unwrap();
        assert_eq!(w, 4);
        assert_eq!(&px[..4], &[255, 0, 0, 255]);
        assert_eq!(pick_icon(&data, 1).unwrap().1, 2);
        // Truncated data is ignored rather than read past the end.
        assert!(pick_icon(&[10, 10, 0], 16).is_none());
    }

    #[test]
    fn shrinking_averages() {
        // 2x1 BGRX: white and black → one grey pixel.
        let (px, w, h) = shrink(&[255, 255, 255, 0, 0, 0, 0, 0], 2, 1, true, 1, 1);
        assert_eq!((w, h), (1, 1));
        assert_eq!(px[0], 127);
    }
}
