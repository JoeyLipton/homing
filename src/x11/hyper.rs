//! Caps Lock as a Hyper key.
//!
//! X normally puts Hyper on the same modifier as Super (Mod4), which makes
//! it useless as a key of its own. This turns the Caps Lock key into
//! Hyper_L and gives Hyper its own modifier, Mod3, which nothing uses by
//! default. Shortcuts can then say "Hyper+space" without clashing with i3.
//!
//! The original mapping is saved to a small state file first and put back
//! when the option is turned off or Homing quits. If Homing dies without
//! restoring it, the next start finds the file and restores it.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::*;
use x11rb::protocol::xtest::ConnectionExt as _;

use super::keys::LOCK;
use super::{Res, Xc};

const CAPS_LOCK: u32 = 0xffe5;
const HYPER_L: u32 = 0xffed;
const HYPER_R: u32 = 0xffee;
/// xkb parks this virtual key on Mod3 in most layouts; there's no physical
/// key for it, so Hyper can have Mod3 instead.
const LEVEL5_SHIFT: u32 = 0xfe11;
const MOD3: usize = 5;
const LOCK_INDEX: usize = 1;

/// What we changed, so it can be put back.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Saved {
    keycode: u8,
    keysyms: Vec<u32>,
    per_modifier: u8,
    modmap: Vec<u8>,
}

fn state_path() -> PathBuf {
    crate::config::state_home().join("hyper.json")
}

/// Whether Caps Lock is currently Hyper (by our doing).
pub fn active() -> bool {
    state_path().exists()
}

/// Turns Caps Lock into Hyper. Does nothing if it already is.
pub fn enable(xc: &Xc) -> Res<()> {
    if active() {
        return Ok(());
    }
    let setup = xc.conn.setup();
    let (min, max) = (setup.min_keycode, setup.max_keycode);
    let map = xc.conn.get_keyboard_mapping(min, max - min + 1)?.reply()?;
    let per = map.keysyms_per_keycode as usize;
    let caps = (0..=(max - min) as usize)
        .find(|&i| map.keysyms.get(i * per) == Some(&CAPS_LOCK))
        .map(|i| min + i as u8)
        .ok_or("this keyboard layout has no Caps Lock key")?;
    let mods = xc.conn.get_modifier_mapping()?.reply()?;
    let n = mods.keycodes_per_modifier() as usize;
    let old = mods.keycodes.clone();

    // Hyper's own modifier must be free.
    let keysym_of = |code: u8| -> u32 {
        if code < min {
            return 0;
        }
        map.keysyms.get((code - min) as usize * per).copied().unwrap_or(0)
    };
    let mod3 = &old[MOD3 * n..(MOD3 + 1) * n];
    if mod3.iter().any(|&k| k != 0 && !matches!(keysym_of(k), HYPER_L | HYPER_R | LEVEL5_SHIFT)) {
        return Err("Mod3 is already used by another key, so Hyper can't have it".into());
    }

    // Switch Caps Lock off first, or it stays on for good.
    if super::input::held_modifiers(xc) & LOCK != 0 || lock_on(xc) {
        xc.conn.xtest_fake_input(2, caps, x11rb::CURRENT_TIME, xc.root, 0, 0, 0)?;
        xc.conn.xtest_fake_input(3, caps, x11rb::CURRENT_TIME, xc.root, 0, 0, 0)?;
        xc.conn.flush()?;
        std::thread::sleep(Duration::from_millis(30));
    }

    // The new modifier map: Caps out of Lock, Hyper out of everything but
    // Mod3, and Caps into Mod3 (widening the map if Mod3 is full).
    let mut rows: Vec<Vec<u8>> = (0..8).map(|m| old[m * n..(m + 1) * n].to_vec()).collect();
    for (m, row) in rows.iter_mut().enumerate() {
        for k in row.iter_mut() {
            let sym = if *k == 0 { 0 } else { keysym_of(*k) };
            let is_hyper = matches!(sym, HYPER_L | HYPER_R);
            if (m == LOCK_INDEX && *k == caps)
                || (m != MOD3 && is_hyper)
                || (m == MOD3 && sym == LEVEL5_SHIFT)
            {
                *k = 0;
            }
        }
    }
    if !rows[MOD3].contains(&caps) {
        match rows[MOD3].iter_mut().find(|k| **k == 0) {
            Some(slot) => *slot = caps,
            None => rows[MOD3].push(caps),
        }
    }
    let width =
        rows.iter().map(|r| r.iter().filter(|&&k| k != 0).count()).max().unwrap_or(1).max(1);
    let mut flat = Vec::with_capacity(width * 8);
    for row in &rows {
        let mut keys: Vec<u8> = row.iter().copied().filter(|&k| k != 0).collect();
        keys.resize(width, 0);
        flat.extend(keys);
    }

    let original: Vec<u32> =
        map.keysyms[(caps - min) as usize * per..(caps - min + 1) as usize * per].to_vec();
    let saved = Saved { keycode: caps, keysyms: original, per_modifier: n as u8, modmap: old };
    save(&saved)?;

    let mut syms = vec![0u32; per];
    syms[0] = HYPER_L;
    if per > 1 {
        syms[1] = HYPER_L;
    }
    xc.conn.change_keyboard_mapping(1, caps, per as u8, &syms)?;
    if let Err(e) = set_modmap(xc, &flat) {
        // Put the key back rather than leave it half done.
        let _ = xc.conn.change_keyboard_mapping(1, caps, per as u8, &saved.keysyms);
        let _ = std::fs::remove_file(state_path());
        return Err(e);
    }
    xc.conn.flush()?;
    Ok(())
}

