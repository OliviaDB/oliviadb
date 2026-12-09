// SPDX-License-Identifier: Apache-2.0
//! Writes of native nodes: insert, update, delete, as one optimistic transaction
//! ([`oliviadb_core::otx`]) per request. In the same transaction: the layout registration of a
//! type's first write, the twins' ordinals, references (checked to exist; `on delete`
//! rules applied when their target goes: `restrict` refuses, `cascade` deletes the
//! referring node, `keep` leaves it), synchronous index entries (a unique one refuses a
//! second node with its key), the data subject's key, and the profile's transaction
//! scope over every aggregate record the transaction writes (cascades included).

use super::keys::{Ord, PStep, Src, Step, internal, inv};
use super::{Agg, Native, Opened, View, big, problem_of, store::Transaction};
use crate::auth::Caller;
use crate::{App, Problem};
use oliviadb_core::json::Json;

use oliviadb_schema::codec::dsl_source;
use oliviadb_schema::guard::Access;
use oliviadb_schema::ir::OnDelete;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering;

/// One write of a request.
#[derive(Debug, Clone)]
pub struct WriteOp {
    pub op: String,
    pub path: String,
    pub fields: Option<BTreeMap<String, Json>>,
    /// Inserting a twin: `"first"`, `"last"` (the default), `{"before": <level>}` or
    /// `{"after": <level>}` (a twin's `key~ordinal`).
    pub position: Option<Json>,
    /// `unchanged`: the version since which the node must not have changed.
    pub since: Option<u64>,
    /// `delete`: a node that does not exist is no error (nothing is deleted).
    pub if_exists: bool,
    /// `update`: numbers added to the node's current values in the transaction (a
    /// relative update, `balance = balance + x`), field by field.
    pub add: Option<BTreeMap<String, Json>>,
}

impl WriteOp {
    pub fn from_body(op: &str, path: &str, o: &BTreeMap<String, Json>) -> Result<WriteOp, Problem> {
        let fields = match o.get("fields") {
            None => None,
            Some(Json::Obj(f)) => Some(f.clone()),
            Some(_) => return Err(inv("fields: an object")),
        };
        let since = match o.get("since") {
            None => None,
            Some(x) => Some(
                x.as_int()
                    .map(|i| i as u64)
                    .or_else(|| x.as_str().and_then(|s| s.parse().ok()))
                    .ok_or_else(|| inv("since: a version (a number, or a decimal string)"))?,
            ),
        };
        let add = match o.get("add") {
            None => None,
            Some(Json::Obj(f)) => Some(f.clone()),
            Some(_) => return Err(inv("add: an object")),
        };
        let if_exists = match o.get("if_exists") {
            None => false,
            Some(x) => x.as_bool().ok_or_else(|| inv("if_exists: true or false"))?,
        };
        Ok(WriteOp { op: op.to_string(), path: path.to_string(), fields, position: o.get("position").cloned(), since, if_exists, add })
    }
}

/// What a transaction has done so far.
#[derive(Default)]
pub(crate) struct Batch {
    pub results: Vec<Value>,
    /// Aggregate records written: (aggregate, root key).
    pub records: BTreeSet<(String, String)>,
}

