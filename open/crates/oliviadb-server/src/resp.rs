// SPDX-License-Identifier: Apache-2.0
//! A Redis-protocol facade over native aggregates (`docs/facades.md`): RESP2 and RESP3
//! (the Redis serialization protocol, redis.io/docs/latest/develop/reference/protocol-spec)
//! on its own listener. A key is a path of the native API (`Customer/C1/Account/A1`), a
//! node is a hash of its fields, `GET` gives the node as JSON and `JSON.GET` its subtree;
//! `MULTI`/`EXEC` is one transaction (all or none), `WATCH` a precondition in it. Every
//! command goes through the native data plane ([`crate::native::handle`]), so the
//! caller's access profile, quota and consistency apply as over HTTP, and every command
//! is audited.
//!
//! TLS 1.3 as for HTTP; plain connections only on a loopback address.

use crate::auth::Caller;
use crate::{App, Problem};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

/// Largest argument (as the HTTP body limit), most arguments and most argument bytes of one command.
const MAX_ARG: usize = 1 << 20;
const MAX_ARGS: usize = 10_000;
const MAX_COMMAND: usize = 8 << 20;
/// Longest line of the protocol (an inline command, a length), as Redis's inline limit.
const MAX_LINE: usize = 64 << 10;
/// Before the client has authenticated: the arguments of a command (`HELLO` with `AUTH` and
/// `SETNAME` has seven) and the size of one (a signed token is a few KiB).
const LOGIN_ARGS: usize = 8;
const LOGIN_ARG: usize = 64 << 10;
/// Most connections that have not authenticated yet (as the SQL listener's `max_connections`).
const MAX_LOGINS: usize = 100;
/// Most keys `KEYS` returns.
const MAX_KEYS: usize = 10_000;

/// A reply.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Simple(String),
    Error(String),
    Int(i64),
    Bulk(Vec<u8>),
    /// A missing value (RESP2 `$-1`, RESP3 `_`).
    Nil,
    Array(Vec<Reply>),
    /// A missing array (RESP2 `*-1`, RESP3 `_`): `EXEC` after a watched key changed.
    NilArray,
    /// RESP3 map; RESP2 sends it as a flat array.
    Map(Vec<(Reply, Reply)>),
}

impl Reply {
    fn ok() -> Reply {
        Reply::Simple("OK".into())
    }

    fn err(s: impl Into<String>) -> Reply {
        Reply::Error(s.into())
    }

    fn text(s: impl Into<String>) -> Reply {
        Reply::Bulk(s.into().into_bytes())
    }

    /// The wire form under protocol 2 or 3.
    pub fn encode(&self, proto: u8, out: &mut Vec<u8>) {
        match self {
            Reply::Simple(s) => out.extend_from_slice(format!("+{s}\r\n").as_bytes()),
            Reply::Error(s) => out.extend_from_slice(format!("-{}\r\n", s.replace(['\r', '\n'], " ")).as_bytes()),
            Reply::Int(i) => out.extend_from_slice(format!(":{i}\r\n").as_bytes()),
            Reply::Bulk(b) => {
                out.extend_from_slice(format!("${}\r\n", b.len()).as_bytes());
                out.extend_from_slice(b);
                out.extend_from_slice(b"\r\n");
            }
            Reply::Nil => out.extend_from_slice(if proto == 3 { b"_\r\n" } else { b"$-1\r\n" }),
            Reply::NilArray => out.extend_from_slice(if proto == 3 { b"_\r\n" } else { b"*-1\r\n" }),
            Reply::Array(a) => {
                out.extend_from_slice(format!("*{}\r\n", a.len()).as_bytes());
                for x in a {
                    x.encode(proto, out);
                }
            }
            Reply::Map(m) => {
                if proto == 3 {
                    out.extend_from_slice(format!("%{}\r\n", m.len()).as_bytes());
                } else {
                    out.extend_from_slice(format!("*{}\r\n", m.len() * 2).as_bytes());
                }
                for (k, v) in m {
                    k.encode(proto, out);
                    v.encode(proto, out);
                }
            }
        }
    }
}

/// Read a line of at most [`MAX_LINE`] bytes into `line`; false at the end of the stream.
async fn read_line<R: AsyncBufRead + Unpin>(r: &mut R, line: &mut Vec<u8>) -> Result<bool, String> {
    line.clear();
    let n = (&mut *r).take(MAX_LINE as u64 + 1).read_until(b'\n', line).await.map_err(|e| e.to_string())?;
    if n > MAX_LINE {
        return Err("line too long".into());
    }
    Ok(n > 0)
}

