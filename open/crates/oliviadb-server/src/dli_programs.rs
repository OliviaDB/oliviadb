// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! DL/I programs through the server (spec/dli-programs.md, docs/network-api.md "DL/I
//! programs"): the native protocol's frames 0x30 to 0x3A run the calls of programs whose
//! `liboliviadb_dli` works in client mode on the server's DL/I system
//! ([`oliviadb_dli_serve::Engine`]). Each connection keeps its programs; a connection that
//! ends ends them abnormally (a call waiting for a lock gives up, the unit of work is backed
//! out, the locks released). A principal schedules the PSBs its grant names.

use crate::Problem;
use crate::auth::Caller;
use crate::wire::{Rd, put_lp, put_varint};
use oliviadb_dli::{Runtime, Status};
use oliviadb_dli_serve::{Batch, Called, Engine, MaskUpdate, Refusal, Revocation, Revoker, Scheduled};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The frames (spec/dli-programs.md, section 3).
pub mod op {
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

    /// A frame a client sends to run DL/I programs.
    pub fn is_request(op: u8) -> bool {
        matches!(op, DLI_SCHEDULE | DLI_CALL | DLI_END | DLI_OUTCOME | DLI_LIBRARY | DLI_LAYOUT | DLI_CALL_AHEAD | DLI_SETTLE | DLI_WATCH | DLI_TAKE_BACK)
    }
}

/// The `pcb` of a DLI_CALL that is INQY through the AIB.
pub const AIB_INQY: u16 = 0xFFFF;

/// The `programs` part of the `dli` section:
///
/// ```json
/// "programs": {"unix": "/run/oliviadb/dli.sock", "lock_timeout_s": null,
///              "grants": {"batch-cobol": ["PARTPSB"]}}
/// ```
#[derive(Debug, Clone, Default)]
pub struct ProgramsConfig {
    /// A Unix socket where the native protocol (without TLS) is served for programs too.
    pub unix: Option<PathBuf>,
    /// The lock wait limit (U3310); none: a call waits until granted or a deadlock is found.
    pub lock_timeout: Option<Duration>,
    /// Principal to the PSBs it may schedule.
    pub grants: HashMap<String, Vec<String>>,
}

impl ProgramsConfig {
    pub fn from_json(v: &serde_json::Value, rel: &dyn Fn(&str) -> PathBuf) -> Result<ProgramsConfig, String> {
        let unix = match &v["unix"] {
            serde_json::Value::Null => None,
            serde_json::Value::String(p) => Some(rel(p)),
            _ => return Err("dli.programs.unix: a path".into()),
        };
        let lock_timeout = match &v["lock_timeout_s"] {
            serde_json::Value::Null => None,
            n => match n.as_f64() {
                Some(s) if s > 0.0 && s.is_finite() => Some(Duration::from_secs_f64(s)),
                _ => return Err("dli.programs.lock_timeout_s: a positive number of seconds, or null".into()),
            },
        };
        let mut grants = HashMap::new();
        match &v["grants"] {
            serde_json::Value::Null => {}
            serde_json::Value::Object(o) => {
                for (principal, psbs) in o {
                    let list = psbs
                        .as_array()
                        .and_then(|a| a.iter().map(|x| x.as_str().map(|s| s.to_ascii_uppercase())).collect::<Option<Vec<_>>>())
                        .ok_or_else(|| format!("dli.programs.grants.{principal}: a list of PSB names"))?;
                    grants.insert(principal.clone(), list);
                }
            }
            _ => return Err("dli.programs.grants: an object".into()),
        }
        Ok(ProgramsConfig { unix, lock_timeout, grants })
    }
}

/// The programs of one connection: number to program. A program with a call in flight is
/// claimed by it ([`Claim`]); a second call for it at the same time is refused.
#[derive(Default)]
pub struct ConnPrograms {
    next: u32,
    progs: HashMap<u32, Arc<Prog>>,
    cancels: Vec<Arc<AtomicBool>>,
}

