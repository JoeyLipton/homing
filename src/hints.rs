//! Click mode: labels on everything clickable; type one to click it.
//!
//! Keys:
//! - label letters: narrow down, and click once a whole label is typed.
//!   Hold Shift for a right click, Ctrl for a middle click, Alt for a
//!   double click.
//! - `/`: search the buttons' text instead. Tab and Shift+Tab move between
//!   matches, Return clicks.
//! - Tab: switch to the grid, to click anywhere.
//! - Backspace undoes a letter, Escape closes.

use crate::a11y::{Rect, roles::role};
use crate::labels;
use crate::scene::{self, HintPart, Kind, LabelStyle, Sprite};
use crate::ui::{Col, Fonts};
use crate::x11::input::ClickKind;
use crate::x11::keys::{ALT, CONTROL, Key, SHIFT, sym};

#[derive(Debug, Clone, Default)]
pub struct Target {
    /// The element, in screen pixels.
    pub rect: Rect,
    pub name: String,
    pub role: u32,
    pub label: String,
    /// Where the label is drawn.
    pub label_rect: Rect,
    /// The content area of the window it's in (empty for things outside
    /// windows, like tray icons).
    pub window: Rect,
    /// The app it belongs to (WM_CLASS), for stats.
    pub app: String,
}

impl Target {
    /// Where to click: the middle, except for wide things like text fields
    /// and rows, which get clicked near their left edge (where the text
    /// starts) so we don't land on something nested at the far end.
    pub fn click_point(&self) -> (i32, i32) {
        let r = self.rect;
        if r.w > 240 && matches!(self.role, role::LIST_ITEM | role::TREE_ITEM | role::TABLE_CELL) {
            (r.x + 40.min(r.w / 4), r.cy())
        } else {
            (r.cx(), r.cy())
        }
    }

    pub fn is_text_input(&self) -> bool {
        role::is_text_input(self.role)
    }
}

pub enum Outcome {
    /// Nothing visible changed.
    Nothing,
    Redraw,
    /// The key didn't match anything.
    Bump,
    Cancel,
    Click(usize, ClickKind),
    /// Switch to the grid.
    Grid,
}

pub struct Hints {
    pub targets: Vec<Target>,
    pub alphabet: Vec<char>,
    typed: String,
    /// The strongest click asked for while typing (Shift on any key → right).
    kind: ClickKind,
    forced: Option<ClickKind>,
    search: Option<String>,
    selected: usize,
    style: LabelStyle,
    hide_until_typed: bool,
    hint_size: f32,
    grid: bool,
    hint_area: Rect,
}

pub struct Setup {
    pub alphabet: Vec<char>,
    pub style: LabelStyle,
    pub hide_until_typed: bool,
    pub forced: Option<ClickKind>,
    pub start_in_search: bool,
    /// The targets are grid cells: outline them and centre their labels.
    pub grid: bool,
    /// The monitors. A label stays on the monitor its target is on.
    pub screens: Vec<Rect>,
    /// Where the hint bar goes: the usable part of the screen.
    pub hint_area: Rect,
}

impl Hints {
    /// Builds click mode for `targets` (without labels yet). `labels` are
    /// given in the targets' order.
    pub fn new(
        fonts: &mut Fonts,
        mut targets: Vec<Target>,
        labels: Vec<String>,
        s: Setup,
    ) -> Hints {
        for (t, l) in targets.iter_mut().zip(labels) {
            t.label = l;
        }
        if s.grid {
            for t in targets.iter_mut() {
                let (w, h) = scene::label_size(fonts, &t.label, &s.style);
                t.label_rect = Rect::new(t.rect.cx() - w / 2, t.rect.cy() - h / 2, w, h);
            }
        } else {
            place_labels(fonts, &mut targets, &s.style, &s.screens);
        }
        let hint_size = (s.style.size * 0.95).round();
        Hints {
            targets,
            alphabet: s.alphabet,
            typed: String::new(),
            kind: ClickKind::LEFT,
            forced: s.forced,
            search: s.start_in_search.then(String::new),
            selected: 0,
            style: s.style,
            hide_until_typed: s.hide_until_typed,
            hint_size,
            grid: s.grid,
            hint_area: s.hint_area,
        }
    }

    fn label_matches(&self) -> Vec<usize> {
        (0..self.targets.len())
            .filter(|&i| self.targets[i].label.starts_with(&self.typed))
            .collect()
    }

    /// Targets matching the search, best first.
    fn search_matches(&self) -> Vec<usize> {
        let Some(q) = self.search.as_deref() else { return Vec::new() };
        let q = q.trim().to_lowercase();
        if q.is_empty() {
            return Vec::new();
        }
        let mut hits: Vec<(u8, usize)> = self
            .targets
            .iter()
            .enumerate()
            .filter_map(|(i, t)| {
                let name = t.name.to_lowercase();
                let pos = name.find(&q)?;
                // Whole name, then start of the name, then start of a word.
                let rank = if name == q {
                    0
                } else if pos == 0 {
                    1
                } else if !name.as_bytes()[pos - 1].is_ascii_alphanumeric() {
                    2
                } else {
                    3
                };
                Some((rank, i))
            })
            .collect();
        hits.sort();
        hits.into_iter().map(|(_, i)| i).collect()
    }

    fn mods_kind(mods: u16) -> Option<ClickKind> {
        if mods & SHIFT != 0 {
            Some(ClickKind::RIGHT)
        } else if mods & CONTROL != 0 {
            Some(ClickKind::MIDDLE)
        } else if mods & ALT != 0 {
            Some(ClickKind::DOUBLE)
        } else {
            None
        }
    }

    /// What's been typed so far.
    /// Which targets are showing right now, each with whether it's the
    /// selected search match. For modes that draw targets their own way.
    pub fn showing(&self) -> Vec<(usize, bool)> {
        match &self.search {
            Some(_) => self
                .search_matches()
                .into_iter()
                .enumerate()
                .map(|(rank, i)| (i, rank == self.selected))
                .collect(),
            None => self.label_matches().into_iter().map(|i| (i, false)).collect(),
        }
    }

