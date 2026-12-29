// SPDX-License-Identifier: Apache-2.0
//! The `CURRENT` file of a tree: the name of its manifest and, for a tree that needs more than
//! the format level says, a note after it (spec/storage-format.md, "CURRENT"). A version that
//! does not know the note reads the whole line as the manifest's name, finds it is none, and
//! refuses the store before reading or writing anything.

use crate::vfs::{Vfs, join};
use crate::{Error, Result};

/// The note of a tree that holds a database whose keys are kept in EBCDIC order: its stored
/// keys are not the programs' bytes.
pub const EBCDIC_KEY_ORDER: &str = "needs OliviaDB 0.7.1 (EBCDIC key order)";

/// The longest `CURRENT` file read.
pub(crate) const MAX: u64 = 4096;

/// What a `CURRENT` file says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Current {
    pub manifest: String,
    /// The tree holds a database with EBCDIC key order ([`EBCDIC_KEY_ORDER`]).
    pub ebcdic_key_order: bool,
}

impl Current {
    /// The file's text. `path` names the file in errors.
    pub fn parse(text: &str, path: &str) -> Result<Current> {
        let line = text.trim();
        let (manifest, note) = line.split_once(' ').unwrap_or((line, ""));
        if !manifest.strip_prefix("MANIFEST-").is_some_and(|s| s.parse::<u64>().is_ok()) {
            return Err(Error::Corruption(format!("{path} names {line:?}")));
        }
        match note {
            "" => Ok(Current { manifest: manifest.into(), ebcdic_key_order: false }),
            EBCDIC_KEY_ORDER => Ok(Current { manifest: manifest.into(), ebcdic_key_order: true }),
            other => Err(Error::Corruption(format!("{path}: the store {other}: open it with that version or a later one"))),
        }
    }

    /// The text of the file.
    pub fn text(&self) -> String {
        match self.ebcdic_key_order {
            true => format!("{} {EBCDIC_KEY_ORDER}\n", self.manifest),
            false => format!("{}\n", self.manifest),
        }
    }

    /// What the `CURRENT` of the tree in `dir` says.
    pub fn read(vfs: &dyn Vfs, dir: &str) -> Result<Current> {
        let path = join(dir, "CURRENT");
        let f = vfs.open(&path)?;
        // One manifest name and a note; a longer file is damaged, not a size to allocate.
        let n = f.len()?;
        if n > MAX {
            return Err(Error::Corruption(format!("{path} holds {n} bytes, a manifest name is at most {MAX}")));
        }
        let mut b = vec![0u8; n as usize];
        f.read_at(0, &mut b)?;
        let text = String::from_utf8(b).map_err(|_| Error::Corruption(format!("{path} is not text")))?;
        Current::parse(&text, &path)
    }

    /// Replace the `CURRENT` of the tree in `dir`: written beside it, synced and renamed. The
    /// manifest it names is on disk already.
    pub(crate) fn write(&self, vfs: &dyn Vfs, dir: &str) -> Result<()> {
        let tmp = join(dir, "CURRENT.tmp");
        let mut c = vfs.create(&tmp)?;
        c.append(self.text().as_bytes())?;
        c.sync()?;
        // Close the temporary name before publishing it, including on Windows.
        drop(c);
        vfs.sync_dir(dir)?;
        vfs.rename(&tmp, &join(dir, "CURRENT"))?;
        vfs.sync_dir(dir)?;
        Ok(())
    }
}
