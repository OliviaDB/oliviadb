// SPDX-License-Identifier: Apache-2.0
//! The SQL server: a listener for the PostgreSQL wire protocol, one thread per
//! connection, at most [`ConnLimits::max_connections`] of them. Each user authenticates with SCRAM-SHA-256 (optionally over TLS) and gets
//! a session under the agent PSB configured for it, with its user attributes (ROWS) and
//! limits.
//!
//! The server serves only while its node should: [`Serving`] tells, at the start of a
//! session, before every statement and again after a read (before its rows leave). On a primary that has a standby the answer is
//! no (reports belong on the standby); a single node and a standby serve, and so does a
//! primary whose standby is gone (after a failover) until a standby is back.

// rustls 0.23.48 deprecates the ring provider constructor (no post-quantum key exchange); the
// ring provider is chosen on purpose, so the warning is allowed in this file.
#![allow(deprecated)]

use crate::exec::{Limits, NodeInfo, Outcome, ResultSet, Session, code_of};
use crate::sql::{self, Stmt};
use crate::value::{SqlType, Val, param_binary};
use crate::wire::{self, Body, Out, Scram, Stream, Verifier};
use oliviadb_core::waiting::{Arrival, Closer};
use oliviadb_dli_view::agentpsb::AgentPsb;
use oliviadb_dli_view::replica::ReplicaSource;
use oliviadb_memory::text::TextMasker;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The server version reported to clients: the PostgreSQL release whose protocol and
/// catalog queries the projection answers.
pub const SERVER_VERSION: &str = "16.0";

/// Whether this node serves SQL now: `Err` names why not (and where to go).
/// Asked before each statement runs, with whether it may write: `Err(why)` refuses it (SQLSTATE
/// 57P03, the statement was not run), `Ok(token)` is held until the statement has ended. The
/// embedding server counts statements in work by it, to wait for them when it shuts down.
pub type Guard = Arc<dyn Fn(bool) -> Result<Box<dyn std::any::Any + Send>, String> + Send + Sync>;

pub type Serving = Arc<dyn Fn() -> Result<NodeInfo, String> + Send + Sync>;

/// A single node: always serves.
pub fn single() -> Serving {
    Arc::new(|| Ok(NodeInfo { role: "single".into() }))
}

#[derive(Clone)]
pub struct User {
    pub verifier: Verifier,
    pub psb: AgentPsb,
    pub attrs: HashMap<String, String>,
    pub limits: Limits,
    pub profile: bool,
}

/// What the audit hook of a [`Server`] is told: a login (`kind` "login", `statement` empty) or
/// a statement (`kind` "statement", `statement` its verb such as `SELECT`, `tables` the tables
/// it names), and how it ended (`status`: `ok`, or the SQLSTATE of the error). The text of a
/// statement and its parameters are never given: they can hold personal data.
#[derive(Debug, Clone)]
pub struct AuditEvent {
    pub kind: &'static str,
    pub user: String,
    pub peer: Option<String>,
    pub statement: String,
    pub tables: Vec<String>,
    pub status: String,
}

pub type AuditHook = Arc<dyn Fn(&AuditEvent) + Send + Sync>;

/// The verb and the tables of a statement, for the audit hook.
fn describe_stmt(st: &Stmt) -> (String, Vec<String>) {
    fn from(sel: &sql::Select, out: &mut Vec<String>) {
        for f in &sel.from {
            match &f.sub {
                Some(q) => from(q, out),
                None => out.push(match &f.schema {
                    Some(s) => format!("{s}.{}", f.name),
                    None => f.name.clone(),
                }),
            }
        }
    }
    let tn = |schema: &Option<String>, name: &String| match schema {
        Some(s) => format!("{s}.{name}"),
        None => name.clone(),
    };
    let mut t = vec![];
    let verb = match st {
        Stmt::Select(s) => {
            from(s, &mut t);
            "SELECT"
        }
        Stmt::Explain { select, .. } => {
            from(select, &mut t);
            "EXPLAIN"
        }
        Stmt::Insert(i) => {
            t.push(tn(&i.schema, &i.name));
            "INSERT"
        }
        Stmt::Update(u) => {
            t.push(tn(&u.schema, &u.name));
            "UPDATE"
        }
        Stmt::Delete(d) => {
            t.push(tn(&d.schema, &d.name));
            "DELETE"
        }
        Stmt::Set(..) | Stmt::SetLocal(..) => "SET",
        Stmt::Reset(_) => "RESET",
        Stmt::Show(_) => "SHOW",
        Stmt::BeginAs(_) => "BEGIN",
        Stmt::Chain(true) => "COMMIT",
        Stmt::Chain(false) => "ROLLBACK",
        Stmt::Savepoint { tag, .. } => tag,
        Stmt::Commit => "COMMIT",
        Stmt::Rollback => "ROLLBACK",
        Stmt::Ignored(_) => "OTHER",
        Stmt::DiscardAll => "DISCARD ALL",
        Stmt::Empty => "",
    };
    t.sort();
    t.dedup();
    (verb.to_string(), t)
}

pub struct Server {
    /// Told of every login (also a refused one) and every statement run.
    pub audit: Option<AuditHook>,
    /// The users and what their sessions read.
    pub provider: Arc<dyn crate::data::Provider>,
    pub tls: Option<Arc<rustls::ServerConfig>>,
    /// Refuse a connection that has not negotiated TLS (the `hostssl` of `pg_hba.conf`:
    /// PostgreSQL 16 documentation, 21.1 "The pg_hba.conf File",
    /// <https://www.postgresql.org/docs/16/auth-pg-hba-conf.html>). Only with `tls`.
    pub require_tls: bool,
    pub serving: Serving,
    /// Counts the statements in work and refuses new ones once the server shuts down.
    pub guard: Option<Guard>,
    /// Key of TOKEN masks.
    pub key: [u8; 32],
    /// The pause after a failed login; `oliviadb-server` gives the one its other listeners share.
    pub backoff: Arc<oliviadb_core::waiting::Backoff>,
    /// The secret from which the SCRAM salt of an unknown user name is derived ([`salt_secret`]).
    pub salt_secret: [u8; 32],
    pub masker: Option<Arc<dyn TextMasker>>,
    cancels: Mutex<HashMap<i32, (i32, Arc<AtomicBool>)>>,
    next_pid: AtomicI32,
    /// Log of statements and errors on standard error.
    pub log: bool,
    pub conn: ConnLimits,
    pub observe: oliviadb_observe::Observe,
    /// Optional callback invoked once per finished query (simple query or extended execution)
    /// with `(succeeded, elapsed)`. Never carries statement text or parameters.
    pub on_query: Option<Arc<dyn Fn(bool, Duration) + Send + Sync>>,
    open: Mutex<HashMap<IpAddr, usize>>,
}

/// What a connection may hold. The defaults are PostgreSQL's (`max_connections` 100,
/// `authentication_timeout` one minute, `idle_session_timeout` off: PostgreSQL 16
/// documentation, 20.3 "Connections and Authentication",
/// <https://www.postgresql.org/docs/16/runtime-config-connection.html>, and 20.11
/// <https://www.postgresql.org/docs/16/runtime-config-client.html>).
#[derive(Clone, Debug)]
pub struct ConnLimits {
    /// Open connections; one more is answered with SQLSTATE 53300 and closed.
    pub max_connections: usize,
    /// Open connections from one client address (0: only `max_connections`).
    pub max_per_address: usize,
    /// Connections from one address that have not authenticated yet (0: no limit).
    pub max_unauthenticated_per_address: usize,
    /// From the connection to the end of authentication; a client that has not
    /// authenticated by then is disconnected, however slowly it is still sending.
    pub auth_timeout: Duration,
    /// An authenticated session that sends nothing for this long is closed (`None`: never).
    pub idle_timeout: Option<Duration>,
    /// The memory limits of statements, the process's ([`crate::meter`]): of one and of all
    /// together (`None`: the default). In effect once [`ConnLimits::apply_memory`] is called.
    pub statement_memory: Option<usize>,
    pub total_memory: Option<usize>,
}

/// The keys of the connection limits, in the configuration of `oliviadb-sql-server` and in the `sql` section of
/// `oliviadb-server`.
pub const CONNECTION_KEYS: [&str; 7] = [
    "max_connections",
    "max_connections_per_address",
    "auth_timeout_ms",
    "idle_timeout_ms",
    "statement_memory_bytes",
    "sql_memory_bytes",
    "max_unauthenticated_per_address",
];

/// The top-level keys of `oliviadb-sql-server`'s configuration besides [`CONNECTION_KEYS`].
pub const SERVER_KEYS: [&str; 11] = ["listen", "replica", "library", "databases", "tls", "require_tls", "require_tls13", "key_file", "users", "load", "apply"];

/// The keys of a user who reads data described by a DBD/PSB ([`users_from_json`]), in both configurations.
pub const PSB_USER_KEYS: [&str; 7] = ["name", "password", "psb", "attrs", "scan_rows", "timeout_ms", "profile"];