/// Read one command: an array of bulk strings, or an inline command (words on a line).
/// `None` at the end of the stream. A client not yet authenticated (`login`) sends only small
/// commands.
pub async fn read_command<R: AsyncBufRead + Unpin>(r: &mut R, login: bool) -> Result<Option<Vec<Vec<u8>>>, String> {
    let (max_args, max_arg) = if login { (LOGIN_ARGS, LOGIN_ARG) } else { (MAX_ARGS, MAX_ARG) };
    let mut line = vec![];
    loop {
        if !read_line(r, &mut line).await? {
            return Ok(None);
        }
        while line.last().is_some_and(|c| *c == b'\n' || *c == b'\r') {
            line.pop();
        }
        if !line.is_empty() {
            break;
        }
    }
    if line[0] != b'*' {
        let words: Vec<_> = line.split(|c| c.is_ascii_whitespace()).filter(|w| !w.is_empty()).map(|w| w.to_vec()).collect();
        if words.len() > max_args {
            return Err("too many arguments".into());
        }
        return Ok(Some(words));
    }
    let n: usize = std::str::from_utf8(&line[1..]).ok().and_then(|s| s.parse().ok()).ok_or("invalid multibulk length")?;
    if n > max_args {
        return Err("too many arguments".into());
    }
    let mut args = Vec::with_capacity(n);
    let mut total = 0;
    for _ in 0..n {
        read_line(r, &mut line).await?;
        if line.first() != Some(&b'$') || !line.ends_with(b"\r\n") {
            return Err("expected '$'".into());
        }
        let len: usize = std::str::from_utf8(&line[1..line.len() - 2]).ok().and_then(|s| s.parse().ok()).ok_or("invalid bulk length")?;
        if len > max_arg {
            return Err("invalid bulk length".into());
        }
        total += len;
        if total > MAX_COMMAND {
            return Err("command too long".into());
        }
        let mut b = vec![0u8; len + 2];
        r.read_exact(&mut b).await.map_err(|e| e.to_string())?;
        if !b.ends_with(b"\r\n") {
            return Err("bulk string not terminated".into());
        }
        b.truncate(len);
        args.push(b);
    }
    Ok(Some(args))
}

/// A queued write of `MULTI`.
#[derive(Debug, Clone)]
enum Queued {
    Set { ops: Vec<Value>, nil_on: Option<u16> },
    Hset { op: Value, fields: usize, hmset: bool },
    Del { ops: Vec<Value> },
}

/// One connection's state.
pub struct Conn {
    app: Arc<App>,
    caller: Option<Caller>,
    /// What the connection authenticated with, checked again before each command.
    credential: Option<crate::Credential>,
    proto: u8,
    multi: Option<Vec<Queued>>,
    multi_failed: bool,
    /// The records the queued writes touch and the bytes of their commands, held within the
    /// server's `txn_limits` while the transaction queues.
    multi_records: HashSet<String>,
    multi_bytes: u64,
    /// `WATCH`ed keys and the version each was seen at.
    watched: Vec<(String, u64)>,
    /// `SCAN` cursors: number -> (listing path, the listing's `next`).
    cursors: HashMap<u64, (String, String)>,
    next_cursor: u64,
    peer: String,
    /// `CLIENT ID`: unique per connection of this process.
    id: i64,
    /// `CLIENT SETNAME` / `HELLO ... SETNAME`.
    name: Option<String>,
}

static NEXT_CLIENT_ID: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1);

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// The aggregate record a key is in: its aggregate and root key.
fn record_of(key: &[u8]) -> String {
    text(key).trim_matches('/').split('/').take(2).collect::<Vec<_>>().join("/")
}

/// A field's value as a hash shows it.
fn value_text(v: &Value) -> Reply {
    match v {
        Value::Null => Reply::Nil,
        Value::String(s) => Reply::text(s.clone()),
        v => Reply::text(v.to_string()),
    }
}

/// The reply of a refusal or failure: Redis's error prefixes where one fits.
fn problem_reply(p: &Problem) -> Reply {
    let d = &p.detail;
    match p.status {
        401 => Reply::err(format!("NOAUTH {d}")),
        403 => Reply::err(format!("NOPERM {d}")),
        503 => Reply::err(format!("TRYAGAIN {d}")),
        _ => Reply::err(format!("ERR {d}")),
    }
}

/// The `N` of "... grants at most N nodes per call".
fn grant_limit(detail: &str) -> Option<usize> {
    detail.split("grants at most ").nth(1)?.split(' ').next()?.parse().ok().filter(|n| *n > 0)
}

fn key_path(k: &[u8]) -> String {
    format!("/v1/aggregates/{}", text(k))
}

impl Conn {
    pub fn new(app: Arc<App>, peer: String) -> Conn {
        Conn {
            app,
            caller: None,
            credential: None,
            proto: 2,
            multi: None,
            multi_failed: false,
            multi_records: HashSet::new(),
            multi_bytes: 0,
            watched: vec![],
            cursors: HashMap::new(),
            next_cursor: 1,
            peer,
            id: NEXT_CLIENT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            name: None,
        }
    }

    pub fn proto(&self) -> u8 {
        self.proto
    }

    /// A call of the native data plane.
    async fn call(&self, method: &'static str, path: String, q: BTreeMap<String, String>, body: Value) -> Result<(u16, Value), Problem> {
        // In work until the answer is made, for the shutdown's drain; once it drains a command is
        // refused before it starts (503 shutting-down, retryable: it was not done).
        let Some(_work) = self.app.drain.enter_owned(method != "GET") else { return Err(crate::shutting_down_problem()) };
        let app = self.app.clone();
        let caller = self.caller.clone().expect("authenticated");
        let body = if body.is_null() { vec![] } else { body.to_string().into_bytes() };
        let p2 = path.clone();
        let r = tokio::task::spawn_blocking(move || {
            crate::native::handle(&app, &caller, method, &p2, &q, &body).unwrap_or_else(|| Err(Problem::new(404, "not-found", "not a native aggregate path")))
        })
        .await
        .unwrap_or_else(|e| Err(crate::join_failed(e)));
        let st = match &r {
            Ok((s, _)) => *s,
            Err(p) => p.status,
        };
        crate::audit_line(&self.app, "resp", self.caller.as_ref(), &format!("RESP {method}"), &path, st, None, serde_json::Value::Null);
        r
    }

