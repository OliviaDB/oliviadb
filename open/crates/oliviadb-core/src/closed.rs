// SPDX-License-Identifier: Apache-2.0
//! `CLOSED`: what a tree held when a program that wrote to it closed it in order
//! (OliviaDB/oliviadb#960). It is the record of [`crate::stop`], kept in the tree's directory for
//! trees that no server's marker covers (DL/I stores). Every open verifies it, also one that only
//! reads: a log cut or removed since then is lost data, not a torn write.
//!
//! The file stays until the next close that wrote replaces it. What it names only grows under its
//! name or is retired through the manifest, so a record left behind by a run that was killed, or by
//! an earlier version that does not know the file, is still true.

use crate::crc32c::crc32c;
use crate::error::{Error, Result};
use crate::stop::Record;
use crate::vfs::{Vfs, join};

pub const FILE: &str = "CLOSED";
const HEADER: &str = "oliviadb-closed 1\n";

/// The most bytes a record of one tree takes; a longer file is damaged, not a size to allocate.
const MAX: u64 = 64 * 1024;

fn encode(record: &Record) -> String {
    let mut t = String::from(HEADER);
    for (name, len) in record {
        t.push_str(&format!("{name} {len}\n"));
    }
    let crc = crc32c(t.as_bytes());
    t.push_str(&format!("crc {crc}\n"));
    t
}

fn decode(bytes: &[u8]) -> Option<Record> {
    let text = std::str::from_utf8(bytes).ok()?;
    let at = text.strip_suffix('\n')?.rfind('\n')? + 1;
    let crc: u32 = text[at..].strip_prefix("crc ")?.trim_end().parse().ok()?;
    if crc32c(&bytes[..at]) != crc {
        return None;
    }
    text[..at]
        .strip_prefix(HEADER)?
        .lines()
        .map(|l| {
            let (name, len) = l.split_once(' ')?;
            Some((name.to_string(), len.parse().ok()?))
        })
        .collect()
}

/// Refuse a tree that no longer holds what its `CLOSED` file names; nothing is written.
pub fn verify(vfs: &dyn Vfs, dir: &str) -> Result<()> {
    let path = join(dir, FILE);
    if !vfs.try_exists(&path)? {
        return Ok(());
    }
    let f = vfs.open(&path)?;
    let n = f.len()?;
    let mut bytes = vec![0u8; n.min(MAX) as usize];
    f.read_at(0, &mut bytes)?;
    let way_on = format!(
        "Restore from a backup. Or open what is left: copy the store directory, remove {path} and open it again; a damaged log is then cut after its last whole record"
    );
    let Some(record) = (n <= MAX).then(|| decode(&bytes)).flatten() else {
        return Err(Error::Corruption(format!(
            "{path} is damaged: the length of the logs could not be compared with what the last orderly close held. {way_on}"
        )));
    };
    crate::stop::verify_since(vfs, dir, &record, "close").map_err(|e| match e {
        Error::Corruption(why) => Error::Corruption(format!("{why}. {way_on}")),
        e => e,
    })
}

/// Write the file whole or not at all.
pub(crate) fn write(vfs: &dyn Vfs, dir: &str, record: &Record) -> Result<()> {
    let tmp = join(dir, "CLOSED.tmp");
    let written = (|| {
        let mut f = vfs.create(&tmp)?;
        f.append(encode(record).as_bytes())?;
        f.sync()?;
        drop(f);
        vfs.rename(&tmp, &join(dir, FILE))?;
        vfs.sync_dir(dir)
    })();
    if written.is_err() && vfs.try_exists(&tmp)? {
        vfs.remove(&tmp)?;
    }
    written
}
