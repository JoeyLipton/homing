//! The D-Bus wire format: just enough of the marshalling rules to talk to
//! AT-SPI and the session bus. Little-endian only, which is what every Linux
//! machine we run on sends.

use std::fmt;

/// A decoded D-Bus value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Byte(u8),
    Bool(bool),
    I16(i16),
    U16(u16),
    I32(i32),
    U32(u32),
    I64(i64),
    U64(u64),
    F64(f64),
    Str(String),
    Path(String),
    Sig(String),
    Fd(u32),
    Array(Vec<Value>),
    Dict(Vec<(Value, Value)>),
    Struct(Vec<Value>),
    Variant(Box<Value>),
}

impl Value {
    pub fn str(&self) -> Option<&str> {
        match self {
            Value::Str(s) | Value::Path(s) | Value::Sig(s) => Some(s),
            Value::Variant(v) => v.str(),
            _ => None,
        }
    }

    pub fn u32(&self) -> Option<u32> {
        match *self {
            Value::U32(v) => Some(v),
            Value::Byte(v) => Some(v as u32),
            Value::U16(v) => Some(v as u32),
            Value::I32(v) if v >= 0 => Some(v as u32),
            Value::Variant(ref v) => v.u32(),
            _ => None,
        }
    }

    pub fn i32(&self) -> Option<i32> {
        match *self {
            Value::I32(v) => Some(v),
            Value::I16(v) => Some(v as i32),
            Value::U32(v) => i32::try_from(v).ok(),
            Value::Variant(ref v) => v.i32(),
            _ => None,
        }
    }

    pub fn bool(&self) -> Option<bool> {
        match *self {
            Value::Bool(b) => Some(b),
            Value::Variant(ref v) => v.bool(),
            _ => None,
        }
    }

    pub fn items(&self) -> &[Value] {
        match self {
            Value::Array(v) | Value::Struct(v) => v,
            Value::Variant(v) => v.items(),
            _ => &[],
        }
    }

    pub fn into_items(self) -> Vec<Value> {
        match self {
            Value::Array(v) | Value::Struct(v) => v,
            Value::Variant(v) => v.into_items(),
            _ => Vec::new(),
        }
    }

    pub fn into_string(self) -> Option<String> {
        match self {
            Value::Str(s) | Value::Path(s) | Value::Sig(s) => Some(s),
            Value::Variant(v) => v.into_string(),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireError(pub &'static str);

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "malformed D-Bus message: {}", self.0)
    }
}

impl std::error::Error for WireError {}

type Res<T> = Result<T, WireError>;

/// Builds a message body. Offsets are relative to the start of the body,
/// which always starts on an 8-byte boundary, so alignment comes out right.
#[derive(Default)]
pub struct Writer {
    pub buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Writer {
        Writer::default()
    }

    pub fn pad(&mut self, align: usize) {
        while !self.buf.len().is_multiple_of(align) {
            self.buf.push(0);
        }
    }

    pub fn byte(&mut self, v: u8) -> &mut Self {
        self.buf.push(v);
        self
    }

    pub fn bool(&mut self, v: bool) -> &mut Self {
        self.u32(v as u32)
    }

