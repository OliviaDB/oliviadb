// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! C ABI version 14: the client mode of the library (spec/dli-programs.md, section 2). A system
//! bound to a DL/I server sends its programs' calls over the native protocol's DL/I frames
//! (section 3): TLS on TCP (`host:port`, ALPN `oliviadb/1`) or a Unix socket (`unix:/path`).
//! The library keeps a copy of the server's library in a system of its own in memory (the
//! "shadow"), for what the C ABI works out in the host: PCB counts and mask lengths, the
//! lengths of areas given by address only, the AIB's PCB names. Nothing is stored locally.

use oliviadb_core::json::Json;
use std::io::{Read, Write};
use std::sync::Arc;

pub const LOST: i32 = -5;

/// The `pcb` of a DLI_CALL that is INQY through the AIB.
pub const AIB_INQY: u16 = 0xFFFF;

/// Frames (spec/native-protocol.md 2; spec/dli-programs.md 3).
pub mod op {
    pub const HELLO: u8 = 0x01;
    pub const READY: u8 = 0x02;
    pub const AUTH: u8 = 0x03;
    pub const AUTH_OK: u8 = 0x04;
    pub const ERROR: u8 = 0x14;
    pub const PING: u8 = 0x21;
    pub const PONG: u8 = 0x22;
    pub const DLI_SCHEDULE: u8 = 0x30;
    pub const DLI_SCHEDULED: u8 = 0x31;
    pub const DLI_CALL: u8 = 0x32;
    pub const DLI_RESULT: u8 = 0x33;
    pub const DLI_END: u8 = 0x34;
    pub const DLI_OUTCOME: u8 = 0x35;
    pub const DLI_DONE: u8 = 0x36;
    pub const DLI_LIBRARY: u8 = 0x37;
    pub const DLI_MEMBERS: u8 = 0x38;
    pub const DLI_LAYOUT: u8 = 0x39;
    pub const DLI_LAYOUT_NUMBER: u8 = 0x3A;
    pub const DLI_CALL_AHEAD: u8 = 0x3B;
    pub const DLI_RESULTS: u8 = 0x3C;
    pub const DLI_SETTLE: u8 = 0x3D;
    pub const DLI_WATCH: u8 = 0x3E;
    pub const DLI_TAKE_BACK: u8 = 0x3F;
}

/// Where the server is and how to reach it (`OLIVIADB_DLI_*` or `oliviadb_connect`'s options).
#[derive(Debug, Clone, Default)]
pub struct Settings {
    pub address: String,
    pub key: Option<String>,
    pub key_file: Option<String>,
    pub ca_file: Option<String>,
    pub server_name: Option<String>,
    pub store: Option<String>,
    /// The most GN/GNP calls the server may run ahead of a program (spec/dli-programs.md
    /// 3.6); 0 turns read-ahead off. `None`: the default, [`READ_AHEAD`].
    pub read_ahead: Option<u16>,
}

/// Options of HELLO and READY: (name, value).
type Options = Vec<(Vec<u8>, Vec<u8>)>;

/// The read-ahead a client asks for unless told otherwise.
pub const READ_AHEAD: u16 = 64;

/// DLI_SETTLE's and DLI_CALL_AHEAD's `served` when every result of the last read-ahead was
/// given to the program (or there was none).
pub const ALL_SERVED: u16 = 0xFFFF;

impl Settings {
    /// From the environment; `None` when `OLIVIADB_DLI_SERVER` is not set.
    pub fn from_env() -> Option<Settings> {
        let v = |k: &str| std::env::var(k).ok().filter(|x| !x.is_empty());
        Some(Settings {
            address: v("OLIVIADB_DLI_SERVER")?,
            key: v("OLIVIADB_DLI_KEY"),
            key_file: v("OLIVIADB_DLI_KEY_FILE"),
            ca_file: v("OLIVIADB_DLI_CA_FILE"),
            server_name: v("OLIVIADB_DLI_SERVER_NAME"),
            store: v("OLIVIADB_DLI_STORE"),
            read_ahead: v("OLIVIADB_DLI_READ_AHEAD").and_then(|x| x.parse().ok()),
        })
    }

