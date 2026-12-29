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

// rustls 0.23.48 deprecates the ring provider constructor (no post-quantum key exchange); the
// ring provider is chosen on purpose, so the warning is allowed in this file.
#![allow(deprecated)]

use crate::auth::Caller;
use crate::{App, Problem};
use bytes::BufMut;
use oliviadb_core::sync::MutexExt;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// A change poll's answer: the CHANGE records, the next position, the frames held back until STARTED.
type PollOut = (Vec<Vec<u8>>, String, Vec<Vec<u8>>);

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
    /// The first frame of a change stream: the position it starts after (spec section 4, CHANGES).
    pub const STARTED: u8 = 0x18;
    pub const CAUGHT_UP: u8 = 0x19;
    pub const CANCEL: u8 = 0x20;
    pub const PING: u8 = 0x21;
    pub const PONG: u8 = 0x22;
    /// Client to server: more credit for a change stream (spec section 3).
    pub const CREDIT: u8 = 0x23;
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
    /// Admin diagnostics extension; returns JSON rather than ROWS.
    pub const PROFILE_HOT: u8 = 0x10;
    /// Task claims of a swarm: `path` is `claim`, `heartbeat` or `release`.
    pub const SWARM: u8 = 0x11;
    /// `POST /v1/aggregates:batchGet`: several nodes in one snapshot (spec section 4.4).
    pub const BATCH_GET: u8 = 0x12;
    pub const ADMIN_REORG: u8 = 0x13;
    pub const ADMIN_BULK: u8 = 0x14;
    /// `GET /v1/find/{type}`: ask a node type by the value of its fields (spec section 4.4).
    pub const FIND: u8 = 0x15;
    /// `GET /v1/data/catalog` (spec section 5, "The data catalog"): capability `catalog.native`.
    pub const CATALOG: u8 = 0x16;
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
    /// Connections from one address that have not authenticated yet (0: no limit).
    pub max_unauthenticated_per_address: usize,
    /// Type descriptors a connection holds (spec section 5).
    pub max_descriptors: usize,
    /// How long a credit-controlled change stream may stay paused for want of credit before it
    /// ends with a resumable ERROR 503 (spec section 3, "Flow control of change streams").
    pub credit_timeout: Duration,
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
            max_unauthenticated_per_address: 0,
            max_descriptors: 4096,
            credit_timeout: Duration::from_secs(60),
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
        // A failed authentication has the type the HTTP listener gives it, so code that
        // branches on the type sees one answer for one cause (issue 660).
        let (kind, title) = if self.status == 401 { ("unauthorized", "unauthorized") } else { ("protocol-error", "protocol error") };
        json!({
            "type": format!("https://olivia-db.com/problems/{kind}"),
            "title": title,
            "status": self.status,
            "detail": self.detail,
            "retryable": self.status == 429,
            "code": self.code,
        })
    }
}

/// The largest frame of a connection that has not authenticated (spec/native-protocol.md 3).
const MAX_FRAME_BEFORE_AUTH: u32 = 16 << 10;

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

pub use oliviadb_core::waiting::{Backoff, PauseKey};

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
    /// Refuse a request beyond the connection's stream limit (P09).
    StreamLimit(Vec<u8>),
    /// Send these bytes after waiting (a failed AUTH), then close when `close`.
    SendLater(Vec<u8>, Duration, bool),
    /// Send, then close the connection.
    Close(Vec<u8>),
    /// Run a request on `stream`.
    Run(u32, Req),
    /// Cancel `stream`.
    Cancel(u32),
    /// Grant `n` more CHANGE frames on `stream` (CREDIT).
    Credit(u32, u64),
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
    /// The end user's token (parameter `on-behalf-of`): the request is made for that user by
    /// the service the connection authenticated as (spec/native-protocol.md, section 4).
    pub on_behalf: Option<String>,
}

/// The credit of one change stream: how many more CHANGE frames the server may send.
pub struct Credit {
    left: std::sync::atomic::AtomicU64,
    more: tokio::sync::Notify,
}

/// Credit never goes past this (spec section 3).
pub const MAX_CREDIT: u64 = u32::MAX as u64;

impl Credit {
    pub fn new(n: u64) -> Credit {
        Credit { left: std::sync::atomic::AtomicU64::new(n.min(MAX_CREDIT)), more: tokio::sync::Notify::new() }
    }

    /// The client granted `n` more frames.
    pub fn add(&self, n: u64) {
        let _ = self.left.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |l| Some(l.saturating_add(n).min(MAX_CREDIT)));
        self.more.notify_one();
    }

    /// Frames the server may still send.
    pub fn available(&self) -> u64 {
        self.left.load(Ordering::SeqCst)
    }

    /// `n` frames were sent.
    pub fn spend(&self, n: u64) {
        let _ = self.left.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |l| Some(l.saturating_sub(n)));
    }

    /// Waits for more credit, at most `d`; whether any came.
    pub async fn more_within(&self, d: Duration) -> bool {
        if self.available() > 0 {
            return true;
        }
        let _ = tokio::time::timeout(d, self.more.notified()).await;
        self.available() > 0
    }
}

/// The state of one connection, apart from its IO: the handshake, the caller, the streams
/// in flight. Pure, so that the fuzz corpus drives it directly.
pub struct Conn {
    pub phase: Phase,
    pub caller: Option<Caller>,
    /// What the connection authenticated with, checked again before each request.
    pub credential: Option<crate::Credential>,
    pub limits: Limits,
    /// Streams in flight, each with its cancel flag.
    pub streams: HashMap<u32, Arc<AtomicBool>>,
    /// The change streams opened with `credit`, by stream.
    pub credits: HashMap<u32, Arc<Credit>>,
    /// The event-stream slot of each change stream in flight, given back at its CANCEL, before the
    /// next frame is handled (spec native-protocol.md 3, "CANCEL frees the event-stream slot").
    slots: HashMap<u32, crate::SharedSlot>,
    pub auth_failures: u32,
    pub over_capacity: bool,
    /// HELLO's `dli_session` option: the name of the client's DL/I programs across
    /// reconnections (spec/dli-programs.md, section 3.4).
    pub dli_session: String,
    /// The server runs call patterns (`dli.programs.pattern_bytes` is not 0): HELLO's
    /// `dli_pattern` is then offered.
    pub dli_pattern: bool,
    /// HELLO's `dli_compact=1` was answered: the compact call frames are allowed (spec/dli-programs.md 3.9).
    pub dli_compact: bool,
    /// HELLO's `change_started=1`: a CHANGES stream begins with STARTED (spec section 4).
    pub change_started: bool,
    /// HELLO's `change_caught_up=1`: a CHANGES stream sends CAUGHT_UP once (spec section 4).
    pub change_caught_up: bool,
    /// The server's transaction limits (records, bytes), told in READY.
    pub txn_limits: Option<(u32, usize)>,
    /// What READY's `features` lists, when the server adds to [`crate::FEATURES`].
    pub features: Option<Vec<&'static str>>,
}

impl Conn {
    pub fn new(limits: Limits) -> Conn {
        Conn {
            phase: Phase::Hello,
            caller: None,
            credential: None,
            limits,
            streams: HashMap::new(),
            credits: HashMap::new(),
            slots: HashMap::new(),
            auth_failures: 0,
            over_capacity: false,
            dli_session: String::new(),
            dli_pattern: false,
            dli_compact: false,
            change_started: false,
            change_caught_up: false,
            txn_limits: None,
            features: None,
        }
    }

    fn err(stream: u32, e: &ProtoErr) -> Vec<u8> {
        frame(op::ERROR, stream, &error_body(e.status, &e.json()))
    }

    fn fail(stream: u32, e: ProtoErr) -> Act {
        let bytes = Self::err(stream, &e);
        if e.close {
            Act::Close(bytes)
        } else if e.code == "P09" {
            Act::StreamLimit(bytes)
        } else {
            Act::Send(bytes)
        }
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
                self.change_started = options.get("change_started").is_some_and(|v| v == "1");
                self.change_caught_up = options.get("change_caught_up").is_some_and(|v| v == "1");
                if !versions.contains(&VERSION) {
                    return Err(bad(ProtoErr::new("P05", format!("versions {versions:?}; this server speaks {VERSION}"))));
                }
                self.phase = Phase::Auth;
                let mut b = VERSION.to_be_bytes().to_vec();
                put_lp(&mut b, b"oliviadb-server");
                b.extend_from_slice(&self.limits.max_frame.to_be_bytes());
                let mut o = BTreeMap::new();
                o.insert("compression".to_string(), "none".to_string());
                o.insert("max_streams".to_string(), self.limits.max_streams.to_string());
                // What this server does (W0): the names of crate::FEATURES, and the transaction limits.
                o.insert("features".to_string(), self.features.as_deref().unwrap_or(crate::FEATURES).join(","));
                if let Some((records, bytes)) = self.txn_limits {
                    o.insert("txn_max_records".to_string(), records.to_string());
                    o.insert("txn_max_bytes".to_string(), bytes.to_string());
                }
                // DL/I read-ahead (spec/dli-programs.md 3.6): offered when the client asks.
                if options.get("dli_read_ahead").is_some_and(|v| v != "0") {
                    o.insert("dli_read_ahead".to_string(), oliviadb_dli_serve::MAX_READ_AHEAD.to_string());
                }
                // Call patterns (spec/dli-programs.md 3.6, "Patterns"): offered when the client asks
                // and the server runs them.
                if self.dli_pattern && options.get("dli_pattern").is_some_and(|v| v == "1") {
                    o.insert("dli_pattern".to_string(), "1".to_string());
                }
                // 1: DLI_CALL_GROUP; 2: also DLI_CALL_GROUP_SYNC (spec/dli-programs.md 3.7).
                if let Some(v) = options.get("dli_call_group").filter(|v| matches!(v.as_str(), "1" | "2")) {
                    o.insert("dli_call_group".into(), v.clone());
                }
                // Compact call frames (spec/dli-programs.md 3.9): offered when the client asks.
                self.dli_compact = options.get("dli_compact").is_some_and(|v| v == "1");
                if self.dli_compact {
                    o.insert("dli_compact".into(), "1".into());
                }
                if self.change_started {
                    o.insert("change_started".into(), "1".into());
                }
                if self.change_caught_up {
                    o.insert("change_caught_up".into(), "1".into());
                }
                // The DL/I schedule option `online` (spec/dli-programs.md 3.1): a client says
                // its program is an online one, so that its Q command codes reserve.
                if options.get("dli_online").is_some_and(|v| v == "1") {
                    o.insert("dli_online".into(), "1".into());
                }
                // Independent reads over distinct PCBs (spec/dli-programs.md 3.8).
                if options.get("dli_call_reads").is_some_and(|v| v == "1") {
                    o.insert("dli_call_reads".into(), "1".into());
                }
                put_map(&mut b, &o);
                let mut out = frame(op::READY, s, &b);
                if self.over_capacity {
                    let mut p = Problem::new(503, "unavailable", "the server has its maximum of connections, in all or from this address");
                    p.retryable = true;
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
                        self.credential = Some(crate::Credential::new(format!("{scheme} {cred}")));
                        self.phase = Phase::Ready;
                        Ok(Act::Send(frame(op::AUTH_OK, s, &b)))
                    }
                    // No key set to judge the token with: not a failed attempt.
                    Err(why) if crate::auth::refusal_status(&why) == 503 => {
                        let p = crate::unjudged(why);
                        Ok(Act::Send(frame(op::ERROR, s, &error_body(503, &p.json()))))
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
                if crate::dli_programs::op::is_compact(o) && !self.dli_compact {
                    return Err(bad(ProtoErr::new("P02", format!("opcode {o:#04x}: HELLO did not offer dli_compact=1"))));
                }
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
            (Phase::Ready, op::CREDIT) => {
                if s == 0 {
                    return Err(bad(ProtoErr::new("P06", "stream 0")));
                }
                let mut r = Rd::new(&f.body);
                let n = r.varint().map_err(bad)?;
                r.end().map_err(bad)?;
                Ok(Act::Credit(s, n))
            }
            (_, op::HELLO | op::AUTH | op::REQUEST | op::CANCEL | op::CREDIT) => {
                Err(bad(ProtoErr::new("P07", format!("opcode {:#04x} in the {:?} phase", f.op, self.phase))))
            }
            (_, o) => Err(bad(ProtoErr::new("P02", format!("opcode {o:#04x}")))),
        }
    }
}

