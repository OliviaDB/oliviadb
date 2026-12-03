// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Little helpers for the on-disk formats: LEB128 varints and fixed-width integers.

use crate::error::{Result, corrupt};

pub fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

/// Decode a varint at `*pos`, advancing it.
pub fn get_varint(buf: &[u8], pos: &mut usize) -> Result<u64> {
    let mut v = 0u64;
    let mut shift = 0;
    loop {
        let Some(&b) = buf.get(*pos) else {
            return corrupt("varint past end");
        };
        *pos += 1;
        if shift >= 64 {
            return corrupt("varint too long");
        }
        v |= ((b & 0x7F) as u64) << shift;
        if b & 0x80 == 0 {
            return Ok(v);
        }
        shift += 7;
    }
}

pub fn get_u32(buf: &[u8], pos: &mut usize) -> Result<u32> {
    let Some(s) = buf.get(*pos..*pos + 4) else {
        return corrupt("u32 past end");
    };
    *pos += 4;
    Ok(u32::from_le_bytes(s.try_into().unwrap()))
}

pub fn get_u64(buf: &[u8], pos: &mut usize) -> Result<u64> {
    let Some(s) = buf.get(*pos..*pos + 8) else {
        return corrupt("u64 past end");
    };
    *pos += 8;
    Ok(u64::from_le_bytes(s.try_into().unwrap()))
}

pub fn get_bytes<'a>(buf: &'a [u8], pos: &mut usize, n: usize) -> Result<&'a [u8]> {
    let Some(s) = buf.get(*pos..*pos + n) else {
        return corrupt("bytes past end");
    };
    *pos += n;
    Ok(s)
}

/// A length-prefixed byte string.
pub fn put_lp(out: &mut Vec<u8>, b: &[u8]) {
    put_varint(out, b.len() as u64);
    out.extend_from_slice(b);
}

pub fn get_lp<'a>(buf: &'a [u8], pos: &mut usize) -> Result<&'a [u8]> {
    let n = get_varint(buf, pos)? as usize;
    get_bytes(buf, pos, n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_round_trip() {
        for v in [0u64, 1, 127, 128, 255, 300, 1 << 32, u64::MAX] {
            let mut b = vec![];
            put_varint(&mut b, v);
            let mut p = 0;
            assert_eq!(get_varint(&b, &mut p).unwrap(), v);
            assert_eq!(p, b.len());
        }
        let mut p = 0;
        assert!(get_varint(&[0x80, 0x80], &mut p).is_err());
    }
}