    /// `address` with the options of a JSON object (`key`, `key_file`, `ca_file`,
    /// `server_name`, `store`, `read_ahead`), or with the environment's when `options` is `None`.
    pub fn with_options(address: &str, options: Option<&str>) -> Result<Settings, String> {
        let mut s = match options {
            None => {
                let mut s = Settings::from_env().unwrap_or_default();
                s.address = address.to_string();
                return Ok(s);
            }
            Some(_) => Settings { address: address.to_string(), ..Settings::default() },
        };
        let j = Json::parse(options.unwrap()).map_err(|e| format!("options: {e}"))?;
        let Json::Obj(m) = &j else { return Err("options: a JSON object".into()) };
        for (k, v) in m {
            let t = v.as_str().map(String::from).ok_or_else(|| format!("options.{k}: a string"))?;
            match k.as_str() {
                "key" => s.key = Some(t),
                "key_file" => s.key_file = Some(t),
                "ca_file" => s.ca_file = Some(t),
                "server_name" => s.server_name = Some(t),
                "store" => s.store = Some(t),
                "read_ahead" => s.read_ahead = Some(t.parse().map_err(|_| format!("options.read_ahead: 0 to 65535, not {t:?}"))?),
                o => return Err(format!("options: unknown option {o:?}")),
            }
        }
        Ok(s)
    }

    fn credential(&self) -> Result<String, String> {
        if let Some(k) = &self.key {
            return Ok(k.clone());
        }
        if let Some(f) = &self.key_file {
            return std::fs::read_to_string(f).map(|t| t.trim().to_string()).map_err(|e| format!("key file {f}: {e}"));
        }
        Err("no credential: set OLIVIADB_DLI_KEY or OLIVIADB_DLI_KEY_FILE (or key, key_file)".into())
    }
}

trait Io: Read + Write + Send {}
impl<T: Read + Write + Send> Io for T {}

/// What a request gave when it did not give an answer.
#[derive(Debug)]
pub enum Fail {
    /// The connection ended (or none is open): -5.
    Lost(String),
    /// The server refused (an ERROR frame), or the answer was malformed: -1.
    Refused(String),
}

impl Fail {
    pub fn code(&self) -> i32 {
        match self {
            Fail::Lost(_) => LOST,
            Fail::Refused(_) => -1,
        }
    }
    pub fn text(&self) -> &str {
        match self {
            Fail::Lost(t) | Fail::Refused(t) => t,
        }
    }
}

struct Conn {
    s: Box<dyn Io>,
    stream: u32,
    /// READY's `dli_read_ahead`: the most calls the server runs ahead (0: none).
    read_ahead: u16,
    /// Shuts the socket down from another thread (ends a read in progress).
    close: Box<dyn Fn() + Send + Sync>,
}