fn dli_operation(opcode: u8, body: &[u8]) -> &'static str {
    use crate::dli_programs::op::*;
    use oliviadb_dli::Func;
    match opcode {
        DLI_SCHEDULE => "dli.schedule",
        DLI_CALL_C => "dli.call",
        DLI_CALL_AHEAD_C => "dli.call_ahead",
        DLI_CALL => match body.get(6..10).and_then(|b| Func::parse(b).or_else(|| Func::parse(&oliviadb_dli::Runtime::EBCDIC.charset.decode(b)))) {
            Some(Func::Gu) => "dli.gu",
            Some(Func::Ghu) => "dli.ghu",
            Some(Func::Gn) => "dli.gn",
            Some(Func::Ghn) => "dli.ghn",
            Some(Func::Gnp) => "dli.gnp",
            Some(Func::Ghnp) => "dli.ghnp",
            Some(Func::Isrt) => "dli.isrt",
            Some(Func::Repl) => "dli.repl",
            Some(Func::Dlet) => "dli.dlet",
            Some(Func::Fld) => "dli.fld",
            None => "dli.call",
        },
        DLI_EXPLAIN => "dli.explain",
        DLI_CALL_AHEAD => "dli.call_ahead",
        DLI_END => "dli.end",
        DLI_OUTCOME => "dli.outcome",
        DLI_LIBRARY => "dli.library",
        DLI_LAYOUT => "dli.layout",
        DLI_SETTLE => "dli.settle",
        DLI_TAKE_BACK => "dli.take_back",
        DLI_CALL_GROUP => "dli.call_group",
        DLI_CALL_GROUP_SYNC => "dli.call_group_sync",
        DLI_CALL_READS => "dli.call_reads",
        _ => "dli.request",
    }
}

/// A REQUEST body to the HTTP route it stands for (spec section 4).
pub fn request(body: &[u8]) -> Result<Req, ProtoErr> {
    let mut r = Rd::new(body);
    let route = r.u8()?;
    let path = r.str()?.to_string();
    let mut query = r.map()?;
    let body = r.lp()?.to_vec();
    let on_behalf = query.remove("on-behalf-of");
    r.end()?;
    let (method, prefix) = match route {
        route::GET => ("GET".to_string(), "/v1/aggregates/"),
        route::LOOKUP => ("GET".to_string(), "/v1/lookup/"),
        route::FIND => ("GET".to_string(), "/v1/find/"),
        route::SEARCH => ("POST".to_string(), "/v1/search/"),
        route::VECTOR_SEARCH => ("POST".to_string(), "/v1/vector-search/"),
        route::TXN => ("POST".to_string(), "/v1/txn"),
        route::WRITE => {
            let m = query.remove("method").unwrap_or_default();
            if !matches!(m.as_str(), "POST" | "PUT" | "PATCH" | "DELETE") {
                return Err(ProtoErr::new("P04", format!("a write with method {m:?} (POST, PUT, PATCH or DELETE)")));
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
            return Ok(Req { method: m, path: if p.is_empty() { "/v1/proposals".into() } else { format!("/v1/proposals/{p}") }, query, body, on_behalf });
        }
        route::PROFILE_HOT => {
            if !path.is_empty() || !body.is_empty() {
                return Err(ProtoErr::new("P04", "a PROFILE_HOT request has no path or body"));
            }
            ("GET".to_string(), "/v1/admin/hot")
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
        route::BATCH_GET => ("POST".to_string(), "/v1/aggregates:batchGet"),
        route::ADMIN_STATS if path == "types" => return Ok(Req { method: "GET".into(), path: crate::typestats::PATH.into(), query, body, on_behalf }),
        route::ADMIN_STATS if path == "index-advice" => return Ok(Req { method: "GET".into(), path: crate::indexadvice::PATH.into(), query, body, on_behalf }),
        route::ADMIN_STATS => ("GET".to_string(), "/v1/admin/stats"),
        route::ADMIN_CHECK => ("GET".to_string(), "/v1/admin/check"),
        route::ADMIN_REORG => {
            let method = query.remove("method").unwrap_or_else(|| "GET".into());
            if !path.is_empty() || !matches!(method.as_str(), "GET" | "POST") {
                return Err(ProtoErr::new("P04", "ADMIN_REORG: empty path and GET or POST method required"));
            }
            (method, crate::reorg::PATH)
        }
        route::ADMIN_BULK => {
            let method = query.remove("method").unwrap_or_else(|| "GET".into());
            let target = match (path.as_str(), method.as_str()) {
                ("export", "GET") => crate::bulk::EXPORT,
                ("load", "GET" | "POST") => crate::bulk::LOAD,
                _ => return Err(ProtoErr::new("P04", "ADMIN_BULK: GET export, or GET or POST load")),
            };
            if method == "GET" && !body.is_empty() {
                return Err(ProtoErr::new("P04", "ADMIN_BULK: GET has no body"));
            }
            return Ok(Req { method, path: target.into(), query, body, on_behalf });
        }
        route::MEMORY_INDEX_PURGE => ("POST".to_string(), "/v1/admin/memory/index/purge"),
        route::CATALOG => {
            if !path.is_empty() || !body.is_empty() {
                return Err(ProtoErr::new("P04", "a CATALOG request has no path or body"));
            }
            ("GET".to_string(), "/v1/data/catalog")
        }
        route::SWARM if matches!(path.as_str(), "claim" | "heartbeat" | "release") => ("POST".to_string(), "/v1/swarm/"),
        route::SWARM => return Err(ProtoErr::new("P04", "a SWARM request has the path claim, heartbeat or release")),
        x => return Err(ProtoErr::new("P04", format!("route {x:#04x}"))),
    };
    match route {
        route::TXN | route::BATCH_GET | route::AGG_ERASE_SUBJECT | route::ADMIN_STATS | route::ADMIN_CHECK | route::MEMORY_INDEX_PURGE if !path.is_empty() => {
            return Err(ProtoErr::new("P04", format!("route {route:#04x} has no path")));
        }
        route::LAYOUT_GET if path.is_empty() => return Err(ProtoErr::new("P04", "LAYOUT_GET needs a layout id")),
        route::LAYOUT_GET | route::ADMIN_LAYOUTS if path.contains('/') => {
            return Err(ProtoErr::new("P04", "expected a single layout id"));
        }
        _ => {}
    }
    Ok(Req { method, path: format!("{prefix}{path}"), query, body, on_behalf })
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

/// A request that commits a write whose success must not become an error because of its
/// answer's size: TXN and WRITE (spec native-protocol.md, 4). A search, a vector search or an
/// admin call answers 413 as a read does: its answer is not "the write happened".
fn commits(r: &Req) -> bool {
    r.method != "GET" && (r.path == "/v1/txn" || r.path.starts_with("/v1/aggregates/"))
}

/// A successful answer to a write that is larger than a frame: the per-operation `results`
/// are dropped and `results_omitted: true` says so; if the rest is still too large only the
/// commit's `version` is kept (spec native-protocol.md, 4).
fn shrink_committed(out: Result<(u16, crate::native::Reply), Problem>, max_frame: usize) -> Result<(u16, crate::native::Reply), Problem> {
    let fits = |v: &Value| v.to_string().len() + HEADER + 2 + 4 <= max_frame;
    match out {
        Ok((st, crate::native::Reply::Json(mut v))) if st < 300 && !fits(&v) => {
            if let Some(o) = v.as_object_mut()
                && o.contains_key("results")
            {
                o.insert("results".into(), Value::Array(vec![]));
                o.insert("results_omitted".into(), Value::Bool(true));
            }
            if !fits(&v) {
                let version = v.get("version").cloned().unwrap_or(Value::Null);
                v = serde_json::json!({"version": version, "results_omitted": true});
            }
            Ok((st, crate::native::Reply::Json(v)))
        }
        other => other,
    }
}

/// Runs one JSON request through the same authenticated dispatcher as HTTP.
/// The `shape` parameter of a collection answer is taken here as the HTTP layer takes it (issue 586,
/// docs/network-api.md: `?shape=v2` answers the same data under one member, `items`).
fn run(app: &App, caller: &Caller, r: &Req) -> Result<(u16, crate::native::Reply), Problem> {
    let kind = crate::shape::kind(&r.method, &r.path);
    if let (Some(k), true) = (kind, r.query.contains_key("shape")) {
        let mut q = r.query.clone();
        let v2 = crate::shape::wanted(q.remove("shape").as_deref(), None)?;
        let out = crate::handle_sync(app, caller, &r.method, &r.path, &q, &hyper::HeaderMap::new(), &r.body)?;
        return Ok(if v2 && out.0 == 200 { (out.0, crate::shape::to_v2(k, out.1)) } else { out });
    }
    crate::handle_sync(app, caller, &r.method, &r.path, &r.query, &hyper::HeaderMap::new(), &r.body)
}

/// Run a native REQUEST on the same bounded blocking pool as HTTP. A worker owns the
/// permit for the full lifetime of the job, even if its caller disconnects.
/// The version a change position (`agg_V` or `agg_V_i`) is in.
fn position_version(p: &str) -> Option<u64> {
    let r = p.strip_prefix("agg_")?;
    r.split('_').next()?.parse().ok()
}

/// The version of a position that ends a whole version (`agg_V`); `None` inside one (`agg_V_i`).
fn position_whole_version(p: &str) -> Option<u64> {
    let r = p.strip_prefix("agg_")?;
    if r.contains('_') { None } else { r.parse().ok() }
}

async fn blocking_request<T: Send + 'static>(app: &App, job: impl FnOnce() -> T + Send + 'static) -> Result<T, Problem> {
    let permit = crate::blocking_slot(app).await?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        job()
    })
    .await
    .map_err(crate::join_failed)
}