    pub fn i32(&mut self, v: i32) -> &mut Self {
        self.pad(4);
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.pad(4);
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn str(&mut self, s: &str) -> &mut Self {
        self.u32(s.len() as u32);
        self.buf.extend_from_slice(s.as_bytes());
        self.buf.push(0);
        self
    }

    pub fn path(&mut self, s: &str) -> &mut Self {
        self.str(s)
    }

    pub fn sig(&mut self, s: &str) -> &mut Self {
        self.buf.push(s.len() as u8);
        self.buf.extend_from_slice(s.as_bytes());
        self.buf.push(0);
        self
    }

    /// Starts a struct (or dict entry).
    pub fn begin_struct(&mut self) -> &mut Self {
        self.pad(8);
        self
    }

    /// Writes an array whose elements have alignment `elem_align`.
    pub fn array(&mut self, elem_align: usize, body: impl FnOnce(&mut Writer)) -> &mut Self {
        self.pad(4);
        let len_at = self.buf.len();
        self.buf.extend_from_slice(&[0; 4]);
        self.pad(elem_align);
        let start = self.buf.len();
        body(self);
        let len = (self.buf.len() - start) as u32;
        self.buf[len_at..len_at + 4].copy_from_slice(&len.to_le_bytes());
        self
    }

    /// Writes a variant holding a value of type `sig`.
    pub fn variant(&mut self, sig: &str, body: impl FnOnce(&mut Writer)) -> &mut Self {
        self.sig(sig);
        body(self);
        self
    }
}

/// Reads values out of a message, following a signature.
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    /// Offset of `data[0]` within the message, for alignment.
    base: usize,
    depth: u32,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8], base: usize) -> Reader<'a> {
        Reader { data, pos: 0, base, depth: 0 }
    }

    #[cfg(test)]
    pub fn pos(&self) -> usize {
        self.pos
    }

    fn align(&mut self, a: usize) -> Res<()> {
        let abs = self.base + self.pos;
        let pad = (a - abs % a) % a;
        if self.pos + pad > self.data.len() {
            return Err(WireError("truncated padding"));
        }
        self.pos += pad;
        Ok(())
    }

    fn take(&mut self, n: usize) -> Res<&'a [u8]> {
        if self.pos + n > self.data.len() {
            return Err(WireError("truncated value"));
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    fn u32_raw(&mut self) -> Res<u32> {
        self.align(4)?;
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn string(&mut self) -> Res<String> {
        let len = self.u32_raw()? as usize;
        let b = self.take(len + 1)?;
        Ok(String::from_utf8_lossy(&b[..len]).into_owned())
    }

    fn signature(&mut self) -> Res<String> {
        let len = self.take(1)?[0] as usize;
        let b = self.take(len + 1)?;
        Ok(String::from_utf8_lossy(&b[..len]).into_owned())
    }

    /// Reads every value in `sig` (a sequence of complete types).
    pub fn read_all(&mut self, sig: &str) -> Res<Vec<Value>> {
        let mut out = Vec::new();
        let mut rest = sig.as_bytes();
        while !rest.is_empty() {
            let n = single_type_len(rest)?;
            out.push(self.read(&rest[..n])?);
            rest = &rest[n..];
        }
        Ok(out)
    }

    /// Reads one value of the single complete type `t`.
    pub fn read(&mut self, t: &[u8]) -> Res<Value> {
        self.depth += 1;
        if self.depth > 64 {
            return Err(WireError("nested too deeply"));
        }
        let v = self.read_inner(t);
        self.depth -= 1;
        v
    }

    fn read_inner(&mut self, t: &[u8]) -> Res<Value> {
        Ok(match t[0] {
            b'y' => Value::Byte(self.take(1)?[0]),
            b'b' => Value::Bool(self.u32_raw()? != 0),
            b'n' => {
                self.align(2)?;
                let b = self.take(2)?;
                Value::I16(i16::from_le_bytes([b[0], b[1]]))
            }
            b'q' => {
                self.align(2)?;
                let b = self.take(2)?;
                Value::U16(u16::from_le_bytes([b[0], b[1]]))
            }
            b'i' => Value::I32(self.u32_raw()? as i32),
            b'u' => Value::U32(self.u32_raw()?),
            b'h' => Value::Fd(self.u32_raw()?),
            b'x' | b't' | b'd' => {
                self.align(8)?;
                let b: [u8; 8] = self.take(8)?.try_into().map_err(|_| WireError("short"))?;
                match t[0] {
                    b'x' => Value::I64(i64::from_le_bytes(b)),
                    b't' => Value::U64(u64::from_le_bytes(b)),
                    _ => Value::F64(f64::from_le_bytes(b)),
                }
            }
            b's' => Value::Str(self.string()?),
            b'o' => Value::Path(self.string()?),
            b'g' => Value::Sig(self.signature()?),
            b'v' => {
                let sig = self.signature()?;
                let st = sig.as_bytes();
                if st.is_empty() || single_type_len(st)? != st.len() {
                    return Err(WireError("bad variant signature"));
                }
                Value::Variant(Box::new(self.read(st)?))
            }
            b'(' => {
                self.align(8)?;
                let inner = &t[1..t.len() - 1];
                let mut fields = Vec::new();
                let mut rest = inner;
                while !rest.is_empty() {
                    let n = single_type_len(rest)?;
                    fields.push(self.read(&rest[..n])?);
                    rest = &rest[n..];
                }
                Value::Struct(fields)
            }
            b'a' => {
                let len = self.u32_raw()? as usize;
                let elem = &t[1..];
                self.align(type_align(elem[0]))?;
                let end = self.pos + len;
                if end > self.data.len() {
                    return Err(WireError("array runs past the end"));
                }
                if elem[0] == b'{' {
                    let kn = single_type_len(&elem[1..])?;
                    let key_t = &elem[1..1 + kn];
                    let val_t = &elem[1 + kn..elem.len() - 1];
                    let mut entries = Vec::new();
                    while self.pos < end {
                        self.align(8)?;
                        let k = self.read(key_t)?;
                        let v = self.read(val_t)?;
                        entries.push((k, v));
                    }
                    Value::Dict(entries)
                } else {
                    let mut items = Vec::new();
                    while self.pos < end {
                        items.push(self.read(elem)?);
                    }
                    Value::Array(items)
                }
            }
            _ => return Err(WireError("unknown type code")),
        })
    }
}

fn type_align(c: u8) -> usize {
    match c {
        b'y' | b'g' | b'v' => 1,
        b'n' | b'q' => 2,
        b'b' | b'i' | b'u' | b's' | b'o' | b'a' | b'h' => 4,
        _ => 8, // x t d ( {
    }
}

/// Length of the first complete type in `sig`.
pub fn single_type_len(sig: &[u8]) -> Res<usize> {
    let Some(&c) = sig.first() else {
        return Err(WireError("empty signature"));
    };
    match c {
        b'a' => Ok(1 + single_type_len(&sig[1..])?),
        b'(' | b'{' => {
            let close = if c == b'(' { b')' } else { b'}' };
            let mut i = 1;
            while i < sig.len() && sig[i] != close {
                i += single_type_len(&sig[i..])?;
            }
            if i >= sig.len() {
                return Err(WireError("unclosed struct in signature"));
            }
            Ok(i + 1)
        }
        b'y' | b'b' | b'n' | b'q' | b'i' | b'u' | b'x' | b't' | b'd' | b's' | b'o' | b'g'
        | b'v' | b'h' => Ok(1),
        _ => Err(WireError("bad signature")),
    }
}

pub const METHOD_CALL: u8 = 1;
pub const METHOD_RETURN: u8 = 2;
pub const ERROR: u8 = 3;

#[derive(Debug, Clone, Default)]
pub struct Message {
    pub kind: u8,
    pub reply_serial: Option<u32>,
    pub path: Option<String>,
    pub interface: Option<String>,
    pub member: Option<String>,
    pub error_name: Option<String>,
    pub sender: Option<String>,
    pub signature: String,
    pub body: Vec<Value>,
}

impl Message {
    /// The error text of an error reply.
    pub fn error_text(&self) -> String {
        let name = self.error_name.as_deref().unwrap_or("error");
        match self.body.first().and_then(Value::str) {
            Some(m) if !m.is_empty() => format!("{name}: {m}"),
            _ => name.to_string(),
        }
    }

    pub fn arg(&self, i: usize) -> Option<&Value> {
        self.body.get(i)
    }
}

/// What a method call needs.
pub struct Call<'a> {
    pub dest: &'a str,
    pub path: &'a str,
    pub iface: &'a str,
    pub member: &'a str,
    pub sig: &'a str,
    pub body: &'a [u8],
    pub flags: u8,
}

