// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Hierarchical path keys.
//!
//! A node of a tree is stored under the concatenation of one *component* per level, from
//! the root down. A component is
//!
//! ```text
//! [type code: u16 big-endian][bucket: bucket_len bytes][key: key_len bytes][ordinal]
//! ```
//!
//! * The type code orders sibling node types. Codes are given in the order of the schema
//!   with gaps (0x0100, 0x0200, ...), so a new type can be placed between two existing
//!   ones without rewriting keys.
//! * The bucket is an optional fixed-length placement prefix (for hashed placement of
//!   roots); most types have none.
//! * The key is the node's key field as raw bytes, fixed length per type, compared
//!   bytewise. It is never normalized: any re-encoding would change the order.
//! * The ordinal is present only for types whose key does not identify a node among its
//!   siblings (duplicate keys, or no key at all). It is a fractional index: digits
//!   `0x01..=0xFF` terminated by `0x00` (see [`ordinal_between`]).
//!
//! Because the type fixes the length of everything except the ordinal, and the ordinal
//! carries its own terminator, components are self-delimiting given the schema. A
//! parent's key is a prefix of all its descendants' keys, siblings sort by (type, bucket,
//! key, ordinal), and so the byte order of path keys is exactly the pre-order traversal
//! of the trees: "next node" is "next key".

use crate::error::{Result, corrupt};
use crate::schema::Schema;

/// One decoded component of a path key, as offsets into the key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Comp {
    /// Index of the node type in the schema.
    pub ty: usize,
    /// Offset of the type code.
    pub start: usize,
    /// Offset of the key field (after the bucket).
    pub key_start: usize,
    /// End of the key field.
    pub key_end: usize,
    /// End of the component (after the ordinal, if any).
    pub end: usize,
}

/// Decode all components of `key`.
pub fn split(schema: &Schema, key: &[u8], out: &mut Vec<Comp>) -> Result<()> {
    out.clear();
    let mut pos = 0;
    let mut parent: Option<usize> = None;
    while pos < key.len() {
        let c = comp_at(schema, key, pos, parent)?;
        parent = Some(c.ty);
        pos = c.end;
        out.push(c);
    }
    Ok(())
}

/// Decode the component of `key` that starts at `pos`, a child of a node of type `parent`
/// (`None`: a root). A reader that already has the parent's components decodes only its
/// children's last one.
pub fn comp_at(schema: &Schema, key: &[u8], pos: usize, parent: Option<usize>) -> Result<Comp> {
    let Some(code) = key.get(pos..pos + 2) else {
        return corrupt("path key: truncated type code");
    };
    let code = u16::from_be_bytes([code[0], code[1]]);
    let Some(ty) = schema.by_code(code) else {
        return corrupt(format!("path key: unknown type code {code:#06x}"));
    };
    let t = &schema.types[ty];
    if t.parent != parent {
        return corrupt(format!("path key: type {} under the wrong parent", t.name));
    }
    let key_start = pos + 2 + t.bucket_len as usize;
    let key_end = if t.parts.is_empty() {
        key_start + t.key_len as usize
    } else {
        // Format 2: each part is self-delimiting.
        let mut p = key_start;
        for part in &t.parts {
            crate::typedkey::skip(key, &mut p, part)?;
        }
        p
    };
    if key_end > key.len() {
        return corrupt("path key: truncated key field");
    }
    let mut end = key_end;
    if t.ordinal {
        match key[key_end..].iter().position(|&b| b == 0) {
            Some(n) => end = key_end + n + 1,
            None => return corrupt("path key: unterminated ordinal"),
        }
    }
    Ok(Comp { ty, start: pos, key_start, key_end, end })
}

/// Append one component to `out`. `ordinal` is the digit string without terminator
/// (ignored for types without ordinals).
pub fn push_comp(schema: &Schema, out: &mut Vec<u8>, ty: usize, bucket: &[u8], key: &[u8], ordinal: &[u8]) {
    let t = &schema.types[ty];
    debug_assert_eq!(bucket.len(), t.bucket_len as usize);
    debug_assert!(!t.parts.is_empty() || key.len() == t.key_len as usize);
    out.extend_from_slice(&t.code.to_be_bytes());
    out.extend_from_slice(bucket);
    out.extend_from_slice(key);
    if t.ordinal {
        debug_assert!(!ordinal.is_empty() && ordinal.iter().all(|&d| d != 0));
        out.extend_from_slice(ordinal);
        out.push(0);
    }
}

