// SPDX-License-Identifier: Apache-2.0
//! Logical databases (ACCESS=LOGICAL): a view over physical databases joined by logical
//! relationships, built from the DBD descriptions of the IMS Version 15 Database
//! Administration and Application Programming manuals.
//!
//! A logical DBD segment is either one physical segment, or a concatenated segment: a
//! logical child followed by its destination parent. Seen from the physical parent side
//! (a real logical child) the destination parent is the logical parent, found by the
//! logical parent's concatenated key at the start of the child's data. Seen from the
//! logical parent side (a virtual logical child, virtual pairing) the occurrences are the
//! logical children pointing at that parent, and the destination parent is each child's
//! physical parent; the virtual child's data is that parent's concatenated key followed by
//! the child's intersection data.
//!
//! The view is keyed like a physical database (`VPREFIX`, view type codes) and
//! materialized one database record (physical root of the logical root) at a time.

use crate::dbd::{Access, Dbd, Segment};
use crate::keyorder::Mask;
use crate::store::NS_LEN;
use crate::store::{Store, lcx_prefix};
use crate::view::{Cursor, Rd, VPREFIX};
use oliviadb_core::pathkey::{self, ordinal_between, prefix_successor};
use oliviadb_core::schema::{Schema, Twins, TypeDecl};
use oliviadb_core::{Db, Result, Txn};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub enum LKind {
    /// One physical segment.
    Phys { st: usize, seg: usize },
    /// A real logical child and its logical parent.
    Real { st: usize, lc: usize, dst: usize, dp: usize, dp_key_only: bool },
    /// A virtual logical child (virtual pairing) and the real child's physical parent.
    Virt { st: usize, lc: usize, ns: u16, lpck_len: usize, dp: usize, dp_key_only: bool, vseq: Option<crate::dbd::Field>, vbytes: usize },
}

#[derive(Debug, Clone)]
pub struct LSeg {
    pub kind: LKind,
    pub parent: Option<usize>,
    /// Which physical node of the parent's occurrence this segment hangs from: false the
    /// first (the segment or logical child), true the destination parent.
    pub under_dp: bool,
}

/// A view node: its view key, the data the program sees, the physical keys behind it.
#[derive(Debug, Clone)]
pub struct Node {
    pub key: Vec<u8>,
    pub data: Vec<u8>,
    /// The segment, or the logical child of a concatenated segment.
    pub phys: Vec<u8>,
    /// The destination parent of a concatenated segment.
    pub dp: Option<Vec<u8>>,
}

/// A virtual logical child occurrence: (sort key, data, child key, its parent's key).
type VirtOcc = (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>);

pub struct LogSpace {
    pub schema: Schema,
    /// The logical DBD with every segment's length and fields as the program sees them.
    pub vdbd: Arc<Dbd>,
    pub segs: Vec<LSeg>,
    pub stores: Vec<Arc<Store>>,
}

fn err(m: String) -> crate::system::Error {
    crate::system::Error::Invalid(m)
}

/// A physical DBD with virtual logical children (virtual pairing) seen through its
/// physical PCB: the stored segments as they are, each virtual logical child as the real
/// child's physical parent's concatenated key and the intersection data (no destination
/// parent data, like a KEY-sensitive concatenation). `real_parent` names the physical
/// parent of a real logical child (segment, DBD).
pub fn physical_view(pdbd: &Dbd, real_parent: impl Fn(&str, &str) -> Option<String>) -> Option<Dbd> {
    if pdbd.segments.iter().all(|g| g.source.is_empty()) {
        return None;
    }
    let mut d = pdbd.clone();
    d.access = Access::Logical;
    for g in d.segments.iter_mut() {
        let own = crate::dbd::Source { seg: g.name.clone(), key_only: false, dbd: pdbd.name.clone() };
        g.source = match g.source.first() {
            None => vec![own],
            Some(real) => {
                let pp = real_parent(&real.dbd, &real.seg)?;
                vec![own, crate::dbd::Source { seg: pp, key_only: true, dbd: real.dbd.clone() }]
            }
        };
    }
    Some(d)
}