impl Native {
    pub(crate) fn write(&self, app: &App, caller: &Caller, ops: &[WriteOp]) -> Result<Value, Problem> {
        if !caller.identity.profiles.contains(&oliviadb_mcp::Profile::Memory) {
            return Err(Problem::new(403, "forbidden", "writes need the memory scope (oliviadb.memory)"));
        }
        if ops.is_empty() {
            return Err(inv("no operations"));
        }
        let v = self.view(app, caller)?;
        let mut parsed = vec![];
        for o in ops {
            let (agg, steps, list) = self.parse(&o.path, false)?;
            let access = match o.op.as_str() {
                "insert" => {
                    if let Some(t) = list
                        && (!agg.types[t].key.is_empty() || steps.is_empty() && agg.types[t].parent.is_none() && !agg.types[t].key.is_empty())
                    {
                        return Err(inv(format!("{}: an insert of a keyed node names its key", o.path)));
                    }
                    Access::Insert
                }
                "update" => Access::Update { fields: o.fields.iter().chain(o.add.iter()).flat_map(|f| f.keys().cloned()).collect() },
                "delete" => Access::Delete,
                // Insert or update, whichever applies: either grant admits the request
                // here; the transaction checks the one it uses.
                "put" => {
                    let upd = Access::Update { fields: o.fields.as_ref().map(|f| f.keys().cloned().collect()).unwrap_or_default() };
                    let gp = agg.guard_path(&steps, list);
                    if v.guard.check(&gp, &Access::Insert).allowed { Access::Insert } else { upd }
                }
                "read" if self.external() => {
                    super::need(caller, oliviadb_mcp::Profile::Read, "reads need the read scope (oliviadb.read)")?;
                    if o.fields.is_some() || o.position.is_some() || o.since.is_some() || o.if_exists || o.add.is_some() {
                        return Err(inv("transaction read accepts only a path"));
                    }
                    parsed.push((agg, steps, list));
                    continue;
                }
                // A precondition: the node is as it was at version `since` (a read).
                "unchanged" => {
                    self.local_only("unchanged")?;
                    if o.since.is_none() {
                        return Err(inv(format!("unchanged {}: since missing", o.path)));
                    }
                    Access::Get
                }
                x => return Err(inv(format!("op {x:?}: insert, update, put, delete or unchanged"))),
            };
            if o.op != "insert" && o.op != "put" && (list.is_some() || steps.is_empty()) {
                return Err(inv(format!("{}: a write names one node (the path ends with its key)", o.path)));
            }
            if o.add.is_some() && o.op != "update" {
                return Err(inv("add: updates only"));
            }
            if let (Some(f), Some(a)) = (&o.fields, &o.add)
                && let Some(both) = a.keys().find(|k| f.contains_key(*k))
            {
                return Err(inv(format!("{both}: in fields and in add")));
            }
            if o.op != "delete" && o.op != "unchanged" && o.fields.is_none() && o.add.is_none() {
                return Err(inv(format!("{} {}: fields missing", o.op, o.path)));
            }
            if o.position.is_some() && o.op != "insert" && o.op != "put" {
                return Err(inv("position: inserts of twins only"));
            }
            if o.if_exists && o.op != "delete" {
                return Err(inv("if_exists: deletes only"));
            }
            let gp = agg.guard_path(&steps, list);
            let d = v.guard.check(&gp, &access);
            if !d.allowed {
                return Err(problem_of(&d));
            }
            Native::observe(app, &v, &gp, &d);
            parsed.push((agg, steps, list));
        }
        let q = v.guard.quota(super::now_ms());
        if !q.allowed {
            return Err(problem_of(&q));
        }
        Native::observe(app, &v, &ops[0].path, &q);
        let limits = app.access.as_ref().map(|a| a.txn.clone()).unwrap_or_default();
        let r = self.transact(|tx| {
            let mut registered = vec![];
            // The schema the data is written with, so that a later schema keeps its codes.
            if !self.deployed_recorded.load(Ordering::Relaxed) {
                tx.put(&super::rk(b"deployed", b""), &self.deployed)?;
            }
            let mut b = Batch::default();
            for (o, (agg, steps, list)) in ops.iter().zip(&parsed) {
                if o.op == "read" {
                    // Results stay staged until the backend validates the entire attempt.
                    let mut value = match self.get_with(app, caller, &o.path, &BTreeMap::new(), None, Some(tx)) {
                        Ok(rep) => rep.into_value(),
                        Err(p) if p.status == 404 => Value::Null,
                        Err(p) => return Err(p),
                    };
                    // Only the outer reply's confirmed commit version is meaningful.
                    if let Some(node) = value.as_object_mut() {
                        node.remove("version");
                    }
                    b.results.push(json!({"op": "read", "path": o.path, "value": value}));
                } else {
                    self.apply(&v, tx, &mut b, &mut registered, o, agg, steps, *list)?;
                }
            }
            // The server's limits (spec server-limits.md 7), then the profile's scope
            // (spec/schema.md 6.2): records counted with cascades and reference rules.
            if b.records.len() > limits.max_records as usize {
                app.count_txn_refused(413);
                return Err(Problem::new(
                    413,
                    "txn-too-large",
                    format!("one transaction writes {} records; this server's txn_limits.max_records is {}", b.records.len(), limits.max_records),
                ));
            }
            let bytes = tx.write_bytes();
            if bytes > limits.max_bytes {
                app.count_txn_refused(413);
                return Err(Problem::new(
                    413,
                    "txn-too-large",
                    format!("one transaction writes {bytes} bytes; this server's txn_limits.max_bytes is {}", limits.max_bytes),
                ));
            }
            let d = v.guard.txn(&b.records.iter().cloned().collect::<Vec<_>>(), limits.default_records);
            if !d.allowed {
                app.count_txn_refused(d.status);
                return Err(problem_of(&d));
            }
            Native::observe(app, &v, &ops[0].path, &d);
            Ok((b.results, b.records, registered))
        });
        match r {
            Ok(((results, records, registered), rep)) => {
                self.deployed_recorded.store(true, Ordering::Relaxed);
                app.count_txn(records.len(), &rep);
                if records.len() > 1 {
                    // The audit entry of a transaction across records (spec server-limits.md 7).
                    app.audit_txn(json!({
                        "ts_ms": super::now_ms(),
                        "event": "txn",
                        "tenant": v.caller.identity.tenant,
                        "principal": v.caller.identity.principal,
                        "profile": v.guard.profile.name,
                        "purpose": v.guard.profile.purpose,
                        "records": records.iter().map(|(a, k)| json!([a, k])).collect::<Vec<_>>(),
                        "version": rep.version.to_string(),
                        "attempts": rep.attempts,
                    }));
                }
                // Layouts the transaction registered are known from now on.
                for (aname, ty, number) in registered {
                    let t = &self.aggs[&aname].types[ty];
                    self.codecs.write().unwrap().insert(number, t.codec.clone());
                    t.layout.store(number, Ordering::Relaxed);
                }
                Ok(json!({"results": results, "version": big(rep.version), "attempts": rep.attempts}))
            }
            Err(e) => Err(e),
        }
    }

