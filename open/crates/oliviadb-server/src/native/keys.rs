// SPDX-License-Identifier: Apache-2.0
//! Paths and stored keys of native nodes.
//!
//! A node's stored key is its aggregate's namespace (`a <tenant> 0x00 <aggregate> 0x00`)
//! and one path-key component per level (`spec/path-keys.md`): the type code, the typed
//! key parts, and for twin types (duplicate keys, or no key) the ordinal. In request paths
//! a level is its key parts separated by commas, each percent-encoded, and for twin types
//! `~<ordinal in hexadecimal>` (stable: the node's identity) or `@<n>` (the n-th twin with
//! that key, from 0, as it is now).

use super::{Agg, Problem};
use oliviadb_core::otx::OTx;
use oliviadb_core::pathkey::{self, Comp};
use oliviadb_core::typedkey::KeyValue;
use oliviadb_core::{Db, Txn};
use oliviadb_schema::codec::{key_from_text, key_json, key_text};
use serde_json::Value;

/// A stored key and value.
pub type Kv = (Vec<u8>, Vec<u8>);
/// Stored keys and values.
pub type Kvs = Vec<Kv>;

/// The most bytes of encoded key parts in one component, and of a whole path key
/// (spec/path-keys.md, format 2, "Decisions", "Length").
pub(crate) const MAX_KEY_PARTS: usize = 4096;
pub(crate) const MAX_PATH_KEY: usize = 8192;
/// The most bytes of a twin ordinal a new twin may get (an eighth of the path key bound, so the
/// keys below the twin keep room; issue 126).
pub(crate) const MAX_ORDINAL: usize = 1024;

/// One resolved level of a node's path.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Step {
    pub ty: usize,
    pub key: Vec<KeyValue>,
    /// Twin types: the ordinal's digits (no terminator).
    pub ord: Option<Vec<u8>>,
}

/// How a request names a twin.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Ord {
    Exact(Vec<u8>),
    Pos(usize),
    /// Not named: an insert adds a new twin; anything else is refused.
    Unnamed,
}

/// One level of a request path; `key: None` is `*` (change-stream patterns).
#[derive(Debug, Clone)]
pub(crate) struct PStep {
    pub ty: usize,
    pub key: Option<Vec<KeyValue>>,
    pub ord: Option<Ord>,
}

pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub(crate) fn inv(m: impl Into<String>) -> Problem {
    Problem::new(422, "invalid-request", m.into())
}

pub(crate) fn internal(m: impl std::fmt::Display) -> Problem {
    Problem::new(500, "internal", m.to_string())
}

pub(crate) fn unpct(s: &str) -> Result<String, Problem> {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
                .ok_or_else(|| Problem::new(400, "invalid-request", format!("bad percent-encoding in {s:?}")))?;
            out.push(h);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| Problem::new(400, "invalid-request", format!("{s:?} is not UTF-8")))
}

/// Percent-encoding of a path component: everything but letters, digits and `-._:`.
pub fn pct_encode(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    pct_encode_into(&mut o, s);
    o
}

/// Appends `s` percent-encoded (every byte but letters, digits and `-._:`).
pub use oliviadb_schema::ordered::pct_encode_into;
/// Reads of the store: a snapshot, or an optimistic transaction (whose reads are
/// recorded for its commit check).
pub trait Src {
    fn get(&mut self, k: &[u8]) -> Result<Option<Vec<u8>>, Problem>;
    /// Whether what `k` holds here is committed: false for a write of a transaction that is
    /// still running, and where the source cannot tell. Nothing learnt from an entry that is not
    /// committed is kept past the request: an aborted transaction gives its layout numbers back.
    fn committed_key(&mut self, _k: &[u8]) -> bool {
        false
    }
    /// Every entry of `[start, end)`.
    fn scan(&mut self, start: &[u8], end: Option<&[u8]>) -> Result<Kvs, Problem>;
    /// The last key of `[lo, hi)`, found backwards from `hi` where the source can (a read of the
    /// tree), else by a scan of the range.
    fn last_key_in(&mut self, lo: &[u8], hi: &[u8]) -> Result<Option<Vec<u8>>, Problem> {
        Ok(self.scan(lo, Some(hi))?.pop().map(|(k, _)| k))
    }
}

pub(crate) struct Snap<'a> {
    pub db: &'a Db,
    pub txn: Txn,
}

