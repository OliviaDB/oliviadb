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

use crate::crc32c::{extend, shift};
use crate::error::{Error, Result};
use crate::vfs::VFile;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// Bytes read at a time when a payload's checksum is computed and when the rest of a file
/// is searched for records.
pub(crate) const WINDOW: usize = 1 << 20;

/// Headers a sweep keeps waiting for their end (24 bytes each).
const PENDING: usize = 1 << 20;

/// The framing rules of one log kind.
pub(crate) struct Frames<'a> {
    f: &'a dyn VFile,
    len: u64,
    /// The shortest payload a record of this log can have.
    min_payload: u32,
    /// [`PENDING`], smaller in a test.
    pending: usize,
}

impl<'a> Frames<'a> {
    pub(crate) fn new(f: &'a dyn VFile, min_payload: u32) -> Result<Frames<'a>> {
        assert!(min_payload > 0, "a record's payload is never empty");
        Ok(Frames { f, len: f.len()?, min_payload, pending: PENDING })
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

    /// Is there a record at any offset in `from..to` that `valid` accepts?
    ///
    /// The file is read forward once: a header that could be a record's is noted with the CRC
    /// the running checksum must have where that record would end ([`shift`]), and looked at
    /// again when the sweep gets there. So no payload is read for a header that merely looks
    /// like one, and the time does not grow with the product of their number and their length.
    /// At most [`PENDING`] headers wait at a time; with more, a further sweep takes the rest.
    pub(crate) fn any_record(&self, from: u64, to: u64, valid: impl Fn(&[u8]) -> bool) -> Result<bool> {
        let mut next = from;
        while next < to {
            match self.sweep(next, to, &valid)? {
                Some(resume) => next = resume,
                None => return Ok(true),
            }
        }
        Ok(false)
    }

    /// One sweep for the headers from `start` on: `None` when a record was found, else the
    /// offset the next sweep starts at (`to`: none is left).
    fn sweep(&self, start: u64, to: u64, valid: &impl Fn(&[u8]) -> bool) -> Result<Option<u64>> {
        // (end of the record, the running CRC it must have there, its offset)
        let mut pending: BinaryHeap<Reverse<(u64, u32, u64)>> = BinaryHeap::new();
        // Headers are taken before `stop`.
        let mut stop = to;
        // `crc` is the CRC of the bytes from where no header was waiting up to `at`.
        let (mut crc, mut at) = (0u32, start);
        let mut base = start;
        let mut buf = vec![];
        while base < stop || !pending.is_empty() {
            let span = (self.len - base).min(WINDOW as u64);
            // The window plus the rest of its last header.
            let have = usize::try_from((self.len - base).min(span + 8)).expect("bounded by WINDOW");
            buf.resize(have, 0);
            self.f.read_at(base, &mut buf)?;
            let end = base + span;
            // Zeros hold no header (their payload length is 0).
            let headers_to = if buf.iter().all(|&b| b == 0) { base } else { end.min(stop) };
            let mut q = base.max(start);
            loop {
                // Bring the running CRC to the next header, or to the end of the window, and
                // look at the records that end on the way.
                let header = loop {
                    if q >= headers_to.min(stop) {
                        break None;
                    }
                    let i = (q - base) as usize;
                    let Some(h) = buf.get(i..i + 8) else { break None };
                    let crc = u32::from_le_bytes(h[..4].try_into().unwrap());
                    let plen = u32::from_le_bytes(h[4..].try_into().unwrap());
                    if self.plausible(q, plen) {
                        break Some((crc, plen));
                    }
                    q += 1;
                };
                let upto = header.map_or(end, |_| q + 4);
                while let Some(&Reverse((e, want, pos))) = pending.peek()
                    && e <= upto
                {
                    pending.pop();
                    crc = extend(crc, &buf[(at - base) as usize..(e - base) as usize]);
                    at = e;
                    if crc == want && self.payload_at(pos)?.is_some_and(|p| valid(&p)) {
                        return Ok(None);
                    }
                }
                if pending.is_empty() {
                    (crc, at) = (0, upto.max(at));
                } else if upto > at {
                    crc = extend(crc, &buf[(at - base) as usize..(upto - base) as usize]);
                    at = upto;
                }
                let Some((stored, plen)) = header else { break };
                // The record's CRC covers its length and payload: from q + 4 to its end.
                let length = 4 + u64::from(plen);
                pending.push(Reverse((q + 4 + length, shift(crc, length) ^ stored, q)));
                q += 1;
                if pending.len() >= self.pending {
                    stop = q;
                }
            }
            base = end;
            if span == 0 {
                break;
            }
        }
        Ok(Some(stop))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crc32c::crc32c;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A file in memory that counts the bytes read, and stops a reader that reads too much.
    struct Counted {
        data: Vec<u8>,
        read: AtomicU64,
        limit: u64,
    }

    impl VFile for Counted {
        fn len(&self) -> Result<u64> {
            Ok(self.data.len() as u64)
        }
        fn read_at(&self, off: u64, buf: &mut [u8]) -> Result<()> {
            let read = self.read.fetch_add(buf.len() as u64, Ordering::Relaxed) + buf.len() as u64;
            assert!(read <= self.limit, "read {read} bytes of a file of {}", self.data.len());
            buf.copy_from_slice(&self.data[off as usize..][..buf.len()]);
            Ok(())
        }
        fn append(&mut self, _: &[u8]) -> Result<()> {
            unimplemented!()
        }
        fn sync(&mut self) -> Result<()> {
            unimplemented!()
        }
        fn truncate(&mut self, _: u64) -> Result<()> {
            unimplemented!()
        }
    }

    fn record(payload: &[u8]) -> Vec<u8> {
        let mut r = (payload.len() as u32).to_le_bytes().to_vec();
        r.extend_from_slice(payload);
        let mut out = crc32c(&r).to_le_bytes().to_vec();
        out.extend_from_slice(&r);
        out
    }

    fn found(data: Vec<u8>, from: u64, limit_of_len: u64) -> bool {
        found_with(PENDING, data, from, limit_of_len)
    }

    fn found_with(pending: usize, data: Vec<u8>, from: u64, limit_of_len: u64) -> bool {
        let f = Counted { limit: limit_of_len * data.len() as u64, data, read: AtomicU64::new(0) };
        let len = f.data.len() as u64;
        let mut frames = Frames::new(&f, 9).unwrap();
        frames.pending = pending;
        frames.any_record(from, len.saturating_sub(16), |p| p.starts_with(b"record")).unwrap()
    }

    /// Issue 998: bytes that look like headers of long records must not make the reader read
    /// each of them. Here every fourth offset claims 1.5 MB.
    #[test]
    fn headers_that_only_look_like_records_cost_no_reads() {
        let claim = 1_500_000u32.to_le_bytes();
        let data: Vec<u8> = claim.iter().copied().cycle().take(3 << 20).collect();
        assert!(!found(data, 0, 2));
    }

    /// Records are found wherever they are: at any offset, across the windows, longer than a
    /// window, behind headers that wait, and after more of them than one sweep takes.
    #[test]
    fn a_record_after_damage_is_found() {
        let payload = |n: usize| [b"record".as_slice(), &vec![7u8; n]].concat();
        for (lead, n) in [(1, 20), (100, 20), (WINDOW - 3, 20), (WINDOW + 5, 2 * WINDOW + 11), (3, WINDOW - 11)] {
            let data = [vec![0u8; lead], record(&payload(n)), vec![0u8; 30]].concat();
            assert!(found(data.clone(), 0, 4), "lead {lead}, payload {n}");
            let mut damaged = data;
            damaged[lead + 12] ^= 1;
            assert!(!found(damaged, 0, 4), "lead {lead}, payload {n}, damaged");
        }
        // 200 headers that claim to reach far, then a record: more than one sweep takes.
        let mut data = 4_000u32.to_le_bytes().repeat(200);
        data.extend(record(&payload(20)));
        data.extend(vec![0u8; 8_000]);
        assert!(found_with(16, data, 0, 20));
    }
}
