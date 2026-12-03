// SPDX-License-Identifier: Apache-2.0
//! The benchmark's client of the native protocol (spec/native-protocol.md): one connection per
//! worker, TLS as the PostgreSQL client uses it, one request in flight. Every answer is decoded
//! as the PostgreSQL client's rows are: every field and key part of every node materialised as
//! text (strings without padding, decimals, timestamps, integers), so both sides do the same
//! work per row.

use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const ROWS: u8 = 0x12;
const JSON: u8 = 0x13;
const ERROR: u8 = 0x14;
const DESCRIBE: u8 = 0x11;
const UNDESCRIBE: u8 = 0x17;
const CHANGE: u8 = 0x15;
const MORE: u8 = 0x02;

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

#[derive(Clone)]
enum Ty {
    Str,
    Int(bool),
    Dec(u32),
    Date,
    Ts,
    Bool,
    Bytes,
    Enum(Vec<(String, String)>),
    Other,
}

fn ty(t: &str) -> Ty {
    if t.starts_with("string(") {
        Ty::Str
    } else if let Some(x) = t.strip_prefix("decimal(") {
        Ty::Dec(x.trim_end_matches(')').split(',').nth(1).and_then(|s| s.trim().parse().ok()).unwrap_or(0))
    } else if t.starts_with("int") {
        Ty::Int(true)
    } else if t.starts_with("uint") {
        Ty::Int(false)
    } else if t.starts_with("bytes(") {
        Ty::Bytes
    } else {
        match t {
            "date" => Ty::Date,
            "timestamp" => Ty::Ts,
            "bool" => Ty::Bool,
            "text" => Ty::Str,
            _ => match serde_json::from_str::<serde_json::Value>(t).ok().and_then(|v| v.get("enum").and_then(|e| e.as_array()).cloned()) {
                Some(m) => Ty::Enum(m.iter().map(|x| (x["name"].as_str().unwrap_or("").into(), x["value"].as_str().unwrap_or("").into())).collect()),
                None => Ty::Other,
            },
        }
    }
}

struct F {
    name: String,
    ty: Ty,
    tail: bool,
    off: usize,
    len: usize,
    shown: u8,
}

struct Desc {
    type_name: String,
    bucket: usize,
    key: Vec<(Ty, bool)>,
    fixed: usize,
    fields: Vec<F>,
    /// The fixed `string(n)` fields by offset (offset, n, shown): they travel trimmed.
    strs: Vec<(usize, usize, bool)>,
}

/// A node as text: its type, key parts and fields (name, value).
pub struct Node {
    pub type_name: String,
    #[allow(dead_code)]
    pub depth: usize,
    pub key: Vec<String>,
    pub fields: Vec<(String, String)>,
}

struct Rd<'a>(&'a [u8], usize);
impl<'a> Rd<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let s = self.0.get(self.1..self.1 + n).ok_or("short frame")?;
        self.1 += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn varint(&mut self) -> Result<u64, String> {
        let mut v = 0u64;
        for i in 0..10 {
            let x = self.u8()?;
            v |= ((x & 0x7F) as u64) << (7 * i);
            if x & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err("varint".into())
    }
    fn lp(&mut self) -> Result<&'a [u8], String> {
        let n = self.varint()? as usize;
        self.take(n)
    }
    fn str(&mut self) -> Result<&'a str, String> {
        std::str::from_utf8(self.lp()?).map_err(|e| e.to_string())
    }
}

fn put_varint(o: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        o.push((v as u8) | 0x80);
        v >>= 7;
    }
    o.push(v as u8);
}

fn put_lp(o: &mut Vec<u8>, b: &[u8]) {
    put_varint(o, b.len() as u64);
    o.extend_from_slice(b);
}

fn frame(op: u8, stream: u32, body: &[u8]) -> Vec<u8> {
    let mut f = ((6 + body.len()) as u32).to_be_bytes().to_vec();
    f.push(op);
    f.push(0);
    f.extend_from_slice(&stream.to_be_bytes());
    f.extend_from_slice(body);
    f
}

