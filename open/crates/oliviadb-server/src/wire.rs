// SPDX-License-Identifier: Apache-2.0
//! The native protocol (`spec/native-protocol.md`, version 1): length-prefixed frames with a
//! stream id, many requests in flight on one connection, over TCP (TLS from the first byte
//! when configured), a Unix socket, or any byte stream. This module has the frames and the
//! connection's state machine; the requests map to fixed HTTP routes and share their
//! handlers, so both front ends apply the same rights.
//!
//! HELLO's `compression` is answered `none`: the protocol allows uncompressed frames.
//!
//! Byte order: every fixed-width integer is big-endian (spec section 2, "Byte order").

use crate::auth::Caller;
use crate::{App, Problem};
use bytes::BufMut;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Test hook (0 in service): milliseconds by which a read answered in row form releases its
/// stream late, to show that its last frame waits for the release (`tests/wire.rs`).
#[doc(hidden)]
pub static RELEASE_DELAY_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Test hook (0 in service): milliseconds by which the first read answered in row form after
/// the hook is set holds its frames back before sending them, so that a test sees whether a
/// descriptor it registered reaches the client before another stream's rows that use it.
#[doc(hidden)]
pub static HOLD_FIRST_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The protocol version this server speaks.
pub const VERSION: u16 = 1;
/// The default port (spec section 1).
pub const DEFAULT_PORT: u16 = 7655;
/// Bytes of a frame header: length, opcode, flags, stream.
pub const HEADER: usize = 10;

/// Opcodes (spec section 3).
pub mod op {
    pub const HELLO: u8 = 0x01;
    pub const READY: u8 = 0x02;
    pub const AUTH: u8 = 0x03;
    pub const AUTH_OK: u8 = 0x04;
    pub const REQUEST: u8 = 0x10;
    pub const DESCRIBE: u8 = 0x11;
    pub const ROWS: u8 = 0x12;
    pub const JSON: u8 = 0x13;
    pub const ERROR: u8 = 0x14;
    pub const CHANGE: u8 = 0x15;
    pub const END: u8 = 0x16;
    pub const UNDESCRIBE: u8 = 0x17;
    pub const CANCEL: u8 = 0x20;
    pub const PING: u8 = 0x21;
    pub const PONG: u8 = 0x22;
}

/// Frame flags (spec section 2).
pub const F_COMPRESSED: u8 = 0x01;
pub const F_MORE: u8 = 0x02;

/// Routes of a REQUEST (spec section 4).
pub mod route {
    pub const GET: u8 = 0x01;
    pub const LOOKUP: u8 = 0x02;
    pub const SEARCH: u8 = 0x03;
    pub const TXN: u8 = 0x04;
    pub const WRITE: u8 = 0x05;
    pub const CHANGES: u8 = 0x06;
    pub const DLI: u8 = 0x07;
    pub const PROPOSAL: u8 = 0x08;
    pub const VECTOR_SEARCH: u8 = 0x09;
    pub const LAYOUT_GET: u8 = 0x0A;
    pub const ADMIN_LAYOUTS: u8 = 0x0B;
    pub const AGG_ERASE_SUBJECT: u8 = 0x0C;
    pub const ADMIN_STATS: u8 = 0x0D;
    pub const ADMIN_CHECK: u8 = 0x0E;
    pub const MEMORY_INDEX_PURGE: u8 = 0x0F;
}

/// The server's limits (spec section 3, "Limits against slow and hostile clients").
#[derive(Debug, Clone)]
pub struct Limits {
    /// The largest frame, header included.
    pub max_frame: u32,
    pub max_streams: usize,
    pub handshake_timeout: Duration,
    pub idle_timeout: Duration,
    pub max_connections: usize,
    /// Connections from one client address (0: no limit of its own; a Unix socket counts in
    /// `max_connections` only).
    pub max_connections_per_address: usize,
    /// Type descriptors a connection holds (spec section 5).
    pub max_descriptors: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            max_frame: 1 << 20,
            max_streams: 1024,
            handshake_timeout: Duration::from_secs(10),
            idle_timeout: Duration::from_secs(300),
            max_connections: 1024,
            max_connections_per_address: 256,
            max_descriptors: 4096,
        }
    }
}

/// One frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub op: u8,
    pub flags: u8,
    pub stream: u32,
    pub body: Vec<u8>,
}

/// A protocol error (spec section 8): its code, HTTP-like status, whether the connection
/// closes after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtoErr {
    pub code: &'static str,
    pub status: u16,
    pub close: bool,
    pub detail: String,
}

impl ProtoErr {
    fn new(code: &'static str, detail: impl Into<String>) -> ProtoErr {
        let (status, close) = match code {
            "P04" | "P09" => (if code == "P09" { 429 } else { 400 }, false),
            "P08" => (413, true),
            "P11" => (408, true),
            "P12" => (401, false),
            _ => (400, true),
        };
        ProtoErr { code, status, close, detail: detail.into() }
    }

    /// The problem document: the HTTP shape with the protocol error's code.
    pub fn json(&self) -> Value {
        json!({
            "type": "https://olivia-db.com/problems/protocol-error",
            "title": "protocol error",
            "status": self.status,
            "detail": self.detail,
            "retryable": self.status == 429,
            "code": self.code,
        })
    }
}

/// Reads one frame from the start of `buf`: `Ok(None)` when more bytes are needed,
/// `Ok(Some((frame, used)))`, or the error for a header that cannot be a frame (a length
/// below the header's or above `max_frame`: refused before the body is read; a flag bit
/// that is not defined).
pub fn parse(buf: &[u8], max_frame: u32) -> Result<Option<(Frame, usize)>, ProtoErr> {
    if buf.len() < 4 {
        return Ok(None);
    }
    let len = u32::from_be_bytes(buf[..4].try_into().unwrap()) as usize;
    if len < HEADER - 4 {
        return Err(ProtoErr::new("P01", format!("a frame length of {len}, below the header's 6")));
    }
    if len + 4 > max_frame as usize {
        return Err(ProtoErr::new("P08", format!("a frame of {} bytes, above max_frame {max_frame}", len + 4)));
    }
    if buf.len() < 4 + len {
        return Ok(None);
    }
    let (op, flags) = (buf[4], buf[5]);
    if flags & !(F_COMPRESSED | F_MORE) != 0 {
        return Err(ProtoErr::new("P03", format!("flag bits {flags:#04x}")));
    }
    if flags & F_COMPRESSED != 0 {
        return Err(ProtoErr::new("P03", "a compressed frame: this connection agreed on no compression"));
    }
    let stream = u32::from_be_bytes(buf[6..10].try_into().unwrap());
    Ok(Some((Frame { op, flags, stream, body: buf[HEADER..4 + len].to_vec() }, 4 + len)))
}

/// Appends a frame.
pub fn encode(out: &mut Vec<u8>, op: u8, flags: u8, stream: u32, body: &[u8]) {
    out.extend_from_slice(&((HEADER - 4 + body.len()) as u32).to_be_bytes());
    out.push(op);
    out.push(flags);
    out.extend_from_slice(&stream.to_be_bytes());
    out.extend_from_slice(body);
}

/// A frame as bytes.
pub fn frame(op: u8, stream: u32, body: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(HEADER + body.len());
    encode(&mut v, op, 0, stream, body);
    v
}

// ---- body fields ----

