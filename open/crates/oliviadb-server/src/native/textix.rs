// SPDX-License-Identifier: Apache-2.0
//! Full-text indexes (`index NAME text on T(f, ...) language en`, spec/schema.md 3).
//!
//! The inverted index is a derived, in-memory structure per tenant: a posting list per term
//! with token positions (phrases), BM25 ranking (Robertson and Zaragoza, "The Probabilistic
//! Relevance Framework: BM25 and Beyond", k1 = 1.2, b = 0.75, idf = ln(1 + (N - n + 0.5) / (n + 0.5))).
//! It is brought up to the latest committed version when a query arrives: from the native
//! journal's changed keys, or by a scan of the tree when the journal does not reach back. The
//! stored rows stay the only authority; a restart rebuilds the structure from them.
//!
//! A caller needs every indexed field visible and unmasked (else 403). A caller with row rules
//! on the type gets corpus statistics over the records it may read only.

use super::keys::{Snap, Src, internal, inv};
use super::query::Filter;
use super::vector::{cursor, field, get_decision, visible_field};
use super::{Agg, NATIVE, NATIVE_JOURNAL, Native, Opened, PStep, big};
use crate::auth::Caller;
use crate::{App, Problem};
use oliviadb_core::{Txn, journal, json::Json};
use oliviadb_memory::text::{ApproxTokens, TokenCounter};
use oliviadb_schema::guard::Access;
use oliviadb_schema::ir::Schema;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Mutex;

const K1: f64 = 1.2;
const B: f64 = 0.75;
const MAX_QUERY_BYTES: usize = 2048;
const MAX_LIMIT: usize = 100;
const MAX_BUDGET: u64 = 100_000;
const FIELD_GAP: u32 = 1000;
/// Weight constant of reciprocal rank fusion (Cormack, Clarke and Buettcher, SIGIR 2009).
const RRF_K: f64 = 60.0;
const FUSE_DEPTH: usize = 100;

const STOP: &[&str] = &[
    "a", "an", "the", "and", "or", "of", "to", "in", "on", "at", "for", "with", "is", "are", "was", "were", "be", "been", "it", "that", "this", "as", "by",
    "from",
];

#[derive(Default)]
pub(crate) struct Indexes {
    indexes: BTreeMap<String, TIndex>,
}

struct TIndex {
    agg: String,
    ty: usize,
    fields: Vec<String>,
    stem: bool,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// The version the structure reflects (0: not built).
    applied: u64,
    tenants: HashMap<String, Tenant>,
}

#[derive(Default)]
struct Tenant {
    docs: HashMap<Vec<u8>, Doc>,
    postings: HashMap<String, BTreeSet<Vec<u8>>>,
    total: u64,
}

impl Tenant {
    /// What ranking `q` reads: every document's length, and the terms the query names.
    fn for_query(&self, q: &Q) -> Tenant {
        let named =
            |t: &str| q.terms.iter().any(|x| x == t) || q.phrases.iter().flatten().any(|x| x == t) || q.prefixes.iter().any(|p| t.starts_with(p.as_str()));
        let postings: HashMap<String, BTreeSet<Vec<u8>>> = self.postings.iter().filter(|(t, _)| named(t)).map(|(t, p)| (t.clone(), p.clone())).collect();
        let docs = self
            .docs
            .iter()
            .map(|(k, d)| {
                let terms = d.terms.iter().filter(|(t, _)| postings.contains_key(*t)).map(|(t, p)| (t.clone(), p.clone())).collect();
                (k.clone(), Doc { len: d.len, terms })
            })
            .collect();
        Tenant { docs, postings, total: self.total }
    }
}

struct Doc {
    len: u32,
    terms: HashMap<String, Vec<u32>>,
}

/// The terms of a text, with their positions: lower case words of letters and digits; with
/// stemming (`language en`), English stop words are dropped (their positions still count) and a
/// common suffix is cut.
fn analyse(text: &str, stem: bool, start: u32) -> Vec<(String, u32)> {
    let mut out = vec![];
    let mut pos = start;
    for w in text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
        let w = w.to_lowercase();
        pos += 1;
        if stem {
            if STOP.contains(&w.as_str()) {
                continue;
            }
            out.push((stem_en(&w), pos));
        } else {
            out.push((w, pos));
        }
    }
    out
}