impl Src for Snap<'_> {
    fn committed_key(&mut self, _k: &[u8]) -> bool {
        true
    }
    fn get(&mut self, k: &[u8]) -> Result<Option<Vec<u8>>, Problem> {
        self.txn.get(self.db, k).map_err(internal)
    }
    fn last_key_in(&mut self, lo: &[u8], hi: &[u8]) -> Result<Option<Vec<u8>>, Problem> {
        self.txn.last_key_in(self.db, lo, hi).map_err(internal)
    }
    fn scan(&mut self, start: &[u8], end: Option<&[u8]>) -> Result<Kvs, Problem> {
        let mut it = self.txn.iter(self.db);
        it.set_upper_bound(end.map(<[u8]>::to_vec));
        it.seek(start).map_err(internal)?;
        let mut out = vec![];
        while it.valid() && end.is_none_or(|e| it.key() < e) {
            out.push((it.key().to_vec(), it.value().to_vec()));
            it.next().map_err(internal)?;
        }
        Ok(out)
    }
}

impl Snap<'_> {
    /// The entries of `[start, end)` when there are at most `max_n` of them and their keys and
    /// values total at most `max_bytes`; `None` as soon as either is passed, having read no
    /// more than one entry beyond the limit.
    pub(crate) fn scan_budget(&mut self, start: &[u8], end: Option<&[u8]>, max_n: usize, max_bytes: usize) -> Result<Option<Kvs>, Problem> {
        let mut it = self.txn.iter(self.db);
        it.set_upper_bound(end.map(<[u8]>::to_vec));
        it.seek(start).map_err(internal)?;
        let (mut out, mut bytes) = (vec![], 0usize);
        while it.valid() && end.is_none_or(|e| it.key() < e) {
            bytes = bytes.saturating_add(it.key().len() + it.value().len());
            if out.len() >= max_n || bytes > max_bytes {
                return Ok(None);
            }
            out.push((it.key().to_vec(), it.value().to_vec()));
            it.next().map_err(internal)?;
        }
        Ok(Some(out))
    }

    /// At most `n` entries of `[start, end)`.
    pub(crate) fn scan_n(&mut self, start: &[u8], end: Option<&[u8]>, n: usize) -> Result<Kvs, Problem> {
        let mut it = self.txn.iter(self.db);
        it.set_upper_bound(end.map(<[u8]>::to_vec));
        it.seek(start).map_err(internal)?;
        let mut out = vec![];
        while out.len() < n && it.valid() && end.is_none_or(|e| it.key() < e) {
            out.push((it.key().to_vec(), it.value().to_vec()));
            it.next().map_err(internal)?;
        }
        Ok(out)
    }
}

/// Latest external read or single-tree snapshot. A materialized cursor does not borrow
/// the source, so decoding values can still fetch layouts from the same view.
pub(crate) enum ReadView<'a> {
    Tree(Snap<'a>),
    External(&'a mut dyn Src),
}

/// A source that reads committed data only: a store's read, or a snapshot, as against a
/// running transaction.
pub(crate) struct Committed<'a>(pub &'a mut dyn Src);

impl Src for Committed<'_> {
    fn committed_key(&mut self, _k: &[u8]) -> bool {
        true
    }
    fn get(&mut self, k: &[u8]) -> Result<Option<Vec<u8>>, Problem> {
        self.0.get(k)
    }
    fn scan(&mut self, start: &[u8], end: Option<&[u8]>) -> Result<Kvs, Problem> {
        self.0.scan(start, end)
    }
    fn last_key_in(&mut self, lo: &[u8], hi: &[u8]) -> Result<Option<Vec<u8>>, Problem> {
        self.0.last_key_in(lo, hi)
    }
}

impl Src for ReadView<'_> {
    fn committed_key(&mut self, k: &[u8]) -> bool {
        match self {
            Self::Tree(_) => true,
            // A running transaction is read this way too.
            Self::External(src) => src.committed_key(k),
        }
    }

    fn get(&mut self, k: &[u8]) -> Result<Option<Vec<u8>>, Problem> {
        match self {
            Self::Tree(tree) => tree.get(k),
            Self::External(src) => src.get(k),
        }
    }

    fn scan(&mut self, start: &[u8], end: Option<&[u8]>) -> Result<Kvs, Problem> {
        match self {
            Self::Tree(tree) => tree.scan(start, end),
            Self::External(src) => src.scan(start, end),
        }
    }

    fn last_key_in(&mut self, lo: &[u8], hi: &[u8]) -> Result<Option<Vec<u8>>, Problem> {
        match self {
            Self::Tree(tree) => tree.last_key_in(lo, hi),
            Self::External(src) => src.last_key_in(lo, hi),
        }
    }
}