impl Conn {
    /// A connection of `session`; `control` for its control connection (no read-ahead asked).
    fn open(set: &Settings, session: &str, control: bool) -> Result<Conn, String> {
        let (s, close): (Box<dyn Io>, Box<dyn Fn() + Send + Sync>) = if let Some(path) = set.address.strip_prefix("unix:") {
            #[cfg(unix)]
            {
                let u = std::os::unix::net::UnixStream::connect(path).map_err(|e| format!("{path}: {e}"))?;
                let c = u.try_clone().map_err(|e| format!("{path}: {e}"))?;
                (Box::new(u), Box::new(move || drop(c.shutdown(std::net::Shutdown::Both))))
            }
            #[cfg(not(unix))]
            {
                let _ = path;
                return Err("unix: addresses need a Unix host".into());
            }
        } else {
            tls(set)?
        };
        let mut c = Conn { s, stream: 1, read_ahead: 0, close };
        let ahead = if control { 0 } else { set.read_ahead.unwrap_or(READ_AHEAD) };
        let mut b = 1u16.to_be_bytes().to_vec();
        b.extend_from_slice(&1u16.to_be_bytes());
        put_varint(&mut b, if ahead > 0 { 2 } else { 1 });
        put_lp(&mut b, b"dli_session");
        put_lp(&mut b, session.as_bytes());
        if ahead > 0 {
            put_lp(&mut b, b"dli_read_ahead");
            put_lp(&mut b, ahead.to_string().as_bytes());
        }
        match c.ask(op::HELLO, &b) {
            Ok((op::READY, body)) => {
                // version, server, max_frame, then the options the server chose.
                let mut r = Rd::new(&body);
                let opts = (|| -> Result<Options, ()> {
                    r.u16()?;
                    r.lp()?;
                    r.u32()?;
                    let mut o = vec![];
                    for _ in 0..r.varint()? {
                        o.push((r.lp()?.to_vec(), r.lp()?.to_vec()));
                    }
                    Ok(o)
                })()
                .unwrap_or_default();
                if let Some((_, v)) = opts.iter().find(|(k, _)| k == b"dli_read_ahead") {
                    c.read_ahead = std::str::from_utf8(v).ok().and_then(|t| t.parse::<u16>().ok()).unwrap_or(0).min(ahead);
                }
            }
            Ok((_, body)) => return Err(format!("HELLO: {}", problem(&body))),
            Err(f) => return Err(format!("HELLO: {}", f.text())),
        }
        let mut b = vec![];
        put_lp(&mut b, b"token");
        put_lp(&mut b, set.credential()?.as_bytes());
        match c.ask(op::AUTH, &b) {
            Ok((op::AUTH_OK, _)) => Ok(c),
            Ok((_, body)) => Err(format!("the server refused the credential: {}", problem(&body))),
            Err(f) => Err(format!("AUTH: {}", f.text())),
        }
    }

    fn ask(&mut self, o: u8, body: &[u8]) -> Result<(u8, Vec<u8>), Fail> {
        self.send(o, body)?;
        loop {
            let (op, stream, b) = self.read()?;
            if stream == self.stream || (op == op::ERROR && stream == 0) {
                return Ok((op, b));
            }
        }
    }

    /// A request on a new stream, not waiting for its answer.
    fn send(&mut self, o: u8, body: &[u8]) -> Result<(), Fail> {
        self.stream += 2;
        let mut f = ((6 + body.len()) as u32).to_be_bytes().to_vec();
        f.push(o);
        f.push(0);
        f.extend_from_slice(&self.stream.to_be_bytes());
        f.extend_from_slice(body);
        self.s.write_all(&f).map_err(lost)?;
        self.s.flush().map_err(lost)
    }

    /// The next frame: opcode, stream, body.
    fn read(&mut self) -> Result<(u8, u32, Vec<u8>), Fail> {
        let mut h = [0u8; 10];
        self.s.read_exact(&mut h).map_err(lost)?;
        let n = u32::from_be_bytes(h[..4].try_into().unwrap()) as usize;
        if n < 6 {
            return Err(Fail::Lost("a malformed frame from the server".into()));
        }
        let mut b = vec![0u8; n - 6];
        self.s.read_exact(&mut b).map_err(lost)?;
        Ok((h[4], u32::from_be_bytes(h[6..10].try_into().unwrap()), b))
    }
}

fn lost(e: std::io::Error) -> Fail {
    Fail::Lost(format!("the connection to the DL/I server ended: {e}"))
}

/// The state of a program's read-ahead its results are given from, shared with the control
/// connection's thread (spec/dli-programs.md 3.6): the read-ahead's number (high 32 bits),
/// whether it is closed ([`CLOSED`]: no more results given) and how many were given (low 16).
pub type AheadState = Arc<std::sync::atomic::AtomicU64>;
pub const CLOSED: u64 = 1 << 31;