fn stem_en(w: &str) -> String {
    for suf in ["ing", "ed", "es", "s"] {
        if w.len() > suf.len() + 2 && w.ends_with(suf) {
            return w[..w.len() - suf.len()].to_string();
        }
    }
    w.to_string()
}

impl Indexes {
    pub(super) fn new(schema: &Schema, aggs: &BTreeMap<String, Agg>) -> Result<Self, String> {
        let mut out = Self::default();
        for ix in &schema.indexes {
            let Some(t) = &ix.text else { continue };
            let (name, _) = ix.on.split_once('/').unwrap_or((&ix.on, ""));
            let agg = aggs.get(name).ok_or_else(|| format!("text index {}: {name} is not served natively", ix.name))?;
            if agg.subject {
                return Err(format!(
                    "text index {}: {name} is a subject aggregate; a text index of sealed data is not supported (docs/full-text-search.md)",
                    ix.name
                ));
            }
            let ty = agg.types.iter().position(|x| x.tpath == ix.on).ok_or_else(|| format!("text index {}: no such type {}", ix.name, ix.on))?;
            out.indexes.insert(
                ix.name.clone(),
                TIndex { agg: name.into(), ty, fields: ix.parts.iter().map(|p| p.field.clone()).collect(), stem: t.language == "en", state: Mutex::default() },
            );
        }
        Ok(out)
    }
}

impl TIndex {
    fn doc(&self, fields: &[(String, Json)]) -> Option<Doc> {
        let mut terms: HashMap<String, Vec<u32>> = HashMap::new();
        let (mut pos, mut any) = (0, false);
        for f in &self.fields {
            if let Some(text) = field(fields, f).and_then(Json::as_str) {
                let toks = analyse(text, self.stem, pos);
                pos = toks.last().map_or(pos, |t| t.1) + FIELD_GAP;
                any |= !toks.is_empty();
                for (t, p) in toks {
                    terms.entry(t).or_default().push(p);
                }
            }
        }
        any.then(|| Doc { len: terms.values().map(|v| v.len() as u32).sum(), terms })
    }
}

impl Tenant {
    fn put(&mut self, key: Vec<u8>, doc: Option<Doc>) {
        if let Some(old) = self.docs.remove(&key) {
            self.total -= u64::from(old.len);
            for t in old.terms.keys() {
                if let Some(p) = self.postings.get_mut(t) {
                    p.remove(&key);
                    if p.is_empty() {
                        self.postings.remove(t);
                    }
                }
            }
        }
        if let Some(d) = doc {
            self.total += u64::from(d.len);
            for t in d.terms.keys() {
                self.postings.entry(t.clone()).or_default().insert(key.clone());
            }
            self.docs.insert(key, d);
        }
    }
}

/// A parsed query: terms scored together (any may match), phrases and prefixes.
struct Q {
    terms: Vec<String>,
    prefixes: Vec<String>,
    phrases: Vec<Vec<String>>,
}

fn parse_query(text: &str, stem: bool) -> Q {
    let mut q = Q { terms: vec![], prefixes: vec![], phrases: vec![] };
    let mut rest = text;
    while let Some(i) = rest.find('"') {
        let (before, after) = rest.split_at(i);
        plain(before, stem, &mut q);
        let after = &after[1..];
        match after.find('"') {
            Some(j) => {
                let ph: Vec<String> = analyse(&after[..j], stem, 0).into_iter().map(|t| t.0).collect();
                if !ph.is_empty() {
                    q.phrases.push(ph);
                }
                rest = &after[j + 1..];
            }
            None => {
                plain(after, stem, &mut q);
                rest = "";
            }
        }
    }
    plain(rest, stem, &mut q);
    q
}

fn plain(s: &str, stem: bool, q: &mut Q) {
    for w in s.split_whitespace() {
        if let Some(p) = w.strip_suffix('*') {
            let p: String = p.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
            if !p.is_empty() {
                q.prefixes.push(p);
            }
        } else {
            q.terms.extend(analyse(w, stem, 0).into_iter().map(|t| t.0));
        }
    }
}

