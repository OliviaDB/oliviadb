// SPDX-License-Identifier: Apache-2.0
//! Secondary indexes, references, `lookup` and `search` of native aggregates.
//!
//! Entries live under `x <tenant> 0x00` in the agent-state tree, next to the nodes:
//!
//! * reference entries `0x01 <target key length: u32> <target key> <referring node key>`
//!   (value: the field), so the `on delete` rule of what refers to a node is found when
//!   the node goes;
//! * index entries `0x02 <index> 0x00 <the parts, typed and ordered as declared>` and,
//!   unless the index is unique and synchronous, the node's key (value: the node's key).
//!
//! A synchronous index is written in the transaction that writes its node (a unique one
//! refuses a second node with its key). An asynchronous index is written by the
//! maintenance pass ([`super::maint`]) from the change journal; a lookup says how far it
//! has been applied (`applied_through`) and whether newer changes are pending.
//!
//! `search` ranks the text of the aggregate's nodes the caller may read (each node as
//! its profile shows it, masked and narrowed, so nothing hidden ranks or leaks) by BM25
//! and returns the best within the token budget. It reads the aggregate's nodes of the
//! tenant at each call, up to [`MAX_SEARCH_NODES`].

use super::keys::{Kv, Kvs, Snap, Src, Step, internal, inv};
use super::{Agg, IdxSrc, IndexInfo, Native, Opened, RefInfo, big, problem_of};
use crate::auth::Caller;
use crate::{App, Problem};
use oliviadb_core::Txn;
use oliviadb_core::json::Json;
use oliviadb_core::typedkey::KeyValue;
use oliviadb_schema::codec::key_from_json;
use oliviadb_schema::guard::Access;
use oliviadb_schema::ir::Type;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};

/// Most nodes a search reads.
pub const MAX_SEARCH_NODES: usize = 100_000;

pub(crate) const X: &[u8] = b"x";

fn xprefix(tenant: &str) -> Vec<u8> {
    [X, tenant.as_bytes(), &[0]].concat()
}

pub(crate) fn ref_prefix(tenant: &str, target: &[u8]) -> Vec<u8> {
    [&xprefix(tenant)[..], &[1], &(target.len() as u32).to_be_bytes(), target].concat()
}

pub(crate) fn ref_key(tenant: &str, target: &[u8], referrer: &[u8]) -> Vec<u8> {
    [ref_prefix(tenant, target), referrer.to_vec()].concat()
}

pub(crate) fn ix_prefix(tenant: &str, name: &str) -> Vec<u8> {
    [&xprefix(tenant)[..], &[2], name.as_bytes(), &[0]].concat()
}

/// The listing index entries of one type of an aggregate (spec/schema.md 4.8):
/// `0x04 <aggregate> 0x00 <type code: u16>`, then the node's key after the aggregate's
/// namespace (its components), so the entries of one parent's children of the type are one
/// key range in the children's order.
pub(crate) fn listing_prefix(tenant: &str, agg: &str, code: u16) -> Vec<u8> {
    [&xprefix(tenant)[..], &[4], agg.as_bytes(), &[0], &code.to_be_bytes()].concat()
}

/// Where the store marks a type's listing index complete (the value: the declaration it was
/// built for, [`super::Listing::mark`]).
pub(crate) fn listing_mark_key(agg: &str, code: u16) -> Vec<u8> {
    [X, &[0, 5], agg.as_bytes(), &[0], &code.to_be_bytes()].concat()
}

/// Where an asynchronous index records how far the journal has been applied to it.
pub(crate) fn applied_key(name: &str) -> Vec<u8> {
    [X, &[0, 3], name.as_bytes()].concat()
}

/// Whether an entry key belongs to a unique synchronous index (its name).
pub(crate) fn unique_of<'a>(n: &'a Native, tenant: &str, ek: &[u8]) -> Option<&'a str> {
    n.indexes.iter().find(|ix| ix.unique && !ix.asynchronous && ek.starts_with(&ix_prefix(tenant, &ix.name))).map(|ix| ix.name.as_str())
}