/// Most bytes the session's outbox takes in before it stops reading requests: a client that
/// sends and does not read its answers is held back, not buffered without end.
const OUTBOX_MAX: usize = 1 << 20;

/// Most bytes one drain of the writer queue gathers into the outbox.
const COALESCE_MAX: usize = 64 << 10;

/// The connection's outgoing bytes: whole frames, in the order they were put in, sent by the
/// session task itself (no writer task, so an answer made on the task that read the request
/// costs no hand-off to another worker, and the answers to the requests of one read go out in
/// one write).
///
/// The flush after every write is not optional over TLS. `tokio-rustls` answers a write
/// `Ready` when the TLS records of the bytes it took are still queued in the session because
/// the socket would block; it registers the task for the socket's writability but leaves those
/// records queued until the next write or flush. A writer that went back to waiting for the
/// next frame then never sent the end of a reply that did not fit the socket's buffers at
/// once (a client that reads slowly, or a reply of hundreds of kilobytes such as a DL/I call
/// group's), and the client waited for it for ever with the server idle.
#[derive(Default)]
struct Outbox {
    bytes: Vec<u8>,
    sent: usize,
    flush: bool,
}

impl Outbox {
    fn push(&mut self, frame: &[u8]) {
        if self.sent == self.bytes.len() {
            self.bytes.clear();
            self.sent = 0;
        }
        self.bytes.extend_from_slice(frame);
    }

    /// Bytes not yet handed to the socket.
    fn queued(&self) -> usize {
        self.bytes.len() - self.sent
    }

    /// Something to write or to flush.
    fn busy(&self) -> bool {
        self.queued() > 0 || self.flush
    }

    /// One step toward empty: a write of what is queued (one syscall for every frame queued),
    /// or, when all of it is written, the flush. Cancel safe: a step dropped before it
    /// completes lost nothing.
    async fn step<W: AsyncWrite + Unpin>(&mut self, wr: &mut W) -> std::io::Result<()> {
        if self.queued() > 0 {
            let n = wr.write(&self.bytes[self.sent..]).await?;
            if n == 0 {
                return Err(std::io::ErrorKind::WriteZero.into());
            }
            self.sent += n;
            self.flush = true;
        } else if self.flush {
            wr.flush().await?;
            self.flush = false;
        }
        Ok(())
    }

    /// Send everything and flush.
    async fn drain<W: AsyncWrite + Unpin>(&mut self, wr: &mut W) -> std::io::Result<()> {
        while self.busy() {
            self.step(wr).await?;
        }
        Ok(())
    }
}

/// How many table reads may run on the worker that makes them ([`set_inline_reads`]); 0: none.
static INLINE_LIMIT: AtomicUsize = AtomicUsize::new(0);
static INLINE_NOW: AtomicUsize = AtomicUsize::new(0);
static READS_INLINE: AtomicU64 = AtomicU64::new(0);
static READS_HANDED: AtomicU64 = AtomicU64::new(0);

/// Let up to `limit` table reads at a time run on the worker that makes them, without handing
/// the worker's runtime core to another thread; a read beyond that goes through
/// `block_in_place` ([`install_blocking_read`]). `block_in_place` costs a thread hand-off at the
/// start and another when the read returns (docs/benchmarks.md, "GU CPU at 16 programs": 80 of
/// 108 us of server CPU per GU on a cold cache); with the runtime sized for it (the server
/// starts more workers than CPUs), a read that blocks a worker while others stay free costs
/// nothing but the read. 0 (the default): every read is handed off.
pub fn set_inline_reads(limit: usize) {
    INLINE_LIMIT.store(limit, Ordering::Relaxed);
}

/// The read policy of a server whose runtime has `workers` worker threads: up to three quarters
/// of them read in place ([`set_inline_reads`]) and the engine's reads go through that policy
/// ([`install_blocking_read`]), whichever front end receives the request. The policy used to be
/// installed by the first native-protocol session, so a server with only HTTP, MCP or SQL read
/// cold blocks on the receiving worker with no bound.
pub fn configure_reads(workers: usize) {
    set_inline_reads(workers.saturating_sub((workers / 4).max(1)));
    install_blocking_read();
}

/// Reads run on the receiving worker and reads handed off, since the process started.
pub fn read_counts() -> (u64, u64) {
    (READS_INLINE.load(Ordering::Relaxed), READS_HANDED.load(Ordering::Relaxed))
}

/// Tell the engine to run its table reads on a multi-thread runtime through
/// [`set_inline_reads`]'s policy and tokio's `block_in_place`
/// ([`oliviadb_core::node::set_blocking_read`]): frames answered on the receiving task
/// (`dli_programs::frame_now`) read cold blocks from the disk, and workers blocked in reads
/// must not keep the runtime from running the other connections' tasks.
pub fn install_blocking_read() {
    oliviadb_core::node::set_blocking_read(|run| match tokio::runtime::Handle::try_current() {
        Ok(h) if h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            let limit = INLINE_LIMIT.load(Ordering::Relaxed);
            if limit > 0 && INLINE_NOW.fetch_add(1, Ordering::AcqRel) < limit {
                struct Leave;
                impl Drop for Leave {
                    fn drop(&mut self) {
                        INLINE_NOW.fetch_sub(1, Ordering::AcqRel);
                    }
                }
                let _leave = Leave;
                READS_INLINE.fetch_add(1, Ordering::Relaxed);
                run()
            } else {
                if limit > 0 {
                    INLINE_NOW.fetch_sub(1, Ordering::AcqRel);
                }
                READS_HANDED.fetch_add(1, Ordering::Relaxed);
                tokio::task::block_in_place(run)
            }
        }
        _ => run(),
    });
}

/// Serves one connection until it ends (the peer closes, a fatal protocol error, a
/// timeout).
pub async fn session<S>(app: Arc<App>, s: S, peer: Option<IpAddr>, limits: Limits, over_capacity: bool)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    connection(app, s, peer, peer.map(PauseKey::Ip), limits, over_capacity, None).await
}