/// Encodes a method call.
pub fn encode_call(c: &Call, serial: u32) -> Vec<u8> {
    // The fields array sits at offset 12 of the message. Build it there so
    // the padding inside it comes out right, then drop the placeholder.
    let mut fields = Writer { buf: vec![0; 12] };
    let field = |w: &mut Writer, code: u8, sig: &str, f: &dyn Fn(&mut Writer)| {
        w.begin_struct();
        w.byte(code);
        w.variant(sig, |w| f(w));
    };
    fields.array(8, |w| {
        field(w, 1, "o", &|w| {
            w.path(c.path);
        });
        if !c.iface.is_empty() {
            field(w, 2, "s", &|w| {
                w.str(c.iface);
            });
        }
        field(w, 3, "s", &|w| {
            w.str(c.member);
        });
        if !c.dest.is_empty() {
            field(w, 6, "s", &|w| {
                w.str(c.dest);
            });
        }
        if !c.sig.is_empty() {
            field(w, 8, "g", &|w| {
                w.sig(c.sig);
            });
        }
    });
    let mut msg = Vec::with_capacity(fields.buf.len() + c.body.len() + 8);
    msg.extend_from_slice(&[b'l', METHOD_CALL, c.flags, 1]);
    msg.extend_from_slice(&(c.body.len() as u32).to_le_bytes());
    msg.extend_from_slice(&serial.to_le_bytes());
    msg.extend_from_slice(&fields.buf[12..]);
    while !msg.len().is_multiple_of(8) {
        msg.push(0);
    }
    msg.extend_from_slice(c.body);
    msg
}

/// Total size of the message at the start of `buf`, once its fixed header
/// has arrived.
pub fn message_len(buf: &[u8]) -> Res<Option<usize>> {
    if buf.len() < 16 {
        return Ok(None);
    }
    if buf[0] != b'l' {
        return Err(WireError("big-endian messages are not supported"));
    }
    let body = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]) as usize;
    let fields = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]) as usize;
    let header = (16 + fields).div_ceil(8) * 8;
    let total = header + body;
    if total > 128 << 20 {
        return Err(WireError("message too large"));
    }
    Ok(Some(total))
}

