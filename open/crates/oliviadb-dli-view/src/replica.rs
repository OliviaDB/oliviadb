// SPDX-License-Identifier: Apache-2.0
//! The replica's databases as operational data for agents ([`OperationalSource`]):
//! collections are physical databases, node types their segments, paths
//! `SEG=key/SEG=key...` built from sequence fields, reads at an OliviaDB version (MVCC), and
//! the changes the capture applier made (its change journal).

use crate::layout::{Cond, SegLayout, encode, key_text};
use oliviadb_core::pathkey::Comp;
use oliviadb_dli::SystemHandle;
use oliviadb_dli::capture::ChangeKind;
use oliviadb_dli::dbd::{Access, Dbd};
use oliviadb_dli::store::Store;
use oliviadb_dli::{Runtime, System};
use oliviadb_memory::operational::*;
use std::collections::HashMap;
use std::sync::Arc;

/// Layouts keyed by (DBD, segment), overriding the DBD's FIELD statements.
pub type Layouts = HashMap<(String, String), SegLayout>;

/// A stored version decoded: the fields that apply (raw values), and the REDEFINES
/// variant its writer recorded (as the variant's discriminator condition), if any.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Decoded {
    pub fields: Vec<(String, String)>,
    pub variant: Option<Cond>,
}

/// Descriptions that analysis attaches to a database's catalog (programs that read or
/// change a segment, a text per segment).
#[derive(Debug, Clone, Default)]
pub struct SegUse {
    pub read_by: Vec<String>,
    pub written_by: Vec<String>,
}

