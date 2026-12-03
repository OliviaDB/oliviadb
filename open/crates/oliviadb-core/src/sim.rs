// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Deterministic simulation of storage. [`SimVfs`] keeps files in memory and models what
//! a real disk and OS may do: data appended but not synced is lost or torn at a crash,
//! new files whose creation was never made durable disappear, writes and syncs can fail,
//! and reads can return flipped bits. Every decision comes from one seeded generator, so
//! a failing run is reproduced exactly by its seed.
//!
//! Model limits (stated, not hidden): renames and removals are atomic and durable at once;
//! a sync that fails leaves the unsynced data either fully lost or fully durable (chosen
//! by the generator); read corruption is transient (a re-read returns the stored bytes).
//!
//! A power loss can also be placed at any operation: [`SimVfs::power_off_after`] lets a
//! number of changing operations (create, append, sync, truncate, remove, rename,
//! directory sync) through and fails every later one without effect, as a machine that lost
//! power does nothing more; [`SimVfs::crash`] then models what the disk kept.

use crate::error::{Error, Result};
use crate::rng::Rng;
use crate::vfs::{VFile, Vfs};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

/// Fault probabilities, each as (numerator, denominator).
#[derive(Debug, Clone, Copy)]
pub struct Faults {
    pub write_error: (u64, u64),
    pub sync_error: (u64, u64),
    /// Applies to reads of files whose name starts with `read_corrupt_prefix`.
    pub read_corrupt: (u64, u64),
    pub read_corrupt_prefix: &'static str,
    /// At a crash, keep a random prefix of the unsynced tail (torn write) instead of
    /// always dropping it.
    pub torn_tail: bool,
    /// At a crash, flip a byte in a kept torn tail with this probability.
    pub torn_garbage: (u64, u64),
}

impl Faults {
    pub const NONE: Faults =
        Faults { write_error: (0, 1), sync_error: (0, 1), read_corrupt: (0, 1), read_corrupt_prefix: "", torn_tail: false, torn_garbage: (0, 1) };
}

impl Default for Faults {
    fn default() -> Faults {
        Faults::NONE
    }
}

#[derive(Debug, Default, Clone)]
struct Inode {
    data: Vec<u8>,
    durable_len: usize,
}

struct State {
    names: BTreeMap<String, (u64, bool)>, // name -> (inode, entry durable)
    inodes: HashMap<u64, Inode>,
    next_inode: u64,
    rng: Rng,
    faults: Faults,
    pub stats: SimStats,
    /// Changing operations still allowed before the power is off (`None`: no limit).
    power: Option<u64>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SimStats {
    pub writes: u64,
    pub syncs: u64,
    pub write_errors: u64,
    pub sync_errors: u64,
    pub read_corruptions: u64,
    pub crashes: u64,
}

#[derive(Clone)]
pub struct SimVfs {
    st: Arc<Mutex<State>>,
}

impl SimVfs {
    pub fn new(seed: u64) -> Arc<SimVfs> {
        SimVfs::with_faults(seed, Faults::NONE)
    }

    pub fn with_faults(seed: u64, faults: Faults) -> Arc<SimVfs> {
        Arc::new(SimVfs {
            st: Arc::new(Mutex::new(State {
                names: BTreeMap::new(),
                inodes: HashMap::new(),
                next_inode: 1,
                rng: Rng::new(seed),
                faults,
                stats: SimStats::default(),
                power: None,
            })),
        })
    }

    pub fn set_faults(&self, f: Faults) {
        self.st.lock().unwrap().faults = f;
    }

    pub fn stats(&self) -> SimStats {
        self.st.lock().unwrap().stats
    }

    /// Lets `ops` more changing operations through, then fails every later one (create,
    /// append, sync, truncate, remove, rename, directory sync) without changing anything,
    /// until [`SimVfs::crash`]. `None`: no limit. Reads are not affected.
    pub fn power_off_after(&self, ops: Option<u64>) {
        self.st.lock().unwrap().power = ops;
    }