    async fn txn(&self, ops: Vec<Value>) -> Result<(u16, Value), Problem> {
        self.call("POST", "/v1/txn".into(), BTreeMap::new(), json!({ "ops": ops })).await
    }

    fn authenticate(&mut self, token: &[u8]) -> Reply {
        let header = format!("Bearer {}", text(token));
        match self.app.authenticate(Some(&header)) {
            Ok(c) => {
                self.credential = Some(crate::Credential::new(header));
                crate::audit_line(&self.app, "resp", Some(&c), "RESP AUTH", &self.peer, 200, None, serde_json::Value::Null);
                self.caller = Some(c);
                Reply::ok()
            }
            Err(e) if e.status() == 503 => {
                crate::audit_line(&self.app, "resp", None, "RESP AUTH", &self.peer, 503, None, serde_json::Value::Null);
                problem_reply(&crate::unjudged(e.0))
            }
            Err(e) => {
                crate::audit_line(&self.app, "resp", None, "RESP AUTH", &self.peer, 401, None, serde_json::Value::Null);
                Reply::err(format!("WRONGPASS invalid username-password pair or user is disabled ({})", e.0))
            }
        }
    }

    /// A refused credential is answered after the shared back-off of the client's address.
    async fn slow_refusal(&self, r: Reply) -> Reply {
        if let (Reply::Error(e), Ok(a)) = (&r, self.peer.parse::<SocketAddr>())
            && e.starts_with("WRONGPASS")
        {
            tokio::time::sleep(self.app.backoff.failed(a.ip())).await;
        }
        r
    }

    fn hello(&mut self, args: &[Vec<u8>]) -> Reply {
        let mut i = 1;
        let mut proto = self.proto;
        if let Some(v) = args.get(1) {
            match text(v).parse::<u8>() {
                Ok(p @ (2 | 3)) => proto = p,
                _ => return Reply::err("NOPROTO unsupported protocol version"),
            }
            i = 2;
        }
        while i < args.len() {
            match text(&args[i]).to_ascii_uppercase().as_str() {
                "AUTH" if i + 2 < args.len() => {
                    if let Reply::Error(e) = self.authenticate(&args[i + 2]) {
                        return Reply::Error(e);
                    }
                    i += 3;
                }
                "SETNAME" if i + 1 < args.len() => {
                    match Self::client_name(&args[i + 1]) {
                        Ok(n) => self.name = n,
                        Err(r) => return r,
                    }
                    i += 2
                }
                _ => return Reply::err("ERR syntax error in HELLO"),
            }
        }
        if self.caller.is_none() {
            return Reply::err("NOAUTH HELLO must be called with the client already authenticated, or with AUTH <user> <token>");
        }
        self.proto = proto;
        Reply::Map(vec![
            (Reply::text("server"), Reply::text("oliviadb")),
            (Reply::text("version"), Reply::text(env!("CARGO_PKG_VERSION"))),
            (Reply::text("proto"), Reply::Int(proto as i64)),
            (Reply::text("id"), Reply::Int(self.id)),
            (Reply::text("mode"), Reply::text("standalone")),
            (Reply::text("role"), Reply::text("master")),
            (Reply::text("modules"), Reply::Array(vec![])),
        ])
    }

    /// Fields to write from `HSET` arguments: typed as the node type declares (numbers,
    /// booleans), text otherwise.
    /// A client name: no spaces, newlines or control characters (as Redis); empty clears it.
    fn client_name(b: &[u8]) -> Result<Option<String>, Reply> {
        let n = text(b);
        if n.chars().any(|c| c <= ' ' || c == '\u{7f}') {
            return Err(Reply::err("ERR Client names cannot contain spaces, newlines or special characters."));
        }
        Ok((!n.is_empty()).then_some(n))
    }

    /// A key a node command takes must be the path of a node of a served aggregate: an unknown
    /// type, a bare Redis-style key or a path that names a listing is an error, not a missing
    /// node (issue 418). A well-formed path of an absent or hidden node is not checked here.
    fn node_key(&self, key: &[u8]) -> Result<(), Reply> {
        // Without native data the command goes on to the data plane, which answers it (a draining
        // server says TRYAGAIN first).
        let Some(native) = self.app.native.as_ref() else { return Ok(()) };
        let k = text(key);
        match native.parse(&k, false) {
            Err(p) => Err(Reply::err(format!("ERR {k:?} is not a path of a served aggregate: {}", p.detail))),
            Ok((_, _, Some(_))) => Err(Reply::err(format!("ERR {k:?} names a listing, not a node: use SCAN or KEYS to list it"))),
            Ok(_) => Ok(()),
        }
    }

