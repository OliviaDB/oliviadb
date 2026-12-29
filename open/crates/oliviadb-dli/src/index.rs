// SPDX-License-Identifier: Apache-2.0
//! Secondary indexes (IMS "Database Administration", secondary indexes): an index entry
//! per source segment occurrence, keyed by the search fields (SRCH) followed by the
//! subsequence fields (SUBSEQ, where `/CK` names bytes of the source's concatenated
//! key), pointing at the target segment occurrence (the source itself or one of its
//! ancestors). A source whose search fields are all the NULLVAL byte is not indexed
//! (sparse index). Entries are maintained in the same unit of work as the data.
//!
//! Stored under `[index namespace][index key][source key]`, value = target key ‖ 0xFF ‖
//! source key; the source key in the stored key keeps entries with equal index keys
//! apart.

use crate::dbd::{Dbd, NullVal, Xdfld};
use crate::ebcdic::Charset;
use std::sync::Arc;

/// What an index maintenance exit routine (XDFLD EXTRTN=) is shown for one prospective
/// index entry. IMS calls the routine for each insert, delete or replace of an index entry,
/// after the NULLVAL test, with the indexed segment's and the XDFLD's names, the routine's
/// name, the indexing segment (a prototype on delete and replace) and the index source
/// segment (Exit Routines, SC19-4217-02, "Secondary Index Database Maintenance exit
/// routine", p.107-110). OliviaDB's form: `entry` is the index key, the search fields then
/// the subsequence fields (OliviaDB keeps no constant, duplicate data or symbolic pointer in
/// an entry); `source` is the index source segment's data.
pub struct IndexExitCall<'a> {
    pub exit: &'a str,
    /// The indexed (target) segment.
    pub segment: &'a str,
    pub xdfld: &'a str,
    pub entry: &'a [u8],
    pub source: &'a [u8],
}

/// An index maintenance exit routine: `Ok(true)` the entry belongs in the index (IMS
/// return code 0), `Ok(false)` indexing is suppressed (return code 4); an error fails the
/// call that changed the source. The manual requires the decision to depend only on the
/// entry and the source, the same each time it is asked (p.109).
pub trait IndexExit: Send + Sync {
    fn keep(&self, call: &IndexExitCall) -> Result<bool, String>;
}

/// The function behind a [`FnIndexExit`].
pub type IndexExitFn = Box<dyn Fn(&IndexExitCall) -> Result<bool, String> + Send + Sync>;

/// An index maintenance exit given as a function (used by the C ABI).
pub struct FnIndexExit(pub IndexExitFn);

impl IndexExit for FnIndexExit {
    fn keep(&self, call: &IndexExitCall) -> Result<bool, String> {
        (self.0)(call)
    }
}

/// The exit routine of an index, by name.
#[derive(Clone)]
pub struct ExitRef(pub String, pub Arc<dyn IndexExit>);

impl std::fmt::Debug for ExitRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ExitRef({})", self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldRef {
    /// Bytes of the source segment's data.
    Data { start: usize, len: usize },
    /// Bytes of the source segment's concatenated key (`/CK`).
    Ckey { start: usize, len: usize },
}