/// Install read-ahead `batch`: false when the server already asked for it back (none of its
/// results may be given).
pub fn ahead_begin(st: &AheadState, batch: u32) -> bool {
    use std::sync::atomic::Ordering::SeqCst;
    let mut cur = st.load(SeqCst);
    loop {
        if (cur >> 32) as u32 == batch {
            return false;
        }
        match st.compare_exchange(cur, (batch as u64) << 32, SeqCst, SeqCst) {
            Ok(_) => return true,
            Err(x) => cur = x,
        }
    }
}

/// Count one more result given, unless the read-ahead is closed.
pub fn ahead_give(st: &AheadState) -> bool {
    use std::sync::atomic::Ordering::SeqCst;
    let mut cur = st.load(SeqCst);
    loop {
        if cur & CLOSED != 0 {
            return false;
        }
        match st.compare_exchange(cur, cur + 1, SeqCst, SeqCst) {
            Ok(_) => return true,
            Err(x) => cur = x,
        }
    }
}

/// Close the read-ahead: how many results were given.
pub fn ahead_close(st: &AheadState) -> u16 {
    (st.fetch_or(CLOSED, std::sync::atomic::Ordering::SeqCst) & 0xFFFF) as u16
}

/// The server asks for read-ahead `batch` back: close it and say how many results were given
/// (0 when its results have not arrived yet; [`ALL_SERVED`] for one already settled).
fn ahead_take_back(st: &AheadState, batch: u32) -> u16 {
    use std::sync::atomic::Ordering::SeqCst;
    let mut cur = st.load(SeqCst);
    loop {
        let b = (cur >> 32) as u32;
        let next = if b == batch {
            cur | CLOSED
        } else if b < batch {
            ((batch as u64) << 32) | CLOSED
        } else {
            return ALL_SERVED;
        };
        match st.compare_exchange(cur, next, SeqCst, SeqCst) {
            Ok(_) => return if b == batch { (cur & 0xFFFF) as u16 } else { 0 },
            Err(x) => cur = x,
        }
    }
}

/// The control connection of a session (spec/dli-programs.md 3.6): its thread answers the
/// server's DLI_TAKE_BACK at once, whatever the program is doing.
struct Watcher {
    close: Box<dyn Fn() + Send + Sync>,
    thread: Option<std::thread::JoinHandle<()>>,
}

