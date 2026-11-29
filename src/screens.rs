//! Which label keys each screen uses.
//!
//! With more than one screen, every screen gets its own keys, so the first
//! key of a label tells you which screen it's on. The keys are split by
//! where they sit on the keyboard: with two screens, the left one gets the
//! keys under your left hand and the right one the keys under your right
//! hand. With three, the keyboard is cut in three, and so on.
//!
//! A screen keeps its keys from then on, wherever it's plugged in or
//! placed: they're saved by the monitor's name in the config file, where
//! they can be changed. A single screen uses every key.

use std::collections::{BTreeMap, HashSet};

/// The keys for each screen, given left to right by their names. `column`
/// tells how far left (0) or right a key sits on the keyboard. `saved` is
/// what was remembered before; the second value is what to remember now,
/// if anything changed.
pub fn keys_for(
    screens: &[String],
    alphabet: &[char],
    column: &dyn Fn(char) -> i32,
    saved: &BTreeMap<String, String>,
) -> (Vec<Vec<char>>, Option<BTreeMap<String, String>>) {
    let n = screens.len();
    if n < 2 || alphabet.len() < 2 * n {
        return (vec![alphabet.to_vec(); n], None);
    }
    let allowed: HashSet<char> = alphabet.iter().copied().collect();
    // Remembered keys stand, unless they clash with a screen further left.
    let mut used: HashSet<char> = HashSet::new();
    let mut keys: Vec<Option<Vec<char>>> = screens
        .iter()
        .map(|name| {
            let mut k: Vec<char> = Vec::new();
            for c in saved.get(name)?.chars() {
                if allowed.contains(&c) && !k.contains(&c) {
                    k.push(c);
                }
            }
            if k.len() < 2 || k.iter().any(|c| used.contains(c)) {
                return None;
            }
            used.extend(k.iter().copied());
            Some(k)
        })
        .collect();
    let missing: Vec<usize> = (0..n).filter(|&i| keys[i].is_none()).collect();
    if missing.is_empty() {
        return (keys.into_iter().map(Option::unwrap_or_default).collect(), None);
    }
    // New screens share the keys nobody has yet. If too few are left, start
    // over and split every key between the screens here now.
    let free: Vec<char> = alphabet.iter().copied().filter(|c| !used.contains(c)).collect();
    if free.len() >= 2 * missing.len() {
        for (i, group) in missing.iter().zip(split(&free, column, missing.len())) {
            keys[*i] = Some(group);
        }
    } else {
        for (k, group) in keys.iter_mut().zip(split(alphabet, column, n)) {
            *k = Some(group);
        }
    }
    let keys: Vec<Vec<char>> = keys.into_iter().map(Option::unwrap_or_default).collect();
    let mut remember = saved.clone();
    for (name, k) in screens.iter().zip(&keys) {
        remember.insert(name.clone(), k.iter().collect());
    }
    (keys, Some(remember))
}

/// Splits `keys` into `n` groups of keys that sit side by side on the
/// keyboard, left to right, each in the order `keys` gives (most
/// comfortable first). Two groups split between the hands.
pub fn split(keys: &[char], column: &dyn Fn(char) -> i32, n: usize) -> Vec<Vec<char>> {
    if n <= 1 {
        return vec![keys.to_vec(); n];
    }
    let mut by_column: Vec<(i32, char)> = keys.iter().map(|&c| (column(c), c)).collect();
    by_column.sort_by_key(|&(col, _)| col);
    let total = keys.len();
    // Where each group starts, as positions in `by_column`. Groups only
    // break between columns, at the break closest to an even share.
    let breaks: Vec<usize> = (1..total).filter(|&i| by_column[i].0 != by_column[i - 1].0).collect();
    let mut starts = vec![0];
    for g in 1..n {
        let want = if n == 2 {
            // Between the hands: the T/G/B column goes with the left hand.
            by_column.iter().position(|&(col, _)| col >= 5).unwrap_or(total / 2)
        } else {
            g * total / n
        };
        let prev = *starts.last().unwrap_or(&0);
        let room = |b: usize| b >= prev + 2 && total - b >= 2 * (n - g);
        let best = breaks.iter().copied().filter(|&b| room(b)).min_by_key(|&b| b.abs_diff(want));
        // No break between columns fits: cut inside one.
        let cut = best.unwrap_or_else(|| want.clamp(prev + 2, total - 2 * (n - g)));
        starts.push(cut);
    }
    starts.push(total);
    starts
        .windows(2)
        .map(|w| {
            let mut group: Vec<char> = by_column[w[0]..w[1]].iter().map(|&(_, c)| c).collect();
            group.sort_by_key(|c| keys.iter().position(|k| k == c));
            group
        })
        .collect()
}

