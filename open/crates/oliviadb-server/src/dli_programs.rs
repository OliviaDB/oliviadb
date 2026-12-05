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
use oliviadb_dli::Runtime;
use oliviadb_dli_serve::{Batch, Called, Engine, MaskUpdate, Refusal, Scheduled};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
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

    /// A frame a client sends to run DL/I programs.
    pub fn is_request(op: u8) -> bool {
        matches!(op, DLI_SCHEDULE | DLI_CALL | DLI_END | DLI_OUTCOME | DLI_LIBRARY | DLI_LAYOUT)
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
/// locked by it; a second call for it at the same time is refused.
#[derive(Default)]
pub struct ConnPrograms {
    next: u32,
    progs: HashMap<u32, Arc<Mutex<Scheduled>>>,
    cancels: Vec<Arc<AtomicBool>>,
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

/// Answer one DL/I frame of connection `progs` (its client's `session`, spec section 3.4):
/// the answer's opcode and body.
pub fn frame(app: &crate::App, caller: &Caller, session: &str, progs: &Mutex<ConnPrograms>, opcode: u8, body: &[u8]) -> Result<(u8, Vec<u8>), Problem> {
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
            c.progs.insert(n, Arc::new(Mutex::new(s)));
            Ok((op::DLI_SCHEDULED, b))
        }
        op::DLI_CALL => {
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
            r.end().map_err(bad)?;
            let prog = progs
                .lock()
                .unwrap()
                .progs
                .get(&n)
                .cloned()
                .ok_or_else(|| Problem::new(404, "not-found", format!("program {n} is not one of this connection's")))?;
            let Ok(mut s) = prog.try_lock() else { return Err(Problem::new(409, "conflict", format!("program {n} has a call in flight"))) };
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
                return Ok((op::DLI_RESULT, b));
            }
            let tag = (seq > 0).then_some((session, seq));
            let c: Called = engine.call(&mut s, &func, pcb as usize, Some(&mask), &mut areas, tag).map_err(refusal)?;
            let rc = if c.abend.is_some() { -2 } else { status_rc(c.status) };
            b.extend_from_slice(&rc.to_be_bytes());
            put_lp(&mut b, c.abend.as_deref().unwrap_or("").as_bytes());
            put_varint(&mut b, c.io_used as u64);
            put_lp(&mut b, &s.masks[pcb as usize]);
            // A database call writes its I/O area; a system service call any of its areas.
            let written = if pcb == 0 { areas.len() } else { areas.len().min(1) };
            put_varint(&mut b, written as u64);
            for (i, a) in areas.iter().take(written).enumerate() {
                put_varint(&mut b, i as u64);
                put_lp(&mut b, a);
            }
            put_updates(&mut b, &c.updates);
            let error = match (&c.abend, &c.error) {
                (_, Some(e)) => e.clone(),
                (Some(a), None) => format!("program ended abnormally: {a}"),
                _ => String::new(),
            };
            put_lp(&mut b, error.as_bytes());
            Ok((op::DLI_RESULT, b))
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
            let prog = progs
                .lock()
                .unwrap()
                .progs
                .get(&n)
                .cloned()
                .ok_or_else(|| Problem::new(404, "not-found", format!("program {n} is not one of this connection's")))?;
            let Ok(mut s) = prog.try_lock() else { return Err(Problem::new(409, "conflict", format!("program {n} has a call in flight"))) };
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
            let prog = progs
                .lock()
                .unwrap()
                .progs
                .get(&n)
                .cloned()
                .ok_or_else(|| Problem::new(404, "not-found", format!("program {n} is not one of this connection's")))?;
            let Ok(mut s) = prog.try_lock() else { return Err(Problem::new(409, "conflict", format!("program {n} has a call in flight"))) };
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
