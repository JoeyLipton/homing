//! Picking the letters for each label.
//!
//! Labels in one view all have the same length, so no label is the start
//! of another and you always know how many keys to press. (With more than
//! one screen, each screen's labels start with keys of its own, and the
//! length is the same on each screen.) The most
//! comfortable combinations (home row first) are used first, and they're
//! handed out in reading order, so labels that start with the same letter
//! sit near each other.
//!
//! With stable labels, a button keeps its label from one time to the next.
//! Buttons are recognised by app, role and name (and, for buttons without
//! a name, roughly where they are in the window).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::a11y::Rect;

/// `n` labels of equal length from `alphabet`, most comfortable first,
/// sorted alphabetically (by the alphabet's own order).
pub fn codes(n: usize, alphabet: &[char], min_len: usize) -> Vec<String> {
    codes_from(n, alphabet, alphabet, min_len)
}

/// Like `codes`, but the first key of each label comes from `first` and
/// the others from `rest`.
pub fn codes_from(n: usize, first: &[char], rest: &[char], min_len: usize) -> Vec<String> {
    if n == 0 || first.is_empty() || rest.len() < 2 {
        return Vec::new();
    }
    let mut len = min_len.max(1);
    while room(first, rest, len).is_some_and(|c| c < n) {
        len += 1;
    }
    let mut all = comfortable(first, rest, len, n);
    all.truncate(n);
    let pos = |set: &[char], c: char| set.iter().position(|&a| a == c).unwrap_or(usize::MAX);
    let key = |s: &String| -> Vec<usize> {
        s.chars().enumerate().map(|(i, c)| pos(if i == 0 { first } else { rest }, c)).collect()
    };
    all.sort_by_key(key);
    all
}

/// How many labels of length `len` there are (None if too many to count).
fn room(first: &[char], rest: &[char], len: usize) -> Option<usize> {
    rest.len().checked_pow(len as u32 - 1)?.checked_mul(first.len())
}

/// At least `n` codes of length `len` (first key from `first`, the others
/// from `rest`), cheapest first. The cost of a code is the sum of its
/// keys' positions in their lists (so "aa" beats "az").
fn comfortable(first: &[char], rest: &[char], len: usize, n: usize) -> Vec<String> {
    // Only keys up to some position are needed for n codes; widen until
    // there are enough.
    let most = first.len().max(rest.len());
    let mut limit = 1;
    let fits = |limit: usize| {
        room(&first[..limit.min(first.len())], &rest[..limit.min(rest.len())], len)
            .is_none_or(|c| c >= n)
    };
    while limit < most && !fits(limit) {
        limit += 1;
    }
    let cap = |i: usize| if i == 0 { limit.min(first.len()) } else { limit.min(rest.len()) };
    let mut out: Vec<(usize, usize, Vec<usize>)> = Vec::new();
    let mut idx = vec![0usize; len];
    loop {
        let cost: usize = idx.iter().sum();
        let worst = *idx.iter().max().unwrap_or(&0);
        out.push((cost, worst, idx.clone()));
        // Odometer over 0..cap(i).
        let mut i = len;
        loop {
            if i == 0 {
                out.sort();
                return out
                    .into_iter()
                    .map(|(_, _, v)| {
                        v.into_iter()
                            .enumerate()
                            .map(|(i, j)| if i == 0 { first[j] } else { rest[j] })
                            .collect()
                    })
                    .collect();
            }
            i -= 1;
            idx[i] += 1;
            if idx[i] < cap(i) {
                break;
            }
            idx[i] = 0;
        }
    }
}

/// Reading order: rows top to bottom (things within a few pixels of each
/// other's middle count as one row), then left to right.
pub fn reading_order(rects: &[Rect]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..rects.len()).collect();
    order.sort_by_key(|&i| (rects[i].cy(), rects[i].x));
    // Group into rows.
    let mut rows: Vec<Vec<usize>> = Vec::new();
    for i in order {
        let r = rects[i];
        match rows.last_mut() {
            Some(row)
                if (rects[row[0]].cy() - r.cy()).abs() <= (r.h.min(rects[row[0]].h) / 2).max(4) =>
            {
                row.push(i)
            }
            _ => rows.push(vec![i]),
        }
    }
    rows.into_iter()
        .flat_map(|mut row| {
            row.sort_by_key(|&i| rects[i].x);
            row
        })
        .collect()
}