    /// (label, name, role name) of every target, for `homing status --json`.
    pub fn listing(&self) -> Vec<(String, String, &'static str)> {
        self.targets.iter().map(|t| (t.label.clone(), t.name.clone(), role::name(t.role))).collect()
    }

    /// The search text, while searching.
    pub fn query(&self) -> Option<&str> {
        self.search.as_deref()
    }

    pub fn typed(&self) -> &str {
        &self.typed
    }

    /// The click a key asks for (Shift: right, and so on).
    pub fn kind_for(&self, k: &Key) -> ClickKind {
        self.click_kind(k)
    }

    fn click_kind(&self, k: &Key) -> ClickKind {
        self.forced.or_else(|| Self::mods_kind(k.mods)).unwrap_or(self.kind)
    }

    pub fn key(&mut self, k: Key) -> Outcome {
        if k.keysym == sym::ESCAPE {
            return Outcome::Cancel;
        }
        if self.search.is_some() {
            return self.search_key(k);
        }
        match k.base {
            sym::BACKSPACE => {
                if self.typed.pop().is_some() {
                    self.kind = ClickKind::LEFT;
                    return Outcome::Redraw;
                }
                return Outcome::Nothing;
            }
            sym::SLASH => {
                self.search = Some(String::new());
                self.typed.clear();
                return Outcome::Redraw;
            }
            sym::TAB => return Outcome::Grid,
            sym::RETURN | sym::KP_ENTER => {
                let m = self.label_matches();
                return match m.first() {
                    Some(&i) if !self.typed.is_empty() || m.len() == 1 => {
                        Outcome::Click(i, self.click_kind(&k))
                    }
                    _ => Outcome::Bump,
                };
            }
            _ => {}
        }
        let Some(c) = k.letter().filter(|c| self.alphabet.contains(c)) else {
            return Outcome::Nothing;
        };
        self.typed.push(c);
        if let Some(kind) = Self::mods_kind(k.mods) {
            self.kind = kind;
        }
        let m = self.label_matches();
        match m.as_slice() {
            [] => {
                self.typed.pop();
                Outcome::Bump
            }
            [one] if self.targets[*one].label == self.typed => {
                Outcome::Click(*one, self.click_kind(&k))
            }
            _ => Outcome::Redraw,
        }
    }

    fn search_key(&mut self, k: Key) -> Outcome {
        let n = self.search_matches().len();
        match k.keysym {
            sym::BACKSPACE => {
                let q = self.search.as_mut().expect("in search");
                if q.pop().is_none() {
                    self.search = None;
                }
                self.selected = 0;
                Outcome::Redraw
            }
            sym::TAB | sym::DOWN if n > 0 => {
                self.selected = (self.selected + 1) % n;
                Outcome::Redraw
            }
            sym::ISO_LEFT_TAB | sym::UP if n > 0 => {
                self.selected = (self.selected + n - 1) % n;
                Outcome::Redraw
            }
            sym::RETURN | sym::KP_ENTER => match self.search_matches().get(self.selected) {
                Some(&i) => Outcome::Click(i, self.click_kind(&k)),
                None => Outcome::Bump,
            },
            _ => {
                let Some(c) = k.ch.filter(|c| !c.is_control()) else { return Outcome::Nothing };
                let q = self.search.as_mut().expect("in search");
                if q.chars().count() >= 64 {
                    return Outcome::Nothing;
                }
                q.push(c);
                self.selected = 0;
                if self.search_matches().is_empty() {
                    // Keep the letter so the user sees what they typed.
                    return Outcome::Redraw;
                }
                Outcome::Redraw
            }
        }
    }

    pub fn sprites(&self, fonts: &mut Fonts) -> Vec<Sprite> {
        let mut out = Vec::new();
        if let Some(q) = &self.search {
            let matches = self.search_matches();
            for (rank, &i) in matches.iter().enumerate() {
                let t = &self.targets[i];
                let selected = rank == self.selected;
                out.push(Sprite {
                    rect: t.rect,
                    kind: Kind::Ring {
                        color: if selected { scene::ACCENT } else { scene::MATCH },
                        width: if selected { 2.5 } else { 1.5 },
                        radius: 5.0,
                        fill: selected.then_some(scene::ACCENT_SOFT),
                    },
                });
            }
            // Selected label last, so it's on top.
            for (rank, &i) in matches.iter().enumerate().rev() {
                let t = &self.targets[i];
                out.push(Sprite {
                    rect: t.label_rect,
                    kind: Kind::Label {
                        text: t.label.clone(),
                        typed: 0,
                        style: self.style,
                        selected: rank == self.selected,
                    },
                });
            }
            let mut parts = vec![HintPart::Query(q.clone())];
            parts.push(HintPart::Text(match matches.len() {
                0 if q.is_empty() => "Type to search".into(),
                0 => "No matches".into(),
                1 => "1 match".into(),
                n => format!("{n} matches"),
            }));
            if matches.len() > 1 {
                parts.push(HintPart::Key("Tab".into()));
                parts.push(HintPart::Text("next".into()));
            }
            if !matches.is_empty() {
                parts.push(HintPart::Key("Return".into()));
                parts.push(HintPart::Text("click".into()));
            }
            out.push(self.hint_bar(fonts, parts));
            return out;
        }
        if self.grid {
            for t in self.targets.iter().filter(|t| t.label.starts_with(&self.typed)) {
                // A dark line with a light one inside shows on any background.
                out.push(Sprite {
                    rect: t.rect,
                    kind: Kind::Ring {
                        color: Col(20, 20, 26, 110),
                        width: 1.0,
                        radius: 0.0,
                        fill: Some(Col(10, 10, 16, 22)),
                    },
                });
                out.push(Sprite {
                    rect: Rect::new(t.rect.x + 1, t.rect.y + 1, t.rect.w - 2, t.rect.h - 2),
                    kind: Kind::Ring {
                        color: Col(255, 255, 255, 70),
                        width: 1.0,
                        radius: 0.0,
                        fill: None,
                    },
                });
            }
        }
        if !(self.hide_until_typed && self.typed.is_empty()) || self.grid {
            for t in self.targets.iter().filter(|t| t.label.starts_with(&self.typed)) {
                out.push(Sprite {
                    rect: t.label_rect,
                    kind: Kind::Label {
                        text: t.label.clone(),
                        typed: self.typed.len(),
                        style: self.style,
                        selected: false,
                    },
                });
            }
        }
        let parts = if self.grid {
            vec![
                HintPart::Text(if self.typed.is_empty() {
                    "Type a cell".into()
                } else {
                    self.typed.to_uppercase()
                }),
                HintPart::Key("Return".into()),
                HintPart::Text("click the middle".into()),
                HintPart::Key("Backspace".into()),
                HintPart::Text("back".into()),
                HintPart::Key("Esc".into()),
            ]
        } else if self.typed.is_empty() {
            vec![
                HintPart::Text("Type a label".into()),
                HintPart::Key("/".into()),
                HintPart::Text("search".into()),
                HintPart::Key("Tab".into()),
                HintPart::Text("grid".into()),
                HintPart::Key("Shift".into()),
                HintPart::Text("right click".into()),
                HintPart::Key("Esc".into()),
            ]
        } else {
            vec![
                HintPart::Query(self.typed.to_uppercase()),
                HintPart::Key("Backspace".into()),
                HintPart::Key("Esc".into()),
            ]
        };
        out.push(self.hint_bar(fonts, parts));
        out
    }

