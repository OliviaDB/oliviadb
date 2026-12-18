// SPDX-License-Identifier: Apache-2.0
//! The index advisor: which lookup indexes a workload is missing, and which the schema pays
//! for in vain. The server counts, per query shape, how many records a read examined and how many
//! it returned, and per index how often a lookup read it. A shape is a node type and the fields
//! a `where` (or a SQL equality) named, never a value. Memory is bounded: at most
//! [`MAX_SHAPES`] shapes are kept, further new ones are only counted as dropped. The counters
//! start with the server and are not persisted.
//!
//! Read the report with `GET /v1/admin/index-advice`, `oliviadb indexes advise` or the MCP tool
//! `admin_index_advice`; all three need the admin profile.

use crate::native::{Agg, IdxSrc, IndexInfo, Native};
use crate::{App, Caller, Problem};
use oliviadb_core::sync::MutexExt;
use oliviadb_mcp::Profile;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

pub(crate) const PATH: &str = "/v1/admin/index-advice";
/// The most query shapes the server keeps counters for.
pub const MAX_SHAPES: usize = 1024;

#[derive(Hash, PartialEq, Eq, Clone)]
struct Shape {
    agg: String,
    ty: usize,
    /// Fields of the conditions, equalities first, each group sorted.
    fields: Vec<String>,
    /// Number of leading `fields` that are equalities.
    eq: usize,
    sql: bool,
}

#[derive(Default, Clone, Copy)]
struct Stat {
    calls: u64,
    examined: u64,
    returned: u64,
}

#[derive(Default)]
struct Inner {
    shapes: HashMap<Shape, Stat>,
    reads: HashMap<String, u64>,
    dropped: u64,
}

pub(crate) struct Usage {
    inner: Mutex<Inner>,
    since_ms: u64,
}