/// The key value of an index part from a node's key or fields (`None`: the node has no
/// such field, as in a variant case it is not in).
fn part_value(src: &IdxSrc, step: &Step, fields: &[(String, Json)]) -> Result<Option<KeyValue>, Problem> {
    Ok(match src {
        IdxSrc::Key(i) => Some(step.key[*i].clone()),
        IdxSrc::Field(name, ty) => match fields.iter().find(|(k, _)| k == name) {
            None => None,
            Some((_, v)) => Some(match ty {
                Type::Ref { .. } => KeyValue::Str(super::text_of(v)),
                t => key_from_json(t, v).map_err(|e| internal(format!("index field {name}: {e}")))?,
            }),
        },
    })
}

impl IndexInfo {
    fn entry(&self, tenant: &str, step: &Step, node: &[u8], fields: &[(String, Json)]) -> Result<Option<Kv>, Problem> {
        let mut k = ix_prefix(tenant, &self.name);
        for (src, part) in &self.parts {
            let Some(v) = part_value(src, step, fields)? else { return Ok(None) };
            oliviadb_core::typedkey::encode(&mut k, part, &v).map_err(|e| inv(format!("index {}: {e}", self.name)))?;
        }
        if !self.unique || self.asynchronous {
            k.extend_from_slice(node);
        }
        Ok(Some((k, node.to_vec())))
    }
}

impl Native {
    /// The entries of a node in the indexes on its type (`asynchronous`: only those of
    /// that kind).
    pub(crate) fn index_entries(
        &self,
        agg: &Agg,
        tenant: &str,
        steps: &[Step],
        node: &[u8],
        fields: &[(String, Json)],
        asynchronous: Option<bool>,
    ) -> Result<Kvs, Problem> {
        let step = steps.last().unwrap();
        let mut out = vec![];
        for ix in self.indexes.iter().filter(|ix| ix.agg == agg.name && ix.ty == step.ty && asynchronous.is_none_or(|a| a == ix.asynchronous)) {
            if let Some(e) = ix.entry(tenant, step, node, fields)? {
                out.push(e);
            }
        }
        Ok(out)
    }

