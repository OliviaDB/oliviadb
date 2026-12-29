// SPDX-License-Identifier: Apache-2.0
//! DL/I programs through the server (spec/dli-programs.md, docs/network-api.md "DL/I
//! programs"): the native protocol's frames 0x30 to 0x3A run the calls of programs whose
//! `liboliviadb_dli` works in client mode on the server's DL/I system
//! ([`oliviadb_dli_serve::Engine`]). Each connection keeps its programs; a connection that
//! ends ends them abnormally (a call waiting for a lock gives up, the unit of work is backed
//! out, the locks released). A principal schedules the PSBs its grant names.

use crate::Problem;
use crate::auth::Caller;
use crate::wire::{Rd, put_lp, put_varint};
use oliviadb_core::sync::MutexExt;
use oliviadb_dli::compact::{self, Call, Shadow};
use oliviadb_dli::program::{MAX_CALL_GROUP, call_group_shape, call_group_sync_shape};
use oliviadb_dli::psb::PcbKind;
use oliviadb_dli::{Runtime, Status};
use oliviadb_dli_serve::{Batch, Called, Engine, MaskUpdate, Member, Refusal, Revocation, Revoker, Scheduled};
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
    /// Admin-only retrieval diagnostics; same body as DLI_CALL, a JSON reply.
    pub const DLI_EXPLAIN: u8 = 0x40;
    pub const DLI_CALL_GROUP: u8 = 0x41;
    pub const DLI_GROUP_RESULT: u8 = 0x42;
    /// A group closed by a commit point (spec/dli-programs.md 3.7).
    pub const DLI_CALL_GROUP_SYNC: u8 = 0x43;
    pub const DLI_GROUP_SYNC_RESULT: u8 = 0x44;
    /// Independent retrievals through distinct database PCBs (spec/dli-programs.md 3.8).
    pub const DLI_CALL_READS: u8 = 0x45;
    pub const DLI_READS_RESULT: u8 = 0x46;
    /// Compact call frames (spec/dli-programs.md 3.9; HELLO option `dli_compact`): DLI_CALL and
    /// DLI_CALL_AHEAD with the mask and the areas as deltas, and their answers.
    pub const DLI_CALL_C: u8 = 0x47;
    pub const DLI_RESULT_C: u8 = 0x48;
    pub const DLI_CALL_AHEAD_C: u8 = 0x49;
    pub const DLI_RESULTS_C: u8 = 0x4A;

    /// A compact call frame.
    pub fn is_compact(op: u8) -> bool {
        matches!(op, DLI_CALL_C | DLI_CALL_AHEAD_C)
    }

    /// A frame a client sends to run DL/I programs.
    pub fn is_request(op: u8) -> bool {
        matches!(
            op,
            DLI_SCHEDULE
                | DLI_CALL
                | DLI_END
                | DLI_OUTCOME
                | DLI_LIBRARY
                | DLI_LAYOUT
                | DLI_CALL_AHEAD
                | DLI_SETTLE
                | DLI_WATCH
                | DLI_TAKE_BACK
                | DLI_EXPLAIN
                | DLI_CALL_GROUP
                | DLI_CALL_GROUP_SYNC
                | DLI_CALL_READS
                | DLI_CALL_C
                | DLI_CALL_AHEAD_C
        )
    }
}

/// The `pcb` of a DLI_CALL that is INQY through the AIB.
pub const AIB_INQY: u16 = 0xFFFF;

/// The `programs` part of the `dli` section:
///
/// ```json
/// "programs": {"unix": "/run/oliviadb/dli.sock", "lock_timeout_s": null,
///              "grants": {"acme": {"batch-cobol": ["PARTPSB"]}}}
/// ```
#[derive(Debug, Clone, Default)]
pub struct ProgramsConfig {
    /// A Unix socket where the native protocol (without TLS) is served for programs too.
    pub unix: Option<PathBuf>,
    /// The group `unix` is given to (mode 0660); none: its owner's alone.
    pub unix_group: Option<u32>,
    /// The lock wait limit (U3310); none: a call waits until granted or a deadlock is found.
    pub lock_timeout: Option<Duration>,
    /// The most bytes the results run ahead of a GU carry (the database record a program
    /// walks next; spec/dli-programs.md 3.6); none: 256 KiB; 0: no record is run ahead.
    pub record_prefetch_bytes: Option<usize>,
    /// The most bytes the results run ahead by a client's call pattern carry (spec/dli-programs.md
    /// 3.6, "Patterns"); none: 256 KiB; 0: no pattern is run, and the server does not offer it.
    pub pattern_bytes: Option<usize>,
    /// Principal to the PSBs it may schedule, for entries that name no tenant (`crate::dli_who`).
    pub grants: HashMap<String, Vec<String>>,
    /// (tenant, principal) to the PSBs it may schedule.
    pub tenant_grants: HashMap<(String, String), Vec<String>>,
    /// The configured schema when it has access profiles `for program`: the programs run under
    /// them, as under `oliviadb serve --schema` (`spec/schema.md` 6).
    pub profiles: Option<oliviadb_schema::Schema>,
    /// The server's `environment` is `staging`: profiles in observe mode are honoured.
    pub staging: bool,
}

/// Whether a program with this PSB may change a database: a database or GSAM PCB, or a
/// sensitive segment of one, whose PROCOPT holds A (all), I (insert), R (replace), D (delete)
/// or L (load, also in LS). G, K, GS, GO and the P, E, H, N and T options alone only read
/// (IMS 15.5 System Utilities, "Full-function or Fast Path database PCB statement",
/// "GSAM PCB statement" and "SENSEG statement", PROCOPT=;
/// https://www.ibm.com/docs/en/SSEPH2_15.5.0/pdf/IMS_15.5_System_Utilities.pdf). A PCB without
/// PROCOPT= has A, which the parsed PCB already carries.
pub(crate) fn may_update(psb: &oliviadb_dli::psb::Psb) -> bool {
    let updates = |o: &str| o.to_ascii_uppercase().contains(['A', 'I', 'R', 'D', 'L']);
    psb.pcbs
        .iter()
        .filter(|p| p.kind != oliviadb_dli::psb::PcbKind::Tp)
        .any(|p| updates(&p.procopt) || p.sensegs.iter().any(|s| s.procopt.as_deref().is_some_and(updates)))
}

