// SPDX-License-Identifier: Apache-2.0
//! Layer 1 for agents: operational data (a system of record, typically a read-only replica
//! kept current from the source's change stream) read through an agent view.
//!
//! An [`OperationalSource`] exposes collections of hierarchical records: node types with
//! a parent, a key field and typed fields, nodes addressed by a path of (type, key,
//! occurrence), the record under a root, reads at a version, and the changes it applied.
//! An [`AgentView`] puts an agent policy on it, one [`Policy`] per collection, the same
//! model as for memory:
//!
//! * row predicates over the fields of a node and its ancestors (`TYPE.FIELD`), with the
//!   acting user's attributes substituted; a collection without a predicate is refused
//!   unless the policy grants all records;
//! * visibility: a type is visible when the policy names it (`TYPE`), a field when it
//!   names `TYPE.FIELD`; a derived field only when every field it is derived from is;
//! * masks on field values; a derived field of a masked field is redacted; a node whose key
//!   field is masked or not visible is addressed by an opaque sealed name, and its raw key
//!   is refused as an address (no existence test on hidden values);
//! * the personal-data class: text fields pass through the masker.
//!
//! Everything derived goes through the same rendering: the search index is built from
//! rendered nodes only (a masked value is never indexed, a record outside the predicate
//! is never indexed), watch events are reported only when what the agent sees changed,
//! and page cursors are sealed (no count of hidden records leaks).

use crate::crypto::{b64url, open_raw, random, seal_det, seal_raw, unb64url};
use crate::policy::{MaskHow, Policy, mask_value};
use crate::text::{ApproxTokens, Bm25, TextMasker, TokenCounter, apply_mask};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ValueKind {
    Text,
    Number,
    /// A code with a closed set of values (often with labels).
    Code,
    Bytes,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FieldDesc {
    pub name: String,
    pub kind: ValueKind,
    pub description: Option<String>,
    /// Fields of the same type this one is computed from: its value tells something about
    /// theirs, so it is shown only when they are, and redacted when one is masked.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub derived_from: Vec<String>,
    /// Known values and their meaning.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<(String, String)>,
    /// When the field applies (one variant of a record layout), as text.
    pub condition: Option<String>,
}

impl FieldDesc {
    pub fn plain(name: &str, kind: ValueKind) -> FieldDesc {
        FieldDesc { name: name.into(), kind, description: None, derived_from: vec![], labels: vec![], condition: None }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TypeDesc {
    pub name: String,
    pub parent: Option<String>,
    pub description: Option<String>,
    /// The field that addresses a node among its siblings.
    pub key: Option<String>,
    pub unique_key: bool,
    pub fields: Vec<FieldDesc>,
    /// Programs known to read or to change nodes of this type (from code analysis).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub read_by: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub written_by: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CollectionDesc {
    pub name: String,
    pub description: Option<String>,
    pub types: Vec<TypeDesc>,
}

impl CollectionDesc {
    pub fn ty(&self, name: &str) -> Option<&TypeDesc> {
        self.types.iter().find(|t| t.name == name)
    }
}

/// One step of a path: the node type, its key as text (none for unkeyed types) and the
/// occurrence among siblings of that type with that key (1-based; 0 in a change: an
/// occurrence the source cannot tell apart from its twins).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PathElem {
    pub ty: String,
    pub key: Option<String>,
    pub nth: u32,
}

impl PathElem {
    pub fn new(ty: &str, key: Option<&str>) -> PathElem {
        PathElem { ty: ty.into(), key: key.map(String::from), nth: 1 }
    }
}

/// A node as the source has it: its path (root first) and its decoded fields (raw values,
/// every field the source can decode; the view decides what is shown).
#[derive(Debug, Clone, PartialEq)]
pub struct NodeData {
    pub path: Vec<PathElem>,
    pub fields: Vec<(String, String)>,
}

impl NodeData {
    pub fn ty(&self) -> &str {
        &self.path.last().expect("a node has a path").ty
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ChangeOp {
    Insert,
    Replace,
    Delete,
}

/// A change the source applied.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceChange {
    pub collection: String,
    pub path: Vec<PathElem>,
    pub op: ChangeOp,
    /// The version that holds the change (the state before it is at `version - 1`).
    pub version: u64,
    /// The time of the change at the original source.
    pub source_time: u64,
}

/// Operational data an agent view reads.
pub trait OperationalSource: Send + Sync {
    fn collections(&self) -> Vec<CollectionDesc>;
    /// The newest version (node-local: reads at it see everything applied).
    fn version(&self) -> u64;
    /// The source time of the newest change applied: the position cursors are kept in,
    /// the same on every copy of the source, so they survive a failover.
    fn position(&self) -> u64;
    /// The version holding the collection as it was at a source time.
    fn version_at(&self, collection: &str, source_time: u64) -> Result<Option<u64>, String>;
    /// The node at `path` and its ancestors, root first.
    fn lineage(&self, collection: &str, path: &[PathElem], at: u64) -> Result<Option<Vec<NodeData>>, String>;
    /// Nodes of type `ty` directly under `parent` (roots when empty) in order, after the
    /// sibling `after` (from the first when `None`), at most `limit`.
    fn children(&self, collection: &str, parent: &[PathElem], ty: &str, at: u64, after: Option<&PathElem>, limit: usize) -> Result<Vec<NodeData>, String>;
    /// The record under a root: the root and all its dependents in hierarchic order.
    fn record(&self, collection: &str, root: &PathElem, at: u64) -> Result<Vec<NodeData>, String>;
    /// Changes with a source time after `after`, oldest first.
    fn changes_since(&self, after: u64) -> Result<Vec<SourceChange>, String>;
    /// The identity of the layout the node at `path` as of version `at` was decoded with
    /// (its writer's, or the default valid then): `sha256:<hex>` of the layout registry,
    /// `None` when the source records none.
    fn layout_id(&self, _collection: &str, _path: &[PathElem], _at: u64) -> Result<Option<String>, String> {
        Ok(None)
    }
}

/// A node as an agent sees it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ShownNode {
    pub path: String,
    #[serde(rename = "type")]
    pub ty: String,
    pub fields: BTreeMap<String, String>,
}

/// A change as an agent sees it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DataEvent {
    pub path: String,
    pub op: ChangeOp,
    pub version: u64,
    pub source_time: u64,
}

/// A change as a change-stream (CDC) consumer receives it: the node before and after
/// as the agent sees it (decoded by each version's writer layout, masked by its policy),
/// with an idempotency key and the stream position after it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChangeRecord {
    /// The same for the same change on every copy of the source (a consumer that sees a
    /// record twice, after a retry or a failover, drops the second).
    pub key: String,
    /// Resume after this record from here (on any copy of the source).
    pub position: String,
    pub collection: String,
    pub path: String,
    #[serde(rename = "type")]
    pub ty: String,
    pub op: ChangeOp,
    /// A decimal string in JSON, as every version of the API (the OpenAPI document types it so).
    #[serde(serialize_with = "version_text")]
    pub version: u64,
    pub source_time: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<BTreeMap<String, String>>,
    /// The layout the version shown last (after, or before for a delete) was decoded
    /// with.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout: Option<String>,
    /// A twin the source cannot name (no unique key): the change is reported at the
    /// listing path, without the node's fields.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub occurrence_unknown: bool,
}