    fn hset_fields(&self, key: &[u8], pairs: &[Vec<u8>]) -> Result<serde_json::Map<String, Value>, Reply> {
        let native = self.app.native.as_ref().ok_or_else(|| Reply::err("ERR this server serves no native aggregates"))?;
        let path = text(key);
        let (agg, steps, list) = native.parse(&path, false).map_err(|p| problem_reply(&p))?;
        let ty = list.or_else(|| steps.last().map(|s| s.ty)).unwrap_or(0);
        let node = &agg.types[ty].node;
        let mut out = serde_json::Map::new();
        for p in pairs.chunks(2) {
            let (f, v) = (text(&p[0]), text(&p[1]));
            use oliviadb_schema::ir::Type;
            if node.field(&f).is_none() {
                return Err(Reply::err(format!("ERR {} has no field {f}", node.name)));
            }
            let x = match node.field(&f).map(|x| &x.ty) {
                Some(Type::Bool) => match v.as_str() {
                    "true" | "1" => json!(true),
                    "false" | "0" => json!(false),
                    _ => return Err(Reply::err(format!("ERR {f}: true or false (1 or 0)"))),
                },
                Some(Type::Float64) => {
                    serde_json::from_str::<Value>(&v).ok().filter(|x| x.is_number()).ok_or_else(|| Reply::err(format!("ERR {f}: a number")))?
                }
                _ => Value::String(v),
            };
            out.insert(f, x);
        }
        Ok(out)
    }

    /// Parse a write command into a queued form, or a reply when it is malformed.
    fn queue_write(&self, cmd: &str, args: &[Vec<u8>]) -> Result<Queued, Reply> {
        let wrong = || Reply::err(format!("ERR wrong number of arguments for '{}' command", cmd.to_ascii_lowercase()));
        match cmd {
            "SET" => {
                if args.len() < 3 {
                    return Err(wrong());
                }
                let fields: Value = serde_json::from_slice(&args[2]).map_err(|_| Reply::err("ERR the value is the node's fields as a JSON object"))?;
                if !fields.is_object() {
                    return Err(Reply::err("ERR the value is the node's fields as a JSON object"));
                }
                let mut op = "put";
                let mut nil_on = None;
                for a in &args[3..] {
                    match text(a).to_ascii_uppercase().as_str() {
                        "NX" => (op, nil_on) = ("insert", Some(409)),
                        "XX" => (op, nil_on) = ("update", Some(404)),
                        o => return Err(Reply::err(format!("ERR SET option {o} is not supported (NX, XX)"))),
                    }
                }
                Ok(Queued::Set { ops: vec![json!({"op": op, "path": text(&args[1]), "fields": fields})], nil_on })
            }
            "HSET" | "HMSET" => {
                if args.len() < 4 || !args.len().is_multiple_of(2) {
                    return Err(wrong());
                }
                let f = self.hset_fields(&args[1], &args[2..])?;
                let n = f.len();
                Ok(Queued::Hset { op: json!({"op": "put", "merge": true, "path": text(&args[1]), "fields": f}), fields: n, hmset: cmd == "HMSET" })
            }
            "DEL" | "UNLINK" => {
                if args.len() < 2 {
                    return Err(wrong());
                }
                // Issue 553: the same text for the same cause as the reads.
                for k in &args[1..] {
                    self.node_key(k)?;
                }
                Ok(Queued::Del { ops: args[1..].iter().map(|k| json!({"op": "delete", "path": text(k), "if_exists": true})).collect() })
            }
            _ => unreachable!(),
        }
    }

    /// The server's transaction limits.
    fn txn_limits(&self) -> (u64, u64) {
        let t = self.app.access.as_ref().map_or_else(crate::TxnLimits::default, |a| a.txn.clone());
        (u64::from(t.max_records), t.max_bytes as u64)
    }

    /// A write of `MULTI`: refused while it queues when the caller may not write, or when the
    /// queue would pass the server's transaction limits (the profile's scope is applied by the
    /// transaction at `EXEC`).
    fn admit_queued(&mut self, cmd: &str, args: &[Vec<u8>]) -> Result<Queued, Reply> {
        if !self.caller.as_ref().is_some_and(|c| c.identity.profiles.contains(&oliviadb_mcp::Profile::Memory)) {
            return Err(Reply::err(
                "NOPERM writes need the write scope (oliviadb.write): give the API key the `write` scope, or the token the oliviadb.write scope",
            ));
        }
        let queued = self.queue_write(cmd, args)?;
        let keys = if matches!(cmd, "DEL" | "UNLINK") { &args[1..] } else { &args[1..2] };
        let new: HashSet<String> = keys.iter().map(|k| record_of(k)).filter(|r| !self.multi_records.contains(r)).collect();
        let bytes = self.multi_bytes + args.iter().map(|a| a.len() as u64).sum::<u64>();
        let (max_records, max_bytes) = self.txn_limits();
        if (self.multi_records.len() + new.len()) as u64 > max_records {
            return Err(Reply::err(format!("ERR the transaction is over txn_limits.max_records ({max_records})")));
        }
        if bytes > max_bytes {
            return Err(Reply::err(format!("ERR the transaction is over txn_limits.max_bytes ({max_bytes})")));
        }
        self.multi_records.extend(new);
        self.multi_bytes = bytes;
        Ok(queued)
    }