/// Where a listing goes on.
#[derive(Debug, Clone, Copy)]
pub enum After<'a> {
    /// After the segment this element names under the listing's parent, or where it would
    /// be: a segment deleted since the page was made is passed over.
    Elem(&'a PathElem),
    /// After the segment stored at this key ([`ReplicaSource::node_key`]), there or not: a
    /// twin's ordinal is its position, which a delete moves, and its stored key is not.
    Key(&'a [u8]),
}

/// Makes a node of a stored version: (system, store, segment, path, stored value, its version).
type Maker<'a, T> = dyn Fn(&System, &Store, usize, Vec<PathElem>, &[u8], u64) -> T + 'a;

/// A segment as stored: its path, its segment type (index in the DBD) and its data (the
/// segment's bytes without the store's version header, at its length).
#[derive(Debug, Clone, PartialEq)]
pub struct RawNode {
    pub path: Vec<PathElem>,
    pub seg: usize,
    pub data: Vec<u8>,
}

pub struct ReplicaSource {
    sys: SystemHandle,
    rt: Runtime,
    dbds: Vec<String>,
    layouts: Layouts,
    uses: HashMap<(String, String), SegUse>,
}

/// The first key after every key that starts with `k`.
fn successor(k: &[u8]) -> Option<Vec<u8>> {
    let mut s = k.to_vec();
    while s.last() == Some(&0xFF) {
        s.pop();
    }
    *s.last_mut()? += 1;
    Some(s)
}

fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

impl ReplicaSource {
    /// Serve the databases `dbds` of `sys` (physical HD or HISAM databases), whose data
    /// is in runtime `rt`'s representation (EBCDIC for a replica of the source system).
    pub fn new(sys: impl Into<SystemHandle>, dbds: &[&str], rt: Runtime) -> Result<ReplicaSource, String> {
        let sys = sys.into();
        {
            let mut s = sys.lock().unwrap();
            for d in dbds {
                let dbd = s.need_dbd(d).map_err(err)?;
                if !matches!(dbd.access, Access::Hidam | Access::Hdam | Access::Hisam | Access::Shisam | Access::Phidam | Access::Phdam) {
                    return Err(format!("{d}: only physical HD and HISAM databases are served"));
                }
                s.store(d).map_err(err)?;
            }
        }
        Ok(ReplicaSource { sys, rt, dbds: dbds.iter().map(|s| s.to_string()).collect(), layouts: HashMap::new(), uses: HashMap::new() })
    }

    /// Use these layouts (from a semantic catalog) instead of the DBD's FIELD statements.
    pub fn with_layouts(mut self, layouts: Layouts, uses: HashMap<(String, String), SegUse>) -> ReplicaSource {
        self.layouts = layouts;
        self.uses = uses;
        self
    }

    /// The layout of a segment by names (the catalog's if it has one).
    pub fn layout_by_name(&self, dbd: &str, seg: &str) -> Option<SegLayout> {
        self.layouts.get(&(dbd.to_string(), seg.to_string())).cloned()
    }

    pub fn layout(&self, dbd: &Dbd, seg: usize) -> SegLayout {
        self.layouts.get(&(dbd.name.clone(), dbd.segments[seg].name.clone())).cloned().unwrap_or_else(|| SegLayout::from_dbd(&dbd.segments[seg]))
    }

    /// The field that holds a segment's sequence field (the catalog's field over the key's
    /// bytes, else the DBD's), used for key text in paths.
    pub fn key_field(&self, dbd: &Dbd, seg: usize) -> Option<crate::layout::FieldLayout> {
        let f = dbd.segments[seg].seq_field()?;
        // The layout's field over the key's bytes (a copybook name), else the DBD's.
        let lay = self.layout(dbd, seg);
        lay.fields
            .iter()
            .find(|x| x.offset == f.start && x.len == f.len && x.cond.is_none())
            .cloned()
            .or_else(|| SegLayout::from_dbd(&dbd.segments[seg]).field(&f.name).cloned())
    }

    fn store(&self, sys: &mut System, coll: &str) -> Result<Arc<Store>, String> {
        if !self.dbds.iter().any(|d| d == coll) {
            return Err("not found".into());
        }
        sys.store(coll).map_err(err)
    }

    fn data_of(&self, st: &Store, seg: usize, v: &[u8]) -> Vec<u8> {
        let v = st.data(v);
        let n = st.data_len(seg, v, self.rt.big_endian).min(v.len());
        v[..n].to_vec()
    }

    /// The node at a full key with the path elements given.
    /// The node of a stored version `v` (written at version `vts`): decoded by the layout its
    /// writer recorded, else the node type's default valid at `vts`; the catalog's layout
    /// (with its labels) when it is that same layout, or when the version names none.
    fn node(&self, sys: &System, st: &Store, seg: usize, path: Vec<PathElem>, v: &[u8], vts: u64) -> NodeData {
        NodeData { path, fields: self.decode(sys, st, seg, v, vts).fields }
    }

    /// A stored version `v` of segment `seg` (written at version `vts`) decoded as
    /// [`ReplicaSource`] reads it: by its writer's layout, else the default valid at `vts`,
    /// else the catalog's or the DBD's; with the REDEFINES variant the writer recorded.
    pub fn decode(&self, sys: &System, st: &Store, seg: usize, v: &[u8], vts: u64) -> Decoded {
        let data = self.data_of(st, seg, v);
        let (writer, variant) = self.writer_layout(sys, st, seg, v, vts);
        let fields = match (writer, &variant) {
            (Some(l), _) => l.decode(&data, self.rt),
            // The catalog's layout with the recorded variant: that variant's fields only.
            (None, Some(c)) => {
                let mut l = self.layout(&st.dbd, seg);
                l.fields.retain(|f| {
                    f.cond.as_ref().is_none_or(|x| {
                        let mut vals = x.values.clone();
                        vals.sort();
                        x.field == c.field && vals == c.values
                    })
                });
                l.fields.iter_mut().for_each(|f| f.cond = None);
                l.decode(&data, self.rt)
            }
            (None, None) => self.layout(&st.dbd, seg).decode(&data, self.rt),
        };
        Decoded { fields, variant }
    }

    /// The runtime representation of the served data.
    pub fn runtime(&self) -> Runtime {
        self.rt
    }

    /// The served databases.
    pub fn databases(&self) -> &[String] {
        &self.dbds
    }

    /// The system the data is read from.
    pub fn system(&self) -> &SystemHandle {
        &self.sys
    }

    /// The writer's layout of a stored version as the agent's layout, when it is not the
    /// catalog's own (None: decode with the catalog's or the DBD's), and the variant the
    /// writer recorded, as its discriminator condition.
    fn writer_layout(&self, sys: &System, st: &Store, seg: usize, v: &[u8], vts: u64) -> (Option<SegLayout>, Option<Cond>) {
        if !st.meta {
            return (None, None);
        }
        let meta = st.meta_of(v);
        let n = match meta.layout {
            0 => match sys.default_in(st.db_ix, &st.dbd.name, &st.dbd.segments[seg].name, vts) {
                Ok(Some(n)) => n,
                _ => return (None, None),
            },
            n => n,
        };
        let Ok(Some(e)) = sys.layout_in(st.db_ix, n, u64::MAX) else { return (None, None) };
        let variant = meta.variant.and_then(|n| {
            let v = e.layout.variants.get((n as usize).checked_sub(1)?)?;
            let field = e.layout.fields.iter().find(|f| f.number == v.discriminator)?.name.clone();
            let mut values = v.values.clone();
            values.sort();
            Some(Cond { field, values })
        });
        let key = (st.dbd.name.clone(), st.dbd.segments[seg].name.clone());
        if let Some(cat) = self.layouts.get(&key)
            && let Ok(j) = cat.to_registry_json(&key.0, &key.1, e.layout.length, self.rt, None)
            && oliviadb_core::layout::Layout::parse(&j).is_ok_and(|(l, _)| l.digest() == e.digest)
        {
            return (None, variant);
        }
        (Some(SegLayout::from_registry(&e.layout, meta.variant)), variant)
    }

    fn elem(&self, st: &Store, key: &[u8], c: &Comp, nth: u32) -> PathElem {
        let seg = c.ty;
        let ty = st.dbd.segments[seg].name.clone();
        let k = self.key_field(&st.dbd, seg).map(|f| key_text(&f, &key[c.key_start..c.key_end], self.rt));
        PathElem { ty, key: k, nth }
    }

    /// The full key of the node at `path` (at version `at`), with its type.
    fn resolve(&self, sys: &System, st: &Store, path: &[PathElem], at: u64) -> Result<Option<(Vec<u8>, usize)>, String> {
        let db = sys.db_at(st.db_ix);
        let mut parent = st.prefix().to_vec();
        let mut seg_parent: Option<usize> = None;
        let mut last = 0;
        for e in path {
            let Some(seg) = st.dbd.segment(&e.ty) else { return Ok(None) };
            if st.dbd.segments[seg].parent != seg_parent {
                return Ok(None);
            }
            let kb = match (&e.key, self.key_field(&st.dbd, seg)) {
                (Some(k), Some(f)) => match encode(&f, k, self.rt) {
                    Some(b) => b,
                    None => return Ok(None),
                },
                (None, None) => vec![],
                _ => return Ok(None),
            };
            let kp = match st.key_prefix(&parent, seg, &kb) {
                Ok(k) => k,
                Err(_) => return Ok(None),
            };
            // The nth occurrence with this key at this level.
            let level = st.dbd.path(seg).len();
            let mut it = db.iter(at);
            it.seek(&kp).map_err(err)?;
            let mut comps = vec![];
            let mut n = 0;
            let mut found = None;
            while it.valid() && it.key().starts_with(&kp) {
                if !st.split(it.key(), &mut comps) {
                    return Err(st.damaged());
                }
                if comps.len() == level && comps[level - 1].ty == seg {
                    n += 1;
                    if n == e.nth.max(1) {
                        found = Some(it.key().to_vec());
                        break;
                    }
                }
                it.next().map_err(err)?;
            }
            let Some(full) = found else {
                if seg_parent.is_some() {
                    self.not_misplaced(sys, st, &parent, seg, at)?;
                }
                return Ok(None);
            };
            parent = full;
            seg_parent = Some(seg);
            last = seg;
        }
        Ok(Some((parent, last)))
    }

    /// Refuse when a segment of type `seg` of the record of `parent` is stored above its parent.
    fn not_misplaced(&self, sys: &System, st: &Store, parent: &[u8], seg: usize, at: u64) -> Result<(), String> {
        for p in st.misplaced_prefixes(parent, seg) {
            let mut it = sys.db_at(st.db_ix).iter(at);
            it.seek(&p).map_err(err)?;
            if it.valid() && it.key().starts_with(&p) {
                return Err(st.damaged());
            }
        }
        Ok(())
    }

    /// Nodes under `prefix` (a full key) in hierarchic order, with paths; `prefix` itself
    /// included when it is a node. Twins are numbered as they come.
    fn walk(&self, sys: &System, st: &Store, prefix: &[u8], at: u64, f: impl FnMut(NodeData) -> bool) -> Result<(), String> {
        self.walk_with(sys, st, prefix, at, &|s, st, seg, path, v, vts| self.node(s, st, seg, path, v, vts), f)
    }

    /// [`ReplicaSource::walk`] with nodes made by `make`.
    fn walk_with<T>(&self, sys: &System, st: &Store, prefix: &[u8], at: u64, make: &Maker<T>, mut f: impl FnMut(T) -> bool) -> Result<(), String> {
        let db = sys.db_at(st.db_ix);
        let mut it = db.iter(at);
        it.seek(prefix).map_err(err)?;
        let mut comps = vec![];
        // Twin counters: (parent key end, type, key bytes) -> count.
        let mut seen: HashMap<(Vec<u8>, usize, Vec<u8>), u32> = HashMap::new();
        while it.valid() && it.key().starts_with(prefix) {
            let key = it.key().to_vec();
            if !st.split(&key, &mut comps) {
                return Err(st.damaged());
            }
            if !comps.is_empty() {
                let mut path = vec![];
                for (i, c) in comps.iter().enumerate() {
                    let id = (key[..c.start].to_vec(), c.ty, key[c.key_start..c.key_end].to_vec());
                    let nth = if i + 1 == comps.len() {
                        let n = seen.entry(id).or_insert(0);
                        *n += 1;
                        *n
                    } else {
                        // An ancestor's number was counted when it was visited.
                        *seen.get(&id).unwrap_or(&1)
                    };
                    path.push(self.elem(st, &key, c, nth));
                }
                let seg = comps.last().unwrap().ty;
                if !f(make(sys, st, seg, path, it.value(), it.version())) {
                    return Ok(());
                }
            }
            it.next().map_err(err)?;
        }
        Ok(())
    }
}

/// Reads of segments as stored ([`RawNode`]): for a reader that decodes fields itself (the
/// server's DL/I view, which types them by the DBD). Paths and twins are those of the
/// [`OperationalSource`] reads.
impl ReplicaSource {
    fn raw(&self) -> impl Fn(&System, &Store, usize, Vec<PathElem>, &[u8], u64) -> RawNode + '_ {
        |_, st, seg, path, v, _| RawNode { path, seg, data: self.data_of(st, seg, v) }
    }

    fn lineage_with<T>(&self, collection: &str, path: &[PathElem], at: u64, make: &Maker<T>) -> Result<Option<Vec<T>>, String> {
        let mut sys = self.sys.lock().unwrap();
        let st = self.store(&mut sys, collection)?;
        let db = sys.db_at(st.db_ix);
        let mut out = vec![];
        for i in 1..=path.len() {
            let Some((k, seg)) = self.resolve(&sys, &st, &path[..i], at)? else { return Ok(None) };
            // Decoded with the default valid when the version was written (spec/schema.md
            // 4.3), so the version's own write version is needed.
            let Some((v, vts)) = versioned(db, &k, at)? else { return Ok(None) };
            out.push(make(&sys, &st, seg, path[..i].to_vec(), &v, vts));
        }
        Ok(Some(out))
    }

    #[allow(clippy::too_many_arguments)]
    fn children_with<T>(
        &self,
        collection: &str,
        parent: &[PathElem],
        ty: &str,
        at: u64,
        after: Option<After>,
        limit: usize,
        make: &Maker<T>,
    ) -> Result<Vec<T>, String> {
        let mut sys = self.sys.lock().unwrap();
        let st = self.store(&mut sys, collection)?;
        let Some(seg) = st.dbd.segment(ty) else { return Ok(vec![]) };
        let pkey = if parent.is_empty() {
            st.prefix().to_vec()
        } else {
            match self.resolve(&sys, &st, parent, at)? {
                Some((k, _)) => k,
                None => return Ok(vec![]),
            }
        };
        let tp = st.type_prefix(&pkey, seg);
        let level = st.dbd.path(seg).len();
        // Resume after a sibling: seek past its subtree, counting twins on from it.
        let (start, mut prev) = match after {
            None => (tp.clone(), None),
            Some(After::Elem(e)) => {
                let kb = match (&e.key, self.key_field(&st.dbd, seg)) {
                    (Some(k), Some(f)) => encode(&f, k, self.rt).ok_or("after: not a value of the sequence field")?,
                    _ => vec![],
                };
                let kp = st.key_prefix(&pkey, seg, &kb).map_err(err)?;
                let unique = st.dbd.segments[seg].unique_key();
                let mut at_or_after = None;
                if !unique {
                    let mut p = parent.to_vec();
                    p.push(e.clone());
                    // A twin that is not there: from the first of its key, again rather than
                    // not at all.
                    at_or_after = match self.resolve(&sys, &st, &p, at)? {
                        Some((k, _)) => successor(&k).map(|s| (s, Some((kb.clone(), e.nth.max(1))))),
                        None => Some((kp.clone(), None)),
                    };
                } else if let Some(s) = successor(&kp) {
                    at_or_after = Some((s, None));
                }
                match at_or_after {
                    Some(x) => x,
                    None => return Ok(vec![]),
                }
            }
            Some(After::Key(k)) => {
                let mut comps = vec![];
                if !k.starts_with(&tp) || !st.split(k, &mut comps) || comps.len() != level {
                    return Err("after: not a segment of this listing".into());
                }
                let c = comps[level - 1];
                let kb = k[c.key_start..c.key_end].to_vec();
                // The twins of its key that are left before it, for the numbers of those after.
                let kp = st.key_prefix(&pkey, seg, &kb).map_err(err)?;
                let db = sys.db_at(st.db_ix);
                let mut it = db.iter(at);
                it.seek(&kp).map_err(err)?;
                let mut n = 0;
                while it.valid() && it.key().starts_with(&kp) && it.key() <= k {
                    if !st.split(it.key(), &mut comps) {
                        return Err(st.damaged());
                    }
                    if comps.len() == level {
                        n += 1;
                    }
                    it.next().map_err(err)?;
                }
                match successor(k) {
                    Some(s) => (s, Some((kb, n))),
                    None => return Ok(vec![]),
                }
            }
        };
        if !parent.is_empty() {
            self.not_misplaced(&sys, &st, &pkey, seg, at)?;
        }
        let db = sys.db_at(st.db_ix);
        let mut it = db.iter(at);
        it.seek(&start).map_err(err)?;
        let mut comps = vec![];
        let mut out = vec![];
        while out.len() < limit && it.valid() && it.key().starts_with(&tp) {
            let key = it.key().to_vec();
            if !st.split(&key, &mut comps) {
                return Err(st.damaged());
            }
            if comps.len() < level {
                it.next().map_err(err)?;
                continue;
            }
            let c = comps[level - 1];
            if comps.len() == level {
                let kb = key[c.key_start..c.key_end].to_vec();
                let nth = match &prev {
                    Some((pk, n)) if *pk == kb => n + 1,
                    _ => 1,
                };
                let mut path = parent.to_vec();
                path.push(self.elem(&st, &key, &c, nth));
                out.push(make(&sys, &st, seg, path, it.value(), it.version()));
                prev = Some((kb, nth));
            }
            // Past this node's dependents.
            match successor(&key[..c.end]) {
                Some(s) => it.seek(&s).map_err(err)?,
                None => break,
            }
        }
        Ok(out)
    }

    /// The segments on `path` (at version `at`), from the root down; `None` when there is
    /// no segment at that path.
    pub fn lineage_raw(&self, collection: &str, path: &[PathElem], at: u64) -> Result<Option<Vec<RawNode>>, String> {
        self.lineage_with(collection, path, at, &self.raw())
    }

    /// The stored key of the segment at `path` (at version `at`), for [`After::Key`].
    pub fn node_key(&self, collection: &str, path: &[PathElem], at: u64) -> Result<Option<Vec<u8>>, String> {
        let mut sys = self.sys.lock().unwrap();
        let st = self.store(&mut sys, collection)?;
        Ok(self.resolve(&sys, &st, path, at)?.map(|(k, _)| k))
    }

    /// The segments of type `ty` under `parent` in hierarchic sequence, after `after`, at
    /// most `limit`.
    pub fn children_raw(&self, collection: &str, parent: &[PathElem], ty: &str, at: u64, after: Option<After>, limit: usize) -> Result<Vec<RawNode>, String> {
        self.children_with(collection, parent, ty, at, after, limit, &self.raw())
    }

    /// The segment at `path` and every segment under it, in hierarchic sequence (empty when
    /// there is none); the paths begin with `path` as given.
    pub fn subtree_raw(&self, collection: &str, path: &[PathElem], at: u64) -> Result<Vec<RawNode>, String> {
        let mut sys = self.sys.lock().unwrap();
        let st = self.store(&mut sys, collection)?;
        let Some((k, _)) = self.resolve(&sys, &st, path, at)? else { return Ok(vec![]) };
        let mut out = vec![];
        self.walk_with(&sys, &st, &k, at, &self.raw(), |mut n: RawNode| {
            n.path[..path.len()].clone_from_slice(path);
            out.push(n);
            true
        })?;
        Ok(out)
    }
}

