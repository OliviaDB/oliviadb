// SPDX-License-Identifier: Apache-2.0
//! What a PCB navigates.
//!
//! * [`Space::Phys`]: the physical database in its hierarchic sequence.
//! * [`Space::Sec`]: a secondary processing sequence (PCB PROCSEQ=): the index target as
//!   root, visited in index-key order once per index entry, with its physical ancestors
//!   inverted below it and its own dependents (the secondary data structure; Database
//!   Administration, SC19-3652-04, "How secondary indexes restructure the hierarchy of
//!   full-function databases" and "Secondary processing sequence", PDF p.346-348).
//! * [`Space::Idx`]: an index database read as a database (its entries as root
//!   segments), the primary index of a HIDAM database or a secondary index.
//!
//! All three present nodes under keys of one shape (path keys over the view's own
//! schema), so the call engine searches them the same way. The virtual spaces build their
//! nodes from the stored data on the fly; nothing of them is stored.
//!
//! Manuals cited (IMS 13, public):
//! SC19-3652-04 <https://public.dhe.ibm.com/software/IMS/documentation/ims13pdfs/IMS_13_Database_Administration.pdf>
//! SC19-3646-04 <https://public.dhe.ibm.com/software/IMS/documentation/ims13pdfs/IMS_13_Application_Programming.pdf>
//! SC19-3662-04 <https://public.dhe.ibm.com/software/IMS/documentation/ims13pdfs/IMS_13_System_Utilities.pdf>

use crate::dbd::Segment;
use crate::index::SecIndex;
use crate::keyorder::Mask;
use crate::store::{NS_LEN, Store};
use oliviadb_core::pathkey::{self, Comp, key_successor, prefix_successor};
use oliviadb_core::schema::{Schema, Twins, TypeDecl};
use oliviadb_core::{Db, Result, Txn, TxnIter};
use std::sync::Arc;

/// What a read of a space sees: the unit of work's transaction over every store of the
/// system, and the store of the PCB's database (`home`). A logical database may join
/// databases kept in different stores; it reads each through that store's transaction.
#[derive(Clone, Copy)]
pub struct Rd<'a> {
    txns: &'a [Txn],
    sys: &'a crate::system::System,
    pub home: usize,
}

impl<'a> Rd<'a> {
    pub fn new(txns: &'a [Txn], sys: &'a crate::system::System, home: usize) -> Rd<'a> {
        Rd { txns, sys, home }
    }

    /// The transaction of the PCB's store.
    pub fn txn(&self) -> &'a Txn {
        &self.txns[self.home]
    }

    /// The database of the PCB's store.
    pub fn db(&self) -> &'a Db {
        self.sys.db_at(self.home)
    }

    /// The transaction and database of store `ix`.
    pub fn at(&self, ix: usize) -> (&'a Txn, &'a Db) {
        (&self.txns[ix], self.sys.db_at(ix))
    }
}

/// Prefix of virtual keys (never stored).
pub const VPREFIX: [u8; 2] = [0xFF, 0xFE];

/// One field of a field-sensitive view of a segment (SENFLD).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UField {
    pub phys_start: usize,
    pub len: usize,
    pub user_start: usize,
    pub replace: bool,
}

/// A field defined with REPLACE=NO was changed by a REPL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplaceNo;

/// The program's view of a segment when the PCB lists SENFLD statements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserView {
    pub len: usize,
    pub fields: Vec<UField>,
}

impl UserView {
    /// Physical bytes to the program's view; gaps are blanks (Database Administration,
    /// SC19-3652-04, "Retrieving segments using field-level sensitivity", PDF p.406).
    pub fn to_user(&self, phys: &[u8], space: u8) -> Vec<u8> {
        let mut u = vec![space; self.len];
        for f in &self.fields {
            if let Some(src) = phys.get(f.phys_start..f.phys_start + f.len) {
                u[f.user_start..f.user_start + f.len].copy_from_slice(src);
            }
        }
        u
    }