impl ProgramsConfig {
    /// The PSBs `principal` of `tenant` may schedule; `bound`: the tenant of the entries that
    /// name none.
    pub(crate) fn granted(&self, tenant: &str, principal: &str, bound: Option<&str>) -> Vec<&str> {
        let own = self.tenant_grants.get(&(tenant.to_string(), principal.to_string()));
        let old = self.grants.get(principal).filter(|_| bound == Some(tenant));
        let mut out: Vec<&str> = own.into_iter().chain(old).flatten().map(String::as_str).collect();
        out.sort();
        out.dedup();
        out
    }

    fn may_schedule(&self, tenant: &str, principal: &str, psb: &str) -> bool {
        let has = |g: Option<&Vec<String>>| g.is_some_and(|g| g.iter().any(|p| p == psb));
        has(self.tenant_grants.get(&(tenant.to_string(), principal.to_string()))) || (crate::dli_who::bound_is(tenant) && has(self.grants.get(principal)))
    }

    pub fn from_json(v: &serde_json::Value, rel: &dyn Fn(&str) -> PathBuf) -> Result<ProgramsConfig, String> {
        let unix = match &v["unix"] {
            serde_json::Value::Null => None,
            serde_json::Value::String(p) => Some(rel(p)),
            _ => return Err("dli.programs.unix: a path".into()),
        };
        let unix_group = crate::config::group_id(&v["unix_group"], "dli.programs.unix_group")?;
        let lock_timeout = match &v["lock_timeout_s"] {
            serde_json::Value::Null => None,
            n => match n.as_f64() {
                Some(s) if s > 0.0 && s.is_finite() => Some(Duration::from_secs_f64(s)),
                _ => return Err("dli.programs.lock_timeout_s: a positive number of seconds, or null".into()),
            },
        };
        let record_prefetch_bytes = match &v["record_prefetch_bytes"] {
            serde_json::Value::Null => None,
            n => match n.as_u64() {
                Some(b) => Some(b as usize),
                None => return Err("dli.programs.record_prefetch_bytes: a number of bytes (0: off), or null".into()),
            },
        };
        let pattern_bytes = match &v["pattern_bytes"] {
            serde_json::Value::Null => None,
            n => match n.as_u64() {
                Some(b) => Some(b as usize),
                None => return Err("dli.programs.pattern_bytes: a number of bytes (0: off), or null".into()),
            },
        };
        let mut grants = HashMap::new();
        let mut tenant_grants = HashMap::new();
        let names = |name: String, psbs: &serde_json::Value| {
            psbs.as_array()
                .and_then(|a| a.iter().map(|x| x.as_str().map(|s| s.to_ascii_uppercase())).collect::<Option<Vec<_>>>())
                .ok_or_else(|| format!("dli.programs.grants.{name}: a list of PSB names"))
        };
        match &v["grants"] {
            serde_json::Value::Null => {}
            serde_json::Value::Object(o) => {
                for (name, entry) in o {
                    match entry {
                        // A tenant: its principals.
                        serde_json::Value::Object(principals) => {
                            for (principal, psbs) in principals {
                                tenant_grants.insert((name.clone(), principal.clone()), names(format!("{name}.{principal}"), psbs)?);
                            }
                        }
                        psbs => {
                            grants.insert(name.clone(), names(name.clone(), psbs)?);
                        }
                    }
                }
            }
            _ => return Err("dli.programs.grants: an object".into()),
        }
        Ok(ProgramsConfig { unix, unix_group, lock_timeout, record_prefetch_bytes, pattern_bytes, grants, tenant_grants, ..Default::default() })
    }
}

/// The programs of one connection: number to program. A program with a call in flight is
/// claimed by it ([`Claim`]); a second call for it at the same time is refused.
#[derive(Default)]
pub struct ConnPrograms {
    next: u32,
    progs: HashMap<u32, Arc<Prog>>,
    cancels: Vec<Arc<AtomicBool>>,
    /// What both ends hold of each program's PCB for the compact frames (spec 3.9).
    shadows: Shadows,
}

type Shadows = Arc<Mutex<HashMap<(u32, u16), Arc<Shadow>>>>;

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
    let mut c = progs.lock_ok();
    if let Some(e) = engine {
        for t in c.cancels.drain(..) {
            e.cancel(&t);
        }
    }
    c.progs.clear();
    c.shadows.lock_ok().clear();
}

fn refusal(r: Refusal) -> Problem {
    if r.error.contains(oliviadb_dli::system::OUTCOME_UNKNOWN) {
        return Problem::outcome_unknown(None, r.error);
    }
    let mut p = Problem::new(if r.frozen { 503 } else { 422 }, if r.frozen { "unavailable" } else { "invalid-request" }, r.error);
    p.retryable = r.retryable && !r.frozen;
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

/// DLI_CALL_AHEAD's `ahead` on a REPL: carry on the program's read-ahead of a hold walk
/// across this call (spec/dli-programs.md 3.6, "A read-ahead across a REPL").
const KEEP_AHEAD: u16 = 0xFFFF;

/// The answer of a REPL that asked to keep the read-ahead: the call's result, no results ahead,
/// and a last byte 1 when the read-ahead is kept.
fn keep_answer(b: &[u8], kept: bool) -> (u8, Vec<u8>) {
    let mut r = results(b, &[]);
    r.push(u8::from(kept));
    (op::DLI_RESULTS, r)
}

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
    put_lp(b, said(&error).as_bytes());
}

