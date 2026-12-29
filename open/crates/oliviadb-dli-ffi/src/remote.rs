// SPDX-License-Identifier: Apache-2.0
//! C ABI version 14: the client mode of the library (spec/dli-programs.md, section 2). A system
//! bound to a DL/I server sends its programs' calls over the native protocol's DL/I frames
//! (section 3): TLS on TCP (`host:port`, ALPN `oliviadb/1`) or a Unix socket (`unix:/path`).
//! The library keeps a copy of the server's library in a system of its own in memory (the
//! "shadow"), for what the C ABI works out in the host: PCB counts and mask lengths, the
//! lengths of areas given by address only, the AIB's PCB names. Nothing is stored locally.

// rustls 0.23.48 deprecates the ring provider constructor (no post-quantum key exchange); the
// ring provider is chosen on purpose, so the warning is allowed in this file.
#![allow(deprecated)]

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
    pub const DLI_CALL_C: u8 = 0x47;
    pub const DLI_RESULT_C: u8 = 0x48;
    pub const DLI_CALL_AHEAD_C: u8 = 0x49;
    pub const DLI_RESULTS_C: u8 = 0x4A;
    pub const DLI_CALL_GROUP: u8 = 0x41;
    pub const DLI_GROUP_RESULT: u8 = 0x42;
    pub const DLI_CALL_GROUP_SYNC: u8 = 0x43;
    pub const DLI_GROUP_SYNC_RESULT: u8 = 0x44;
    pub const DLI_CALL_READS: u8 = 0x45;
    pub const DLI_READS_RESULT: u8 = 0x46;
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
    /// `record_prefetch` (`OLIVIADB_DLI_RECORD_PREFETCH=0` turns it off): after a GU on a
    /// PCB where the program was seen to read the segment's dependents at once, ask the
    /// server for the whole database record in the GU's answer (spec/dli-programs.md 3.6).
    /// `None`: on.
    pub record_prefetch: Option<bool>,
    /// `pattern` (`OLIVIADB_DLI_PATTERN=0` turns it off): learn the shape of the retrieval
    /// calls a program repeats on a PCB and send it with the first call of a repetition, so
    /// the server runs the rest ahead (spec/dli-programs.md 3.6, "Patterns"). `None`: on.
    pub pattern: Option<bool>,
    /// `compact` (`OLIVIADB_DLI_COMPACT=0` turns it off): ask for the compact call frames
    /// (spec/dli-programs.md 3.9): a call's PCB mask and areas go as the bytes that differ from
    /// the program's last call on the PCB. `None`: on, except on a Unix socket and on a loopback
    /// address, where the bytes it saves cost nothing and the work of finding them does (see
    /// [`is_local`]); `Some(true)` asks for them there too.
    pub compact: Option<bool>,
    /// `defer_repl` (`OLIVIADB_DLI_DEFER_REPL=1`): a REPL right after a successful GHU, GHN or
    /// GHNP answers blank at once and is sent with the program's next call (docs/integration.md,
    /// "Deferred REPL"). Off by default: the REPL's own status then comes with a later call.
    pub defer_repl: bool,
    /// How long the open waits for the server's answers to HELLO and AUTH
    /// (`OLIVIADB_DLI_OPEN_TIMEOUT_MS`; `None`: [`OPEN_TIMEOUT_MS`]). A socket whose other end is not
    /// the DL/I server (the `oliviadb serve --local` socket speaks another protocol) never answers: the
    /// open then fails with the reason instead of waiting for ever.
    pub open_timeout_ms: Option<u64>,
    /// `schedule_timeout_ms` (`OLIVIADB_DLI_SCHEDULE_TIMEOUT_MS`): how long a schedule waits for a
    /// connection when the server's connection limit is reached (spec/dli-programs.md 2,
    /// "Programs and connections"). `None`: until one is free.
    pub schedule_timeout_ms: Option<u64>,
}

/// The default of [`Settings::open_timeout_ms`].
pub const OPEN_TIMEOUT_MS: u64 = 10_000;

/// Options of HELLO and READY: (name, value).
type Options = Vec<(Vec<u8>, Vec<u8>)>;

/// The read-ahead a client asks for unless told otherwise.
pub const READ_AHEAD: u16 = 1024;

/// DLI_SETTLE's and DLI_CALL_AHEAD's `served` when every result of the last read-ahead was
/// given to the program (or there was none).
pub const ALL_SERVED: u16 = 0xFFFF;

impl Settings {
    /// From the environment; `None` when `OLIVIADB_DLI_SERVER` is not set.
    pub fn from_env() -> Option<Settings> {
        let address = std::env::var("OLIVIADB_DLI_SERVER").ok().filter(|x| !x.is_empty())?;
        Some(Settings::env_for(address, &|k| std::env::var(k).ok()))
    }

    /// The settings of the `OLIVIADB_DLI_*` variables for `address` (the variable naming the
    /// server itself is not read).
    fn env_for(address: String, get: &dyn Fn(&str) -> Option<String>) -> Settings {
        let v = |k: &str| get(k).filter(|x| !x.is_empty());
        Settings {
            address,
            key: v("OLIVIADB_DLI_KEY"),
            key_file: v("OLIVIADB_DLI_KEY_FILE"),
            ca_file: v("OLIVIADB_DLI_CA_FILE"),
            server_name: v("OLIVIADB_DLI_SERVER_NAME"),
            store: v("OLIVIADB_DLI_STORE"),
            read_ahead: v("OLIVIADB_DLI_READ_AHEAD").and_then(|x| x.parse().ok()),
            record_prefetch: v("OLIVIADB_DLI_RECORD_PREFETCH").map(|x| !matches!(x.as_str(), "0" | "off" | "false" | "no")),
            compact: v("OLIVIADB_DLI_COMPACT").map(|x| !matches!(x.as_str(), "0" | "off" | "false" | "no")),
            pattern: v("OLIVIADB_DLI_PATTERN").map(|x| !matches!(x.as_str(), "0" | "off" | "false" | "no")),
            defer_repl: v("OLIVIADB_DLI_DEFER_REPL").is_some_and(|x| matches!(x.as_str(), "1" | "true" | "yes")),
            open_timeout_ms: v("OLIVIADB_DLI_OPEN_TIMEOUT_MS").and_then(|x| x.parse().ok()).filter(|n| *n > 0),
            schedule_timeout_ms: v("OLIVIADB_DLI_SCHEDULE_TIMEOUT_MS").and_then(|x| x.parse().ok()).filter(|n| *n > 0),
        }
    }

