// SPDX-License-Identifier: Apache-2.0
//! Extension points: database organizations whose rules are not part of this crate.
//!
//! Fast Path (DEDB, MSDB) and HALDB (PHDAM, PHIDAM, PSINDEX) are separate products. This
//! crate parses their DBD and PSB statements like every other, but runs no call against
//! such a database unless an extension is registered on the [`System`]: without one, the
//! first use of the database (opening its store, scheduling a PSB with a PCB on it) is
//! refused with an error that names the missing extension.
//!
//! * [`FastPath`]: MSDB calls, the FLD call, DEDB subset pointers, the end of a BMP that
//!   made Fast Path calls.
//! * [`Haldb`]: partition definitions ([`Partitions`]) and the partition restrictions of
//!   programs scheduled from now on.
//!
//! The hooks reach the program's state only through [`Call`] (one DL/I call) and [`Uow`]
//! (the program's unit of work and one of its PCBs).

use crate::dbd::{Access, Dbd, MsdbRel};
use crate::pcb::{DbMask, Runtime};
use crate::program::{Func, Program};
use crate::ssa::{Ssa, SsaError};
use crate::status::Status;
use crate::store::Store;
use crate::system::{Error, Result, System};
use crate::view::VType;
use std::any::Any;
use std::sync::Arc;

/// Registers extensions on every [`System`] this process opens from now on, as soon as it is
/// open: for a program whose every command must read Fast Path and HALDB databases. The first
/// registration stays.
pub fn register_for_process(install: fn(&mut System)) {
    let _ = PROCESS.set(install);
}

pub(crate) static PROCESS: std::sync::OnceLock<fn(&mut System)> = std::sync::OnceLock::new();

/// Fast Path: the rules of main storage databases (MSDB) and data entry databases (DEDB)
/// that differ from full-function ones.
pub trait FastPath: Send + Sync {
    /// A call on a PCB of an MSDB of kind `rel` (in place of the ordinary call).
    fn msdb_call(&self, cx: &mut Call<'_, '_>, rel: MsdbRel) -> Result<Status>;
    /// The FLD call.
    fn fld(&self, cx: &mut Call<'_, '_>) -> Result<Status>;
    /// Check the subset pointer codes of the SSAs `parsed` (some have them): `Some` with
    /// the call's result when the PCB may not use them (the PCB mask set for it), `None`
    /// when it may.
    fn check_ssp(&self, cx: &mut Uow<'_>, mask: &mut DbMask, parsed: &[Ssa]) -> Option<Status>;
    /// After a call that established position on the segment at `key` (physical key):
    /// set, move or reset the subset pointers its SSAs name.
    fn ssp_after(&self, cx: &mut Uow<'_>, parsed: &[Ssa], key: &[u8]) -> Result<()>;
    /// Before the segments at the physical keys `doomed` of `store` are deleted.
    fn ssp_before_delete(&self, cx: &mut Uow<'_>, store: &Store, doomed: &[Vec<u8>]) -> Result<()>;
    /// The segment subset pointer `n` of the children of type `child` under the segment
    /// at `parent` points to (`None`: not set).
    fn ssp_target(&self, cx: &Reader<'_>, store: &Store, parent: &[u8], child: usize, n: u8) -> Result<Option<Vec<u8>>>;
    /// A BMP ends with Fast Path calls after its last sync point: the abend code it ends
    /// with (its changes since then backed out), `None` to end normally.
    fn bmp_end(&self) -> Option<String>;
}

/// A change made at the next sync point (the MSDB commit view).
pub trait SyncChange: Send + Sync {
    /// Make the change in `data` (the segment as it is at the sync point).
    fn apply(&self, rt: Runtime, data: &mut Vec<u8>) -> SyncOutcome;
}

/// What a [`SyncChange`] came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncOutcome {
    /// Write the data (when it changed).
    Write,
    /// Leave the segment as it is.
    Keep,
    /// Back out the interval's changes; the sync call gets FA (Messages and Codes,
    /// Volume 4, GC19-4243-03, "FA", PDF p.142).
    Overflow,
    /// A FLD VERIFY that held at call time no longer holds: IMS backs out the unit of work
    /// and reprocesses it (Database Administration, "Overhead resulting from reprocessing":
    /// "Verify failures at sync point time"). OliviaDB cannot run the program again: the
    /// interval's changes are backed out and the sync point fails with an error naming the
    /// segment, so that the host reprocesses the unit of work.
    Reprocess,
}

/// HALDB: partitioned databases.
pub trait Haldb: Send + Sync {
    /// The partitions of HALDB database `dbd`; `None` when it has none defined (it is then
    /// one partition).
    fn partitions(&self, sys: &mut System, dbd: &str) -> Result<Option<Arc<dyn Partitions>>>;
    /// Partition restrictions for a program scheduled now: (PCB, partition name).
    fn control(&self) -> Vec<(PcbSel, String)>;
    /// The extension itself (for the API of the crate that provides it).
    fn as_any(&self) -> &dyn Any;
}

/// The partitions of one database as its store uses them.
pub trait Partitions: Send + Sync + std::fmt::Debug {
    /// The database.
    fn dbd(&self) -> &str;
    /// Number of partitions.
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Root keys are stored in partition order without a partition number in front.
    fn key_ordered(&self) -> bool;
    /// The ordinal (processing order) of the partition of root key `key`; `None`: no
    /// partition takes it (Messages and Codes, Volume 4, GC19-4243-03, "FM", PDF p.144).
    fn select(&self, key: &[u8]) -> std::result::Result<Option<usize>, String>;
    /// The ordinal of a partition by name.
    fn by_name(&self, name: &str) -> Option<usize>;
    /// Bounds `[lo, hi)` of the stored keys of one partition: `type_prefix` is the
    /// namespace and root type code; `prefixed` says whether stored roots start with the
    /// ordinal.
    fn stored_range(&self, type_prefix: &[u8], ordinal: usize, prefixed: bool) -> (Vec<u8>, Option<Vec<u8>>);
    /// The randomizing overrides of a partition (hashed databases).
    fn placement(&self, ordinal: usize) -> Placement;
}

/// A partition's overrides of the DBD's randomizing module and its parameters.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Placement {
    pub module: Option<String>,
    pub anchors: Option<u32>,
    pub blocks: Option<u32>,
    pub bytes: Option<u32>,
}

/// A DB PCB named by a partition restriction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PcbSel {
    /// By number among the PSB's database PCBs (1, 2, ...).
    Number(usize),
    /// By PCB label.
    Label(String),
}

/// A PCB restricted to one partition: stored keys in `[lo, hi)`.
#[derive(Debug, Clone)]
pub struct Restriction {
    pub partition: String,
    pub ordinal: usize,
    pub lo: Vec<u8>,
    pub hi: Option<Vec<u8>>,
    pub parts: Arc<dyn Partitions>,
}

impl Restriction {
    pub fn contains(&self, key: &[u8]) -> bool {
        key >= self.lo.as_slice() && self.hi.as_deref().is_none_or(|h| key < h)
    }
}

/// The extensions registered on a system.
#[derive(Default, Clone)]
pub struct Extensions {
    pub fast_path: Option<Arc<dyn FastPath>>,
    pub haldb: Option<Arc<dyn Haldb>>,
}

impl System {
    /// Register the Fast Path extension (DEDB, MSDB).
    pub fn set_fast_path(&mut self, fp: Arc<dyn FastPath>) {
        self.ext.fast_path = Some(fp);
    }