    /// `WATCH`: the watched keys are preconditions of the transaction and stay within its limits.
    fn watch(&mut self, keys: &[Vec<u8>]) -> Reply {
        let all: Vec<String> = self.watched.iter().map(|w| w.0.clone()).chain(keys.iter().map(|k| text(k).trim_matches('/').to_string())).collect();
        let (max_records, max_bytes) = self.txn_limits();
        if all.iter().map(|k| record_of(k.as_bytes())).collect::<HashSet<_>>().len() as u64 > max_records {
            return Reply::err(format!("ERR WATCH: more than {max_records} records (txn_limits.max_records)"));
        }
        if all.iter().map(|k| k.len() as u64).sum::<u64>() > max_bytes {
            return Reply::err(format!("ERR WATCH: the keys are over txn_limits.max_bytes ({max_bytes})"));
        }
        let v = self.visible();
        for k in &all[self.watched.len()..] {
            self.watched.push((k.clone(), v));
        }
        Reply::ok()
    }

    /// Replies of queued writes from a transaction's results (in order).
    fn replies(&self, cmd: &[Queued], results: &[Value]) -> Vec<Reply> {
        let mut i = 0;
        let mut out = vec![];
        for q in cmd {
            match q {
                Queued::Set { ops, .. } => {
                    i += ops.len();
                    out.push(Reply::ok());
                }
                Queued::Hset { fields, hmset, .. } => {
                    let inserted = results.get(i).is_some_and(|r| r["op"] == "insert");
                    i += 1;
                    out.push(if *hmset { Reply::ok() } else { Reply::Int(if inserted { *fields as i64 } else { 0 }) });
                }
                Queued::Del { ops } => {
                    let n = results[i..i + ops.len()].iter().filter(|r| r["deleted"].as_u64().unwrap_or(0) > 0).count();
                    i += ops.len();
                    out.push(Reply::Int(n as i64));
                }
            }
        }
        out
    }

    fn ops_of(q: &Queued) -> Vec<Value> {
        match q {
            Queued::Set { ops, .. } | Queued::Del { ops } => ops.clone(),
            Queued::Hset { op, .. } => vec![op.clone()],
        }
    }

    fn visible(&self) -> u64 {
        self.app.core.memory().state.native_read(|_, v| v)
    }