/// What makes a button "the same button" next time.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Identity(pub String);

impl Identity {
    /// `nth` counts earlier elements with the same role and name, so a list
    /// of "Reply" buttons keeps its order.
    pub fn new(role: u32, name: &str, rect: Rect, window: Rect, nth: usize) -> Identity {
        let name = name.trim();
        if name.is_empty() {
            // Unnamed: where it sits in the window, on a coarse grid, measured
            // from the nearest edge so resizing the window moves less.
            let rx = rect.cx() - window.x;
            let ry = rect.cy() - window.y;
            let fx = if rx > window.w / 2 { -(window.w - rx) } else { rx };
            let fy = if ry > window.h / 2 { -(window.h - ry) } else { ry };
            Identity(format!("{role}@{},{}", fx / 24, fy / 24))
        } else {
            let short: String = name.chars().take(80).collect();
            Identity(format!("{role}:{short}#{nth}"))
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct AppLabels {
    /// identity → (label, last used, as a counter).
    labels: HashMap<String, (String, u64)>,
}

/// Remembered labels, per app.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Store {
    apps: HashMap<String, AppLabels>,
    clock: u64,
    #[serde(skip)]
    dirty: bool,
}

const MAX_PER_APP: usize = 1500;

impl Store {
    pub fn path() -> PathBuf {
        crate::config::state_home().join("labels.json")
    }

    pub fn load() -> Store {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&mut self) {
        if !self.dirty {
            return;
        }
        let path = Self::path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(text) = serde_json::to_string(self) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, &path).is_ok() {
                self.dirty = false;
            }
        }
    }

    pub fn clear(&mut self) {
        self.apps.clear();
        self.dirty = true;
        self.save();
    }

    pub fn count(&self) -> usize {
        self.apps.values().map(|a| a.labels.len()).sum()
    }