    /// Power loss: every file falls back to what was made durable (plus, with
    /// `torn_tail`, a random part of what was not). Open handles must not be used after.
    pub fn crash(&self) {
        let mut st = self.st.lock().unwrap();
        st.stats.crashes += 1;
        st.power = None;
        let faults = st.faults;
        let names: Vec<(String, u64, bool)> = st.names.iter().map(|(n, &(i, d))| (n.clone(), i, d)).collect();
        for (name, ino, durable) in names {
            if !durable {
                st.names.remove(&name);
                continue;
            }
            let (dl, len) = {
                let f = &st.inodes[&ino];
                (f.durable_len, f.data.len())
            };
            let keep = if faults.torn_tail && len > dl { st.rng.below((len - dl) as u64 + 1) as usize } else { 0 };
            let garbage = keep > 0 && st.rng.chance(faults.torn_garbage.0, faults.torn_garbage.1);
            let at = if garbage { dl + st.rng.below(keep as u64) as usize } else { 0 };
            let bit = st.rng.below(8) as u8;
            let f = st.inodes.get_mut(&ino).unwrap();
            f.data.truncate(dl + keep);
            if garbage {
                f.data[at] ^= 1 << bit;
            }
            f.durable_len = f.data.len();
        }
        // Inodes no longer named are gone.
        let live: std::collections::HashSet<u64> = st.names.values().map(|v| v.0).collect();
        st.inodes.retain(|k, _| live.contains(k));
    }

    /// Total bytes held (for memory and space accounting in tests).
    pub fn total_bytes(&self) -> usize {
        let st = self.st.lock().unwrap();
        st.inodes.values().map(|i| i.data.len()).sum()
    }

    /// Flip one bit of a stored file (models media corruption, which checksums must catch).
    pub fn corrupt_file(&self, path: &str, offset: usize, bit: u8) {
        let mut st = self.st.lock().unwrap();
        if let Some(&(ino, _)) = st.names.get(path) {
            let f = st.inodes.get_mut(&ino).unwrap();
            if offset < f.data.len() {
                f.data[offset] ^= 1 << (bit % 8);
            }
        }
    }
}

struct SimFile {
    st: Arc<Mutex<State>>,
    ino: u64,
    name: String,
}

fn io_err(what: &str) -> Error {
    Error::Io(std::io::Error::other(format!("simulated {what} failure")))
}

impl State {
    /// Spends one changing operation; an error once the power is off.
    fn power(&mut self) -> Result<()> {
        match self.power {
            Some(0) => Err(io_err("power loss")),
            Some(n) => {
                self.power = Some(n - 1);
                Ok(())
            }
            None => Ok(()),
        }
    }
}

impl VFile for SimFile {
    fn len(&self) -> Result<u64> {
        let st = self.st.lock().unwrap();
        Ok(st.inodes.get(&self.ino).map_or(0, |f| f.data.len()) as u64)
    }

    fn read_at(&self, off: u64, buf: &mut [u8]) -> Result<()> {
        let mut st = self.st.lock().unwrap();
        let f = st.inodes.get(&self.ino).ok_or_else(|| io_err("read (file gone)"))?;
        let (off, end) = (off as usize, off as usize + buf.len());
        if end > f.data.len() {
            return Err(Error::Io(std::io::Error::from(std::io::ErrorKind::UnexpectedEof)));
        }
        buf.copy_from_slice(&f.data[off..end]);
        let fl = st.faults;
        if !buf.is_empty()
            && !fl.read_corrupt_prefix.is_empty()
            && self.name.rsplit('/').next().unwrap_or("").starts_with(fl.read_corrupt_prefix)
            && st.rng.chance(fl.read_corrupt.0, fl.read_corrupt.1)
        {
            let at = st.rng.below(buf.len() as u64) as usize;
            let bit = st.rng.below(8);
            buf[at] ^= 1 << bit;
            st.stats.read_corruptions += 1;
        }
        Ok(())
    }

    fn append(&mut self, data: &[u8]) -> Result<()> {
        let mut st = self.st.lock().unwrap();
        st.power()?;
        st.stats.writes += 1;
        let fl = st.faults;
        if st.rng.chance(fl.write_error.0, fl.write_error.1) {
            st.stats.write_errors += 1;
            return Err(io_err("write"));
        }
        let f = st.inodes.get_mut(&self.ino).ok_or_else(|| io_err("write (file gone)"))?;
        f.data.extend_from_slice(data);
        Ok(())
    }