fn has_phrase(doc: &Doc, ph: &[String]) -> bool {
    let Some(first) = doc.terms.get(&ph[0]) else { return false };
    first.iter().any(|&p| ph.iter().enumerate().skip(1).all(|(i, t)| doc.terms.get(t).is_some_and(|v| v.contains(&(p + i as u32)))))
}

impl Native {
    /// Brings the structure to the latest committed version; the version it reflects.
    fn text_sync(&self, ix: &TIndex, st: &mut State) -> Result<u64, Problem> {
        self.mem.state.native_read(|db, visible| -> Result<u64, Problem> {
            if st.applied == visible {
                return Ok(visible);
            }
            let mut changed = BTreeSet::new();
            let mut rebuild = st.applied == 0 || st.applied < db.gc_watermark();
            let mut from = st.applied;
            while !rebuild && from < visible {
                let entries = journal::entries(db, NATIVE_JOURNAL, from, visible, 64).map_err(internal)?;
                let Some(last) = entries.last() else { break };
                for e in &entries {
                    changed.extend(e.keys.iter().cloned());
                }
                from = last.version;
                rebuild = changed.len() > 100_000;
            }
            let mut snap = Snap { db, txn: Txn::new(visible) };
            if rebuild {
                st.tenants.clear();
                let mut scan = cursor(db, visible, NATIVE, b"")?;
                changed.clear();
                while scan.valid() {
                    changed.insert(scan.key().to_vec());
                    scan.advance()?;
                }
            }
            for k in changed {
                let Some((tenant, agg_name)) = Self::owner(&k) else { continue };
                if agg_name != ix.agg {
                    continue;
                }
                let agg = &self.aggs[&agg_name];
                let Ok(steps) = agg.steps_of(&k[agg.ns(&tenant).len()..]) else { continue };
                if steps.last().is_none_or(|s| s.ty != ix.ty) {
                    continue;
                }
                let doc = match snap.get(&k)? {
                    Some(raw) => match self.open_value_raw(&mut snap, agg, &tenant, &k, &raw, true)? {
                        Opened::Fields(fields, _) => ix.doc(&fields),
                        _ => None,
                    },
                    None => None,
                };
                st.tenants.entry(tenant).or_default().put(k, doc);
            }
            st.applied = visible;
            Ok(visible)
        })
    }