/// A scheduled program and whether a call of it is in flight. The claim, not the mutex,
/// marks the call in flight: a call tried on the connection's task that must wait for a lock
/// goes on on the blocking pool ([`frame_now`]), and stays in flight across the hand-off.
pub struct Prog {
    s: Mutex<Scheduled>,
    busy: AtomicBool,
}

/// A program claimed for one call; the claim ends when this is dropped.
pub struct Claim(Arc<Prog>);

impl Claim {
    fn of(progs: &Mutex<ConnPrograms>, n: u32) -> Result<Claim, Problem> {
        let prog = progs
            .lock()
            .unwrap()
            .progs
            .get(&n)
            .cloned()
            .ok_or_else(|| Problem::new(404, "not-found", format!("program {n} is not one of this connection's")))?;
        if prog.busy.swap(true, Ordering::AcqRel) {
            return Err(Problem::new(409, "conflict", format!("program {n} has a call in flight")));
        }
        Ok(Claim(prog))
    }

    fn get(&self) -> std::sync::MutexGuard<'_, Scheduled> {
        // Only the claim's holder locks it: never contended.
        self.0.s.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::Release);
    }
}

impl ConnPrograms {
    pub fn is_empty(&self) -> bool {
        self.progs.is_empty()
    }
}

/// The connection ended: calls waiting for locks give up; the programs are backed out as
/// they are dropped (now, or when their call in flight returns).
pub fn end_connection(engine: Option<&Arc<Engine>>, progs: &Mutex<ConnPrograms>) {
    let mut c = progs.lock().unwrap();
    if let Some(e) = engine {
        for t in c.cancels.drain(..) {
            e.cancel(&t);
        }
    }
    c.progs.clear();
}

fn refusal(r: Refusal) -> Problem {
    let mut p = Problem::new(if r.frozen { 503 } else { 422 }, if r.frozen { "unavailable" } else { "invalid-request" }, r.error);
    p.retryable = r.retryable;
    p
}

fn bad(e: crate::wire::ProtoErr) -> Problem {
    Problem::new(400, "invalid-request", format!("a malformed DL/I frame: {}", e.detail))
}

fn u64_of(r: &mut Rd) -> Result<u64, Problem> {
    Ok(u64::from_be_bytes(r.take(8).map_err(bad)?.try_into().unwrap()))
}

fn status_rc(st: oliviadb_dli::Status) -> i32 {
    if st.is_ok() { 0 } else { ((st.0[0] as i32) << 8) | st.0[1] as i32 }
}

fn put_updates(b: &mut Vec<u8>, updates: &[MaskUpdate]) {
    put_varint(b, updates.len() as u64);
    for u in updates {
        b.extend_from_slice(&(u.pcb as u16).to_be_bytes());
        b.extend_from_slice(&u.status.0);
        put_lp(b, u.segname.as_deref().unwrap_or("").as_bytes());
    }
}

/// DLI_SETTLE's and DLI_CALL_AHEAD's `served` when every result of the last read-ahead was
/// given (or there was none).
const ALL_SERVED: u16 = 0xFFFF;

/// A DLI_RESULT body: return code, abend, bytes of the I/O area used, the PCB mask, the
/// areas the call wrote (from the first), the other masks' statuses, the error text.
fn put_result(b: &mut Vec<u8>, c: &Called, mask: &[u8], written: &[Vec<u8>]) {
    let rc = if c.abend.is_some() { -2 } else { status_rc(c.status) };
    b.extend_from_slice(&rc.to_be_bytes());
    put_lp(b, c.abend.as_deref().unwrap_or("").as_bytes());
    put_varint(b, c.io_used as u64);
    put_lp(b, mask);
    put_varint(b, written.len() as u64);
    for (i, a) in written.iter().enumerate() {
        put_varint(b, i as u64);
        put_lp(b, a);
    }
    put_updates(b, &c.updates);
    let error = match (&c.abend, &c.error) {
        (_, Some(e)) => e.clone(),
        (Some(a), None) => format!("program ended abnormally: {a}"),
        _ => String::new(),
    };
    put_lp(b, error.as_bytes());
}