/// A segment's data: from its physical path, or kept aside after a physical delete
/// while a logical relationship still reaches it (Database Administration, SC19-3652-04,
/// "Accessibility of deleted segments", PDF p.317).
pub fn get_any(txn: &Txn, db: &Db, st: &Store, key: &[u8]) -> Result<Option<Vec<u8>>> {
    if let Some(v) = txn.get(db, key)? {
        return Ok(Some(v));
    }
    match st.ghost_key(key) {
        Some(g) => txn.get(db, &g),
        None => Ok(None),
    }
}

impl LogSpace {
    /// Build the view of logical DBD `ldbd`; `open` opens a physical database's store.
    pub fn build(ldbd: &Dbd, mut open: impl FnMut(&str) -> crate::system::Result<Arc<Store>>) -> crate::system::Result<LogSpace> {
        let mut stores: Vec<Arc<Store>> = vec![];
        let mut st_ix = |name: &str, stores: &mut Vec<Arc<Store>>| -> crate::system::Result<usize> {
            if let Some(i) = stores.iter().position(|s| s.dbd.name == name) {
                return Ok(i);
            }
            // The databases may be mapped to different stores: each is read and written
            // through its own store's transaction (Rd::at), and a unit of work that changes
            // several commits across them.
            stores.push(open(name)?);
            Ok(stores.len() - 1)
        };
        let mut segs: Vec<LSeg> = vec![];
        let mut vsegs: Vec<Segment> = vec![];
        let mut decls: Vec<TypeDecl> = vec![];
        for (li, ls) in ldbd.segments.iter().enumerate() {
            let what = |m: &str| err(format!("logical DBD {} segment {}: {m}", ldbd.name, ls.name));
            let src = ls.source.first().ok_or_else(|| what("SOURCE= missing"))?;
            let si = st_ix(&src.dbd, &mut stores)?;
            let pd = stores[si].dbd.clone();
            let ps = pd.segment(&src.seg).ok_or_else(|| what(&format!("{} not in {}", src.seg, src.dbd)))?;
            let pseg = &pd.segments[ps];
            if pseg.is_variable() {
                return Err(what("variable-length segments in logical databases are not supported"));
            }
            let mut v = pseg.clone();
            v.name = ls.name.clone();
            v.parent = ls.parent;
            v.level = ls.level;
            v.source = ls.source.clone();
            v.xdflds.clear();
            v.lchilds.clear();
            v.lparent = None;
            let ptwins = stores[si].schema.types[ps].twins;
            let (kind, twins, bucket) = if ls.source.len() == 1 {
                if !pseg.source.is_empty() {
                    return Err(what("a virtual logical child needs its destination parent in SOURCE="));
                }
                (LKind::Phys { st: si, seg: ps }, ptwins, stores[si].schema.types[ps].bucket_len)
            } else {
                let d = &ls.source[1];
                if let Some(lp) = &pseg.lparent {
                    // A real logical child: the destination parent is its logical parent.
                    if lp.seg != d.seg || lp.dbd != d.dbd {
                        return Err(what(&format!("destination parent {} is not the logical parent {} of {}", d.seg, lp.seg, pseg.name)));
                    }
                    let dsi = st_ix(&d.dbd, &mut stores)?;
                    let dd = stores[dsi].dbd.clone();
                    let dp = dd.segment(&d.seg).ok_or_else(|| what(&format!("{} not in {}", d.seg, d.dbd)))?;
                    if !d.key_only {
                        let off = v.bytes;
                        v.fields.extend(dd.segments[dp].fields.iter().map(|f| crate::dbd::Field { start: f.start + off, seq: None, ..f.clone() }));
                        v.bytes += dd.segments[dp].bytes;
                    }
                    (LKind::Real { st: si, lc: ps, dst: dsi, dp, dp_key_only: d.key_only }, ptwins, 0)
                } else if let Some(real) = pseg.source.first() {
                    // A virtual logical child: occurrences are the real children.
                    let rsi = st_ix(&real.dbd, &mut stores)?;
                    let rd = stores[rsi].dbd.clone();
                    let lc = rd.segment(&real.seg).ok_or_else(|| what(&format!("{} not in {}", real.seg, real.dbd)))?;
                    let link = stores[rsi].lc_links[lc].clone().ok_or_else(|| what(&format!("{} is not a logical child", real.seg)))?;
                    let dp = rd.segments[lc].parent.ok_or_else(|| what("a logical child has no physical parent"))?;
                    if rd.segments[dp].name != d.seg || d.dbd != real.dbd {
                        return Err(what(&format!("destination parent {} is not the physical parent of {}", d.seg, real.seg)));
                    }
                    let ppck = stores[rsi].ckey_len(dp);
                    let vbytes = ppck + rd.segments[lc].bytes.saturating_sub(link.lpck_len);
                    v.bytes = vbytes;
                    v.fields = pseg.fields.clone();
                    if !d.key_only {
                        v.fields.extend(rd.segments[dp].fields.iter().map(|f| crate::dbd::Field { start: f.start + vbytes, seq: None, ..f.clone() }));
                        v.bytes += rd.segments[dp].bytes;
                    }
                    v.lrules = rd.segments[lc].lrules;
                    let vseq = pseg.seq_field().cloned();
                    let twins = if vseq.is_some() { Twins::DuplicateKey } else { Twins::Unkeyed };
                    (LKind::Virt { st: rsi, lc, ns: link.ns, lpck_len: link.lpck_len, dp, dp_key_only: d.key_only, vseq, vbytes }, twins, 0)
                } else {
                    return Err(what(&format!("{} is neither a logical child nor a virtual logical child", pseg.name)));
                }
            };
            // Which physical node of the parent's occurrence this hangs from.
            let need: Option<(usize, usize)> = match &kind {
                LKind::Phys { st, seg } => stores[*st].dbd.segments[*seg].parent.map(|p| (*st, p)),
                LKind::Real { st, lc, .. } => stores[*st].dbd.segments[*lc].parent.map(|p| (*st, p)),
                LKind::Virt { st, lc, .. } => {
                    let link = stores[*st].lc_links[*lc].clone().unwrap();
                    let lsi = st_ix(&link.lp_dbd, &mut stores)?;
                    Some((lsi, stores[lsi].dbd.segment(&link.lp_seg).unwrap()))
                }
            };
            let under_dp = match ls.parent {
                None => {
                    if need.is_some() {
                        return Err(what("the root of a logical database must be a physical root"));
                    }
                    false
                }
                Some(p) => {
                    let (first, dpn): ((usize, usize), Option<(usize, usize)>) = match &segs[p].kind {
                        LKind::Phys { st, seg } => ((*st, *seg), None),
                        LKind::Real { st, lc, dst, dp, .. } => ((*st, *lc), Some((*dst, *dp))),
                        LKind::Virt { st, lc, dp, .. } => ((*st, *lc), Some((*st, *dp))),
                    };
                    if need == Some(first) {
                        false
                    } else if need.is_some() && need == dpn {
                        true
                    } else {
                        return Err(what(&format!("not a physical or logical child of {}", ldbd.segments[p].name)));
                    }
                }
            };
            decls.push(TypeDecl { name: ls.name.clone(), parent: ls.parent, bucket_len: bucket, key_len: v.key_len() as u16, twins });
            segs.push(LSeg { kind, parent: ls.parent, under_dp });
            vsegs.push(v);
            let _ = li;
        }
        let schema = Schema::new(decls).map_err(|e| err(e.to_string()))?;
        let vdbd = Dbd {
            name: ldbd.name.clone(),
            access: Access::Logical,
            rmname: None,
            segments: vsegs,
            dd1: None,
            dd2: None,
            record: None,
            recfm: None,
            msdb: None,
            psname: None,
            groups: vec![],
            default_type: vec![],
            source_hash: ldbd.source_hash,
        };
        Ok(LogSpace { schema, vdbd: Arc::new(vdbd), segs, stores })
    }