    /// Handle one command; `true` when the connection is to close after the reply.
    pub async fn command(&mut self, args: Vec<Vec<u8>>) -> (Reply, bool) {
        if args.is_empty() {
            return (Reply::err("ERR empty command"), false);
        }
        let cmd = text(&args[0]).to_ascii_uppercase();
        let wrong = || Reply::err(format!("ERR wrong number of arguments for '{}' command", cmd.to_ascii_lowercase()));
        match cmd.as_str() {
            "QUIT" => return (Reply::ok(), true),
            "AUTH" => {
                let r = match args.len() {
                    2 => self.authenticate(&args[1]),
                    3 => self.authenticate(&args[2]),
                    _ => wrong(),
                };
                return (self.slow_refusal(r).await, false);
            }
            "HELLO" => {
                let r = self.hello(&args);
                return (self.slow_refusal(r).await, false);
            }
            _ => {}
        }
        if self.caller.is_none() {
            return (Reply::err("NOAUTH Authentication required."), false);
        }
        // A key that expired or was removed, a token past its `exp`: the connection ends.
        if let Some(why) = self.credential.as_mut().and_then(|k| k.check(&self.app).err()) {
            self.caller = None;
            self.credential = None;
            self.multi = None;
            self.watched.clear();
            crate::audit_line(&self.app, "resp", None, "RESP", &self.peer, 401, None, serde_json::Value::Null);
            return (Reply::err(format!("NOAUTH {}", why.0)), true);
        }
        if let Err(p) = self.app.audit_gate() {
            // A command refused inside `MULTI` refuses the transaction.
            self.multi_failed = self.multi.is_some();
            return (problem_reply(&p), false);
        }
        if let Some(q) = &mut self.multi
            && !matches!(cmd.as_str(), "EXEC" | "DISCARD" | "MULTI" | "WATCH")
        {
            if matches!(cmd.as_str(), "SET" | "HSET" | "HMSET" | "DEL" | "UNLINK") {
                let _ = q;
                return match self.admit_queued(&cmd, &args) {
                    Ok(w) => {
                        self.multi.as_mut().unwrap().push(w);
                        (Reply::Simple("QUEUED".into()), false)
                    }
                    Err(r) => {
                        self.multi_failed = true;
                        (r, false)
                    }
                };
            }
            self.multi_failed = true;
            return (Reply::err(format!("ERR {cmd} is not queued: a transaction holds writes only (SET, HSET, DEL)")), false);
        }
        let r = match cmd.as_str() {
            "PING" => match args.len() {
                1 => Reply::Simple("PONG".into()),
                2 => Reply::Bulk(args[1].clone()),
                _ => wrong(),
            },
            "ECHO" if args.len() == 2 => Reply::Bulk(args[1].clone()),
            "SELECT" if args.len() == 2 => {
                if text(&args[1]) == "0" {
                    Reply::ok()
                } else {
                    Reply::err("ERR DB index is out of range")
                }
            }
            "CLIENT" => match args.get(1).map(|a| text(a).to_ascii_uppercase()).as_deref() {
                Some("ID") => Reply::Int(self.id),
                Some("GETNAME") => self.name.clone().map_or(Reply::Nil, Reply::text),
                Some("SETNAME") if args.len() == 3 => match Self::client_name(&args[2]) {
                    Ok(n) => {
                        self.name = n;
                        Reply::ok()
                    }
                    Err(r) => r,
                },
                Some("SETINFO" | "NO-EVICT" | "NO-TOUCH") => Reply::ok(),
                _ => Reply::err("ERR CLIENT: ID, GETNAME, SETNAME and SETINFO only"),
            },
            "COMMAND" => Reply::Array(vec![]),
            "GET" if args.len() == 2 => match self.node_key(&args[1]) {
                Err(r) => r,
                Ok(()) => match self.call("GET", key_path(&args[1]), BTreeMap::new(), Value::Null).await {
                    Ok((_, v)) => Reply::text(v.to_string()),
                    Err(p) if p.status == 404 => Reply::Nil,
                    Err(p) => problem_reply(&p),
                },
            },
            "JSON.GET" if args.len() >= 2 => {
                if args[2..].iter().any(|a| !matches!(text(a).as_str(), "$" | ".")) {
                    Reply::err("ERR JSON.GET: the whole node ($ or .) only")
                } else if let Err(r) = self.node_key(&args[1]) {
                    r
                } else {
                    let q = BTreeMap::from([("tree".to_string(), "true".to_string())]);
                    match self.call("GET", key_path(&args[1]), q, Value::Null).await {
                        Ok((_, v)) => Reply::text(v.to_string()),
                        Err(p) if p.status == 404 => Reply::Nil,
                        Err(p) => problem_reply(&p),
                    }
                }
            }
            "EXISTS" if args.len() >= 2 => {
                let mut n = 0;
                for k in &args[1..] {
                    if let Err(r) = self.node_key(k) {
                        return (r, false);
                    }
                    match self.call("GET", key_path(k), BTreeMap::new(), Value::Null).await {
                        Ok(_) => n += 1,
                        Err(p) if p.status == 404 => {}
                        Err(p) => return (problem_reply(&p), false),
                    }
                }
                Reply::Int(n)
            }
            "HGETALL" | "HGET" | "HMGET" | "HLEN" | "HEXISTS" | "HKEYS" | "HVALS" => {
                let need = match cmd.as_str() {
                    "HGETALL" | "HLEN" | "HKEYS" | "HVALS" => args.len() == 2,
                    "HGET" | "HEXISTS" => args.len() == 3,
                    _ => args.len() >= 3,
                };
                if !need {
                    return (wrong(), false);
                }
                if let Err(r) = self.node_key(&args[1]) {
                    return (r, false);
                }
                let fields = match self.call("GET", key_path(&args[1]), BTreeMap::new(), Value::Null).await {
                    Ok((_, v)) => v["fields"].as_object().cloned().unwrap_or_default(),
                    Err(p) if p.status == 404 => serde_json::Map::new(),
                    Err(p) => return (problem_reply(&p), false),
                };
                match cmd.as_str() {
                    "HGETALL" => Reply::Map(fields.iter().map(|(k, v)| (Reply::text(k.clone()), value_text(v))).collect()),
                    "HLEN" => Reply::Int(fields.len() as i64),
                    "HKEYS" => Reply::Array(fields.keys().map(|k| Reply::text(k.clone())).collect()),
                    "HVALS" => Reply::Array(fields.values().map(value_text).collect()),
                    "HGET" => fields.get(&text(&args[2])).map(value_text).unwrap_or(Reply::Nil),
                    "HEXISTS" => Reply::Int(fields.contains_key(&text(&args[2])) as i64),
                    _ => Reply::Array(args[2..].iter().map(|f| fields.get(&text(f)).map(value_text).unwrap_or(Reply::Nil)).collect()),
                }
            }
            "SET" | "HSET" | "HMSET" | "DEL" | "UNLINK" => match self.queue_write(&cmd, &args) {
                Err(r) => r,
                Ok(q) => match self.txn(Self::ops_of(&q)).await {
                    Ok((_, v)) => self.replies(std::slice::from_ref(&q), v["results"].as_array().map(|a| a.as_slice()).unwrap_or(&[])).remove(0),
                    Err(p) if matches!(q, Queued::Set { nil_on: Some(s), .. } if s == p.status) => Reply::Nil,
                    Err(p) => problem_reply(&p),
                },
            },
            "SCAN" => self.scan(&args).await,
            "KEYS" if args.len() == 2 => self.keys(&args[1]).await,
            "MULTI" => {
                if self.multi.is_some() {
                    Reply::err("ERR MULTI calls can not be nested")
                } else {
                    self.multi = Some(vec![]);
                    self.multi_failed = false;
                    self.multi_records.clear();
                    self.multi_bytes = 0;
                    Reply::ok()
                }
            }
            "DISCARD" => {
                if self.multi.take().is_none() {
                    Reply::err("ERR DISCARD without MULTI")
                } else {
                    self.watched.clear();
                    Reply::ok()
                }
            }
            "WATCH" if args.len() >= 2 && self.app.native.as_ref().is_some_and(|n| n.external()) => {
                Reply::err("ERR WATCH is not supported by alternate native storage")
            }
            "WATCH" if args.len() >= 2 => {
                if self.multi.is_some() {
                    Reply::err("ERR WATCH inside MULTI is not allowed")
                } else {
                    self.watch(&args[1..])
                }
            }
            "UNWATCH" => {
                self.watched.clear();
                Reply::ok()
            }
            "EXEC" => self.exec().await,
            _ => Reply::err(format!("ERR unknown command '{}', or wrong number of arguments", text(&args[0]))),
        };
        (r, false)
    }