    /// Labels for `ids` (in reading order), reusing remembered ones where
    /// they still fit. Each label starts with a key from `first`; the
    /// others come from `rest`.
    pub fn assign(
        &mut self,
        app: &str,
        ids: &[Identity],
        first: &[char],
        rest: &[char],
    ) -> Vec<String> {
        if first.is_empty() || rest.len() < 2 {
            return vec![String::new(); ids.len()];
        }
        let len = if ids.len() <= first.len() * rest.len() { 2 } else { 3 };
        let starts: HashSet<char> = first.iter().copied().collect();
        let valid: HashSet<char> = rest.iter().copied().collect();
        let fits = |label: &str| {
            label
                .chars()
                .enumerate()
                .all(|(i, c)| if i == 0 { starts.contains(&c) } else { valid.contains(&c) })
        };
        self.clock += 1;
        let now = self.clock;
        let entry = self.apps.entry(app.to_string()).or_default();
        let mut used: HashSet<String> = HashSet::new();
        let mut out: Vec<Option<String>> = vec![None; ids.len()];
        for (i, id) in ids.iter().enumerate() {
            if let Some((label, _)) = entry.labels.get(&id.0)
                && label.chars().count() == len
                && fits(label)
                && !used.contains(label)
            {
                used.insert(label.clone());
                out[i] = Some(label.clone());
            }
        }
        // New buttons get the most comfortable labels nobody else has.
        let total = room(first, rest, len).unwrap_or(usize::MAX);
        let mut pool = comfortable(first, rest, len, total.min(ids.len() + used.len() + 1))
            .into_iter()
            .chain(codes_from(total, first, rest, len))
            .filter(|c| !used.contains(c));
        let mut handed: HashSet<String> = HashSet::new();
        let labels: Vec<String> = out
            .into_iter()
            .map(|o| {
                o.unwrap_or_else(|| {
                    let l = pool.by_ref().find(|c| !handed.contains(c)).unwrap_or_default();
                    handed.insert(l.clone());
                    l
                })
            })
            .collect();
        for (id, label) in ids.iter().zip(&labels) {
            let old = entry.labels.insert(id.0.clone(), (label.clone(), now));
            if old.as_ref().map(|o| &o.0) != Some(label) {
                self.dirty = true;
            }
        }
        if entry.labels.len() > MAX_PER_APP {
            let mut by_age: Vec<(u64, String)> =
                entry.labels.iter().map(|(k, (_, t))| (*t, k.clone())).collect();
            by_age.sort();
            for (_, k) in by_age.into_iter().take(entry.labels.len() - MAX_PER_APP) {
                entry.labels.remove(&k);
            }
            self.dirty = true;
        }
        labels
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn abc(s: &str) -> Vec<char> {
        s.chars().collect()
    }

    fn prefix_free(v: &[String]) -> bool {
        v.iter().all(|a| v.iter().all(|b| a == b || !b.starts_with(a.as_str())))
    }

    #[test]
    fn single_letters_when_they_fit() {
        assert_eq!(codes(3, &abc("asdf"), 1), ["a", "s", "d"]);
        assert!(codes(0, &abc("asdf"), 1).is_empty());
    }

    #[test]
    fn pairs_use_comfortable_letters_first() {
        // More labels than letters, so two letters each.
        let c = codes(8, &abc("asdfg"), 1);
        assert_eq!(c.len(), 8);
        assert!(c.iter().all(|s| s.len() == 2));
        // Only the first few letters are needed.
        assert!(c.iter().all(|s| s.chars().all(|ch| "asd".contains(ch))), "{c:?}");
        assert!(prefix_free(&c));
        // In alphabet order.
        assert_eq!(c[0], "aa");
    }

    #[test]
    fn many_labels_stay_unique() {
        let c = codes(700, &abc("asdfjklghqweruiopzxcvnmtyb"), 1);
        assert_eq!(c.len(), 700);
        assert!(c.iter().all(|s| s.len() == 3));
        let set: HashSet<_> = c.iter().collect();
        assert_eq!(set.len(), 700);
        assert!(prefix_free(&c[..50]));
    }

    #[test]
    fn first_keys_from_one_list_the_rest_from_another() {
        // A screen that owns j, k and l: labels start with those, and go on
        // with any key. Two keys each, even for three labels.
        let c = codes_from(3, &abc("jkl"), &abc("asdfjkl"), 2);
        assert_eq!(c, ["ja", "js", "ka"]);
        // 3 x 7 = 21 two-key labels fit; 22 need three keys.
        assert!(codes_from(21, &abc("jkl"), &abc("asdfjkl"), 2).iter().all(|s| s.len() == 2));
        let long = codes_from(22, &abc("jkl"), &abc("asdfjkl"), 2);
        assert!(long.iter().all(|s| s.len() == 3 && s.starts_with(['j', 'k', 'l'])));
        assert!(prefix_free(&long));
    }

    #[test]
    fn rows_then_columns() {
        let rects =
            [Rect::new(200, 10, 50, 20), Rect::new(10, 12, 50, 16), Rect::new(10, 100, 50, 20)];
        assert_eq!(reading_order(&rects), [1, 0, 2]);
    }

    #[test]
    fn stable_labels_survive_a_reshuffle() {
        let mut s = Store::default();
        let alpha = abc("asdfjkl");
        let win = Rect::new(0, 0, 800, 600);
        let id = |name: &str| Identity::new(43, name, Rect::new(0, 0, 10, 10), win, 0);
        let first = s.assign("app", &[id("Back"), id("Forward"), id("Reload")], &alpha, &alpha);
        assert!(first.iter().all(|l| l.len() == 2));
        // Next time, a new button shows up first and Back is gone.
        let second = s.assign("app", &[id("Home"), id("Reload"), id("Forward")], &alpha, &alpha);
        assert_eq!(second[1], first[2], "Reload kept its label");
        assert_eq!(second[2], first[1], "Forward kept its label");
        assert_ne!(second[0], second[1]);
        assert_ne!(second[0], second[2]);
        // Another app doesn't share labels.
        let other = s.assign("other", &[id("Reload")], &alpha, &alpha);
        assert_eq!(other.len(), 1);
    }

    #[test]
    fn unnamed_buttons_are_placed_by_position() {
        let win = Rect::new(100, 100, 1000, 800);
        let a = Identity::new(43, "", Rect::new(1080, 110, 20, 20), win, 0);
        // The window got wider: a button pinned to the right edge stays put
        // relative to it.
        let wider = Rect::new(100, 100, 1200, 800);
        let b = Identity::new(43, "", Rect::new(1280, 110, 20, 20), wider, 0);
        assert_eq!(a, b);
    }
}
