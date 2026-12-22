// SPDX-License-Identifier: Apache-2.0
//! Reading the record logs (the WAL and the manifest) from a file of any size with bounded
//! memory. Both frame a record as
//!
//! ```text
//! [crc32c of the rest: u32 LE][payload length: u32 LE][payload]
//! ```
//!
//! The file is never read whole. A record is read on its own, and only after its length
//! is known to fit in what the file has left; a payload longer than [`WINDOW`] has its
//! checksum computed in windows before its buffer is allocated, so a damaged or hostile
//! length (a sparse file, a crafted header) never becomes an allocation of that size. The
//! search for valid records after a damaged one (which tells a torn tail from damage in
//! the middle of the log) reads the rest of the file one window at a time.
//!
//! A record that fails its checksum, does not decode, or claims more bytes than the file
//! has left is not a record; what that means (torn tail or corruption) is decided by the
//! caller's rules, as before: the valid prefix and the records in it are the same as when
//! the whole file was read into memory.

use crate::crc32c::{crc32c, extend};
use crate::error::{Error, Result};
use crate::vfs::VFile;

/// Bytes read at a time when a payload's checksum is computed and when the rest of a file
/// is searched for records.
pub(crate) const WINDOW: usize = 1 << 20;

/// The framing rules of one log kind.
pub(crate) struct Frames<'a> {
    f: &'a dyn VFile,
    len: u64,
    /// The shortest payload a record of this log can have.
    min_payload: u32,
}

impl<'a> Frames<'a> {
    pub(crate) fn new(f: &'a dyn VFile, min_payload: u32) -> Result<Frames<'a>> {
        assert!(min_payload > 0, "a record's payload is never empty");
        Ok(Frames { f, len: f.len()?, min_payload })
    }

    pub(crate) fn len(&self) -> u64 {
        self.len
    }

    /// The header at `pos` if it is one a record could have: a payload length at least the
    /// minimum and no longer than what the file has after the header.
    fn plausible(&self, pos: u64, plen: u32) -> bool {
        plen >= self.min_payload && pos.checked_add(8).and_then(|e| e.checked_add(u64::from(plen))).is_some_and(|end| end <= self.len)
    }

    /// The payload of the record at `pos` if its header fits the file and its checksum is
    /// right; `None` if the bytes there are not a record.
    pub(crate) fn payload_at(&self, pos: u64) -> Result<Option<Vec<u8>>> {
        if pos.checked_add(8).is_none_or(|e| e > self.len) {
            return Ok(None);
        }
        let mut h = [0u8; 8];
        self.f.read_at(pos, &mut h)?;
        let crc = u32::from_le_bytes(h[..4].try_into().unwrap());
        let plen = u32::from_le_bytes(h[4..].try_into().unwrap());
        if !self.plausible(pos, plen) {
            return Ok(None);
        }
        self.checked_payload(pos, crc, plen)
    }

    /// Read and check the payload of a header already found plausible.
    fn checked_payload(&self, pos: u64, crc: u32, plen: u32) -> Result<Option<Vec<u8>>> {
        let n = usize::try_from(plen).map_err(|_| Error::Corruption(format!("record at offset {pos}: length {plen} exceeds this platform's memory")))?;
        let body = pos + 8;
        if n > WINDOW {
            // Checksum first, in windows: the buffer is allocated only for a record that
            // really is one.
            let mut c = extend(0, &plen.to_le_bytes());
            let mut w = vec![0u8; WINDOW];
            let mut off = 0usize;
            while off < n {
                let k = WINDOW.min(n - off);
                self.f.read_at(body + off as u64, &mut w[..k])?;
                c = extend(c, &w[..k]);
                off += k;
            }
            if c != crc {
                return Ok(None);
            }
        }
        let mut p = vec![0u8; n];
        self.f.read_at(body, &mut p)?;
        if extend(extend(0, &plen.to_le_bytes()), &p) != crc {
            return Ok(None);
        }
        Ok(Some(p))
    }

    /// Is there a record at any offset in `from..to` that `valid` accepts? The range is read
    /// one window at a time; a candidate whose payload reaches past the window is checked on
    /// its own (as [`Frames::payload_at`] does).
    pub(crate) fn any_record(&self, from: u64, to: u64, valid: impl Fn(&[u8]) -> bool) -> Result<bool> {
        let mut q = from;
        let mut buf = vec![];
        while q < to {
            let span = (to - q).min(WINDOW as u64);
            // The window plus the rest of its last candidate's header.
            let have = usize::try_from((self.len - q).min(span + 8)).expect("bounded by WINDOW");
            buf.resize(have, 0);
            self.f.read_at(q, &mut buf)?;
            if buf.iter().all(|&b| b == 0) {
                // Every header here has payload length 0, shorter than any record.
                q += span;
                continue;
            }
            for i in 0..span as usize {
                let Some(h) = buf.get(i..i + 8) else { break };
                let crc = u32::from_le_bytes(h[..4].try_into().unwrap());
                let plen = u32::from_le_bytes(h[4..].try_into().unwrap());
                let pos = q + i as u64;
                if !self.plausible(pos, plen) {
                    continue;
                }
                let end = i.checked_add(8).and_then(|e| usize::try_from(plen).ok().and_then(|n| e.checked_add(n)));
                let payload = match end {
                    Some(end) if end <= buf.len() => (crc32c(&buf[i + 4..end]) == crc).then(|| buf[i + 8..end].to_vec()),
                    _ => self.checked_payload(pos, crc, plen)?,
                };
                if payload.is_some_and(|p| valid(&p)) {
                    return Ok(true);
                }
            }
            q += span;
        }
        Ok(false)
    }
}
