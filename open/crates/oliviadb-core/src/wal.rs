// SPDX-License-Identifier: Apache-2.0
//! Write-ahead log. One file per memtable generation (`wal-<seq>.log`). A record is
//!
//! ```text
//! [crc32c of the rest: u32 LE][payload length: u32 LE][payload]
//! payload = [commit ts: u64 LE][op count: varint] { [kind: u8][key: lp][value: lp if put] }
//! ```
//!
//! A commit is acknowledged only after its record is synced. On recovery the log is
//! read up to the first record that does not check out. A bad record that is the last
//! thing in the file is a torn write (the commit was never acknowledged) and is cut off;
//! a bad record followed by a good one is corruption and stops recovery with an error.
//!
//! The payload length is a `u32`, so a record holds at most [`MAX_PAYLOAD`] bytes. A
//! batch whose record would be longer is refused by [`encode`] before anything is
//! written (`Error::Invalid`); no record longer than that is ever in a log, so recovery
//! never has to tell such a record from a torn tail.

use crate::codec::{get_bytes, get_lp, get_u64, get_varint, put_lp, put_varint};
use crate::crc32c::crc32c;
use crate::error::{Error, Result, corrupt};
use crate::frame::Frames;
use crate::vfs::VFile;

pub const KIND_DEL: u8 = 0;
pub const KIND_PUT: u8 = 1;

/// One committed write batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub ts: u64,
    pub ops: Vec<(Vec<u8>, Option<Vec<u8>>)>,
}

/// Largest payload of one record: its length field is a `u32`.
pub const MAX_PAYLOAD: u64 = u32::MAX as u64;

/// Payload length of a record for `ops` (without the 8-byte crc and length header).
fn payload_len(ops: &[(Vec<u8>, Option<Vec<u8>>)]) -> u64 {
    let lp = |n: usize| varint_len(n as u64) + n as u64;
    let mut n = 8 + varint_len(ops.len() as u64);
    for (k, v) in ops {
        n += 1 + lp(k.len()) + v.as_ref().map_or(0, |v| lp(v.len()));
    }
    n
}

fn varint_len(mut v: u64) -> u64 {
    let mut n = 1;
    while v >= 0x80 {
        v >>= 7;
        n += 1;
    }
    n
}

/// Append the record of a committed batch to `out`. A batch whose record would not fit
/// the length field is refused and nothing is appended.
pub fn encode(ts: u64, ops: &[(Vec<u8>, Option<Vec<u8>>)], out: &mut Vec<u8>) -> Result<()> {
    encode_limited(ts, ops, out, MAX_PAYLOAD)
}

fn encode_limited(ts: u64, ops: &[(Vec<u8>, Option<Vec<u8>>)], out: &mut Vec<u8>, limit: u64) -> Result<()> {
    let need = payload_len(ops);
    if need > limit {
        return Err(Error::Invalid(format!("commit too large: its log record would hold {need} bytes, at most {limit} fit in one record")));
    }
    let start = out.len();
    out.extend_from_slice(&[0u8; 8]);
    out.extend_from_slice(&ts.to_le_bytes());
    put_varint(out, ops.len() as u64);
    for (k, v) in ops {
        match v {
            Some(v) => {
                out.push(KIND_PUT);
                put_lp(out, k);
                put_lp(out, v);
            }
            None => {
                out.push(KIND_DEL);
                put_lp(out, k);
            }
        }
    }
    debug_assert_eq!((out.len() - start - 8) as u64, need);
    let len = u32::try_from(out.len() - start - 8).expect("length checked above");
    out[start + 4..start + 8].copy_from_slice(&len.to_le_bytes());
    let crc = crc32c(&out[start + 4..]);
    out[start..start + 4].copy_from_slice(&crc.to_le_bytes());
    Ok(())
}