/// Append one component of a format-2 type: its key parts encoded from `values`.
pub fn push_typed(schema: &Schema, out: &mut Vec<u8>, ty: usize, bucket: &[u8], values: &[crate::typedkey::KeyValue], ordinal: &[u8]) -> Result<()> {
    let t = &schema.types[ty];
    if t.parts.is_empty() {
        return Err(crate::error::Error::Invalid(format!("{}: a format-1 type has no typed key", t.name)));
    }
    let key = crate::typedkey::encode_key(&t.parts, values)?;
    push_comp(schema, out, ty, bucket, &key, ordinal);
    Ok(())
}

/// The key values of a component of a format-2 type.
pub fn typed_key(schema: &Schema, key: &[u8], c: &Comp) -> Result<Vec<crate::typedkey::KeyValue>> {
    crate::typedkey::decode_key(&schema.types[c.ty].parts, &key[c.key_start..c.key_end])
}

/// The smallest byte string greater than every string that starts with `prefix`, or
/// `None` if there is none (the prefix is empty or all 0xFF).
pub fn prefix_successor(prefix: &[u8]) -> Option<Vec<u8>> {
    let mut v = prefix.to_vec();
    while let Some(last) = v.pop() {
        if last < 0xFF {
            v.push(last + 1);
            return Some(v);
        }
    }
    None
}

/// Successor of a whole key: the smallest key strictly greater (`key` followed by 0x00).
pub fn key_successor(key: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(key.len() + 1);
    v.extend_from_slice(key);
    v.push(0);
    v
}

const B: u32 = 255; // digit values 0..=254, stored as bytes 1..=255