    /// A new physical segment from the program's view (ISRT). Fields the program does not
    /// see get the fill value of their TYPE=: X binary zeros, P packed decimal zero, C
    /// blanks; space no FIELD defines is binary zeros (Database Administration,
    /// SC19-3652-04, "Inserting segments using field-level sensitivity", PDF p.407). Other
    /// types (H, F, Z) are filled with binary zeros, OliviaDB's choice: the page names only X,
    /// P and C.
    pub fn to_phys_new(&self, user: &[u8], seg: &Segment, space: u8) -> Vec<u8> {
        let mut p = vec![0u8; seg.bytes];
        for f in &seg.fields {
            let Some(dst) = p.get_mut(f.start..f.start + f.len) else { continue };
            match f.ftype {
                b'C' => dst.fill(space),
                b'P' => {
                    dst.fill(0);
                    if let Some(last) = dst.last_mut() {
                        *last = 0x0C;
                    }
                }
                _ => dst.fill(0),
            }
        }
        for f in &self.fields {
            if let Some(src) = user.get(f.user_start..f.user_start + f.len) {
                p[f.phys_start..f.phys_start + f.len].copy_from_slice(src);
            }
        }
        p
    }

    /// The replaced physical segment (REPL), or `Err(ReplaceNo)` if a field defined with
    /// REPLACE=NO was changed: the call gets DA (Database Administration, SC19-3652-04,
    /// "Replacing segments using field-level sensitivity", PDF p.406; the default is
    /// replace allowed, System Utilities, SC19-3662-04, "SENFLD statement", PDF p.315).
    pub fn to_phys_repl(&self, user: &[u8], old: &[u8]) -> std::result::Result<Vec<u8>, ReplaceNo> {
        let mut p = old.to_vec();
        for f in &self.fields {
            let Some(src) = user.get(f.user_start..f.user_start + f.len) else { continue };
            if !f.replace {
                if old.get(f.phys_start..f.phys_start + f.len) != Some(src) {
                    return Err(ReplaceNo);
                }
                continue;
            }
            if f.phys_start + f.len <= p.len() {
                p[f.phys_start..f.phys_start + f.len].copy_from_slice(src);
            }
        }
        Ok(p)
    }
}

/// A segment type as a PCB sees it.
#[derive(Debug, Clone)]
pub struct VType {
    pub name: String,
    /// The physical segment (index in its DBD; for an index database view, 0).
    pub phys: usize,
    pub level: u8,
    pub parent: Option<usize>,
    /// Bytes this type adds to the key feedback.
    pub kfb: usize,
    /// Bytes in front of the segment's data in a node value.
    pub data_off: usize,
    /// Physical length of the segment (BYTES), or of the index entry.
    pub bytes: usize,
    pub user: Option<UserView>,
    /// Segment of an inverted (physical parent) path in a secondary data structure.
    pub inverted: bool,
}

pub trait Cursor {
    fn seek(&mut self, key: &[u8]) -> Result<()>;
    fn next(&mut self) -> Result<()>;
    fn valid(&self) -> bool;
    fn key(&self) -> &[u8];
    fn value(&self) -> &[u8];
    /// Read only the data set groups in `mask` (bit g: group g) of a grouped database, from
    /// the next seek on; other cursors ignore it.
    fn restrict_groups(&mut self, _mask: Option<u64>) {}
    /// The iteration ends before `upper` (exclusive), from the next seek on; only the physical
    /// cursor honours it, the others ignore it.
    fn set_upper_bound(&mut self, _upper: Option<Vec<u8>>) {}
}

/// A cursor that shows only keys in `[lo, hi)` (a PCB restricted to one HALDB
/// partition).
pub struct Clamped<'a> {
    inner: Box<dyn Cursor + 'a>,
    lo: &'a [u8],
    hi: Option<&'a [u8]>,
}

