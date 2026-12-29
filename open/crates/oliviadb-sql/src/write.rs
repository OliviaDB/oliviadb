// SPDX-License-Identifier: Apache-2.0
//! Writes as DL/I calls (docs/sql.md, "Writes as DL/I calls"): INSERT, UPDATE and DELETE on
//! data described by a DBD/PSB, run as the calls a DL/I program would issue, under the
//! session's profile PSB scheduled on the server's engine, beside the programs and under
//! the same program isolation.
//!
//! * INSERT is an ISRT under the parent the ancestor key columns name (qualified SSAs on
//!   the sequence fields, the inserted segment's unqualified). The segment is built in the
//!   I/O area from the columns, "the new segment fields must be in the same order and of the
//!   same length as defined for the segment" (IMS 15.5 Application Programming APIs, ISRT
//!   call, PDF p.36: <https://www.ibm.com/docs/en/SSEPH2_15.5.0/pdf/IMS_15.5_Application_Programming_APIs.pdf>).
//!   Bytes no field covers are blanks of the data's character set (OliviaDB's choice, the
//!   manuals leave it to the program). Status GE ("for an ISRT call, DL/I cannot find one of
//!   the parents of the segment being inserted", IMS 15.5 Messages and Codes Volume 4, GE,
//!   PDF p.166: <https://www.ibm.com/docs/en/SSEPH2_15.5.0/pdf/IMS_15.5_Messages_and_Codes_Volume_4_IMS_Component_Codes.pdf>)
//!   is SQLSTATE 23503 foreign_key_violation; II ("an ISRT call that tried to insert a
//!   segment that already exists", same manual, II, PDF p.168) is 23505 unique_violation.
//! * UPDATE is a GHU on the row's concatenated key, then a REPL of the segment with the set
//!   fields encoded as the read path decodes them; every other byte is written back as it was
//!   read (APIs, REPL call, PDF p.41). Key columns cannot be set: "You cannot change a
//!   segment's key field" (Messages and Codes Volume 4, DA, PDF p.159); refused with 0A000
//!   before any call.
//! * DELETE is a GHU, then a DLET, which removes "the held segment, along with all its
//!   physical dependents from the database, regardless of whether your program is sensitive
//!   to all of these segments" (APIs, DLET call, PDF p.20).
//! * Rights: the PROCOPT of the segment's SENSEG, else of its PCB: I inserts, R replaces, D
//!   deletes, A all (IMS 13 Application Programming, "Preventing a program from updating data:
//!   processing options",
//!   <https://www.ibm.com/docs/SSEPH2_13.1.0/com.ibm.ims13.doc.apg/ims_processingoptions.htm>);
//!   without it 42501 insufficient_privilege, and the engine's AM (Messages and Codes Volume 4,
//!   AM, PDF p.149) is 42501 too.
//! * A row an UPDATE or DELETE read that another unit of work changed or deleted before this
//!   one held it is refused with 40001 serialization_failure, as PostgreSQL refuses it at
//!   REPEATABLE READ (PostgreSQL 16 documentation, 13.2.2). A deadlock (the engine ends the
//!   requester U0777) is 40P01 deadlock_detected, the lock wait limit (U3310) 55P03
//!   lock_not_available (PostgreSQL 16 documentation, Appendix A).

use crate::data::WriteOp;
use crate::model::{ColSrc, Rights, Table, TableKind, column_layout, typed};
use crate::value::{SqlType, Val};
use oliviadb_core::Txn;
use oliviadb_dli::psb::Psb;
use oliviadb_dli::{Runtime, Status};
use oliviadb_dli_serve::{Called, Engine, Scheduled};
use oliviadb_dli_view::layout::{Enc, FieldLayout, SegLayout, encode};
use oliviadb_dli_view::replica::ReplicaSource;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// The writes of one session: its profile PSB, scheduled at the first write of a unit of
/// work and ended (committed or backed out) with it.
pub struct Writer {
    pub engine: Arc<Engine>,
    pub psb: Arc<Psb>,
    unit: Mutex<Option<Scheduled>>,
    /// Changed by every call and end of the unit of work: when [`Writer::own`] must copy again.
    calls: AtomicU64,
    /// The unit of work's uncommitted changes as last copied, and the generation they are of.
    own: Mutex<(u64, Option<Arc<Vec<Txn>>>)>,
}