fn field(r: &mut Rd) -> Result<F, String> {
    let _n = r.varint()?;
    let name = r.str()?.to_string();
    let t = ty(r.str()?);
    let tail = r.u8()? == 1;
    let off = r.varint()? as usize;
    let len = r.varint()? as usize;
    let _scale = r.u8()?;
    Ok(F { name, ty: t, tail, off, len, shown: r.u8()? })
}

fn describe(b: &[u8]) -> Result<(u64, Desc), String> {
    let mut r = Rd(b, 0);
    let id = r.varint()?;
    r.take(32)?;
    r.str()?;
    let tpath = r.str()?.to_string();
    r.u16()?;
    let bucket = r.u8()? as usize;
    r.u8()?;
    let mut key = vec![];
    for _ in 0..r.varint()? {
        r.str()?;
        let t = ty(r.str()?);
        let d = r.u8()? == 1;
        r.str()?;
        key.push((t, d));
    }
    let fixed = r.varint()? as usize;
    let mut fields = vec![];
    for _ in 0..r.varint()? {
        fields.push(field(&mut r)?);
    }
    // Variant cases and defaults are not in the benchmark's schema.
    let mut strs: Vec<(usize, usize, bool)> = fields.iter().filter(|f| !f.tail && matches!(f.ty, Ty::Str)).map(|f| (f.off, f.len, f.shown == 1)).collect();
    strs.sort_unstable();
    Ok((id, Desc { type_name: tpath.rsplit('/').next().unwrap_or("").into(), bucket, key, fixed, fields, strs }))
}

/// A node value as stored, from its wire form (spec native-protocol.md section 6.3): each
/// fixed string's length and bytes, padded back with spaces (shown) or zeros.
fn restore(d: &Desc, wire: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(wire.len() + d.strs.iter().map(|s| s.1).sum::<usize>());
    let mut r = Rd(wire, 0);
    for &(off, n, shown) in &d.strs {
        out.extend_from_slice(r.take(off - out.len())?);
        let k = r.varint()? as usize;
        if k > n {
            return Err("P13: a trimmed length above the field's".into());
        }
        out.extend_from_slice(r.take(k)?);
        out.resize(off + n, if shown { b' ' } else { 0 });
    }
    out.extend_from_slice(&wire[r.1..]);
    if out.len() < d.fixed {
        return Err("P13: a value that ends inside the fixed area".into());
    }
    Ok(out)
}

fn be(b: &[u8], signed: bool) -> i128 {
    let mut v: i128 = if signed && b.first().is_some_and(|x| x & 0x80 != 0) { -1 } else { 0 };
    for &x in b {
        v = (v << 8) | x as i128;
    }
    v
}

fn dec_text(v: i128, s: u32) -> String {
    let d = v.unsigned_abs().to_string();
    let s = s as usize;
    let body = if s == 0 {
        d
    } else {
        let d = format!("{d:0>w$}", w = s + 1);
        format!("{}.{}", &d[..d.len() - s], &d[d.len() - s..])
    };
    if v < 0 { format!("-{body}") } else { body }
}

fn ts_text(us: i64) -> String {
    let (days, rem) = (us.div_euclid(86_400_000_000), us.rem_euclid(86_400_000_000));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:06}Z", rem / 3_600_000_000, rem / 60_000_000 % 60, rem / 1_000_000 % 60, rem % 1_000_000)
}

fn packed(b: &[u8]) -> i128 {
    let mut v: i128 = 0;
    for (i, &x) in b.iter().enumerate() {
        v = v * 10 + (x >> 4) as i128;
        if i + 1 < b.len() {
            v = v * 10 + (x & 15) as i128;
        } else if matches!(x & 15, 0xD | 0xB) {
            v = -v;
        }
    }
    v
}

