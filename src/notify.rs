//! Desktop notifications, sent straight to the notification daemon (dunst,
//! mako, the GNOME shell…) over the session bus.

use std::time::Duration;

use crate::dbus::{Conn, Value, Writer};

pub fn send(summary: &str, body: &str, urgent: bool) {
    if let Err(e) = try_send(summary, body, urgent) {
        eprintln!("homing: {summary}: {body} (couldn't show a notification: {e})");
    }
}

fn try_send(summary: &str, body: &str, urgent: bool) -> crate::dbus::Res<u32> {
    let mut c = Conn::session()?;
    let mut w = Writer::new();
    w.str("Homing").u32(0).str("input-keyboard").str(summary).str(body);
    w.array(4, |_| {}); // no actions
    w.array(8, |w| {
        w.begin_struct().str("urgency").variant("y", |w| {
            w.byte(if urgent { 2 } else { 1 });
        });
        w.begin_struct().str("desktop-entry").variant("s", |w| {
            w.str("homing");
        });
    });
    w.i32(if urgent { 0 } else { 6000 });
    let m = c.call(
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
        "Notify",
        "susssasa{sv}i",
        &w.buf,
        Duration::from_secs(2),
    )?;
    Ok(m.arg(0).and_then(Value::u32).unwrap_or(0))
}