pub(crate) enum Cursor<'a> {
    Tree(Box<oliviadb_core::db::DbIter<'a>>),
    Rows { rows: Kvs, pos: usize },
}

impl<'a> ReadView<'a> {
    pub fn cursor(&mut self, start: &[u8], end: Option<Vec<u8>>) -> Result<Cursor<'a>, Problem> {
        let mut cursor = match self {
            Self::Tree(Snap { db, txn }) => {
                let mut it = db.iter(txn.read_ts);
                it.set_upper_bound(end);
                Cursor::Tree(Box::new(it))
            }
            Self::External(src) => {
                Cursor::Rows { rows: if end.as_deref().is_some_and(|hi| start >= hi) { Vec::new() } else { src.scan(start, end.as_deref())? }, pos: 0 }
            }
        };
        cursor.seek(start)?;
        Ok(cursor)
    }
}

impl Cursor<'_> {
    fn current(&self) -> Option<(&[u8], &[u8])> {
        match self {
            Self::Tree(it) => it.valid().then(|| (it.key(), it.value())),
            Self::Rows { rows, pos } => rows.get(*pos).map(|(k, v)| (k.as_slice(), v.as_slice())),
        }
    }

    pub fn valid(&self) -> bool {
        self.current().is_some()
    }
    pub fn key(&self) -> &[u8] {
        self.current().expect("valid cursor").0
    }
    pub fn value(&self) -> &[u8] {
        self.current().expect("valid cursor").1
    }
    pub fn seek(&mut self, key: &[u8]) -> Result<(), Problem> {
        match self {
            Self::Tree(it) => it.seek(key).map_err(internal),
            Self::Rows { rows, pos } => {
                *pos = rows.partition_point(|(k, _)| k.as_slice() < key);
                Ok(())
            }
        }
    }
    pub fn advance(&mut self) -> Result<(), Problem> {
        match self {
            Self::Tree(it) => it.next().map_err(internal),
            Self::Rows { pos, .. } => {
                *pos += 1;
                Ok(())
            }
        }
    }
}

impl Src for OTx<'_> {
    fn committed_key(&mut self, k: &[u8]) -> bool {
        matches!(OTx::committed(self, k, Some(&[k, &[0]].concat()), 1), Ok(Some(found)) if !found.is_empty())
    }
    fn get(&mut self, k: &[u8]) -> Result<Option<Vec<u8>>, Problem> {
        OTx::get(self, k).map_err(internal)
    }
    fn scan(&mut self, start: &[u8], end: Option<&[u8]>) -> Result<Kvs, Problem> {
        OTx::scan(self, start, end, usize::MAX).map_err(internal)
    }
}

impl Agg {
    pub(crate) fn ns(&self, tenant: &str) -> Vec<u8> {
        [super::NATIVE, tenant.as_bytes(), &[0], self.name.as_bytes(), &[0]].concat()
    }

    pub(crate) fn twin(&self, ty: usize) -> bool {
        self.core.types[ty].ordinal
    }

    /// Code and key parts of a level, without the ordinal.
    fn push_head(&self, out: &mut Vec<u8>, ty: usize, key: &[KeyValue]) -> Result<(), Problem> {
        let t = &self.core.types[ty];
        out.extend_from_slice(&t.code.to_be_bytes());
        if key.len() > t.parts.len() {
            return Err(inv(format!("{}: too many key parts", t.name)));
        }
        let at = out.len();
        for (p, v) in t.parts.iter().zip(key) {
            oliviadb_core::typedkey::encode(out, p, v).map_err(|e| inv(e.to_string()))?;
        }
        if out.len() - at > MAX_KEY_PARTS {
            return Err(inv(format!(
                "{}: the key is {} bytes encoded, at most {MAX_KEY_PARTS} (spec/path-keys.md, format 2, \"Length\")",
                t.name,
                out.len() - at
            )));
        }
        Ok(())
    }

    /// The stored key of a node.
    pub(crate) fn key(&self, tenant: &str, steps: &[Step]) -> Result<Vec<u8>, Problem> {
        let mut k = self.ns(tenant);
        for s in steps {
            if s.key.len() != self.core.types[s.ty].parts.len() {
                return Err(inv(format!("{}: every key part is needed", self.types[s.ty].name)));
            }
            self.push_head(&mut k, s.ty, &s.key)?;
            if self.twin(s.ty) {
                let o = s.ord.as_ref().ok_or_else(|| inv(format!("{}: name the twin (~ordinal or @position)", self.types[s.ty].name)))?;
                if o.is_empty() || o.contains(&0) {
                    return Err(inv("a bad ordinal"));
                }
                k.extend_from_slice(o);
                k.push(0);
            }
        }
        if k.len() > MAX_PATH_KEY {
            return Err(inv(format!("the path key is {} bytes, at most {MAX_PATH_KEY} (spec/path-keys.md, format 2, \"Length\")", k.len())));
        }
        Ok(k)
    }

