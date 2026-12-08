// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The file-system boundary. The engine touches storage only through [`Vfs`] and
//! [`VFile`], so that the deterministic simulator ([`crate::sim::SimVfs`]) can stand in for
//! the operating system and inject crashes, torn writes, corruption and I/O errors.

use crate::error::{Error, Result};
use std::sync::Arc;

/// Syncs a file from another thread.
pub type Syncer = Box<dyn Fn() -> Result<()> + Send + Sync>;

pub trait VFile: Send + Sync {
    /// Current length in bytes.
    fn len(&self) -> Result<u64>;
    fn is_empty(&self) -> Result<bool> {
        Ok(self.len()? == 0)
    }
    /// Read exactly `buf.len()` bytes at `off`.
    fn read_at(&self, off: u64, buf: &mut [u8]) -> Result<()>;
    /// Append at the end of the file (not durable until [`VFile::sync`]).
    fn append(&mut self, data: &[u8]) -> Result<()>;
    /// Make everything appended so far durable.
    fn sync(&mut self) -> Result<()>;
    /// A handle that syncs this file without borrowing it (group commit: one thread
    /// syncs while others keep appending). `None`: not supported, sync through `sync`.
    fn syncer(&self) -> Option<Syncer> {
        None
    }
    /// Cut the file to `len` bytes.
    fn truncate(&mut self, len: u64) -> Result<()>;
}

pub trait Vfs: Send + Sync {
    /// Create an empty file (replacing one of the same name).
    fn create(&self, path: &str) -> Result<Box<dyn VFile>>;
    /// Open an existing file for reading and appending.
    fn open(&self, path: &str) -> Result<Box<dyn VFile>>;
    fn exists(&self, path: &str) -> bool;
    fn remove(&self, path: &str) -> Result<()>;
    /// Atomically replace `to` with `from`.
    fn rename(&self, from: &str, to: &str) -> Result<()>;
    /// File names (not paths) in `dir`.
    fn list(&self, dir: &str) -> Result<Vec<String>>;
    fn mkdir_all(&self, dir: &str) -> Result<()>;
    /// Make creations, renames and removals in `dir` durable.
    fn sync_dir(&self, dir: &str) -> Result<()>;
    /// Take the exclusive hold on the store in `dir` (which exists): one open tree per
    /// store at a time, across processes. A store that is held fails with
    /// [`Error::InUse`], naming the holder's process where its lock file says. The hold
    /// ends when the returned value is dropped or the process ends, a crash included.
    /// File systems the engine does not own (the simulator, tests) hold nothing.
    fn lock_store(&self, dir: &str) -> Result<StoreLock> {
        let _ = dir;
        Ok(StoreLock::none())
    }
}

/// The name of a store's lock file, in the store's directory ([`Vfs::lock_store`]).
pub const LOCK_FILE: &str = "LOCK";

/// A process's exclusive hold on a store ([`Vfs::lock_store`]): an advisory lock of the
/// operating system (`flock` on Unix, `LockFileEx` on Windows) on the store's lock file, which also holds the
/// holder's process id as text. The operating system releases the lock when the file is
/// closed, so a holder that is killed leaves no hold behind; a lock file left over is
/// taken again by the next opener. The lock is advisory: it keeps out every OliviaDB
/// process, not other programs that write the store's files.
pub struct StoreLock {
    _file: Option<std::fs::File>,
}

impl StoreLock {
    /// No hold (a file system without locks).
    pub fn none() -> StoreLock {
        StoreLock { _file: None }
    }
}

impl std::fmt::Debug for StoreLock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self._file.is_some() { "StoreLock(held)" } else { "StoreLock(none)" })
    }
}

pub fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() { name.to_string() } else { format!("{dir}/{name}") }
}

/// The operating system's file system.
#[derive(Default, Debug, Clone, Copy)]
pub struct OsVfs;

impl OsVfs {
    pub fn arc() -> Arc<dyn Vfs> {
        Arc::new(OsVfs)
    }
}

// VFS names use slashes even on Windows. The Win32 extended-length namespace (e.g.
// a path returned by canonicalize) does not translate them to backslashes.
fn os_path(path: &str) -> std::borrow::Cow<'_, str> {
    #[cfg(windows)]
    if path.starts_with(r"\\?\") && path.contains('/') {
        return path.replace('/', "\\").into();
    }
    path.into()
}

struct OsFile {
    f: std::fs::File,
    len: u64,
}

#[cfg(unix)]
fn pread(f: &std::fs::File, off: u64, buf: &mut [u8]) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    f.read_exact_at(buf, off)
}

#[cfg(windows)]
fn pread(f: &std::fs::File, mut off: u64, mut buf: &mut [u8]) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        let n = f.seek_read(buf, off)?;
        if n == 0 {
            return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof));
        }
        off += n as u64;
        buf = &mut buf[n..];
    }
    Ok(())
}