    /// The hint bar, out of the way of the labels on screen.
    fn hint_bar(&self, fonts: &mut Fonts, parts: Vec<HintPart>) -> Sprite {
        let avoid: Vec<Rect> = self
            .showing()
            .into_iter()
            .flat_map(|(i, _)| [self.targets[i].label_rect, self.targets[i].rect])
            .collect();
        let avoid = if self.grid { &[][..] } else { &avoid[..] };
        hint_bar(fonts, self.hint_area, parts, self.hint_size, avoid)
    }
}

/// The hint bar, centred at the very bottom of `area` (the monitor), where
/// it sits over i3bar or similar rather than over a window. If it would
/// cover something in `avoid` there, it goes to the top instead, unless
/// that's no better.
pub fn hint_bar(
    fonts: &mut Fonts,
    area: Rect,
    parts: Vec<HintPart>,
    size: f32,
    avoid: &[Rect],
) -> Sprite {
    let w = scene::hint_width(fonts, &parts, size).ceil() as i32;
    let h = (size * 2.0).round() as i32;
    let w = w.min(area.w - 20).max(h);
    let margin = 1;
    let x = area.cx() - w / 2;
    let bottom = Rect::new(x, area.bottom() - h - margin, w, h);
    let top = Rect::new(x, area.y + margin, w, h);
    let hits = |r: &Rect| avoid.iter().filter(|a| a.intersect(r).is_some()).count();
    let rect = if hits(&bottom) > 0 && hits(&top) < hits(&bottom) { top } else { bottom };
    Sprite { rect, kind: Kind::Hint { parts, size } }
}

/// Cells of roughly `cell` pixels covering `area`, at most `max` of them.
pub fn grid_cells(area: Rect, cell: f32, max: usize) -> Vec<Rect> {
    let mut size = cell.max(8.0);
    loop {
        let cols = ((area.w as f32 / size).round() as i32).max(1);
        let rows = ((area.h as f32 / size).round() as i32).max(1);
        if (cols * rows) as usize <= max.max(1) {
            return split(area, cols, rows);
        }
        size *= 1.15;
    }
}

/// A small grid inside one cell, for the second, finer pick.
pub fn sub_cells(cell: Rect, scale: f32, max: usize) -> Vec<Rect> {
    let n = ((cell.w.max(cell.h) as f32 / (28.0 * scale)).round() as i32).clamp(2, 5);
    let n = (n..=n).chain((2..n).rev()).find(|n| (n * n) as usize <= max).unwrap_or(2);
    split(cell, n, n)
}

fn split(area: Rect, cols: i32, rows: i32) -> Vec<Rect> {
    let mut out = Vec::with_capacity((cols * rows) as usize);
    for r in 0..rows {
        for c in 0..cols {
            let x0 = area.x + area.w * c / cols;
            let x1 = area.x + area.w * (c + 1) / cols;
            let y0 = area.y + area.h * r / rows;
            let y1 = area.y + area.h * (r + 1) / rows;
            out.push(Rect::new(x0, y0, x1 - x0, y1 - y0));
        }
    }
    out
}