impl<'a> Clamped<'a> {
    pub fn new(inner: Box<dyn Cursor + 'a>, lo: &'a [u8], hi: Option<&'a [u8]>) -> Clamped<'a> {
        Clamped { inner, lo, hi }
    }
}

impl Cursor for Clamped<'_> {
    fn seek(&mut self, key: &[u8]) -> Result<()> {
        self.inner.seek(if key < self.lo { self.lo } else { key })
    }
    fn next(&mut self) -> Result<()> {
        self.inner.next()
    }
    fn valid(&self) -> bool {
        self.inner.valid() && self.hi.is_none_or(|h| self.inner.key() < h)
    }
    fn key(&self) -> &[u8] {
        self.inner.key()
    }
    fn value(&self) -> &[u8] {
        self.inner.value()
    }
}

struct PhysCursor<'a>(TxnIter<'a>);

impl Cursor for PhysCursor<'_> {
    fn seek(&mut self, key: &[u8]) -> Result<()> {
        self.0.seek(key)
    }
    fn next(&mut self) -> Result<()> {
        self.0.next()
    }
    fn valid(&self) -> bool {
        self.0.valid()
    }
    fn key(&self) -> &[u8] {
        self.0.key()
    }
    fn value(&self) -> &[u8] {
        self.0.value()
    }
    fn restrict_groups(&mut self, mask: Option<u64>) {
        self.0.restrict_groups(mask);
    }
    fn set_upper_bound(&mut self, upper: Option<Vec<u8>>) {
        self.0.set_upper_bound(upper);
    }
}

/// A source segment's key as the ordinal of a path key (digits `0x01..=0xFF`), in the same order.
/// Index entries with equal keys are told apart by it (OliviaDB/oliviadb#1125).
fn ordinal(source: &[u8]) -> Vec<u8> {
    source.iter().flat_map(|b| [(b >> 4) + 1, (b & 15) + 1]).collect()
}

/// The source key, or the beginning of it, that the whole digit pairs of `digits` stand for.
fn source_of(digits: &[u8]) -> Vec<u8> {
    digits.as_chunks::<2>().0.iter().map_while(|d| (matches!(d[0], 1..=16) && matches!(d[1], 1..=16)).then(|| (d[0] - 1) << 4 | (d[1] - 1))).collect()
}

/// A secondary processing sequence over a physical database.
pub struct SecSpace {
    pub store: Arc<Store>,
    pub index: Arc<SecIndex>,
    pub schema: Schema,
    /// View type to physical segment.
    pub vmap: Vec<usize>,
    pub inverted: Vec<bool>,
}

/// An index database read as a database.
pub enum IdxKind {
    /// The primary index of a HIDAM database: one entry per root.
    Primary(Arc<Store>),
    /// A secondary index, with the store of the database it indexes.
    Secondary(Arc<SecIndex>, Arc<Store>),
}

pub struct IdxSpace {
    pub kind: IdxKind,
    pub schema: Schema,
    pub key_len: usize,
}

pub enum Space {
    Phys(Arc<Store>),
    Sec(Arc<SecSpace>),
    Idx(Arc<IdxSpace>),
    /// A logical database.
    Log(Arc<crate::logical::LogSpace>),
}

impl Space {
    pub fn schema(&self) -> &Schema {
        match self {
            Space::Phys(s) => &s.schema,
            Space::Sec(s) => &s.schema,
            Space::Idx(s) => &s.schema,
            Space::Log(s) => &s.schema,
        }
    }

    pub fn prefix(&self) -> Vec<u8> {
        match self {
            Space::Phys(s) => s.prefix().to_vec(),
            _ => VPREFIX.to_vec(),
        }
    }

    pub fn is_phys(&self) -> bool {
        matches!(self, Space::Phys(_))
    }

    /// The physical store holding the data, if any.
    pub fn store(&self) -> Option<&Arc<Store>> {
        match self {
            Space::Phys(s) => Some(s),
            Space::Sec(s) => Some(&s.store),
            Space::Idx(i) => match &i.kind {
                IdxKind::Primary(s) => Some(s),
                IdxKind::Secondary(..) => None,
            },
            Space::Log(l) => Some(l.store()),
        }
    }