    fn code(&self, vt: usize) -> [u8; 2] {
        self.schema.types[vt].code.to_be_bytes()
    }

    fn root_store(&self) -> (&Arc<Store>, usize) {
        match &self.segs[0].kind {
            LKind::Phys { st, seg } => (&self.stores[*st], *seg),
            _ => unreachable!("checked in build"),
        }
    }

    /// The index in `stores` of the store of a node of type `vt`: of its segment (the
    /// logical child of a concatenated segment), or with `dp` of its destination parent.
    pub fn node_store(&self, vt: usize, dp: bool) -> usize {
        match &self.segs[vt].kind {
            LKind::Phys { st, .. } | LKind::Virt { st, .. } => *st,
            LKind::Real { st, dst, .. } => {
                if dp {
                    *dst
                } else {
                    *st
                }
            }
        }
    }

    pub fn store(&self) -> &Arc<Store> {
        self.root_store().0
    }

    /// The positions of a node's data (view type `vt`) that hold characters stored or
    /// compared in code page 037 ([`crate::keyorder`]).
    pub fn node_mask(&self, vt: usize) -> Mask {
        match &self.segs[vt].kind {
            LKind::Phys { st, seg } => self.stores[*st].data_mask(*seg),
            LKind::Real { st, lc, dst, dp, dp_key_only } => {
                let mut m = self.stores[*st].data_mask(*lc);
                if !dp_key_only {
                    m.append(self.stores[*st].dbd.segments[*lc].bytes, &self.stores[*dst].data_mask(*dp));
                }
                m
            }
            LKind::Virt { st, lc, dp, lpck_len, dp_key_only, vbytes, .. } => {
                let lst = &self.stores[*st];
                let mut m = lst.ckey_mask(*dp);
                let own = lst.dbd.segments[*lc].bytes.saturating_sub(*lpck_len);
                m.append(lst.ckey_len(*dp), &lst.data_mask(*lc).slice(*lpck_len, own));
                if !dp_key_only {
                    m.append(*vbytes, &lst.data_mask(*dp));
                }
                m
            }
        }
    }