/// A DLI_RESULTS body: the call's DLI_RESULT body, then the results run ahead of it.
fn results(first: &[u8], more: &[Vec<u8>]) -> Vec<u8> {
    let mut b = vec![];
    put_lp(&mut b, first);
    put_varint(&mut b, more.len() as u64);
    for m in more {
        put_lp(&mut b, m);
    }
    b
}

/// The control connections of DL/I sessions (spec/dli-programs.md 3.6): a client that is run
/// ahead of keeps one, on which it sent DLI_WATCH, and the server asks there for read-aheads
/// to be taken back (DLI_TAKE_BACK). By session; only the caller who opened it may use it.
struct Watch {
    owner: String,
    conn: u64,
    stream: u32,
    tx: tokio::sync::mpsc::Sender<(Vec<u8>, bool)>,
    /// Take-backs asked and not answered: (program, read-ahead) -> the engine's.
    asked: HashMap<(u32, u32), Revocation>,
}

fn watches() -> &'static Mutex<HashMap<String, Watch>> {
    static W: std::sync::OnceLock<Mutex<HashMap<String, Watch>>> = std::sync::OnceLock::new();
    W.get_or_init(Mutex::default)
}

fn owner_of(caller: &Caller) -> String {
    format!("{}/{}", caller.identity.tenant, caller.identity.principal)
}

/// DLI_WATCH on stream `stream` of connection `conn` (whose frames go through `tx`): the
/// session's control stream from now on. False when the connection's HELLO named no session.
pub fn watch(caller: &Caller, session: &str, conn: u64, stream: u32, tx: tokio::sync::mpsc::Sender<(Vec<u8>, bool)>) -> bool {
    if session.is_empty() {
        return false;
    }
    watches().lock().unwrap().insert(session.to_string(), Watch { owner: owner_of(caller), conn, stream, tx, asked: HashMap::new() });
    true
}

/// Connection `conn` ended: the control stream it held, if any, goes (read-aheads of the
/// session are not run any more; one in flight is settled by the program's next request).
pub fn unwatch(session: &str, conn: u64) {
    let mut w = watches().lock().unwrap();
    if w.get(session).is_some_and(|x| x.conn == conn) {
        w.remove(session);
    }
}

/// How the engine asks the client of program `n` of `session` to take back a read-ahead,
/// when the session has a control stream of the same caller.
fn revoker(caller: &Caller, session: &str, n: u32) -> Option<Revoker> {
    let owner = owner_of(caller);
    if !watches().lock().unwrap().get(session).is_some_and(|w| w.owner == owner) {
        return None;
    }
    let session = session.to_string();
    Some(Arc::new(move |rv: Revocation| {
        let mut all = watches().lock().unwrap();
        let Some(w) = all.get_mut(&session) else { return };
        w.asked.insert((n, rv.batch), rv);
        let mut b = n.to_be_bytes().to_vec();
        b.extend_from_slice(&rv.batch.to_be_bytes());
        let _ = w.tx.try_send((crate::wire::frame(op::DLI_TAKE_BACK, w.stream, &b), false));
    }))
}

/// The DLI_RESULT body of a database or system service call through `pcb` (spec/dli-programs.md 3.4).
fn call_body(s: &Scheduled, pcb: u16, areas: &[Vec<u8>], c: &Called) -> Vec<u8> {
    let mut b = vec![];
    // A database call writes its I/O area; a system service call any of its areas.
    let written = if pcb == 0 { areas.len() } else { areas.len().min(1) };
    put_result(&mut b, c, &s.masks[pcb as usize], &areas[..written]);
    b
}