fn version_text<S: serde::Serializer>(v: &u64, s: S) -> Result<S::Ok, S::Error> {
    s.collect_str(v)
}

/// A change-stream position: the changes up to the `n`-th (counted from 0) of those
/// with source time `t` are delivered; `n == u32::MAX`: all of time `t`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CdcPos {
    t: u64,
    n: u32,
}

/// A search hit of [`AgentView::recall`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DataItem {
    #[serde(rename = "ref")]
    pub r#ref: String,
    pub path: String,
    pub tokens: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DataPack {
    pub text: String,
    pub tokens: usize,
    pub items: Vec<DataItem>,
}

struct Doc {
    collection: String,
    line: String,
    path: String,
}

#[derive(Default)]
struct SearchIndex {
    built: bool,
    version: u64,
    bm25: Bm25,
    docs: HashMap<u64, Doc>,
    by_root: HashMap<(String, PathElem), Vec<u64>>,
    /// Source position the index has followed to.
    position: u64,
    next: u64,
}

/// Names that cannot be collections (the memory paths and the catalog).
pub const RESERVED: [&str; 4] = ["ENTITY", "PRINCIPAL", "watch", "CATALOG"];

const NOT_FOUND: &str = "not found";

pub struct AgentView {
    src: Arc<dyn OperationalSource>,
    policies: HashMap<String, Policy>,
    user: HashMap<String, String>,
    key: [u8; 32],
    masker: Option<Arc<dyn TextMasker>>,
    tokens: Arc<dyn TokenCounter>,
    /// The source's catalog (taken when the view is made).
    src_catalog: Vec<CollectionDesc>,
    /// What this agent sees of it.
    catalog: Vec<CollectionDesc>,
    index: crate::lockorder::Counted<SearchIndex>,
}