    /// The same of the node's part of a view key.
    pub fn key_mask(&self, vt: usize) -> Mask {
        match &self.segs[vt].kind {
            LKind::Phys { st, seg } => self.stores[*st].key_mask(*seg),
            LKind::Real { st, lc, .. } => self.stores[*st].key_mask(*lc),
            LKind::Virt { vseq, .. } => vseq.as_ref().map_or_else(Mask::default, |f| self.node_mask(vt).slice(f.start, f.len)),
        }
    }

    /// The physical occurrences of `seg` directly under `parent` (a full key, or the
    /// store prefix for roots), in key order.
    fn phys_children(st: &Store, txn: &Txn, db: &Db, parent: &[u8], seg: usize) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let pre = st.type_prefix(parent, seg);
        let mut out = vec![];
        let mut it = txn.iter(db);
        it.seek(&pre)?;
        while it.valid() && it.key().starts_with(&pre) {
            let k = it.key().to_vec();
            out.push((k.clone(), it.value().to_vec()));
            match prefix_successor(&k) {
                Some(s) => it.seek(&s)?,
                None => break,
            }
        }
        Ok(out)
    }

    /// The concatenated key of the segment at `key`.
    pub(crate) fn ckey(st: &Store, key: &[u8]) -> Vec<u8> {
        let mut c = vec![];
        let mut v = vec![];
        if st.split(key, &mut c) {
            for x in &c {
                v.extend_from_slice(&st.key_bytes(key, x));
            }
        }
        v
    }

    /// The nodes of the database record of physical root `root`, in key order.
    pub fn materialize(&self, rd: Rd<'_>, root: &[u8]) -> Result<Vec<Node>> {
        let (st, _) = self.root_store();
        let (txn, db) = rd.at(st.db_ix);
        let mut out = vec![];
        let Some(data) = txn.get(db, root)? else { return Ok(out) };
        let mut c = vec![];
        if !st.split(root, &mut c) || c.len() != 1 {
            return Ok(out);
        }
        let mut vk = VPREFIX.to_vec();
        vk.extend_from_slice(&self.code(0));
        vk.extend_from_slice(&root[c[0].start + 2..c[0].end]);
        out.push(Node { key: vk.clone(), data, phys: root.to_vec(), dp: None });
        self.expand(rd, 0, &vk, root, None, &mut out)?;
        out.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    fn expand(&self, rd: Rd<'_>, pv: usize, pkey: &[u8], first: &[u8], dpk: Option<&[u8]>, out: &mut Vec<Node>) -> Result<()> {
        for (vt, s) in self.segs.iter().enumerate() {
            if s.parent != Some(pv) {
                continue;
            }
            let anchor = if s.under_dp { dpk.unwrap_or(first) } else { first };
            let comp = |k: &[u8], st: &Store| -> Vec<u8> {
                let mut c = vec![];
                st.split(k, &mut c);
                let l = c.last().unwrap();
                k[l.start + 2..l.end].to_vec()
            };
            match &s.kind {
                LKind::Phys { st, seg } => {
                    let st = &self.stores[*st];
                    let (txn, db) = rd.at(st.db_ix);
                    for (k, d) in Self::phys_children(st, txn, db, anchor, *seg)? {
                        let mut vk = pkey.to_vec();
                        vk.extend_from_slice(&self.code(vt));
                        vk.extend_from_slice(&comp(&k, st));
                        out.push(Node { key: vk.clone(), data: d, phys: k.clone(), dp: None });
                        self.expand(rd, vt, &vk, &k, None, out)?;
                    }
                }
                LKind::Real { st, lc, dst, dp, dp_key_only } => {
                    let (lst, dstore) = (&self.stores[*st], &self.stores[*dst]);
                    let link = lst.lc_links[*lc].clone().unwrap();
                    let (txn, db) = rd.at(lst.db_ix);
                    let (dtxn, ddb) = rd.at(dstore.db_ix);
                    for (k, d) in Self::phys_children(lst, txn, db, anchor, *lc)? {
                        let Some(ck) = d.get(..link.lpck_len) else { continue };
                        let Ok(dk) = dstore.key_from_ckey(*dp, ck) else { continue };
                        // A logical child whose logical parent is gone is not shown (one
                        // deleted from its physical path is still reached: Database
                        // Administration, SC19-3652-04, "Accessibility of deleted segments",
                        // PDF p.317).
                        let Some(dd) = get_any(dtxn, ddb, dstore, &dk)? else { continue };
                        let mut data = d.clone();
                        if !dp_key_only {
                            data.extend_from_slice(&dd);
                        }
                        let mut vk = pkey.to_vec();
                        vk.extend_from_slice(&self.code(vt));
                        vk.extend_from_slice(&comp(&k, lst));
                        out.push(Node { key: vk.clone(), data, phys: k.clone(), dp: Some(dk.clone()) });
                        self.expand(rd, vt, &vk, &k, Some(&dk), out)?;
                    }
                }
                LKind::Virt { st, lc, ns, lpck_len, dp, dp_key_only, vseq, .. } => {
                    let lst = &self.stores[*st];
                    // The parent-to-child entries are in the logical child's store; `anchor`
                    // is the logical parent's key, possibly of another store.
                    let (txn, db) = rd.at(lst.db_ix);
                    let pre = lcx_prefix(*ns, anchor).map_err(oliviadb_core::Error::Invalid)?;
                    let mut occ: Vec<VirtOcc> = vec![];
                    let mut it = txn.iter(db);
                    it.seek(&pre)?;
                    while it.valid() && it.key().starts_with(&pre) {
                        let k = it.key()[pre.len()..].to_vec();
                        let gone = it.value() == crate::store::LCX_LOGICALLY_DELETED;
                        it.next()?;
                        // A logically deleted logical child is not reached from its logical
                        // parent (Database Administration, SC19-3652-04, "Accessibility of
                        // deleted segments", PDF p.317).
                        if gone {
                            continue;
                        }
                        let Some(d) = get_any(txn, db, lst, &k)? else { continue };
                        let mut c = vec![];
                        if !lst.split(&k, &mut c) || c.len() < 2 || c.last().unwrap().ty != *lc {
                            continue;
                        }
                        let pk = k[..c[c.len() - 2].end].to_vec();
                        debug_assert_eq!(c[c.len() - 2].ty, *dp);
                        let Some(pdata) = get_any(txn, db, lst, &pk)? else { continue };
                        let mut data = Self::ckey(lst, &pk);
                        data.extend_from_slice(d.get(*lpck_len..).unwrap_or(&[]));
                        if !dp_key_only {
                            data.extend_from_slice(&pdata);
                        }
                        let sk = vseq.as_ref().map(|f| data.get(f.start..f.start + f.len).unwrap_or(&[]).to_vec()).unwrap_or_default();
                        let sk = self.key_mask(vt).encode(&sk).into_owned();
                        occ.push((sk, data, k, pk));
                    }
                    occ.sort_by(|a, b| a.0.cmp(&b.0));
                    let mut ord: Option<Vec<u8>> = None;
                    for (sk, data, k, pk) in occ {
                        let o = ordinal_between(ord.as_deref(), None);
                        let mut vk = pkey.to_vec();
                        vk.extend_from_slice(&self.code(vt));
                        vk.extend_from_slice(&sk);
                        vk.extend_from_slice(&o);
                        vk.push(0);
                        ord = Some(o);
                        out.push(Node { key: vk.clone(), data, phys: k.clone(), dp: Some(pk.clone()) });
                        self.expand(rd, vt, &vk, &k, Some(&pk), out)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// The view key of the node over physical key `phys` in the record of physical root
    /// `root`, below view key `under` (empty: anywhere).
    pub fn vkey_of(&self, rd: Rd<'_>, root: &[u8], phys: &[u8], under: &[u8]) -> Result<Option<Vec<u8>>> {
        Ok(self.materialize(rd, root)?.into_iter().find(|n| n.phys == phys && n.key.starts_with(under)).map(|n| n.key))
    }

    /// The view key a segment of type `vt` would have below view key `parent` (the view
    /// prefix for a root): `phys` is its physical key, `vdata` its data as seen (for a
    /// virtual logical child, ordered by its sequence field).
    pub fn attempt_vkey(&self, parent: &[u8], vt: usize, phys: &[u8], vdata: &[u8]) -> Vec<u8> {
        let mut vk = if parent.len() <= NS_LEN { VPREFIX.to_vec() } else { parent.to_vec() };
        vk.extend_from_slice(&self.code(vt));
        match &self.segs[vt].kind {
            LKind::Phys { st, .. } | LKind::Real { st, .. } => {
                let mut c = vec![];
                if self.stores[*st].split(phys, &mut c)
                    && let Some(l) = c.last()
                {
                    vk.extend_from_slice(&phys[l.start + 2..l.end]);
                }
            }
            LKind::Virt { vseq, .. } => {
                if let Some(f) = vseq {
                    vk.extend_from_slice(&self.key_mask(vt).encode(vdata.get(f.start..f.start + f.len).unwrap_or(&[])));
                }
                vk.extend_from_slice(&ordinal_between(None, None));
                vk.push(0);
            }
        }
        vk
    }

    /// The physical root at or after the root named by view key `key` (a prefix is
    /// allowed).
    fn root_at(&self, rd: Rd<'_>, key: &[u8]) -> Result<Option<Vec<u8>>> {
        let (st, seg) = self.root_store();
        let (txn, db) = rd.at(st.db_ix);
        let mut pk = st.type_prefix(&st.prefix(), seg);
        if key.len() > NS_LEN + 2 {
            // Only the root component (a root has a unique key: bucket and key bytes).
            let t = &self.schema.types[0];
            let n = t.bucket_len as usize + t.key_len as usize;
            pk.extend_from_slice(&key[NS_LEN + 2..key.len().min(NS_LEN + 2 + n)]);
        }
        let tp = st.type_prefix(&st.prefix(), seg);
        let mut it = txn.iter(db);
        it.seek(&pk)?;
        if !it.valid() || !it.key().starts_with(&tp) {
            return Ok(None);
        }
        Ok(st.root_end(it.key()).map(|e| it.key()[..e].to_vec()))
    }

    /// The node at view key `key`.
    pub fn node(&self, rd: Rd<'_>, key: &[u8]) -> Result<Option<Node>> {
        let Some(r) = self.root_at(rd, key)? else { return Ok(None) };
        Ok(self.materialize(rd, &r)?.into_iter().find(|n| n.key == key))
    }

    /// The physical root key of the record a view key is in.
    pub fn record_key(&self, rd: Rd<'_>, key: &[u8]) -> Result<Option<Vec<u8>>> {
        let mut c = vec![];
        if pathkey::split(&self.schema, &key[NS_LEN..], &mut c).is_err() || c.is_empty() {
            return Ok(None);
        }
        let r = self.root_at(rd, &key[..NS_LEN + c[0].end])?;
        Ok(r)
    }

    /// The physical database records a view node puts the program in, for program
    /// isolation: the logical root's record first, then for each node on the node's path
    /// the record of its segment (the logical child of a concatenated segment) and of its
    /// destination parent, each as (index in `stores`, physical key of the segment). IMS
    /// locks the database record "when position is first obtained in it" (Database
    /// Administration, "Locking to provide program isolation"); a concatenated segment
    /// gives position in the logical child's record and in the destination parent's.
    pub fn path_segments(&self, rd: Rd<'_>, key: &[u8]) -> Result<Vec<(usize, Vec<u8>)>> {
        let mut c = vec![];
        if key.len() < NS_LEN || pathkey::split(&self.schema, &key[NS_LEN..], &mut c).is_err() || c.is_empty() {
            return Ok(vec![]);
        }
        let Some(root) = self.root_at(rd, &key[..NS_LEN + c[0].end])? else { return Ok(vec![]) };
        let root_st = match &self.segs[0].kind {
            LKind::Phys { st, .. } => *st,
            _ => unreachable!("checked in build"),
        };
        let mut out = vec![(root_st, root.clone())];
        let nodes = self.materialize(rd, &root)?;
        for comp in c.iter().skip(1) {
            let k = &key[..NS_LEN + comp.end];
            let Ok(n) = nodes.binary_search_by(|x| x.key.as_slice().cmp(k)) else { break };
            let node = &nodes[n];
            for (phys, dp) in [(Some(&node.phys), false), (node.dp.as_ref(), true)] {
                let Some(phys) = phys else { continue };
                let e = (self.node_store(comp.ty, dp), phys.clone());
                if !out.contains(&e) {
                    out.push(e);
                }
            }
        }
        Ok(out)
    }

    pub fn cursor<'a>(&'a self, rd: Rd<'a>) -> LogCursor<'a> {
        LogCursor { sp: self, rd, nodes: vec![], pos: 0, root: None }
    }
}

pub struct LogCursor<'a> {
    sp: &'a LogSpace,
    rd: Rd<'a>,
    nodes: Vec<Node>,
    pos: usize,
    root: Option<Vec<u8>>,
}

impl LogCursor<'_> {
    /// Materialize the first non-empty record at or after view key `from`.
    fn load(&mut self, from: &[u8]) -> Result<()> {
        let mut at = from.to_vec();
        loop {
            match self.sp.root_at(self.rd, &at)? {
                None => {
                    self.nodes.clear();
                    self.root = None;
                    return Ok(());
                }
                Some(r) => {
                    let nodes = self.sp.materialize(self.rd, &r)?;
                    if nodes.is_empty() {
                        let Some(next) = prefix_successor(&r) else {
                            self.nodes.clear();
                            self.root = None;
                            return Ok(());
                        };
                        at = self.vkey_of_root(&next);
                        continue;
                    }
                    self.nodes = nodes;
                    self.pos = 0;
                    self.root = Some(r);
                    return Ok(());
                }
            }
        }
    }

    /// A view key whose root part seeks physical key `k` (same bytes after the code).
    fn vkey_of_root(&self, k: &[u8]) -> Vec<u8> {
        let mut v = VPREFIX.to_vec();
        v.extend_from_slice(&self.sp.code(0));
        v.extend_from_slice(k.get(NS_LEN + 2..).unwrap_or(&[]));
        v
    }
}

impl Cursor for LogCursor<'_> {
    fn seek(&mut self, key: &[u8]) -> Result<()> {
        self.seek0(key)
    }

    fn next(&mut self) -> Result<()> {
        self.next0()
    }

    fn valid(&self) -> bool {
        self.root.is_some() && self.pos < self.nodes.len()
    }

    fn key(&self) -> &[u8] {
        &self.nodes[self.pos].key
    }

    fn value(&self) -> &[u8] {
        &self.nodes[self.pos].data
    }
}

impl LogCursor<'_> {
    fn seek0(&mut self, key: &[u8]) -> Result<()> {
        let rootp = {
            let mut v = VPREFIX.to_vec();
            v.extend_from_slice(&self.sp.code(0));
            v
        };
        if !key.starts_with(&rootp) {
            if key < rootp.as_slice() {
                return self.load(&rootp);
            }
            self.nodes.clear();
            self.root = None;
            return Ok(());
        }
        self.load(key)?;
        while self.root.is_some() {
            if let Some(p) = self.nodes.iter().position(|n| n.key.as_slice() >= key) {
                self.pos = p;
                return Ok(());
            }
            let r = self.root.clone().unwrap();
            match prefix_successor(&r) {
                Some(n) => {
                    let v = self.vkey_of_root(&n);
                    self.load(&v)?;
                }
                None => {
                    self.nodes.clear();
                    self.root = None;
                }
            }
        }
        Ok(())
    }

    fn next0(&mut self) -> Result<()> {
        self.pos += 1;
        if self.pos < self.nodes.len() {
            return Ok(());
        }
        match self.root.clone().and_then(|r| prefix_successor(&r)) {
            Some(n) => {
                let v = self.vkey_of_root(&n);
                self.load(&v)
            }
            None => {
                self.nodes.clear();
                self.root = None;
                Ok(())
            }
        }
    }
}