impl Writer {
    pub fn new(engine: Arc<Engine>, psb: Arc<Psb>) -> Writer {
        Writer { engine, psb, unit: Mutex::new(None), calls: AtomicU64::new(1), own: Mutex::new((0, None)) }
    }

    /// The uncommitted changes of the open unit of work, one per database of the system (by
    /// its index), for the session's statements to read on top of the committed state: a
    /// statement sees what earlier statements of its transaction wrote (PostgreSQL 16
    /// documentation, 13.2.1 "Read Committed Isolation Level"). `None` without an open unit.
    pub fn own(&self) -> Option<Arc<Vec<Txn>>> {
        let g = self.calls.load(Ordering::SeqCst);
        let mut c = self.own.lock().unwrap();
        if c.0 != g {
            let u = self.unit.lock().unwrap();
            c.1 = u.as_ref().and_then(|s| s.program()).map(|p| Arc::new((0..).map_while(|i| p.txn(i).cloned()).collect()));
            c.0 = g;
        }
        c.1.clone()
    }

    /// End the unit of work: its commit point (`commit`) or its backout.
    pub fn end(&self, commit: bool) -> Result<(), String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let Some(mut s) = self.unit.lock().unwrap().take() else { return Ok(()) };
        if commit {
            self.engine.commit(&mut s, true, None).map_err(|r| {
                // 40003: statement_completion_unknown.
                let code = if r.error.contains(oliviadb_dli::system::OUTCOME_UNKNOWN) { "40003" } else { "XX000" };
                format!("{code}:{r}")
            })
        } else {
            let _ = self.engine.backout(&mut s);
            Ok(())
        }
    }

    /// One call of the unit of work on PCB `pcb` (1: the PSB's first), scheduling it first.
    fn call(&self, rt: Runtime, func: &str, pcb: usize, areas: &mut [Vec<u8>]) -> Result<Status, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut g = self.unit.lock().unwrap();
        if g.is_none() {
            *g = Some(self.engine.schedule_psb(self.psb.clone(), rt).map_err(|r| format!("XX000:the profile PSB {} was not scheduled: {r}", self.psb.name))?);
        }
        let s = g.as_mut().unwrap();
        let r: Result<Called, String> = self
            .engine
            .call(s, &rt.charset.encode(func.as_bytes()), pcb, None, areas, None)
            .map_err(|r| if r.frozen { format!("55000:writes are frozen: {r}") } else { format!("XX000:{r}") });
        match r {
            Ok(c) => match c.abend {
                None => Ok(c.status),
                Some(a) => {
                    // The engine backed the unit of work out; it ends here.
                    *g = None;
                    let e = c.error.unwrap_or_default();
                    Err(if a.contains("0777") {
                        format!(
                            "40P01:deadlock detected: {func} waited for a record a DL/I program holds, which waits for this unit of work (abnormal end {a}; the unit of work is backed out)"
                        )
                    } else if a.contains("3310") {
                        format!("55P03:lock not available: {e} (the unit of work is backed out)")
                    } else {
                        format!("XX000:{func} ended abnormally {a}: {e} (the unit of work is backed out)")
                    })
                }
            },
            Err(e) => Err(e),
        }
    }
}

/// The PCB (1-based) and the processing options of segment `t.segname` in the profile PSB.
fn procopt(psb: &Psb, t: &Table) -> Result<(usize, String, bool), String> {
    let (i, pcb) = psb.pcbs.iter().enumerate().find(|(_, p)| p.dbd == t.dbd).ok_or_else(|| format!("42501:the profile PSB has no PCB for {}", t.dbd))?;
    let ss = pcb.sensegs.iter().find(|s| s.name == t.segname);
    let opt = ss.and_then(|s| s.procopt.clone()).unwrap_or_else(|| pcb.procopt.clone());
    let fields = ss.is_some_and(|s| !s.senflds.is_empty()) || opt.contains('K');
    Ok((i + 1, opt, fields))
}

