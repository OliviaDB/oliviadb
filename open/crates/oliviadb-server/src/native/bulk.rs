// SPDX-License-Identifier: Apache-2.0

use super::{
    Native,
    keys::{Ord, Src},
    rk,
    write::WriteOp,
};
use crate::{
    App, Problem,
    auth::Caller,
    bulk::{forbidden, invalid},
};
use oliviadb_schema::guard::Access;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

// The binary point key is disjoint from native nodes, secondary indexes and layouts.
fn job_key(caller: &Caller, job: &str) -> Vec<u8> {
    let identity = json!([caller.identity.tenant, caller.identity.principal, job]);
    rk(b"bulk-load/", &Sha256::digest(identity.to_string()))
}

const COMMITTED: &str = "bulk-batch-committed";

struct Checkpoint<'a> {
    source: &'a [u8],
    offset: u64,
    next: u64,
    digest: &'a [u8],
}

impl<'a> Checkpoint<'a> {
    fn decode(value: &'a [u8], source: &str) -> Result<Self, Problem> {
        let v: &[u8; 112] = value.try_into().map_err(|_| Problem::new(500, "internal", "invalid bulk checkpoint"))?;
        let c = Self {
            source: &v[..64],
            offset: u64::from_be_bytes(v[64..72].try_into().unwrap()),
            next: u64::from_be_bytes(v[72..80].try_into().unwrap()),
            digest: &v[80..],
        };
        if c.source != source.as_bytes() {
            return Err(Problem::new(409, "bulk-source-mismatch", "that bulk load job belongs to another input"));
        }
        Ok(c)
    }

    fn encode(&self) -> Vec<u8> {
        [self.source, &self.offset.to_be_bytes(), &self.next.to_be_bytes(), self.digest].concat()
    }
}

/// The state of one page of a wildcard or tree export: the pattern (`names` of the types,
/// `specs` of the keys between them, `*` for every key), the records so far and the version
/// every listing of the page is read at.
struct Walk {
    limit: usize,
    n: usize,
    tree: bool,
    names: Vec<String>,
    specs: Vec<String>,
    as_of: Option<String>,
    version: Value,
    out: Vec<Value>,
}

impl Walk {
    fn full(&self) -> bool {
        self.out.len() >= self.limit
    }
}