/// An error text of a call as the program may see it: no file name or path (the server's log
/// has them).
fn said(error: &str) -> String {
    oliviadb_core::error::without_files(error).unwrap_or_else(|| error.to_string())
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
/// to be taken back (DLI_TAKE_BACK). By caller and session: a session name means
/// nothing to another caller.
struct Watch {
    conn: u64,
    stream: u32,
    tx: tokio::sync::mpsc::Sender<(Vec<u8>, bool)>,
    /// Take-backs asked and not answered: (program, read-ahead) -> the engine's.
    asked: HashMap<(u32, u32), Revocation>,
}

fn watches() -> &'static Mutex<HashMap<(String, String), Watch>> {
    static W: std::sync::OnceLock<Mutex<HashMap<(String, String), Watch>>> = std::sync::OnceLock::new();
    W.get_or_init(Mutex::default)
}

fn owner_of(caller: &Caller) -> String {
    format!("{}\0{}", caller.identity.tenant, caller.identity.principal)
}

/// The name `session` of this caller's commit points are recorded under; empty when there is none.
fn session_of(caller: &Caller, session: &str) -> String {
    if session.is_empty() { String::new() } else { format!("{}\0{session}", owner_of(caller)) }
}

/// DLI_WATCH on stream `stream` of connection `conn` (whose frames go through `tx`): the
/// session's control stream from now on. False when the connection's HELLO named no session.
pub fn watch(caller: &Caller, session: &str, conn: u64, stream: u32, tx: tokio::sync::mpsc::Sender<(Vec<u8>, bool)>) -> bool {
    if session.is_empty() {
        return false;
    }
    watches().lock_ok().insert((owner_of(caller), session.to_string()), Watch { conn, stream, tx, asked: HashMap::new() });
    true
}

/// Connection `conn` ended: the control stream it held, if any, goes (read-aheads of the
/// session are not run any more; one in flight is settled by the program's next request).
pub fn unwatch(session: &str, conn: u64) {
    watches().lock_ok().retain(|(_, s), x| !(s == session && x.conn == conn));
}

/// How the engine asks the client of program `n` of `session` to take back a read-ahead,
/// when the session has a control stream of the same caller.
fn revoker(caller: &Caller, session: &str, n: u32) -> Option<Revoker> {
    let key = (owner_of(caller), session.to_string());
    if !watches().lock_ok().contains_key(&key) {
        return None;
    }
    Some(Arc::new(move |rv: Revocation| {
        let mut all = watches().lock_ok();
        let Some(w) = all.get_mut(&key) else { return };
        w.asked.insert((n, rv.batch), rv);
        let mut b = n.to_be_bytes().to_vec();
        b.extend_from_slice(&rv.batch.to_be_bytes());
        let _ = w.tx.try_send((crate::wire::frame(op::DLI_TAKE_BACK, w.stream, &b), false));
    }))
}

/// An ordered group read from its frame, claimed, validated, and partly run: `next` members
/// have their results in `bodies`.
pub struct Group {
    claim: Claim,
    pcb: usize,
    served: u16,
    mask: Vec<u8>,
    calls: Vec<(Vec<u8>, Vec<Vec<u8>>)>,
    bodies: Vec<Vec<u8>>,
    next: usize,
    /// The first member's attempt has applied the PCB's mask (a later attempt passes none).
    masked: bool,
    settled: bool,
    /// A group closed by a commit point: its sequence number (0: an ordinary group).
    seq: u64,
    /// A member ended with a nonblank status, an abend or a refusal.
    stopped: bool,
}

/// The most members of a group run on the receiving task ([`frame_now`]): the members are
/// CPU work on the system's memory, and a longer group (a bulk load's inserts) would keep
/// the task from its other connections for milliseconds.
const GROUP_NOW_MAX: usize = 16;

/// Read and validate an ordered group's envelope before attempting its first call. An ordered
/// group is one transport request, not one engine call or a commit point.
fn parse_group(progs: &Mutex<ConnPrograms>, mut r: Rd<'_>, budget: usize, sync: bool) -> Result<Group, Problem> {
    let invalid = |msg| Problem::new(400, "invalid-request", msg);
    let n = r.u32().map_err(bad)?;
    let pcb = r.u16().map_err(bad)? as usize;
    let served = r.u16().map_err(bad)?;
    let mask = r.lp().map_err(bad)?.to_vec();
    let count = r.varint().map_err(bad)?;
    if !(1..=MAX_CALL_GROUP as u64).contains(&count) {
        return Err(invalid("DLI_CALL_GROUP: bad call count"));
    }
    let mut calls = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let func = r.take(4).map_err(bad)?.to_vec();
        let argc = r.varint().map_err(bad)?;
        if !(1..=64).contains(&argc) {
            return Err(invalid("DLI_CALL_GROUP: bad area count"));
        }
        let areas = (0..argc).map(|_| r.lp().map(<[u8]>::to_vec).map_err(bad)).collect::<Result<Vec<_>, _>>()?;
        calls.push((func, areas));
    }
    let seq = if sync { u64_of(&mut r)? } else { 0 };
    if sync && seq == 0 {
        return Err(invalid("DLI_CALL_GROUP_SYNC: the commit point's sequence number is 0"));
    }
    r.end().map_err(bad)?;
    let claim = Claim::of(progs, n)?;
    {
        let s = claim.get();
        let Some(p) = s.program() else { return Err(invalid("DLI_CALL_GROUP: program is not scheduled")) };
        if !pcb.checked_sub(1).and_then(|i| p.pcb_def(i)).is_some_and(|d| d.kind == PcbKind::Db) {
            return Err(invalid("DLI_CALL_GROUP: expected a database PCB"));
        }
        let funcs = calls.iter().map(|(f, _)| p.rt.charset.decode(f)).collect::<Vec<_>>();
        if sync {
            if !call_group_sync_shape(&funcs) {
                return Err(invalid("DLI_CALL_GROUP_SYNC: expected ISRTs, one REPL or one DLET"));
            }
        } else if !call_group_shape(&funcs) {
            return Err(invalid("DLI_CALL_GROUP: expected ISRTs, or REPL/DLET followed by GHU/GHN/GHNP"));
        }
        let mask_len = s.masks[pcb].len();
        let bytes = 16 + calls.iter().map(|(_, a)| 32 + mask_len + a[0].len()).sum::<usize>();
        if bytes > budget {
            return Err(invalid("DLI_CALL_GROUP: reply budget exceeded; use a smaller group"));
        }
    }
    Ok(Group { claim, pcb, served, mask, calls, bodies: vec![], next: 0, masked: false, settled: false, seq, stopped: false })
}