/// Decodes a complete message.
pub fn decode(buf: &[u8]) -> Res<Message> {
    let total = message_len(buf)?.ok_or(WireError("short header"))?;
    if buf.len() < total {
        return Err(WireError("short message"));
    }
    let mut m = Message { kind: buf[1], ..Message::default() };
    let body_len = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]) as usize;
    let mut r = Reader::new(&buf[12..], 12);
    let fields = r.read(b"a(yv)")?;
    for f in fields.into_items() {
        let mut it = f.into_items().into_iter();
        let (Some(Value::Byte(code)), Some(Value::Variant(v))) = (it.next(), it.next()) else {
            continue;
        };
        match code {
            1 => m.path = v.into_string(),
            2 => m.interface = v.into_string(),
            3 => m.member = v.into_string(),
            4 => m.error_name = v.into_string(),
            5 => m.reply_serial = v.u32(),
            7 => m.sender = v.into_string(),
            8 => m.signature = v.into_string().unwrap_or_default(),
            _ => {}
        }
    }
    let body_start = total - body_len;
    if !m.signature.is_empty() {
        let mut r = Reader::new(&buf[body_start..total], body_start);
        m.body = r.read_all(&m.signature)?;
    }
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_lengths() {
        assert_eq!(single_type_len(b"a(so)i").unwrap(), 5);
        assert_eq!(single_type_len(b"a{sv}").unwrap(), 5);
        assert_eq!(single_type_len(b"((so)(so)(so)iiassusau)").unwrap(), 23);
        assert!(single_type_len(b"(si").is_err());
        assert!(single_type_len(b"z").is_err());
    }

    #[test]
    fn call_round_trips() {
        let mut body = Writer::new();
        body.str("org.a11y.atspi.Accessible").str("Name");
        let bytes = encode_call(
            &Call {
                dest: ":1.42",
                path: "/org/a11y/atspi/accessible/7",
                iface: "org.freedesktop.DBus.Properties",
                member: "Get",
                sig: "ss",
                body: &body.buf,
                flags: 0,
            },
            9,
        );
        assert_eq!(message_len(&bytes).unwrap(), Some(bytes.len()));
        let m = decode(&bytes).unwrap();
        assert_eq!(m.kind, METHOD_CALL);
        assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 9);
        assert_eq!(m.path.as_deref(), Some("/org/a11y/atspi/accessible/7"));
        assert_eq!(m.member.as_deref(), Some("Get"));
        assert_eq!(m.signature, "ss");
        assert_eq!(m.body[1].str(), Some("Name"));
    }

    #[test]
    fn nested_values() {
        // The AT-SPI match rule: (aiia{ss}iaiiasib)
        let mut w = Writer::new();
        w.begin_struct();
        w.array(4, |w| {
            w.i32(0x4200_0000).i32(0);
        });
        w.i32(1);
        w.array(8, |_| {});
        w.i32(3);
        w.array(4, |w| {
            for v in [2432, -1055377109, 151027712, 0, 0] {
                w.i32(v);
            }
        });
        w.i32(2);
        w.array(4, |_| {});
        w.i32(3);
        w.bool(false);
        w.u32(1).i32(0).bool(true);
        let mut r = Reader::new(&w.buf, 0);
        let v = r.read_all("(aiia{ss}iaiiasib)uib").unwrap();
        let rule = v[0].items();
        assert_eq!(rule[0].items()[0], Value::I32(0x4200_0000));
        assert_eq!(rule[4].items().len(), 5);
        assert_eq!(rule[4].items()[1], Value::I32(-1055377109));
        assert_eq!(rule[8], Value::Bool(false));
        assert_eq!(v[1], Value::U32(1));
        assert_eq!(v[3], Value::Bool(true));
        assert_eq!(r.pos(), w.buf.len());
    }

    #[test]
    fn dicts_and_variants() {
        let mut w = Writer::new();
        w.array(8, |w| {
            w.begin_struct().str("IsEnabled").variant("b", |w| {
                w.bool(true);
            });
            w.begin_struct().str("Name").variant("s", |w| {
                w.str("x");
            });
        });
        let v = Reader::new(&w.buf, 0).read(b"a{sv}").unwrap();
        let Value::Dict(d) = v else { panic!("not a dict") };
        assert_eq!(d[0].0.str(), Some("IsEnabled"));
        assert_eq!(d[0].1.bool(), Some(true));
        assert_eq!(d[1].1.str(), Some("x"));
    }

    #[test]
    fn rejects_garbage() {
        assert!(decode(&[b'B'; 32]).is_err());
        let mut bad = vec![b'l', 2, 0, 1];
        bad.extend_from_slice(&u32::MAX.to_le_bytes());
        bad.extend_from_slice(&[0; 8]);
        assert!(message_len(&bad).is_err());
        // An array claiming to be longer than the data.
        let mut w = Writer::new();
        w.u32(1000);
        assert!(Reader::new(&w.buf, 0).read(b"ai").is_err());
    }
}
