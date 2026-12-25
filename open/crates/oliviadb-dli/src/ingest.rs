// SPDX-License-Identifier: Apache-2.0
//! The readers of source system formats a build has: change logs ([`LogReader`], applied
//! by `System::apply_changes`) and unloaded databases or data sets ([`UnloadReader`]).
//! The open build has none; a build that reads a source system's formats registers its
//! readers in an [`Ingest`] (the enterprise crates `oliviadb-dli-capture` for IMS logs and
//! `oliviadb-dli-migrate` for IMS unloads and data sets). A configuration or a command that
//! names a format no registered reader reads is refused, naming what is missing.

use crate::capture::ChangeSource;
use crate::pcb::Runtime;
use crate::system::{Error, Result, System};
use std::sync::Arc;

/// A reader of one change log format.
pub trait LogReader: Send + Sync {
    /// The format's name, as configurations name it.
    fn name(&self) -> &'static str;
    /// The committed units of work in the log `data`.
    fn source<'a>(&self, data: &'a [u8]) -> Box<dyn ChangeSource + 'a>;
}

/// What a load reads: the data set, and what some formats need besides it.
#[derive(Debug, Clone, Copy, Default)]
pub struct LoadInput<'a> {
    pub data: &'a [u8],
    /// Record length of a fixed-length data set.
    pub lrecl: Option<usize>,
    /// A second data set (an overflow data set) and its record length.
    pub overflow: Option<&'a [u8]>,
    pub overflow_lrecl: Option<usize>,
    /// The input may hold no segment and so empty a database that has some (`--replace
    /// --allow-empty`); without it a reader refuses that.
    pub allow_empty: bool,
}

/// What a reader loaded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoadReport {
    /// Segments stored.
    pub segments: u64,
    /// Database records (roots) stored, when the reader counts them.
    pub roots: u64,
    /// Segments not stored because they or an ancestor were marked deleted.
    pub deleted: u64,
    /// Records skipped as the format defines them (headers, trailers, control records).
    pub control: u64,
}

/// A reader of one unload or data set format: it replaces the contents of database `dbd`.
pub trait UnloadReader: Send + Sync {
    /// The format's name, as commands and configurations name it.
    fn name(&self) -> &'static str;
    fn load(&self, sys: &mut System, dbd: &str, input: &LoadInput, rt: Runtime) -> Result<LoadReport>;

    /// [`UnloadReader::load`] with the caller's `--sorted` or `--unsorted`, as
    /// [`crate::unload::LoadOptions::sorted`]. A reader that has no such choice refuses one:
    /// an option is never dropped.
    fn load_with(&self, sys: &mut System, dbd: &str, input: &LoadInput, rt: Runtime, sorted: Option<bool>) -> Result<LoadReport> {
        if sorted.is_some() {
            return Err(Error::Invalid(format!("format {} takes no --sorted or --unsorted", self.name())));
        }
        self.load(sys, dbd, input, rt)
    }
}

/// The readers of a build.
#[derive(Clone, Default)]
pub struct Ingest {
    logs: Vec<Arc<dyn LogReader>>,
    unloads: Vec<Arc<dyn UnloadReader>>,
}

fn missing(what: &str, format: Option<&str>, have: Vec<&str>) -> Error {
    Error::Invalid(match format {
        Some(f) => format!("no {what} reader for format {f} in this build (it has: {})", if have.is_empty() { "none".to_string() } else { have.join(", ") }),
        None => format!("no {what} reader in this build (source system formats are read by the enterprise build)"),
    })
}

impl Ingest {
    /// Add a change log reader.
    pub fn with_log(mut self, r: Arc<dyn LogReader>) -> Ingest {
        self.logs.push(r);
        self
    }

    /// Add an unload reader.
    pub fn with_unload(mut self, r: Arc<dyn UnloadReader>) -> Ingest {
        self.unloads.push(r);
        self
    }

    /// The change log reader of `format` (`None`: the first one registered).
    pub fn log(&self, format: Option<&str>) -> Result<&dyn LogReader> {
        let r = match format {
            Some(f) => self.logs.iter().find(|r| r.name() == f),
            None => self.logs.first(),
        };
        r.map(|r| r.as_ref()).ok_or_else(|| missing("change log", format, self.log_formats()))
    }

    /// The unload reader of `format` (`None`: the first one registered).
    pub fn unload(&self, format: Option<&str>) -> Result<&dyn UnloadReader> {
        let r = match format {
            Some(f) => self.unloads.iter().find(|r| r.name() == f),
            None => self.unloads.first(),
        };
        r.map(|r| r.as_ref()).ok_or_else(|| missing("unload", format, self.unload_formats()))
    }

    /// The names of the change log formats this build reads.
    pub fn log_formats(&self) -> Vec<&'static str> {
        self.logs.iter().map(|r| r.name()).collect()
    }

    /// The names of the unload formats this build reads.
    pub fn unload_formats(&self) -> Vec<&'static str> {
        self.unloads.iter().map(|r| r.name()).collect()
    }
}
