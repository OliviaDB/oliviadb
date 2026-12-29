// SPDX-License-Identifier: Apache-2.0
//! Key hierarchy and crypto-shredding.
//!
//! ```text
//! master key (key file or external KMS/HSM; never in the log or the tables)
//!   └─ KEK per tenant, subject (entity) or thread: random 256-bit, stored wrapped by the
//!      master key, one file per KEK in the key directory (outside the log and backups)
//!        └─ DEK per record: random, wrapped by one or more KEKs in the record header
//! ```
//!
//! Record bodies are sealed with XChaCha20-Poly1305 before they reach the write-ahead
//! log. Destroying a KEK (deleting its file and syncing the directory) makes the records it protects
//! undecryptable in the log, the tables and backups made after it. A backup of the keys
//! taken earlier still holds the key until that backup is destroyed.
//! A record about several subjects whose text cannot be split is sealed with its DEK
//! split into XOR shares, one per subject KEK (and the thread KEK): destroying any of
//! them destroys the record.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hmac::{Hmac, Mac};
use oliviadb_core::sync::{MutexExt, RwLockExt};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, RwLock};

#[derive(Debug)]
pub enum CryptoError {
    /// A key the data needs has been destroyed (the data is erased).
    Shredded(String),
    /// A key the data needs is not in the key directory and no erasure removed it: the path
    /// of the missing file.
    Lost(String),
    Io(String),
    Integrity(String),
}

/// The words every message about one lost or damaged data key holds, before the file's name.
pub const DATA_KEY_FILE: &str = "the data key file keys/";

impl CryptoError {
    /// A key that should be there and cannot be used: what it protects is unreadable until the
    /// file is put back.
    pub fn is_missing_key(&self) -> bool {
        matches!(self, CryptoError::Lost(_) | CryptoError::Integrity(_))
    }

    /// What stands where a sealed text would, in an answer of many records.
    pub fn unreadable(&self) -> String {
        format!("[unreadable: {}]", self.for_caller())
    }

    /// The error without the key file's name and path: the name says whose key it is. The
    /// start and the check (`GET /v1/admin/check`) name the file.
    fn for_caller(&self) -> String {
        let all = self.to_string();
        match self {
            CryptoError::Shredded(_) => all,
            _ => oliviadb_core::error::without_files(&all).unwrap_or(all),
        }
    }
}

impl std::fmt::Display for CryptoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CryptoError::Shredded(k) => write!(f, "key {k} has been destroyed"),
            CryptoError::Lost(path) => write!(
                f,
                "key store: the data key file {path} is missing and no erasure of it is recorded; nothing was changed: put the file back from a backup of the keys"
            ),
            CryptoError::Io(e) => write!(f, "key store: {e}"),
            CryptoError::Integrity(e) => write!(f, "integrity: {e}"),
        }
    }
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("operating system random source");
    b
}

fn aead(key: &[u8; 32]) -> XChaCha20Poly1305 {
    XChaCha20Poly1305::new(key.into())
}

/// Seal `plain` under `key` with associated data `ad`: nonce ‖ ciphertext ‖ tag.
pub fn seal_raw(key: &[u8; 32], plain: &[u8], ad: &[u8]) -> Vec<u8> {
    let nonce: [u8; 24] = random();
    let mut out = nonce.to_vec();
    out.extend(aead(key).encrypt(&XNonce::from(nonce), Payload { msg: plain, aad: ad }).expect("encryption"));
    out
}

/// Deterministic sealing (the nonce derived from the key, `ad` and `plain`): equal inputs
/// give equal output, so a sealed value can serve as a stable opaque name that only the
/// key holder can open.
pub fn seal_det(key: &[u8; 32], plain: &[u8], ad: &[u8]) -> Vec<u8> {
    let mut m = ad.to_vec();
    m.push(0);
    m.extend_from_slice(plain);
    let nonce: [u8; 24] = hmac(key, &m)[..24].try_into().unwrap();
    let mut out = nonce.to_vec();
    out.extend(aead(key).encrypt(&XNonce::from(nonce), Payload { msg: plain, aad: ad }).expect("encryption"));
    out
}

pub fn open_raw(key: &[u8; 32], sealed: &[u8], ad: &[u8]) -> Result<Vec<u8>, CryptoError> {
    if sealed.len() < 24 + 16 {
        return Err(CryptoError::Integrity("sealed data too short".into()));
    }
    let nonce: [u8; 24] = sealed[..24].try_into().expect("24 bytes, checked above");
    aead(key).decrypt(&XNonce::from(nonce), Payload { msg: &sealed[24..], aad: ad }).map_err(|_| CryptoError::Integrity("authentication failed".into()))
}

pub fn hmac(key: &[u8; 32], data: &[u8]) -> [u8; 32] {
    let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(key).unwrap();
    m.update(data);
    m.finalize().into_bytes().into()
}

/// A sealed record body: the DEK wrapped (as XOR shares) by every named KEK.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Sealed {
    /// (KEK id, wrapped share of the DEK).
    pub wraps: Vec<(String, Vec<u8>)>,
    pub body: Vec<u8>,
}

/// Told of every file the key store writes or removes (a replica node copies the key
/// store to its standby; `None`: the file was removed). Called after the change is durable
/// here and before the key is used.
pub trait KeyMirror: Send + Sync {
    fn changed(&self, file: &str, contents: Option<&[u8]>);

    /// [`KeyMirror::changed`] for many files at once, for a mirror that can take them in one
    /// step: a commit for each of a thousand keys holds up whoever waits for the mirror.
    fn changed_all(&self, files: &[(String, Option<Vec<u8>>)]) {
        for (file, contents) in files {
            self.changed(file, contents.as_deref());
        }
    }
}

/// Changes a caller tells the mirror of itself, in one [`KeyMirror::changed_all`].
type Changes = Mutex<Vec<(String, Option<Vec<u8>>)>>;

/// A write into the key directory that failed, for the operator: file and cause, with the
/// times of the last log line and the last probe of the directory.
struct WriteFault {
    text: String,
    logged: std::time::Instant,
    probed: std::time::Instant,
}