    /// Where the nodes of type `ty` under `parent` (with the key parts `key`, a prefix)
    /// start: the parent's key, the code, the key parts.
    pub(crate) fn level_prefix(&self, tenant: &str, parent: &[Step], ty: usize, key: &[KeyValue]) -> Result<Vec<u8>, Problem> {
        let mut k = if parent.is_empty() { self.ns(tenant) } else { self.key(tenant, parent)? };
        self.push_head(&mut k, ty, key)?;
        Ok(k)
    }

    /// The steps of a stored key (after the namespace).
    pub(crate) fn steps_of(&self, body: &[u8]) -> Result<Vec<Step>, Problem> {
        let mut comps: Vec<Comp> = vec![];
        pathkey::split(&self.core, body, &mut comps).map_err(internal)?;
        comps.iter().map(|c| self.step_at(body, c)).collect()
    }

    fn step_at(&self, body: &[u8], c: &Comp) -> Result<Step, Problem> {
        let t = &self.core.types[c.ty];
        let key = if t.parts.is_empty() { vec![] } else { pathkey::typed_key(&self.core, body, c).map_err(internal)? };
        let ord = t.ordinal.then(|| body[c.key_end..c.end - 1].to_vec());
        Ok(Step { ty: c.ty, key, ord })
    }

    /// The last level of a stored key (after the namespace) whose first `at` bytes are the
    /// key of its parent, a node of type `parent` (`None`: the key is a root's): readers of
    /// a parent's children decode only that level, not the whole path again.
    pub(crate) fn child_step(&self, body: &[u8], at: usize, parent: Option<usize>) -> Result<Step, Problem> {
        let c = pathkey::comp_at(&self.core, body, at, parent).map_err(internal)?;
        if c.end != body.len() {
            return Err(internal("a listed key is not a child of its parent"));
        }
        self.step_at(body, &c)
    }

    /// [`Agg::child_step`] without its key values (the type only): what a listing written in
    /// row form needs for each child (rows carry the key's bytes); the key values are
    /// decoded for the last child only, for `next`.
    pub(crate) fn child_type(&self, body: &[u8], at: usize, parent: Option<usize>) -> Result<Step, Problem> {
        let c = pathkey::comp_at(&self.core, body, at, parent).map_err(internal)?;
        if c.end != body.len() {
            return Err(internal("a listed key is not a child of its parent"));
        }
        Ok(Step { ty: c.ty, key: vec![], ord: None })
    }

    /// The path text of a child: its parent's path text (`None`: the child is a root)
    /// and the child's level, as [`Agg::path_text`] writes it.
    pub(crate) fn child_path(&self, parent: Option<&str>, s: &Step) -> String {
        let mut t = String::with_capacity(parent.map_or(self.name.len(), str::len) + 48);
        match parent {
            None => t.push_str(&self.name),
            Some(p) => {
                t.push_str(p);
                t.push('/');
                t.push_str(&self.types[s.ty].name);
            }
        }
        t.push('/');
        self.push_seg(&mut t, s);
        t
    }

    /// The depth of a stored key (after the namespace).
    pub(crate) fn depth(&self, body: &[u8]) -> Result<usize, Problem> {
        let mut comps: Vec<Comp> = vec![];
        pathkey::split(&self.core, body, &mut comps).map_err(internal)?;
        Ok(comps.len())
    }

    /// A level as a request path shows it.
    pub(crate) fn seg_text(&self, s: &Step) -> String {
        let mut t = String::new();
        self.push_seg(&mut t, s);
        t
    }

    /// Appends a level as a request path shows it (one string for a whole path: a path is
    /// written for every node read).
    fn push_seg(&self, t: &mut String, s: &Step) {
        let ty = &self.types[s.ty];
        for (i, (p, v)) in ty.key.iter().zip(&s.key).enumerate() {
            if i > 0 {
                t.push(',');
            }
            pct_encode_into(t, &key_text(&p.ty, v));
        }
        if let Some(o) = &s.ord {
            t.push('~');
            t.push_str(&hex(o));
        }
    }