    fn sync(&mut self) -> Result<()> {
        let mut st = self.st.lock().unwrap();
        st.power()?;
        st.stats.syncs += 1;
        let fl = st.faults;
        if st.rng.chance(fl.sync_error.0, fl.sync_error.1) {
            st.stats.sync_errors += 1;
            if st.rng.chance(1, 2) {
                let f = st.inodes.get_mut(&self.ino).unwrap();
                f.durable_len = f.data.len();
            }
            return Err(io_err("sync"));
        }
        let f = st.inodes.get_mut(&self.ino).ok_or_else(|| io_err("sync (file gone)"))?;
        f.durable_len = f.data.len();
        // Syncing a file makes its directory entry durable as well (simplification).
        let name = self.name.clone();
        if let Some(e) = st.names.get_mut(&name)
            && e.0 == self.ino
        {
            e.1 = true;
        }
        Ok(())
    }

    fn truncate(&mut self, len: u64) -> Result<()> {
        let mut st = self.st.lock().unwrap();
        st.power()?;
        let f = st.inodes.get_mut(&self.ino).ok_or_else(|| io_err("truncate (file gone)"))?;
        f.data.truncate(len as usize);
        f.durable_len = f.durable_len.min(len as usize);
        Ok(())
    }
}

impl Vfs for SimVfs {
    fn create(&self, path: &str) -> Result<Box<dyn VFile>> {
        let mut st = self.st.lock().unwrap();
        st.power()?;
        let ino = st.next_inode;
        st.next_inode += 1;
        st.inodes.insert(ino, Inode::default());
        st.names.insert(path.to_string(), (ino, false));
        Ok(Box::new(SimFile { st: self.st.clone(), ino, name: path.to_string() }))
    }

    fn open(&self, path: &str) -> Result<Box<dyn VFile>> {
        let st = self.st.lock().unwrap();
        let &(ino, _) = st.names.get(path).ok_or_else(|| Error::Io(std::io::Error::from(std::io::ErrorKind::NotFound)))?;
        Ok(Box::new(SimFile { st: self.st.clone(), ino, name: path.to_string() }))
    }

    fn exists(&self, path: &str) -> bool {
        self.st.lock().unwrap().names.contains_key(path)
    }

    fn remove(&self, path: &str) -> Result<()> {
        let mut st = self.st.lock().unwrap();
        st.power()?;
        st.names.remove(path).ok_or_else(|| Error::Io(std::io::Error::from(std::io::ErrorKind::NotFound)))?;
        Ok(())
    }

    fn rename(&self, from: &str, to: &str) -> Result<()> {
        let mut st = self.st.lock().unwrap();
        st.power()?;
        let (ino, _) = st.names.remove(from).ok_or_else(|| Error::Io(std::io::Error::from(std::io::ErrorKind::NotFound)))?;
        st.names.insert(to.to_string(), (ino, true));
        Ok(())
    }

    fn list(&self, dir: &str) -> Result<Vec<String>> {
        let st = self.st.lock().unwrap();
        let pre = if dir.is_empty() { String::new() } else { format!("{dir}/") };
        Ok(st.names.keys().filter_map(|n| n.strip_prefix(&pre)).filter(|r| !r.contains('/')).map(String::from).collect())
    }

    fn mkdir_all(&self, _dir: &str) -> Result<()> {
        Ok(())
    }

    fn sync_dir(&self, dir: &str) -> Result<()> {
        let mut st = self.st.lock().unwrap();
        st.power()?;
        let pre = if dir.is_empty() { String::new() } else { format!("{dir}/") };
        for (n, e) in st.names.iter_mut() {
            if n.starts_with(&pre) {
                e.1 = true;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_off_stops_changes_until_the_crash() {
        let vfs = SimVfs::new(1);
        let mut f = vfs.create("a").unwrap();
        f.append(b"one").unwrap();
        f.sync().unwrap();
        vfs.power_off_after(Some(1));
        f.append(b"two").unwrap();
        assert!(f.sync().is_err(), "the second operation after power_off_after(1) fails");
        assert!(f.append(b"three").is_err());
        assert!(vfs.remove("a").is_err());
        assert!(vfs.create("b").is_err());
        let mut buf = [0u8; 6];
        f.read_at(0, &mut buf).unwrap();
        assert_eq!(&buf, b"onetwo", "reads still work");
        vfs.crash();
        let mut f = vfs.open("a").unwrap();
        assert_eq!(f.len().unwrap(), 3, "the unsynced append is gone");
        f.append(b"x").unwrap();
    }
}
