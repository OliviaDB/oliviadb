// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Order-preserving tuple keys: each component's bytes with 0x00 escaped as 0x00 0xFF,
//! closed by 0x00 0x01. A tuple's encoding is a prefix of every longer tuple with the
//! same leading components, and byte order equals component-wise order.
//!
//! Keys never hold personal data: only surrogate ids, HMAC pseudonyms and fixed labels.

/// Encode components into a key.
pub fn key(parts: &[&[u8]]) -> Vec<u8> {
    let mut k = Vec::with_capacity(parts.iter().map(|p| p.len() + 2).sum());
    for p in parts {
        push(&mut k, p);
    }
    k
}

pub fn push(k: &mut Vec<u8>, p: &[u8]) {
    for &b in p {
        k.push(b);
        if b == 0 {
            k.push(0xFF);
        }
    }
    k.push(0);
    k.push(1);
}

/// Decode a key into its components.
pub fn parts(k: &[u8]) -> Vec<Vec<u8>> {
    let mut out = vec![];
    let mut cur = vec![];
    let mut i = 0;
    while i < k.len() {
        if k[i] == 0 && i + 1 < k.len() {
            if k[i + 1] == 0xFF {
                cur.push(0);
            } else {
                out.push(std::mem::take(&mut cur));
            }
            i += 2;
        } else {
            cur.push(k[i]);
            i += 1;
        }
    }
    out
}

/// The smallest key greater than every key starting with `prefix`.
pub fn prefix_end(prefix: &[u8]) -> Vec<u8> {
    let mut p = prefix.to_vec();
    while let Some(&last) = p.last() {
        if last == 0xFF {
            p.pop();
        } else {
            *p.last_mut().unwrap() += 1;
            return p;
        }
    }
    vec![0xFF; prefix.len() + 1]
}

/// Big-endian u64, so numeric order is byte order.
pub fn be(n: u64) -> [u8; 8] {
    n.to_be_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_and_round_trip() {
        let a = key(&[b"t", b"ab"]);
        let b = key(&[b"t", b"ab\0"]);
        let c = key(&[b"t", b"ac"]);
        let d = key(&[b"t", b"ab", b"x"]);
        assert!(a < d && d < b && b < c);
        assert!(d.starts_with(&a));
        assert_eq!(parts(&b), vec![b"t".to_vec(), b"ab\0".to_vec()]);
        assert!(prefix_end(&a) > d && prefix_end(&a) <= b);
    }
}