    /// One key part of a level as a path shows it (percent-encoded): the text of a reference that
    /// is a key part (spec/schema.md 4.15).
    pub(crate) fn key_part_text(&self, s: &Step, i: usize) -> String {
        let mut t = String::new();
        pct_encode_into(&mut t, &key_text(&self.types[s.ty].key[i].ty, &s.key[i]));
        t
    }

    /// A node's path in the request form (`Customer/C1/Account/A1`).
    pub(crate) fn path_text(&self, steps: &[Step]) -> String {
        let mut s = String::with_capacity(self.name.len() + 24 * steps.len());
        s.push_str(&self.name);
        for (i, st) in steps.iter().enumerate() {
            if i > 0 {
                s.push('/');
                s.push_str(&self.types[st.ty].name);
            }
            s.push('/');
            self.push_seg(&mut s, st);
        }
        s
    }

    /// The path as access profiles check it: `Agg/Root=<key>/Type=<key>[/Type]`.
    /// A key is written as `seg_text` writes it, already percent-encoded: encoding it again
    /// would print `**` as `%252A%252A` in a refusal (issue 130).
    pub(crate) fn guard_path(&self, steps: &[PStep], list: Option<usize>) -> String {
        let mut s = self.name.clone();
        for st in steps {
            let ty = &self.types[st.ty];
            let k = match &st.key {
                None => "*".to_string(),
                Some(k) => self.seg_text(&Step { ty: st.ty, key: k.clone(), ord: None }),
            };
            s.push_str(&format!("/{}={}", pct_encode(&ty.name), if k.is_empty() { "_".into() } else { k }));
        }
        if let Some(t) = list {
            s.push_str(&format!("/{}", pct_encode(&self.types[t].name)));
        }
        s
    }

    /// The path a profile's grants are checked against, of a stored node (its steps).
    pub(crate) fn guard_path_of(&self, steps: &[Step]) -> String {
        let mut s = self.name.clone();
        for st in steps {
            let k = self.seg_text(&Step { ty: st.ty, key: st.key.clone(), ord: None });
            s.push_str(&format!("/{}={}", pct_encode(&self.types[st.ty].name), if k.is_empty() { "_".into() } else { k }));
        }
        s
    }

    pub(crate) fn key_obj(&self, s: &Step) -> Value {
        let ty = &self.types[s.ty];
        let mut o: serde_json::Map<String, Value> = ty.key.iter().zip(&s.key).map(|(p, v)| (p.name.clone(), super::sv(&key_json(&p.ty, v)))).collect();
        if let Some(ord) = &s.ord {
            o.insert("~".into(), Value::String(hex(ord)));
        }
        Value::Object(o)
    }

    /// [`Agg::key_obj`], written (keys in sorted order, as its map has them).
    pub(crate) fn write_key_obj(&self, out: &mut Vec<u8>, s: &Step) {
        let ty = &self.types[s.ty];
        let mut m: std::collections::BTreeMap<&str, Result<oliviadb_core::json::Json, String>> =
            ty.key.iter().zip(&s.key).map(|(p, v)| (p.name.as_str(), Ok(key_json(&p.ty, v)))).collect();
        if let Some(ord) = &s.ord {
            m.insert("~", Err(hex(ord)));
        }
        out.push(b'{');
        for (i, (k, v)) in m.into_iter().enumerate() {
            if i > 0 {
                out.push(b',');
            }
            super::write_str(out, k);
            out.push(b':');
            match v {
                Ok(j) => super::write_sv(out, &j),
                Err(h) => super::write_str(out, &h),
            }
        }
        out.push(b'}');
    }

