// SPDX-License-Identifier: Apache-2.0
//! The memory SQL statements hold: the rows of a join, a derived table, the keys of a sort,
//! of groups and of DISTINCT are counted as they are built, and a statement over its limit,
//! or over that of all statements of the process together, is refused with SQLSTATE 53200
//! (out_of_memory, PostgreSQL 16 documentation, Appendix A).

use crate::value::Val;
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};

/// Bytes one statement may hold (`statement_memory_bytes`).
pub const DEFAULT_STATEMENT_BYTES: usize = 512 << 20;
/// Bytes all statements of the process may hold together (`sql_memory_bytes`).
pub const DEFAULT_TOTAL_BYTES: usize = 1 << 30;

/// A statement that holds less than this is never refused because of the others: the limit of
/// all statements together is asked of larger ones only. Its bytes are counted all the same.
pub const SMALL_BYTES: usize = 4 << 20;

/// A number of bytes for a message: in the largest binary unit that divides it, with the
/// bytes beside it.
pub(crate) fn size(n: usize) -> String {
    for (unit, bytes) in [("GiB", 1usize << 30), ("MiB", 1 << 20), ("KiB", 1 << 10)] {
        if n >= bytes && n.is_multiple_of(bytes) {
            return format!("{} {unit} ({n} bytes)", n / bytes);
        }
    }
    format!("{n} bytes")
}

/// A value an expression builds or copies that is at least this long is charged to its
/// statement; smaller ones are bounded by the length of the statement.
pub(crate) const BIG_VALUE: usize = 16 << 10;

/// The highest length of one value an expression may build: a quarter of the statement's limit,
/// so that the value, its place in the result and its copy on the wire stay within reason, and
/// never over 1 GiB, the highest size of a field in PostgreSQL (PostgreSQL 16 documentation,
/// Appendix K "PostgreSQL Limits").
pub fn max_value_bytes() -> usize {
    (STATEMENT_LIMIT.load(Relaxed) / 4).min((1 << 30) - 1)
}

/// The bytes a value holds outside its own place.
pub(crate) fn heap_bytes(v: &Val) -> usize {
    match v {
        Val::Text(s) | Val::Char(s, _) => s.len(),
        Val::Bytes(b) => b.len(),
        _ => 0,
    }
}

static STATEMENT_LIMIT: AtomicUsize = AtomicUsize::new(DEFAULT_STATEMENT_BYTES);
static TOTAL_LIMIT: AtomicUsize = AtomicUsize::new(DEFAULT_TOTAL_BYTES);
static TOTAL: AtomicUsize = AtomicUsize::new(0);

/// A statement that held more than this gives the allocator's free pages back to the system.
const LARGE_BYTES: usize = 64 << 20;

static RELEASE: OnceLock<fn()> = OnceLock::new();
thread_local! {
    static LARGE: Cell<bool> = const { Cell::new(false) };
}

/// How the program's allocator returns free memory to the system (set once, by the program
/// that chose the allocator).
pub fn set_release_hook(hook: fn()) {
    let _ = RELEASE.set(hook);
}

/// Called on a statement's thread once its rows are freed: after a large statement, run the hook.
pub fn release() {
    if LARGE.replace(false)
        && let Some(hook) = RELEASE.get()
    {
        hook();
    }
}

/// Set the limits of the process (`None`: as it is).
pub fn set_limits(statement: Option<usize>, total: Option<usize>) {
    if let Some(n) = statement {
        STATEMENT_LIMIT.store(n, Relaxed);
    }
    if let Some(n) = total {
        TOTAL_LIMIT.store(n, Relaxed);
    }
}

/// What a row takes: its place in a list, its values and their texts.
pub(crate) fn row_bytes(row: &[Val]) -> usize {
    let heap: usize = row.iter().map(heap_bytes).sum();
    std::mem::size_of::<Vec<Val>>() + std::mem::size_of_val(row) + heap
}

/// Bytes held by one query of a statement, given back when it is dropped. `statement` is
/// shared by the queries of one session's statement (subqueries, derived tables).
pub(crate) struct Hold {
    statement: Arc<AtomicUsize>,
    bytes: Cell<usize>,
}

impl Hold {
    pub(crate) fn new(statement: &Arc<AtomicUsize>) -> Hold {
        Hold { statement: statement.clone(), bytes: Cell::new(0) }
    }

    pub(crate) fn add(&self, n: usize) -> Result<(), String> {
        self.bytes.set(self.bytes.get() + n);
        if self.bytes.get() > LARGE_BYTES {
            LARGE.set(true);
        }
        let statement = self.statement.fetch_add(n, Relaxed) + n;
        let total = TOTAL.fetch_add(n, Relaxed) + n;
        let limit = STATEMENT_LIMIT.load(Relaxed);
        if statement > limit {
            return Err(format!(
                "53200:the statement needs more than {} of memory (every row and every value it builds counts, copies of one value too): select fewer rows, join with a condition, build smaller values, or raise statement_memory_bytes",
                size(limit)
            ));
        }
        let limit = TOTAL_LIMIT.load(Relaxed);
        if total > limit && statement > SMALL_BYTES {
            return Err(format!(
                "53200:the statements running now need more than {} of memory together: send the statement again later, or raise sql_memory_bytes",
                size(limit)
            ));
        }
        Ok(())
    }

    /// What is held now, for [`Hold::release_to`].
    pub(crate) fn mark(&self) -> usize {
        self.bytes.get()
    }

    /// Give back what was added after `mark`.
    pub(crate) fn release_to(&self, mark: usize) {
        let n = self.bytes.get().saturating_sub(mark);
        self.bytes.set(self.bytes.get() - n);
        self.statement.fetch_sub(n, Relaxed);
        TOTAL.fetch_sub(n, Relaxed);
    }

    pub(crate) fn row(&self, row: &[Val]) -> Result<(), String> {
        self.add(row_bytes(row))
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.statement.fetch_sub(self.bytes.get(), Relaxed);
        TOTAL.fetch_sub(self.bytes.get(), Relaxed);
    }
}