/// A reader of body fields; every read checks the length (a short body is P01).
pub struct Rd<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> Rd<'a> {
    pub fn new(b: &'a [u8]) -> Rd<'a> {
        Rd { b, p: 0 }
    }
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], ProtoErr> {
        let s = self
            .b
            .get(self.p..self.p.checked_add(n).ok_or_else(|| ProtoErr::new("P01", "a length out of range"))?)
            .ok_or_else(|| ProtoErr::new("P01", "a body shorter than its fields"))?;
        self.p += n;
        Ok(s)
    }
    pub fn u8(&mut self) -> Result<u8, ProtoErr> {
        Ok(self.take(1)?[0])
    }
    pub fn u16(&mut self) -> Result<u16, ProtoErr> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }
    pub fn u32(&mut self) -> Result<u32, ProtoErr> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }
    pub fn varint(&mut self) -> Result<u64, ProtoErr> {
        let mut v = 0u64;
        for i in 0..10 {
            let x = self.u8()?;
            v |= ((x & 0x7F) as u64) << (7 * i);
            if x & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(ProtoErr::new("P01", "a varint longer than 10 bytes"))
    }
    pub fn lp(&mut self) -> Result<&'a [u8], ProtoErr> {
        let n = self.varint()?;
        self.take(usize::try_from(n).map_err(|_| ProtoErr::new("P01", "a length out of range"))?)
    }
    pub fn str(&mut self) -> Result<&'a str, ProtoErr> {
        std::str::from_utf8(self.lp()?).map_err(|_| ProtoErr::new("P01", "a string that is not UTF-8"))
    }
    /// `varint count, (str, str)*`.
    pub fn map(&mut self) -> Result<BTreeMap<String, String>, ProtoErr> {
        let n = self.varint()?;
        let mut m = BTreeMap::new();
        for _ in 0..n {
            let (k, v) = (self.str()?.to_string(), self.str()?.to_string());
            m.insert(k, v);
        }
        Ok(m)
    }
    /// Eight bytes (a big-endian u64's).
    pub fn take8(&mut self) -> [u8; 8] {
        self.take(8).expect("eight bytes").try_into().unwrap()
    }
    /// The bytes not read yet.
    pub fn rest(&mut self) -> &'a [u8] {
        let r = &self.b[self.p..];
        self.p = self.b.len();
        r
    }
    pub fn at_end(&self) -> bool {
        self.p == self.b.len()
    }
    pub fn end(&self) -> Result<(), ProtoErr> {
        if self.p == self.b.len() { Ok(()) } else { Err(ProtoErr::new("P01", format!("{} bytes after the body's fields", self.b.len() - self.p))) }
    }
}

pub fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

pub fn put_lp(out: &mut Vec<u8>, b: &[u8]) {
    put_varint(out, b.len() as u64);
    out.extend_from_slice(b);
}

pub fn put_map(out: &mut Vec<u8>, m: &BTreeMap<String, String>) {
    put_varint(out, m.len() as u64);
    for (k, v) in m {
        put_lp(out, k.as_bytes());
        put_lp(out, v.as_bytes());
    }
}

/// An ERROR body: the status and the problem document.
pub fn error_body(status: u16, problem: &Value) -> Vec<u8> {
    let mut b = status.to_be_bytes().to_vec();
    put_lp(&mut b, problem.to_string().as_bytes());
    b
}

// ---- authentication back-off ----

/// Waiting before the answer to a failed authentication (spec section 3): 100 ms, doubling
/// per further failure from the same address up to 5 s; forgotten after 10 minutes without
/// one. Shared by the native and the HTTP listener.
#[derive(Default)]
pub struct Backoff {
    m: Mutex<HashMap<IpAddr, (u32, Instant)>>,
}

impl Backoff {
    /// Records a failure from `ip` and returns how long to wait before answering it.
    pub fn failed(&self, ip: IpAddr) -> Duration {
        let mut m = self.m.lock().unwrap();
        let now = Instant::now();
        m.retain(|_, (_, t)| now.duration_since(*t) < Duration::from_secs(600));
        let e = m.entry(ip).or_insert((0, now));
        e.0 = e.0.saturating_add(1);
        e.1 = now;
        Duration::from_millis((100u64 << (e.0 - 1).min(6)).min(5000))
    }
}

// ---- the connection's state machine ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Hello,
    Auth,
    Ready,
}

/// What a frame asks the connection to do.
#[derive(Debug)]
pub enum Act {
    /// Send these bytes (frames).
    Send(Vec<u8>),
    /// Send these bytes after waiting (a failed AUTH), then close when `close`.
    SendLater(Vec<u8>, Duration, bool),
    /// Send, then close the connection.
    Close(Vec<u8>),
    /// Run a request on `stream`.
    Run(u32, Req),
    /// Cancel `stream`.
    Cancel(u32),
    /// A DL/I program frame (spec/dli-programs.md, section 3) on `stream`: its opcode and body.
    Dli(u32, u8, Vec<u8>),
}

/// A request as the HTTP route it stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Req {
    pub method: String,
    pub path: String,
    pub query: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

/// The state of one connection, apart from its IO: the handshake, the caller, the streams
/// in flight. Pure, so that the fuzz corpus drives it directly.
pub struct Conn {
    pub phase: Phase,
    pub caller: Option<Caller>,
    pub limits: Limits,
    /// Streams in flight, each with its cancel flag.
    pub streams: HashMap<u32, Arc<AtomicBool>>,
    pub auth_failures: u32,
    pub over_capacity: bool,
    /// HELLO's `dli_session` option: the name of the client's DL/I programs across
    /// reconnections (spec/dli-programs.md, section 3.4).
    pub dli_session: String,
}

impl Conn {
    pub fn new(limits: Limits) -> Conn {
        Conn { phase: Phase::Hello, caller: None, limits, streams: HashMap::new(), auth_failures: 0, over_capacity: false, dli_session: String::new() }
    }

    fn err(stream: u32, e: &ProtoErr) -> Vec<u8> {
        frame(op::ERROR, stream, &error_body(e.status, &e.json()))
    }

    fn fail(stream: u32, e: ProtoErr) -> Act {
        if e.close { Act::Close(Self::err(stream, &e)) } else { Act::Send(Self::err(stream, &e)) }
    }

    /// The answer to one frame. `auth` checks a credential as the HTTP header would
    /// (`scheme credential`); `backoff` gives the wait after a failure.
    pub fn on_frame(&mut self, f: Frame, auth: &dyn Fn(&str) -> Result<Caller, String>, backoff: &dyn Fn() -> Duration) -> Act {
        match self.step(f, auth, backoff) {
            Ok(a) => a,
            Err((s, e)) => Self::fail(s, e),
        }
    }