/// How long the log keeps quiet about a repeated key-store write failure.
const FAULT_LOG_EVERY: std::time::Duration = std::time::Duration::from_secs(60);
/// How often the directory is tried again while a failure is held (a probe is one small
/// file, written, synced and removed).
const FAULT_PROBE_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

/// Whether the text of an I/O error says that the disk (or the quota) is full: the operating
/// systems' own texts (No space left on device, Disk quota exceeded, the Windows disk-full texts).
pub fn is_disk_full(cause: &str) -> bool {
    ["No space left on device", "Disk quota exceeded", "not enough space on the disk", "disk is full", "(os error 28)", "(os error 112)", "(os error 122)"]
        .iter()
        .any(|t| cause.contains(t))
}

/// The key directory: KEKs wrapped by the master key, one file each.
pub struct KeyStore {
    dir: PathBuf,
    master: [u8; 32],
    cache: RwLock<HashMap<String, Option<[u8; 32]>>>,
    /// Serialises the slow path (file read, creation) of one KEK: the lock of each KEK being
    /// looked up, so that creating the keys of different subjects does not queue (issue 309).
    slow: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// Makes the directory entries of the key files durable, one sync for every key created
    /// while the previous sync ran.
    dir_sync: GroupSync,
    mirror: Option<std::sync::Arc<dyn KeyMirror>>,
    /// Keys the store holds records under whose file was missing at the open: none is made
    /// anew in their place ([`KeyStore::expect`]).
    lost: RwLock<std::collections::HashSet<String>>,
    /// The last write into the key directory that failed (a full disk), until one works again.
    fault: Mutex<Option<WriteFault>>,
    /// Test hook: the OS error number every write into the key directory fails with.
    #[doc(hidden)]
    inject: std::sync::atomic::AtomicI32,
    /// Runs once between the read of a key file and the cache of its key.
    #[cfg(test)]
    pause: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

fn file_name(id: &str) -> String {
    // KEK ids are surrogate ids; hex-encode to keep any byte out of path syntax.
    id.bytes().map(|b| format!("{b:02x}")).collect()
}

/// A file name is at most 255 bytes. The longest id a key file can be named after (its
/// temporary file is the hex and `.tmp`), and the longest a tombstone can.
const LONGEST_KEY_ID: usize = 125;
const LONGEST_TOMBSTONE_ID: usize = 122;

/// The id a longer one goes by on disk: `#` (no id starts with it) and its SHA-256. It names
/// the file and binds the wrapped key, so to whoever reads the directory (the backup check of
/// an earlier version too) it is an ordinary key.
fn short_id(id: &str, longest: usize) -> std::borrow::Cow<'_, str> {
    if id.len() <= longest {
        return id.into();
    }
    use sha2::Digest;
    format!("#{}", Sha256::digest(id.as_bytes()).iter().map(|b| format!("{b:02x}")).collect::<String>()).into()
}

fn key_file(id: &str) -> String {
    file_name(&short_id(id, LONGEST_KEY_ID))
}

fn tombstone_file(id: &str) -> String {
    format!("{}.destroyed", file_name(&short_id(id, LONGEST_TOMBSTONE_ID)))
}

impl KeyStore {
    /// Open (or create) the key directory with this master key. A directory it creates
    /// has mode 0700 (Unix), whatever the umask.
    pub fn at(dir: &Path, master: [u8; 32]) -> Result<KeyStore, CryptoError> {
        private_dir(dir)?;
        // A key of an earlier process that stopped before its directory sync is in use from now on.
        sync_left_over(dir)?;
        Ok(KeyStore {
            dir: dir.to_path_buf(),
            master,
            cache: RwLock::new(HashMap::new()),
            slow: Mutex::new(HashMap::new()),
            dir_sync: GroupSync::default(),
            mirror: None,
            lost: RwLock::default(),
            fault: Mutex::new(None),
            inject: std::sync::atomic::AtomicI32::new(0),
            #[cfg(test)]
            pause: Default::default(),
        })
    }

    /// The store holds records under the key `id`. When its file is missing without an
    /// erasure, the key is lost: it is never created anew, and the file it would be is
    /// returned. A file that is there but does not open is returned too.
    pub fn expect(&self, id: &str) -> Option<String> {
        match self.kek_slow(id, false, false, None) {
            Ok(_) | Err(CryptoError::Shredded(_)) => None,
            Err(e) => {
                if matches!(e, CryptoError::Lost(_)) {
                    self.lost.write_ok().insert(id.into());
                }
                Some(format!("{}: {e}", self.dir.join(key_file(id)).display()))
            }
        }
    }

    /// Whether the key `id` has a file or the record of its erasure.
    pub fn present(&self, id: &str) -> bool {
        self.cache.read_ok().contains_key(id) || self.dir.join(key_file(id)).exists() || self.tombstone(id).exists()
    }

    fn tombstone(&self, id: &str) -> PathBuf {
        self.dir.join(tombstone_file(id))
    }

    /// The key files that do not open under the master key, each named. When none of several
    /// opens it is the master key that is wrong, and that is the error.
    pub fn damaged(&self) -> Result<Vec<String>, CryptoError> {
        let (keys, out) = self.unopened()?;
        if keys > 1 && out.len() == keys {
            return Err(Self::not_the_master(keys));
        }
        Ok(out)
    }

    /// For a caller that refuses to open rather than serve what it can: an error when the
    /// directory holds data keys and the master key opens none of them.
    pub fn check_master(&self) -> Result<(), CryptoError> {
        let (keys, out) = self.unopened()?;
        if keys > 0 && out.len() == keys {
            return Err(Self::not_the_master(keys));
        }
        Ok(())
    }

    fn not_the_master(keys: usize) -> CryptoError {
        CryptoError::Integrity(format!(
            "master.key does not open any of the {keys} data keys: it is damaged or not the master key of this directory; put back its own one (a backup of the data directory holds it)"
        ))
    }

