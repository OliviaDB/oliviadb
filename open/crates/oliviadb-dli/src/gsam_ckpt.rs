// SPDX-License-Identifier: Apache-2.0
//! The GSAM positions a symbolic checkpoint record holds, after its save areas
//! (spec/spec.md, "Symbolic checkpoint records"). The record is a sequence of save areas,
//! each a 4-byte length and its bytes; a program whose PSB has GSAM PCBs adds one trailer,
//! which is read from the end: magic, checksum, trailer length, version.

use oliviadb_core::crc32c::crc32c;

const MAGIC: &[u8; 8] = b"OLVGSPOS";
const VERSION: u16 = 1;
/// Starts the trailer; no save area has this length.
const MARKER: [u8; 4] = [0xFF; 4];
/// Version, length, checksum, magic.
const FOOTER: usize = 2 + 4 + 4 + 8;

/// Where one GSAM PCB stood at the checkpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Position {
    /// The PCB's number among the PSB's database PCBs, from 0.
    pub pcb: u16,
    pub dbd: String,
    pub output: bool,
    /// `F`, `V` or `U`.
    pub form: u8,
    /// RECORD= of the DBD.
    pub record: u32,
    /// Input: the next record to read. Output: the records written.
    pub next: u64,
    /// Length of record `next - 1` as stored (0 when `next` is 0).
    pub last_len: u32,
}

/// Append the trailer to a record that holds the save areas.
pub(crate) fn append(rec: &mut Vec<u8>, positions: &[Position]) {
    let start = rec.len();
    rec.extend_from_slice(&MARKER);
    rec.extend_from_slice(&(positions.len() as u16).to_be_bytes());
    for p in positions {
        rec.extend_from_slice(&p.pcb.to_be_bytes());
        rec.push(p.dbd.len() as u8);
        rec.extend_from_slice(p.dbd.as_bytes());
        rec.push(u8::from(p.output));
        rec.push(p.form);
        rec.extend_from_slice(&p.record.to_be_bytes());
        rec.extend_from_slice(&p.next.to_be_bytes());
        rec.extend_from_slice(&p.last_len.to_be_bytes());
    }
    rec.extend_from_slice(&VERSION.to_be_bytes());
    let len = (rec.len() - start + FOOTER - 2) as u32;
    rec.extend_from_slice(&len.to_be_bytes());
    let sum = crc32c(&rec[start..]);
    rec.extend_from_slice(&sum.to_be_bytes());
    rec.extend_from_slice(MAGIC);
}

/// The save areas of a record and, if it ends in a trailer that matches exactly, the GSAM
/// positions. Anything else is a record of save areas only.
pub(crate) fn split(rec: &[u8]) -> (&[u8], Option<Vec<Position>>) {
    match trailer(rec) {
        Some((start, positions)) => (&rec[..start], Some(positions)),
        None => (rec, None),
    }
}

fn trailer(rec: &[u8]) -> Option<(usize, Vec<Position>)> {
    let magic = rec.len().checked_sub(MAGIC.len())?;
    if &rec[magic..] != MAGIC {
        return None;
    }
    let sum_at = magic.checked_sub(4)?;
    let len_at = sum_at.checked_sub(4)?;
    let version_at = len_at.checked_sub(2)?;
    let len = u32::from_be_bytes(rec[len_at..sum_at].try_into().ok()?) as usize;
    let start = rec.len().checked_sub(len)?;
    if start > version_at
        || u16::from_be_bytes(rec[version_at..len_at].try_into().ok()?) != VERSION
        || u32::from_be_bytes(rec[sum_at..magic].try_into().ok()?) != crc32c(&rec[start..sum_at])
        || !whole_areas(&rec[..start])
    {
        return None;
    }
    let mut body = &rec[start..version_at];
    let mut take = |n: usize| -> Option<&[u8]> {
        let (a, b) = body.split_at_checked(n)?;
        body = b;
        Some(a)
    };
    if take(4)? != MARKER {
        return None;
    }
    let count = u16::from_be_bytes(take(2)?.try_into().ok()?);
    let mut out = Vec::new();
    for _ in 0..count {
        let pcb = u16::from_be_bytes(take(2)?.try_into().ok()?);
        let n = take(1)?[0] as usize;
        let dbd = String::from_utf8(take(n)?.to_vec()).ok()?;
        let output = take(1)?[0] != 0;
        let form = take(1)?[0];
        let record = u32::from_be_bytes(take(4)?.try_into().ok()?);
        let next = u64::from_be_bytes(take(8)?.try_into().ok()?);
        let last_len = u32::from_be_bytes(take(4)?.try_into().ok()?);
        out.push(Position { pcb, dbd, output, form, record, next, last_len });
    }
    body.is_empty().then_some((start, out))
}

/// Whether `rec` is a sequence of whole save areas.
fn whole_areas(mut rec: &[u8]) -> bool {
    while !rec.is_empty() {
        let Some((n, rest)) = rec.split_at_checked(4) else { return false };
        let n = u32::from_be_bytes([n[0], n[1], n[2], n[3]]) as usize;
        let Some(rest) = rest.get(n..) else { return false };
        rec = rest;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn areas(list: &[&[u8]]) -> Vec<u8> {
        list.iter().flat_map(|a| (a.len() as u32).to_be_bytes().into_iter().chain(a.iter().copied())).collect()
    }

    fn position() -> Position {
        Position { pcb: 1, dbd: "GS".into(), output: true, form: b'F', record: 20, next: 5, last_len: 20 }
    }

    #[test]
    fn a_trailer_is_read_back_after_the_save_areas() {
        let mut rec = areas(&[b"COUNT", b""]);
        let plain = rec.clone();
        append(&mut rec, &[position()]);
        assert_eq!(split(&rec), (&plain[..], Some(vec![position()])));
    }

    /// A record without a trailer whose save area ends in the magic, or even in a whole copy
    /// of a trailer, is a record of save areas only.
    #[test]
    fn save_area_bytes_are_never_a_trailer() {
        let rec = areas(&[b"ABC OLVGSPOS"]);
        assert_eq!(split(&rec), (&rec[..], None));
        let mut copy = Vec::new();
        append(&mut copy, &[position()]);
        for list in [vec![&copy[..]], vec![&b"X"[..], &copy[..]]] {
            let rec = areas(&list);
            assert_eq!(split(&rec), (&rec[..], None));
        }
    }

    #[test]
    fn a_damaged_trailer_is_no_trailer() {
        let mut rec = areas(&[b"COUNT"]);
        append(&mut rec, &[position()]);
        for i in 9..rec.len() {
            let mut bad = rec.clone();
            bad[i] ^= 1;
            assert_eq!(split(&bad), (&bad[..], None), "byte {i}");
        }
        assert_eq!(split(&rec[..rec.len() - 1]).1, None);
        assert_eq!(split(b"OLVGSPOS").1, None);
    }
}