/// How far from the left a key sits on a US keyboard, for when the
/// keyboard map can't tell.
pub fn qwerty_column(c: char) -> i32 {
    for row in ["1234567890", "qwertyuiop", "asdfghjkl", "zxcvbnm"] {
        if let Some(i) = row.find(c) {
            return i as i32;
        }
    }
    5
}

/// The column of a key from its X keycode: the letter rows of a PC
/// keyboard are runs of keycodes, left to right.
pub fn keycode_column(code: u8) -> Option<i32> {
    match code {
        10..=21 => Some(code as i32 - 10),
        24..=35 => Some(code as i32 - 24),
        38..=48 => Some(code as i32 - 38),
        52..=61 => Some(code as i32 - 52),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: &str = "asdfjklghqweruiopzxcvnmtyb";

    fn abc(s: &str) -> Vec<char> {
        s.chars().collect()
    }

    fn text(groups: &[Vec<char>]) -> Vec<String> {
        groups.iter().map(|g| g.iter().collect()).collect()
    }

    #[test]
    fn two_screens_split_between_the_hands() {
        let g = split(&abc(ALL), &qwerty_column, 2);
        assert_eq!(text(&g), ["asdfgqwerzxcvtb", "jklhuiopnmy"]);
    }

    #[test]
    fn three_screens_get_a_third_each() {
        let g = split(&abc(ALL), &qwerty_column, 3);
        assert_eq!(g.len(), 3);
        assert!(g.iter().all(|k| (7..=10).contains(&k.len())), "{:?}", text(&g));
        // Left to right on the keyboard.
        assert!(g[0].contains(&'a') && g[2].contains(&'p'));
        let all: HashSet<char> = g.iter().flatten().copied().collect();
        assert_eq!(all.len(), 26);
    }

    #[test]
    fn a_short_key_list_still_splits() {
        // All in one column: groups are cut inside it.
        let g = split(&abc("qaz1"), &qwerty_column, 2);
        assert_eq!(g.iter().map(Vec::len).collect::<Vec<_>>(), [2, 2]);
    }

    #[test]
    fn screens_keep_their_keys() {
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let saved = BTreeMap::new();
        // The LG on the left, the laptop on the right.
        let (k, remember) =
            keys_for(&names(&["LG", "Built-in"]), &abc(ALL), &qwerty_column, &saved);
        let remember = remember.expect("first time: something to save");
        assert!(k[0].contains(&'a') && k[1].contains(&'j'));
        // Moved to the other side: same keys.
        let (k2, again) =
            keys_for(&names(&["Built-in", "LG"]), &abc(ALL), &qwerty_column, &remember);
        assert!(again.is_none());
        assert_eq!(k2[0], k[1]);
        assert_eq!(k2[1], k[0]);
        // A third screen and no keys left over: split again for three.
        let (k3, again) =
            keys_for(&names(&["Asus", "LG", "Built-in"]), &abc(ALL), &qwerty_column, &remember);
        assert!(again.is_some());
        assert_eq!(k3.len(), 3);
        let all: HashSet<char> = k3.iter().flatten().copied().collect();
        assert_eq!(all.len(), 26);
        // One screen: every key.
        let (one, again) = keys_for(&names(&["LG"]), &abc(ALL), &qwerty_column, &remember);
        assert_eq!(one[0].len(), 26);
        assert!(again.is_none());
    }

    #[test]
    fn hand_edited_keys_that_clash_are_replaced() {
        let mut saved = BTreeMap::new();
        saved.insert("A".to_string(), "asdf".to_string());
        saved.insert("B".to_string(), "fjkl".to_string());
        let names = vec!["A".to_string(), "B".to_string()];
        let (k, remember) = keys_for(&names, &abc(ALL), &qwerty_column, &saved);
        assert_eq!(k[0], abc("asdf"));
        assert!(!k[1].contains(&'f') && k[1].len() >= 2);
        assert!(remember.is_some());
    }
}