    fn step(&mut self, f: Frame, auth: &dyn Fn(&str) -> Result<Caller, String>, backoff: &dyn Fn() -> Duration) -> Result<Act, (u32, ProtoErr)> {
        let s = f.stream;
        let bad = |e: ProtoErr| (s, e);
        if f.flags & F_MORE != 0 {
            return Err(bad(ProtoErr::new("P07", "a client frame with the more bit")));
        }
        match (self.phase, f.op) {
            (_, op::PING) => Ok(Act::Send(frame(op::PONG, s, &f.body))),
            (Phase::Hello, op::HELLO) => {
                let mut r = Rd::new(&f.body);
                let n = r.u16().map_err(bad)?;
                let mut versions = vec![];
                for _ in 0..n {
                    versions.push(r.u16().map_err(bad)?);
                }
                let options = r.map().map_err(bad)?;
                r.end().map_err(bad)?;
                self.dli_session = options.get("dli_session").cloned().unwrap_or_default();
                if !versions.contains(&VERSION) {
                    return Err(bad(ProtoErr::new("P05", format!("versions {versions:?}; this server speaks {VERSION}"))));
                }
                self.phase = Phase::Auth;
                let mut b = VERSION.to_be_bytes().to_vec();
                put_lp(&mut b, format!("oliviadb-server {}", env!("CARGO_PKG_VERSION")).as_bytes());
                b.extend_from_slice(&self.limits.max_frame.to_be_bytes());
                let mut o = BTreeMap::new();
                o.insert("compression".to_string(), "none".to_string());
                o.insert("max_streams".to_string(), self.limits.max_streams.to_string());
                // DL/I read-ahead (spec/dli-programs.md 3.6): offered when the client asks.
                if options.get("dli_read_ahead").is_some_and(|v| v != "0") {
                    o.insert("dli_read_ahead".to_string(), oliviadb_dli_serve::MAX_READ_AHEAD.to_string());
                }
                put_map(&mut b, &o);
                let mut out = frame(op::READY, s, &b);
                if self.over_capacity {
                    let p = Problem::new(503, "unavailable", "the server has its maximum of connections, in all or from this address");
                    out.extend(frame(op::ERROR, 0, &error_body(503, &p.json())));
                    return Ok(Act::Close(out));
                }
                Ok(Act::Send(out))
            }
            (Phase::Auth, op::AUTH) => {
                let mut r = Rd::new(&f.body);
                let scheme = r.str().map_err(bad)?.to_string();
                let cred = r.lp().map_err(bad)?;
                r.end().map_err(bad)?;
                let cred = std::str::from_utf8(cred).map_err(|_| bad(ProtoErr::new("P01", "a credential that is not UTF-8")))?;
                match auth(&format!("{scheme} {cred}")) {
                    Ok(c) => {
                        let mut b = vec![];
                        put_lp(&mut b, c.identity.tenant.as_bytes());
                        put_lp(&mut b, c.identity.principal.as_bytes());
                        self.caller = Some(c);
                        self.phase = Phase::Ready;
                        Ok(Act::Send(frame(op::AUTH_OK, s, &b)))
                    }
                    Err(why) => {
                        self.auth_failures += 1;
                        let e = ProtoErr::new("P12", format!("authentication failed: {why}"));
                        Ok(Act::SendLater(Self::err(s, &e), backoff(), self.auth_failures >= 3))
                    }
                }
            }
            (Phase::Auth, op::REQUEST) => Err(bad(ProtoErr::new("P12", "a request before AUTH_OK"))),
            (Phase::Ready, op::REQUEST) => {
                if s == 0 {
                    return Err(bad(ProtoErr::new("P06", "stream 0")));
                }
                if self.streams.contains_key(&s) {
                    return Err(bad(ProtoErr::new("P06", format!("stream {s} is in flight"))));
                }
                if self.streams.len() >= self.limits.max_streams {
                    return Err(bad(ProtoErr::new("P09", format!("more than {} streams in flight", self.limits.max_streams))));
                }
                let req = request(&f.body).map_err(bad)?;
                self.streams.insert(s, Arc::new(AtomicBool::new(false)));
                Ok(Act::Run(s, req))
            }
            (Phase::Ready, o) if crate::dli_programs::op::is_request(o) => {
                if s == 0 {
                    return Err(bad(ProtoErr::new("P06", "stream 0")));
                }
                if self.streams.contains_key(&s) {
                    return Err(bad(ProtoErr::new("P06", format!("stream {s} is in flight"))));
                }
                if self.streams.len() >= self.limits.max_streams {
                    return Err(bad(ProtoErr::new("P09", format!("more than {} streams in flight", self.limits.max_streams))));
                }
                self.streams.insert(s, Arc::new(AtomicBool::new(false)));
                Ok(Act::Dli(s, o, f.body))
            }
            (Phase::Hello | Phase::Auth, o) if crate::dli_programs::op::is_request(o) => {
                Err(bad(ProtoErr::new("P07", format!("opcode {o:#04x} in the {:?} phase", self.phase))))
            }
            (Phase::Ready, op::CANCEL) => {
                let mut r = Rd::new(&f.body);
                let t = r.u32().map_err(bad)?;
                r.end().map_err(bad)?;
                Ok(Act::Cancel(t))
            }
            (_, op::HELLO | op::AUTH | op::REQUEST | op::CANCEL) => {
                Err(bad(ProtoErr::new("P07", format!("opcode {:#04x} in the {:?} phase", f.op, self.phase))))
            }
            (_, o) => Err(bad(ProtoErr::new("P02", format!("opcode {o:#04x}")))),
        }
    }
}

/// A REQUEST body to the HTTP route it stands for (spec section 4).
pub fn request(body: &[u8]) -> Result<Req, ProtoErr> {
    let mut r = Rd::new(body);
    let route = r.u8()?;
    let path = r.str()?.to_string();
    let mut query = r.map()?;
    let body = r.lp()?.to_vec();
    r.end()?;
    let (method, prefix) = match route {
        route::GET => ("GET".to_string(), "/v1/aggregates/"),
        route::LOOKUP => ("GET".to_string(), "/v1/lookup/"),
        route::SEARCH => ("POST".to_string(), "/v1/search/"),
        route::VECTOR_SEARCH => ("POST".to_string(), "/v1/vector-search/"),
        route::TXN => ("POST".to_string(), "/v1/txn"),
        route::WRITE => {
            let m = query.remove("method").unwrap_or_default();
            if !matches!(m.as_str(), "POST" | "PATCH" | "DELETE") {
                return Err(ProtoErr::new("P04", format!("a write with method {m:?} (POST, PATCH or DELETE)")));
            }
            (m, "/v1/aggregates/")
        }
        route::DLI => ("GET".to_string(), "/v1/dli/"),
        // The proposals routes: `path` is what follows `/v1/proposals` (empty, `{id}`,
        // `{id}/approve`...), `params` `method` is GET or POST.
        route::PROPOSAL => {
            let m = query.remove("method").unwrap_or_else(|| "GET".into());
            if !matches!(m.as_str(), "GET" | "POST") {
                return Err(ProtoErr::new("P04", format!("a proposal request with method {m:?} (GET or POST)")));
            }
            let p = path.trim_matches('/');
            return Ok(Req { method: m, path: if p.is_empty() { "/v1/proposals".into() } else { format!("/v1/proposals/{p}") }, query, body });
        }
        route::CHANGES => {
            if !path.is_empty() {
                return Err(ProtoErr::new("P04", "a CHANGES request has no path: its paths are the parameter path"));
            }
            ("GET".to_string(), "/v1/changes")
        }
        route::LAYOUT_GET => ("GET".to_string(), "/v1/layouts/"),
        route::ADMIN_LAYOUTS if !path.is_empty() => ("GET".to_string(), "/v1/admin/layouts/"),
        route::ADMIN_LAYOUTS => ("GET".to_string(), "/v1/admin/layouts"),
        route::AGG_ERASE_SUBJECT => ("POST".to_string(), "/v1/admin/aggregates/erase"),
        route::ADMIN_STATS => ("GET".to_string(), "/v1/admin/stats"),
        route::ADMIN_CHECK => ("GET".to_string(), "/v1/admin/check"),
        route::MEMORY_INDEX_PURGE => ("POST".to_string(), "/v1/admin/memory/index/purge"),
        x => return Err(ProtoErr::new("P04", format!("route {x:#04x}"))),
    };
    match route {
        route::TXN | route::AGG_ERASE_SUBJECT | route::ADMIN_STATS | route::ADMIN_CHECK | route::MEMORY_INDEX_PURGE if !path.is_empty() => {
            return Err(ProtoErr::new("P04", format!("route {route:#04x} has no path")));
        }
        route::LAYOUT_GET if path.is_empty() => return Err(ProtoErr::new("P04", "LAYOUT_GET needs a layout id")),
        route::LAYOUT_GET | route::ADMIN_LAYOUTS if path.contains('/') => {
            return Err(ProtoErr::new("P04", "expected a single layout id"));
        }
        _ => {}
    }
    Ok(Req { method, path: format!("{prefix}{path}"), query, body })
}