    /// One level of a request path for type `ty` (raw, percent-encoded).
    pub(crate) fn parse_seg(&self, ty: usize, raw: &str, wild: bool) -> Result<PStep, Problem> {
        if wild && raw == "*" {
            return Ok(PStep { ty, key: None, ord: None });
        }
        let t = &self.types[ty];
        let (keytext, ord) = if self.twin(ty) {
            match raw.rfind(['~', '@']) {
                Some(i) if raw.as_bytes()[i] == b'~' => {
                    let o = oliviadb_schema::codec::unhex(&raw[i + 1..]).map_err(inv)?;
                    if o.is_empty() || o.contains(&0) {
                        return Err(inv(format!("{raw:?}: a bad ordinal")));
                    }
                    (&raw[..i], Some(Ord::Exact(o)))
                }
                Some(i) => (&raw[..i], Some(Ord::Pos(raw[i + 1..].parse().map_err(|_| inv(format!("{raw:?}: @ and a position")))?))),
                None => (raw, Some(Ord::Unnamed)),
            }
        } else {
            (raw, None)
        };
        let key = if t.key.is_empty() {
            if !keytext.is_empty() {
                return Err(inv(format!("{} has no key: name a node by ~ordinal or @position", t.name)));
            }
            vec![]
        } else {
            let parts: Vec<&str> = keytext.split(',').collect();
            if parts.len() != t.key.len() {
                return Err(inv(format!(
                    "{}: a key of {} part(s) ({}), {} given",
                    t.name,
                    t.key.len(),
                    t.key.iter().map(|k| k.name.as_str()).collect::<Vec<_>>().join(", "),
                    parts.len()
                )));
            }
            let mut kv = vec![];
            for (part, text) in t.key.iter().zip(parts) {
                kv.push(key_from_text(&part.ty, &unpct(text)?).map_err(|e| inv(format!("{}.{}: {e}", t.name, part.name)))?);
            }
            kv
        };
        Ok(PStep { ty, key: Some(key), ord })
    }

    /// A request path after the aggregate (raw segments): its levels, and the type it
    /// lists when it ends with a type.
    pub(crate) fn parse_rest(&self, segs: &[&str], wild: bool) -> Result<(Vec<PStep>, Option<usize>), Problem> {
        let mut steps: Vec<PStep> = vec![];
        let mut ty = 0usize;
        let mut list = Some(0);
        let mut i = 0;
        while i < segs.len() {
            if i > 0 {
                let name = unpct(segs[i])?;
                let parent = steps.last().map(|s| s.ty).unwrap_or(0);
                ty = *self.types[parent]
                    .children
                    .iter()
                    .find(|c| self.types[**c].name == name)
                    .ok_or_else(|| inv(format!("{} has no child type {name}", self.types[parent].name)))?;
                list = Some(ty);
                i += 1;
                if i == segs.len() {
                    break;
                }
            }
            steps.push(self.parse_seg(ty, segs[i], wild)?);
            list = None;
            i += 1;
        }
        Ok((steps, list))
    }

    /// The twins with one key under a parent, in order: (stored key, value).
    pub(crate) fn twins(&self, src: &mut dyn Src, tenant: &str, parent: &[Step], ty: usize, key: &[KeyValue]) -> Result<Kvs, Problem> {
        let p = self.level_prefix(tenant, parent, ty, key)?;
        let end = pathkey::prefix_successor(&p);
        let ns = self.ns(tenant).len();
        let level = parent.len() + 1;
        let mut out = vec![];
        for (k, v) in src.scan(&p, end.as_deref())? {
            if self.depth(&k[ns..])? == level {
                out.push((k, v));
            }
        }
        Ok(out)
    }

    /// Resolve a parsed path to steps (positions to ordinals). `new_last`: the last level
    /// may leave its twin unnamed (an insert).
    pub(crate) fn resolve(&self, src: &mut dyn Src, tenant: &str, steps: &[PStep], new_last: bool) -> Result<(Vec<Step>, bool), Problem> {
        let mut out: Vec<Step> = vec![];
        let mut unnamed = false;
        for (i, p) in steps.iter().enumerate() {
            let key = p.key.clone().ok_or_else(|| inv("* is not a key here"))?;
            let ord = match &p.ord {
                None => None,
                Some(Ord::Exact(o)) => Some(o.clone()),
                Some(Ord::Pos(n)) => {
                    let tw = self.twins(src, tenant, &out, p.ty, &key)?;
                    let (k, _) = tw.get(*n).ok_or_else(|| Problem::new(404, "not-found", format!("{}: no twin at position {n}", self.types[p.ty].name)))?;
                    let ns = self.ns(tenant).len();
                    self.steps_of(&k[ns..])?.pop().unwrap().ord
                }
                Some(Ord::Unnamed) if new_last && i + 1 == steps.len() => {
                    unnamed = true;
                    None
                }
                Some(Ord::Unnamed) => return Err(inv(format!("{}: name the twin (~ordinal or @position)", self.types[p.ty].name))),
            };
            out.push(Step { ty: p.ty, key, ord });
        }
        Ok((out, unnamed))
    }
}

/// The length of the last level's component of a node's stored key (`steps` its path).
pub(crate) fn own_len(agg: &Agg, tenant: &str, steps: &[Step]) -> Result<usize, Problem> {
    let parent = if steps.len() > 1 { agg.key(tenant, &steps[..steps.len() - 1])?.len() } else { agg.ns(tenant).len() };
    Ok(agg.key(tenant, steps)?.len() - parent)
}