    /// Register the HALDB extension (PHDAM, PHIDAM, PSINDEX).
    pub fn set_haldb(&mut self, h: Arc<dyn Haldb>) {
        self.ext.haldb = Some(h);
    }

    pub fn fast_path(&self) -> Option<Arc<dyn FastPath>> {
        self.ext.fast_path.clone()
    }

    pub fn haldb(&self) -> Option<Arc<dyn Haldb>> {
        self.ext.haldb.clone()
    }

    /// Refuse a database whose organization needs an extension that is not registered.
    pub fn require_extension(&self, d: &Dbd) -> Result<()> {
        let missing = match d.access {
            Access::Dedb | Access::Msdb if self.ext.fast_path.is_none() => "Fast Path",
            Access::Phdam | Access::Phidam | Access::Psindex if self.ext.haldb.is_none() => "HALDB",
            _ => return Ok(()),
        };
        Err(Error::Invalid(format!(
            "database {} ({}): {missing} databases need the {missing} extension, which is not registered \
             (Fast Path and HALDB databases are served in process only, with liboliviadb_dli_enterprise and oliviadb-migrate)",
            d.name,
            access_name(&d.access)
        )))
    }

    /// The partitions of HALDB database `dbd` (through the HALDB extension).
    pub fn partitions(&mut self, dbd: &str) -> Result<Option<Arc<dyn Partitions>>> {
        match self.haldb() {
            Some(h) => h.partitions(self, dbd),
            None => Ok(None),
        }
    }
}

fn access_name(a: &Access) -> &'static str {
    match a {
        Access::Dedb => "DEDB",
        Access::Msdb => "MSDB",
        Access::Phdam => "PHDAM",
        Access::Phidam => "PHIDAM",
        Access::Psindex => "PSINDEX",
        _ => "",
    }
}

/// The program's unit of work and the PCB of the call (`None`: a change not made
/// through a PCB, such as a deletion that follows a logical relationship), for an
/// extension's hooks.
pub struct Uow<'a> {
    pub(crate) prog: &'a mut Program,
    pub(crate) sys: &'a System,
    pub(crate) i: Option<usize>,
}

