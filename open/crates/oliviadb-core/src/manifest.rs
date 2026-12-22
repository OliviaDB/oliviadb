// SPDX-License-Identifier: Apache-2.0
//! The manifest: which tables make up each level, which log is current, and the engine's
//! persistent counters. It is a log of edit batches (`MANIFEST-<seq>`, records framed as
//! in the WAL); `CURRENT` names the live manifest. Every change to the set of tables is
//! one atomic record, written and synced before the change is used.
//!
//! As in the WAL, a record's payload length is a `u32`: a batch whose record would be
//! longer is refused by [`encode_batch`] (`Error::Invalid`) and nothing is appended, so
//! no such record is ever written.

use crate::codec::{get_bytes, get_lp, get_u64, get_varint, put_lp, put_varint};
use crate::crc32c::crc32c;
use crate::error::{Error, Result, corrupt};
use crate::frame::Frames;
use crate::table::TableMeta;
use crate::vfs::VFile;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edit {
    AddTable {
        level: u8,
        meta: TableMeta,
    },
    RemoveTable {
        level: u8,
        id: u64,
    },
    /// Logs with a lower sequence are fully contained in tables.
    LogNumber(u64),
    NextId(u64),
    /// Highest version stored in tables (the clock never goes below it).
    LastTs(u64),
    GcWatermark(u64),
    CompactPointer {
        level: u8,
        key: Vec<u8>,
    },
}

/// Append the record of an edit batch to `out`; refused (nothing appended) when the
/// record would not fit its `u32` length field.
pub fn encode_batch(edits: &[Edit], out: &mut Vec<u8>) -> Result<()> {
    encode_batch_limited(edits, out, u32::MAX as u64)
}

fn encode_batch_limited(edits: &[Edit], out: &mut Vec<u8>, limit: u64) -> Result<()> {
    let start = out.len();
    out.extend_from_slice(&[0u8; 8]);
    put_varint(out, edits.len() as u64);
    for e in edits {
        match e {
            Edit::AddTable { level, meta } => {
                out.push(1);
                out.push(*level);
                put_varint(out, meta.id);
                put_varint(out, meta.size);
                put_varint(out, meta.entries);
                put_lp(out, &meta.smallest);
                out.extend_from_slice(&meta.smallest_ts.to_le_bytes());
                put_lp(out, &meta.largest);
                out.extend_from_slice(&meta.largest_ts.to_le_bytes());
                out.extend_from_slice(&meta.max_ts.to_le_bytes());
            }
            Edit::RemoveTable { level, id } => {
                out.push(2);
                out.push(*level);
                put_varint(out, *id);
            }
            Edit::LogNumber(n) => {
                out.push(3);
                put_varint(out, *n);
            }
            Edit::NextId(n) => {
                out.push(4);
                put_varint(out, *n);
            }
            Edit::LastTs(n) => {
                out.push(5);
                out.extend_from_slice(&n.to_le_bytes());
            }
            Edit::GcWatermark(n) => {
                out.push(6);
                out.extend_from_slice(&n.to_le_bytes());
            }
            Edit::CompactPointer { level, key } => {
                out.push(7);
                out.push(*level);
                put_lp(out, key);
            }
        }
    }
    let payload = (out.len() - start - 8) as u64;
    if payload > limit {
        out.truncate(start);
        return Err(Error::Invalid(format!("manifest edit batch too large: its record would hold {payload} bytes, at most {limit} fit in one record")));
    }
    let len = u32::try_from(payload).expect("length checked above");
    out[start + 4..start + 8].copy_from_slice(&len.to_le_bytes());
    let crc = crc32c(&out[start + 4..]);
    out[start..start + 4].copy_from_slice(&crc.to_le_bytes());
    Ok(())
}