impl Native {
    /// One bounded page of an export: a plain listing, or (`tree`, or a `*` in a key position)
    /// the walk of [`Walk`], which pages across listings with the path of the last record as
    /// its cursor (issue 294).
    pub(crate) fn bulk_read(&self, app: &App, caller: &Caller, path: &str, q: &BTreeMap<String, String>, tree: bool) -> Result<Value, Problem> {
        let segs: Vec<&str> = path.trim_matches('/').split('/').collect();
        if !tree && !segs.iter().any(|s| s.contains('*')) {
            return self.bulk_list(app, caller, path, q);
        }
        if segs.len().is_multiple_of(2) {
            return Err(invalid("path: a wildcard or tree export names a type listing (an odd number of segments, ending in a type name)"));
        }
        if segs.iter().step_by(2).any(|s| s.contains('*')) || segs.iter().skip(1).step_by(2).any(|s| s.contains('*') && *s != "*") {
            return Err(invalid("path: * stands for a whole key, in the place of a key"));
        }
        let limit: usize = q["limit"].parse().map_err(|_| invalid("invalid bulk limit"))?;
        let n = segs.len() / 2;
        let mut w = Walk {
            limit,
            n,
            tree,
            names: segs.iter().step_by(2).map(|s| s.to_string()).collect(),
            specs: segs.iter().skip(1).step_by(2).map(|s| s.to_string()).collect(),
            as_of: q.get("as_of").cloned(),
            version: Value::Null,
            out: vec![],
        };
        let cursor: Option<Vec<String>> = q.get("after").map(|a| a.trim_matches('/').split('/').map(String::from).collect());
        if let Some(c) = &cursor {
            let ok = c.len().is_multiple_of(2) && c.len() >= 2 * (n + 1);
            let ok = ok && c.iter().step_by(2).zip(&w.names).all(|(a, b)| a == b);
            let ok = ok && (0..n).all(|i| w.specs[i] == "*" || c.get(2 * i + 1) == Some(&w.specs[i]));
            if !ok {
                return Err(invalid("after: not a record path of this export (use the next of the previous page)"));
            }
        }
        // The cursor, from the first key on.
        let cur: Option<&[String]> = cursor.as_deref().map(|c| &c[1..]);
        let first = w.names[0].clone();
        self.walk_level(app, caller, &mut w, 0, "", &first, q, cur)?;
        let next = if w.out.len() >= w.limit { w.out.last().map(|r| r["path"].clone()) } else { None };
        Ok(json!({"nodes": w.out, "next": next, "version": w.version}))
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_level(
        &self,
        app: &App,
        caller: &Caller,
        w: &mut Walk,
        i: usize,
        parent: &str,
        tname: &str,
        q: &BTreeMap<String, String>,
        cur: Option<&[String]>,
    ) -> Result<(), Problem> {
        if w.full() {
            return Ok(());
        }
        let lp = if parent.is_empty() { tname.to_string() } else { format!("{parent}/{tname}") };
        let (emit, descend) = (i >= w.n, i < w.n || w.tree);
        if i < w.n && w.specs[i] != "*" {
            let node = format!("{lp}/{}", w.specs[i]);
            return self.walk_children(app, caller, w, i, &node, q, cur.map(|c| &c[1..]));
        }
        let mut after: Option<String> = None;
        if let Some(c) = cur {
            // The record the cursor names was sent; what is below it is not, nor what follows it.
            let node = format!("{lp}/{}", c[0]);
            if descend {
                self.walk_children(app, caller, w, i, &node, q, Some(&c[1..]))?;
            }
            after = Some(c[0].clone());
        }
        let chunk = if descend { 32 } else { w.limit };
        while !w.full() {
            let mut lq = BTreeMap::new();
            lq.insert("limit".to_string(), chunk.min(w.limit - w.out.len()).max(1).to_string());
            if let Some(a) = w.as_of.clone().or_else(|| q.get("as_of").cloned()) {
                lq.insert("as_of".into(), a);
            }
            if let Some(a) = &after {
                lq.insert("after".into(), a.clone());
            }
            let page = self.bulk_list(app, caller, &lp, &lq)?;
            if w.as_of.is_none() {
                w.as_of = Some(page["version"].as_str().map_or_else(|| page["version"].to_string(), String::from));
            }
            w.version = page["version"].clone();
            for r in page["nodes"].as_array().ok_or_else(|| Problem::new(500, "internal", "bulk listing returned no nodes"))? {
                if w.full() {
                    return Ok(());
                }
                let path = r["path"].as_str().ok_or_else(|| Problem::new(500, "internal", "bulk listing returned no path"))?.to_string();
                if emit {
                    w.out.push(json!({"path": path, "fields": r["fields"]}));
                }
                if descend {
                    self.walk_children(app, caller, w, i, &path, q, None)?;
                }
            }
            match page["next"].as_str() {
                Some(n) => after = Some(n.to_string()),
                None => break,
            }
        }
        Ok(())
    }

    /// The child listings of one node, in schema order, from the type the cursor names on.
    #[allow(clippy::too_many_arguments)]
    fn walk_children(
        &self,
        app: &App,
        caller: &Caller,
        w: &mut Walk,
        i: usize,
        node: &str,
        q: &BTreeMap<String, String>,
        rest: Option<&[String]>,
    ) -> Result<(), Problem> {
        let types: Vec<String> = if i < w.n {
            vec![w.names[i + 1].clone()]
        } else if w.tree {
            let (agg, steps, _) = self.parse(node, false)?;
            let ty = steps.last().ok_or_else(|| Problem::new(500, "internal", "bulk walk: empty node path"))?.ty;
            agg.types[ty].children.iter().map(|c| agg.types[*c].name.clone()).collect()
        } else {
            vec![]
        };
        let (start, cur) = match rest.filter(|r| !r.is_empty()) {
            Some(r) => {
                let p = types.iter().position(|t| *t == r[0]).ok_or_else(|| invalid("after: not a record path of this export"))?;
                if r.len() < 2 {
                    return Err(invalid("after: not a record path of this export"));
                }
                (p, Some(&r[1..]))
            }
            None => (0, None),
        };
        for (j, t) in types.iter().enumerate().skip(start) {
            self.walk_level(app, caller, w, i + 1, node, t, q, if j == start { cur } else { None })?;
        }
        Ok(())
    }

    fn bulk_list(&self, app: &App, caller: &Caller, path: &str, q: &BTreeMap<String, String>) -> Result<Value, Problem> {
        self.local_only("bulk export")?;
        let v = self.view(app, caller)?;
        if v.guard.profile.observe {
            return Err(forbidden("bulk export needs an enforcing access profile"));
        }
        let at = v.guard.consistency(app.provider.freshness(), true);
        if !at.allowed {
            return Err(super::problem_of(&at));
        }
        let (agg, steps, listing) = self.parse(path, false)?;
        let ty = listing.ok_or_else(|| invalid("bulk export path must name a type listing"))?;
        let limit: u64 = q["limit"].parse().map_err(|_| invalid("invalid bulk limit"))?;
        let check = |ty: usize, decision: oliviadb_schema::guard::Decision| -> Result<(), Problem> {
            if !decision.allowed {
                return Err(super::problem_of(&decision));
            }
            let t = &agg.types[ty];
            // Raw key parts appear in paths and in the page cursor. Refuse rather than
            // produce either an unusable masked path or a side channel via `next`.
            if t.key.iter().any(|k| {
                Self::mask_of(&v, agg, t, &k.name).is_some()
                    || decision.fields.as_ref().is_some_and(|f| !f.contains(&k.name))
                    || decision.except.contains(&k.name)
            }) {
                return Err(forbidden("bulk export needs unmasked path keys"));
            }
            Ok(())
        };
        for (i, step) in steps.iter().enumerate() {
            check(step.ty, v.guard.check(&agg.guard_path(&steps[..=i], None), &Access::Get))?;
        }
        check(ty, v.guard.check(&agg.guard_path(&steps, listing), &Access::List { limit: Some(limit) }))?;
        self.get_as(app, caller, path, q, None).map(super::Reply::into_value)
    }

    pub(crate) fn bulk_status(&self, app: &App, caller: &Caller, job: &str, source: &str) -> Result<Value, Problem> {
        let v = self.view(app, caller)?;
        if v.guard.profile.observe {
            return Err(forbidden("bulk load needs an enforcing access profile"));
        }
        let key = job_key(caller, job);
        let next = self.read_at(None, |mut s, _| {
            let value = s.get(&key)?;
            value.as_deref().map(|b| Checkpoint::decode(b, source).map(|p| p.next)).transpose().map(|p| p.unwrap_or(0))
        })?;
        Ok(json!({"next": next.to_string()}))
    }

    pub(crate) fn bulk_load(&self, app: &App, caller: &Caller, job: &str, source: &str, offset: u64, records: &[Value]) -> Result<Value, Problem> {
        let v = self.view(app, caller)?;
        if v.guard.profile.observe {
            return Err(forbidden("bulk load needs an enforcing access profile"));
        }
        let next = offset.checked_add(records.len() as u64).ok_or_else(|| invalid("offset overflow"))?;
        let key = job_key(caller, job);
        let digest = Sha256::digest(serde_json::to_vec(records).map_err(|e| invalid(e.to_string()))?);
        let checkpoint = Checkpoint { source: source.as_bytes(), offset, next, digest: &digest };
        let gate = |tx: &mut dyn super::Transaction| -> Result<(), Problem> {
            let expected = match tx.get(&key)? {
                Some(value) => {
                    let prev = Checkpoint::decode(&value, source)?;
                    if prev.offset == offset && prev.next == next && prev.digest == digest.as_slice() {
                        return Err(Problem::new(409, COMMITTED, "this batch already committed"));
                    }
                    prev.next
                }
                None => 0,
            };
            if offset != expected {
                return Err(Problem::new(409, "bulk-offset-mismatch", format!("expected bulk offset {expected}")));
            }
            tx.put(&key, &checkpoint.encode())
        };
        let ops = records
            .iter()
            .map(|r| {
                let obj = r.as_object().filter(|o| o.len() == 2).ok_or_else(|| invalid("record: expected path and fields"))?;
                let path = obj.get("path").and_then(Value::as_str).ok_or_else(|| invalid("record.path: a path"))?;
                let fields = obj.get("fields").and_then(Value::as_object).ok_or_else(|| invalid("record.fields: an object"))?;
                let (_, steps, listing) = self.parse(path, false)?;
                if listing.is_some() || steps.iter().any(|s| matches!(s.ord, Some(Ord::Pos(_) | Ord::Unnamed))) {
                    return Err(invalid("bulk load records must name exact paths, including any twin ordinal"));
                }
                let raw = serde_json::to_vec(&json!({"fields": fields})).map_err(|e| invalid(e.to_string()))?;
                WriteOp::from_body("insert", path, &super::body_obj(&raw)?)
            })
            .collect::<Result<Vec<_>, _>>()?;
        match self.write_gated(app, &v, &ops, None, None, Some(&gate)) {
            Ok(_) => Ok(json!({"next": next.to_string(), "replayed": false})),
            Err(p) if p.kind == COMMITTED => Ok(json!({"next": next.to_string(), "replayed": true})),
            Err(p) => Err(p),
        }
    }
}