// ---- serving ----

/// The answer frame of a request's outcome.
fn answer(stream: u32, out: Result<(u16, crate::native::Reply), Problem>) -> (Vec<u8>, u16) {
    match out {
        Ok((st, crate::native::Reply::Json(v))) => {
            let mut b = st.to_be_bytes().to_vec();
            put_lp(&mut b, v.to_string().as_bytes());
            (frame(op::JSON, stream, &b), st)
        }
        Ok((st, crate::native::Reply::Raw(raw))) => {
            let mut b = st.to_be_bytes().to_vec();
            put_lp(&mut b, &raw);
            (frame(op::JSON, stream, &b), st)
        }
        Err(p) => (frame(op::ERROR, stream, &error_body(p.status, &p.json())), p.status),
    }
}

/// Runs one JSON request through the same authenticated dispatcher as HTTP.
fn run(app: &App, caller: &Caller, r: &Req) -> Result<(u16, crate::native::Reply), Problem> {
    crate::handle_sync(app, caller, &r.method, &r.path, &r.query, &hyper::HeaderMap::new(), &r.body)
}

/// Serves one connection until it ends (the peer closes, a fatal protocol error, a
/// timeout).
pub async fn session<S>(app: Arc<App>, s: S, peer: Option<IpAddr>, limits: Limits, over_capacity: bool)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut rd, wr) = tokio::io::split(s);
    // One writer task: frames of every stream go through it, whole (frames are atomic).
    let (tx, mut rx) = tokio::sync::mpsc::channel::<(Vec<u8>, bool)>(256);
    let writer = tokio::spawn(async move {
        let mut wr = wr;
        while let Some((bytes, close)) = rx.recv().await {
            if wr.write_all(&bytes).await.is_err() || close {
                break;
            }
        }
        let _ = wr.flush().await;
        let _ = wr.shutdown().await;
    });
    let mut c = Conn::new(limits.clone());
    c.over_capacity = over_capacity;
    let descs = Arc::new(Mutex::new(crate::native::rows::Descs::new(limits.max_descriptors)));
    let done: Arc<Mutex<Vec<u32>>> = Arc::default();
    let progs: Arc<Mutex<crate::dli_programs::ConnPrograms>> = Arc::default();
    let conn_id = {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        N.fetch_add(1, Ordering::Relaxed)
    };
    let mut buf: Vec<u8> = Vec::with_capacity(16 << 10);
    let started = Instant::now();
    'conn: loop {
        // Streams whose answer was sent are no longer in flight.
        for s in std::mem::take(&mut *done.lock().unwrap()) {
            c.streams.remove(&s);
        }
        // Frames already received.
        loop {
            let (f, used) = match parse(&buf, limits.max_frame) {
                Ok(Some(x)) => x,
                Ok(None) => break,
                Err(e) => {
                    let _ = tx.send((Conn::err(0, &e), true)).await;
                    break 'conn;
                }
            };
            buf.drain(..used);
            match c.on_frame(f, &|h| app.auth.authenticate(Some(h)).map_err(|e| e.0), &|| peer.map_or(Duration::from_millis(100), |ip| app.backoff.failed(ip)))
            {
                Act::Send(b) => {
                    if tx.send((b, false)).await.is_err() {
                        break 'conn;
                    }
                }
                Act::Close(b) => {
                    let _ = tx.send((b, true)).await;
                    break 'conn;
                }
                Act::SendLater(b, wait, close) => {
                    tokio::time::sleep(wait).await;
                    let _ = tx.send((b, close)).await;
                    if close {
                        break 'conn;
                    }
                }
                Act::Cancel(s) => {
                    if let Some(flag) = c.streams.get(&s) {
                        flag.store(true, Ordering::Relaxed);
                    }
                }
                Act::Dli(s, o, _) if o == crate::dli_programs::op::DLI_WATCH => {
                    // The session's control stream (spec/dli-programs.md 3.6): open until the
                    // connection ends; DLI_TAKE_BACK frames go out on it.
                    let caller = c.caller.clone().expect("a caller once ready");
                    if !crate::dli_programs::watch(&caller, &c.dli_session, conn_id, s, tx.clone()) {
                        let p = Problem::new(400, "invalid-request", "DLI_WATCH on a connection whose HELLO named no dli_session");
                        done.lock().unwrap().push(s);
                        let _ = tx.send((frame(op::ERROR, s, &error_body(p.status, &p.json())), false)).await;
                    }
                }
                Act::Dli(s, o, body) => {
                    // A retrieval that needs no lock wait is answered here (frame_now); calls
                    // that block (lock waits, sync points, writes) run on the blocking pool.
                    let rest = match crate::dli_programs::frame_now(&app, &progs, o, &body) {
                        crate::dli_programs::Now::Done(out) => {
                            let (bytes, status) = match out {
                                Ok((aop, b)) => (frame(aop, s, &b), 200),
                                Err(p) => (frame(op::ERROR, s, &error_body(p.status, &p.json())), p.status),
                            };
                            crate::audit(&app, c.caller.as_ref(), "DLI", &format!("dli/{o:#04x}"), status, None);
                            c.streams.remove(&s);
                            if tx.send((bytes, false)).await.is_err() {
                                break 'conn;
                            }
                            continue;
                        }
                        crate::dli_programs::Now::Pool => None,
                        crate::dli_programs::Now::Rest(f) => Some(f),
                    };
                    let (app, caller, tx, done, progs) = (app.clone(), c.caller.clone().expect("a caller once ready"), tx.clone(), done.clone(), progs.clone());
                    let session = c.dli_session.clone();
                    let budget = (limits.max_frame / 2) as usize;
                    tokio::spawn(async move {
                        let a2 = app.clone();
                        let c2 = caller.clone();
                        let job = move || match rest {
                            Some(f) => f(),
                            None => crate::dli_programs::frame(&a2, &c2, &session, &progs, o, &body, budget),
                        };
                        let out = tokio::task::spawn_blocking(job).await.unwrap_or_else(|e| Err(crate::join_failed(e)));
                        let (bytes, status) = match out {
                            Ok((aop, b)) => (frame(aop, s, &b), 200),
                            Err(p) => (frame(op::ERROR, s, &error_body(p.status, &p.json())), p.status),
                        };
                        crate::audit(&app, Some(&caller), "DLI", &format!("dli/{o:#04x}"), status, None);
                        done.lock().unwrap().push(s);
                        let _ = tx.send((bytes, false)).await;
                    });
                }
                Act::Run(s, req) if req.path == "/v1/changes" => {
                    // The change stream: CHANGE frames until CANCEL (then END), polled as the
                    // HTTP event stream is.
                    let (app, caller, tx, done, descs) = (app.clone(), c.caller.clone().expect("a caller once ready"), tx.clone(), done.clone(), descs.clone());
                    let max_frame = limits.max_frame;
                    let cancel = c.streams[&s].clone();
                    tokio::spawn(async move {
                        let paths: Vec<String> =
                            req.query.get("path").map(|p| p.split(' ').filter(|x| !x.is_empty()).map(String::from).collect()).unwrap_or_default();
                        let limit = match req.query.get("limit").map_or(Ok(100), |x| crate::cdc::parse_limit(x)) {
                            Ok(n) => n,
                            Err(p) => {
                                let _ = tx.send((frame(op::ERROR, s, &error_body(p.status, &p.json())), false)).await;
                                crate::audit(&app, Some(&caller), &req.method, &req.path, p.status, None);
                                done.lock().unwrap().push(s);
                                return;
                            }
                        };
                        let mut pos = req.query.get("from").cloned().unwrap_or_else(|| "now".into());
                        let mut status = 200;
                        loop {
                            if cancel.load(Ordering::Relaxed) {
                                let _ = tx.send((frame(op::END, s, &[]), false)).await;
                                break;
                            }
                            let (a, c2, p2, f2, tx2, ds) = (app.clone(), caller.clone(), paths.clone(), pos.clone(), tx.clone(), descs.clone());
                            let job = move || -> Result<(Vec<Vec<u8>>, String), Problem> {
                                let n = a.native.as_ref().filter(|n| !p2.is_empty() && p2.iter().all(|p| n.owns(p))).ok_or_else(|| {
                                    Problem::new(
                                        422,
                                        "invalid-request",
                                        "the native protocol streams the changes of native aggregates; read other changes over HTTP",
                                    )
                                })?;
                                // Descriptors go out at once, before the CHANGE frames that use them.
                                let mut emit = |f: Vec<u8>| tx2.blocking_send((f, false)).is_ok();
                                let mut out = crate::native::rows::RowsOut::new(s, &ds, max_frame, &mut emit);
                                let r = n.changes_rows(&a, &c2, &p2, &f2, limit, &mut out);
                                out.release();
                                r
                            };
                            match tokio::task::spawn_blocking(job).await {
                                Ok(Ok((recs, next))) => {
                                    pos = next;
                                    for r in &recs {
                                        if tx.send((frame(op::CHANGE, s, r), false)).await.is_err() {
                                            break;
                                        }
                                    }
                                    if recs.is_empty() {
                                        tokio::time::sleep(app.watch_interval).await;
                                    }
                                }
                                Ok(Err(p)) => {
                                    status = p.status;
                                    let _ = tx.send((frame(op::ERROR, s, &error_body(p.status, &p.json())), false)).await;
                                    break;
                                }
                                Err(e) => {
                                    status = 500;
                                    let _ = tx.send((frame(op::ERROR, s, &error_body(500, &crate::join_failed(e).json())), false)).await;
                                    break;
                                }
                            }
                            if tx.is_closed() {
                                break;
                            }
                        }
                        crate::audit(&app, Some(&caller), &req.method, &req.path, status, None);
                        done.lock().unwrap().push(s);
                    });
                }
                Act::Run(s, req)
                    if (req.method == "GET"
                        && (req.path.starts_with("/v1/aggregates/") || req.path.starts_with("/v1/lookup/") || req.path.starts_with("/v1/dli/")))
                        || (req.method == "POST" && req.path.starts_with("/v1/search/")) =>
                {
                    // Reads of the native data plane: answered in row form (spec section 6).
                    let (app, caller, tx, done, descs) = (app.clone(), c.caller.clone().expect("a caller once ready"), tx.clone(), done.clone(), descs.clone());
                    let cancel = c.streams[&s].clone();
                    let max_frame = limits.max_frame;
                    tokio::spawn(async move {
                        let path = req.path.clone();
                        let small = crate::native::small_read(&app, &req.method, &req.path, &req.query);
                        let job = {
                            let (app, caller, tx, cancel) = (app.clone(), caller.clone(), tx.clone(), cancel.clone());
                            move |blocking: bool| -> (Vec<Vec<u8>>, u16) {
                                // Frames as they fill: sent at once from the blocking pool,
                                // gathered when run on the connection's task.
                                let queue_full = std::cell::Cell::new(false);
                                let mut kept: Vec<Vec<u8>> = vec![];
                                let mut emit = |f: Vec<u8>| -> bool {
                                    if cancel.load(Ordering::Relaxed) {
                                        return false;
                                    }
                                    // A descriptor frame goes to the connection at once, even from
                                    // a read run on the receiving task: the descriptor is on record
                                    // as held (spec section 5) from the moment it is registered, and
                                    // another stream may send rows that use it right after, so its
                                    // frame must already be queued ahead of them. A full queue ends
                                    // the attempt: the read runs again on the pool, which waits.
                                    if !blocking && matches!(f.get(4), Some(&op::DESCRIBE) | Some(&op::UNDESCRIBE)) {
                                        let sent = tx.try_send((f, false)).is_ok();
                                        queue_full.set(queue_full.get() || !sent);
                                        return sent;
                                    }
                                    // The result's last frame waits until the stream is no longer in
                                    // flight: a client may use the stream id again once it has it.
                                    let last = f.get(4) == Some(&op::ROWS) && f.get(5).is_some_and(|x| x & F_MORE == 0);
                                    if blocking && !last {
                                        tx.blocking_send((f, false)).is_ok()
                                    } else {
                                        kept.push(f);
                                        true
                                    }
                                };
                                let mut out = crate::native::rows::RowsOut::new(s, &descs, max_frame, &mut emit);
                                let r = if let Some(p) = path.strip_prefix("/v1/aggregates/") {
                                    crate::native::get_rows(&app, &caller, p, &req.query, &mut out)
                                } else if let Some(p) = path.strip_prefix("/v1/lookup/") {
                                    crate::native::lookup_rows(&app, &caller, p, &req.query, &mut out)
                                } else if let Some(p) = path.strip_prefix("/v1/dli/") {
                                    crate::dli::rows(&app, &caller, p, &req.query, &mut out)
                                } else {
                                    crate::native::search_rows(&app, &caller, &path["/v1/search/".len()..], &req.body, &mut out)
                                };
                                let cancelled = out.cancelled;
                                out.release();
                                drop(out);
                                if queue_full.get() {
                                    // Status 0: not an answer; the caller runs the read again on the pool.
                                    return (vec![], 0);
                                }
                                match r {
                                    _ if cancelled => {
                                        kept.push(frame(op::END, s, &[]));
                                        (kept, 499)
                                    }
                                    Ok(()) => (kept, 200),
                                    Err(p) => {
                                        kept.push(frame(op::ERROR, s, &error_body(p.status, &p.json())));
                                        (kept, p.status)
                                    }
                                }
                            }
                        };
                        let first = if small {
                            match crate::native::inline(|| job(false)) {
                                Ok(r) if r.1 != 0 => Some(r),
                                // Over its budget, or a descriptor frame found the queue full: the
                                // descriptors it issued are already on their way (or unregistered),
                                // its rows are not sent, and the read runs again on the pool.
                                _ => None,
                            }
                        } else {
                            None
                        };
                        let (frames, status) = match first {
                            Some(r) => r,
                            None => tokio::task::spawn_blocking(move || job(true))
                                .await
                                .unwrap_or_else(|e| (vec![frame(op::ERROR, s, &error_body(500, &crate::join_failed(e).json()))], 500)),
                        };
                        crate::audit(&app, Some(&caller), &req.method, &req.path, status, None);
                        // Test hook: a late release, so that a test sees a last frame sent
                        // before its stream left the in-flight set (P06 for a client that
                        // reuses the stream at once).
                        let late = RELEASE_DELAY_MS.load(Ordering::Relaxed);
                        if late > 0 {
                            tokio::time::sleep(Duration::from_millis(late)).await;
                        }
                        let hold = HOLD_FIRST_MS.swap(0, Ordering::Relaxed);
                        if hold > 0 {
                            tokio::time::sleep(Duration::from_millis(hold)).await;
                        }
                        done.lock().unwrap().push(s);
                        for f in frames {
                            let _ = tx.send((f, false)).await;
                        }
                    });
                }
                Act::Run(s, req) => {
                    let (app, caller, tx, done) = (app.clone(), c.caller.clone().expect("a caller once ready"), tx.clone(), done.clone());
                    let cancel = c.streams[&s].clone();
                    let max_frame = limits.max_frame as usize;
                    tokio::spawn(async move {
                        let small = crate::native::small_read(&app, &req.method, &req.path, &req.query);
                        let first = if small { crate::native::inline(|| run(&app, &caller, &req)).ok() } else { None };
                        let out = match first {
                            Some(r) => r,
                            None => {
                                let (a, c2, r2) = (app.clone(), caller.clone(), req.clone());
                                tokio::task::spawn_blocking(move || run(&a, &c2, &r2)).await.unwrap_or_else(|e| Err(crate::join_failed(e)))
                            }
                        };
                        let (bytes, status) = if cancel.load(Ordering::Relaxed) { (frame(op::END, s, &[]), 499) } else { answer(s, out) };
                        let (bytes, status) = if bytes.len() > max_frame {
                            answer(s, Err(Problem::new(413, "frame-too-large", format!("the JSON response exceeds native max_frame ({max_frame} bytes)"))))
                        } else {
                            (bytes, status)
                        };
                        crate::audit(&app, Some(&caller), &req.method, &req.path, status, None);
                        done.lock().unwrap().push(s);
                        let _ = tx.send((bytes, false)).await;
                    });
                }
            }
        }
        // More bytes, within the handshake timeout while not ready and the idle timeout
        // while nothing is in flight.
        let wait = match c.phase {
            // A connection with DL/I programs scheduled is not idle: the programs may compute
            // between their calls for as long as they need (spec/dli-programs.md, 3.3).
            Phase::Ready if !c.streams.is_empty() || !progs.lock().unwrap().is_empty() => None,
            Phase::Ready => Some(limits.idle_timeout),
            _ => Some(limits.handshake_timeout.saturating_sub(started.elapsed())),
        };
        // Read into the frame buffer's spare capacity, not a zeroed staging buffer.
        // Keep the per-read cap even if a large frame has grown the receive buffer.
        let mut chunk = (&mut buf).limit(16 << 10);
        let n = match wait {
            None => rd.read_buf(&mut chunk).await,
            Some(w) => match tokio::time::timeout(w, rd.read_buf(&mut chunk)).await {
                Ok(r) => r,
                Err(_) => {
                    if c.phase != Phase::Ready {
                        let e = ProtoErr::new("P11", format!("the handshake did not finish within {} s", limits.handshake_timeout.as_secs()));
                        let _ = tx.send((Conn::err(0, &e), true)).await;
                    }
                    break 'conn;
                }
            },
        };
        if matches!(n, Ok(0) | Err(_)) {
            break;
        }
    }
    // The connection ended: its DL/I programs end abnormally (backed out, locks released).
    crate::dli_programs::end_connection(app.dli.as_ref().map(|d| d.engine()), &progs);
    crate::dli_programs::unwatch(&c.dli_session, conn_id);
    drop(tx);
    let _ = writer.await;
}