/// Decides where each label goes, so it covers as little as possible.
///
/// Each kind of target has a few spots to try, in order of preference:
///
/// - icons: below, above, left, right;
/// - short text (a link): left, above, below;
/// - words found in a picture (a terminal): across the start of the word,
///   or above it on the bottom row;
/// - bigger things (buttons, fields, rows): the top-left corner, over the
///   padding.
///
/// The first spot that stays inside what the target sits in (the window,
/// or the screen for things like tray icons) and covers the least of the
/// targets (its own included) and labels wins. So an icon on the bottom row of a window
/// or in a bar at the bottom of the screen gets its label above, and one in
/// a column of checkboxes gets it to the side.
fn place_labels(fonts: &mut Fonts, targets: &mut [Target], style: &LabelStyle, screens: &[Rect]) {
    const GAP: i32 = 1;
    // What matters is the middle of each target, where its icon or text is;
    // covering a button's padding or edge is fine.
    let cores: Vec<Rect> = targets
        .iter()
        .map(|t| {
            let r = t.rect;
            let m = r.w.min(r.h) / 5;
            Rect::new(r.x + m, r.y + m, r.w - 2 * m, r.h - 2 * m)
        })
        .collect();
    let bar = menu_bar_items(targets);
    let top_row = top_row_items(targets, &bar);
    let mut windows: Vec<Rect> = Vec::new();
    for t in targets.iter() {
        if !t.window.is_empty() && !windows.contains(&t.window) {
            windows.push(t.window);
        }
    }
    let mut placed: Vec<Rect> = Vec::with_capacity(targets.len());
    for (i, t) in targets.iter_mut().enumerate() {
        let (w, h) = scene::label_size(fonts, &t.label, style);
        let r = t.rect;
        // Labels never cross onto another monitor: everything below stays
        // inside the target's own.
        let bounds = monitor_of(screens, &r);
        let window = t.window.intersect(&bounds).unwrap_or(t.window);
        // Windows tiled next to this one: a label shouldn't hang over them,
        // or it looks like theirs. (A dialog over its main window overlaps
        // it, and isn't counted.)
        let beside: Vec<Rect> =
            windows.iter().copied().filter(|w| w.intersect(&window).is_none()).collect();
        let inside = window.intersect(&r).is_some_and(|i| i.area() * 2 >= r.area());
        // Radio buttons and check boxes always get their label on the left,
        // even when that's just outside a dialog's edge.
        let toggle = matches!(t.role, role::RADIO_BUTTON | role::CHECK_BOX);
        let area = if inside && !toggle { window } else { bounds };
        let iconish = r.w * 4 <= r.h * 5 && r.w < w * 3;
        let short = r.h * 2 < h * 3;
        let below = (r.cx() - w / 2, r.bottom() + GAP);
        let above_mid = (r.cx() - w / 2, r.y - h - GAP);
        let left = (r.x - w - GAP, r.cy() - h / 2);
        let right = (r.right() + GAP, r.cy() - h / 2);
        let above_start = (r.x, r.y - h - GAP);
        let below_start = (r.x, r.bottom() + GAP);
        // The menu and toolbar rows at the top of a window: labels go below,
        // so they don't hide what's in the row (or poke into the title bar).
        let near_top = top_row[i] && r.y - area.y < 4 * h;
        // Text found in a picture may be a radio button or check box right
        // by a dialog's edge, so like those it may hang its label just
        // outside the window's side.
        let area = if t.role == 0 && short && !near_top {
            Rect::new(bounds.x, area.y, bounds.w, area.h)
        } else {
            area
        };
        let spots: Vec<(i32, i32)> = if toggle {
            vec![left]
        } else if bar[i] {
            // File, Edit, View…: below the name, tucked up into the space
            // under the text, so it sits in the seam between the menu bar and
            // whatever is below it (often a toolbar) and covers neither.
            let tucked = r.bottom() - h / 3;
            vec![(r.cx() - w / 2, tucked), (r.right() - w, tucked), (r.x, tucked), below, above_mid]
        } else if near_top && (iconish || short) {
            // Under its middle, end or start: whichever is clear of the row
            // below (a toolbar's icons, say).
            vec![below, (r.right() - w, r.bottom() + GAP), below_start]
        } else if iconish {
            vec![below, above_mid, left, right]
        } else if short && t.role == 0 {
            // Found in a picture. In a dialog there's usually room on the
            // left (a radio button's circle starts the blob); in a terminal
            // words sit close together and the label straddles the start of
            // the word instead. The cost below picks.
            vec![left, (r.x - w / 2, r.cy() - h / 2), above_start]
        } else if short {
            vec![(r.x - w + 3, r.cy() - h / 2), above_start, below_start]
        } else {
            vec![(r.x - w / 3, r.y - h / 3)]
        }; // How bad a spot is: pixels of other targets and labels it covers,
        // and a lot more if it leaves the area.
        // Spots that poke out (a word at the window's left edge, or in its
        // first line) slide back in rather than being ruled out.
        let spots: Vec<(i32, i32)> = spots
            .into_iter()
            .map(|(x, y)| {
                (
                    x.clamp(area.x, (area.right() - w).max(area.x)),
                    y.clamp(area.y, (area.bottom() - h).max(area.y)),
                )
            })
            .collect();
        let cost = |(x, y): (i32, i32)| -> i64 {
            let c = Rect::new(x, y, w, h);
            let mut cost = 0;
            if !area.contains(&c) {
                cost += 1 << 30;
            }
            // Covering the target's own text counts too, so a word on the
            // bottom row gets its label above rather than across itself.
            for o in &cores {
                if let Some(hit) = c.intersect(o) {
                    cost += hit.area();
                }
            }
            for p in &placed {
                if let Some(hit) = c.intersect(p) {
                    cost += hit.area() * 8;
                }
            }
            for o in &beside {
                if let Some(hit) = c.intersect(o) {
                    cost += hit.area() * 4;
                }
            }
            cost
        };
        let mut best = spots[0];
        let mut best_cost = cost(best);
        for &s in &spots[1..] {
            let c = cost(s);
            if c < best_cost {
                best = s;
                best_cost = c;
            }
        }
        let (mut x, mut y) = best;
        // Above the target (fully), so nudges should go further up.
        let up = best.1 + h <= r.y;
        let mut cand = Rect::new(x, y, w, h);
        // Still mostly on top of an earlier label: slide along, away from the
        // target. A sliver of overlap is fine and not worth moving for.
        for _ in 0..6 {
            let Some(hit) = placed
                .iter()
                .find(|p| p.intersect(&cand).is_some_and(|i| i.area() * 4 > cand.area()))
            else {
                break;
            };
            if !(iconish || short) && hit.right() + 2 + w <= r.right().max(hit.right() + w + 2) {
                x = hit.right() + 2;
            } else if up {
                y = hit.y - h - GAP;
            } else {
                y = hit.bottom() + GAP;
            }
            cand = Rect::new(x, y, w, h);
        }
        // Nudging may have pushed it out (into a title bar, say): back in.
        let x = cand.x.clamp(area.x, (area.right() - w).max(area.x));
        let y = cand.y.clamp(area.y, (area.bottom() - h).max(area.y));
        t.label_rect = Rect::new(x, y, w, h);
        placed.push(t.label_rect);
    }
}

