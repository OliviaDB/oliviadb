// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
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
    let n = get_varint(p, &mut pos)? as usize;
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
/// ([`crate::frame`]), so its size, real or claimed by a damaged header, is never an
/// allocation.
pub fn read_all(f: &dyn VFile) -> Result<(Vec<Record>, u64)> {
    let frames = Frames::new(f, 9)?;
    let len = frames.len();
    let mut out = vec![];
    let mut pos = 0u64;
    while pos < len {
        let rec = frames.payload_at(pos)?.and_then(|p| decode_payload(&p).ok().map(|r| (r, p.len() as u64)));
        match rec {
            Some((r, n)) => {
                out.push(r);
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
    Ok((out, pos))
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
}