    pub fn split(&self, key: &[u8], out: &mut Vec<Comp>) -> bool {
        let pre = self.prefix();
        if key.len() < NS_LEN || key[..NS_LEN] != pre[..] {
            return false;
        }
        if pathkey::split(self.schema(), &key[NS_LEN..], out).is_err() {
            return false;
        }
        for c in out.iter_mut() {
            c.start += NS_LEN;
            c.key_start += NS_LEN;
            c.key_end += NS_LEN;
            c.end += NS_LEN;
        }
        true
    }

    /// Key feedback of the node at `key`. Through a secondary processing sequence the
    /// root part is the search field of the index only, without subsequence fields
    /// (Application Programming, SC19-3646-04, "DL/I returns with secondary indexes",
    /// PDF p.318).
    pub fn kfb(&self, key: &[u8], comps: &[Comp]) -> Vec<u8> {
        let mut v = vec![];
        for (i, c) in comps.iter().enumerate() {
            let k = &key[c.key_start..c.key_end];
            let mask = match self {
                Space::Phys(st) => st.key_mask(c.ty),
                Space::Sec(s) if i == 0 => s.index.mask(&s.store),
                Space::Sec(s) => s.store.key_mask(s.vmap[c.ty]),
                Space::Log(l) => l.key_mask(c.ty),
                Space::Idx(s) => match &s.kind {
                    IdxKind::Primary(st) => st.key_mask(0),
                    IdxKind::Secondary(ix, st) => ix.mask(st),
                },
            };
            let k = mask.decode(k);
            match self {
                Space::Sec(s) if i == 0 => v.extend_from_slice(&k[..s.index.srch_len]),
                _ => v.extend_from_slice(&k),
            }
        }
        v
    }

    /// The databases the space reads.
    pub fn stores(&self) -> Vec<&Arc<Store>> {
        match self {
            Space::Phys(s) => vec![s],
            Space::Sec(s) => vec![&s.store],
            Space::Log(l) => l.stores.iter().collect(),
            Space::Idx(s) => match &s.kind {
                IdxKind::Primary(st) | IdxKind::Secondary(_, st) => vec![st],
            },
        }
    }

    /// The positions of a node's value (of view type `vt`, physical segment `phys`, its data
    /// from `data_off`) that hold characters stored or compared in code page 037.
    pub fn node_mask(&self, vt: usize, phys: usize, data_off: usize) -> Mask {
        match self {
            Space::Phys(st) => st.data_mask(phys),
            Space::Sec(s) if vt == 0 => {
                let mut m = s.index.mask(&s.store);
                m.append(data_off, &s.store.data_mask(phys));
                m
            }
            Space::Sec(s) => s.store.data_mask(phys),
            Space::Log(l) => l.node_mask(vt),
            Space::Idx(s) => match &s.kind {
                IdxKind::Primary(st) => st.key_mask(0),
                IdxKind::Secondary(ix, st) => ix.mask(st),
            },
        }
    }

    pub fn cursor<'a>(&'a self, rd: Rd<'a>) -> Box<dyn Cursor + 'a> {
        let (txn, db) = (rd.txn(), rd.db());
        match self {
            Space::Phys(_) => Box::new(PhysCursor(txn.iter(db))),
            Space::Sec(s) => Box::new(SecCursor { sp: s, txn, db, nodes: vec![], pos: 0, entry: None }),
            Space::Log(s) => Box::new(s.cursor(rd)),
            Space::Idx(s) => Box::new(IdxCursor { sp: s, txn, db, it: txn.iter(db), key: vec![], val: vec![], valid: false }),
        }
    }

    pub fn get(&self, rd: Rd<'_>, key: &[u8]) -> Result<Option<Vec<u8>>> {
        match self {
            Space::Phys(_) => rd.txn().get(rd.db(), key),
            _ => {
                let mut c = self.cursor(rd);
                c.seek(key)?;
                Ok(if c.valid() && c.key() == key { Some(c.value().to_vec()) } else { None })
            }
        }
    }