/// The keys of a configuration that [`from_config`] does not read: one text per key, naming
/// the key (never its value) and, for a user, the user's name. [`from_config_with`] prints
/// them as warnings at start (OliviaDB/oliviadb#1238); the configuration still starts in
/// 0.7.1 and is refused from 0.7.2.
pub fn unknown_config_keys(raw: &serde_json::Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(o) = raw.as_object() {
        for k in o.keys().filter(|k| !SERVER_KEYS.contains(&k.as_str()) && !CONNECTION_KEYS.contains(&k.as_str())) {
            out.push(format!("unknown key {k:?} at the top level"));
        }
    }
    for (i, u) in raw["users"].as_array().into_iter().flatten().enumerate() {
        let who = u["name"].as_str().filter(|n| !n.is_empty()).map_or_else(|| format!("users[{i}]"), |n| format!("user {}", one_line(n)));
        for k in u.as_object().into_iter().flat_map(|o| o.keys()).filter(|k| !PSB_USER_KEYS.contains(&k.as_str())) {
            out.push(format!("unknown key {k:?} of {who}"));
        }
    }
    out
}

/// The warnings of [`unknown_config_keys`] for a parsed configuration object.
pub fn unknown_config_key_warnings(raw: &serde_json::Value) -> Vec<String> {
    unknown_config_keys(raw).into_iter().map(|m| format!("{m} is ignored; unknown keys are refused from 0.7.2")).collect()
}

impl ConnLimits {
    /// Set the process's memory limits of statements to those given.
    pub fn apply_memory(&self) {
        crate::meter::set_limits(self.statement_memory, self.total_memory);
        if let Some(warning) = self.memory_warning() {
            eprintln!("oliviadb: warning: {warning}");
        }
    }

    /// What is wrong with the two memory limits together, the default standing for one not
    /// given.
    pub fn memory_warning(&self) -> Option<String> {
        let statement = self.statement_memory.unwrap_or(crate::meter::DEFAULT_STATEMENT_BYTES);
        let total = self.total_memory.unwrap_or(crate::meter::DEFAULT_TOTAL_BYTES);
        (statement > total).then(|| {
            format!(
                "statement_memory_bytes, {}, is above sql_memory_bytes, {}: one statement can use no more than the second",
                crate::meter::size(statement),
                crate::meter::size(total)
            )
        })
    }

    /// The limits under [`CONNECTION_KEYS`] of a configuration object; the default where a key is not given.
    pub fn from_json(v: &serde_json::Value) -> Result<ConnLimits, String> {
        let num = |k: &str| -> Result<Option<u64>, String> {
            match &v[k] {
                serde_json::Value::Null => Ok(None),
                v => v.as_u64().map(Some).ok_or_else(|| format!("{k}: a non-negative integer expected")),
            }
        };
        let [max, per_address, auth, idle, statement_memory, total_memory, unauthenticated] = CONNECTION_KEYS;
        let mut c = ConnLimits::default();
        if let Some(n) = num(max)? {
            if n == 0 {
                return Err(format!("{max}: at least 1"));
            }
            c.max_connections = n as usize;
        }
        if let Some(n) = num(per_address)? {
            c.max_per_address = n as usize;
        }
        if let Some(n) = num(unauthenticated)? {
            c.max_unauthenticated_per_address = n as usize;
        }
        if let Some(n) = num(auth)? {
            if n == 0 {
                return Err(format!("{auth}: at least 1"));
            }
            c.auth_timeout = Duration::from_millis(n);
        }
        if let Some(n) = num(idle)? {
            c.idle_timeout = (n > 0).then(|| Duration::from_millis(n));
        }
        // One message for every value that is not a number of bytes: 0, a negative number, a
        // fraction, a text such as "512MiB" or "unlimited", a number too large.
        let bytes = |k: &str| match &v[k] {
            serde_json::Value::Null => Ok(None),
            x => x
                .as_u64()
                .filter(|n| *n > 0)
                .map(|n| Some(usize::try_from(n).unwrap_or(usize::MAX)))
                .ok_or_else(|| format!("{k}: a whole number of bytes from 1 to {} (there is no \"unlimited\")", u64::MAX)),
        };
        c.statement_memory = bytes(statement_memory)?;
        c.total_memory = bytes(total_memory)?;
        Ok(c)
    }
}

impl Default for ConnLimits {
    fn default() -> Self {
        ConnLimits {
            max_connections: 100,
            max_per_address: 0,
            max_unauthenticated_per_address: 0,
            auth_timeout: Duration::from_secs(60),
            idle_timeout: None,
            statement_memory: None,
            total_memory: None,
        }
    }
}

/// A connection's stream whose reads end at a deadline: before each read the socket's read
/// timeout is set to the time left, so a client that sends a byte now and then cannot
/// stretch it.
///
/// The socket options are set on the handle that reads (on Windows a duplicated socket
/// handle does not carry the read timeout of another handle of the same socket, so a timeout
/// set on a clone would not end a read made through the original): plain connections read
/// from `sock`, TLS ones from the clone the TLS stream owns, and both get the timeout.
struct Deadline {
    tls: Option<rustls::StreamOwned<rustls::ServerConnection, TcpStream>>,
    sock: TcpStream,
    until: Option<Instant>,
}

impl Deadline {
    fn set_read_timeout(&self, t: Option<Duration>) -> std::io::Result<()> {
        self.sock.set_read_timeout(t)?;
        match &self.tls {
            Some(s) => s.sock.set_read_timeout(t),
            None => Ok(()),
        }
    }
}

impl Read for Deadline {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if let Some(u) = self.until {
            let left = u.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "deadline passed"));
            }
            self.set_read_timeout(Some(left))?;
        }
        match &mut self.tls {
            Some(t) => t.read(buf),
            None => self.sock.read(buf),
        }
    }
}

impl Write for Deadline {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match &mut self.tls {
            Some(t) => t.write(buf),
            None => self.sock.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match &mut self.tls {
            Some(t) => t.flush(),
            None => self.sock.flush(),
        }
    }
}

/// How long, and how much, a connection that is being closed is still read from.
const LINGER: Duration = Duration::from_secs(1);
const LINGER_BYTES: usize = 64 << 10;
/// Refused connections that may linger at once; beyond that they are dropped as they are.
const MAX_LINGERING: usize = 32;

/// Ends a connection so that the peer gets what was last written to it: the write side is shut
/// down and what the peer sends is read and discarded until it closes, within [`LINGER`].
/// Closing with input unread resets the connection, and the peer can lose the answer.
fn linger(c: &TcpStream) {
    let _ = c.shutdown(std::net::Shutdown::Write);
    let until = Instant::now() + LINGER;
    let (mut c, mut buf, mut read) = (c, [0u8; 4096], 0);
    while read < LINGER_BYTES {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || c.set_read_timeout(Some(left)).is_err() {
            break;
        }
        match std::io::Read::read(&mut c, &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => read += n,
        }
    }
}

/// Answers a connection over a limit with an ErrorResponse (SQLSTATE 53300) and ends it. The
/// accept loop calls this, so it must never wait for the peer: the socket is made non-blocking and
/// the answer (about a hundred bytes) is written once; a peer whose receive window is full, which
/// reads nothing, gets no answer at all, as a refused native connection does. The wait for the
/// peer to close ([`linger`]) is on a thread of its own, of which there are [`MAX_LINGERING`].
fn refuse(c: TcpStream, message: &str, tls: Option<Arc<rustls::ServerConfig>>) {
    static LINGERING: AtomicUsize = AtomicUsize::new(0);
    if LINGERING.fetch_add(1, Ordering::Relaxed) < MAX_LINGERING
        && let Ok(mut c2) = c.try_clone()
    {
        let message = message.to_string();
        let spawned = std::thread::Builder::new().name("oliviadb-sql-refused".into()).stack_size(256 << 10).spawn(move || {
            refuse_in_turn(&mut c2, &message, tls);
            LINGERING.fetch_sub(1, Ordering::Relaxed);
        });
        if spawned.is_ok() {
            return;
        }
    }
    LINGERING.fetch_sub(1, Ordering::Relaxed);
    // Too many refusals at once: the error as it is, without waiting.
    let mut out = Out::new();
    out.error("53300", message, true);
    let mut c = c;
    if c.set_nonblocking(true).is_ok() {
        let _ = out.flush(&mut c);
    }
}

/// Reads the client's start-up, finishing TLS where it asks for it, and answers with the error:
/// an ErrorResponse before the answer to SSLRequest is not read as one (PostgreSQL 16
/// documentation, "Message Flow", SSL Session Encryption). All of it within [`LINGER`], then the
/// connection is closed ([`linger`]).
fn refuse_in_turn(c: &mut TcpStream, message: &str, tls: Option<Arc<rustls::ServerConfig>>) {
    let Ok(sock) = c.try_clone() else { return };
    if c.set_nonblocking(false).is_err() || c.set_write_timeout(Some(LINGER)).is_err() {
        return;
    }
    let mut d = Deadline { tls: None, sock, until: Some(Instant::now() + LINGER) };
    // A client that says nothing gets the error as it is.
    while let Ok((code, _)) = wire::read_startup(&mut d) {
        let answered = match (code, &tls) {
            (wire::SSL_REQUEST, Some(cfg)) if d.tls.is_none() => {
                let (Ok(conn), Ok(sock)) = (rustls::ServerConnection::new(cfg.clone()), c.try_clone()) else { return };
                let answered = d.write_all(b"S");
                d.tls = Some(rustls::StreamOwned::new(conn, sock));
                answered
            }
            (wire::SSL_REQUEST | wire::GSSENC_REQUEST, _) => d.write_all(b"N"),
            _ => break,
        };
        if answered.is_err() {
            return;
        }
    }
    let mut out = Out::new();
    out.error("53300", message, true);
    if out.flush(&mut d).is_ok() {
        linger(c);
    }
}