/// Run the members of `g` from where it stands. With `no_wait` (the receiving task) `None`
/// when a member needs to wait for a lock or the system's lock: the group stays as it is, to
/// be run on the blocking pool ([`Engine::call_now`] leaves the first attempt's state, as
/// [`frame_now`]'s single calls do). Otherwise the group's answer.
fn run_group(engine: &Engine, g: &mut Group, no_wait: bool) -> Option<Result<(u8, Vec<u8>), Problem>> {
    let mut s = g.claim.get();
    if !g.settled {
        let served = (g.served != ALL_SERVED).then_some(g.served as usize);
        if no_wait {
            if !engine.try_settle_ahead(&mut s, served) {
                return None;
            }
        } else {
            engine.settle_ahead(&mut s, served);
        }
        g.settled = true;
    }
    let cancel = s.cancel_token();
    while g.next < g.calls.len() {
        if cancel.load(Ordering::Acquire) {
            break;
        }
        let i = g.next;
        let pcb = g.pcb;
        let mask = (!g.masked).then_some(g.mask.as_slice());
        let (func, areas) = &mut g.calls[i];
        let r = if no_wait {
            match engine.call_now(&mut s, func, pcb, mask, areas) {
                Ok(Some(c)) => {
                    g.masked = true;
                    Ok(c)
                }
                Ok(None) => {
                    // The attempt applied the mask when it got as far as the lock.
                    g.masked = true;
                    return None;
                }
                Err(e) => Err(e),
            }
        } else {
            g.masked = true;
            engine.call(&mut s, func, pcb, mask, areas, None)
        };
        let mut b = Vec::new();
        let stop = match r {
            Ok(c) => {
                put_result(&mut b, &c, &s.masks[pcb], &areas[..1]);
                c.status != Status::OK || c.abend.is_some()
            }
            Err(e) => {
                // A server refusal is the last result, not a refusal of the whole group:
                // preceding calls already ran and their results must still be returned.
                b.extend_from_slice(&(-1i32).to_be_bytes());
                b.extend_from_slice(&[0, 0, 0, 0, 0]); // abend, used, mask, areas, updates
                put_lp(&mut b, said(&e.error).as_bytes());
                true
            }
        };
        g.bodies.push(b);
        g.next += 1;
        if stop {
            g.stopped = true;
            break;
        }
    }
    let mut b = Vec::new();
    put_varint(&mut b, g.bodies.len() as u64);
    for item in &g.bodies {
        put_lp(&mut b, item);
    }
    Some(Ok((op::DLI_GROUP_RESULT, b)))
}

fn call_group(engine: &Engine, progs: &Mutex<ConnPrograms>, r: Rd<'_>, budget: usize) -> Result<(u8, Vec<u8>), Problem> {
    let mut g = parse_group(progs, r, budget, false)?;
    run_group(engine, &mut g, false).expect("a group that may wait answers")
}

/// A group closed by a commit point (spec/dli-programs.md 3.7): the members as for
/// DLI_CALL_GROUP, then, when every one ran and returned blank, the commit point DLI_END with
/// `how` 2 makes, before the answer is sent. Never on the receiving task: the commit point waits
/// for the log.
fn call_group_sync(engine: &Engine, session: &str, progs: &Mutex<ConnPrograms>, r: Rd<'_>, budget: usize) -> Result<(u8, Vec<u8>), Problem> {
    let mut g = parse_group(progs, r, budget, true)?;
    let (_, mut b) = run_group(engine, &mut g, false).expect("a group that may wait answers")?;
    let committed = !g.stopped && g.next == g.calls.len();
    if committed {
        let mut s = g.claim.get();
        engine.commit(&mut s, false, Some((session, g.seq))).map_err(refusal)?;
    }
    b.push(committed as u8);
    Ok((op::DLI_GROUP_SYNC_RESULT, b))
}