impl OperationalSource for ReplicaSource {
    fn collections(&self) -> Vec<CollectionDesc> {
        let mut sys = self.sys.lock().unwrap();
        let mut out = vec![];
        for d in &self.dbds {
            let Ok(dbd) = sys.need_dbd(d) else { continue };
            let mut types = vec![];
            for (i, s) in dbd.segments.iter().enumerate() {
                let lay = self.layout(&dbd, i);
                let mut fields: Vec<FieldDesc> = lay
                    .fields
                    .iter()
                    .map(|f| FieldDesc {
                        name: f.name.clone(),
                        kind: if f.labels.is_empty() { f.enc.kind() } else { ValueKind::Code },
                        description: f.description.clone(),
                        derived_from: vec![],
                        labels: f.labels.clone(),
                        condition: f.cond.as_ref().map(|c| format!("{} in ({})", c.field, c.values.join(", "))),
                    })
                    .collect();
                for dv in &lay.derived {
                    fields.push(FieldDesc {
                        name: dv.name.clone(),
                        kind: ValueKind::Code,
                        description: Some(format!("meaning of {} (its condition names)", dv.from)),
                        derived_from: vec![dv.from.clone()],
                        labels: vec![],
                        condition: None,
                    });
                }
                let u = self.uses.get(&(d.clone(), s.name.clone())).cloned().unwrap_or_default();
                types.push(TypeDesc {
                    name: s.name.clone(),
                    parent: s.parent.map(|p| dbd.segments[p].name.clone()),
                    description: lay.description.clone(),
                    key: self.key_field(&dbd, i).map(|f| f.name),
                    unique_key: s.unique_key(),
                    fields,
                    read_by: u.read_by,
                    written_by: u.written_by,
                });
            }
            out.push(CollectionDesc { name: d.clone(), description: None, types });
        }
        out
    }