/// Serves the native protocol on `listener` (TLS from the first byte when given; plain
/// only on a loopback address unless `plaintext_remote`). A TLS connection refused
/// for capacity is closed before the handshake, so it cannot receive a protocol 503.
pub async fn serve(
    app: Arc<App>,
    listener: tokio::net::TcpListener,
    tls: Option<Arc<rustls::ServerConfig>>,
    limits: Limits,
    plaintext_remote: bool,
) -> std::io::Result<()> {
    let local = listener.local_addr()?;
    if tls.is_none() && !local.ip().is_loopback() && !plaintext_remote {
        return Err(std::io::Error::other("the native protocol is served in plain text only on a loopback address; configure TLS or native_plaintext_remote"));
    }
    let acceptor = tls.map(|t| {
        let mut c = (*t).clone();
        c.alpn_protocols = vec![b"oliviadb/1".to_vec()];
        tokio_rustls::TlsAcceptor::from(Arc::new(c))
    });
    let open = crate::limits::Connections::new();
    let refusal = Arc::new(tokio::sync::Semaphore::new(1));
    loop {
        let (sock, peer) = listener.accept().await?;
        // The peer address is known after accept. Admit before spawning a session or
        // starting TLS, and hold the slot from then until the socket is closed.
        let slot = open.admit(Some(peer.ip()), limits.max_connections, limits.max_connections_per_address);
        let refused = if slot.is_err() {
            if acceptor.is_some() {
                continue;
            }
            // Preserve READY/503 on plaintext when the single refusal slot is free.
            let Ok(permit) = refusal.clone().try_acquire_owned() else { continue };
            Some(permit)
        } else {
            None
        };
        let _ = sock.set_nodelay(true);
        let (app, acceptor, limits) = (app.clone(), acceptor.clone(), limits.clone());
        tokio::spawn(async move {
            match acceptor {
                Some(a) => {
                    if let Ok(Ok(s)) = tokio::time::timeout(limits.handshake_timeout, a.accept(sock)).await {
                        session(app, s, Some(peer.ip()), limits, false).await;
                    }
                }
                None => session(app, sock, Some(peer.ip()), limits, refused.is_some()).await,
            }
            drop((slot, refused));
        });
    }
}