/// The monitor `r` is on: the one holding its middle, or else the one it
/// overlaps most, or else the nearest.
fn monitor_of(screens: &[Rect], r: &Rect) -> Rect {
    if let Some(m) = screens.iter().find(|m| m.contains_point(r.cx(), r.cy())) {
        return *m;
    }
    let overlap = |m: &Rect| m.intersect(r).map_or(0, |i| i.area());
    if let Some(m) = screens.iter().filter(|m| overlap(m) > 0).max_by_key(|m| overlap(m)) {
        return *m;
    }
    let far = |m: &Rect| {
        let (dx, dy) = ((m.cx() - r.cx()) as i64, (m.cy() - r.cy()) as i64);
        dx * dx + dy * dy
    };
    screens.iter().min_by_key(|m| far(m)).copied().unwrap_or(Rect::new(
        -(1 << 14),
        -(1 << 14),
        1 << 15,
        1 << 15,
    ))
}

/// Which targets are in the top rows of their window: nothing else that's
/// clickable sits above them, apart from the menu bar. That's the menu bar
/// itself and a toolbar under it, not the second row of a form.
///
/// Text found in a picture with another line of text right under it is
/// the start of a block of text (a terminal, say), not a menu bar: a label
/// below it would cover the next line.
fn top_row_items(targets: &[Target], bar: &[bool]) -> Vec<bool> {
    let side_by_side = |a: &Rect, b: &Rect| a.x < b.right() && a.right() > b.x;
    targets
        .iter()
        .map(|t| {
            let r = &t.rect;
            let above = targets.iter().enumerate().any(|(j, o)| {
                !bar[j]
                    && o.window == t.window
                    && o.rect.bottom() <= r.y + 2
                    && side_by_side(&o.rect, r)
            });
            let next_line = t.role == 0
                && targets.iter().any(|o| {
                    o.role == 0
                        && o.window == t.window
                        && (-2..=r.h / 3).contains(&(o.rect.y - r.bottom()))
                        && o.rect.h * 3 >= r.h * 2
                        && o.rect.h * 2 <= r.h * 3
                        && side_by_side(&o.rect, r)
                });
            !above && !next_line
        })
        .collect()
}

/// Which targets are the entries of a menu bar: menus sitting side by side
/// in a row (pop-up menus run top to bottom instead).
fn menu_bar_items(targets: &[Target]) -> Vec<bool> {
    let is_menu = |t: &Target| matches!(t.role, role::MENU | role::MENU_ITEM) && t.rect.h < 48;
    targets
        .iter()
        .enumerate()
        .map(|(i, t)| {
            is_menu(t)
                && targets.iter().enumerate().any(|(j, o)| {
                    j != i
                        && is_menu(o)
                        && o.window == t.window
                        && (o.rect.cy() - t.rect.cy()).abs() <= 4
                        && (o.rect.x >= t.rect.right() || o.rect.right() <= t.rect.x)
                })
        })
        .collect()
}

