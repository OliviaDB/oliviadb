// SPDX-License-Identifier: Apache-2.0
//! A file system that cannot write ([`ReadView`]), for the commands that only look. Opening a
//! store recovers it: logs and the manifest are written anew, a torn end is cut, files no record
//! names are removed. Here all of that happens in memory and no call reaches the disk as a write,
//! so what is there, damage included, stays for a repair. No new store is made through it.

use crate::error::Result;
use crate::vfs::{StoreLock, VFile, Vfs};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

type Bytes = Arc<Mutex<Vec<u8>>>;

#[derive(Default)]
struct State {
    /// Files of the view's directories that were written here.
    written: HashMap<String, Bytes>,
    /// Files removed or renamed away here.
    gone: BTreeSet<String>,
}

/// Reads come from `base`; every change stays in memory. Only the reading calls of `base` are
/// used ([`Vfs::open_read`], `exists`, `list`, [`Vfs::lock_store_reading`]).
pub struct ReadView {
    base: Arc<dyn Vfs>,
    st: Arc<Mutex<State>>,
}

impl ReadView {
    pub fn arc(base: Arc<dyn Vfs>) -> Arc<dyn Vfs> {
        Arc::new(ReadView { base, st: Arc::default() })
    }

    fn not_found(path: &str) -> crate::error::Error {
        std::io::Error::new(std::io::ErrorKind::NotFound, format!("{path}: no such file")).into()
    }

    fn contents(&self, path: &str) -> Result<Vec<u8>> {
        let f = self.open(path)?;
        let mut b = vec![0; f.len()? as usize];
        f.read_at(0, &mut b)?;
        Ok(b)
    }
}

/// A file under the view: the one of `base` until it is changed.
struct ViewFile {
    path: String,
    base: Option<Box<dyn VFile>>,
    own: Option<Bytes>,
}

impl ViewFile {
    fn change(&mut self, st: &Mutex<State>) -> Result<Bytes> {
        if let Some(b) = &self.own {
            return Ok(b.clone());
        }
        let mut b = vec![];
        if let Some(f) = self.base.take() {
            b = vec![0; f.len()? as usize];
            f.read_at(0, &mut b)?;
        }
        let b: Bytes = Arc::new(Mutex::new(b));
        st.lock().unwrap().written.insert(self.path.clone(), b.clone());
        self.own = Some(b.clone());
        Ok(b)
    }
}

struct Handle {
    f: ViewFile,
    st: Arc<Mutex<State>>,
}

impl VFile for Handle {
    fn len(&self) -> Result<u64> {
        match (&self.f.own, &self.f.base) {
            (Some(b), _) => Ok(b.lock().unwrap().len() as u64),
            (None, Some(f)) => f.len(),
            (None, None) => Ok(0),
        }
    }

    fn read_at(&self, off: u64, buf: &mut [u8]) -> Result<()> {
        match (&self.f.own, &self.f.base) {
            (Some(b), _) => {
                let b = b.lock().unwrap();
                let from = usize::try_from(off).ok().and_then(|o| Some(o..o.checked_add(buf.len())?));
                let part = from.and_then(|r| b.get(r)).ok_or_else(|| std::io::Error::from(std::io::ErrorKind::UnexpectedEof))?;
                buf.copy_from_slice(part);
                Ok(())
            }
            (None, Some(f)) => f.read_at(off, buf),
            (None, None) => Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into()),
        }
    }

    fn append(&mut self, data: &[u8]) -> Result<()> {
        self.f.change(&self.st)?.lock().unwrap().extend_from_slice(data);
        Ok(())
    }

    fn sync(&mut self) -> Result<()> {
        Ok(())
    }

    fn truncate(&mut self, len: u64) -> Result<()> {
        if len == self.len()? {
            return Ok(());
        }
        self.f.change(&self.st)?.lock().unwrap().resize(len as usize, 0);
        Ok(())
    }
}

impl Vfs for ReadView {
    fn create(&self, path: &str) -> Result<Box<dyn VFile>> {
        let b: Bytes = Arc::default();
        let mut st = self.st.lock().unwrap();
        st.written.insert(path.to_string(), b.clone());
        st.gone.remove(path);
        drop(st);
        Ok(Box::new(Handle { f: ViewFile { path: path.to_string(), base: None, own: Some(b) }, st: self.st.clone() }))
    }

    fn open(&self, path: &str) -> Result<Box<dyn VFile>> {
        let own = {
            let st = self.st.lock().unwrap();
            if st.gone.contains(path) {
                return Err(Self::not_found(path));
            }
            st.written.get(path).cloned()
        };
        let base = match own {
            Some(_) => None,
            None => Some(self.base.open_read(path)?),
        };
        Ok(Box::new(Handle { f: ViewFile { path: path.to_string(), base, own }, st: self.st.clone() }))
    }

    fn exists(&self, path: &str) -> bool {
        let st = self.st.lock().unwrap();
        if st.gone.contains(path) {
            return false;
        }
        st.written.contains_key(path) || self.base.exists(path)
    }

    fn remove(&self, path: &str) -> Result<()> {
        let mut st = self.st.lock().unwrap();
        st.written.remove(path);
        st.gone.insert(path.to_string());
        Ok(())
    }

    fn rename(&self, from: &str, to: &str) -> Result<()> {
        let b = self.contents(from)?;
        let mut f = self.create(to)?;
        f.append(&b)?;
        f.sync()?;
        self.remove(from)
    }

    fn list(&self, dir: &str) -> Result<Vec<String>> {
        let mut names: BTreeSet<String> = self.base.list(dir)?.into_iter().collect();
        {
            let pre = format!("{}/", dir.trim_end_matches('/'));
            let st = self.st.lock().unwrap();
            for p in &st.gone {
                if let Some(n) = p.strip_prefix(&pre) {
                    names.remove(n);
                }
            }
            names.extend(st.written.keys().filter_map(|p| p.strip_prefix(&pre)).filter(|n| !n.contains('/')).map(str::to_string));
        }
        Ok(names.into_iter().collect())
    }

    fn mkdir_all(&self, _dir: &str) -> Result<()> {
        Ok(())
    }

    fn sync_dir(&self, _dir: &str) -> Result<()> {
        Ok(())
    }

    fn lock_store(&self, dir: &str) -> Result<StoreLock> {
        self.base.lock_store_reading(dir)
    }

    fn only_reads(&self) -> bool {
        true
    }
}
