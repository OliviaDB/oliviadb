// SPDX-License-Identifier: Apache-2.0
//! The audit log's file. The server keeps it open, so a delete or a rename leaves writes
//! succeeding into a file nobody reads: at most once a second the path is compared with the
//! open file, and a flush fails while they differ (docs/operations.md, "The audit log").
//! `SIGHUP` opens the path again.

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const INTERVAL: Duration = Duration::from_secs(1);

pub(crate) struct AuditFile {
    path: PathBuf,
    file: File,
    /// A regular file that the path named when it was opened. A pipe, a device or
    /// `/dev/stdout` is not watched.
    watched: bool,
    checked: Instant,
    detached: bool,
}

/// Whether `path` names the file `file` has open.
#[cfg(unix)]
fn names(path: &Path, file: &File) -> bool {
    use std::os::unix::fs::MetadataExt;
    matches!((std::fs::metadata(path), file.metadata()), (Ok(a), Ok(b)) if a.dev() == b.dev() && a.ino() == b.ino())
}

#[cfg(windows)]
fn names(path: &Path, file: &File) -> bool {
    let open = file.try_clone().and_then(same_file::Handle::from_file);
    matches!((same_file::Handle::from_path(path), open), (Ok(a), Ok(b)) if a == b)
}

impl AuditFile {
    pub(crate) fn open(path: &Path) -> io::Result<AuditFile> {
        // A new log is the server user's alone; one that is there keeps its mode (a log
        // collector's group may have been given read on it).
        let file = oliviadb_core::vfs::private_file().create(true).append(true).open(path)?;
        let watched = file.metadata()?.is_file() && names(path, &file);
        Ok(AuditFile { path: path.to_path_buf(), file, watched, checked: Instant::now(), detached: false })
    }
}

impl Write for AuditFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()?;
        if self.watched && self.checked.elapsed() >= INTERVAL {
            self.checked = Instant::now();
            self.detached = !names(&self.path, &self.file);
        }
        if self.detached {
            return Err(io::Error::other(format!("{} no longer names the file that is open (deleted or renamed); SIGHUP opens it again", self.path.display())));
        }
        Ok(())
    }
}
