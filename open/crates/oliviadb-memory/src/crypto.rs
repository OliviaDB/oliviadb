// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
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
//! log. Destroying a KEK (deleting its file and syncing the directory) makes every copy
//! of the records it protects unreadable: in the log, the tables and any backup.
//! A record about several subjects whose text cannot be split is sealed with its DEK
//! split into XOR shares, one per subject KEK (and the thread KEK): destroying any of
//! them destroys the record.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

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
    cache: Mutex<HashMap<String, Option<[u8; 32]>>>,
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
        Ok(KeyStore { dir: dir.to_path_buf(), master, cache: Mutex::new(HashMap::new()), mirror: None })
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
                <[u8; 32]>::try_from(b.as_slice())
                    .map_err(|_| CryptoError::Io(format!("{}: a master key is 32 bytes, this file has {}", path.display(), b.len())))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if let Some(d) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
                    private_dir(d)?;
                }
                let k: [u8; 32] = random();
                let mut f = create_private(path)?;
                f.write_all(&k).and_then(|_| f.sync_all()).map_err(|e| CryptoError::Io(e.to_string()))?;
                Ok(k)
            }
            Err(e) => Err(CryptoError::Io(format!("{}: {e}", path.display()))),
        }
    }

    /// The KEK `id`, created if `create` and absent. `Shredded` once destroyed.
    pub fn kek(&self, id: &str, create: bool) -> Result<[u8; 32], CryptoError> {
        // One lookup or creation at a time: two threads creating the same KEK would share
        // its temporary file (one rename would fail, or the two would differ).
        let mut cache = self.cache.lock().unwrap();
        if let Some(c) = cache.get(id) {
            return c.ok_or_else(|| CryptoError::Shredded(id.into()));
        }
        let path = self.dir.join(file_name(id));
        let tomb = self.dir.join(format!("{}.destroyed", file_name(id)));
        if tomb.exists() {
            cache.insert(id.into(), None);
            return Err(CryptoError::Shredded(id.into()));
        }
        let k = match std::fs::read(&path) {
            Ok(w) => {
                let k = open_raw(&self.master, &w, id.as_bytes())?;
                <[u8; 32]>::try_from(k.as_slice()).map_err(|_| CryptoError::Integrity("bad KEK length".into()))?
            }
            Err(_) if create => {
                let k: [u8; 32] = random();
                let tmp = self.dir.join(format!("{}.tmp", file_name(id)));
                // A temporary file left by a crash is not reused (nor followed if a link).
                let _ = std::fs::remove_file(&tmp);
                let mut f = create_private(&tmp)?;
                let wrapped = seal_raw(&self.master, &k, id.as_bytes());
                f.write_all(&wrapped).and_then(|_| f.sync_all()).map_err(|e| CryptoError::Io(e.to_string()))?;
                std::fs::rename(&tmp, &path).map_err(|e| CryptoError::Io(e.to_string()))?;
                sync_dir(&self.dir)?;
                if let Some(m) = &self.mirror {
                    m.changed(&file_name(id), Some(&wrapped));
                }
                k
            }
            Err(_) => return Err(CryptoError::Shredded(id.into())),
        };
        cache.insert(id.into(), Some(k));
        Ok(k)
    }

    /// Destroy KEK `id`: its file goes, a tombstone (no key material) records that it
    /// existed, the directory is synced.
    pub fn destroy(&self, id: &str) -> Result<bool, CryptoError> {
        let path = self.dir.join(file_name(id));
        let existed = path.exists();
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
        self.cache.lock().unwrap().insert(id.into(), None);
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
}
