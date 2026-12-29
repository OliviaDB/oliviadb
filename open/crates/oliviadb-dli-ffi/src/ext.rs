// SPDX-License-Identifier: Apache-2.0
//! C ABI functions whose implementation is not in this library: Fast Path and HALDB
//! (`oliviadb_dli::ext`), IMS log capture and IMS unload formats. A library that has them (the
//! OliviaDB Enterprise DL/I library) registers an [`Extensions`] when it is loaded; without it
//! these functions fail (-1) and `oliviadb_last_error` names what is missing, and Fast Path and
//! HALDB databases are refused when first used. `oliviadb_extensions()` tells which are there.

use oliviadb_dli::{Error, Runtime, System};
use std::sync::OnceLock;

/// `oliviadb_extensions()` bits.
pub const EXT_FAST_PATH: u32 = 1;
pub const EXT_HALDB: u32 = 2;
pub const EXT_CAPTURE: u32 = 4;
pub const EXT_IMS_UNLOAD: u32 = 8;

/// A partition selection exit as the C ABI gives it: the partition ID (1, 2, ... in
/// INIT.PART order) of a root key, `None` when no partition takes it.
pub type SelectById = Box<dyn Fn(&[u8]) -> Result<Option<u16>, String> + Send + Sync>;

/// The processing order of the partitions as an exit gives it (IMS asks the exit for the
/// first partition and for the partition after each one): partition IDs, first to last.
pub type OrderByIds = Box<dyn Fn() -> Result<Vec<u16>, String> + Send + Sync>;

/// What a library with the extensions provides.
pub trait Extensions: Send + Sync {
    /// The `EXT_*` bits.
    fn flags(&self) -> u32;
    /// A system was opened (register the `oliviadb_dli::ext` extensions on it).
    fn on_open(&self, sys: &mut System);
    /// MSDBINIT records: segments loaded.
    fn load_msdbinit(&self, sys: &mut System, data: &[u8], rt: Runtime) -> Result<u64, Error>;
    /// An HD Reorganization Unload data set of `dbd`: segments loaded.
    fn load_hd_unload(&self, sys: &mut System, dbd: &str, data: &[u8], rt: Runtime) -> Result<u64, Error>;
    /// IMS log records with data capture records: (units applied, changes pending).
    fn apply_capture_log(&self, sys: &mut System, data: &[u8], rt: Runtime) -> (Result<u64, Error>, u64);
    /// IMS log records with data capture records: (units applied, changes pending,
    /// changes that found the copy different).
    fn apply_capture_log_report(&self, sys: &mut System, data: &[u8], rt: Runtime) -> (Result<u64, Error>, u64, u64) {
        let (r, p) = self.apply_capture_log(sys, data, rt);
        (r, p, 0)
    }
    /// DBRC partition definitions: databases defined.
    fn define_partitions(&self, sys: &mut System, text: &str, rt: Runtime) -> Result<usize, Error>;
    /// HALDB control statements.
    fn set_haldb_control(&self, sys: &mut System, text: &str) -> Result<(), Error>;
    /// A partition selection exit under a module name.
    fn register_partition_selector(&self, sys: &mut System, name: &str, select: SelectById) -> Result<(), Error>;
    /// A partition selection exit that also gives the order sequential processing visits
    /// the partitions in.
    fn register_partition_selector_ordered(&self, sys: &mut System, name: &str, select: SelectById, order: OrderByIds) -> Result<(), Error> {
        let _ = (sys, name, select, order);
        Err(Error::Invalid("this library's HALDB extension does not take a partition order from the exit".into()))
    }
}

static EXT: OnceLock<&'static dyn Extensions> = OnceLock::new();

/// Register the extensions (once per process; later calls are ignored).
pub fn register(e: &'static dyn Extensions) {
    let _ = EXT.set(e);
}

pub(crate) fn get() -> Option<&'static dyn Extensions> {
    EXT.get().copied()
}

/// The error of a function whose extension is not registered.
pub(crate) fn missing(function: &str, what: &str) -> String {
    format!("{function}: {what} is not part of this library (it needs the OliviaDB Enterprise DL/I library)")
}
