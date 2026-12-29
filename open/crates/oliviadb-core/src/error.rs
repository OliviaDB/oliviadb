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

/// The text of a server fault (a 5xx answer) as a caller may see it: no path and no file name.
/// What was left out is written, with the whole text, to the log (standard error); the operator
/// also has it from `GET /v1/admin/check`.
pub fn for_caller(detail: String) -> String {
    let Some(shown) = without_files(&detail) else { return detail };
    // A probe repeats its question: the same fault in a row is one line.
    static LAST: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
    let mut last = LAST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if *last != detail {
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr().lock(), "oliviadb: server fault answered without its file names: {detail}");
        *last = detail;
    }
    shown
}

/// `detail` with every word that names a file replaced; `None`: it names none.
pub fn without_files(detail: &str) -> Option<String> {
    let mut out = String::with_capacity(detail.len());
    let mut changed = false;
    for piece in detail.split_inclusive(char::is_whitespace) {
        let word = piece.trim_end_matches(char::is_whitespace);
        let core = word.trim_matches(|c: char| "()[]{}<>,;:.'\"`".contains(c));
        if names_a_file(core) {
            changed = true;
            out.push_str(&word.replacen(core, "<file>", 1));
            out.push_str(&piece[word.len()..]);
        } else {
            out.push_str(piece);
        }
    }
    changed.then_some(out)
}

/// A path or the name of a file of the store. Routes of the API (`/v1/admin/check`) are not.
fn names_a_file(word: &str) -> bool {
    const ROUTES: [&str; 6] = ["/v1", "/v3", "/mcp", "/healthz", "/readyz", "/metrics"];
    let path = word.starts_with('/') && word.len() > 1 && !ROUTES.iter().any(|r| word.strip_prefix(r).is_some_and(|x| x.is_empty() || x.starts_with('/')));
    let windows = word.contains(":\\") || word.starts_with("\\\\");
    let inside = ["keys/", "durable/", "session/"].iter().any(|d| word.starts_with(d) || word.contains(&format!("/{d}"))) && !word.ends_with('/');
    let named = [".sst", ".wal", ".key", ".tmp", ".manifest"].iter().any(|e| word.len() > e.len() && word.ends_with(e));
    path || windows || inside || named
}

#[cfg(test)]
mod for_caller_tests {
    use super::without_files;

    #[test]
    fn paths_and_file_names_are_left_out_and_routes_are_not() {
        for (given, shown) in [
            ("key store: /var/lib/o/keys/743a: Permission denied", "key store: <file>: Permission denied"),
            ("integrity: the data key file keys/743a does not open", "integrity: the data key file <file> does not open"),
            ("table: block checksum mismatch (file durable/t-00000001.sst)", "table: block checksum mismatch (file <file>)"),
            ("C:\\data\\keys\\74: denied", "<file>: denied"),
        ] {
            assert_eq!(without_files(given).as_deref(), Some(shown), "{given}");
        }
        for plain in ["see GET /v1/admin/check and /readyz", "writes frozen on this node (disk/full)", "3 of 4"] {
            assert_eq!(without_files(plain), None, "{plain}");
        }
    }
}