/// What a name that is no user is shown: the same salt at every attempt, as a user's own is
/// (PostgreSQL derives its mock salt from the name and a secret of the cluster), and keys no
/// password gives.
fn unknown_user(secret: &[u8; 32], name: &str) -> Verifier {
    let mac = oliviadb_memory::crypto::hmac(secret, name.as_bytes());
    Verifier { iter: 4096, salt: mac[..16].to_vec(), stored_key: random_bytes(), server_key: random_bytes() }
}

/// The secret of the salts of unknown user names: of `key` (the configured key file) and of
/// the users' verifiers, so it stays the same over a restart, as the salts of the users do.
pub fn salt_secret<'a>(key: Option<[u8; 32]>, users: impl IntoIterator<Item = &'a Verifier>) -> [u8; 32] {
    let mut keys: Vec<[u8; 32]> = users.into_iter().map(|v| v.server_key).collect();
    keys.sort_unstable();
    oliviadb_memory::crypto::hmac(&key.unwrap_or_default(), &[b"oliviadb sql salt".as_slice(), &keys.concat()].concat())
}

fn random_bytes<const N: usize>() -> [u8; N] {
    oliviadb_memory::crypto::random()
}

/// One prepared statement of the extended protocol.
struct Prepared {
    stmt: Arc<Stmt>,
    params: Vec<u32>,
}

/// One portal: a statement with its parameters, and once run its result.
struct Portal {
    stmt: Arc<Stmt>,
    params: Vec<Val>,
    formats: Vec<i16>,
    result: Option<(Outcome, usize)>,
}

/// Applies the startup message's settings to a new session: the read-only parameters and what `options` sets.
/// The other parameters of the message are not applied. A setting that cannot be taken is warned about, except a
/// read-only parameter with a value that is not a Boolean, which ends the connection as in PostgreSQL.
fn startup_settings(sess: &mut Session, params: &[(String, String)]) -> Result<(), String> {
    let mut settings: Vec<(String, String)> = params.iter().filter(|(k, _)| k.ends_with("transaction_read_only")).cloned().collect();
    for (_, options) in params.iter().filter(|(k, _)| k == "options") {
        match option_settings(options) {
            Ok(o) => settings.extend(o),
            Err(e) => sess.warnings.push(("01000", format!("options not applied: {}", crate::exec::code_of(&e).1))),
        }
    }
    for (name, value) in settings {
        if let Err(e) = sess.set(&name, Some(&value)) {
            if e.starts_with("22023:") && name.ends_with("transaction_read_only") {
                return Err(e);
            }
            sess.warnings.push(("01000", format!("{name} not applied: {}", crate::exec::code_of(&e).1)));
        }
    }
    sess.keep_as_startup();
    Ok(())
}

/// The `-c name=value` and `--name=value` of the `options` parameter: words separated by blanks, a backslash keeps
/// the next character (PostgreSQL 16 documentation, 34.1.2); in the long form a dash in the name is an underscore.
fn option_settings(options: &str) -> Result<Vec<(String, String)>, String> {
    let mut words = vec![String::new()];
    let mut chars = options.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => words.last_mut().into_iter().for_each(|w| w.extend(chars.next())),
            c if c.is_ascii_whitespace() => words.push(String::new()),
            c => words.last_mut().into_iter().for_each(|w| w.push(c)),
        }
    }
    let mut out = vec![];
    let mut words = words.into_iter().filter(|w| !w.is_empty());
    while let Some(w) = words.next() {
        let setting = if w == "-c" {
            words.next().unwrap_or_default()
        } else if let Some(s) = w.strip_prefix("-c") {
            s.to_string()
        } else if let Some(s) = w.strip_prefix("--") {
            let (n, v) = s.split_once('=').unwrap_or((s, ""));
            format!("{}={v}", n.replace('-', "_"))
        } else {
            return Err(format!("0A000:the option {w} is not supported; use -c name=value"));
        };
        let Some((n, v)) = setting.split_once('=') else {
            return Err(format!("42601:-c {setting} requires a value"));
        };
        out.push((n.to_string(), v.to_string()));
    }
    Ok(out)
}

fn send_warnings(out: &mut Out, sess: &mut Session) {
    for (code, message) in sess.warnings.drain(..) {
        out.warning(code, &message);
    }
}

fn param_count(q: &str) -> usize {
    sql::lex(q).map(|t| t.iter().filter_map(|x| if let sql::Tok::Param(n) = x { Some(*n) } else { None }).max().unwrap_or(0)).unwrap_or(0)
}

impl Server {
    /// The DL/I projection of a replica for these users.
    pub fn new(src: Arc<ReplicaSource>, users: HashMap<String, User>, serving: Serving, key: [u8; 32]) -> Server {
        Server::with_provider(Arc::new(crate::data::DliProvider { src, users, writes: None }), serving, key)
    }

    /// A server over any source of tables (the network server's native aggregates).
    pub fn with_provider(provider: Arc<dyn crate::data::Provider>, serving: Serving, key: [u8; 32]) -> Server {
        Server {
            audit: None,
            provider,
            tls: None,
            require_tls: false,
            serving,
            guard: None,
            key,
            backoff: Default::default(),
            salt_secret: random_bytes(),
            masker: None,
            cancels: Mutex::new(HashMap::new()),
            next_pid: AtomicI32::new(1000),
            log: false,
            conn: ConnLimits::default(),
            observe: Default::default(),
            on_query: None,
            open: Mutex::new(HashMap::new()),
        }
    }

    /// Accept connections until the listener fails. A connection over a limit of
    /// [`ConnLimits`] gets an ErrorResponse with SQLSTATE 53300 (too_many_connections:
    /// PostgreSQL 16 documentation, Appendix A,
    /// <https://www.postgresql.org/docs/16/errcodes-appendix.html>) and is closed, without a
    /// thread.
    pub fn serve(self: Arc<Self>, l: TcpListener) {
        let waiting = oliviadb_core::waiting::Waiting::new("sql");
        for c in l.incoming() {
            let Ok(c) = c else { continue };
            let ip = match c.peer_addr() {
                Ok(a) => a.ip(),
                Err(_) => continue,
            };
            // Until authenticated: a quarter of the places stays for those who are.
            let total = self.conn.max_connections - self.conn.max_connections / 4;
            let per = self.conn.max_unauthenticated_per_address;
            let Ok(sock) = c.try_clone() else { continue };
            let closer: Closer = Arc::new(move || {
                let _ = sock.shutdown(std::net::Shutdown::Both);
            });
            // The closer (and its descriptor) goes with the arrival, not with the session.
            let arrival = waiting.arrive(ip, total, per, closer);
            if let Arrival::Refused(full) = arrival {
                refuse(c, &format!("sorry, too many clients already: {full}"), self.tls.clone());
                continue;
            }
            // A connection is counted in `max_connections` once it has its place.
            let counted = matches!(arrival, Arrival::Placed(_));
            if counted && let Err(m) = self.admit(ip) {
                refuse(c, &m, self.tls.clone());
                continue;
            }
            let me = self.clone();
            // A statement at the nesting and FROM limits (`sql::MAX_NESTING`, `sql::MAX_FROM_ITEMS`) needs a small part
            // of this; the rest is the margin for a shape the limits do not count.
            let session = std::thread::Builder::new().name("oliviadb-sql-session".into()).stack_size(16 << 20);
            let spawned = session.spawn(move || {
                let _ = c.set_nodelay(true);
                let place = match arrival {
                    Arrival::Placed(place) => place,
                    Arrival::Refused(_) => return,
                    Arrival::Wait(mut pending) => {
                        let got = loop {
                            std::thread::sleep(oliviadb_core::waiting::WAIT_STEP);
                            if let Some(got) = pending.poll() {
                                break got;
                            }
                        };
                        drop(pending);
                        let place = match got {
                            Ok(place) => place,
                            Err(full) => return refuse(c, &format!("sorry, too many clients already: {full}"), me.tls.clone()),
                        };
                        if let Err(m) = me.admit(ip) {
                            return refuse(c, &m, me.tls.clone());
                        }
                        place
                    }
                };
                let r = me.connection(c, place);
                me.release(ip);
                if let Err(e) = r
                    && me.log
                {
                    eprintln!("oliviadb-sql: connection: {e}");
                }
            });
            if let Err(e) = spawned {
                if counted {
                    self.release(ip);
                }
                if self.log {
                    eprintln!("oliviadb-sql: no thread for a connection: {e}");
                }
            }
        }
    }

    /// Counts a connection from `ip` in, or says which limit it is over.
    fn admit(&self, ip: IpAddr) -> Result<(), String> {
        let mut open = self.open.lock().unwrap();
        let total: usize = open.values().sum();
        if total >= self.conn.max_connections {
            return Err(format!("sorry, too many clients already (max_connections {})", self.conn.max_connections));
        }
        let here = open.entry(ip).or_insert(0);
        if self.conn.max_per_address > 0 && *here >= self.conn.max_per_address {
            return Err(format!("sorry, too many clients from {ip} already (max_connections_per_address {})", self.conn.max_per_address));
        }
        *here += 1;
        Ok(())
    }