    pub(crate) fn text_search(&self, app: &App, caller: &Caller, name: &str, body: &BTreeMap<String, Json>) -> Result<Value, Problem> {
        self.local_only("text search")?;
        if let Some(k) = body.keys().find(|k| !matches!(k.as_str(), "query" | "filter" | "where" | "limit" | "budget" | "vector_index")) {
            return Err(inv(format!("unknown text search argument {k}")));
        }
        let view = self.view(app, caller)?;
        let ix = self.texts.indexes.get(name).ok_or_else(|| Problem::new(404, "not-found", "no such text index"))?;
        let agg = &self.aggs[&ix.agg];
        let ty = &agg.types[ix.ty];
        let text = match body.get("query") {
            Some(Json::Str(s)) if !s.trim().is_empty() && s.len() <= MAX_QUERY_BYTES => s.as_str(),
            _ => return Err(inv(format!("query: 1–{MAX_QUERY_BYTES} bytes of text"))),
        };
        let int = |n: &str, max: u64| -> Result<Option<u64>, Problem> {
            body.get(n)
                .map(|x| {
                    x.as_int()
                        .and_then(|i| u64::try_from(i).ok())
                        .filter(|v| (1..=max).contains(v))
                        .ok_or_else(|| inv(format!("{n}: expected an integer in 1..={max}")))
                })
                .transpose()
        };
        let limit = int("limit", MAX_LIMIT as u64)?.unwrap_or(10) as usize;
        let budget = int("budget", MAX_BUDGET)?.unwrap_or(MAX_BUDGET);
        let grant = self.admit(app, &view, &agg.name, Access::Search { budget: Some(budget) }, Some(false))?;
        if grant.observed {
            return Err(Problem::new(403, "forbidden", "text search needs a search grant"));
        }
        // The search grant names no fields: the get grants say what the caller sees of the type.
        let shown = get_decision(&view, agg, ix.ty);
        for f in &ix.fields {
            if !visible_field(&shown, f) || Self::mask_of(&view, agg, ty, f).is_some() {
                return Err(Problem::new(403, "forbidden", format!("text search needs the indexed field {f} to be visible and unmasked")));
            }
        }
        let filters = match body.get("filter") {
            Some(Json::Obj(o)) => Some(o),
            None => None,
            _ => return Err(inv("filter: expected an object")),
        };
        for (f, v) in filters.into_iter().flatten() {
            if ty.node.field(f).is_none()
                || matches!(v, Json::Obj(_) | Json::Arr(_) | Json::Null)
                || !visible_field(&shown, f)
                || Self::mask_of(&view, agg, ty, f).is_some()
            {
                return Err(inv(format!("filter {f}: expected a visible scalar field of {}", ty.tpath)).with("field", f.clone()));
            }
        }
        let cond: Option<Filter> = body.get("where").map(|j| Self::parse_where(&view, agg, ty, &shown, "where", j)).transpose()?;
        let tenant = view.tenant().to_string();
        let ns = agg.ns(&tenant);
        let q = parse_query(text, ix.stem);
        if q.terms.is_empty() && q.prefixes.is_empty() && q.phrases.is_empty() {
            return Err(inv("query has no searchable word"));
        }
        let restricted = Self::has_rows(&view, ty) || {
            let mut t = ix.ty;
            let mut rows = false;
            while let Some(p) = agg.types[t].parent {
                rows |= Self::has_rows(&view, &agg.types[p]);
                t = p;
            }
            rows
        };
        // Ranking works on the rows' keys; the read of each decides whether the caller may see it.
        // Under a rows rule every document is read to see which count: that is done on a copy
        // of what the query needs, not under the index lock, which all searches and tenants share.
        let (version, ranked) = 'ranked: {
            let mut st = ix.state.lock().unwrap();
            let version = self.text_sync(ix, &mut st)?;
            let Some(t) = st.tenants.get(&tenant) else { return Ok(self.text_reply(vec![], version, 0)) };
            if !restricted {
                break 'ranked (version, rank(t, &q, None));
            }
            let t = t.for_query(&q);
            drop(st);
            let mut keep = HashSet::new();
            for k in t.docs.keys() {
                #[cfg(test)]
                assert!(ix.state.try_lock().is_ok(), "documents are read under the index lock");
                if self.text_fetch(&view, agg, ix.ty, &tenant, version, k, None, filters, cond.as_ref())?.is_some() {
                    keep.insert(k.clone());
                }
            }
            (version, rank(&t, &q, Some(&keep)))
        };
        // The nodes in rank order, until `take` have been read and passed every check.
        let take = if body.contains_key("vector_index") { FUSE_DEPTH } else { limit };
        let mut found = vec![];
        for (k, score) in ranked {
            if found.len() >= take {
                break;
            }
            if let Some(fields) = self.text_fetch(&view, agg, ix.ty, &tenant, version, &k, Some(&ns), filters, cond.as_ref())? {
                found.push((k, score, fields));
            }
        }
        let nodes = self.mem.state.native_read(|db, visible| -> Result<Vec<Value>, Problem> {
            let _ = visible;
            let mut snap = Snap { db, txn: Txn::new(version) };
            let mut out = vec![];
            for (k, score, _) in &found {
                let steps = agg.steps_of(&k[ns.len()..])?;
                let path: Vec<_> = steps.iter().map(|s| PStep { ty: s.ty, key: Some(s.key.clone()), ord: None }).collect();
                let d = view.guard.check(&agg.guard_path(&path, None), &Access::Get);
                let Some(raw) = snap.get(k)? else { continue };
                let Some(mut node) = self.render(&view, &mut snap, agg, &steps, k, &raw, &d)? else { continue };
                node["score"] = json!(score);
                out.push(node);
            }
            Ok(out)
        })?;
        let mut nodes = nodes;
        let mut method = "bm25";
        if let Some(Json::Str(vi)) = body.get("vector_index") {
            // Hybrid: reciprocal rank fusion of this ranking and the vector index's (same query,
            // same conditions), by node path. A node in one list only keeps that list's term.
            let mut vb = BTreeMap::new();
            vb.insert("query".to_string(), Json::Str(text.to_string()));
            vb.insert("limit".to_string(), Json::Int(FUSE_DEPTH as i64));
            for n in ["filter", "where"] {
                if let Some(v) = body.get(n) {
                    vb.insert(n.to_string(), v.clone());
                }
            }
            let vix = self.vectors_index_type(vi).ok_or_else(|| inv(format!("vector_index {vi}: no such vector index")))?;
            if vix != (ix.agg.clone(), ix.ty) {
                return Err(inv(format!("vector_index {vi} is not on the type of text index {name}")));
            }
            let vres = self.vector_search(app, caller, vi, &vb)?;
            let mut fused: HashMap<String, (f64, Value)> = HashMap::new();
            for (rank, n) in nodes.iter().enumerate() {
                let p = n["path"].as_str().unwrap_or_default().to_string();
                let mut node = n.clone();
                node["text_rank"] = json!(rank + 1);
                fused.insert(p, (1.0 / (RRF_K + (rank + 1) as f64), node));
            }
            for (rank, n) in vres["results"].as_array().into_iter().flatten().enumerate() {
                let p = n["path"].as_str().unwrap_or_default().to_string();
                let add = 1.0 / (RRF_K + (rank + 1) as f64);
                let e = fused.entry(p).or_insert_with(|| (0.0, n.clone()));
                e.0 += add;
                e.1["vector_rank"] = json!(rank + 1);
                e.1["distance"] = n["distance"].clone();
            }
            let mut all: Vec<_> = fused.into_values().collect();
            all.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1["path"].as_str().cmp(&b.1["path"].as_str())));
            nodes = all
                .into_iter()
                .map(|(s, mut n)| {
                    n["score"] = json!(s);
                    n
                })
                .collect();
            method = "bm25+vector";
        }
        let (mut used, mut results) = (0, vec![]);
        for n in nodes.into_iter().take(limit) {
            let cost = ApproxTokens.count(&n.to_string()) as u64;
            if used + cost > budget {
                break;
            }
            used += cost;
            results.push(n);
        }
        let mut reply = self.text_reply(results, version, used);
        reply["search_method"] = json!(method);
        Ok(reply)
    }

    fn text_reply(&self, results: Vec<Value>, version: u64, used: u64) -> Value {
        json!({"results": results, "version": big(version), "applied_through": big(version), "tokens": used, "search_method": "bm25"})
    }

    /// The fields of the node at `key` when the caller may read it and it satisfies `filter`
    /// and `where`.
    #[allow(clippy::too_many_arguments)]
    fn text_fetch(
        &self,
        view: &super::View<'_>,
        agg: &Agg,
        ty_ix: usize,
        tenant: &str,
        version: u64,
        k: &[u8],
        _ns: Option<&[u8]>,
        filters: Option<&BTreeMap<String, Json>>,
        cond: Option<&Filter>,
    ) -> Result<Option<Vec<(String, Json)>>, Problem> {
        let ty = &agg.types[ty_ix];
        let ns = agg.ns(tenant);
        let relative = k.strip_prefix(&*ns).ok_or_else(|| internal("text node namespace"))?;
        let steps = agg.steps_of(relative)?;
        let path: Vec<PStep> = steps.iter().map(|s| PStep { ty: s.ty, key: Some(s.key.clone()), ord: None }).collect();
        let d = view.guard.check(&agg.guard_path(&path, None), &Access::Get);
        if !d.allowed || d.observed {
            return Ok(None);
        }
        let fields = self.mem.state.native_read(|db, _| -> Result<_, Problem> {
            let mut snap = Snap { db, txn: Txn::new(version) };
            let Some(raw) = snap.get(k)? else { return Ok(None) };
            let Opened::Fields(fields, _) = self.open_value(&mut snap, agg, tenant, k, &raw, true)? else { return Ok(None) };
            if !self.admits(view, &mut snap, ty, &fields)? || !self.ancestors_visible(view, &mut snap, agg, &steps, steps.len() - 1)? {
                return Ok(None);
            }
            Ok(Some(fields))
        })?;
        let Some(fields) = fields else { return Ok(None) };
        if let Some(o) = filters
            && !o.iter().all(|(f, x)| field(&fields, f).is_some_and(|v| v == x))
        {
            return Ok(None);
        }
        if let Some(c) = cond
            && (!c.fields().iter().all(|f| visible_field(&d, f) && Self::mask_of(view, agg, ty, f).is_none()) || !c.matches(&fields)?)
        {
            return Ok(None);
        }
        Ok(Some(fields))
    }
}