    /// (data keys there are, the files of those that do not open).
    fn unopened(&self) -> Result<(usize, Vec<String>), CryptoError> {
        let mut out = vec![];
        let mut keys = 0;
        for e in std::fs::read_dir(&self.dir).map_err(|e| CryptoError::Io(e.to_string()))? {
            let e = e.map_err(|e| CryptoError::Io(e.to_string()))?;
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(id) = key_id(&name) else { continue };
            if self.tombstone(&id).exists() {
                continue;
            }
            keys += 1;
            let ok = std::fs::read(e.path()).ok().and_then(|w| open_raw(&self.master, &w, id.as_bytes()).ok()).is_some_and(|k| k.len() == 32);
            if !ok {
                out.push(e.path().display().to_string());
            }
        }
        out.sort();
        Ok((keys, out))
    }

    /// Remove the key files whose erasure is recorded: an erasure that stopped between its
    /// record and the removal is finished here.
    pub fn finish_erasures(&self) -> Result<(), CryptoError> {
        let mut removed = false;
        for e in std::fs::read_dir(&self.dir).map_err(|e| CryptoError::Io(e.to_string()))? {
            let file = e.map_err(|e| CryptoError::Io(e.to_string()))?.file_name().to_string_lossy().into_owned();
            let Some(id) = key_id(&file) else { continue };
            if self.tombstone(&id).try_exists().map_err(|e| CryptoError::Io(e.to_string()))? {
                wipe(&self.dir.join(&file))?;
                removed = true;
                if let Some(m) = &self.mirror {
                    m.changed(&file, None);
                }
            }
        }
        if removed {
            sync_dir(&self.dir)?;
        }
        Ok(())
    }

    /// Report every change of the directory to `m`.
    pub fn set_mirror(&mut self, m: std::sync::Arc<dyn KeyMirror>) {
        self.mirror = Some(m);
    }

    /// Read the master key from `path`, creating a random one on first use. The file is
    /// created with mode 0600 (Unix) whatever the umask, never through a symbolic link and
    /// never over an existing file; an existing key file that others than its owner can
    /// read or write, or that is not a regular file, is refused (fail closed: the key may
    /// have been read; rotate it).
    pub fn master_from_file(path: &Path) -> Result<[u8; 32], CryptoError> {
        Self::master_file(path, true)
    }

    /// Offline schema validation is read-only. Missing material must not
    /// initialize a new store or be mistaken for an erased subject.
    pub fn existing(dir: &Path, master: &Path) -> Result<KeyStore, CryptoError> {
        if !dir.is_dir() {
            return Err(CryptoError::Io("missing subject key directory".into()));
        }
        Self::at(dir, Self::master_file(master, false)?)
    }