fn op_name(op: WriteOp) -> &'static str {
    match op {
        WriteOp::Insert => "INSERT",
        WriteOp::Update => "UPDATE",
        WriteOp::Delete => "DELETE",
    }
}

/// Whether the statement may write `t` at all, and set the columns `cols` (refused before
/// any call).
pub fn check(src: &ReplicaSource, rights: &Rights, psb: &Psb, t: &Table, op: WriteOp, cols: &[usize]) -> Result<(), String> {
    let what = op_name(op);
    if t.kind != TableKind::Base {
        return Err(format!("0A000:cannot {what} through the variant view {}: write the base table {}", t.name, t.segname.to_lowercase()));
    }
    let (_, opt, fields) = procopt(psb, t)?;
    let need = match op {
        WriteOp::Insert => 'I',
        WriteOp::Update => 'R',
        WriteOp::Delete => 'D',
    };
    if !opt.contains(need) && !opt.contains('A') {
        return Err(format!(
            "42501:permission denied: {what} on {}.{} needs PROCOPT {need} or A for segment {} (the profile PSB has {opt})",
            t.schema, t.name, t.segname
        ));
    }
    if fields {
        return Err(format!(
            "0A000:{what} on {}.{}: the profile PSB's SENSEG {} has field-level sensitivity (SENFLD or K), and writes need the whole segment",
            t.schema, t.name, t.segname
        ));
    }
    if rights.policies.get(&t.dbd).is_some_and(|p| !p.predicates.is_empty()) {
        return Err(format!(
            "0A000:{what} on {}.{}: the profile has ROWS rules for {}; a writer's profile reads every row (ROWS ... ALL=YES)",
            t.schema, t.name, t.dbd
        ));
    }
    let dbd = src.system().lock().unwrap().need_dbd(&t.dbd).map_err(|e| format!("XX000:{e}"))?;
    let seg = &dbd.segments[t.seg];
    if seg.min_bytes.is_some() {
        return Err(format!("0A000:{what} on {}.{}: variable-length segments are not written through SQL", t.schema, t.name));
    }
    if op == WriteOp::Insert && !t.variants.is_empty() {
        return Err(format!("0A000:INSERT into {}.{}: the segment has REDEFINES variants, and bytes of the variant would be invented", t.schema, t.name));
    }
    let last = t.path.len() - 1;
    let levels = if op == WriteOp::Insert { last } else { last + 1 };
    for l in 0..levels {
        if !(t.keyed[l] && t.unique[l]) {
            let s = &dbd.segments[t.path[l]].name;
            return Err(format!("0A000:{what} on {}.{}: segment {s} has no unique sequence field, so a row cannot be named by its key", t.schema, t.name));
        }
    }
    for &ci in cols {
        let c = &t.columns[ci];
        if !c.plain() {
            return Err(format!("42501:permission denied: column {} is masked for this profile", c.name));
        }
        if matches!(c.src, ColSrc::Seq(_)) && op == WriteOp::Insert {
            return Err(format!("0A000:column {} is the occurrence number: the insert rule of segment {} places the new segment", c.name, t.segname));
        }
    }
    if op == WriteOp::Insert {
        let sh = shape(src, psb, t)?;
        let given: Vec<Range<usize>> = cols.iter().filter_map(|&ci| bytes_of(src, t, &sh, &t.columns[ci])).collect();
        for (ci, c) in t.columns.iter().enumerate() {
            // A column whose bytes are all given under other names (a DBD FIELD over a copybook item) needs no
            // value of its own.
            let covered = bytes_of(src, t, &sh, c).is_some_and(|r| r.into_iter().all(|i| given.iter().any(|g| g.contains(&i))));
            if !matches!(c.src, ColSrc::Seq(_)) && !cols.contains(&ci) && !covered {
                return Err(format!(
                    "23502:null value in column \"{}\" of relation \"{}\" violates not-null constraint (INSERT gives every field of the segment)",
                    c.name, t.name
                ));
            }
        }
    }
    Ok(())
}