    fn release(&self, ip: IpAddr) {
        let mut open = self.open.lock().unwrap();
        if let Some(n) = open.get_mut(&ip) {
            *n -= 1;
            if *n == 0 {
                open.remove(&ip);
            }
        }
    }

    fn connection(&self, c: TcpStream, place: oliviadb_core::waiting::Place) -> Result<(), String> {
        let sock = c.try_clone().map_err(|e| e.to_string())?;
        let mut d = Deadline { tls: None, sock, until: Some(Instant::now() + self.conn.auth_timeout) };
        let mut place = Some(place);
        let r = self.authenticate(&c, &mut d, &mut place);
        drop(place);
        linger(&c);
        r
    }

    fn authenticate(&self, c: &TcpStream, d: &mut Deadline, place: &mut Option<oliviadb_core::waiting::Place>) -> Result<(), String> {
        let mut out = Out::new();
        let params = loop {
            let (code, body) = wire::read_startup(d).map_err(|e| e.to_string())?;
            let s: &mut dyn Stream = d;
            match code {
                wire::SSL_REQUEST => match &self.tls {
                    Some(cfg) => {
                        s.write_all(b"S").map_err(|e| e.to_string())?;
                        let conn = rustls::ServerConnection::new(cfg.clone()).map_err(|e| e.to_string())?;
                        d.tls = Some(rustls::StreamOwned::new(conn, c.try_clone().map_err(|e| e.to_string())?));
                    }
                    None => s.write_all(b"N").map_err(|e| e.to_string())?,
                },
                wire::GSSENC_REQUEST => s.write_all(b"N").map_err(|e| e.to_string())?,
                wire::CANCEL_REQUEST => {
                    let mut b = Body::new(&body);
                    let (pid, secret) = (b.i32()?, b.i32()?);
                    if let Some((sec, flag)) = self.cancels.lock().unwrap().get(&pid)
                        && *sec == secret
                    {
                        flag.store(true, Ordering::Relaxed);
                    }
                    return Ok(());
                }
                wire::PROTOCOL_3 => break wire::startup_params(&body),
                v => {
                    out.error("0A000", &format!("unsupported frontend protocol {}.{}", v >> 16, v & 0xFFFF), true);
                    return out.flush(&mut *s).map_err(|e| e.to_string());
                }
            }
        };
        let get = |k: &str| params.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
        let user = get("user").unwrap_or_default();
        let database = get("database").unwrap_or_else(|| user.clone());
        // A plaintext connection where TLS is required ends before any exchange: a client
        // that sent `sslmode=disable`, or whose negotiation was stripped, learns why. The
        // refusal is FATAL 28000, as PostgreSQL answers when no `hostssl` line admits a
        // plaintext connection (invalid_authorization_specification, Appendix A).
        if self.require_tls && d.tls.is_none() {
            self.emit(AuditEvent {
                kind: "login",
                user: user.clone(),
                peer: c.peer_addr().ok().map(|a| a.to_string()),
                statement: String::new(),
                tables: vec![],
                status: "28000".into(),
            });
            out.error("28000", "TLS is required (sql.require_tls): connect with sslmode=require or stronger", true);
            return out.flush(&mut *d).map_err(|e| e.to_string());
        }
        // SCRAM-SHA-256 (an unknown user goes through the same exchange and fails).
        let known = self.provider.user(&user);
        let verifier = match &known {
            Some((v, _)) => v.clone(),
            None => unknown_user(&self.salt_secret, &user),
        };
        let mut mech = b"SCRAM-SHA-256\0".to_vec();
        mech.push(0);
        out.auth(10, &mech);
        out.flush(&mut *d).map_err(|e| e.to_string())?;
        let peer = c.peer_addr().ok().map(|a| a.to_string());
        let refused = |why: &str| {
            let _ = why;
            self.emit(AuditEvent { kind: "login", user: user.clone(), peer: peer.clone(), statement: String::new(), tables: vec![], status: "28P01".into() })
        };
        let fail = |out: &mut Out, s: &mut dyn Stream, m: &str| -> Result<(), String> {
            refused(m);
            if let Some(a) = c.peer_addr().ok().map(|a| a.ip()) {
                std::thread::sleep(self.backoff.failed(a));
            }
            out.error("28P01", m, true);
            out.flush(s).map_err(|e| e.to_string())
        };
        let (t, body) = wire::read_msg_max(&mut *d, wire::PRE_AUTH_MESSAGE).map_err(|e| e.to_string())?;
        if t != b'p' {
            return fail(&mut out, &mut *d, "expected a SASL response");
        }
        let mut b = Body::new(&body);
        let mech = b.cstr()?;
        if mech != "SCRAM-SHA-256" {
            return fail(&mut out, &mut *d, &format!("SASL mechanism {mech} is not supported"));
        }
        let n = b.i32()?;
        let first = String::from_utf8_lossy(b.bytes(n.max(0) as usize)?).into_owned();
        let scram = match Scram::start(verifier, &first, &wire::b64(&random_bytes::<18>())) {
            Ok(x) => x,
            Err(e) => return fail(&mut out, &mut *d, code_of(&e).1),
        };
        out.auth(11, scram.server_first().as_bytes());
        out.flush(&mut *d).map_err(|e| e.to_string())?;
        let (t, body) = wire::read_msg_max(&mut *d, wire::PRE_AUTH_MESSAGE).map_err(|e| e.to_string())?;
        if t != b'p' {
            return fail(&mut out, &mut *d, "expected a SASL response");
        }
        let fin = match scram.finish(&String::from_utf8_lossy(&body)) {
            Ok(f) if known.is_some() => f,
            _ => return fail(&mut out, &mut *d, &format!("password authentication failed for user \"{user}\"")),
        };
        let (_, limits) = known.unwrap();
        out.auth(12, fin.as_bytes());
        // The node must serve SQL.
        let node = match (self.serving)() {
            Ok(n) => n,
            Err(e) => {
                out.error("57P03", &e, true);
                return out.flush(&mut *d).map_err(|e| e.to_string());
            }
        };
        let (tables, data) = match self.provider.open(&user, self.key, self.masker.clone()) {
            Ok(x) => x,
            Err(e) => {
                out.error("28000", &format!("the profile of user {user} cannot be applied: {e}"), true);
                return out.flush(&mut *d).map_err(|e| e.to_string());
            }
        };
        self.emit(AuditEvent { kind: "login", user: user.clone(), peer: peer.clone(), statement: String::new(), tables: vec![], status: "ok".into() });
        out.auth(0, &[]);
        let pid = self.next_pid.fetch_add(1, Ordering::Relaxed);
        let secret = i32::from_be_bytes(random_bytes::<4>());
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancels.lock().unwrap().insert(pid, (secret, cancel.clone()));
        let serving = self.serving.clone();
        let memory = std::sync::Arc::default();
        let mut sess = Session {
            data,
            tables,
            vars: HashMap::new(),
            limits,
            user: user.clone(),
            database: database.clone(),
            node: Arc::new(move || serving().unwrap_or_else(|e| NodeInfo { role: format!("not serving: {e}") })),
            cancel,
            pid,
            in_txn: false,
            failed: false,
            last_read: std::cell::Cell::new(0),
            row_ruled: Default::default(),
            can_profile: self.provider.can_profile(&user),
            stmt_end: Default::default(),
            ticks: Default::default(),
            temps: crate::meter::Hold::new(&memory),
            memory,
            txn: Default::default(),
            warnings: vec![],
        };
        // The connection's settings: parameters of the startup message and `options` (PostgreSQL 16 documentation,
        // 34.1.2 "options" and 20.1.4), each as `SET` takes it. One that cannot be honoured ends the connection.
        if let Err(e) = startup_settings(&mut sess, &params) {
            let (code, message) = crate::exec::code_of(&e);
            out.error(code, message, true);
            self.cancels.lock().unwrap().remove(&pid);
            return out.flush(&mut *d).map_err(|e| e.to_string());
        }
        for (k, v) in [
            ("server_version", SERVER_VERSION),
            ("server_encoding", "UTF8"),
            ("client_encoding", "UTF8"),
            ("DateStyle", "ISO, MDY"),
            ("TimeZone", "UTC"),
            ("integer_datetimes", "on"),
            ("standard_conforming_strings", "on"),
            ("IntervalStyle", "postgres"),
            ("is_superuser", "off"),
            ("default_transaction_read_only", if sess.default_read_only() { "on" } else { "off" }),
            ("in_hot_standby", if node.role == "primary" { "off" } else { "on" }),
        ] {
            out.param_status(k, v);
        }
        out.param_status("session_authorization", &user);
        out.param_status("application_name", sess.vars.get("application_name").map_or("", |s| s.as_str()));
        out.param_status("oliviadb_role", &node.role);
        let mut k = pid.to_be_bytes().to_vec();
        k.extend(secret.to_be_bytes());
        out.msg(b'K', &k);
        send_warnings(&mut out, &mut sess);
        out.ready(b'I');
        out.flush(&mut *d).map_err(|e| e.to_string())?;
        // Authenticated: no deadline, and the idle timeout from here on.
        d.until = None;
        *place = None;
        d.set_read_timeout(self.conn.idle_timeout).map_err(|e| e.to_string())?;
        let r = self.messages(&mut *d, &mut out, &mut sess);
        self.cancels.lock().unwrap().remove(&pid);
        r
    }