    fn master_file(path: &Path, create: bool) -> Result<[u8; 32], CryptoError> {
        match std::fs::symlink_metadata(path) {
            Ok(md) => {
                if !md.is_file() {
                    return Err(CryptoError::Io(format!("{}: the master key is not a regular file", path.display())));
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mode = md.permissions().mode() & 0o777;
                    if mode & 0o077 != 0 {
                        return Err(CryptoError::Io(format!(
                            "{}: the master key has mode {mode:04o}, readable or writable by others than its owner; make it 0600 (chmod 600) and rotate it if others could read it",
                            path.display()
                        )));
                    }
                }
                let b = std::fs::read(path).map_err(|e| CryptoError::Io(e.to_string()))?;
                if create {
                    // Its creator may have stopped before the directory sync below.
                    sync_left_over(parent_of(path))?;
                }
                <[u8; 32]>::try_from(b.as_slice())
                    .map_err(|_| CryptoError::Io(format!("{}: a master key is 32 bytes, this file has {}", path.display(), b.len())))
            }
            Err(e) if create && e.kind() == std::io::ErrorKind::NotFound => {
                // A new key in the place of a lost one opens nothing that is stored.
                if let Some((used, hint)) = store_beside(parent_of(path))? {
                    return Err(CryptoError::Io(format!(
                        "{}: the master key file is missing, and {} holds data sealed under it; none was made in its place. Put the file back: a backup of the data directory (`oliviadb backup --server-dir`) holds it as master.key.{hint}",
                        path.display(),
                        used.display()
                    )));
                }
                if let Some(d) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
                    private_dir(d)?;
                }
                let k: [u8; 32] = random();
                // What is encrypted under this key may be on the disk before anything else syncs this
                // directory, and a file's sync does not sync its name (fsync(2)).
                publish_key(path, &k)?;
                if let Err(e) = sync_dir(parent_of(path)) {
                    // A key that may be only in the page cache must not be found and used by the
                    // next start: a later sync can report success without having written it.
                    let _ = std::fs::remove_file(path);
                    return Err(e);
                }
                Ok(k)
            }
            Err(e) => Err(CryptoError::Io(format!("{}: {e}", path.display()))),
        }
    }

    /// The KEK `id`, created if `create` and absent. `Shredded` once destroyed.
    pub fn kek(&self, id: &str, create: bool) -> Result<[u8; 32], CryptoError> {
        // The hot path (every seal and open of a state item) is a shared lock; only a KEK not
        // yet cached takes the slow path, one thread per KEK: two threads creating the same
        // KEK would share its temporary file (one rename would fail, or the two would differ).
        if let Some(c) = self.cache.read_ok().get(id) {
            return c.ok_or_else(|| CryptoError::Shredded(id.into()));
        }
        self.alone(id, || self.kek_slow(id, create, true, None))
    }

    /// [`KeyStore::kek`] with `create` for many new KEKs at once: each file is synced to
    /// disk, and side by side their directory syncs are shared.
    pub fn create_many(&self, ids: &[String]) -> Result<(), CryptoError> {
        // The mirror is told once, when all are made: the ids are new, so no other caller can
        // have used one of them meanwhile.
        let made = Changes::default();
        let next = std::sync::atomic::AtomicUsize::new(0);
        let result = std::thread::scope(|s| {
            let work = || -> Result<(), CryptoError> {
                while let Some(id) = ids.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    if self.cache.read_ok().contains_key(id) {
                        continue;
                    }
                    self.alone(id, || self.kek_slow(id, true, true, Some(&made)))?;
                }
                Ok(())
            };
            let threads: Vec<_> = (1..ids.len().min(32)).map(|_| s.spawn(work)).collect();
            let mine = work();
            threads.into_iter().map(|t| t.join().expect("a key thread")).fold(mine, Result::and)
        });
        // Also after an error: what was made is in the directory.
        self.tell(&made);
        result
    }

    fn tell(&self, changes: &Changes) {
        let changes = changes.lock_ok();
        if let Some(m) = &self.mirror
            && !changes.is_empty()
        {
            m.changed_all(&changes);
        }
    }

    /// Take away KEKs under which nothing was ever sealed (made ahead of a write that did
    /// not use it). Unlike [`KeyStore::destroy`] no erasure is recorded.
    pub fn discard(&self, ids: &[String]) {
        let gone = Changes::default();
        for id in ids {
            self.alone(id, || {
                self.cache.write_ok().remove(id);
                if std::fs::remove_file(self.dir.join(key_file(id))).is_ok() {
                    gone.lock_ok().push((key_file(id), None));
                }
            })
        }
        self.tell(&gone);
    }

    /// `f` while no other read or erasure of the KEK `id` runs.
    fn alone<T>(&self, id: &str, f: impl FnOnce() -> T) -> T {
        let lock = self.slow.lock_ok().entry(id.to_string()).or_default().clone();
        let r = {
            let _one = lock.lock_ok();
            f()
        };
        // The entry goes with its last user: taken away while another thread waits on it, a
        // third one would get a lock of its own.
        let mut slow = self.slow.lock_ok();
        if Arc::strong_count(&lock) == 2 {
            slow.remove(id);
        }
        r
    }

    /// One pass over potentially every subject. Do not retain a key per
    /// subject or treat a file read error as a valid empty index entry.
    pub fn open_for_scan(&self, id: &str, sealed: &[u8], ad: &[u8]) -> Result<Vec<u8>, CryptoError> {
        open_raw(&self.kek_slow(id, false, false, None)?, sealed, ad)
    }

    fn kek_slow(&self, id: &str, create: bool, cache: bool, later: Option<&Changes>) -> Result<[u8; 32], CryptoError> {
        if let Some(c) = self.cache.read_ok().get(id) {
            return c.ok_or_else(|| CryptoError::Shredded(id.into()));
        }
        // A directory lists an id by its short name: asked for under that name, it is the same key.
        let path = self.dir.join(key_file(id));
        if self.tombstone(id).try_exists().map_err(|e| CryptoError::Io(e.to_string()))? {
            if cache {
                self.cache.write_ok().insert(id.into(), None);
            }
            return Err(CryptoError::Shredded(id.into()));
        }
        let k = match std::fs::read(&path) {
            Ok(w) => {
                let damaged = |why: String| {
                    CryptoError::Integrity(format!(
                        "the data key file keys/{} does not open under the master key ({why}); put it back from a backup of the keys",
                        key_file(id)
                    ))
                };
                let k = open_raw(&self.master, &w, short_id(id, LONGEST_KEY_ID).as_bytes()).map_err(|e| damaged(e.to_string()))?;
                <[u8; 32]>::try_from(k.as_slice()).map_err(|_| damaged("bad key length".into()))?
            }
            // Only a key that is not there is made: a new one over a key that could not be read would
            // destroy everything sealed under it.
            Err(e) if create && e.kind() == std::io::ErrorKind::NotFound && !self.lost.read_ok().contains(id) => {
                let (k, wrapped) = match self.make_key(id, &path) {
                    Ok(made) => made,
                    Err(e) => return Err(self.write_failed(&path, e, "the data key was not created and the write was not applied")),
                };
                self.write_worked();
                match (later, &self.mirror) {
                    (Some(l), _) => l.lock_ok().push((key_file(id), Some(wrapped.clone()))),
                    (None, Some(m)) => m.changed(&key_file(id), Some(&wrapped)),
                    (None, None) => {}
                }
                k
            }
            // Not cached: the file may be put back while the server runs.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(CryptoError::Lost(format!("keys/{}", key_file(id)))),
            Err(e) => return Err(CryptoError::Io(format!("{}: {e}", path.display()))),
        };
        #[cfg(test)]
        if let Some(pause) = self.pause.lock_ok().take() {
            pause();
        }
        if cache {
            self.cache.write_ok().insert(id.into(), Some(k));
        }
        Ok(k)
    }

    /// A new KEK: written to a temporary file, synced, renamed, its directory entry made
    /// durable. The key and its wrapped form.
    fn make_key(&self, id: &str, path: &Path) -> Result<([u8; 32], Vec<u8>), CryptoError> {
        self.gate()?;
        let k: [u8; 32] = random();
        let tmp = self.dir.join(format!("{}.tmp", key_file(id)));
        // A temporary file left by a crash is not reused (nor followed if a link).
        let _ = std::fs::remove_file(&tmp);
        let mut f = create_private(&tmp)?;
        let wrapped = seal_raw(&self.master, &k, short_id(id, LONGEST_KEY_ID).as_bytes());
        f.write_all(&wrapped).and_then(|_| f.sync_all()).map_err(|e| CryptoError::Io(format!("{}: {e}", tmp.display())))?;
        std::fs::rename(&tmp, path).map_err(|e| CryptoError::Io(format!("{}: {e}", path.display())))?;
        // The file is durable; its directory entry is made durable together with those
        // of the keys created at the same time, before the key is used.
        if let Err(e) = self.dir_sync.commit(|| sync_dir(&self.dir).map_err(|e| e.to_string())) {
            // Not durable, so no later call may find and use it.
            let _ = std::fs::remove_file(path);
            return Err(CryptoError::Io(format!("{}: {e}", self.dir.display())));
        }
        Ok((k, wrapped))
    }

    /// Test hook: every write into the key directory fails with this operating system error
    /// number (28 is a full disk on Unix) until it is set to 0.
    #[doc(hidden)]
    pub fn inject_write_error(&self, os_error: i32) {
        self.inject.store(os_error, std::sync::atomic::Ordering::Relaxed);
    }

    fn gate(&self) -> Result<(), CryptoError> {
        match self.inject.load(std::sync::atomic::Ordering::Relaxed) {
            0 => Ok(()),
            n => Err(CryptoError::Io(format!("{}: {} (injected)", self.dir.display(), std::io::Error::from_raw_os_error(n)))),
        }
    }

    /// A write into the key directory failed: held for `/healthz` and the metrics
    /// ([`KeyStore::write_fault`]) and written to the log (the file and the cause) at most once
    /// a minute. What the caller gets names a full disk and no path of the server.
    fn write_failed(&self, file: &Path, e: CryptoError, left: &str) -> CryptoError {
        let CryptoError::Io(cause) = &e else { return e };
        let now = std::time::Instant::now();
        let mut held = self.fault.lock_ok();
        let quiet = held.as_ref().is_some_and(|f| now.duration_since(f.logged) < FAULT_LOG_EVERY);
        if !quiet {
            let _ = writeln!(
                std::io::stderr().lock(),
                "oliviadb: key store: cannot write into the key directory ({}): {cause}; writes that need a new data key fail with 503 until it works (GET /healthz says so)",
                file.display()
            );
        }
        let probed = held.as_ref().map_or(now, |f| f.probed);
        *held = Some(WriteFault {
            text: format!("{}: {cause}", file.display()),
            logged: if quiet { held.as_ref().map_or(now, |f| f.logged) } else { now },
            probed,
        });
        if is_disk_full(cause) { CryptoError::Io(format!("the disk is full; {left} (the server's log names the file)")) } else { e }
    }

    fn write_worked(&self) {
        *self.fault.lock_ok() = None;
    }

    /// The failure of the last write into the key directory, with file and cause, while the
    /// directory still does not take a write. Held after a data key could not be created; when
    /// it is held the directory is tried again at most every five seconds with one small file,
    /// so a probe that asks (`/healthz`, the metrics) sees the end of it without a write.
    pub fn write_fault(&self) -> Option<String> {
        let due = {
            let mut held = self.fault.lock_ok();
            let f = held.as_mut()?;
            if f.probed.elapsed() < FAULT_PROBE_EVERY {
                return Some(f.text.clone());
            }
            f.probed = std::time::Instant::now();
            true
        };
        if due && self.probe().is_ok() {
            self.write_worked();
            return None;
        }
        self.fault.lock_ok().as_ref().map(|f| f.text.clone())
    }

    fn probe(&self) -> Result<(), CryptoError> {
        self.gate()?;
        let path = self.dir.join(format!(".probe-{:016x}.tmp", u64::from_le_bytes(random::<8>())));
        let r = create_private(&path).and_then(|mut f| f.write_all(&[0u8; 4096]).and_then(|_| f.sync_all()).map_err(|e| CryptoError::Io(e.to_string())));
        let _ = std::fs::remove_file(&path);
        r
    }

    /// Destroy KEK `id`. A tombstone (no key material) records the erasure and is durable
    /// before the file goes, so that a stop in between never reads as a lost key: from the
    /// tombstone on the key is gone for every reader, and the next open removes the file.
    /// Returns after both are durable.
    pub fn destroy(&self, id: &str) -> Result<bool, CryptoError> {
        // A read under way would put the key back into the cache.
        self.alone(id, || self.destroy_alone(id))
    }

    fn destroy_alone(&self, id: &str) -> Result<bool, CryptoError> {
        let path = self.dir.join(key_file(id));
        // A file system error must not read as "no key": the key would stay on disk.
        let existed = path.try_exists().map_err(|e| CryptoError::Io(e.to_string()))?;
        let tomb = self.tombstone(id);
        self.gate()
            .and_then(|()| {
                oliviadb_core::vfs::private_file()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .open(&tomb)
                    .and_then(|f| f.sync_all())
                    .map_err(|e| CryptoError::Io(format!("{}: {e}", tomb.display())))
            })
            .map_err(|e| self.write_failed(&tomb, e, "the data key was not destroyed"))?;
        sync_dir(&self.dir)?;
        self.cache.write_ok().insert(id.into(), None);
        if let Some(m) = &self.mirror {
            m.changed(&tombstone_file(id), Some(b""));
        }
        if existed {
            wipe(&path)?;
            sync_dir(&self.dir)?;
        }
        if let Some(m) = &self.mirror {
            m.changed(&key_file(id), None);
        }
        Ok(existed)
    }

    pub fn is_destroyed(&self, id: &str) -> bool {
        matches!(self.kek(id, false), Err(CryptoError::Shredded(_)))
    }

    /// Seal `plain` so that every KEK in `keks` is needed to open it.
    pub fn seal(&self, keks: &[String], plain: &[u8], ad: &[u8]) -> Result<Sealed, CryptoError> {
        assert!(!keks.is_empty());
        let dek: [u8; 32] = random();
        let mut acc = dek;
        let mut wraps = vec![];
        for (n, id) in keks.iter().enumerate() {
            let share: [u8; 32] = if n + 1 == keks.len() { acc } else { random() };
            if n + 1 < keks.len() {
                for (a, s) in acc.iter_mut().zip(share.iter()) {
                    *a ^= s;
                }
            }
            let kek = self.kek(id, true)?;
            wraps.push((id.clone(), seal_raw(&kek, &share, ad)));
        }
        Ok(Sealed { wraps, body: seal_raw(&dek, plain, ad) })
    }

    pub fn open(&self, s: &Sealed, ad: &[u8]) -> Result<Vec<u8>, CryptoError> {
        // The DEK is the XOR of the shares unwrapped from every KEK. A record without any
        // wrap has no DEK at all: refuse it, never fall back to a key of zeros (anyone could
        // forge such a record without holding a KEK).
        let mut dek: Option<[u8; 32]> = None;
        let keks: Vec<_> = s.wraps.iter().map(|(id, _)| self.kek(id, false)).collect();
        if let Some(Err(CryptoError::Shredded(id))) = keks.iter().find(|k| matches!(k, Err(CryptoError::Shredded(_)))) {
            return Err(CryptoError::Shredded(id.clone()));
        }
        for ((id, w), kek) in s.wraps.iter().zip(keks) {
            let kek = kek?;
            let share = open_raw(&kek, w, ad)?;
            let share: [u8; 32] =
                share.as_slice().try_into().map_err(|_| CryptoError::Integrity(format!("key share under {id} is {} bytes, not 32", share.len())))?;
            match dek.as_mut() {
                None => dek = Some(share),
                Some(d) => d.iter_mut().zip(share.iter()).for_each(|(d, x)| *d ^= x),
            }
        }
        let dek = dek.ok_or_else(|| CryptoError::Integrity("sealed record has no key wrap".into()))?;
        open_raw(&dek, &s.body, ad)
    }
}