    fn version(&self) -> u64 {
        self.sys.lock().unwrap().last_version()
    }

    fn position(&self) -> u64 {
        let mut sys = self.sys.lock().unwrap();
        self.dbds.iter().filter_map(|d| sys.source_position(d).ok().flatten()).max().unwrap_or(0)
    }

    fn version_at(&self, collection: &str, source_time: u64) -> Result<Option<u64>, String> {
        let mut sys = self.sys.lock().unwrap();
        self.store(&mut sys, collection)?;
        sys.version_at(collection, source_time).map_err(err)
    }

    fn lineage(&self, collection: &str, path: &[PathElem], at: u64) -> Result<Option<Vec<NodeData>>, String> {
        self.lineage_with(collection, path, at, &|s, st, seg, p, v, vts| self.node(s, st, seg, p, v, vts))
    }

    fn children(&self, collection: &str, parent: &[PathElem], ty: &str, at: u64, after: Option<&PathElem>, limit: usize) -> Result<Vec<NodeData>, String> {
        self.children_with(collection, parent, ty, at, after.map(After::Elem), limit, &|s, st, seg, p, v, vts| self.node(s, st, seg, p, v, vts))
    }

    fn record(&self, collection: &str, root: &PathElem, at: u64) -> Result<Vec<NodeData>, String> {
        let mut sys = self.sys.lock().unwrap();
        let st = self.store(&mut sys, collection)?;
        let Some((k, _)) = self.resolve(&sys, &st, std::slice::from_ref(root), at)? else { return Ok(vec![]) };
        let mut out = vec![];
        self.walk(&sys, &st, &k, at, |mut node| {
            node.path[0] = root.clone();
            out.push(node);
            true
        })?;
        Ok(out)
    }