    fn observed<T>(&self, operation: &'static str, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let request = self.observe.request(oliviadb_observe::Protocol::Sql, operation, None, false);
        let result = request.run(f);
        request.finish(if result.is_ok() { 200 } else { 400 });
        result
    }

    fn emit(&self, e: AuditEvent) {
        if let Some(a) = &self.audit {
            a(&e);
        }
    }

    /// A statement of a session: the node is asked again after a read, so that rows of a node
    /// that may no longer serve do not leave it (a write is not: it may have been done).
    fn run_served(&self, sess: &mut Session, st: &Stmt, params: &[Val]) -> Result<Outcome, String> {
        let r = self.run_audited(sess, st, params)?;
        if matches!(st, Stmt::Select(_)) {
            self.check_serving()?;
        }
        Ok(r)
    }

    /// `sess.run`, told to the audit hook with how it ended.
    /// Runs a parsed statement as the server does: counted by the `guard`, audited.
    pub fn run_audited(&self, sess: &mut Session, st: &Stmt, params: &[Val]) -> Result<Outcome, String> {
        // In work until the statement ends; a SELECT is the only statement known not to write.
        let _work = match &self.guard {
            Some(g) => Some(g(!matches!(st, Stmt::Select(_))).map_err(|e| format!("57P03:{e}"))?),
            None => None,
        };
        let r = sess.run(st, params);
        if self.audit.is_some() {
            let (statement, tables) = describe_stmt(st);
            if !statement.is_empty() {
                let status = match &r {
                    Ok(_) => "ok".to_string(),
                    Err(e) => code_of(e).0.to_string(),
                };
                self.emit(AuditEvent { kind: "statement", user: sess.user.clone(), peer: None, statement, tables, status });
            }
        }
        r
    }

    fn check_serving(&self) -> Result<(), String> {
        (self.serving)().map(|_| ()).map_err(|e| format!("57P03:{e}"))
    }

    fn messages(&self, s: &mut dyn Stream, out: &mut Out, sess: &mut Session) -> Result<(), String> {
        let mut prepared: HashMap<String, Prepared> = HashMap::new();
        let mut portals: HashMap<String, Portal> = HashMap::new();
        let mut msg_buf: Vec<u8> = Vec::with_capacity(256);
        // After an error in the extended protocol, messages are skipped until Sync.
        let mut skipping = false;
        loop {
            let t = match wire::read_msg_into(s, &mut msg_buf) {
                Ok(t) => t,
                Err(_) => return Ok(()),
            };
            if skipping && t != b'S' && t != b'X' {
                continue;
            }
            let mut b = Body::new(&msg_buf);
            let r: Result<(), String> = match t {
                b'X' => return Ok(()),
                b'Q' => {
                    let q = b.cstr()?;
                    let started = Instant::now();
                    let request = self.observe.request(oliviadb_observe::Protocol::Sql, "sql.query", None, false);
                    let ok = request.run(|| self.simple(out, sess, &q));
                    request.finish(if ok { 200 } else { 400 });
                    if let Some(cb) = &self.on_query {
                        cb(ok, started.elapsed());
                    }
                    out.ready(sess.txn_status());
                    out.flush(s).map_err(|e| e.to_string())?;
                    crate::meter::release();
                    Ok(())
                }
                b'P' => (|| {
                    let name = b.cstr()?;
                    let q = b.cstr()?;
                    let n = b.count()?;
                    let mut types = vec![];
                    for _ in 0..n {
                        types.push(b.i32()? as u32);
                    }
                    if self.log {
                        eprintln!("oliviadb-sql: parse {}", one_line(&q));
                    }
                    let count = param_count(&q).max(types.len());
                    types.resize(count, 0);
                    let stmt = sess.parse(&q)?;
                    sess.infer_param_types(&stmt, &mut types);
                    let stmt = sess.bind_param_types(stmt, &types);
                    prepared.insert(name, Prepared { stmt: Arc::new(stmt), params: types });
                    out.msg(b'1', &[]);
                    Ok(())
                })(),
                b'B' => (|| {
                    let portal = b.cstr()?;
                    let name = b.cstr()?;
                    let p = prepared.get(&name).ok_or_else(|| format!("26000:prepared statement \"{name}\" does not exist"))?;
                    let (vals, rf) = bind_values(&mut b, &p.params)?;
                    portals.insert(portal, Portal { stmt: Arc::clone(&p.stmt), params: vals, formats: rf, result: None });
                    out.msg(b'2', &[]);
                    Ok(())
                })(),
                b'D' => self.observed("sql.describe", || {
                    let kind = b.bytes(1)?[0];
                    let name = b.cstr()?;
                    if kind == b'S' {
                        let p = prepared.get(&name).ok_or_else(|| format!("26000:prepared statement \"{name}\" does not exist"))?;
                        let mut pd = (p.params.len() as u16).to_be_bytes().to_vec();
                        for &ty in &p.params {
                            pd.extend((if ty == 0 { 25 } else { ty }).to_be_bytes());
                        }
                        out.msg(b't', &pd);
                        let nulls = vec![Val::Null; p.params.len()];
                        match describe(sess, &p.stmt, &nulls)? {
                            Some(cols) => row_description(out, &cols, &[]),
                            None => out.msg(b'n', &[]),
                        }
                    } else {
                        let po = portals.get_mut(&name).ok_or_else(|| format!("34000:portal \"{name}\" does not exist"))?;
                        if po.result.is_none() {
                            let started = Instant::now();
                            let r = self.check_serving().and_then(|_| {
                                sess.cancel.store(false, Ordering::Relaxed);
                                self.run_served(sess, &po.stmt, &po.params)
                            });
                            if let Some(cb) = &self.on_query {
                                cb(r.is_ok(), started.elapsed());
                            }
                            send_warnings(out, sess);
                            po.result = Some((r?, 0));
                        }
                        match &po.result {
                            Some((Outcome::Rows(rs), _)) => row_description(out, &rs.cols, &po.formats),
                            _ => out.msg(b'n', &[]),
                        }
                    }
                    Ok(())
                }),
                b'E' => self.observed("sql.execute", || {
                    let name = b.cstr()?;
                    let max = b.i32()?;
                    let po = portals.get_mut(&name).ok_or_else(|| format!("34000:portal \"{name}\" does not exist"))?;
                    if po.result.is_none() {
                        let started = Instant::now();
                        let r = self.check_serving().and_then(|_| {
                            sess.cancel.store(false, Ordering::Relaxed);
                            if self.log {
                                eprintln!("oliviadb-sql: execute {:?}", po.stmt);
                            }
                            self.run_served(sess, &po.stmt, &po.params)
                        });
                        if let Some(cb) = &self.on_query {
                            cb(r.is_ok(), started.elapsed());
                        }
                        send_warnings(out, sess);
                        po.result = Some((r?, 0));
                    }
                    let (res, pos) = po.result.as_mut().unwrap();
                    match res {
                        Outcome::Command(tag) if tag.is_empty() => out.msg(b'I', &[]),
                        Outcome::Command(tag) => out.complete(tag),
                        Outcome::Rows(rs) => {
                            let end = if max > 0 { (*pos + max as usize).min(rs.rows.len()) } else { rs.rows.len() };
                            for r in &rs.rows[*pos..end] {
                                data_row(out, r, &rs.cols, &po.formats)?;
                            }
                            *pos = end;
                            if end < rs.rows.len() {
                                out.msg(b's', &[]);
                            } else {
                                out.complete(&rs.tag);
                            }
                        }
                    }
                    Ok(())
                }),
                b'C' => {
                    let kind = b.bytes(1).map(|x| x[0]).unwrap_or(b'S');
                    let name = b.cstr().unwrap_or_default();
                    if kind == b'S' {
                        prepared.remove(&name);
                    } else {
                        portals.remove(&name);
                    }
                    out.msg(b'3', &[]);
                    Ok(())
                }
                b'S' => {
                    skipping = false;
                    portals.remove("");
                    out.ready(sess.txn_status());
                    out.flush(s).map_err(|e| e.to_string())?;
                    crate::meter::release();
                    Ok(())
                }
                b'H' => out.flush(s).map_err(|e| e.to_string()),
                b'F' => Err("0A000:the function call protocol is not supported".into()),
                b'd' | b'c' | b'f' => Err("0A000:COPY is not supported".into()),
                t => Err(format!("08P01:unexpected message type {}", t as char)),
            };
            if let Err(e) = r {
                let (c, m) = code_of(&e);
                if self.log {
                    eprintln!("oliviadb-sql: error {c} {}", one_line(m));
                }
                out.error(c, m, false);
                skipping = true;
                if c == "57P03" {
                    out.flush(s).map_err(|e| e.to_string())?;
                }
            }
        }
    }

