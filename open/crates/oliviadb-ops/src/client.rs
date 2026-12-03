// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! A client of the DL/I server ([`crate::server`]) and what it reports when the server
//! dies (docs/operations.md, "When the server process dies").
//!
//! A call never waits for ever on a dead server: the connection's end is seen at once. No
//! call is repeated automatically: the PCB positions and locks died with the server, so
//!
//! * a database call or a rollback that was in flight, or the next request after the server
//!   died, gives [`ClientError::ServerLost`] with [`Lost::UnitOfWork`]: everything since the
//!   last sync point is rolled back; the program restarts from its last checkpoint after
//!   [`Client::reconnect`];
//! * a sync point (or the program's end) whose answer did not come: the client reconnects
//!   (until [`Client::reconnect_timeout`]), asks the new server whether that sync point
//!   committed (its sequence number is recorded with the commit) and reports
//!   [`Lost::SyncCommitted`] or [`Lost::UnitOfWork`].
//!
//! Every such error is retryable: after a reconnect the work can be done again.

use crate::wire::{self, obj, s};
use oliviadb_core::json::Json;
use oliviadb_shm::client::{Failure, LocalClient};
use std::io::BufReader;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lost {
    /// The unit of work since the last sync point is gone (rolled back by the restart);
    /// `updates` tells whether the program had made calls in it.
    UnitOfWork { updates: bool },
    /// The sync point that went unanswered did commit; the program's positions are gone.
    SyncCommitted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientError {
    /// The server process died (the connection ended without an answer).
    ServerLost { during: String, lost: Lost },
    /// The server refused the request.
    Refused { error: String, retryable: bool, frozen: bool },
    /// The server could not be reached again.
    Unreachable(String),
}

impl ClientError {
    pub fn is_retryable(&self) -> bool {
        match self {
            ClientError::ServerLost { .. } | ClientError::Unreachable(_) => true,
            ClientError::Refused { retryable, .. } => *retryable,
        }
    }
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientError::ServerLost { during, lost } => write!(f, "the server died during {during}: {lost:?} (retryable)"),
            ClientError::Refused { error, retryable, frozen } => write!(f, "{error} (retryable: {retryable}, frozen: {frozen})"),
            ClientError::Unreachable(e) => write!(f, "server unreachable: {e} (retryable)"),
        }
    }
}

/// The answer to a database call.
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: String,
    pub io: Vec<u8>,
    pub mask: Vec<u8>,
    pub frozen: bool,
    /// Under a profile in observe mode: why the profile would have refused the call.
    pub observed: Option<String>,
}

/// How a program on the server's node waits for the answers of the local call path
/// (docs/operations.md, "The local call path"): `Poll` spins (the lowest latency, a core
/// busy on each side while calls come), `Wake` sleeps (a byte over the socket each way).
pub use oliviadb_shm::client::Mode as LocalMode;

enum Target {
    Tcp(String),
    Local(PathBuf, LocalMode),
}

enum Conn {
    Tcp(BufReader<TcpStream>, TcpStream),
    Local(Box<LocalClient>),
}

pub struct Client {
    target: Target,
    pub session: String,
    conn: Option<Conn>,
    psb: Option<String>,
    /// The server run this client talks to.
    pub instance: String,
    /// The last sync point's sequence number known committed.
    pub committed: u64,
    /// Calls made since the last sync point.
    dirty: bool,
    pub reconnect_timeout: Duration,
}

fn session_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("{t:x}.{}.{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed))
}

enum Fail {
    Lost,
    Refused(ClientError),
}

impl Client {
    /// A client over TCP.
    pub fn connect(addr: &str) -> Result<Client, ClientError> {
        Client::with_target(Target::Tcp(addr.to_string()))
    }

    /// A client of the local call path: attach at the server's Unix socket `path` and call
    /// through shared memory.
    pub fn connect_local(path: &Path, mode: LocalMode) -> Result<Client, ClientError> {
        Client::with_target(Target::Local(path.to_path_buf(), mode))
    }

    fn with_target(target: Target) -> Result<Client, ClientError> {
        let mut c = Client {
            target,
            session: session_id(),
            conn: None,
            psb: None,
            instance: String::new(),
            committed: 0,
            dirty: false,
            reconnect_timeout: Duration::from_secs(30),
        };
        c.open().map_err(|e| ClientError::Unreachable(e.to_string()))?;
        Ok(c)
    }