impl Default for Usage {
    fn default() -> Self {
        Usage { inner: Mutex::default(), since_ms: now_ms() }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

impl Usage {
    /// A read that went through every record of a type (or a range of it) and tested a condition
    /// on `fields` (`(name, is_equality)`) on each.
    pub(crate) fn scan(&self, agg: &str, ty: usize, fields: &[(String, bool)], sql: bool, examined: u64, returned: u64) {
        let mut eq: Vec<String> = fields.iter().filter(|f| f.1).map(|f| f.0.clone()).collect();
        let mut rest: Vec<String> = fields.iter().filter(|f| !f.1).map(|f| f.0.clone()).collect();
        eq.sort();
        eq.dedup();
        rest.sort();
        rest.dedup();
        rest.retain(|f| !eq.contains(f));
        if eq.len() + rest.len() == 0 {
            return;
        }
        let n = eq.len();
        eq.extend(rest);
        let shape = Shape { agg: agg.to_string(), ty, fields: eq, eq: n, sql };
        let mut g = self.inner.lock_ok();
        if !g.shapes.contains_key(&shape) && g.shapes.len() >= MAX_SHAPES {
            g.dropped += 1;
            return;
        }
        let s = g.shapes.entry(shape).or_default();
        s.calls += 1;
        s.examined += examined;
        s.returned += returned;
    }

    /// A read through the index `name`.
    pub(crate) fn read(&self, name: &str) {
        let mut g = self.inner.lock_ok();
        if let Some(n) = g.reads.get_mut(name) {
            *n += 1;
        } else {
            g.reads.insert(name.to_string(), 1);
        }
    }
}

fn part_names(agg: &Agg, ix: &IndexInfo) -> Vec<String> {
    ix.parts
        .iter()
        .map(|(src, _)| match src {
            IdxSrc::Key(i) => agg.types[ix.ty].key[*i].name.clone(),
            IdxSrc::Field(f, _) => f.clone(),
            // A function of a field (`lower(email)`) is not a lookup on the field itself: a name
            // no field has, so that such an index never counts as serving a shape.
            IdxSrc::Expr(..) => "<expression>".to_string(),
        })
        .collect()
}

impl Native {
    /// The advice from the counters of `u` against the indexes the schema declares.
    pub(crate) fn index_advice(&self, u: &Usage, min_examined: u64) -> Value {
        let g = u.inner.lock_ok();
        let mut missing = vec![];
        for (s, st) in &g.shapes {
            let Some(agg) = self.aggs.get(&s.agg) else { continue };
            let wasted = st.examined.saturating_sub(st.returned);
            if !s.sql && (st.examined < min_examined || wasted == 0) {
                continue;
            }
            let tpath = &agg.types[s.ty].tpath;
            let eq = &s.fields[..s.eq];
            // An index serves the shape when its first part is an equality of the shape and
            // every other part is a field the shape names.
            let served = self.indexes.iter().find(|ix| {
                ix.agg == s.agg && ix.ty == s.ty && ix.cond.is_none() && {
                    let p = part_names(agg, ix);
                    p.first().is_some_and(|f| eq.contains(f)) && p.iter().all(|f| s.fields.contains(f))
                }
            });
            let (action, index, suggestion) = match served {
                Some(ix) => ("use_lookup", Some(ix.name.clone()), format!("GET /v1/lookup/{}", ix.name)),
                None => {
                    let leaf = agg.types[s.ty].name.to_lowercase();
                    let name = format!("{leaf}_by_{}", s.fields.join("_"));
                    ("create_index", None, format!("index {name} on {tpath}({})", s.fields.join(", ")))
                }
            };
            missing.push(json!({"aggregate": s.agg, "type": tpath, "fields": s.fields, "equality_fields": s.eq,
                "via": if s.sql { "sql" } else { "listing" }, "calls": st.calls, "examined": st.examined, "returned": st.returned,
                "wasted": wasted, "action": action, "index": index, "suggestion": suggestion}));
        }
        missing.sort_by(|a, b| {
            let k = |v: &Value| (v["wasted"].as_u64().unwrap_or(0), v["calls"].as_u64().unwrap_or(0));
            k(b).cmp(&k(a)).then_with(|| a["suggestion"].as_str().cmp(&b["suggestion"].as_str()))
        });
        let mut unused = vec![];
        let mut redundant = vec![];
        let mut by_name: BTreeMap<&str, &IndexInfo> = BTreeMap::new();
        for ix in &self.indexes {
            by_name.insert(&ix.name, ix);
        }
        for ix in by_name.values() {
            let agg = &self.aggs[&ix.agg];
            let parts = part_names(agg, ix);
            let reads = g.reads.get(&ix.name).copied().unwrap_or(0);
            // A unique index is a constraint: it stays whether or not it is read.
            if reads == 0 && !ix.unique {
                unused.push(json!({"index": ix.name, "aggregate": ix.agg, "type": agg.types[ix.ty].tpath, "fields": parts, "reads": 0,
                    "action": "drop", "suggestion": format!("remove the index {} from the schema: no lookup read it and every write to the type maintains it", ix.name)}));
            }
            if ix.unique || ix.cond.is_some() {
                continue;
            }
            // Another index of the type that begins with all its parts serves every lookup this one does.
            let cover = by_name.values().find(|o| {
                o.name != ix.name && o.agg == ix.agg && o.ty == ix.ty && o.cond.is_none() && o.asynchronous == ix.asynchronous && {
                    let op = part_names(agg, o);
                    op.starts_with(&parts) && (op.len() > parts.len() || o.unique || o.name < ix.name)
                }
            });
            if let Some(o) = cover {
                redundant.push(json!({"index": ix.name, "covered_by": o.name, "aggregate": ix.agg, "type": agg.types[ix.ty].tpath, "fields": parts,
                    "action": "drop", "suggestion": format!("remove the index {}: {} begins with the same fields", ix.name, o.name)}));
            }
        }
        json!({"observed_since_ms": u.since_ms, "observed_ms": now_ms().saturating_sub(u.since_ms), "shapes_tracked": g.shapes.len(),
               "shapes_dropped": g.dropped, "min_examined": min_examined, "missing": missing, "unused": unused, "redundant": redundant})
    }
}

pub(crate) fn handle(app: &App, caller: &Caller, method: &str, q: &BTreeMap<String, String>) -> Result<(u16, Value), Problem> {
    if !caller.identity.profiles.contains(&Profile::Admin) {
        return Err(Problem::new(403, "forbidden", "index advice needs the admin profile"));
    }
    if method != "GET" {
        return Err(Problem::new(405, "method-not-allowed", "index advice uses GET"));
    }
    if let Some(k) = q.keys().find(|k| *k != "min_examined") {
        return Err(Problem::new(400, "invalid-request", format!("unknown parameter {k}")));
    }
    let min = match q.get("min_examined") {
        None => 100,
        Some(x) => x.parse::<u64>().map_err(|_| Problem::new(400, "invalid-request", "min_examined: a number"))?,
    };
    let n = app.native.as_ref().ok_or_else(|| Problem::new(404, "not-found", "this server serves no native aggregates"))?;
    Ok((200, n.index_advice(&app.metrics.usage, min)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shape_table_keeps_at_most_max_shapes_and_counts_the_rest() {
        let u = Usage::default();
        for i in 0..MAX_SHAPES + 5 {
            u.scan("A", 0, &[(format!("f{i}"), true)], false, 10, 1);
        }
        // A shape already kept still counts after the table is full.
        u.scan("A", 0, &[("f0".into(), true)], false, 10, 1);
        let g = u.inner.lock_ok();
        assert_eq!((g.shapes.len(), g.dropped), (MAX_SHAPES, 5));
        assert_eq!(g.shapes.values().map(|s| s.calls).sum::<u64>(), MAX_SHAPES as u64 + 1);
    }

    #[test]
    fn equalities_come_first_and_a_shape_is_the_same_whatever_the_order() {
        let u = Usage::default();
        u.scan("A", 0, &[("b".into(), false), ("z".into(), true), ("a".into(), true)], false, 1, 1);
        u.scan("A", 0, &[("a".into(), true), ("z".into(), true), ("b".into(), false)], false, 1, 1);
        let g = u.inner.lock_ok();
        assert_eq!(g.shapes.len(), 1);
        let (s, st) = g.shapes.iter().next().unwrap();
        assert_eq!((s.fields.clone(), s.eq, st.calls), (vec!["a".to_string(), "z".into(), "b".into()], 2, 2));
    }
}