/// Orders targets and gives them labels (fresh or remembered).
///
/// Each screen's labels start with that screen's keys: `screen[i]` is
/// target i's screen and `first[s]` the keys labels on screen s start
/// with; the other keys of a label come from `rest`. Labels have at least
/// `min_len` keys. On a screen,
/// the focused window's targets come first (so they get the most
/// comfortable labels), then the other windows' in reading order, each
/// window's own targets in reading order too.
///
/// With stable labels, `stable` holds the store and each screen's name.
pub fn label_targets(
    targets: &mut Vec<Target>,
    screen: &[usize],
    first: &[Vec<char>],
    rest: &[char],
    min_len: usize,
    focused: Rect,
    mut stable: Option<(&mut labels::Store, &[String])>,
) -> Vec<String> {
    let mut order: Vec<usize> = Vec::with_capacity(targets.len());
    let mut out: Vec<String> = Vec::with_capacity(targets.len());
    for (s, starts) in first.iter().enumerate() {
        let mine: Vec<usize> = (0..targets.len()).filter(|&i| screen[i] == s).collect();
        if mine.is_empty() {
            continue;
        }
        // Windows: the focused one, then the rest top to bottom, left to
        // right; things outside any window (tray icons) last.
        let mut windows: Vec<Rect> = Vec::new();
        for &i in &mine {
            if !windows.contains(&targets[i].window) {
                windows.push(targets[i].window);
            }
        }
        let rank: Vec<usize> = labels::reading_order(&windows);
        windows = rank.iter().map(|&k| windows[k]).collect();
        windows.sort_by_key(|w| (w.is_empty(), *w != focused));
        let start = order.len();
        for w in &windows {
            let inside: Vec<usize> =
                mine.iter().copied().filter(|&i| targets[i].window == *w).collect();
            let rects: Vec<Rect> = inside.iter().map(|&i| targets[i].rect).collect();
            order.extend(labels::reading_order(&rects).into_iter().map(|k| inside[k]));
        }
        let here = &order[start..];
        let codes = match stable.as_mut() {
            Some((store, names)) => {
                let mut seen: std::collections::HashMap<(String, u32, String), usize> =
                    Default::default();
                let ids: Vec<labels::Identity> = here
                    .iter()
                    .map(|&i| {
                        let t = &targets[i];
                        let n = seen.entry((t.app.clone(), t.role, t.name.clone())).or_insert(0);
                        let id = labels::Identity::new(t.role, &t.name, t.rect, t.window, *n);
                        *n += 1;
                        labels::Identity(format!("{}|{}", t.app, id.0))
                    })
                    .collect();
                let name = names.get(s).map(String::as_str).unwrap_or("screen");
                store.assign(&format!("screen:{name}"), &ids, starts, rest)
            }
            None => labels::codes_from(here.len(), starts, rest, min_len),
        };
        out.extend(codes);
    }
    let mut sorted: Vec<Target> = order.iter().map(|&i| targets[i].clone()).collect();
    std::mem::swap(targets, &mut sorted);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Theme;

    fn target(x: i32, y: i32, name: &str) -> Target {
        Target {
            rect: Rect::new(x, y, 60, 24),
            name: name.into(),
            role: role::PUSH_BUTTON,
            label: String::new(),
            label_rect: Rect::default(),
            window: Rect::new(0, 0, 800, 600),
            app: "app".into(),
        }
    }

    fn key(c: char, mods: u16) -> Key {
        Key { code: 0, keysym: c as u32, base: c as u32, ch: Some(c), mods }
    }

    fn special(s: u32) -> Key {
        Key { code: 0, keysym: s, base: s, ch: None, mods: 0 }
    }

    fn hints(n: usize) -> Hints {
        let mut fonts = Fonts::new();
        let mut ts: Vec<Target> = (0..n)
            .map(|i| {
                target(10 + 70 * (i as i32 % 10), 10 + 30 * (i as i32 / 10), &format!("Button {i}"))
            })
            .collect();
        let alphabet: Vec<char> = "asdf".chars().collect();
        let screen = vec![0; ts.len()];
        let labels = label_targets(
            &mut ts,
            &screen,
            std::slice::from_ref(&alphabet),
            &alphabet,
            1,
            Rect::new(0, 0, 800, 600),
            None,
        );
        let setup = Setup {
            alphabet,
            style: LabelStyle { theme: Theme::Dark, size: 13.0 },
            hide_until_typed: false,
            forced: None,
            start_in_search: false,
            grid: false,
            screens: vec![Rect::new(0, 0, 800, 600)],
            hint_area: Rect::new(0, 0, 800, 600),
        };
        Hints::new(&mut fonts, ts, labels, setup)
    }

    #[test]
    fn each_screen_gets_its_own_keys() {
        // Two windows side by side on the left screen (the right one has
        // focus), one window on the right screen.
        let left_a = Rect::new(0, 0, 400, 600);
        let left_b = Rect::new(400, 0, 400, 600);
        let right = Rect::new(800, 0, 800, 600);
        let mut ts: Vec<Target> = Vec::new();
        for (w, n) in [(left_a, 3), (left_b, 3), (right, 5)] {
            for i in 0..n {
                let mut t = target(w.x + 10 + 70 * i, 10, &format!("{} {i}", w.x));
                t.window = w;
                ts.push(t);
            }
        }
        let screen: Vec<usize> = ts.iter().map(|t| usize::from(t.window == right)).collect();
        let keys = vec!["asdf".chars().collect::<Vec<_>>(), "jkl".chars().collect()];
        let all: Vec<char> = "asdfjkl".chars().collect();
        let labels = label_targets(&mut ts, &screen, &keys, &all, 2, left_b, None);
        for (t, l) in ts.iter().zip(&labels) {
            let mine = if t.window == right { "jkl" } else { "asdf" };
            assert!(l.starts_with(|c| mine.contains(c)), "{l} on {:?}", t.window);
        }
        // Always two keys, even where one would do.
        assert!(labels.iter().all(|l| l.len() == 2), "{labels:?}");
        // The focused window comes first on its screen.
        assert_eq!(ts[0].window, left_b);
        assert_eq!(labels[0], "aa");
        // No label starts another.
        for a in &labels {
            for b in &labels {
                assert!(a == b || !b.starts_with(a.as_str()));
            }
        }
    }

    #[test]
    fn labels_stay_on_their_own_monitor() {
        // Two monitors side by side. Things right at the left edge of the
        // right one: a radio button, a word found in a picture, a toolbar
        // icon in a window that also reaches onto the left monitor.
        let left = Rect::new(0, 0, 1920, 1080);
        let right = Rect::new(1920, 0, 2560, 1440);
        let dialog = Rect::new(1920, 100, 600, 400);
        let wide = Rect::new(1500, 600, 1000, 400);
        let mut ts = [
            with_role(Rect::new(1922, 200, 18, 18), role::RADIO_BUTTON),
            with_role(Rect::new(1921, 260, 60, 14), 0),
            with_role(Rect::new(1922, 640, 24, 24), role::PUSH_BUTTON),
        ];
        ts[0].window = dialog;
        ts[1].window = dialog;
        ts[2].window = wide;
        let style = LabelStyle { theme: Theme::Dark, size: 13.0 };
        place_labels(&mut Fonts::new(), &mut ts, &style, &[left, right]);
        for t in &ts {
            assert!(right.contains(&t.label_rect), "crossed over: {:?}", t.label_rect);
        }
    }

    #[test]
    fn terminal_labels_stay_in_their_tile() {
        // A terminal tiled to the right of another window; its first line
        // starts a pixel below the window's top.
        let left = Rect::new(2, 20, 346, 657);
        let term = Rect::new(353, 21, 344, 655);
        let words = [(352, 22, 38, 17), (393, 22, 44, 17), (353, 39, 20, 17), (376, 39, 37, 17)];
        let mut ts: Vec<Target> = words
            .iter()
            .zip(["f", "g", "q", "w"])
            .map(|(&(x, y, w, h), l)| Target {
                rect: Rect::new(x, y, w, h),
                label: l.into(),
                window: term,
                ..Default::default()
            })
            .collect();
        let mut other = with_role(Rect::new(138, 32, 210, 32), role::COMBO_BOX);
        other.window = left;
        ts.insert(0, other);
        let style = LabelStyle { theme: Theme::Dark, size: 13.0 };
        place_labels(&mut Fonts::new(), &mut ts, &style, &[Rect::new(0, 0, 1400, 700)]);
        for t in &ts[1..] {
            assert!(t.label_rect.y >= term.y, "in the title bar: {:?}", t.label_rect);
            assert!(t.label_rect.intersect(&left).is_none(), "over the next window: {t:?}");
        }
    }

    #[test]
    fn a_drop_down_arrow_in_a_form_gets_its_label_beside_it() {
        // A form: a drop-down, then a drop-down you can type into (its arrow
        // is a target of its own), then a text field.
        let window = Rect::new(440, 240, 520, 400);
        let mut ts = [
            with_role(Rect::new(576, 270, 250, 34), role::COMBO_BOX),
            with_role(Rect::new(576, 312, 214, 34), role::TEXT),
            with_role(Rect::new(790, 312, 36, 34), role::COMBO_BOX),
            with_role(Rect::new(576, 354, 250, 34), role::TEXT),
        ];
        place(&mut ts, window, Rect::new(0, 0, 1400, 900));
        let arrow = &ts[2];
        assert!(arrow.label_rect.x >= arrow.rect.right(), "right of it: {:?}", arrow.label_rect);
        for t in &ts {
            assert!(arrow.label_rect.intersect(&t.rect).is_none(), "covers {:?}", t.rect);
        }
    }

    fn icon(x: i32, y: i32) -> Target {
        Target {
            rect: Rect::new(x, y, 24, 24),
            name: String::new(),
            role: role::PUSH_BUTTON,
            label: "as".into(),
            label_rect: Rect::default(),
            ..Default::default()
        }
    }

    fn place(ts: &mut [Target], window: Rect, screen: Rect) {
        let style = LabelStyle { theme: Theme::Dark, size: 13.0 };
        for t in ts.iter_mut() {
            t.window = window;
        }
        place_labels(&mut Fonts::new(), ts, &style, &[screen]);
    }

    #[test]
    fn icon_labels_go_below_unless_theres_no_room() {
        let window = Rect::new(0, 0, 800, 600);
        let screen = Rect::new(0, 0, 800, 630);
        // A toolbar icon, a status line icon at the window's bottom, and a
        // tray icon in a bar below the window.
        let mut ts = [icon(100, 10), icon(100, 574), icon(700, 604)];
        place(&mut ts, window, screen);
        let [top, bottom, tray] = &ts;
        assert!(top.label_rect.y >= top.rect.bottom(), "below: {:?}", top.label_rect);
        assert_eq!(top.label_rect.cx(), top.rect.cx(), "centred under it");
        assert!(bottom.label_rect.bottom() <= bottom.rect.y, "above: {:?}", bottom.label_rect);
        assert!(tray.label_rect.bottom() <= tray.rect.y, "above the tray: {:?}", tray.label_rect);
        for t in &ts {
            assert!(
                t.label_rect.intersect(&t.rect).is_none(),
                "covers the icon: {:?}",
                t.label_rect
            );
        }
    }

    #[test]
    fn checkboxes_in_a_column_get_labels_beside_them() {
        let window = Rect::new(0, 0, 800, 600);
        let mut ts: Vec<Target> = (0..4).map(|i| icon(60, 100 + i * 26)).collect();
        place(&mut ts, window, window);
        for (i, t) in ts.iter().enumerate() {
            for (j, o) in ts.iter().enumerate() {
                if i != j {
                    assert!(
                        t.label_rect.intersect(&o.rect).is_none(),
                        "label {i} covers checkbox {j}"
                    );
                }
            }
        }
    }

    #[test]
    fn words_at_the_left_edge_keep_their_own_labels() {
        // Two terminal lines starting at the window's edge.
        let window = Rect::new(0, 20, 800, 600);
        let word = |y: i32, label: &str| Target {
            rect: Rect::new(2, y, 40, 16),
            name: String::new(),
            role: 0,
            label: label.into(),
            label_rect: Rect::default(),
            ..Default::default()
        };
        let mut ts = [word(24, "a"), word(42, "s")];
        place(&mut ts, window, Rect::new(0, 0, 800, 640));
        assert!(window.contains(&ts[0].label_rect) && window.contains(&ts[1].label_rect), "{ts:?}");
        // Next to each other, at most touching: neither hides the other.
        let overlap = ts[0].label_rect.intersect(&ts[1].label_rect).map_or(0, |i| i.area());
        assert!(overlap * 4 <= ts[0].label_rect.area(), "labels overlap: {ts:?}");
        assert!(ts[1].label_rect.y > ts[0].label_rect.y, "in line order: {ts:?}");
    }

    fn with_role(r: Rect, role: u32) -> Target {
        Target {
            rect: r,
            name: String::new(),
            role,
            label: "as".into(),
            label_rect: Rect::default(),
            ..Default::default()
        }
    }

    #[test]
    fn menu_bar_labels_go_below_the_menus() {
        let window = Rect::new(0, 20, 800, 600);
        let mut ts: Vec<Target> = [(4, 38), (46, 40), (90, 42), (136, 40)]
            .iter()
            .map(|&(x, w)| with_role(Rect::new(x, 20, w, 26), role::MENU))
            .collect();
        // A pop-up menu's items, one under the other, aren't a menu bar.
        ts.push(with_role(Rect::new(300, 200, 160, 26), role::MENU_ITEM));
        ts.push(with_role(Rect::new(300, 226, 160, 26), role::MENU_ITEM));
        assert_eq!(menu_bar_items(&ts), [true, true, true, true, false, false]);
        place(&mut ts, window, Rect::new(0, 0, 800, 640));
        for t in &ts[..4] {
            // Under the name: at most the bottom third of the row.
            let r = t.rect;
            assert!(t.label_rect.y >= r.y + r.h * 2 / 3, "below: {r:?} {:?}", t.label_rect);
            assert_eq!(t.label_rect.cx(), r.cx(), "centred under the name");
        }
    }

    #[test]
    fn radio_buttons_get_labels_on_their_left() {
        // GTK 3 radio buttons: the circle and its text, right by a dialog's
        // edge, one under the other.
        let window = Rect::new(400, 200, 500, 300);
        let mut ts: Vec<Target> = (0..3)
            .map(|i| with_role(Rect::new(408, 240 + i * 24, 220, 22), role::RADIO_BUTTON))
            .collect();
        place(&mut ts, window, Rect::new(0, 0, 1400, 900));
        for t in &ts {
            assert!(
                t.label_rect.right() <= t.rect.x,
                "left of it: {:?} {:?}",
                t.rect,
                t.label_rect
            );
            assert!((t.label_rect.cy() - t.rect.cy()).abs() <= 1, "level with it");
        }
    }

    #[test]
    fn things_near_the_top_get_labels_below() {
        // A menu bar and a toolbar found in a picture of a window (no roles):
        // words at the very top, icons under them.
        let window = Rect::new(100, 100, 600, 400);
        let mut ts: Vec<Target> =
            [(104, 106, 28, 14), (140, 106, 30, 14), (106, 132, 24, 24), (140, 132, 24, 24)]
                .iter()
                .map(|&(x, y, w, h)| with_role(Rect::new(x, y, w, h), 0))
                .collect();
        place(&mut ts, window, Rect::new(0, 0, 1400, 900));
        for t in &ts {
            assert!(t.label_rect.y >= t.rect.bottom(), "below: {:?} {:?}", t.rect, t.label_rect);
            assert!(t.label_rect.intersect(&t.rect).is_none(), "covers it: {:?}", t.label_rect);
        }
    }

    #[test]
    fn picture_text_with_room_on_the_left_gets_its_label_there() {
        // A radio button found in a picture: its circle and text as one blob,
        // with empty dialog space to its left.
        let window = Rect::new(100, 100, 600, 400);
        let mut ts = [with_role(Rect::new(140, 300, 220, 16), 0)];
        place(&mut ts, window, Rect::new(0, 0, 1400, 900));
        assert!(ts[0].label_rect.right() <= ts[0].rect.x, "left of it: {:?}", ts[0].label_rect);
    }

    #[test]
    fn picture_text_at_a_dialogs_edge_hangs_its_label_outside() {
        // A radio button's circle 9 px inside a dialog: no room on the left
        // inside it.
        let window = Rect::new(440, 240, 520, 400);
        let mut ts = [with_role(Rect::new(449, 368, 319, 23), 0)];
        place(&mut ts, window, Rect::new(0, 0, 1400, 900));
        assert!(ts[0].label_rect.right() <= ts[0].rect.x, "left of it: {:?}", ts[0].label_rect);
    }

    #[test]
    fn the_hint_bar_dodges_labels() {
        let mut fonts = Fonts::new();
        let area = Rect::new(0, 0, 1000, 800);
        let parts = || vec![HintPart::Text("Type a label".into())];
        let free = hint_bar(&mut fonts, area, parts(), 12.0, &[]);
        assert!(free.rect.bottom() > 700, "at the bottom: {:?}", free.rect);
        let under = [Rect::new(450, 760, 100, 30)];
        let moved = hint_bar(&mut fonts, area, parts(), 12.0, &under);
        assert!(moved.rect.y < 100, "moved to the top: {:?}", moved.rect);
        // Something in the way at both ends: stays at the bottom.
        let both = [Rect::new(0, 0, 1000, 50), Rect::new(0, 750, 1000, 50)];
        assert!(hint_bar(&mut fonts, area, parts(), 12.0, &both).rect.bottom() > 700);
    }

    #[test]
    fn grids_cover_the_area() {
        let area = Rect::new(100, 50, 1000, 600);
        let cells = grid_cells(area, 100.0, 676);
        assert_eq!(cells.len(), 60);
        let total: i64 = cells.iter().map(Rect::area).sum();
        assert_eq!(total, area.area());
        // Too many cells for the labels: they get bigger.
        assert!(grid_cells(area, 10.0, 100).len() <= 100);
        let sub = sub_cells(cells[0], 1.0, 26);
        assert!(sub.len() >= 4 && sub.len() <= 25);
        assert_eq!(sub.iter().map(Rect::area).sum::<i64>(), cells[0].area());
    }

    #[test]
    fn typing_a_label_clicks_it() {
        let mut h = hints(3);
        assert!(matches!(h.key(key('s', 0)), Outcome::Click(1, ClickKind::LEFT)));
    }

    #[test]
    fn two_letter_labels_narrow_down_first() {
        let mut h = hints(10);
        assert!(matches!(h.key(key('a', 0)), Outcome::Redraw));
        assert!(matches!(h.key(key('z', 0)), Outcome::Nothing), "not a label key");
        match h.key(key('s', SHIFT)) {
            Outcome::Click(i, k) => {
                assert_eq!(h.targets[i].label, "as");
                assert_eq!(k, ClickKind::RIGHT);
            }
            _ => panic!("expected a click"),
        }
    }

    #[test]
    fn wrong_letters_bump_and_backspace_undoes() {
        let mut h = hints(10);
        h.key(key('d', 0));
        // "dd" etc. may not exist with 10 labels from "asdf".
        let before = h.label_matches().len();
        h.key(special(sym::BACKSPACE));
        assert!(h.label_matches().len() > before);
        assert!(matches!(h.key(special(sym::ESCAPE)), Outcome::Cancel));
    }

    #[test]
    fn search_finds_by_name() {
        let mut h = hints(12);
        h.key(key('/', 0));
        for c in "button 1".chars() {
            h.key(key(c, 0));
        }
        // "Button 1", "Button 10", "Button 11".
        assert_eq!(h.search_matches().len(), 3);
        h.key(special(sym::TAB));
        match h.key(special(sym::RETURN)) {
            Outcome::Click(i, _) => assert_eq!(h.targets[i].name, "Button 10"),
            _ => panic!("expected a click"),
        }
    }

    #[test]
    fn labels_stay_inside_the_window() {
        let h = hints(30);
        for t in &h.targets {
            assert!(Rect::new(0, 0, 800, 600).contains(&t.label_rect), "{:?}", t.label_rect);
        }
    }
}