/// Serves the native protocol on a Unix socket.
#[cfg(unix)]
pub async fn serve_unix(app: Arc<App>, listener: tokio::net::UnixListener, limits: Limits) -> std::io::Result<()> {
    let open = crate::limits::Connections::new();
    let refusal = Arc::new(tokio::sync::Semaphore::new(1));
    loop {
        let (sock, _) = listener.accept().await?;
        let slot = open.admit(None, limits.max_connections, 0);
        let refused = if slot.is_err() {
            let Ok(permit) = refusal.clone().try_acquire_owned() else { continue };
            Some(permit)
        } else {
            None
        };
        let (app, limits) = (app.clone(), limits.clone());
        tokio::spawn(async move {
            session(app, sock, None, limits, refused.is_some()).await;
            drop((slot, refused));
        });
    }
}

/// One fuzz input (the test corpus and the cargo-fuzz target `native_frames` in `open/fuzz` drive it): bytes split
/// into frames, each driven through one connection's state machine (the credential `token
/// good` authenticates). Returns how many frames were accepted; panics only on a broken
/// rule: a request run before authentication, stream 0 run, more streams than allowed.
#[doc(hidden)]
pub fn fuzz_one(data: &[u8]) -> usize {
    let auth = |h: &str| -> Result<Caller, String> {
        if h != "token good" {
            return Err("unknown API key".into());
        }
        Ok(Caller {
            key_id: None,
            identity: oliviadb_mcp::Identity { tenant: "t1".into(), principal: "p1".into(), teams: vec![], profiles: vec![] },
            user: None,
            attrs: HashMap::new(),
            method: "api-key",
        })
    };
    let mut c = Conn::new(Limits { max_frame: 4096, max_streams: 8, ..Limits::default() });
    let mut buf = data;
    let mut n = 0;
    while let Ok(Some((f, used))) = parse(buf, 4096) {
        assert!(f.body.len() + HEADER <= 4096);
        buf = &buf[used..];
        n += 1;
        let before = c.phase;
        match c.on_frame(f, &auth, &|| Duration::from_millis(100)) {
            Act::Run(s, _) => {
                assert_eq!(before, Phase::Ready, "a request runs only once authenticated");
                assert!(s != 0 && c.streams.contains_key(&s));
            }
            Act::Close(_) => break,
            _ => {}
        }
        assert!(c.streams.len() <= 8);
        if c.phase == Phase::Ready {
            assert!(c.caller.is_some());
        }
    }
    n
}

