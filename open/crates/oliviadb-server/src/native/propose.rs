// SPDX-License-Identifier: Apache-2.0
//! Proposals (`spec/schema.md` 6.3): an agent with `propose` grants submits a change set
//! (inserts, updates, deletes, across aggregates within its profile's transaction scope);
//! a principal whose profile says `approve proposals of <profile>` lists and inspects it
//! (the difference against the current records, under the inspector's own profile) and
//! approves or rejects it. Approval applies the change set as one transaction, under the
//! author's `propose` grants as direct ones, against the versions the proposal read; a node
//! that changed since refuses it, and the proposal is marked stale.
//!
//! A proposal is a record of the native store (`prop/<tenant> NUL <id>`), a pending one has
//! an entry in the pending index (`propq/...`), so a listing of the review queue reads the
//! queue, not every proposal ever made. The values of the operations on a record with a data
//! subject are sealed under the subject's key, so that an erasure leaves nothing to read.

use super::keys::{Ord, Src, Step, internal, inv, unpct};
use super::store::Transaction;
use super::write::{Dry, UNNAMED, WriteOp, scrubbed, unnamed};
use super::{Native, Opened, View, big, body_obj, need, now_ms, problem_of, rk, text_of};
use crate::auth::Caller;
use crate::{App, Problem};
use oliviadb_core::json::Json;
use oliviadb_schema::guard::Access;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

/// How long a proposal waits for a decision when it says nothing: a week; the longest it
/// may ask for: 30 days.
pub const DEFAULT_TTL_MS: u64 = 7 * 86_400_000;
pub const MAX_TTL_MS: u64 = 30 * 86_400_000;
const MAX_REASON: usize = 2000;
const MAX_LIST: usize = 1000;
/// The most expired proposals one listing closes (the rest go on the next one).
const MAX_PRUNE: usize = 256;

fn pk(tenant: &str, id: &str) -> Vec<u8> {
    rk(b"prop/", format!("{tenant}\0{id}").as_bytes())
}
fn qk(tenant: &str, id: &str) -> Vec<u8> {
    rk(b"propq/", format!("{tenant}\0{id}").as_bytes())
}
/// The keys `[start, end)` of a tenant's entries of a kind.
fn range(kind: &[u8], tenant: &str) -> (Vec<u8>, Vec<u8>) {
    (rk(kind, format!("{tenant}\0").as_bytes()), rk(kind, format!("{tenant}\u{1}").as_bytes()))
}

/// A JSON value as text with its numbers as given (a decimal keeps its digits).
fn jtext(j: &Json) -> String {
    let mut out = vec![];
    jwrite(&mut out, j);
    String::from_utf8(out).unwrap_or_default()
}
fn jwrite(out: &mut Vec<u8>, j: &Json) {
    match j {
        Json::Num(s) => out.extend_from_slice(s.as_bytes()),
        Json::Arr(a) => {
            out.push(b'[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                jwrite(out, x);
            }
            out.push(b']');
        }
        Json::Obj(o) => {
            out.push(b'{');
            for (i, (k, x)) in o.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                super::write_str(out, k);
                out.push(b':');
                jwrite(out, x);
            }
            out.push(b'}');
        }
        other => super::write_sv(out, other),
    }
}

fn status_of(rec: &Value, now: u64) -> String {
    let s = rec["status"].as_str().unwrap_or("");
    if s == "pending" && rec["expires_ms"].as_u64().is_some_and(|e| e <= now) { "expired".into() } else { s.into() }
}

/// Who the caller is to a proposal.
#[derive(PartialEq, Eq, Clone, Copy)]
enum Role {
    Author,
    Approver,
}

fn role(v: &View, rec: &Value) -> Option<Role> {
    if rec["author"].as_str() == Some(v.caller.identity.principal.as_str()) {
        Some(Role::Author)
    } else if rec["profile"].as_str().is_some_and(|p| v.guard.approves(p)) {
        Some(Role::Approver)
    } else {
        None
    }
}

fn not_found(id: &str) -> Problem {
    Problem::new(404, "not-found", format!("proposal {id}: not found"))
}

/// The records a stored refusal names through a field, read back from its sentence as the
/// members [`Native::hidden_links`] takes.
fn linked_in(detail: &str) -> Problem {
    let mut p = Problem::new(409, "conflict", String::new());
    let after = |mark: &str| detail.split_once(mark).map(|(_, rest)| rest);
    if let Some((head, chain)) = detail.split_once(" would close a cycle: ") {
        let field = head.rsplit_once(": ").map_or(head, |(_, f)| f);
        let chain = chain.split(" (").next().unwrap_or(chain);
        return p.with("cycle", chain.split(" -> ").map(String::from).collect::<Vec<_>>()).with("field", field.to_string());
    }
    let found = if let Some(rest) = after("another node has this key (") {
        let index = after("unique index ").and_then(|r| r.split_once(':')).map(|(name, _)| name);
        rest.split_once(')').map(|(path, _)| path).zip(index).map(|(path, ix)| (path, "index", ix))
    } else if let Some(rest) = after(" is referred to by ").or_else(|| after("how ").filter(|r| r.contains(" refers to this node ("))) {
        let end = if rest.contains(" refers to this node (") { " refers to this node (" } else { " (" };
        rest.split_once(end).and_then(|(path, r)| r.split_once([',', ')']).map(|(field, _)| (path, "field", field)))
    } else {
        after("cascades into ")
            .and_then(|rest| rest.split_once(" ("))
            .and_then(|(path, r)| r.split_once(',').and_then(|(rule, _)| rule.rsplit_once('.')).map(|(_, field)| (path, "field", field)))
    };
    if let Some((path, name, value)) = found {
        p = p.with("existing", path).with(name, value.to_string());
    }
    p
}

impl Native {
    fn load(&self, src: &mut dyn Src, tenant: &str, id: &str) -> Result<Option<Value>, Problem> {
        match src.get(&pk(tenant, id))? {
            None => Ok(None),
            Some(b) => serde_json::from_slice(&b).map(Some).map_err(|e| internal(format!("proposal {id}: {e}"))),
        }
    }

    fn put_rec(tx: &mut dyn Transaction, tenant: &str, rec: &Value) -> Result<(), Problem> {
        let id = rec["id"].as_str().unwrap_or_default();
        tx.put(&pk(tenant, id), &serde_json::to_vec(rec).map_err(internal)?)?;
        if rec["status"] == "pending" {
            tx.put(&qk(tenant, id), b"")?;
        } else {
            tx.delete(&qk(tenant, id))?;
        }
        Ok(())
    }