impl Uow<'_> {
    /// The PCB's physical database, when it has one.
    pub fn store(&self) -> Option<Arc<Store>> {
        self.prog.pcb_store(self.i?)
    }

    fn pcb(&self) -> usize {
        self.i.expect("the hook is called for a PCB")
    }

    /// A segment type of the PCB's view.
    pub fn view_type(&self, vt: usize) -> &VType {
        self.prog.view_type(self.pcb(), vt)
    }

    /// The subset pointers the PCB's SENSEG for segment `name` names: (number, may set).
    pub fn sensitive_ssptrs(&self, name: &str) -> Vec<(u8, bool)> {
        self.i
            .and_then(|i| self.prog.pcb_def(i))
            .map(|d| d.sensegs.iter())
            .into_iter()
            .flatten()
            .find(|g| g.name == name)
            .map(|g| g.ssptrs.clone())
            .unwrap_or_default()
    }

    /// Read a key in store tree `dx` as the unit of work sees it.
    pub fn get(&self, dx: usize, key: &[u8]) -> Result<Option<Vec<u8>>> {
        self.reader().get(dx, key)
    }

    pub fn reader(&self) -> Reader<'_> {
        Reader { prog: self.prog, sys: self.sys }
    }

    pub fn put(&mut self, dx: usize, key: &[u8], value: &[u8]) {
        self.prog.uow_put(dx, key, value)
    }

    pub fn delete(&mut self, dx: usize, key: &[u8]) {
        self.prog.uow_delete(dx, key)
    }

    /// The first key at or after `from` in store tree `dx`, as the unit of work sees it.
    pub fn seek(&self, dx: usize, from: &[u8]) -> Result<Option<Vec<u8>>> {
        self.reader().seek(dx, from)
    }

    pub fn runtime(&self) -> Runtime {
        self.prog.rt
    }
}

/// Reads of the program's unit of work.
pub struct Reader<'a> {
    pub(crate) prog: &'a Program,
    pub(crate) sys: &'a System,
}

impl Reader<'_> {
    /// A key in store tree `dx` as the unit of work sees it.
    pub fn get(&self, dx: usize, key: &[u8]) -> Result<Option<Vec<u8>>> {
        self.prog.uow_get(self.sys, dx, key)
    }

    /// The first key at or after `from` in store tree `dx`.
    pub fn seek(&self, dx: usize, from: &[u8]) -> Result<Option<Vec<u8>>> {
        self.prog.uow_seek(self.sys, dx, from)
    }
}

/// The segment a FLD call works on (found as a GHU would find it).
pub struct Target {
    /// Store tree of the segment.
    pub dx: usize,
    /// The segment's physical key and the key the PCB's view knows it by.
    pub phys: Vec<u8>,
    pub view: Vec<u8>,
    pub store: Arc<Store>,
    /// The physical segment type.
    pub seg: usize,
    pub data: Vec<u8>,
}

/// One DL/I call, for an extension's hooks.
pub struct Call<'a, 'm> {
    pub(crate) prog: &'a mut Program,
    pub(crate) sys: &'a mut System,
    pub(crate) f: Func,
    pub(crate) i: usize,
    pub(crate) mask: &'a mut DbMask<'m>,
    pub(crate) io: &'a mut [u8],
    pub(crate) ssas: &'a [&'a [u8]],
}

impl<'m> Call<'_, 'm> {
    pub fn func(&self) -> Func {
        self.f
    }

    pub fn mask(&mut self) -> &mut DbMask<'m> {
        self.mask
    }

    pub fn io(&mut self) -> &mut [u8] {
        self.io
    }

    pub fn ssas(&self) -> &[&[u8]] {
        self.ssas
    }

    pub fn runtime(&self) -> Runtime {
        self.prog.rt
    }

    /// Parse one SSA against the PCB's segments.
    pub fn parse_ssa(&self, raw: &[u8]) -> std::result::Result<Ssa, SsaError> {
        self.prog.parse_one_ssa(self.i, raw)
    }

    /// The PCB holds no segment any more.
    pub fn release_hold(&mut self) {
        self.prog.release_hold(self.i)
    }

    /// The next GN starts at the first segment of the database.
    pub fn restart(&mut self) {
        self.prog.restart(self.i)
    }

    /// The PCB's processing options allow ISRT / REPL.
    pub fn may_insert(&self) -> bool {
        self.prog.may_insert(self.i)
    }

    pub fn may_replace(&self) -> bool {
        self.prog.may_replace(self.i)
    }

    /// Make the call as on a full-function database.
    pub fn dispatch(&mut self) -> Result<Status> {
        self.prog.dispatch_call(self.sys, self.f, self.i, self.mask, self.io, self.ssas)
    }

    /// Find the segment the SSAs name as GHU would (the PCB shows it, positioned on it,
    /// nothing held): `Err(status)` when the GHU does not find it.
    pub fn find_unique(&mut self) -> Result<std::result::Result<Target, Status>> {
        self.prog.find_unique(self.sys, self.i, self.mask, self.ssas)
    }

    /// Lock the segment at view key `key` for update.
    pub fn lock_exclusive(&mut self, key: &[u8]) -> std::result::Result<(), Status> {
        self.prog.lock_exclusive(self.sys, self.i, key)
    }

    /// Make `change` to the segment at physical key `key` of store tree `dx` at the next
    /// sync point.
    pub fn at_sync(&mut self, dx: usize, key: Vec<u8>, change: Box<dyn SyncChange>) {
        self.prog.defer(dx, key, change)
    }
}