fn watcher(set: &Settings, session: &str, states: Arc<std::sync::Mutex<std::collections::HashMap<u32, AheadState>>>) -> Result<Watcher, String> {
    let mut c = Conn::open(set, session, true)?;
    c.send(op::DLI_WATCH, &[]).map_err(|f| f.text().to_string())?;
    // The server has the control stream once it answers a PING sent after it.
    match c.ask(op::PING, b"") {
        Ok((op::PONG, _)) => {}
        Ok((_, body)) => return Err(format!("DLI_WATCH: {}", problem(&body))),
        Err(f) => return Err(f.text().to_string()),
    }
    let close = std::mem::replace(&mut c.close, Box::new(|| {}));
    let thread = std::thread::Builder::new()
        .name("oliviadb-dli-watch".into())
        .spawn(move || {
            while let Ok((o, _, b)) = c.read() {
                if o != op::DLI_TAKE_BACK || b.len() != 8 {
                    continue;
                }
                let n = u32::from_be_bytes(b[..4].try_into().unwrap());
                let batch = u32::from_be_bytes(b[4..8].try_into().unwrap());
                let st = states.lock().unwrap().entry(n).or_default().clone();
                let given = ahead_take_back(&st, batch);
                let mut a = b.clone();
                a.extend_from_slice(&given.to_be_bytes());
                if c.send(op::DLI_TAKE_BACK, &a).is_err() {
                    break;
                }
            }
            // Gone: no result is given from a read-ahead any more.
            for st in states.lock().unwrap().values() {
                ahead_close(st);
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(Watcher { close, thread: Some(thread) })
}

impl Drop for Watcher {
    fn drop(&mut self) {
        (self.close)();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The TLS connection to a `host:port` address (spec/native-protocol.md, section 1): the
/// platform's roots or a certificate authority's file, and the server name.
#[allow(clippy::type_complexity)]
fn tls(set: &Settings) -> Result<(Box<dyn Io>, Box<dyn Fn() + Send + Sync>), String> {
    let addr = &set.address;
    let host = addr.rsplit_once(':').map(|(h, _)| h.trim_start_matches('[').trim_end_matches(']')).ok_or_else(|| format!("{addr}: host:port or unix:/path"))?;
    let mut roots = rustls::RootCertStore::empty();
    match &set.ca_file {
        Some(f) => {
            let pem = std::fs::read(f).map_err(|e| format!("CA file {f}: {e}"))?;
            for c in rustls_pki_types::pem::PemObject::pem_slice_iter(&pem) {
                let c: rustls_pki_types::CertificateDer = c.map_err(|e| format!("CA file {f}: {e}"))?;
                roots.add(c).map_err(|e| format!("CA file {f}: {e}"))?;
            }
        }
        None => {
            for c in rustls_native_certs::load_native_certs().certs {
                let _ = roots.add(c);
            }
        }
    }
    let mut cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    cfg.alpn_protocols = vec![b"oliviadb/1".to_vec()];
    let name = set.server_name.clone().unwrap_or_else(|| host.to_string());
    let sn = rustls_pki_types::ServerName::try_from(name.clone()).map_err(|e| format!("server name {name}: {e}"))?;
    let conn = rustls::ClientConnection::new(Arc::new(cfg), sn).map_err(|e| e.to_string())?;
    let tcp = std::net::TcpStream::connect(addr).map_err(|e| format!("{addr}: {e}"))?;
    let _ = tcp.set_nodelay(true);
    let tc = tcp.try_clone().map_err(|e| format!("{addr}: {e}"))?;
    let mut s = rustls::StreamOwned::new(conn, tcp);
    // Complete the handshake here, so that a certificate the client refuses is the open's error.
    while s.conn.is_handshaking() {
        s.conn.complete_io(&mut s.sock).map_err(|e| format!("{addr}: TLS: {e}"))?;
    }
    Ok((Box::new(s), Box::new(move || drop(tc.shutdown(std::net::Shutdown::Both)))))
}

fn problem(body: &[u8]) -> String {
    // ERROR: status u16, problem document (lp).
    if body.len() >= 2 {
        let mut r = Rd::new(&body[2..]);
        if let Ok(p) = r.lp() {
            let t = String::from_utf8_lossy(p).to_string();
            if let Ok(j) = Json::parse(&t)
                && let Some(d) = j.get("detail").and_then(|v| v.as_str())
            {
                return format!("{} ({})", d, u16::from_be_bytes([body[0], body[1]]));
            }
            return t;
        }
    }
    "a malformed error".into()
}

/// A library member of the server.
#[derive(Debug, Clone)]
pub struct Member {
    pub psb: bool,
    pub name: String,
    pub hash: u64,
    pub source: String,
}

/// A system bound to a DL/I server.
pub struct Remote {
    pub set: Settings,
    pub session: String,
    conn: Option<Conn>,
    /// The sequence number of the last commit point asked for.
    pub seq: u64,
    pub members: Vec<Member>,
    /// Programs given only part of their last read-ahead: how many results ([`Remote::served`]).
    served: std::collections::HashMap<u32, u16>,
    /// Programs' read-ahead states, shared with the control connection's thread.
    states: Arc<std::sync::Mutex<std::collections::HashMap<u32, AheadState>>>,
    watcher: Option<Watcher>,
}

/// The answer to a DLI_CALL.
pub struct Result_ {
    pub rc: i32,
    pub abend: String,
    pub used: usize,
    pub mask: Vec<u8>,
    pub areas: Vec<(usize, Vec<u8>)>,
    pub updates: Vec<(usize, [u8; 2], String)>,
    pub error: String,
}

fn session_id() -> String {
    // 16 bytes in hexadecimal: the time, the process, a counter, mixed (unique, not secret).
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()) as u64;
    let a = t ^ ((std::process::id() as u64) << 32);
    let b = N.fetch_add(1, Ordering::Relaxed).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ t.rotate_left(17);
    format!("{a:016x}{b:016x}")
}

impl Remote {
    pub fn connect(set: Settings) -> Result<Remote, String> {
        let session = session_id();
        let conn = Conn::open(&set, &session, false)?;
        let mut r = Remote { set, session, conn: Some(conn), seq: 0, members: vec![], served: Default::default(), states: Arc::default(), watcher: None };
        r.watch();
        let mut b = vec![];
        put_lp(&mut b, r.store().as_bytes());
        let body = r.expect(op::DLI_LIBRARY, &b, op::DLI_MEMBERS).map_err(|f| f.text().to_string())?;
        let mut rd = Rd::new(&body);
        let bad = |_| "a malformed DLI_MEMBERS".to_string();
        for _ in 0..rd.varint().map_err(bad)? {
            let psb = rd.u8().map_err(bad)? == 1;
            let name = String::from_utf8_lossy(rd.lp().map_err(bad)?).to_string();
            let hash = u64::from_be_bytes(rd.take(8).map_err(bad)?.try_into().unwrap());
            let source = String::from_utf8_lossy(rd.lp().map_err(bad)?).to_string();
            r.members.push(Member { psb, name, hash, source });
        }
        Ok(r)
    }

    pub fn store(&self) -> String {
        self.set.store.clone().unwrap_or_default()
    }

    /// Connect again with the same session (after LOST).
    pub fn reconnect(&mut self) -> Result<(), String> {
        self.conn = Some(Conn::open(&self.set, &self.session, false)?);
        self.watch();
        Ok(())
    }

    /// The control connection, when the server runs calls ahead: without one, nothing is
    /// read ahead (the server could not ask for results back).
    fn watch(&mut self) {
        if self.read_ahead() == 0 || self.watcher.is_some() {
            return;
        }
        match watcher(&self.set, &self.session, self.states.clone()) {
            Ok(w) => self.watcher = Some(w),
            Err(_) => {
                if let Some(c) = self.conn.as_mut() {
                    c.read_ahead = 0;
                }
            }
        }
    }

    /// The read-ahead state of program `prog`.
    pub fn ahead_state(&self, prog: u32) -> AheadState {
        self.states.lock().unwrap().entry(prog).or_default().clone()
    }

    /// A request and its answer of the expected opcode.
    pub fn expect(&mut self, o: u8, body: &[u8], answer: u8) -> Result<Vec<u8>, Fail> {
        let Some(c) = self.conn.as_mut() else { return Err(Fail::Lost("the connection to the DL/I server ended earlier".into())) };
        match c.ask(o, body) {
            Ok((a, b)) if a == answer => Ok(b),
            Ok((op::ERROR, b)) => Err(Fail::Refused(problem(&b))),
            Ok((a, _)) => Err(Fail::Refused(format!("an answer with opcode {a:#04x}"))),
            Err(f) => {
                if matches!(f, Fail::Lost(_)) {
                    self.conn = None;
                }
                Err(f)
            }
        }
    }

    /// DLI_SCHEDULE: the program's number and its masks.
    pub fn schedule(&mut self, psb: &str, rt: u8, opts: &[(&str, &str)]) -> Result<(u32, Vec<Vec<u8>>), Fail> {
        let mut b = vec![];
        put_lp(&mut b, self.store().as_bytes());
        put_lp(&mut b, psb.as_bytes());
        b.push(rt);
        put_varint(&mut b, opts.len() as u64);
        for (k, v) in opts {
            put_lp(&mut b, k.as_bytes());
            put_lp(&mut b, v.as_bytes());
        }
        let body = self.expect(op::DLI_SCHEDULE, &b, op::DLI_SCHEDULED)?;
        let mut r = Rd::new(&body);
        let bad = |_| Fail::Refused("a malformed DLI_SCHEDULED".into());
        let n = r.u32().map_err(bad)?;
        let mut masks = vec![];
        for _ in 0..r.varint().map_err(bad)? {
            r.u8().map_err(bad)?;
            masks.push(r.lp().map_err(bad)?.to_vec());
        }
        Ok((n, masks))
    }

    pub fn call(&mut self, prog: u32, pcb: u16, func: &[u8], seq: u64, mask: &[u8], areas: &[&[u8]]) -> Result<Result_, Fail> {
        self.flush(prog)?;
        let b = call_body(prog, pcb, func, seq, mask, areas);
        let body = self.expect(op::DLI_CALL, &b, op::DLI_RESULT)?;
        parse_result(&body)
    }

    /// The most calls the server runs ahead of a GN or GNP (0: it does not).
    pub fn read_ahead(&self) -> u16 {
        self.conn.as_ref().map_or(0, |c| c.read_ahead)
    }

    /// DLI_CALL_AHEAD (spec/dli-programs.md 3.6): a call, saying how many results of the
    /// program's last read-ahead it was given ([`Remote::served`]), asking for up to `ahead`
    /// more results of the same call. The call's result and those.
    #[allow(clippy::too_many_arguments)]
    pub fn call_ahead(
        &mut self,
        prog: u32,
        pcb: u16,
        func: &[u8],
        seq: u64,
        mask: &[u8],
        areas: &[&[u8]],
        ahead: u16,
    ) -> Result<(Result_, Vec<Result_>), Fail> {
        let served = self.served.remove(&prog).unwrap_or(ALL_SERVED);
        let mut b = call_body(prog, pcb, func, seq, mask, areas);
        b.extend_from_slice(&served.to_be_bytes());
        b.extend_from_slice(&ahead.to_be_bytes());
        let body = self.expect(op::DLI_CALL_AHEAD, &b, op::DLI_RESULTS)?;
        let bad = |_| Fail::Refused("a malformed DLI_RESULTS".into());
        let mut r = Rd::new(&body);
        let first = parse_result(r.lp().map_err(bad)?)?;
        let mut more = vec![];
        for _ in 0..r.varint().map_err(bad)? {
            more.push(parse_result(r.lp().map_err(bad)?)?);
        }
        Ok((first, more))
    }

    /// The program was given only the first `given` results of its last read-ahead: the
    /// server is told with the program's next request (in DLI_CALL_AHEAD, or a DLI_SETTLE
    /// before any other).
    pub fn served(&mut self, prog: u32, given: u16) {
        self.served.insert(prog, given);
    }

    /// DLI_SETTLE for a read-ahead of `prog` the server has not been told about.
    fn flush(&mut self, prog: u32) -> Result<(), Fail> {
        let Some(given) = self.served.remove(&prog) else { return Ok(()) };
        let mut b = prog.to_be_bytes().to_vec();
        b.extend_from_slice(&given.to_be_bytes());
        self.expect(op::DLI_SETTLE, &b, op::DLI_DONE).map(|_| ())
    }
}

fn call_body(prog: u32, pcb: u16, func: &[u8], seq: u64, mask: &[u8], areas: &[&[u8]]) -> Vec<u8> {
    let mut b = prog.to_be_bytes().to_vec();
    b.extend_from_slice(&pcb.to_be_bytes());
    let mut f = [b' '; 4];
    f[..func.len().min(4)].copy_from_slice(&func[..func.len().min(4)]);
    b.extend_from_slice(&f);
    b.extend_from_slice(&seq.to_be_bytes());
    put_lp(&mut b, mask);
    put_varint(&mut b, areas.len() as u64);
    for a in areas {
        put_lp(&mut b, a);
    }
    b
}

fn parse_result(body: &[u8]) -> Result<Result_, Fail> {
    {
        let bad = |_| Fail::Refused("a malformed DLI_RESULT".into());
        let mut r = Rd::new(body);
        let rc = r.u32().map_err(bad)? as i32;
        let abend = String::from_utf8_lossy(r.lp().map_err(bad)?).to_string();
        let used = r.varint().map_err(bad)? as usize;
        let mask = r.lp().map_err(bad)?.to_vec();
        let mut areas = vec![];
        for _ in 0..r.varint().map_err(bad)? {
            let i = r.varint().map_err(bad)? as usize;
            areas.push((i, r.lp().map_err(bad)?.to_vec()));
        }
        let mut updates = vec![];
        for _ in 0..r.varint().map_err(bad)? {
            let pcb = r.u16().map_err(bad)? as usize;
            let st: [u8; 2] = r.take(2).map_err(bad)?.try_into().unwrap();
            let seg = String::from_utf8_lossy(r.lp().map_err(bad)?).to_string();
            updates.push((pcb, st, seg));
        }
        let error = String::from_utf8_lossy(r.lp().map_err(bad)?).to_string();
        Ok(Result_ { rc, abend, used, mask, areas, updates, error })
    }
}

impl Remote {
    /// DLI_END: `how` 0 normal end, 1 abnormal end, 2 commit point, 3 backout; the commit
    /// points (0, 2) take the session's next sequence number.
    pub fn end(&mut self, prog: u32, how: u8) -> Result<(), Fail> {
        if how == 1 {
            // An abnormal end backs the program out; where it was does not matter.
            self.served.remove(&prog);
        } else {
            self.flush(prog)?;
        }
        if how <= 1 {
            self.states.lock().unwrap().remove(&prog);
        }
        let seq = if matches!(how, 0 | 2) { self.next_seq() } else { 0 };
        let mut b = prog.to_be_bytes().to_vec();
        b.push(how);
        b.extend_from_slice(&seq.to_be_bytes());
        self.expect(op::DLI_END, &b, op::DLI_DONE).map(|_| ())
    }

    /// DLI_LAYOUT: a call site's layout for the next call of `prog` through `pcb`; its local
    /// number in the server's registry.
    pub fn layout(&mut self, prog: u32, pcb: u16, variant: i32, json: &str) -> Result<u32, Fail> {
        self.flush(prog)?;
        let mut b = prog.to_be_bytes().to_vec();
        b.extend_from_slice(&pcb.to_be_bytes());
        b.extend_from_slice(&variant.to_be_bytes());
        put_lp(&mut b, json.as_bytes());
        let a = self.expect(op::DLI_LAYOUT, &b, op::DLI_LAYOUT_NUMBER)?;
        a.get(..4).map(|x| u32::from_be_bytes(x.try_into().unwrap())).ok_or_else(|| Fail::Refused("DLI_LAYOUT_NUMBER without a number".into()))
    }

    pub fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    /// After LOST: connect again with the same session and ask whether the last commit point
    /// asked for committed.
    pub fn outcome(&mut self) -> Result<bool, Fail> {
        if self.conn.is_none() {
            self.reconnect().map_err(Fail::Lost)?;
        }
        let body = self.expect(op::DLI_OUTCOME, &self.seq.to_be_bytes(), op::DLI_DONE)?;
        Ok(body.first() == Some(&1))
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

struct Rd<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> Rd<'a> {
    fn new(b: &'a [u8]) -> Rd<'a> {
        Rd { b, p: 0 }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], ()> {
        let s = self.b.get(self.p..self.p.checked_add(n).ok_or(())?).ok_or(())?;
        self.p += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, ()> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, ()> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, ()> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn varint(&mut self) -> Result<u64, ()> {
        let mut v = 0u64;
        for i in 0..10 {
            let x = self.u8()?;
            v |= ((x & 0x7F) as u64) << (7 * i);
            if x & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(())
    }
    fn lp(&mut self) -> Result<&'a [u8], ()> {
        let n = self.varint()? as usize;
        self.take(n)
    }
}