    /// The layout number of a type's current layout, registered by this transaction if
    /// it is not yet.
    fn layout_no(&self, tx: &mut dyn Transaction, agg: &Agg, ty: usize, reg: &mut Vec<(String, usize, u32)>) -> Result<u32, Problem> {
        let t = &agg.types[ty];
        match t.layout.load(Ordering::Relaxed) {
            0 => {
                let number = super::register(tx, &t.layout_def, &dsl_source(&agg.name, &t.tpath, &agg.source))
                    .map_err(|e| if e.kind == "internal" { internal(format!("layout registry: {}", e.detail)) } else { e })?;
                reg.push((agg.name.clone(), ty, number));
                Ok(number)
            }
            n => Ok(n),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply(
        &self,
        v: &View,
        tx: &mut dyn Transaction,
        b: &mut Batch,
        reg: &mut Vec<(String, usize, u32)>,
        o: &WriteOp,
        agg: &Agg,
        psteps: &[PStep],
        list: Option<usize>,
    ) -> Result<(), Problem> {
        let tenant = v.tenant().to_string();
        let insert = o.op == "insert" || o.op == "put";
        let (mut steps, mut unnamed) = agg.resolve(tx, &tenant, psteps, insert)?;
        if let Some(lt) = list {
            steps.push(Step { ty: lt, key: vec![], ord: None });
            unnamed = true;
        }
        let n = steps.len();
        let ty = &agg.types[steps[n - 1].ty];
        if insert && agg.twin(steps[n - 1].ty) && unnamed {
            steps[n - 1].ord = Some(self.place(tx, agg, &tenant, &steps, o.position.as_ref())?);
        } else if o.position.is_some() {
            return Err(inv("position: only for a new twin (a path without ~ordinal)"));
        }
        let path = agg.path_text(&steps);
        let missing = || Problem::new(404, "not-found", format!("{path}: not found"));
        if !self.ancestors_visible(v, tx, agg, &steps, n - 1)? {
            return Err(missing());
        }
        if o.op == "unchanged" {
            let k = agg.key(&tenant, &steps)?;
            let since = o.since.unwrap();
            if since > tx.read_ts() {
                return Err(Problem::new(412, "not-yet-visible", format!("unchanged {path}: version {since} is newer than this transaction reads")));
            }
            let then =
                tx.get_at(&k, since)?.ok_or_else(|| Problem::new(410, "gone", format!("unchanged {path}: version {since} is older than the versions kept")))?;
            if tx.get(&k)? != then {
                return Err(Problem::new(412, "precondition-failed", format!("{path} changed since version {since}")));
            }
            b.results.push(json!({"op": "unchanged", "path": path}));
            return Ok(());
        }
        if n > 1 && tx.get(&agg.key(&tenant, &steps[..n - 1])?)?.is_none() {
            return Err(Problem::new(404, "not-found", format!("{path}: the parent {} does not exist", agg.path_text(&steps[..n - 1]))));
        }
        let k = agg.key(&tenant, &steps)?;
        let old = tx.get(&k)?;
        let old_fields = match &old {
            Some(s) => match self.open_value(tx, agg, &tenant, &k, s, true)? {
                Opened::Fields(f, _) if self.admits(v, ty, &f) => Some(f),
                _ => return Err(missing()),
            },
            None => None,
        };
        b.records.insert((agg.name.clone(), agg.seg_text(&steps[0])));
        // put: an update when the node exists, an insert when not; the grant of the one
        // it is.
        let op = match o.op.as_str() {
            "put" => {
                let (op, access) = match &old {
                    Some(_) => ("update", Access::Update { fields: o.fields.as_ref().map(|f| f.keys().cloned().collect()).unwrap_or_default() }),
                    None => ("insert", Access::Insert),
                };
                let d = v.guard.check(&agg.guard_path(psteps, list), &access);
                if !d.allowed {
                    return Err(problem_of(&d));
                }
                if op == "update" && o.position.is_some() {
                    return Err(inv("position: the node exists"));
                }
                op
            }
            x => x,
        };
        let new = match op {
            "insert" => {
                if old.is_some() {
                    return Err(Problem::new(409, "conflict", format!("{path}: the node exists")));
                }
                o.fields.clone().unwrap()
            }
            "update" => {
                let mut cur: BTreeMap<String, Json> = old_fields.clone().ok_or_else(missing)?.into_iter().collect();
                let none = BTreeMap::new();
                let given = o.fields.as_ref().unwrap_or(&none);
                for (f, x) in given {
                    cur.insert(f.clone(), x.clone());
                }
                if let Some(add) = &o.add {
                    let types = ty.codec.fields();
                    for (f, d) in add {
                        let t = types.iter().find(|x| &x.name == f).ok_or_else(|| inv(format!("add {f}: no such field of {path}")))?;
                        let now = cur.get(f).ok_or_else(|| inv(format!("add {f}: {path} has no value of it")))?;
                        let sum = oliviadb_schema::codec::add_value(&t.ty, now, d).map_err(|e| inv(format!("add {f}: {e}")))?;
                        cur.insert(f.clone(), sum);
                    }
                }
                let known: Vec<String> = ty.codec.names().map(String::from).collect();
                cur.retain(|f, _| known.contains(f));
                // A new discriminator value: the old case's fields go, the new case's come
                // from the request.
                if let Err(e) = ty.codec.encode(&cur)
                    && e.contains("does not select")
                {
                    let in_case: Vec<String> = ty.codec.fields().into_iter().filter(|f| f.in_case).map(|f| f.name).collect();
                    cur.retain(|f, _| given.contains_key(f) || !in_case.contains(f));
                }
                cur
            }
            _ => {
                if old.is_none() && o.if_exists {
                    b.results.push(json!({"op": "delete", "path": path, "deleted": 0}));
                    return Ok(());
                }
                if old.is_none() {
                    return Err(missing());
                }
                let deleted = self.delete_tree(tx, b, &tenant, agg, &k, false)?;
                b.results.push(json!({"op": "delete", "path": path, "deleted": deleted}));
                return Ok(());
            }
        };
        let mut new = new;
        let targets = self.check_refs(tx, agg, &tenant, &steps, &mut new)?;
        let data = ty.codec.encode(&new).map_err(inv)?;
        let shown: Vec<(String, Json)> = new.into_iter().collect();
        if !self.admits(v, ty, &shown) {
            return Err(Problem::new(
                403,
                "forbidden",
                format!("{}: {path}: the profile's rows do not admit what this write leaves", oliviadb_mcp::REFUSED_BY_PROFILE),
            ));
        }
        // Index and reference entries: the old ones go, the new ones come.
        let mut old_e = vec![];
        if let Some(f) = &old_fields {
            old_e = self.index_entries(agg, &tenant, &steps, &k, f, Some(false))?;
            for (field, t) in self.ref_targets(agg, &tenant, &steps, f)? {
                old_e.push((super::index::ref_key(&tenant, &t, &k), field.into_bytes()));
            }
        }
        let mut new_e = self.index_entries(agg, &tenant, &steps, &k, &shown, Some(false))?;
        for (field, t) in targets {
            new_e.push((super::index::ref_key(&tenant, &t, &k), field.into_bytes()));
        }
        for (ek, _) in &old_e {
            if !new_e.iter().any(|(nk, _)| nk == ek) {
                tx.delete(ek)?;
            }
        }
        for (ek, ev) in &new_e {
            if let Some(ix) = super::index::unique_of(self, &tenant, ek)
                && let Some(have) = tx.get(ek)?
                && have != k
            {
                return Err(Problem::new(
                    409,
                    "conflict",
                    format!("{path}: unique index {ix}: another node has this key ({})", self.node_path(&tenant, &have)),
                ));
            }
            tx.put(ek, ev)?;
        }
        let layout = self.layout_no(tx, agg, steps[n - 1].ty, reg)?;
        let stored = self.seal(agg, &tenant, &steps, &k, layout, &data)?;
        tx.put(&k, &stored)?;
        // The listing index entry (spec/schema.md 4.8): with the node's insert, and on an
        // update only when an included field changes.
        if let Some(l) = &ty.listing {
            let changed = |f: &String| {
                let o = old_fields.as_ref().and_then(|o| o.iter().find(|(n, _)| n == f).map(|(_, v)| v));
                let nw = shown.iter().find(|(n, _)| n == f).map(|(_, v)| v);
                o != nw
            };
            if old_fields.is_none() || l.include.iter().any(changed) {
                let ek = self.listing_key(agg, &tenant, steps[n - 1].ty, &k);
                let ev = if l.include.is_empty() {
                    vec![]
                } else if l.all {
                    stored.clone()
                } else {
                    let part = super::rows::redact(&ty.codec, &data, &l.zero)?;
                    self.seal(agg, &tenant, &steps, &k, layout, &part)?
                };
                tx.put(&ek, &ev)?;
            }
        }
        b.results.push(json!({"op": op, "path": path}));
        Ok(())
    }

    /// The listing index entry's key of a node of type `ty` (its key `k`).
    pub(crate) fn listing_key(&self, agg: &Agg, tenant: &str, ty: usize, k: &[u8]) -> Vec<u8> {
        let ns = agg.ns(tenant).len();
        [super::index::listing_prefix(tenant, &agg.name, agg.core.types[ty].code), k[ns..].to_vec()].concat()
    }

    /// The path of a stored node key (any aggregate of the tenant).
    pub(crate) fn node_path(&self, tenant: &str, k: &[u8]) -> String {
        let rest = &k[super::NATIVE.len() + tenant.len() + 1..];
        let Some(z) = rest.iter().position(|&b| b == 0) else { return "?".into() };
        let Some(agg) = std::str::from_utf8(&rest[..z]).ok().and_then(|a| self.aggs.get(a)) else { return "?".into() };
        agg.steps_of(&k[agg.ns(tenant).len()..]).map(|s| agg.path_text(&s)).unwrap_or_else(|_| "?".into())
    }

    /// The ordinal of a new twin: at the end (default), at the start, or before or after a
    /// named twin of the same key.
    fn place(&self, tx: &mut dyn Transaction, agg: &Agg, tenant: &str, steps: &[Step], position: Option<&Json>) -> Result<Vec<u8>, Problem> {
        let n = steps.len();
        let s = &steps[n - 1];
        let tw = agg.twins(tx, tenant, &steps[..n - 1], s.ty, &s.key)?;
        let ns = agg.ns(tenant).len();
        let ords: Vec<Vec<u8>> = tw.iter().map(|(k, _)| Ok(agg.steps_of(&k[ns..])?.pop().unwrap().ord.unwrap())).collect::<Result<_, Problem>>()?;
        let at = |seg: &Json| -> Result<usize, Problem> {
            let seg = seg.as_str().ok_or_else(|| inv("position: before/after a twin's key~ordinal"))?;
            let p = agg.parse_seg(s.ty, seg, false)?;
            let Some(Ord::Exact(o)) = p.ord else { return Err(inv("position: name the twin by ~ordinal")) };
            if p.key.as_ref() != Some(&s.key) {
                return Err(inv("position: a twin with the same key"));
            }
            ords.iter().position(|x| *x == o).ok_or_else(|| Problem::new(404, "not-found", "position: no such twin"))
        };
        let between = |lo: Option<&Vec<u8>>, hi: Option<&Vec<u8>>| oliviadb_core::pathkey::ordinal_between(lo.map(|x| x.as_slice()), hi.map(|x| x.as_slice()));
        Ok(match position {
            None => between(ords.last(), None),
            Some(Json::Str(w)) if w == "last" => between(ords.last(), None),
            Some(Json::Str(w)) if w == "first" => between(None, ords.first()),
            Some(Json::Obj(o)) if o.len() == 1 && o.contains_key("before") => {
                let i = at(&o["before"])?;
                between(i.checked_sub(1).map(|j| &ords[j]), Some(&ords[i]))
            }
            Some(Json::Obj(o)) if o.len() == 1 && o.contains_key("after") => {
                let i = at(&o["after"])?;
                between(Some(&ords[i]), ords.get(i + 1))
            }
            _ => return Err(inv("position: \"first\", \"last\", {\"before\": ...} or {\"after\": ...}")),
        })
    }

    /// Delete a node and its subtree, its index and reference entries, and apply the
    /// `on delete` rules of references to what goes (`erasure`: a data subject's
    /// erasure, which no reference can stop). The number of nodes deleted.
    pub(crate) fn delete_tree(&self, tx: &mut dyn Transaction, b: &mut Batch, tenant: &str, agg: &Agg, root: &[u8], erasure: bool) -> Result<usize, Problem> {
        let mut work: Vec<(String, Vec<u8>)> = vec![(agg.name.clone(), root.to_vec())];
        let mut gone: Vec<Vec<u8>> = vec![];
        let mut count = 0;
        while let Some((aname, top)) = work.pop() {
            if gone.iter().any(|g| top.starts_with(g)) {
                continue;
            }
            let agg = &self.aggs[&aname];
            let end = oliviadb_core::pathkey::prefix_successor(&top);
            let nodes = Src::scan(tx, &top, end.as_deref())?;
            gone.push(top.clone());
            let ns = agg.ns(tenant).len();
            for (k, stored) in &nodes {
                let steps = agg.steps_of(&k[ns..])?;
                b.records.insert((agg.name.clone(), agg.seg_text(&steps[0])));
                if let Opened::Fields(f, _) = self.open_value(tx, agg, tenant, k, stored, true)? {
                    for (ek, _) in self.index_entries(agg, tenant, &steps, k, &f, Some(false))? {
                        tx.delete(&ek)?;
                    }
                    for (_, t) in self.ref_targets(agg, tenant, &steps, &f)? {
                        tx.delete(&super::index::ref_key(tenant, &t, k))?;
                    }
                }
                tx.delete(k)?;
                if agg.types[steps.last().unwrap().ty].listing.is_some() {
                    tx.delete(&self.listing_key(agg, tenant, steps.last().unwrap().ty, k))?;
                }
                count += 1;
                // Nodes that refer to this one.
                let rp = super::index::ref_prefix(tenant, k);
                let end = oliviadb_core::pathkey::prefix_successor(&rp);
                for (rk, field) in Src::scan(tx, &rp, end.as_deref())? {
                    let referrer = rk[rp.len()..].to_vec();
                    if gone.iter().any(|g| referrer.starts_with(g)) {
                        continue;
                    }
                    let Some((ra, rty)) = self.type_of(tenant, &referrer) else { continue };
                    let field = String::from_utf8_lossy(&field).into_owned();
                    let rule = ra.types[rty].refs.iter().find(|r| r.field == field).map(|r| r.on_delete).unwrap_or(OnDelete::Keep);
                    match rule {
                        _ if erasure => {}
                        OnDelete::Restrict => {
                            return Err(Problem::new(
                                409,
                                "conflict",
                                format!("{} is referred to by {} ({field}, on delete restrict)", self.node_path(tenant, k), self.node_path(tenant, &referrer)),
                            ));
                        }
                        OnDelete::Cascade => work.push((ra.name.clone(), referrer)),
                        OnDelete::Keep => {}
                    }
                }
            }
        }
        Ok(count)
    }

    /// The aggregate and type of a stored node key.
    pub(crate) fn type_of(&self, tenant: &str, k: &[u8]) -> Option<(&Agg, usize)> {
        let rest = k.get(super::NATIVE.len() + tenant.len() + 1..)?;
        let z = rest.iter().position(|&b| b == 0)?;
        let agg = self.aggs.get(std::str::from_utf8(&rest[..z]).ok()?)?;
        let steps = agg.steps_of(&k[agg.ns(tenant).len()..]).ok()?;
        Some((agg, steps.last()?.ty))
    }

    /// Check the references a node's fields make: each target must exist; values are
    /// rewritten in their canonical form. Returns (field, target key) of each.
    fn check_refs(
        &self,
        src: &mut dyn Src,
        agg: &Agg,
        tenant: &str,
        steps: &[Step],
        fields: &mut BTreeMap<String, Json>,
    ) -> Result<Vec<(String, Vec<u8>)>, Problem> {
        let ty = &agg.types[steps.last().unwrap().ty];
        let mut out = vec![];
        for r in &ty.refs {
            let Some(Json::Str(val)) = fields.get(&r.field).cloned() else { continue };
            if val.is_empty() {
                continue;
            }
            let (ta, tsteps) = self.ref_resolve(agg, tenant, steps, r, &val)?;
            let tk = ta.key(tenant, &tsteps)?;
            if src.get(&tk)?.is_none() {
                return Err(inv(format!("{}: {} refers to {}, which does not exist", ty.tpath, r.field, ta.path_text(&tsteps))));
            }
            let canon = self.ref_text(ta, r, &tsteps);
            fields.insert(r.field.clone(), Json::Str(canon));
            out.push((r.field.clone(), tk));
        }
        Ok(out)
    }
}
