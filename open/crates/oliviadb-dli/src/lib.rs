// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! OliviaDB enterprise layer: DL/I compatibility over the OliviaDB engine.
//!
//! * [`dbd`], [`psb`]: import of DBDGEN and PSBGEN macro source (the ACBGEN analogue).
//! * [`store`]: how a physical database maps onto OliviaDB's path keys.
//! * [`system`]: the catalog and the databases of one node.
//! * [`program`]: a scheduled program and its DL/I calls.
//! * [`pcb`], [`ssa`], [`status`]: PCB masks, segment search arguments, status codes.
//! * [`randomizer`]: pluggable randomizing modules for HDAM.
//! * [`ext`]: extension points for Fast Path (DEDB, MSDB) and HALDB, which live in
//!   another crate; without them such databases are refused.
//! * [`ebcdic`]: code page 037.

pub mod asm;
pub mod capture;
pub mod catalog_import;
pub mod check;
pub mod dataset;
pub mod dbd;
pub mod decode;
pub mod ebcdic;
pub mod enforce;
pub mod export;
pub mod ext;
pub mod gsync;
pub mod index;
pub mod ingest;
pub mod inqy;
pub mod ir;
pub mod lock;
pub mod logical;
pub mod meta;
pub mod pcb;
pub mod program;
pub mod psb;
pub mod randomizer;
pub mod registry;
pub mod ssa;
pub mod stats;
pub mod status;
pub mod store;
pub mod system;
pub mod unload;
pub mod view;

pub use pcb::Runtime;
pub use program::{Func, PcbRef, Program, ReadAheadMark};
pub use status::Status;
pub use system::{Error, System};