    /// The node a reference value names: its aggregate and steps.
    pub(crate) fn ref_resolve<'a>(&'a self, agg: &Agg, tenant: &str, steps: &[Step], r: &RefInfo, val: &str) -> Result<(&'a Agg, Vec<Step>), Problem> {
        let _ = tenant;
        let ta = self.aggs.get(&r.agg).ok_or_else(|| internal(format!("ref target {} not served", r.agg)))?;
        let child = |t: usize, name: &str| ta.types[t].children.iter().copied().find(|c| ta.types[*c].name == name);
        let (mut out, mut types) = (vec![], vec![]);
        match r.up {
            None => {
                let mut t = 0;
                types.push(0);
                for n in &r.types {
                    t = child(t, n).ok_or_else(|| internal(format!("ref type {n}")))?;
                    types.push(t);
                }
            }
            Some(up) => {
                if up >= steps.len() || !std::ptr::eq(ta, agg) {
                    return Err(inv(format!("{}: a relative ref above the root", r.field)));
                }
                out = steps[..steps.len() - up].to_vec();
                let mut t = out.last().unwrap().ty;
                for n in &r.types {
                    t = child(t, n).ok_or_else(|| internal(format!("ref type {n}")))?;
                    types.push(t);
                }
            }
        }
        let segs: Vec<&str> = val.split('/').collect();
        if segs.len() != types.len() {
            return Err(inv(format!("{}: a reference to {} names {} level(s) (keys separated by /), {} given", r.field, ta.name, types.len(), segs.len())));
        }
        for (t, s) in types.into_iter().zip(segs) {
            let p = ta.parse_seg(t, s, false)?;
            let ord = match p.ord {
                None => None,
                Some(super::keys::Ord::Exact(o)) => Some(o),
                _ => return Err(inv(format!("{}: a reference names a twin by its ~ordinal", r.field))),
            };
            out.push(Step { ty: t, key: p.key.unwrap(), ord });
        }
        Ok((ta, out))
    }

    /// A reference value in its canonical form: the levels below where it starts.
    pub(crate) fn ref_text(&self, ta: &Agg, r: &RefInfo, tsteps: &[Step]) -> String {
        let from = tsteps.len() - if r.up.is_some() { r.types.len() } else { r.types.len() + 1 };
        tsteps[from..].iter().map(|s| ta.seg_text(s)).collect::<Vec<_>>().join("/")
    }

    /// The targets of a node's references: (field, target node key).
    pub(crate) fn ref_targets(&self, agg: &Agg, tenant: &str, steps: &[Step], fields: &[(String, Json)]) -> Result<Vec<(String, Vec<u8>)>, Problem> {
        let ty = &agg.types[steps.last().unwrap().ty];
        let mut out = vec![];
        for r in &ty.refs {
            let Some((_, Json::Str(val))) = fields.iter().find(|(k, _)| *k == r.field) else { continue };
            if val.is_empty() {
                continue;
            }
            let (ta, ts) = self.ref_resolve(agg, tenant, steps, r, val)?;
            out.push((r.field.clone(), ta.key(tenant, &ts)?));
        }
        Ok(out)
    }

    /// `GET /v1/lookup/<index>?key=<parts>`: the records the index leads to, each with
    /// the node the entry is for and the record's root as the profile shows it.
    pub(crate) fn lookup(&self, app: &App, caller: &Caller, name: &str, q: &BTreeMap<String, String>) -> Result<Value, Problem> {
        self.lookup_as(app, caller, name, q, None)
    }

    /// [`Native::lookup`], or in row form into `rows` (spec/native-protocol.md 6.1): each
    /// record's root node with the indexed node's path, or the two paths alone.
    pub(crate) fn lookup_as(
        &self,
        app: &App,
        caller: &Caller,
        name: &str,
        q: &BTreeMap<String, String>,
        mut rows: Option<&mut super::rows::RowsOut>,
    ) -> Result<Value, Problem> {
        self.local_only("index lookup")?;
        let v = self.view(app, caller)?;
        let name = super::keys::unpct(name)?;
        let ix =
            self.indexes.iter().find(|i| i.name == name).ok_or_else(|| Problem::new(404, "not-found", format!("no index {name} on a native aggregate")))?;
        for d in [v.guard.lookup(&name), v.guard.consistency(app.provider.freshness(), false), v.guard.quota(super::now_ms())] {
            if !d.allowed {
                return Err(problem_of(&d));
            }
            Native::observe(app, &v, &name, &d);
        }
        let agg = &self.aggs[&ix.agg];
        let limit = q
            .get("limit")
            .map(|x| x.parse::<usize>().map_err(|_| inv("limit: a number")))
            .transpose()?
            .unwrap_or(super::DEFAULT_LIST)
            .clamp(1, super::MAX_LIST);
        let tenant = v.tenant().to_string();
        let mut prefix = ix_prefix(&tenant, &ix.name);
        if let Some(text) = q.get("key") {
            let parts: Vec<&str> = text.split(',').collect();
            if parts.len() > ix.parts.len() {
                return Err(inv(format!("key: at most {} parts", ix.parts.len())));
            }
            for ((src, part), raw) in ix.parts.iter().zip(parts) {
                let t = match src {
                    IdxSrc::Key(i) => agg.types[ix.ty].key[*i].ty.clone(),
                    IdxSrc::Field(_, t) => t.clone(),
                };
                let s = super::keys::unpct(raw)?;
                let kv = match t {
                    Type::Ref { .. } => KeyValue::Str(s),
                    t => oliviadb_schema::codec::key_from_text(&t, &s).map_err(|e| inv(format!("key: {e}")))?,
                };
                oliviadb_core::typedkey::encode(&mut prefix, part, &kv).map_err(|e| inv(format!("key: {e}")))?;
            }
        }
        self.mem.state.native_read(|db, visible| -> Result<Value, Problem> {
            let mut src = Snap { db, txn: Txn::new(visible) };
            let end = oliviadb_core::pathkey::prefix_successor(&prefix);
            let ns = agg.ns(&tenant).len();
            let mut results = vec![];
            if let Some(out) = rows.as_deref_mut() {
                out.base(String::new());
            }
            for (_, node) in src.scan(&prefix, end.as_deref())? {
                if results.len() == limit {
                    break;
                }
                let Some(stored) = src.get(&node)? else { continue };
                let steps = agg.steps_of(&node[ns..])?;
                if !self.ancestors_visible(&v, &mut src, agg, &steps, steps.len())? {
                    continue;
                }
                let Opened::Fields(f, _) = self.open_value(&mut src, agg, &tenant, &node, &stored, true)? else { continue };
                if !self.admits(&v, &agg.types[ix.ty], &f) {
                    continue;
                }
                if let Some(out) = rows.as_deref_mut() {
                    let (hit, record) = (agg.path_text(&steps), agg.path_text(&steps[..1]));
                    let ps = vec![super::keys::PStep { ty: 0, key: Some(steps[0].key.clone()), ord: None }];
                    let d = v.guard.check(&agg.guard_path(&ps, None), &Access::Get);
                    let mut shown = false;
                    if d.allowed && !d.observed {
                        let rk = agg.key(&tenant, &steps[..1])?;
                        if let Some(rs) = src.get(&rk)? {
                            out.extra.hit = (steps.len() > 1).then(|| hit.clone());
                            shown = out.node(self, &v, &mut src, agg, &steps[..1], &rk, &rk[ns..], &rs, &d, 0, None)?;
                            out.extra = Default::default();
                        }
                    }
                    if !shown {
                        out.path_entry(&record, &hit);
                    }
                    results.push(Value::Null);
                    continue;
                }
                let mut r = json!({"path": agg.path_text(&steps), "record": agg.path_text(&steps[..1])});
                // The root as the profile's get shows it, when it grants that.
                let ps = vec![super::keys::PStep { ty: 0, key: Some(steps[0].key.clone()), ord: None }];
                let d = v.guard.check(&agg.guard_path(&ps, None), &Access::Get);
                if d.allowed && !d.observed {
                    let rk = agg.key(&tenant, &steps[..1])?;
                    if let Some(rs) = src.get(&rk)?
                        && let Some(root) = self.render(&v, &mut src, agg, &steps[..1], &rk, &rs, &d)?
                    {
                        r["root"] = root;
                    }
                }
                results.push(r);
            }
            if let Some(out) = rows.take() {
                if ix.asynchronous {
                    let applied =
                        src.get(&applied_key(&ix.name))?.and_then(|b| b.get(..8).and_then(|x| x.try_into().ok()).map(u64::from_be_bytes)).unwrap_or(0);
                    let pending =
                        !oliviadb_core::journal::entries(db, oliviadb_memory::state::NATIVE_JOURNAL, applied, visible, 1).map_err(internal)?.is_empty();
                    out.async_state(applied, pending);
                }
                out.finish(Some(visible), None);
                return Ok(Value::Null);
            }
            let mut out = json!({"index": ix.name, "results": results, "version": big(visible)});
            if ix.asynchronous {
                let applied = src.get(&applied_key(&ix.name))?.and_then(|b| b.get(..8).and_then(|x| x.try_into().ok()).map(u64::from_be_bytes)).unwrap_or(0);
                let pending = !oliviadb_core::journal::entries(db, oliviadb_memory::state::NATIVE_JOURNAL, applied, visible, 1).map_err(internal)?.is_empty();
                out["async"] = json!(true);
                out["applied_through"] = big(applied);
                out["pending"] = json!(pending);
            }
            Ok(out)
        })
    }

    /// `POST /v1/search/<aggregate>` with `{"query", "budget", "limit"}`.
    pub(crate) fn search(&self, app: &App, caller: &Caller, aname: &str, body: &BTreeMap<String, Json>) -> Result<Value, Problem> {
        self.search_as(app, caller, aname, body, None)
    }

    /// [`Native::search`], or in row form into `rows` (spec/native-protocol.md 6.1): the
    /// ranking and the token budget as over HTTP, the nodes written as rows with their parent
    /// path and score.
    pub(crate) fn search_as(
        &self,
        app: &App,
        caller: &Caller,
        aname: &str,
        body: &BTreeMap<String, Json>,
        mut rows: Option<&mut super::rows::RowsOut>,
    ) -> Result<Value, Problem> {
        self.local_only("search")?;
        let v = self.view(app, caller)?;
        let aname = super::keys::unpct(aname)?;
        let agg = self.agg(&aname)?;
        let query = body.get("query").and_then(|x| x.as_str()).ok_or_else(|| inv("query missing"))?.to_string();
        let budget = body.get("budget").map(|b| b.as_int().filter(|n| *n > 0).ok_or_else(|| inv("budget: tokens"))).transpose()?.map(|n| n as u64);
        let limit = body.get("limit").and_then(|x| x.as_int()).unwrap_or(10).clamp(1, 100) as usize;
        self.admit(app, &v, &agg.name, Access::Search { budget }, Some(false))?;
        let tenant = v.tenant().to_string();
        self.mem.state.native_read(|db, visible| -> Result<Value, Problem> {
            let mut src = Snap { db, txn: Txn::new(visible) };
            let ns_key = agg.ns(&tenant);
            let end = oliviadb_core::pathkey::prefix_successor(&ns_key);
            let nodes = src.scan(&ns_key, end.as_deref())?;
            if nodes.len() > MAX_SEARCH_NODES {
                return Err(Problem::new(
                    501,
                    "not-implemented",
                    format!("search over more than {MAX_SEARCH_NODES} nodes needs a text index, which is not built yet"),
                ));
            }
            let mut bm = oliviadb_memory::text::Bm25::default();
            let mut shown: Vec<Value> = vec![];
            type Hit = (Vec<u8>, Vec<u8>, Vec<Step>, super::Decision);
            let mut at: Vec<Hit> = vec![];
            let mut seen: HashMap<Vec<u8>, bool> = HashMap::new();
            for (k, stored) in &nodes {
                let steps = agg.steps_of(&k[ns_key.len()..])?;
                let ps: Vec<super::keys::PStep> = steps.iter().map(|s| super::keys::PStep { ty: s.ty, key: Some(s.key.clone()), ord: None }).collect();
                let d = v.guard.check(&agg.guard_path(&ps, None), &Access::Get);
                if !d.allowed || d.observed {
                    continue;
                }
                // The ancestors' visibility, once per parent.
                let parent = agg.key(&tenant, &steps[..steps.len() - 1]).unwrap_or_default();
                let ok = match seen.get(&parent) {
                    Some(x) => *x,
                    None => {
                        let x = self.ancestors_visible(&v, &mut src, agg, &steps, steps.len() - 1)?;
                        seen.insert(parent, x);
                        x
                    }
                };
                if !ok {
                    continue;
                }
                let Some(node) = self.render(&v, &mut src, agg, &steps, k, stored, &d)? else { continue };
                let text: String = node["fields"]
                    .as_object()
                    .unwrap()
                    .values()
                    .map(|x| x.as_str().map(String::from).unwrap_or_else(|| x.to_string()))
                    .collect::<Vec<_>>()
                    .join(" ");
                bm.add(shown.len() as u64, &text);
                shown.push(node);
                if rows.is_some() {
                    at.push((k.clone(), stored.clone(), steps, d));
                }
            }
            let tk = oliviadb_memory::text::ApproxTokens;
            use oliviadb_memory::text::TokenCounter;
            let mut used = 0u64;
            let mut results = vec![];
            for (id, score) in bm.search(&query, limit, |_| true) {
                if score <= 0.0 {
                    continue;
                }
                let mut n = shown[id as usize].clone();
                let cost = tk.count(&n.to_string()) as u64;
                if budget.is_some_and(|b| used + cost > b) {
                    break;
                }
                used += cost;
                n["score"] = json!(score);
                if let Some(out) = rows.as_deref_mut() {
                    let (k, stored, steps, d) = &at[id as usize];
                    let n = steps.len();
                    out.extra.parent = Some(if n > 1 { agg.path_text(&steps[..n - 1]) } else { String::new() });
                    out.extra.score = Some(score);
                    let own = k.len() - super::keys::own_len(agg, &tenant, steps)?;
                    out.node(self, &v, &mut src, agg, steps, k, &k[own..], stored, d, 0, None)?;
                    out.extra = Default::default();
                }
                results.push(n);
            }
            if let Some(out) = rows.take() {
                out.tokens(used);
                out.finish(Some(visible), None);
                return Ok(Value::Null);
            }
            Ok(json!({"results": results, "tokens": used, "version": big(visible)}))
        })
    }
}