    /// The key of the data subject a node path belongs to, when its aggregate has subjects.
    fn subject_key(&self, tenant: &str, path: &str, create: bool) -> Result<Option<[u8; 32]>, Problem> {
        let (agg, psteps, _) = self.parse(path, false)?;
        if !agg.subject {
            return Ok(None);
        }
        let seg = path.trim_matches('/').split('/').nth(1).ok_or_else(|| inv(format!("{path}: names no record")))?;
        let text = unpct(seg)?;
        let root = Step { ty: 0, key: vec![oliviadb_schema::codec::key_from_text(&agg.types[0].key[0].ty, &text).map_err(inv)?], ord: None };
        let _ = psteps;
        let id = Self::subject_kek(agg, tenant, &root);
        match self.mem.keys.kek(&id, create) {
            Ok(k) => Ok(Some(k)),
            Err(oliviadb_memory::crypto::CryptoError::Shredded(_)) if !create => Ok(None),
            Err(e) => Err(Problem::key_store("key store", e)),
        }
    }

    /// The operations as stored: the body of each (fields, add, position) as text, sealed
    /// under the subject's key for an aggregate with subjects.
    fn seal_ops(&self, tenant: &str, id: &str, ops: &[(String, String, String)]) -> Result<Vec<Value>, Problem> {
        let mut out = vec![];
        for (i, (op, path, body)) in ops.iter().enumerate() {
            let mut o = json!({"op": op, "path": path});
            match self.subject_key(tenant, path, true)? {
                Some(k) => {
                    let sealed = oliviadb_memory::crypto::seal_raw(&k, body.as_bytes(), format!("{id}:{i}").as_bytes());
                    o["sealed"] = json!(oliviadb_memory::crypto::b64url(&sealed));
                }
                None => o["body"] = json!(body),
            }
            out.push(o);
        }
        Ok(out)
    }

    /// The operations of a stored proposal as requests; `None` for one whose subject was
    /// erased (its values are gone).
    fn open_ops(&self, tenant: &str, id: &str, rec: &Value) -> Result<Vec<Option<WriteOp>>, Problem> {
        let mut out = vec![];
        for (i, o) in rec["ops"].as_array().map(|a| a.as_slice()).unwrap_or(&[]).iter().enumerate() {
            let (op, path) = (o["op"].as_str().unwrap_or_default(), o["path"].as_str().unwrap_or_default());
            if o["erased"] == true {
                out.push(None);
                continue;
            }
            let text = if let Some(b) = o["body"].as_str() {
                b.to_string()
            } else if let Some(s) = o["sealed"].as_str() {
                let Some(k) = self.subject_key(tenant, path, false)? else {
                    out.push(None);
                    continue;
                };
                let raw = oliviadb_memory::crypto::unb64url(s).ok_or_else(|| internal("proposal: sealed operation"))?;
                match oliviadb_memory::crypto::open_raw(&k, &raw, format!("{id}:{i}").as_bytes()) {
                    Ok(p) => String::from_utf8(p).map_err(internal)?,
                    Err(_) => {
                        out.push(None);
                        continue;
                    }
                }
            } else {
                return Err(internal("proposal: an operation without a body"));
            };
            let body = body_obj(text.as_bytes())?;
            let mut w = WriteOp::from_body(op, path, &body)?;
            w.base = rec["base_version"].as_str().and_then(|s| s.parse().ok()).or_else(|| rec["base_version"].as_u64());
            out.push(Some(w));
        }
        Ok(out)
    }