/// Independent retrievals over distinct database PCBs (spec/dli-programs.md 3.8): validated
/// whole before the first runs, then run in member order as the ordinary calls they are. A
/// member's nonblank status does not stop the others (the PCBs share no position); an abnormal
/// end or a refusal is the last result.
fn call_reads(engine: &Engine, progs: &Mutex<ConnPrograms>, mut r: Rd<'_>, budget: usize) -> Result<(u8, Vec<u8>), Problem> {
    use oliviadb_dli::program::Func;
    let invalid = |msg: &str| Problem::new(400, "invalid-request", msg.to_string());
    let n = r.u32().map_err(bad)?;
    let served = r.u16().map_err(bad)?;
    let count = r.varint().map_err(bad)?;
    if !(2..=64).contains(&count) {
        return Err(invalid("DLI_CALL_READS: 2 to 64 members"));
    }
    /// A member: PCB, function, mask, areas.
    type Member = (usize, Vec<u8>, Vec<u8>, Vec<Vec<u8>>);
    let mut calls: Vec<Member> = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let pcb = r.u16().map_err(bad)? as usize;
        let func = r.take(4).map_err(bad)?.to_vec();
        let mask = r.lp().map_err(bad)?.to_vec();
        let argc = r.varint().map_err(bad)?;
        if argc > 64 {
            return Err(invalid("DLI_CALL_READS: at most 64 areas"));
        }
        let areas = (0..argc).map(|_| r.lp().map(<[u8]>::to_vec).map_err(bad)).collect::<Result<Vec<_>, _>>()?;
        calls.push((pcb, func, mask, areas));
    }
    r.end().map_err(bad)?;
    let claim = Claim::of(progs, n)?;
    let mut s = claim.get();
    {
        let Some(p) = s.program() else { return Err(invalid("DLI_CALL_READS: program is not scheduled")) };
        let mut seen = std::collections::BTreeSet::new();
        let mut bytes = 16;
        for (pcb, func, _, areas) in &calls {
            if !pcb.checked_sub(1).and_then(|i| p.pcb_def(i)).is_some_and(|d| d.kind == PcbKind::Db) {
                return Err(invalid("DLI_CALL_READS: expected a database PCB"));
            }
            if !seen.insert(*pcb) {
                return Err(invalid("DLI_CALL_READS: a database PCB twice"));
            }
            if !matches!(s.db_function(func), Some(Func::Gu | Func::Gn | Func::Gnp)) {
                return Err(invalid("DLI_CALL_READS: expected GU, GN or GNP"));
            }
            bytes += 32 + s.masks[*pcb].len() + areas.first().map_or(0, Vec::len);
        }
        if bytes > budget {
            return Err(invalid("DLI_CALL_READS: reply budget exceeded; use fewer members"));
        }
    }
    engine.settle_ahead(&mut s, (served != ALL_SERVED).then_some(served as usize));
    let mut bodies: Vec<Vec<u8>> = Vec::with_capacity(calls.len());
    for (pcb, func, mask, mut areas) in calls {
        let mut b = Vec::new();
        let stop = match engine.call(&mut s, &func, pcb, Some(&mask), &mut areas, None) {
            Ok(c) => {
                put_result(&mut b, &c, &s.masks[pcb], &areas[..areas.len().min(1)]);
                c.abend.is_some()
            }
            Err(e) => {
                b.extend_from_slice(&(-1i32).to_be_bytes());
                b.extend_from_slice(&[0, 0, 0, 0, 0]);
                put_lp(&mut b, said(&e.error).as_bytes());
                true
            }
        };
        bodies.push(b);
        if stop {
            break;
        }
    }
    let mut b = Vec::new();
    put_varint(&mut b, bodies.len() as u64);
    for item in &bodies {
        put_lp(&mut b, item);
    }
    Ok((op::DLI_READS_RESULT, b))
}

/// The DLI_RESULT body of a database or system service call through `pcb` (spec/dli-programs.md 3.4).
fn call_body(s: &Scheduled, pcb: u16, areas: &[Vec<u8>], c: &Called) -> Vec<u8> {
    let mut b = vec![];
    // A database call writes its I/O area; a system service call any of its areas.
    let written = if pcb == 0 { areas.len() } else { areas.len().min(1) };
    put_result(&mut b, c, &s.masks[pcb as usize], &areas[..written]);
    b
}