    /// `address` with the options of a JSON object (`key`, `key_file`, `ca_file`,
    /// `server_name`, `store`, `read_ahead`, `record_prefetch`, `pattern`, `compact`, `defer_repl`), and for every setting the options do not give, the `OLIVIADB_DLI_*` variable (an option wins over
    /// the environment; `key` and `key_file` replace both credential variables).
    pub fn with_options(address: &str, options: Option<&str>) -> Result<Settings, String> {
        Settings::with_options_in(address, options, &|k| std::env::var(k).ok())
    }

    /// [`Settings::with_options`] with the variables read through `get`.
    fn with_options_in(address: &str, options: Option<&str>, get: &dyn Fn(&str) -> Option<String>) -> Result<Settings, String> {
        let mut s = Settings::env_for(address.to_string(), get);
        let Some(options) = options else { return Ok(s) };
        let j = Json::parse(options).map_err(|e| format!("options: {e}"))?;
        let Json::Obj(m) = &j else { return Err("options: a JSON object".into()) };
        if m.iter().any(|(k, _)| k == "key" || k == "key_file") {
            s.key = None;
            s.key_file = None;
        }
        for (k, v) in m {
            let t = v.as_str().map(String::from).ok_or_else(|| format!("options.{k}: a string"))?;
            match k.as_str() {
                "key" => s.key = Some(t),
                "key_file" => s.key_file = Some(t),
                "ca_file" => s.ca_file = Some(t),
                "server_name" => s.server_name = Some(t),
                "store" => s.store = Some(t),
                "schedule_timeout_ms" => s.schedule_timeout_ms = Some(t.parse().map_err(|_| format!("options.schedule_timeout_ms: milliseconds, not {t:?}"))?),
                "record_prefetch" => s.record_prefetch = Some(!matches!(t.as_str(), "0" | "off" | "false" | "no")),
                "compact" => s.compact = Some(!matches!(t.as_str(), "0" | "off" | "false" | "no")),
                "pattern" => s.pattern = Some(!matches!(t.as_str(), "0" | "off" | "false" | "no")),
                "defer_repl" => s.defer_repl = matches!(t.as_str(), "1" | "true" | "yes"),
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
    /// READY echoed `dli_online=1`: the server takes the schedule option `online`.
    online: bool,
    call_group: bool,
    /// READY echoed `dli_call_group=2`: a group may end with a commit point.
    group_sync: bool,
    /// READY echoed `dli_call_reads=1`: independent reads over distinct PCBs in one request.
    call_reads: bool,
    /// READY echoed `dli_pattern=1`: DLI_CALL_AHEAD may carry a call pattern.
    pattern: bool,
    /// READY echoed `dli_compact=1`: compact call frames (spec 3.9).
    compact: bool,
    /// What both ends hold of each program's PCB for them.
    shadows: std::collections::HashMap<(u32, u16), oliviadb_dli::compact::Shadow>,
    max_frame: u32,
    /// Shuts the socket down from another thread (ends a read in progress).
    close: Box<dyn Fn() + Send + Sync>,
}

impl Conn {
    /// A connection of `session`; `control` for its control connection (no read-ahead asked).
    fn open(set: &Settings, session: &str, control: bool) -> Result<Conn, String> {
        #[cfg(unix)]
        let mut timed: Option<std::os::unix::net::UnixStream> = None;
        let (s, close): (Box<dyn Io>, Box<dyn Fn() + Send + Sync>) = if let Some(path) = set.address.strip_prefix("unix:") {
            #[cfg(unix)]
            {
                let u = std::os::unix::net::UnixStream::connect(path).map_err(|e| format!("{path}: {e}"))?;
                let _ = u.set_read_timeout(Some(std::time::Duration::from_millis(set.open_timeout_ms.unwrap_or(OPEN_TIMEOUT_MS))));
                let c = u.try_clone().map_err(|e| format!("{path}: {e}"))?;
                timed = Some(u.try_clone().map_err(|e| format!("{path}: {e}"))?);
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
        let mut c = Conn {
            s,
            stream: 1,
            read_ahead: 0,
            online: false,
            call_group: false,
            group_sync: false,
            call_reads: false,
            pattern: false,
            compact: false,
            shadows: Default::default(),
            max_frame: 0,
            close,
        };
        let ahead = if control { 0 } else { set.read_ahead.unwrap_or(READ_AHEAD) };
        let mut b = 1u16.to_be_bytes().to_vec();
        b.extend_from_slice(&1u16.to_be_bytes());
        let want_pattern = !control && ahead > 0 && set.pattern.unwrap_or(true);
        let want_compact = !control && set.compact.unwrap_or_else(|| !is_local(&set.address));
        put_varint(&mut b, 1 + u64::from(want_compact) + 3 * u64::from(!control) + u64::from(ahead > 0) + u64::from(want_pattern));
        put_lp(&mut b, b"dli_session");
        put_lp(&mut b, session.as_bytes());
        if !control {
            put_lp(&mut b, b"dli_call_group");
            put_lp(&mut b, b"2");
            put_lp(&mut b, b"dli_call_reads");
            put_lp(&mut b, b"1");
            put_lp(&mut b, b"dli_online");
            put_lp(&mut b, b"1");
        }
        if ahead > 0 {
            put_lp(&mut b, b"dli_read_ahead");
            put_lp(&mut b, ahead.to_string().as_bytes());
        }
        if want_compact {
            put_lp(&mut b, b"dli_compact");
            put_lp(&mut b, b"1");
        }
        if want_pattern {
            put_lp(&mut b, b"dli_pattern");
            put_lp(&mut b, b"1");
        }
        match c.ask(op::HELLO, &b) {
            Ok((op::READY, body)) => {
                // version, server, max_frame, then the options the server chose.
                let mut r = Rd::new(&body);
                let opts = (|| -> Result<Options, ()> {
                    r.u16()?;
                    r.lp()?;
                    c.max_frame = r.u32()?;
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
                c.call_group = opts.iter().any(|(k, v)| k == b"dli_call_group" && (v == b"1" || v == b"2"));
                c.group_sync = opts.iter().any(|(k, v)| k == b"dli_call_group" && v == b"2");
                c.call_reads = opts.iter().any(|(k, v)| k == b"dli_call_reads" && v == b"1");
                c.online = opts.iter().any(|(k, v)| k == b"dli_online" && v == b"1");
                c.compact = want_compact && opts.iter().any(|(k, v)| k == b"dli_compact" && v == b"1");
                c.pattern = want_pattern && c.read_ahead > 0 && opts.iter().any(|(k, v)| k == b"dli_pattern" && v == b"1");
            }
            Ok((_, body)) => return Err(format!("HELLO: {}", problem(&body))),
            Err(Fail::Lost(t)) if t.contains("no answer") => {
                return Err(format!(
                    "HELLO: {t}; {} is not a DL/I server's client address (the `oliviadb serve --local` socket serves the library's local call path, not client mode: connect to the server's `--listen` address)",
                    set.address
                ));
            }
            Err(f) => return Err(format!("HELLO: {}", f.text())),
        }
        let mut b = vec![];
        put_lp(&mut b, b"token");
        put_lp(&mut b, set.credential()?.as_bytes());
        match c.ask(op::AUTH, &b) {
            Ok((op::AUTH_OK, _)) => {
                // The open is done: a call may take as long as the server needs.
                #[cfg(unix)]
                if let Some(u) = &timed {
                    let _ = u.set_read_timeout(None);
                }
                Ok(c)
            }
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
    if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) {
        return Fail::Lost("no answer from the DL/I server in the time allowed for the open (OLIVIADB_DLI_OPEN_TIMEOUT_MS)".into());
    }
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

/// How many results were given, the read-ahead left open.
pub fn ahead_given(st: &AheadState) -> u16 {
    (st.load(std::sync::atomic::Ordering::SeqCst) & 0xFFFF) as u16
}

/// Whether the read-ahead is closed (taken back by the server).
pub fn ahead_closed(st: &AheadState) -> bool {
    st.load(std::sync::atomic::Ordering::SeqCst) & CLOSED != 0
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

/// Whether `address` (`unix:/path` or `host:port`) is on this host: a Unix socket, `localhost`, or
/// a loopback IP address. Compact call frames (spec/dli-programs.md 3.9) save bytes, and on such a
/// connection a byte costs next to nothing, while finding the differing bytes of every call cost
/// 11,000 to 13,000 instructions on each side of a GU (issue 625: a GU over a Unix socket ran
/// 7 to 33 % slower than in 0.5.5), so a connection like that does not ask for them unless
/// `compact` says so.
pub fn is_local(address: &str) -> bool {
    if address.starts_with("unix:") {
        return true;
    }
    let Some((host, _)) = address.rsplit_once(':') else { return false };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|a| a.is_loopback())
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
    watcher: WatcherSlot,
    /// The commit point the request in hand asked for.
    asked: Option<Asked>,
}

/// A program's control connection, kept outside the connection's lock: the handle may close it
/// to free a connection while a call of the program waits.
type WatcherSlot = Arc<std::sync::Mutex<Option<Watcher>>>;

/// A commit point as a request asked for it.
struct Asked {
    seq: u64,
    /// The connection was still open: the server may have it.
    sent: bool,
    refused: bool,
    unknown: bool,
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
    /// A connection with a session of its own, the server's library not asked for; `ahead`
    /// false: without the control connection, so without read-ahead.
    fn open(set: Settings, ahead: bool) -> Result<Remote, String> {
        let session = session_id();
        let conn = Conn::open(&set, &session, false)?;
        let mut r = Remote {
            set,
            session,
            conn: Some(conn),
            seq: 0,
            members: vec![],
            served: Default::default(),
            states: Arc::default(),
            watcher: Arc::default(),
            asked: None,
        };
        if ahead {
            r.watch();
        } else if let Some(c) = r.conn.as_mut() {
            c.read_ahead = 0;
        }
        Ok(r)
    }

    pub fn connect(set: Settings) -> Result<Remote, String> {
        let mut r = Remote::open(set, true)?;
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

    /// Whether the server takes the schedule option `online`.
    fn takes_online(&self) -> bool {
        self.conn.as_ref().is_some_and(|c| c.online)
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
        let mut slot = self.watcher.lock().unwrap_or_else(|e| e.into_inner());
        if self.conn.as_ref().is_none_or(|c| c.read_ahead == 0) || slot.is_some() {
            return;
        }
        match watcher(&self.set, &self.session, self.states.clone()) {
            Ok(w) => *slot = Some(w),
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
            Ok((op::ERROR, b)) => {
                let why = problem(&b);
                if let Some(x) = self.asked.as_mut() {
                    x.unknown = why.starts_with("outcome unknown");
                    x.refused = !x.unknown;
                }
                Err(Fail::Refused(why))
            }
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
        if self.compact() {
            let body = self.compact_call(false, prog, pcb, func, seq, mask, areas, &[])?;
            return parse_result(&body);
        }
        let b = call_body(prog, pcb, func, seq, mask, areas);
        let body = self.expect(op::DLI_CALL, &b, op::DLI_RESULT)?;
        parse_result(&body)
    }

    /// Whether the connection takes compact call frames (spec/dli-programs.md 3.9).
    fn compact(&self) -> bool {
        self.conn.as_ref().is_some_and(|c| c.compact)
    }

    /// A DLI_CALL_AHEAD with `tail` after the areas; the standard DLI_RESULTS body of the answer.
    #[allow(clippy::too_many_arguments)]
    fn ahead_call(&mut self, prog: u32, pcb: u16, func: &[u8], seq: u64, mask: &[u8], areas: &[&[u8]], tail: &[u8]) -> Result<Vec<u8>, Fail> {
        if self.compact() {
            return self.compact_call(true, prog, pcb, func, seq, mask, areas, tail);
        }
        let mut b = call_body(prog, pcb, func, seq, mask, areas);
        b.extend_from_slice(tail);
        self.expect(op::DLI_CALL_AHEAD, &b, op::DLI_RESULTS)
    }

    /// A compact call (spec 3.9): the mask and areas as the bytes that differ from the PCB's
    /// shadow; the answer expanded to the standard DLI_RESULT (`ahead` false) or DLI_RESULTS
    /// body, and the shadow replaced. A refused or lost call leaves the shadow as it was.
    #[allow(clippy::too_many_arguments)]
    fn compact_call(&mut self, ahead: bool, prog: u32, pcb: u16, func: &[u8], seq: u64, mask: &[u8], areas: &[&[u8]], tail: &[u8]) -> Result<Vec<u8>, Fail> {
        use oliviadb_dli::compact;
        let mut f = [b' '; 4];
        f[..func.len().min(4)].copy_from_slice(&func[..func.len().min(4)]);
        let mut b = vec![];
        let max = {
            let c = self.conn.as_ref().ok_or_else(|| Fail::Lost("the connection to the DL/I server ended earlier".into()))?;
            compact::put_call_parts(&mut b, prog, pcb, f, seq, mask, areas, c.shadows.get(&(prog, pcb)));
            c.max_frame as usize
        };
        b.extend_from_slice(tail);
        let (o, a) = if ahead { (op::DLI_CALL_AHEAD_C, op::DLI_RESULTS_C) } else { (op::DLI_CALL_C, op::DLI_RESULT_C) };
        let body = self.expect(o, &b, a)?;
        let base = (mask, areas);
        let bad = |e: compact::Bad| Fail::Refused(e.to_string());
        let (std, shadow) =
            if ahead { compact::expand_results(&body, base, max.max(1 << 20)) } else { compact::expand_result(&body, base, max.max(1 << 20)) }.map_err(bad)?;
        if let Some(c) = self.conn.as_mut() {
            c.shadows.insert((prog, pcb), shadow);
        }
        Ok(std)
    }

    /// The most calls the server runs ahead of a GN or GNP (0: it does not).
    pub fn read_ahead(&self) -> u16 {
        self.conn.as_ref().map_or(0, |c| c.read_ahead)
    }

    /// Whether the server takes call patterns with a DLI_CALL_AHEAD.
    pub fn pattern(&self) -> bool {
        self.conn.as_ref().is_some_and(|c| c.pattern)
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
        pattern: Option<(bool, &[u8])>,
    ) -> Result<(Result_, Vec<Result_>), Fail> {
        let served = self.served.remove(&prog).unwrap_or(ALL_SERVED);
        let mut t = served.to_be_bytes().to_vec();
        t.extend_from_slice(&ahead.to_be_bytes());
        if let Some((new, bytes)) = pattern {
            // The call pattern (`Pattern::encode`): whether it is new to the server, and its bytes.
            t.push(u8::from(new));
            put_lp(&mut t, bytes);
        }
        let body = self.ahead_call(prog, pcb, func, seq, mask, areas, &t)?;
        let bad = |_| Fail::Refused("a malformed DLI_RESULTS".into());
        let mut r = Rd::new(&body);
        let first = parse_result(r.lp().map_err(bad)?)?;
        let mut more = vec![];
        for _ in 0..r.varint().map_err(bad)? {
            more.push(parse_result(r.lp().map_err(bad)?)?);
        }
        Ok((first, more))
    }

    /// A REPL that keeps the program's read-ahead of a hold walk (spec/dli-programs.md 3.6, "A
    /// read-ahead across a REPL"): `given` results of the read-ahead were given to the program.
    /// The REPL's result, and whether the server kept the read-ahead.
    pub fn call_keep(&mut self, prog: u32, pcb: u16, func: &[u8], mask: &[u8], areas: &[&[u8]], given: u16) -> Result<(Result_, bool), Fail> {
        self.served.remove(&prog);
        let mut t = given.to_be_bytes().to_vec();
        t.extend_from_slice(&ALL_SERVED.to_be_bytes());
        let body = self.ahead_call(prog, pcb, func, 0, mask, areas, &t)?;
        let bad = |_| Fail::Refused("a malformed DLI_RESULTS".into());
        let mut r = Rd::new(&body);
        let first = parse_result(r.lp().map_err(bad)?)?;
        let none = r.varint().map_err(bad)?;
        let kept = none == 0 && r.u8().map_err(bad)? == 1;
        Ok((first, kept))
    }

    /// DLI_CALL_GROUP (spec/dli-programs.md 3.7). Never replay a group after an error.
    pub fn call_group(&mut self, prog: u32, pcb: u16, mask: &[u8], calls: &[super::GroupCall]) -> Result<Vec<Result_>, Fail> {
        self.group(prog, pcb, mask, calls, false).map(|(r, _)| r)
    }

    /// DLI_CALL_GROUP_SYNC (3.7, "A group that ends with a commit point"): the group and, when
    /// every member returned blank, the commit point (as [`Remote::end`] with 2 makes it).
    /// The results and whether the commit point was made. A loss is as a commit point's: ask
    /// [`Remote::outcome`], never repeat the group.
    pub fn call_group_sync(&mut self, prog: u32, pcb: u16, mask: &[u8], calls: &[super::GroupCall]) -> Result<(Vec<Result_>, bool), Fail> {
        let c = self.conn.as_ref().ok_or_else(|| Fail::Lost("not connected".into()))?;
        if !c.group_sync {
            return Err(Fail::Refused("the server did not negotiate dli_call_group=2".into()));
        }
        self.group(prog, pcb, mask, calls, true)
    }

    fn group(&mut self, prog: u32, pcb: u16, mask: &[u8], calls: &[super::GroupCall], sync: bool) -> Result<(Vec<Result_>, bool), Fail> {
        let c = self.conn.as_ref().ok_or_else(|| Fail::Lost("not connected".into()))?;
        if !c.call_group {
            return Err(Fail::Refused("the server did not negotiate dli_call_group".into()));
        }
        let max_frame = c.max_frame as usize;
        let served = self.served.get(&prog).copied().unwrap_or(ALL_SERVED);
        let mut b = prog.to_be_bytes().to_vec();
        b.extend_from_slice(&pcb.to_be_bytes());
        b.extend_from_slice(&served.to_be_bytes());
        put_lp(&mut b, mask);
        put_varint(&mut b, calls.len() as u64);
        for call in calls {
            b.extend_from_slice(&call.func);
            put_varint(&mut b, call.areas.len() as u64);
            for area in &call.areas {
                put_lp(&mut b, area);
            }
            if b.len() + 10 > max_frame {
                return Err(Fail::Refused("DLI_CALL_GROUP: request exceeds max_frame; use a smaller group".into()));
            }
        }
        let (o, answer) = if sync {
            // The commit point's number is taken only when the request is sent.
            let seq = self.next_seq();
            b.extend_from_slice(&seq.to_be_bytes());
            (op::DLI_CALL_GROUP_SYNC, op::DLI_GROUP_SYNC_RESULT)
        } else {
            (op::DLI_CALL_GROUP, op::DLI_GROUP_RESULT)
        };
        let body = self.expect(o, &b, answer)?;
        self.served.remove(&prog);
        let bad = |_| Fail::Refused("a malformed DLI_GROUP_RESULT".into());
        let mut r = Rd::new(&body);
        let count = r.varint().map_err(bad)? as usize;
        if count == 0 || count > calls.len() {
            return Err(bad(()));
        }
        let results = (0..count).map(|_| parse_result(r.lp().map_err(bad)?)).collect::<Result<Vec<_>, _>>()?;
        let committed = if sync { r.u8().map_err(bad)? == 1 } else { false };
        if let Some(x) = self.asked.as_mut() {
            x.refused = !committed;
        }
        if r.p != body.len() || (count < calls.len() && results[count - 1].rc == 0) || (committed && (count < calls.len() || results.iter().any(|x| x.rc != 0)))
        {
            return Err(bad(()));
        }
        Ok((results, committed))
    }

    /// DLI_CALL_READS (spec/dli-programs.md 3.8): independent GU/GN/GNP calls through distinct
    /// database PCBs in one request. Each member is the PCB, the function, the PCB's mask and
    /// the areas; the results come back in member order, the last one the stopping result when
    /// the program ended abnormally or the server refused a member. Retrievals change no data,
    /// but a lost connection leaves the PCBs' positions unknown: never repeat it.
    pub fn call_reads(&mut self, prog: u32, calls: &[super::ReadCall]) -> Result<Vec<Result_>, Fail> {
        let c = self.conn.as_ref().ok_or_else(|| Fail::Lost("not connected".into()))?;
        if !c.call_reads {
            return Err(Fail::Refused("the server did not negotiate dli_call_reads".into()));
        }
        let max_frame = c.max_frame as usize;
        let served = self.served.get(&prog).copied().unwrap_or(ALL_SERVED);
        let mut b = prog.to_be_bytes().to_vec();
        b.extend_from_slice(&served.to_be_bytes());
        put_varint(&mut b, calls.len() as u64);
        for call in calls {
            b.extend_from_slice(&(call.pcb as u16).to_be_bytes());
            b.extend_from_slice(&call.func);
            put_lp(&mut b, &call.mask);
            put_varint(&mut b, call.areas.len() as u64);
            for area in &call.areas {
                put_lp(&mut b, area);
            }
        }
        if b.len() + 10 > max_frame {
            return Err(Fail::Refused("DLI_CALL_READS: request exceeds max_frame; use fewer members".into()));
        }
        let body = self.expect(op::DLI_CALL_READS, &b, op::DLI_READS_RESULT)?;
        self.served.remove(&prog);
        let bad = |_| Fail::Refused("a malformed DLI_READS_RESULT".into());
        let mut r = Rd::new(&body);
        let count = r.varint().map_err(bad)? as usize;
        if count == 0 || count > calls.len() {
            return Err(bad(()));
        }
        let results = (0..count).map(|_| parse_result(r.lp().map_err(bad)?)).collect::<Result<Vec<_>, _>>()?;
        if r.p != body.len() || (count < calls.len() && results[count - 1].rc != -1 && results[count - 1].rc != -2) {
            return Err(bad(()));
        }
        Ok(results)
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
            if let Some(c) = self.conn.as_mut() {
                c.shadows.retain(|(p, _), _| *p != prog);
            }
        }
        let seq = if matches!(how, 0 | 2) { self.next_seq() } else { 0 };
        let mut b = prog.to_be_bytes().to_vec();
        b.push(how);
        b.extend_from_slice(&seq.to_be_bytes());
        match self.expect(op::DLI_END, &b, op::DLI_DONE) {
            Ok(_) => Ok(()),
            // A commit point that may or may not have happened is answered as a lost
            // connection is: the program asks for the outcome.
            Err(Fail::Refused(t)) if matches!(how, 0 | 2) && t.starts_with("outcome unknown") => Err(Fail::Lost(t)),
            Err(e) => Err(e),
        }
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
        self.asked = Some(Asked { seq: self.seq, sent: self.conn.is_some(), refused: false, unknown: false });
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

/// A connection of a system handle.
pub type Link = Arc<std::sync::Mutex<Remote>>;

/// The most connections without a program a handle keeps open for the next one.
const IDLE_LINKS: usize = 8;

/// The most commit points of ended programs a handle remembers.
const POINTS_KEPT: usize = 4096;

/// The connections of a system handle (spec/dli-programs.md 2, "Programs and connections").
/// The server answers a call that needs a lock when it grants it, so each scheduled program
/// has a connection, and a session, of its own: none waits for another's call.
pub struct Hub {
    pub set: Settings,
    pub members: Vec<Member>,
    /// Whether the server takes the schedule option `online`.
    pub takes_online: bool,
    pool: std::sync::Mutex<Pool>,
    freed: std::sync::Condvar,
    points: std::sync::Mutex<Points>,
}

#[derive(Default)]
struct Pool {
    idle: Vec<Link>,
    /// The scheduled programs (and those being scheduled).
    users: Vec<User>,
    /// The server's connection limit was reached: new connections take no control connection.
    tight: bool,
}

struct User {
    program: u64,
    thread: std::thread::ThreadId,
    link: Link,
    watcher: WatcherSlot,
}

/// What is known of a program's last commit point.
struct Point {
    session: String,
    /// The number DLI_OUTCOME is asked about; `None`: there is none to ask, nothing committed.
    seq: Option<u64>,
    /// The thread of the program's last request.
    thread: std::thread::ThreadId,
    /// Its answer was lost with the connection and has not been asked for.
    open: bool,
    /// The program asked for a commit point, or lost its connection.
    spoke: bool,
    /// The program ended normally.
    ended: bool,
    order: u64,
}

#[derive(Default)]
struct Points {
    by_program: std::collections::HashMap<u64, Point>,
    order: u64,
}

impl Points {
    fn entry(&mut self, program: u64, session: &str) -> &mut Point {
        if !self.by_program.contains_key(&program) && self.by_program.len() >= POINTS_KEPT {
            // The oldest of an ended program first; an unanswered one goes last.
            if let Some(k) = self.by_program.iter().min_by_key(|(_, p)| (p.open, !p.ended, p.order)).map(|(k, _)| *k) {
                self.by_program.remove(&k);
            }
        }
        let thread = std::thread::current().id();
        self.order += 1;
        let order = self.order;
        let p = self.by_program.entry(program).or_insert_with(|| Point {
            session: session.to_string(),
            seq: None,
            thread,
            open: false,
            spoke: false,
            ended: false,
            order,
        });
        p.thread = thread;
        p.order = order;
        p
    }

    /// The program `oliviadb_outcome` answers for, or why it cannot say which.
    fn choose(&self) -> Result<Option<u64>, String> {
        let me = std::thread::current().id();
        let spoke = || self.by_program.iter().filter(|(_, p)| p.spoke);
        let latest = |v: &mut dyn Iterator<Item = (&u64, &Point)>| v.max_by_key(|(_, p)| p.order).map(|(k, _)| *k);
        let only = |v: Vec<u64>| -> Result<Option<u64>, String> {
            match v[..] {
                [] => Ok(None),
                [one] => Ok(Some(one)),
                _ => Err(format!(
                    "{} programs have a commit point in question and the calling thread does not say which is meant: ask oliviadb_program_outcome(sys, oliviadb_program_id(prog))",
                    v.len()
                )),
            }
        };
        let open: Vec<(&u64, &Point)> = self.by_program.iter().filter(|(_, p)| p.open).collect();
        let mine: Vec<u64> = open.iter().filter(|(_, p)| p.thread == me).map(|(k, _)| **k).collect();
        if !mine.is_empty() {
            return only(mine);
        }
        if open.len() > 1 {
            return only(open.iter().map(|(k, _)| **k).collect());
        }
        if let Some(k) = latest(&mut spoke().filter(|(_, p)| p.thread == me && !p.ended)) {
            return Ok(Some(k));
        }
        if let [(k, _)] = open[..] {
            return Ok(Some(*k));
        }
        let live: Vec<u64> = spoke().filter(|(_, p)| !p.ended).map(|(k, _)| *k).collect();
        if !live.is_empty() {
            return only(live);
        }
        Ok(latest(&mut spoke()))
    }
}

/// A link held for a request of a program. When the request asked for a commit point, or
/// lost the connection, the handle notes it as the link is released.
pub struct Locked<'a> {
    remote: std::sync::MutexGuard<'a, Remote>,
    program: u64,
    hub: &'a Hub,
}

impl std::ops::Deref for Locked<'_> {
    type Target = Remote;
    fn deref(&self) -> &Remote {
        &self.remote
    }
}

impl std::ops::DerefMut for Locked<'_> {
    fn deref_mut(&mut self) -> &mut Remote {
        &mut self.remote
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        let asked = self.remote.asked.take();
        let lost = self.remote.conn.is_none();
        if asked.is_none() && !lost {
            return;
        }
        let mut points = self.hub.points.lock().unwrap_or_else(|e| e.into_inner());
        let p = points.entry(self.program, &self.remote.session);
        p.spoke = true;
        match asked {
            None => {}
            // Never sent: nothing committed. An earlier one still in question stays the answer.
            Some(a) if !a.sent => {
                if !p.open {
                    (p.seq, p.open) = (None, true);
                }
            }
            Some(a) => {
                p.seq = (!a.refused).then_some(a.seq);
                p.open = !a.refused && (lost || a.unknown);
            }
        }
    }
}

/// Whether opening a connection failed as it does at the server's connection limit (an ERROR
/// 503 after READY, or the socket closed during the opening), not for want of a server.
fn at_limit(e: &str) -> bool {
    e.contains("maximum of connections")
        || (e.starts_with("HELLO:") || e.starts_with("AUTH:")) && e.contains("ended")
        || e.contains("TLS:") && e.contains("eof")
}

impl Hub {
    /// The handle's first connection: it takes the server's library.
    pub fn connect(set: Settings) -> Result<Hub, String> {
        let mut r = Remote::connect(set.clone())?;
        let members = std::mem::take(&mut r.members);
        let takes_online = r.takes_online();
        let pool = Pool { idle: vec![Arc::new(std::sync::Mutex::new(r))], ..Pool::default() };
        Ok(Hub { set, members, takes_online, pool: std::sync::Mutex::new(pool), freed: Default::default(), points: Default::default() })
    }

    pub fn lock<'a>(&'a self, link: &'a Link, program: u64) -> Locked<'a> {
        let mut remote = link.lock().unwrap_or_else(|e| e.into_inner());
        remote.asked = None;
        Locked { remote, program, hub: self }
    }

    fn pool(&self) -> std::sync::MutexGuard<'_, Pool> {
        self.pool.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A connection for `program`: one kept (`true`), or a new one. At the server's connection
    /// limit control connections are given up first; then a thread that already has a program
    /// puts this one on that program's connection (waiting could be for itself), and any other
    /// waits for a connection to be free.
    pub fn take(&self, program: u64) -> Result<(Link, bool), String> {
        let thread = std::thread::current().id();
        let start = std::time::Instant::now();
        let user = |link: &Link, watcher: WatcherSlot| User { program, thread, link: link.clone(), watcher };
        loop {
            let (kept, tight) = {
                let mut p = self.pool();
                (p.idle.pop(), p.tight)
            };
            if let Some(l) = kept {
                let watcher = l.lock().unwrap_or_else(|e| e.into_inner()).watcher.clone();
                self.pool().users.push(user(&l, watcher));
                return Ok((l, true));
            }
            let error = match Remote::open(self.set.clone(), !tight) {
                Ok(r) => {
                    let watcher = r.watcher.clone();
                    let l = Arc::new(std::sync::Mutex::new(r));
                    self.pool().users.push(user(&l, watcher));
                    return Ok((l, false));
                }
                Err(e) if at_limit(&e) => e,
                Err(e) => return Err(format!("a connection for the program: {e}")),
            };
            let mut p = self.pool();
            p.tight = true;
            let control = p.users.iter().find_map(|u| u.watcher.lock().unwrap_or_else(|e| e.into_inner()).take());
            if let Some(w) = control {
                drop(p);
                drop(w);
                std::thread::sleep(std::time::Duration::from_millis(20));
                continue;
            }
            if let Some((link, watcher)) = p.users.iter().find(|u| u.thread == thread).map(|u| (u.link.clone(), u.watcher.clone())) {
                p.users.push(user(&link, watcher));
                return Ok((link, false));
            }
            if p.users.is_empty() {
                return Err(format!("a connection for the program: {error}"));
            }
            if self.set.schedule_timeout_ms.is_some_and(|ms| start.elapsed() >= std::time::Duration::from_millis(ms)) {
                return Err(format!("no connection for the program became free in {} ms (schedule_timeout_ms): {error}", start.elapsed().as_millis()));
            }
            // Another process may free one too, so the wait is not for this handle's alone.
            drop(self.freed.wait_timeout(p, std::time::Duration::from_millis(100)));
        }
    }

    /// The program is scheduled.
    pub fn scheduled(&self, program: u64, link: &Link) {
        let session = link.lock().unwrap_or_else(|e| e.into_inner()).session.clone();
        self.points.lock().unwrap_or_else(|e| e.into_inner()).entry(program, &session);
    }

    /// `program` has its connection no more; `ended` when it ended on the server. A connection
    /// no program is left on is kept for the next one when it is open and `ended`, else closed.
    pub fn release(&self, program: u64, ended: bool) {
        if ended && let Some(p) = self.points.lock().unwrap_or_else(|e| e.into_inner()).by_program.get_mut(&program) {
            p.ended = true;
        }
        let (link, shared) = {
            let mut p = self.pool();
            let Some(i) = p.users.iter().position(|u| u.program == program) else { return };
            let u = p.users.remove(i);
            let shared = p.users.iter().any(|x| Arc::ptr_eq(&x.link, &u.link));
            (u.link, shared)
        };
        // A shared connection is the others'. One whose program did not end is closed: the
        // server backs out what is left on it.
        if !shared && ended && link.lock().unwrap_or_else(|e| e.into_inner()).conn.is_some() {
            let mut p = self.pool();
            if p.idle.len() < IDLE_LINKS {
                p.idle.push(link);
            }
            if p.users.is_empty() {
                p.tight = false;
            }
        } else {
            drop(link);
        }
        self.freed.notify_all();
    }

    /// Whether the commit point `oliviadb_outcome` means committed: the calling thread's whose
    /// answer was lost; without one, as [`Points::choose`] says, never one program's of several.
    pub fn outcome(&self) -> Result<bool, Fail> {
        let program = self.points.lock().unwrap_or_else(|e| e.into_inner()).choose().map_err(Fail::Refused)?;
        match program {
            Some(n) => self.outcome_of(n),
            None => Ok(false),
        }
    }

    /// Whether the last commit point of `program` committed.
    pub fn outcome_of(&self, program: u64) -> Result<bool, Fail> {
        let (session, seq) = {
            let points = self.points.lock().unwrap_or_else(|e| e.into_inner());
            let p = points.by_program.get(&program).ok_or_else(|| Fail::Refused(format!("no program {program} was scheduled on this system")))?;
            (p.session.clone(), p.seq)
        };
        let committed = match seq {
            None => false,
            Some(seq) => self.ask_outcome(&session, seq)?,
        };
        if let Some(p) = self.points.lock().unwrap_or_else(|e| e.into_inner()).by_program.get_mut(&program)
            && p.seq == seq
        {
            p.open = false;
        }
        Ok(committed)
    }

    /// DLI_OUTCOME on a connection of its own with the program's session: the program's own
    /// may be in a call, or ended.
    fn ask_outcome(&self, session: &str, seq: u64) -> Result<bool, Fail> {
        let start = std::time::Instant::now();
        let limit = std::time::Duration::from_millis(self.set.open_timeout_ms.unwrap_or(OPEN_TIMEOUT_MS));
        let mut conn = loop {
            match Conn::open(&self.set, session, true) {
                Ok(c) => break c,
                Err(e) if at_limit(&e) && start.elapsed() < limit => {
                    // A connection the handle does not need now is given up for it.
                    let spare = {
                        let mut p = self.pool();
                        let w = p.users.iter().find_map(|u| u.watcher.lock().unwrap_or_else(|e| e.into_inner()).take());
                        (w, p.idle.pop())
                    };
                    drop(spare);
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(e) => return Err(Fail::Lost(e)),
            }
        };
        match conn.ask(op::DLI_OUTCOME, &seq.to_be_bytes())? {
            (op::DLI_DONE, b) => Ok(b.first() == Some(&1)),
            (op::ERROR, b) => Err(Fail::Refused(problem(&b))),
            (o, _) => Err(Fail::Refused(format!("an answer with opcode {o:#04x}"))),
        }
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// Issue 687: the `OLIVIADB_DLI_*` variables fill every setting the connect options do not
    /// give, and an option wins over its variable (docs/integration.md).
    #[test]
    fn environment_fills_what_the_options_do_not_give() {
        let env = |k: &str| match k {
            "OLIVIADB_DLI_COMPACT" => Some("1".to_string()),
            "OLIVIADB_DLI_READ_AHEAD" => Some("7".to_string()),
            "OLIVIADB_DLI_PATTERN" => Some("0".to_string()),
            "OLIVIADB_DLI_KEY" => Some("from-env".to_string()),
            "OLIVIADB_DLI_CA_FILE" => Some("ca.pem".to_string()),
            _ => None,
        };
        let s = Settings::with_options_in("unix:/s", Some(r#"{"key_file":"kf","pattern":"1"}"#), &env).unwrap();
        assert_eq!((s.compact, s.read_ahead, s.pattern), (Some(true), Some(7), Some(true)));
        assert_eq!(s.ca_file.as_deref(), Some("ca.pem"));
        // The option's credential replaces the variable's, so it is the one used.
        assert_eq!((s.key, s.key_file.as_deref()), (None, Some("kf")));
        let s = Settings::with_options_in("unix:/s", None, &env).unwrap();
        assert_eq!((s.compact, s.key.as_deref()), (Some(true), Some("from-env")));
        let s = Settings::with_options_in("unix:/s", Some(r#"{"compact":"0"}"#), &env).unwrap();
        assert_eq!((s.compact, s.key.as_deref()), (Some(false), Some("from-env")));
    }

    /// Compact frames are for connections where bytes cost something (issue 625).
    #[test]
    fn unix_sockets_and_loopback_are_local() {
        for a in ["unix:/tmp/s.sock", "127.0.0.1:7655", "localhost:7655", "LOCALHOST:7655", "[::1]:7655", "127.1.2.3:1"] {
            assert!(is_local(a), "{a}");
        }
        for a in ["db.example.com:7655", "10.0.0.5:7655", "[2001:db8::1]:7655", "noport"] {
            assert!(!is_local(a), "{a}");
        }
    }

    /// Issue 288: a socket whose other end never answers HELLO (the `oliviadb serve --local` socket
    /// speaks the library's local call path) fails the open with the reason instead of hanging.
    #[test]
    fn a_unix_socket_that_never_answers_fails_the_open_with_the_reason() {
        let path = std::env::temp_dir().join(format!("olv-ffi-silent-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let l = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let t = std::thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            std::thread::sleep(std::time::Duration::from_secs(3));
            drop(s);
        });
        let set = Settings { address: format!("unix:{}", path.display()), key: Some("k".into()), open_timeout_ms: Some(300), ..Settings::default() };
        let t0 = std::time::Instant::now();
        let e = Conn::open(&set, "s", false).err().expect("no answer is an error");
        assert!(t0.elapsed() < std::time::Duration::from_secs(2), "{:?}", t0.elapsed());
        assert!(e.contains("HELLO") && e.contains("no answer") && e.contains("--listen"), "{e}");
        let _ = t.join();
        let _ = std::fs::remove_file(&path);
    }
}