/// The children of one level in key order, each subtree skipped: (key, value) from the
/// level's prefix, after the child whose key is `after`, at most `limit`. `leaf`: the
/// children's type has no child types, so a child has no subtree to skip.
///
/// See also [`listing_entries`], which reads a type's listing index instead.
#[allow(clippy::too_many_arguments)]
pub(crate) fn children(
    src: &mut ReadView<'_>,
    agg: &Agg,
    ns_len: usize,
    base: &[u8],
    end: Option<&[u8]>,
    level: usize,
    after: Option<&[u8]>,
    from: Option<&[u8]>,
    limit: usize,
    leaf: bool,
) -> Result<Kvs, Problem> {
    // The level's range only (and before `end`): sources with nothing in it leave the merge.
    let upper = match (pathkey::prefix_successor(base), end) {
        (Some(u), Some(e)) => Some(u.min(e.to_vec())),
        (u, e) => u.or(e.map(<[u8]>::to_vec)),
    };
    let stop = upper.clone();
    let start = match after {
        Some(a) => match pathkey::prefix_successor(a) {
            Some(s) => s,
            None => return Ok(vec![]),
        },
        None => base.to_vec(),
    };
    // `from` (inclusive): nothing sorting before it.
    let start = match from {
        Some(f) if f > start.as_slice() => f.to_vec(),
        _ => start,
    };
    let mut it = src.cursor(&start, upper)?;
    let mut out: Kvs = vec![];
    let mut comps: Vec<pathkey::Comp> = vec![];
    while it.valid() && it.key().starts_with(base) && stop.as_deref().is_none_or(|u| it.key() < u) && out.len() < limit {
        comps.clear();
        pathkey::split(&agg.core, &it.key()[ns_len..], &mut comps).map_err(internal)?;
        if comps.len() == level {
            out.push((it.key().to_vec(), it.value().to_vec()));
            if leaf {
                // No subtree: the next key is the next child (or past the level). A step
                // is much cheaper than a seek, which searches every table's index again.
                it.advance()?;
            } else {
                // Skip the child's subtree (the keys that start with its key) with one seek:
                // subtrees of types with child types are usually long (a customer's is
                // about 200 entries in the benchmark), and stepping over them costs more.
                match pathkey::prefix_successor(&out.last().unwrap().0) {
                    Some(s) => it.seek(&s)?,
                    None => break,
                }
            }
        } else {
            it.advance()?;
        }
    }
    Ok(out)
}