/// The bytes of the segment that hold a column of the row's own segment.
fn bytes_of(src: &ReplicaSource, t: &Table, sh: &Shape, c: &crate::model::Column) -> Option<Range<usize>> {
    let f = match &c.src {
        ColSrc::Field(n) => sh.layout.field(n)?.clone(),
        ColSrc::Key(l) if *l == t.path.len() - 1 => src.key_field(&sh.dbd, t.seg)?,
        _ => return None,
    };
    Some(f.offset..f.offset + f.len)
}

/// Write column `ci`'s bytes `b` at `at`. Two columns of a statement over the same bytes must give them the same
/// value: else one of the two would be lost without a word (`by`: the column that wrote each byte).
fn put(t: &Table, io: &mut [u8], by: &mut [Option<usize>], ci: usize, at: usize, b: &[u8]) -> Result<(), String> {
    for (i, &x) in b.iter().enumerate() {
        if let Some(other) = by[at + i]
            && io[at + i] != x
        {
            return Err(format!(
                "22000:columns {} and {} of {}.{} are the same bytes and got different values",
                t.columns[other].name, t.columns[ci].name, t.schema, t.name
            ));
        }
        io[at + i] = x;
        by[at + i] = Some(ci);
    }
    Ok(())
}

/// A value as the text the field encoding takes.
fn text_of(c: &crate::model::Column, v: &Val) -> Result<String, String> {
    Ok(match v {
        Val::Null => return Err(format!("23502:null value in column \"{}\" violates not-null constraint (a segment's field has no null)", c.name)),
        Val::Char(s, _) | Val::Text(s) => {
            if c.ty == SqlType::Bytea {
                return Err(format!("42804:column \"{}\" is of type bytea", c.name));
            }
            s.trim_end_matches(' ').to_string()
        }
        Val::Int(i) => i.to_string(),
        Val::Num(d) => {
            let t = d.text();
            if t.contains('.') { t.trim_end_matches('0').trim_end_matches('.').to_string() } else { t }
        }
        Val::Bytes(b) => format!("x:{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>()),
        Val::Bool(_) | Val::Float(_) => return Err(format!("42804:column \"{}\" is of type {}", c.name, c.ty.typname())),
    })
}

/// The field's bytes for a value.
fn field_bytes(c: &crate::model::Column, f: &FieldLayout, v: &Val, rt: Runtime) -> Result<Vec<u8>, String> {
    let t = text_of(c, v)?;
    if matches!(f.enc, Enc::Char)
        && let Some(why) = oliviadb_dli::ebcdic::outside_code_page(&t, rt.charset)
    {
        return Err(format!("22P05:column \"{}\": {why}", c.name));
    }
    encode(f, &t, rt).ok_or_else(|| match f.enc {
        Enc::Char => format!("22001:value too long for type character({}) of column \"{}\"", f.len, c.name),
        Enc::Hex => format!("22001:column \"{}\" takes exactly {} bytes", c.name, f.len),
        _ => format!("22003:value {t} does not fit column \"{}\" ({})", c.name, storage(f)),
    })
}

/// A numeric field's storage in words, for a value that does not fit it.
fn storage(f: &FieldLayout) -> String {
    let signed = |s: bool| if s { "signed" } else { "unsigned" };
    let (kind, scale, sign) = match f.enc {
        Enc::Packed { scale, signed: s } => ("packed decimal", scale, signed(s)),
        Enc::Zoned { scale, signed: s, .. } => ("zoned decimal", scale, signed(s)),
        Enc::Binary { scale, signed: s, .. } => ("binary", scale, signed(s)),
        Enc::Char | Enc::Hex => return format!("{} bytes", f.len),
    };
    format!("{} bytes of {kind}, {sign}, {scale} decimal places", f.len)
}

/// The SQL session's DL/I view of one table: the DBD's segments and the column layout.
struct Shape {
    dbd: Arc<oliviadb_dli::dbd::Dbd>,
    layout: SegLayout,
    pcb: usize,
}

fn shape(src: &ReplicaSource, psb: &Psb, t: &Table) -> Result<Shape, String> {
    let mut sys = src.system().lock().unwrap();
    let dbd = sys.need_dbd(&t.dbd).map_err(|e| format!("XX000:{e}"))?;
    let layout = column_layout(src, &mut sys, &t.dbd, &t.segname).ok_or_else(|| format!("XX000:no layout for {}", t.segname))?;
    drop(sys);
    let (pcb, ..) = procopt(psb, t)?;
    Ok(Shape { dbd, layout, pcb })
}

fn field_of<'a>(lay: &'a SegLayout, name: &str, c: &str) -> Result<&'a FieldLayout, String> {
    lay.field(name).ok_or_else(|| format!("XX000:column {c}: field {name} is not in the segment's layout"))
}