    /// A simple query: its statements one by one; an error ends it.
    fn simple(&self, out: &mut Out, sess: &mut Session, q: &str) -> bool {
        if self.log {
            eprintln!("oliviadb-sql: query {}", one_line(q));
        }
        if let Some(rows) = crate::pgcat::psql(sess, q) {
            match rows {
                Ok(rs) => {
                    row_description(out, &rs.cols, &[]);
                    for r in &rs.rows {
                        let _ = data_row(out, r, &rs.cols, &[]);
                    }
                    out.complete(&rs.tag);
                }
                Err(e) => {
                    let (c, m) = code_of(&e);
                    out.error(c, m, false);
                    return false;
                }
            }
            return true;
        }
        let parts = sql::split(q);
        if parts.is_empty() {
            out.msg(b'I', &[]);
            return true;
        }
        for p in parts {
            let r = self.check_serving().and_then(|_| sess.parse(&p)).and_then(|st| {
                sess.cancel.store(false, Ordering::Relaxed);
                self.run_served(sess, &st, &[])
            });
            send_warnings(out, sess);
            match r {
                Ok(Outcome::Command(tag)) if tag.is_empty() => out.msg(b'I', &[]),
                Ok(Outcome::Command(tag)) => out.complete(&tag),
                Ok(Outcome::Rows(rs)) => {
                    row_description(out, &rs.cols, &[]);
                    for r in &rs.rows {
                        if let Err(e) = data_row(out, r, &rs.cols, &[]) {
                            out.error("22000", &e, false);
                            return false;
                        }
                    }
                    out.complete(&rs.tag);
                }
                Err(e) => {
                    let (c, m) = code_of(&e);
                    if self.log {
                        eprintln!("oliviadb-sql: error {c} {}", one_line(m));
                    }
                    out.error(c, m, false);
                    return false;
                }
            }
        }
        true
    }
}

/// The columns a statement returns, without reading data where possible.
fn describe(sess: &mut Session, st: &Stmt, params: &[Val]) -> Result<Option<Vec<(String, SqlType)>>, String> {
    Ok(match st {
        Stmt::Select(sel) => {
            if let Some(result) = sess.vector_select(sel, params, true) {
                return result.map(|r| Some(r.cols));
            }
            // Columns and types come from the plan; LIMIT 0 reads nothing.
            let mut s2 = (**sel).clone();
            s2.limit = Some(sql::Expr::Lit(Val::Int(0)));
            // Describe comes before Bind: the time of `AS OF TIMESTAMP $n` is not known yet and
            // the columns do not depend on it. Execute reads as of it.
            if matches!(s2.as_of, Some(sql::AsOf::TimestampParam(_))) {
                s2.as_of = None;
            }
            Some(sess.select(&s2, params)?.cols)
        }
        Stmt::Explain { .. } => Some(vec![("QUERY PLAN".into(), SqlType::Text)]),
        Stmt::Show(n) => Some(vec![(n.to_ascii_lowercase(), SqlType::Text)]),
        _ => None,
    })
}

/// The parameter values and result formats of a Bind message, after its two names.
#[allow(clippy::type_complexity)]
fn bind_values(b: &mut wire::Body<'_>, params: &[u32]) -> Result<(Vec<Val>, Vec<i16>), String> {
    let nf = b.count()?;
    let mut pf = vec![];
    for _ in 0..nf {
        pf.push(b.i16()?);
    }
    let np = b.count()?;
    // None, one for all, or one each; and a value for each parameter of the statement.
    if np != params.len() || (nf > 1 && nf != np) {
        return Err(format!("08P01:bind message has {nf} parameter formats and {np} parameters, but the prepared statement requires {}", params.len()));
    }
    let mut vals = Vec::with_capacity(np);
    for i in 0..np {
        let len = b.i32()?;
        if len < 0 {
            vals.push(Val::Null);
            continue;
        }
        let raw = b.bytes(len as usize)?;
        let fmt = if pf.len() == 1 { pf[0] } else { pf.get(i).copied().unwrap_or(0) };
        vals.push(if fmt == 1 {
            param_binary(params.get(i).copied().unwrap_or(0), raw).map_err(|e| format!("22P03:{e}"))?
        } else {
            Val::Text(std::str::from_utf8(raw).map_err(|_| "22021:parameter is not UTF-8")?.to_owned())
        });
    }
    let nr = b.count()?;
    let mut rf = vec![];
    for _ in 0..nr {
        rf.push(b.i16()?);
    }
    Ok((vals, rf))
}

fn format_of(formats: &[i16], i: usize) -> i16 {
    if formats.len() == 1 { formats[0] } else { formats.get(i).copied().unwrap_or(0) }
}

pub fn row_description(out: &mut Out, cols: &[(String, SqlType)], formats: &[i16]) {
    let mut b = (cols.len() as i16).to_be_bytes().to_vec();
    for (i, (n, ty)) in cols.iter().enumerate() {
        b.extend(wire::cstr(n));
        b.extend(0i32.to_be_bytes());
        b.extend(0i16.to_be_bytes());
        b.extend(ty.oid().to_be_bytes());
        b.extend(ty.typlen().to_be_bytes());
        b.extend(ty.typmod().to_be_bytes());
        b.extend(format_of(formats, i).to_be_bytes());
    }
    out.msg(b'T', &b);
}

pub fn data_row(out: &mut Out, r: &[Val], cols: &[(String, SqlType)], formats: &[i16]) -> Result<(), String> {
    let start = out.buf.len();
    out.buf.push(b'D');
    out.buf.extend_from_slice(&0i32.to_be_bytes());
    out.buf.extend_from_slice(&(r.len() as i16).to_be_bytes());
    let all_text = formats.is_empty() || (formats.len() == 1 && formats[0] == 0);
    if all_text {
        for v in r {
            v.write_wire_text(&mut out.buf);
        }
    } else {
        for (i, v) in r.iter().enumerate() {
            if format_of(formats, i) == 1 {
                if let Err(e) = v.write_wire_binary(cols[i].1, &mut out.buf) {
                    out.buf.truncate(start);
                    return Err(e);
                }
            } else {
                v.write_wire_text(&mut out.buf);
            }
        }
    }
    let len = (out.buf.len() - start - 1) as i32;
    out.buf[start + 1..start + 5].copy_from_slice(&len.to_be_bytes());
    Ok(())
}

/// Results of a statement as text rows, as the wire's text format sends them (tests and
/// tools).
pub fn text_rows(rs: &ResultSet) -> Vec<Vec<Option<String>>> {
    rs.rows.iter().map(|r| r.iter().map(|v| v.wire_text().map(|b| String::from_utf8_lossy(&b).into_owned())).collect()).collect()
}

/// Default limits of a profile that names none: a scan without a key reads at most
/// this many rows, a statement runs at most this long.
pub const DEFAULT_SCAN_ROWS: u64 = 100_000;
pub const DEFAULT_TIMEOUT_MS: u64 = 30_000;
/// Users from a configuration's `"users"` array. Each entry has `"name"`, `"password"` (a
/// SCRAM-SHA-256 verifier as `oliviadb-sql-server --scram` prints it from a password on standard
/// input, or `"plain:<password>"` for tests), `"psb"` (agent PSB file, relative to `base`),
/// `"attrs" {..}`, `"scan_rows"`, `"timeout_ms"`.
/// "psb" (agent PSB file, relative to `base`), "attrs" {..}, "scan_rows", "timeout_ms"}`.
pub fn users_from_json(v: &serde_json::Value, base: &std::path::Path) -> Result<HashMap<String, User>, String> {
    let mut out = HashMap::new();
    for u in v.as_array().ok_or("users: an array is required")? {
        let name = u["name"].as_str().ok_or("users[].name missing")?.to_string();
        let pw = u["password"].as_str().ok_or_else(|| format!("user {name}: password missing"))?;
        let verifier = match pw.strip_prefix("plain:") {
            Some(p) => Verifier::from_password(p, &random_bytes::<16>(), 4096),
            None => Verifier::parse(pw).ok_or_else(|| format!("user {name}: password is neither a SCRAM-SHA-256 verifier nor plain:..."))?,
        };
        let f = base.join(u["psb"].as_str().ok_or_else(|| format!("user {name}: psb missing"))?);
        let psb = AgentPsb::parse(&std::fs::read_to_string(&f).map_err(|e| format!("{}: {e}", f.display()))?)
            .map_err(|e| format!("user {name}, file {}: {e}", f.display()))?;
        let attrs = u["attrs"]
            .as_object()
            .map(|m| m.iter().map(|(k, v)| (k.to_ascii_lowercase(), v.as_str().map_or_else(|| v.to_string(), String::from))).collect())
            .unwrap_or_default();
        let lim = |k: &str, d: u64| match &u[k] {
            serde_json::Value::Null => Ok(Some(d)),
            serde_json::Value::String(s) if s == "unlimited" => Ok(None),
            x => x.as_u64().map(Some).ok_or_else(|| format!("user {name}: {k} must be a number or \"unlimited\"")),
        };
        let limits = Limits { scan_rows: lim("scan_rows", DEFAULT_SCAN_ROWS)?, timeout_ms: lim("timeout_ms", DEFAULT_TIMEOUT_MS)? };
        let profile = profile_grant(u)?;
        out.insert(name, User { verifier, psb, attrs, limits, profile });
    }
    Ok(out)
}