    async fn exec(&mut self) -> Reply {
        let Some(queued) = self.multi.take() else { return Reply::err("ERR EXEC without MULTI") };
        let watched = std::mem::take(&mut self.watched);
        if std::mem::take(&mut self.multi_failed) {
            return Reply::err("EXECABORT Transaction discarded because of previous errors.");
        }
        if queued.is_empty() && watched.is_empty() {
            return Reply::Array(vec![]);
        }
        let mut ops: Vec<Value> = watched.iter().map(|(p, v)| json!({"op": "unchanged", "path": p, "since": v})).collect();
        for q in &queued {
            ops.extend(Self::ops_of(q));
        }
        match self.txn(ops).await {
            Ok((_, v)) => {
                let results = v["results"].as_array().cloned().unwrap_or_default();
                Reply::Array(self.replies(&queued, &results[watched.len()..]))
            }
            Err(p) if p.status == 412 && p.kind == "precondition-failed" => Reply::NilArray,
            Err(p) => match problem_reply(&p) {
                Reply::Error(e) => Reply::err(format!("EXECABORT Transaction discarded: {e}")),
                r => r,
            },
        }
    }

    /// The listing a `MATCH` pattern names: `<path of a listing>` or that with `/*`.
    fn listing(pat: &str) -> Result<String, Reply> {
        let p = pat.trim_matches('/');
        let p = p.strip_suffix("/*").unwrap_or(p);
        if p.is_empty() || p.contains(['*', '?', '[']) {
            return Err(Reply::err(
                "ERR MATCH names one listing: <aggregate>[/<key>/<type>...] or that with /*, e.g. Customer/C1/Account/* (keys are listed per type, in key order)",
            ));
        }
        Ok(p.to_string())
    }

    /// One page of a listing of at most `count` keys. `cap` is the most the caller's `list` grant
    /// allows per call, once known: `COUNT` is a hint (as in Redis) and `KEYS` pages, so a
    /// request above the grant's limit is lowered to it (issue 419).
    async fn page(&self, listing: &str, after: Option<&str>, count: usize, cap: &mut Option<usize>) -> Result<(Vec<Reply>, Option<String>), Reply> {
        let v = loop {
            let n = count.min(cap.unwrap_or(usize::MAX)).max(1);
            let mut q = BTreeMap::from([("limit".to_string(), n.to_string())]);
            if let Some(a) = after {
                q.insert("after".into(), a.to_string());
            }
            match self.call("GET", format!("/v1/aggregates/{listing}"), q, Value::Null).await {
                Ok((_, v)) => break v,
                // "profile P: list PATH grants at most N nodes per call" (oliviadb-schema guard).
                Err(p) if p.status == 403 && cap.is_none_or(|c| c > 1) => match grant_limit(&p.detail) {
                    Some(m) if m < n => *cap = Some(m),
                    _ => return Err(problem_reply(&p)),
                },
                Err(p) => return Err(problem_reply(&p)),
            }
        };
        let keys = v["nodes"].as_array().map(|a| a.iter().filter_map(|n| n["path"].as_str()).map(Reply::text).collect()).unwrap_or_default();
        Ok((keys, v["next"].as_str().map(String::from)))
    }

    async fn scan(&mut self, args: &[Vec<u8>]) -> Reply {
        if args.len() < 2 {
            return Reply::err("ERR wrong number of arguments for 'scan' command");
        }
        let (mut pat, mut count) = (None, 10usize);
        let mut i = 2;
        while i < args.len() {
            match (text(&args[i]).to_ascii_uppercase().as_str(), args.get(i + 1)) {
                ("MATCH", Some(p)) => pat = Some(text(p)),
                ("COUNT", Some(c)) => match text(c).parse::<usize>() {
                    Ok(n) if n > 0 => count = n.min(1000),
                    _ => return Reply::err("ERR value is not an integer or out of range"),
                },
                _ => return Reply::err("ERR syntax error"),
            }
            i += 2;
        }
        let cursor: u64 = match text(&args[1]).parse() {
            Ok(c) => c,
            Err(_) => return Reply::err("ERR invalid cursor"),
        };
        let (listing, after) = if cursor == 0 {
            let Some(p) = pat else {
                return Reply::err("ERR SCAN needs MATCH <listing>/* (keys are listed per type, e.g. Customer/* or Customer/C1/Account/*)");
            };
            match Self::listing(&p) {
                Ok(l) => (l, None),
                Err(r) => return r,
            }
        } else {
            match self.cursors.remove(&cursor) {
                Some((l, a)) => (l, Some(a)),
                None => return Reply::err("ERR invalid cursor"),
            }
        };
        match self.page(&listing, after.as_deref(), count, &mut None).await {
            Ok((keys, next)) => {
                let c = match next {
                    Some(n) => {
                        let id = self.next_cursor;
                        self.next_cursor += 1;
                        if self.cursors.len() >= 1000 {
                            self.cursors.clear();
                        }
                        self.cursors.insert(id, (listing, n));
                        id
                    }
                    None => 0,
                };
                Reply::Array(vec![Reply::text(c.to_string()), Reply::Array(keys)])
            }
            Err(r) => r,
        }
    }