/// The qualified SSAs from the root to level `upto` (exclusive), each on its sequence field
/// with the row's key value.
fn ssas(src: &ReplicaSource, t: &Table, sh: &Shape, row: &[Val], upto: usize, rt: Runtime) -> Result<Vec<Vec<u8>>, String> {
    let mut out = vec![];
    for l in 0..upto {
        let si = t.path[l];
        let seg = &sh.dbd.segments[si];
        let seqf = seg.seq_field().ok_or_else(|| format!("0A000:segment {} has no sequence field", seg.name))?;
        let kf = src.key_field(&sh.dbd, si).ok_or_else(|| format!("0A000:segment {} has no sequence field", seg.name))?;
        let ci = t.columns.iter().position(|c| c.src == ColSrc::Key(l)).ok_or_else(|| format!("XX000:no key column for level {l}"))?;
        let key = field_bytes(&t.columns[ci], &kf, &row[ci], rt)?;
        let mut s = rt.charset.encode(format!("{:<8}({:<8}= ", seg.name, seqf.name).as_bytes());
        s.extend(key);
        s.extend(rt.charset.encode(b")"));
        out.push(s);
    }
    Ok(out)
}

fn unqualified(name: &str, rt: Runtime) -> Vec<u8> {
    rt.charset.encode(format!("{name:<8} ").as_bytes())
}

fn status_error(func: &str, t: &Table, st: Status) -> String {
    let s = String::from_utf8_lossy(&st.0).into_owned();
    match &st.0 {
        b"AM" => format!("42501:permission denied: {func} on segment {} is not allowed by the profile PSB (DL/I status AM)", t.segname),
        b"DA" => format!("0A000:{func} on segment {} would change its key field (DL/I status DA)", t.segname),
        _ => format!("XX000:{func} on segment {} ended with DL/I status {s}", t.segname),
    }
}

/// INSERT one row: `vals[i]` the value of column `i` (`None`: not given).
pub fn insert(src: &ReplicaSource, w: &Writer, t: &Table, vals: &[Option<Val>]) -> Result<(), String> {
    let rt = src.runtime();
    let sh = shape(src, &w.psb, t)?;
    let seg = &sh.dbd.segments[t.seg];
    let last = t.path.len() - 1;
    let row: Vec<Val> = vals.iter().map(|v| v.clone().unwrap_or(Val::Null)).collect();
    let mut io = vec![rt.charset.space(); seg.bytes];
    let mut by = vec![None; seg.bytes];
    for (ci, c) in t.columns.iter().enumerate() {
        if vals[ci].is_none() {
            continue;
        }
        let f = match &c.src {
            ColSrc::Field(n) => field_of(&sh.layout, n, &c.name)?.clone(),
            ColSrc::Key(l) if *l == last => src.key_field(&sh.dbd, t.seg).ok_or_else(|| format!("XX000:no key field for {}", seg.name))?,
            _ => continue,
        };
        let b = field_bytes(c, &f, &row[ci], rt)?;
        put(t, &mut io, &mut by, ci, f.offset, &b)?;
    }
    let mut areas = vec![io];
    areas.extend(ssas(src, t, &sh, &row, last, rt)?);
    areas.push(unqualified(&seg.name, rt));
    let st = w.call(rt, "ISRT", sh.pcb, &mut areas)?;
    match &st.0 {
        b"  " => Ok(()),
        b"GE" => Err(format!(
            "23503:insert into {}.{} violates the hierarchy: its parent does not exist (DL/I status GE; the ancestor key columns name the parent)",
            t.schema, t.name
        )),
        b"II" => Err(format!(
            "23505:duplicate key value violates unique constraint \"{}_pkey\": segment {} with this key already exists under its parent (DL/I status II)",
            t.name, seg.name
        )),
        _ => Err(status_error("ISRT", t, st)),
    }
}

