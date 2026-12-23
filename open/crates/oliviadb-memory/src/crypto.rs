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
    Io(String),
    Integrity(String),
}

impl std::fmt::Display for CryptoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CryptoError::Shredded(k) => write!(f, "key {k} has been destroyed"),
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
}

fn file_name(id: &str) -> String {
    // KEK ids are surrogate ids; hex-encode to keep any byte out of path syntax.
    id.bytes().map(|b| format!("{b:02x}")).collect()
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
        })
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
                if let Some(d) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
                    private_dir(d)?;
                }
                let k: [u8; 32] = random();
                let mut f = create_private(path)?;
                // What is encrypted under this key may be on the disk before anything else syncs this
                // directory, and a file's sync does not sync its name (fsync(2)).
                let durable = f.write_all(&k).and_then(|_| f.sync_all()).map_err(|e| CryptoError::Io(e.to_string()));
                if let Err(e) = durable.and_then(|()| sync_dir(parent_of(path))) {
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
        let lock = self.slow.lock_ok().entry(id.to_string()).or_default().clone();
        let r = {
            let _one = lock.lock_ok();
            self.kek_slow(id, create, true)
        };
        // A thread that arrives after this finds the KEK in the cache (or a fresh entry).
        self.slow.lock_ok().remove(id);
        r
    }

    /// One pass over potentially every subject. Do not retain a key per
    /// subject or treat a file read error as a valid empty index entry.
    pub fn open_for_scan(&self, id: &str, sealed: &[u8], ad: &[u8]) -> Result<Vec<u8>, CryptoError> {
        open_raw(&self.kek_slow(id, false, false)?, sealed, ad)
    }

    fn kek_slow(&self, id: &str, create: bool, cache: bool) -> Result<[u8; 32], CryptoError> {
        if let Some(c) = self.cache.read_ok().get(id) {
            return c.ok_or_else(|| CryptoError::Shredded(id.into()));
        }
        let path = self.dir.join(file_name(id));
        let tomb = self.dir.join(format!("{}.destroyed", file_name(id)));
        if tomb.exists() {
            if cache {
                self.cache.write_ok().insert(id.into(), None);
            }
            return Err(CryptoError::Shredded(id.into()));
        }
        let k = match std::fs::read(&path) {
            Ok(w) => {
                let k = open_raw(&self.master, &w, id.as_bytes())?;
                <[u8; 32]>::try_from(k.as_slice()).map_err(|_| CryptoError::Integrity("bad KEK length".into()))?
            }
            // Only a key that is not there is made: a new one over a key that could not be read would
            // destroy everything sealed under it.
            Err(e) if create && e.kind() == std::io::ErrorKind::NotFound => {
                let k: [u8; 32] = random();
                let tmp = self.dir.join(format!("{}.tmp", file_name(id)));
                // A temporary file left by a crash is not reused (nor followed if a link).
                let _ = std::fs::remove_file(&tmp);
                let mut f = create_private(&tmp)?;
                let wrapped = seal_raw(&self.master, &k, id.as_bytes());
                f.write_all(&wrapped).and_then(|_| f.sync_all()).map_err(|e| CryptoError::Io(e.to_string()))?;
                std::fs::rename(&tmp, &path).map_err(|e| CryptoError::Io(e.to_string()))?;
                // The file is durable; its directory entry is made durable together with those
                // of the keys created at the same time, before the key is used.
                if let Err(e) = self.dir_sync.commit(|| sync_dir(&self.dir).map_err(|e| e.to_string())) {
                    // Not durable, so no later call may find and use it.
                    let _ = std::fs::remove_file(&path);
                    return Err(CryptoError::Io(e));
                }
                if let Some(m) = &self.mirror {
                    m.changed(&file_name(id), Some(&wrapped));
                }
                k
            }
            Err(e) if cache && e.kind() == std::io::ErrorKind::NotFound => return Err(CryptoError::Shredded(id.into())),
            Err(e) => return Err(CryptoError::Io(format!("{}: {e}", path.display()))),
        };
        if cache {
            self.cache.write_ok().insert(id.into(), Some(k));
        }
        Ok(k)
    }

    /// Destroy KEK `id`: its file goes, a tombstone (no key material) records that it
    /// existed, the directory is synced.
    pub fn destroy(&self, id: &str) -> Result<bool, CryptoError> {
        let path = self.dir.join(file_name(id));
        // A file system error must not read as "no key": the key would stay on disk.
        let existed = path.try_exists().map_err(|e| CryptoError::Io(e.to_string()))?;
        if existed {
            // Overwrite before unlinking (best effort on file systems that update in place).
            if let Ok(len) = std::fs::metadata(&path).map(|m| m.len()) {
                let _ = std::fs::write(&path, vec![0u8; len as usize]);
            }
            std::fs::remove_file(&path).map_err(|e| CryptoError::Io(e.to_string()))?;
        }
        std::fs::write(self.dir.join(format!("{}.destroyed", file_name(id))), b"").map_err(|e| CryptoError::Io(e.to_string()))?;
        sync_dir(&self.dir)?;
        if let Some(m) = &self.mirror {
            m.changed(&file_name(id), None);
            m.changed(&format!("{}.destroyed", file_name(id)), Some(b""));
        }
        self.cache.write_ok().insert(id.into(), None);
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
        for (id, w) in &s.wraps {
            let kek = self.kek(id, false)?;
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
}