#[cfg(test)]
mod route_table {
    /// No two routes of a REQUEST share a byte, and each byte is in the spec's route table.
    #[test]
    fn route_bytes_are_unique_and_in_the_spec() {
        let src = include_str!("wire.rs");
        let block = &src[src.find("pub mod route {").unwrap()..];
        let block = &block[..block.find("\n}\n").unwrap()];
        let mut seen = std::collections::BTreeMap::new();
        for line in block.lines().filter_map(|l| l.trim().strip_prefix("pub const ")) {
            let (name, rest) = line.split_once(": u8 = 0x").unwrap();
            let byte = u8::from_str_radix(rest.trim_end_matches(';'), 16).unwrap();
            if let Some(other) = seen.insert(byte, name.to_string()) {
                panic!("routes {other} and {name} share byte {byte:#04x}");
            }
        }
        assert!(seen.len() >= 8);
        let spec = include_str!("../../../../spec/native-protocol.md");
        for (byte, name) in &seen {
            assert!(spec.contains(&format!("`{byte:#04X} {name}`").replace("0X", "0x")), "{name} {byte:#04x} is not in spec/native-protocol.md");
        }
    }
}

#[cfg(test)]
mod tests {

    //! Frames and the connection's state machine against the spec (spec/native-protocol.md
    //! sections 2, 3 and 8): each rule by a directed case, then a corpus of valid and broken
    //! frames mutated at random (truncation, bit flips, splices, oversized lengths), which must
    //! never panic and never yield a frame the state does not allow. The short run is part of
    //! the test suite; OLIVIADB_WIRE_FUZZ=N runs N mutations (the cargo-fuzz target
    //! `native_frames` in `open/fuzz` runs the same entry point, `fuzz_one`, for longer runs).

    use super::*;
    use oliviadb_mcp::{Identity, Profile};

    fn caller() -> Caller {
        Caller {
            key_id: None,
            identity: Identity { tenant: "t1".into(), principal: "p1".into(), teams: vec![], profiles: vec![Profile::Read] },
            user: None,
            attrs: HashMap::new(),
            method: "api-key",
        }
    }

    fn auth(h: &str) -> Result<Caller, String> {
        if h == "token good" { Ok(caller()) } else { Err("unknown API key".into()) }
    }

    fn hello(versions: &[u16]) -> Frame {
        let mut b = (versions.len() as u16).to_be_bytes().to_vec();
        for v in versions {
            b.extend_from_slice(&v.to_be_bytes());
        }
        let mut o = BTreeMap::new();
        o.insert("compression".to_string(), "lz4".to_string());
        put_map(&mut b, &o);
        Frame { op: op::HELLO, flags: 0, stream: 1, body: b }
    }

    fn auth_frame(cred: &str) -> Frame {
        let mut b = vec![];
        put_lp(&mut b, b"token");
        put_lp(&mut b, cred.as_bytes());
        Frame { op: op::AUTH, flags: 0, stream: 1, body: b }
    }

    fn get(stream: u32, path: &str) -> Frame {
        let mut b = vec![route::GET];
        put_lp(&mut b, path.as_bytes());
        put_map(&mut b, &BTreeMap::new());
        put_lp(&mut b, b"");
        Frame { op: op::REQUEST, flags: 0, stream, body: b }
    }

    fn step(c: &mut Conn, f: Frame) -> Act {
        c.on_frame(f, &auth, &|| Duration::from_millis(100))
    }

    /// The first frame of `bytes`, parsed.
    fn first(bytes: &[u8]) -> Frame {
        parse(bytes, 1 << 20).unwrap().unwrap().0
    }

    fn code_of(f: &Frame) -> (u16, String) {
        assert_eq!(f.op, op::ERROR, "{f:?}");
        let mut r = Rd::new(&f.body);
        let st = r.u16().unwrap();
        let v: Value = serde_json::from_slice(r.lp().unwrap()).unwrap();
        (st, v["code"].as_str().unwrap_or("").to_string())
    }

    fn ready(c: &mut Conn) {
        assert!(matches!(step(c, hello(&[1])), Act::Send(_)));
        assert!(matches!(step(c, auth_frame("good")), Act::Send(_)));
        assert_eq!(c.phase, Phase::Ready);
    }

    #[test]
    fn frames_round_trip_and_are_refused_by_their_header() {
        let mut b = vec![];
        encode(&mut b, op::PING, 0, 7, b"abc");
        // length = 6 + 3, big-endian; opcode, flags, stream big-endian (spec section 2).
        assert_eq!(&b[..10], &[0, 0, 0, 9, 0x21, 0, 0, 0, 0, 7]);
        assert_eq!(parse(&b, 1 << 20).unwrap(), Some((Frame { op: op::PING, flags: 0, stream: 7, body: b"abc".to_vec() }, 13)));
        for n in 0..b.len() {
            assert_eq!(parse(&b[..n], 1 << 20).unwrap(), None, "{n} bytes: more needed");
        }
        assert_eq!(parse(&[0, 0, 0, 5, 0, 0, 0, 0, 0], 1 << 20).unwrap_err().code, "P01");
        // Refused from the header alone, the body never read.
        let e = parse(&[0, 0x10, 0, 0], 1 << 20).unwrap_err();
        assert_eq!((e.code, e.status, e.close), ("P08", 413, true));
        assert_eq!(parse(&[0, 0, 0, 6, 0x21, 0x04, 0, 0, 0, 1], 1 << 20).unwrap_err().code, "P03");
        assert_eq!(parse(&[0, 0, 0, 6, 0x21, 0x01, 0, 0, 0, 1], 1 << 20).unwrap_err().code, "P03", "no compression agreed");
    }