/// A fractional index strictly between `lo` and `hi` (digit strings as stored, bytes
/// `0x01..=0xFF`, no terminator). `lo = None` means "before everything", `hi = None`
/// "after everything". Never ends in the smallest digit, so there is always room
/// between any two results. Appends and prepends step by one digit (254 of them before
/// the string grows by a byte); inserts in the middle bisect.
pub fn ordinal_between(lo: Option<&[u8]>, hi: Option<&[u8]>) -> Vec<u8> {
    let a: Vec<u32> = lo.unwrap_or(&[]).iter().map(|&d| d as u32 - 1).collect();
    let b: Option<Vec<u32>> = hi.map(|h| h.iter().map(|&d| d as u32 - 1).collect());
    if let (Some(lo), Some(hi)) = (lo, hi) {
        assert!(lo < hi, "ordinal_between: lo must be below hi");
    }
    let mut out: Vec<u32> = vec![];
    let mut i = 0;
    loop {
        let da = a.get(i).copied().unwrap_or(0);
        let db = match &b {
            Some(b) => b.get(i).copied().unwrap_or(0),
            None => B,
        };
        if da == db {
            out.push(da);
            i += 1;
            continue;
        }
        debug_assert!(da < db);
        if db - da > 1 {
            // Append: the smallest step up; prepend (nothing below): the smallest step
            // down; otherwise bisect.
            let m = if b.is_none() {
                da + 1
            } else if lo.is_none() {
                db - 1
            } else {
                da + (db - da) / 2
            };
            out.push(m);
            break;
        }
        // db == da + 1: keep da and find something above the rest of `a`, unbounded.
        out.push(da);
        i += 1;
        loop {
            let da = a.get(i).copied().unwrap_or(0);
            if da < B - 1 {
                let m = if b.is_none() {
                    da + 1
                } else if lo.is_none() {
                    B - 1
                } else {
                    da + 1 + (B - 1 - da) / 2
                };
                out.push(m);
                break;
            }
            out.push(da);
            i += 1;
        }
        break;
    }
    out.into_iter().map(|v| (v + 1) as u8).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn enc(d: &[u8]) -> Vec<u8> {
        let mut v = d.to_vec();
        v.push(0);
        v
    }

    /// Format 2 components keep the format-1 rules: a parent's key prefixes its subtree,
    /// components split back, byte order is pre-order with typed (and descending) parts.
    #[test]
    fn typed_components() {
        use crate::schema::{Twins, TypeDecl};
        use crate::typedkey::{Collation, KeyPart, KeyValue as V, PartType};
        let mut s = Schema::new(vec![
            TypeDecl { name: "Customer".into(), parent: None, bucket_len: 0, key_len: 0, twins: Twins::UniqueKey },
            TypeDecl { name: "Txn".into(), parent: Some(0), bucket_len: 0, key_len: 0, twins: Twins::UniqueKey },
        ])
        .unwrap();
        s.set_key_parts(0, vec![KeyPart::asc(PartType::String(Collation::Binary))]).unwrap();
        s.set_key_parts(1, vec![KeyPart::desc(PartType::Timestamp), KeyPart::asc(PartType::Int)]).unwrap();
        let key = |c: &str, txn: Option<(i128, i128)>| {
            let mut k = vec![];
            push_typed(&s, &mut k, 0, &[], &[V::Str(c.into())], &[]).unwrap();
            if let Some((t, n)) = txn {
                push_typed(&s, &mut k, 1, &[], &[V::Int(t), V::Int(n)], &[]).unwrap();
            }
            k
        };
        let order = [key("a", None), key("a", Some((300, 1))), key("a", Some((200, -1))), key("a", Some((200, 5))), key("a\0", None), key("ab", None)];
        assert!(order.windows(2).all(|w| w[0] < w[1]), "pre-order: the parent, its newest transactions first, then the next customers");
        assert!(order[2].starts_with(&order[0]));
        let mut comps = vec![];
        split(&s, &order[3], &mut comps).unwrap();
        assert_eq!(comps.len(), 2);
        assert_eq!(typed_key(&s, &order[3], &comps[1]).unwrap(), [V::Int(200), V::Int(5)]);
        assert_eq!(typed_key(&s, &order[3], &comps[0]).unwrap(), [V::Str("a".into())]);
        // A format-1 schema is unchanged by all this.
        assert!(s.set_key_parts(0, vec![]).is_err());
    }

    #[test]
    fn successor() {
        assert_eq!(prefix_successor(b"ab"), Some(b"ac".to_vec()));
        assert_eq!(prefix_successor(&[1, 0xFF]), Some(vec![2]));
        assert_eq!(prefix_successor(&[0xFF, 0xFF]), None);
        assert!(key_successor(b"ab").as_slice() > b"ab".as_slice());
        assert!(key_successor(b"ab").as_slice() < b"ab\x00\x00".as_slice());
    }

    #[test]
    fn ordinals_stay_ordered_under_random_inserts() {
        let mut r = Rng::new(7);
        let mut list: Vec<Vec<u8>> = vec![];
        for _ in 0..3000 {
            let at = r.below(list.len() as u64 + 1) as usize;
            let lo = if at == 0 { None } else { Some(list[at - 1].as_slice()) };
            let hi = list.get(at).map(|v| v.as_slice());
            let m = ordinal_between(lo, hi);
            assert!(m.iter().all(|&d| d != 0));
            assert_ne!(*m.last().unwrap(), 1, "never ends in the smallest digit");
            if let Some(lo) = lo {
                assert!(enc(lo) < enc(&m), "{lo:?} < {m:?}");
            }
            if let Some(hi) = hi {
                assert!(enc(&m) < enc(hi), "{m:?} < {hi:?}");
            }
            list.insert(at, m);
        }
        let max = list.iter().map(|v| v.len()).max().unwrap();
        assert!(max < 40, "random inserts grow keys logarithmically, got {max}");
    }

    #[test]
    fn monotonic_appends_and_prepends_grow_slowly() {
        let mut last: Option<Vec<u8>> = None;
        for _ in 0..2000 {
            let m = ordinal_between(last.as_deref(), None);
            if let Some(l) = &last {
                assert!(enc(l) < enc(&m));
            }
            last = Some(m);
        }
        assert!(last.unwrap().len() <= 10);
        let mut first: Option<Vec<u8>> = None;
        for _ in 0..2000 {
            let m = ordinal_between(None, first.as_deref());
            if let Some(f) = &first {
                assert!(enc(&m) < enc(f));
            }
            first = Some(m);
        }
        assert!(first.unwrap().len() <= 12);
    }

    #[test]
    fn adjacent_cases() {
        // Between x and x followed by more digits.
        let a = vec![6u8];
        let b = vec![6u8, 2];
        let m = ordinal_between(Some(&a), Some(&b));
        assert!(enc(&a) < enc(&m) && enc(&m) < enc(&b), "{m:?}");
        let b = vec![6u8, 1, 2];
        let m = ordinal_between(Some(&a), Some(&b));
        assert!(enc(&a) < enc(&m) && enc(&m) < enc(&b), "{m:?}");
        let a = vec![0xFFu8, 0xFF];
        let m = ordinal_between(Some(&a), None);
        assert!(enc(&a) < enc(&m));
    }
}