/// A TLS configuration from PEM files.
/// The operator's per-user profiling grant (off by default).
pub fn profile_grant(user: &serde_json::Value) -> Result<bool, String> {
    match user.get("profile") {
        None => Ok(false),
        Some(serde_json::Value::Bool(b)) => Ok(*b),
        _ => Err("SQL user profile: expected true or false".into()),
    }
}

/// The cipher suites of the SQL listeners: those of TLS 1.3, and for TLS 1.2 ephemeral
/// elliptic-curve key exchange with authenticated encryption only (RFC 9325 section 4.2).
#[allow(deprecated)] // the ring provider on purpose, as the other listeners
pub fn tls_provider() -> rustls::crypto::CryptoProvider {
    use rustls::crypto::ring::cipher_suite as s;
    rustls::crypto::CryptoProvider {
        cipher_suites: vec![
            s::TLS13_AES_256_GCM_SHA384,
            s::TLS13_AES_128_GCM_SHA256,
            s::TLS13_CHACHA20_POLY1305_SHA256,
            s::TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384,
            s::TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256,
            s::TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256,
            s::TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384,
            s::TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256,
            s::TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256,
        ],
        ..rustls::crypto::ring::default_provider()
    }
}

/// The start of a SQL listener's TLS configuration: TLS 1.2 and 1.3, or with
/// `require_tls13` 1.3 only, with the suites of [`tls_provider`].
pub fn tls_builder(require_tls13: bool) -> Result<rustls::ConfigBuilder<rustls::ServerConfig, rustls::server::WantsServerCert>, String> {
    static ONLY_13: &[&rustls::SupportedProtocolVersion] = &[&rustls::version::TLS13];
    static BOTH: &[&rustls::SupportedProtocolVersion] = &[&rustls::version::TLS13, &rustls::version::TLS12];
    Ok(rustls::ServerConfig::builder_with_provider(Arc::new(tls_provider()))
        .with_protocol_versions(if require_tls13 { ONLY_13 } else { BOTH })
        .map_err(|e| e.to_string())?
        .with_no_client_auth())
}

pub fn tls_config(cert_pem: &[u8], key_pem: &[u8], require_tls13: bool) -> Result<Arc<rustls::ServerConfig>, String> {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(cert_pem).collect::<Result<_, _>>().map_err(|e| format!("certificate: {e:?}"))?;
    let key = PrivateKeyDer::from_pem_slice(key_pem).map_err(|e| format!("private key: {e:?}"))?;
    let cfg = tls_builder(require_tls13)?.with_single_cert(certs, key).map_err(|e| e.to_string())?;
    Ok(Arc::new(cfg))
}

/// `require_tls13` of a listener's configuration (default: false).
pub fn require_tls13(section: &serde_json::Value) -> Result<bool, String> {
    match &section["require_tls13"] {
        serde_json::Value::Null => Ok(false),
        serde_json::Value::Bool(b) => Ok(*b),
        _ => Err("require_tls13: true or false".into()),
    }
}

/// A verifier for a password (random salt, 4096 iterations as PostgreSQL's default).
pub fn scram_verifier(password: &str) -> String {
    Verifier::from_password(password, &random_bytes::<16>(), 4096).text()
}

/// A server from a configuration file (see `oliviadb-sql-server`), serving while `serving`
/// says so; with the address it listens on. The build's readers of source system formats
/// are none: a configuration with `"load"` or `"apply"` is refused ([`from_config_with`]
/// takes them).
pub fn from_config(path: &std::path::Path, serving: Serving) -> Result<(Server, String), String> {
    from_config_with(path, serving, &oliviadb_dli::ingest::Ingest::default())
}

/// [`from_config`] with the readers of `ingest`: `"load"` entries `{"dbd", "unload",
/// "format"}` (format: the first unload reader when absent) and `"apply"` entries (a file
/// name, read by the first change log reader, or `{"log": FILE, "format": NAME}`).
pub fn from_config_with(path: &std::path::Path, serving: Serving, ingest: &oliviadb_dli::ingest::Ingest) -> Result<(Server, String), String> {
    use oliviadb_core::vfs::OsVfs;
    use oliviadb_dli::{Runtime, System};
    let base = path.parent().unwrap_or(std::path::Path::new("."));
    let raw: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?).map_err(|e| e.to_string())?;
    for w in unknown_config_key_warnings(&raw) {
        eprintln!("oliviadb-sql: warning: {}: {w}", path.display());
    }
    let rel = |k: &str| raw[k].as_str().map(|v| base.join(v)).ok_or_else(|| format!("{k} missing"));
    let users = users_from_json(&raw["users"], base)?;
    let replica = rel("replica")?;
    let fresh = !replica.exists();
    let mut sys = System::open(OsVfs::arc(), replica.to_str().unwrap(), oliviadb_dli::store_options(None)).map_err(|e| format!("replica: {e}"))?;
    sys.load_library(&rel("library")?).map_err(|e| format!("library: {e}"))?;
    for l in raw["load"].as_array().cloned().unwrap_or_default() {
        let (d, f) = (l["dbd"].as_str().ok_or("load[].dbd missing")?, l["unload"].as_str().ok_or("load[].unload missing")?);
        let reader = ingest.unload(l["format"].as_str()).map_err(|e| format!("load {d}: {e}"))?;
        if !fresh {
            continue;
        }
        let b = std::fs::read(base.join(f)).map_err(|e| format!("{f}: {e}"))?;
        let li = oliviadb_dli::ingest::LoadInput { data: &b, ..Default::default() };
        let n = reader.load(&mut sys, d, &li, Runtime::EBCDIC).map_err(|e| format!("load {d}: {e}"))?.segments;
        eprintln!("oliviadb-sql: loaded {n} segments into {d}");
    }
    for a in raw["apply"].as_array().cloned().unwrap_or_default() {
        let (f, format) = match &a {
            serde_json::Value::String(f) => (f.as_str(), None),
            o => (o["log"].as_str().ok_or("apply[] entries are file names or {\"log\": FILE, \"format\": NAME}")?, o["format"].as_str()),
        };
        let reader = ingest.log(format).map_err(|e| format!("apply {f}: {e}"))?;
        let b = std::fs::read(base.join(f)).map_err(|e| format!("{f}: {e}"))?;
        let r = sys.apply_changes(&mut *reader.source(&b), Runtime::EBCDIC).map_err(|e| format!("apply {f}: {e}"))?;
        eprintln!("oliviadb-sql: applied {} units ({} changes, {} skipped) from {f}", r.units, r.changes, r.skipped);
    }
    let mut dbds: Vec<String> = match raw["databases"].as_array() {
        Some(a) => a.iter().filter_map(|v| v.as_str().map(String::from)).collect(),
        None => users.values().flat_map(|u| u.psb.psb.pcbs.iter().map(|p| p.dbd.clone())).collect(),
    };
    dbds.sort();
    dbds.dedup();
    let names: Vec<&str> = dbds.iter().map(|s| s.as_str()).collect();
    let src = Arc::new(ReplicaSource::new(Arc::new(Mutex::new(sys)), &names, Runtime::EBCDIC)?);
    let key: [u8; 32] = match raw["key_file"].as_str() {
        Some(f) => {
            let k = std::fs::read(base.join(f)).map_err(|e| format!("key_file: {e}"))?;
            oliviadb_memory::crypto::hmac(&k.try_into().map_err(|_| "key_file: 32 bytes expected")?, b"oliviadb-agent opaque names")
        }
        None => oliviadb_memory::crypto::random(),
    };
    let file_key = raw["key_file"].as_str().map(|_| key);
    let secret = salt_secret(file_key, users.values().map(|u| &u.verifier));
    let mut server = Server::new(src, users, serving, key);
    server.salt_secret = secret;
    server.log = log_setting()?;
    server.conn = ConnLimits::from_json(&raw)?;
    server.conn.apply_memory();
    if let Some(t) = raw["tls"].as_object() {
        let rd = |k: &str| -> Result<Vec<u8>, String> {
            let f = t.get(k).and_then(|v| v.as_str()).ok_or_else(|| format!("tls.{k} missing"))?;
            std::fs::read(base.join(f)).map_err(|e| format!("tls.{k}: {e}"))
        };
        server.tls = Some(tls_config(&rd("cert")?, &rd("key")?, require_tls13(&raw)?)?);
    }
    server.require_tls = match &raw["require_tls"] {
        serde_json::Value::Null => server.tls.is_some(),
        serde_json::Value::Bool(b) => *b,
        _ => return Err("require_tls: true or false".into()),
    };
    if server.require_tls && server.tls.is_none() {
        return Err("require_tls: true needs \"tls\"".into());
    }
    if require_tls13(&raw)? && server.tls.is_none() {
        return Err("require_tls13: true needs \"tls\"".into());
    }
    Ok((server, raw["listen"].as_str().unwrap_or("127.0.0.1:5432").to_string()))
}

/// `OLIVIADB_SQL_LOG`: `1` logs statements and errors, `0`, empty or unset does not; any other
/// value is refused, since a statement's literals go into the log.
pub fn log_setting() -> Result<bool, String> {
    log_value(std::env::var_os("OLIVIADB_SQL_LOG").as_deref())
}