fn decode_payload(p: &[u8]) -> Result<Record> {
    let mut pos = 0;
    let ts = get_u64(p, &mut pos)?;
    let n = get_varint(p, &mut pos)?;
    // Spec storage-format.md ("Write-ahead log record payload"): each op is at least 2 bytes
    // (1-byte kind + at least 1-byte key length varint). Check before reserving memory.
    let max_ops = (p.len() - pos) / 2;
    if n > max_ops as u64 {
        return corrupt("wal: op count exceeds payload");
    }
    let n = n as usize;
    let mut ops = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        let kind = get_bytes(p, &mut pos, 1)?[0];
        let k = get_lp(p, &mut pos)?.to_vec();
        match kind {
            KIND_PUT => ops.push((k, Some(get_lp(p, &mut pos)?.to_vec()))),
            KIND_DEL => ops.push((k, None)),
            _ => return corrupt("wal: bad op kind"),
        }
    }
    if pos != p.len() {
        return corrupt("wal: trailing bytes in record");
    }
    Ok(Record { ts, ops })
}

/// Read every valid record of a log. Returns the records and the length of the valid
/// prefix (the caller truncates the file there). The file is read record by record
/// (`crate::frame`), so its size, real or claimed by a damaged header, is never an
/// allocation.
pub fn read_all(f: &dyn VFile) -> Result<(Vec<Record>, u64)> {
    let mut out = vec![];
    let pos = visit(f, |r| {
        out.push(r);
        Ok(())
    })?;
    Ok((out, pos))
}

/// Visit records without buffering the file. Returns the length of the valid prefix;
/// an immutable archive must require this to equal the entire file length.
pub fn visit(f: &dyn VFile, mut record: impl FnMut(Record) -> Result<()>) -> Result<u64> {
    let frames = Frames::new(f, 9)?;
    let len = frames.len();
    let mut pos = 0u64;
    while pos < len {
        let rec = frames.payload_at(pos)?.and_then(|p| decode_payload(&p).ok().map(|r| (r, p.len() as u64)));
        match rec {
            Some((r, n)) => {
                record(r)?;
                pos += 8 + n;
            }
            None => {
                // Torn tail or corruption? A valid record anywhere after this point means
                // the damage is in the middle of acknowledged data.
                if frames.any_record(pos + 1, len.saturating_sub(16), |p| decode_payload(p).is_ok())? {
                    return corrupt(format!("wal: damaged record at offset {pos} followed by valid records"));
                }
                break;
            }
        }
    }
    Ok(pos)
}

/// A log file whose commits are queued in memory while another thread syncs it.
///
/// `append` (called under the tree's lock) writes at once when no sync is running, as a
/// plain log does. While a sync is running it only queues the bytes: on some systems a
/// `write` to a file blocks while another thread syncs that file (macOS: 3.6 ms on average
/// against 0.014 ms, measured), and a commit that waited there held the tree's lock the
/// whole time, with every reader and every other commit. The syncing thread writes the queue
/// (before its sync, and once more after it for what arrived meanwhile), in order, so the
/// file only ever receives commits in the order they were made. A commit is acknowledged
/// only after a sync that covers it, as before; what a crash may lose is what no sync
/// covered, and what a queue holds is written no later than the end of the running sync.
pub struct BufferedLog {
    shared: std::sync::Arc<Shared>,
    /// The length the log has once everything queued is written.
    len: u64,
}

struct Shared {
    file: std::sync::Mutex<Box<dyn VFile>>,
    pending: std::sync::Mutex<Vec<u8>>,
    /// A write or sync failed: the file may hold a partial record, so nothing is appended
    /// after it.
    failed: std::sync::atomic::AtomicBool,
    /// Appends so far, and how many of them a sync that returned has covered.
    appends: std::sync::atomic::AtomicU64,
    synced: std::sync::atomic::AtomicU64,
}

impl Shared {
    fn failed_error() -> Error {
        Error::Io(std::io::Error::other("the log failed to write or sync earlier"))
    }