    fn open(&mut self) -> std::io::Result<()> {
        match &self.target {
            Target::Tcp(addr) => {
                let t = TcpStream::connect(addr)?;
                t.set_nodelay(true)?;
                self.conn = Some(Conn::Tcp(BufReader::new(t.try_clone()?), t));
                let h = self.raw(&obj([("op", s("hello")), ("session", s(self.session.clone()))])).map_err(|_| std::io::Error::other("no answer to hello"))?;
                self.instance = h.get("instance").and_then(|v| v.as_str()).unwrap_or("").to_string();
            }
            Target::Local(path, mode) => {
                let l = LocalClient::attach(path, *mode, &self.session)?;
                self.instance = l.hello.get("instance").and_then(|v| v.as_str()).unwrap_or("").to_string();
                self.conn = Some(Conn::Local(Box::new(l)));
            }
        }
        Ok(())
    }

    /// One request and its answer; `Err(Lost)` when the connection ends without one.
    fn raw(&mut self, req: &Json) -> Result<Json, Fail> {
        let r = match self.conn.as_mut() {
            None => return Err(Fail::Lost),
            Some(Conn::Tcp(r, w)) => {
                if wire::send(w, req).is_err() {
                    Err(Fail::Lost)
                } else {
                    match wire::recv(r) {
                        Ok(Some(j)) => judge(j).map_err(Fail::Refused),
                        _ => Err(Fail::Lost),
                    }
                }
            }
            Some(Conn::Local(l)) => match l.request(req) {
                Ok(j) => judge(j).map_err(Fail::Refused),
                Err(Failure::Lost) => Err(Fail::Lost),
                Err(Failure::Protocol(e)) => Err(Fail::Refused(protocol(&e))),
            },
        };
        if matches!(r, Err(Fail::Lost)) {
            self.conn = None;
        }
        r
    }

    fn lost_uow(&mut self, during: &str) -> ClientError {
        let updates = self.dirty;
        self.dirty = false;
        ClientError::ServerLost { during: during.into(), lost: Lost::UnitOfWork { updates } }
    }

    /// Schedule a program with PSB `psb`; returns the database PCBs' DBD names (PCB 1 is
    /// the first).
    pub fn schedule(&mut self, psb: &str) -> Result<Vec<String>, ClientError> {
        self.psb = Some(psb.to_string());
        self.dirty = false;
        match self.raw(&obj([("op", s("schedule")), ("psb", s(psb))])) {
            Ok(j) => Ok(j
                .get("pcbs")
                .and_then(|v| v.as_arr())
                .unwrap_or(&[])
                .iter()
                .map(|p| p.get("dbd").and_then(|v| v.as_str()).unwrap_or("").to_string())
                .collect()),
            Err(Fail::Refused(e)) => Err(e),
            Err(Fail::Lost) => Err(self.lost_uow("schedule")),
        }
    }

    /// A DL/I call on PCB `pcb` (0: the I/O PCB) with the I/O area `io` and SSAs (bytes in
    /// the server's character set).
    pub fn call(&mut self, func: &str, pcb: usize, io: &[u8], ssas: &[&[u8]]) -> Result<Reply, ClientError> {
        if let Some(Conn::Local(l)) = self.conn.as_mut() {
            self.dirty = true;
            let mut f = [b' '; 4];
            for (d, b) in f.iter_mut().zip(func.bytes()) {
                *d = b;
            }
            let pcb = u16::try_from(pcb).map_err(|_| protocol("PCB number out of range"))?;
            let r = match l.call(&f, pcb, io, ssas) {
                Ok(Ok(r)) => {
                    Ok(Reply { status: String::from_utf8_lossy(&r.status).into_owned(), io: r.io, mask: r.mask, frozen: r.frozen, observed: r.observed })
                }
                Ok(Err(j)) => match judge(j) {
                    Ok(_) => Err(Fail::Refused(protocol("a call answered without its result"))),
                    Err(e) => Err(Fail::Refused(e)),
                },
                Err(Failure::Lost) => Err(Fail::Lost),
                Err(Failure::Protocol(e)) => Err(Fail::Refused(protocol(&e))),
            };
            return match r {
                Ok(r) => Ok(r),
                Err(Fail::Refused(e)) => Err(e),
                Err(Fail::Lost) => {
                    self.conn = None;
                    Err(self.lost_uow(&format!("a {func} call")))
                }
            };
        }
        let req = obj([
            ("op", s("call")),
            ("func", s(func)),
            ("pcb", Json::Int(pcb as i64)),
            ("io", s(wire::hex(io))),
            ("ssas", Json::Arr(ssas.iter().map(|x| s(wire::hex(x))).collect())),
        ]);
        self.dirty = true;
        match self.raw(&req) {
            Ok(j) => {
                let g = |k: &str| j.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
                Ok(Reply {
                    status: g("status"),
                    io: wire::unhex(&g("io")).unwrap_or_default(),
                    mask: wire::unhex(&g("mask")).unwrap_or_default(),
                    frozen: j.get("frozen").and_then(|v| v.as_bool()).unwrap_or(false),
                    observed: j.get("observed").and_then(|v| v.as_str()).map(String::from),
                })
            }
            Err(Fail::Refused(e)) => Err(e),
            Err(Fail::Lost) => Err(self.lost_uow(&format!("a {func} call"))),
        }
    }