fn log_value(v: Option<&std::ffi::OsStr>) -> Result<bool, String> {
    match v.map(|v| v.to_str()) {
        None | Some(Some("" | "0")) => Ok(false),
        Some(Some("1")) => Ok(true),
        _ => Err("OLIVIADB_SQL_LOG: 1 (log statements and errors) or 0".into()),
    }
}

/// A statement or a message as one line of the log: control characters escaped, so that text
/// from a client cannot make a line of its own.
pub fn one_line(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.chars().any(char::is_control) {
        return s.into();
    }
    s.chars().map(|c| if c.is_control() { c.escape_default().to_string() } else { c.to_string() }).collect::<String>().into()
}

#[cfg(test)]
mod audit_tests {
    use super::*;

    #[test]
    fn a_statement_is_audited_by_its_verb_and_tables_never_its_text() {
        let d = |q: &str| describe_stmt(&sql::parse(q).unwrap());
        assert_eq!(
            d("SELECT a FROM Customer c JOIN Account x ON c.id = x.id WHERE c.name = 'Ada'"),
            ("SELECT".into(), vec!["account".into(), "customer".into()])
        );
        assert_eq!(d("select * from (select * from bank.Customer) t"), ("SELECT".into(), vec!["bank.customer".into()]));
        assert_eq!(d("SET statement_timeout = 5").0, "SET");
        assert_eq!(d("BEGIN").0, "BEGIN");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::time::Instant;

    fn pair() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (server, _) = l.accept().unwrap();
        (server, client)
    }

    #[test]
    fn the_sql_log_is_on_for_one_only_and_a_statement_is_one_line() {
        let v = |s: &str| super::log_value(Some(std::ffi::OsStr::new(s)));
        assert_eq!(super::log_value(None), Ok(false));
        assert_eq!((v(""), v("0"), v("1")), (Ok(false), Ok(false), Ok(true)));
        assert!(v("false").is_err() && v("yes").is_err());
        assert_eq!(super::one_line("select 'é'\r\noliviadb-sql: error x"), "select 'é'\\r\\noliviadb-sql: error x");
    }

    #[test]
    fn a_refusal_reaches_a_peer_that_reads() {
        let (server, mut client) = pair();
        refuse(server, "sorry, too many clients already (max_connections 1)", None);
        let mut got = vec![];
        client.read_to_end(&mut got).unwrap();
        assert_eq!(got[0], b'E');
        assert!(String::from_utf8_lossy(&got).contains("53300"));
    }

    /// A client sends its start-up message without waiting. Closing a socket with that message
    /// unread resets the connection, and the peer loses the answer it was given.
    #[test]
    fn a_refusal_reaches_a_peer_that_sent_its_start_up_message() {
        for sent_first in [true, false] {
            let (server, mut client) = pair();
            let start = [0, 0, 0, 8, 0, 3, 0, 0];
            if sent_first {
                client.write_all(&start).unwrap();
                std::thread::sleep(Duration::from_millis(100));
            }
            refuse(server, "sorry, too many clients already (max_connections 1)", None);
            if !sent_first {
                client.write_all(&start).unwrap();
            }
            std::thread::sleep(Duration::from_millis(100));
            let mut got = vec![];
            client.read_to_end(&mut got).unwrap_or_else(|e| panic!("sent first {sent_first}: {e}"));
            assert!(String::from_utf8_lossy(&got).contains("53300"), "sent first {sent_first}: {got:?}");
        }
    }

    /// The accept loop answers a refusal itself: a peer that never reads (its receive window and
    /// the socket's send buffer full) must not hold the loop up, not even for the old one-second
    /// write timeout, or every later connection waits behind it.
    #[test]
    fn a_refusal_to_a_peer_that_never_reads_does_not_block_the_accept_loop() {
        let (server, _client) = pair();
        server.set_nonblocking(true).unwrap();
        let chunk = [0u8; 65536];
        let mut w = &server;
        while w.write(&chunk).is_ok() {}
        while w.write(&chunk[..1]).is_ok() {}
        server.set_nonblocking(false).unwrap();
        let t = Instant::now();
        refuse(server, "sorry, too many clients already (max_connections 1)", None);
        assert!(t.elapsed() < Duration::from_millis(300), "the refusal waited {:?}", t.elapsed());
    }
}

#[cfg(test)]
mod bind_tests {
    #[test]
    fn memory_limit_messages() {
        let refused = "a whole number of bytes from 1 to 18446744073709551615 (there is no \"unlimited\")";
        for bad in ["0", "-1", "\"512MiB\"", "\"unlimited\"", "1.5e6", "18446744073709551616"] {
            let v: serde_json::Value = serde_json::from_str(&format!("{{\"sql_memory_bytes\": {bad}}}")).unwrap();
            let e = ConnLimits::from_json(&v).err().unwrap_or_else(|| panic!("{bad} was taken"));
            assert_eq!(e, format!("sql_memory_bytes: {refused}"), "{bad}");
        }
        let limits = |v: serde_json::Value| ConnLimits::from_json(&v).unwrap().memory_warning();
        let w = limits(serde_json::json!({"statement_memory_bytes": 2147483648u64, "sql_memory_bytes": 1073741824u64})).unwrap();
        assert!(w.starts_with("statement_memory_bytes, 2 GiB (2147483648 bytes), is above sql_memory_bytes, 1 GiB"), "{w}");
        assert!(limits(serde_json::json!({"sql_memory_bytes": 1000})).unwrap().contains("sql_memory_bytes, 1000 bytes"));
        assert_eq!(limits(serde_json::json!({})), None);
    }

    use super::*;

    /// A Bind body after its names. The counts are 16 bits without a sign: a statement may
    /// have 65,535 parameters (PostgreSQL 16 documentation, "Message Formats", Bind).
    fn body(formats: &[i16], values: usize, results: usize) -> Vec<u8> {
        let mut m = (formats.len() as u16).to_be_bytes().to_vec();
        formats.iter().for_each(|f| m.extend(f.to_be_bytes()));
        m.extend((values as u16).to_be_bytes());
        for i in 0..values {
            let v = i.to_string();
            m.extend((v.len() as i32).to_be_bytes());
            m.extend(v.as_bytes());
        }
        m.extend((results as u16).to_be_bytes());
        (0..results).for_each(|_| m.extend(0i16.to_be_bytes()));
        m
    }

    fn parse(m: &[u8], params: usize) -> Result<(Vec<Val>, Vec<i16>), String> {
        bind_values(&mut wire::Body::new(m), &vec![25; params])
    }

    #[test]
    fn counts_over_32767_are_read_whole() {
        for n in [32_767, 32_768, 65_535] {
            let (vals, rf) = parse(&body(&vec![0; n], n, n), n).unwrap();
            assert_eq!((vals.len(), rf.len()), (n, n));
            assert!(matches!(&vals[n - 1], Val::Text(t) if *t == (n - 1).to_string()));
        }
    }

    /// The protocol: no format code, one for all, or one for each parameter; the values are
    /// those of the statement's parameters.
    #[test]
    fn counts_that_do_not_fit_the_statement_are_refused() {
        for (formats, values, params) in [(0, 1, 2), (0, 3, 2), (2, 3, 3)] {
            let e = parse(&body(&vec![0; formats], values, 0), params).unwrap_err();
            assert!(e.starts_with("08P01:"), "{formats} {values} {params}: {e}");
        }
        assert!(parse(&body(&[0], 3, 1), 3).is_ok());
    }
}

#[cfg(test)]
mod describe_tests {
    use super::*;
    use crate::exec::Limits;
    use oliviadb_memory::{Config, Memory, Policy, Viewer};

    /// Describe of a prepared statement comes before Bind (PostgreSQL 16 documentation,
    /// "Message Flow", Extended Query: a Describe of a statement answers its parameters and
    /// columns, no values being known yet). pgJDBC's `getMetaData` and pg8000 do this.
    #[test]
    fn as_of_timestamp_parameter_is_described_without_its_value() {
        let d = std::env::temp_dir().join(format!("oliviadb-sql-describe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let mem = std::sync::Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-describe"))).unwrap());
        let viewer = Viewer { tenant: "acme".into(), principal: "agent-a".into(), teams: vec![] };
        let mut s = crate::memsql::session(mem, viewer, Policy::allow_all(), Default::default(), None, None, Limits::default());
        let st = s.parse("SELECT id, body FROM memory.episodes AS OF TIMESTAMP $1").unwrap();
        let cols = describe(&mut s, &st, &[Val::Null]).unwrap().expect("columns");
        assert_eq!(cols.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["id", "body"]);
    }
}

#[cfg(test)]
mod tls_suites {
    /// TLS 1.2 is offered with ECDHE and an AEAD cipher only; no CBC, no static RSA, no
    /// finite-field DHE.
    #[test]
    fn the_suites_of_the_sql_listeners() {
        let names: Vec<String> = super::tls_provider().cipher_suites.iter().map(|s| format!("{:?}", s.suite())).collect();
        assert_eq!(
            names,
            [
                "TLS13_AES_256_GCM_SHA384",
                "TLS13_AES_128_GCM_SHA256",
                "TLS13_CHACHA20_POLY1305_SHA256",
                "TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384",
                "TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256",
                "TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256",
                "TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384",
                "TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256",
                "TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256",
            ]
        );
    }
}