/// What shows that data sealed under keys of this master key may be there: `dir` itself (a memory
/// directory) or its `memory` directory (a server's data directory) has a key directory with keys
/// in it, or a tree of a store. With the path, the hint the refusal gives.
///
/// The agent-state tree alone, with no key directory and no list of trees (opening a memory makes
/// both), is what an offline schema step leaves, holding the schema record in the clear; it is also
/// what `oliviadb restore --store` leaves of a server's tree. Its content tells the two apart.
fn store_beside(dir: &Path) -> Result<Option<(PathBuf, String)>, CryptoError> {
    for base in [dir.to_path_buf(), dir.join("memory")] {
        let keys = base.join("keys");
        match std::fs::read_dir(&keys) {
            Ok(mut d) => {
                if d.next().is_some() {
                    return Ok(Some((keys, String::new())));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(CryptoError::Io(format!("{}: {e}", keys.display()))),
        }
        for tree in ["durable", "session", "state"] {
            let tree_dir = base.join(tree);
            if !exists(&tree_dir.join("CURRENT"))? {
                continue;
            }
            if tree != "state" || exists(&keys)? || exists(&base.join("TREES"))? {
                return Ok(Some((tree_dir, String::new())));
            }
            if holds_records(&tree_dir)? {
                let hint = format!(
                    " If this tree was copied or restored on its own (`oliviadb restore --store`), no key came with it: restore an `oliviadb backup --server-dir` backup of the server it was taken from, or copy that server's `master.key` to {}, its `memory/keys` directory to {}, and write the line `state` to {}.",
                    dir.join("master.key").display(),
                    keys.display(),
                    base.join("TREES").display()
                );
                return Ok(Some((tree_dir, hint)));
            }
        }
    }
    Ok(None)
}

/// Whether the state tree at `tree` holds anything but the catalog (the records of offline schema
/// steps) and the layout registry of native data, both in the clear. Agent state is sealed, and so
/// are native records of data subjects.
fn holds_records(tree: &Path) -> Result<bool, CryptoError> {
    let failed = |e: oliviadb_core::Error| CryptoError::Io(format!("{}: {e}", tree.display()));
    let path = tree.to_str().ok_or_else(|| CryptoError::Io(format!("{}: the path is not UTF-8", tree.display())))?;
    let vfs = oliviadb_core::view::ReadView::arc(oliviadb_core::vfs::OsVfs::arc());
    let clock = std::sync::Arc::new(oliviadb_core::clock::SystemClock);
    let db = oliviadb_core::Db::open(vfs, path, oliviadb_core::Options::default(), clock).map_err(failed)?;
    let mut it = db.iter(u64::MAX);
    // The catalog's namespace is `00 00`.
    it.seek(&[0, 1]).map_err(failed)?;
    while it.valid() && it.key().starts_with(crate::state::NATIVE_LAYOUTS) {
        it.next().map_err(failed)?;
    }
    Ok(it.valid())
}

fn exists(p: &Path) -> Result<bool, CryptoError> {
    p.try_exists().map_err(|e| CryptoError::Io(format!("{}: {e}", p.display())))
}

/// Overwrite a key file before unlinking it (best effort on file systems that update in place).
fn wipe(path: &Path) -> Result<(), CryptoError> {
    if let Ok(len) = std::fs::metadata(path).map(|m| m.len()) {
        let _ = std::fs::write(path, vec![0u8; len as usize]);
    }
    std::fs::remove_file(path).map_err(|e| CryptoError::Io(e.to_string()))
}

/// The key id a file of the key directory is named after (none for tombstones and others).
fn key_id(name: &str) -> Option<String> {
    if name.is_empty() || !name.len().is_multiple_of(2) || !name.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let bytes = (0..name.len()).step_by(2).map(|i| u8::from_str_radix(&name[i..i + 2], 16)).collect::<Result<Vec<_>, _>>().ok()?;
    String::from_utf8(bytes).ok()
}

/// Group commit of an operation that makes everything done before it durable (a directory
/// sync): a caller that arrives while a sync runs waits for the next one, which covers it, and
/// all the callers waiting then share that one sync. A sync that fails fails its caller only.
#[derive(Default)]
pub struct GroupSync {
    state: Mutex<GroupState>,
    done: Condvar,
}

#[derive(Default)]
struct GroupState {
    /// Tickets handed out, and tickets covered by a finished sync.
    issued: u64,
    synced: u64,
    running: bool,
}

impl GroupSync {
    /// Return once a `sync` that started after this call has succeeded. Exactly one caller at
    /// a time runs `sync`; the others wait for it, or for the next one.
    pub fn commit(&self, sync: impl Fn() -> Result<(), String>) -> Result<(), String> {
        let mut g = self.state.lock_ok();
        g.issued += 1;
        let ticket = g.issued;
        loop {
            if g.synced >= ticket {
                return Ok(());
            }
            if !g.running {
                // Lead: this sync covers every ticket issued so far (their files are written).
                g.running = true;
                let covers = g.issued;
                drop(g);
                let r = sync();
                g = self.state.lock_ok();
                g.running = false;
                if r.is_ok() {
                    g.synced = covers;
                }
                self.done.notify_all();
                // A failed sync is the leader's error; the callers it covered sync again.
                r?;
                continue;
            }
            g = self.done.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// A new file of mode 0600 (Unix) whatever the umask; refused when the path exists (a
/// symbolic link included).
/// A new key file at `path`, whole or not there: a process killed while it writes must not
/// leave a short file that no later start can use. Never replaces a file.
fn publish_key(path: &Path, key: &[u8; 32]) -> Result<(), CryptoError> {
    let io = |e: std::io::Error| CryptoError::Io(format!("{}: {e}", path.display()));
    let write = |at: &Path| -> Result<(), CryptoError> {
        let mut f = create_private(at)?;
        f.write_all(key).and_then(|_| f.sync_all()).map_err(io)
    };
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".tmp-{:016x}", u64::from_le_bytes(random::<8>())));
    let tmp = path.with_file_name(name);
    let linked = write(&tmp).map(|()| std::fs::hard_link(&tmp, path));
    let _ = std::fs::remove_file(&tmp);
    match linked? {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(io(e)),
        // A file system without hard links: written in place.
        Err(_) => match create_private(path) {
            Ok(mut f) => f.write_all(key).and_then(|_| f.sync_all()).map_err(|e| {
                let _ = std::fs::remove_file(path);
                io(e)
            }),
            Err(e) => Err(e),
        },
    }
}

fn create_private(path: &Path) -> Result<std::fs::File, CryptoError> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path).map_err(|e| CryptoError::Io(format!("{}: {e}", path.display())))
}

/// The directory, created with mode 0700 (Unix) when it does not exist, whatever the umask
/// (an existing directory is left as it is).
pub fn private_dir(dir: &Path) -> Result<(), CryptoError> {
    if dir.is_dir() {
        return Ok(());
    }
    // Each directory made here is a new name in its parent.
    let made: Vec<&Path> = dir.ancestors().take_while(|d| !d.as_os_str().is_empty() && !d.exists()).collect();
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir).map_err(|e| CryptoError::Io(format!("{}: {e}", dir.display())))?;
    #[cfg(unix)]
    {
        // DirBuilder's mode is filtered by the umask; set it exactly.
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|e| CryptoError::Io(format!("{}: {e}", dir.display())))?;
    }
    // The keys written into it must not be lost with its own name, nor with a parent's.
    for d in made {
        sync_dir(parent_of(d))?;
    }
    Ok(())
}