    /// The physical key of the segment a node shows (for updates and locking).
    pub fn phys_key(&self, rd: Rd<'_>, key: &[u8]) -> Result<Option<Vec<u8>>> {
        match self {
            Space::Phys(_) => Ok(Some(key.to_vec())),
            Space::Sec(s) => s.phys_key(rd.txn(), rd.db(), key),
            Space::Idx(_) => Ok(None),
            // The record: the logical root's physical root (what program isolation locks).
            Space::Log(s) => s.record_key(rd, key),
        }
    }
}

impl SecSpace {
    pub fn new(store: Arc<Store>, index: Arc<SecIndex>, vtypes: &[VType]) -> std::result::Result<SecSpace, String> {
        let dbd = &store.dbd;
        let mut decls = vec![];
        let mut inverted = vec![];
        for (i, v) in vtypes.iter().enumerate() {
            let s: &Segment = &dbd.segments[v.phys];
            let inv = i > 0 && dbd.path(index.target_seg).contains(&v.phys);
            let (key_len, twins) = if i == 0 {
                // A secondary index may hold equal keys (IMS Version 15.3 Database
                // Administration, "How a secondary index is stored"): each entry is a node.
                (index.key_len as u16, Twins::DuplicateKey)
            } else {
                let twins = match s.seq_field() {
                    Some(f) if f.seq == Some(true) => Twins::UniqueKey,
                    Some(_) => Twins::DuplicateKey,
                    None => Twins::Unkeyed,
                };
                (s.key_len() as u16, if inv { Twins::UniqueKey } else { twins })
            };
            if inv && s.seq_field().is_none() {
                return Err(format!("secondary structure: inverted parent {} has no key", s.name));
            }
            if !inv && i > 0 {
                // A dependent must keep its physical parent.
                let vp = v.parent.map(|p| vtypes[p].phys);
                if s.parent != vp {
                    return Err(format!("secondary structure: {} is not under its physical parent", s.name));
                }
            }
            decls.push(TypeDecl { name: v.name.clone(), parent: v.parent, bucket_len: 0, key_len, twins });
            inverted.push(inv);
        }
        let schema = Schema::new(decls).map_err(|e| e.to_string())?;
        Ok(SecSpace { vmap: vtypes.iter().map(|v| v.phys).collect(), store, index, schema, inverted })
    }

    /// The key of the root node of the entry `entry` (index key, then source key).
    fn root_vkey(&self, entry: &[u8]) -> Vec<u8> {
        let (ek, source) = entry.split_at(self.index.key_len);
        let mut k = self.vprefix();
        k.extend_from_slice(ek);
        k.extend_from_slice(&ordinal(source));
        k.push(0);
        k
    }

    fn vprefix(&self) -> Vec<u8> {
        let mut k = VPREFIX.to_vec();
        k.extend_from_slice(&self.schema.types[0].code.to_be_bytes());
        k
    }

