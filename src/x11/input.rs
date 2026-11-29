//! Clicking and scrolling, by sending the X server the same events a real
//! mouse would (the XTEST extension).

use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::xfixes::ConnectionExt as _;
use x11rb::protocol::xproto::*;
use x11rb::protocol::xtest::ConnectionExt as _;

use super::{Res, Xc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

impl Button {
    fn number(self) -> u8 {
        match self {
            Button::Left => 1,
            Button::Middle => 2,
            Button::Right => 3,
        }
    }
}

/// What a click does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClickKind {
    pub button: Button,
    pub count: u8,
}

impl ClickKind {
    pub const LEFT: ClickKind = ClickKind { button: Button::Left, count: 1 };
    pub const RIGHT: ClickKind = ClickKind { button: Button::Right, count: 1 };
    pub const MIDDLE: ClickKind = ClickKind { button: Button::Middle, count: 1 };
    pub const DOUBLE: ClickKind = ClickKind { button: Button::Left, count: 2 };

    pub fn name(self) -> &'static str {
        match (self.button, self.count) {
            (Button::Left, 2) => "double click",
            (Button::Left, _) => "click",
            (Button::Middle, _) => "middle click",
            (Button::Right, _) => "right click",
        }
    }
}

const BUTTON_PRESS: u8 = 4;
const BUTTON_RELEASE: u8 = 5;
const MOTION: u8 = 6;
const KEY_RELEASE: u8 = 3;

pub fn has_xtest(xc: &Xc) -> bool {
    xc.conn.xtest_get_version(2, 2).ok().and_then(|c| c.reply().ok()).is_some()
}

pub fn warp(xc: &Xc, x: i32, y: i32) -> Res<()> {
    xc.conn.xtest_fake_input(MOTION, 0, x11rb::CURRENT_TIME, xc.root, x as i16, y as i16, 0)?;
    Ok(())
}

pub fn click(xc: &Xc, x: i32, y: i32, kind: ClickKind) -> Res<()> {
    warp(xc, x, y)?;
    // Give the app a moment to see the pointer arrive, as with a real mouse:
    // some toolkits ignore a press that comes before the enter event.
    xc.conn.flush()?;
    std::thread::sleep(Duration::from_millis(12));
    let b = kind.button.number();
    for i in 0..kind.count {
        if i > 0 {
            std::thread::sleep(Duration::from_millis(30));
        }
        xc.conn.xtest_fake_input(BUTTON_PRESS, b, x11rb::CURRENT_TIME, xc.root, 0, 0, 0)?;
        xc.conn.xtest_fake_input(BUTTON_RELEASE, b, x11rb::CURRENT_TIME, xc.root, 0, 0, 0)?;
    }
    xc.conn.flush()?;
    Ok(())
}

/// One notch of the scroll wheel, `n` times. Positive `dy` scrolls down,
/// positive `dx` right.
pub fn wheel(xc: &Xc, dx: i32, dy: i32) -> Res<()> {
    let steps = [(dy, 5u8, 4u8), (dx, 7u8, 6u8)];
    for (amount, pos, neg) in steps {
        let b = if amount > 0 { pos } else { neg };
        for _ in 0..amount.unsigned_abs() {
            xc.conn.xtest_fake_input(BUTTON_PRESS, b, x11rb::CURRENT_TIME, xc.root, 0, 0, 0)?;
            xc.conn.xtest_fake_input(BUTTON_RELEASE, b, x11rb::CURRENT_TIME, xc.root, 0, 0, 0)?;
        }
    }
    xc.conn.flush()?;
    Ok(())
}

/// The modifier keys held right now.
pub fn held_modifiers(xc: &Xc) -> u16 {
    xc.conn
        .query_pointer(xc.root)
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| u16::from(r.mask) & super::keys::RELEVANT_MODS)
        .unwrap_or(0)
}

/// Waits (briefly) for the user to let go of modifier keys, so a click
/// doesn't turn into Super+click (which i3 takes for moving windows) or
/// Shift+click. If they're still held after the wait, tells the server
/// they were released.
pub fn release_modifiers(xc: &Xc, km_codes: &[u8]) {
    let deadline = Instant::now() + Duration::from_millis(350);
    while held_modifiers(xc) != 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(8));
    }
    if held_modifiers(xc) == 0 {
        return;
    }
    let Ok(Ok(keys)) = xc.conn.query_keymap().map(|c| c.reply()) else {
        return;
    };
    for &code in km_codes {
        if keys.keys[code as usize / 8] & (1 << (code % 8)) != 0 {
            let _ =
                xc.conn.xtest_fake_input(KEY_RELEASE, code, x11rb::CURRENT_TIME, xc.root, 0, 0, 0);
        }
    }
    let _ = xc.conn.flush();
}

/// Keycodes of every modifier key.
pub fn modifier_keycodes(xc: &Xc) -> Vec<u8> {
    xc.conn
        .get_modifier_mapping()
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|m| m.keycodes.into_iter().filter(|&k| k != 0).collect())
        .unwrap_or_default()
}

pub fn hide_cursor(xc: &Xc) {
    let _ = xc.conn.xfixes_hide_cursor(xc.root);
}

pub fn show_cursor(xc: &Xc) {
    let _ = xc.conn.xfixes_show_cursor(xc.root);
}