/// Hold the row `old` read (GHU on its concatenated key): its segment's bytes as they are now,
/// refused when another unit of work changed or deleted it after the statement read it.
fn hold(src: &ReplicaSource, w: &Writer, t: &Table, sh: &Shape, old: &[Val]) -> Result<Vec<u8>, String> {
    let rt = src.runtime();
    let seg = &sh.dbd.segments[t.seg];
    let mut areas = vec![vec![0u8; seg.bytes]];
    areas.extend(ssas(src, t, sh, old, t.path.len(), rt)?);
    let st = w.call(rt, "GHU ", sh.pcb, &mut areas)?;
    let gone = || {
        format!(
            "40001:could not serialize access due to concurrent update: a row of {}.{} was changed or deleted after the statement read it",
            t.schema, t.name
        )
    };
    match &st.0 {
        b"  " => {}
        b"GE" => return Err(gone()),
        _ => return Err(status_error("GHU", t, st)),
    }
    let io = areas.swap_remove(0);
    let now = sh.layout.decode(&io, rt);
    for (ci, c) in t.columns.iter().enumerate() {
        if let ColSrc::Field(n) = &c.src
            && c.plain()
        {
            let v = now.iter().find(|(k, _)| k == n).map_or(Val::Null, |(_, x)| typed(c.ty, x));
            let same = match (&v, &old[ci]) {
                (Val::Null, Val::Null) => true,
                (a, b) => a.compare(b) == Some(std::cmp::Ordering::Equal),
            };
            if !same {
                return Err(gone());
            }
        }
    }
    Ok(io)
}

/// UPDATE one row: `old` as the statement read it, `set` the new values of some columns.
pub fn update(src: &ReplicaSource, w: &Writer, t: &Table, old: &[Val], set: &[(usize, Val)]) -> Result<(), String> {
    let rt = src.runtime();
    let sh = shape(src, &w.psb, t)?;
    // A key column set to the value it has is no change; a full-row UPDATE sends it.
    for (ci, v) in set {
        let c = &t.columns[*ci];
        if !matches!(c.src, ColSrc::Field(_)) && v.compare(&old[*ci]) != Some(std::cmp::Ordering::Equal) {
            return Err(format!(
                "0A000:cannot change key column {} of {}.{}: a segment's key field cannot change (DL/I status DA); insert a new row and delete the old one",
                c.name, t.schema, t.name
            ));
        }
    }
    let mut io = hold(src, w, t, &sh, old)?;
    let mut by = vec![None; io.len()];
    for (ci, v) in set {
        let c = &t.columns[*ci];
        let ColSrc::Field(n) = &c.src else { continue };
        let f = field_of(&sh.layout, n, &c.name)?;
        let b = field_bytes(c, f, v, rt)?;
        put(t, &mut io, &mut by, *ci, f.offset, &b)?;
    }
    let st = w.call(rt, "REPL", sh.pcb, &mut [io])?;
    if st == Status::OK { Ok(()) } else { Err(status_error("REPL", t, st)) }
}

/// DELETE one row and, as DLET does, every segment under it.
pub fn delete(src: &ReplicaSource, w: &Writer, t: &Table, old: &[Val]) -> Result<(), String> {
    let rt = src.runtime();
    let sh = shape(src, &w.psb, t)?;
    let io = hold(src, w, t, &sh, old)?;
    let st = w.call(rt, "DLET", sh.pcb, &mut [io])?;
    if st == Status::OK { Ok(()) } else { Err(status_error("DLET", t, st)) }
}