    /// The first index entry at or after `from` (an index key and source key, or a prefix
    /// of them): (index key and source key, target key).
    fn entry_at(&self, txn: &Txn, db: &Db, from: &[u8]) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
        let mut it = txn.iter(db);
        let mut k = self.index.prefix().to_vec();
        k.extend_from_slice(from);
        it.seek(&k)?;
        if !it.valid() || !it.key().starts_with(&self.index.prefix()) {
            return Ok(None);
        }
        let entry = it.key()[NS_LEN..].to_vec();
        let (t, _) = SecIndex::split_value(it.value());
        Ok(Some((entry, t.to_vec())))
    }

    /// The nodes of one index entry's secondary data structure, in key order.
    fn materialize(&self, txn: &Txn, db: &Db, entry: &[u8], target: &[u8]) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let store = &self.store;
        let mut out = vec![];
        let Some(tdata) = txn.get(db, target)? else { return Ok(out) };
        let root = self.root_vkey(entry);
        let mut rv = self.index.mask(store).decode(&entry[..self.index.key_len]).into_owned();
        rv.extend_from_slice(&tdata);
        out.push((root.clone(), rv));
        let mut tc = vec![];
        if !store.split(target, &mut tc) {
            return Ok(out);
        }
        // Inverted physical ancestors: each view type whose physical segment is on the
        // target's path, nested in view order.
        let mut vk = root.clone();
        for (v, &inv) in self.inverted.iter().enumerate() {
            if !inv {
                continue;
            }
            let p = self.vmap[v];
            let Some(c) = tc.iter().find(|c| c.ty == p) else { continue };
            let akey = &target[..c.end];
            if let Some(d) = txn.get(db, akey)? {
                vk.extend_from_slice(&self.schema.types[v].code.to_be_bytes());
                vk.extend_from_slice(&target[c.key_start..c.key_end]);
                out.push((vk.clone(), d));
            }
        }
        // The target's dependents, physical codes mapped to view codes.
        let mut it = txn.iter(db);
        it.seek(&key_successor(target))?;
        let mut comps = vec![];
        while it.valid() && it.key().starts_with(target) {
            let key = it.key().to_vec();
            if !store.split(&key, &mut comps) {
                break;
            }
            let mut v = root.clone();
            let mut ok = true;
            for c in comps.iter().skip(tc.len()) {
                match self.vmap.iter().enumerate().position(|(i, &p)| p == c.ty && !self.inverted[i]) {
                    Some(vt) if vt > 0 => {
                        v.extend_from_slice(&self.schema.types[vt].code.to_be_bytes());
                        v.extend_from_slice(&key[c.start + 2..c.end]);
                    }
                    _ => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok {
                out.push((v, it.value().to_vec()));
                it.next()?;
            } else {
                let skip = comps
                    .iter()
                    .skip(tc.len())
                    .find(|c| !self.vmap.iter().enumerate().any(|(i, &p)| p == c.ty && !self.inverted[i] && i > 0))
                    .map(|c| c.end)
                    .unwrap_or(key.len());
                match prefix_successor(&key[..skip]) {
                    Some(s) => it.seek(&s)?,
                    None => break,
                }
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }

    fn phys_key(&self, txn: &Txn, db: &Db, key: &[u8]) -> Result<Option<Vec<u8>>> {
        let mut vc = vec![];
        if pathkey::split(&self.schema, &key[NS_LEN..], &mut vc).is_err() || vc.is_empty() {
            return Ok(None);
        }
        let ek = &key[NS_LEN + vc[0].key_start..NS_LEN + vc[0].key_end];
        let mut stored = self.index.prefix().to_vec();
        stored.extend_from_slice(ek);
        stored.extend_from_slice(&source_of(&key[NS_LEN + vc[0].key_end..NS_LEN + vc[0].end]));
        let Some(value) = txn.get(db, &stored)? else { return Ok(None) };
        let t = SecIndex::split_value(&value).0.to_vec();
        let mut tc = vec![];
        self.store.split(&t, &mut tc);
        let mut phys = t.clone();
        for c in vc.iter().skip(1) {
            let p = self.vmap[c.ty];
            if self.inverted[c.ty] {
                match tc.iter().find(|x| x.ty == p) {
                    Some(x) => phys = t[..x.end].to_vec(),
                    None => return Ok(None),
                }
            } else {
                phys.extend_from_slice(&self.store.schema.types[p].code.to_be_bytes());
                phys.extend_from_slice(&key[NS_LEN + c.start + 2..NS_LEN + c.end]);
            }
        }
        Ok(Some(phys))
    }

    /// The source key of the entry whose node `key` is.
    pub fn source_key(&self, key: &[u8]) -> Vec<u8> {
        let mut vc = vec![];
        if pathkey::split(&self.schema, &key[NS_LEN..], &mut vc).is_err() || vc.is_empty() {
            return vec![];
        }
        source_of(&key[NS_LEN + vc[0].key_end..NS_LEN + vc[0].end])
    }

    /// Every entry that points at `target` (from its sources): index key, then source key.
    pub fn entries_of(&self, txn: &Txn, db: &Db, target: &[u8], cs: crate::ebcdic::Charset) -> Result<Vec<Vec<u8>>> {
        let store = &self.store;
        let mut out = vec![];
        let mut it = txn.iter(db);
        it.seek(target)?;
        let mut comps = vec![];
        while it.valid() && it.key().starts_with(target) {
            let key = it.key().to_vec();
            if store.split(&key, &mut comps) && comps.last().is_some_and(|c| c.ty == self.index.source_seg) {
                let ck = store.concat_key(&key, &comps);
                if let Some(entry) = self.index.entry_key(it.value(), &ck, cs).map_err(oliviadb_core::Error::Invalid)? {
                    let mut entry = self.index.mask(store).encode(&entry).into_owned();
                    entry.extend_from_slice(&key);
                    out.push(entry);
                }
            }
            it.next()?;
        }
        out.sort();
        Ok(out)
    }
}

struct SecCursor<'a> {
    sp: &'a SecSpace,
    txn: &'a Txn,
    db: &'a Db,
    nodes: Vec<(Vec<u8>, Vec<u8>)>,
    pos: usize,
    /// The materialized entry (index key, then source key).
    entry: Option<Vec<u8>>,
}

impl SecCursor<'_> {
    /// Materializes the first entry at or after `from` that has nodes.
    fn load(&mut self, from: &[u8]) -> Result<()> {
        let mut from = from.to_vec();
        self.pos = 0;
        while let Some((entry, target)) = self.sp.entry_at(self.txn, self.db, &from)? {
            self.nodes = self.sp.materialize(self.txn, self.db, &entry, &target)?;
            if !self.nodes.is_empty() {
                self.entry = Some(entry);
                return Ok(());
            }
            from = key_successor(&entry);
        }
        self.nodes.clear();
        self.entry = None;
        Ok(())
    }

    fn load_next(&mut self) -> Result<()> {
        match &self.entry {
            Some(e) => {
                let after = key_successor(e);
                self.load(&after)
            }
            None => Ok(()),
        }
    }
}

