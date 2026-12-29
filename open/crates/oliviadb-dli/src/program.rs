// SPDX-License-Identifier: Apache-2.0
//! A scheduled program: its PSB, the state of each PCB (position, parentage, hold) and
//! its unit of work. Calls follow the IMS "Application Programming APIs" manual; where
//! the manual leaves behaviour open, the comment at the code says what OliviaDB does (see
//! `docs/engineering-notes.md` for what is covered and what is not).
//!
//! Database calls (GU, GN, GNP, GHU, GHN, GHNP, ISRT, REPL, DLET) run against the view a
//! PCB defines ([`crate::view`]): command codes C, D, F, L, N, P, Q, U, V and `-`, path
//! calls, field sensitivity and secondary processing sequences. System service calls
//! on the I/O PCB: CHKP (basic and symbolic), XRST, ROLL, ROLB, ROLS, SETS, SETU, SYNC,
//! INIT, LOG, DEQ.
//!
//! Manuals cited (IMS 13, public):
//! - SC19-3647-04 Application Programming APIs:
//!   <https://public.dhe.ibm.com/software/IMS/documentation/ims13pdfs/IMS_13_Application_Programming_APIs.pdf>
//! - SC19-3646-04 Application Programming:
//!   <https://public.dhe.ibm.com/software/IMS/documentation/ims13pdfs/IMS_13_Application_Programming.pdf>
//! - SC19-3652-04 Database Administration:
//!   <https://public.dhe.ibm.com/software/IMS/documentation/ims13pdfs/IMS_13_Database_Administration.pdf>
//! - SC19-3662-04 System Utilities:
//!   <https://public.dhe.ibm.com/software/IMS/documentation/ims13pdfs/IMS_13_System_Utilities.pdf>
//! - GC19-4243-03 Messages and Codes, Volume 4:
//!   <https://public.dhe.ibm.com/software/IMS/documentation/ims13pdfs/IMS_13_Messages_and_Codes_Volume_4_IMS_Component_Codes.pdf>

use crate::dbd::{Access, InsertRule};
use crate::gsam_ckpt::Position;
use crate::index::SecIndex;
use crate::lock::{LockMode, LockOutcome};
use crate::mutation::{self, Mutation};
use crate::pcb::{DB_MASK_FIXED, DbMask, IO_MASK_LEN, IoMask, Runtime};
use crate::psb::{PcbDef, PcbKind, Psb};
use crate::ssa::{self, Cond, Op, Qual, Ssa, SsaField, SsaSchema, SsaSeg};
use crate::status::Status;
use crate::store::{LcLink, NS_LEN, Store};
use crate::system::{Error, Result, System};
use crate::view::{Cursor, IdxKind, IdxSpace, Rd, SecSpace, Space, UField, UserView, VType};

mod inquire;
mod multipos;
mod stat;
pub use inquire::MaskUpdate;
use oliviadb_core::fxhash::FxHashMap;
use oliviadb_core::pathkey::{Comp, key_successor, ordinal_between, prefix_successor};
use oliviadb_core::{Db, Txn};
pub use stat::{PoolCounters, stat_io_len};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Commit a load (PROCOPT=L) unit of work every this many inserts: load programs have no
/// backout, and keeping millions of inserts in one buffer would only cost memory.
const LOAD_COMMIT_EVERY: usize = 4096;

/// Largest SETS/SETU user data (LL), as OliviaDB accepts it.
const SETS_MAX: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Func {
    Gu,
    Gn,
    Gnp,
    Ghu,
    Ghn,
    Ghnp,
    Isrt,
    Repl,
    Dlet,
    /// FLD: verify and change fields of one segment (MSDB and DEDB).
    Fld,
}

impl Func {
    /// The DB call function codes OliviaDB knows; any other code gets AD (Messages and Codes,
    /// Volume 4, GC19-4243-03, "AD", PDF p.131: the function parameter is invalid).
    pub fn parse(code: &[u8]) -> Option<Func> {
        let mut c = [b' '; 4];
        for (i, b) in code.iter().take(4).enumerate() {
            c[i] = *b;
        }
        Some(match &c {
            b"GU  " => Func::Gu,
            b"GN  " => Func::Gn,
            b"GNP " => Func::Gnp,
            b"GHU " => Func::Ghu,
            b"GHN " => Func::Ghn,
            b"GHNP" => Func::Ghnp,
            b"ISRT" => Func::Isrt,
            b"REPL" => Func::Repl,
            b"DLET" => Func::Dlet,
            b"FLD " => Func::Fld,
            _ => return None,
        })
    }

    fn hold(self) -> bool {
        matches!(self, Func::Ghu | Func::Ghn | Func::Ghnp)
    }

    fn base(self) -> Func {
        match self {
            Func::Ghu => Func::Gu,
            Func::Ghn => Func::Gn,
            Func::Ghnp => Func::Gnp,
            f => f,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Popt {
    get: bool,
    ins: bool,
    repl: bool,
    del: bool,
    load: bool,
    path: bool,
    /// GO: read without locks (committed data only).
    nolock: bool,
}

impl Popt {
    /// PROCOPT letters (System Utilities, SC19-3662-04, "Full-function or Fast Path database
    /// PCB statement", PROCOPT=, PDF p.298-299): A is G, I, R and D; R and D include G; L
    /// loads; P allows path calls; O reads without integrity. The manual has I include G
    /// for DEDBs; OliviaDB never adds G to I.
    fn parse(s: &str) -> Popt {
        let mut p = Popt::default();
        for c in s.bytes() {
            match c {
                b'A' => {
                    p.get = true;
                    p.ins = true;
                    p.repl = true;
                    p.del = true;
                }
                b'G' => p.get = true,
                b'I' => p.ins = true,
                b'R' => {
                    p.get = true;
                    p.repl = true;
                }
                b'D' => {
                    p.get = true;
                    p.del = true;
                }
                b'L' => p.load = true,
                b'P' => p.path = true,
                b'O' => p.nolock = true,
                _ => {}
            }
        }
        p
    }
}

/// Where the next GN starts.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Resume {
    Start,
    From(Vec<u8>),
    End,
}

/// Which PCB a call names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PcbRef {
    Io,
    /// Index of the PCB in the PSB (0 = the first PCB statement).
    Db(usize),
}

/// Maximum length of an ordered database-call group (spec/dli-programs.md 3.7).
pub const MAX_CALL_GROUP: usize = 4096;

/// The two supported group shapes: an insert run, or a mutation followed by a get hold.
/// The function codes have already been decoded from the program's character set.
pub fn call_group_shape(funcs: &[Vec<u8>]) -> bool {
    let trim = |s: &[u8]| s.iter().rposition(|&b| b != b' ').map_or(0, |i| i + 1);
    let is = |i: usize, code: &[u8]| funcs.get(i).is_some_and(|s| &s[..trim(s)] == code);
    (1..=MAX_CALL_GROUP).contains(&funcs.len())
        && ((0..funcs.len()).all(|i| is(i, b"ISRT"))
            || (funcs.len() == 2 && (is(0, b"REPL") || is(0, b"DLET")) && (is(1, b"GHU") || is(1, b"GHN") || is(1, b"GHNP"))))
}

/// The shape of a group closed by a commit point: an insert run, one REPL or one DLET
/// (spec/dli-programs.md 3.7).
pub fn call_group_sync_shape(funcs: &[Vec<u8>]) -> bool {
    let trim = |s: &[u8]| s.iter().rposition(|&b| b != b' ').map_or(0, |i| i + 1);
    let is = |i: usize, code: &[u8]| funcs.get(i).is_some_and(|s| &s[..trim(s)] == code);
    (1..=MAX_CALL_GROUP).contains(&funcs.len()) && ((0..funcs.len()).all(|i| is(i, b"ISRT")) || (funcs.len() == 1 && (is(0, b"REPL") || is(0, b"DLET"))))
}

/// A segment held by a get hold call (one per level of a path call).
#[derive(Debug, Clone)]
struct HeldSeg {
    key: Vec<u8>,
    vt: usize,
    io_off: usize,
    io_len: usize,
    /// The segment's stored data as the get hold read it from the committed state at the read
    /// version `.0` (the transaction had no write of its own under the key): a REPL takes the old
    /// data from here while that is still what a read of the key gives, instead of looking it up.
    base: Option<(u64, Arc<[u8]>)>,
}

pub struct PcbState {
    pub def: PcbDef,
    space: Option<Arc<Space>>,
    vtypes: Vec<VType>,
    sens: Vec<bool>,
    ssa: Arc<SsaSchema>,
    nsens: usize,
    /// The database organization the PCB's segment-name field shows at schedule.
    db_type: Option<&'static str>,
    popt: Popt,
    /// Processing options per view type ([`Program::segment_options`]): the SENSEG's
    /// PROCOPT, or the PCB's when the SENSEG has none.
    sopt: Vec<Popt>,
    /// The segment the PCB is positioned on (view key).
    cur: Option<Vec<u8>>,
    resume: Resume,
    /// Parentage: the segment set by the last successful GU or GN (or command code P).
    parent: Option<Vec<u8>>,
    /// The segments held by the last successful get hold call.
    hold: Option<Vec<HeldSeg>>,
    /// Load mode: the last key inserted for each segment type.
    last_loaded: FxHashMap<usize, Vec<u8>>,

    /// HSAM/SHSAM load: the output data set is rewritten (emptied at the first ISRT).
    rewrite: bool,
    /// HSAM/SHSAM load: the data set the database is written back to at the end.
    seq_out: Option<String>,
    /// GSAM: the PCB's data set state.
    gsam: Option<Gsam>,
    /// The primary index of a HIDAM database read as a database: a GU ignores its
    /// qualification and returns the first entry (OliviaDB's behaviour; no manual states it).
    primary_index: bool,
    /// A main storage database (its kind).
    msdb: Option<crate::dbd::MsdbRel>,
    /// The MSDB commit view: REPL and FLD changes are applied at the sync point (MSDB
    /// PCBs, and DEDB PCBs with VIEW=MSDB).
    msdb_view: bool,
    /// HALDB: the PCB is restricted to one partition (HALDB control statement).
    restrict: Option<crate::ext::Restriction>,
    /// POS=M: the positions per hierarchic path ([`multipos`]).
    multi: Option<multipos::Multi>,
    /// A DEDB PCB the manuals position in two ways (single and multiple): each call runs
    /// under both and is refused when the results differ ([`multipos`], "DEDBs").
    two_readings: bool,
}

/// A PCB's position and positional locks before a read-ahead call
/// ([`Program::read_ahead_mark`]).
#[derive(Debug, Clone)]
pub struct ReadAheadMark {
    pcb: usize,
    cur: Option<Vec<u8>>,
    resume: Resume,
    parent: Option<Vec<u8>>,
    hold: Option<Vec<HeldSeg>>,
    ix_at: Option<Vec<u8>>,
    calls: u64,
    locks: Vec<Vec<u8>>,
}

impl ReadAheadMark {
    /// The program's call count at the mark.
    pub fn calls(&self) -> u64 {
        self.calls
    }

    /// The PCB's positional locks at the mark.
    pub fn locks(&self) -> &[Vec<u8>] {
        &self.locks
    }
}

/// A savepoint of the unit of work (SETS/SETU).
struct Savepoint {
    token: Vec<u8>,
    data: Vec<u8>,
    /// The buffered writes of each store's unit of work.
    writes: Vec<BTreeMap<Vec<u8>, Option<Vec<u8>>>>,
    /// The record number each PCB's GSAM output stood at.
    gsam: Vec<Option<u64>>,
}

pub struct Program {
    pub psb: Arc<Psb>,
    pub rt: Runtime,
    pub(crate) id: u64,
    _alive: Arc<()>,
    pcbs: Vec<PcbState>,
    /// One unit of work per store the program touches (indexed like the system's stores).
    txns: Vec<Txn>,
    savepoints: Vec<Savepoint>,
    pending: usize,
    pub calls: u64,
    /// Bytes of the I/O area the last call returned (the AIB's AIBOAUSE).
    io_used: std::sync::atomic::AtomicUsize,
    /// A record written with the next commit of the unit of work (see
    /// [`Program::tag_next_commit`]).
    commit_tag: Option<(Vec<u8>, Vec<u8>)>,
    /// Sync points leave the log sync to the host (`crate::gsync`).
    group_commit: bool,
    /// The last sync point's commit, written but not yet durable; the program's locks are
    /// kept until [`Program::after_durable`].
    unsynced: Option<crate::gsync::PendingSync>,
    comps: Vec<Comp>,
    abend: Option<String>,
    q: QCall,
    /// An online program as far as the Q command code goes, said of this program alone
    /// ([`Program::set_honour_q`]; Application Programming APIs, IMS 15.5, "Q command code").
    honour_q: bool,
    /// Why the last call failed with AO (engine or randomizing module), for the host.
    last_error: Option<String>,
    /// INIT STATUS GROUPB: deadlock victims get status BC instead of an abend
    /// (Application Programming APIs, SC19-3647-04, "INIT call", PDF p.65).
    status_groupb: bool,
    /// INIT STATUS GROUPA (or B): calls on unavailable data get BA instead of an abend
    /// (Application Programming APIs, SC19-3647-04, "INIT call", PDF p.63-64).
    status_groupa: bool,
    /// The key of the segment an ISRT that failed with IX was to insert (the PCB is
    /// positioned there).
    ix_at: Option<Vec<u8>>,
    /// Changes made through the MSDB commit view, applied at the next sync point in the
    /// order they were made.
    deferred: Vec<Deferred>,
    /// The last sync point found an arithmetic overflow (status FA for the sync call).
    overflow: bool,
    /// Online BMP region (see [`Program::set_bmp`]).
    bmp: bool,
    /// Batch step with BKO=Y and a log on disk (see `set_dynamic_backout`).
    dynamic_backout: bool,
    /// A DEDB call since the last sync point.
    fp_since_sync: bool,
    /// Read-only at this version (`System::schedule_at`).
    snapshot: Option<u64>,
    /// The application program's name ([`Program::set_program_name`]; the PSB name until set).
    program_name: Option<String>,
    /// Status codes for PCB masks a call set besides its own (INIT DBQUERY: Application
    /// Programming APIs, IMS 15.5, "INIT call", p.42-43), for the host to write:
    /// [`Program::take_mask_updates`].
    mask_updates: Vec<MaskUpdate>,
    /// The PCBs whose databases were unavailable at schedule (their masks start with NA:
    /// "Automatic INIT DBQUERY", Application Programming APIs, IMS 15.5, "INIT call", p.43).
    sched_na: Vec<bool>,
    /// Segments deleted through each DB PCB since positions were last reset (PCB, key): an
    /// ISRT positioned on one another PCB deleted gets GD (Messages and Codes, Volume 4,
    /// IMS 15.5, "DL/I status codes", GD, p.158).
    dlets: Vec<(usize, Vec<u8>)>,
    /// Seek hint for a plain root GU/GHU, independent of PCB position.
    first_root: Option<FirstRoot>,
    /// The PCB and type of an iterative STAT series whose next call returns the totals.
    stat_pos: Option<(usize, stat::Kind)>,
    /// Calls run ahead of the program now ([`Program::speculate`]).
    speculating: bool,
    /// The last call returned [`Status::WAIT`].
    waited: bool,
    /// The read-ahead's forward scan ([`Program::next_any`]).
    scan: Option<ScanBuf>,
    /// The data of ancestors a search read, valid while nothing visible to the program changed
    /// ([`Program::anc_data`]).
    anc: std::sync::Mutex<AncCache>,
    /// The statistics rows of the program's calls, by PCB (`usize::MAX` the I/O PCB) and
    /// function code bytes, made once.
    keys: FxHashMap<(usize, [u8; 4]), crate::stats::CallKey>,
    /// Per store tree: the codec of version headers (`crate::meta`), when the tree has
    /// stores that keep them.
    codecs: Vec<Option<Arc<crate::meta::MetaCodec>>>,
}

/// A change made through the MSDB commit view (IMS Application Programming,
/// "Commit-point processing in MSDBs and DEDBs": updates take effect at the commit
/// point, where IMS also processes the FLD calls again).
enum Deferred {
    /// REPL: the segment's new data.
    Repl { dx: usize, key: Vec<u8>, data: Vec<u8> },
    /// A change an extension makes at the sync point (FLD).
    Sync { dx: usize, key: Vec<u8>, change: Box<dyn crate::ext::SyncChange> },
}

/// One level of a search path.
#[derive(Clone, Default)]
struct Level {
    vt: usize,
    qual: Option<Qual>,
    lo: Option<(Vec<u8>, bool)>,
    hi: Option<(Vec<u8>, bool)>,
    first: bool,
    last: bool,
    path: bool,
    pmark: bool,
    /// Command code R: start at subset pointer n of this level's chain.
    rptr: Option<u8>,
}

enum Outcome {
    Found(Vec<u8>, Vec<u8>),
    /// Nothing satisfied the call. `deepest` is the lowest-level segment that satisfied
    /// its part of the path; `eod` whether the search ran off the end of the database;
    /// `stop` where a further GN would continue.
    NotFound {
        deepest: Option<Vec<u8>>,
        eod: bool,
        stop: Option<Vec<u8>>,
        /// The last segment of a type on the call's path the search looked at: position
        /// follows it after a not-found GNP (Application Programming, IMS 15.5, "Position
        /// after an unsuccessful retrieval or ISRT call", p.247: "current position
        /// immediately follows the last segment occurrence that IMS examined").
        examined: Option<Vec<u8>>,
    },
}

struct FirstRoot {
    pcb: usize,
    // Database epoch, read timestamp, and transaction seek epoch.
    epoch: (u64, u64, u64),
    key: Vec<u8>,
}

/// Entries a read-ahead's scan takes from the cursor at a time.
const SCAN_AHEAD: usize = 64;

/// The entries of a PCB's space, in key order, from `from` on, within `scope`: what the
/// calls of one read-ahead walk instead of a cursor of their own.
/// Ancestor segments' data of one physical PCB, kept across the calls of a walk: a GN that
/// qualifies on a parent looks the parent up once, not once per candidate. Valid for one
/// state of the database tree (its epoch, the program's read timestamp and the
/// program's own buffered writes); anything else clears it.
#[derive(Default)]
struct AncCache {
    stamp: Option<(usize, usize, u64, u64, u64)>,
    map: FxHashMap<Vec<u8>, Arc<Vec<u8>>>,
}

/// Entries kept at most.
const ANC_MAX: usize = 256;

struct ScanBuf {
    pcb: usize,
    scope: Vec<u8>,
    from: Vec<u8>,
    entries: Vec<(Vec<u8>, Vec<u8>)>,
    pos: usize,
    /// The entries run to the end of the scope.
    end: bool,
    filled: bool,
}

impl ScanBuf {
    /// Read the entries at or after `at` (one seek, then steps), within the scope.
    fn refill(&mut self, c: &mut dyn Cursor, at: &[u8]) -> Result<()> {
        self.entries.clear();
        self.pos = 0;
        self.from = at.to_vec();
        self.filled = true;
        self.end = false;
        c.seek(at)?;
        loop {
            if !c.valid() || !c.key().starts_with(&self.scope) {
                self.end = true;
                return Ok(());
            }
            self.entries.push((c.key().to_vec(), c.value().to_vec()));
            if self.entries.len() >= SCAN_AHEAD {
                return Ok(());
            }
            c.next()?;
        }
    }
}

fn seek_or_end(c: &mut dyn Cursor, to: Option<Vec<u8>>) -> oliviadb_core::Result<bool> {
    match to {
        Some(k) => {
            c.seek(&k)?;
            Ok(true)
        }
        None => Ok(false),
    }
}

/// Compare `comp` with a bound, using the bound's length (bounds on a prefix of the key).
fn cmp_prefix(comp: &[u8], bound: &[u8]) -> std::cmp::Ordering {
    let n = bound.len().min(comp.len());
    comp[..n].cmp(&bound[..n]).then(if comp.len() < bound.len() { std::cmp::Ordering::Less } else { std::cmp::Ordering::Equal })
}

/// The Q command code in the call being made (Application Programming APIs, IMS 15.5, "Q
/// command code").
#[derive(Debug, Default)]
struct QCall {
    /// Segments the call reserves: (level below the root, lock classes, bit 0 for A).
    levels: Vec<(usize, u16)>,
    /// Levels a path call returns besides the last one, one bit each: a get-hold holds them
    /// too (Application Programming APIs, IMS 15.5, "D command code").
    path: u32,
    /// The next lock is the one on the segment the call returns or inserts: reserve with it.
    reserving: bool,
    /// The next lock is DLET's: a reservation of anything below stops it.
    below: bool,
    /// Segments the next lock is tested against besides its own (REPL of a path).
    also: Vec<(Vec<u8>, bool)>,
    /// The call reserves: it counts against MAXQ once it is made.
    made: bool,
}

/// What a call on the I/O PCB or the outcome of the program left for the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    /// The program was ended abnormally by a call (ROLL: U0778, Application Programming
    /// APIs, SC19-3647-04, "ROLL call", PDF p.82; a deadlock victim: U0777, "INIT call",
    /// PDF p.65).
    Abend(String),
}

/// The processing options of a PCB's sensitive segments.
struct SegOptions {
    /// SENSEGs with a PROCOPT of their own.
    by_name: Vec<(String, Popt)>,
    /// Whether the PCB's segments may be retrieved, when a SENSEG PROCOPT decides it.
    get: Option<bool>,
}

impl Program {
    /// SENSEG PROCOPT (IMS System Utilities, "Program Specification Block (PSB)
    /// Generation utility", "SENSEG statement", PROCOPT=; https://www.ibm.com/docs/en/ims/15.4.0?topic=statements-senseg-statement):
    /// the processing options of the sensitive segment, with the same meaning as the PCB's;
    /// without it the PCB's PROCOPT applies; where the two differ the SENSEG's overrides
    /// it; omitted when the PCB says L or LS; N and T are not valid on a SENSEG; R and D
    /// imply G. What the page leaves open, or OliviaDB does not implement, is refused when the
    /// program is scheduled (docs/limits.md): K (key sensitivity), letters other than G,
    /// I, R, D, A and P (an option of the PCB) that differ from the PCB's, and a PCB whose
    /// sensitive segments do not all agree on G (how a call that passes over a segment
    /// without G behaves is not documented there).
    fn segment_options(psb: &Psb, def: &PcbDef) -> Result<SegOptions> {
        let mut out = SegOptions { by_name: vec![], get: None };
        if def.kind != PcbKind::Db || def.sensegs.iter().all(|s| s.procopt.is_none()) {
            return Ok(out);
        }
        let inval = |m: String| Error::Invalid(format!("PSB {}: {m}", psb.name));
        let pcb = def.procopt.to_ascii_uppercase();
        if pcb.contains('L') {
            return Err(inval(format!("PCB {}: PROCOPT={pcb} (L or LS) and a SENSEG with PROCOPT=", def.dbd)));
        }
        let other = |o: &str| -> String {
            // P is an option of the DB PCB (Messages and Codes, AM: "the P processing
            // option specified in the DB PCB"), not compared.
            let mut v: Vec<char> = o.chars().filter(|c| !"GIRDAP".contains(*c)).collect();
            v.sort();
            v.dedup();
            v.into_iter().collect()
        };
        let mut gets = vec![];
        for sg in &def.sensegs {
            let o = sg.procopt.as_deref().unwrap_or(&pcb).to_ascii_uppercase();
            if o.contains('N') || o.contains('T') {
                return Err(inval(format!("SENSEG {}: PROCOPT={o}: N and T are not valid on a SENSEG", sg.name)));
            }
            if o.contains('K') {
                return Err(inval(format!("SENSEG {}: PROCOPT={o}: key sensitivity (K) is not supported", sg.name)));
            }
            if sg.procopt.is_some() && other(&o) != other(&pcb) {
                return Err(inval(format!(
                    "SENSEG {}: PROCOPT={o} with options other than G, I, R, D and A that differ from the PCB's PROCOPT={pcb} is not supported",
                    sg.name
                )));
            }
            let p = Popt::parse(&o);
            gets.push(p.get);
            if sg.procopt.is_some() {
                out.by_name.push((sg.name.clone(), p));
            }
        }
        if gets.iter().any(|g| *g != gets[0]) {
            return Err(inval(format!("PCB {}: some sensitive segments may be retrieved (G, R, D or A) and others not; this is not supported", def.dbd)));
        }
        out.get = gets.first().copied();
        Ok(out)
    }

    pub(crate) fn new(sys: &mut System, psb: Arc<Psb>, rt: Runtime) -> Result<Program> {
        let mut pcbs = vec![];
        for def in &psb.pcbs {
            let opts = Self::segment_options(&psb, def)?;
            let mut st = Self::pcb_state(sys, &psb, def, rt)?;
            for store in st.space.iter().flat_map(|s| s.stores()) {
                crate::keyorder::admits(store, rt).map_err(Error::Invalid)?;
            }
            Self::check_multiple(&mut st)?;
            if let Some(get) = opts.get {
                st.popt.get = get;
            }
            st.sopt = st.vtypes.iter().map(|v| opts.by_name.iter().find(|(n, _)| *n == v.name).map_or(st.popt, |(_, o)| *o)).collect();
            pcbs.push(st);
        }
        let (id, alive) = sys.locks().register();
        let control = sys.haldb().map(|h| h.control()).unwrap_or_default();
        let mut prog = Program {
            psb,
            rt,
            id,
            _alive: alive,
            pcbs,
            txns: (0..sys.db_count()).map(|_| Txn::latest()).collect(),
            savepoints: vec![],
            pending: 0,
            calls: 0,
            io_used: std::sync::atomic::AtomicUsize::new(0),
            commit_tag: None,
            group_commit: false,
            unsynced: None,
            comps: Vec::with_capacity(8),
            abend: None,
            q: QCall::default(),
            honour_q: false,
            last_error: None,
            status_groupb: false,
            status_groupa: false,
            ix_at: None,
            deferred: vec![],
            overflow: false,
            bmp: false,
            dynamic_backout: sys.dynamic_backout,
            fp_since_sync: false,
            snapshot: None,
            codecs: vec![],
            program_name: None,
            mask_updates: vec![],
            sched_na: vec![],
            stat_pos: None,
            speculating: false,
            waited: false,
            scan: None,
            anc: std::sync::Mutex::new(AncCache::default()),
            keys: FxHashMap::default(),
            dlets: vec![],
            first_root: None,
        };
        prog.sched_na = (0..prog.pcbs.len()).map(|i| prog.availability(sys, i) == Some(Status::NA)).collect();
        let name = prog.psb.name.clone();
        prog.attach_codecs(sys, &name)?;
        for (sel, part) in control {
            // DB PCBs are numbered among the PSB's database PCBs (GSAM included).
            let i = match &sel {
                crate::ext::PcbSel::Number(n) => prog.pcbs.iter().enumerate().filter(|(_, p)| p.def.kind != PcbKind::Tp).nth(n - 1).map(|x| x.0),
                crate::ext::PcbSel::Label(l) => prog.pcbs.iter().position(|p| p.def.name.as_deref() == Some(l.as_str())),
            };
            let i = i.ok_or_else(|| Error::Invalid(format!("HALDB control statement: PSB {} has no PCB {sel:?}", prog.psb.name)))?;
            prog.restrict_pcb(sys, i, &part)?;
        }
        Ok(prog)
    }

    /// Restrict DB PCB `i` to one partition of its HALDB database (or, with PROCSEQ, of
    /// its partitioned secondary index), as the HALDB control statement does: the first
    /// segment of the database is the partition's first, the end of the partition ends
    /// the database (GB), and a call for a record of another partition gets FM (Database
    /// Administration, SC19-3652-04, "HALDB selective partition processing", PDF p.193-194;
    /// Messages and Codes, Volume 4, GC19-4243-03, "FM", PDF p.144).
    pub fn restrict_pcb(&mut self, sys: &mut System, i: usize, partition: &str) -> Result<()> {
        let partition = partition.to_ascii_uppercase();
        let space = self.pcbs.get(i).and_then(|p| p.space.clone()).ok_or_else(|| Error::Invalid(format!("PCB {i} is not a database PCB")))?;
        let (parts, tp, prefixed) = match space.as_ref() {
            Space::Phys(st) => {
                let p = st.part.clone().ok_or_else(|| Error::Invalid(format!("{} is not a partitioned database", st.dbd.name)))?;
                (p, st.type_prefix(&st.prefix(), 0), st.part_prefixed)
            }
            Space::Sec(sp) => {
                let p = sys.partitions(&sp.index.name)?.ok_or_else(|| Error::Invalid(format!("{} is not a partitioned secondary index", sp.index.name)))?;
                let mut tp = crate::view::VPREFIX.to_vec();
                tp.extend_from_slice(&sp.schema.types[0].code.to_be_bytes());
                (p, tp, false)
            }
            _ => return Err(Error::Invalid(format!("PCB {i}: restriction to a partition needs a PHIDAM, PHDAM or PSINDEX processing sequence"))),
        };
        let ordinal = parts.by_name(&partition).ok_or_else(|| Error::Invalid(format!("HALDB {}: no partition {partition}", parts.dbd())))?;
        let (lo, hi) = parts.stored_range(&tp, ordinal, prefixed);
        self.pcbs[i].restrict = Some(crate::ext::Restriction { partition, ordinal, lo, hi, parts });
        self.pcbs[i].resume = Resume::Start;
        self.pcbs[i].cur = None;
        Ok(())
    }