fn decode_batch(p: &[u8]) -> Result<Vec<Edit>> {
    let mut pos = 0;
    let n = get_varint(p, &mut pos)?;
    // Spec storage-format.md ("Manifest edit batch payload"): every edit is at least 2 bytes
    // (1-byte tag + at least 1 byte of payload). Check before reserving memory.
    let max_edits = (p.len() - pos) / 2;
    if n > max_edits as u64 {
        return corrupt("manifest: edit count exceeds payload");
    }
    let n = n as usize;
    let mut v = Vec::with_capacity(n.min(4096));
    for _ in 0..n {
        let tag = get_bytes(p, &mut pos, 1)?[0];
        v.push(match tag {
            1 => {
                let level = get_bytes(p, &mut pos, 1)?[0];
                let id = get_varint(p, &mut pos)?;
                let size = get_varint(p, &mut pos)?;
                let entries = get_varint(p, &mut pos)?;
                let smallest = get_lp(p, &mut pos)?.to_vec();
                let smallest_ts = get_u64(p, &mut pos)?;
                let largest = get_lp(p, &mut pos)?.to_vec();
                let largest_ts = get_u64(p, &mut pos)?;
                let max_ts = get_u64(p, &mut pos)?;
                Edit::AddTable { level, meta: TableMeta { id, size, entries, smallest, smallest_ts, largest, largest_ts, max_ts } }
            }
            2 => Edit::RemoveTable { level: get_bytes(p, &mut pos, 1)?[0], id: get_varint(p, &mut pos)? },
            3 => Edit::LogNumber(get_varint(p, &mut pos)?),
            4 => Edit::NextId(get_varint(p, &mut pos)?),
            5 => Edit::LastTs(get_u64(p, &mut pos)?),
            6 => Edit::GcWatermark(get_u64(p, &mut pos)?),
            7 => Edit::CompactPointer { level: get_bytes(p, &mut pos, 1)?[0], key: get_lp(p, &mut pos)?.to_vec() },
            _ => return corrupt("manifest: unknown edit tag"),
        });
    }
    if pos != p.len() {
        return corrupt("manifest: trailing bytes in record");
    }
    Ok(v)
}

/// Read all edit batches. A damaged final record (torn write of an edit that was never
/// used) is dropped; damage before a valid record is corruption. Returns the batches and
/// the valid length. The file is read record by record ([`crate::frame`]), never whole.
pub fn read_all(f: &dyn VFile) -> Result<(Vec<Vec<Edit>>, u64)> {
    // The shortest payload is an empty batch: its count, one byte.
    let frames = Frames::new(f, 1)?;
    let len = frames.len();
    let mut out = vec![];
    let mut pos = 0u64;
    while pos < len {
        let batch = frames.payload_at(pos)?.and_then(|p| decode_batch(&p).ok().map(|e| (e, p.len() as u64)));
        match batch {
            Some((e, n)) => {
                out.push(e);
                pos += 8 + n;
            }
            None => {
                if frames.any_record(pos + 1, len.saturating_sub(9), |p| decode_batch(p).is_ok())? {
                    return corrupt(format!("manifest: damaged record at offset {pos} followed by valid records"));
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

    #[test]
    fn oversized_batch_is_refused_before_writing() {
        // The record's length field is a u32; a batch that would not fit is refused and
        // nothing is appended (before: the length was cut to 32 bits and the record
        // written anyway).
        let edits = vec![Edit::CompactPointer { level: 1, key: vec![9u8; 100] }, Edit::NextId(7)];
        let mut probe = vec![];
        encode_batch(&edits, &mut probe).unwrap();
        let need = probe.len() as u64 - 8;
        let mut buf = b"prior".to_vec();
        let e = encode_batch_limited(&edits, &mut buf, need - 1).unwrap_err();
        assert!(matches!(e, Error::Invalid(ref m) if m.contains("too large")), "{e}");
        assert_eq!(buf, b"prior");
        encode_batch_limited(&edits, &mut buf, need).unwrap();
        assert_eq!(&buf[5..], &probe[..]);
        assert_eq!(decode_batch(&probe[8..]).unwrap(), edits);
    }

    #[test]
    fn edit_count_exceeding_payload_is_refused_before_reserving() {
        let mut payload = vec![];
        put_varint(&mut payload, 100_000);
        let err = decode_batch(&payload).unwrap_err();
        assert!(matches!(err, Error::Corruption(ref m) if m.contains("edit count exceeds payload")), "{err}");
    }
}