impl Cursor for SecCursor<'_> {
    fn seek(&mut self, key: &[u8]) -> Result<()> {
        let kl = self.sp.index.key_len;
        let rootp = self.sp.vprefix();
        if !key.starts_with(&rootp) {
            if key < rootp.as_slice() {
                return self.load(&[]);
            }
            // Past every node.
            self.nodes.clear();
            self.entry = None;
            return Ok(());
        }
        let rest = &key[rootp.len()..];
        let mut from = rest[..rest.len().min(kl)].to_vec();
        if rest.len() > kl {
            from.extend_from_slice(&source_of(&rest[kl..]));
        }
        self.load(&from)?;
        while self.entry.is_some() {
            self.pos = self.nodes.partition_point(|n| n.0.as_slice() < key);
            if self.pos < self.nodes.len() {
                break;
            }
            self.load_next()?;
        }
        Ok(())
    }

    fn next(&mut self) -> Result<()> {
        if self.entry.is_none() {
            return Ok(());
        }
        self.pos += 1;
        if self.pos >= self.nodes.len() {
            self.load_next()?;
        }
        Ok(())
    }

    fn valid(&self) -> bool {
        self.entry.is_some() && self.pos < self.nodes.len()
    }
    fn key(&self) -> &[u8] {
        &self.nodes[self.pos].0
    }
    fn value(&self) -> &[u8] {
        &self.nodes[self.pos].1
    }
}

impl IdxSpace {
    pub fn new(kind: IdxKind, name: &str) -> std::result::Result<IdxSpace, String> {
        let key_len = match &kind {
            IdxKind::Primary(s) => s.dbd.segments[0].key_len(),
            IdxKind::Secondary(i, _) => i.key_len,
        };
        let twins = if matches!(kind, IdxKind::Secondary(..)) { Twins::DuplicateKey } else { Twins::UniqueKey };
        let schema =
            Schema::new(vec![TypeDecl { name: name.to_string(), parent: None, bucket_len: 0, key_len: key_len as u16, twins }]).map_err(|e| e.to_string())?;
        Ok(IdxSpace { kind, schema, key_len })
    }