impl VFile for OsFile {
    fn len(&self) -> Result<u64> {
        Ok(self.len)
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> Result<()> {
        if off + buf.len() as u64 > self.len {
            return Err(Error::Io(std::io::Error::from(std::io::ErrorKind::UnexpectedEof)));
        }
        Ok(pread(&self.f, off, buf)?)
    }
    fn append(&mut self, data: &[u8]) -> Result<()> {
        use std::io::Write;
        // Unlike Unix pread, Windows FileExt::seek_read changes the file cursor.
        // Exclusive access here keeps readers from moving it between seek and write.
        #[cfg(windows)]
        {
            use std::io::{Seek, SeekFrom};
            self.f.seek(SeekFrom::Start(self.len))?;
        }
        self.f.write_all(data)?;
        self.len += data.len() as u64;
        Ok(())
    }
    fn sync(&mut self) -> Result<()> {
        Ok(self.f.sync_data()?)
    }
    fn syncer(&self) -> Option<Syncer> {
        let f = self.f.try_clone().ok()?;
        Some(Box::new(move || Ok(f.sync_data()?)))
    }
    fn truncate(&mut self, len: u64) -> Result<()> {
        use std::io::{Seek, SeekFrom};
        self.f.set_len(len)?;
        self.f.seek(SeekFrom::Start(len))?;
        self.len = len;
        Ok(())
    }
}

#[cfg(unix)]
fn try_lock_store(file: &std::fs::File) -> std::result::Result<(), std::fs::TryLockError> {
    file.try_lock()
}

#[cfg(windows)]
fn try_lock_store(file: &std::fs::File) -> std::result::Result<(), std::fs::TryLockError> {
    use std::ffi::c_void;
    use std::fs::TryLockError;
    use std::os::windows::io::AsRawHandle;

    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        event: *mut c_void,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LockFileEx(file: *mut c_void, flags: u32, reserved: u32, len_low: u32, len_high: u32, at: *mut Overlapped) -> i32;
    }

    const LOCKFILE_FAIL_IMMEDIATELY: u32 = 1;
    const LOCKFILE_EXCLUSIVE_LOCK: u32 = 2;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    // The Win32 LockFileEx documentation (Remarks) allows locking beyond EOF.
    // A whole-file lock blocks reads by other handles even in the same process,
    // hiding the PID. Lock one byte at 4 GiB, well beyond the PID at byte zero.
    let mut at = Overlapped { internal: 0, internal_high: 0, offset: 0, offset_high: 1, event: std::ptr::null_mut() };
    // SAFETY: the File was opened for synchronous I/O and remains live throughout
    // the call; at is a live OVERLAPPED describing the range.
    if unsafe { LockFileEx(file.as_raw_handle(), LOCKFILE_FAIL_IMMEDIATELY | LOCKFILE_EXCLUSIVE_LOCK, 0, 1, 0, &mut at) } != 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    if error.raw_os_error() == Some(ERROR_LOCK_VIOLATION) { Err(TryLockError::WouldBlock) } else { Err(TryLockError::Error(error)) }
}

impl Vfs for OsVfs {
    fn create(&self, path: &str) -> Result<Box<dyn VFile>> {
        let f = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(os_path(path).as_ref())?;
        Ok(Box::new(OsFile { f, len: 0 }))
    }
    fn open(&self, path: &str) -> Result<Box<dyn VFile>> {
        use std::io::{Seek, SeekFrom};
        let mut f = std::fs::OpenOptions::new().read(true).write(true).open(os_path(path).as_ref())?;
        let len = f.seek(SeekFrom::End(0))?;
        Ok(Box::new(OsFile { f, len }))
    }
    fn exists(&self, path: &str) -> bool {
        std::path::Path::new(os_path(path).as_ref()).exists()
    }
    fn remove(&self, path: &str) -> Result<()> {
        Ok(std::fs::remove_file(os_path(path).as_ref())?)
    }
    fn rename(&self, from: &str, to: &str) -> Result<()> {
        Ok(std::fs::rename(os_path(from).as_ref(), os_path(to).as_ref())?)
    }
    fn list(&self, dir: &str) -> Result<Vec<String>> {
        let mut v = vec![];
        for e in std::fs::read_dir(os_path(dir).as_ref())? {
            if let Ok(n) = e?.file_name().into_string() {
                v.push(n);
            }
        }
        v.sort();
        Ok(v)
    }
    fn mkdir_all(&self, dir: &str) -> Result<()> {
        Ok(std::fs::create_dir_all(os_path(dir).as_ref())?)
    }
    fn sync_dir(&self, dir: &str) -> Result<()> {
        #[cfg(unix)]
        {
            std::fs::File::open(dir)?.sync_all()?;
        }
        #[cfg(not(unix))]
        let _ = dir;
        Ok(())
    }
    fn lock_store(&self, dir: &str) -> Result<StoreLock> {
        use std::io::{Read, Seek, SeekFrom, Write};
        let path = join(dir, LOCK_FILE);
        let mut f = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(os_path(&path).as_ref())?;
        match try_lock_store(&f) {
            Ok(()) => {
                f.set_len(0)?;
                f.seek(SeekFrom::Start(0))?;
                f.write_all(format!("{}\n", std::process::id()).as_bytes())?;
                Ok(StoreLock { _file: Some(f) })
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                let mut text = String::new();
                let _ = f.read_to_string(&mut text);
                let holder = match text.trim().parse::<u32>() {
                    Ok(pid) if pid == std::process::id() => format!("this process (pid {pid})"),
                    Ok(pid) => format!("process {pid}"),
                    Err(_) => "another process (its lock file names none yet)".to_string(),
                };
                Err(Error::InUse(format!("store {dir} is open in {holder}; one process opens a store at a time")))
            }
            Err(std::fs::TryLockError::Error(e)) => Err(Error::Io(e)),
        }
    }
}