fn value(t: &Ty, b: &[u8]) -> String {
    match t {
        Ty::Str | Ty::Other => String::from_utf8_lossy(b).trim_end_matches(' ').to_string(),
        Ty::Int(s) => be(b, *s).to_string(),
        Ty::Dec(s) => dec_text(packed(b), *s),
        Ty::Ts => ts_text(be(b, true) as i64),
        Ty::Date => ts_text(be(b, true) as i64 * 86_400_000_000)[..10].to_string(),
        Ty::Bool => (b.first() == Some(&1)).to_string(),
        Ty::Bytes => b.iter().map(|x| format!("{x:02x}")).collect(),
        Ty::Enum(m) => {
            let s = String::from_utf8_lossy(b);
            let s = s.trim_end_matches(' ');
            m.iter().find(|(_, v)| v == s).map(|(n, _)| n.clone()).unwrap_or_else(|| s.to_string())
        }
    }
}

fn key_part(c: &[u8], p: &mut usize, t: &Ty, desc: bool) -> Result<String, String> {
    let at = |i: usize| -> Result<u8, String> { c.get(i).map(|x| if desc { !x } else { *x }).ok_or_else(|| "short key".to_string()) };
    match t {
        Ty::Int(_) | Ty::Dec(_) | Ty::Date | Ty::Ts => {
            let h = at(*p)?;
            let n = if h >= 0x80 { (h - 0x80) as usize } else { (0x80 - h) as usize };
            let mut m = 0u128;
            for i in 0..n {
                let x = at(*p + 1 + i)?;
                m = (m << 8) | if h >= 0x80 { x } else { !x } as u128;
            }
            *p += 1 + n;
            let v = if h >= 0x80 { m as i128 } else { -(m as i128) };
            Ok(match t {
                Ty::Dec(s) => dec_text(v, *s),
                Ty::Ts => ts_text(v as i64),
                Ty::Date => ts_text(v as i64 * 86_400_000_000)[..10].to_string(),
                _ => v.to_string(),
            })
        }
        _ => {
            let mut v = vec![];
            loop {
                let x = at(*p)?;
                if x == 0 {
                    let y = at(*p + 1)?;
                    *p += 2;
                    if y == 1 {
                        break;
                    }
                    v.push(0);
                } else {
                    v.push(x);
                    *p += 1;
                }
            }
            Ok(String::from_utf8_lossy(&v).into_owned())
        }
    }
}

/// A connection.
pub struct Conn {
    s: Box<dyn Io>,
    buf: Vec<u8>,
    descs: HashMap<u64, Arc<Desc>>,
    /// Bytes received for the last answer (its frames, headers included).
    pub last_bytes: usize,
    /// A change stream is open on stream 5.
    cdc: bool,
    /// The last listing page's `next` (the `after` of the page after it).
    pub next: Option<String>,
}

impl Conn {
    /// Connects (TLS with `tls`, the PostgreSQL client's settings; plain without) and
    /// authenticates with an API key.
    pub async fn connect(addr: &str, key: &str, tls: Option<Arc<rustls::ClientConfig>>) -> Result<Conn, String> {
        let tcp = tokio::net::TcpStream::connect(addr).await.map_err(|e| format!("{addr}: {e}"))?;
        let _ = tcp.set_nodelay(true);
        let tcp = crate::wire::Counted(tcp);
        let s: Box<dyn Io> = match tls {
            Some(cfg) => {
                let mut c = (*cfg).clone();
                c.alpn_protocols = vec![b"oliviadb/1".to_vec()];
                let name = rustls::pki_types::ServerName::try_from("localhost").unwrap().to_owned();
                Box::new(tokio_rustls::TlsConnector::from(Arc::new(c)).connect(name, tcp).await.map_err(|e| e.to_string())?)
            }
            None => Box::new(tcp),
        };
        let mut c = Conn { s, buf: vec![], descs: HashMap::new(), last_bytes: 0, cdc: false, next: None };
        let mut hello = vec![0, 1, 0, 1];
        put_varint(&mut hello, 0);
        let mut auth = vec![];
        put_lp(&mut auth, b"token");
        put_lp(&mut auth, key.as_bytes());
        let mut both = frame(0x01, 1, &hello);
        both.extend(frame(0x03, 1, &auth));
        c.s.write_all(&both).await.map_err(|e| e.to_string())?;
        for want in [0x02u8, 0x04] {
            let (op, _, _, b) = c.read().await?;
            if op != want {
                return Err(format!("handshake: opcode {op:#04x}: {}", String::from_utf8_lossy(&b)));
            }
        }
        Ok(c)
    }