/// [`session`] of a connection that holds a `place` until it has authenticated.
async fn connection<S>(
    app: Arc<App>,
    s: S,
    peer: Option<IpAddr>,
    pause_as: Option<PauseKey>,
    limits: Limits,
    over_capacity: bool,
    mut place: Option<oliviadb_core::waiting::Place>,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    use crate::native_metrics::Gauge;
    use crate::observability::operation;

    install_blocking_read();
    let _connection = (!over_capacity).then(|| Gauge::enter(&app.metrics.native.connections));
    let mut control = None;
    let (mut rd, mut wr) = tokio::io::split(s);
    // Frames are atomic. What this task answers itself goes into the outbox; what the tasks of
    // streams answer later (and the control stream) comes through the queue, and this task
    // moves it into the outbox and writes: one writer for the connection, none to hand off to.
    let (tx, mut rx) = tokio::sync::mpsc::channel::<(Vec<u8>, bool)>(256);
    let mut obx = Outbox::default();
    // A close frame was queued (nothing after it is sent), or the socket failed.
    let (mut close_sent, mut broken) = (false, false);
    let mut c = Conn::new(limits.clone());
    c.over_capacity = over_capacity;
    c.txn_limits = app.access.as_ref().map(|a| (a.txn.max_records, a.txn.max_bytes));
    c.features = Some(app.features());
    c.dli_pattern = app.dli.as_ref().is_some_and(|d| d.programs.as_ref().is_some_and(|p| p.pattern_bytes != Some(0)));
    let descs = Arc::new(Mutex::new(crate::native::rows::Descs::new(limits.max_descriptors)));
    let done: Arc<Mutex<Vec<u32>>> = Arc::default();
    let progs: Arc<Mutex<crate::dli_programs::ConnPrograms>> = Arc::default();
    let conn_id = {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        N.fetch_add(1, Ordering::Relaxed)
    };
    let mut buf: Vec<u8> = Vec::with_capacity(16 << 10);
    let started = Instant::now();
    let mut partial_since = None;
    'conn: loop {
        // Streams whose answer was sent are no longer in flight.
        for s in std::mem::take(&mut *done.lock_ok()) {
            c.streams.remove(&s);
            c.credits.remove(&s);
            c.slots.remove(&s);
        }
        // Frames already received.
        loop {
            // Before AUTH_OK nobody has said who sends: HELLO and AUTH are small.
            let max = if c.phase == Phase::Ready { limits.max_frame } else { limits.max_frame.min(MAX_FRAME_BEFORE_AUTH) };
            let (f, used) = match parse(&buf, max) {
                Ok(Some(x)) => x,
                Ok(None) => break,
                Err(e) => {
                    obx.push(&Conn::err(0, &e));
                    close_sent = true;
                    break 'conn;
                }
            };
            buf.drain(..used);
            partial_since = None;
            // A credential that expired, or was removed, ends the connection: the request is
            // not run (the same 401 as a new connection's AUTH gets).
            if c.phase == Phase::Ready
                && f.op != op::PING
                && let Some(why) = c.credential.as_mut().and_then(|k| k.check(&app).err())
            {
                let e = ProtoErr::new("P12", format!("authentication failed: {}", why.0));
                audit_auth_failure(&app, c.credential.as_ref().map(|k| k.header.as_str()), peer);
                obx.push(&Conn::err(f.stream, &e));
                close_sent = true;
                break 'conn;
            }
            // The header of a credential refused in this frame: its hint goes into the audit log.
            let refused_header = std::cell::RefCell::new(None);
            let act = c.on_frame(
                f,
                &|h| {
                    app.authenticate(Some(h)).map_err(|e| {
                        *refused_header.borrow_mut() = Some(h.to_string());
                        e.0
                    })
                },
                &|| pause_as.map_or(Duration::from_millis(100), |p| app.backoff.failed(p)),
            );
            if let Some(h) = refused_header.borrow().as_deref() {
                audit_auth_failure(&app, Some(h), peer);
            }
            // audit_fail: "closed": a request is refused while the audit log cannot be written.
            let act = match act {
                Act::Run(s, _) | Act::Dli(s, _, _) => match app.audit_gate() {
                    Ok(()) => act,
                    Err(p) => {
                        done.lock_ok().push(s);
                        Act::Send(frame(op::ERROR, s, &error_body(p.status, &p.json())))
                    }
                },
                a => a,
            };
            // A request made on behalf of an end user (OliviaDB/oliviadb#332): checked before the
            // operation; the request, and a stream it opens, run as that user.
            let mut acting: Option<Caller> = None;
            let act = match act {
                Act::Run(s, req) if req.on_behalf.is_some() => match app.acting(c.caller.as_ref().expect("a caller once ready"), req.on_behalf.as_deref()) {
                    Ok(x) => {
                        acting = Some(x);
                        Act::Run(s, req)
                    }
                    Err(e) => {
                        done.lock().unwrap().push(s);
                        let p = Problem::new(e.status, if e.status == 401 { "unauthorized" } else { "forbidden" }, e.why);
                        Act::Send(frame(op::ERROR, s, &error_body(p.status, &p.json())))
                    }
                },
                a => a,
            };
            match act {
                Act::Send(b) => obx.push(&b),
                Act::StreamLimit(b) => {
                    app.metrics.native.refused_streams.fetch_add(1, Ordering::Relaxed);
                    obx.push(&b);
                }
                Act::Close(b) => {
                    obx.push(&b);
                    close_sent = true;
                    break 'conn;
                }
                Act::SendLater(b, wait, close) => {
                    // What was answered before this frame is not held back by its delay.
                    if obx.drain(&mut wr).await.is_err() {
                        broken = true;
                        break 'conn;
                    }
                    tokio::time::sleep(wait).await;
                    obx.push(&b);
                    if close {
                        close_sent = true;
                        break 'conn;
                    }
                }
                Act::Cancel(s) => {
                    if let Some(flag) = c.streams.get(&s) {
                        flag.store(true, Ordering::Relaxed);
                    }
                    // The stream's event-stream slot is free before the next frame is handled.
                    if let Some(slot) = c.slots.remove(&s) {
                        slot.lock_ok().take();
                    }
                }
                Act::Credit(s, n) => {
                    // A stream that has ended, or that is not credit-controlled, ignores it: the end
                    // of a stream and a CREDIT for it cross on the wire.
                    if let Some(cr) = c.credits.get(&s) {
                        cr.add(n);
                    }
                }
                Act::Dli(s, o, _) if o == crate::dli_programs::op::DLI_WATCH => {
                    // The session's control stream (spec/dli-programs.md 3.6): open until the
                    // connection ends; DLI_TAKE_BACK frames go out on it.
                    let caller = c.caller.clone().expect("a caller once ready");
                    let observation = app.observe.request(oliviadb_observe::Protocol::Dli, "dli.watch", None, false);
                    let measured = app.metrics.native.request("dli.watch", false);
                    if !crate::dli_programs::watch(&caller, &c.dli_session, conn_id, s, tx.clone()) {
                        measured.finish(400);
                        observation.finish(400);
                        let p = Problem::new(400, "invalid-request", "DLI_WATCH on a connection whose HELLO named no dli_session");
                        done.lock_ok().push(s);
                        obx.push(&frame(op::ERROR, s, &error_body(p.status, &p.json())));
                    } else {
                        control.get_or_insert_with(|| Gauge::enter(&app.metrics.native.controls));
                        measured.finish(200);
                        observation.finish(200);
                    }
                }
                Act::Dli(s, o, body) => {
                    // A retrieval that needs no lock wait is answered here (frame_now); calls
                    // that block (lock waits, sync points, writes) run on the blocking pool.
                    let name = dli_operation(o, &body);
                    oliviadb_core::srvcount::add(&oliviadb_core::srvcount::REQUESTS, 1);
                    oliviadb_core::srvcount::add(&oliviadb_core::srvcount::DLI_BYTES_IN, body.len() as u64);
                    let measured = app.metrics.native.request(name, false);
                    let observation = if app.observe.enabled() {
                        app.observe.request(oliviadb_observe::Protocol::Dli, name, None, false)
                    } else {
                        oliviadb_observe::Request::default()
                    };
                    let rest = match observation
                        .run(|| crate::dli_programs::frame_now(&app, c.caller.as_ref(), &c.dli_session, &progs, o, &body, (limits.max_frame / 2) as usize))
                    {
                        crate::dli_programs::Now::Done(out) => {
                            let (bytes, status) = match out {
                                Ok((aop, b)) => {
                                    oliviadb_core::srvcount::add(&oliviadb_core::srvcount::DLI_BYTES_OUT, b.len() as u64);
                                    (frame(aop, s, &b), 200)
                                }
                                Err(p) => (frame(op::ERROR, s, &error_body(p.status, &p.json())), p.status),
                            };
                            // The request's own clock serves the inline counters too.
                            let took = measured.finish(status);
                            app.metrics.record_dli(status < 400, took);
                            oliviadb_core::srvcount::add(&oliviadb_core::srvcount::INLINE, 1);
                            oliviadb_core::srvcount::add(&oliviadb_core::srvcount::INLINE_NS, took.as_nanos() as u64);
                            observation.finish(status);
                            if app.audit.is_some() {
                                crate::audit_line(&app, "dli", c.caller.as_ref(), "DLI", &format!("dli/{o:#04x}"), status, None, serde_json::Value::Null);
                            }
                            c.streams.remove(&s);
                            obx.push(&bytes);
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
                        let scope = observation.scope();
                        let queued_at = std::time::Instant::now();
                        let job = move || {
                            oliviadb_core::srvcount::add(&oliviadb_core::srvcount::QUEUED, 1);
                            oliviadb_core::srvcount::since(&oliviadb_core::srvcount::QUEUE_NS, queued_at);
                            scope.run(|| match rest {
                                Some(f) => f(),
                                None => crate::dli_programs::frame(&a2, &c2, &session, &progs, o, &body, budget),
                            })
                        };
                        let out = tokio::task::spawn_blocking(job).await.unwrap_or_else(|e| Err(crate::join_failed(e)));
                        let (bytes, status) = match out {
                            Ok((aop, b)) => {
                                oliviadb_core::srvcount::add(&oliviadb_core::srvcount::DLI_BYTES_OUT, b.len() as u64);
                                (frame(aop, s, &b), 200)
                            }
                            Err(p) => (frame(op::ERROR, s, &error_body(p.status, &p.json())), p.status),
                        };
                        let took = measured.finish(status);
                        app.metrics.record_dli(status < 400, took);
                        observation.finish(status);
                        if app.audit.is_some() {
                            crate::audit_line(&app, "dli", Some(&caller), "DLI", &format!("dli/{o:#04x}"), status, None, serde_json::Value::Null);
                        }
                        done.lock_ok().push(s);
                        let _ = tx.send((bytes, false)).await;
                    });
                }
                Act::Run(s, req) if req.path == "/v1/changes" => {
                    // The change stream: CHANGE frames until CANCEL (then END), polled as the
                    // HTTP event stream is.
                    // The same per-principal and server-wide limits as the HTTP event streams: 429
                    // (P09's status, `too-many-requests`) when they are used up; the connection stays.
                    let slot = match app.stream_slot(&acting.clone().unwrap_or_else(|| c.caller.clone().expect("a caller once ready"))) {
                        Ok(slot) => slot,
                        Err(p) => {
                            app.metrics.native.refused_streams.fetch_add(1, Ordering::Relaxed);
                            c.streams.remove(&s);
                            obx.push(&frame(op::ERROR, s, &error_body(p.status, &p.json())));
                            continue;
                        }
                    };
                    let (app, caller, tx, done, descs) = (
                        app.clone(),
                        acting.clone().unwrap_or_else(|| c.caller.clone().expect("a caller once ready")),
                        tx.clone(),
                        done.clone(),
                        descs.clone(),
                    );
                    let max_frame = limits.max_frame;
                    let cancel = c.streams[&s].clone();
                    let slot: crate::SharedSlot = Arc::new(Mutex::new(Some(slot)));
                    c.slots.insert(s, slot.clone());
                    // `credit=N`: the stream sends at most the frames the client grants (spec section 3).
                    let credit = match req.query.get("credit").map(|x| x.parse::<u64>().ok().filter(|n| *n <= MAX_CREDIT)) {
                        None => None,
                        Some(Some(n)) => {
                            let cr = Arc::new(Credit::new(n));
                            c.credits.insert(s, cr.clone());
                            Some(cr)
                        }
                        Some(None) => {
                            let p = Problem::new(400, "invalid-request", "credit: a number of frames, 0 to 4294967295");
                            c.streams.remove(&s);
                            c.slots.remove(&s);
                            obx.push(&frame(op::ERROR, s, &error_body(p.status, &p.json())));
                            continue;
                        }
                    };
                    let mut cred = c.credential.clone();
                    let started = c.change_started;
                    let caught_up = c.change_caught_up;
                    let measured = app.metrics.native.request("changes", true);
                    let stream = app.drain.stream();
                    tokio::spawn(async move {
                        let _slot = slot;
                        let _open = stream;
                        let observation = crate::observability::native_request(&app, &req.method, &req.path, &req.query);
                        let paths: Vec<String> =
                            req.query.get("path").map(|p| p.split(' ').filter(|x| !x.is_empty()).map(String::from).collect()).unwrap_or_default();
                        let limit = match req.query.get("limit").map_or(Ok(100), |x| crate::cdc::parse_limit(x)) {
                            Ok(n) => n,
                            Err(p) => {
                                measured.finish(p.status);
                                observation.finish(p.status);
                                crate::audit_line(&app, "native", Some(&caller), &req.method, &req.path, p.status, None, serde_json::Value::Null);
                                done.lock_ok().push(s);
                                let _ = tx.send((frame(op::ERROR, s, &error_body(p.status, &p.json())), false)).await;
                                return;
                            }
                        };
                        let mut pos = req.query.get("from").cloned().unwrap_or_else(|| "now".into());
                        // CAUGHT_UP (spec section 4, "A bounded read of the backlog"): the head, fixed now, is the
                        // position `from=now` gives; the marker follows once the stream has delivered up to it.
                        let mut head: Option<u64> = None;
                        if caught_up {
                            let (a, c2, p2) = (app.clone(), caller.clone(), paths.clone());
                            let at = blocking_request(&app, move || {
                                a.native.as_ref().filter(|n| !p2.is_empty() && p2.iter().all(|p| n.owns(p))).map(|n| n.changes(&a, &c2, &p2, "now", 1))
                            })
                            .await;
                            // A failure here is reported by the first poll, as for a stream without the option.
                            head = at.ok().flatten().and_then(|r| r.ok()).and_then(|(_, h)| position_version(&h));
                        }
                        // STARTED comes first: until it is sent (the start resolved), the first poll's
                        // descriptors are held back.
                        let mut announce = started.then(|| pos.clone());
                        let (status, last) = loop {
                            if cancel.load(Ordering::Relaxed) {
                                break (499, Some(frame(op::END, s, &[])));
                            }
                            // The server drains: the stream ends with the retryable problem and the client
                            // resumes from the last position it holds (issue 292).
                            if app.drain.draining() {
                                let p = crate::shutting_down_problem();
                                break (503, Some(frame(op::ERROR, s, &error_body(503, &p.json()))));
                            }
                            // The stream ends with the credential it was opened with.
                            if let Some(why) = cred.as_mut().and_then(|k| k.check(&app).err()) {
                                let p = Problem::new(401, "unauthorized", why.0);
                                break (401, Some(frame(op::ERROR, s, &error_body(401, &p.json()))));
                            }
                            // STARTED does not wait for credit (issue 585): only CHANGE frames count against it. With no
                            // credit the start is fixed without a read of records: `now` is the newest position, any
                            // other start is repeated as given.
                            if announce.is_some() && credit.as_ref().is_some_and(|cr| cr.available() == 0) {
                                let from = announce.clone().unwrap();
                                let at = if from == "now" {
                                    let (a, c2, p2) = (app.clone(), caller.clone(), paths.clone());
                                    let r = blocking_request(&app, move || {
                                        a.native.as_ref().filter(|n| !p2.is_empty() && p2.iter().all(|p| n.owns(p))).map(|n| n.changes(&a, &c2, &p2, "now", 1))
                                    })
                                    .await;
                                    match r {
                                        Ok(Some(Ok((_, head)))) => Some(head),
                                        // Anything else is reported by the first poll, once credit comes.
                                        _ => None,
                                    }
                                } else {
                                    Some(from)
                                };
                                if let Some(at) = at {
                                    announce = None;
                                    let mut b = vec![];
                                    put_lp(&mut b, at.as_bytes());
                                    let _ = tx.send((frame(op::STARTED, s, &b), false)).await;
                                    pos = at;
                                }
                            }
                            // A credit-controlled stream reads the log for at most the frames it may send; with
                            // none left it keeps its position only and waits (no buffer, no poll).
                            let mut poll_limit = limit;
                            if let Some(cr) = &credit {
                                if cr.available() == 0 {
                                    app.metrics.native.credit_pauses.fetch_add(1, Ordering::Relaxed);
                                    let paused = Instant::now();
                                    let stop = loop {
                                        if cancel.load(Ordering::Relaxed) {
                                            break Some((499, Some(frame(op::END, s, &[]))));
                                        }
                                        if app.drain.draining() {
                                            let p = crate::shutting_down_problem();
                                            break Some((503, Some(frame(op::ERROR, s, &error_body(503, &p.json())))));
                                        }
                                        if tx.is_closed() {
                                            break Some((499, None));
                                        }
                                        if paused.elapsed() >= limits.credit_timeout {
                                            let mut p = Problem::new(
                                                503,
                                                "stream-paused",
                                                format!(
                                                    "the stream was paused for {} ms without credit; resume from position",
                                                    limits.credit_timeout.as_millis()
                                                ),
                                            )
                                            .with("position", pos.as_str());
                                            p.retryable = true;
                                            break Some((503, Some(frame(op::ERROR, s, &error_body(503, &p.json())))));
                                        }
                                        if cr.more_within(Duration::from_millis(100)).await {
                                            break None;
                                        }
                                    };
                                    if let Some(end) = stop {
                                        break end;
                                    }
                                }
                                poll_limit = limit.min(usize::try_from(cr.available()).unwrap_or(usize::MAX)).max(1);
                            }
                            let (a, c2, p2, f2, tx2, ds) = (app.clone(), caller.clone(), paths.clone(), pos.clone(), tx.clone(), descs.clone());
                            let scope = observation.scope();
                            let hold = announce.is_some();
                            let job = move || {
                                scope.run(|| -> Result<PollOut, Problem> {
                                    a.metrics.stream_polls.fetch_add(1, Ordering::Relaxed);
                                    crate::cdc::refuse_unserved(&a, &c2, &p2, &f2)?;
                                    let n = a.native.as_ref().filter(|n| !p2.is_empty() && p2.iter().all(|p| n.owns(p))).ok_or_else(|| {
                                        Problem::new(
                                            422,
                                            "invalid-request",
                                            "the native protocol streams the changes of native aggregates; read other changes over HTTP",
                                        )
                                    })?;
                                    // Descriptors go out at once, before the CHANGE frames that use them.
                                    let mut held = vec![];
                                    let mut emit = |f: Vec<u8>| {
                                        if hold {
                                            held.push(f);
                                            true
                                        } else {
                                            tx2.blocking_send((f, false)).is_ok()
                                        }
                                    };
                                    let mut out = crate::native::rows::RowsOut::new(s, &ds, max_frame, &mut emit);
                                    let r = n.changes_rows(&a, &c2, &p2, &f2, poll_limit, &mut out);
                                    out.release();
                                    r.map(|(recs, next)| (recs, next, held))
                                })
                            };
                            match blocking_request(&app, job).await.and_then(std::convert::identity) {
                                Ok((recs, next, held)) => {
                                    if let Some(from) = announce.take() {
                                        // `now` is fixed here: the position of the newest change, before any
                                        // record; another start is repeated as the request gave it.
                                        let at = if from == "now" { next.clone() } else { from };
                                        let mut b = vec![];
                                        put_lp(&mut b, at.as_bytes());
                                        let _ = tx.send((frame(op::STARTED, s, &b), false)).await;
                                        for f in held {
                                            let _ = tx.send((f, false)).await;
                                        }
                                    }
                                    pos = next;
                                    if let Some(cr) = &credit {
                                        cr.spend(recs.len() as u64);
                                    }
                                    for r in &recs {
                                        if tx.send((frame(op::CHANGE, s, r), false)).await.is_err() {
                                            break;
                                        }
                                    }
                                    if let Some(h) = head {
                                        // Reached: a poll that found nothing, or a position at or past the head
                                        // (`agg_V_i` is inside version V, so only a whole version counts).
                                        let reached = recs.is_empty() || position_whole_version(&pos).is_some_and(|v| v >= h);
                                        if reached {
                                            head = None;
                                            let mut b = vec![];
                                            put_lp(&mut b, pos.as_bytes());
                                            let _ = tx.send((frame(op::CAUGHT_UP, s, &b), false)).await;
                                        }
                                    }
                                    if recs.is_empty() {
                                        // Draining ends the wait at once (the loop's check ends the stream).
                                        tokio::select! {
                                            _ = tokio::time::sleep(app.watch_interval) => {}
                                            _ = app.drain.begun() => {}
                                        }
                                    }
                                }
                                Err(p) => break (p.status, Some(frame(op::ERROR, s, &error_body(p.status, &p.json())))),
                            }
                            if tx.is_closed() {
                                break (499, None);
                            }
                        };
                        measured.finish(status);
                        observation.finish(status);
                        crate::audit_line(&app, "native", Some(&caller), &req.method, &req.path, status, None, serde_json::Value::Null);
                        done.lock_ok().push(s);
                        if let Some(last) = last {
                            let _ = tx.send((last, false)).await;
                        }
                    });
                }
                Act::Run(s, req)
                    if !req.query.contains_key("profile")
                        // A count or an aggregate is a number, JSON in the answer (spec/native-protocol.md 4.5, 4.7).
                        && !req.query.contains_key("count")
                        && !req.query.contains_key("aggregate")
                        // `shape` names a member of the JSON answer (issue 586): the request is answered as JSON, shaped.
                        && !req.query.contains_key("shape")
                        && !req.query.contains_key("ancestors")
                        && !req.query.contains_key("descendants")
                        && !req.query.contains_key("fetch")
                        && ((req.method == "GET"
                            && (req.path.starts_with("/v1/aggregates/") || req.path.starts_with("/v1/lookup/") || req.path.starts_with("/v1/dli/")))
                            || (req.method == "POST" && req.path.starts_with("/v1/search/"))) =>
                {
                    // Reads of the native data plane: answered in row form (spec section 6).
                    let (app, caller, tx, done, descs) = (
                        app.clone(),
                        acting.clone().unwrap_or_else(|| c.caller.clone().expect("a caller once ready")),
                        tx.clone(),
                        done.clone(),
                        descs.clone(),
                    );
                    let cancel = c.streams[&s].clone();
                    let max_frame = limits.max_frame;
                    let measured = app.metrics.native.request(operation(&req.method, &req.path), false);
                    tokio::spawn(async move {
                        let observation = crate::observability::native_request(&app, &req.method, &req.path, &req.query);
                        let method = req.method.clone();
                        let path = req.path.clone();
                        let small = crate::native::small_read(&app, &req.method, &req.path, &req.query);
                        let job = {
                            let (app, caller, tx, cancel) = (app.clone(), caller.clone(), tx.clone(), cancel.clone());
                            let scope = observation.scope();
                            move |blocking: bool| {
                                scope.run(|| -> (Vec<Vec<u8>>, u16) {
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
                                    // In work until the answer is written; refused (503, retryable) once the
                                    // server shuts down (`drain`).
                                    let r = if req.query.contains_key("idempotency-key") {
                                        Err(crate::unsupported_idempotency_key(&method, &path))
                                    } else {
                                        match app.drain.enter(false) {
                                            None => Err(crate::shutting_down_problem()),
                                            Some(_work) if path.starts_with("/v1/aggregates/") => {
                                                crate::native::get_rows(&app, &caller, &path["/v1/aggregates/".len()..], &req.query, &mut out)
                                            }
                                            Some(_work) if path.starts_with("/v1/lookup/") => {
                                                crate::native::lookup_rows(&app, &caller, &path["/v1/lookup/".len()..], &req.query, &mut out)
                                            }
                                            Some(_work) if path.starts_with("/v1/dli/") => {
                                                crate::dli::rows(&app, &caller, &path["/v1/dli/".len()..], &req.query, &mut out)
                                            }
                                            Some(_work) => crate::native::search_rows(&app, &caller, &path["/v1/search/".len()..], &req.body, &mut out),
                                        }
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
                                })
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
                            None => blocking_request(&app, move || job(true))
                                .await
                                .unwrap_or_else(|p| (vec![frame(op::ERROR, s, &error_body(p.status, &p.json()))], p.status)),
                        };
                        measured.finish(status);
                        observation.finish(status);
                        crate::audit_line(&app, "native", Some(&caller), &req.method, &req.path, status, None, serde_json::Value::Null);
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
                        done.lock_ok().push(s);
                        for f in frames {
                            let _ = tx.send((f, false)).await;
                        }
                    });
                }
                Act::Run(s, req) => {
                    let (app, caller, tx, done) =
                        (app.clone(), acting.clone().unwrap_or_else(|| c.caller.clone().expect("a caller once ready")), tx.clone(), done.clone());
                    let cancel = c.streams[&s].clone();
                    let max_frame = limits.max_frame as usize;
                    let measured = app.metrics.native.request(operation(&req.method, &req.path), false);
                    tokio::spawn(async move {
                        let observation = crate::observability::native_request(&app, &req.method, &req.path, &req.query);
                        let small = crate::native::small_read(&app, &req.method, &req.path, &req.query);
                        let first = if small { crate::native::inline(|| observation.run(|| run(&app, &caller, &req))).ok() } else { None };
                        let out = match first {
                            Some(r) => r,
                            None => {
                                let (a, c2, r2) = (app.clone(), caller.clone(), req.clone());
                                let scope = observation.scope();
                                blocking_request(&app, move || scope.run(|| run(&a, &c2, &r2))).await.and_then(std::convert::identity)
                            }
                        };
                        // A write that committed but whose answer does not fit is still a success:
                        // the details are left out and flagged, never a 413 (which says "nothing
                        // happened" and invites a retry that applies the write twice).
                        let out = if commits(&req) { shrink_committed(out, max_frame) } else { out };
                        let (bytes, status) = if cancel.load(Ordering::Relaxed) { (frame(op::END, s, &[]), 499) } else { answer(s, out) };
                        let (bytes, status) = if bytes.len() > max_frame {
                            answer(s, Err(Problem::new(413, "frame-too-large", format!("the JSON response exceeds native max_frame ({max_frame} bytes)"))))
                        } else {
                            (bytes, status)
                        };
                        measured.finish(status);
                        observation.finish(status);
                        crate::audit_line(&app, "native", Some(&caller), &req.method, &req.path, status, None, serde_json::Value::Null);
                        done.lock_ok().push(s);
                        let _ = tx.send((bytes, false)).await;
                    });
                }
            }
        }
        // More bytes, within a deadline for the handshake, a partial frame or an idle
        // connection. A drip of bytes cannot extend a partial frame's deadline.
        if c.phase == Phase::Ready {
            drop(place.take());
        }
        let frame_wait = if c.phase == Phase::Ready && !buf.is_empty() {
            let since = partial_since.get_or_insert_with(Instant::now);
            Some(limits.handshake_timeout.saturating_sub(since.elapsed()))
        } else {
            None
        };
        let idle_wait = match c.phase {
            // A connection with DL/I programs scheduled is not idle: the programs may compute
            // between their calls for as long as they need (spec/dli-programs.md, 3.3).
            Phase::Ready if !c.streams.is_empty() || !progs.lock_ok().is_empty() => None,
            Phase::Ready => Some(limits.idle_timeout),
            _ => Some(limits.handshake_timeout.saturating_sub(started.elapsed())),
        };
        let wait = frame_wait.into_iter().chain(idle_wait).min();
        let mut timer = wait.map(|w| Box::pin(tokio::time::sleep(w)));
        // Until bytes arrive: write what is queued (this task is the connection's only
        // writer), take the answers other tasks queued, and read into the frame buffer's
        // spare capacity, not a zeroed staging buffer, with the per-read cap kept even if a
        // large frame has grown the receive buffer. A client that does not read its answers
        // is not read from past OUTBOX_MAX queued bytes. Every await here is cancel safe.
        let n = loop {
            let room = obx.queued() < OUTBOX_MAX;
            let mut chunk = (&mut buf).limit(16 << 10);
            tokio::select! {
                biased;
                r = obx.step(&mut wr), if obx.busy() => {
                    if r.is_err() {
                        broken = true;
                        break 'conn;
                    }
                }
                m = rx.recv(), if room => {
                    // `tx` lives in this task: the queue does not end while it runs.
                    let Some((bytes, close)) = m else { break 'conn };
                    obx.push(&bytes);
                    let mut close = close;
                    while !close && obx.queued() < COALESCE_MAX {
                        match rx.try_recv() {
                            Ok((more, c)) => {
                                obx.push(&more);
                                close = c;
                            }
                            Err(_) => break,
                        }
                    }
                    if close {
                        close_sent = true;
                        break 'conn;
                    }
                }
                r = rd.read_buf(&mut chunk), if room => break r,
                () = async { timer.as_mut().unwrap().await }, if timer.is_some() => {
                    if c.phase != Phase::Ready {
                        let e = ProtoErr::new("P11", format!("the handshake did not finish within {} s", limits.handshake_timeout.as_secs()));
                        obx.push(&Conn::err(0, &e));
                        close_sent = true;
                    } else if frame_wait == wait {
                        let p = Problem::new(408, "request-timeout", format!("a native frame did not finish within {:?}", limits.handshake_timeout));
                        obx.push(&frame(op::ERROR, 0, &error_body(p.status, &p.json())));
                        close_sent = true;
                    }
                    break 'conn;
                }
            }
        };
        if matches!(n, Ok(0) | Err(_)) {
            break;
        }
    }
    // On EOF, a quiet change stream still owns a writer sender; wake it to end the stream.
    for flag in c.streams.values() {
        flag.store(true, Ordering::Relaxed);
    }
    // The connection ended: its DL/I programs end abnormally (backed out, locks released).
    crate::dli_programs::end_connection(app.dli.as_ref().map(|d| d.engine()), &progs);
    crate::dli_programs::unwatch(&c.dli_session, conn_id);
    drop(tx);
    // What is queued goes out. A close frame ends the connection: the queue is dropped, and
    // later answers of streams find it closed. Otherwise the answers of streams still running
    // are written as they come, until the last sender is gone.
    if !broken {
        broken = obx.drain(&mut wr).await.is_err();
    }
    if close_sent || broken {
        drop(rx);
    } else {
        while let Some((bytes, close)) = rx.recv().await {
            obx.push(&bytes);
            if obx.drain(&mut wr).await.is_err() || close {
                break;
            }
        }
    }
    let _ = wr.flush().await;
    let _ = wr.shutdown().await;
}

/// Serves the native protocol on `listener` (TLS from the first byte when given; plain
/// only on a loopback address unless `plaintext_remote`). At capacity, at most one
/// extra socket per listener performs a handshake to deliver the retryable 503.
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
    let waiting = oliviadb_core::waiting::Waiting::new("native");
    let refusal = Arc::new(tokio::sync::Semaphore::new(1));
    loop {
        let (sock, peer) = listener.accept().await?;
        // The peer address is known after accept. Admit before spawning a session or
        // starting TLS, and hold the slot from then until the socket is closed.
        let slot = open.admit(Some(peer.ip()), limits.max_connections, limits.max_connections_per_address);
        let refused = if slot.is_err() {
            app.metrics.native.refused_connections.fetch_add(1, Ordering::Relaxed);
            // Bound the extra TLS/HELLO work needed to explain a refusal.
            let Ok(permit) = refusal.clone().try_acquire_owned() else { continue };
            Some(permit)
        } else {
            None
        };
        // Until AUTH: a quarter of the places stays for connections that have authenticated.
        let ip = peer.ip();
        let per = (limits.max_connections - limits.max_connections / 4, limits.max_unauthenticated_per_address);
        let evict = Arc::new(tokio::sync::Notify::new());
        let closer: oliviadb_core::waiting::Closer = {
            let evict = evict.clone();
            Arc::new(move || evict.notify_one())
        };
        let arrival = refused.is_none().then(|| waiting.arrive(ip, per.0, per.1, closer));
        let _ = sock.set_nodelay(true);
        let (app, acceptor, limits) = (app.clone(), acceptor.clone(), limits.clone());
        tokio::spawn(async move {
            let place = match arrival {
                Some(arrival) => {
                    let Some(place) = crate::limits::place(arrival).await else { return };
                    Some(place)
                }
                None => None,
            };
            let served = async {
                match acceptor {
                    Some(a) => {
                        if let Ok(Ok(s)) = tokio::time::timeout(limits.handshake_timeout, a.accept(sock)).await {
                            connection(app, s, Some(ip), Some(ip.into()), limits, refused.is_some(), place).await;
                        }
                    }
                    None => connection(app, sock, Some(ip), Some(ip.into()), limits, refused.is_some(), place).await,
                }
            };
            // Told to give up its place: the connection is closed.
            tokio::select! {
                () = evict.notified() => {}
                () = served => {}
            }
            drop((slot, refused));
        });
    }
}

/// The audit line of a failed authentication, as the other listeners write it: nobody is
/// named, only the hint of the key that was offered.
fn audit_auth_failure(app: &App, header: Option<&str>, peer: Option<IpAddr>) {
    let hint = app.auth.key_hint_of(&app.api_keys(), header);
    let extra = serde_json::json!({"key": hint, "peer": peer.map(|p| p.to_string())});
    crate::audit_line(app, "native", None, "AUTH", "", 401, None, extra);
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
            app.metrics.native.refused_connections.fetch_add(1, Ordering::Relaxed);
            let Ok(permit) = refusal.clone().try_acquire_owned() else { continue };
            Some(permit)
        } else {
            None
        };
        let (app, limits) = (app.clone(), limits.clone());
        tokio::spawn(async move {
            let uid = sock.peer_cred().ok().map(|c| PauseKey::Uid(c.uid()));
            connection(app, sock, None, uid, limits, refused.is_some(), None).await;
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
        let extensions = include_str!("../../../../docs/observability.md");
        for (byte, name) in &seen {
            let entry = format!("`0x{byte:02X} {name}`");
            // Profiling is a private core extension until the shared wire spec assigns it.
            if name == "PROFILE_HOT" {
                assert!(extensions.contains(&entry), "{entry} is not documented");
            } else {
                assert!(spec.contains(&entry), "{entry} is not in spec/native-protocol.md");
            }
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

    /// A request with the `on-behalf-of` parameter: the token is taken out of the query and
    /// is the request's `on_behalf` (OliviaDB/oliviadb#332).
    #[test]
    fn a_request_names_the_end_user_it_is_for() {
        let mut q = BTreeMap::new();
        q.insert("on-behalf-of".to_string(), "Bearer a.b.c".to_string());
        q.insert("limit".to_string(), "5".to_string());
        let mut b = vec![route::GET];
        put_lp(&mut b, b"Customer/C1");
        put_map(&mut b, &q);
        put_lp(&mut b, b"");
        let r = request(&b).unwrap();
        assert_eq!(r.on_behalf.as_deref(), Some("Bearer a.b.c"));
        assert_eq!(r.query.keys().collect::<Vec<_>>(), ["limit"]);
        let plain = request(&first_body(get(1, "Customer/C1"))).unwrap();
        assert_eq!(plain.on_behalf, None);
    }

    fn first_body(f: Frame) -> Vec<u8> {
        f.body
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

    /// Issue 660: the native answer to a failed AUTH has the problem type the HTTP listener
    /// uses for 401, not `protocol-error`.
    #[test]
    fn failed_auth_has_the_unauthorized_problem_type() {
        let mut c = Conn::new(Limits::default());
        assert!(matches!(step(&mut c, hello(&[1])), Act::Send(_)));
        match step(&mut c, auth_frame("bad")) {
            Act::SendLater(b, _, _) => {
                let f = first(&b);
                let mut r = Rd::new(&f.body);
                assert_eq!(r.u16().unwrap(), 401);
                let v: Value = serde_json::from_slice(r.lp().unwrap()).unwrap();
                assert_eq!(v["type"], "https://olivia-db.com/problems/unauthorized");
                assert_eq!(v["code"], "P12");
            }
            a => panic!("{a:?}"),
        }
    }

    fn ready(c: &mut Conn) {
        assert!(matches!(step(c, hello(&[1])), Act::Send(_)));
        assert!(matches!(step(c, auth_frame("good")), Act::Send(_)));
        assert_eq!(c.phase, Phase::Ready);
    }

    /// Frames put in the outbox go out whole and in the order they were put in, and several
    /// of them in one write.
    #[tokio::test]
    async fn the_outbox_sends_frames_in_order_in_one_write() {
        use tokio::io::AsyncReadExt;
        let (mut a, mut b) = tokio::io::duplex(1 << 20);
        let mut out = Outbox::default();
        for f in [&[1u8, 2][..], &[3], &[4, 5]] {
            out.push(f);
        }
        out.step(&mut a).await.unwrap();
        assert_eq!(out.queued(), 0, "one write took every queued frame");
        out.drain(&mut a).await.unwrap();
        out.push(&[9]);
        out.drain(&mut a).await.unwrap();
        drop(a);
        let mut got = vec![];
        b.read_to_end(&mut got).await.unwrap();
        assert_eq!(got, vec![1, 2, 3, 4, 5, 9]);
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
                let o = r.map().unwrap();
                assert_eq!(o["compression"], "none", "lz4 asked, none chosen");
                assert_eq!(o["features"], crate::FEATURES.join(","));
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
            Act::StreamLimit(b) => assert_eq!(code_of(&first(&b)), (429, "P09".into()), "the connection stays"),
            a => panic!("{a:?}"),
        }
        assert!(matches!(step(&mut c, get(3, "Doc/D1")), Act::Close(ref b) if code_of(&first(b)).1 == "P06"), "a stream reused while in flight");
        assert!(matches!(step(&mut c, Frame { op: 0x7F, flags: 0, stream: 9, body: vec![] }), Act::Close(ref b) if code_of(&first(b)).1 == "P02"));
    }

    #[tokio::test]
    async fn native_requests_respect_the_shared_blocking_limit() {
        use crate::auth::{ApiKey, AuthConfig, sha256};
        use oliviadb_memory::{Config, Memory};

        async fn exchange(sock: &mut tokio::io::DuplexStream, f: Frame) -> Frame {
            sock.write_all(&frame(f.op, f.stream, &f.body)).await.unwrap();
            tokio::time::timeout(Duration::from_secs(2), async {
                let size = sock.read_u32().await.unwrap();
                let mut bytes = size.to_be_bytes().to_vec();
                bytes.resize(4 + size as usize, 0);
                sock.read_exact(&mut bytes[4..]).await.unwrap();
                first(&bytes)
            })
            .await
            .expect("a request received no answer")
        }

        let dir = std::env::temp_dir().join(format!("oliviadb-wire-busy-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let mem = Arc::new(Memory::open(Config::new(&dir, oliviadb_testkit::key("wire-busy"))).unwrap());
        let mut identity = caller().identity;
        identity.profiles.push(Profile::Admin);
        let api_keys = vec![ApiKey { id: None, expires_ms: None, sha256: sha256(b"good"), identity, attrs: HashMap::new(), act_for: vec![] }];
        let mut app = App::new(oliviadb_mcp::Core::new(mem), AuthConfig { api_keys, jwt: None }, Arc::new(crate::MemoryOnly));
        app.http.max_blocking = 1;
        app.http.blocking_wait = Duration::from_millis(1);
        // Hold the sole slot without relying on workload timing or a sleep.
        let held = crate::blocking_place(&app).await.expect("the pool starts empty");
        let (mut client, server) = tokio::io::duplex(8192);
        let task = tokio::spawn(session(Arc::new(app), server, None, Limits::default(), false));
        assert_eq!(exchange(&mut client, hello(&[VERSION])).await.op, op::READY);
        assert_eq!(exchange(&mut client, auth_frame("good")).await.op, op::AUTH_OK);
        let request = |stream, route| {
            let mut f = get(stream, "");
            f.body[0] = route;
            f
        };
        let mut outcomes = Vec::new();
        for (stream, route) in [(3, route::TXN), (5, route::GET), (7, route::CHANGES)] {
            let f = exchange(&mut client, request(stream, route)).await;
            let mut body = Rd::new(&f.body);
            let status = body.u16().unwrap();
            let problem: Value = serde_json::from_slice(body.lp().unwrap()).unwrap();
            outcomes.push((f.op, status, problem));
        }
        drop(held);
        let after = exchange(&mut client, request(9, route::ADMIN_STATS)).await;
        drop(client);
        task.await.unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        for (opcode, status, problem) in outcomes {
            assert_eq!((opcode, status), (op::ERROR, 503), "{problem}");
            assert_eq!(problem["type"], "https://olivia-db.com/problems/busy");
            assert_eq!(problem["retryable"], true);
        }
        assert_eq!(after.op, op::JSON, "the shared connection still works when capacity returns");
    }

    /// A session over an in-memory pipe, past the handshake. `pipe` is the pipe's capacity.
    async fn ready_session(tag: &str, pipe: usize, limits: Limits) -> (tokio::io::DuplexStream, tokio::task::JoinHandle<()>, std::path::PathBuf) {
        use crate::auth::{ApiKey, AuthConfig, sha256};
        use oliviadb_memory::{Config, Memory};
        let dir = std::env::temp_dir().join(format!("oliviadb-wire-{tag}-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let mem = Arc::new(Memory::open(Config::new(&dir, oliviadb_testkit::key(tag))).unwrap());
        let api_keys =
            vec![ApiKey { id: None, expires_ms: None, sha256: sha256(b"good"), identity: caller().identity, attrs: HashMap::new(), act_for: vec![] }];
        let app = App::new(oliviadb_mcp::Core::new(mem), AuthConfig { api_keys, jwt: None }, Arc::new(crate::MemoryOnly));
        let (mut client, server) = tokio::io::duplex(pipe);
        let task = tokio::spawn(session(Arc::new(app), server, None, limits, false));
        for f in [hello(&[VERSION]), auth_frame("good")] {
            client.write_all(&frame(f.op, f.stream, &f.body)).await.unwrap();
            let size = client.read_u32().await.unwrap();
            let mut rest = vec![0u8; size as usize];
            client.read_exact(&mut rest).await.unwrap();
        }
        (client, task, dir)
    }

    async fn read_frame(sock: &mut tokio::io::DuplexStream) -> Frame {
        let size = sock.read_u32().await.unwrap();
        let mut bytes = size.to_be_bytes().to_vec();
        bytes.resize(4 + size as usize, 0);
        sock.read_exact(&mut bytes[4..]).await.unwrap();
        first(&bytes)
    }

    /// Requests sent together (one read of the server) are answered whole and in the order they
    /// came: the answers made on the reading task go out through one outbox.
    #[tokio::test]
    async fn pipelined_requests_are_answered_in_order() {
        let (mut client, task, dir) = ready_session("pipe", 1 << 16, Limits::default()).await;
        let mut all = vec![];
        for i in 0..300u32 {
            all.extend_from_slice(&frame(op::PING, i, &i.to_be_bytes().repeat(1 + (i % 7) as usize)));
        }
        client.write_all(&all).await.unwrap();
        for i in 0..300u32 {
            let f = tokio::time::timeout(Duration::from_secs(5), read_frame(&mut client)).await.expect("an answer is missing");
            assert_eq!((f.op, f.stream), (op::PONG, i));
            assert_eq!(f.body, i.to_be_bytes().repeat(1 + (i % 7) as usize));
        }
        drop(client);
        task.await.unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A client that sends requests and does not read the answers is not read from past the
    /// outbox's limit, and none of its answers is lost or reordered when it reads at last.
    #[tokio::test]
    async fn a_client_that_does_not_read_is_held_back_and_loses_nothing() {
        let (client, task, dir) = ready_session("back", 4096, Limits::default()).await;
        // About 8 MiB of answers against a 1 MiB outbox and a 4 KiB pipe.
        let n = 2000u32;
        let body = vec![0xA5u8; 4000];
        let (mut rd, mut wr) = tokio::io::split(client);
        let sender = tokio::spawn({
            let body = body.clone();
            async move {
                for i in 0..n {
                    wr.write_all(&frame(op::PING, i, &body)).await.unwrap();
                }
                wr
            }
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!sender.is_finished(), "the server read requests without end while no answer was read");
        for i in 0..n {
            let f = tokio::time::timeout(Duration::from_secs(10), async {
                let size = rd.read_u32().await.unwrap();
                let mut bytes = size.to_be_bytes().to_vec();
                bytes.resize(4 + size as usize, 0);
                rd.read_exact(&mut bytes[4..]).await.unwrap();
                first(&bytes)
            })
            .await
            .expect("an answer is missing");
            assert_eq!((f.op, f.stream, f.body.len()), (op::PONG, i, body.len()));
        }
        let wr = sender.await.unwrap();
        drop(wr);
        drop(rd);
        task.await.unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A frame that stops half way ends the connection at the partial-frame deadline with the
    /// error frame (408), after the answers to the whole frames before it; a peer that goes
    /// away mid-frame ends the session without a panic or a hang.
    #[tokio::test]
    async fn a_frame_cut_short_ends_the_session_after_the_answers_before_it() {
        let limits = Limits { handshake_timeout: Duration::from_millis(300), ..Limits::default() };
        let (mut client, task, dir) = ready_session("cut", 1 << 16, limits.clone()).await;
        let mut bytes = frame(op::PING, 1, b"whole");
        let half = frame(op::PING, 2, &[7u8; 100]);
        bytes.extend_from_slice(&half[..half.len() / 2]);
        client.write_all(&bytes).await.unwrap();
        let f = read_frame(&mut client).await;
        assert_eq!((f.op, f.stream, f.body.as_slice()), (op::PONG, 1, &b"whole"[..]));
        let f = tokio::time::timeout(Duration::from_secs(5), read_frame(&mut client)).await.expect("no deadline error");
        assert_eq!(f.op, op::ERROR);
        assert_eq!(u16::from_be_bytes([f.body[0], f.body[1]]), 408);
        task.await.unwrap();
        // The peer closes in the middle of a frame.
        let (mut client, task, dir2) = ready_session("cut2", 1 << 16, limits).await;
        client.write_all(&half[..half.len() / 2]).await.unwrap();
        drop(client);
        tokio::time::timeout(Duration::from_secs(5), task).await.expect("the session did not end").unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        std::fs::remove_dir_all(dir2).unwrap();
    }

    #[test]
    fn only_a_commit_may_lose_its_details_to_the_frame_size() {
        let req = |method: &str, path: &str| Req { method: method.into(), path: path.into(), query: Default::default(), body: vec![], on_behalf: None };
        assert!(commits(&req("POST", "/v1/txn")));
        assert!(commits(&req("PATCH", "/v1/aggregates/Doc/D1")));
        assert!(commits(&req("PUT", "/v1/aggregates/Doc/D1")));
        assert!(commits(&req("DELETE", "/v1/aggregates/Doc/D1")));
        // Reads answered over POST must stay a 413 when too large: dropping their rows
        // and answering 200 would be a silent wrong answer.
        assert!(!commits(&req("POST", "/v1/vector-search/idx")));
        assert!(!commits(&req("POST", "/v1/search/Doc")));
        assert!(!commits(&req("GET", "/v1/aggregates/Doc/D1")));
        assert!(!commits(&req("POST", "/v1/admin/memory/index/purge")));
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
        assert_eq!(mk(route::FIND, "Customer", &[("by", "email"), ("key", "a@x")], b"").unwrap().path, "/v1/find/Customer");
        assert_eq!(mk(route::TXN, "", &[], b"{}").unwrap().path, "/v1/txn");
        assert_eq!(mk(route::TXN, "x", &[], b"{}").unwrap_err().code, "P04");
        let w = mk(route::WRITE, "Doc/D1", &[("method", "PATCH")], b"{}").unwrap();
        assert_eq!((w.method.as_str(), w.query.len()), ("PATCH", 0));
        let w = mk(route::WRITE, "Doc/D1", &[("method", "PUT")], b"{}").unwrap();
        assert_eq!((w.method.as_str(), w.path.as_str()), ("PUT", "/v1/aggregates/Doc/D1"));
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

    /// A reply larger than the socket's buffers, read late, arrives whole over TLS. Before the
    /// writer flushed after each frame, `tokio-rustls` left the end of the reply queued in the
    /// session and nothing sent it: the client waited for the rest for ever, with the server
    /// idle (a DL/I call group's reply of a few hundred kilobytes hung a load phase).
    #[tokio::test]
    async fn a_reply_larger_than_the_socket_buffers_arrives_whole_over_tls() {
        use std::sync::Arc;
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        let server_cfg = crate::tls_config(cert.cert.pem().as_bytes(), cert.signing_key.serialize_pem().as_bytes()).unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert.cert.der().clone()).unwrap();
        let client_cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        // A small pipe: the server's socket would block after a few kilobytes.
        let (c, s) = tokio::io::duplex(4096);
        let acceptor = tokio_rustls::TlsAcceptor::from(server_cfg);
        let connector = tokio_rustls::TlsConnector::from(Arc::new(client_cfg));
        let (server, client) = tokio::join!(acceptor.accept(s), connector.connect("localhost".try_into().unwrap(), c));
        let (mut client, server) = (client.unwrap(), server.unwrap());
        let (_, mut wr) = tokio::io::split(server);
        let reply = vec![7u8; 600 << 10];
        let mut out = Outbox::default();
        out.push(&reply);
        let writer = tokio::spawn(async move { out.drain(&mut wr).await });
        // The client reads late, and then only what it is waiting for.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mut got = vec![0u8; reply.len()];
        tokio::time::timeout(Duration::from_secs(10), client.read_exact(&mut got)).await.expect("the end of the reply was never sent").unwrap();
        assert!(got == reply);
        writer.await.unwrap().unwrap();
    }

    /// The transport under the server's TLS stream, logging what is written to it: the
    /// chunks of each `poll_write` and the flushes.
    struct Tap {
        inner: tokio::io::DuplexStream,
        log: Arc<std::sync::Mutex<(Vec<usize>, Vec<u8>)>>,
    }

    impl AsyncRead for Tap {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
        }
    }

    impl AsyncWrite for Tap {
        fn poll_write(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>, buf: &[u8]) -> std::task::Poll<std::io::Result<usize>> {
            let r = std::pin::Pin::new(&mut self.inner).poll_write(cx, buf);
            if let std::task::Poll::Ready(Ok(n)) = &r {
                let mut l = self.log.lock().unwrap();
                l.0.push(*n);
                l.1.extend_from_slice(&buf[..*n]);
            }
            r
        }
        fn poll_flush(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.inner).poll_flush(cx)
        }
        fn poll_shutdown(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
        }
    }

    /// The TLS records in `bytes` as (content type, length); the bytes must be whole records.
    fn tls_records(bytes: &[u8]) -> Vec<(u8, usize)> {
        let mut at = 0;
        let mut out = vec![];
        while at < bytes.len() {
            assert!(at + 5 <= bytes.len(), "a record header is cut at {at}");
            let len = u16::from_be_bytes([bytes[at + 3], bytes[at + 4]]) as usize;
            assert!(at + 5 + len <= bytes.len(), "a record is cut at {at}");
            out.push((bytes[at], len));
            at += 5 + len;
        }
        out
    }

    /// Frames reach the network whole (issue #203): the frames queued together are one write to
    /// the transport and one TLS record (a record holds up to 16 KiB of plaintext, RFC 8446
    /// 5.1), never one record or one write per header and body. A frame is encoded into one
    /// buffer (`encode`), so its header and body cannot be separated by a writer; this counts
    /// what reaches the transport: a writer that split a frame or wrote each frame of a batch on
    /// its own fails the counts.
    #[tokio::test]
    async fn frames_queued_together_are_one_transport_write_and_one_tls_record() {
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        let server_cfg = crate::tls_config(cert.cert.pem().as_bytes(), cert.signing_key.serialize_pem().as_bytes()).unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert.cert.der().clone()).unwrap();
        let client_cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let (c, s) = tokio::io::duplex(1 << 20);
        let log = Arc::new(std::sync::Mutex::new((vec![], vec![])));
        let acceptor = tokio_rustls::TlsAcceptor::from(server_cfg);
        let connector = tokio_rustls::TlsConnector::from(Arc::new(client_cfg));
        let (server, client) = tokio::join!(acceptor.accept(Tap { inner: s, log: log.clone() }), connector.connect("localhost".try_into().unwrap(), c));
        let (mut client, mut server) = (client.unwrap(), server.unwrap());
        // TLS 1.3 sends the server's last handshake flight with the handshake; what the server
        // writes from here on is application data.
        let mark = |log: &Arc<std::sync::Mutex<(Vec<usize>, Vec<u8>)>>| {
            let mut l = log.lock().unwrap();
            let r = (l.0.len(), l.1.len());
            l.0.clear();
            l.1.clear();
            r
        };
        mark(&log);
        // Three frames queued together: 4 + 7 + 3000 body bytes.
        let mut out = Outbox::default();
        let mut sent = vec![];
        for (i, n) in [4usize, 7, 3000].into_iter().enumerate() {
            let f = frame(op::PONG, i as u32 + 1, &vec![i as u8; n]);
            out.push(&f);
            sent.extend_from_slice(&f);
        }
        out.drain(&mut server).await.unwrap();
        let (writes, _) = mark(&log);
        assert_eq!(writes, 1, "one write to the transport for the three frames");
        // The record bytes are checked on a second batch (the mark cleared the first).
        for (i, n) in [4usize, 7, 3000].into_iter().enumerate() {
            out.push(&frame(op::PONG, i as u32 + 1, &vec![i as u8; n]));
        }
        out.drain(&mut server).await.unwrap();
        let bytes = log.lock().unwrap().1.clone();
        // TLS 1.3 (RFC 8446 5.2): the record holds the plaintext, one content-type byte and a 16-byte tag.
        assert_eq!(tls_records(&bytes), vec![(23, sent.len() + 1 + 16)], "one application-data record");
        // A frame of 40 000 bytes is plaintext of 16 384 bytes per record: three records.
        mark(&log);
        let big = frame(op::PONG, 9, &vec![1u8; 40_000]);
        out.push(&big);
        out.drain(&mut server).await.unwrap();
        let bytes = log.lock().unwrap().1.clone();
        assert_eq!(tls_records(&bytes).len(), 3, "40 KB of plaintext is three records of at most 16 KiB");
        // And all of it arrives, as the frames sent.
        let mut got = vec![0u8; sent.len() * 2 + big.len()];
        client.read_exact(&mut got).await.unwrap();
        assert_eq!(&got[..sent.len()], &sent[..]);
    }
}