    /// Back out to the last sync point.
    pub fn rollback(&mut self) -> Result<(), ClientError> {
        match self.raw(&obj([("op", s("rollback"))])) {
            Ok(_) => {
                self.dirty = false;
                Ok(())
            }
            Err(Fail::Refused(e)) => Err(e),
            Err(Fail::Lost) => Err(self.lost_uow("rollback")),
        }
    }

    /// A sync point: commit the unit of work. Returns its sequence number.
    pub fn sync(&mut self) -> Result<u64, ClientError> {
        self.end_uow("sync")
    }

    /// End the program normally (its unit of work committed).
    pub fn term(&mut self) -> Result<u64, ClientError> {
        let r = self.end_uow("term");
        if r.is_ok() {
            self.psb = None;
        }
        r
    }

    fn end_uow(&mut self, op: &str) -> Result<u64, ClientError> {
        let seq = self.committed + 1;
        match self.raw(&obj([("op", s(op)), ("seq", s(seq.to_string()))])) {
            Ok(_) => {
                self.committed = seq;
                self.dirty = false;
                Ok(seq)
            }
            Err(Fail::Refused(e)) => {
                self.dirty = false;
                Err(e)
            }
            Err(Fail::Lost) => {
                // The outcome is unknown: ask the server once it is back.
                let updates = self.dirty;
                self.dirty = false;
                let during = if op == "sync" { "a sync point" } else { "the program's end" };
                self.reconnect_bare()?;
                let j = match self.raw(&obj([("op", s("outcome")), ("session", s(self.session.clone()))])) {
                    Ok(j) => j,
                    Err(Fail::Refused(e)) => return Err(e),
                    Err(Fail::Lost) => return Err(ClientError::Unreachable("the server died again".into())),
                };
                let last: u64 = j.get("last_committed").and_then(|v| v.as_str()).and_then(|v| v.parse().ok()).unwrap_or(0);
                if last >= seq {
                    self.committed = seq;
                    Err(ClientError::ServerLost { during: during.into(), lost: Lost::SyncCommitted })
                } else {
                    Err(ClientError::ServerLost { during: during.into(), lost: Lost::UnitOfWork { updates } })
                }
            }
        }
    }

    fn reconnect_bare(&mut self) -> Result<(), ClientError> {
        let t0 = Instant::now();
        loop {
            match self.open() {
                Ok(()) => return Ok(()),
                Err(e) if t0.elapsed() > self.reconnect_timeout => return Err(ClientError::Unreachable(e.to_string())),
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    }

    /// Connect again (waiting for the server to come back, up to the reconnect timeout)
    /// and schedule the same program: positions start afresh.
    pub fn reconnect(&mut self) -> Result<(), ClientError> {
        self.reconnect_bare()?;
        if let Some(p) = self.psb.clone() {
            self.schedule(&p)?;
        }
        Ok(())
    }

    /// A request answered as JSON (`status`, `stats`, `unfreeze`, ...).
    pub fn admin(&mut self, op: &str, extra: Vec<(&str, Json)>) -> Result<Json, ClientError> {
        let mut m: std::collections::BTreeMap<String, Json> = extra.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        m.insert("op".into(), s(op));
        match self.raw(&Json::Obj(m)) {
            Ok(j) => Ok(j),
            Err(Fail::Refused(e)) => Err(e),
            Err(Fail::Lost) => Err(ClientError::ServerLost { during: op.into(), lost: Lost::UnitOfWork { updates: false } }),
        }
    }
}

fn protocol(e: &str) -> ClientError {
    ClientError::Refused { error: format!("local call path: {e}"), retryable: false, frozen: false }
}

/// An answer of the line protocol: the object when it says ok, else the refusal.
fn judge(j: Json) -> Result<Json, ClientError> {
    if j.get("ok").and_then(|v| v.as_bool()) == Some(true) {
        Ok(j)
    } else {
        Err(ClientError::Refused {
            error: j.get("error").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            retryable: j.get("retryable").and_then(|v| v.as_bool()).unwrap_or(false),
            frozen: j.get("frozen").and_then(|v| v.as_bool()).unwrap_or(false),
        })
    }
}