    fn vkey(&self, k: &[u8]) -> Vec<u8> {
        let mut v = VPREFIX.to_vec();
        v.extend_from_slice(&self.schema.types[0].code.to_be_bytes());
        v.extend_from_slice(k);
        v
    }
}

struct IdxCursor<'a> {
    sp: &'a IdxSpace,
    txn: &'a Txn,
    db: &'a Db,
    it: TxnIter<'a>,
    key: Vec<u8>,
    val: Vec<u8>,
    valid: bool,
}

impl IdxCursor<'_> {
    fn settle(&mut self) -> Result<()> {
        let kl = self.sp.key_len;
        match &self.sp.kind {
            IdxKind::Secondary(ix, store) => {
                let pre = ix.prefix();
                self.valid = self.it.valid() && self.it.key().starts_with(&pre);
                if self.valid {
                    let (k, source) = self.it.key()[NS_LEN..].split_at(kl);
                    self.key = self.sp.vkey(k);
                    self.key.extend_from_slice(&ordinal(source));
                    self.key.push(0);
                    self.val = ix.mask(store).decode(k).into_owned();
                }
            }
            IdxKind::Primary(s) => {
                let pre = s.prefix();
                self.valid = self.it.valid() && self.it.key().starts_with(&pre);
                if self.valid {
                    let k = self.it.key()[NS_LEN + 2 + s.schema.types[0].bucket_len as usize..][..kl].to_vec();
                    self.key = self.sp.vkey(&k);
                    self.val = s.key_mask(0).decode(&k).into_owned();
                }
            }
        }
        let _ = self.db;
        let _ = self.txn;
        Ok(())
    }

    fn base(&self) -> Vec<u8> {
        match &self.sp.kind {
            IdxKind::Secondary(ix, _) => ix.prefix().to_vec(),
            IdxKind::Primary(s) => {
                let mut v = s.prefix().to_vec();
                v.extend_from_slice(&s.schema.types[0].code.to_be_bytes());
                v
            }
        }
    }
}

impl Cursor for IdxCursor<'_> {
    fn seek(&mut self, key: &[u8]) -> Result<()> {
        let base = NS_LEN + 2;
        let rootp = self.sp.vkey(&[]);
        let mut k = self.base();
        if key.starts_with(&rootp) {
            let rest = &key[base..];
            match &self.sp.kind {
                IdxKind::Secondary(..) if rest.len() > self.sp.key_len => {
                    k.extend_from_slice(&rest[..self.sp.key_len]);
                    k.extend_from_slice(&source_of(&rest[self.sp.key_len..]));
                }
                _ => k.extend_from_slice(rest),
            }
        } else if key > rootp.as_slice() {
            self.valid = false;
            return Ok(());
        }
        self.it.seek(&k)?;
        self.settle()?;
        while self.valid && self.key.as_slice() < key {
            self.next()?;
        }
        Ok(())
    }

    fn next(&mut self) -> Result<()> {
        if !self.valid {
            return Ok(());
        }
        // The next entry of a secondary index; a primary index skips each root's dependents.
        if matches!(self.sp.kind, IdxKind::Secondary(..)) {
            let after = key_successor(self.it.key());
            self.it.seek(&after)?;
            return self.settle();
        }
        let cur = self.key[NS_LEN + 2..].to_vec();
        let mut k = self.base();
        k.extend_from_slice(&cur);
        match prefix_successor(&k) {
            Some(n) => self.it.seek(&n)?,
            None => {
                self.valid = false;
                return Ok(());
            }
        }
        self.settle()
    }

    fn valid(&self) -> bool {
        self.valid
    }
    fn key(&self) -> &[u8] {
        &self.key
    }
    fn value(&self) -> &[u8] {
        &self.val
    }
}