    fn audit_proposal(&self, app: &App, v: &View, event: &str, rec: &Value, extra: Value) {
        let mut e = json!({
            "ts_ms": now_ms(), "event": event, "tenant": v.caller.identity.tenant, "principal": v.caller.identity.principal,
            "profile": v.guard.profile.name, "proposal": rec["id"], "author": rec["author"], "author_profile": rec["profile"],
            "reason": rec["reason"], "records": rec["records"],
        });
        if let (Some(o), Some(x)) = (e.as_object_mut(), extra.as_object()) {
            o.extend(x.clone());
        }
        if app.audit_proposal_redacted {
            // `audit_proposal_text: "redacted"`: the free text may hold personal data, as SQL text
            // may; the log keeps its size and a keyed digest (HMAC-SHA-256, a key the log does not
            // hold) to match it with the proposal. An unkeyed hash of a short text can be reversed
            // by guessing (OliviaDB/oliviadb#598).
            if let Some(o) = e.as_object_mut() {
                for k in ["reason", "decision", "error"] {
                    if let Some(Value::String(t)) = o.remove(k) {
                        let d: String = oliviadb_memory::crypto::hmac(&app.audit_digest_key, t.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
                        o.insert(format!("{k}_bytes"), json!(t.len()));
                        o.insert(format!("{k}_hmac_sha256"), json!(d));
                    }
                }
            }
        }
        app.audit_txn(e);
    }

    // ---- submit ----

    /// `POST /v1/proposals`: `{"reason", "expires_in"?, "ops": [{"op": "insert|update|delete", "path", "fields"...}]}`.
    pub(crate) fn propose(&self, app: &App, caller: &Caller, o: &BTreeMap<String, Json>) -> Result<Value, Problem> {
        self.local_only("proposals")?;
        need(caller, oliviadb_mcp::Profile::Memory, "a proposal needs the write scope (oliviadb.write)")?;
        let v = self.view(app, caller)?;
        let name = &v.guard.profile.name;
        if !v.guard.profile.grants.iter().any(|g| g.propose) {
            return Err(Problem::new(403, "forbidden", format!("{}: profile {name} has no propose grant", oliviadb_mcp::REFUSED_BY_PROFILE)));
        }
        let q = v.guard.quota(now_ms());
        if !q.allowed {
            return Err(problem_of(&q));
        }
        if let Some(k) = o.keys().find(|k| !matches!(k.as_str(), "reason" | "expires_in" | "ops")) {
            return Err(inv(format!("proposal: unknown field {k:?} (takes: reason, expires_in, ops)")));
        }
        let reason = o
            .get("reason")
            .and_then(|x| x.as_str())
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .ok_or_else(|| inv("reason: why the change is proposed (a text)"))?;
        if reason.chars().count() > MAX_REASON {
            return Err(inv(format!("reason: at most {MAX_REASON} characters")));
        }
        let ttl = match o.get("expires_in") {
            None => DEFAULT_TTL_MS,
            Some(Json::Int(s)) if *s > 0 => (*s as u64).saturating_mul(1000),
            Some(Json::Str(t)) => {
                oliviadb_schema::ir::duration_ms(t).filter(|m| *m > 0).ok_or_else(|| inv("expires_in: seconds, or a duration such as 12h or 2d"))?
            }
            Some(_) => return Err(inv("expires_in: seconds, or a duration such as 12h or 2d")),
        };
        if ttl > MAX_TTL_MS {
            return Err(inv("expires_in: at most 30d"));
        }
        let Some(Json::Arr(list)) = o.get("ops") else { return Err(inv("ops: an array")) };
        let limits = app.access.as_ref().map(|a| a.txn.clone()).unwrap_or_default();
        if list.is_empty() || list.len() > limits.max_records as usize {
            return Err(inv(format!("ops: 1 to {} operations", limits.max_records)));
        }
        let mut wops = vec![];
        let mut stored = vec![];
        for x in list {
            let Json::Obj(x) = x else { return Err(inv("ops[]: objects")) };
            let op = x.get("op").and_then(|v| v.as_str()).ok_or_else(|| inv("ops[].op missing"))?;
            let path = x.get("path").and_then(|v| v.as_str()).ok_or_else(|| inv("ops[].path missing"))?;
            if !matches!(op, "insert" | "update" | "delete") {
                return Err(inv(format!("op {op:?}: a proposal holds insert, update and delete")));
            }
            // A twin named by position (`@n`) is the node there now, and another one later: the
            // proposal keeps the node, by its ordinal (issue 122; spec/schema.md 6.3).
            let pinned = self.pin_twins(v.tenant(), path)?;
            let path = pinned.as_str();
            let (agg, steps, lst) = self.parse(path, false)?;
            let access = match op {
                "insert" => Access::Insert,
                "update" => Access::Update {
                    fields: x
                        .get("fields")
                        .into_iter()
                        .chain(x.get("add"))
                        .filter_map(|f| if let Json::Obj(f) = f { Some(f.keys().cloned()) } else { None })
                        .flatten()
                        .collect(),
                },
                _ => Access::Delete,
            };
            let d = v.guard.check_propose(&agg.guard_path(&steps, lst), &access);
            if !d.allowed {
                return Err(problem_of(&d));
            }
            let mut body = x.clone();
            body.remove("op");
            body.remove("path");
            wops.push(WriteOp::from_body(op, path, x)?);
            stored.push((op.to_string(), path.to_string(), jtext(&Json::Obj(body))));
        }
        // The change set is tried under the author's proposing grants as direct ones: every
        // check and limit of a write, then dropped. Its read version is the base.
        let av = View { guard: Arc::new(v.guard.applying()), caller, tkey: v.tkey, via: None };
        let mut slot: Option<Dry> = None;
        self.write_view(app, &av, &wops, None, Some(&mut slot))?;
        let (_, records, base) = slot.ok_or_else(|| internal("a dry run left nothing"))?;
        let now = now_ms();
        let random = oliviadb_memory::crypto::random::<6>();
        let id = format!("pr_{now:013}_{}", random.iter().map(|b| format!("{b:02x}")).collect::<String>());
        let tenant = caller.identity.tenant.clone();
        let rec = json!({
            "id": id, "status": "pending", "author": caller.identity.principal, "profile": name,
            "user": caller.attrs, "reason": reason, "created_ms": now, "expires_ms": now + ttl,
            "base_version": big(base), "records": records.iter().map(|(a, k)| json!([a, k])).collect::<Vec<_>>(),
            "ops": self.seal_ops(&tenant, &id, &stored)?,
        });
        self.transact(|tx| Self::put_rec(tx, &tenant, &rec))?;
        self.audit_proposal(app, &v, "proposal.submit", &rec, json!({"operations": wops.len()}));
        Ok(self.brief(&v, &rec, now))
    }

    /// The path with every twin named by position (`@n`) named by its ordinal (`~hex`), as the
    /// twins stand now; a path without `@n` is returned as it is. A position nobody holds is
    /// 404, as for a write.
    fn pin_twins(&self, tenant: &str, path: &str) -> Result<String, Problem> {
        let (agg, steps, list) = self.parse(path, false)?;
        if !steps.iter().any(|s| matches!(s.ord, Some(Ord::Pos(_)))) {
            return Ok(path.to_string());
        }
        let resolved = self.read_at(None, |mut src, _| agg.resolve(&mut src, tenant, &steps, true).map(|(r, _)| r))?;
        let mut text = agg.path_text(&resolved);
        if let Some(t) = list {
            text.push('/');
            text.push_str(&agg.types[t].name);
        }
        Ok(text)
    }

    /// Whether the rows of the viewer's profile admit everything the proposal touches, as
    /// they stand now. One that does not is, to this viewer, a proposal that does not exist:
    /// its reason, records and paths say what the rows hide (`spec/schema.md` 6.3, 6.5). An
    /// insert not yet made is judged by the fields it would write. A record that is gone
    /// cannot be judged: the proposal stays with a viewer who has the attributes it was
    /// submitted with.
    fn in_rows(&self, v: &View, src: &mut dyn Src, rec: &Value) -> Result<bool, Problem> {
        if v.guard.profile.rows.is_empty() {
            return Ok(true);
        }
        let tenant = v.tenant();
        let ops = self.open_ops(tenant, rec["id"].as_str().unwrap_or_default(), rec)?;
        // An erased operation names no record any more (`ops` holds `None` for it).
        for (o, w) in rec["ops"].as_array().map(|a| a.as_slice()).unwrap_or(&[]).iter().zip(&ops) {
            let Some(path) = o["path"].as_str() else { continue };
            let Ok((agg, psteps, list)) = self.parse(path, false) else { return Ok(false) };
            let insert = o["op"] == "insert";
            let (steps, _) = match agg.resolve(src, tenant, &psteps, insert) {
                Ok(x) => x,
                Err(p) if p.status == 404 => {
                    if !submitted_alike(v, rec) {
                        return Ok(false);
                    }
                    continue;
                }
                Err(p) => return Err(p),
            };
            // The ancestors as far as they still exist must be admitted; below the first one
            // that is gone nothing can be judged.
            let above = steps.len() - usize::from(list.is_none());
            let mut there = 0;
            while there < above && src.get(&agg.key(tenant, &steps[..there + 1])?)?.is_some() {
                there += 1;
            }
            if !self.ancestors_visible(v, src, agg, &steps, there)? {
                return Ok(false);
            }
            if there < above {
                if !submitted_alike(v, rec) {
                    return Ok(false);
                }
                continue;
            }
            // The type of the node the operation is about: a list's members, else the last step's.
            let Some(ty) = list.or_else(|| steps.last().map(|s| s.ty)) else { return Ok(false) };
            let ty_info = &agg.types[ty];
            if !Self::has_rows(v, ty_info) {
                continue;
            }
            if list.is_none() {
                let k = agg.key(tenant, &steps)?;
                if let Some(stored) = src.get(&k)? {
                    match self.open_value(src, agg, tenant, &k, &stored, true)? {
                        Opened::Fields(f, _) if self.admits(v, src, ty_info, &f)? => continue,
                        _ => return Ok(false),
                    }
                }
            }
            let admitted = match w {
                Some(w) if insert => {
                    let fields: Vec<(String, Json)> = w.fields.iter().flatten().map(|(k, x)| (k.clone(), x.clone())).collect();
                    self.admits(v, src, ty_info, &fields)?
                }
                _ => submitted_alike(v, rec),
            };
            if !admitted {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// A proposal as listed. An approver sees the keys of the records the proposal touches
    /// only where its own profile grants get on the record; the author knows its own.
    fn brief(&self, v: &View, rec: &Value, now: u64) -> Value {
        let records = if role(v, rec) == Some(Role::Approver) { self.gettable_records(v, rec) } else { rec["records"].clone() };
        let mut s = json!({
            "id": rec["id"], "status": status_of(rec, now), "profile": rec["profile"], "author": rec["author"], "reason": rec["reason"],
            "created_ms": rec["created_ms"], "expires_ms": rec["expires_ms"], "base_version": rec["base_version"],
            "operations": rec["ops"].as_array().map_or(0, |a| a.len()), "records": records,
        });
        for k in ["decided_by", "decided_profile", "decided_ms", "decision", "error", "applied_version"] {
            if !rec[k].is_null() {
                s[k] = rec[k].clone();
            }
        }
        s
    }

    /// The records of a proposal (`[aggregate, key]`) the viewer's profile may get.
    fn gettable_records(&self, v: &View, rec: &Value) -> Value {
        let keep = |r: &Value| -> bool {
            let (Some(a), Some(k)) = (r[0].as_str(), r[1].as_str()) else { return false };
            self.parse(&format!("{}/{}", super::keys::pct_encode(a), super::keys::pct_encode(k)), false)
                .is_ok_and(|(agg, ps, l)| v.guard.check(&agg.guard_path(&ps, l), &Access::Get).allowed)
        };
        Value::Array(rec["records"].as_array().into_iter().flatten().filter(|r| keep(r)).cloned().collect())
    }

    /// A refusal of the change set as `v` may be told it. It was tried under the author's
    /// profile, and an approver need not see what the author does: a node's path stays only
    /// when the viewer's own profile reads it. The author is told everything.
    fn told(&self, v: &View, rec: &Value, mut p: Problem) -> Problem {
        if role(v, rec) == Some(Role::Author) {
            return p;
        }
        // The grant on a reference field decides who is told its value, not the grant on the
        // record it names. A stored error is a sentence only: it is read for both.
        for ty in self.aggs.values().flat_map(|a| &a.types) {
            for r in &ty.refs {
                let before = format!("{}: {} refers to ", ty.tpath, r.field);
                let Some(from) = p.detail.find(&before).map(|i| i + before.len()) else { continue };
                let rest = &p.detail[from..];
                let Some(len) = rest.find(", which does not exist").or_else(|| rest.find(" by index ")) else { continue };
                let written: Vec<&str> = rec["ops"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|o| o["path"].as_str())
                    .filter(|path| {
                        self.parse(path, false).is_ok_and(|(agg, ps, l)| l.or_else(|| ps.last().map(|s| s.ty)).is_some_and(|i| agg.types[i].tpath == ty.tpath))
                    })
                    .collect();
                if written.is_empty() || !written.iter().all(|path| self.sees_fields(v, path, &[&r.field])) {
                    p.detail.replace_range(from..from + len, UNNAMED);
                    p.members.retain(|(n, _)| *n != "target");
                }
            }
        }
        let mut denied = self.hidden_links(v, &[], &p);
        denied.extend(self.hidden_links(v, &[], &linked_in(&p.detail)));
        let mut may_name = |path: &str| {
            // Without row rules the grant says it, also of a node that has since gone.
            !denied.iter().any(|d| d == path)
                && self.parse(path, false).is_ok_and(|(agg, ps, l)| v.guard.check(&agg.guard_path(&ps, l), &Access::Get).allowed)
                && (v.guard.profile.rows.is_empty() || self.would_read(v, path))
        };
        let aggs: Vec<&str> = self.aggs.keys().map(String::as_str).collect();
        p.detail = unnamed(&p.detail, &aggs, &mut may_name);
        p.members = std::mem::take(&mut p.members).into_iter().filter_map(|(n, x)| Some((n, scrubbed(x, &aggs, &mut may_name)?))).collect();
        p
    }

    /// The stored `error` of a closed proposal, in the same way.
    fn told_error(&self, v: &View, rec: &Value, out: &mut Value) {
        if let Some(e) = out["error"].as_str() {
            let e = self.told(v, rec, Problem::new(409, "proposal-stale", e.to_string())).detail;
            out["error"] = json!(e);
        }
    }

    // ---- list and inspect ----

    /// `GET /v1/proposals?status=pending|approved|rejected|stale|expired|withdrawn|erased|all&limit=&after=`:
    /// the proposals of the caller and those of the profiles it approves, oldest first.
    pub(crate) fn proposals(&self, app: &App, caller: &Caller, q: &BTreeMap<String, String>) -> Result<Value, Problem> {
        self.local_only("proposals")?;
        need(caller, oliviadb_mcp::Profile::Read, "reads need the read scope (oliviadb.read)")?;
        let v = self.view(app, caller)?;
        let want = q.get("status").map(String::as_str).unwrap_or("pending");
        if !["pending", "approved", "rejected", "stale", "expired", "withdrawn", "erased", "all"].contains(&want) {
            return Err(inv("status: pending, approved, rejected, stale, expired, withdrawn, erased or all"));
        }
        let limit = match q.get("limit") {
            None => 100,
            Some(x) => x.parse::<usize>().ok().filter(|n| (1..=MAX_LIST).contains(n)).ok_or_else(|| inv(format!("limit: 1 to {MAX_LIST}")))?,
        };
        let after = q.get("after").cloned().unwrap_or_default();
        let sq = v.guard.quota(now_ms());
        if !sq.allowed {
            return Err(problem_of(&sq));
        }
        let tenant = caller.identity.tenant.clone();
        let now = now_ms();
        let mut lapsed: Vec<String> = vec![];
        let mut closed: Vec<Value> = vec![];
        let mut listed = self.read_at(None, |mut src, _| {
            lapsed.clear();
            closed.clear();
            let mut out = vec![];
            let mut next = None;
            let kind: &[u8] = if want == "pending" { b"propq/" } else { b"prop/" };
            let (lo, hi) = range(kind, &tenant);
            let from = if after.is_empty() { lo.clone() } else { [lo.clone(), after.as_bytes().to_vec(), vec![0]].concat() };
            for (k, _) in src.scan(&from, Some(&hi))? {
                let id = String::from_utf8_lossy(&k[lo.len()..]).to_string();
                let Some(rec) = self.load(&mut src, &tenant, &id)? else { continue };
                let st = status_of(&rec, now);
                if st == "expired" && rec["status"] == "pending" && lapsed.len() < MAX_PRUNE {
                    lapsed.push(id.clone());
                }
                if (want != "all" && st != want) || role(&v, &rec).is_none() || !self.in_rows(&v, &mut src, &rec)? {
                    continue;
                }
                if out.len() == limit {
                    next = Some(id);
                    break;
                }
                out.push(self.brief(&v, &rec, now));
                closed.push(rec);
            }
            // `next` names the first entry not returned; the cursor is the one before it.
            let cursor = next.and_then(|_| out.last().map(|s| s["id"].clone()));
            Ok(json!({"proposals": out, "next": cursor}))
        })?;
        for (s, rec) in listed["proposals"].as_array_mut().into_iter().flatten().zip(&closed) {
            self.told_error(&v, rec, s);
        }
        // A pending proposal whose time has passed is closed here, so the pending index
        // holds live proposals only and a listing does not walk past dead ones again.
        for id in lapsed {
            self.finish(&tenant, &id, "expired", None, "the proposal expired before it was decided")?;
        }
        Ok(listed)
    }

    /// How many entries the pending index of a tenant holds (live proposals, and expired ones
    /// not yet closed by a listing or a decision). For operators and tests.
    pub fn pending_index_len(&self, tenant: &str) -> Result<usize, Problem> {
        let (lo, hi) = range(b"propq/", tenant);
        self.read_at(None, |mut src, _| Ok(src.scan(&lo, Some(&hi))?.len()))
    }

    /// `GET /v1/proposals/{id}`: the proposal with its operations, each as a difference
    /// against the record now, as the caller's own profile shows it (masked values, hidden
    /// fields and rows); and whether it would apply now.
    pub(crate) fn proposal(&self, app: &App, caller: &Caller, id: &str) -> Result<Value, Problem> {
        self.local_only("proposals")?;
        need(caller, oliviadb_mcp::Profile::Read, "reads need the read scope (oliviadb.read)")?;
        let v = self.view(app, caller)?;
        let sq = v.guard.quota(now_ms());
        if !sq.allowed {
            return Err(problem_of(&sq));
        }
        let tenant = caller.identity.tenant.clone();
        let rec = self.visible(&v, &tenant, id)?;
        let now = now_ms();
        let status = status_of(&rec, now);
        let ops = self.open_ops(&tenant, id, &rec)?;
        let mut shown = vec![];
        for (o, w) in rec["ops"].as_array().map(|a| a.as_slice()).unwrap_or(&[]).iter().zip(&ops) {
            shown.push(match w {
                None if role(&v, &rec) == Some(Role::Author) => json!({"op": o["op"], "path": o["path"], "erased": true}),
                None => json!({"op": o["op"], "erased": true}),
                Some(w) => self.diff_op(&v, w, role(&v, &rec) == Some(Role::Author))?,
            });
        }
        let mut out = self.brief(&v, &rec, now);
        self.told_error(&v, &rec, &mut out);
        out["ops"] = json!(shown);
        if status == "pending" && ops.iter().all(Option::is_some) {
            out["applies"] = match self.try_apply(app, &v, &rec, &ops) {
                Ok(()) => json!({"ok": true}),
                Err(p) => {
                    let p = self.told(&v, &rec, p);
                    json!({"ok": false, "status": p.status, "error": p.detail})
                }
            };
        }
        Ok(out)
    }

    /// One operation as a difference: the node now and as it would be, shown by the
    /// viewer's profile.
    fn diff_op(&self, v: &View, w: &WriteOp, own: bool) -> Result<Value, Problem> {
        let (agg, psteps, list) = self.parse(&w.path, false)?;
        let gp = agg.guard_path(&psteps, list);
        let d = v.guard.check(&gp, &Access::Get);
        // An operation the viewer may not read does not name its path to an approver.
        let hidden = |why: &str| {
            if own {
                json!({"op": w.op, "path": w.path, "hidden": true, "reason": why})
            } else {
                json!({"op": w.op, "hidden": true, "reason": "the values are not shown to your profile"})
            }
        };
        if !d.allowed {
            return Ok(hidden(&oliviadb_schema::guard::readable_paths(&format!("your profile does not grant get {gp}, so the values are not shown"))));
        }
        let tenant = v.tenant().to_string();
        let insert = w.op == "insert";
        let r = self.read_at(None, |mut src, _| {
            let (mut steps, _) = agg.resolve(&mut src, &tenant, &psteps, insert)?;
            if let Some(lt) = list {
                steps.push(Step { ty: lt, key: vec![], ord: None });
            }
            let ty = steps.last().map(|s| s.ty).ok_or_else(|| inv("empty path"))?;
            let mut before = None;
            if !insert && list.is_none() {
                if !self.ancestors_visible(v, &mut src, agg, &steps, steps.len() - 1)? {
                    return Ok(None);
                }
                let k = agg.key(&tenant, &steps)?;
                if let Some(s) = src.get(&k)? {
                    match self.open_value(&mut src, agg, &tenant, &k, &s, true)? {
                        Opened::Fields(f, _) => {
                            if !self.admits(v, &mut src, &agg.types[ty], &f)? {
                                return Ok(None);
                            }
                            before = Some(f)
                        }
                        _ => return Ok(None),
                    }
                }
            }
            Ok(Some((ty, before)))
        });
        let (ty, before) = match r {
            Ok(Some(x)) => x,
            Ok(None) => return Ok(hidden("the record is not visible to your profile")),
            Err(p) if insert && (p.status == 404 || p.status == 400) => return Ok(hidden(&p.detail)),
            Err(p) => return Err(p),
        };
        let t = &agg.types[ty];
        let given: Vec<(String, Json)> = w.fields.iter().flatten().map(|(k, x)| (k.clone(), x.clone())).collect();
        let mut o = json!({"op": w.op, "path": w.path});
        match w.op.as_str() {
            "insert" => o["after"] = self.shown(v, agg, t, &given, &d),
            "delete" => {
                o["before"] = before.as_ref().map_or(Value::Null, |f| self.shown(v, agg, t, f, &d));
                o["after"] = Value::Null;
            }
            _ => {
                let cur = before.unwrap_or_default();
                let mut next: BTreeMap<String, Json> = cur.iter().cloned().collect();
                next.extend(given.iter().cloned());
                let next: Vec<(String, Json)> = next.into_iter().collect();
                let (b, a) = (self.shown(v, agg, t, &cur, &d), self.shown(v, agg, t, &next, &d));
                let mut changes = serde_json::Map::new();
                for (k, x) in &given {
                    let was = cur.iter().find(|(c, _)| c == k).map(|(_, y)| text_of(y));
                    // A field the grant does not show is not in `a`: its change is not shown.
                    // A field the viewer sees masked is listed whatever it holds: comparing the
                    // proposed value with the stored one would tell the viewer whether a
                    // guess is right.
                    let clear = !self.masked_for(v, agg, t, k);
                    if (!clear || was.as_deref() != Some(text_of(x).as_str()))
                        && let Some(to) = a.get(k)
                    {
                        changes.insert(k.clone(), json!({"from": b.get(k).cloned().unwrap_or(Value::Null), "to": to}));
                    }
                }
                // Changed fields the viewer's grant does not show are not named (their names
                // are the schema's, their values the record's), but counted: an operation that
                // changes only hidden fields must not look like one that changes nothing.
                let mut hidden_changes = given.iter().filter(|(k, _)| a.get(k).is_none()).count();
                o["changes"] = Value::Object(changes);
                if let Some(add) = &w.add {
                    let ad: Vec<(String, Json)> = add.iter().map(|(k, x)| (k.clone(), x.clone())).collect();
                    let shown = self.shown(v, agg, t, &ad, &d);
                    hidden_changes += ad.iter().filter(|(k, _)| shown.get(k).is_none()).count();
                    o["add"] = shown;
                }
                if hidden_changes > 0 {
                    o["hidden_changes"] = json!(hidden_changes);
                }
            }
        }
        Ok(o)
    }

    /// Whether the change set applies now (a dry run under the author's view).
    fn try_apply(&self, app: &App, v: &View, rec: &Value, ops: &[Option<WriteOp>]) -> Result<(), Problem> {
        let (ac, g) = self.author_caller(app, v, rec)?;
        let av = View { guard: g, caller: &ac, tkey: v.tkey, via: None };
        let wops: Vec<WriteOp> = ops.iter().flatten().cloned().collect();
        let mut slot = None;
        self.write_view(app, &av, &wops, None, Some(&mut slot)).map(|_| ())
    }

    /// The caller and guard the change set is applied under: the author's profile with its
    /// proposing grants as direct ones, and the author's attributes for row rules.
    fn author_caller(&self, app: &App, v: &View, rec: &Value) -> Result<(Caller, Arc<oliviadb_schema::guard::Guard>), Problem> {
        let author = rec["author"].as_str().unwrap_or_default();
        let ap = app.access.as_ref().ok_or_else(|| Problem::new(403, "forbidden", "native data is served under access profiles only"))?;
        let g = ap.guard(author);
        if g.profile.name != rec["profile"].as_str().unwrap_or_default() {
            return Err(Problem::new(
                403,
                "forbidden",
                format!("the author {author} is no longer under profile {}: the proposal cannot be applied", rec["profile"].as_str().unwrap_or_default()),
            ));
        }
        let mut c = v.caller.clone();
        c.identity.principal = author.to_string();
        c.user = None;
        c.attrs = rec["user"].as_object().map(|m| m.iter().filter_map(|(k, x)| x.as_str().map(|s| (k.clone(), s.to_string()))).collect()).unwrap_or_default();
        Ok((c, Arc::new(g.applying())))
    }

    // ---- decide ----

    fn decider<'a>(&self, app: &App, caller: &'a Caller, id: &str) -> Result<(View<'a>, Value), Problem> {
        self.local_only("proposals")?;
        let v = self.view(app, caller)?;
        let tenant = caller.identity.tenant.clone();
        let rec = self.visible(&v, &tenant, id)?;
        Ok((v, rec))
    }

    /// The proposal `id` for a viewer who is its author or an approver and whose rows admit
    /// what it touches; anyone else is told there is none.
    fn visible(&self, v: &View, tenant: &str, id: &str) -> Result<Value, Problem> {
        let found = self.read_at(None, |mut src, _| {
            let Some(rec) = self.load(&mut src, tenant, id)? else { return Ok(None) };
            Ok((role(v, &rec).is_some() && self.in_rows(v, &mut src, &rec)?).then_some(rec))
        })?;
        found.ok_or_else(|| not_found(id))
    }

    /// Mark a proposal that is still pending with a final status.
    fn finish(&self, tenant: &str, id: &str, status: &str, by: Option<(&str, &str)>, why: &str) -> Result<Option<Value>, Problem> {
        let now = now_ms();
        let (r, _) = self.transact(|tx| {
            let Some(b) = tx.get(&pk(tenant, id))? else { return Ok(None) };
            let mut rec: Value = serde_json::from_slice(&b).map_err(internal)?;
            if rec["status"] != "pending" {
                return Ok(None);
            }
            // Never close as expired what is still alive.
            if status == "expired" && !rec["expires_ms"].as_u64().is_some_and(|e| e <= now) {
                return Ok(None);
            }
            rec["status"] = json!(status);
            rec["decided_ms"] = json!(now);
            if let Some((p, prof)) = by {
                rec["decided_by"] = json!(p);
                rec["decided_profile"] = json!(prof);
            }
            if status == "stale" || status == "expired" || status == "erased" {
                rec["error"] = json!(why);
            } else {
                rec["decision"] = json!(why);
            }
            if status == "erased" {
                rec["ops"] = json!([]);
                rec["records"] = json!([]);
            }
            Self::put_rec(tx, tenant, &rec)?;
            Ok(Some(rec))
        })?;
        Ok(r)
    }

    /// `POST /v1/proposals/{id}/approve`: apply the change set in one transaction.
    pub(crate) fn approve(&self, app: &App, caller: &Caller, id: &str, o: &BTreeMap<String, Json>) -> Result<Value, Problem> {
        if let Some(k) = o.keys().find(|k| k.as_str() != "reason") {
            return Err(inv(format!("proposal approve: unknown field {k:?} (takes: reason)")));
        }
        need(caller, oliviadb_mcp::Profile::Memory, "approving needs the write scope (oliviadb.write)")?;
        let (v, rec) = self.decider(app, caller, id)?;
        if role(&v, &rec) != Some(Role::Approver) {
            return Err(Problem::new(
                403,
                "forbidden",
                format!(
                    "{}: profile {} does not approve proposals of {}",
                    oliviadb_mcp::REFUSED_BY_PROFILE,
                    v.guard.profile.name,
                    rec["profile"].as_str().unwrap_or("")
                ),
            ));
        }
        let sq = v.guard.quota(now_ms());
        if !sq.allowed {
            return Err(problem_of(&sq));
        }
        let note = o.get("reason").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let tenant = caller.identity.tenant.clone();
        let now = now_ms();
        match status_of(&rec, now).as_str() {
            "pending" => {}
            "expired" => {
                self.finish(&tenant, id, "expired", None, "the proposal expired before it was decided")?;
                return Err(Problem::new(409, "proposal-expired", format!("proposal {id} expired before it was decided")));
            }
            s => return Err(Problem::new(409, "proposal-decided", format!("proposal {id} is {s}"))),
        }
        let ops = self.open_ops(&tenant, id, &rec)?;
        if ops.iter().any(Option::is_none) {
            self.finish(&tenant, id, "erased", None, "a data subject of the proposal was erased")?;
            return Err(Problem::new(409, "proposal-erased", format!("proposal {id}: a data subject it changes was erased; it is closed")));
        }
        let wops: Vec<WriteOp> = ops.into_iter().flatten().collect();
        let (ac, g) = self.author_caller(app, &v, &rec)?;
        let av = View { guard: g, caller: &ac, tkey: v.tkey, via: Some((id.to_string(), caller.identity.principal.clone(), note.clone())) };
        let by = (caller.identity.principal.clone(), v.guard.profile.name.clone());
        let hook = |tx: &mut dyn Transaction, _b: &super::write::Batch| -> Result<(), Problem> {
            let Some(raw) = tx.get(&pk(&tenant, id))? else { return Err(not_found(id)) };
            let mut cur: Value = serde_json::from_slice(&raw).map_err(internal)?;
            if cur["status"] != "pending" {
                return Err(Problem::new(409, "proposal-decided", format!("proposal {id} is {}", cur["status"].as_str().unwrap_or(""))));
            }
            if cur["expires_ms"].as_u64().is_some_and(|e| e <= now_ms()) {
                return Err(Problem::new(409, "proposal-expired", format!("proposal {id} expired before it was decided")));
            }
            cur["status"] = json!("approved");
            cur["decided_ms"] = json!(now_ms());
            cur["decided_by"] = json!(by.0);
            cur["decided_profile"] = json!(by.1);
            cur["decision"] = json!(note);
            Self::put_rec(tx, &tenant, &cur)
        };
        match self.write_view(app, &av, &wops, Some(&hook), None) {
            Ok((r, version)) => {
                let mut done = rec.clone();
                done["status"] = json!("approved");
                self.audit_proposal(app, &v, "proposal.approve", &done, json!({"version": version.to_string(), "decision": note}));
                Ok(json!({"id": id, "status": "approved", "version": big(version), "results": r["results"], "attempts": r["attempts"]}))
            }
            Err(p) if p.kind == "proposal-expired" => {
                self.finish(&tenant, id, "expired", None, "the proposal expired before it was decided")?;
                Err(p)
            }
            // The records are not as the proposal saw them, or no longer fit it: stale.
            Err(p) if [404, 409, 410, 412].contains(&p.status) && p.kind != "proposal-decided" => {
                let why = format!("{} ({})", p.detail, p.kind);
                // Another decision may have got in first (its own changes are what this one
                // now conflicts with): then the proposal is decided, not stale.
                if self.finish(&tenant, id, "stale", Some((&caller.identity.principal, &v.guard.profile.name)), &why)?.is_none() {
                    let cur = self.read_at(None, |mut src, _| self.load(&mut src, &tenant, id))?.ok_or_else(|| not_found(id))?;
                    return Err(Problem::new(409, "proposal-decided", format!("proposal {id} is {}", status_of(&cur, now_ms()))));
                }
                self.audit_proposal(app, &v, "proposal.stale", &rec, json!({"error": why}));
                let p = self.told(&v, &rec, p);
                {
                    let mut stale = Problem::new(409, "proposal-stale", format!("proposal {id} is stale and was not applied: {}", p.detail))
                        .with("proposal", id.to_string());
                    // What made it stale, as the refused write named it (`path`, `field`, `target`, `existing`, ...).
                    for (k, v) in p.members {
                        if !stale.members.iter().any(|(n, _)| *n == k) {
                            stale.members.push((k, v));
                        }
                    }
                    Err(stale)
                }
            }
            Err(p) => Err(self.told(&v, &rec, p)),
        }
    }

    /// `POST /v1/proposals/{id}/reject` with `{"reason"}` (required).
    pub(crate) fn reject(&self, app: &App, caller: &Caller, id: &str, o: &BTreeMap<String, Json>) -> Result<Value, Problem> {
        if let Some(k) = o.keys().find(|k| k.as_str() != "reason") {
            return Err(inv(format!("proposal reject: unknown field {k:?} (takes: reason)")));
        }
        need(caller, oliviadb_mcp::Profile::Memory, "rejecting needs the write scope (oliviadb.write)")?;
        let (v, rec) = self.decider(app, caller, id)?;
        if role(&v, &rec) != Some(Role::Approver) {
            return Err(Problem::new(
                403,
                "forbidden",
                format!(
                    "{}: profile {} does not approve proposals of {}",
                    oliviadb_mcp::REFUSED_BY_PROFILE,
                    v.guard.profile.name,
                    rec["profile"].as_str().unwrap_or("")
                ),
            ));
        }
        let why = o
            .get("reason")
            .and_then(|x| x.as_str())
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .ok_or_else(|| inv("reason: why the proposal is rejected (a text)"))?;
        self.decide(app, &v, id, "rejected", "proposal.reject", why)
    }

    /// `POST /v1/proposals/{id}/withdraw`: the author takes a pending proposal back.
    pub(crate) fn withdraw(&self, app: &App, caller: &Caller, id: &str, o: &BTreeMap<String, Json>) -> Result<Value, Problem> {
        if let Some(k) = o.keys().find(|k| k.as_str() != "reason") {
            return Err(inv(format!("proposal withdraw: unknown field {k:?} (takes: reason)")));
        }
        need(caller, oliviadb_mcp::Profile::Memory, "withdrawing needs the write scope (oliviadb.write)")?;
        let (v, rec) = self.decider(app, caller, id)?;
        if role(&v, &rec) != Some(Role::Author) {
            return Err(Problem::new(403, "forbidden", format!("proposal {id}: only its author withdraws it")));
        }
        self.decide(app, &v, id, "withdrawn", "proposal.withdraw", o.get("reason").and_then(|x| x.as_str()).unwrap_or(""))
    }

    fn decide(&self, app: &App, v: &View, id: &str, status: &str, event: &str, why: &str) -> Result<Value, Problem> {
        let tenant = v.tenant().to_string();
        match self.finish(&tenant, id, status, Some((&v.caller.identity.principal, &v.guard.profile.name)), why)? {
            Some(rec) => {
                self.audit_proposal(app, v, event, &rec, json!({"decision": why}));
                let mut out = self.brief(v, &rec, now_ms());
                self.told_error(v, &rec, &mut out);
                Ok(out)
            }
            None => {
                let rec = self.read_at(None, |mut src, _| self.load(&mut src, &tenant, id))?.ok_or_else(|| not_found(id))?;
                Err(Problem::new(409, "proposal-decided", format!("proposal {id} is {}", status_of(&rec, now_ms()))))
            }
        }
    }

    // ---- erasure ----

    /// A data subject was erased. The values of every proposal's operations on the subject's
    /// record were sealed under the key that is gone; here the rest is removed: a pending
    /// proposal is closed with its operations dropped, and in every proposal that names the
    /// subject (decided ones too) the subject's records, the paths of its operations and the
    /// free text (reason, decision, error) are scrubbed. Returns how many pending proposals
    /// were closed and how many proposals were scrubbed.
    pub(crate) fn erase_proposals(&self, app: &App, tenant: &str, aggregate: &str, subject: &str) -> Result<(usize, usize), Problem> {
        let (lo, hi) = range(b"prop/", tenant);
        let ids = self.read_at(None, |mut src, _| {
            Ok(src.scan(&lo, Some(&hi))?.into_iter().map(|(k, _)| String::from_utf8_lossy(&k[lo.len()..]).to_string()).collect::<Vec<_>>())
        })?;
        let (mut closed, mut scrubbed) = (0, 0);
        for id in ids {
            let Some(rec) = self.read_at(None, |mut src, _| self.load(&mut src, tenant, &id))? else { continue };
            if !names_subject(&rec, aggregate, subject) {
                continue;
            }
            let (done, _) = self.transact(|tx| {
                let Some(b) = tx.get(&pk(tenant, &id))? else { return Ok(false) };
                let mut cur: Value = serde_json::from_slice(&b).map_err(internal)?;
                if !scrub_subject(&mut cur, aggregate, subject) {
                    return Ok(false);
                }
                Self::put_rec(tx, tenant, &cur)?;
                Ok(true)
            })?;
            if done {
                scrubbed += 1;
            }
            if rec["status"] == "pending" && self.finish(tenant, &id, "erased", None, "a data subject of the proposal was erased")?.is_some() {
                closed += 1;
                app.audit_txn(json!({"ts_ms": now_ms(), "event": "proposal.erase", "tenant": tenant, "proposal": id, "aggregate": aggregate}));
            }
        }
        Ok((closed, scrubbed))
    }
}

/// Whether the viewer has the attributes the proposal was submitted with.
fn submitted_alike(v: &View, rec: &Value) -> bool {
    let submitted = rec["user"].as_object();
    submitted.map_or(0, |m| m.len()) == v.caller.attrs.len()
        && v.caller.attrs.iter().all(|(k, x)| submitted.and_then(|m| m.get(k)).and_then(Value::as_str) == Some(x.as_str()))
}

fn path_names_subject(path: &str, aggregate: &str, subject: &str) -> bool {
    let mut s = path.trim_matches('/').split('/');
    s.next().and_then(|a| unpct(a).ok()).as_deref() == Some(aggregate) && s.next().and_then(|k| unpct(k).ok()).as_deref() == Some(subject)
}

/// Whether a stored proposal names the data subject in an operation's path or in its records.
fn names_subject(rec: &Value, aggregate: &str, subject: &str) -> bool {
    rec["ops"].as_array().into_iter().flatten().any(|o| path_names_subject(o["path"].as_str().unwrap_or_default(), aggregate, subject))
        || rec["records"].as_array().into_iter().flatten().any(|r| r[0].as_str() == Some(aggregate) && r[1].as_str() == Some(subject))
}

/// Remove what a stored proposal holds about a data subject; false when it names none.
fn scrub_subject(rec: &mut Value, aggregate: &str, subject: &str) -> bool {
    if !names_subject(rec, aggregate, subject) {
        return false;
    }
    const GONE: &str = "[erased with its data subject]";
    if let Some(ops) = rec["ops"].as_array_mut() {
        for o in ops.iter_mut() {
            if path_names_subject(o["path"].as_str().unwrap_or_default(), aggregate, subject) {
                *o = json!({"op": o["op"], "erased": true});
            }
        }
    }
    if let Some(rs) = rec["records"].as_array_mut() {
        rs.retain(|r| !(r[0].as_str() == Some(aggregate) && r[1].as_str() == Some(subject)));
    }
    for k in ["reason", "decision", "error"] {
        if rec[k].as_str().is_some_and(|t| !t.is_empty()) {
            rec[k] = json!(GONE);
        }
    }
    true
}

/// The routes under `/v1/proposals`.
pub(crate) fn handle(
    n: &Native,
    app: &App,
    caller: &Caller,
    method: &str,
    rest: &str,
    q: &BTreeMap<String, String>,
    body: &[u8],
) -> Result<(u16, Value), Problem> {
    let rest = rest.trim_matches('/');
    let bad = |allow| Problem::method_not_allowed(allow, format!("{method} /v1/proposals/{rest}"));
    match (method, rest.split_once('/'), rest) {
        ("POST", None, "") => Ok((201, n.propose(app, caller, &body_obj(body)?)?)),
        ("GET", None, "") => Ok((200, n.proposals(app, caller, q)?)),
        ("GET", None, id) => Ok((200, n.proposal(app, caller, id)?)),
        ("POST", Some((id, "approve")), _) => Ok((200, n.approve(app, caller, id, &opt_body(body)?)?)),
        ("POST", Some((id, "reject")), _) => Ok((200, n.reject(app, caller, id, &opt_body(body)?)?)),
        ("POST", Some((id, "withdraw")), _) => Ok((200, n.withdraw(app, caller, id, &opt_body(body)?)?)),
        (_, Some((_, "approve" | "reject" | "withdraw")), _) => Err(bad("POST")),
        (_, None, "") => Err(bad("GET, POST")),
        (_, None, _) => Err(bad("GET")),
        _ => Err(Problem::new(404, "not-found", format!("/v1/proposals/{rest}"))),
    }
}

fn opt_body(body: &[u8]) -> Result<BTreeMap<String, Json>, Problem> {
    if body.iter().all(|b| b.is_ascii_whitespace()) { Ok(BTreeMap::new()) } else { body_obj(body) }
}
