// SPDX-License-Identifier: Apache-2.0
//! Little helpers for the on-disk formats: LEB128 varints and fixed-width integers.

use crate::error::{Result, corrupt};

pub fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

/// Decode a varint at `*pos`, advancing it. The one-byte case (every length of a short key
/// or value) is inlined into the block decoder; longer ones take the loop.
#[inline]
pub fn get_varint(buf: &[u8], pos: &mut usize) -> Result<u64> {
    if let Some(&b) = buf.get(*pos)
        && b < 0x80
    {
        *pos += 1;
        return Ok(u64::from(b));
    }
    get_varint_long(buf, pos)
}

fn get_varint_long(buf: &[u8], pos: &mut usize) -> Result<u64> {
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
    let Some(end) = pos.checked_add(4) else {
        return corrupt("u32 past end");
    };
    let Some(s) = buf.get(*pos..end) else {
        return corrupt("u32 past end");
    };
    *pos = end;
    Ok(u32::from_le_bytes(s.try_into().unwrap()))
}

pub fn get_u64(buf: &[u8], pos: &mut usize) -> Result<u64> {
    let Some(end) = pos.checked_add(8) else {
        return corrupt("u64 past end");
    };
    let Some(s) = buf.get(*pos..end) else {
        return corrupt("u64 past end");
    };
    *pos = end;
    Ok(u64::from_le_bytes(s.try_into().unwrap()))
}

pub fn get_bytes<'a>(buf: &'a [u8], pos: &mut usize, n: usize) -> Result<&'a [u8]> {
    let Some(end) = pos.checked_add(n) else {
        return corrupt("bytes past end");
    };
    let Some(s) = buf.get(*pos..end) else {
        return corrupt("bytes past end");
    };
    *pos = end;
    Ok(s)
}

/// A length-prefixed byte string.
pub fn put_lp(out: &mut Vec<u8>, b: &[u8]) {
    put_varint(out, b.len() as u64);
    out.extend_from_slice(b);
}

pub fn get_lp<'a>(buf: &'a [u8], pos: &mut usize) -> Result<&'a [u8]> {
    let n = usize::try_from(get_varint(buf, pos)?).map_err(|_| crate::error::Error::Corruption("length overflows".into()))?;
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
        let mut p = 1;
        assert!(get_bytes(&[1, 2, 3], &mut p, usize::MAX).is_err());
        let mut p = usize::MAX;
        assert!(get_u32(&[1, 2, 3, 4], &mut p).is_err());
        assert!(get_u64(&[1, 2, 3, 4, 5, 6, 7, 8], &mut p).is_err());
    }
}