/// Puts Caps Lock back the way it was.
pub fn disable(xc: &Xc) -> Res<()> {
    let Some(saved) = load() else { return Ok(()) };
    let per = saved.keysyms.len().max(1);
    xc.conn.change_keyboard_mapping(1, saved.keycode, per as u8, &saved.keysyms)?;
    set_modmap(xc, &saved.modmap)?;
    xc.conn.flush()?;
    let _ = std::fs::remove_file(state_path());
    Ok(())
}

/// Whether the Caps Lock key still sends Hyper (setxkbmap undoes it).
pub fn still_mapped(xc: &Xc) -> bool {
    let Some(saved) = load() else { return false };
    xc.conn
        .get_keyboard_mapping(saved.keycode, 1)
        .ok()
        .and_then(|c| c.reply().ok())
        .is_some_and(|r| r.keysyms.first() == Some(&HYPER_L))
}

/// Forgets the saved state after something else reset the keyboard (so
/// `enable` will save the fresh mapping next time).
pub fn forget() {
    let _ = std::fs::remove_file(state_path());
}

fn lock_on(xc: &Xc) -> bool {
    use x11rb::protocol::xkb::{self, ConnectionExt as _};
    xc.conn
        .xkb_get_state(xkb::ID::USE_CORE_KBD.into())
        .ok()
        .and_then(|c| c.reply().ok())
        .is_some_and(|s| u16::from(s.locked_mods) & LOCK != 0)
}

fn set_modmap(xc: &Xc, keycodes: &[u8]) -> Res<()> {
    // The server says "busy" while any of the keys involved is held down.
    for _ in 0..50 {
        let r = xc.conn.set_modifier_mapping(keycodes)?.reply()?;
        match r.status {
            MappingStatus::SUCCESS => return Ok(()),
            MappingStatus::BUSY => std::thread::sleep(Duration::from_millis(40)),
            _ => return Err("the X server refused the new modifier map".into()),
        }
    }
    Err("a modifier key stayed held down; try again".into())
}

fn save(s: &Saved) -> Res<()> {
    let path = state_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, serde_json::to_string(s)?)?;
    Ok(())
}

fn load() -> Option<Saved> {
    serde_json::from_str(&std::fs::read_to_string(state_path()).ok()?).ok()
}
