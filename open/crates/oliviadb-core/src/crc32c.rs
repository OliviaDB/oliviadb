// SPDX-License-Identifier: Apache-2.0
//! CRC-32C (Castagnoli), slice-by-8, no dependencies. Every block, record and file
//! footer carries one; checksums are computed over the bytes as stored.

const POLY: u32 = 0x82F6_3B78;

const fn tables() -> [[u32; 256]; 8] {
    let mut t = [[0u32; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { (c >> 1) ^ POLY } else { c >> 1 };
            k += 1;
        }
        t[0][i] = c;
        i += 1;
    }
    let mut i = 0;
    while i < 256 {
        let mut s = 1;
        while s < 8 {
            let prev = t[s - 1][i];
            t[s][i] = (prev >> 8) ^ t[0][(prev & 0xFF) as usize];
            s += 1;
        }
        i += 1;
    }
    t
}

static T: [[u32; 256]; 8] = tables();

/// The product of two polynomials modulo the CRC's (bit 31 is x^0).
fn mul(a: u32, mut b: u32) -> u32 {
    let (mut m, mut p) = (1u32 << 31, 0u32);
    while m != 0 {
        if a & m != 0 {
            p ^= b;
        }
        m >>= 1;
        b = if b & 1 != 0 { (b >> 1) ^ POLY } else { b >> 1 };
    }
    p
}

/// x^(2^k) modulo the CRC's polynomial: enough for any shift of a 64-bit file offset.
const fn powers() -> [u32; 67] {
    let mut t = [0u32; 67];
    let mut p = 1u32 << 30; // x^1
    let mut k = 0;
    while k < 67 {
        t[k] = p;
        let (mut m, mut b, mut r) = (1u32 << 31, p, 0u32);
        while m != 0 {
            if p & m != 0 {
                r ^= b;
            }
            m >>= 1;
            b = if b & 1 != 0 { (b >> 1) ^ POLY } else { b >> 1 };
        }
        p = r;
        k += 1;
    }
    t
}

static X2N: [u32; 67] = powers();

/// `crc` of some bytes A, moved over `len` bytes: `crc(A || B) == shift(crc(A), len(B)) ^ crc(B)`.
/// With it the CRC of any part of a file comes from two CRCs of the running whole.
pub fn shift(crc: u32, len: u64) -> u32 {
    // x^(8 len)
    let (mut p, mut n, mut k) = (1u32 << 31, len, 3);
    while n != 0 {
        if n & 1 != 0 {
            p = mul(X2N[k], p);
        }
        n >>= 1;
        k += 1;
    }
    mul(p, crc)
}

/// Extend a running CRC (start with 0) by `data`, with the CPU's CRC-32C instructions
/// where there are any.
pub fn extend(crc: u32, data: &[u8]) -> u32 {
    #[cfg(all(target_arch = "aarch64", target_feature = "crc"))]
    {
        return unsafe { extend_aarch64(crc, data) };
    }
    #[cfg(target_arch = "x86_64")]
    {
        if std::is_x86_feature_detected!("sse4.2") {
            return unsafe { extend_sse42(crc, data) };
        }
    }
    #[allow(unreachable_code)]
    extend_soft(crc, data)
}

#[cfg(all(target_arch = "aarch64", target_feature = "crc"))]
#[target_feature(enable = "crc")]
unsafe fn extend_aarch64(crc: u32, data: &[u8]) -> u32 {
    use std::arch::aarch64::{__crc32cb, __crc32cd};
    let mut c = !crc;
    let (chunks, rest) = data.as_chunks::<8>();
    for ch in chunks {
        c = __crc32cd(c, u64::from_le_bytes(*ch));
    }
    for &b in rest {
        c = __crc32cb(c, b);
    }
    !c
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse4.2")]
unsafe fn extend_sse42(crc: u32, data: &[u8]) -> u32 {
    use std::arch::x86_64::{_mm_crc32_u8, _mm_crc32_u64};
    let mut c = !crc as u64;
    let (chunks, rest) = data.as_chunks::<8>();
    for ch in chunks {
        c = _mm_crc32_u64(c, u64::from_le_bytes(*ch));
    }
    let mut c = c as u32;
    for &b in rest {
        c = _mm_crc32_u8(c, b);
    }
    !c
}

/// The portable implementation (slice-by-8 tables).
pub fn extend_soft(crc: u32, data: &[u8]) -> u32 {
    let mut c = !crc;
    let (chunks, rest) = data.as_chunks::<8>();
    for ch in chunks {
        let lo = u32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]) ^ c;
        let hi = u32::from_le_bytes([ch[4], ch[5], ch[6], ch[7]]);
        c = T[7][(lo & 0xFF) as usize]
            ^ T[6][((lo >> 8) & 0xFF) as usize]
            ^ T[5][((lo >> 16) & 0xFF) as usize]
            ^ T[4][(lo >> 24) as usize]
            ^ T[3][(hi & 0xFF) as usize]
            ^ T[2][((hi >> 8) & 0xFF) as usize]
            ^ T[1][((hi >> 16) & 0xFF) as usize]
            ^ T[0][(hi >> 24) as usize];
    }
    for &b in rest {
        c = (c >> 8) ^ T[0][((c ^ b as u32) & 0xFF) as usize];
    }
    !c
}

/// CRC-32C of `data`.
pub fn crc32c(data: &[u8]) -> u32 {
    extend(0, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shift_joins_the_crcs_of_two_parts() {
        let data: Vec<u8> = (0..70_000u32).map(|i| (i.wrapping_mul(2654435761) >> 24) as u8).collect();
        for cut in [0, 1, 7, 8, 4096, 65_535, data.len()] {
            let (a, b) = data.split_at(cut);
            assert_eq!(crc32c(&data), shift(crc32c(a), b.len() as u64) ^ crc32c(b), "cut at {cut}");
        }
        // A shift of more than 4 GiB is the same as two shifts that add up to it.
        assert_eq!(shift(0x1234_5678, 5 << 30), shift(shift(0x1234_5678, 1 << 30), 4 << 30));
    }

    #[test]
    fn known_vectors() {
        // RFC 3720 (iSCSI) appendix B.4 test vectors.
        assert_eq!(crc32c(&[0u8; 32]), 0x8A91_36AA);
        assert_eq!(crc32c(&[0xFFu8; 32]), 0x62A8_AB43);
        let inc: Vec<u8> = (0u8..32).collect();
        assert_eq!(crc32c(&inc), 0x46DD_794E);
        let dec: Vec<u8> = (0u8..32).rev().collect();
        assert_eq!(crc32c(&dec), 0x113F_DB5C);
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
    }

    #[test]
    fn hardware_equals_portable() {
        let mut r = crate::rng::Rng::new(5);
        for len in [0usize, 1, 7, 8, 9, 63, 64, 1000, 16384] {
            let mut d = vec![0u8; len];
            r.fill(&mut d);
            assert_eq!(extend(0, &d), extend_soft(0, &d), "len {len}");
            assert_eq!(extend(0x1234_5678, &d), extend_soft(0x1234_5678, &d));
        }
    }

    #[test]
    fn incremental_equals_whole() {
        let data: Vec<u8> = (0..1000u32).map(|i| (i * 7 + 3) as u8).collect();
        for cut in [0, 1, 7, 8, 9, 500, 999, 1000] {
            assert_eq!(extend(extend(0, &data[..cut]), &data[cut..]), crc32c(&data));
        }
    }
}