impl FieldRef {
    fn len(&self) -> usize {
        match self {
            FieldRef::Data { len, .. } | FieldRef::Ckey { len, .. } => *len,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SecIndex {
    /// The index database's name.
    pub name: String,
    /// The indexed field's name (XDFLD NAME=).
    pub xdfld: String,
    /// Namespace of the index entries.
    pub ns: u16,
    pub target_seg: usize,
    pub source_seg: usize,
    pub srch: Vec<FieldRef>,
    pub subseq: Vec<FieldRef>,
    pub nullval: Option<NullVal>,
    /// Bytes of the search fields (what key feedback and XDFLD qualifications see).
    pub srch_len: usize,
    /// Bytes of the index key (search fields and subsequence fields).
    pub key_len: usize,
    /// All search fields compare bytewise (bounds on them are bounds on index order).
    pub bytewise: bool,
    /// The store holding the entries (the target database's).
    pub db_ix: usize,
    /// The indexed (target) segment's name.
    pub target_name: String,
    /// EXTRTN=: the index maintenance exit routine (set when the database is opened).
    pub exit: Option<ExitRef>,
}

impl SecIndex {
    pub fn new(dbd: &Dbd, target_seg: usize, x: &Xdfld, ns: u16) -> Result<SecIndex, String> {
        let source_seg = dbd.segment(&x.source).ok_or_else(|| format!("XDFLD {}: source segment {} not in DBD {}", x.name, x.source, dbd.name))?;
        if !dbd.path(source_seg).contains(&target_seg) {
            return Err(format!("XDFLD {}: source {} is not the target or a dependent of it", x.name, x.source));
        }
        let src = &dbd.segments[source_seg];
        let resolve = |n: &str| -> Result<FieldRef, String> {
            let f = src
                .field(n)
                .or_else(|| src.sys_fields.iter().find(|f| f.name == n))
                .ok_or_else(|| format!("XDFLD {}: field {} not in segment {}", x.name, n, src.name))?;
            Ok(if n.to_ascii_uppercase().starts_with("/CK") {
                FieldRef::Ckey { start: f.start, len: f.len }
            } else {
                FieldRef::Data { start: f.start, len: f.len }
            })
        };
        let srch = x.srch.iter().map(|n| resolve(n)).collect::<Result<Vec<_>, _>>()?;
        let subseq = x.subseq.iter().map(|n| resolve(n)).collect::<Result<Vec<_>, _>>()?;
        // /SX (a system-related field holding the source segment's address, Database
        // Administration, SC19-3652-04, "Using the /SX operand", PDF p.358) is not
        // implemented: refused by name.
        if x.subseq.iter().any(|n| n.to_ascii_uppercase().starts_with("/SX")) {
            return Err(format!("XDFLD {}: /SX subsequence fields are not supported", x.name));
        }
        let bytewise = x.srch.iter().all(|n| src.field(n).is_some_and(|f| matches!(f.ftype, b'C' | b'X')));
        let srch_len = srch.iter().map(|f| f.len()).sum();
        let key_len = srch_len + subseq.iter().map(|f| f.len()).sum::<usize>();
        Ok(SecIndex {
            name: x.index_dbd.clone(),
            xdfld: x.name.clone(),
            ns,
            target_seg,
            source_seg,
            srch,
            subseq,
            nullval: x.nullval,
            srch_len,
            key_len,
            bytewise,
            db_ix: 0,
            target_name: dbd.segments[target_seg].name.clone(),
            exit: None,
        })
    }

    fn take(f: &FieldRef, data: &[u8], ckey: &[u8], out: &mut Vec<u8>) {
        let (src, start, len) = match *f {
            FieldRef::Data { start, len } => (data, start, len),
            FieldRef::Ckey { start, len } => (ckey, start, len),
        };
        let mut v: Vec<u8> = src.get(start..(start + len).min(src.len())).unwrap_or(&[]).to_vec();
        v.resize(len, 0);
        out.extend_from_slice(&v);
    }

    /// The index key of a source occurrence, or `None` when the source is suppressed
    /// by NULLVAL or by the index maintenance exit routine ("indexing of a segment is
    /// performed only if neither causes suppression", System Utilities, SC19-4228-02,
    /// XDFLD statement, EXTRTN=, p.123).
    pub fn entry_key(&self, data: &[u8], ckey: &[u8], cs: Charset) -> Result<Option<Vec<u8>>, String> {
        let mut k = Vec::with_capacity(self.key_len);
        for f in &self.srch {
            Self::take(f, data, ckey, &mut k);
        }
        if let Some(nv) = self.nullval {
            let b = match nv {
                NullVal::Char(c) => cs.encode_byte(c),
                NullVal::Byte(b) => b,
            };
            if k.iter().all(|&x| x == b) {
                return Ok(None);
            }
        }
        for f in &self.subseq {
            Self::take(f, data, ckey, &mut k);
        }
        if let Some(ExitRef(name, x)) = &self.exit {
            let call = IndexExitCall { exit: name, segment: &self.target_name, xdfld: &self.xdfld, entry: &k, source: data };
            match x.keep(&call) {
                Ok(true) => {}
                Ok(false) => return Ok(None),
                Err(e) => return Err(format!("index maintenance exit routine {name} (XDFLD {}): {e}", self.xdfld)),
            }
        }
        Ok(Some(k))
    }

    /// The character positions of an entry's key (search fields, then subsequence fields)
    /// that are stored translated in a database with EBCDIC key order.
    pub fn mask(&self, store: &crate::store::Store) -> crate::keyorder::Mask {
        let mut m = crate::keyorder::Mask::default();
        if store.order.get().is_none() {
            return m;
        }
        let (data, ckey) = (store.data_mask(self.source_seg), store.ckey_mask(self.source_seg));
        let mut at = 0;
        for f in self.srch.iter().chain(&self.subseq) {
            let part = match *f {
                FieldRef::Data { start, len } => data.slice(start, len),
                FieldRef::Ckey { start, len } => ckey.slice(start, len),
            };
            m.append(at, &part);
            at += f.len();
        }
        m
    }

    pub fn prefix(&self) -> [u8; 2] {
        self.ns.to_be_bytes()
    }

    /// Stored key of an entry.
    pub fn stored_key(&self, ek: &[u8], source_key: &[u8]) -> Vec<u8> {
        let mut k = self.prefix().to_vec();
        k.extend_from_slice(ek);
        k.extend_from_slice(source_key);
        k
    }

    pub fn stored_value(target_key: &[u8], source_key: &[u8]) -> Vec<u8> {
        let mut v = target_key.to_vec();
        v.push(0xFF);
        v.extend_from_slice(source_key);
        v
    }

    /// (target key, source key) from a stored value.
    pub fn split_value(v: &[u8]) -> (&[u8], &[u8]) {
        // Keys never contain the separator position ambiguity: the target key is a
        // prefix of the source key, so split where the source key starts again.
        match (1..v.len()).rev().find(|&i| v[i - 1] == 0xFF && v[i..].starts_with(&v[..i - 1])) {
            Some(i) => (&v[..i - 1], &v[i..]),
            None => (v, &[]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_round_trip() {
        let t = b"\x00\x01\x01\x00ROOT".to_vec();
        let mut s = t.clone();
        s.extend_from_slice(b"\x02\x00\xFFCHILD");
        let v = SecIndex::stored_value(&t, &s);
        assert_eq!(SecIndex::split_value(&v), (t.as_slice(), s.as_slice()));
        let v = SecIndex::stored_value(&t, &t);
        assert_eq!(SecIndex::split_value(&v), (t.as_slice(), t.as_slice()));
    }

    // Mutation survivors of docs/dli-coverage.md (OliviaDB/oliviadb#207): the index namespace is
    // the first two bytes of every stored key, an exit given as a function decides by its own
    // result, and an exit reference prints its name.
    fn index_in(ns: u16) -> SecIndex {
        SecIndex {
            name: "X".into(),
            xdfld: "XF".into(),
            ns,
            target_seg: 0,
            source_seg: 0,
            srch: vec![],
            subseq: vec![],
            nullval: None,
            srch_len: 0,
            key_len: 0,
            bytewise: true,
            db_ix: 0,
            target_name: "T".into(),
            exit: None,
        }
    }

    #[test]
    fn the_prefix_of_stored_keys_is_the_namespace_big_endian() {
        let ix = index_in(0x0203);
        assert_eq!(ix.prefix(), [2, 3]);
        assert_eq!(ix.stored_key(b"EK", b"SK"), b"\x02\x03EKSK".to_vec());
    }

    #[test]
    fn a_function_exit_answers_with_the_functions_result() {
        let call = IndexExitCall { exit: "E", segment: "S", xdfld: "X", entry: b"e", source: b"s" };
        let keep = FnIndexExit(Box::new(|c| Ok(c.entry == b"e")));
        assert_eq!(keep.keep(&call), Ok(true));
        let drop = FnIndexExit(Box::new(|c| Ok(c.entry != b"e")));
        assert_eq!(drop.keep(&call), Ok(false));
        let fail = FnIndexExit(Box::new(|_| Err("no".into())));
        assert_eq!(fail.keep(&call), Err("no".to_string()));
    }

    #[test]
    fn an_exit_reference_prints_its_name() {
        let r = ExitRef("MYEXIT".into(), Arc::new(FnIndexExit(Box::new(|_| Ok(true)))));
        assert_eq!(format!("{r:?}"), "ExitRef(MYEXIT)");
    }
}
