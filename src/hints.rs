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

#[derive(Debug, Clone)]
pub struct Target {
    /// The element, in screen pixels.
    pub rect: Rect,
    pub name: String,
    pub role: u32,
    pub label: String,
    /// Where the label is drawn.
    pub label_rect: Rect,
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
    /// The focused window, for placing the hint bar.
    pub window: Rect,
    hide_until_typed: bool,
    hint_size: f32,
    grid: bool,
}

pub struct Setup {
    pub alphabet: Vec<char>,
    pub style: LabelStyle,
    pub window: Rect,
    pub hide_until_typed: bool,
    pub forced: Option<ClickKind>,
    pub start_in_search: bool,
    /// The targets are grid cells: outline them and centre their labels.
    pub grid: bool,
    /// Labels are kept inside this (the whole screen).
    pub bounds: Rect,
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
            place_labels(fonts, &mut targets, &s.style, s.bounds);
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
            window: s.window,
            hide_until_typed: s.hide_until_typed,
            hint_size,
            grid: s.grid,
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

    fn hint_bar(&self, fonts: &mut Fonts, parts: Vec<HintPart>) -> Sprite {
        hint_bar(fonts, self.window, parts, self.hint_size)
    }
}

/// The hint bar, centred near the bottom of `area`.
pub fn hint_bar(fonts: &mut Fonts, area: Rect, parts: Vec<HintPart>, size: f32) -> Sprite {
    let w = scene::hint_width(fonts, &parts, size).ceil() as i32;
    let h = (size * 2.4).round() as i32;
    let w = w.min(area.w - 20).max(h);
    let rect = Rect::new(area.cx() - w / 2, area.bottom() - h - (size * 1.6) as i32, w, h);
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

/// Decides where each label goes: centred on small things, at the left of
/// wide ones, nudged so labels don't cover each other.
fn place_labels(fonts: &mut Fonts, targets: &mut [Target], style: &LabelStyle, bounds: Rect) {
    let mut placed: Vec<Rect> = Vec::with_capacity(targets.len());
    for t in targets.iter_mut() {
        let (w, h) = scene::label_size(fonts, &t.label, style);
        let r = t.rect;
        // Icons get the label in the middle. Short text (a link, a word)
        // gets it just to its left, and taller things (buttons, fields,
        // rows) get it on their top-left corner, over the padding, so the
        // text stays readable either way.
        let iconish = r.w * 4 <= r.h * 5 && r.w < w * 3;
        let short = r.h * 2 < h * 3;
        let (mut x, mut y) = if iconish {
            (r.cx() - w / 2, r.cy() - h / 2)
        } else if short && t.role == 0 {
            // Words found in a picture sit close together (a terminal), so
            // the label straddles the start of the word instead.
            (r.x - w / 2, r.cy() - h / 2)
        } else if short {
            (r.x - w + 3, r.cy() - h / 2)
        } else {
            (r.x - w / 3, r.y - h / 3)
        };
        let small = iconish || short;
        let mut cand = Rect::new(x, y, w, h);
        // Slide right (within the element), then down, to dodge earlier labels.
        for _ in 0..6 {
            let Some(hit) = placed.iter().find(|p| p.intersect(&cand).is_some()) else { break };
            if hit.right() + 2 + w <= r.right().max(hit.right() + w + 2) && !small {
                x = hit.right() + 2;
            } else {
                y = hit.bottom() + 1;
            }
            cand = Rect::new(x, y, w, h);
        }
        // Keep it on screen, inside the window.
        let x = cand.x.clamp(bounds.x, (bounds.right() - w).max(bounds.x));
        let y = cand.y.clamp(bounds.y, (bounds.bottom() - h).max(bounds.y));
        t.label_rect = Rect::new(x, y, w, h);
        placed.push(t.label_rect);
    }
}

/// Orders targets for reading and gives them labels (fresh or remembered).
pub fn label_targets(
    targets: &mut Vec<Target>,
    alphabet: &[char],
    stable: Option<(&mut labels::Store, &str)>,
    window: Rect,
) -> Vec<String> {
    let order = labels::reading_order(&targets.iter().map(|t| t.rect).collect::<Vec<_>>());
    let mut sorted: Vec<Target> = order.iter().map(|&i| targets[i].clone()).collect();
    std::mem::swap(targets, &mut sorted);
    match stable {
        Some((store, app)) => {
            let mut seen: std::collections::HashMap<(u32, String), usize> = Default::default();
            let ids: Vec<labels::Identity> = targets
                .iter()
                .map(|t| {
                    let n = seen.entry((t.role, t.name.clone())).or_insert(0);
                    let id = labels::Identity::new(t.role, &t.name, t.rect, window, *n);
                    *n += 1;
                    id
                })
                .collect();
            store.assign(app, &ids, alphabet)
        }
        None => labels::codes(targets.len(), alphabet, 1),
    }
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
        let labels = label_targets(&mut ts, &alphabet, None, Rect::new(0, 0, 800, 600));
        let setup = Setup {
            alphabet,
            style: LabelStyle { theme: Theme::Dark, size: 13.0 },
            window: Rect::new(0, 0, 800, 600),
            hide_until_typed: false,
            forced: None,
            start_in_search: false,
            grid: false,
            bounds: Rect::new(0, 0, 800, 600),
        };
        Hints::new(&mut fonts, ts, labels, setup)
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