    /// The registry identity of the layout the version at `at` decodes with: the one its
    /// writer recorded, else the node type's default valid then.
    fn layout_id(&self, collection: &str, path: &[PathElem], at: u64) -> Result<Option<String>, String> {
        let mut sys = self.sys.lock().unwrap();
        let st = self.store(&mut sys, collection)?;
        if !st.meta {
            return Ok(None);
        }
        let Some((k, seg)) = self.resolve(&sys, &st, path, at)? else { return Ok(None) };
        let Some((v, vts)) = versioned(sys.db_at(st.db_ix), &k, at)? else { return Ok(None) };
        let n = match st.meta_of(&v).layout {
            0 => match sys.default_in(st.db_ix, &st.dbd.name, &st.dbd.segments[seg].name, vts).map_err(err)? {
                Some(n) => n,
                None => return Ok(None),
            },
            n => n,
        };
        Ok(sys.layout_in(st.db_ix, n, u64::MAX).map_err(err)?.map(|e| e.id()))
    }

    fn changes_since(&self, after: u64) -> Result<Vec<SourceChange>, String> {
        let mut sys = self.sys.lock().unwrap();
        let mut out = vec![];
        for c in sys.applied_changes_since(0).map_err(err)? {
            if !self.dbds.contains(&c.dbd) || c.source_time <= after {
                continue;
            }
            let dbd = sys.need_dbd(&c.dbd).map_err(err)?;
            let Some(seg) = dbd.segment(&c.segment) else { continue };
            let mut path = vec![];
            let mut off = 0;
            for s in dbd.path(seg) {
                let kl = dbd.segments[s].key_len();
                let kb = c.ckey.get(off..off + kl).unwrap_or(&[]);
                off += kl;
                let key = self.key_field(&dbd, s).map(|f| key_text(&f, kb, self.rt));
                path.push(PathElem { ty: dbd.segments[s].name.clone(), key, nth: 1 });
            }
            // A twin without a unique key: the change does not say which one.
            if !dbd.segments[seg].unique_key()
                && let Some(l) = path.last_mut()
            {
                l.nth = 0;
            }
            let op = match c.kind {
                ChangeKind::Insert => ChangeOp::Insert,
                ChangeKind::Replace => ChangeOp::Replace,
                ChangeKind::Delete => ChangeOp::Delete,
            };
            out.push(SourceChange { collection: c.dbd.clone(), path, op, version: c.version, source_time: c.source_time });
        }
        Ok(out)
    }
}

/// The value of a key as of `at` and the version that wrote it.
fn versioned(db: &oliviadb_core::Db, k: &[u8], at: u64) -> Result<Option<(Vec<u8>, u64)>, String> {
    let mut it = db.iter(at);
    it.seek(k).map_err(err)?;
    Ok((it.valid() && it.key() == k).then(|| (it.value().to_vec(), it.version())))
}