/// The answer to a call that ran no read-ahead: DLI_RESULT, or for DLI_CALL_AHEAD a
/// DLI_RESULTS with no results ahead (spec/dli-programs.md 3.6).
fn answer(ahead_frame: bool, b: Vec<u8>) -> (u8, Vec<u8>) {
    if ahead_frame { (op::DLI_RESULTS, results(&b, &[])) } else { (op::DLI_RESULT, b) }
}

/// The rest of a call, on the blocking pool: the answer's opcode and body.
pub type Rest = Box<dyn FnOnce() -> Result<(u8, Vec<u8>), Problem> + Send>;

/// What [`frame_now`] did with a frame.
pub enum Now {
    /// Answered on the receiving task.
    Done(Result<(u8, Vec<u8>), Problem>),
    /// Not a frame it runs: [`frame`] on the blocking pool.
    Pool,
    /// A call that must wait for a lock (or for the DL/I system's mutex): the rest of the
    /// call, to run on the blocking pool. The program stays claimed until it ran.
    Rest(Rest),
}

/// A DLI_CALL, or a DLI_CALL_AHEAD that asks for no read-ahead, tried on the task that
/// received it ([`Engine::call_now`]: retrievals through full-function database PCBs, never
/// a commit point): its answer when it needed no wait. The server's per-call CPU went mostly
/// to the hand-offs of the blocking pool (a task, a pool thread woken through a condition
/// variable, the task woken again; docs/benchmarks.md, "Server CPU per call"), not to the
/// call. A call that meets a record only another program's read-ahead holds asks for it to
/// be taken back in that first attempt, as [`Engine::call`]'s attempts do, and waits for the
/// answer on the pool.
pub fn frame_now(app: &crate::App, progs: &Mutex<ConnPrograms>, opcode: u8, body: &[u8]) -> Now {
    let ahead_frame = opcode == op::DLI_CALL_AHEAD;
    if opcode != op::DLI_CALL && !ahead_frame {
        return Now::Pool;
    }
    let Some(dli) = app.dli.as_ref() else { return Now::Pool };
    if dli.programs.is_none() {
        return Now::Pool;
    }
    // The frame's fields as `frame` reads them; anything unusual is `frame`'s to answer.
    let parsed = (|| -> Result<_, crate::wire::ProtoErr> {
        let mut r = Rd::new(body);
        let n = r.u32()?;
        let pcb = r.u16()?;
        let func = r.take(4)?.to_vec();
        let seq = u64::from_be_bytes(r.take(8)?.try_into().expect("8 bytes"));
        let mask = r.lp()?.to_vec();
        let count = r.varint()?;
        if count > 64 {
            return Ok(None);
        }
        let mut areas: Vec<Vec<u8>> = Vec::with_capacity(count as usize);
        for _ in 0..count {
            areas.push(r.lp()?.to_vec());
        }
        let (served, ahead) = if ahead_frame { (r.u16()?, r.u16()?) } else { (ALL_SERVED, 0) };
        r.end()?;
        Ok(Some((n, pcb, func, seq, mask, areas, served, ahead)))
    })();
    let Ok(Some((n, pcb, func, seq, mask, mut areas, served, ahead))) = parsed else { return Now::Pool };
    // A commit point (a sequence number), INQY through the AIB and a read-ahead go the usual
    // way.
    if seq > 0 || pcb == AIB_INQY || ahead > 0 {
        return Now::Pool;
    }
    let engine = dli.engine();
    let claim = match Claim::of(progs, n) {
        Ok(c) => c,
        Err(p) => return Now::Done(Err(p)),
    };
    let mut s = claim.get();
    // The program's last read-ahead is settled first, as `frame` does; when that needs the
    // system's lock another call holds, the whole frame goes to the pool (nothing changed).
    if !engine.may_try(&s, &func, pcb as usize) || !engine.try_settle_ahead(&mut s, (served != ALL_SERVED).then_some(served as usize)) {
        return Now::Pool;
    }
    match engine.call_now(&mut s, &func, pcb as usize, Some(&mask), &mut areas) {
        Ok(Some(c)) => Now::Done(Ok(answer(ahead_frame, call_body(&s, pcb, &areas, &c)))),
        Err(r) => Now::Done(Err(refusal(r))),
        Ok(None) => {
            drop(s);
            let engine = engine.clone();
            Now::Rest(Box::new(move || {
                let mut s = claim.get();
                // The mask is in place (the first attempt applied it), the areas as that
                // attempt left them: the attempts of one `call`.
                let c = engine.call(&mut s, &func, pcb as usize, None, &mut areas, None).map_err(refusal)?;
                Ok(answer(ahead_frame, call_body(&s, pcb, &areas, &c)))
            }))
        }
    }
}
/// Answer one DL/I frame of connection `progs` (its client's `session`, spec section 3.4):
/// the answer's opcode and body.
///
/// `budget`: the bytes a DLI_RESULTS answer may carry (half the connection's `max_frame`).
#[allow(clippy::too_many_arguments)]
pub fn frame(
    app: &crate::App,
    caller: &Caller,
    session: &str,
    progs: &Mutex<ConnPrograms>,
    opcode: u8,
    body: &[u8],
    budget: usize,
) -> Result<(u8, Vec<u8>), Problem> {
    let Some(dli) = app.dli.as_ref() else { return Err(Problem::new(404, "not-found", "this server serves no DL/I system")) };
    let Some(cfg) = dli.programs.as_ref() else { return Err(Problem::new(404, "not-found", "this server does not run DL/I programs (dli.programs)")) };
    let engine = dli.engine();
    let store_ok = |s: &str| s.is_empty() || s == dli.store_name();
    let mut r = Rd::new(body);
    match opcode {
        op::DLI_LIBRARY => {
            let store = r.str().map_err(bad)?.to_string();
            r.end().map_err(bad)?;
            if !store_ok(&store) {
                return Err(Problem::new(404, "not-found", format!("store {store:?} is not served here")));
            }
            let mut b = vec![];
            let members = engine.members();
            put_varint(&mut b, members.len() as u64);
            for m in &members {
                b.push(m.psb as u8);
                put_lp(&mut b, m.name.as_bytes());
                b.extend_from_slice(&m.hash.to_be_bytes());
                put_lp(&mut b, m.source.as_bytes());
            }
            Ok((op::DLI_MEMBERS, b))
        }
        op::DLI_SCHEDULE => {
            let store = r.str().map_err(bad)?.to_string();
            let psb = r.str().map_err(bad)?.to_ascii_uppercase();
            let rt = match r.u8().map_err(bad)? {
                0 => Runtime::EBCDIC,
                1 => Runtime::ASCII_BE,
                2 => Runtime::ASCII_LE,
                o => return Err(Problem::new(400, "invalid-request", format!("runtime {o}: 0, 1 or 2"))),
            };
            let opts = r.map().map_err(bad)?;
            r.end().map_err(bad)?;
            if !store_ok(&store) {
                return Err(Problem::new(404, "not-found", format!("store {store:?} is not served here")));
            }
            let principal = &caller.identity.principal;
            if !cfg.grants.get(principal).is_some_and(|g| g.contains(&psb)) {
                return Err(Problem::new(403, "forbidden", format!("principal {principal} may not schedule PSB {psb}")));
            }
            let yes = |k: &str| opts.get(k).is_some_and(|v| matches!(v.as_str(), "1" | "Y" | "y" | "yes" | "true"));
            let s = engine.schedule(&psb, rt, Batch { bko: yes("bko"), disk_log: yes("disk_log") }).map_err(refusal)?;
            let mut b = vec![];
            let mut c = progs.lock().unwrap();
            c.next += 1;
            let n = c.next;
            b.extend_from_slice(&n.to_be_bytes());
            put_varint(&mut b, s.masks.len() as u64);
            for (i, m) in s.masks.iter().enumerate() {
                b.push(if i == 0 { 0 } else { 1 });
                put_lp(&mut b, m);
            }
            c.cancels.push(s.cancel_token());
            c.progs.insert(n, Arc::new(Prog { s: Mutex::new(s), busy: AtomicBool::new(false) }));
            Ok((op::DLI_SCHEDULED, b))
        }
        op::DLI_TAKE_BACK => {
            // spec/dli-programs.md 3.6: the client stopped giving results of the program's
            // read-ahead after `given`.
            let n = r.u32().map_err(bad)?;
            let batch = r.u32().map_err(bad)?;
            let given = r.u16().map_err(bad)?;
            r.end().map_err(bad)?;
            let rv = {
                let mut all = watches().lock().unwrap();
                let w = all.get_mut(session).filter(|w| w.owner == owner_of(caller));
                w.and_then(|w| w.asked.remove(&(n, batch)))
            };
            if let Some(rv) = rv {
                engine.revoked(rv, given as usize);
            }
            Ok((op::DLI_DONE, vec![0]))
        }
        op::DLI_SETTLE => {
            // spec/dli-programs.md 3.6: of the program's last read-ahead, `served` results
            // were given to the program.
            let n = r.u32().map_err(bad)?;
            let served = r.u16().map_err(bad)?;
            r.end().map_err(bad)?;
            let claim = Claim::of(progs, n)?;
            let mut s = claim.get();
            engine.settle_ahead(&mut s, (served != ALL_SERVED).then_some(served as usize));
            Ok((op::DLI_DONE, vec![0]))
        }
        op::DLI_CALL | op::DLI_CALL_AHEAD => {
            let ahead_frame = opcode == op::DLI_CALL_AHEAD;
            let n = r.u32().map_err(bad)?;
            let pcb = r.u16().map_err(bad)?;
            let func = r.take(4).map_err(bad)?.to_vec();
            let seq = u64_of(&mut r)?;
            let mask = r.lp().map_err(bad)?.to_vec();
            let count = r.varint().map_err(bad)?;
            if count > 64 {
                return Err(Problem::new(400, "invalid-request", format!("{count} areas: at most 64")));
            }
            let mut areas: Vec<Vec<u8>> = vec![];
            for _ in 0..count {
                areas.push(r.lp().map_err(bad)?.to_vec());
            }
            // DLI_CALL_AHEAD (spec/dli-programs.md 3.6): how many results of the program's
            // last read-ahead it was given, and how many calls to run ahead of this one.
            let (served, ahead) = if ahead_frame { (r.u16().map_err(bad)?, r.u16().map_err(bad)?) } else { (ALL_SERVED, 0) };
            r.end().map_err(bad)?;
            let claim = Claim::of(progs, n)?;
            let mut s = claim.get();
            engine.settle_ahead(&mut s, (served != ALL_SERVED).then_some(served as usize));
            if ahead_frame
                && ahead > 0
                && !s.has_revoker()
                && let Some(rv) = revoker(caller, session, n)
            {
                engine.set_revoker(&mut s, rv);
            }
            let mut b = vec![];
            if pcb == AIB_INQY {
                // INQY through the AIB: the AIB then, if given, the I/O area.
                let mut it = areas.into_iter();
                let mut aib = it.next().ok_or_else(|| Problem::new(400, "invalid-request", "INQY through the AIB without the AIB"))?;
                let mut io = it.next();
                let (rc, error, updates) = engine.inquire_aib(&mut s, &mut aib, io.as_deref_mut()).map_err(refusal)?;
                b.extend_from_slice(&rc.to_be_bytes());
                put_lp(&mut b, b"");
                put_varint(&mut b, 0);
                put_lp(&mut b, b"");
                let written: Vec<Vec<u8>> = std::iter::once(aib).chain(io).collect();
                put_varint(&mut b, written.len() as u64);
                for (i, a) in written.iter().enumerate() {
                    put_varint(&mut b, i as u64);
                    put_lp(&mut b, a);
                }
                put_updates(&mut b, &updates);
                put_lp(&mut b, error.unwrap_or_default().as_bytes());
                return Ok(if ahead_frame { (op::DLI_RESULTS, results(&b, &[])) } else { (op::DLI_RESULT, b) });
            }
            let tag = (seq > 0).then_some((session, seq));
            let c: Called = engine.call(&mut s, &func, pcb as usize, Some(&mask), &mut areas, tag).map_err(refusal)?;
            // A database call writes its I/O area; a system service call any of its areas.
            let written = if pcb == 0 { areas.len() } else { areas.len().min(1) };
            put_result(&mut b, &c, &s.masks[pcb as usize], &areas[..written]);
            if !ahead_frame {
                return Ok((op::DLI_RESULT, b));
            }
            let more = if ahead > 0 && seq == 0 && pcb > 0 && c.abend.is_none() && matches!(c.status, Status::OK | Status::GA | Status::GK) {
                let (io, ssas) = areas.split_first().map_or((&[][..], &[][..]), |(io, ssas)| (io.as_slice(), ssas));
                engine.read_ahead(&mut s, &func, pcb as usize, io, ssas, ahead as usize, budget.saturating_sub(b.len()))
            } else {
                vec![]
            };
            let bodies: Vec<Vec<u8>> = more
                .iter()
                .map(|x| {
                    let mut o = vec![];
                    put_result(&mut o, &x.called, &x.mask, std::slice::from_ref(&x.io));
                    o
                })
                .collect();
            Ok((op::DLI_RESULTS, results(&b, &bodies)))
        }
        op::DLI_LAYOUT => {
            // A call site's layout (spec/dli-programs.md 3.5): the I/O area of the program's
            // next call through `pcb`, registered in its database.
            let n = r.u32().map_err(bad)?;
            let pcb = r.u16().map_err(bad)?;
            let variant = r.u32().map_err(bad)? as i32;
            let json =
                std::str::from_utf8(r.lp().map_err(bad)?).map_err(|_| Problem::new(400, "invalid-request", "DLI_LAYOUT: the layout is not UTF-8"))?.to_string();
            r.end().map_err(bad)?;
            let claim = Claim::of(progs, n)?;
            let mut s = claim.get();
            let number = engine.call_layout(&mut s, pcb as usize, &json, (variant >= 0).then_some(variant as u32)).map_err(refusal)?;
            Ok((op::DLI_LAYOUT_NUMBER, number.to_be_bytes().to_vec()))
        }
        op::DLI_END => {
            let n = r.u32().map_err(bad)?;
            let how = r.u8().map_err(bad)?;
            let seq = u64_of(&mut r)?;
            r.end().map_err(bad)?;
            if how > 3 {
                return Err(Problem::new(400, "invalid-request", format!("DLI_END how {how}: 0 to 3")));
            }
            let claim = Claim::of(progs, n)?;
            let mut s = claim.get();
            let tag = (seq > 0).then_some((session, seq));
            let r = match how {
                0 => engine.commit(&mut s, true, tag),
                2 => engine.commit(&mut s, false, tag),
                _ => engine.backout(&mut s),
            };
            drop(s);
            if how <= 1 {
                // The program ends (an abnormal end is its backout, as it is dropped).
                progs.lock().unwrap().progs.remove(&n);
            }
            r.map_err(refusal)?;
            Ok((op::DLI_DONE, vec![0]))
        }
        op::DLI_OUTCOME => {
            let seq = u64_of(&mut r)?;
            r.end().map_err(bad)?;
            if session.is_empty() {
                return Err(Problem::new(400, "invalid-request", "DLI_OUTCOME on a connection whose HELLO named no dli_session"));
            }
            let last = engine.outcome(session).map_err(refusal)?;
            Ok((op::DLI_DONE, vec![(last >= seq) as u8]))
        }
        o => Err(Problem::new(400, "invalid-request", format!("opcode {o:#04x} is no DL/I request"))),
    }
}
