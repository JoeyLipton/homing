//! A small blocking D-Bus client.
//!
//! Homing makes hundreds of calls each time it shows labels, so this client
//! is built around pipelining: send a batch of calls in one write, then
//! collect the replies as they come back. Every wait has a deadline, so an
//! app that stops answering can't hang the daemon.

pub mod wire;

use std::collections::HashMap;
use std::fmt;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use wire::{Call, ERROR, METHOD_RETURN};
pub use wire::{Message, Value, Writer};

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// The other side answered with a D-Bus error.
    Remote(String),
    Timeout,
    /// A named call didn't get an answer in time.
    Slow(String),
    Protocol(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Remote(e) => write!(f, "{e}"),
            Error::Timeout => write!(f, "no reply in time"),
            Error::Slow(what) => write!(f, "{what} didn't answer in time"),
            Error::Protocol(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Error {
        Error::Io(e)
    }
}

impl From<wire::WireError> for Error {
    fn from(e: wire::WireError) -> Error {
        Error::Protocol(e.to_string())
    }
}

pub type Res<T> = Result<T, Error>;

/// Opens a connection to the first address in a D-Bus address list that
/// works (`unix:path=…;unix:abstract=…`).
fn open(addresses: &str) -> io::Result<UnixStream> {
    let mut last = io::Error::new(io::ErrorKind::InvalidInput, "no usable D-Bus address");
    for addr in addresses.split(';').filter(|a| !a.is_empty()) {
        let Some(rest) = addr.strip_prefix("unix:") else {
            continue;
        };
        let mut path = None;
        let mut abstract_name = None;
        for kv in rest.split(',') {
            match kv.split_once('=') {
                Some(("path", v)) => path = Some(unescape(v)),
                Some(("abstract", v)) => abstract_name = Some(unescape(v)),
                _ => {}
            }
        }
        let res = if let Some(p) = path {
            UnixStream::connect(p)
        } else if let Some(name) = abstract_name.filter(|n| !n.is_empty()) {
            connect_abstract(&name)
        } else {
            continue;
        };
        match res {
            Ok(s) => return Ok(s),
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn connect_abstract(name: &str) -> io::Result<UnixStream> {
    use std::os::linux::net::SocketAddrExt;
    let addr = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes())?;
    UnixStream::connect_addr(&addr)
}

/// Undoes the `%xx` escaping D-Bus addresses use.
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(hex) = std::str::from_utf8(&b[i + 1..i + 3])
            && let Ok(v) = u8::from_str_radix(hex, 16)
        {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The session bus address from the environment, or the usual default.
pub fn session_address() -> String {
    if let Ok(a) = std::env::var("DBUS_SESSION_BUS_ADDRESS")
        && !a.is_empty()
    {
        return a;
    }
    let dir = std::env::var("XDG_RUNTIME_DIR")
        .unwrap_or_else(|_| format!("/run/user/{}", unsafe { libc::getuid() }));
    format!("unix:path={dir}/bus")
}

pub struct Conn {
    stream: UnixStream,
    serial: u32,
    rbuf: Vec<u8>,
    wbuf: Vec<u8>,
    /// Replies that arrived before anyone asked for them.
    replies: HashMap<u32, Message>,
    pub unique_name: String,
}

impl Conn {
    pub fn connect(address: &str) -> Res<Conn> {
        let mut stream = open(address)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        auth(&mut stream)?;
        stream.set_read_timeout(None)?;
        stream.set_nonblocking(true)?;
        let mut c = Conn {
            stream,
            serial: 0,
            rbuf: Vec::with_capacity(64 << 10),
            wbuf: Vec::new(),
            replies: HashMap::new(),
            unique_name: String::new(),
        };
        let hello = c.call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "Hello",
            "",
            &[],
            Duration::from_secs(5),
        )?;
        c.unique_name = hello.arg(0).and_then(Value::str).unwrap_or_default().to_string();
        Ok(c)
    }

    pub fn session() -> Res<Conn> {
        Conn::connect(&session_address())
    }

    /// Queues a method call and returns its serial. Nothing is sent until
    /// [`Conn::flush`] or a wait.
    #[allow(clippy::too_many_arguments)]
    pub fn send(
        &mut self,
        dest: &str,
        path: &str,
        iface: &str,
        member: &str,
        sig: &str,
        body: &[u8],
    ) -> u32 {
        self.serial = self.serial.wrapping_add(1).max(1);
        let serial = self.serial;
        let call = Call { dest, path, iface, member, sig, body, flags: 0 };
        self.wbuf.extend_from_slice(&wire::encode_call(&call, serial));
        serial
    }

    /// Sends one call and waits for its reply.
    #[allow(clippy::too_many_arguments)]
    pub fn call(
        &mut self,
        dest: &str,
        path: &str,
        iface: &str,
        member: &str,
        sig: &str,
        body: &[u8],
        timeout: Duration,
    ) -> Res<Message> {
        let serial = self.send(dest, path, iface, member, sig, body);
        self.wait(serial, Instant::now() + timeout).map_err(|e| match e {
            Error::Timeout => Error::Slow(format!("{member} on {dest}")),
            e => e,
        })
    }

    /// Waits for the reply to `serial`.
    pub fn wait(&mut self, serial: u32, deadline: Instant) -> Res<Message> {
        loop {
            if let Some(m) = self.replies.remove(&serial) {
                return into_result(m);
            }
            self.pump(deadline)?;
        }
    }

    /// Waits for the replies to all of `serials`. Each entry is the reply,
    /// or the error for that call; calls still unanswered at the deadline
    /// get [`Error::Timeout`].
    pub fn wait_all(&mut self, serials: &[u32], deadline: Instant) -> Vec<Res<Message>> {
        let mut out: Vec<Option<Res<Message>>> = (0..serials.len()).map(|_| None).collect();
        let mut index: HashMap<u32, usize> = HashMap::with_capacity(serials.len());
        for (i, &s) in serials.iter().enumerate() {
            index.insert(s, i);
        }
        let mut left = serials.len();
        loop {
            for (s, i) in index.iter() {
                if out[*i].is_none()
                    && let Some(m) = self.replies.remove(s)
                {
                    out[*i] = Some(into_result(m));
                    left -= 1;
                }
            }
            if left == 0 {
                break;
            }
            match self.pump(deadline) {
                Ok(()) => {}
                Err(Error::Timeout) => break,
                Err(e) => {
                    let msg = e.to_string();
                    for o in out.iter_mut().filter(|o| o.is_none()) {
                        *o = Some(Err(Error::Protocol(msg.clone())));
                    }
                    break;
                }
            }
        }
        out.into_iter().map(|o| o.unwrap_or(Err(Error::Timeout))).collect()
    }

    /// Makes progress: writes queued data and reads whatever has arrived.
    /// Returns once at least one message was read.
    fn pump(&mut self, deadline: Instant) -> Res<()> {
        let before = self.replies.len();
        loop {
            self.pump_once(deadline)?;
            if self.replies.len() != before {
                return Ok(());
            }
        }
    }

    fn pump_once(&mut self, deadline: Instant) -> Res<()> {
        let now = Instant::now();
        if now >= deadline {
            return Err(Error::Timeout);
        }
        let mut events = libc::POLLIN;
        if !self.wbuf.is_empty() {
            events |= libc::POLLOUT;
        }
        let mut pfd = libc::pollfd { fd: self.stream.as_raw_fd(), events, revents: 0 };
        let ms = (deadline - now).as_millis().clamp(1, i32::MAX as u128) as i32;
        // SAFETY: one valid pollfd.
        let n = unsafe { libc::poll(&mut pfd, 1, ms) };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                return Ok(());
            }
            return Err(e.into());
        }
        if n == 0 {
            return Err(Error::Timeout);
        }
        if pfd.revents & libc::POLLOUT != 0 && !self.wbuf.is_empty() {
            match self.stream.write(&self.wbuf) {
                Ok(k) => {
                    self.wbuf.drain(..k);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.into()),
            }
        }
        if pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
            self.read_some()?;
        }
        Ok(())
    }

    fn read_some(&mut self) -> Res<()> {
        let mut chunk = [0u8; 64 << 10];
        loop {
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    return Err(Error::Io(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "the bus closed the connection",
                    )));
                }
                Ok(n) => {
                    self.rbuf.extend_from_slice(&chunk[..n]);
                    if n < chunk.len() {
                        break;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            }
        }
        let mut off = 0;
        while let Some(len) = wire::message_len(&self.rbuf[off..])? {
            if self.rbuf.len() - off < len {
                break;
            }
            let m = wire::decode(&self.rbuf[off..off + len])?;
            off += len;
            if let (METHOD_RETURN | ERROR, Some(rs)) = (m.kind, m.reply_serial) {
                self.replies.insert(rs, m);
            }
            // Signals and incoming calls are of no interest to us.
        }
        self.rbuf.drain(..off);
        Ok(())
    }

    /// Forgets replies nobody will collect (from calls that timed out).
    pub fn discard_stale(&mut self) {
        self.replies.clear();
    }
}