    async fn read(&mut self) -> Result<(u8, u8, u32, Vec<u8>), String> {
        loop {
            if self.buf.len() >= 4 {
                let n = u32::from_be_bytes(self.buf[..4].try_into().unwrap()) as usize;
                if self.buf.len() >= 4 + n {
                    let f: Vec<u8> = self.buf.drain(..4 + n).collect();
                    self.last_bytes += f.len();
                    crate::wire::frame_received();
                    return Ok((f[4], f[5], u32::from_be_bytes(f[6..10].try_into().unwrap()), f[10..].to_vec()));
                }
            }
            let mut c = [0u8; 64 << 10];
            let n = self.s.read(&mut c).await.map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("the server closed the connection".into());
            }
            self.buf.extend_from_slice(&c[..n]);
        }
    }

    async fn send(&mut self, route: u8, path: &str, params: &[(&str, &str)], body: &[u8]) -> Result<(), String> {
        let mut b = vec![route];
        put_lp(&mut b, path.as_bytes());
        put_varint(&mut b, params.len() as u64);
        let mut ps = params.to_vec();
        ps.sort();
        for (k, v) in ps {
            put_lp(&mut b, k.as_bytes());
            put_lp(&mut b, v.as_bytes());
        }
        put_lp(&mut b, body);
        self.last_bytes = 0;
        self.s.write_all(&frame(0x10, 3, &b)).await.map_err(|e| e.to_string())
    }

    fn node(&self, r: &mut Rd, out: &mut Vec<Node>) -> Result<(), String> {
        let id = r.varint()?;
        if id == 0 {
            r.str()?;
            r.str()?;
            return Ok(());
        }
        let d = self.descs.get(&id).ok_or("descriptor not held")?.clone();
        let depth = r.varint()? as usize;
        let comp = r.lp()?;
        let restored = restore(&d, r.lp()?)?;
        let data = &restored[..];
        let nf = r.u8()?;
        if nf & 1 != 0 {
            for _ in 0..r.varint()? {
                r.u16()?;
            }
        }
        let mut masks = vec![];
        if nf & 2 != 0 {
            for _ in 0..r.varint()? {
                masks.push((r.varint()?, r.str()?.to_string()));
            }
        }
        if nf & 4 != 0 {
            r.str()?;
        }
        if nf & 8 != 0 {
            r.take(4)?;
        }
        if nf & 16 != 0 {
            r.str()?;
        }
        let mut p = 2 + d.bucket;
        let key = d.key.iter().map(|(t, desc)| key_part(comp, &mut p, t, *desc)).collect::<Result<Vec<_>, _>>()?;
        // The tail: varint lengths and bytes after the fixed area.
        let mut tails: Vec<&[u8]> = vec![];
        let mut q = d.fixed;
        while q < data.len() {
            let mut rr = Rd(data, q);
            let s = rr.lp()?;
            q = rr.1;
            tails.push(s);
        }
        let fields = d
            .fields
            .iter()
            .filter(|f| f.shown == 1)
            .map(|f| {
                let b = if f.tail { tails.get(f.off).copied().unwrap_or(&[]) } else { &data[f.off..f.off + f.len] };
                (f.name.clone(), value(&f.ty, b))
            })
            .collect();
        out.push(Node { type_name: d.type_name.clone(), depth, key, fields });
        Ok(())
    }

    /// A read (GET 1, LOOKUP 2, SEARCH 3): every node as text.
    pub async fn rows(&mut self, route: u8, path: &str, params: &[(&str, &str)], body: &[u8]) -> Result<Vec<Node>, String> {
        self.send(route, path, params, body).await?;
        self.next = None;
        let mut out = vec![];
        loop {
            let (op, flags, _, b) = self.read().await?;
            match op {
                DESCRIBE => {
                    let (id, d) = describe(&b)?;
                    self.descs.insert(id, Arc::new(d));
                }
                UNDESCRIBE => {
                    let id = Rd(&b, 0).varint()?;
                    self.descs.remove(&id);
                }
                ROWS => {
                    let mut r = Rd(&b, 0);
                    let f = r.u8()?;
                    if f & 1 != 0 {
                        r.take(8)?;
                    }
                    if f & 2 != 0 {
                        self.next = Some(r.str()?.to_string());
                    }
                    if f & 4 != 0 {
                        r.str()?;
                    }
                    if f & 8 != 0 {
                        r.take(9)?;
                    }
                    if f & 16 != 0 {
                        r.take(8)?;
                    }
                    while r.1 < b.len() {
                        self.node(&mut r, &mut out)?;
                    }
                    if flags & MORE == 0 {
                        return Ok(out);
                    }
                }
                ERROR => return Err(format!("native error: {}", String::from_utf8_lossy(&b))),
                o => return Err(format!("opcode {o:#04x} in a result")),
            }
        }
    }

    /// A write or transaction (TXN 4, WRITE 5): its status.
    pub async fn write(&mut self, route: u8, path: &str, params: &[(&str, &str)], body: &[u8]) -> Result<u16, String> {
        self.send(route, path, params, body).await?;
        let (op, _, _, b) = self.read().await?;
        match op {
            JSON => Ok(u16::from_be_bytes([b[0], b[1]])),
            _ => Err(format!("native error: {}", String::from_utf8_lossy(&b))),
        }
    }

    /// The next records of the change stream (opened from `start` at the first call): at most
    /// `max`, or what came before `quiet` passed without one; each decoded.
    pub async fn changes(&mut self, paths: &str, max: u64, quiet: std::time::Duration) -> Result<u64, String> {
        if !self.cdc {
            let mut b = vec![0x06];
            put_lp(&mut b, b"");
            put_varint(&mut b, 2);
            for (k, v) in [("from", "start"), ("path", paths)] {
                put_lp(&mut b, k.as_bytes());
                put_lp(&mut b, v.as_bytes());
            }
            put_lp(&mut b, b"");
            self.s.write_all(&frame(0x10, 5, &b)).await.map_err(|e| e.to_string())?;
            self.cdc = true;
        }
        let mut n = 0u64;
        loop {
            if n >= max {
                return Ok(n);
            }
            match tokio::time::timeout(quiet, self.read()).await {
                Err(_) => return Ok(n),
                Ok(r) => {
                    let (op, _, _, b) = r?;
                    match op {
                        DESCRIBE => {
                            let (id, d) = describe(&b)?;
                            self.descs.insert(id, Arc::new(d));
                        }
                        CHANGE => {
                            // The record: its header, then its nodes decoded as text.
                            let mut r = Rd(&b, 0);
                            let cf = r.u8()?;
                            r.str()?;
                            r.take(8 + 1 + 16)?;
                            r.str()?;
                            let mut out = vec![];
                            for bit in [1u8, 2] {
                                if cf & bit != 0 {
                                    self.node(&mut r, &mut out)?;
                                }
                            }
                            n += 1;
                        }
                        ERROR => return Err(format!("native error: {}", String::from_utf8_lossy(&b))),
                        _ => {}
                    }
                }
            }
        }
    }
}