    #[test]
    fn the_handshake_and_its_errors() {
        let mut c = Conn::new(Limits::default());
        match step(&mut c, auth_frame("good")) {
            Act::Close(b) => assert_eq!(code_of(&first(&b)), (400, "P07".into())),
            a => panic!("{a:?}"),
        }
        let mut c = Conn::new(Limits::default());
        match step(&mut c, hello(&[2, 3])) {
            Act::Close(b) => assert_eq!(code_of(&first(&b)), (400, "P05".into())),
            a => panic!("{a:?}"),
        }
        let mut c = Conn::new(Limits::default());
        match step(&mut c, hello(&[3, 1])) {
            Act::Send(b) => {
                let f = first(&b);
                assert_eq!(f.op, op::READY);
                let mut r = Rd::new(&f.body);
                assert_eq!(r.u16().unwrap(), 1);
                r.str().unwrap();
                assert_eq!(r.u32().unwrap(), 1 << 20);
                assert_eq!(r.map().unwrap()["compression"], "none", "lz4 asked, none chosen");
            }
            a => panic!("{a:?}"),
        }
        match step(&mut c, get(5, "Doc/D1")) {
            Act::Send(b) => assert_eq!(code_of(&first(&b)), (401, "P12".into())),
            a => panic!("{a:?}"),
        }
        for i in 1..=3 {
            match step(&mut c, auth_frame("bad")) {
                Act::SendLater(b, wait, close) => {
                    assert_eq!(code_of(&first(&b)), (401, "P12".into()));
                    assert_eq!((wait, close), (Duration::from_millis(100), i == 3), "closed at the third failure");
                }
                a => panic!("{a:?}"),
            }
        }
        let mut c = Conn::new(Limits::default());
        ready(&mut c);
        match step(&mut c, hello(&[1])) {
            Act::Close(b) => assert_eq!(code_of(&first(&b)), (400, "P07".into())),
            a => panic!("{a:?}"),
        }
    }

    #[test]
    fn streams_in_flight() {
        let mut c = Conn::new(Limits { max_streams: 2, ..Limits::default() });
        ready(&mut c);
        assert!(matches!(step(&mut c, get(0, "Doc/D1")), Act::Close(ref b) if code_of(&first(b)).1 == "P06"));
        let mut c = Conn::new(Limits { max_streams: 2, ..Limits::default() });
        ready(&mut c);
        match step(&mut c, get(3, "Doc/D1")) {
            Act::Run(3, r) => assert_eq!((r.method.as_str(), r.path.as_str()), ("GET", "/v1/aggregates/Doc/D1")),
            a => panic!("{a:?}"),
        }
        assert!(matches!(step(&mut c, get(4, "Doc/D2")), Act::Run(4, _)));
        match step(&mut c, get(5, "Doc/D3")) {
            Act::Send(b) => assert_eq!(code_of(&first(&b)), (429, "P09".into()), "the connection stays"),
            a => panic!("{a:?}"),
        }
        assert!(matches!(step(&mut c, get(3, "Doc/D1")), Act::Close(ref b) if code_of(&first(b)).1 == "P06"), "a stream reused while in flight");
        assert!(matches!(step(&mut c, Frame { op: 0x7F, flags: 0, stream: 9, body: vec![] }), Act::Close(ref b) if code_of(&first(b)).1 == "P02"));
    }

    #[test]
    fn requests_are_the_http_routes() {
        let mk = |route: u8, path: &str, q: &[(&str, &str)], body: &[u8]| {
            let mut b = vec![route];
            put_lp(&mut b, path.as_bytes());
            put_map(&mut b, &q.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect());
            put_lp(&mut b, body);
            request(&b)
        };
        let r = mk(route::GET, "Customer/C1", &[("tree", "true"), ("each", "100")], b"").unwrap();
        assert_eq!((r.method.as_str(), r.path.as_str(), r.query["each"].as_str()), ("GET", "/v1/aggregates/Customer/C1", "100"));
        assert_eq!(mk(route::LOOKUP, "card_by_pan", &[("key", "4")], b"").unwrap().path, "/v1/lookup/card_by_pan");
        assert_eq!(mk(route::TXN, "", &[], b"{}").unwrap().path, "/v1/txn");
        assert_eq!(mk(route::TXN, "x", &[], b"{}").unwrap_err().code, "P04");
        let w = mk(route::WRITE, "Doc/D1", &[("method", "PATCH")], b"{}").unwrap();
        assert_eq!((w.method.as_str(), w.query.len()), ("PATCH", 0));
        assert_eq!(mk(route::WRITE, "Doc/D1", &[("method", "GET")], b"").unwrap_err().code, "P04");
        // The proposals route: the path after /v1/proposals, `method` GET (default) or POST.
        let p = mk(route::PROPOSAL, "", &[("method", "POST")], b"{}").unwrap();
        assert_eq!((p.method.as_str(), p.path.as_str(), p.query.len()), ("POST", "/v1/proposals", 0));
        let p = mk(route::PROPOSAL, "pr_1/approve", &[("method", "POST")], b"{}").unwrap();
        assert_eq!(p.path, "/v1/proposals/pr_1/approve");
        let p = mk(route::PROPOSAL, "pr_1", &[], b"").unwrap();
        assert_eq!((p.method.as_str(), p.path.as_str()), ("GET", "/v1/proposals/pr_1"));
        assert_eq!(mk(route::PROPOSAL, "", &[("method", "DELETE")], b"").unwrap_err().code, "P04");
        assert_eq!(mk(0x42, "x", &[], b"").unwrap_err().code, "P04");
        let mut short = vec![route::GET];
        put_lp(&mut short, b"Doc");
        assert_eq!(request(&short).unwrap_err().code, "P01");
    }

    #[test]
    fn a_mutated_corpus_never_panics() {
        let mut seeds: Vec<Vec<u8>> = vec![];
        let mut ok = vec![];
        for f in [hello(&[1]), auth_frame("good"), get(1, "Doc/D1"), get(2, "Doc/D1/Acct"), Frame { op: op::PING, flags: 0, stream: 0, body: b"x".to_vec() }] {
            encode(&mut ok, f.op, f.flags, f.stream, &f.body);
        }
        seeds.push(ok.clone());
        seeds.push(ok[..ok.len() / 2].to_vec());
        seeds.push([&ok[..], &[0xFF, 0xFF, 0xFF, 0xFF][..]].concat());
        seeds.push(frame(op::CANCEL, 3, &[0, 0, 0, 1]));
        assert_eq!(fuzz_one(&ok), 5);
        let n: usize = std::env::var("OLIVIADB_WIRE_FUZZ").ok().and_then(|v| v.parse().ok()).unwrap_or(5000);
        let mut r = oliviadb_core::rng::Rng::new(0x5eed);
        for _ in 0..n {
            let mut d = seeds[r.below(seeds.len() as u64) as usize].clone();
            for _ in 0..1 + r.below(4) {
                match r.below(5) {
                    0 if !d.is_empty() => {
                        let i = r.below(d.len() as u64) as usize;
                        d[i] ^= 1 << r.below(8);
                    }
                    1 => d.truncate(r.below(d.len() as u64 + 1) as usize),
                    2 => {
                        let o = &seeds[r.below(seeds.len() as u64) as usize];
                        let at = r.below(o.len() as u64 + 1) as usize;
                        d.extend_from_slice(&o[at..]);
                    }
                    3 if d.len() >= 4 => {
                        let i = r.below(d.len() as u64 - 3) as usize;
                        d[i..i + 4].copy_from_slice(&(r.below(1 << 32) as u32).to_be_bytes());
                    }
                    _ => d.push(r.below(256) as u8),
                }
            }
            fuzz_one(&d);
        }
    }
}
