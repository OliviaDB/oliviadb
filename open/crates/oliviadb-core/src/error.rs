// SPDX-License-Identifier: Apache-2.0
//! Engine errors.

use std::fmt;

#[derive(Debug)]
pub enum Error {
    /// An I/O call failed (real or injected by the simulator).
    Io(std::io::Error),
    /// Stored bytes failed a checksum or a structural check: the data is not trusted.
    Corruption(String),
    /// The engine refused a write: the node is frozen after a storage error (a failed
    /// write or sync, a block that failed its checksum) until an operator clears the
    /// freeze, and a tree whose own write failed until it is reopened, because the state
    /// of its files is no longer known. Retryable (after the freeze is cleared, or on
    /// another node).
    Poisoned,
    /// A caller error (bad argument, schema violation).
    Invalid(String),
    /// A lock was not granted within the lock timeout, or a transaction did not complete
    /// within its attempts ([`crate::otx`]). Retryable.
    Busy(String),
    /// The store is open in another process, or already open in this one: a store has
    /// one opener at a time ([`crate::vfs::Vfs::lock_store`]). The text names the store and,
    /// where its lock file says, the holder's process id. Not retried: the holder keeps
    /// the store until it closes it or ends.
    InUse(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// How [`Error::Poisoned`] starts: the freeze that only an operator ends, so an answer that
/// carries it is not retryable. An HA node's own freeze says `writes frozen on this node` and is
/// retryable, because the standby takes over.
pub const FROZEN: &str = "writes frozen after a storage error";

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "i/o error: {e}"),
            Error::Corruption(s) => write!(f, "corruption: {s}"),
            Error::Poisoned => write!(f, "{FROZEN} (an operator clears the freeze by fixing storage and restarting)"),
            Error::Invalid(s) => write!(f, "invalid: {s}"),
            Error::Busy(s) => write!(f, "busy (retryable): {s}"),
            Error::InUse(s) => write!(f, "in use: {s}"),
        }
    }
}

impl std::error::Error for Error {}

impl Error {
    /// Whether the same call may succeed later or on another node: I/O errors and the
    /// write freeze, a lock timeout. Corruption and invalid arguments are not retried.
    pub fn is_retryable(&self) -> bool {
        matches!(self, Error::Io(_) | Error::Poisoned | Error::Busy(_))
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Io(e)
    }
}

pub(crate) fn corrupt<T>(what: impl Into<String>) -> Result<T> {
    Err(Error::Corruption(what.into()))
}