/// Documents matching the query, best first: BM25 over the terms (and prefix expansions); every
/// phrase must occur in a document. `keep` limits the corpus (and the candidates) to the
/// documents a restricted caller may read.
fn rank(t: &Tenant, q: &Q, keep: Option<&HashSet<Vec<u8>>>) -> Vec<(Vec<u8>, f64)> {
    let ok = |k: &Vec<u8>| keep.is_none_or(|s| s.contains(k));
    let (n, total) = match keep {
        None => (t.docs.len() as f64, t.total as f64),
        Some(s) => (s.len() as f64, s.iter().filter_map(|k| t.docs.get(k)).map(|d| f64::from(d.len)).sum()),
    };
    if n == 0.0 {
        return vec![];
    }
    let avg = (total / n).max(1.0);
    let mut terms: BTreeSet<&String> = q.terms.iter().collect();
    for p in &q.prefixes {
        terms.extend(t.postings.keys().filter(|k| k.starts_with(p.as_str())));
    }
    let mut score: HashMap<&Vec<u8>, f64> = HashMap::new();
    for term in &terms {
        let Some(post) = t.postings.get(*term) else { continue };
        let df = post.iter().filter(|k| ok(k)).count() as f64;
        if df == 0.0 {
            continue;
        }
        let idf = (1.0 + (n - df + 0.5) / (df + 0.5)).ln();
        for k in post.iter().filter(|k| ok(k)) {
            let d = &t.docs[k];
            let tf = d.terms[*term].len() as f64;
            *score.entry(k).or_insert(0.0) += idf * tf * (K1 + 1.0) / (tf + K1 * (1.0 - B + B * f64::from(d.len) / avg));
        }
    }
    // A query of phrases alone: candidates are the documents holding the phrase's first term.
    if terms.is_empty() {
        for ph in &q.phrases {
            for term in ph {
                if let Some(post) = t.postings.get(term) {
                    for k in post.iter().filter(|k| ok(k)) {
                        score.entry(k).or_insert(0.0);
                    }
                }
            }
        }
    }
    let mut out: Vec<_> = score.into_iter().filter(|(k, _)| q.phrases.iter().all(|ph| has_phrase(&t.docs[*k], ph))).map(|(k, s)| (k.clone(), s)).collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tenant(docs: &[(&str, &str)], stem: bool) -> Tenant {
        let ix = TIndex { agg: String::new(), ty: 0, fields: vec!["t".into()], stem, state: Mutex::default() };
        let mut t = Tenant::default();
        for (k, text) in docs {
            t.put(k.as_bytes().to_vec(), ix.doc(&[("t".into(), Json::Str((*text).into()))]));
        }
        t
    }

    fn keys(r: Vec<(Vec<u8>, f64)>) -> Vec<String> {
        r.into_iter().map(|(k, _)| String::from_utf8(k).unwrap()).collect()
    }

    // Expected values by hand from the BM25 definition in the module header: two documents,
    // one holding "rust" twice in four words, the other once in four words; the first scores higher.
    #[test]
    fn bm25_orders_by_frequency_and_length() {
        let t = tenant(&[("a", "rust rust code base"), ("b", "rust is not here"), ("c", "nothing relevant at all")], false);
        let r = rank(&t, &parse_query("rust", false), None);
        assert_eq!(keys(r.clone()), ["a", "b"]);
        // idf = ln(1 + (3 - 2 + 0.5) / (2 + 0.5)) = ln 1.6; a: tf 2, len 4, avg len 4 -> 2*2.2/(2+1.2).
        let want = 1.6f64.ln() * 2.0 * 2.2 / (2.0 + 1.2);
        assert!((r[0].1 - want).abs() < 1e-9, "{} vs {want}", r[0].1);
    }

    #[test]
    fn phrases_prefixes_and_stemming() {
        let t = tenant(&[("a", "the quick brown fox"), ("b", "brown quick fox"), ("c", "foxes running quickly")], true);
        assert_eq!(keys(rank(&t, &parse_query("\"quick brown\"", true), None)), ["a"]);
        assert_eq!(keys(rank(&t, &parse_query("fox*", true), None)), ["a", "b", "c"]);
        // "foxes" is cut to "fox", the stem of "fox" in every document; "running" stays apart.
        assert_eq!(keys(rank(&t, &parse_query("foxes", true), None)), ["a", "b", "c"]);
        assert_eq!(keys(rank(&t, &parse_query("running", true), None)), ["c"]);
        assert_eq!(keys(rank(&t, &parse_query("the", true), None)), Vec::<String>::new());
    }

    #[test]
    fn the_copy_for_a_query_ranks_as_the_index_does() {
        let t = tenant(&[("a", "the quick brown fox"), ("b", "brown quick fox"), ("c", "foxes running quickly")], true);
        for q in ["\"quick brown\"", "fox*", "running fox", "the"] {
            let q = parse_query(q, true);
            assert_eq!(rank(&t.for_query(&q), &q, None), rank(&t, &q, None));
        }
    }

    /// The assertion where documents are read is the test: a search under a rows rule reads
    /// them without the index lock.
    #[test]
    fn a_search_under_rows_reads_documents_outside_the_index_lock() {
        const SCHEMA: &str = r#"schema t version 1
aggregate Doc { key id: string(4)  1 branch: string(4)  2 body: text }
index body_text text on Doc(body) language en
profile svc for service "svc" {
  rows Doc where branch = $user.branch
  get Doc/{id}
  insert Doc
  search Doc by text budget 4000 tokens
}
"#;
        let d = std::env::temp_dir().join(format!("oliviadb-textix-rows-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let mem = std::sync::Arc::new(oliviadb_memory::Memory::open(oliviadb_memory::Config::new(&d, oliviadb_testkit::key("master-9"))).unwrap());
        let auth = crate::auth::AuthConfig { jwt: None, api_keys: vec![] };
        let app = crate::App::new(oliviadb_mcp::Core::new(mem), auth, std::sync::Arc::new(crate::MemoryOnly))
            .with_profiles(crate::AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
            .with_native_data()
            .unwrap();
        let caller = crate::auth::Caller {
            key_id: None,
            identity: oliviadb_mcp::Identity {
                tenant: "t".into(),
                principal: "svc".into(),
                teams: vec![],
                profiles: vec![oliviadb_mcp::Profile::Read, oliviadb_mcp::Profile::Memory],
            },
            user: None,
            attrs: [("branch".to_string(), "B1".to_string())].into_iter().collect(),
            method: "api-key",
        };
        let call = |path: &str, body: Value| {
            crate::native::handle(&app, &caller, "POST", path, &BTreeMap::new(), body.to_string().as_bytes())
                .unwrap()
                .unwrap_or_else(|e| panic!("{path}: {}", e.detail))
                .1
        };
        call("/v1/aggregates/Doc/D1", json!({"fields": {"branch": "B1", "body": "rust code"}}));
        let v = call("/v1/text-search/body_text", json!({"query": "rust", "budget": 4000}));
        assert_eq!(v["results"].as_array().unwrap().len(), 1, "{v}");
    }

    #[test]
    fn replacing_and_removing_a_document_equals_a_fresh_index() {
        let mut t = tenant(&[("a", "alpha beta"), ("b", "beta gamma")], false);
        let ix = TIndex { agg: String::new(), ty: 0, fields: vec!["t".into()], stem: false, state: Mutex::default() };
        t.put(b"a".to_vec(), ix.doc(&[("t".into(), Json::Str("delta".into()))]));
        t.put(b"b".to_vec(), None);
        let fresh = tenant(&[("a", "delta")], false);
        assert_eq!(t.total, fresh.total);
        assert_eq!(t.postings.keys().collect::<BTreeSet<_>>(), fresh.postings.keys().collect::<BTreeSet<_>>());
    }
}