    fn take_pending(&self) -> Vec<u8> {
        std::mem::take(&mut *self.pending.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Write the queue with the file held (the queue precedes anything written after it).
    fn write_pending(&self, f: &mut Box<dyn VFile>) -> Result<()> {
        let data = self.take_pending();
        if data.is_empty() {
            return Ok(());
        }
        let t = std::time::Instant::now();
        let r = f.append(&data);
        crate::srvcount::since(&crate::srvcount::WAL_WRITE_NS, t);
        r
    }

    /// Write what is queued, then sync the file, then write what was queued meanwhile.
    fn write_and_sync(&self, sync: bool) -> Result<()> {
        use std::sync::atomic::Ordering::SeqCst;
        let mut f = self.file.lock().unwrap_or_else(|e| e.into_inner());
        if self.failed.load(SeqCst) {
            return Err(Self::failed_error());
        }
        // (counted before the queue is written: what is counted here is in the file at the sync)
        let covered = self.appends.load(SeqCst);
        let r = self.write_pending(&mut f).and_then(|()| if sync { f.sync() } else { Ok(()) });
        // What queued while the sync ran goes to the file now, not at the next commit.
        let r = r.and_then(|()| if sync { self.write_pending(&mut f) } else { Ok(()) });
        if r.is_err() {
            self.failed.store(true, SeqCst);
        } else if sync {
            self.synced.fetch_max(covered, SeqCst);
        }
        r
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // A log closed with commits still queued (none was syncing): they were never
        // acknowledged as durable, but a plain log would have written them.
        if !self.failed.load(std::sync::atomic::Ordering::SeqCst) {
            let f = self.file.get_mut().unwrap_or_else(|e| e.into_inner());
            let data = std::mem::take(self.pending.get_mut().unwrap_or_else(|e| e.into_inner()));
            if !data.is_empty() {
                let _ = f.append(&data);
            }
        }
    }
}

/// Queue-while-syncing wrapper for a log (see [`BufferedLog`]).
pub fn buffered(file: Box<dyn VFile>) -> Box<dyn VFile> {
    let len = file.len().unwrap_or(0);
    Box::new(BufferedLog {
        shared: std::sync::Arc::new(Shared {
            file: std::sync::Mutex::new(file),
            pending: std::sync::Mutex::new(Vec::new()),
            failed: std::sync::atomic::AtomicBool::new(false),
            appends: Default::default(),
            synced: Default::default(),
        }),
        len,
    })
}

impl VFile for BufferedLog {
    fn len(&self) -> Result<u64> {
        Ok(self.len)
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> Result<()> {
        self.shared.write_and_sync(false)?;
        self.shared.file.lock().unwrap_or_else(|e| e.into_inner()).read_at(off, buf)
    }
    fn append(&mut self, data: &[u8]) -> Result<()> {
        use std::sync::TryLockError;
        use std::sync::atomic::Ordering::SeqCst;
        if self.shared.failed.load(SeqCst) {
            return Err(Shared::failed_error());
        }
        match self.shared.file.try_lock() {
            Ok(mut f) => {
                let r = self.shared.write_pending(&mut f).and_then(|()| f.append(data));
                if r.is_err() {
                    self.shared.failed.store(true, SeqCst);
                    return r;
                }
            }
            Err(TryLockError::WouldBlock) => self.shared.pending.lock().unwrap_or_else(|e| e.into_inner()).extend_from_slice(data),
            Err(TryLockError::Poisoned(e)) => {
                let mut f = e.into_inner();
                self.shared.write_pending(&mut f).and_then(|()| f.append(data))?;
            }
        }
        self.len += data.len() as u64;
        self.shared.appends.fetch_add(1, SeqCst);
        Ok(())
    }
    fn sync(&mut self) -> Result<()> {
        self.shared.write_and_sync(true)
    }
    fn unsynced(&self) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        self.shared.synced.load(SeqCst) < self.shared.appends.load(SeqCst)
    }
    fn syncer(&self) -> Option<crate::vfs::Syncer> {
        let shared = self.shared.clone();
        Some(Box::new(move || shared.write_and_sync(true)))
    }
    fn preallocate(&mut self, bytes: u64) {
        self.shared.file.lock().unwrap_or_else(|e| e.into_inner()).preallocate(bytes);
    }
    fn seal(&mut self) {
        // Queued commits that were never written are in a table (the log is being retired
        // because its memtable was flushed) or were not acknowledged.
        if self.shared.write_and_sync(false).is_ok() {
            self.shared.file.lock().unwrap_or_else(|e| e.into_inner()).seal();
        }
    }
    fn truncate(&mut self, len: u64) -> Result<()> {
        self.shared.write_and_sync(false)?;
        self.shared.file.lock().unwrap_or_else(|e| e.into_inner()).truncate(len)?;
        self.len = len;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::get_u32;

    /// Try to read one record at `pos` of `buf`: `Ok(Some((record, next)))`, or `Ok(None)` if
    /// the bytes there are not a valid record.
    fn try_record(buf: &[u8], pos: usize) -> Option<(Record, usize)> {
        let mut p = pos;
        let crc = get_u32(buf, &mut p).ok()?;
        let len = get_u32(buf, &mut p).ok()? as usize;
        let end = (p).checked_add(len)?;
        if end > buf.len() || len < 9 {
            return None;
        }
        if crc32c(&buf[pos + 4..end]) != crc {
            return None;
        }
        decode_payload(&buf[p..end]).ok().map(|r| (r, end))
    }

    #[test]
    fn round_trip() {
        let ops = vec![(b"a".to_vec(), Some(b"1".to_vec())), (b"b".to_vec(), None)];
        let mut buf = vec![];
        encode(5, &ops, &mut buf).unwrap();
        encode(6, &ops[..1], &mut buf).unwrap();
        let (r, next) = try_record(&buf, 0).unwrap();
        assert_eq!(r, Record { ts: 5, ops: ops.clone() });
        let (r2, end) = try_record(&buf, next).unwrap();
        assert_eq!(r2.ts, 6);
        assert_eq!(end, buf.len());
        let mut bad = buf.clone();
        bad[10] ^= 1;
        assert!(try_record(&bad, 0).is_none());
    }

    #[test]
    fn payload_length_is_exact() {
        let big = vec![7u8; 300];
        let ops = vec![(b"k".to_vec(), Some(big.clone())), (big.clone(), None), (vec![], Some(vec![]))];
        let mut buf = vec![];
        encode(9, &ops, &mut buf).unwrap();
        assert_eq!(payload_len(&ops), buf.len() as u64 - 8);
    }

    #[test]
    fn oversized_record_is_refused_before_writing() {
        // A record must fit its u32 length field; one that would not is refused and
        // nothing is appended (before: the length was cut to 32 bits, the record was
        // written, and recovery dropped it as a torn tail after it was acknowledged).
        let ops = vec![(b"key".to_vec(), Some(vec![1u8; 64]))];
        let need = payload_len(&ops);
        let mut buf = b"earlier".to_vec();
        let e = encode_limited(1, &ops, &mut buf, need - 1).unwrap_err();
        assert!(matches!(e, Error::Invalid(ref m) if m.contains("commit too large")), "{e}");
        assert_eq!(buf, b"earlier");
        encode_limited(1, &ops, &mut buf, need).unwrap();
        assert_eq!(try_record(&buf, 7).unwrap().0.ops, ops);
        assert!(payload_len(&[(vec![0u8; 1], Some(vec![]))]) < MAX_PAYLOAD);
    }

    #[test]
    fn op_count_exceeding_payload_is_refused_before_reserving() {
        let mut payload = 1u64.to_le_bytes().to_vec();
        put_varint(&mut payload, 100_000);
        let err = decode_payload(&payload).unwrap_err();
        assert!(matches!(err, Error::Corruption(ref m) if m.contains("op count exceeds payload")), "{err}");
    }
}