    /// A cursor over the PCB's space, limited to its partition when restricted.
    fn pcb_cursor<'a>(&'a self, i: usize, space: &'a Space, rd: Rd<'a>) -> Box<dyn Cursor + 'a> {
        let c = space.cursor(rd);
        match &self.pcbs[i].restrict {
            Some(r) => Box::new(crate::view::Clamped::new(c, &r.lo, r.hi.as_deref())),
            None => c,
        }
    }

    /// HALDB: whether a call for root (or index) key `key` must get FM: no partition
    /// takes the key, or the PCB is restricted to another partition (Messages and Codes,
    /// Volume 4, GC19-4243-03, "FM", PDF p.144).
    fn haldb_fm(&self, i: usize, key: &[u8]) -> Result<bool> {
        let p = &self.pcbs[i];
        if let Some(r) = &p.restrict {
            return Ok(r.parts.select(key).map_err(Error::Invalid)? != Some(r.ordinal));
        }
        if let Some(Space::Phys(st)) = p.space.as_deref()
            && st.part.is_some()
        {
            return Ok(st.partition_of(key).map_err(Error::Invalid)?.is_none());
        }
        Ok(false)
    }

    /// The PCB state of a view whose segments are those of `dbd` (a physical database,
    /// or the view DBD of a logical database).
    fn phys_like(
        mut st: PcbState,
        def: &PcbDef,
        dbd: Arc<crate::dbd::Dbd>,
        space: Space,
        cs: crate::ebcdic::Charset,
        inval: impl Fn(String) -> Error,
    ) -> Result<PcbState> {
        let mut vtypes = vec![];
        let mut sens = vec![false; dbd.segments.len()];
        for (i, s) in dbd.segments.iter().enumerate() {
            let sg = def.sensegs.iter().find(|x| x.name == s.name);
            if sg.is_some() {
                sens[i] = true;
            }
            vtypes.push(VType {
                name: s.name.clone(),
                phys: i,
                level: s.level,
                parent: s.parent,
                kfb: s.key_len(),
                data_off: 0,
                bytes: s.bytes,
                user: match sg {
                    Some(g) => Self::user_view(s, g).map_err(&inval)?,
                    None => None,
                },
                inverted: false,
            });
        }
        for sg in &def.sensegs {
            if dbd.segment(&sg.name).is_none() {
                return Err(inval(format!("SENSEG {} not in DBD {}", sg.name, dbd.name)));
            }
        }
        let mut sch = Self::ssa_schema(&dbd, &vtypes, cs, |_| None);
        for (i, s) in sch.segs.iter_mut().enumerate() {
            if !sens[i] {
                s.name = [0xFF; 8];
            }
        }
        st.sens = sens;
        st.ssa = Arc::new(sch);
        st.vtypes = vtypes;
        st.space = Some(Arc::new(space));
        Ok(st)
    }

    fn user_view(seg: &crate::dbd::Segment, sg: &crate::psb::Senseg) -> std::result::Result<Option<UserView>, String> {
        if sg.senflds.is_empty() {
            return Ok(None);
        }
        let mut fields = vec![];
        let mut len = 0;
        for sf in &sg.senflds {
            if seg.sys_fields.iter().any(|f| f.name == sf.name) {
                return Err(format!("SENFLD {}: a system-related field of segment {} is used only for secondary indexing", sf.name, seg.name));
            }
            let f = seg.field(&sf.name).ok_or_else(|| format!("SENFLD {} not in segment {}", sf.name, seg.name))?;
            fields.push(UField { phys_start: f.start, len: f.len, user_start: sf.start, replace: sf.replace });
            len = len.max(sf.start + f.len);
        }
        Ok(Some(UserView { len, fields }))
    }

    fn pcb_state(sys: &mut System, psb: &Psb, def: &PcbDef, rt: Runtime) -> Result<PcbState> {
        let cs = rt.charset;
        let db_type = sys.dbd(&def.dbd).and_then(|d| schedule_type(&d.access));
        let blank = |def: &PcbDef| PcbState {
            db_type,
            def: def.clone(),
            space: None,
            vtypes: vec![],
            sens: vec![],
            ssa: Arc::new(SsaSchema::default()),
            nsens: def.sensegs.len(),
            popt: Popt::parse(&def.procopt),
            sopt: vec![],
            cur: None,
            resume: Resume::Start,
            parent: None,
            hold: None,
            last_loaded: FxHashMap::default(),

            rewrite: false,
            seq_out: None,
            gsam: None,
            primary_index: false,
            msdb: None,
            msdb_view: false,
            restrict: None,
            multi: None,
            two_readings: false,
        };
        if def.kind == PcbKind::Gsam {
            let dbd = sys.need_dbd(&def.dbd)?;
            let mut st = blank(def);
            let popt = &st.popt;
            // Input (PROCOPT G) reads DD1, output (L or I) writes DD2.
            let output = popt.load || popt.ins;
            let dd = if output { dbd.dd2.as_deref() } else { dbd.dd1.as_deref() };
            let ds = dd.and_then(|d| sys.dd_dataset(d));
            let ns = match &ds {
                Some(d) => Some(sys.dataset_ns(d)?),
                None => None,
            };
            let form = match dbd.recfm.as_deref().and_then(|f| f.bytes().next()) {
                Some(b'V') => b'V',
                Some(b'U') => b'U',
                _ => b'F',
            };
            if form != b'F'
                && let Some(d) = &ds
            {
                // Variable- and undefined-length records keep their own lengths: an input
                // data set given as fixed-length records has lost them (each padded to one
                // length), so it is refused rather than read as padded records; the output
                // is marked so that a host reads it back with its lengths.
                if output {
                    sys.ds_form.insert(d.clone(), crate::dataset::Form::Variable);
                } else if let Some(crate::dataset::Form::Fixed(n)) = sys.dataset_form(d) {
                    return Err(Error::Invalid(format!(
                        "GSAM database {} (RECFM={}): data set {d} was given as fixed-length records of {n} bytes, which lose each record's length; give it with its records' own lengths (oliviadb_dataset_write_v)",
                        dbd.name,
                        dbd.recfm.as_deref().unwrap_or("")
                    )));
                }
            }
            st.gsam = Some(Gsam { ns, output, next: 0, started: false, committed: 0, record: dbd.record.unwrap_or(80), form });
            return Ok(st);
        }
        if def.kind != PcbKind::Db {
            return Ok(blank(def));
        }
        let dbd = sys.need_dbd(&def.dbd)?;
        let inval = |m: String| Error::Invalid(format!("PSB {}: {m}", psb.name));
        let mut st = blank(def);
        st.msdb = dbd.msdb;
        st.msdb_view = dbd.msdb.is_some() || (def.view_msdb && dbd.access == Access::Dedb);
        if let Some(ps) = &def.procseq {
            // Secondary processing sequence: find the indexed field.
            let store = sys.store(&def.dbd)?;
            let ix = store.indexes.iter().find(|x| &x.name == ps).cloned().ok_or_else(|| inval(format!("PROCSEQ={ps}: no XDFLD of {} uses it", dbd.name)))?;
            let mut vtypes: Vec<VType> = vec![];
            for (vi, sg) in def.sensegs.iter().enumerate() {
                let p = dbd.segment(&sg.name).ok_or_else(|| inval(format!("SENSEG {} not in {}", sg.name, dbd.name)))?;
                let parent = match &sg.parent {
                    None => None,
                    Some(n) => Some(def.sensegs.iter().position(|x| &x.name == n).ok_or_else(|| inval(format!("SENSEG parent {n}")))?),
                };
                // The first SENSEG names the indexed segment (System Utilities, SC19-3662-04,
                // "Full-function or Fast Path database PCB statement", PROCSEQ=, PDF p.303).
                if vi == 0 && p != ix.target_seg {
                    return Err(inval(format!("PROCSEQ={ps}: the first SENSEG must be the target {}", dbd.segments[ix.target_seg].name)));
                }
                let s = &dbd.segments[p];
                let level = parent.map_or(1, |q| vtypes[q].level + 1);
                vtypes.push(VType {
                    name: s.name.clone(),
                    phys: p,
                    level,
                    parent,
                    // The root's key feedback is the index's search field (Application
                    // Programming, SC19-3646-04, "DL/I returns with secondary indexes", PDF p.318).
                    kfb: if vi == 0 { ix.srch_len } else { s.key_len() },
                    data_off: if vi == 0 { ix.key_len } else { 0 },
                    bytes: s.bytes,
                    user: Self::user_view(s, sg).map_err(inval)?,
                    inverted: false,
                });
            }
            let sp = SecSpace::new(store.clone(), ix.clone(), &vtypes).map_err(inval)?;
            for (i, v) in vtypes.iter_mut().enumerate() {
                v.inverted = sp.inverted[i];
            }
            let mut sch = Self::ssa_schema(&dbd, &vtypes, cs, |i| (i == 0).then(|| ix.clone()));
            // The indexed field named on a dependent: AK with the PCB left as it was.
            let _ = &mut sch;
            st.sens = vec![true; vtypes.len()];
            st.ssa = Arc::new(sch);
            st.vtypes = vtypes;
            st.space = Some(Arc::new(Space::Sec(Arc::new(sp))));
            return Ok(st);
        }
        match dbd.access {
            Access::Index | Access::Psindex => {
                // An index database read as a database.
                let seg = dbd.segments.first().ok_or_else(|| inval(format!("{} has no segment", dbd.name)))?;
                let (tseg, tdbd, field) = seg.lchilds.first().cloned().ok_or_else(|| inval(format!("{}: no LCHILD", dbd.name)))?;
                let field = field.unwrap_or_default();
                let tstore = sys.store(&tdbd)?;
                let tdef = &tstore.dbd;
                let ti = tdef.segment(&tseg).ok_or_else(|| inval(format!("{tseg} not in {tdbd}")))?;
                let kind = if ti == 0 && tdef.segments[0].seq_field().is_some_and(|f| f.name == field) && matches!(tdef.access, Access::Hidam | Access::Phidam)
                {
                    st.primary_index = true;
                    IdxKind::Primary(tstore.clone())
                } else {
                    let ix = tstore
                        .indexes
                        .iter()
                        .find(|x| x.name == dbd.name && x.xdfld == field)
                        .cloned()
                        .ok_or_else(|| inval(format!("{}: no XDFLD {field} in {tdbd}", dbd.name)))?;
                    IdxKind::Secondary(ix, tstore.clone())
                };
                let sp = IdxSpace::new(kind, &seg.name).map_err(inval)?;
                let vt = VType {
                    name: seg.name.clone(),
                    phys: 0,
                    level: 1,
                    parent: None,
                    kfb: sp.key_len,
                    data_off: 0,
                    bytes: sp.key_len,
                    user: None,
                    inverted: false,
                };
                let mut sch = SsaSchema { segs: vec![], dedb: false };
                let fields = seg
                    .fields
                    .iter()
                    .map(|f| {
                        let mut ff = f.clone();
                        ff.start = 0;
                        ff.len = ff.len.min(sp.key_len);
                        SsaField { name: SsaSchema::name8(cs, &f.name), field: ff, ordering: true, indexed: false, typed: false }
                    })
                    .collect();
                sch.segs.push(SsaSeg {
                    name: SsaSchema::name8(cs, &seg.name),
                    parent: None,
                    fields,
                    ckey_len: sp.key_len,
                    seq: Some(0),
                    unique: true,
                    phys_off: 0,
                    max_len: sp.key_len,
                });
                st.sens = vec![def.sensegs.iter().any(|s| s.name == seg.name)];
                st.vtypes = vec![vt];
                st.ssa = Arc::new(sch);
                st.space = Some(Arc::new(Space::Idx(Arc::new(sp))));
                Ok(st)
            }
            ref a if a.is_hierarchic() || *a == Access::Logical => {
                if *a == Access::Logical {
                    // A logical database: the view's DBD gives the segments as seen.
                    let ls = Arc::new(crate::logical::LogSpace::build(&dbd, |n| sys.store(n))?);
                    let vdbd = ls.vdbd.clone();
                    return Self::phys_like(st, def, vdbd, Space::Log(ls), cs, inval);
                }
                // A physical database with virtual logical children: seen through a view
                // that shows them.
                if !a.is_sequential() {
                    let real_parent = |db: &str, seg: &str| -> Option<String> {
                        let d = sys.dbd(db)?;
                        let i = d.segment(seg)?;
                        Some(d.segments[d.segments[i].parent?].name.clone())
                    };
                    if let Some(vd) = crate::logical::physical_view(&dbd, real_parent) {
                        let ls = Arc::new(crate::logical::LogSpace::build(&vd, |n| sys.store(n))?);
                        let vdbd = ls.vdbd.clone();
                        return Self::phys_like(st, def, vdbd, Space::Log(ls), cs, inval);
                    }
                }
                let store = if a.is_sequential() {
                    // HSAM/SHSAM: a load writes the output data set (DD2), anything else
                    // reads the input data set (DD1) (System Utilities, SC19-3662-04,
                    // "DATASET statement parameter description", DD1=/DD2=, PDF p.68). A
                    // dummy DD reads as empty.
                    let load = st.popt.load;
                    let dd = if load { dbd.dd2.as_deref() } else { dbd.dd1.as_deref() };
                    let ds = dd.and_then(|d| sys.dd_dataset(d)).unwrap_or_else(|| if load { "*dummy-out*".into() } else { "*dummy-in*".into() });
                    st.rewrite = load;
                    // The data set's records are the database; a load writes them back
                    // at the end of the program.
                    if load {
                        if !ds.starts_with('*') {
                            st.seq_out = Some(ds.clone());
                        }
                    } else if !ds.starts_with('*') {
                        sys.load_sequential(&def.dbd, &ds, rt)?;
                    }
                    sys.sequential_store(&def.dbd, &ds)?
                } else {
                    sys.store(&def.dbd)?
                };
                Self::phys_like(st, def, dbd.clone(), Space::Phys(store), cs, inval)
            }
            _ => Ok(st),
        }
    }

    /// What SSAs may name for each view type: with field sensitivity only the sensitive
    /// fields and the sequence field; the root of a secondary processing sequence also
    /// its indexed field (and its own fields sit after the index key in the node value).
    fn ssa_schema(dbd: &crate::dbd::Dbd, vtypes: &[VType], cs: crate::ebcdic::Charset, index_of: impl Fn(usize) -> Option<Arc<SecIndex>>) -> SsaSchema {
        let mut segs = vec![];
        for (i, v) in vtypes.iter().enumerate() {
            let s = &dbd.segments[v.phys];
            let mut fields = vec![];
            let ix = index_of(i);
            if let Some(ix) = &ix {
                let f = crate::dbd::Field { name: ix.xdfld.clone(), start: 0, len: ix.srch_len, ftype: b'C', seq: None };
                fields.push(SsaField { name: SsaSchema::name8(cs, &ix.xdfld), field: f, ordering: ix.bytewise, indexed: true, typed: false });
            }
            let mut seq = None;
            for f in &s.fields {
                let is_seq = f.seq.is_some();
                let visible = match &v.user {
                    None => true,
                    Some(_) => is_seq || v.user.as_ref().is_some_and(|u| u.fields.iter().any(|uf| uf.phys_start == f.start && uf.len == f.len)),
                };
                if !visible {
                    continue;
                }
                let mut ff = f.clone();
                ff.start += v.data_off;
                if is_seq && ix.is_none() {
                    seq = Some(fields.len());
                }
                fields.push(SsaField {
                    name: SsaSchema::name8(cs, &f.name),
                    field: ff,
                    ordering: is_seq && ix.is_none() && matches!(f.ftype, b'C' | b'X'),
                    indexed: false,
                    typed: dbd.access == crate::dbd::Access::Msdb,
                });
            }
            if ix.is_some() {
                seq = Some(0);
            }
            segs.push(SsaSeg {
                name: SsaSchema::name8(cs, &s.name),
                parent: v.parent,
                fields,
                ckey_len: 0,
                seq,
                unique: ix.is_some() || s.unique_key(),
                phys_off: v.data_off,
                max_len: s.bytes,
            });
        }
        for (i, seg) in segs.iter_mut().enumerate() {
            let mut n = 0;
            let mut t = Some(i);
            while let Some(x) = t {
                n += vtypes[x].kfb;
                t = vtypes[x].parent;
            }
            seg.ckey_len = n;
        }
        SsaSchema { segs, dedb: dbd.access == crate::dbd::Access::Dedb }
    }

    /// The unit of work's uncommitted changes to the system's database `dx` (by
    /// the system's database index): what the program's own calls see on top of the committed
    /// state. A reader in the same session merges them ([`Txn::iter_at`]).
    pub fn txn(&self, dx: usize) -> Option<&Txn> {
        self.txns.get(dx)
    }

    pub fn pcb_count(&self) -> usize {
        self.pcbs.len()
    }

    /// Bytes of host storage the PCB mask needs: the fixed part and the key feedback area
    /// (Application Programming, SC19-3646-04, "Specifying the DB PCB mask", Table 35, PDF
    /// p.247-248; GSAM: Table 45, PDF p.328-329).
    pub fn mask_len(&self, pcb: PcbRef) -> usize {
        match pcb {
            PcbRef::Io => IO_MASK_LEN,
            PcbRef::Db(i) => match self.pcbs.get(i) {
                Some(p) if p.gsam.is_some() => DB_MASK_FIXED + GSAM_KFB,
                Some(p) => DB_MASK_FIXED + p.def.keylen,
                None => DB_MASK_FIXED,
            },
        }
    }

    /// Bytes of I/O area a call on `pcb` may read or write (a path through every
    /// segment of the view; system service calls take their lengths from their
    /// arguments). A GSAM PCB has no segments: its I/O area is a record, at most RECORD=
    /// bytes (Application Programming, IMS 15.5, "GSAM record formats", p.287: a fixed-length
    /// record is the I/O area's first RECORD= bytes, a variable- or undefined-length one at most
    /// RECORD= bytes with its length).
    pub fn io_size(&self, pcb: PcbRef) -> usize {
        match pcb {
            PcbRef::Io => 0,
            PcbRef::Db(i) if self.pcbs.get(i).is_some_and(|p| p.gsam.is_some()) => self.pcbs[i].gsam.as_ref().map_or(0, |g| g.record),
            PcbRef::Db(i) => self.pcbs.get(i).map_or(0, |p| p.vtypes.iter().map(|v| v.user.as_ref().map_or(v.bytes, |u| u.len)).sum()),
        }
    }

    /// The PCB named `name` (PCBNAME= or the PCB statement's label), for AIB calls.
    /// The length of an SSA given by address only, for a call on `pcb` (`read(i)`: byte `i`):
    /// by the fields of the PCB's segments ([`ssa::extent_in`]), or up to the first `)` for the
    /// I/O PCB and a GSAM PCB.
    pub fn ssa_extent(&self, pcb: PcbRef, max: usize, read: impl Fn(usize) -> u8) -> usize {
        match pcb {
            PcbRef::Db(i) if self.pcbs.get(i).is_some_and(|p| p.gsam.is_none()) => {
                ssa::extent_in(self.rt.charset, !self.rt.big_endian, &self.pcbs[i].ssa, max, read)
            }
            _ => ssa::extent(self.rt.charset, max, read),
        }
    }

    pub fn pcb_by_name(&self, name: &str) -> Option<usize> {
        self.pcbs.iter().position(|p| p.def.name.as_deref() == Some(name))
    }

    pub fn pcb_def(&self, i: usize) -> Option<&PcbDef> {
        self.pcbs.get(i).map(|p| &p.def)
    }

    /// Set when a call ended the program abnormally (the host ends the step; the unit
    /// of work has been backed out).
    pub fn abend_code(&self) -> Option<&str> {
        self.abend.as_deref()
    }

    /// Why the last call failed with status AO (an engine error or a randomizing module
    /// that reported failure).
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Fill a PCB mask in host storage as at program start: DBD name, PROCOPT, number of
    /// sensitive segments, and the database type in the segment-name field (Application
    /// Programming, SC19-3646-04, "Specifying the DB PCB mask", Table 35 notes 1, 4, 6 and
    /// 8, PDF p.247-248).
    pub fn init_mask(&self, pcb: PcbRef, mem: &mut [u8]) {
        match pcb {
            PcbRef::Io => IoMask { mem, rt: self.rt }.init(),
            PcbRef::Db(i) => {
                let p = &self.pcbs[i];
                if p.gsam.is_some() {
                    gsam_mask(self.rt, mem, &p.def.dbd, &p.def.procopt, Status::OK);
                    return;
                }
                let mut m = DbMask { mem, rt: self.rt, keylen: p.def.keylen };
                m.init(&p.def.dbd, &p.def.procopt, p.nsens);
                if let Some(t) = p.db_type {
                    m.segname(t);
                }
                if self.sched_na.get(i) == Some(&true) {
                    m.status(Status::NA);
                }
            }
        }
    }

    /// Execute one DL/I call. `func` is the 4-byte function code in program storage,
    /// `mem` the PCB mask storage, `io` the I/O area, `ssas` the SSAs as program bytes
    /// (for system service calls on the I/O PCB, the arguments after the I/O area; use
    /// [`Program::call_io`] when a call writes into them, as XRST does).
    ///
    /// Returns [`Status::WAIT`] (and changes nothing) when the call needs a lock another
    /// program holds: the host retries it later.
    pub fn call(&mut self, sys: &mut System, func: &[u8], pcb: PcbRef, mem: &mut [u8], io: &mut [u8], ssas: &[&[u8]]) -> Status {
        let t0 = std::time::Instant::now();
        let st = self.call_once(sys, func, pcb, mem, io, ssas);
        self.q_count(sys, st);
        self.note_wait(sys, st);
        if !self.speculating {
            let id = self.id;
            let key = self.call_key(func, pcb);
            sys.stats.record(id, key, st, t0.elapsed());
        }
        // A layout set for the next call is for this one (a call that waits is repeated).
        if st != Status::WAIT {
            for c in self.codecs.iter().flatten() {
                c.set_next(None);
            }
        }
        st
    }

    /// A retrieval call (GU, GN, GNP, and their get-hold forms) on a full-function database
    /// PCB, made with the system shared: such a call changes nothing in the system but the
    /// lock table and the call statistics, which have their own locks, so calls of several
    /// programs run at once while commit points, updates and every other call hold the
    /// system alone. Program isolation is the lock table's, as for [`Program::call`]: a call
    /// reads the committed data, which changes only at a commit point (exclusive), and takes
    /// its record's lock before it gives the segment, or returns [`Status::WAIT`] having
    /// changed nothing.
    ///
    /// A call run ahead of the program ([`Program::speculate`]) is made the same way: the
    /// lock table keeps each program's read-ahead state apart.
    ///
    /// `None`: not such a call (the I/O PCB, an update, GSAM, Fast Path, a PCB read in two
    /// ways or with multiple positioning, an unavailable database, a program that ended):
    /// make it with [`Program::call`]. The status is that call's.
    pub fn call_shared(&mut self, sys: &System, func: &[u8], pcb: PcbRef, mem: &mut [u8], io: &mut [u8], ssas: &[&[u8]]) -> Option<Status> {
        let PcbRef::Db(i) = pcb else { return None };
        let decoded = self.rt.charset.decode(&func[..func.len().min(4)]);
        let f = Func::parse(&decoded)?;
        if !matches!(f, Func::Gu | Func::Gn | Func::Gnp | Func::Ghu | Func::Ghn | Func::Ghnp) || self.abend.is_some() || io.is_empty() {
            return None;
        }
        let p = self.pcbs.get(i)?;
        let full_function = p.space.as_ref().is_some_and(|sp| sp.store().is_none_or(|st| !matches!(st.dbd.access, Access::Dedb | Access::Msdb)));
        if !full_function || p.gsam.is_some() || p.msdb.is_some() || p.two_readings || p.multi.is_some() || sys.unavailable.contains(&p.def.dbd) {
            return None;
        }
        // As call_once does for these calls before it dispatches them.
        let t0 = std::time::Instant::now();
        self.io_used.store(0, std::sync::atomic::Ordering::Relaxed);
        self.mask_updates.clear();
        self.calls += 1;
        self.stat_pos = None;
        let keylen = self.pcbs[i].def.keylen;
        let mut mask = DbMask { mem, rt: self.rt, keylen };
        let st = match self.get(sys, f, i, &mut mask, io, ssas) {
            Ok(s) => s,
            Err(e) => {
                self.last_error = Some(e.to_string());
                Status::AO
            }
        };
        let st = if st == Status::DEADLOCK {
            self.deadlock_victim(sys, &mut mask)
        } else {
            if st != Status::WAIT {
                mask.status(st);
            }
            st
        };
        // As call does after call_once.
        self.q_count(sys, st);
        self.note_wait(sys, st);
        // A call run ahead is counted when the program is given its result.
        if !self.speculating {
            let id = self.id;
            let key = self.call_key(func, pcb);
            sys.stats.record(id, key, st, t0.elapsed());
        }
        if st != Status::WAIT {
            for c in self.codecs.iter().flatten() {
                c.set_next(None);
            }
        }
        Some(st)
    }

    // ---- read-ahead (a DL/I server running GN/GNP calls ahead of its client) ----------

    /// Whether calls on DB PCB `i` may be run ahead of the program: a full-function
    /// database read under program isolation (every segment a retrieval call returns is in
    /// a database record the PCB then holds a lock on, "If no updates are performed, the
    /// lock is released when the application moves to another database record", while with
    /// PROCOPT=GO "IMS does not lock the segment": Application Programming, IMS 13,
    /// "Preventing a program from updating data: processing options",
    /// <https://www.ibm.com/docs/SSEPH2_13.1.0/com.ibm.ims13.doc.apg/ims_processingoptions.htm>;
    /// so no other program can change it or have it uncommitted while the result waits for
    /// the program), and a position
    /// the read-ahead can put back ([`ReadAheadMark`]). Not for PROCOPT=GO (no locks), GSAM,
    /// MSDBs, DEDBs, POS=M, a primary index read as a database, nor a program under a
    /// version snapshot of another kind than the system's.
    pub fn read_ahead_ok(&self, i: usize) -> bool {
        let Some(p) = self.pcbs.get(i) else { return false };
        let full_function = match p.space.as_deref() {
            Some(Space::Phys(st)) => !matches!(st.dbd.access, Access::Dedb | Access::Msdb),
            Some(Space::Sec(_)) | Some(Space::Log(_)) => true,
            _ => false,
        };
        full_function
            && self.abend.is_none()
            && !p.popt.nolock
            && p.gsam.is_none()
            && p.msdb.is_none()
            && p.multi.is_none()
            && !p.two_readings
            && !p.primary_index
            && !p.msdb_view
    }

    /// How many segment types PCB `i` is sensitive to (0 for a PCB that is not a database
    /// PCB of this program): with one, a program has no dependents to walk under a segment
    /// it read, so no read-ahead of its GNPs is worth running.
    pub fn sensitive_types(&self, i: usize) -> usize {
        self.pcbs.get(i).map_or(0, |p| p.sens.iter().filter(|s| **s).count())
    }

    /// What a read-ahead call on PCB `i` may change, to put it back when the program is not
    /// given its result ([`Program::read_ahead_restore`]): its position, and as its
    /// positional locks the ones the program would hold had it made the calls so far itself.
    pub fn read_ahead_mark(&self, sys: &System, i: usize) -> ReadAheadMark {
        let p = &self.pcbs[i];
        ReadAheadMark {
            pcb: i,
            cur: p.cur.clone(),
            resume: p.resume.clone(),
            parent: p.parent.clone(),
            hold: p.hold.clone(),
            ix_at: self.ix_at.clone(),
            calls: self.calls,
            locks: {
                let l = sys.locks();
                l.ahead_own(self.id).unwrap_or_else(|| l.positional(self.id, i))
            },
        }
    }

    /// Put the program back where `m` was taken: the PCB's position and positional locks
    /// (the read-ahead's extra share locks go).
    pub fn read_ahead_restore(&mut self, sys: &System, m: &ReadAheadMark) {
        let p = &mut self.pcbs[m.pcb];
        p.cur = m.cur.clone();
        p.resume = m.resume.clone();
        p.parent = m.parent.clone();
        p.hold = m.hold.clone();
        self.ix_at = m.ix_at.clone();
        self.calls = m.calls;
        sys.locks().set_positional(self.id, m.pcb, m.locks.clone());
        if self.speculating {
            sys.locks().set_ahead_own(self.id, m.locks.clone());
        }
    }

    /// Whether an update call on PCB `i` leaves the segments a read-ahead of it ran ahead to
    /// as they are (a REPL on a physical database: it changes the data of the segment the
    /// program holds, not the hierarchic sequence after it). Logical views and secondary
    /// indexes are not: their other paths see the change.
    pub fn read_ahead_repl_ok(&self, i: usize) -> bool {
        self.pcbs.get(i).is_some_and(|p| matches!(p.space.as_deref(), Some(Space::Phys(_))))
    }

    /// Put the PCB's position back to where `m` was taken, leaving the program's locks and
    /// call count as they are ([`Program::read_ahead_restore`] sets those too): for a
    /// read-ahead kept across an update call.
    pub fn read_ahead_move(&mut self, m: &ReadAheadMark) {
        let p = &mut self.pcbs[m.pcb];
        p.cur = m.cur.clone();
        p.resume = m.resume.clone();
        p.parent = m.parent.clone();
        p.hold = m.hold.clone();
        self.ix_at = m.ix_at.clone();
    }

    /// The program's call count, and set it (a read-ahead put back keeps the calls the
    /// program made meanwhile).
    pub fn call_count(&self) -> u64 {
        self.calls
    }

    pub fn set_call_count(&mut self, n: u64) {
        self.calls = n;
    }

    /// Calls from now on run ahead of the program (`true`) or as its own (`false`): ahead,
    /// a call that needs a lock it cannot get at once returns [`Status::WAIT`] having changed
    /// nothing (no wait, no deadlock check), the share locks it gets are added to the PCB's,
    /// and the call is not counted in the call statistics until the program is given its
    /// result ([`Program::record_call`]).
    pub fn speculate(&mut self, sys: &System, on: bool) {
        self.speculating = on;
        self.scan = None;
        sys.locks().set_ahead(self.id, on);
    }

    /// The program's number in the lock table.
    pub fn lock_id(&self) -> u64 {
        self.id
    }

    /// Count a call in the system's call statistics (a read-ahead result the program was
    /// given).
    pub fn record_call(&mut self, sys: &System, func: &[u8], pcb: PcbRef, status: Status, took: std::time::Duration) {
        let id = self.id;
        let key = self.call_key(func, pcb);
        sys.stats.record(id, key, status, took);
    }

    fn call_key(&mut self, func: &[u8], pcb: PcbRef) -> &crate::stats::CallKey {
        let mut f = [b' '; 4];
        let n = func.len().min(4);
        f[..n].copy_from_slice(&func[..n]);
        let slot = match pcb {
            PcbRef::Io => usize::MAX,
            PcbRef::Db(i) => i,
        };
        if !self.keys.contains_key(&(slot, f)) {
            let key = crate::stats::CallKey {
                program: self.psb.name.clone(),
                pcb: match pcb {
                    PcbRef::Io => "IO".to_string(),
                    PcbRef::Db(i) => format!("{} {}", i + 1, self.pcbs.get(i).map_or("", |p| p.def.dbd.as_str())),
                },
                func: self.rt.charset.decode(&func[..n]).iter().map(|&c| c as char).collect::<String>().trim_end().to_string(),
            };
            self.keys.insert((slot, f), key);
        }
        &self.keys[&(slot, f)]
    }

    /// Bytes of the I/O area the last call returned data in (0 when it returned none).
    pub fn io_used(&self) -> usize {
        self.io_used.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn set_io_used(&self, n: usize) {
        self.io_used.fetch_max(n, std::sync::atomic::Ordering::Relaxed);
    }

    fn call_once(&mut self, sys: &mut System, func: &[u8], pcb: PcbRef, mem: &mut [u8], io: &mut [u8], ssas: &[&[u8]]) -> Status {
        self.io_used.store(0, std::sync::atomic::Ordering::Relaxed);
        // `last_error` belongs to this call only; an earlier call's reason is not kept.
        self.last_error = None;
        self.mask_updates.clear();
        if let PcbRef::Io = pcb {
            let mut own: Vec<Vec<u8>> = ssas.iter().map(|s| s.to_vec()).collect();
            let mut args: Vec<&mut [u8]> = vec![io];
            for o in own.iter_mut() {
                args.push(o.as_mut_slice());
            }
            return self.call_io(sys, func, mem, &mut args);
        }
        self.calls += 1;
        let decoded = self.rt.charset.decode(&func[..func.len().min(4)]);
        let f = Func::parse(&decoded);
        let PcbRef::Db(i) = pcb else { unreachable!() };
        if self.pcbs.get(i).is_some_and(|p| p.gsam.is_some()) {
            return self.gsam_call(sys, &decoded, i, mem, io, ssas);
        }
        let keylen = self.pcbs.get(i).map_or(0, |p| p.def.keylen);
        let mut mask = DbMask { mem, rt: self.rt, keylen };
        if self.abend.is_some() {
            mask.status(Status::AD);
            return Status::AD;
        }
        // GSCD and GUR are refused with the manuals' codes ([`Program::unserved_call`]).
        if f.is_none() && matches!(&decoded[..4.min(decoded.len())], b"GSCD" | b"GUR ") {
            let name = String::from_utf8_lossy(&decoded[..4]).trim_end().to_string();
            let st = self.unserved_call(&name);
            mask.status(st);
            return st;
        }
        // STAT and SNAP (program/stat.rs); any other call ends a STAT series.
        if f.is_none() && matches!(&decoded[..4.min(decoded.len())], b"STAT" | b"SNAP") {
            let st = if &decoded[..4] == b"STAT" { self.stat(sys, i, io, ssas.first().copied()) } else { self.snap(sys, i, io) };
            mask.status(st);
            return st;
        }
        self.stat_pos = None;
        // RLSE on a DB PCB: the locks the PCB holds for unmodified data go, and its position
        // is lost (Application Programming APIs, IMS 15.5, "RLSE call", p.30: "release the
        // locks held by the DB PCB that is referenced in the call. If the lock is protecting a
        // resource that has been updated, the lock will not be released. After the RLSE call,
        // all database position information is lost"). Not on a GSAM PCB (above) or the
        // I/O PCB (the system service path).
        if f.is_none() && &decoded[..4.min(decoded.len())] == b"RLSE" && self.pcbs.get(i).is_some_and(|p| p.space.is_some()) {
            sys.locks().release_pcb(self.id, i);
            let p = &mut self.pcbs[i];
            p.cur = None;
            p.resume = Resume::Start;
            p.parent = None;
            p.hold = None;
            mask.status(Status::OK);
            return Status::OK;
        }
        // DEQ against a DEDB PCB: "A DEDB DEQ call is issued against a DEDB PCB. Because Fast
        // Path does not support lock class, a DEDB DEQ call does not require that a lock
        // class be specified" (Application Programming APIs, IMS 15.5, "Q command code").
        if f.is_none()
            && decoded.starts_with(b"DEQ")
            && self.honours_q(sys)
            && self.pcbs.get(i).and_then(|p| p.space.as_ref()).and_then(|s| s.store()).is_some_and(|st| st.dbd.access == Access::Dedb)
        {
            sys.locks().dequeue_database(self.id, self.dx(i));
            mask.status(Status::OK);
            return Status::OK;
        }
        // Any other function code gets AD (Messages and Codes, Volume 4, GC19-4243-03, "AD",
        // PDF p.131).
        let Some(f) = f else {
            mask.status(Status::AD);
            return Status::AD;
        };
        // A DB call on a PCB that is not a DB PCB gets AD (Messages and Codes, Volume 4,
        // GC19-4243-03, "AD", PDF p.131).
        if self.pcbs.get(i).is_none_or(|p| p.space.is_none()) {
            mask.status(Status::AD);
            return Status::AD;
        }
        // A database call without an I/O area gets AB and changes no position (Messages and
        // Codes, Volume 4, IMS 15.5, "DL/I status codes", AB, p.137; Tables 17 and 18 list it
        // for the get calls, ISRT, REPL and DLET, though the text of AB names only DEQ).
        if io.is_empty() {
            mask.status(Status::AB);
            return Status::AB;
        }
        if sys.unavailable.contains(&self.pcbs[i].def.dbd) {
            // Unavailable data: BA with INIT STATUS GROUPA/B (the call does nothing),
            // otherwise the program ends abnormally (U3303) and is backed out (Messages
            // and Codes, Volume 4, GC19-4243-03, "BA", PDF p.138; Application Programming,
            // SC19-3646-04, "Dealing with unavailable data", PDF p.70).
            if self.status_groupa {
                mask.status(Status::BA);
                return Status::BA;
            }
            self.backout(sys);
            self.abend = Some("U3303".into());
            mask.status(Status::BA);
            return Status::BA;
        }
        // A DB batch program (not online, not a BMP) cannot access DEDBs or MSDBs
        // (Application Programming, "DB batch processing", "Data that a DB batch program can
        // access"): the call fails naming that, instead of running as if in an online region.
        // The host says what the program is: System::online, Program::set_bmp (C ABI
        // oliviadb_set_online, oliviadb_set_bmp).
        let fast_path = self.pcbs[i].msdb.is_some()
            || self.pcbs[i].space.as_ref().and_then(|s| s.store()).is_some_and(|st| matches!(st.dbd.access, Access::Dedb | Access::Msdb));
        if fast_path && !sys.online && !self.bmp {
            self.last_error = Some(format!(
                "{}: a DB batch program cannot access DEDBs or MSDBs (IMS Application Programming, \"DB batch processing\"); run it as a BMP or online",
                self.pcbs[i].def.dbd
            ));
            mask.status(Status::AO);
            return Status::AO;
        }
        if self.pcbs[i].space.as_ref().and_then(|s| s.store()).is_some_and(|st| st.dbd.access == Access::Dedb) {
            self.fp_since_sync = true;
        }
        if self.snapshot.is_some() && matches!(f, Func::Isrt | Func::Repl | Func::Dlet | Func::Fld) {
            mask.status(Status::AM);
            return Status::AM;
        }
        // An index maintenance exit routine that fails leaves the call without effect: the
        // unit of work is put back as it was before the call (only for databases with such a
        // routine; the copy costs a walk of the unit of work's writes).
        let guard = match self.pcbs[i].space.as_ref().and_then(|s| s.store()) {
            Some(st) if matches!(f, Func::Isrt | Func::Repl | Func::Dlet) && st.indexes.iter().any(|x| x.exit.is_some()) => {
                let dx = st.db_ix;
                self.txns.get(dx).map(|t| (dx, t.writes().clone()))
            }
            _ => None,
        };
        let r = match (self.pcbs[i].msdb, sys.fast_path()) {
            (Some(rel), Some(fp)) => fp.msdb_call(&mut crate::ext::Call { prog: self, sys, f, i, mask: &mut mask, io, ssas }, rel),
            (Some(_), None) => Err(Error::Invalid(format!("MSDB {}: needs the Fast Path extension", self.pcbs[i].def.dbd))),
            (None, _) => self.dispatch(sys, f, i, &mut mask, io, ssas),
        };
        let st = match r {
            Ok(s) => s,
            Err(e) => {
                self.last_error = Some(e.to_string());
                if let Some((dx, w)) = guard {
                    self.txns[dx].restore(w);
                }
                Status::AO
            }
        };
        if st == Status::WAIT {
            return st;
        }
        if st == Status::DEADLOCK {
            return self.deadlock_victim(sys, &mut mask);
        }
        mask.status(st);
        st
    }

    fn dispatch(&mut self, sys: &mut System, f: Func, i: usize, mask: &mut DbMask, io: &mut [u8], ssas: &[&[u8]]) -> Result<Status> {
        if self.pcbs[i].two_readings {
            return self.dispatch_two_readings(sys, f, i, mask, io, ssas);
        }
        if self.pcbs[i].multi.is_some() {
            return self.dispatch_multi(sys, f, i, mask, io, ssas);
        }
        self.dispatch_single(sys, f, i, mask, io, ssas)
    }

    fn dispatch_single(&mut self, sys: &mut System, f: Func, i: usize, mask: &mut DbMask, io: &mut [u8], ssas: &[&[u8]]) -> Result<Status> {
        match f {
            Func::Isrt => self.isrt(sys, i, mask, io, ssas),
            Func::Repl => self.repl(sys, i, mask, io, ssas),
            Func::Dlet => self.dlet(sys, i, mask, io, ssas),
            Func::Fld => match sys.fast_path() {
                Some(fp) => fp.fld(&mut crate::ext::Call { prog: self, sys, f, i, mask, io, ssas }),
                // FLD works on MSDB and DEDB fields (Application Programming APIs,
                // SC19-3647-04, "FLD call", PDF p.24).
                None => Err(Error::Invalid("the FLD call needs the Fast Path extension".into())),
            },
            _ => self.get(sys, f, i, mask, io, ssas),
        }
    }

    /// Sync point for a program that goes on (online: a transaction's SYNCPOINT): commit
    /// the unit of work in every store, release locks, keep the program scheduled.
    /// Positions are reset, as after a SYNC or basic CHKP call (Application Programming,
    /// SC19-3646-04, "Current position after successful calls", PDF p.279).
    pub fn sync_point(&mut self, sys: &mut System) -> Result<()> {
        let r = self.commit_all(sys);
        self.release_after_commit(sys);
        self.savepoints.clear();
        self.reset_positions();
        if r.is_ok() {
            self.fp_since_sync = false;
        }
        r
    }

    /// Write `key` = `value` (a key of the system catalog, outside every database) with the
    /// next commit of this program's unit of work, in the same atomic commit: how a server
    /// records the outcome of a sync point a client may not have heard about
    /// (docs/operations.md, "When the server process dies"). Dropped when the unit of work
    /// is backed out or commits nothing.
    pub fn tag_next_commit(&mut self, key: &[u8], value: &[u8]) {
        let mut k = crate::system::CATALOG_NS.to_vec();
        k.extend_from_slice(key);
        self.commit_tag = Some((k, value.to_vec()));
    }

    /// Back out to the last sync point and keep the program scheduled (ROLB online;
    /// SYNCPOINT ROLLBACK): uncommitted updates discarded, locks released, positions reset
    /// (Application Programming, SC19-3646-04, "Backing out to a prior commit point: ROLL,
    /// ROLB, and ROLS", PDF p.306-308; "Current position after successful calls", PDF p.279).
    pub fn backout(&mut self, sys: &mut System) {
        self.rollback_all();
        self.savepoints.clear();
        self.reset_positions();
        self.fp_since_sync = false;
        sys.locks().release_all(self.id);
    }

    /// A server's lock wait limit ran out while this program waited for a lock (an optional
    /// limit of OliviaDB's DL/I server, off by default): the program ends abnormally with
    /// U3310, as when IRLM times a lock request out ("A lock request timed out by IRLM ...
    /// The application program terminates abnormally": Messages and Codes, Volume 3,
    /// GC27-6791-00, abend 3310, PDF p.632). Its unit of work is backed out and its locks
    /// released; later calls get AD, as after any abnormal end.
    pub fn lock_wait_expired(&mut self, sys: &mut System) {
        self.backout(sys);
        self.abend = Some("U3310".into());
    }

    /// Forget an outcome record set with [`Program::tag_next_commit`] that the call it was
    /// set for did not commit (a server tags only the commit point it was asked for).
    pub fn clear_commit_tag(&mut self) {
        self.commit_tag = None;
    }

    /// Version headers: the codec of each store tree for writer `program` (its layout
    /// bindings), set on the program's transactions.
    fn attach_codecs(&mut self, sys: &mut System, program: &str) -> Result<()> {
        self.codecs = (0..self.txns.len()).map(|ix| sys.meta_codec(ix, Some(program))).collect::<Result<Vec<_>>>()?;
        for (t, c) in self.txns.iter_mut().zip(&self.codecs) {
            t.set_codec(c.clone().map(|c| c as Arc<dyn oliviadb_core::meta::ValueCodec>));
        }
        Ok(())
    }

    /// The program's name for its layout bindings in the registry (the PSB name until set):
    /// segments it writes record the layout bound to (name, database, segment).
    pub fn set_program_name(&mut self, sys: &mut System, name: &str) -> Result<()> {
        self.program_name = Some(name.to_string());
        self.attach_codecs(sys, name)
    }

    /// The layout (a local number of the registry, 0: none) and REDEFINES variant that the
    /// next call's writes of segment type `segment` record, instead of the program's binding
    /// or the default: how the Java mapping records the layout of the class it writes.
    pub fn set_write_layout(&mut self, segment: &str, layout: u32, variant: Option<u32>) {
        for c in self.codecs.iter().flatten() {
            c.set_next(Some((segment.to_string(), oliviadb_core::meta::Meta { layout, variant })));
        }
    }

    /// Whether database PCB `pcb` may change data: its PROCOPT, or that of one of its
    /// sensitive segments, holds A, I, R, D or L (IMS 15.5 System Utilities, "Full-function or
    /// Fast Path database PCB statement" and "SENSEG statement", PROCOPT=;
    /// <https://www.ibm.com/docs/en/SSEPH2_15.5.0/pdf/IMS_15.5_System_Utilities.pdf>). `None`: no
    /// such database PCB.
    pub fn pcb_may_update(&self, pcb: usize) -> Option<bool> {
        let p = self.pcbs.get(pcb).filter(|p| p.def.kind == PcbKind::Db)?;
        let updates = |o: &str| o.to_ascii_uppercase().contains(['A', 'I', 'R', 'D', 'L']);
        Some(updates(&p.def.procopt) || p.def.sensegs.iter().any(|s| s.procopt.as_deref().is_some_and(updates)))
    }

    /// A call site's layout (`spec/schema.md` 4.1 JSON, its `source` carrying the copybook
    /// text a host has): the layout of the I/O area of the program's next call through
    /// database PCB `pcb` (0-based among the database PCBs). It is registered in the registry
    /// of the PCB's database (the same layout keeps its number; the source text is kept once,
    /// 4.2), and the next call's writes of its node type record it with `variant`, as
    /// [`Program::set_write_layout`] does. The layout's local number.
    pub fn call_layout(&mut self, sys: &mut System, pcb: usize, json: &str, variant: Option<u32>) -> Result<u32> {
        let Some(p) = self.pcbs.get(pcb) else { return Err(Error::Invalid(format!("no database PCB {}", pcb + 1))) };
        if p.def.kind != PcbKind::Db {
            return Err(Error::Invalid(format!("PCB {} is not a database PCB", pcb + 1)));
        }
        let dbd = p.def.dbd.clone();
        let e = sys.register_call_layout(&dbd, json)?;
        self.set_write_layout(&e.layout.node_type, e.number, variant);
        Ok(e.number)
    }

    /// Read everything at `version`, take no locks, refuse updates (AM).
    pub(crate) fn set_snapshot(&mut self, version: u64) {
        self.snapshot = Some(version);
        for (t, c) in self.txns.iter_mut().zip(self.codecs.iter()) {
            *t = Txn::new(version).with_codec(c.clone().map(|c| c as Arc<dyn oliviadb_core::meta::ValueCodec>));
        }
        for p in self.pcbs.iter_mut() {
            p.popt.nolock = true;
        }
    }

    /// Run as a BMP of an online system (how a BMP that made Fast Path calls since its
    /// last sync point ends is the Fast Path extension's rule).
    pub fn set_bmp(&mut self, on: bool) {
        self.bmp = on;
    }

    /// Honour the Q command code and DEQ for this program as for an online program
    /// (Application Programming APIs, IMS 15.5, "Q command code"), without making the system
    /// an online one: how a DL/I server takes what its client said of itself.
    pub fn set_honour_q(&mut self, on: bool) {
        self.honour_q = on;
    }

    /// Whether this program's Q command codes reserve segments: an online system
    /// ([`System::online`]), a BMP ([`Program::set_bmp`]) or a program said to be either
    /// ([`Program::set_honour_q`]). "IMS ignores Q in non-data sharing batch programs"
    /// (Application Programming APIs, IMS 15.5, "Q command code"). Reservations others have
    /// made stop every program, whatever it says of itself.
    fn honours_q(&self, sys: &System) -> bool {
        sys.online || self.bmp || self.honour_q
    }

    /// A Q command code without a class A-J (the only GL of the SSA parse): GL where Q is
    /// honoured (Application Programming APIs, IMS 15.5, "Q command code"); AJ in a batch
    /// program, which ignores Q, as the reference suite `cmd`, step C3ENQ, shows it.
    fn q_class_status(&self, sys: &System, st: Status) -> Status {
        if st == Status::GL && !self.honours_q(sys) { Status::AJ } else { st }
    }

    /// Note what the call's SSAs ask of Q; a status ends the call before it does anything.
    fn q_call(&mut self, sys: &System, i: usize, parsed: &[Ssa]) -> std::result::Result<(), Status> {
        self.q.levels.clear();
        self.q.also.clear();
        self.q.path = 0;
        // Most calls name no codes.
        if parsed.iter().all(|s| s.cmd.is_empty()) {
            return Ok(());
        }
        let level = |p: &Program, s: &Ssa| p.pcbs[i].vtypes[s.seg].level.saturating_sub(1) as usize;
        for s in parsed.iter().filter(|s| s.has(b'D')) {
            let l = level(self, s);
            self.q.path |= 1 << l.min(31);
        }
        if parsed.iter().all(|s| s.q == 0) || !self.honours_q(sys) {
            return Ok(());
        }
        // "The Q command code is not supported for MSDB organizations or for a secondary
        // index that is processed as a database" (Application Programming, IMS 15.5,
        // "Reserving segments for the exclusive use of your program"). The status is
        // OliviaDB's choice: AJ, a command code invalid for the call.
        let p = &self.pcbs[i];
        if p.msdb.is_some() || (!p.primary_index && matches!(p.space.as_deref(), Some(Space::Idx(_)))) {
            return Err(Status::AJ);
        }
        // Never run ahead of the program: a reservation is made, and counted, when the
        // program makes the call.
        if self.speculating {
            return Err(Status::WAIT);
        }
        let maxq = self.psb.maxq;
        if maxq == 0 {
            // IMS's default MAXQ is 0, and the call would end the program; 0.7.1 reserves and
            // says so instead.
            sys.warn_maxq(&self.psb.name);
        } else if sys.locks().q_calls(self.id) >= maxq {
            // "The application program attempted to issue more *Q command codes between
            // sync points than specified in the MAXQ parameter" (Messages and Codes,
            // Volume 3, IMS 15.5, "IMS abend codes", 0779): abnormal end, backed out.
            self.rollback_all();
            self.savepoints.clear();
            self.reset_positions();
            sys.locks().release_all(self.id);
            self.abend = Some("U0779".into());
            self.last_error = Some(format!("PSB {}: more calls with Q command codes between sync points than MAXQ={maxq} (U0779)", self.psb.name));
            return Err(Status::AO);
        }
        self.q.levels = parsed.iter().filter(|s| s.q != 0).map(|s| (level(self, s), s.q)).collect();
        self.q.made = true;
        Ok(())
    }

    /// After a call: one with Q that was made (it did not have to wait) counts for MAXQ.
    fn q_count(&mut self, sys: &System, st: Status) {
        if std::mem::take(&mut self.q.made) && st != Status::WAIT && self.abend.is_none() {
            sys.locks().count_q_call(self.id);
        }
    }

    /// Whether PCB `i` can change data.
    fn update_capable(&self, i: usize) -> bool {
        let p = &self.pcbs[i];
        p.popt.ins || p.popt.repl || p.popt.del || p.popt.load || p.sopt.iter().any(|o| o.ins || o.repl || o.del)
    }

    /// Add to `q` what reservations bear on a lock of the segment at `phys` in `store`:
    /// "If you use the Q command code on a root segment, other programs in which the PCB
    /// does not have update capability can access the database record. Programs in which
    /// the PCB has update capability cannot access any of the segments in that database
    /// record. If you use the Q command code on a dependent segment, other programs can read
    /// the segment using one of the Get calls without the hold" (Application Programming
    /// APIs, IMS 15.5, "Q command code", "Considerations for root and dependent segments").
    fn q_tests(&self, i: usize, store: &Store, phys: &[u8], mode: LockMode, q: &mut crate::lock::QLocks) {
        let mut comps = vec![];
        if !store.split(phys, &mut comps) || comps.is_empty() {
            return;
        }
        let name = |k: &[u8]| -> Vec<u8> {
            let mut v = vec![store.db_ix as u8];
            v.extend_from_slice(k);
            v
        };
        let root = &phys[..comps[0].end];
        if self.update_capable(i) {
            q.tests.push((name(root), false));
        }
        if self.q.below {
            q.tests.push((name(phys), true));
        }
        if mode != LockMode::Share {
            // The segment a get-hold or an update names, and those a path get-hold holds
            // with it.
            for (l, c) in comps.iter().enumerate().skip(1) {
                if l + 1 == comps.len() || (mode == LockMode::Hold && self.q.path & (1 << l.min(31)) != 0) {
                    q.tests.push((name(&phys[..c.end]), false));
                }
            }
        }
    }

    /// The reservations the call makes with the lock of the segment at `key` (the PCB's
    /// view): each level whose SSA has Q.
    fn q_reserve(&self, sys: &System, i: usize, key: &[u8], q: &mut crate::lock::QLocks) {
        let Some(space) = self.pcbs[i].space.clone() else { return };
        let mut comps = vec![];
        if !space.split(key, &mut comps) {
            return;
        }
        let name = |dx: usize, k: &[u8]| -> Vec<u8> {
            let mut v = vec![dx as u8];
            v.extend_from_slice(k);
            v
        };
        let rd = Rd::new(&self.txns, sys, self.dx(i));
        for &(level, classes) in &self.q.levels {
            let Some(c) = comps.get(level) else { continue };
            let prefix = &key[..c.end];
            match &*space {
                Space::Log(l) => {
                    // Every physical segment this level of the logical view adds.
                    let above = if level == 0 { vec![] } else { l.path_segments(rd, &key[..comps[level - 1].end]).unwrap_or_default() };
                    for s in l.path_segments(rd, prefix).unwrap_or_default() {
                        if !above.contains(&s) {
                            q.reserve.push((name(l.stores[s.0].db_ix, &s.1), classes));
                        }
                    }
                }
                _ => {
                    let Some(store) = space.store() else { continue };
                    if space.is_phys() {
                        q.reserve.push((name(store.db_ix, prefix), classes));
                    } else if let Ok(Some(k)) = space.phys_key(rd, prefix) {
                        q.reserve.push((name(store.db_ix, &k), classes));
                    }
                }
            }
        }
    }

    /// [`Self::lock`] for the segment a call returns or inserts: its Q command codes reserve
    /// (Application Programming APIs, IMS 15.5, "Q command code").
    fn lock_found(&mut self, sys: &System, i: usize, key: &[u8], mode: LockMode) -> std::result::Result<(), Status> {
        self.q.reserving = !self.q.levels.is_empty();
        let r = self.lock(sys, i, key, mode);
        self.q.reserving = false;
        r
    }

    /// Whether this batch program runs with dynamic backout: its step has BKO=Y and its log
    /// on disk (both are needed: System Definition, GC19-3660-04, "BKO= parameter for
    /// procedures", PDF p.548). With it a ROLB without an I/O area, SETS and ROLS back out;
    /// without it they get AL (Messages and Codes, Volume 4, GC19-4243-03, "AL", PDF p.134;
    /// Application Programming, SC19-3646-04, "Backing out to a prior commit point", Batch
    /// programs, PDF p.309). Defaults to `System::dynamic_backout` (off).
    pub fn set_dynamic_backout(&mut self, on: bool) {
        self.dynamic_backout = on;
    }

    /// End the program: normally (`Ok(None)`, its unit of work committed) or, as a BMP
    /// with Fast Path calls since its last sync point, abnormally when the Fast Path
    /// extension says so (`Ok(Some(abend code))`, backed out).
    pub fn end(mut self, sys: &mut System) -> Result<Option<String>> {
        if self.bmp
            && self.fp_since_sync
            && let Some(code) = sys.fast_path().and_then(|fp| fp.bmp_end())
        {
            self.rollback_all();
            sys.locks().release_all(self.id);
            return Ok(Some(code));
        }
        self.terminate(sys)?;
        Ok(None)
    }

    /// End the program normally: commit its unit of work (normal termination is a commit
    /// point: Application Programming, SC19-3646-04, "Where commit points occur", PDF p.63).
    pub fn terminate(mut self, sys: &mut System) -> Result<()> {
        // The end of the program commits and syncs here: nothing waits for it afterwards.
        self.group_commit = false;
        let mut r = self.commit_all(sys);
        if r.is_ok() {
            for p in &self.pcbs {
                if let Some(ds) = &p.seq_out
                    && let Err(e) = sys.save_sequential(&p.def.dbd, ds)
                {
                    r = Err(e);
                }
            }
        }
        sys.locks().release_all(self.id);
        r?;
        Ok(())
    }

    /// Commit the unit of work in every store it touched. Stores are committed one after
    /// the other: a crash between them can leave a unit of work that spans mapped stores
    /// committed in some and not others (one store, the default, is atomic).
    fn commit_all(&mut self, sys: &mut System) -> Result<()> {
        for d in std::mem::take(&mut self.deferred) {
            match d {
                Deferred::Repl { dx, key, data } => self.txns[dx].put(&key, &data),
                Deferred::Sync { dx, key, change } => {
                    if let Some(old) = self.txns[dx].get(sys.db_at(dx), &key)? {
                        let mut new = old.clone();
                        match change.apply(self.rt, &mut new) {
                            crate::ext::SyncOutcome::Write if new != old => self.txns[dx].put(&key, &new),
                            // The interval's changes are backed out and the sync call
                            // gets FA (Messages and Codes, Volume 4, GC19-4243-03, "FA",
                            // PDF p.142).
                            crate::ext::SyncOutcome::Overflow => {
                                self.rollback_all();
                                self.overflow = true;
                                return Ok(());
                            }
                            // A verify no longer true at the sync point: IMS backs out and
                            // reprocesses the unit of work (Database Administration,
                            // "Overhead resulting from reprocessing"). Backed out here, and
                            // the sync point fails naming the segment: the host reprocesses.
                            crate::ext::SyncOutcome::Reprocess => {
                                self.rollback_all();
                                sys.locks().release_all(self.id);
                                return Err(Error::Invalid(
                                    "a FLD VERIFY no longer holds at the sync point: the changes since the last sync point are backed out; reprocess the unit of work (IMS reprocesses it)".into(),
                                ));
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        let mut parts: Vec<(usize, crate::system::Ops)> = self
            .txns
            .iter()
            .enumerate()
            .filter(|(_, t)| !t.is_empty())
            .map(|(dx, t)| (dx, t.writes().iter().map(|(k, v)| (k.clone(), v.clone())).collect()))
            .collect();
        // The outcome record goes into the system's own store, atomically with the unit of
        // work (only when it changed something: an empty unit of work has nothing to lose).
        if let Some((k, v)) = self.commit_tag.take()
            && !parts.is_empty()
        {
            match parts.iter_mut().find(|(dx, _)| *dx == 0) {
                Some((_, ops)) => ops.push((k, Some(v))),
                None => parts.insert(0, (0, vec![(k, Some(v))])),
            }
        }
        // One store: an ordinary atomic commit (with group commit, synced by the host
        // after it releases the system: `crate::gsync`); several: atomic across stores.
        let r = if parts.is_empty() {
            Ok(())
        } else if self.group_commit && parts.len() == 1 {
            let (ix, ops) = parts.pop().unwrap();
            sys.commit_unsynced(ix, &ops).map(|p| self.unsynced = Some(p))
        } else {
            sys.commit_multi(parts)
        };
        if r.is_ok() {
            for g in self.pcbs.iter_mut().filter_map(|p| p.gsam.as_mut()) {
                g.committed = g.next;
            }
        }
        self.rollback_all();
        r
    }

    /// Group commit for this program's sync points (off by default): a sync point writes
    /// the unit of work to the log without syncing it and keeps the program's locks; the
    /// host takes [`Program::take_pending_sync`] after the call, waits on it without the
    /// system's lock, then calls [`Program::after_durable`]. A sync point that spans several
    /// stores, and the end of the program, still sync before they return.
    pub fn set_group_commit(&mut self, on: bool) {
        self.group_commit = on;
    }

    /// The last call's commit when it is written but not yet durable (group commit).
    pub fn take_pending_sync(&mut self) -> Option<crate::gsync::PendingSync> {
        self.unsynced.take()
    }

    /// The commit the host waited on is durable (or failed): the program's locks go.
    pub fn after_durable(&mut self, sys: &mut System) {
        sys.locks().release_all(self.id);
    }

    /// Locks go at a sync point, unless its commit is still to be made durable.
    fn release_after_commit(&mut self, sys: &mut System) {
        self.note_wait(sys, Status::OK);
        if self.unsynced.is_none() {
            sys.locks().release_all(self.id);
        }
    }

    fn rollback_all(&mut self) {
        self.deferred.clear();
        self.commit_tag = None;
        for t in self.txns.iter_mut() {
            t.rollback();
        }
        // The GSAM records backed out are written again in their place.
        let committed: Vec<Option<u64>> = self.pcbs.iter().map(|p| p.gsam.as_ref().map(|g| g.committed)).collect();
        self.set_gsam_output(&committed);
    }

    /// The record number each PCB's GSAM output stands at (`None`: not a GSAM output PCB).
    fn gsam_output(&self) -> Vec<Option<u64>> {
        self.pcbs.iter().map(|p| p.gsam.as_ref().filter(|g| g.output).map(|g| g.next)).collect()
    }

    /// Put the GSAM output PCBs back to these record numbers; at 0 the data set has not been
    /// opened, so the next ISRT writes it from the beginning.
    fn set_gsam_output(&mut self, at: &[Option<u64>]) {
        for (p, at) in self.pcbs.iter_mut().zip(at) {
            if let (Some(g), Some(n)) = (p.gsam.as_mut().filter(|g| g.output), at) {
                g.next = *n;
                g.started = *n > 0;
            }
        }
    }

    /// Where every GSAM PCB stands, for a symbolic checkpoint.
    fn gsam_positions(&self, sys: &System) -> Result<Vec<Position>> {
        let mut out = vec![];
        for (i, p) in self.pcbs.iter().enumerate() {
            let Some(g) = &p.gsam else { continue };
            let last = match g.ns {
                Some(ns) if g.next > 0 => self.txns[0].get(sys.db_at(0), &crate::dataset::record_key(ns, g.next - 1))?,
                _ => None,
            };
            out.push(Position {
                pcb: i as u16,
                dbd: p.def.dbd.clone(),
                output: g.output,
                form: g.form,
                record: g.record as u32,
                next: g.next,
                last_len: last.map_or(0, |r| r.len() as u32),
            });
        }
        Ok(out)
    }

    /// XRST with GSAM: check that every data set fits the checkpoint's positions, then cut
    /// the output data sets to them in one commit and take the positions. `Err` in the outer
    /// result: the store failed; in the inner one: why nothing can be repositioned.
    fn gsam_reposition(&mut self, sys: &mut System, saved: Option<&[Position]>) -> Result<std::result::Result<(), String>> {
        let now = self.gsam_positions(sys)?;
        if now.is_empty() {
            return Ok(Ok(()));
        }
        let Some(saved) = saved else {
            return Ok(Err("the checkpoint holds no GSAM positions (it was made by OliviaDB 0.6 or by a PSB without GSAM PCBs)".into()));
        };
        if saved.len() != now.len() || now.iter().zip(saved).any(|(n, s)| (n.pcb, &n.dbd, n.output) != (s.pcb, &s.dbd, s.output)) {
            return Ok(Err("the PSB's GSAM PCBs are not those of the checkpoint".into()));
        }
        let mut cut = Txn::latest();
        for s in saved {
            let g = self.pcbs[s.pcb as usize].gsam.as_ref().expect("GSAM PCB");
            let dd = format!("GSAM database {}", s.dbd);
            if g.form != s.form {
                return Ok(Err(format!("{dd}: RECFM= is not the one of the checkpoint")));
            }
            if g.record as u32 != s.record {
                return Ok(Err(format!("{dd}: RECORD= is {}, at the checkpoint {}", g.record, s.record)));
            }
            if s.next == 0 {
                continue;
            }
            let name = sys.need_dbd(&s.dbd).map(|d| if s.output { d.dd2.clone() } else { d.dd1.clone() })?.unwrap_or_default();
            let Some(ns) = g.ns else { return Ok(Err(format!("{dd}: DD {name} is a dummy, at the checkpoint {} records were before the position", s.next))) };
            let pre = ns.to_be_bytes();
            let from = crate::dataset::record_key(ns, s.next);
            let mut it = self.txns[0].iter(sys.db_at(0));
            it.seek(&pre)?;
            let (mut held, mut last_len) = (0u64, 0);
            while it.valid() && it.key().starts_with(&pre) && it.key() < from.as_slice() {
                held += 1;
                last_len = it.value().len() as u32;
                it.next()?;
            }
            if held != s.next {
                return Ok(Err(format!("{dd}: data set of DD {name} holds {held} records, the checkpoint's position is after record {}", s.next)));
            }
            if last_len != s.last_len {
                return Ok(Err(format!("{dd}: data set of DD {name}: record {} has {last_len} bytes, at the checkpoint {}", s.next, s.last_len)));
            }
            if s.output {
                while it.valid() && it.key().starts_with(&pre) {
                    cut.delete(it.key());
                    it.next()?;
                }
            }
        }
        if !cut.is_empty() {
            cut.commit(sys.db_mut(0))?;
        }
        for s in saved {
            let g = self.pcbs[s.pcb as usize].gsam.as_mut().expect("GSAM PCB");
            g.next = s.next;
            g.started = g.output && s.next > 0;
            g.committed = if g.output { s.next } else { 0 };
        }
        Ok(Ok(()))
    }

    /// End the program abnormally: its uncommitted changes are discarded (its locks
    /// are released when the system next looks at them).
    pub fn abort(self) {}

    fn reset_positions(&mut self) {
        self.dlets.clear();
        for p in self.pcbs.iter_mut() {
            p.cur = None;
            p.resume = Resume::Start;
            p.parent = None;
            p.hold = None;
            if let Some(m) = p.multi.as_mut() {
                m.clear();
            }
        }
    }

    /// The store index of PCB `i`'s database.
    fn dx(&self, i: usize) -> usize {
        match self.pcbs.get(i).and_then(|p| p.space.as_deref()) {
            Some(Space::Idx(sp)) => match &sp.kind {
                IdxKind::Primary(s) => s.db_ix,
                IdxKind::Secondary(ix, _) => ix.db_ix,
            },
            Some(sp) => sp.store().map_or(0, |s| s.db_ix),
            None => 0,
        }
    }

    // ---- locks ----------------------------------------------------------------------

    /// Lock the database record of a physical key for this program.
    fn lock(&mut self, sys: &System, i: usize, key: &[u8], mode: LockMode) -> std::result::Result<(), Status> {
        let dx = self.dx(i);
        let p = &self.pcbs[i];
        if mode == LockMode::Share && p.popt.nolock && !self.q.reserving {
            return Ok(());
        }
        let Some(space) = p.space.clone() else { return Ok(()) };
        if let Space::Log(l) = &*space {
            return self.lock_logical(sys, i, l, key, mode);
        }
        let phys_owned;
        let phys: &[u8] = if space.is_phys() {
            key
        } else {
            phys_owned = match space.phys_key(Rd::new(&self.txns, sys, dx), key) {
                Ok(Some(k)) => k,
                _ => return Ok(()),
            };
            &phys_owned
        };
        let Some(store) = space.store() else { return Ok(()) };
        // Lock names carry the store, so equal keys in different stores do not collide.
        let name = |k: &[u8]| -> Vec<u8> {
            let mut v = vec![dx as u8];
            v.extend_from_slice(k);
            v
        };
        let set: Vec<(Vec<u8>, LockMode)> = match sys.lock_level {
            // The record is the root component.
            crate::system::LockLevel::Record => match store.root_end(phys) {
                Some(e) => vec![(name(&phys[..e]), mode)],
                None => return Ok(()),
            },
            // The segment, its ancestors shared.
            crate::system::LockLevel::Segment => {
                let mut comps = vec![];
                if !store.split(phys, &mut comps) || comps.is_empty() {
                    return Ok(());
                }
                let n = comps.len();
                comps.iter().enumerate().map(|(j, c)| (name(&phys[..c.end]), if j + 1 == n { mode } else { LockMode::Share })).collect()
            }
        };
        // With nothing reserved and nothing to reserve, the request is the record locks alone.
        let outcome = if !sys.locks().any_reserved() && !self.q.reserving {
            sys.locks().acquire_set(self.id, &set, i)
        } else {
            let mut q = crate::lock::QLocks::default();
            if sys.locks().any_reserved() {
                self.q_tests(i, store, phys, mode, &mut q);
                q.tests.append(&mut self.q.also);
            }
            if self.q.reserving {
                self.q_reserve(sys, i, key, &mut q);
            }
            sys.locks().acquire_q(self.id, &set, i, &q)
        };
        match outcome {
            LockOutcome::Granted => Ok(()),
            LockOutcome::Wait => Err(Status::WAIT),
            LockOutcome::Deadlock => Err(Status::DEADLOCK),
        }
    }

    /// Program isolation through a logical database: every physical database record the
    /// node at `key` puts the program in (the logical root's, and the logical child's and
    /// destination parent's of each concatenated segment on its path, which may be in other
    /// databases and stores) is locked as a physical PCB of that database would lock it, so
    /// programs reaching the same record through different paths are kept apart.
    fn lock_logical(&mut self, sys: &System, i: usize, l: &crate::logical::LogSpace, key: &[u8], mode: LockMode) -> std::result::Result<(), Status> {
        let Ok(segs) = l.path_segments(Rd::new(&self.txns, sys, self.dx(i)), key) else { return Ok(()) };
        let segs: Vec<(Arc<Store>, Vec<u8>)> = segs.into_iter().map(|(si, k)| (l.stores[si].clone(), k)).collect();
        let reserve = self.q.reserving.then(|| {
            let mut q = crate::lock::QLocks::default();
            self.q_reserve(sys, i, key, &mut q);
            q.reserve
        });
        self.lock_segments_q(sys, i, &segs, mode, reserve.unwrap_or_default())
    }

    /// Lock the database records of segments of any database (each at its physical key in
    /// its store) for PCB `i`, all or none: the record (its root) at record level; at
    /// segment level the segment, its ancestors shared. Lock names carry the store, as
    /// [`Self::lock`] names them, so a physical PCB of that database meets the same lock.
    fn lock_segments(&mut self, sys: &System, i: usize, segs: &[(Arc<Store>, Vec<u8>)], mode: LockMode) -> std::result::Result<(), Status> {
        self.lock_segments_q(sys, i, segs, mode, vec![])
    }

    fn lock_segments_q(
        &mut self,
        sys: &System,
        i: usize,
        segs: &[(Arc<Store>, Vec<u8>)],
        mode: LockMode,
        reserve: Vec<(Vec<u8>, u16)>,
    ) -> std::result::Result<(), Status> {
        let mut set: Vec<(Vec<u8>, LockMode)> = vec![];
        let mut add = |name: Vec<u8>, m: LockMode| match set.iter_mut().find(|(n, _)| *n == name) {
            Some(e) => {
                if m == LockMode::Exclusive {
                    e.1 = m;
                }
            }
            None => set.push((name, m)),
        };
        for (store, phys) in segs {
            let name = |k: &[u8]| -> Vec<u8> {
                let mut v = vec![store.db_ix as u8];
                v.extend_from_slice(k);
                v
            };
            match sys.lock_level {
                crate::system::LockLevel::Record => {
                    if let Some(e) = store.root_end(phys) {
                        add(name(&phys[..e]), mode);
                    }
                }
                crate::system::LockLevel::Segment => {
                    let mut comps = vec![];
                    if !store.split(phys, &mut comps) || comps.is_empty() {
                        continue;
                    }
                    let n = comps.len();
                    for (j, c) in comps.iter().enumerate() {
                        add(name(&phys[..c.end]), if j + 1 == n { mode } else { LockMode::Share });
                    }
                }
            }
        }
        if set.is_empty() {
            return Ok(());
        }
        let mut q = crate::lock::QLocks { tests: vec![], reserve };
        if sys.locks().any_reserved() {
            for (store, phys) in segs {
                self.q_tests(i, store, phys, mode, &mut q);
            }
            q.tests.append(&mut self.q.also);
        }
        match sys.locks().acquire_q(self.id, &set, i, &q) {
            LockOutcome::Granted => Ok(()),
            LockOutcome::Wait => Err(Status::WAIT),
            LockOutcome::Deadlock => Err(Status::DEADLOCK),
        }
    }

    /// The program was chosen as the victim of a deadlock: its unit of work is backed out;
    /// with INIT STATUS GROUPB it gets BC, otherwise it ends abnormally (U0777). In batch
    /// the BC needs dynamic backout when the program had changed the database: "If changes
    /// were made to the database, and a disklog does not exist or BKO=YES is not specified,
    /// a 777 pseudoabend occurs" (Application Programming APIs, SC19-3647-04, "INIT call",
    /// "Enabling deadlock occurrence status codes: INIT STATUS GROUPB", PDF p.65).
    fn deadlock_victim(&mut self, sys: &System, mask: &mut DbMask) -> Status {
        let changed = self.txns.iter().any(|t| !t.writes().is_empty()) || !self.deferred.is_empty();
        let bc = self.status_groupb && (sys.online || !changed || self.dynamic_backout);
        self.rollback_all();
        self.savepoints.clear();
        self.reset_positions();
        sys.locks().release_all(self.id);
        if bc {
            // OliviaDB's behaviour (no manual states it): level 00, the segment name and key feedback length as
            // they were, the key feedback bytes set to binary zeros.
            mask.level(0);
            let n = mask.read_kfb_len();
            mask.kfb_zero(0, n);
            mask.status(Status::BC);
            Status::BC
        } else {
            self.abend = Some("U0777".into());
            Status::DEADLOCK
        }
    }

    // ---- reporting ------------------------------------------------------------------

    /// Report the node at `key` in the PCB: level, name, key feedback (Application
    /// Programming, SC19-3646-04, "Specifying the DB PCB mask", Table 35 notes 2, 6, 7 and
    /// 9, PDF p.247-248).
    fn report_key(&mut self, i: usize, mask: &mut DbMask, key: &[u8]) {
        self.report_key_with_kfb(i, mask, key, true);
    }

    fn report_key_with_kfb(&mut self, i: usize, mask: &mut DbMask, key: &[u8], write_kfb: bool) {
        let space = self.pcbs[i].space.clone().unwrap();
        if !space.split(key, &mut self.comps) || self.comps.is_empty() {
            return;
        }
        let vt = self.comps.last().unwrap().ty;
        let v = &self.pcbs[i].vtypes[vt];
        mask.level(v.level);
        mask.segname(&v.name);
        if write_kfb {
            let kfb = space.kfb(key, &self.comps);
            mask.kfb_len(kfb.len());
            mask.kfb_at(0, &kfb);
        }
    }

    fn report_none(mask: &mut DbMask) {
        mask.level(0);
        mask.segname("");
        mask.kfb_len(0);
    }

    /// Nothing satisfied the call at the first level: no level, no name, no key, and the
    /// root key's part of the key feedback area is set to binary zeros (OliviaDB's
    /// behaviour; no manual states it).
    fn report_nothing_at_root(&self, i: usize, mask: &mut DbMask) {
        Self::report_none(mask);
        let n = self.pcbs[i].vtypes.first().map_or(0, |v| v.kfb);
        mask.kfb_zero(0, n);
    }

    /// The processing options of view type `vt` of PCB `i` (SENSEG PROCOPT, else the PCB's).
    fn sopt(&self, i: usize, vt: usize) -> Popt {
        let p = &self.pcbs[i];
        p.sopt.get(vt).copied().unwrap_or(p.popt)
    }

    /// Report a segment type without an occurrence (SSA errors): level, name and the
    /// concatenated key length, key feedback area untouched.
    fn report_type(&self, i: usize, mask: &mut DbMask, vt: usize) {
        let p = &self.pcbs[i];
        if vt >= p.vtypes.len() {
            return;
        }
        let v = &p.vtypes[vt];
        mask.level(v.level);
        mask.segname(&v.name);
        mask.kfb_len(p.ssa.segs[vt].ckey_len);
    }

    /// The prefix of `key` down to level `level` (1-based), if it has that many levels.
    fn ancestor(&mut self, i: usize, key: &[u8], level: usize) -> Option<Vec<u8>> {
        let space = self.pcbs[i].space.clone()?;
        if level == 0 || !space.split(key, &mut self.comps) || self.comps.len() < level {
            return None;
        }
        Some(key[..self.comps[level - 1].end].to_vec())
    }

    fn comps_of(&self, i: usize, key: &[u8]) -> Vec<Comp> {
        let mut c = vec![];
        if let Some(s) = &self.pcbs[i].space {
            s.split(key, &mut c);
        }
        c
    }

    /// Parse and validate the SSAs of a call; on error the PCB is filled in and the
    /// status returned.
    fn parse_ssas(&mut self, i: usize, mask: &mut DbMask, ssas: &[&[u8]]) -> std::result::Result<Vec<Ssa>, Status> {
        let mut out: Vec<Ssa> = Vec::with_capacity(ssas.len());
        let sch = self.pcbs[i].ssa.clone();
        let sec = matches!(self.pcbs[i].space.as_deref(), Some(Space::Sec(_)));
        for raw in ssas {
            let prev = out.last().map(|s| s.seg);
            match ssa::parse_in(self.rt.charset, !self.rt.big_endian, &sch, raw, prev) {
                Ok(s) => {
                    // Command code D needs PROCOPT P, else AM (Application Programming APIs,
                    // SC19-3647-04, "D command code", PDF p.229; Messages and Codes, Volume
                    // 4, GC19-4243-03, "AM", PDF p.134). OliviaDB asks for P everywhere; the
                    // manuals exempt DEDBs and a batch program's ISRT.
                    if s.has(b'D') && !self.pcbs[i].popt.path {
                        self.report_type(i, mask, s.seg);
                        return Err(Status::AM);
                    }
                    if s.ckey.is_some() && out.iter().any(|o| o.ckey.is_some()) {
                        // Command code C at more than one level.
                        self.report_type(i, mask, s.seg);
                        return Err(Status::AJ);
                    }
                    let mut s = s;
                    if let (Some(space), Some(q)) = (self.pcbs[i].space.as_deref(), s.qual.as_mut()) {
                        let v = &self.pcbs[i].vtypes[s.seg];
                        let node = space.node_mask(s.seg, v.phys, v.data_off);
                        for c in q.terms.iter_mut().flatten().flatten() {
                            c.mask = node.slice(c.field.start, c.field.len);
                        }
                    }
                    out.push(s);
                }
                Err(e) if e.status == Status::AC => {
                    // Position at the level of the last valid SSA, or that SSA's type.
                    let level = out.last().map_or(0, |s| self.pcbs[i].vtypes[s.seg].level as usize);
                    let anc = self.pcbs[i].cur.clone().and_then(|c| self.ancestor(i, &c, level));
                    match (anc, out.last()) {
                        (Some(a), _) => self.report_key(i, mask, &a),
                        (None, Some(s)) => self.report_type(i, mask, s.seg),
                        (None, None) => Self::report_none(mask),
                    }
                    return Err(Status::AC);
                }
                Err(e) => {
                    let keep = e.keep || (e.status == Status::AK && sec && e.seg.is_some_and(|s| s > 0) && self.names_indexed_field(i, raw));
                    if !keep {
                        match e.seg {
                            Some(seg) => self.report_type(i, mask, seg),
                            None => Self::report_none(mask),
                        }
                    }
                    return Err(e.status);
                }
            }
        }
        Ok(out)
    }

    /// Whether an SSA's qualification names the indexed field of the PCB's secondary
    /// processing sequence (used on a dependent: AK, PCB left as it was).
    fn names_indexed_field(&self, i: usize, raw: &[u8]) -> bool {
        let Some(f) = self.pcbs[i].ssa.segs.first().and_then(|s| s.fields.iter().find(|f| f.indexed)) else { return false };
        raw.windows(8).any(|w| w == f.name)
    }

    // ---- search ---------------------------------------------------------------------

    /// The view types from the root down to `vt`.
    fn vpath(&self, i: usize, vt: usize) -> Vec<usize> {
        let mut v = vec![vt];
        let mut t = vt;
        while let Some(p) = self.pcbs[i].vtypes[t].parent {
            v.push(p);
            t = p;
        }
        v.reverse();
        v
    }

    /// Search levels from the SSAs (command code C becomes `key = value` at each keyed
    /// level of its path: Application Programming APIs, SC19-3647-04, "C command code", PDF
    /// p.229).
    fn levels(&self, i: usize, path: &[usize], ssas: &[Ssa]) -> std::result::Result<Vec<Level>, String> {
        let p = &self.pcbs[i];
        let mut lv: Vec<Level> = path.iter().map(|&vt| Level { vt, ..Default::default() }).collect();
        for s in ssas {
            let Some(j) = path.iter().position(|&x| x == s.seg) else { continue };
            let l = &mut lv[j];
            l.qual = s.qual.clone();
            l.first = s.has(b'F');
            l.last = s.has(b'L');
            l.path = s.has(b'D');
            l.pmark = s.has(b'P');
            l.rptr = s.ssp.iter().find(|x| x.0 == b'R').map(|x| x.1);
            if let Some(ck) = &s.ckey {
                let mut off = 0;
                for (jj, &vt) in path.iter().enumerate().take(j + 1) {
                    let n = p.vtypes[vt].kfb;
                    if n == 0 {
                        continue;
                    }
                    let Some(fi) = p.ssa.segs[vt].seq else {
                        off += n;
                        continue;
                    };
                    let f = &p.ssa.segs[vt].fields[fi];
                    let mask = p
                        .space
                        .as_deref()
                        .map_or_else(Default::default, |sp| sp.node_mask(vt, p.vtypes[vt].phys, p.vtypes[vt].data_off).slice(f.field.start, f.field.len));
                    let cond = Cond {
                        field: f.field.clone(),
                        ordering: f.ordering,
                        indexed: f.indexed,
                        typed: f.typed,
                        op: Op::Eq,
                        value: ck[off..off + n].to_vec(),
                        mask,
                    };
                    off += n;
                    let q = lv[jj].qual.get_or_insert_with(|| Qual { terms: vec![vec![vec![]]] });
                    for g in q.terms[0].iter_mut() {
                        g.push(cond.clone());
                    }
                }
            }
        }
        // Root order of the primary index view ignores qualification on GU (set by the
        // caller); bounds for the rest.
        for l in lv.iter_mut() {
            if let Some(q) = &l.qual {
                let (lo, hi) = q.key_range();
                l.lo = lo;
                l.hi = hi;
                if let Space::Phys(st) = p.space.as_deref().unwrap()
                    && st.schema.types[l.vt].bucket_len > 0
                {
                    // Hashed roots: only an exact key gives a position.
                    l.lo = None;
                    l.hi = None;
                    if let Some(k) = q.exact_key(st.dbd.segments[l.vt].key_len()) {
                        let mut c = st.bucket(l.vt, &k)?;
                        c.extend_from_slice(&k);
                        l.lo = Some((c.clone(), true));
                        l.hi = Some((c, true));
                    }
                }
            }
        }
        Ok(lv)
    }

    /// Resume within a parent fixed by position or by exact unique keys: after the last
    /// target twin, or immediately after the parent if there are no twins. If an
    /// ancestor can vary under a fixed parent, resume after its eligible subtrees.
    /// The feedback need not describe the last occurrence examined.
    /// IMS 15.5 Application Programming, "Current position after unsuccessful calls",
    /// "Position after an unsuccessful retrieval or ISRT call" (pp. 247–248).
    /// https://www.ibm.com/docs/en/SSEPH2_15.5.0/com.ibm.ims155.doc.apg/ims_currentpostafterfail.htm
    fn after_last_twin(&self, i: usize, sys: &System, levels: &[Level], fixed: usize, deepest: Option<&[u8]>) -> Result<Option<Vec<u8>>> {
        let (Some(Space::Phys(store)), Some(parent)) = (self.pcbs[i].space.as_deref(), deepest) else { return Ok(None) };
        let k = levels.len();
        if k < 2 {
            return Ok(None);
        }
        let comps = self.comps_of(i, parent);
        let mut scan_level = k - 1;
        for (j, lv) in levels[..k - 1].iter().enumerate().skip(fixed) {
            let seg = &store.dbd.segments[lv.vt];
            if lv.first || lv.last || lv.rptr.is_some() {
                return Ok(None);
            }
            if lv.qual.as_ref().and_then(|q| q.exact_key(seg.key_len())).is_none() {
                if j > 0 && lv.lo.is_some() && lv.hi.is_none() {
                    scan_level = j;
                    break;
                }
                return Ok(None);
            }
            if !seg.unique_key() {
                // All occurrences of this sequence key were eligible. Resume after
                // their subtrees, not amongst the dependents of the last matching one.
                return Ok(comps.get(j).and_then(|c| prefix_successor(&parent[..c.key_end])));
            }
        }
        let Some(parent_comp) = comps.get(scan_level - 1) else { return Ok(None) };
        let parent = &parent[..parent_comp.end];
        let space = self.pcbs[i].space.as_deref().unwrap();
        let mut twins = parent.to_vec();
        twins.extend_from_slice(&space.schema().types[levels[scan_level].vt].code.to_be_bytes());
        let dx = self.dx(i);
        let (mut comps, mut last) = (vec![], None);
        // The last twin is found backwards from the end of the twins' range, when the keys are
        // stored as they are logically (no group route): the entries deleted among the first
        // twins, or after a deleted twin key a call asked for, are not stepped over (a GU of a
        // deleted twin key).
        let routed = twins.len() >= NS_LEN && sys.db_at(dx).group_route(u16::from_be_bytes([twins[0], twins[1]])).is_some();
        if !routed && let Some(end) = prefix_successor(&twins) {
            if let Some(lk) = self.txns[dx].last_key_in(sys.db_at(dx), &twins, &end)?
                && space.split(&lk, &mut comps)
                && comps.len() > scan_level
            {
                let key = lk[..comps[scan_level].end].to_vec();
                let next = prefix_successor(&key);
                last = Some((key, next));
            }
            return Ok(Some(match last {
                Some((_, Some(next))) if scan_level < k - 1 => next,
                Some((key, _)) => key_successor(&key),
                None => key_successor(parent),
            }));
        }
        let mut it = self.pcb_cursor(i, space, Rd::new(&self.txns, sys, dx));
        // Only the twins' own keys are read: past them, deleted entries of other parents are
        // not stepped over to find a live key the loop below would reject (#365).
        it.set_upper_bound(prefix_successor(&twins));
        it.seek(&twins)?;
        while it.valid() && it.key().starts_with(&twins) {
            if !space.split(it.key(), &mut comps) || comps.len() <= scan_level {
                break;
            }
            let key = it.key()[..comps[scan_level].end].to_vec();
            let next = prefix_successor(&key);
            last = Some((key, next.clone()));
            if !seek_or_end(it.as_mut(), next)? {
                break;
            }
        }
        Ok(Some(match last {
            Some((_, Some(next))) if scan_level < k - 1 => next,
            Some((key, _)) => key_successor(&key),
            None => key_successor(parent),
        }))
    }

    /// The full key of the path when every level is qualified by `sequence field = value`
    /// on a unique key (physical databases only): one point lookup, because no segment
    /// exists without its parent.
    fn exact_key(&self, i: usize, levels: &[Level]) -> Option<Vec<u8>> {
        self.exact_prefix(i, levels, levels.len())
    }

    /// The key of the first `n` levels when each is qualified by its full unique key
    /// (`=`): where a search that starts at the beginning of the database can begin
    /// instead, because no root before that key can qualify.
    fn exact_prefix(&self, i: usize, levels: &[Level], n: usize) -> Option<Vec<u8>> {
        let Space::Phys(store) = self.pcbs[i].space.as_deref()? else { return None };
        let mut key = store.prefix().to_vec();
        for lv in &levels[..n] {
            if lv.first || lv.last {
                return None;
            }
            let s = &store.dbd.segments[lv.vt];
            if !s.unique_key() {
                return None;
            }
            let k = lv.qual.as_ref()?.exact_key(s.key_len())?;
            key.extend_from_slice(&store.schema.types[lv.vt].code.to_be_bytes());
            key.extend_from_slice(&store.bucket(lv.vt, &k).ok()?);
            key.extend_from_slice(&k);
        }
        Some(key)
    }

    /// Evaluate a level's qualification on a node. Independent AND on the root of a
    /// secondary processing sequence spans the target's index entries: every term must
    /// hold for some entry of the target, and the entry at hand must be the target's
    /// first entry (in index order) that satisfies any term (OliviaDB's behaviour; no
    /// manual states it).
    fn qualifies(&self, i: usize, sys: &System, lv: &Level, key: &[u8], value: &[u8]) -> Result<bool> {
        let dx = self.dx(i);
        let Some(q) = &lv.qual else { return Ok(true) };
        let be = self.rt.big_endian;
        if q.terms.len() > 1
            && let (Some(Space::Sec(sp)), 0) = (self.pcbs[i].space.as_deref(), lv.vt)
        {
            let kl = sp.index.key_len;
            // The entry at hand: its index key, then its source key, in stored order.
            let mask = sp.index.mask(&sp.store);
            let mut at = mask.encode(&value[..kl]).into_owned();
            at.extend_from_slice(&sp.source_key(key));
            let ek = at.as_slice();
            let tdata = &value[kl..];
            let Some(target) = Space::Sec(sp.clone()).phys_key(Rd::new(&self.txns, sys, dx), key)? else { return Ok(false) };
            let entries = sp.entries_of(&self.txns[dx], sys.db_at(dx), &target, self.rt.charset)?;
            let node = |e: &[u8]| -> Vec<u8> {
                let mut v = mask.decode(&e[..kl]).into_owned();
                v.extend_from_slice(tdata);
                v
            };
            let any = |e: &[u8]| q.terms.iter().any(|t| ssa::eval_dnf(t, &node(e), be));
            if !any(ek) || !q.terms.iter().all(|t| entries.iter().any(|e| ssa::eval_dnf(t, &node(e), be))) {
                return Ok(false);
            }
            return Ok(!entries.iter().any(|e| e.as_slice() < ek && any(e)));
        }
        Ok(q.eval(value, be))
    }

    /// The data of the segment at `pre` (an ancestor of a candidate of [`Program::search`]):
    /// from the cache when the tree is in the state the cache was filled in, else a point get.
    /// Only a physical database is cached.
    fn anc_data(&self, i: usize, sys: &System, space: &Space, pre: &[u8]) -> Result<Option<Arc<Vec<u8>>>> {
        let dx = self.dx(i);
        if !matches!(space, Space::Phys(_)) {
            return Ok(space.get(Rd::new(&self.txns, sys, dx), pre)?.map(Arc::new));
        }
        let stamp = (i, dx, sys.db_at(dx).epoch(), self.txns[dx].read_ts, self.txns[dx].seek_epoch());
        {
            let mut c = self.anc.lock().unwrap();
            if c.stamp != Some(stamp) {
                c.map.clear();
                c.stamp = Some(stamp);
            } else if let Some(d) = c.map.get(pre) {
                return Ok(Some(Arc::clone(d)));
            }
        }
        let d = space.get(Rd::new(&self.txns, sys, dx), pre)?.map(Arc::new);
        if let Some(d) = &d {
            let mut c = self.anc.lock().unwrap();
            if c.stamp == Some(stamp) {
                if c.map.len() >= ANC_MAX {
                    c.map.clear();
                }
                c.map.insert(pre.to_vec(), Arc::clone(d));
            }
        }
        Ok(d)
    }

    /// Search forward from `start` for the first node of the last level's type whose
    /// path satisfies every level. Levels `0..fixed.len()` are already established
    /// (their prefixes are given) and `scope` bounds the search. `from` is the PCB's
    /// position (its satisfied ancestors count for GE feedback).
    #[allow(clippy::too_many_arguments)]
    fn search(
        &self,
        i: usize,
        sys: &System,
        levels: &[Level],
        fixed: &[Vec<u8>],
        start: &[u8],
        scope: &[u8],
        from: Option<&[u8]>,
        upper: Option<&[u8]>,
    ) -> Result<Outcome> {
        // A walk over one segment type of a grouped database reads that type's group only; a
        // search that finds nothing is repeated over every group, so that the outcome (the
        // status, the position after a failure) is the one the clustered layout gives.
        if let Some(mask) = self.walk_mask(i, levels, fixed, scope) {
            let r = self.search_inner(i, sys, levels, fixed, start, scope, from, Some(mask), upper)?;
            if matches!(r, Outcome::Found(..)) {
                return Ok(r);
            }
        }
        self.search_inner(i, sys, levels, fixed, start, scope, from, None, upper)
    }

    /// The data set group a search for the last level's type can be limited to: the
    /// call walks the whole database, the levels above the target need nothing of the
    /// segments they name (unqualified, no command codes), and the target is not in the
    /// primary group (a segment's ancestors exist whenever it does). A GN/GHN returns the next
    /// segment of the SSA's type after the position in hierarchic sequence whatever its
    /// ancestors, which are only checked against their own SSAs (Application Programming APIs,
    /// SC19-3647-04, "GN/GHN call", PDF p.27).
    fn walk_mask(&self, i: usize, levels: &[Level], fixed: &[Vec<u8>], scope: &[u8]) -> Option<u64> {
        let (Some(Space::Phys(st)), None) = (self.pcbs[i].space.as_deref(), &self.pcbs[i].restrict) else { return None };
        let (k, last) = (levels.len(), levels.last()?);
        let g = st.dbd.segments.get(last.vt)?.group;
        if !st.grouped() || g == 0 || !fixed.is_empty() || scope.len() > NS_LEN {
            return None;
        }
        let plain = |l: &Level| l.qual.is_none() && l.lo.is_none() && l.hi.is_none() && !l.first && !l.last && l.rptr.is_none();
        levels[..k - 1].iter().all(plain).then_some(1 << g)
    }

    #[allow(clippy::too_many_arguments)]
    fn search_inner(
        &self,
        i: usize,
        sys: &System,
        levels: &[Level],
        fixed: &[Vec<u8>],
        start: &[u8],
        scope: &[u8],
        from: Option<&[u8]>,
        masked: Option<u64>,
        upper: Option<&[u8]>,
    ) -> Result<Outcome> {
        let dx = self.dx(i);
        let space = self.pcbs[i].space.clone().unwrap();
        let k = levels.len();
        let mut comps = vec![];
        let mut verified: Vec<Vec<u8>> = fixed.to_vec();
        let mut deepest: Option<Vec<u8>> = fixed.last().cloned();
        let mut deepest_level = fixed.len();
        if let Some(cur) = from
            && space.split(cur, &mut comps)
        {
            let n = comps.len();
            for j in fixed.len()..n.min(k.saturating_sub(1)) {
                let c = comps[j];
                if c.ty != levels[j].vt || !cur.starts_with(scope) {
                    break;
                }
                let pre = &cur[..c.end];
                if masked.is_none() || levels[j].qual.is_some() {
                    match self.anc_data(i, sys, &space, pre)? {
                        Some(d) if self.qualifies(i, sys, &levels[j], pre, &d)? => {}
                        _ => break,
                    }
                }
                deepest_level = j + 1;
                deepest = Some(pre.to_vec());
            }
        }
        let mut it = self.pcb_cursor(i, &space, Rd::new(&self.txns, sys, dx));
        it.restrict_groups(masked);
        // A search bounded to the subtree of one unique root key ends at the bound; where the
        // unbounded search would go on to the next root, the position is that bound.
        // Below the root level the search cannot leave the scope (one parent's subtree), so the
        // iterator ends there too: the live key after the subtree is not looked for past the
        // deleted entries that may follow it (#368; a GNP after a reload of deleted roots).
        let upper: Option<Vec<u8>> = upper.map(<[u8]>::to_vec).or_else(|| if scope.len() > NS_LEN { prefix_successor(scope) } else { None });
        it.set_upper_bound(upper.clone());
        it.seek(start)?;
        // A search bounded to one root whose levels down to some depth are each qualified by
        // one unique key (`=`) has a single candidate parent for the next level: it goes
        // straight to that level's key and ends after it, instead of stepping with `next` over
        // the deleted twins that precede or follow the key (a GU of a deleted twin key).
        let exact_chain = match space.as_ref() {
            Space::Phys(st) if upper.is_some() && fixed.is_empty() && scope.len() <= NS_LEN => levels
                .iter()
                .take_while(|lv| !lv.first && !lv.last && lv.rptr.is_none() && lv.lo.is_some() && lv.lo == lv.hi && st.dbd.segments[lv.vt].unique_key())
                .count(),
            _ => 0,
        };
        let mut stop: Option<Vec<u8>> = None;
        let mut examined: Option<Vec<u8>> = None;
        // Command code L: parents whose last qualifying twin was already found.
        let probe = oliviadb_observe::dli_probe();
        let mut l_done: Vec<Option<Vec<u8>>> = vec![None; k];
        let (mut key, mut value): (Vec<u8>, Vec<u8>) = (Vec::new(), Vec::new());
        loop {
            if !it.valid() {
                let stop = stop.or_else(|| upper.clone());
                return Ok(Outcome::NotFound { deepest, eod: scope.len() <= NS_LEN, stop, examined });
            }
            if !it.key().starts_with(scope) {
                // Out of scope: a GN continues where a root above the bound was seen,
                // else here.
                // Past the end of the database (into another one's keys) is its end.
                let s = stop.or_else(|| Some(it.key().to_vec()));
                return Ok(Outcome::NotFound { deepest, eod: scope.len() <= NS_LEN, stop: s, examined });
            }
            if let Some(probe) = &probe {
                probe.visit();
            }
            key.clear();
            key.extend_from_slice(it.key());
            value.clear();
            value.extend_from_slice(it.value());
            if !space.split(&key, &mut comps) {
                return Err(Error::Engine(oliviadb_core::Error::Corruption("undecodable segment key".into())));
            }
            let n = comps.len();
            let mut jump: Option<Option<Vec<u8>>> = None;
            for j in fixed.len()..n {
                let c = comps[j];
                let pre = &key[..c.end];
                if j >= k {
                    jump = Some(prefix_successor(&key[..comps[k - 1].end]));
                    break;
                }
                let lv = &levels[j];
                if c.ty != lv.vt {
                    jump = Some(prefix_successor(pre));
                    break;
                }
                match &mut examined {
                    Some(e) => {
                        e.clear();
                        e.extend_from_slice(pre);
                    }
                    None => examined = Some(pre.to_vec()),
                }
                if verified.len() > j && verified[j] == pre {
                    continue;
                }
                verified.truncate(j);
                // Command code R: the chain starts at the subset pointer (none set: no
                // segment of the subset under this parent) (Application Programming APIs,
                // SC19-3647-04, "R command code", PDF p.243-244).
                if let Some(n) = lv.rptr
                    && let Some(st) = space.store()
                    && let Some(fp) = sys.fast_path()
                {
                    let parent = &key[..c.start];
                    match fp.ssp_target(&crate::ext::Reader { prog: self, sys }, st, parent, c.ty, n)? {
                        Some(t) => {
                            if pre < t.as_slice() {
                                jump = Some(Some(t));
                                break;
                            }
                        }
                        _ => {
                            jump = Some(prefix_successor(&key[..c.start + 2]));
                            break;
                        }
                    }
                }
                let comp_bytes = &key[c.start + 2..c.key_end];
                if let Some((lo, inc)) = &lv.lo {
                    let o = cmp_prefix(comp_bytes, lo);
                    let below = if *inc { o.is_lt() } else { o.is_le() };
                    if below {
                        let mut to = key[..c.start + 2].to_vec();
                        to.extend_from_slice(lo);
                        if !*inc {
                            to = prefix_successor(&to).unwrap_or(to);
                        }
                        jump = Some(if to.as_slice() > key.as_slice() { Some(to) } else { prefix_successor(pre) });
                        break;
                    }
                }
                if let Some((hi, inc)) = &lv.hi {
                    let o = cmp_prefix(comp_bytes, hi);
                    let above = if *inc { o.is_gt() } else { o.is_ge() };
                    if above {
                        if j == 0 && stop.is_none() {
                            stop = Some(key[..c.end].to_vec());
                        }
                        jump = Some(prefix_successor(&key[..c.start + 2]));
                        break;
                    }
                }
                let anc;
                let data: &[u8] = if j == n - 1 {
                    &value
                } else {
                    anc = if masked.is_some() && lv.qual.is_none() { None } else { self.anc_data(i, sys, &space, pre)? };
                    anc.as_deref().map_or(&[][..], |v| v.as_slice())
                };
                if !self.qualifies(i, sys, lv, pre, data)? {
                    jump = Some(prefix_successor(pre));
                    break;
                }
                if lv.last && j > 0 && l_done[j].as_deref() != Some(&key[..c.start]) {
                    // Command code L: the last qualifying twin under this parent; disregarded
                    // at the root (Application Programming APIs, SC19-3647-04, "L command
                    // code", PDF p.232-233).
                    let parent_pre = key[..c.start + 2].to_vec();
                    let mut last = pre.to_vec();
                    let mut c2 = space.cursor(Rd::new(&self.txns, sys, dx));
                    let mut cc = vec![];
                    c2.seek(&prefix_successor(pre).unwrap_or_default())?;
                    while c2.valid() && c2.key().starts_with(&parent_pre) {
                        let k2 = c2.key().to_vec();
                        if !space.split(&k2, &mut cc) || cc.len() <= j {
                            break;
                        }
                        let p2 = k2[..cc[j].end].to_vec();
                        let d2 = if cc.len() == j + 1 { c2.value().to_vec() } else { space.get(Rd::new(&self.txns, sys, dx), &p2)?.unwrap_or_default() };
                        if self.qualifies(i, sys, lv, &p2, &d2)? {
                            last = p2.clone();
                        }
                        match prefix_successor(&p2) {
                            Some(s) => c2.seek(&s)?,
                            None => break,
                        }
                    }
                    l_done[j] = Some(key[..c.start].to_vec());
                    if last != pre {
                        jump = Some(Some(last));
                        break;
                    }
                }
                verified.push(pre.to_vec());
                if j + 1 == k {
                    if j + 1 < n {
                        // A dependent of a target-level node: that node precedes the start
                        // of the search, it was passed already (hierarchic sequence:
                        // Application Programming APIs, SC19-3647-04, "GN/GHN call", PDF p.27).
                        jump = Some(prefix_successor(pre));
                        break;
                    }
                    return Ok(Outcome::Found(pre.to_vec(), std::mem::take(&mut value)));
                }
                if j + 1 >= deepest_level {
                    deepest_level = j + 1;
                    deepest = Some(pre.to_vec());
                }
            }
            // The parent just verified is the only one whose twins can qualify at the next level,
            // which is named by one key: go to it and end after it.
            let mut bounded = false;
            if jump.is_none()
                && n < k
                && n <= exact_chain
                && levels[n].lo.is_some()
                && levels[n].lo == levels[n].hi
                && !levels[n].first
                && !levels[n].last
                && levels[n].rptr.is_none()
                && let Some(lo) = levels[n].lo.as_ref().map(|(b, _)| b)
            {
                let mut to = key[..comps[n - 1].end].to_vec();
                to.extend_from_slice(&space.schema().types[levels[n].vt].code.to_be_bytes());
                to.extend_from_slice(lo);
                it.set_upper_bound(prefix_successor(&to));
                jump = Some(Some(to));
                bounded = true;
            }
            match jump {
                Some(to) => {
                    if !seek_or_end(it.as_mut(), to)? {
                        let stop = if bounded { stop.or_else(|| upper.clone()) } else { stop };
                        return Ok(Outcome::NotFound { deepest, eod: scope.len() <= NS_LEN, stop, examined });
                    }
                }
                None => it.next()?,
            }
        }
    }

    /// The next sensitive node at or after `start` within `scope`, in hierarchic sequence
    /// (top to bottom, left to right: Application Programming APIs, SC19-3647-04, "GN/GHN
    /// call", PDF p.27).
    fn next_any(&mut self, i: usize, sys: &System, start: &[u8], scope: &[u8]) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
        let dx = self.dx(i);
        let space = self.pcbs[i].space.clone().unwrap();
        let probe = oliviadb_observe::dli_probe();
        // A call run ahead of the program reads from a buffer of the entries after its start
        // ([`ScanBuf`]): the calls of one read-ahead are one forward scan, not a cursor opened
        // and sought for each.
        if self.speculating {
            let mut buf = match self.scan.take() {
                Some(b) if b.pcb == i && b.scope == scope => b,
                _ => ScanBuf { pcb: i, scope: scope.to_vec(), from: vec![], entries: vec![], pos: 0, end: false, filled: false },
            };
            let r = self.next_any_buffered(i, sys, dx, &space, &mut buf, start, probe.as_ref());
            if r.is_ok() {
                self.scan = Some(buf);
            }
            return r;
        }
        let sens = &self.pcbs[i].sens;
        let mut it = self.pcb_cursor(i, &space, Rd::new(&self.txns, sys, dx));
        it.seek(start)?;
        let mut comps = vec![];
        loop {
            if !it.valid() || !it.key().starts_with(scope) {
                return Ok(None);
            }
            if let Some(probe) = &probe {
                probe.visit();
            }
            let key = it.key().to_vec();
            if !space.split(&key, &mut comps) {
                return Err(Error::Engine(oliviadb_core::Error::Corruption("undecodable segment key".into())));
            }
            match comps.iter().position(|c| !sens[c.ty]) {
                Some(j) => {
                    if !seek_or_end(it.as_mut(), prefix_successor(&key[..comps[j].end]))? {
                        return Ok(None);
                    }
                }
                None => return Ok(Some((key, it.value().to_vec()))),
            }
        }
    }

    /// [`Program::next_any`] for a call run ahead: the same walk over the same keys, taken
    /// from `buf` (filled from the PCB's cursor by one seek and up to [`SCAN_AHEAD`] steps).
    /// Nothing changes while a read-ahead runs (it holds the system shared, and the buffer is
    /// dropped when it ends, [`Program::speculate`]).
    #[allow(clippy::too_many_arguments)]
    fn next_any_buffered(
        &self,
        i: usize,
        sys: &System,
        dx: usize,
        space: &Space,
        buf: &mut ScanBuf,
        start: &[u8],
        probe: Option<&oliviadb_observe::DliProbe>,
    ) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
        let sens = &self.pcbs[i].sens;
        let mut comps = vec![];
        let mut at = start.to_vec();
        loop {
            // The first buffered entry at or after `at`.
            if !buf.filled || at.as_slice() < buf.from.as_slice() {
                buf.refill(self.pcb_cursor(i, space, Rd::new(&self.txns, sys, dx)).as_mut(), &at)?;
            }
            let mut p = buf.pos.min(buf.entries.len());
            while p > 0 && buf.entries[p - 1].0.as_slice() >= at.as_slice() {
                p -= 1;
            }
            while p < buf.entries.len() && buf.entries[p].0.as_slice() < at.as_slice() {
                p += 1;
            }
            buf.pos = p;
            if p == buf.entries.len() {
                if buf.end {
                    return Ok(None);
                }
                buf.refill(self.pcb_cursor(i, space, Rd::new(&self.txns, sys, dx)).as_mut(), &at)?;
                if buf.entries.is_empty() {
                    return Ok(None);
                }
                continue;
            }
            let (key, value) = &buf.entries[p];
            if let Some(probe) = probe {
                probe.visit();
            }
            if !space.split(key, &mut comps) {
                return Err(Error::Engine(oliviadb_core::Error::Corruption("undecodable segment key".into())));
            }
            match comps.iter().position(|c| !sens[c.ty]) {
                Some(j) => match prefix_successor(&key[..comps[j].end]) {
                    Some(k) => at = k,
                    None => return Ok(None),
                },
                None => return Ok(Some((key.clone(), value.clone()))),
            }
        }
    }

    /// A node's data as the program sees it (after the view's prefix, through the field
    /// view, LL length for variable-length segments: the first two bytes of the data hold
    /// its length, Database Administration, SC19-3652-04, "What application programmers
    /// need to know about variable-length segments", PDF p.394).
    fn user_data(&self, i: usize, vt: usize, value: &[u8]) -> Vec<u8> {
        let v = &self.pcbs[i].vtypes[vt];
        let phys = value.get(v.data_off..).unwrap_or(&[]);
        match &v.user {
            Some(u) => u.to_user(phys, self.rt.charset.space()),
            None => {
                let n = match self.pcbs[i].space.as_deref().and_then(|s| s.store()) {
                    Some(st) if matches!(self.pcbs[i].space.as_deref(), Some(Space::Phys(_)) | Some(Space::Sec(_))) => {
                        st.data_len(v.phys, phys, self.rt.big_endian)
                    }
                    _ => v.bytes,
                };
                phys[..n.min(phys.len())].to_vec()
            }
        }
    }

    /// Write the data of a path into the I/O area: the levels marked D, then the target,
    /// one after the other (Application Programming APIs, SC19-3647-04, "D command code",
    /// PDF p.230). Returns the held segments with their I/O offsets.
    #[allow(clippy::too_many_arguments)]
    fn put_path(
        &mut self,
        i: usize,
        sys: &System,
        io: &mut [u8],
        key: &[u8],
        value: &[u8],
        levels: &[Level],
        comps: &[Comp],
        hold: bool,
    ) -> Result<Vec<HeldSeg>> {
        let dx = self.dx(i);
        let space = self.pcbs[i].space.clone().unwrap();
        let mut off = 0;
        let mut held = vec![];
        for (j, c) in comps.iter().enumerate() {
            let is_target = j + 1 == comps.len();
            if !is_target && !levels.get(j).is_some_and(|l| l.path) {
                continue;
            }
            let pre = &key[..c.end];
            let fetched;
            let val: &[u8] = if is_target {
                value
            } else {
                fetched = space.get(Rd::new(&self.txns, sys, dx), pre)?.unwrap_or_default();
                &fetched
            };
            let at = off.min(io.len());
            let len = self.write_user(i, c.ty, val, &mut io[at..]);
            if hold {
                let txn = &self.txns[dx];
                let base = (is_target && matches!(space.as_ref(), Space::Phys(_)) && !txn.writes().contains_key(pre)).then(|| (txn.read_ts, Arc::from(val)));
                held.push(HeldSeg { key: pre.to_vec(), vt: c.ty, io_off: off, io_len: len, base });
            }
            off += len;
        }
        self.set_io_used(off.min(io.len()));
        Ok(held)
    }

    /// Write a node's data as the program sees it into `io`; returns its length.
    fn write_user(&self, i: usize, vt: usize, value: &[u8], io: &mut [u8]) -> usize {
        let v = &self.pcbs[i].vtypes[vt];
        if v.user.is_some() {
            let d = self.user_data(i, vt, value);
            let n = d.len().min(io.len());
            io[..n].copy_from_slice(&d[..n]);
            return d.len();
        }
        let phys = value.get(v.data_off..).unwrap_or(&[]);
        let len = match self.pcbs[i].space.as_deref() {
            Some(Space::Phys(st)) => st.data_len(v.phys, phys, self.rt.big_endian),
            Some(Space::Sec(sp)) => sp.store.data_len(v.phys, phys, self.rt.big_endian),
            _ => v.bytes,
        }
        .min(phys.len());
        let n = len.min(io.len());
        io[..n].copy_from_slice(&phys[..n]);
        len
    }

    // ---- retrieval ------------------------------------------------------------------

    fn get(&mut self, sys: &System, f: Func, i: usize, mask: &mut DbMask, io: &mut [u8], ssas: &[&[u8]]) -> Result<Status> {
        let dx = self.dx(i);
        let space = self.pcbs[i].space.clone().unwrap();
        // A get hold ends with the next call on the same PCB (Application Programming
        // APIs, SC19-3647-04, "GU/GHU call", PDF p.35). Where this call fails with AM, a
        // subset pointer AJ, FM or a lock wait OliviaDB puts it back; the manual does not say.
        let prev_hold = self.pcbs[i].hold.take();
        // No get permission (a load PCB too): AM (Messages and Codes, Volume 4,
        // GC19-4243-03, "AM", PDF p.134). Clearing level, segment name and key feedback
        // length is OliviaDB's choice; the manual does not state the PCB contents.
        if !self.pcbs[i].popt.get {
            self.pcbs[i].hold = prev_hold;
            Self::report_none(mask);
            return Ok(Status::AM);
        }
        let mut parsed = match self.parse_ssas(i, mask, ssas) {
            Ok(p) => p,
            Err(st) => return Ok(self.q_class_status(sys, st)),
        };
        if let Err(st) = self.q_call(sys, i, &parsed) {
            self.pcbs[i].hold = prev_hold;
            return Ok(st);
        }
        if let Some(st) = self.check_ssp(sys, i, mask, &parsed) {
            self.pcbs[i].hold = prev_hold;
            return Ok(st);
        }
        let base = f.base();
        // Command codes A (clear position: the call starts at the beginning of the database)
        // and G (no randomizing: the database is searched in sequence) apply to GN and GHN
        // only (Application Programming APIs, IMS 15.5, "Command code reference", Table 57,
        // p.202; "A command code", p.202; "G command code", p.206). On another call they are
        // refused with AJ, the status of an invalid SSA; the manual names none for this.
        // G needs no work of its own: a GN never moves back from its position, and on hashed
        // roots an exact key is only a shortcut to the root the sequential search would reach
        // first from there, so the randomized and the sequential search find the same root.
        if parsed.iter().any(|s| s.has(b'A') || s.has(b'G')) && base != Func::Gn {
            self.pcbs[i].hold = prev_hold;
            return Ok(Status::AJ);
        }
        if parsed.iter().any(|s| s.has(b'A')) {
            let p = &mut self.pcbs[i];
            p.resume = Resume::Start;
            p.cur = None;
            p.parent = None;
        }
        if self.pcbs[i].primary_index && base == Func::Gu {
            for s in parsed.iter_mut() {
                s.qual = None;
            }
        }
        let ns = space.prefix();
        let cur = self.pcbs[i].cur.clone();
        let need_cur = base != Func::Gu
            || parsed.first().is_some_and(|s| self.pcbs[i].vtypes[s.seg].level > 1 || s.has(b'U') || s.has(b'V'))
            || parsed.iter().any(|s| s.has(b'U') || s.has(b'V'));
        let cur_comps = if need_cur { cur.as_ref().map(|c| self.comps_of(i, c)).unwrap_or_default() } else { vec![] };
        // GNP needs parentage, and SSAs below the parent, else GP (Messages and Codes,
        // Volume 4, GC19-4243-03, "GP", PDF p.148; Application Programming APIs,
        // SC19-3647-04, "GNP/GHNP call", PDF p.32).
        let mut parent_comps: Vec<Comp> = vec![];
        if base == Func::Gnp {
            let Some(p) = self.pcbs[i].parent.clone() else {
                Self::report_none(mask);
                return Ok(Status::GP);
            };
            parent_comps = self.comps_of(i, &p);
            // The last SSA must be for a segment below the established parent, else GP;
            // SSAs at higher levels are checked against the current position below
            // (Application Programming APIs, IMS 15.5, "GNP/GHNP call", Usage).
            if let Some(last) = parsed.last() {
                let bad_level = if mutation::active(Mutation::GnpBoundaryLevelEq) {
                    (self.pcbs[i].vtypes[last.seg].level as usize) < parent_comps.len()
                } else {
                    (self.pcbs[i].vtypes[last.seg].level as usize) <= parent_comps.len()
                };
                if bad_level {
                    Self::report_none(mask);
                    return Ok(Status::GP);
                }
                // A concatenated key must lie under the parent.
                if let Some(ck) = parsed.iter().find_map(|s| s.ckey.as_ref()) {
                    let pk = space.kfb(&p, &parent_comps);
                    if !ck.starts_with(&pk) {
                        Self::report_none(mask);
                        return Ok(Status::GP);
                    }
                }
            }
        }
        let probe = oliviadb_observe::dli_probe();
        if let Some(probe) = &probe {
            let path = parsed.last().map(|s| self.vpath(i, s.seg)).unwrap_or_default();
            let path = path.into_iter().map(|t| self.pcbs[i].vtypes[t].name.clone()).collect();
            let index = match space.as_ref() {
                Space::Sec(s) => s.index.name.clone(),
                _ => "primary".to_owned(),
            };
            probe.path(path, index);
        }
        let pcb_resume = self.pcbs[i].resume.clone();
        let parent_key = self.pcbs[i].parent.clone();
        let after = |p: &Vec<u8>| -> Vec<u8> {
            let s = key_successor(p);
            match &pcb_resume {
                Resume::From(r) if r.as_slice() > s.as_slice() => r.clone(),
                Resume::End => prefix_successor(p).unwrap_or(s),
                _ => s,
            }
        };
        if parsed.is_empty() {
            if let Some(probe) = &probe {
                probe.access("sequence");
            }
            let (start, scope): (Option<Vec<u8>>, Vec<u8>) = match base {
                Func::Gu => (Some(ns.clone()), ns.clone()),
                Func::Gn => match &pcb_resume {
                    Resume::Start => (Some(ns.clone()), ns.clone()),
                    Resume::From(k) => (Some(k.clone()), ns.clone()),
                    Resume::End => (None, ns.clone()),
                },
                _ => {
                    let p = parent_key.clone().unwrap();
                    (Some(after(&p)), p)
                }
            };
            let mut found = match start.as_ref() {
                Some(s) => self.next_any(i, sys, s, &scope)?,
                None => None,
            };
            if found.is_none()
                && base == Func::Gnp
                && mutation::active(Mutation::GnpBoundaryLeakOne)
                && cur.as_deref().is_none_or(|c| c.starts_with(&scope))
                && let Some(s) = start.as_ref()
            {
                found = self.next_any(i, sys, s, &ns)?;
            }
            return Ok(match found {
                Some((key, data)) => {
                    let mode = if f.hold() { LockMode::Hold } else { LockMode::Share };
                    if let Err(st) = self.lock_found(sys, i, &key, mode) {
                        self.pcbs[i].hold = prev_hold;
                        return Ok(st);
                    }
                    // Unqualified GN/GNP: GA when it moved up to a higher level, GK for
                    // another segment type at the same level (Messages and Codes, Volume 4,
                    // GC19-4243-03, "GA", PDF p.146, "GK", PDF p.147).
                    let mut st = Status::OK;
                    if base != Func::Gu && !cur_comps.is_empty() {
                        let mut b = std::mem::take(&mut self.comps);
                        space.split(&key, &mut b);
                        let (la, ta) = (cur_comps.len(), cur_comps.last().unwrap().ty);
                        let (lb, tb) = (b.len(), b.last().map_or(0, |c| c.ty));
                        self.comps = b;
                        if !mutation::active(Mutation::StatusGaGkAsOk) {
                            if lb < la {
                                st = Status::GA;
                            } else if lb == la && ta != tb {
                                st = Status::GK;
                            }
                        }
                    }
                    self.found(i, sys, mask, io, f, &key, &data, &[], None)?;
                    st
                }
                None => match base {
                    Func::Gn => {
                        Self::report_none(mask);
                        let p = &mut self.pcbs[i];
                        p.resume = Resume::Start;
                        p.cur = None;
                        p.parent = None;
                        if mutation::active(Mutation::StatusGbAsGe) { Status::GE } else { Status::GB }
                    }
                    Func::Gnp => {
                        let p = parent_key.unwrap();
                        self.report_key_with_kfb(i, mask, &p, !mutation::active(Mutation::KfbSkipGe));
                        self.pcbs[i].resume = Resume::From(prefix_successor(&p).unwrap_or_else(|| key_successor(&p)));
                        Status::GE
                    }
                    _ => {
                        self.report_nothing_at_root(i, mask);
                        Status::GE
                    }
                },
            });
        }
        let target = parsed.last().unwrap().seg;
        let path = self.vpath(i, target);
        let levels = match self.levels(i, &path, &parsed) {
            Ok(l) => l,
            // HALDB: no partition takes the qualified root key: FM (Messages and Codes,
            // Volume 4, GC19-4243-03, "FM", PDF p.144).
            Err(e) if e == crate::store::NO_PARTITION => {
                self.pcbs[i].hold = prev_hold;
                self.report_nothing_at_root(i, mask);
                return Ok(Status::FM);
            }
            Err(e) => {
                self.last_error = Some(e);
                return Ok(Status::AO);
            }
        };
        let (mut fixed, mut scope): (Vec<Vec<u8>>, Vec<u8>) = (vec![], ns.clone());
        // GNP: SSAs above the parent must be satisfied by the current position, else GE
        // with position unchanged (Application Programming APIs, SC19-3647-04, "GNP/GHNP
        // call", PDF p.32).
        if base == Func::Gnp {
            let p = parent_key.clone().unwrap();
            let ok = parent_comps.len() < path.len() && parent_comps.iter().enumerate().all(|(j, c)| c.ty == path[j]);
            if !ok {
                self.report_key_with_kfb(i, mask, &p, !mutation::active(Mutation::KfbSkipGe));
                return Ok(Status::GE);
            }
            fixed = parent_comps.iter().map(|c| p[..c.end].to_vec()).collect();
            // SSAs for levels above the established parent (and at its own level, which
            // the page does not single out: the parent is the current position there) must
            // be satisfied by the current position at that level; else GE, position
            // unchanged (Application Programming APIs, IMS 15.5, "GNP/GHNP call", Usage).
            for (j, pre) in fixed.iter().enumerate() {
                if levels[j].qual.is_none() {
                    continue;
                }
                let held = space.get(Rd::new(&self.txns, sys, self.dx(i)), pre)?;
                let ok = match held {
                    Some(d) => self.qualifies(i, sys, &levels[j], pre, &d)?,
                    None => false,
                };
                if !ok {
                    self.pcbs[i].hold = prev_hold;
                    self.report_key_with_kfb(i, mask, &p, !mutation::active(Mutation::KfbSkipGe));
                    return Ok(Status::GE);
                }
            }
            scope = p;
        }
        // The levels held at the current position: those the command codes U and V name, and
        // on a GU the levels above the first SSA (Application Programming APIs, IMS 15.5,
        // "GU/GHU call", https://www.ibm.com/docs/en/SSEPH2_15.5.0/com.ibm.ims155.doc.apr/ims_gughucall.htm).
        if let Some(c) = cur.as_ref() {
            let codes: Vec<(usize, &Ssa)> = parsed.iter().map(|s| (path.iter().position(|&x| x == s.seg).unwrap(), s)).collect();
            let mut held = if parsed.iter().any(|s| s.has(b'U') || s.has(b'V')) {
                self.held_by_codes(i, sys, &path, &levels, &codes, c, base == Func::Gu)?
            } else {
                vec![]
            };
            // "If IMS has a position established at the missing level, the SSA that IMS uses is
            // derived from that position ... If IMS does not have a position established at
            // the missing level, IMS assumes an unqualified SSA" and, without the root SSA,
            // "IMS does not move from that root" (Application Programming APIs, IMS 15.5,
            // "GU/GHU call"). So each level that has a position keeps it, however far the
            // position goes.
            if base == Func::Gu && parsed[0].ckey.is_none() {
                let first = path.iter().position(|&x| x == parsed[0].seg).unwrap_or(0);
                let left_out: Vec<Vec<u8>> =
                    cur_comps.iter().take(first).zip(&path).take_while(|&(cc, &t)| cc.ty == t).map(|(cc, _)| c[..cc.end].to_vec()).collect();
                if left_out.len() > held.len() {
                    held = left_out;
                }
            }
            if held.len() > fixed.len() {
                fixed.extend(held.into_iter().skip(fixed.len()));
                scope = fixed.last().unwrap().clone();
            }
        }
        let mut start: Option<Vec<u8>> = match base {
            Func::Gu => Some(scope.clone()),
            Func::Gn => match &pcb_resume {
                Resume::Start => Some(scope.clone()),
                Resume::From(k) => Some(if k.starts_with(&scope) || k.as_slice() > scope.as_slice() { k.clone() } else { key_successor(&scope) }),
                Resume::End => None,
            },
            _ => Some(after(&scope)),
        };
        if base == Func::Gu && !fixed.is_empty() {
            start = Some(key_successor(&scope));
        }
        // Command code F: restart at the first twin under the current parent; disregarded
        // at the root and on GU (Application Programming APIs, SC19-3647-04, "F command
        // code", PDF p.231).
        if base != Func::Gu
            && let Some(j) = levels.iter().position(|l| l.first)
            && j > 0
            && cur_comps.len() >= j
            && cur_comps[..j].iter().enumerate().all(|(x, c)| c.ty == path[x])
        {
            let c = cur.as_ref().unwrap();
            let mut s = c[..cur_comps[j - 1].end].to_vec();
            s.extend_from_slice(&space.schema().types[path[j]].code.to_be_bytes());
            if s.starts_with(&scope) || scope.len() <= NS_LEN {
                start = Some(s);
            }
        }
        // HALDB: a root key no partition takes (or of another partition than the PCB is
        // restricted to) gets FM (Messages and Codes, Volume 4, GC19-4243-03, "FM", PDF
        // p.144).
        if fixed.is_empty()
            && let Some(l0) = levels.first()
            && let Some(q) = &l0.qual
            && let Some(kl) = self.pcbs[i].space.as_deref().and_then(|sp| match sp {
                Space::Phys(st) if st.part.is_some() || self.pcbs[i].restrict.is_some() => Some(st.dbd.segments[0].key_len()),
                Space::Sec(sp) if self.pcbs[i].restrict.is_some() => Some(sp.index.key_len),
                _ => None,
            })
            && let Some(k) = q.exact_key(kl)
            && self.haldb_fm(i, &k)?
        {
            self.pcbs[i].hold = prev_hold;
            self.report_nothing_at_root(i, mask);
            return Ok(Status::FM);
        }
        if base == Func::Gu
            && fixed.is_empty()
            && let Some(k) = self.exact_key(i, &levels)
            && let Some(data) = self.txns[dx].get(sys.db_at(dx), &k)?
        {
            if let Some(probe) = &probe {
                probe.access("point");
                probe.visit();
            }
            let mode = if f.hold() { LockMode::Hold } else { LockMode::Share };
            if let Err(st) = self.lock_found(sys, i, &k, mode) {
                self.pcbs[i].hold = prev_hold;
                return Ok(st);
            }
            self.found(i, sys, mask, io, f, &k, &data, &levels, levels.iter().rposition(|l| l.pmark))?;
            self.ssp_after(i, sys, &parsed, &k)?;
            return Ok(Status::OK);
        }
        let from = if base == Func::Gu { None } else { cur.clone() };
        // A plain root GU/GHU starts at the beginning, even after DLET. Reuse the
        // last first root as a *lower bound*: deletes can only move it forward, but
        // puts, backout, or a change to the committed tree invalidate the proof.
        let root_epoch = if base == Func::Gu
            && path.as_slice() == [0]
            && let [ssa] = parsed.as_slice()
            && ssa.qual.is_none()
            && ssa.cmd.is_empty()
            && ssa.ckey.is_none()
            && self.pcbs[i].restrict.is_none()
            && self.pcbs[i].multi.is_none()
            && !self.pcbs[i].two_readings
            && matches!(space.as_ref(), Space::Phys(_))
        {
            Some((sys.db_at(dx).epoch(), self.txns[dx].read_ts, self.txns[dx].seek_epoch()))
        } else {
            None
        };
        if let Some(probe) = &probe {
            probe.access("key_range");
        }
        // A search from the start of the database (or resumed in it) whose root SSA names one
        // unique key can only qualify inside that root's subtree: it begins at the key and
        // ends after the subtree. The entries outside it (deleted ones among them, kept
        // until compaction) are not stepped over for each call (#365).
        let root_key = if fixed.is_empty()
            && scope.len() <= NS_LEN
            && !levels.is_empty()
            && matches!(base, Func::Gu | Func::Gn)
            && matches!(space.as_ref(), Space::Phys(_))
            && self.pcbs[i].restrict.is_none()
        {
            self.exact_prefix(i, &levels, 1)
        } else {
            None
        };
        let root_upper = root_key.as_ref().and_then(|k| prefix_successor(k)).filter(|u| start.as_ref().is_some_and(|s| s < u));
        let root_start: Option<&[u8]> = root_upper.as_ref().and(root_key.as_deref()).filter(|k| start.as_deref().is_some_and(|s| s < *k));
        let seek = self.first_root.as_ref().filter(|h| h.pcb == i && Some(h.epoch) == root_epoch).map(|h| h.key.as_slice()).or(root_start).or(start.as_deref());
        let mut outcome = match seek {
            Some(s) => self.search(i, sys, &levels, &fixed, s, &scope, from.as_deref(), root_upper.as_deref())?,
            None => Outcome::NotFound { deepest: None, eod: true, stop: None, examined: None },
        };
        if matches!(outcome, Outcome::NotFound { .. })
            && base == Func::Gnp
            && mutation::active(Mutation::GnpBoundaryLeakOne)
            && cur.as_deref().is_none_or(|c| c.starts_with(&scope))
            && let Some(s) = seek
        {
            let leak_fixed = &fixed[..fixed.len().saturating_sub(1)];
            let leak_scope = leak_fixed.last().cloned().unwrap_or_else(|| ns.clone());
            let leaked = self.search(i, sys, &levels, leak_fixed, s, &leak_scope, from.as_deref(), None)?;
            if matches!(leaked, Outcome::Found(..)) {
                outcome = leaked;
            }
        }
        // Program isolation: a segment another program inserted and has not committed,
        // lying where this call would look (from its start up to what it found, or to the
        // end of its scope), makes the call wait for that program's sync point.
        if let Some(Space::Phys(_)) = self.pcbs[i].space.as_deref()
            && !self.pcbs[i].popt.nolock
        {
            // A seek hint skips only absent *visible* keys, not another program's
            // pending inserts: the lock/read-ahead range still starts at the original key.
            let lo: &[u8] = from.as_deref().or(start.as_deref()).unwrap_or(&scope);
            let succ;
            let hi: Option<&[u8]> = match &outcome {
                Outcome::Found(k, _) => Some(k.as_slice()),
                _ => {
                    succ = prefix_successor(&scope);
                    succ.as_deref()
                }
            };
            // Run ahead of the program: where the call looked, so that another program's
            // insert there takes the read-ahead back first (`LockManager::insert_waits`).
            let ahead_stop = self.speculating && !sys.locks().ahead_scan(self.id, dx, lo, hi);
            if ahead_stop {
                self.pcbs[i].hold = prev_hold;
                return Ok(Status::WAIT);
            }
            // Uncommitted inserts are made with the system held alone: none at all is known
            // without the lock table.
            let pending = if sys.any_pending() { sys.locks().pending_between(self.id, dx, lo, hi) } else { None };
            if let Some(k) = pending
                && let Err(st) = self.lock(sys, i, &k, LockMode::Share)
            {
                self.pcbs[i].hold = prev_hold;
                return Ok(st);
            }
        }
        // A GN that reaches the end of the database ends GB when it is unqualified or
        // qualified without a maximum key; GE when the root key has a maximum (=, <, <=)
        // (IMS 15.5 Messages and Codes, Volume 4, "DL/I status codes", GB, p.156: "a GN call
        // was specified for a key greater than a particular value"; Application
        // Programming APIs, "GN/GHN call"). A path call (D) whose satisfied levels' data is
        // moved to the I/O area still ends GB there, as the reference runs show (GN with D
        // on the root and its dependent, past the last root's last dependent).
        let root_max = levels.first().and_then(|l| l.qual.as_ref()).is_some_and(|q| q.has_max());
        Ok(match outcome {
            Outcome::Found(key, data) => {
                let mode = if f.hold() { LockMode::Hold } else { LockMode::Share };
                if let Err(st) = self.lock_found(sys, i, &key, mode) {
                    self.pcbs[i].hold = prev_hold;
                    return Ok(st);
                }
                self.found(i, sys, mask, io, f, &key, &data, &levels, levels.iter().rposition(|l| l.pmark))?;
                self.ssp_after(i, sys, &parsed, &key)?;
                if let Some(epoch) = root_epoch {
                    self.first_root = Some(FirstRoot { pcb: i, epoch, key });
                }
                Status::OK
            }
            Outcome::NotFound { deepest, eod, stop, examined } => {
                let gb = base == Func::Gn && eod && !root_max;
                let twin_resume = if !gb { self.after_last_twin(i, sys, &levels, fixed.len(), deepest.as_deref())? } else { None };
                if !gb {
                    match &deepest {
                        Some(d) => self.report_key_with_kfb(i, mask, d, !mutation::active(Mutation::KfbSkipGe)),
                        None => self.report_nothing_at_root(i, mask),
                    }
                } else {
                    Self::report_none(mask);
                }
                // Path call: the data of the satisfied levels marked D.
                if let Some(d) = &deepest
                    && levels.iter().any(|l| l.path)
                {
                    let n = self.comps_of(i, d).len();
                    let dv = space.get(Rd::new(&self.txns, sys, dx), d)?.unwrap_or_default();
                    let lv2: Vec<Level> = levels.iter().take(n).cloned().collect();
                    let mut l3 = lv2.clone();
                    // Only D levels; the deepest itself only when marked.
                    if let Some(last) = l3.last_mut() {
                        let _ = last;
                    }
                    self.put_path_partial(i, sys, io, d, &dv, &l3)?;
                }
                let p = &mut self.pcbs[i];
                if gb {
                    p.resume = Resume::Start;
                    p.cur = None;
                    p.parent = None;
                    if mutation::active(Mutation::StatusGbAsGe) { Status::GE } else { Status::GB }
                } else {
                    if base == Func::Gnp && mutation::active(Mutation::PosAfterGnpGeToEnd) {
                        if let Some(parent) = parent_key {
                            p.resume = Resume::From(prefix_successor(&parent).unwrap_or_else(|| key_successor(&parent)));
                        }
                    } else if !(base == Func::Gn && mutation::active(Mutation::PosAfterGnGeUnchanged)) {
                        // A GNP goes on after the last segment it examined; when it examined
                        // none of the path's types, position is where it was. Table 41
                        // (Application Programming, IMS 15.5, p.252), example 1, single
                        // positioning: after GNP B finds no B to the right of C11, GNP C
                        // returns C12.
                        if let Some(r) = twin_resume {
                            // A sequential get cannot rewind past dependents already returned.
                            if base == Func::Gu || start.as_ref().is_some_and(|s| r >= *s) {
                                p.resume = Resume::From(r);
                                if base == Func::Gnp && fixed.len() + 1 < levels.len() {
                                    // Record the deepest satisfied SSA separately from parentage
                                    // (IMS 15.5 Application Programming, "Position after an
                                    // unsuccessful retrieval or ISRT call", pp. 247–248).
                                    p.cur.clone_from(&deepest);
                                }
                            }
                        } else if base == Func::Gnp {
                            if let Some(e) = examined {
                                p.resume = Resume::From(key_successor(&e));
                            }
                        } else {
                            p.resume = match stop {
                                Some(s) => Resume::From(s),
                                None => Resume::End,
                            };
                        }
                        if base != Func::Gnp {
                            p.cur = deepest;
                            p.parent = None;
                        }
                    }
                    if base == Func::Gn && mutation::active(Mutation::StatusGeAsGb) { Status::GB } else { Status::GE }
                }
            }
        })
    }

    /// The D-marked levels of a partial path (after GE or GB) into the I/O area.
    fn put_path_partial(&mut self, i: usize, sys: &System, io: &mut [u8], key: &[u8], value: &[u8], levels: &[Level]) -> Result<()> {
        let dx = self.dx(i);
        let space = self.pcbs[i].space.clone().unwrap();
        let comps = self.comps_of(i, key);
        let mut off = 0;
        for (j, c) in comps.iter().enumerate() {
            if !levels.get(j).is_some_and(|l| l.path) {
                continue;
            }
            let pre = &key[..c.end];
            let val = if pre == key { value.to_vec() } else { space.get(Rd::new(&self.txns, sys, dx), pre)?.unwrap_or_default() };
            let d = self.user_data(i, c.ty, &val);
            let n = d.len().min(io.len().saturating_sub(off));
            io[off..off + n].copy_from_slice(&d[..n]);
            off += d.len();
            self.set_io_used((off).min(io.len()));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn found(
        &mut self,
        i: usize,
        sys: &System,
        mask: &mut DbMask,
        io: &mut [u8],
        f: Func,
        key: &[u8],
        data: &[u8],
        levels: &[Level],
        pmark: Option<usize>,
    ) -> Result<()> {
        let mut comps = std::mem::take(&mut self.comps);
        let space = self.pcbs[i].space.clone().unwrap();
        space.split(key, &mut comps);
        // Level, segment name and concatenated key of the segment (Application
        // Programming, SC19-3646-04, "Specifying the DB PCB mask", Table 35, PDF p.247-248).
        if let Some(last) = comps.last() {
            let v = &self.pcbs[i].vtypes[last.ty];
            mask.level(v.level);
            mask.segname(&v.name);
            if !mutation::active(Mutation::KfbSkipGet) {
                let kfb = space.kfb(key, &comps);
                mask.kfb_len(kfb.len());
                mask.kfb_at(0, &kfb);
            }
        }
        let held = self.put_path(i, sys, io, key, data, levels, &comps, f.hold());
        let pkey = pmark.and_then(|j| comps.get(j).map(|c| key[..c.end].to_vec()));
        self.comps = comps;
        let held = held?;
        let p = &mut self.pcbs[i];
        p.cur = Some(key.to_vec());
        p.resume = Resume::From(key_successor(key));
        // Parentage at the segment, or at the level marked P; GNP keeps it unless it has P
        // (Application Programming APIs, SC19-3647-04, "GNP/GHNP call", PDF p.31-32, "P
        // command code", PDF p.235). The manual also sets it when a call ends GE but the P
        // level was satisfied; OliviaDB does not.
        if f.base() != Func::Gnp || pkey.is_some() || mutation::active(Mutation::GnpOverwritesParentage) {
            p.parent = Some(pkey.unwrap_or_else(|| key.to_vec()));
        }
        // A get hold holds every segment the call returned (Application Programming APIs,
        // SC19-3647-04, "GU/GHU call", PDF p.35; "N command code", PDF p.233-234).
        if f.hold() {
            p.hold = Some(held);
        }
        Ok(())
    }

    // ---- insert ---------------------------------------------------------------------

    fn isrt(&mut self, sys: &mut System, i: usize, mask: &mut DbMask, io: &mut [u8], ssas: &[&[u8]]) -> Result<Status> {
        let dx = self.dx(i);
        self.pcbs[i].hold = None;
        let load = self.pcbs[i].popt.load;
        // ISRT without SSAs gets AH (Messages and Codes, Volume 4, GC19-4243-03, "AH", PDF
        // p.132).
        if ssas.is_empty() {
            Self::report_none(mask);
            return Ok(Status::AH);
        }
        if std::mem::take(&mut self.pcbs[i].rewrite)
            && let Some(Space::Phys(store)) = self.pcbs[i].space.as_deref()
        {
            // An HSAM load writes its output data set from the beginning (HSAM takes new
            // segments only by reprocessing the whole database or at its end: Application
            // Programming APIs, SC19-3647-04, "ISRT call", PDF p.41). Emptying it at the
            // first ISRT is OliviaDB's choice.
            let pre = store.prefix().to_vec();
            let mut it = self.txns[dx].iter(sys.db_at(dx));
            it.seek(&pre)?;
            let mut old = vec![];
            while it.valid() && it.key().starts_with(&pre) {
                old.push(it.key().to_vec());
                it.next()?;
            }
            drop(it);
            for k in old {
                self.txns[dx].delete(&k);
            }
        }
        let parsed = match self.parse_ssas(i, mask, ssas) {
            Ok(p) => p,
            Err(st) => return Ok(self.q_class_status(sys, st)),
        };
        // A and G are for GN and GHN only (Application Programming APIs, IMS 15.5, "Command
        // code reference", Table 57, p.202): AJ here, as on the other Get calls.
        if parsed.iter().any(|s| s.has(b'A') || s.has(b'G')) {
            return Ok(Status::AJ);
        }
        if let Err(st) = self.q_call(sys, i, &parsed) {
            return Ok(st);
        }
        let last = parsed.last().unwrap().clone();
        let seg = last.seg;
        let logical = matches!(self.pcbs[i].space.as_deref(), Some(Space::Log(_)));
        // ISRT needs I on the segment it inserts (IMS Messages and Codes, Volume 4, "DL/I
        // status codes", AM: "If a DLET, REPL, or ISRT call ... does not have the necessary
        // processing option for that call"; SENSEG PROCOPT overrides the PCB's).
        if (!self.sopt(i, seg).ins && !load) || !(self.pcbs[i].space.as_ref().unwrap().is_phys() || logical) {
            self.report_type(i, mask, seg);
            return Ok(Status::AM);
        }
        // The last SSA of an ISRT must be unqualified (no C key either): AJ (Messages and
        // Codes, Volume 4, GC19-4243-03, "AJ", PDF p.133; Application Programming APIs,
        // SC19-3647-04, "C command code", PDF p.229).
        if last.qual.is_some() || last.ckey.is_some() {
            self.report_type(i, mask, seg);
            return Ok(Status::AJ);
        }
        if let Some(st) = self.check_ssp(sys, i, mask, &parsed) {
            return Ok(st);
        }
        let space = self.pcbs[i].space.clone().unwrap();
        if let Space::Log(ls) = space.as_ref() {
            let vdbd = ls.vdbd.clone();
            let path = vdbd.path(seg);
            let k = path.len();
            let first_d = match path_insert_from(&parsed, &path, |s| vdbd.segments[s].level as usize) {
                Ok(d) => d,
                Err(st) => {
                    self.report_type(i, mask, st);
                    return Ok(Status::AJ);
                }
            };
            let Some(first_d) = first_d else {
                let parent = match self.isrt_parent(sys, i, mask, &parsed, &vdbd, k - 1, load)? {
                    Ok(p) => p,
                    Err(st) => return Ok(st),
                };
                return self.log_isrt(sys, i, mask, ls.clone(), &parent, seg, io, load);
            };
            // A path insert through a logical database: not over a concatenated segment
            // (OliviaDB's behaviour, no manual states it: AJ, the PCB naming the concatenated segment, its level
            // and the length of its concatenated key, the key bytes blank).
            if let Some(&cv) = path[first_d..].iter().find(|&&p| !matches!(ls.segs[p].kind, crate::logical::LKind::Phys { .. })) {
                let v = &self.pcbs[i].vtypes[cv];
                mask.level(v.level);
                mask.segname(&v.name);
                let n = vdbd.path(cv).iter().map(|&x| vdbd.segments[x].key_len()).sum::<usize>();
                mask.kfb_len(n);
                mask.kfb_at(0, &self.rt.charset.encode(&vec![b' '; n]));
                return Ok(Status::AJ);
            }
            // Every segment a path insert inserts needs I.
            if !load && let Some(&p) = path[first_d..].iter().find(|&&p| !self.sopt(i, p).ins) {
                self.report_type(i, mask, p);
                return Ok(Status::AM);
            }
            let mut parent = match self.isrt_parent(sys, i, mask, &parsed, &vdbd, first_d, load)? {
                Ok(p) => p,
                Err(st) => return Ok(st),
            };
            let mut off = 0;
            for &p in &path[first_d..] {
                let st = self.log_isrt(sys, i, mask, ls.clone(), &parent, p, io.get(off..).unwrap_or(&[]), load)?;
                if st != Status::OK {
                    return Ok(st);
                }
                off += vdbd.segments[p].bytes;
                parent = self.pcbs[i].cur.clone().unwrap_or_default();
            }
            return Ok(Status::OK);
        }
        let Space::Phys(store) = space.as_ref() else { unreachable!() };
        let store = store.clone();
        let path = store.dbd.path(seg);
        let k = path.len();
        let ns = store.prefix().to_vec();
        // Path insert (command code D): every segment from the first D down to the target is
        // inserted, from the I/O area in order (IMS 15.6 Application Programming APIs, "D
        // command code"; `path_insert_from`).
        let first_d = match path_insert_from(&parsed, &path, |s| store.dbd.segments[s].level as usize) {
            Ok(d) => d,
            Err(s) => {
                self.report_type(i, mask, s);
                return Ok(Status::AJ);
            }
        };
        let parent_levels = first_d.unwrap_or(k - 1);
        if !load && let Some(&p) = path[parent_levels..].iter().find(|&&p| !self.sopt(i, p).ins) {
            self.report_type(i, mask, p);
            return Ok(Status::AM);
        }
        let parent = match self.isrt_parent(sys, i, mask, &parsed, &store.dbd.clone(), parent_levels, load)? {
            Ok(p) => p,
            Err(st) => return Ok(st),
        };
        if let Err(st) = self.lock(sys, i, &if parent == ns { ns.clone() } else { parent.clone() }, LockMode::Exclusive) {
            return Ok(st);
        }
        // Segments to insert: every level below the parent, down to the target.
        let to_insert = &path[parent_levels..];
        let mut parent_key = parent;
        let mut off = 0;
        let mut last_full = vec![];
        for (n, &sg) in to_insert.iter().enumerate() {
            let is_target = n + 1 == to_insert.len();
            // F and L on the target override the insert rule (Application Programming APIs,
            // SC19-3647-04, "ISRT call", PDF p.42; "F command code", PDF p.231-232; "L
            // command code", PDF p.233).
            let mut rule = if is_target && last.has(b'F') {
                Some(InsertRule::First)
            } else if is_target && last.has(b'L') {
                Some(InsertRule::Last)
            } else {
                None
            };
            // Command code R on a DEDB: in front of the first segment of the subset, at
            // the end of the chain when the pointer is not set.
            if is_target
                && let Some(&(_, n)) = last.ssp.iter().find(|x| x.0 == b'R')
                && let Some(fp) = sys.fast_path()
            {
                match fp.ssp_target(&crate::ext::Reader { prog: self, sys }, &store, &parent_key, sg, n)? {
                    Some(t) => {
                        self.pcbs[i].cur = Some(t);
                        rule = Some(InsertRule::Here);
                    }
                    _ => rule = Some(InsertRule::Last),
                }
            }
            match self.insert_one(sys, i, mask, &store, &parent_key, sg, &io[off..], load, rule)? {
                Ok((full, used)) => {
                    off += used;
                    parent_key = full.clone();
                    last_full = full;
                }
                Err(st) => {
                    if st == Status::IX
                        && let Some(at) = self.ix_at.take()
                    {
                        self.ix_position(i, &at);
                    }
                    return Ok(st);
                }
            }
        }
        self.report_key_with_kfb(i, mask, &last_full, !mutation::active(Mutation::KfbSkipIsrt));
        self.ssp_after(i, sys, &parsed, &last_full)?;
        let p = &mut self.pcbs[i];
        p.cur = Some(last_full.clone());
        p.resume = Resume::From(key_successor(&last_full));
        if load {
            self.pending += 1;
            if self.pending >= LOAD_COMMIT_EVERY {
                self.pending = 0;
                self.txns[dx].commit(sys.db_mut(dx))?;
            }
        }
        Ok(Status::OK)
    }

    /// After an ISRT that failed with IX the PCB is positioned where the segment would
    /// have been: a GN goes on after it (and reports no change of level; OliviaDB's behaviour,
    /// no manual states it).
    fn ix_position(&mut self, i: usize, at: &[u8]) {
        let p = &mut self.pcbs[i];
        p.cur = None;
        p.parent = None;
        p.resume = Resume::From(prefix_successor(at).unwrap_or_else(|| key_successor(at)));
    }

    /// IMS 15.5 Messages and Codes, "II": current position is just before the duplicate.
    fn ii_position(&mut self, i: usize, duplicate: Vec<u8>, parent: &[u8]) {
        if mutation::active(Mutation::PosAfterIiUnchanged) {
            return;
        }
        let p = &mut self.pcbs[i];
        p.resume = Resume::From(duplicate);
        p.cur = (parent.len() > NS_LEN).then(|| parent.to_vec());
    }

    /// The keys of the levels of `path` that the command codes U and V keep at the position
    /// `cur`, from the top. U "prevents position from being moved from a segment" and V uses
    /// "the position that is established at that level and above as a qualification"; both
    /// are ignored on a qualified SSA, and U has no effect once the position has moved above
    /// its level (Application Programming APIs, IMS 15.5, "U command code" and "V command
    /// code", https://www.ibm.com/docs/en/SSEPH2_15.5.0/com.ibm.ims155.doc.apr/ims_ucmdcode.htm and
    /// ims_vcmdcode.htm). A level without a position is not held and takes nothing from the levels above
    /// it that have one. `ssas`: each SSA with its level in `path`; `quals`: the
    /// qualifications by level. "If used in conjunction with command code F or L, the U
    /// command code is disregarded at the level and all lower levels of SSA for that call"
    /// ("U command code"); F is disregarded on a GU or GHU (`unique`), F and L at the root
    /// ("F command code", https://www.ibm.com/docs/en/SSEPH2_15.5.0/com.ibm.ims155.doc.apr/ims_fcmdcode.htm,
    /// and "L command code", ims_lcmdcode.htm).
    #[allow(clippy::too_many_arguments)]
    fn held_by_codes(&self, i: usize, sys: &System, path: &[usize], quals: &[Level], ssas: &[(usize, &Ssa)], cur: &[u8], unique: bool) -> Result<Vec<Vec<u8>>> {
        let dx = self.dx(i);
        let space = self.pcbs[i].space.clone().unwrap();
        let cur_comps = self.comps_of(i, cur);
        let v_top = ssas.iter().filter(|(_, s)| s.has(b'V')).map(|&(l, _)| l).max();
        let cut = ssas.iter().filter(|(l, s)| *l > 0 && (s.has(b'L') || (s.has(b'F') && !unique))).map(|&(l, _)| l).min().unwrap_or(usize::MAX);
        let u_levels = ssas.iter().filter(move |(l, s)| *l < cut && s.has(b'U') && s.qual.is_none() && s.ckey.is_none()).map(|&(l, _)| l);
        let top = v_top.into_iter().chain(u_levels.clone()).max();
        let mut held: Vec<Vec<u8>> = vec![];
        let Some(top) = top else { return Ok(held) };
        for (k, c) in cur_comps.iter().enumerate().take(path.len().min(top + 1)) {
            if c.ty != path[k] {
                break;
            }
            let key = cur[..c.end].to_vec();
            // A segment this program no longer has holds no position (Application
            // Programming, IMS 15, "Position after DLET"); one another PCB deleted is kept,
            // for GD.
            let data = space.get(Rd::new(&self.txns, sys, dx), &key)?;
            let ok = match &data {
                Some(d) => quals[k].qual.is_none() || self.qualifies(i, sys, &quals[k], &key, d)?,
                None => self.dlets.iter().any(|(j, d)| *j != i && key.starts_with(d)),
            };
            if !ok {
                break;
            }
            held.push(key);
        }
        // A qualified level at the end is left to its qualification.
        while !held.is_empty() && quals[held.len() - 1].qual.is_some() {
            held.pop();
        }
        // The deepest U that has a position holds it and the levels above it; V covers its
        // own level and above, as far as there is a position.
        let by_u = u_levels.filter(|&l| l < held.len()).map(|l| l + 1).max().unwrap_or(0);
        let by_v = v_top.map_or(0, |v| held.len().min(v + 1));
        held.truncate(by_u.max(by_v));
        Ok(held)
    }

    /// The parent under which an ISRT inserts (`parent_levels` levels down, the space's
    /// prefix for a root), from the SSAs and the current position: levels above the first
    /// SSA come from the position (Application Programming APIs, SC19-3647-04, "ISRT call",
    /// PDF p.42).
    #[allow(clippy::too_many_arguments)]
    fn isrt_parent(
        &mut self,
        sys: &mut System,
        i: usize,
        mask: &mut DbMask,
        parsed: &[Ssa],
        pdbd: &crate::dbd::Dbd,
        parent_levels: usize,
        load: bool,
    ) -> Result<std::result::Result<Vec<u8>, Status>> {
        let dx = self.dx(i);
        let ns = self.pcbs[i].space.as_ref().unwrap().prefix();
        let seg = parsed.last().unwrap().seg;
        let path = pdbd.path(seg);
        let cur = self.pcbs[i].cur.clone();
        let parent: Vec<u8> = if parent_levels == 0 {
            ns.clone()
        } else {
            let upper: Vec<Ssa> = parsed.iter().filter(|s| (pdbd.segments[s.seg].level as usize) <= parent_levels).cloned().collect();
            let first_ssa_level = upper.first().map(|s| pdbd.segments[s.seg].level as usize - 1).unwrap_or(parent_levels);
            let mut fixed: Vec<Vec<u8>> = vec![];
            if let Some(cur) = &cur {
                let cc = self.comps_of(i, cur);
                for (j, c) in cc.iter().enumerate().take(first_ssa_level) {
                    if c.ty != path[j] {
                        break;
                    }
                    fixed.push(cur[..c.end].to_vec());
                }
            }
            // Command codes U and V: the insert goes under the position they name
            // (`held_by_codes`); a level without one is the first occurrence under the levels
            // above it (Application Programming APIs, IMS 15.5, "ISRT call",
            // https://www.ibm.com/docs/en/SSEPH2_15.5.0/com.ibm.ims155.doc.apr/ims_isrtcall.htm).
            let mut under = 0;
            if let Some(cur) = &cur
                && parsed.iter().any(|s| s.has(b'U') || s.has(b'V'))
            {
                let quals = match self.levels(i, &path[..parent_levels], &upper) {
                    Ok(l) => l,
                    Err(e) => {
                        self.last_error = Some(e);
                        return Ok(Err(Status::AO));
                    }
                };
                let level = |s: &Ssa| pdbd.segments[s.seg].level as usize - 1;
                let codes: Vec<(usize, &Ssa)> = parsed.iter().map(|s| (level(s), s)).collect();
                let held = self.held_by_codes(i, sys, &path[..parent_levels], &quals, &codes, cur, false)?;
                under = held.len();
                if under >= fixed.len() && under > 0 {
                    fixed = held;
                }
            }
            // A level taken from the position whose segment another DB PCB has deleted since:
            // GD ("The segment has been deleted by a DLET call using a different DB PCB":
            // Messages and Codes, Volume 4, IMS 15.5, "DL/I status codes", GD, p.158).
            let used = if upper.is_empty() { parent_levels.min(fixed.len()) } else { first_ssa_level.max(under).min(fixed.len()) };
            if fixed[..used].iter().any(|k| self.dlets.iter().any(|(j, d)| *j != i && k.starts_with(d))) {
                Self::report_none(mask);
                return Ok(Err(Status(*b"GD")));
            }
            // Multiple positioning: a parent level without a position is unqualified
            // (Application Programming, IMS 15.5, "How multiple positioning affects your
            // program", GU and ISRT, p.253; see `multipos`).
            let multi = self.pcbs[i].multi.is_some();
            if upper.is_empty() && !(multi && fixed.len() < parent_levels) {
                // No position for a parent level: GE, LD in load mode (Messages and Codes,
                // Volume 4, GC19-4243-03, "GE", PDF p.147, "LD", PDF p.149).
                if fixed.len() < parent_levels {
                    Self::report_none(mask);
                    return Ok(Err(if load { Status::LD } else { Status::GE }));
                }
                fixed[parent_levels - 1].clone()
            } else {
                let levels = match self.levels(i, &path[..parent_levels], &upper) {
                    Ok(l) => l,
                    Err(e) => {
                        self.last_error = Some(e);
                        return Ok(Err(Status::AO));
                    }
                };
                let scope = fixed.last().cloned().unwrap_or_else(|| ns.clone());
                let start = if fixed.is_empty() { ns.clone() } else { key_successor(&scope) };
                let exact = if fixed.is_empty() && upper.len() == parent_levels { self.exact_key(i, &levels) } else { None };
                let exact = match exact {
                    Some(key) if self.txns[dx].get(sys.db_at(dx), &key)?.is_some() => Some(key),
                    _ => None,
                };
                if let Some(key) = exact {
                    key
                } else if fixed.len() >= parent_levels {
                    fixed[parent_levels - 1].clone()
                } else {
                    match self.search(i, sys, &levels, &fixed, &start, &scope, None, None)? {
                        Outcome::Found(key, _) => key,
                        Outcome::NotFound { deepest, stop, .. } => {
                            // A missing parent positions like a failed retrieval of that
                            // parent (Application Programming, "Position after an
                            // unsuccessful retrieval or ISRT call", pp. 247–248).
                            match &deepest {
                                Some(d) => self.report_key_with_kfb(i, mask, d, !mutation::active(Mutation::KfbSkipGe)),
                                None => self.report_nothing_at_root(i, mask),
                            }
                            if !load {
                                let resume = self.after_last_twin(i, sys, &levels, fixed.len(), deepest.as_deref())?.or(stop);
                                let p = &mut self.pcbs[i];
                                p.resume = resume.map_or(Resume::End, Resume::From);
                                p.cur = deepest;
                                p.parent = None;
                            }
                            return Ok(Err(Status::GE));
                        }
                    }
                }
            }
        };
        Ok(Ok(parent))
    }

    /// Insert one segment under `parent` from the program's data `user`; returns its key
    /// and how many bytes of the I/O area it took.
    #[allow(clippy::too_many_arguments)]
    fn insert_one(
        &mut self,
        sys: &mut System,
        i: usize,
        mask: &mut DbMask,
        store: &Arc<Store>,
        parent: &[u8],
        seg: usize,
        user: &[u8],
        load: bool,
        rule: Option<InsertRule>,
    ) -> Result<std::result::Result<(Vec<u8>, usize), Status>> {
        // The store of the segment's database (through a logical view, not always the
        // PCB's).
        let dx = store.db_ix;
        let rt = self.rt;
        let s = &store.dbd.segments[seg];
        let v = self.pcbs[i].vtypes[seg].clone();
        let (data, used) = match &v.user {
            Some(u) => (u.to_phys_new(user, s, rt.charset.space()), u.len),
            None => {
                // A size field outside BYTES= or short of the sequence field: V1 (Messages
                // and Codes, Volume 4, GC19-4243-03, "V1", PDF p.157; Store::user_len). The
                // PCB then shows the segment type, as for AO (OliviaDB's choice; the manual does
                // not say).
                let len = match store.user_len(seg, user, rt.big_endian) {
                    Ok(n) => n,
                    Err(crate::store::UserLen::V1) => {
                        self.report_type(i, mask, seg);
                        return Ok(Err(Status::V1));
                    }
                    Err(crate::store::UserLen::Unsupported(m)) => return Err(Error::Invalid(m)),
                };
                if user.len() < len {
                    self.last_error = Some(short_io_area("ISRT", &s.name, user.len(), len));
                    self.report_type(i, mask, seg);
                    return Ok(Err(Status::AO));
                }
                (user[..len].to_vec(), len)
            }
        };
        let keybytes = store.key_of(seg, &data).to_vec();
        if seg == 0 && (store.part.is_some() || self.pcbs[i].restrict.is_some()) && self.haldb_fm(i, &keybytes)? {
            // OliviaDB's behaviour (no manual states it): no level, no segment name, no key feedback.
            Self::report_none(mask);
            return Ok(Err(Status::FM));
        }
        // HALDB: a logical child cannot be inserted by a load (PROCOPT=L or LS): LF
        // (Messages and Codes, Volume 4, GC19-4243-03, "LF", PDF p.149).
        if load && store.dbd.access.is_haldb() && s.lparent.is_some() {
            self.report_type(i, mask, seg);
            return Ok(Err(Status::LF));
        }
        let kp = match store.key_prefix(parent, seg, &keybytes) {
            Ok(k) => k,
            Err(e) => {
                self.last_error = Some(e);
                self.report_type(i, mask, seg);
                return Ok(Err(Status::AO));
            }
        };
        // Load mode: a segment type loaded under a parent after a sibling type the DBD defines
        // later gets LE, "the sequence of sibling segments being loaded is not the same as the
        // sequence that is defined in the DBD" (Messages and Codes, Volume 4, IMS 15.5, "DL/I
        // status codes", LE, p.160-161).
        if load
            && s.parent.is_some()
            && store
                .dbd
                .segments
                .iter()
                .enumerate()
                .skip(seg + 1)
                .any(|(t, d)| d.parent == s.parent && self.pcbs[i].last_loaded.get(&t).is_some_and(|prev| prev.starts_with(parent)))
        {
            self.report_type(i, mask, seg);
            return Ok(Err(Status::LE));
        }
        if load && s.seq.is_some() && !(seg == 0 && store.randomizer.is_some()) {
            // Load mode: segments arrive in hierarchic sequence, a key out of sequence gets
            // LC (Messages and Codes, Volume 4, GC19-4243-03, "LC", PDF p.149); the PCB
            // keeps the feedback of the last segment loaded.
            // HALDB roots need key sequence within a partition only. That exemption, the
            // one for HDAM roots and the PCB contents are OliviaDB's; the manual does not state
            // them.
            let slot = if seg == 0 && store.part.is_some() { usize::MAX - store.partition_of(&keybytes).ok().flatten().unwrap_or(0) } else { seg };
            if let Some(prev) = self.pcbs[i].last_loaded.get(&slot)
                && prev.starts_with(parent)
                && prev.len() >= kp.len()
                && kp.as_slice() < &prev[..kp.len()]
            {
                return Ok(Err(Status::LC));
            }
        }
        let full = if store.schema.types[seg].ordinal {
            let twins = self.twins(store, sys.db_at(dx), &kp, store.dbd.segments[seg].level as usize)?;
            // The position as a physical key (through a logical view: the node's).
            let cur = match self.pcbs[i].space.as_deref() {
                Some(Space::Log(ls)) => match self.pcbs[i].cur.clone() {
                    Some(c) => ls.node(Rd::new(&self.txns, sys, dx), &c)?.map(|n| n.phys),
                    None => None,
                },
                _ => self.pcbs[i].cur.clone(),
            };
            let cur_twin = cur.and_then(|c| twins.iter().position(|(key, _)| c.starts_with(key)));
            // A DEDB sequential dependent goes in front of its twins: insert rule FIRST,
            // read back newest first (System Utilities, SC19-3662-04, "SEGM statement
            // parameter description", RULES=, PDF p.101; Database Administration,
            // SC19-3652-04, "Sequential dependent segment storage", PDF p.216).
            // A load puts twins in the sequence presented (System Utilities, SEGM RULES=:
            // FIRST, LAST and HERE do not apply to the initial load, PDF p.100).
            let r = if s.sequential {
                InsertRule::First
            } else if load {
                InsertRule::Last
            } else {
                rule.unwrap_or(s.insert_rule)
            };
            let r = if mutation::active(Mutation::TwinOrderFirstLast) {
                match r {
                    InsertRule::First => InsertRule::Last,
                    InsertRule::Last => InsertRule::First,
                    InsertRule::Here => InsertRule::Here,
                }
            } else {
                r
            };
            // Without a sequence field, FIRST/LAST place before/after all physical
            // twins; HERE places before the current twin, or before the first if not
            // positioned on one. With a nonunique sequence field, only equal keys
            // are twins for placement (IMS System Utilities, SC19-3662-04, "SEGM
            // statement parameter description", RULES=, printed p.89 / PDF p.101).
            // https://public.dhe.ibm.com/software/IMS/documentation/ims13pdfs/IMS_13_System_Utilities.pdf
            let ord = match r {
                InsertRule::Last => ordinal_between(twins.last().map(|t| t.1.as_slice()), None),
                InsertRule::First => ordinal_between(None, twins.first().map(|t| t.1.as_slice())),
                InsertRule::Here => match cur_twin {
                    Some(at) if mutation::active(Mutation::TwinOrderHereAfter) => {
                        ordinal_between(Some(twins[at].1.as_slice()), twins.get(at + 1).map(|t| t.1.as_slice()))
                    }
                    Some(at) => ordinal_between(if at == 0 { None } else { Some(twins[at - 1].1.as_slice()) }, Some(twins[at].1.as_slice())),
                    None if mutation::active(Mutation::TwinOrderHereUnpositionedLast) => ordinal_between(twins.last().map(|t| t.1.as_slice()), None),
                    None => ordinal_between(None, twins.first().map(|t| t.1.as_slice())),
                },
            };
            let mut f = kp.clone();
            f.extend_from_slice(&ord);
            f.push(0);
            f
        } else {
            // A duplicate key: II, LB in load mode (Messages and Codes, Volume 4,
            // GC19-4243-03, "II", PDF p.148, "LB", PDF p.149). The PCB showing the
            // attempted key is OliviaDB's choice; the manual does not state it.
            // Lock the key before returning II so a concurrent group-commit insert whose
            // sync is in flight (and still holds its exclusive lock) makes this call WAIT
            // until durable. On a poisoned store that commit may not survive: AO, not II.
            // An insert of a new key goes on; its sync point is refused.
            if self.txns[dx].get(sys.db_at(dx), &kp)?.is_some() {
                if !load && sys.db_at(dx).is_poisoned() {
                    self.last_error = Some(oliviadb_core::Error::Poisoned.to_string());
                    return Ok(Err(Status::AO));
                }
                if !load && let Err(st) = self.lock(sys, i, &kp, LockMode::Share) {
                    return Ok(Err(st));
                }
                self.report_key(i, mask, &kp);
                if !load && self.pcbs[i].space.as_deref().is_some_and(Space::is_phys) {
                    self.ii_position(i, kp, parent);
                }
                return Ok(Err(if load {
                    Status::LB
                } else if mutation::active(Mutation::StatusIiAsOk) {
                    Status::OK
                } else {
                    Status::II
                }));
            }
            kp.clone()
        };
        // Physical pairing: the paired logical child, stored under the logical parent, is
        // inserted too; an existing pair gets II (Database Administration, SC19-3652-04,
        // "Bidirectional physically paired logical relationship", PDF p.254-255; Messages
        // and Codes, Volume 4, GC19-4243-03, "II", PDF p.148).
        let mut pair_write = None;
        if !load && let Some(l) = &store.lc_links[seg] {
            // A logical child needs its logical parent (found by the concatenated key at
            // the start of its data), else IX (Messages and Codes, Volume 4, GC19-4243-03,
            // "IX", PDF p.148); a load may insert children first (OliviaDB's choice; the
            // manual does not state it).
            let lp = data.get(..l.lpck_len).and_then(|ck| sys.lp_key(&l.lp_dbd, &l.lp_seg, ck));
            // The logical parent is read in its own database's store.
            let lx = sys.opened(&l.lp_dbd).map_or(dx, |s| s.db_ix);
            let lp = match lp {
                Some(k) if self.txns[lx].get(sys.db_at(lx), &k)?.is_some() => k,
                _ => {
                    // The key feedback shows the segment that was to be inserted.
                    self.report_key(i, mask, &full);
                    self.ix_at = Some(full.clone());
                    return Ok(Err(Status::IX));
                }
            };
            if let Some(crate::store::Pair::Physical { seg: pseg }) = l.pair
                && let Some(lst) = sys.opened(&l.lp_dbd)
            {
                // Its data: the concatenated key of this child's physical parent, then
                // the intersection data.
                let mut pd = store.ckey_of(parent);
                pd.extend_from_slice(data.get(l.lpck_len..).unwrap_or(&[]));
                pd.resize(lst.dbd.segments[pseg].bytes.max(pd.len()), b' ');
                pd.truncate(lst.dbd.segments[pseg].bytes);
                let pk = match lst.key_prefix(&lp, pseg, lst.key_of(pseg, &pd)) {
                    Ok(k) => k,
                    Err(e) => {
                        self.last_error = Some(e);
                        return Ok(Err(Status::AO));
                    }
                };
                if self.txns[lst.db_ix].get(sys.db_at(lst.db_ix), &pk)?.is_some() {
                    if sys.db_at(lst.db_ix).is_poisoned() {
                        self.last_error = Some(oliviadb_core::Error::Poisoned.to_string());
                        return Ok(Err(Status::AO));
                    }
                    if let Err(st) = self.lock_segments(sys, i, &[(lst.clone(), pk.clone())], LockMode::Share) {
                        return Ok(Err(st));
                    }
                    self.report_key(i, mask, &full);
                    return Ok(Err(if mutation::active(Mutation::StatusIiAsOk) { Status::OK } else { Status::II }));
                }
                pair_write = Some((lst, pseg, pk, pd));
            }
        }
        // The inserted segment is locked exclusively until the sync point; other programs
        // that would reach it wait (see `pending_insert_wait`).
        if !load {
            // A read-ahead of another program that looked past this key has not seen it: it
            // is taken back first (the program's own calls, made later, would see it).
            if sys.locks().insert_waits(self.id, dx, &full) {
                return Ok(Err(Status::WAIT));
            }
            if let Err(st) = self.lock_found(sys, i, &full, LockMode::Exclusive) {
                return Ok(Err(st));
            }
            // The pair is stored in the logical parent's database record, which the insert
            // alters: it is locked too ("On an INSERT or DELETE call, at least one other
            // segment is altered and locked", Database Administration, "Locking to provide
            // program isolation").
            if let Some((lst, _, pk, _)) = &pair_write
                && let Err(st) = self.lock_segments(sys, i, &[(lst.clone(), pk.clone())], LockMode::Exclusive)
            {
                return Ok(Err(st));
            }
            sys.locks().add_pending(dx, full.clone(), self.id);
        }
        self.txns[dx].put(&full, &data);
        if !crate::store::is_plain_ascii_key(&keybytes) {
            self.txns[dx].put(&store.nonplain_key(seg), &[1]);
        }
        self.maintain(sys, store, &full, None, Some(&data))?;
        if let Some((lst, pseg, pk, pd)) = pair_write {
            self.txns[lst.db_ix].put(&pk, &pd);
            if !crate::store::is_plain_ascii_key(lst.key_of(pseg, &pd)) {
                self.txns[lst.db_ix].put(&lst.nonplain_key(pseg), &[1]);
            }
            self.maintain(sys, &lst, &pk, None, Some(&pd))?;
        }
        if load {
            let slot = if seg == 0 && store.part.is_some() { usize::MAX - store.partition_of(&keybytes).ok().flatten().unwrap_or(0) } else { seg };
            self.pcbs[i].last_loaded.insert(slot, full.clone());
        }
        Ok(Ok((full, used)))
    }

    /// Keep secondary indexes in step with a change of the segment at `key`.
    fn maintain(&mut self, sys: &System, store: &Store, key: &[u8], old: Option<&[u8]>, new: Option<&[u8]>) -> Result<()> {
        let dx = store.db_ix;
        for (k, v) in store.index_writes(key, old, new, self.rt.charset, &|d: &str, g: &str, ck: &[u8]| sys.lp_key(d, g, ck)).map_err(Error::Invalid)? {
            match v {
                Some(v) => self.txns[dx].put(&k, &v),
                None => self.txns[dx].delete(&k),
            }
        }
        Ok(())
    }

    /// The occurrences directly under `kp` (twins of one type, one key value for
    /// non-unique keys) with their ordinals, in order.
    fn twins(&mut self, store: &Store, db: &Db, kp: &[u8], level: usize) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let dx = store.db_ix;
        let mut out = vec![];
        let mut it = self.txns[dx].iter(db);
        // Bound the merge itself: a seek or step to the next *live* key would
        // otherwise walk tombstones even beyond this group before returning.
        it.set_upper_bound(prefix_successor(kp));
        it.seek(kp)?;
        let mut comps = vec![];
        while it.valid() && it.key().starts_with(kp) {
            let key = it.key().to_vec();
            if !store.split(&key, &mut comps) || comps.len() < level {
                it.next()?;
                continue;
            }
            let c = comps[level - 1];
            let me = key[..c.end].to_vec();
            out.push((me.clone(), key[c.key_end..c.end - 1].to_vec()));
            match prefix_successor(&me) {
                Some(n) => it.seek(&n)?,
                None => break,
            }
        }
        Ok(out)
    }

    // ---- replace and delete ---------------------------------------------------------

    fn repl(&mut self, sys: &mut System, i: usize, mask: &mut DbMask, io: &mut [u8], ssas: &[&[u8]]) -> Result<Status> {
        let dx = self.dx(i);
        // No segment of the PCB may be replaced: AM (Messages and Codes, Volume 4,
        // GC19-4243-03, "AM", PDF p.134), before anything else (that order is OliviaDB's; the
        // manual does not give one). Where SENSEG PROCOPTs differ, the held segments
        // decide (below).
        if !self.pcbs[i].popt.repl && self.pcbs[i].sopt.iter().all(|o| !o.repl) {
            self.pcbs[i].hold = None;
            return Ok(Status::AM);
        }
        // SSAs on REPL may only name held segments not to replace (command code N, or null
        // command codes), unqualified, else AJ (Application Programming APIs, SC19-3647-04,
        // "REPL call", PDF p.47, "N command code", PDF p.233-234, "NULL command code", PDF
        // p.240; Messages and Codes, Volume 4, GC19-4243-03, "AJ", PDF p.133).
        let mut skip: Vec<usize> = vec![];
        if !ssas.is_empty() {
            let sch = self.pcbs[i].ssa.clone();
            let mut prev = None;
            for raw in ssas {
                match ssa::parse_in(self.rt.charset, !self.rt.big_endian, &sch, raw, prev) {
                    Ok(s) if s.qual.is_none() && s.ckey.is_none() && s.cmd.iter().all(|&c| c == b'N' || c == b'-') => {
                        if s.has(b'N') {
                            skip.push(s.seg);
                        }
                        prev = Some(s.seg);
                    }
                    Ok(_) => {
                        self.pcbs[i].hold = None;
                        return Ok(Status::AJ);
                    }
                    Err(e) => {
                        self.pcbs[i].hold = None;
                        return Ok(e.status);
                    }
                }
            }
        }
        // No get hold before: DJ (Messages and Codes, Volume 4, GC19-4243-03, "DJ", PDF
        // p.142); clearing the PCB when there is no position is OliviaDB's choice.
        let Some(held) = self.pcbs[i].hold.take() else {
            if self.pcbs[i].cur.is_none() {
                // No position at all (after a backout): nothing to report.
                Self::report_none(mask);
            }
            return Ok(Status::DJ);
        };
        // Held segments without R (SENSEG PROCOPT): a REPL of one segment gets AM (IMS
        // Messages and Codes, Volume 4, "DL/I status codes", AM: "If a DLET, REPL, or ISRT
        // call ... does not have the necessary processing option for that call"). In a
        // path replace such a segment is left as it is when the I/O area holds it
        // unchanged, and the call gets AM and changes nothing when it does not (IMS
        // Application Programming APIs, "DL/I calls reference", "REPL call", Usage).
        let no_r: Vec<usize> = held.iter().filter(|h| !skip.contains(&h.vt) && !self.sopt(i, h.vt).repl).map(|h| h.vt).collect();
        let space = self.pcbs[i].space.clone().unwrap();
        if let Space::Log(ls) = space.as_ref() {
            if !no_r.is_empty() && held.len() == 1 {
                return Ok(Status::AM);
            }
            if !no_r.is_empty() {
                return Err(Error::Invalid(format!(
                    "a path replace through a logical database of {}, a segment without the R processing option, is not supported",
                    self.pcbs[i].vtypes[no_r[0]].name
                )));
            }
            return self.log_repl(sys, i, ls.clone(), held, &skip, io);
        }
        let Some(store) = space.store().cloned() else { return Ok(Status::AM) };
        // DEDB sequential dependents are never replaced: AJ (no manual gives the status).
        // (Before the processing options: a REPL of a sequential dependent the SENSEG
        // gives only G and I gets AJ too.)
        if held.iter().any(|h| !skip.contains(&h.vt) && store.dbd.segments.get(self.pcbs[i].vtypes[h.vt].phys).is_some_and(|g| g.sequential)) {
            self.pcbs[i].hold = Some(held);
            return Ok(Status::AJ);
        }
        if !no_r.is_empty() && held.len() == 1 {
            return Ok(Status::AM);
        }
        // Check every segment first, then write.
        let mut writes: Vec<(Vec<u8>, Vec<u8>, Vec<u8>)> = vec![];
        // The segments lie back to back in the I/O area; a variable-length one takes the
        // length its size field gives, so a replace may lengthen or shorten it (Database
        // Administration, SC19-3652-04, "How variable-length segments are stored and
        // processed", PDF p.393: "replace operations can cause the size of data in it to
        // be either increased or decreased").
        let mut at = held.first().map_or(0, |h| h.io_off);
        for h in &held {
            let start = at;
            at = start + h.io_len;
            if skip.contains(&h.vt) {
                continue;
            }
            let Some(phys) = space.phys_key(Rd::new(&self.txns, sys, dx), &h.key)? else { return Ok(Status::DJ) };
            // The old data: the get hold's own read while the key still reads as it did, else the
            // key is looked up (a write of the unit of work under it, a new read version).
            let old = match &h.base {
                Some((ts, d)) if *ts == self.txns[dx].read_ts && !self.txns[dx].writes().contains_key(&phys) => d.to_vec(),
                _ => {
                    let Some(old) = self.txns[dx].get(sys.db_at(dx), &phys)? else { return Ok(Status::DJ) };
                    old
                }
            };
            let v = &self.pcbs[i].vtypes[h.vt];
            let new = match &v.user {
                Some(u) => match u.to_phys_repl(io.get(start..(start + h.io_len).min(io.len())).unwrap_or(&[]), &old) {
                    Ok(p) => p,
                    // A changed SENFLD with REPLACE=NO: DA (Messages and Codes, Volume 4,
                    // GC19-4243-03, "DA", PDF p.141-142).
                    Err(crate::view::ReplaceNo) => {
                        self.pcbs[i].hold = Some(held);
                        return Ok(Status::DA);
                    }
                },
                None => {
                    // A size field outside BYTES= or short of the sequence field: V1
                    // (Messages and Codes, Volume 4, GC19-4243-03, "V1", PDF p.157;
                    // Store::user_len); the hold and the PCB stay as they were (OliviaDB's
                    // choice; the manual does not say). An I/O area shorter than the
                    // segment: AO, as for ISRT (OliviaDB's choice, see Status::AO).
                    let rest = io.get(start..).unwrap_or(&[]);
                    let n = match store.user_len(v.phys, rest, self.rt.big_endian) {
                        Ok(n) => n,
                        Err(crate::store::UserLen::V1) => {
                            self.pcbs[i].hold = Some(held);
                            return Ok(Status::V1);
                        }
                        Err(crate::store::UserLen::Unsupported(m)) => return Err(Error::Invalid(m)),
                    };
                    if rest.len() < n {
                        self.last_error = Some(short_io_area("REPL", &store.dbd.segments[v.phys].name, rest.len(), n));
                        self.pcbs[i].hold = Some(held);
                        return Ok(Status::AO);
                    }
                    at = start + n;
                    rest[..n].to_vec()
                }
            };
            let mut new = new;
            if let Some(l) = &store.lc_links[v.phys]
                && new.len() >= l.lpck_len
                && old.len() >= l.lpck_len
            {
                // A logical child keeps its logical parent (a changed key is ignored).
                new[..l.lpck_len].copy_from_slice(&old[..l.lpck_len]);
            }
            if no_r.contains(&h.vt) {
                if new != old {
                    return Ok(Status::AM);
                }
                continue;
            }
            // A changed key field: DA (Messages and Codes, Volume 4, GC19-4243-03, "DA", PDF
            // p.141; Database Administration, SC19-3652-04, "Replace rule status codes", PDF
            // p.296).
            if !mutation::active(Mutation::ReplAllowKeyChange) && store.key_of(v.phys, &old) != store.key_of(v.phys, &new) {
                self.pcbs[i].hold = Some(held);
                return Ok(Status::DA);
            }
            writes.push((phys, old, new));
        }
        // A replace that changes nothing takes no update lock.
        writes.retain(|(_, old, new)| old != new);
        // A physically paired logical child's pair, in another database record, changes
        // with it: that record is locked before anything is written.
        let pairs: Vec<(Arc<Store>, Vec<u8>)> =
            writes.iter().filter_map(|(phys, _, new)| Self::pair_of(sys, &store, phys, new).map(|(s, k, _)| (s, k))).collect();
        if !pairs.is_empty()
            && let Err(st) = self.lock_segments(sys, i, &pairs, LockMode::Exclusive)
        {
            self.pcbs[i].hold = Some(held);
            return Ok(st);
        }
        if sys.locks().any_reserved() {
            // A path REPL changes segments above the one held last.
            self.q.also = writes
                .iter()
                .map(|(phys, _, _)| {
                    let mut name = vec![store.db_ix as u8];
                    name.extend_from_slice(phys);
                    (name, false)
                })
                .collect();
        }
        for (phys, old, new) in writes {
            if let Err(st) = self.lock(sys, i, &held[0].key, LockMode::Exclusive) {
                self.pcbs[i].hold = Some(held);
                return Ok(st);
            }
            if self.pcbs[i].msdb_view {
                self.deferred.push(Deferred::Repl { dx, key: phys, data: new });
                continue;
            }
            self.txns[dx].put(&phys, &new);
            self.maintain(sys, &store, &phys, Some(&old), Some(&new))?;
            self.sync_pair(sys, &store, &phys, &new)?;
        }
        // The segments stay held: a DLET (or another REPL) may follow (Messages and Codes,
        // Volume 4, GC19-4243-03, "DJ", PDF p.142); not in an MSDB (OliviaDB's behaviour,
        // no manual states it: a second REPL gets DJ).
        self.pcbs[i].hold = if self.pcbs[i].msdb.is_some() || mutation::active(Mutation::ReplDropHold) { None } else { Some(held) };
        Ok(Status::OK)
    }

    fn dlet(&mut self, sys: &mut System, i: usize, _mask: &mut DbMask, io: &mut [u8], ssas: &[&[u8]]) -> Result<Status> {
        let dx = self.dx(i);
        // One unqualified SSA may name which of the segments a path get hold returned is
        // deleted (with its dependents); more SSAs, or a qualified one, get AJ; command
        // codes are disregarded (Application Programming APIs, SC19-3647-04, "DLET call",
        // Usage, PDF p.22-23; Messages and Codes, Volume 4, GC19-4243-03, "AJ", PDF p.133).
        let mut named = None;
        if !ssas.is_empty() {
            if ssas.len() > 1 {
                self.pcbs[i].hold = None;
                return Ok(Status::AJ);
            }
            let sch = self.pcbs[i].ssa.clone();
            match ssa::parse_in(self.rt.charset, !self.rt.big_endian, &sch, ssas[0], None) {
                Ok(s) if s.qual.is_none() && s.ckey.is_none() => named = Some(s.seg),
                Ok(_) => {
                    self.pcbs[i].hold = None;
                    return Ok(Status::AJ);
                }
                Err(e) => {
                    self.pcbs[i].hold = None;
                    return Ok(e.status);
                }
            }
        }
        if self.pcbs[i].hold.is_none() {
            // No get hold before: DJ (Messages and Codes, Volume 4, GC19-4243-03, "DJ", PDF
            // p.142), also where the PCB may not delete (DJ before AM: the manual gives no
            // order; OliviaDB's choice).
            return Ok(Status::DJ);
        }
        let logical = matches!(self.pcbs[i].space.as_deref(), Some(Space::Log(_)));
        // No delete permission, or a secondary processing sequence or index: AM (Messages
        // and Codes, Volume 4, GC19-4243-03, "AM", PDF p.134).
        if (!self.pcbs[i].popt.del && self.pcbs[i].sopt.iter().all(|o| !o.del)) || !(self.pcbs[i].space.as_ref().unwrap().is_phys() || logical) {
            self.pcbs[i].hold = None;
            return Ok(Status::AM);
        }
        let Some(mut held) = self.pcbs[i].hold.take() else { return Ok(Status::DJ) };
        if let Some(vt) = named {
            // A segment the get hold did not return: AJ (OliviaDB's choice; the manuals do not
            // say), the hold kept.
            let Some(at) = held.iter().position(|h| h.vt == vt) else {
                self.pcbs[i].hold = Some(held);
                return Ok(Status::AJ);
            };
            held.truncate(at + 1);
        }
        // The segment deleted needs D (SENSEG PROCOPT; IMS Messages and Codes, Volume 4,
        // "DL/I status codes", AM). Its dependents go with it whatever their own PROCOPT
        // (a root with PROCOPT=A is deleted with a dependent whose SENSEG gives G and I
        // only).
        let space = self.pcbs[i].space.clone().unwrap();
        let del_ok = |me: &Self, h: &HeldSeg| me.sopt(i, h.vt).del;
        if let Space::Log(ls) = space.as_ref() {
            if !del_ok(self, held.last().unwrap()) {
                return Ok(Status::AM);
            }
            return self.log_dlet(sys, i, ls.clone(), held, io);
        }
        let Some(store) = space.store().cloned() else { return Ok(Status::AM) };
        let h = held.last().unwrap().clone();
        // Nor deleted by a program: AJ (no manual gives the status).
        if store.dbd.segments.get(self.pcbs[i].vtypes[h.vt].phys).is_some_and(|g| g.sequential) {
            self.pcbs[i].hold = Some(held);
            return Ok(Status::AJ);
        }
        if !del_ok(self, &h) {
            return Ok(Status::AM);
        }
        let target = h.key.clone();
        let Some(old) = self.txns[dx].get(sys.db_at(dx), &target)? else { return Ok(Status::DJ) };
        // The key field in the I/O area must not differ (as the program sees it), else DA
        // (Messages and Codes, Volume 4, GC19-4243-03, "DA", PDF p.141).
        let v = self.pcbs[i].vtypes[h.vt].clone();
        let olduser = self.user_data(i, h.vt, &old);
        let user = io.get(h.io_off..(h.io_off + h.io_len).min(io.len())).unwrap_or(&[]);
        // The copy of a variable-length segment in the I/O area with an invalid size field:
        // V1 (Messages and Codes, Volume 4, GC19-4243-03, "V1", PDF p.157: "The program
        // tried to delete a variable-length segment. The copy of this segment in the user's
        // I/O area contains an invalid length field"; invalid as Store::user_len decides).
        // The hold stays (OliviaDB's choice).
        if v.user.is_none() {
            match store.user_len(v.phys, io.get(h.io_off..).unwrap_or(&[]), self.rt.big_endian) {
                Ok(_) => {}
                Err(crate::store::UserLen::V1) => {
                    self.pcbs[i].hold = Some(held);
                    return Ok(Status::V1);
                }
                Err(crate::store::UserLen::Unsupported(m)) => return Err(Error::Invalid(m)),
            }
        }
        if let Some(f) = store.dbd.segments[v.phys].seq_field() {
            let pos = match &v.user {
                Some(u) => u.fields.iter().find(|x| x.phys_start == f.start && x.len == f.len).map(|x| x.user_start),
                None => Some(f.start),
            };
            if !mutation::active(Mutation::DletAllowKeyChange)
                && let Some(p) = pos
                && user.get(p..p + f.len) != olduser.get(p..p + f.len)
            {
                self.pcbs[i].hold = Some(held);
                return Ok(Status::DA);
            }
        }
        self.q.below = true;
        let locked = self.lock(sys, i, &target, LockMode::Exclusive);
        self.q.below = false;
        if let Err(st) = locked {
            self.pcbs[i].hold = Some(held);
            return Ok(st);
        }
        let st = self.lr_delete(sys, i, &store, &target)?;
        if st != Status::OK {
            self.pcbs[i].hold = Some(held);
            return Ok(st);
        }
        self.pcbs[i].resume = Resume::From(prefix_successor(&target).unwrap_or_else(|| key_successor(&target)));
        self.dlets.push((i, target));
        Ok(Status::OK)
    }

    // ---- system service calls -------------------------------------------------------

    /// A call on the I/O PCB: `args` are the arguments after the PCB (I/O area, then
    /// whatever the function takes), writable where the call writes back.
    pub fn call_io(&mut self, sys: &mut System, func: &[u8], mem: &mut [u8], args: &mut [&mut [u8]]) -> Status {
        self.calls += 1;
        let f = self.rt.charset.decode(&func[..func.len().min(4)]);
        let f = String::from_utf8_lossy(&f).trim_end().to_string();
        let mut io = IoMask { mem, rt: self.rt };
        if self.abend.is_some() {
            io.status(Status::AD);
            return Status::AD;
        }
        let st = match self.system_call(sys, &f, args) {
            Ok(s) => s,
            Err(e) => {
                self.last_error = Some(e.to_string());
                Status::AO
            }
        };
        if st != Status::DEADLOCK {
            io.status(st);
        }
        self.note_wait(sys, st);
        st
    }

    /// After a call: whether the program waits now, or has given up a call that waited.
    fn note_wait(&mut self, sys: &System, st: Status) {
        if self.speculating {
            return;
        }
        if st == Status::WAIT {
            self.waited = true;
        } else if std::mem::take(&mut self.waited) {
            sys.locks().give_up(self.id);
        }
    }

    /// The program's id: not reused within the process.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// The programs of this system that block the program's waiting call now, by
    /// [`Program::id`]: see [`crate::lock::LockManager::blockers`]. Empty when its last call
    /// did not wait, or nothing blocks it any more (make the call again).
    pub fn waiting_for(&self, sys: &System) -> Vec<u64> {
        if self.waited { sys.locks().blockers(self.id) } else { vec![] }
    }

    fn ll(&self, b: &[u8]) -> usize {
        if b.len() < 2 {
            return 0;
        }
        (if self.rt.big_endian { u16::from_be_bytes([b[0], b[1]]) } else { u16::from_le_bytes([b[0], b[1]]) }) as usize
    }

    fn ckpt_key(&self, id: &[u8]) -> Vec<u8> {
        let mut k = vec![0, 0];
        k.extend_from_slice(b"ckpt:");
        k.extend_from_slice(self.psb.name.as_bytes());
        k.push(b':');
        k.extend_from_slice(id);
        k
    }

    fn system_call(&mut self, sys: &mut System, f: &str, args: &mut [&mut [u8]]) -> Result<Status> {
        let blank = self.rt.charset.space();
        match f {
            "CHKP" => {
                // Basic: CHKP io-area (checkpoint id). Symbolic: CHKP io-length io-area
                // (area-length area)..., where every area and its length are optional (Application Programming APIs, SC19-3647-04, "CHKP
                // (basic) call", PDF p.52-53, "CHKP (symbolic) call", PDF p.53-54). A
                // checkpoint commits and cancels position (Application Programming,
                // SC19-3646-04, "Current position after successful calls", PDF p.279).
                let symbolic = args.len() >= 2;
                if symbolic {
                    let id: Vec<u8> = args[1].iter().take(8).copied().collect();
                    let mut rec = vec![];
                    let mut k = 2;
                    while k + 1 < args.len() {
                        let n = self.rt.read_fullword(&args[k][..4.min(args[k].len())].iter().copied().chain([0, 0, 0, 0]).take(4).collect::<Vec<u8>>()).max(0)
                            as usize;
                        let a = &args[k + 1][..n.min(args[k + 1].len())];
                        rec.extend_from_slice(&(a.len() as u32).to_be_bytes());
                        rec.extend_from_slice(a);
                        k += 2;
                    }
                    let positions = self.gsam_positions(sys)?;
                    if !positions.is_empty() {
                        crate::gsam_ckpt::append(&mut rec, &positions);
                    }
                    let key = self.ckpt_key(&id);
                    self.txns[0].put(&key, &rec);
                }
                self.commit_all(sys)?;
                self.release_after_commit(sys);
                self.savepoints.clear();
                self.reset_positions();
                self.fp_since_sync = false;
                Ok(if std::mem::take(&mut self.overflow) { Status::FA } else { Status::OK })
            }
            "XRST" => {
                // XRST io-length io-area (area-length area)...: a blank checkpoint id is a
                // normal start; otherwise the save areas of that checkpoint come back
                // (Application Programming APIs, SC19-3647-04, "XRST call", PDF p.92-93).
                // OliviaDB's own: a zero id is also a normal start, and PCBs are not repositioned
                // (the manual has XRST reposition, PDF p.94). An unknown id ends the program
                // U0102 (below).
                // The areas and their lengths are optional, so two arguments are the length (not
                // used) and the I/O area ("All seven area parameters (and corresponding area length
                // parameters) are optional", Application Programming APIs, IMS 15.5, "XRST call").
                let (id_arg, first_area) = if args.len() >= 2 { (1, 2) } else { (0, 1) };
                let id: Vec<u8> = args.get(id_arg).map(|a| a.iter().take(8).copied().collect()).unwrap_or_default();
                if id.iter().all(|&b| b == blank || b == 0) {
                    return Ok(Status::OK);
                }
                // A checkpoint ID with no checkpoint record ends the program U0102, as the manual
                // gives for a record not found (Application Programming APIs, IMS 15.5, "XRST call",
                // p.74: "if the record is not found, the BMP program terminates with abend U0102").
                let Some(rec) = self.txns[0].get(sys.db_at(0), &self.ckpt_key(&id))? else {
                    self.backout(sys);
                    self.abend = Some("U0102".into());
                    return Ok(Status::AD);
                };
                // XRST repositions GSAM data sets (Application Programming, IMS 15.2, p.289,
                // "Symbolic CHKP and XRST with GSAM"). Where that cannot be done the program
                // ends U0273 before any save area is restored (Messages and Codes,
                // Volume 3: IMS Abend Codes, IMS 15, "0273").
                let (rec, positions) = crate::gsam_ckpt::split(&rec);
                if let Err(why) = self.gsam_reposition(sys, positions.as_deref())? {
                    self.backout(sys);
                    self.abend = Some("U0273".into());
                    self.last_error = Some(format!("XRST: GSAM cannot be repositioned: {why}"));
                    return Ok(Status::AD);
                }
                let mut p = 0;
                let mut k = first_area;
                while k + 1 < args.len() && p + 4 <= rec.len() {
                    let n = u32::from_be_bytes(rec[p..p + 4].try_into().unwrap()) as usize;
                    p += 4;
                    let a = &rec[p..(p + n).min(rec.len())];
                    p += n;
                    let dst = &mut args[k + 1];
                    let m = a.len().min(dst.len());
                    dst[..m].copy_from_slice(&a[..m]);
                    k += 2;
                }
                Ok(Status::OK)
            }
            // ROLL backs out, releases locks and ends the program U0778 (Application
            // Programming APIs, SC19-3647-04, "ROLL call", PDF p.82; Application
            // Programming, SC19-3646-04, "Backing out to a prior commit point: ROLL, ROLB,
            // and ROLS", PDF p.306).
            "ROLL" => {
                self.rollback_all();
                self.savepoints.clear();
                sys.locks().release_all(self.id);
                self.abend = Some("U0778".into());
                Ok(Status::OK)
            }
            // ROLB in an online region or a BMP backs out to the last sync point and goes on
            // (Application Programming, SC19-3646-04, "Backing out to a prior commit point:
            // ROLL, ROLB, and ROLS", PDF p.306-308; IMS 15.5, "Backing out database changes":
            // "Changes made by a BMP or CICS online program are automatically backed out").
            "ROLB" if sys.online || self.bmp => {
                self.backout(sys);
                Ok(Status::OK)
            }
            // ROLB in a batch region: with an I/O area it gets AD; without one it backs out
            // to the last commit point and returns, given a log on disk and dynamic backout,
            // else AL (Application Programming, SC19-3646-04, "Backing out to a prior commit
            // point: ROLL, ROLB, and ROLS", Batch programs, PDF p.309; Messages and Codes,
            // Volume 4, GC19-4243-03, "AL", PDF p.134).
            "ROLB" if !args.is_empty() => Ok(Status::AD),
            "ROLB" if !self.dynamic_backout => Ok(Status::AL),
            "ROLB" => {
                self.backout(sys);
                Ok(Status::OK)
            }
            // SETS and ROLS in a batch program need dynamic backout, else AL (Messages and
            // Codes, Volume 4, GC19-4243-03, "AL", PDF p.134); a BMP is not a batch program.
            "SETS" | "ROLS" if !sys.online && !self.bmp && !self.dynamic_backout => Ok(Status::AL),
            "SETS" | "SETU" => {
                let Some(io) = args.first() else { return Ok(Status::AJ) };
                let ll = self.ll(io);
                if !(4..=SETS_MAX).contains(&ll) || ll > io.len() {
                    return Ok(Status::AJ);
                }
                let token = args.get(1).map(|t| t.iter().take(4).copied().collect()).unwrap_or_default();
                self.savepoints.push(Savepoint {
                    token,
                    data: io[..ll].to_vec(),
                    writes: self.txns.iter().map(|t| t.writes().clone()).collect(),
                    gsam: self.gsam_output(),
                });
                Ok(Status::OK)
            }
            // ROLS without a token: AD; an unknown token: RA; else back out to the latest
            // SETS with that token, return its data and reset positions (Messages and
            // Codes, Volume 4, GC19-4243-03, "AD", PDF p.131, "RA", PDF p.152; Application
            // Programming, SC19-3646-04, "Current position after successful calls", PDF
            // p.279). The manual has ROLS with neither I/O area nor token back out to the
            // commit point (PDF p.309); OliviaDB gives AD.
            "ROLS" => {
                let token: Vec<u8> = match args.get(1) {
                    Some(t) => t.iter().take(4).copied().collect(),
                    None => return Ok(Status::AD),
                };
                let Some(at) = self.savepoints.iter().rposition(|s| s.token == token) else { return Ok(Status::RA) };
                self.savepoints.truncate(at + 1);
                let sp = &self.savepoints[at];
                for (t, w) in self.txns.iter_mut().zip(sp.writes.clone()) {
                    t.restore(w);
                }
                let data = sp.data.clone();
                let gsam = sp.gsam.clone();
                self.set_gsam_output(&gsam);
                if let Some(io) = args.first_mut() {
                    let n = data.len().min(io.len());
                    io[..n].copy_from_slice(&data[..n]);
                    self.set_io_used(n);
                }
                self.reset_positions();
                Ok(Status::OK)
            }
            // SYNC commits and cancels position (Application Programming APIs, SC19-3647-04,
            // "SYNC call", PDF p.90; Application Programming, SC19-3646-04, "Current position
            // after successful calls", PDF p.279). A batch program's SYNC gets XD: "IMS also
            // returns XD when a batch program issues a SYNC call" (Messages and Codes, Volume 4,
            // IMS 15.5, "DL/I status codes", XD, p.173); the
            // call is valid in non-message-driven BMPs (Application Programming APIs, IMS 15.5,
            // "SYNC call", Restrictions, p.72). Online regions other than BMPs keep committing.
            "SYNC" if !sys.online && !self.bmp => Ok(Status(*b"XD")),
            "SYNC" => {
                self.commit_all(sys)?;
                self.release_after_commit(sys);
                self.savepoints.clear();
                self.reset_positions();
                self.fp_since_sync = false;
                Ok(if std::mem::take(&mut self.overflow) { Status::FA } else { Status::OK })
            }
            // INIT STATUS GROUPA turns on BA for unavailable data; GROUPB also BC for
            // deadlocks (Application Programming APIs, SC19-3647-04, "INIT call", PDF p.63-65).
            "INIT" => {
                let Some(io) = args.first() else { return Ok(Status::AJ) };
                let ll = self.ll(io).min(io.len());
                let text = self.rt.charset.decode(&io[4.min(ll)..ll]);
                let t = String::from_utf8_lossy(&text);
                if t.contains("GROUPB") {
                    self.status_groupb = true;
                    self.status_groupa = true;
                    sys.locks().set_groupb(self.id);
                }
                if t.contains("GROUPA") {
                    self.status_groupa = true;
                }
                // INIT DBQUERY: a status in each DB PCB (NA when a database it reads is
                // unavailable, else blank) and the database organization in its segment-name
                // field (Application Programming APIs, IMS 15.5, "INIT call", "Determining
                // database availability: INIT DBQUERY", p.42-43). The masks are the host's:
                // the statuses wait in [`Program::take_mask_updates`].
                if t.contains("DBQUERY") {
                    self.dbquery(sys);
                }
                // INIT VERSION asks for a database version: BF, "database versioning is not
                // enabled in the IMS system" (Messages and Codes, Volume 4, IMS 15.5, "DL/I status
                // codes", BF, p.147-148): OliviaDB has no database versioning. RSA12 (GSAM's
                // 12-byte record search argument) is what OliviaDB's GSAM uses already. Any other
                // text is an invalid I/O area: AJ (Application Programming APIs, IMS 15.5, "INIT
                // call", Usage, p.42).
                if !(t.contains("GROUPA") || t.contains("GROUPB") || t.contains("DBQUERY")) {
                    if t.contains("VERSION") {
                        self.last_error = Some("INIT VERSION: OliviaDB has no database versioning".into());
                        return Ok(Status(*b"BF"));
                    }
                    if !t.contains("RSA12") {
                        return Ok(Status::AJ);
                    }
                }
                Ok(Status::OK)
            }
            "LOG" => {
                let Some(io) = args.first() else { return Ok(Status::AJ) };
                let ll = self.ll(io);
                if ll < 5 || ll > io.len() {
                    return Ok(Status::AJ);
                }
                Ok(Status::OK)
            }
            "DEQ" => {
                // No I/O area: AB, "an I/O area is required ... AB only applies to full-function
                // DEQ calls" (Messages and Codes, Volume 4, IMS 15.5, "DL/I status codes", AB,
                // p.137).
                let Some(io) = args.first().filter(|a| !a.is_empty()) else { return Ok(Status::AB) };
                // The class is the first byte of the I/O area; an invalid one gets GL
                // (Messages and Codes, Volume 4, GC19-4243-03, "GL", PDF p.147). The manual
                // names B-J as the valid classes; OliviaDB also accepts A and 1-9 with a blank
                // status (its choice: A-J and 1-9).
                let c = io.first().map(|&b| self.rt.charset.decode_byte(b)).unwrap_or(0);
                // A program that honours Q releases the class's reservations; its classes
                // are A to J ("DEQ call", i/o area: "a letter (A-J), which represents the
                // lock class of the locks to be released"). A batch program, which reserves
                // nothing, keeps the statuses it had.
                if self.honours_q(sys) {
                    return Ok(if (b'A'..=b'J').contains(&c) {
                        sys.locks().dequeue(self.id, 1 << (c - b'A'));
                        Status::OK
                    } else {
                        Status::GL
                    });
                }
                if (b'A'..=b'J').contains(&c) || (b'1'..=b'9').contains(&c) { Ok(Status::OK) } else { Ok(Status::GL) }
            }
            // INQY through the PCB interface is rejected with AD: it exists only with the AIB
            // ([`Program::inquire`]; Application Programming APIs, IMS 15.5, "INQY call",
            // Restrictions, p.48).
            "INQY" => Ok(Status::AD),
            "GSCD" | "GUR" => Ok(self.unserved_call(f)),
            // Any other function on the I/O PCB: AD (Messages and Codes, Volume 4,
            // GC19-4243-03, "AD", PDF p.131).
            _ => Ok(Status::AD),
        }
    }
}

/// Key feedback of a GSAM PCB: the record search argument area (Application Programming,
/// SC19-3646-04, "PCB masks for GSAM databases", Table 45, PDF p.328-329).
const GSAM_KFB: usize = 12;

/// A GSAM PCB's data set: records are numbered from 0 in the data set's namespace.
#[derive(Debug, Clone)]
struct Gsam {
    /// The data set's namespace (`None`: a dummy DD).
    ns: Option<u16>,
    /// Opened for output (ISRT appends).
    output: bool,
    /// Input: the next record to read. Output: the next record number to write.
    next: u64,
    /// Output: the data set has been opened (emptied) by this program.
    started: bool,
    /// Output: the records written at the last commit point.
    committed: u64,
    /// Record length: fixed-length records; the maximum for variable- and undefined-length.
    record: usize,
    /// The record format: `F` fixed, `V` variable (V, VB), `U` undefined (DATASET RECFM=).
    form: u8,
}

/// A GSAM PCB mask: DBD name, status, PROCOPT, the fixed area (OliviaDB's
/// layout: level X'0000', "GSAM" in the segment-name field, key feedback length 12) and a
/// zero key feedback area. Key feedback length 12: Application Programming, SC19-3646-04,
/// "PCB masks for GSAM databases", Table 45, PDF p.328-329; "GSAM" in the segment name:
/// "Specifying the DB PCB mask", Table 35 note 6, PDF p.248. The manual differs on the
/// key feedback area: after a retrieval it holds the record's RSA (PDF p.329).
/// The database organization a DB PCB's segment-name field holds when the program is
/// scheduled, by the names of Application Programming APIs, SC19-3647-04, "INIT call"
/// (INIT DBQUERY, PDF p.63): DEDB, MSDB, GSAM, HDAM, PHDAM, HIDAM, PHIDAM, HISAM, HSAM,
/// INDEX, SHSAM, SHISAM. The manuals name none for a logical database or a partitioned
/// secondary index: the field stays blank there (OliviaDB's choice).
fn schedule_type(a: &Access) -> Option<&'static str> {
    Some(match a {
        Access::Dedb => "DEDB",
        Access::Msdb => "MSDB",
        Access::Gsam => "GSAM",
        Access::Hdam => "HDAM",
        Access::Phdam => "PHDAM",
        Access::Hidam => "HIDAM",
        Access::Phidam => "PHIDAM",
        Access::Hisam => "HISAM",
        Access::Hsam => "HSAM",
        Access::Index => "INDEX",
        Access::Shsam => "SHSAM",
        Access::Shisam => "SHISAM",
        Access::Psindex | Access::Logical | Access::Other(_) => return None,
    })
}

fn gsam_mask(rt: Runtime, mem: &mut [u8], dbd: &str, procopt: &str, st: Status) {
    let cs = rt.charset;
    let text = |s: &str, n: usize| -> Vec<u8> { cs.encode(format!("{s:<n$}").as_bytes()) };
    let n = mem.len().min(DB_MASK_FIXED + GSAM_KFB);
    let mut m = [0u8; DB_MASK_FIXED + GSAM_KFB];
    m[0..8].copy_from_slice(&text(dbd, 8)[..8]);
    m[10..12].copy_from_slice(&if st == Status::OK { text("  ", 2) } else { st.0.iter().map(|&c| cs.encode(&[c])[0]).collect() });
    m[12..16].copy_from_slice(&text(procopt, 4)[..4]);
    m[20..28].copy_from_slice(&text("GSAM", 8)[..8]);
    m[28..32].copy_from_slice(&rt.fullword(GSAM_KFB as i32));
    mem[..n].copy_from_slice(&m[..n]);
}

impl Program {
    /// GSAM calls (from the GSAM sections of the DL/I application programming manuals):
    /// GN reads the next record (GB at the end, after which reading starts again from the
    /// first record), GU with a record search argument positions (an RSA of zeros means
    /// the first record), ISRT appends to an output data set, CLSE closes (the next GN
    /// reads the first record again).
    fn gsam_call(&mut self, sys: &mut System, func: &[u8], i: usize, mem: &mut [u8], io: &mut [u8], ssas: &[&[u8]]) -> Status {
        let f = String::from_utf8_lossy(func).trim_end().to_string();
        let def_dbd = self.pcbs[i].def.dbd.clone();
        let procopt = self.pcbs[i].def.procopt.clone();
        let rt = self.rt;
        // The undefined-length records area: the fullword after the 8-byte key feedback area
        // (Application Programming, IMS 15.5, "GSAM DB PCB mask", Table 45 notes 7 and 10,
        // p.284-285).
        let ulen_at = DB_MASK_FIXED + 8;
        let ulen = mem.get(ulen_at..ulen_at + 4).map_or(0, |b| rt.read_fullword(b));
        let mut got_len = None;
        let st = match self.gsam_dispatch(sys, &f, i, io, ssas, ulen, &mut got_len) {
            Ok(s) => s,
            Err(e) => {
                self.last_error = Some(e.to_string());
                Status::AO
            }
        };
        gsam_mask(rt, mem, &def_dbd, &procopt, st);
        if let (Some(n), Some(dst)) = (got_len, mem.get_mut(ulen_at..ulen_at + 4)) {
            dst.copy_from_slice(&rt.fullword(n as i32));
        }
        st
    }

    /// GSAM record formats (Application Programming, IMS 15.5, "GSAM record formats", p.287):
    /// fixed-length records are the I/O area's first RECORD= bytes; a variable-length record
    /// starts with its length in 2 bytes, which the data set record does not hold (OliviaDB
    /// keeps the data after it, as a host's RDW data set has it); an undefined-length record is
    /// its data, and its length travels in the PCB's undefined-length records area (`ulen` in,
    /// `got_len` out). A variable-length record longer than RECORD= allows gets AF on a get
    /// call ("GSAM detected a BSAM variable-length record with an invalid format", same manual,
    /// "GSAM status codes", p.288). An ISRT whose length field (V) or area (U) is outside the
    /// format's bounds (V: 3 up to RECORD=; U: 12 up to RECORD=, "greater than 11 bytes", p.287)
    /// gets AO and nothing is written (OliviaDB's choice: the manual names no status for it).
    #[allow(clippy::too_many_arguments)]
    fn gsam_dispatch(&mut self, sys: &mut System, f: &str, i: usize, io: &mut [u8], ssas: &[&[u8]], ulen: i32, got_len: &mut Option<usize>) -> Result<Status> {
        let g = self.pcbs[i].gsam.clone().expect("GSAM PCB");
        let blank = self.rt.charset.encode(b" ")[0];
        match f {
            "GN" | "GHN" | "GU" | "GHU" if !g.output => {
                let mut next = g.next;
                if f.ends_with('U') {
                    // A GU needs a record search argument, else AH (Messages and Codes,
                    // Volume 4, GC19-4243-03, "AH", PDF p.132). A fullword 1 followed by
                    // zeros resets to the start (Application Programming, SC19-3646-04,
                    // "Resetting the position in a GSAM Database", PDF p.331); so does an
                    // RSA of zeros (OliviaDB's choice). Any other RSA is OliviaDB's own:
                    // the 1-based record number, big-endian (IMS's RSA holds a disk
                    // address, which OliviaDB's data sets do not have).
                    let Some(rsa) = ssas.first().map(|s| &s[..s.len().min(8)]) else { return Ok(Status::AH) };
                    let mut b = [0u8; 8];
                    b[8 - rsa.len()..].copy_from_slice(rsa);
                    let reset = rsa.len() >= 4 && self.rt.read_fullword(&rsa[..4]) == 1 && rsa[4..].iter().all(|&x| x == 0);
                    next = if reset { 0 } else { u64::from_be_bytes(b).saturating_sub(1) };
                }
                let rec = match g.ns {
                    Some(ns) => self.txns[0].get(sys.db_at(0), &crate::dataset::record_key(ns, next))?,
                    None => None,
                };
                let gs = self.pcbs[i].gsam.as_mut().unwrap();
                match rec {
                    Some(r) if g.form == b'V' && r.len() + 2 > g.record => Ok(Status::AF),
                    Some(r) if g.form == b'V' => {
                        let ll = (r.len() + 2) as u16;
                        let llb = if self.rt.big_endian { ll.to_be_bytes() } else { ll.to_le_bytes() };
                        let full: Vec<u8> = llb.iter().copied().chain(r.iter().copied()).collect();
                        let n = full.len().min(io.len());
                        io[..n].copy_from_slice(&full[..n]);
                        self.io_used.fetch_max(n, std::sync::atomic::Ordering::Relaxed);
                        gs.next = next + 1;
                        Ok(Status::OK)
                    }
                    Some(r) => {
                        let n = r.len().min(io.len());
                        io[..n].copy_from_slice(&r[..n]);
                        self.io_used.fetch_max(n, std::sync::atomic::Ordering::Relaxed);
                        if g.form == b'U' {
                            *got_len = Some(r.len());
                        }
                        gs.next = next + 1;
                        Ok(Status::OK)
                    }
                    None => {
                        gs.next = 0;
                        Ok(Status::GB)
                    }
                }
            }
            "ISRT" if g.output => {
                let Some(ns) = g.ns else { return Ok(Status::OK) };
                if !g.started {
                    // Opening for output writes the data set from the beginning.
                    let pre = ns.to_be_bytes();
                    let mut it = self.txns[0].iter(sys.db_at(0));
                    it.seek(&pre)?;
                    let mut old = vec![];
                    while it.valid() && it.key().starts_with(&pre) {
                        old.push(it.key().to_vec());
                        it.next()?;
                    }
                    drop(it);
                    for k in old {
                        self.txns[0].delete(&k);
                    }
                }
                let rec = match g.form {
                    b'V' => {
                        let ll = if io.len() < 2 {
                            0
                        } else if self.rt.big_endian {
                            u16::from_be_bytes([io[0], io[1]])
                        } else {
                            u16::from_le_bytes([io[0], io[1]])
                        } as usize;
                        if ll < 3 || ll > g.record || ll > io.len() {
                            self.last_error = Some(format!("GSAM ISRT: record length field {ll} outside 3..={}", g.record));
                            return Ok(Status::AO);
                        }
                        io[2..ll].to_vec()
                    }
                    b'U' => {
                        let n = ulen.max(0) as usize;
                        if n < 12 || n > g.record || n > io.len() {
                            self.last_error = Some(format!("GSAM ISRT: undefined-length record of {n} bytes outside 12..={}", g.record));
                            return Ok(Status::AO);
                        }
                        io[..n].to_vec()
                    }
                    _ => {
                        let mut rec = io[..g.record.min(io.len())].to_vec();
                        rec.resize(g.record, blank);
                        rec
                    }
                };
                self.txns[0].put(&crate::dataset::record_key(ns, g.next), &rec);
                let gs = self.pcbs[i].gsam.as_mut().unwrap();
                gs.started = true;
                gs.next += 1;
                Ok(Status::OK)
            }
            "CLSE" => {
                let gs = self.pcbs[i].gsam.as_mut().unwrap();
                if !gs.output {
                    gs.next = 0;
                }
                Ok(Status::OK)
            }
            "OPEN" => Ok(Status::OK),
            _ => Ok(Status::AD),
        }
    }
}

// ---- updates through a logical database ---------------------------------------------

/// A parent-to-child entry: (store index, entry key, logical child key).
type LcxRef = (usize, Vec<u8>, Vec<u8>);

/// A write through a logical database: (store of the view, key, old data, new data).
type LogWrite = (usize, Vec<u8>, Vec<u8>, Vec<u8>);

impl Program {
    /// REPL through a logical database: each held segment's parts go to their physical
    /// segments; a concatenated segment's destination parent changes only where the
    /// logical child's replace rule allows it (P: RX), keys and concatenated keys must
    /// not change (DA) (Database Administration, SC19-3652-04, "Replace rules", PDF
    /// p.295-296, "Replace rule status codes", PDF p.296; Messages and Codes, Volume 4,
    /// GC19-4243-03, "RX", PDF p.153).
    fn log_repl(&mut self, sys: &mut System, i: usize, ls: Arc<crate::logical::LogSpace>, held: Vec<HeldSeg>, skip: &[usize], io: &[u8]) -> Result<Status> {
        use crate::logical::LKind;
        let dx = ls.store().db_ix;
        let mut writes: Vec<LogWrite> = vec![];
        for h in &held {
            if skip.contains(&h.vt) {
                continue;
            }
            let Some(node) = ls.node(Rd::new(&self.txns, sys, dx), &h.key)? else { return Ok(Status::DJ) };
            let user = io.get(h.io_off..(h.io_off + h.io_len).min(io.len())).unwrap_or(&[]);
            let fit = |d: &[u8], n: usize| -> Vec<u8> {
                let mut v = d[..d.len().min(n)].to_vec();
                v.resize(n, b' ');
                v
            };
            // A key is read in the store of the view's database it belongs to (namespace
            // numbers are per store, so the key alone does not name it).
            let txns = &self.txns;
            let get = |stx: usize, k: &[u8]| -> Result<Vec<u8>> {
                let st = &ls.stores[stx];
                Ok(crate::logical::get_any(&txns[st.db_ix], sys.db_at(st.db_ix), st, k)?.unwrap_or_default())
            };
            let dp_part = |stx: usize, seg: usize, dpk: &[u8], new: &[u8], rule: u8, writes: &mut Vec<LogWrite>| -> Result<Option<Status>> {
                let st = &ls.stores[stx];
                let old = get(stx, dpk)?;
                let new = fit(new, old.len());
                if new == old {
                    return Ok(None);
                }
                if st.key_of(seg, &old) != st.key_of(seg, &new) {
                    return Ok(Some(Status::DA));
                }
                match rule {
                    // Replace rule P: only through the physical path (Database
                    // Administration, SC19-3652-04, "Replace rules", PDF p.296).
                    b'P' => return Ok(Some(Status::RX)),
                    // Replace rule L: nothing replaced, blank status (Database
                    // Administration, SC19-3652-04, "Replace rules", PDF p.296).
                    b'L' => {}
                    _ => writes.push((stx, dpk.to_vec(), old, new)),
                }
                Ok(None)
            };
            match &ls.segs[h.vt].kind {
                LKind::Phys { st, seg } => {
                    let store = &ls.stores[*st];
                    let old = get(*st, &node.phys)?;
                    let new = fit(user, old.len());
                    if store.key_of(*seg, &old) != store.key_of(*seg, &new) {
                        self.pcbs[i].hold = Some(held);
                        return Ok(Status::DA);
                    }
                    writes.push((*st, node.phys.clone(), old, new));
                }
                LKind::Real { st, lc, dst, dp, dp_key_only } => {
                    let store = &ls.stores[*st];
                    let link = store.lc_links[*lc].clone().unwrap();
                    let old = get(*st, &node.phys)?;
                    let mut new = fit(user, old.len());
                    // A changed logical parent key in the child is ignored (blank
                    // status, the child keeps its logical parent).
                    new[..link.lpck_len].copy_from_slice(&old[..link.lpck_len]);
                    if store.key_of(*lc, &old) != store.key_of(*lc, &new) {
                        self.pcbs[i].hold = Some(held);
                        return Ok(Status::DA);
                    }
                    writes.push((*st, node.phys.clone(), old.clone(), new));
                    if !dp_key_only {
                        let rule = ls.stores[*dst].dbd.segments[*dp].lrules[2];
                        if let Some(stt) = dp_part(*dst, *dp, node.dp.as_ref().unwrap(), user.get(old.len()..).unwrap_or(&[]), rule, &mut writes)? {
                            self.pcbs[i].hold = Some(held);
                            return Ok(stt);
                        }
                    }
                }
                LKind::Virt { st, lc, lpck_len, dp, dp_key_only, vbytes, .. } => {
                    let store = &ls.stores[*st];
                    let old = get(*st, &node.phys)?;
                    let ppck = vbytes - (old.len() - lpck_len);
                    let shown = fit(user, *vbytes);
                    // A changed concatenated key of the destination parent: DA (Database
                    // Administration, SC19-3652-04, "Replace rule status codes", PDF p.296).
                    if shown[..ppck] != node.data[..ppck] {
                        self.pcbs[i].hold = Some(held);
                        return Ok(Status::DA);
                    }
                    let mut new = old[..*lpck_len].to_vec();
                    new.extend_from_slice(&shown[ppck..]);
                    if store.key_of(*lc, &old) != store.key_of(*lc, &new) {
                        self.pcbs[i].hold = Some(held);
                        return Ok(Status::DA);
                    }
                    // The logical child reached through its logical path: its own replace
                    // rule (Database Administration, SC19-3652-04, "Replace rules", PDF
                    // p.295-296).
                    if new != old {
                        match store.dbd.segments[*lc].lrules[2] {
                            b'P' => {
                                self.pcbs[i].hold = Some(held);
                                return Ok(Status::RX);
                            }
                            b'L' => {}
                            _ => writes.push((*st, node.phys.clone(), old, new)),
                        }
                    }
                    if !dp_key_only {
                        let rule = store.dbd.segments[*dp].lrules[2];
                        if let Some(stt) = dp_part(*st, *dp, node.dp.as_ref().unwrap(), user.get(*vbytes..).unwrap_or(&[]), rule, &mut writes)? {
                            self.pcbs[i].hold = Some(held);
                            return Ok(stt);
                        }
                    }
                }
            }
        }
        if writes.iter().any(|(_, _, o, n)| o != n)
            && let Err(st) = self.lock(sys, i, &held[0].key, LockMode::Exclusive)
        {
            self.pcbs[i].hold = Some(held);
            return Ok(st);
        }
        // The pairs of physically paired logical children that change, in other records.
        let pairs: Vec<(Arc<Store>, Vec<u8>)> = writes
            .iter()
            .filter(|(_, _, o, n)| o != n)
            .filter_map(|(stx, k, _, new)| Self::pair_of(sys, &ls.stores[*stx], k, new).map(|(s, k, _)| (s, k)))
            .collect();
        if !pairs.is_empty()
            && let Err(st) = self.lock_segments(sys, i, &pairs, LockMode::Exclusive)
        {
            self.pcbs[i].hold = Some(held);
            return Ok(st);
        }
        for (stx, k, old, new) in writes {
            if old == new {
                continue;
            }
            let store = ls.stores[stx].clone();
            let sx = store.db_ix;
            if self.txns[sx].get(sys.db_at(sx), &k)?.is_none()
                && let Some(g) = store.ghost_key(&k)
            {
                // Deleted from its physical path and reached through a relationship.
                self.txns[sx].put(&g, &new);
                continue;
            }
            self.txns[sx].put(&k, &new);
            self.maintain(sys, &store, &k, Some(&old), Some(&new))?;
            self.sync_pair(sys, &store, &k, &new)?;
        }
        self.pcbs[i].hold = Some(held);
        Ok(Status::OK)
    }

    /// Physical pairing: the paired logical child gets the same intersection data (Database
    /// Administration, SC19-3652-04, "Bidirectional physically paired logical relationship",
    /// PDF p.254-255).
    fn sync_pair(&mut self, sys: &mut System, store: &Arc<Store>, key: &[u8], data: &[u8]) -> Result<()> {
        let Some((lst, pk, pd)) = Self::pair_of(sys, store, key, data) else { return Ok(()) };
        // The pair is in the logical parent's database, possibly another store.
        let px = lst.db_ix;
        if let Some(old) = self.txns[px].get(sys.db_at(px), &pk)?
            && old != pd
        {
            self.txns[px].put(&pk, &pd);
            self.maintain(sys, &lst, &pk, Some(&old), Some(&pd))?;
        }
        Ok(())
    }

    /// The physically paired logical child of the logical child at `key` with data `data`:
    /// its store, key and data (the concatenated key of this child's physical parent, then
    /// the intersection data). None for any other segment.
    fn pair_of(sys: &System, store: &Arc<Store>, key: &[u8], data: &[u8]) -> Option<(Arc<Store>, Vec<u8>, Vec<u8>)> {
        let mut comps = vec![];
        if !store.split(key, &mut comps) || comps.len() < 2 {
            return None;
        }
        let seg = comps.last().unwrap().ty;
        let l = store.lc_links[seg].clone()?;
        let Some(crate::store::Pair::Physical { seg: pseg }) = l.pair else { return None };
        let lst = sys.opened(&l.lp_dbd)?;
        let lp = data.get(..l.lpck_len).and_then(|ck| sys.lp_key(&l.lp_dbd, &l.lp_seg, ck))?;
        let parent = &key[..comps[comps.len() - 2].end];
        let mut pd = store.ckey_of(parent);
        pd.extend_from_slice(data.get(l.lpck_len..).unwrap_or(&[]));
        pd.resize(lst.dbd.segments[pseg].bytes.max(pd.len()), b' ');
        pd.truncate(lst.dbd.segments[pseg].bytes);
        let pk = lst.key_prefix(&lp, pseg, lst.key_of(pseg, &pd)).ok()?;
        Some((lst, pk, pd))
    }

    /// ISRT through a logical database (or a physical one seen with its virtual logical
    /// children) under view key `parent` (the view prefix for a root). A concatenated
    /// segment inserts its logical child; the destination parent follows its insert rule
    /// (IMS Version 15 Database Administration, "Insert rules"): P, it must exist (IX);
    /// L, it is inserted from the I/O area when missing; V, inserted when missing and
    /// replaced from the I/O area when present.
    #[allow(clippy::too_many_arguments)]
    fn log_isrt(
        &mut self,
        sys: &mut System,
        i: usize,
        mask: &mut DbMask,
        ls: Arc<crate::logical::LogSpace>,
        parent: &[u8],
        vt: usize,
        io: &[u8],
        load: bool,
    ) -> Result<Status> {
        use crate::logical::LKind;
        let dx = ls.store().db_ix;
        let root = parent.len() <= crate::store::NS_LEN;
        let node = if root {
            None
        } else {
            match ls.node(Rd::new(&self.txns, sys, dx), parent)? {
                Some(n) => Some(n),
                // The parent does not exist: GE (Database Administration, SC19-3652-04,
                // "Status codes that can be issued after an ISRT call", PDF p.293).
                None => {
                    self.report_type(i, mask, vt);
                    return Ok(Status::GE);
                }
            }
        };
        let fit = |d: &[u8], n: usize| -> Vec<u8> {
            let mut v = d[..d.len().min(n)].to_vec();
            v.resize(n, b' ');
            v
        };
        let seg = ls.segs[vt].clone();
        let anchor = |st: &Store| -> Vec<u8> {
            match &node {
                None => st.prefix().to_vec(),
                Some(n) if seg.under_dp => n.dp.clone().unwrap_or_else(|| n.phys.clone()),
                Some(n) => n.phys.clone(),
            }
        };
        // (store, physical parent, physical segment, data) of the stored segment, and the
        // data as the program sees it (for the key of a virtual logical child).
        let (stx, pparent, pseg, pdata, vdata): (usize, Vec<u8>, usize, Vec<u8>, Vec<u8>) = match &seg.kind {
            LKind::Phys { st, seg: ps } => {
                let store = &ls.stores[*st];
                (*st, anchor(store), *ps, io.to_vec(), vec![])
            }
            LKind::Real { st, lc, dst, dp, dp_key_only } => {
                let store = ls.stores[*st].clone();
                let link = store.lc_links[*lc].clone().unwrap();
                let lcb = store.dbd.segments[*lc].bytes;
                let lcdata = fit(io, lcb);
                if !load {
                    let dpb = ls.stores[*dst].dbd.segments[*dp].bytes;
                    let dpdata = (!dp_key_only).then(|| fit(io.get(lcb..).unwrap_or(&[]), dpb));
                    let pk = anchor(&store);
                    let attempt = store.key_prefix(&pk, *lc, store.key_of(*lc, &lcdata)).unwrap_or_default();
                    // The logical child exists already: II (Database Administration,
                    // SC19-3652-04, "Status codes that can be issued after an ISRT call", PDF
                    // p.293; Messages and Codes, Volume 4, GC19-4243-03, "II", PDF p.148).
                    if self.txns[store.db_ix].get(sys.db_at(store.db_ix), &attempt)?.is_some() {
                        if sys.db_at(store.db_ix).is_poisoned() {
                            self.last_error = Some(oliviadb_core::Error::Poisoned.to_string());
                            return Ok(Status::AO);
                        }
                        if let Err(st) = self.lock_segments(sys, i, &[(store.clone(), attempt.clone())], LockMode::Share) {
                            return Ok(st);
                        }
                        let vk = ls.attempt_vkey(parent, vt, &attempt, &[]);
                        self.report_key(i, mask, &vk);
                        self.ii_position(i, vk, parent);
                        return Ok(Status::II);
                    }
                    if let Err(st) = self.dest_parent(sys, i, mask, &ls.stores[*dst].clone(), *dp, &lcdata[..link.lpck_len], dpdata.as_deref())? {
                        let vk = ls.attempt_vkey(parent, vt, &attempt, &[]);
                        self.report_key(i, mask, &vk);
                        if st == Status::IX {
                            self.ix_position(i, &vk);
                        }
                        return Ok(st);
                    }
                }
                (*st, anchor(&store), *lc, lcdata, vec![])
            }
            LKind::Virt { st, lc, lpck_len, dp, dp_key_only, vbytes, .. } => {
                let rstore = ls.stores[*st].clone();
                if node.is_none() {
                    self.report_type(i, mask, vt);
                    return Ok(Status::AM);
                }
                // The logical parent: the parent node's segment or destination parent.
                let lpst = ls.stores[ls.node_store(seg.parent.unwrap_or(0), seg.under_dp)].clone();
                let lpck = lpst.ckey_of(&anchor(&lpst));
                let lcb = rstore.dbd.segments[*lc].bytes;
                let ppck = vbytes.saturating_sub(lcb - lpck_len);
                let shown = fit(io, *vbytes);
                let dpb = rstore.dbd.segments[*dp].bytes;
                let dpdata = (!dp_key_only).then(|| fit(io.get(*vbytes..).unwrap_or(&[]), dpb));
                let mut real = lpck.clone();
                real.extend_from_slice(&shown[ppck..]);
                let pp = rstore.key_from_ckey(*dp, &shown[..ppck]).unwrap_or_default();
                let attempt = rstore.key_prefix(&pp, *lc, rstore.key_of(*lc, &real)).unwrap_or_default();
                // The logical child exists already: II (Database Administration,
                // SC19-3652-04, "Status codes that can be issued after an ISRT call", PDF p.293).
                if !attempt.is_empty() && self.txns[rstore.db_ix].get(sys.db_at(rstore.db_ix), &attempt)?.is_some() {
                    if !load && sys.db_at(rstore.db_ix).is_poisoned() {
                        self.last_error = Some(oliviadb_core::Error::Poisoned.to_string());
                        return Ok(Status::AO);
                    }
                    if !load && let Err(st) = self.lock_segments(sys, i, &[(rstore.clone(), attempt.clone())], LockMode::Share) {
                        return Ok(st);
                    }
                    let vk = ls.attempt_vkey(parent, vt, &attempt, &shown);
                    self.report_key(i, mask, &vk);
                    self.ii_position(i, vk, parent);
                    return Ok(Status::II);
                }
                if let Err(st) = self.dest_parent(sys, i, mask, &rstore, *dp, &shown[..ppck], dpdata.as_deref())? {
                    let vk = ls.attempt_vkey(parent, vt, &attempt, &shown);
                    self.report_key(i, mask, &vk);
                    if st == Status::IX {
                        self.ix_position(i, &vk);
                    }
                    return Ok(st);
                }
                (*st, pp, *lc, real, shown)
            }
        };
        let store = ls.stores[stx].clone();
        let full = match self.insert_one(sys, i, mask, &store, &pparent, pseg, &pdata, load, None)? {
            Ok((full, _)) => full,
            Err(st) => {
                let at = self.ix_at.take();
                let attempt = store.key_prefix(&pparent, pseg, store.key_of(pseg, &pdata)).unwrap_or_default();
                let vk = ls.attempt_vkey(parent, vt, &attempt, &vdata);
                self.report_key(i, mask, &vk);
                if st == Status::IX && at.is_some() {
                    self.ix_position(i, &vk);
                } else if st == Status::II {
                    self.ii_position(i, vk, parent);
                }
                return Ok(st);
            }
        };
        let rootk = if root { full.clone() } else { ls.record_key(Rd::new(&self.txns, sys, dx), parent)?.unwrap_or_default() };
        let under = if root { vec![] } else { parent.to_vec() };
        let vk = ls.vkey_of(Rd::new(&self.txns, sys, dx), &rootk, &full, &under)?.unwrap_or_else(|| ls.attempt_vkey(parent, vt, &full, &vdata));
        self.report_key(i, mask, &vk);
        let p = &mut self.pcbs[i];
        p.cur = Some(vk.clone());
        p.resume = Resume::From(key_successor(&vk));
        if load {
            self.pending += 1;
            if self.pending >= LOAD_COMMIT_EVERY {
                self.pending = 0;
                self.txns[dx].commit(sys.db_mut(dx))?;
            }
        }
        Ok(Status::OK)
    }

    /// The destination parent of a logical child being inserted through a logical path:
    /// `ckey` its concatenated key, `data` the destination parent part of the I/O area
    /// (none when the program is only KEY sensitive to it).
    #[allow(clippy::too_many_arguments)]
    fn dest_parent(
        &mut self,
        sys: &mut System,
        i: usize,
        mask: &mut DbMask,
        dstore: &Arc<Store>,
        dp: usize,
        ckey: &[u8],
        data: Option<&[u8]>,
    ) -> Result<std::result::Result<(), Status>> {
        let dx = dstore.db_ix;
        let Ok(key) = dstore.key_from_ckey(dp, ckey) else { return Ok(Err(Status::IX)) };
        let rule = dstore.dbd.segments[dp].lrules[0];
        if let Some(old) = self.txns[dx].get(sys.db_at(dx), &key)? {
            if rule == b'V'
                && let Some(d) = data
            {
                let mut new = d[..d.len().min(old.len())].to_vec();
                new.resize(old.len(), b' ');
                if new != old && dstore.key_of(dp, &new) == dstore.key_of(dp, &old) {
                    self.txns[dx].put(&key, &new);
                    self.maintain(sys, dstore, &key, Some(&old), Some(&new))?;
                }
            }
            return Ok(Ok(()));
        }
        let Some(d) = data else { return Ok(Err(Status::IX)) };
        if rule == b'P' {
            return Ok(Err(Status::IX));
        }
        // The destination parent's key appears twice: in the logical child's concatenated
        // key and in the parent part; they must agree, else IX (Database Administration,
        // SC19-3652-04, "Status codes that can be issued after an ISRT call", PDF p.293;
        // Messages and Codes, Volume 4, GC19-4243-03, "IX", PDF p.148).
        let kl = dstore.dbd.segments[dp].key_len();
        if ckey.len() < kl || dstore.key_of(dp, d) != &ckey[ckey.len() - kl..] {
            return Ok(Err(Status::IX));
        }
        let path = dstore.dbd.path(dp);
        let pk = if path.len() == 1 {
            dstore.prefix().to_vec()
        } else {
            // The destination parent's own parent must exist, else GE (Database
            // Administration, SC19-3652-04, "Status codes that can be issued after an ISRT
            // call", PDF p.293: "The parent of the destination parent or logical child was
            // not found").
            let up = path[path.len() - 2];
            match dstore.key_from_ckey(up, &ckey[..dstore.ckey_len(up)]) {
                Ok(k) if self.txns[dx].get(sys.db_at(dx), &k)?.is_some() => k,
                _ => return Ok(Err(Status::GE)),
            }
        };
        match self.insert_one(sys, i, mask, dstore, &pk, dp, d, false, None)? {
            Ok(_) => Ok(Ok(())),
            Err(st) => Ok(Err(st)),
        }
    }

    /// Physical deletion of the segment at `target` and its dependents, with the logical
    /// relationship rules (IMS Version 15 Database Administration, "Delete rules"): a
    /// logical parent with delete rule P that logical children still point to, or a real
    /// logical child with delete rule P (virtual pairing) not yet deleted through its
    /// logical path, refuses with DX; a physically paired logical child with delete rule
    /// V on both sides takes its pair along; a logical parent with delete rule V that is
    /// no longer in any logical relationship afterwards is deleted too.
    ///
    /// The deletion may reach other database records (the pairs of physically paired
    /// children, logical parents with delete rule V, physical parents with rule B): each
    /// record it changes is locked ("On an INSERT or DELETE call, at least one other segment
    /// is altered and locked", Database Administration, "Locking to provide program
    /// isolation"). When one is held by another program, nothing is deleted and the call
    /// waits (or the program is a deadlock's victim), as any call that needs a lock.
    fn lr_delete(&mut self, sys: &mut System, i: usize, store: &Arc<Store>, target: &[u8]) -> Result<Status> {
        // A database without logical relationships changes nothing outside the target's
        // record, which the caller has locked.
        if store.lc_links.iter().all(Option::is_none) && store.lp_links.iter().all(Vec::is_empty) {
            return self.lr_delete_records(sys, store, target);
        }
        // The unit of work's writes before the deletion (copied: the deletion's changes are
        // found by comparing, and dropped again when a record cannot be locked). The cost is
        // that of the unit of work's buffered writes, for databases in logical relationships.
        let before: Vec<BTreeMap<Vec<u8>, Option<Vec<u8>>>> = self.txns.iter().map(|t| t.writes().clone()).collect();
        let st = self.lr_delete_records(sys, store, target)?;
        if st != Status::OK {
            return Ok(st);
        }
        // The segments the deletion changed, in whichever store and database.
        let mut changed: Vec<(Arc<Store>, Vec<u8>)> = vec![];
        let mut comps = vec![];
        for (x, t) in self.txns.iter().enumerate() {
            for (k, v) in t.writes() {
                if before[x].get(k) == Some(v) {
                    continue;
                }
                if let Some(s) = sys.stores.values().find(|s| s.db_ix == x && s.split(k, &mut comps) && !comps.is_empty()) {
                    changed.push((s.clone(), k.clone()));
                }
            }
        }
        if let Err(st) = self.lock_segments(sys, i, &changed, LockMode::Exclusive) {
            for (t, w) in self.txns.iter_mut().zip(before) {
                t.restore(w);
            }
            return Ok(st);
        }
        Ok(Status::OK)
    }

    fn lr_delete_records(&mut self, sys: &mut System, store: &Arc<Store>, target: &[u8]) -> Result<Status> {
        use crate::store::{LCX_LOGICALLY_DELETED, Pair, lcx_key, lcx_prefix};
        // Every key is read and written in the store of its database: the logical parent,
        // the logical child (with its parent-to-child entries) and their pairs may be in
        // different stores (namespace numbers are per store).
        let subtree = |me: &mut Self, st: &Store, k: &[u8]| -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
            let dx = st.db_ix;
            let mut v = vec![];
            let mut it = me.txns[dx].iter(sys.db_at(dx));
            it.set_upper_bound(prefix_successor(k));
            it.seek(k)?;
            while it.valid() && it.key().starts_with(k) {
                v.push((it.key().to_vec(), it.value().to_vec()));
                it.next()?;
            }
            Ok(v)
        };
        let doomed = subtree(self, store, target)?;
        let mut comps = vec![];
        for (k, d) in &doomed {
            if !store.split(k, &mut comps) || comps.is_empty() {
                continue;
            }
            let seg = comps.last().unwrap().ty;
            if store.dbd.segments[seg].lrules[1] == b'P' {
                for l in &store.lp_links[seg] {
                    let pre = lcx_prefix(l.ns, k).map_err(Error::Invalid)?;
                    let mut it = self.txns[l.ns_ix].iter(sys.db_at(l.ns_ix));
                    it.seek(&pre)?;
                    while it.valid() && it.key().starts_with(&pre) {
                        let child = &it.key()[pre.len()..];
                        let going = l.ns_ix == store.db_ix && doomed.iter().any(|(x, _)| x == child);
                        if it.value() != LCX_LOGICALLY_DELETED && !going {
                            return Ok(Status::DX);
                        }
                        it.next()?;
                    }
                }
                if let Some(l) = &store.lc_links[seg]
                    && matches!(l.pair, Some(Pair::Virtual { .. }))
                    && let Some(lp) = d.get(..l.lpck_len).and_then(|ck| sys.lp_key(&l.lp_dbd, &l.lp_seg, ck))
                    && let Some(v) = self.txns[l.ns_ix].get(sys.db_at(l.ns_ix), &lcx_key(l.ns, &lp, k).map_err(Error::Invalid)?)?
                    && v != LCX_LOGICALLY_DELETED
                {
                    return Ok(Status::DX);
                }
            }
        }
        // What goes: the subtree, the pairs of its paired logical children, and the
        // logical parents (delete rule V) and physical parents (delete rule B) those
        // deletions leave without any relationship. A logical parent with delete rule L
        // or V that logical children still point to, and a virtually paired logical
        // child with delete rule L still reached from its logical parent, are deleted
        // from their physical path only: they stay reachable through the relationship
        // (Database Administration, "Delete rules", "Accessibility of deleted segments").
        let mut work: Vec<(Arc<Store>, Vec<u8>)> = vec![(store.clone(), target.to_vec())];
        let mut candidates: Vec<(Arc<Store>, Vec<u8>)> = vec![];
        while let Some((st, t)) = work.pop() {
            let sx = st.db_ix;
            let gone = subtree(self, &st, &t)?;
            let gone_keys: std::collections::HashSet<Vec<u8>> = gone.iter().map(|(k, _)| k.clone()).collect();
            let mut ghosts: Vec<(Vec<u8>, Vec<u8>)> = vec![];
            let mut keep: Vec<(usize, Vec<u8>, Vec<u8>)> = vec![];
            let mut ld_marks: Vec<(usize, Vec<u8>)> = vec![];
            let mut removed_lcs: Vec<(LcLink, Vec<u8>)> = vec![];
            for (k, d) in &gone {
                if !st.split(k, &mut comps) || comps.is_empty() {
                    continue;
                }
                let seg = comps.last().unwrap().ty;
                let rule = st.dbd.segments[seg].lrules[1];
                // A logical parent whose logical children still exist (in their physical path,
                // or kept aside) stays accessible from them, whatever its delete rule: with
                // rule P they are all logically deleted by now (else DX above), with L and V
                // they are logically deleted here. "Neither physical or logical deletion
                // prevents access to a segment from its physical or logical children" (IMS
                // 15.5 Database Administration, Chapter 17, "Accessibility of deleted
                // segments", p.291-292; "Logical parent delete rules", p.277-278). It is kept
                // aside until no logical child points to it (ghost_release).
                if !st.lp_links[seg].is_empty() {
                    let refs = self.lcx_refs(sys, &st, seg, k)?;
                    let live: Vec<(usize, Vec<u8>)> =
                        refs.into_iter().filter(|(cx, _, c)| !(*cx == sx && gone_keys.contains(c))).map(|(cx, e, _)| (cx, e)).collect();
                    if !live.is_empty()
                        && let Some(g) = st.ghost_key(k)
                    {
                        ghosts.push((g, d.clone()));
                        ld_marks.extend(live);
                    }
                }
                let Some(l) = st.lc_links[seg].clone() else { continue };
                let Some(lp) = d.get(..l.lpck_len).and_then(|ck| sys.lp_key(&l.lp_dbd, &l.lp_seg, ck)) else { continue };
                let Some(lst) = sys.opened(&l.lp_dbd) else { continue };
                let parent = k[..comps[comps.len() - 2].end].to_vec();
                if matches!(l.pair, Some(Pair::Virtual { .. })) && rule == b'L' {
                    let e = lcx_key(l.ns, &lp, k).map_err(Error::Invalid)?;
                    if let Some(v) = self.txns[l.ns_ix].get(sys.db_at(l.ns_ix), &e)?
                        && v != LCX_LOGICALLY_DELETED
                        && let Some(g) = st.ghost_key(k)
                    {
                        // Still reached from its logical parent: kept aside, with its
                        // physical parent when that goes too.
                        ghosts.push((g, d.clone()));
                        keep.push((l.ns_ix, e, v));
                        if gone_keys.contains(&parent)
                            && let (Some(pg), Some(pd)) = (st.ghost_key(&parent), self.txns[sx].get(sys.db_at(sx), &parent)?)
                        {
                            ghosts.push((pg, pd));
                        }
                        continue;
                    }
                }
                if let Some(Pair::Physical { seg: pseg }) = l.pair
                    && st.dbd.segments[seg].lrules[1] == b'V'
                    && lst.dbd.segments[pseg].lrules[1] == b'V'
                {
                    let mut pd = st.ckey_of(&parent);
                    pd.resize(lst.dbd.segments[pseg].bytes.max(pd.len()), b' ');
                    if let Ok(pk) = lst.key_prefix(&lp, pseg, lst.key_of(pseg, &pd))
                        && self.txns[lst.db_ix].get(sys.db_at(lst.db_ix), &pk)?.is_some()
                    {
                        work.push((lst.clone(), pk));
                        // The pair's own logical parent is this child's physical parent.
                        candidates.push((st.clone(), parent.clone()));
                    }
                }
                if !gone_keys.contains(&parent) {
                    candidates.push((st.clone(), parent.clone()));
                }
                candidates.push((lst, lp.clone()));
                removed_lcs.push((l, lp));
            }
            let keys: Vec<Vec<u8>> = gone.iter().map(|(k, _)| k.clone()).collect();
            self.ssp_before_delete(sys, None, &st, &keys)?;
            for (k, d) in gone {
                self.txns[sx].delete(&k);
                self.maintain(sys, &st, &k, Some(&d), None)?;
            }
            for (g, d) in ghosts {
                self.txns[sx].put(&g, &d);
            }
            for (ex, e, v) in keep {
                self.txns[ex].put(&e, &v);
            }
            for (ex, e) in ld_marks {
                self.txns[ex].put(&e, LCX_LOGICALLY_DELETED);
            }
            for (l, lp) in removed_lcs {
                self.ghost_release(sys, &l, &lp)?;
            }
            if work.is_empty() {
                while let Some((cst, ck)) = candidates.pop() {
                    if self.txns[cst.db_ix].get(sys.db_at(cst.db_ix), &ck)?.is_none() || !cst.split(&ck, &mut comps) || comps.is_empty() {
                        continue;
                    }
                    let seg = comps.last().unwrap().ty;
                    let rule = cst.dbd.segments[seg].lrules[1];
                    let applies = match rule {
                        // Logical parents with delete rule V.
                        b'V' => !cst.lp_links[seg].is_empty(),
                        // Physical parents of virtually paired logical children (rule B).
                        b'B' => cst.dbd.segments.iter().enumerate().any(|(c, g)| g.parent == Some(seg) && cst.lc_links[c].is_some()),
                        _ => false,
                    };
                    if applies && !self.involved(sys, &cst, seg, &ck)? {
                        work.push((cst, ck));
                        break;
                    }
                }
            }
        }
        Ok(Status::OK)
    }

    /// The parent-to-child entries of logical parent `lp` (segment `seg` of `st`) whose
    /// logical child still exists (from its physical path or kept aside): (entry key,
    /// child key), with the store index of both (the logical child's store).
    fn lcx_refs(&self, sys: &System, st: &Store, seg: usize, lp: &[u8]) -> Result<Vec<LcxRef>> {
        let mut out = vec![];
        for l in &st.lp_links[seg] {
            let Some(cst) = sys.opened(&l.lc_dbd) else { continue };
            let dx = l.ns_ix;
            let pre = crate::store::lcx_prefix(l.ns, lp).map_err(Error::Invalid)?;
            let mut it = self.txns[dx].iter(sys.db_at(dx));
            it.seek(&pre)?;
            let mut found = vec![];
            while it.valid() && it.key().starts_with(&pre) {
                found.push((it.key().to_vec(), it.key()[pre.len()..].to_vec()));
                it.next()?;
            }
            drop(it);
            for (e, c) in found {
                if crate::logical::get_any(&self.txns[cst.db_ix], sys.db_at(cst.db_ix), &cst, &c)?.is_some() {
                    out.push((dx, e, c));
                }
            }
        }
        Ok(out)
    }

    /// Whether segment `ck` (type `seg` of `cst`) is still in a logical relationship:
    /// logical children point to it, or it has physical children that are logical
    /// children (from the physical path or kept aside).
    fn involved(&self, sys: &System, cst: &Store, seg: usize, ck: &[u8]) -> Result<bool> {
        let dx = cst.db_ix;
        if !self.lcx_refs(sys, cst, seg, ck)?.is_empty() {
            return Ok(true);
        }
        for (c, g) in cst.dbd.segments.iter().enumerate() {
            if g.parent == Some(seg) && cst.lc_links[c].is_some() {
                let pre = cst.type_prefix(ck, c);
                let mut it = self.txns[dx].iter(sys.db_at(dx));
                it.seek(&pre)?;
                if it.valid() && it.key().starts_with(&pre) {
                    return Ok(true);
                }
                if let Some(gp) = cst.ghost_key(&pre) {
                    let mut it = self.txns[dx].iter(sys.db_at(dx));
                    it.seek(&gp)?;
                    if it.valid() && it.key().starts_with(&gp) {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    /// A logical child is gone: its logical parent, if it was kept aside only for the
    /// relationships, goes when no logical child points to it any more.
    fn ghost_release(&mut self, sys: &System, l: &LcLink, lp: &[u8]) -> Result<()> {
        let Some(lst) = sys.opened(&l.lp_dbd) else { return Ok(()) };
        let dx = lst.db_ix;
        let Some(g) = lst.ghost_key(lp) else { return Ok(()) };
        if self.txns[dx].get(sys.db_at(dx), &g)?.is_none() {
            return Ok(());
        }
        let mut c = vec![];
        if !lst.split(lp, &mut c) || c.is_empty() {
            return Ok(());
        }
        let seg = c.last().unwrap().ty;
        if self.lcx_refs(sys, &lst, seg, lp)?.is_empty() {
            self.txns[dx].delete(&g);
        }
        Ok(())
    }

    /// DLET through a logical database: a physical segment is deleted with its physical
    /// dependents; a concatenated segment deletes its logical child (with the child's
    /// dependents), never the destination parent (Database Administration, SC19-3652-04,
    /// "Delete rules summary", The DLET Call, PDF p.325).
    fn log_dlet(&mut self, sys: &mut System, i: usize, ls: Arc<crate::logical::LogSpace>, held: Vec<HeldSeg>, io: &[u8]) -> Result<Status> {
        use crate::logical::LKind;
        let dx = ls.store().db_ix;
        let h = held.last().unwrap().clone();
        let Some(node) = ls.node(Rd::new(&self.txns, sys, dx), &h.key)? else { return Ok(Status::DJ) };
        let user = io.get(h.io_off..(h.io_off + h.io_len).min(io.len())).unwrap_or(&[]);
        let (stx, seg) = match &ls.segs[h.vt].kind {
            LKind::Phys { st, seg } => (*st, *seg),
            LKind::Real { st, lc, .. } | LKind::Virt { st, lc, .. } => (*st, *lc),
        };
        let store = ls.stores[stx].clone();
        // The key in the I/O area must be the held segment's (as the program sees it), else
        // DA (Messages and Codes, Volume 4, GC19-4243-03, "DA", PDF p.141).
        if let Some(f) = ls.vdbd.segments[h.vt].seq_field()
            && user.get(f.start..f.start + f.len) != node.data.get(f.start..f.start + f.len)
        {
            self.pcbs[i].hold = Some(held);
            return Ok(Status::DA);
        }
        let _ = seg;
        if let Err(st) = self.lock(sys, i, &h.key, LockMode::Exclusive) {
            self.pcbs[i].hold = Some(held);
            return Ok(st);
        }
        let target = node.phys.clone();
        let st = if let LKind::Virt { lc, .. } = &ls.segs[h.vt].kind {
            // Through the virtual logical child (from the logical parent): a logical
            // delete; with delete rule V the child goes from both paths (Database
            // Administration, SC19-3652-04, "Delete rules summary", PDF p.325-326).
            let rule = store.dbd.segments[*lc].lrules[1];
            if rule == b'V' {
                self.lr_delete(sys, i, &store, &target)?
            } else {
                // The child, its physical parent and its parent-to-child entry are in the
                // child's store.
                let dx = store.db_ix;
                let link = store.lc_links[*lc].clone().unwrap();
                let live = self.txns[dx].get(sys.db_at(dx), &target)?;
                let ghost = match (&live, store.ghost_key(&target)) {
                    (None, Some(g)) => self.txns[dx].get(sys.db_at(dx), &g)?.map(|d| (g, d)),
                    _ => None,
                };
                let old = live.clone().or_else(|| ghost.as_ref().map(|x| x.1.clone())).unwrap_or_default();
                if let Some(lp) = old.get(..link.lpck_len).and_then(|ck| sys.lp_key(&link.lp_dbd, &link.lp_seg, ck)) {
                    let e = crate::store::lcx_key(link.ns, &lp, &target).map_err(Error::Invalid)?;
                    match ghost {
                        // Deleted from its physical path before: now from both, gone
                        // (Database Administration, SC19-3652-04, "Delete rules summary",
                        // PDF p.325-326).
                        Some((g, _)) => {
                            self.txns[dx].delete(&g);
                            self.txns[dx].delete(&e);
                            self.ghost_release(sys, &link, &lp)?;
                            // Its physical parent with delete rule B goes once it is in no
                            // relationship any more (Database Administration, SC19-3652-04,
                            // "Delete rules summary", PDF p.326).
                            let mut c = vec![];
                            if store.split(&target, &mut c) && c.len() >= 2 {
                                let parent = target[..c[c.len() - 2].end].to_vec();
                                let pseg = c[c.len() - 2].ty;
                                if store.dbd.segments[pseg].lrules[1] == b'B'
                                    && self.txns[dx].get(sys.db_at(dx), &parent)?.is_some()
                                    && !self.involved(sys, &store, pseg, &parent)?
                                {
                                    let st = self.lr_delete(sys, i, &store, &parent)?;
                                    if st != Status::OK {
                                        self.pcbs[i].hold = Some(held);
                                        return Ok(st);
                                    }
                                }
                            }
                        }
                        None => self.txns[dx].put(&e, crate::store::LCX_LOGICALLY_DELETED),
                    }
                }
                Status::OK
            }
        } else {
            self.lr_delete(sys, i, &store, &target)?
        };
        if st != Status::OK {
            self.pcbs[i].hold = Some(held);
            return Ok(st);
        }
        self.pcbs[i].resume = Resume::From(prefix_successor(&h.key).unwrap_or_else(|| key_successor(&h.key)));
        Ok(Status::OK)
    }
}

/// What the extensions ([`crate::ext`]) reach of a program.
impl Program {
    /// Subset pointer codes: the Fast Path extension decides; without it no segment has
    /// subset pointers (they are DEDB's: Application Programming APIs, "DEDB command
    /// codes for DL/I"), so the SSA is invalid (Messages and Codes, Volume 4,
    /// GC19-4243-03, "AJ", PDF p.133).
    fn check_ssp(&mut self, sys: &System, i: usize, mask: &mut DbMask, parsed: &[Ssa]) -> Option<Status> {
        let s = parsed.iter().find(|s| !s.ssp.is_empty())?;
        match sys.fast_path() {
            Some(fp) => fp.check_ssp(&mut crate::ext::Uow { prog: self, sys, i: Some(i) }, mask, parsed),
            None => {
                let v = &self.pcbs[i].vtypes[s.seg];
                mask.level(v.level);
                mask.segname(&v.name);
                Some(Status::AJ)
            }
        }
    }

    fn ssp_after(&mut self, i: usize, sys: &System, parsed: &[Ssa], key: &[u8]) -> Result<()> {
        if !parsed.iter().any(|s| !s.ssp.is_empty()) {
            return Ok(());
        }
        match sys.fast_path() {
            Some(fp) => fp.ssp_after(&mut crate::ext::Uow { prog: self, sys, i: Some(i) }, parsed, key),
            None => Ok(()),
        }
    }

    fn ssp_before_delete(&mut self, sys: &System, i: Option<usize>, store: &Store, doomed: &[Vec<u8>]) -> Result<()> {
        if store.ssp_ns.is_none() {
            return Ok(());
        }
        match sys.fast_path() {
            Some(fp) => fp.ssp_before_delete(&mut crate::ext::Uow { prog: self, sys, i }, store, doomed),
            None => Ok(()),
        }
    }

    pub(crate) fn pcb_store(&self, i: usize) -> Option<Arc<Store>> {
        self.pcbs.get(i)?.space.as_ref()?.store().cloned()
    }

    pub(crate) fn view_type(&self, i: usize, vt: usize) -> &crate::view::VType {
        &self.pcbs[i].vtypes[vt]
    }

    pub(crate) fn may_insert(&self, i: usize) -> bool {
        self.pcbs[i].popt.ins
    }

    pub(crate) fn may_replace(&self, i: usize) -> bool {
        self.pcbs[i].popt.repl
    }

    pub(crate) fn uow_get(&self, sys: &System, dx: usize, key: &[u8]) -> Result<Option<Vec<u8>>> {
        Ok(self.txns[dx].get(sys.db_at(dx), key)?)
    }

    pub(crate) fn uow_put(&mut self, dx: usize, key: &[u8], value: &[u8]) {
        self.txns[dx].put(key, value)
    }

    pub(crate) fn uow_delete(&mut self, dx: usize, key: &[u8]) {
        self.txns[dx].delete(key)
    }

    pub(crate) fn uow_seek(&self, sys: &System, dx: usize, from: &[u8]) -> Result<Option<Vec<u8>>> {
        let mut it = self.txns[dx].iter(sys.db_at(dx));
        it.seek(from)?;
        Ok(it.valid().then(|| it.key().to_vec()))
    }

    pub(crate) fn parse_one_ssa(&self, i: usize, raw: &[u8]) -> std::result::Result<Ssa, crate::ssa::SsaError> {
        ssa::parse_in(self.rt.charset, !self.rt.big_endian, &self.pcbs[i].ssa, raw, None)
    }

    pub(crate) fn release_hold(&mut self, i: usize) {
        self.pcbs[i].hold = None;
    }

    pub(crate) fn restart(&mut self, i: usize) {
        self.pcbs[i].resume = Resume::Start;
        self.pcbs[i].cur = None;
    }

    pub(crate) fn dispatch_call(&mut self, sys: &mut System, f: Func, i: usize, mask: &mut DbMask, io: &mut [u8], ssas: &[&[u8]]) -> Result<Status> {
        self.dispatch(sys, f, i, mask, io, ssas)
    }

    /// The segment the SSAs name, found as GHU finds it; the PCB holds nothing after.
    pub(crate) fn find_unique(
        &mut self,
        sys: &mut System,
        i: usize,
        mask: &mut DbMask,
        ssas: &[&[u8]],
    ) -> Result<std::result::Result<crate::ext::Target, Status>> {
        let mut scratch = vec![b' '; self.io_size(PcbRef::Db(i)).max(1)];
        let st = self.get(sys, Func::Ghu, i, mask, &mut scratch, ssas)?;
        if st != Status::OK {
            return Ok(Err(st));
        }
        let Some(held) = self.pcbs[i].hold.take() else { return Ok(Err(Status::GE)) };
        let h = held.last().unwrap().clone();
        let dx = self.dx(i);
        let space = self.pcbs[i].space.clone().unwrap();
        let Some(store) = space.store().cloned() else { return Ok(Err(Status::AM)) };
        let Some(phys) = space.phys_key(Rd::new(&self.txns, sys, dx), &h.key)? else { return Ok(Err(Status::GE)) };
        let Some(data) = self.txns[dx].get(sys.db_at(dx), &phys)? else { return Ok(Err(Status::GE)) };
        let seg = self.pcbs[i].vtypes[h.vt].phys;
        Ok(Ok(crate::ext::Target { dx, phys, view: h.key, store, seg, data }))
    }

    pub(crate) fn lock_exclusive(&mut self, sys: &mut System, i: usize, key: &[u8]) -> std::result::Result<(), Status> {
        self.lock(sys, i, key, LockMode::Exclusive)
    }

    pub(crate) fn defer(&mut self, dx: usize, key: Vec<u8>, change: Box<dyn crate::ext::SyncChange>) {
        self.deferred.push(Deferred::Sync { dx, key, change });
    }
}

/// Why an ISRT or REPL got AO for an I/O area shorter than its segment: AO is "I/O error"
/// (Messages and Codes, Volume 4, GC19-4243-03, "DL/I status codes", Table 14 "Database
/// calls", AO, PDF p.118); IMS has no I/O area length and takes the segment's bytes from
/// the I/O area, so OliviaDB, which knows the length, refuses the call instead and says so
/// ([`Status::AO`]).
fn short_io_area(func: &str, seg: &str, have: usize, need: usize) -> String {
    format!(
        "{func} {seg}: the I/O area has {have} bytes and the segment {need}: status AO (I/O error; OliviaDB gives it for an I/O area shorter than the segment, which IMS would read past)"
    )
}

/// The level index in `path` from which an ISRT with command code D inserts (`None`: only
/// the target). "Your program just specifies D on the first segment that you want IMS to
/// insert. IMS inserts the segments in the path that follow" (IMS 15.6 Application
/// Programming APIs, "D command code", "Inserting a sequence of segments"). "An ISRT call
/// must have at least one unqualified SSA for each segment that is added to the database
/// [...] If you use the D command code, all the SSAs below and including the SSA containing
/// the D command code must be unqualified" (the same manual, "ISRT call").
/// https://www.ibm.com/docs/en/SSEPH2_15.6.0/pdf/IMS_15.6_Application_Programming_APIs.pdf
/// A level below the first D without an SSA, or with a qualified one (command code C
/// included), is refused; the error is that level's segment. The manual does not name the
/// status code: AJ is OliviaDB's choice.
fn path_insert_from(parsed: &[Ssa], path: &[usize], level: impl Fn(usize) -> usize) -> std::result::Result<Option<usize>, usize> {
    let first = parsed.iter().filter(|s| s.has(b'D')).map(|s| level(s.seg) - 1).min().filter(|&d| d + 1 < path.len());
    if let Some(d) = first
        && let Some(&bad) = path[d..].iter().find(|&&p| !parsed.iter().any(|s| s.seg == p && s.qual.is_none() && s.ckey.is_none()))
    {
        return Err(bad);
    }
    Ok(first)
}