/// [`children`] backwards: the children of one level in reverse key order, from the end of the
/// level (or of `end`) or from the child whose key is `before` (exclusive), at most `limit`. Each
/// step finds the last key below the bound and cuts it to the child's level, so the work is the
/// children returned (and their deleted neighbours), not the level.
#[allow(clippy::too_many_arguments)]
pub(crate) fn children_rev(
    src: &mut ReadView<'_>,
    agg: &Agg,
    ns_len: usize,
    base: &[u8],
    end: Option<&[u8]>,
    level: usize,
    before: Option<&[u8]>,
    from: Option<&[u8]>,
    limit: usize,
) -> Result<Kvs, Problem> {
    let lo = match from {
        Some(f) if f > base => f.to_vec(),
        _ => base.to_vec(),
    };
    let bounds = [pathkey::prefix_successor(base), end.map(<[u8]>::to_vec), before.map(<[u8]>::to_vec)];
    let Some(mut hi) = bounds.into_iter().flatten().min() else { return Ok(vec![]) };
    let mut out: Kvs = vec![];
    let mut comps: Vec<pathkey::Comp> = vec![];
    while out.len() < limit {
        let Some(k) = src.last_key_in(&lo, &hi)? else { break };
        comps.clear();
        pathkey::split(&agg.core, &k[ns_len..], &mut comps).map_err(internal)?;
        let Some(c) = comps.get(level.wrapping_sub(1)) else { return Err(internal("a listed key is above its level")) };
        let child = k[..ns_len + c.end].to_vec();
        if let Some(v) = src.get(&child)? {
            out.push((child.clone(), v));
        }
        hi = child;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The byte writer encodes as `format!("%{c:02X}")` did, every byte value.
    #[test]
    fn pct_encode_as_formatted() {
        let all: Vec<u8> = (0..=255u8).collect();
        let s = String::from_utf8_lossy(&all).into_owned() + "Ab9-._:/,~ é€";
        let old: String =
            s.bytes().map(|c| if c.is_ascii_alphanumeric() || b"-._:".contains(&c) { (c as char).to_string() } else { format!("%{c:02X}") }).collect();
        assert_eq!(pct_encode(&s), old);
    }
}

#[cfg(test)]
mod bound_tests {
    use crate::auth::AuthConfig;
    use crate::{AccessProfiles, App, MemoryOnly};
    use oliviadb_mcp::{Core, Identity, Profile};
    use oliviadb_memory::{Config, Memory};
    use std::collections::{BTreeMap, HashMap};
    use std::sync::Arc;

    /// Keys longer than spec/path-keys.md's bounds are refused, with the bound named, and
    /// nothing is written; a key at the bound is accepted.
    #[test]
    fn keys_beyond_the_length_bounds_are_refused() {
        let schema = r#"schema b version 1
aggregate Big {
  key id: string(9000)
  child Sub [s: string(5000)] unique { 1 v: int16 }
}
profile b for service "svc" {
  get Big/{id}/**
  insert Big
  insert Big/{id}/Sub
}
"#;
        let d = std::env::temp_dir().join(format!("oliviadb-keybound-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-6"))).unwrap());
        let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap())
            .with_native_data()
            .unwrap();
        let caller = crate::auth::Caller {
            key_id: None,
            identity: Identity { tenant: "t".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
            user: None,
            attrs: HashMap::new(),
            method: "api-key",
        };
        let q = BTreeMap::new();
        let post = |p: &str| crate::native::handle(&app, &caller, "POST", p, &q, br#"{"fields": {}}"#).unwrap();
        // A string part is its bytes and a two-byte terminator (format 2, "Part encodings").
        let ok = "a".repeat(super::MAX_KEY_PARTS - 2);
        assert_eq!(post(&format!("/v1/aggregates/Big/{ok}")).unwrap().0, 201);
        let long = "a".repeat(super::MAX_KEY_PARTS - 1);
        let e = post(&format!("/v1/aggregates/Big/{long}")).unwrap_err();
        assert!(e.status == 422 && e.detail.contains("at most 4096"), "{e:?}");
        assert_eq!(crate::native::handle(&app, &caller, "GET", &format!("/v1/aggregates/Big/{ok}"), &q, b"").unwrap().unwrap().0, 200);
        // Two components within their bound each, the path beyond 8192 bytes.
        let sub = "b".repeat(super::MAX_KEY_PARTS - 2);
        let e =
            crate::native::handle(&app, &caller, "POST", &format!("/v1/aggregates/Big/{ok}/Sub/{sub}"), &q, br#"{"fields": {"v": 1}}"#).unwrap().unwrap_err();
        assert!(e.status == 422 && e.detail.contains("at most 8192"), "{e:?}");
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// A page of a listing read from the type's listing index (spec/schema.md 4.8): entries under
/// `lp` (the type's listing prefix) in the range of the nodes of `base`, before `end`, after
/// `after` (node keys, the aggregate's namespace `ns` bytes long), at most `limit`; each as
/// (the node's key, the entry's value).
#[allow(clippy::too_many_arguments)]
pub(crate) fn listing_entries(
    src: &mut ReadView<'_>,
    lp: &[u8],
    ns: usize,
    base: &[u8],
    end: Option<&[u8]>,
    after: Option<&[u8]>,
    from: Option<&[u8]>,
    limit: usize,
) -> Result<Kvs, Problem> {
    let eb = [lp, &base[ns..]].concat();
    let upper = match (pathkey::prefix_successor(&eb), end.map(|e| [lp, &e[ns..]].concat())) {
        (Some(u), Some(e)) => Some(u.min(e)),
        (u, e) => u.or(e),
    };
    let start = match after {
        // An entry is no prefix of another of its type: past the one of `after`.
        Some(a) => match pathkey::prefix_successor(&[lp, &a[ns..]].concat()) {
            Some(s) => s,
            None => return Ok(vec![]),
        },
        None => eb.clone(),
    };
    let start = match from.map(|f| [lp, &f[ns..]].concat()) {
        Some(f) if f > start => f,
        _ => start,
    };
    let mut it = src.cursor(&start, upper.clone())?;
    let mut out: Kvs = vec![];
    while it.valid() && it.key().starts_with(&eb) && upper.as_deref().is_none_or(|u| it.key() < u) && out.len() < limit {
        out.push(([&base[..ns], &it.key()[lp.len()..]].concat(), it.value().to_vec()));
        it.advance()?;
    }
    Ok(out)
}