fn into_result(m: Message) -> Res<Message> {
    if m.kind == ERROR { Err(Error::Remote(m.error_text())) } else { Ok(m) }
}

/// SASL EXTERNAL authentication with our uid.
fn auth(s: &mut UnixStream) -> Res<()> {
    let uid = unsafe { libc::getuid() }.to_string();
    let hex: String = uid.bytes().map(|b| format!("{b:02x}")).collect();
    s.write_all(b"\0")?;
    s.write_all(format!("AUTH EXTERNAL {hex}\r\n").as_bytes())?;
    let line = read_line(s)?;
    if !line.starts_with("OK ") {
        return Err(Error::Protocol(format!("D-Bus authentication failed: {line}")));
    }
    s.write_all(b"BEGIN\r\n")?;
    Ok(())
}

fn read_line(s: &mut UnixStream) -> Res<String> {
    let mut line = Vec::new();
    let mut b = [0u8; 1];
    while !line.ends_with(b"\r\n") {
        if s.read(&mut b)? == 0 {
            return Err(Error::Protocol("the bus hung up during authentication".into()));
        }
        line.push(b[0]);
        if line.len() > 512 {
            return Err(Error::Protocol("authentication reply too long".into()));
        }
    }
    Ok(String::from_utf8_lossy(&line).trim().to_string())
}

/// Body for `org.freedesktop.DBus.Properties.Get`.
pub fn prop_get_body(iface: &str, prop: &str) -> Vec<u8> {
    let mut w = Writer::new();
    w.str(iface).str(prop);
    w.buf
}

/// Body for `org.freedesktop.DBus.Properties.Set` with a boolean.
pub fn prop_set_bool_body(iface: &str, prop: &str, v: bool) -> Vec<u8> {
    let mut w = Writer::new();
    w.str(iface).str(prop).variant("b", |w| {
        w.bool(v);
    });
    w.buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescapes_addresses() {
        assert_eq!(unescape("/tmp/dbus%2dabc"), "/tmp/dbus-abc");
        assert_eq!(unescape("/run/user/1000/bus"), "/run/user/1000/bus");
        assert_eq!(unescape("bad%zz"), "bad%zz");
        assert_eq!(unescape("end%2"), "end%2");
    }

    #[test]
    fn empty_abstract_addresses_are_skipped() {
        // at-spi-bus-launcher can publish this when its bus failed to start.
        let e = open("unix:abstract=").unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
    }
}