fn parent_of(path: &Path) -> &Path {
    path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."))
}

/// Sync a directory that may hold names not yet durable. One that cannot be opened for reading or is
/// on a read-only file system holds none of ours.
fn sync_left_over(dir: &Path) -> Result<(), CryptoError> {
    #[cfg(unix)]
    match std::fs::File::open(dir).and_then(|f| f.sync_all()) {
        Err(e) if !matches!(e.kind(), std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem) => {
            return Err(CryptoError::Io(format!("{}: {e}", dir.display())));
        }
        _ => {}
    }
    let _ = dir;
    Ok(())
}

fn sync_dir(dir: &Path) -> Result<(), CryptoError> {
    // A directory cannot be opened as a file on Windows (std::fs::File::open fails with "Access is
    // denied"), so there is no directory sync there; NTFS journals the rename itself.
    #[cfg(unix)]
    {
        std::fs::File::open(dir).and_then(|f| f.sync_all()).map_err(|e| CryptoError::Io(e.to_string()))
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

/// Unpadded base64url.
pub fn b64url(b: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut s = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..(c.len() + 1) {
            s.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    s
}

/// Inverse of [`b64url`]; `None` for characters outside the alphabet.
pub fn unb64url(s: &str) -> Option<Vec<u8>> {
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        } as u32)
    };
    let mut out = vec![];
    for c in s.as_bytes().chunks(4) {
        if c.len() == 1 {
            return None;
        }
        let mut n = 0u32;
        for (i, &x) in c.iter().enumerate() {
            n |= val(x)? << (18 - 6 * i);
        }
        for i in 0..c.len() - 1 {
            out.push((n >> (16 - 8 * i)) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue 309: callers that arrive while a sync runs share the next one, not one sync each.
    #[test]
    fn callers_waiting_on_a_sync_share_the_next_one() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let g = Arc::new(GroupSync::default());
        let syncs = Arc::new(AtomicUsize::new(0));
        let lead = {
            let (g, syncs) = (g.clone(), syncs.clone());
            std::thread::spawn(move || {
                g.commit(|| {
                    syncs.fetch_add(1, Ordering::SeqCst);
                    // Hold the sync until the five others have asked for one.
                    while g.state.lock_ok().issued < 6 {
                        std::thread::yield_now();
                    }
                    Ok(())
                })
            })
        };
        while syncs.load(Ordering::SeqCst) == 0 {
            std::thread::yield_now();
        }
        let waiting: Vec<_> = (0..5)
            .map(|_| {
                let (g, syncs) = (g.clone(), syncs.clone());
                std::thread::spawn(move || {
                    g.commit(|| {
                        syncs.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    })
                })
            })
            .collect();
        lead.join().unwrap().unwrap();
        for w in waiting {
            w.join().unwrap().unwrap();
        }
        assert_eq!(syncs.load(Ordering::SeqCst), 2, "six callers, the running sync and one shared by the five");
    }

    #[test]
    fn a_failed_sync_fails_its_caller_and_the_others_sync_again() {
        let g = GroupSync::default();
        assert_eq!(g.commit(|| Err("disk".into())), Err("disk".into()));
        assert_eq!(g.commit(|| Ok(())), Ok(()));
    }

    #[test]
    fn keys_created_at_once_are_distinct_and_stable() {
        let dir = std::env::temp_dir().join(format!("oliviadb-keys-par-{}", u64::from_le_bytes(random())));
        let ks = Arc::new(KeyStore::at(&dir, random()).unwrap());
        let hs: Vec<_> = (0..16)
            .map(|t| {
                let ks = ks.clone();
                std::thread::spawn(move || (0..8).map(|i| ks.kek(&format!("s:{}", (t + i) % 8), true).unwrap()).collect::<Vec<_>>())
            })
            .collect();
        let all: Vec<Vec<[u8; 32]>> = hs.into_iter().map(|h| h.join().unwrap()).collect();
        for id in 0..8 {
            let k = ks.kek(&format!("s:{id}"), false).unwrap();
            for (t, keys) in all.iter().enumerate() {
                assert_eq!(keys[(id + 8 - t % 8) % 8], k, "every thread saw the one key of s:{id}");
            }
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 8);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shares_and_shredding() {
        let dir = std::env::temp_dir().join(format!("oliviadb-keys-{}", u64::from_le_bytes(random())));
        let ks = KeyStore::at(&dir, random()).unwrap();
        let keks = vec!["s:a".to_string(), "s:b".to_string(), "t:1".to_string()];
        let s = ks.seal(&keks, b"Alice met Bob", b"ad").unwrap();
        assert_eq!(ks.open(&s, b"ad").unwrap(), b"Alice met Bob");
        assert!(ks.open(&s, b"other").is_err());
        let one = ks.seal(&["s:b".to_string()], b"only Bob", b"").unwrap();
        ks.destroy("s:a").unwrap();
        assert!(matches!(ks.open(&s, b"ad"), Err(CryptoError::Shredded(_))));
        assert_eq!(ks.open(&one, b"").unwrap(), b"only Bob");
        // A fresh handle (after restart) still refuses, and never recreates the key.
        let ks2 = KeyStore::at(&dir, ks.master).unwrap();
        assert!(ks2.is_destroyed("s:a"));
        assert!(matches!(ks2.kek("s:a", true), Err(CryptoError::Shredded(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_record_without_key_wraps_is_refused() {
        let dir = std::env::temp_dir().join(format!("oliviadb-keys-nowrap-{}", u64::from_le_bytes(random())));
        let ks = KeyStore::at(&dir, random()).unwrap();
        // Sealed under the all-zero key with no wrap: it must not open (a forger holds no KEK).
        let zero_key: [u8; 32] = Default::default();
        let forged = Sealed { wraps: vec![], body: seal_raw(&zero_key, b"forged", b"ad") };
        assert!(matches!(ks.open(&forged, b"ad"), Err(CryptoError::Integrity(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_kek_lookups_agree_and_shredding_reaches_the_cache() {
        let dir = std::env::temp_dir().join(format!("oliviadb-keys-conc-{}", u64::from_le_bytes(random())));
        let ks = std::sync::Arc::new(KeyStore::at(&dir, random()).unwrap());
        // Eight threads create the same KEK at once: one key, the same for all.
        let keys: Vec<[u8; 32]> = (0..8)
            .map(|_| {
                let ks = ks.clone();
                std::thread::spawn(move || {
                    let mut k = [0u8; 32];
                    for _ in 0..200 {
                        k = ks.kek("state:t", true).unwrap();
                    }
                    k
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect();
        assert!(keys.iter().all(|k| *k == keys[0]));
        // The key is cached; destroying it must still refuse every later lookup.
        ks.destroy("state:t").unwrap();
        assert!(matches!(ks.kek("state:t", true), Err(CryptoError::Shredded(_))));
        assert!(ks.is_destroyed("state:t"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_key_file_that_cannot_be_examined_is_not_reported_destroyed() {
        let dir = std::env::temp_dir().join(format!("oliviadb-keys-stat-{}", u64::from_le_bytes(random())));
        let ks = KeyStore::at(&dir, random()).unwrap();
        ks.kek("s:t:e", true).unwrap();
        // A link to itself in the key's place: the stat fails with an error that is not "absent".
        let path = dir.join(file_name("s:t:e"));
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&path, &path).unwrap();
        assert!(matches!(ks.destroy("s:t:e"), Err(CryptoError::Io(_))));
        assert!(!dir.join(format!("{}.destroyed", file_name("s:t:e"))).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Ids name their files in hex, and a file name is at most 255 bytes: every length can be
    /// written, erased and stays erased.
    #[test]
    fn a_key_of_a_long_id_is_written_and_erased() {
        let dir = std::env::temp_dir().join(format!("oliviadb-longkey-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ks = KeyStore::at(&dir, random()).unwrap();
        let cyrillic = format!("s:acme:{}", "ж".repeat(60));
        for id in (120..=128).map(|n| "x".repeat(n)).chain([cyrillic]) {
            let k = ks.kek(&id, true).unwrap_or_else(|e| panic!("{} bytes: {e}", id.len()));
            let again = KeyStore::at(&dir, ks.master).unwrap();
            assert_eq!(again.kek(&id, false).unwrap(), k);
            assert_eq!(again.damaged().unwrap(), Vec::<String>::new());
            assert!(again.destroy(&id).unwrap(), "{} bytes", id.len());
            for store in [&again, &KeyStore::at(&dir, ks.master).unwrap()] {
                assert!(matches!(store.kek(&id, true), Err(CryptoError::Shredded(_))), "{} bytes", id.len());
            }
        }
        // A file name an earlier version wrote stays: the hex of the id, up to 125 bytes.
        let id = "y".repeat(125);
        ks.kek(&id, true).unwrap();
        assert!(dir.join(id.bytes().map(|b| format!("{b:02x}")).collect::<String>()).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// An erasure and a first read of the same key: the read does not put the key back.
    #[test]
    fn an_erasure_waits_for_a_read_of_the_key() {
        let dir = std::env::temp_dir().join(format!("oliviadb-eraserace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let master = random();
        KeyStore::at(&dir, master).unwrap().kek("s:t:e", true).unwrap();
        let ks = Arc::new(KeyStore::at(&dir, master).unwrap());
        let (read, has_read) = std::sync::mpsc::channel();
        let (go, may_go) = std::sync::mpsc::channel::<()>();
        *ks.pause.lock().unwrap() = Some(Box::new(move || {
            read.send(()).unwrap();
            let _ = may_go.recv();
        }));
        let reader = {
            let ks = ks.clone();
            std::thread::spawn(move || ks.kek("s:t:e", false).map(|_| ()))
        };
        has_read.recv().unwrap();
        let eraser = {
            let ks = ks.clone();
            std::thread::spawn(move || ks.destroy("s:t:e").unwrap())
        };
        // Until the erasure is done, or waits for the lock the reader holds.
        while !eraser.is_finished() && ks.slow.lock().unwrap().get("s:t:e").is_none_or(|l| Arc::strong_count(l) < 3) {
            std::thread::yield_now();
        }
        go.send(()).unwrap();
        let _ = reader.join().unwrap();
        eraser.join().unwrap();
        assert!(ks.is_destroyed("s:t:e"), "the key is back in the cache");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