fn esc(s: &str) -> String {
    let mut o = String::new();
    for (i, c) in s.chars().enumerate() {
        match c {
            '%' | '/' | '=' | '[' | ']' | '?' | '&' | '#' | ' ' => o += &format!("%{:02X}", c as u32),
            '~' if i == 0 => o += "%7E",
            c => o.push(c),
        }
    }
    o
}

fn unesc(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            out.push(u8::from_str_radix(s.get(i + 1..i + 3)?, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

impl AgentView {
    /// A view of `src` under one policy per collection (collections without one are not
    /// visible), for a user with these attributes; `masker` finds personal data in text
    /// for policies of the masked class (required by them).
    pub fn new(
        src: Arc<dyn OperationalSource>,
        policies: HashMap<String, Policy>,
        user: HashMap<String, String>,
        masker: Option<Arc<dyn TextMasker>>,
    ) -> Result<AgentView, String> {
        for (c, p) in &policies {
            p.validate()?;
            if RESERVED.contains(&c.as_str()) {
                return Err(format!("collection name {c} is reserved"));
            }
            if p.mask_personal_data && masker.is_none() {
                return Err(format!("policy {} masks personal data but no masker is given", p.name));
            }
        }
        let src_catalog = src.collections();
        let mut v = AgentView {
            src,
            policies,
            user,
            key: random(),
            masker,
            tokens: Arc::new(ApproxTokens),
            src_catalog,
            catalog: vec![],
            index: crate::lockorder::Counted::new(SearchIndex::default()),
        };
        v.catalog = v.visible_catalog();
        Ok(v)
    }

    /// The key for opaque names and tokens (fixed by the host so names stay stable across
    /// restarts; random otherwise).
    pub fn set_key(&mut self, key: [u8; 32]) {
        self.key = key;
    }

    fn visible_catalog(&self) -> Vec<CollectionDesc> {
        let mut out = vec![];
        for c in &self.src_catalog {
            let Some(p) = self.policies.get(&c.name) else { continue };
            let mut types = vec![];
            for t in &c.types {
                if !p.sees_attr(&t.name) {
                    continue;
                }
                let mut t2 = t.clone();
                t2.fields = t.fields.iter().filter(|f| self.field_visible(p, t, f)).cloned().collect();
                for f in t2.fields.iter_mut() {
                    // Labels list values: a masked field's labels would tell its values.
                    if self.field_mask(p, t, f).is_some() {
                        f.labels.clear();
                    }
                }
                types.push(t2);
            }
            out.push(CollectionDesc { name: c.name.clone(), description: c.description.clone(), types });
        }
        out
    }

    /// The catalog as this agent may see it.
    pub fn catalog(&self) -> &[CollectionDesc] {
        &self.catalog
    }

    fn field_visible(&self, p: &Policy, t: &TypeDesc, f: &FieldDesc) -> bool {
        p.sees_attr(&format!("{}.{}", t.name, f.name))
            && f.derived_from.iter().all(|s| t.fields.iter().any(|x| &x.name == s) && p.sees_attr(&format!("{}.{s}", t.name)))
    }

    fn field_mask(&self, p: &Policy, t: &TypeDesc, f: &FieldDesc) -> Option<MaskHow> {
        if f.derived_from.iter().any(|s| p.mask_of(&format!("{}.{}", t.name, s)).is_some()) {
            return Some(MaskHow::Redact);
        }
        p.mask_of(&format!("{}.{}", t.name, f.name)).cloned()
    }

    fn src_type(&self, coll: &str, ty: &str) -> Option<&TypeDesc> {
        self.src_catalog.iter().find(|c| c.name == coll)?.ty(ty)
    }

    /// Whether nodes of `ty` are addressed by an opaque name (key masked or not visible).
    fn key_hidden(&self, coll: &str, ty: &str) -> bool {
        let Some(p) = self.policies.get(coll) else { return true };
        let Some(t) = self.src_type(coll, ty) else { return true };
        match &t.key {
            Some(k) => {
                let f = t.fields.iter().find(|f| &f.name == k);
                f.is_none_or(|f| !self.field_visible(p, t, f) || self.field_mask(p, t, f).is_some())
            }
            None => false,
        }
    }

    fn show_elem(&self, coll: &str, e: &PathElem) -> String {
        let mut s = esc(&e.ty);
        if let Some(k) = &e.key {
            if self.key_hidden(coll, &e.ty) {
                s += "=~";
                s += &b64url(&seal_det(&self.key, k.as_bytes(), format!("{coll}/{}", e.ty).as_bytes()));
            } else {
                s += "=";
                s += &esc(k);
            }
        }
        if e.nth > 1 || (e.key.is_none() && e.nth >= 1) {
            s += &format!("[{}]", e.nth);
        }
        s
    }

    /// The path an agent sees.
    pub fn show_path(&self, coll: &str, path: &[PathElem]) -> String {
        let mut s = esc(coll);
        for e in path {
            s.push('/');
            s += &self.show_elem(coll, e);
        }
        s
    }

    fn parse_elem(&self, coll: &str, raw: &str) -> Result<PathElem, String> {
        let (body, nth) = match raw.strip_suffix(']').and_then(|r| r.rsplit_once('[')) {
            Some((b, n)) => (b, n.parse::<u32>().map_err(|_| NOT_FOUND.to_string())?.max(1)),
            None => (raw, 1),
        };
        let (ty, key) = match body.split_once('=') {
            Some((t, k)) => (unesc(t).ok_or(NOT_FOUND)?, Some(k)),
            None => (unesc(body).ok_or(NOT_FOUND)?, None),
        };
        let key = match key {
            None => None,
            Some(k) => {
                let hidden = self.key_hidden(coll, &ty);
                if let Some(tok) = k.strip_prefix('~') {
                    if !hidden {
                        return Err(NOT_FOUND.into());
                    }
                    let b = unb64url(tok).ok_or(NOT_FOUND)?;
                    let plain = open_raw(&self.key, &b, format!("{coll}/{ty}").as_bytes()).map_err(|_| NOT_FOUND.to_string())?;
                    Some(String::from_utf8(plain).map_err(|_| NOT_FOUND.to_string())?)
                } else {
                    // A hidden key is never accepted as an address: that would answer "is
                    // there a node with this value".
                    if hidden {
                        return Err(NOT_FOUND.into());
                    }
                    Some(unesc(k).ok_or(NOT_FOUND)?)
                }
            }
        };
        Ok(PathElem { ty, key, nth })
    }

    /// Render a node from its lineage (root first) under the policy; `None` when the
    /// policy does not let the agent see it.
    fn render(&self, coll: &str, lineage: &[NodeData]) -> Option<ShownNode> {
        let p = self.policies.get(coll)?;
        let node = lineage.last()?;
        let c = self.src_catalog.iter().find(|c| c.name == coll)?;
        for n in lineage {
            if !p.sees_attr(n.ty()) {
                return None;
            }
        }
        let scope: Vec<(String, String)> = lineage.iter().flat_map(|n| n.fields.iter().map(move |(f, v)| (format!("{}.{f}", n.ty()), v.clone()))).collect();
        let types: Vec<&str> = lineage.iter().map(|n| n.ty()).collect();
        if !p.admits_path(&scope, &types, &self.user) {
            return None;
        }
        let t = c.ty(node.ty())?;
        let mut fields = BTreeMap::new();
        for (name, val) in &node.fields {
            let Some(f) = t.fields.iter().find(|f| &f.name == name) else { continue };
            if !self.field_visible(p, t, f) {
                continue;
            }
            let shown = match self.field_mask(p, t, f) {
                Some(m) => mask_value(&m, val, &self.key),
                None if p.mask_personal_data && f.kind == ValueKind::Text => match &self.masker {
                    Some(mk) => apply_mask(val, &mk.spans(val)),
                    None => "[masked]".into(),
                },
                None => val.clone(),
            };
            fields.insert(name.clone(), shown);
        }
        Some(ShownNode { path: self.show_path(coll, &node.path), ty: node.ty().to_string(), fields })
    }

    fn parse_path(&self, p: &str) -> Result<(String, Vec<String>), String> {
        let mut parts = p.split('/').filter(|x| !x.is_empty());
        let coll = unesc(parts.next().ok_or(NOT_FOUND)?).ok_or(NOT_FOUND)?;
        if !self.policies.contains_key(&coll) {
            return Err(NOT_FOUND.into());
        }
        Ok((coll, parts.map(String::from).collect()))
    }

    /// The version a read uses: now, or the version holding the source time `as_of`.
    fn version_for(&self, coll: &str, as_of: Option<u64>) -> Result<u64, String> {
        match as_of {
            None => Ok(self.src.version()),
            Some(t) => self.src.version_at(coll, t)?.ok_or_else(|| format!("nothing applied at or before source time {t}")),
        }
    }

    /// Read a path: `COLL` (its catalog), `COLL/T` (the roots), `COLL/T=k` (a node),
    /// `COLL/T=k/U` (its children of type U), and so on; `as_of` a source time; `page` a
    /// cursor from a previous listing.
    pub fn read(&self, path: &str, as_of: Option<u64>, page: Option<&str>, limit: usize) -> Result<Value, String> {
        let p = path.trim_matches('/');
        if p == "CATALOG" {
            return Ok(json!({"collections": self.catalog}));
        }
        if let Some(rest) = p.strip_prefix("CATALOG/") {
            let (c, t) = rest.split_once('/').map_or((rest, None), |(c, t)| (c, Some(t)));
            let cd = self.catalog.iter().find(|x| x.name == c).ok_or(NOT_FOUND)?;
            return match t {
                None => Ok(json!({"collection": cd})),
                Some(t) => Ok(json!({"collection": c, "type": cd.ty(t).ok_or(NOT_FOUND)?})),
            };
        }
        let (coll, rest) = self.parse_path(path)?;
        let at = self.version_for(&coll, as_of)?;
        if rest.is_empty() {
            let c = self.catalog.iter().find(|c| c.name == coll).ok_or(NOT_FOUND)?;
            return Ok(json!({"collection": c}));
        }
        let mut elems = vec![];
        let n = rest.len();
        let listing = !rest[n - 1].contains('=') && !rest[n - 1].ends_with(']');
        for r in &rest[..if listing { n - 1 } else { n }] {
            elems.push(self.parse_elem(&coll, r)?);
        }
        // Every type on the path must be visible and a child of the one before.
        let mut parent: Option<String> = None;
        let tys: Vec<String> = elems.iter().map(|e| e.ty.clone()).chain(listing.then(|| unesc(&rest[n - 1]).unwrap_or_default())).collect();
        let cat = self.catalog.iter().find(|c| c.name == coll).ok_or(NOT_FOUND)?;
        for t in &tys {
            let td = cat.ty(t).ok_or(NOT_FOUND)?;
            if td.parent != parent {
                return Err(NOT_FOUND.into());
            }
            parent = Some(t.clone());
        }
        let mut lin_parent = vec![];
        if !elems.is_empty() {
            let lin = self.src.lineage(&coll, &elems, at)?.ok_or(NOT_FOUND)?;
            // The node (or the parent of a listing) and its ancestors must be visible.
            let shown = self.render(&coll, &lin).ok_or(NOT_FOUND)?;
            if !listing {
                let kids: Vec<&str> = cat.types.iter().filter(|t| t.parent.as_deref() == Some(shown.ty.as_str())).map(|t| t.name.as_str()).collect();
                return Ok(json!({"node": shown, "children": kids, "version": at}));
            }
            lin_parent = lin;
        }
        // A listing: children of type `ty` under `elems`, filtered, with a sealed cursor.
        let ty = tys.last().unwrap().clone();
        let ad = format!("page/{coll}/{}", rest.join("/"));
        // The cursor holds the last sibling read (sealed: its key may be hidden).
        let mut after: Option<PathElem> = match page {
            Some(h) => {
                let b = unb64url(h.strip_prefix("pg_").ok_or("invalid page cursor")?).ok_or("invalid page cursor")?;
                let v: Value = serde_json::from_slice(&open_raw(&self.key, &b, ad.as_bytes()).map_err(|_| "invalid page cursor".to_string())?)
                    .map_err(|_| "invalid page cursor".to_string())?;
                if v["at"].as_u64() != Some(at) {
                    return Err("page cursor from another version".into());
                }
                Some(PathElem { ty: ty.clone(), key: v["key"].as_str().map(String::from), nth: v["nth"].as_u64().unwrap_or(1) as u32 })
            }
            None => None,
        };
        let mut out = vec![];
        let batch = limit.max(1) * 2;
        let mut more = false;
        'outer: loop {
            let kids = self.src.children(&coll, &elems, &ty, at, after.as_ref(), batch)?;
            if kids.is_empty() {
                break;
            }
            for k in kids {
                let mut l = lin_parent.clone();
                l.push(k.clone());
                if let Some(s) = self.render(&coll, &l) {
                    if out.len() == limit {
                        more = true;
                        break 'outer;
                    }
                    out.push(s);
                }
                after = k.path.last().cloned();
            }
        }
        let mut res = json!({"nodes": out, "version": at});
        if more {
            let a = after.unwrap_or_else(|| PathElem::new(&ty, None));
            res["next"] =
                json!(format!("pg_{}", b64url(&seal_raw(&self.key, json!({"key": a.key, "nth": a.nth, "at": at}).to_string().as_bytes(), ad.as_bytes()))));
        }
        Ok(res)
    }

    fn catalog_line(&self, coll: &str, t: &TypeDesc) -> String {
        let mut s = format!("CATALOG/{coll}/{} type {}", t.name, t.name);
        if let Some(p) = &t.parent {
            s += &format!(" under {p}");
        }
        if let Some(d) = &t.description {
            s += &format!(" ({d})");
        }
        let fs: Vec<String> = t
            .fields
            .iter()
            .map(|f| {
                let mut x = format!("{} {}", f.name, serde_json::to_value(f.kind).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default());
                if !f.labels.is_empty() {
                    x += &format!(" [{}]", f.labels.iter().map(|(v, l)| format!("{v}={l}")).collect::<Vec<_>>().join(" "));
                }
                if let Some(c) = &f.condition {
                    x += &format!(" when {c}");
                }
                x
            })
            .collect();
        s += &format!("; fields: {}", fs.join(", "));
        if !t.read_by.is_empty() {
            s += &format!("; read by {}", t.read_by.join(" "));
        }
        if !t.written_by.is_empty() {
            s += &format!("; changed by {}", t.written_by.join(" "));
        }
        s
    }

    fn line(&self, s: &ShownNode) -> String {
        let f: Vec<String> = s.fields.iter().map(|(k, v)| format!("{k}={v}")).collect();
        format!("{} {}", s.path, f.join(" "))
    }

    fn index_record(&self, ix: &mut SearchIndex, coll: &str, root: &PathElem, at: u64) -> Result<(), String> {
        if let Some(ids) = ix.by_root.remove(&(coll.to_string(), root.clone())) {
            for id in ids {
                ix.bm25.remove(id);
                ix.docs.remove(&id);
            }
        }
        let nodes = self.src.record(coll, root, at)?;
        let mut stack: Vec<NodeData> = vec![];
        let mut ids = vec![];
        for n in nodes {
            stack.truncate(n.path.len() - 1);
            stack.push(n);
            if let Some(s) = self.render(coll, &stack) {
                let line = self.line(&s);
                let id = ix.next;
                ix.next += 1;
                ix.bm25.add(id, &line);
                ix.docs.insert(id, Doc { collection: coll.into(), line, path: s.path });
                ids.push(id);
            }
        }
        if !ids.is_empty() {
            ix.by_root.insert((coll.to_string(), root.clone()), ids);
        }
        Ok(())
    }

    /// Bring the search index to the source's newest version (built on first use from a
    /// full scan, then kept current from the changes the source applied).
    pub fn refresh(&self) -> Result<(), String> {
        let mut ix = self.index.lock_ok();
        let now = self.src.version();
        if !ix.built {
            // The catalog as the agent sees it: searchable descriptions of types.
            for c in &self.catalog {
                for t in &c.types {
                    let line = self.catalog_line(&c.name, t);
                    let id = ix.next;
                    ix.next += 1;
                    ix.bm25.add(id, &line);
                    ix.docs.insert(id, Doc { collection: c.name.clone(), line, path: format!("CATALOG/{}/{}", c.name, t.name) });
                }
            }
            for c in &self.catalog {
                let Some(root) = c.types.iter().find(|t| t.parent.is_none()) else { continue };
                let mut after: Option<PathElem> = None;
                loop {
                    let roots = self.src.children(&c.name, &[], &root.name, now, after.as_ref(), 256)?;
                    if roots.is_empty() {
                        break;
                    }
                    after = roots.last().and_then(|r| r.path.last().cloned());
                    for r in roots {
                        let e = r.path[0].clone();
                        self.index_record(&mut ix, &c.name, &e, now)?;
                    }
                }
            }
            ix.built = true;
            ix.version = now;
            ix.position = self.src.position();
            return Ok(());
        }
        if now <= ix.version {
            return Ok(());
        }
        let mut roots: Vec<(String, PathElem)> = vec![];
        let mut pos = ix.position;
        for ch in self.src.changes_since(ix.position)? {
            if ch.version > now {
                continue;
            }
            pos = pos.max(ch.source_time);
            if !self.policies.contains_key(&ch.collection) {
                continue;
            }
            if let Some(r) = ch.path.first() {
                let k = (ch.collection.clone(), r.clone());
                if !roots.contains(&k) {
                    roots.push(k);
                }
            }
        }
        for (c, r) in roots {
            self.index_record(&mut ix, &c, &r, now)?;
        }
        ix.version = now;
        ix.position = pos;
        Ok(())
    }

    /// Search the operational data the agent may see and assemble the best nodes within
    /// `budget` tokens; `collection` limits the search to one collection.
    pub fn recall(&self, query: &str, budget: usize, collection: Option<&str>) -> Result<DataPack, String> {
        self.refresh()?;
        let ix = self.index.lock_ok();
        let hits = ix.bm25.search(query, 64, |id| collection.is_none_or(|c| ix.docs.get(&id).is_some_and(|d| d.collection == c)));
        let mut text = String::new();
        let mut items = vec![];
        let mut used = 0;
        for (id, _) in hits {
            let d = &ix.docs[&id];
            let r = format!("d{}", items.len() + 1);
            let line = format!("[{r}] {}\n", d.line);
            let t = self.tokens.count(&line);
            if used + t > budget {
                continue;
            }
            used += t;
            text += &line;
            items.push(DataItem { r#ref: r, path: d.path.clone(), tokens: t });
        }
        Ok(DataPack { text, tokens: used, items })
    }

    /// The changes after source time `after` as the agent sees them: an insert or delete of a
    /// node it can see (or a change that makes a node enter or leave what it can see), a
    /// replace only when a field it can see changed. Returns the events and the source
    /// position reached (a cursor that means the same on every copy of the source).
    pub fn events_since(&self, after: u64) -> Result<(Vec<DataEvent>, u64), String> {
        let now = self.src.version();
        let mut out = vec![];
        let mut reached = after;
        for ch in self.src.changes_since(after)? {
            if ch.version > now {
                break;
            }
            reached = reached.max(ch.source_time);
            if !self.policies.contains_key(&ch.collection) {
                continue;
            }
            let Some(last) = ch.path.last() else { continue };
            let (op, path) = if last.nth == 0 {
                // An occurrence the source cannot name (a twin without a unique key): what
                // the agent sees of all twins of that type under the parent, before and
                // after; reported at the listing path.
                let parent = &ch.path[..ch.path.len() - 1];
                let twins = |v: u64| -> Option<Vec<ShownNode>> {
                    let lin = if parent.is_empty() { vec![] } else { self.src.lineage(&ch.collection, parent, v).ok()?? };
                    if !parent.is_empty() {
                        self.render(&ch.collection, &lin)?;
                    }
                    let mut out = vec![];
                    let mut after: Option<PathElem> = None;
                    loop {
                        let kids = self.src.children(&ch.collection, parent, &last.ty, v, after.as_ref(), 256).ok()?;
                        if kids.is_empty() {
                            break;
                        }
                        after = kids.last().and_then(|k| k.path.last().cloned());
                        for k in kids {
                            if last.key.is_some() && k.path.last().and_then(|e| e.key.as_ref()) != last.key.as_ref() {
                                continue;
                            }
                            let mut l = lin.clone();
                            l.push(k);
                            out.extend(self.render(&ch.collection, &l));
                        }
                    }
                    Some(out)
                };
                let (b, a) = (twins(ch.version.saturating_sub(1)).unwrap_or_default(), twins(ch.version).unwrap_or_default());
                if a == b || !self.policies[&ch.collection].sees_attr(&last.ty) {
                    continue;
                }
                (ch.op, format!("{}/{}", self.show_path(&ch.collection, parent), esc(&last.ty)))
            } else {
                let at = |v: u64| -> Option<ShownNode> {
                    self.src.lineage(&ch.collection, &ch.path, v).ok().flatten().and_then(|l| self.render(&ch.collection, &l))
                };
                match (at(ch.version.saturating_sub(1)), at(ch.version)) {
                    (None, Some(a)) => (ChangeOp::Insert, a.path),
                    (Some(b), None) => (ChangeOp::Delete, b.path),
                    (Some(b), Some(a)) if a != b => (ChangeOp::Replace, a.path),
                    _ => continue,
                }
            };
            out.push(DataEvent { path, op, version: ch.version, source_time: ch.source_time });
        }
        Ok((out, reached))
    }

    fn seal_pos(&self, p: CdcPos) -> String {
        // Deterministic: the same position has the same text on every copy and every read.
        format!("cdc_{}", b64url(&seal_det(&self.key, json!({"t": p.t, "n": p.n}).to_string().as_bytes(), b"cdc")))
    }

    fn open_pos(&self, s: &str) -> Result<CdcPos, String> {
        match s {
            "start" => return Ok(CdcPos { t: 0, n: u32::MAX }),
            "now" => return Ok(CdcPos { t: self.src.position(), n: u32::MAX }),
            _ => {}
        }
        let bad = || "invalid change-stream position".to_string();
        let b = unb64url(s.strip_prefix("cdc_").ok_or_else(bad)?).ok_or_else(bad)?;
        let v: Value = serde_json::from_slice(&open_raw(&self.key, &b, b"cdc").map_err(|_| bad())?).map_err(|_| bad())?;
        Ok(CdcPos { t: v["t"].as_u64().ok_or_else(bad)?, n: v["n"].as_u64().ok_or_else(bad)? as u32 })
    }

    /// The change stream (CDC) after a position (`start`, `now`, or a record's
    /// `position`), at most `limit` records, and the position reached. Each change the
    /// source applied is reported once per position: as the agent sees it, with the node
    /// before and after (each version decoded by its writer's layout and rendered under
    /// the policy), only when what the agent sees changed. Positions are source times
    /// with an ordinal among the changes of one source time, sealed: valid on every copy
    /// of the source that uses this view's key, so a consumer resumes on a standby after
    /// a failover. Delivery is at least once: a consumer that resumes from an older
    /// position gets the same records with the same keys again.
    pub fn changes(&self, from: &str, limit: usize) -> Result<(Vec<ChangeRecord>, String), String> {
        let start = self.open_pos(from)?;
        let now = self.src.version();
        let since = if start.n == u32::MAX { start.t } else { start.t.saturating_sub(1) };
        let mut out = vec![];
        let mut reached = start;
        let mut ord: (u64, u32) = (u64::MAX, 0);
        for ch in self.src.changes_since(since)? {
            if ch.version > now {
                break;
            }
            let n = if ord.0 == ch.source_time { ord.1 + 1 } else { 0 };
            ord = (ch.source_time, n);
            if ch.source_time < start.t || (ch.source_time == start.t && (start.n == u32::MAX || n < start.n)) {
                continue;
            }
            if out.len() >= limit.max(1) {
                break;
            }
            reached = CdcPos { t: ch.source_time, n: n + 1 };
            if !self.policies.contains_key(&ch.collection) {
                continue;
            }
            let Some(last) = ch.path.last() else { continue };
            let key = {
                let h = crate::crypto::hmac(&self.key, format!("cdc\0{}\0{}\0{}", ch.source_time, n, ch.collection).as_bytes());
                h[..16].iter().map(|b| format!("{b:02x}")).collect::<String>()
            };
            let mut rec = ChangeRecord {
                key,
                position: self.seal_pos(reached),
                collection: ch.collection.clone(),
                path: String::new(),
                ty: last.ty.clone(),
                op: ch.op,
                version: ch.version,
                source_time: ch.source_time,
                before: None,
                after: None,
                layout: None,
                occurrence_unknown: false,
            };
            if last.nth == 0 {
                // What the agent sees of the twins changed, or nothing to report.
                let p = self.policies.get(&ch.collection);
                if !p.is_some_and(|p| p.sees_attr(&last.ty)) {
                    continue;
                }
                let parent = &ch.path[..ch.path.len() - 1];
                if !parent.is_empty() {
                    let Some(lin) =
                        self.src.lineage(&ch.collection, parent, ch.version)?.or(self.src.lineage(&ch.collection, parent, ch.version.saturating_sub(1))?)
                    else {
                        continue;
                    };
                    if self.render(&ch.collection, &lin).is_none() {
                        continue;
                    }
                }
                rec.path = format!("{}/{}", self.show_path(&ch.collection, parent), esc(&last.ty));
                rec.occurrence_unknown = true;
                out.push(rec);
                continue;
            }
            let at = |v: u64| -> Result<Option<ShownNode>, String> {
                Ok(self.src.lineage(&ch.collection, &ch.path, v)?.and_then(|l| self.render(&ch.collection, &l)))
            };
            let (b, a) = (at(ch.version.saturating_sub(1))?, at(ch.version)?);
            rec.op = match (&b, &a) {
                (None, Some(_)) => ChangeOp::Insert,
                (Some(_), None) => ChangeOp::Delete,
                (Some(x), Some(y)) if x != y => ChangeOp::Replace,
                _ => continue,
            };
            let shown_at = if a.is_some() { ch.version } else { ch.version.saturating_sub(1) };
            rec.layout = self.src.layout_id(&ch.collection, &ch.path, shown_at)?;
            rec.path = a.as_ref().or(b.as_ref()).map(|x| x.path.clone()).unwrap_or_default();
            rec.before = b.map(|x| x.fields);
            rec.after = a.map(|x| x.fields);
            out.push(rec);
        }
        Ok((out, self.seal_pos(reached)))
    }

    /// The source position now (a watch's starting cursor).
    pub fn position(&self) -> u64 {
        self.src.position()
    }

    /// Whether `path` is a path into this view's data (a collection it sees, or the
    /// catalog).
    pub fn owns(&self, path: &str) -> bool {
        let first = path.trim_start_matches('/').split(['/', '?']).next().unwrap_or("");
        first == "CATALOG" || unesc(first).is_some_and(|c| self.policies.contains_key(&c))
    }

    /// Names for completion: visible collections and types (never values).
    pub fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = vec!["CATALOG".into()];
        for c in &self.catalog {
            v.push(c.name.clone());
            v.extend(c.types.iter().map(|t| t.name.clone()));
        }
        v.sort();
        v.dedup();
        v
    }
}