/// The DLI_RESULT bodies of the results run ahead of a call.
fn ahead_bodies(more: &[oliviadb_dli_serve::AheadResult]) -> Vec<Vec<u8>> {
    more.iter()
        .map(|x| {
            let mut o = vec![];
            put_result(&mut o, &x.called, &x.mask, std::slice::from_ref(&x.io));
            o
        })
        .collect()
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
fn frame_now_std(app: &crate::App, caller: Option<&Caller>, session: &str, progs: &Mutex<ConnPrograms>, opcode: u8, body: &[u8], budget: usize) -> Now {
    let ahead_frame = opcode == op::DLI_CALL_AHEAD;
    if opcode != op::DLI_CALL && !ahead_frame && opcode != op::DLI_CALL_GROUP {
        return Now::Pool;
    }
    let Some(dli) = app.dli.as_ref() else { return Now::Pool };
    if dli.programs.is_none() {
        return Now::Pool;
    }
    if opcode == op::DLI_CALL_GROUP {
        let engine = dli.engine();
        // A malformed group is `frame`'s to refuse.
        let Ok(mut g) = parse_group(progs, Rd::new(body), budget, false) else { return Now::Pool };
        let fits = g.calls.len() <= GROUP_NOW_MAX && {
            let s = g.claim.get();
            g.calls.iter().all(|(f, _)| engine.may_try(&s, f, g.pcb))
        };
        if !fits {
            return Now::Pool;
        }
        return match run_group(engine, &mut g, true) {
            Some(out) => Now::Done(out),
            None => {
                let engine = engine.clone();
                Now::Rest(Box::new(move || run_group(&engine, &mut g, false).expect("a group that may wait answers")))
            }
        };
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
        // A call pattern (3.6, "Patterns"): whether it is new to the server, and its bytes.
        let pat = if ahead_frame && !r.at_end() { Some((r.u8()? == 1, r.lp()?.to_vec())) } else { None };
        r.end()?;
        Ok(Some((n, pcb, func, seq, mask, areas, served, ahead, pat)))
    })();
    let Ok(Some((n, pcb, func, seq, mask, mut areas, served, ahead, pat))) = parsed else { return Now::Pool };
    let pattern = match pat {
        Some((new, b)) => match oliviadb_dli::pattern::Pattern::decode(&b) {
            Ok(p) => Some((new, p)),
            // A malformed pattern is `frame`'s to refuse.
            Err(_) => return Now::Pool,
        },
        None => None,
    };
    let keep = ahead_frame && ahead == KEEP_AHEAD;
    let ahead = if keep { 0 } else { ahead };
    // A commit point (a sequence number), INQY through the AIB and a read-ahead go the usual
    // way.
    if seq > 0 || pcb == AIB_INQY {
        return Now::Pool;
    }
    // A call that asks for a read-ahead runs it here too ([`Engine::try_read_ahead`]): the
    // batch is CPU work on cached blocks (a few microseconds a call), and answering it on the
    // blocking pool cost a task, a pool thread and two wake-ups.
    if ahead > 0 && (pcb == 0 || caller.is_none()) {
        return Now::Pool;
    }
    let engine = dli.engine();
    let claim = match Claim::of(progs, n) {
        Ok(c) => c,
        Err(p) => return Now::Done(Err(p)),
    };
    let mut s = claim.get();
    if keep {
        if pcb == 0 || !engine.may_try(&s, &func, pcb as usize) {
            return Now::Pool;
        }
        let served = (served != ALL_SERVED).then_some(served as usize);
        let Some(kept) = engine.pause_ahead(&mut s, &func, pcb as usize, served, true) else { return Now::Pool };
        let r = engine.call_now(&mut s, &func, pcb as usize, Some(&mask), &mut areas);
        return match r {
            Ok(Some(c)) => {
                let out = Ok(keep_answer(&call_body(&s, pcb, &areas, &c), kept));
                if engine.resume_ahead(&mut s, true) {
                    Now::Done(out)
                } else {
                    drop(s);
                    let engine = engine.clone();
                    Now::Rest(Box::new(move || {
                        engine.resume_ahead(&mut claim.get(), false);
                        out
                    }))
                }
            }
            Err(r) => {
                if !engine.resume_ahead(&mut s, true) {
                    drop(s);
                    let engine = engine.clone();
                    return Now::Rest(Box::new(move || {
                        engine.resume_ahead(&mut claim.get(), false);
                        Err(refusal(r))
                    }));
                }
                Now::Done(Err(refusal(r)))
            }
            Ok(None) => {
                drop(s);
                let engine = engine.clone();
                Now::Rest(Box::new(move || {
                    let mut s = claim.get();
                    let r = engine.call(&mut s, &func, pcb as usize, None, &mut areas, None);
                    engine.resume_ahead(&mut s, false);
                    let c = r.map_err(refusal)?;
                    Ok(keep_answer(&call_body(&s, pcb, &areas, &c), kept))
                }))
            }
        };
    }
    // The program's last read-ahead is settled first, as `frame` does; when that needs the
    // system's lock another call holds, the whole frame goes to the pool (nothing changed).
    if !engine.may_try(&s, &func, pcb as usize) || !engine.try_settle_ahead(&mut s, (served != ALL_SERVED).then_some(served as usize)) {
        return Now::Pool;
    }
    if ahead > 0
        && !s.has_revoker()
        && let Some(rv) = caller.and_then(|c| revoker(c, session, n))
    {
        engine.set_revoker(&mut s, rv);
    }
    match engine.call_now(&mut s, &func, pcb as usize, Some(&mask), &mut areas) {
        Ok(Some(c)) if ahead > 0 => {
            let b = call_body(&s, pcb, &areas, &c);
            let more = if c.abend.is_none() && matches!(c.status, Status::OK | Status::GA | Status::GK) {
                let (io, ssas) = areas.split_first().map_or((&[][..], &[][..]), |(io, ssas)| (io.as_slice(), ssas));
                if let Some((new, pt)) = &pattern {
                    if *new {
                        oliviadb_core::srvcount::add(&oliviadb_core::srvcount::PATTERN_LEARNED, 1);
                    }
                    engine.try_read_ahead_pattern(&mut s, pcb as usize, pt, ahead as usize, budget.saturating_sub(b.len()))
                } else {
                    engine.try_read_ahead(&mut s, &func, pcb as usize, io, ssas, ahead as usize, budget.saturating_sub(b.len()))
                }
            } else {
                vec![]
            };
            Now::Done(Ok((op::DLI_RESULTS, results(&b, &ahead_bodies(&more)))))
        }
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
/// The members a principal with `grant` may read: those PSBs and every DBD they reach. A DBD is reached when a
/// statement of a member already taken names it (PCB DBDNAME and PROCSEQ, logical parents and sources, index
/// pointers), so that the client can define each PSB it is given.
fn granted_members(members: Vec<Member>, grant: &[&str]) -> Vec<Member> {
    let mut take: Vec<bool> = members.iter().map(|m| m.psb && grant.contains(&m.name.as_str())).collect();
    let mut todo: Vec<usize> = (0..members.len()).filter(|&i| take[i]).collect();
    while let Some(i) = todo.pop() {
        // Comment lines (`*` in column 1) name nothing.
        let words: std::collections::HashSet<String> = members[i]
            .source
            .lines()
            .filter(|l| !l.starts_with('*'))
            .flat_map(|l| l.split(|c: char| !(c.is_alphanumeric() || "$#@_".contains(c))))
            .map(str::to_ascii_uppercase)
            .collect();
        for (j, m) in members.iter().enumerate() {
            if !m.psb && !take[j] && words.contains(&m.name.to_ascii_uppercase()) {
                take[j] = true;
                todo.push(j);
            }
        }
    }
    members.into_iter().zip(take).filter_map(|(m, t)| t.then_some(m)).collect()
}

/// Answer one DL/I frame of connection `progs` (its client's `session`, spec section 3.4):
/// the answer's opcode and body.
///
/// `budget`: the bytes a DLI_RESULTS answer may carry (half the connection's `max_frame`).
#[allow(clippy::too_many_arguments)]
fn frame_std(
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
            crate::native::need(caller, oliviadb_mcp::Profile::Read, "DL/I programs need the read scope (oliviadb.read)")?;
            if !store_ok(&store) {
                return Err(Problem::new(404, "not-found", format!("store {store:?} is not served here")));
            }
            // A principal sees the PSBs of its grant and the DBDs they use, no other member.
            let bound = crate::dli_who::bound_tenant(&app.api_keys(), app.auth.jwt.as_ref()).ok().map(|(t, _)| t);
            let grant = cfg.granted(&caller.identity.tenant, &caller.identity.principal, bound.as_deref());
            let mut b = vec![];
            let members = granted_members(engine.members(), &grant);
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
            let _who = crate::dli_who::enter(app);
            // The same text whether the PSB is not granted or not there: which it is, is not said.
            if !cfg.may_schedule(&caller.identity.tenant, principal, &psb) {
                return Err(Problem::new(403, "forbidden", format!("PSB {psb} is not on the server or not granted to this user")));
            }
            // The grant names the PSB; the scope says whether this caller may change data.
            crate::native::need(caller, oliviadb_mcp::Profile::Read, "DL/I programs need the read scope (oliviadb.read)")?;
            if dli.psb_updates(&psb) {
                let why = format!("PSB {psb} can change data (a PCB of it has PROCOPT A, I, R, D or L): it needs the write scope (oliviadb.write)");
                crate::native::need(caller, oliviadb_mcp::Profile::Memory, &why)?;
            }
            // The grant names the PSB; the scope says whether this caller may change data.
            crate::native::need(caller, oliviadb_mcp::Profile::Read, "DL/I programs need the read scope (oliviadb.read)")?;
            if dli.psb_updates(&psb) {
                let why = format!("PSB {psb} can change data (a PCB of it has PROCOPT A, I, R, D or L): it needs the write scope (oliviadb.write)");
                crate::native::need(caller, oliviadb_mcp::Profile::Memory, &why)?;
            }
            let yes = |k: &str| opts.get(k).is_some_and(|v| matches!(v.as_str(), "1" | "Y" | "y" | "yes" | "true"));
            let mut s = engine.schedule(&psb, rt, Batch { bko: yes("bko"), disk_log: yes("disk_log") }).map_err(refusal)?;
            s.set_honour_q(yes("online"));
            let mut b = vec![];
            let mut c = progs.lock_ok();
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
                let mut all = watches().lock_ok();
                let w = all.get_mut(&(owner_of(caller), session.to_string()));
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
        op::DLI_CALL_GROUP => call_group(engine, progs, r, budget),
        op::DLI_CALL_GROUP_SYNC => call_group_sync(engine, &session_of(caller, session), progs, r, budget),
        op::DLI_CALL_READS => call_reads(engine, progs, r, budget),
        op::DLI_CALL | op::DLI_CALL_AHEAD | op::DLI_EXPLAIN => {
            let explain = opcode == op::DLI_EXPLAIN;
            if explain {
                crate::native::need(caller, oliviadb_mcp::Profile::Admin, "DL/I profiling needs the admin scope")?;
            }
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
            // A call pattern (3.6, "Patterns"): whether it is new to the server, and its bytes.
            let pattern = if ahead_frame && !r.at_end() {
                let new = r.u8().map_err(bad)? == 1;
                let p = oliviadb_dli::pattern::Pattern::decode(r.lp().map_err(bad)?)
                    .map_err(|e| Problem::new(400, "invalid-request", format!("DLI_CALL_AHEAD: {e}")))?;
                Some((new, p))
            } else {
                None
            };
            r.end().map_err(bad)?;
            let keep = ahead_frame && ahead == KEEP_AHEAD && pcb > 0 && pcb != AIB_INQY && seq == 0;
            let ahead = if ahead == KEEP_AHEAD { 0 } else { ahead };
            let claim = Claim::of(progs, n)?;
            let mut s = claim.get();
            if keep {
                let served = (served != ALL_SERVED).then_some(served as usize);
                let kept = engine.pause_ahead(&mut s, &func, pcb as usize, served, false).unwrap_or(false);
                let r = engine.call(&mut s, &func, pcb as usize, Some(&mask), &mut areas, None);
                engine.resume_ahead(&mut s, false);
                let c = r.map_err(refusal)?;
                let mut b = vec![];
                put_result(&mut b, &c, &s.masks[pcb as usize], &areas[..areas.len().min(1)]);
                return Ok(keep_answer(&b, kept));
            }
            if explain {
                use oliviadb_dli::program::Func;
                if pcb == 0 || pcb == AIB_INQY || seq != 0 || !matches!(s.db_function(&func), Some(Func::Gu | Func::Gn | Func::Gnp)) {
                    return Err(Problem::new(400, "invalid-request", "DLI_EXPLAIN takes GU, GN or GNP on a database PCB, without a commit sequence"));
                }
                let (called, stats) = oliviadb_observe::profile(|| engine.call(&mut s, &func, pcb as usize, Some(&mask), &mut areas, None));
                let called = called.map_err(refusal)?;
                let json = serde_json::json!({
                    "plan": {
                        "path": stats.dli.path,
                        "access": stats.dli.access,
                        "index": stats.dli.index,
                        "segments_visited": stats.dli.segments_visited,
                    },
                    "stats": crate::observability::stats_json(&stats),
                    "status": called.status.to_string(),
                    "abended": called.abend.is_some(),
                });
                let mut reply = 200u16.to_be_bytes().to_vec();
                put_lp(&mut reply, json.to_string().as_bytes());
                return Ok((crate::wire::op::JSON, reply));
            }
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
            let scoped = session_of(caller, session);
            let tag = (seq > 0).then_some((scoped.as_str(), seq));
            let c: Called = engine.call(&mut s, &func, pcb as usize, Some(&mask), &mut areas, tag).map_err(refusal)?;
            // A database call writes its I/O area; a system service call any of its areas.
            let written = if pcb == 0 { areas.len() } else { areas.len().min(1) };
            put_result(&mut b, &c, &s.masks[pcb as usize], &areas[..written]);
            if !ahead_frame {
                return Ok((op::DLI_RESULT, b));
            }
            let more = if ahead > 0 && seq == 0 && pcb > 0 && c.abend.is_none() && matches!(c.status, Status::OK | Status::GA | Status::GK) {
                let (io, ssas) = areas.split_first().map_or((&[][..], &[][..]), |(io, ssas)| (io.as_slice(), ssas));
                if let Some((new, pt)) = &pattern {
                    if *new {
                        oliviadb_core::srvcount::add(&oliviadb_core::srvcount::PATTERN_LEARNED, 1);
                    }
                    engine.read_ahead_pattern(&mut s, pcb as usize, pt, ahead as usize, budget.saturating_sub(b.len()))
                } else {
                    engine.read_ahead(&mut s, &func, pcb as usize, io, ssas, ahead as usize, budget.saturating_sub(b.len()))
                }
            } else {
                vec![]
            };
            Ok((op::DLI_RESULTS, results(&b, &ahead_bodies(&more))))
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
            let writes = crate::native::need(caller, oliviadb_mcp::Profile::Memory, "").is_ok();
            let number = engine.call_layout(&mut s, pcb as usize, &json, (variant >= 0).then_some(variant as u32), writes).map_err(refusal)?;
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
            let scoped = session_of(caller, session);
            let tag = (seq > 0).then_some((scoped.as_str(), seq));
            let r = match how {
                0 => engine.commit(&mut s, true, tag),
                2 => engine.commit(&mut s, false, tag),
                _ => engine.backout(&mut s),
            };
            drop(s);
            if how <= 1 {
                // The program ends (an abnormal end is its backout, as it is dropped).
                let mut c = progs.lock_ok();
                c.progs.remove(&n);
                c.shadows.lock_ok().retain(|(p, _), _| *p != n);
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
            let last = engine.outcome(&session_of(caller, session), Some(session)).map_err(refusal)?;
            Ok((op::DLI_DONE, vec![(last >= seq) as u8]))
        }
        o => Err(Problem::new(400, "invalid-request", format!("opcode {o:#04x} is no DL/I request"))),
    }
}

fn compact_bad(e: oliviadb_dli::compact::Bad) -> Problem {
    Problem::new(400, "invalid-request", e.to_string())
}

/// A compact request as the standard one it stands for (spec 3.9): the call, and the body.
fn expand_request(shadows: &Shadows, body: &[u8], limit: usize) -> Result<(Call, Vec<u8>), Problem> {
    let (p, pcb) = compact::peek_call(body).map_err(compact_bad)?;
    let shadow = shadows.lock_ok().get(&(p, pcb)).cloned();
    let (call, rest) = compact::get_call(body, shadow.as_deref(), limit).map_err(compact_bad)?;
    let mut std = vec![];
    compact::put_std_call(&mut std, &call);
    std.extend_from_slice(rest);
    Ok((call, std))
}

/// The answer of a compact request: the standard answer as a compact one, and both ends'
/// shadow of the call's PCB updated. Answers that are no result (a refusal, a diagnostic) go
/// as they are and leave the shadow.
fn compact_answer(shadows: &Shadows, call: &Call, out: Result<(u8, Vec<u8>), Problem>) -> Result<(u8, Vec<u8>), Problem> {
    let (aop, b) = out?;
    let base = (&call.mask[..], &call.areas[..]);
    let (op, body, shadow) = match aop {
        op::DLI_RESULT => {
            let (c, s) = compact::compact_result(&b, base).map_err(compact_bad)?;
            (op::DLI_RESULT_C, c, s)
        }
        op::DLI_RESULTS => {
            let (c, s) = compact::compact_results(&b, base).map_err(compact_bad)?;
            (op::DLI_RESULTS_C, c, s)
        }
        _ => return Ok((aop, b)),
    };
    shadows.lock_ok().insert((call.prog, call.pcb), Arc::new(shadow));
    Ok((op, body))
}

fn standard_opcode(opcode: u8) -> u8 {
    if opcode == op::DLI_CALL_C { op::DLI_CALL } else { op::DLI_CALL_AHEAD }
}

/// Answer one DL/I frame of connection `progs` (its client's `session`, spec section 3.4):
/// the answer's opcode and body. A compact call frame (3.9) is expanded to the standard one,
/// and its answer made compact.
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
    if !op::is_compact(opcode) {
        return frame_std(app, caller, session, progs, opcode, body, budget);
    }
    let shadows = progs.lock_ok().shadows.clone();
    let (call, std) = expand_request(&shadows, body, budget.saturating_mul(2))?;
    let out = frame_std(app, caller, session, progs, standard_opcode(opcode), &std, budget);
    compact_answer(&shadows, &call, out)
}

/// `frame_now_std` for compact call frames too.
pub fn frame_now(app: &crate::App, caller: Option<&Caller>, session: &str, progs: &Mutex<ConnPrograms>, opcode: u8, body: &[u8], budget: usize) -> Now {
    if !op::is_compact(opcode) {
        return frame_now_std(app, caller, session, progs, opcode, body, budget);
    }
    let shadows = progs.lock_ok().shadows.clone();
    // A malformed frame is `frame`'s to refuse.
    let Ok((call, std)) = expand_request(&shadows, body, budget.saturating_mul(2)) else { return Now::Pool };
    match frame_now_std(app, caller, session, progs, standard_opcode(opcode), &std, budget) {
        Now::Done(out) => Now::Done(compact_answer(&shadows, &call, out)),
        Now::Pool => Now::Pool,
        Now::Rest(f) => Now::Rest(Box::new(move || compact_answer(&shadows, &call, f()))),
    }
}
