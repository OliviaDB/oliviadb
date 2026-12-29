// SPDX-License-Identifier: Apache-2.0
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
    /// Whether something appended may not be synced yet; `true` where the file does not track it.
    fn unsynced(&self) -> bool {
        true
    }
    /// A handle that syncs this file without borrowing it (group commit: one thread
    /// syncs while others keep appending). `None`: not supported, sync through `sync`.
    fn syncer(&self) -> Option<Syncer> {
        None
    }
    /// Keep `bytes` of zero-filled space ahead of the end of the file (0: none), so that
    /// appends overwrite space the file already has and [`VFile::sync`] need not persist a
    /// new length. A hint: [`VFile::len`] stays the appended length, and a file system
    /// that cannot do it ignores it. The space is part of the file when it is reopened, as
    /// zeros after the data (the log's recovery cuts them off).
    fn preallocate(&mut self, bytes: u64) {
        let _ = bytes;
    }
    /// The file will not be appended to again: give back the space [`VFile::preallocate`]
    /// kept past the end (a best effort; the data is as it was).
    fn seal(&mut self) {}
    /// Cut the file to `len` bytes.
    fn truncate(&mut self, len: u64) -> Result<()>;
}

pub trait Vfs: Send + Sync {
    /// Create an empty file (replacing one of the same name).
    fn create(&self, path: &str) -> Result<Box<dyn VFile>>;
    /// Open an existing file for reading and appending.
    fn open(&self, path: &str) -> Result<Box<dyn VFile>>;
    fn exists(&self, path: &str) -> bool;
    /// [`Vfs::exists`] that says when it cannot tell (a permission or I/O error is not "no
    /// file"): what decides whether a store is made or refused asks this one.
    fn try_exists(&self, path: &str) -> Result<bool> {
        Ok(self.exists(path))
    }
    /// Open an existing file for reading only.
    fn open_read(&self, path: &str) -> Result<Box<dyn VFile>> {
        self.open(path)
    }
    /// Whether no change made through this file system reaches the disk ([`crate::view`]). No
    /// new store is made through one.
    fn only_reads(&self) -> bool {
        false
    }
    /// [`Vfs::lock_store`] that writes nothing: the same hold, without naming the holder.
    fn lock_store_reading(&self, dir: &str) -> Result<StoreLock> {
        self.lock_store(dir)
    }
    fn remove(&self, path: &str) -> Result<()>;
    /// Atomically replace `to` with `from`.
    fn rename(&self, from: &str, to: &str) -> Result<()>;
    /// File names (not paths) in `dir`.
    fn list(&self, dir: &str) -> Result<Vec<String>>;
    fn mkdir_all(&self, dir: &str) -> Result<()>;
    /// Make `to` a file with the bytes of the immutable file `from` (a table): a hard link
    /// where the file system has them, else a copy. Never for a file that is appended to.
    fn link_or_copy(&self, from: &str, to: &str) -> Result<()> {
        copy_file(self, from, to)
    }
    /// Give `to`, about to replace `from`, its permissions and, where this process may, its
    /// owner: a tool run by another user must not leave a store's files out of the server's reach.
    fn keep_owner(&self, from: &str, to: &str) -> Result<()> {
        let _ = (from, to);
        Ok(())
    }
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

/// Make the directory `dir` itself durable: sync every directory above it, so that a store
/// created here, or the directories `create_dir_all` made on the way, are still there after a
/// power loss ("an explicit fsync() on a file descriptor for the directory is also needed",
/// fsync(2), <https://man7.org/linux/man-pages/man2/fsync.2.html>). The immediate parent must
/// sync, unless this process may not open it (a mount point under a closed directory: the
/// entry was then not made by this process). Higher up, directories that cannot be opened or
/// that a file system does not sync are passed over.
pub fn sync_ancestors(vfs: &(impl Vfs + ?Sized), dir: &str) -> Result<()> {
    use std::io::ErrorKind::{InvalidInput, PermissionDenied, ReadOnlyFilesystem, Unsupported};
    let mut child = dir.trim_end_matches('/');
    let mut immediate = true;
    while !child.is_empty() && child != "." {
        let parent = match child.rsplit_once('/') {
            Some(("", _)) => "/",
            Some((p, _)) => p.trim_end_matches('/'),
            None => ".",
        };
        match vfs.sync_dir(parent) {
            Ok(()) => {}
            Err(Error::Io(e)) if e.kind() == PermissionDenied => {}
            Err(Error::Io(e)) if !immediate && matches!(e.kind(), InvalidInput | ReadOnlyFilesystem | Unsupported) => {}
            Err(e) => return Err(e),
        }
        immediate = false;
        child = if parent == "/" { "" } else { parent };
    }
    Ok(())
}

/// Write the first `len` bytes of the appended file `path` again, as a new file that replaces
/// it, and return it open for appending. Recovery calls this on the logs it replays, before
/// anything they say is acted on: bytes it read may never have reached the disk. After a failed
/// fsync the kernel may mark the pages it could not write as clean; they stay readable and a
/// later fsync of the file succeeds without writing them (PostgreSQL wiki, "Fsync Errors",
/// <https://wiki.postgresql.org/wiki/Fsync_Errors>; Rebello et al., "Can Applications Recover
/// from fsync Failures?", USENIX ATC 2020,
/// <https://www.usenix.org/conference/atc20/presentation/rebello>). The old file stays until
/// the new one is synced, so a failure or a power loss on the way leaves what was there.
pub fn rewrite(vfs: &(impl Vfs + ?Sized), path: &str, len: u64) -> Result<Box<dyn VFile>> {
    let tmp = format!("{path}.tmp");
    write_anew(vfs, path, &tmp, len).map_err(|e| {
        // (what is left of the copy would hold the very space that may be missing)
        let _ = vfs.remove(&tmp);
        match e {
            Error::Io(e) => Error::Io(std::io::Error::new(
                e.kind(),
                format!("{path}: opening writes this file anew, which needs {len} bytes of free space; the file is as it was: {e}"),
            )),
            e => e,
        }
    })?;
    vfs.sync_dir(match path.rsplit_once('/') {
        Some(("", _)) => "/",
        Some((d, _)) => d,
        None => ".",
    })?;
    vfs.open(path)
}

fn write_anew(vfs: &(impl Vfs + ?Sized), path: &str, tmp: &str, len: u64) -> Result<()> {
    let src = vfs.open(path)?;
    let mut dst = vfs.create(tmp)?;
    let mut buf = vec![0u8; (len.min(1 << 20)) as usize];
    let mut off = 0;
    while off < len {
        let n = ((len - off) as usize).min(buf.len());
        src.read_at(off, &mut buf[..n])?;
        dst.append(&buf[..n])?;
        off += n as u64;
    }
    vfs.keep_owner(path, tmp)?;
    dst.sync()?;
    // (both closed before the rename: Windows does not replace a file that is open)
    drop(src);
    drop(dst);
    vfs.rename(tmp, path)
}

/// Copy a file through the file system interface and make the copy durable.
pub fn copy_file(vfs: &(impl Vfs + ?Sized), from: &str, to: &str) -> Result<()> {
    let src = vfs.open(from)?;
    let len = src.len()?;
    let mut dst = vfs.create(to)?;
    let mut buf = vec![0u8; 1 << 20];
    let mut off = 0;
    while off < len {
        let n = ((len - off) as usize).min(buf.len());
        src.read_at(off, &mut buf[..n])?;
        dst.append(&buf[..n])?;
        off += n as u64;
    }
    dst.sync()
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
    /// The store's entry in [`HELD_HERE`], removed when the hold ends.
    here: Option<std::path::PathBuf>,
}

impl StoreLock {
    /// No hold (a file system without locks).
    pub fn none() -> StoreLock {
        StoreLock { _file: None, here: None }
    }
}

impl Drop for StoreLock {
    fn drop(&mut self) {
        if let Some(k) = self.here.take() {
            HELD_HERE.lock().unwrap_or_else(|e| e.into_inner()).remove(&k);
        }
    }
}

/// The stores this process holds, by the canonical path of their lock file: a second open in this process is
/// refused from here, at once and exactly. The operating system's lock alone cannot say this: it stays on while
/// any process that was forked from this one still has a copy of the file (the few instants between a `fork` of
/// a thread that starts a program and its `exec`), so a store just closed can look held for a moment.
static HELD_HERE: std::sync::Mutex<std::collections::BTreeSet<std::path::PathBuf>> = std::sync::Mutex::new(std::collections::BTreeSet::new());

/// How long a lock that the operating system still shows, with this process as its holder and no hold of this
/// process on record, is waited for: it is a copy of the file in a child process that has not yet executed.
const FORK_COPY_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// How long an open that only reads waits for a lock it was refused, when this process holds no hold of the
/// store. It writes no process id, so the file names the last writer: this process ([`FORK_COPY_WAIT`], as a
/// writing open), or another one, whose id says nothing about who holds the lock now; then the wait is short,
/// and a store that really is in use is refused after it.
fn reading_wait(lock_file: &str) -> std::time::Duration {
    // Not readable where the lock covers the whole file (Windows, which has no fork either).
    match std::fs::read_to_string(os_path(lock_file).as_ref()).ok().and_then(|t| t.trim().parse::<u32>().ok()) {
        Some(pid) if pid == std::process::id() => FORK_COPY_WAIT,
        _ => std::time::Duration::from_millis(200),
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

/// [`join`] as a message to the user shows it: one kind of separator in a Windows path.
pub(crate) fn shown(dir: &str, name: &str) -> String {
    let path = join(dir, name);
    #[cfg(windows)]
    let path = path.replace('/', "\\");
    path
}

static NO_SYNC: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Make [`OsVfs`] skip every sync of a file or a directory for the rest of the process: a
/// commit is then "durable" in the operating system's cache only, and a crash of the machine
/// (not of the process) can lose or tear what was written. For a process whose data is thrown
/// away on exit (the server's ephemeral mode, for tests), never for data that must be kept.
pub fn disable_sync() {
    NO_SYNC.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Whether [`disable_sync`] was called in this process (for tests and diagnostics).
pub fn sync_disabled() -> bool {
    no_sync()
}

fn no_sync() -> bool {
    NO_SYNC.load(std::sync::atomic::Ordering::Relaxed)
}

/// Options for a file of stored data: made for its user alone (0600), whatever the umask lets
/// through. A file that is there keeps its mode.
pub fn private_file() -> std::fs::OpenOptions {
    #[allow(unused_mut)]
    let mut o = std::fs::OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o
}

/// `create_dir_all` for stored data: what it makes is its user's alone (0700). A directory that
/// is there keeps its mode ([`open_to_others`]).
pub fn private_dirs(dir: &std::path::Path) -> std::io::Result<()> {
    #[allow(unused_mut)]
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
}

/// A new owner-only file at a temporary name: what is at the name is removed, and a link put
/// there meanwhile is not followed.
pub fn create_new_private(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let _ = std::fs::remove_file(path);
    private_file().write(true).create_new(true).open(path)
}

/// What to say at start about a data directory that exists and that others can open.
pub fn open_to_others(dir: &std::path::Path) -> Option<String> {
    #[cfg(unix)]
    {
        let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(dir).ok()?.permissions()) & 0o777;
        if mode & 0o077 != 0 {
            return Some(format!(
                "{} can be opened by other accounts (mode {mode:o}), and files an earlier version wrote there may be readable by them; chmod 700 it",
                dir.display()
            ));
        }
    }
    let _ = dir;
    None
}

/// The operating system's file system.
#[derive(Default, Debug, Clone, Copy)]
pub struct OsVfs;

impl OsVfs {
    pub fn arc() -> Arc<dyn Vfs> {
        Arc::new(OsVfs)
    }
}

/// The operating system's file system without any sync, for the stores opened through it
/// only: unlike [`disable_sync`] (the whole process), another store opened through
/// [`OsVfs`] in the same process keeps syncing. A commit is durable in the operating
/// system's cache only; for data that is thrown away (an embedded test store), never for
/// data that must be kept.
#[derive(Default, Debug, Clone, Copy)]
pub struct UnsyncedOsVfs;

impl UnsyncedOsVfs {
    pub fn arc() -> Arc<dyn Vfs> {
        Arc::new(UnsyncedOsVfs)
    }
}

/// The one implementation behind [`OsVfs`] and [`UnsyncedOsVfs`].
struct Os {
    nosync: bool,
}

macro_rules! delegate_vfs {
    ($t:ty, $nosync:expr) => {
        impl Vfs for $t {
            fn create(&self, path: &str) -> Result<Box<dyn VFile>> {
                Os { nosync: $nosync }.create(path)
            }
            fn open(&self, path: &str) -> Result<Box<dyn VFile>> {
                Os { nosync: $nosync }.open(path)
            }
            fn exists(&self, path: &str) -> bool {
                Os { nosync: $nosync }.exists(path)
            }
            fn remove(&self, path: &str) -> Result<()> {
                Os { nosync: $nosync }.remove(path)
            }
            fn rename(&self, from: &str, to: &str) -> Result<()> {
                Os { nosync: $nosync }.rename(from, to)
            }
            fn keep_owner(&self, from: &str, to: &str) -> Result<()> {
                Os { nosync: $nosync }.keep_owner(from, to)
            }
            fn list(&self, dir: &str) -> Result<Vec<String>> {
                Os { nosync: $nosync }.list(dir)
            }
            fn mkdir_all(&self, dir: &str) -> Result<()> {
                Os { nosync: $nosync }.mkdir_all(dir)
            }
            fn sync_dir(&self, dir: &str) -> Result<()> {
                Os { nosync: $nosync }.sync_dir(dir)
            }
            fn lock_store(&self, dir: &str) -> Result<StoreLock> {
                Os { nosync: $nosync }.lock_store(dir)
            }
            fn lock_store_reading(&self, dir: &str) -> Result<StoreLock> {
                Os { nosync: $nosync }.lock_store_reading(dir)
            }
            fn try_exists(&self, path: &str) -> Result<bool> {
                Os { nosync: $nosync }.try_exists(path)
            }
            fn open_read(&self, path: &str) -> Result<Box<dyn VFile>> {
                Os { nosync: $nosync }.open_read(path)
            }
            fn link_or_copy(&self, from: &str, to: &str) -> Result<()> {
                Os { nosync: $nosync }.link_or_copy(from, to)
            }
        }
    };
}
delegate_vfs!(OsVfs, false);
delegate_vfs!(UnsyncedOsVfs, true);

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
    /// This file is never synced (the store was opened with [`UnsyncedOsVfs`]).
    nosync: bool,
    f: std::fs::File,
    len: u64,
    /// The file's size on disk when it is preallocated (at least `len`), and the step it
    /// grows by (0: not preallocated, `cap` is `len`).
    cap: u64,
    step: u64,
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
        if self.step > 0 && self.len + data.len() as u64 > self.cap {
            self.grow(data.len() as u64)?;
        }
        self.f.write_all(data)?;
        self.len += data.len() as u64;
        Ok(())
    }
    fn sync(&mut self) -> Result<()> {
        if self.nosync || no_sync() {
            return Ok(());
        }
        Ok(self.f.sync_data()?)
    }
    fn syncer(&self) -> Option<Syncer> {
        let f = self.f.try_clone().ok()?;
        let nosync = self.nosync;
        Some(Box::new(move || if nosync || no_sync() { Ok(()) } else { Ok(f.sync_data()?) }))
    }
    fn truncate(&mut self, len: u64) -> Result<()> {
        use std::io::{Seek, SeekFrom};
        self.f.set_len(len)?;
        self.f.seek(SeekFrom::Start(len))?;
        self.len = len;
        self.cap = len;
        Ok(())
    }
    fn seal(&mut self) {
        if self.cap > self.len {
            // Only zeros are cut: a failure leaves them, which recovery cuts off too.
            if self.f.set_len(self.len).is_ok() {
                self.cap = self.len;
            }
        }
        self.step = 0;
    }
    fn preallocate(&mut self, bytes: u64) {
        // Unix only: Windows' positioned writes move the cursor the appends rely on.
        self.step = if cfg!(unix) { bytes } else { 0 };
    }
}

impl OsFile {
    /// Zero-fill the file up to the next multiple of `step` past the end of `need` more
    /// bytes, and persist the new length and the zeros, so that later syncs of appends
    /// within it persist data alone. A failure leaves the file as it was or longer; the
    /// appended length is unchanged.
    #[cfg(unix)]
    fn grow(&mut self, need: u64) -> Result<()> {
        use std::os::unix::fs::FileExt;
        let want = (self.len + need).div_ceil(self.step) * self.step;
        let zeros = vec![0u8; (1 << 20).min((want - self.cap) as usize)];
        let mut at = self.cap.max(self.len);
        while at < want {
            let n = zeros.len().min((want - at) as usize);
            self.f.write_all_at(&zeros[..n], at)?;
            at += n as u64;
        }
        if !(self.nosync || no_sync()) {
            self.f.sync_all()?;
        }
        self.cap = want;
        Ok(())
    }
    #[cfg(not(unix))]
    fn grow(&mut self, _need: u64) -> Result<()> {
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

impl Vfs for Os {
    fn link_or_copy(&self, from: &str, to: &str) -> Result<()> {
        match std::fs::hard_link(os_path(from).as_ref(), os_path(to).as_ref()) {
            Ok(()) => Ok(()),
            Err(_) => copy_file(self, from, to),
        }
    }
    fn create(&self, path: &str) -> Result<Box<dyn VFile>> {
        let f = private_file().read(true).write(true).create(true).truncate(true).open(os_path(path).as_ref())?;
        Ok(Box::new(OsFile { nosync: self.nosync, f, len: 0, cap: 0, step: 0 }))
    }
    fn keep_owner(&self, from: &str, to: &str) -> Result<()> {
        let was = std::fs::metadata(os_path(from).as_ref())?;
        std::fs::set_permissions(os_path(to).as_ref(), was.permissions())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            // (only a privileged process may give a file away; for the others it is theirs already)
            let _ = std::os::unix::fs::chown(os_path(to).as_ref(), Some(was.uid()), Some(was.gid()));
        }
        Ok(())
    }
    fn open(&self, path: &str) -> Result<Box<dyn VFile>> {
        use std::io::{Seek, SeekFrom};
        let mut f = std::fs::OpenOptions::new().read(true).write(true).open(os_path(path).as_ref())?;
        let len = f.seek(SeekFrom::End(0))?;
        Ok(Box::new(OsFile { nosync: self.nosync, f, len, cap: len, step: 0 }))
    }
    fn exists(&self, path: &str) -> bool {
        std::path::Path::new(os_path(path).as_ref()).exists()
    }
    fn try_exists(&self, path: &str) -> Result<bool> {
        Ok(std::path::Path::new(os_path(path).as_ref()).try_exists()?)
    }
    fn open_read(&self, path: &str) -> Result<Box<dyn VFile>> {
        use std::io::{Seek, SeekFrom};
        let mut f = std::fs::File::open(os_path(path).as_ref())?;
        let len = f.seek(SeekFrom::End(0))?;
        Ok(Box::new(OsFile { nosync: self.nosync, f, len, cap: len, step: 0 }))
    }
    fn lock_store_reading(&self, dir: &str) -> Result<StoreLock> {
        let path = join(dir, LOCK_FILE);
        // A directory with no lock file has never been opened by a process that wrote to it.
        let f = match std::fs::File::open(os_path(&path).as_ref()) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(StoreLock::none()),
            Err(e) => return Err(e.into()),
        };
        let key = std::fs::canonicalize(os_path(&path).as_ref()).unwrap_or_else(|_| std::path::PathBuf::from(&path));
        let in_use = || Error::InUse(format!("store {dir} is open in another process; one process opens a store at a time"));
        if !HELD_HERE.lock().unwrap_or_else(|e| e.into_inner()).insert(key.clone()) {
            return Err(in_use());
        }
        let started = std::time::Instant::now();
        loop {
            match try_lock_store(&f) {
                Ok(()) => return Ok(StoreLock { _file: Some(f), here: Some(key) }),
                Err(std::fs::TryLockError::WouldBlock) if started.elapsed() < reading_wait(&path) => {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                Err(e) => {
                    HELD_HERE.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
                    return match e {
                        std::fs::TryLockError::WouldBlock => Err(in_use()),
                        std::fs::TryLockError::Error(e) => Err(e.into()),
                    };
                }
            }
        }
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
        Ok(private_dirs(std::path::Path::new(os_path(dir).as_ref()))?)
    }
    fn sync_dir(&self, dir: &str) -> Result<()> {
        #[cfg(unix)]
        if !(self.nosync || no_sync()) {
            std::fs::File::open(dir)?.sync_all()?;
        }
        #[cfg(not(unix))]
        let _ = dir;
        Ok(())
    }
    fn lock_store(&self, dir: &str) -> Result<StoreLock> {
        use std::io::{Read, Seek, SeekFrom, Write};
        let path = join(dir, LOCK_FILE);
        let mut f = private_file().read(true).write(true).create(true).truncate(false).open(os_path(&path).as_ref())?;
        let key = std::fs::canonicalize(os_path(&path).as_ref()).unwrap_or_else(|_| std::path::PathBuf::from(&path));
        let in_use = |holder: String| Error::InUse(format!("store {dir} is open in {holder}; one process opens a store at a time"));
        if !HELD_HERE.lock().unwrap_or_else(|e| e.into_inner()).insert(key.clone()) {
            return Err(in_use(format!("this process (pid {})", std::process::id())));
        }
        // From here the entry in HELD_HERE is ours: a failure removes it.
        let release = |key: &std::path::PathBuf| {
            HELD_HERE.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
        };
        let started = std::time::Instant::now();
        loop {
            match try_lock_store(&f) {
                Ok(()) => {
                    let r = f.set_len(0).and_then(|()| f.seek(SeekFrom::Start(0))).and_then(|_| f.write_all(format!("{}\n", std::process::id()).as_bytes()));
                    if let Err(e) = r {
                        release(&key);
                        return Err(e.into());
                    }
                    return Ok(StoreLock { _file: Some(f), here: Some(key) });
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    let _ = f.seek(SeekFrom::Start(0));
                    let mut text = String::new();
                    let _ = f.read_to_string(&mut text);
                    match text.trim().parse::<u32>() {
                        // This process holds no hold of the store (HELD_HERE said so): the lock the system still
                        // shows is a copy of the file in a child that has not executed yet.
                        Ok(pid) if pid == std::process::id() && started.elapsed() < FORK_COPY_WAIT => {
                            std::thread::sleep(std::time::Duration::from_millis(2));
                        }
                        other => {
                            release(&key);
                            let holder = match other {
                                Ok(pid) if pid == std::process::id() => format!("this process (pid {pid})"),
                                Ok(pid) => format!("process {pid}"),
                                Err(_) => "another process (its lock file names none yet)".to_string(),
                            };
                            return Err(in_use(holder));
                        }
                    }
                }
                Err(std::fs::TryLockError::Error(e)) => {
                    release(&key);
                    return Err(Error::Io(e));
                }
            }
        }
    }
}

#[cfg(all(test, unix))]
mod modes {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// What the file system makes for a store is its user's alone (with the usual umask 022 it
    /// was readable by every account).
    #[test]
    fn files_and_directories_of_a_store_are_owner_only() {
        let root = std::env::temp_dir().join(format!("olv-vfs-modes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let dir = root.join("a").join("b");
        let d = dir.to_string_lossy().to_string();
        let v = OsVfs::arc();
        v.mkdir_all(&d).unwrap();
        v.create(&join(&d, "table")).unwrap();
        drop(v.lock_store(&d).unwrap());
        for p in [root.join("a"), dir.clone(), dir.join("table"), dir.join(LOCK_FILE)] {
            let m = std::fs::metadata(&p).unwrap().permissions().mode() & 0o077;
            assert_eq!(m, 0, "{}", p.display());
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A temporary file at a name someone could guess: a link put there is not written through.
    #[test]
    fn a_new_private_file_does_not_follow_a_link() {
        let root = std::env::temp_dir().join(format!("olv-vfs-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("target"), "keep").unwrap();
        std::os::unix::fs::symlink(root.join("target"), root.join("tmp")).unwrap();
        use std::io::Write;
        create_new_private(&root.join("tmp")).unwrap().write_all(b"new").unwrap();
        assert_eq!(std::fs::read_to_string(root.join("target")).unwrap(), "keep");
        assert_eq!(std::fs::metadata(root.join("tmp")).unwrap().permissions().mode() & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(&root);
    }
}
