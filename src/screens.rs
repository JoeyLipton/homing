//! Which keys each screen's labels start with.
//!
//! With more than one screen, every screen owns some keys, and its labels
//! start with one of them, so the first key tells you which screen a label
//! is on. The second key can be any key, so two keys are enough for a few
//! hundred labels on every screen.
//!
//! Screens are ranked: you put your main screen first in Settings. The
//! keys are split by where they sit on the keyboard, between the hands with
//! two screens or in thirds with three, and the main screen gets the
//! biggest group with the most comfortable keys.
//!
//! A screen keeps its keys from then on, wherever it's plugged in or
//! placed: they're saved by the monitor's name in the config file. A
//! single screen uses every key.

use std::cmp::Reverse;
use std::collections::HashSet;

use crate::config::Screen;

/// The keys each connected screen's labels start with.
///
/// `connected` names the screens connected now, left to right; `saved` is
/// the remembered list, most important first (screens it doesn't know
/// come after, left to right). A screen keeps the keys it has unless they
/// clash with a more important screen's. Screens without keys get them
/// from the keys left over, or, if too few are left, every connected
/// screen gets new ones. `column` tells how far left (0) or right a key
/// sits on the keyboard. The second value is the list to remember now, if
/// anything changed.
pub fn keys_for(
    connected: &[String],
    alphabet: &[char],
    column: &dyn Fn(char) -> i32,
    saved: &[Screen],
) -> (Vec<Vec<char>>, Option<Vec<Screen>>) {
    let n = connected.len();
    if n < 2 || alphabet.len() < 2 * n {
        return (vec![alphabet.to_vec(); n], None);
    }
    let rank = |name: &str| saved.iter().position(|s| s.name == name).unwrap_or(usize::MAX);
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by_key(|&i| (rank(&connected[i]), i));
    let allowed: HashSet<char> = alphabet.iter().copied().collect();
    let mut used: HashSet<char> = HashSet::new();
    let mut keys: Vec<Option<Vec<char>>> = vec![None; n];
    for &i in &order {
        let Some(s) = saved.iter().find(|s| s.name == connected[i]) else { continue };
        let mut k: Vec<char> = Vec::new();
        for c in s.keys.chars() {
            if allowed.contains(&c) && !k.contains(&c) {
                k.push(c);
            }
        }
        if k.len() >= 2 && !k.iter().any(|c| used.contains(c)) {
            used.extend(k.iter().copied());
            keys[i] = Some(k);
        }
    }
    let missing: Vec<usize> = order.iter().copied().filter(|&i| keys[i].is_none()).collect();
    if missing.is_empty() {
        return (keys.into_iter().map(Option::unwrap_or_default).collect(), None);
    }
    let free: Vec<char> = alphabet.iter().copied().filter(|c| !used.contains(c)).collect();
    if free.len() >= 2 * missing.len() {
        let groups = ranked(split(&free, column, missing.len()), alphabet);
        for (i, group) in missing.iter().zip(groups) {
            keys[*i] = Some(group);
        }
    } else {
        for (i, group) in order.iter().zip(ranked(split(alphabet, column, n), alphabet)) {
            keys[*i] = Some(group);
        }
    }
    let keys: Vec<Vec<char>> = keys.into_iter().map(Option::unwrap_or_default).collect();
    let mut remember = saved.to_vec();
    for &i in &order {
        let k: String = keys[i].iter().collect();
        match remember.iter_mut().find(|s| s.name == connected[i]) {
            Some(s) => s.keys = k,
            None => remember.push(Screen { name: connected[i].clone(), keys: k }),
        }
    }
    (keys, Some(remember))
}

/// Groups of keys, best first: the biggest, then the one with the most
/// comfortable keys (earliest in `alphabet`).
fn ranked(mut groups: Vec<Vec<char>>, alphabet: &[char]) -> Vec<Vec<char>> {
    let pos = |c: &char| alphabet.iter().position(|a| a == c).unwrap_or(usize::MAX);
    groups.sort_by_cached_key(|g| {
        let mut p: Vec<usize> = g.iter().map(pos).collect();
        p.sort_unstable();
        (Reverse(g.len()), p)
    });
    groups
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

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn list(v: &[(&str, &str)]) -> Vec<Screen> {
        v.iter().map(|(n, k)| Screen { name: n.to_string(), keys: k.to_string() }).collect()
    }

    #[test]
    fn the_main_screen_gets_the_most_keys() {
        // The laptop first, though it's on the right.
        let saved = list(&[("Built-in", ""), ("LG", "")]);
        let (k, remember) =
            keys_for(&names(&["LG", "Built-in"]), &abc(ALL), &qwerty_column, &saved);
        assert_eq!(text(&k), ["jklhuiopnmy", "asdfgqwerzxcvtb"]);
        let remember = remember.expect("new keys to save");
        assert_eq!(remember[0].name, "Built-in");
        assert_eq!(remember[0].keys, "asdfgqwerzxcvtb");
        // Three screens: the main one gets the third with a, s and d.
        let saved = list(&[("Asus", ""), ("LG", ""), ("Built-in", "")]);
        let (k, _) =
            keys_for(&names(&["LG", "Built-in", "Asus"]), &abc(ALL), &qwerty_column, &saved);
        assert!(k[2].starts_with(&['a', 's', 'd']), "{:?}", text(&k));
        assert!(k[0].len() >= k[1].len(), "{:?}", text(&k));
    }

    #[test]
    fn screens_keep_their_keys() {
        // New screens: left to right.
        let (k, remember) = keys_for(&names(&["LG", "Built-in"]), &abc(ALL), &qwerty_column, &[]);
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
        let again = again.expect("new keys");
        assert_eq!(k3.len(), 3);
        let all: HashSet<char> = k3.iter().flatten().copied().collect();
        assert_eq!(all.len(), 26);
        // The LG was first, so it keeps the best keys.
        assert_eq!(again[0].name, "LG");
        assert!(k3[1].starts_with(&['a', 's', 'd']), "{:?}", text(&k3));
        // One screen: every key.
        let (one, again) = keys_for(&names(&["LG"]), &abc(ALL), &qwerty_column, &remember);
        assert_eq!(one[0].len(), 26);
        assert!(again.is_none());
    }

    #[test]
    fn hand_edited_keys_that_clash_are_replaced() {
        let saved = list(&[("A", "asdf"), ("B", "fjkl")]);
        let (k, remember) = keys_for(&names(&["A", "B"]), &abc(ALL), &qwerty_column, &saved);
        assert_eq!(k[0], abc("asdf"));
        assert!(!k[1].contains(&'f') && k[1].len() >= 2);
        assert!(remember.is_some());
    }
}