    async fn keys(&self, pat: &[u8]) -> Reply {
        let listing = match Self::listing(&text(pat)) {
            Ok(l) => l,
            Err(r) => return r,
        };
        let mut all = vec![];
        let mut after = None;
        let mut cap = None;
        loop {
            match self.page(&listing, after.as_deref(), 1000, &mut cap).await {
                Ok((keys, next)) => {
                    all.extend(keys);
                    if all.len() > MAX_KEYS {
                        return Reply::err(format!("ERR more than {MAX_KEYS} keys: use SCAN"));
                    }
                    match next {
                        Some(n) => after = Some(n),
                        None => return Reply::Array(all),
                    }
                }
                Err(r) => return r,
            }
        }
    }
}

/// One connection. Until it has authenticated it must do so by `login_by` (however slowly it
/// sends or reads) and holds its `login` place; past the deadline it is closed.
async fn session<S: AsyncRead + AsyncWrite + Unpin>(app: Arc<App>, s: S, peer: String, login_by: tokio::time::Instant, login: oliviadb_core::waiting::Place) {
    let (rd, mut wr) = tokio::io::split(s);
    let mut rd = BufReader::new(rd);
    let mut c = Conn::new(app, peer);
    let mut login = Some(login);
    // A close that follows an answer: the peer has to get it ([`linger`]).
    let mut answered = false;
    loop {
        let step = async {
            let (reply, close) = match read_command(&mut rd, c.caller.is_none()).await {
                Ok(None) => return false,
                Ok(Some(args)) => c.command(args).await,
                Err(e) => (Reply::err(format!("ERR Protocol error: {e}")), true),
            };
            let mut out = vec![];
            reply.encode(c.proto(), &mut out);
            let sent = wr.write_all(&out).await.is_ok() && wr.flush().await.is_ok();
            answered = sent && close;
            sent && !close
        };
        let go_on = if login.is_some() { tokio::time::timeout_at(login_by, step).await.unwrap_or(false) } else { step.await };
        if !go_on {
            break;
        }
        if c.caller.is_some() {
            login = None;
        }
    }
    if answered {
        linger(&mut rd, &mut wr).await;
    }
}

/// Ends a connection so that the peer gets what was last written to it: the write side is shut
/// down and what the peer sends is read and discarded until it closes, for at most a second and
/// 64 KiB. Closing with input unread resets the connection, and the peer can lose the answer.
async fn linger<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(r: &mut R, w: &mut W) {
    let drain = async {
        let _ = w.shutdown().await;
        let (mut buf, mut read) = ([0u8; 4096], 0);
        while read < 64 << 10 {
            match r.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => read += n,
            }
        }
    };
    let _ = tokio::time::timeout(std::time::Duration::from_secs(1), drain).await;
}

/// Serve the facade on `listener` (TLS when given; plain only on a loopback address).
pub async fn serve(app: Arc<App>, listener: tokio::net::TcpListener, tls: Option<Arc<rustls::ServerConfig>>) -> std::io::Result<()> {
    let local: SocketAddr = listener.local_addr()?;
    if tls.is_none() && !local.ip().is_loopback() {
        return Err(std::io::Error::other("the Redis-protocol facade is served in plain text only on a loopback address; configure TLS"));
    }
    let acceptor = tls.map(tokio_rustls::TlsAcceptor::from);
    // The HTTP listener's connection limits and TLS handshake deadline (spec server-limits.md
    // 8): over a limit the connection is closed at once; a handshake not finished in time ends it.
    let conns = crate::limits::Connections::new();
    let logins = oliviadb_core::waiting::Waiting::new("resp");
    loop {
        let (sock, peer) = listener.accept().await?;
        let l = &app.http;
        let Ok(slot) = conns.admit(Some(peer.ip()), l.max_connections, l.max_connections_per_address) else {
            drop(sock);
            continue;
        };
        let ip = peer.ip();
        let evict = Arc::new(tokio::sync::Notify::new());
        let closer: oliviadb_core::waiting::Closer = {
            let evict = evict.clone();
            Arc::new(move || evict.notify_one())
        };
        let arrival = logins.arrive(ip, MAX_LOGINS, l.max_unauthenticated_per_address, closer);
        // TLS handshake and authentication together, from the accept.
        let login_by = tokio::time::Instant::now() + l.handshake_timeout;
        let (app, acceptor) = (app.clone(), acceptor.clone());
        tokio::spawn(async move {
            let _slot = slot;
            let Some(login) = crate::limits::place(arrival).await else { return };
            let served = async {
                match acceptor {
                    Some(a) => {
                        if let Ok(Ok(s)) = tokio::time::timeout_at(login_by, a.accept(sock)).await {
                            session(app, s, peer.to_string(), login_by, login).await;
                        }
                    }
                    None => session(app, sock, peer.to_string(), login_by, login).await,
                }
            };
            // Told to give up its place: the connection is closed.
            tokio::select! {
                () = evict.notified() => {}
                () = served => {}
            }
        });
    }
}
