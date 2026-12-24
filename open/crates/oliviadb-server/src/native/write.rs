// SPDX-License-Identifier: Apache-2.0
//! Writes of native nodes: insert, update, delete, as one optimistic transaction
//! ([`oliviadb_core::otx`]) per request. In the same transaction: the layout registration of a
//! type's first write, the twins' ordinals, references (checked to exist; `on delete`
//! rules applied when their target goes: `restrict` refuses, `cascade` deletes the
//! referring node, `keep` leaves it), synchronous index entries (a unique one refuses a
//! second node with its key), the data subject's key, and the profile's transaction
//! scope over every aggregate record the transaction writes (cascades included).

use super::keys::{MAX_ORDINAL, MAX_PATH_KEY, Ord, PStep, Src, Step, internal, inv};
use super::{Agg, Native, Opened, TypeInfo, View, big, problem_of, store::Transaction, text_of};
use crate::auth::Caller;
use crate::{App, Problem};
use oliviadb_core::json::Json;
use oliviadb_core::sync::RwLockExt;
use oliviadb_schema::ordered::IdxSrc;

use oliviadb_schema::codec::dsl_source;
use oliviadb_schema::guard::{Access, Decision};
use oliviadb_schema::ir::{OnDelete, OnErase};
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
    /// Applying a proposal (`native/propose.rs`): an update or delete of a node that has
    /// changed since this version is refused (412), a node gone since it was read is refused
    /// the same way. Not part of any request body.
    pub base: Option<u64>,
    /// `update` with `add`: names for the new values of added fields, to be used as `$name`
    /// in the path of a later operation of the same transaction. The field is named, or
    /// `None` when `add` has exactly one.
    pub bind: Vec<(String, Option<String>)>,
    /// `check`: the field values the node must have (`{"status": "open"}`, or a field with
    /// one comparison, `{"balance": {"ge": "0.00"}}`).
    pub cond: Option<BTreeMap<String, Json>>,
    /// `move`, `copy`: the path the node (with its subtree) gets (`native/relocate.rs`).
    pub to: Option<String>,
    /// `put` with `"merge": true`: over an existing node the body's fields are merged into it
    /// as `update` does (an insert otherwise): the `HSET` of the Redis facade.
    pub merge: bool,
    /// `If-Match` / `If-None-Match` of the request (checked inside the transaction).
    pub precond: Option<super::Cond>,
    /// `update`, `put`, `delete`: conditions on the node as it is before the operation (the
    /// `where` member as an array or an object; spec/native-protocol.md 4.11).
    pub where_conds: Vec<Guard>,
    /// `update`, `put`: conditions on the node as the operation leaves it.
    pub after: Vec<Guard>,
    /// `update`, `put`, `delete`: the version since which the node (with `aggregate`, its
    /// subtree) must not have changed, as `unchanged` says for a node of its own.
    pub if_version: Option<u64>,
    /// `scope: "aggregate"` of `unchanged` and `if_version`: the node and everything below it.
    pub aggregate: bool,
    /// `update`, `put`: fields of the node after the operation, to answer (`true` for every
    /// field the profile shows).
    pub returning: Option<Returning>,
}

/// One condition of a write: a condition object (as `check` takes), with the name the caller gave it.
#[derive(Debug, Clone)]
pub struct Guard {
    pub name: Option<String>,
    pub cond: Json,
}

#[derive(Debug, Clone)]
pub enum Returning {
    All,
    Fields(Vec<String>),
}

fn guards(o: &BTreeMap<String, Json>, what: &str) -> Result<Vec<Guard>, Problem> {
    let item = |x: &Json| -> Result<Guard, Problem> {
        match x {
            Json::Obj(m) if m.contains_key("cond") => {
                if let Some(k) = m.keys().find(|k| !matches!(k.as_str(), "cond" | "name")) {
                    return Err(inv(format!("{what}: an item with cond has only cond and name, not {k:?}")));
                }
                let name = match m.get("name") {
                    None => None,
                    Some(Json::Str(n)) if !n.is_empty() => Some(n.clone()),
                    Some(_) => return Err(inv(format!("{what}: name: a non-empty text"))),
                };
                match &m["cond"] {
                    c @ Json::Obj(f) if !f.is_empty() => Ok(Guard { name, cond: c.clone() }),
                    _ => Err(inv(format!("{what}: cond: a condition object, not empty"))),
                }
            }
            c @ Json::Obj(f) if !f.is_empty() => Ok(Guard { name: None, cond: c.clone() }),
            _ => Err(inv(format!("{what}: a condition object, or an array of them or of {{\"name\", \"cond\"}}"))),
        }
    };
    match o.get(what) {
        None => Ok(vec![]),
        Some(Json::Arr(a)) if !a.is_empty() && a.len() <= 16 => a.iter().map(item).collect(),
        Some(Json::Arr(_)) => Err(inv(format!("{what}: 1 to 16 conditions"))),
        Some(x) => Ok(vec![item(x)?]),
    }
}

/// A problem of operation `i` of a request: the operation's place in the request is a member of it.
fn at_op(mut p: Problem, i: usize) -> Problem {
    if !p.members.iter().any(|(k, _)| *k == "op_index") {
        p.members.push(("op_index", json!(i)));
    }
    p
}

/// The names of a path's `$name` parts: a whole segment (`Account/A-1/Entry/$s`) or one key
/// part of a segment with several (`Account/A-1/Txn/2026-01-02T03:04:05Z,$s`, issue 131).
fn refs(path: &str) -> Vec<&str> {
    path.split('/').flat_map(|seg| seg.split(',')).filter_map(|s| s.strip_prefix('$')).collect()
}

/// Whether the path ends with `+`: the server assigns the last key part (`auto per_parent`).
fn wants_auto(path: &str) -> bool {
    path.ends_with(",+") || path.ends_with("/+")
}

fn ident(n: &str) -> bool {
    !n.is_empty() && n.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') && !n.as_bytes()[0].is_ascii_digit()
}

/// The path with each `$name` segment replaced by the text of the value bound to it; with
/// `None` (the check before the transaction runs) by `0`, so that the path can be parsed
/// and the grant found: a bound value is a number, a key of an integer or decimal type.
fn substitute(path: &str, bound: Option<&BTreeMap<String, String>>) -> Result<String, Problem> {
    let part = |p: &str| -> Result<String, Problem> {
        match p.strip_prefix('$') {
            // `+` asks for the next value of an `auto per_parent` key part; `0` stands for it
            // until the transaction takes the counter.
            None if p == "+" => Ok("0".to_string()),
            None => Ok(p.to_string()),
            Some(n) => match bound {
                None => Ok("0".to_string()),
                Some(m) => m.get(n).cloned().ok_or_else(|| inv(format!("${n}: no earlier operation of this transaction binds it (\"as\")"))),
            },
        }
    };
    path.split('/').map(|seg| seg.split(',').map(part).collect::<Result<Vec<_>, _>>().map(|v| v.join(","))).collect::<Result<Vec<_>, _>>().map(|v| v.join("/"))
}

impl WriteOp {
    /// The members an operation's body may carry (`op` and `path` are those of a transaction's
    /// operation; a single-node route takes the path from the URL and sends neither).
    const MEMBERS: [&'static str; 15] =
        ["op", "path", "fields", "position", "since", "if_exists", "add", "as", "where", "after", "if_version", "returning", "scope", "to", "merge"];

    pub fn from_body(op: &str, path: &str, o: &BTreeMap<String, Json>) -> Result<WriteOp, Problem> {
        // A member this operation does not know is refused by name, not ignored: a misspelled
        // `postion` or `feilds` must not look like a request that worked (issue 259).
        if let Some(k) = o.keys().find(|k| !Self::MEMBERS.contains(&k.as_str())) {
            return Err(Problem::new(422, "invalid-request", format!("unknown member {k:?} of {op} {path} (it takes: {})", Self::MEMBERS.join(", ")))
                .with("member", k.as_str()));
        }
        let fields = match o.get("fields") {
            None => None,
            Some(Json::Obj(f)) => Some(f.clone()),
            Some(_) => return Err(inv("fields: an object")),
        };
        let since = match o.get("since") {
            None => None,
            Some(x) => Some(
                x.as_int()
                    .and_then(|i| u64::try_from(i).ok())
                    .or_else(|| x.as_str().and_then(|s| s.parse().ok()))
                    .ok_or_else(|| inv("since: a non-negative version (an integer or a decimal string)"))?,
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
        let bind = match o.get("as") {
            None => vec![],
            Some(Json::Str(n)) => vec![(n.clone(), None)],
            Some(Json::Obj(m)) => m
                .iter()
                .map(|(n, f)| f.as_str().map(|f| (n.clone(), Some(f.to_string()))).ok_or_else(|| inv("as: {\"name\": \"added field\"}")))
                .collect::<Result<_, _>>()?,
            Some(_) => return Err(inv("as: a name, or an object of names and added fields")),
        };
        let (cond, where_conds) = if op == "check" {
            match o.get("where") {
                None => (None, vec![]),
                Some(Json::Obj(f)) if !f.is_empty() => (Some(f.clone()), vec![]),
                Some(_) => return Err(inv("where: an object of field values, not empty")),
            }
        } else {
            (None, guards(o, "where")?)
        };
        let after = guards(o, "after")?;
        let if_version = match o.get("if_version") {
            None => None,
            Some(x) => Some(
                x.as_int()
                    .and_then(|i| u64::try_from(i).ok())
                    .or_else(|| x.as_str().and_then(|s| s.parse().ok()))
                    .ok_or_else(|| inv("if_version: a non-negative version (an integer or a decimal string)"))?,
            ),
        };
        let aggregate = match o.get("scope") {
            None => false,
            Some(Json::Str(s)) if s == "node" => false,
            Some(Json::Str(s)) if s == "aggregate" => true,
            Some(_) => return Err(inv("scope: \"node\" (the default) or \"aggregate\" (the node and everything below it)")),
        };
        let returning = match o.get("returning") {
            None | Some(Json::Bool(false)) => None,
            Some(Json::Bool(true)) => Some(Returning::All),
            Some(Json::Arr(a)) if !a.is_empty() => Some(Returning::Fields(
                a.iter().map(|x| x.as_str().map(String::from).ok_or_else(|| inv("returning: true, or an array of field names"))).collect::<Result<_, _>>()?,
            )),
            Some(_) => return Err(inv("returning: true, or an array of field names")),
        };
        let to = match o.get("to") {
            None => None,
            Some(Json::Str(s)) => Some(s.clone()),
            Some(_) => return Err(inv("to: a node path")),
        };
        let merge = match o.get("merge") {
            None => false,
            Some(x) if op == "put" => x.as_bool().ok_or_else(|| inv("merge: true or false"))?,
            Some(_) => return Err(inv("merge: only on put")),
        };
        Ok(WriteOp {
            op: op.to_string(),
            path: path.to_string(),
            fields,
            position: o.get("position").cloned(),
            since,
            if_exists,
            add,
            base: None,
            bind,
            cond,
            to,
            merge,
            precond: None,
            where_conds,
            after,
            if_version,
            aggregate,
            returning,
        })
    }

    /// The request's `If-Match` / `If-None-Match`, checked when the transaction reads the node.
    pub fn with_cond(mut self, c: &Option<super::Cond>) -> WriteOp {
        self.precond = c.clone();
        self
    }
}

/// What a transaction has done so far.
#[derive(Default)]
pub(crate) struct Batch {
    pub results: Vec<Value>,
    /// Aggregate records written: (aggregate, root key).
    pub records: BTreeSet<(String, String)>,
    /// Paths inserted by this transaction (a later update of one has no base version).
    pub inserted: BTreeSet<String>,
    /// Values bound by `as` so far (name to the text used in a path).
    pub bound: BTreeMap<String, String>,
    /// Nodes an `on delete cascade` rule deletes, as (grant path, request path, the rule's
    /// field): each must be a node the profile may delete itself (issue 127).
    pub cascaded: Vec<(String, String, String)>,
    /// `txn_limits.max_bytes` for a caller's transaction; `None` for the server's own work
    /// (expiry, erasure), which the bounds below do not stop.
    pub max_bytes: Option<usize>,
    /// The bytes of the node values in the answer (`read`, `returning`, `add`).
    pub answered: usize,
    /// The nodes the `move` and `copy` operations so far rewrote.
    pub relocated: usize,
}

// Bounds on the work of one transaction while its operations run. They are wide: they stop
// what would hold the server for long or take its memory, not a large ordinary transaction.
/// All writes, also those a later operation replaces: this many times `max_bytes`.
pub(super) const WORK_FACTOR: usize = 16;
/// Node values in the answer: this many times `max_bytes`.
const ANSWER_FACTOR: usize = 16;
/// The nodes all `move` and `copy` operations of one transaction rewrite together.
pub(super) const MAX_RELOCATED_IN_ALL: usize = 20 * super::relocate::MAX_RELOCATE;

/// The 413 of a transaction refused while it ran: `bytes` is how far it had got.
pub(super) fn over_work(app: Option<&App>, what: &str, bytes: usize, max: usize) -> Problem {
    if let Some(app) = app {
        app.count_txn_refused(413);
    }
    Problem::new(413, "txn-too-large", format!("one transaction {what} at least {bytes} bytes; this server's txn_limits.max_bytes is {max}"))
        .with("limit", max as u64)
        .with("scope", "server")
}

/// The length of `v` as JSON, without building it.
fn json_len(v: &serde_json::Value) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0 += b.len();
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut c = Count(0);
    let _ = serde_json::to_writer(&mut c, v);
    c.0
}

/// What a dry run of a transaction leaves: its results, records and the version it read.
pub(crate) type Dry = (Vec<Value>, BTreeSet<(String, String)>, u64);

/// A step of the transaction that runs inside it, after its operations and the limits, so
/// that what it writes commits or fails with them (applying a proposal marks it applied).
pub(crate) type Hook<'a> = &'a dyn Fn(&mut dyn Transaction, &Batch) -> Result<(), Problem>;

/// Stage a bulk checkpoint before the writes, or stop if this batch already committed.
pub(super) type Gate<'a> = &'a dyn Fn(&mut dyn Transaction) -> Result<(), Problem>;

/// The marker a dry run ends its transaction with, so that nothing is committed.
pub(crate) const DRY: &str = "dry-run";

/// The form of an idempotency record: its results are sealed where they hold a subject's data.
/// A record without it (0.6.8 and before) holds them in clear, whatever they are.
pub(super) const IDEM_RECORD: u64 = 2;

/// Results without what they read or returned: the operations, their paths and counts.
pub(super) fn without_values(results: &[Value]) -> Vec<Value> {
    let mut kept = results.to_vec();
    for r in &mut kept {
        if let Some(o) = r.as_object_mut() {
            o.remove("value");
            o.remove("values");
        }
    }
    kept
}

/// The refusal of a key used for another request.
fn other_request() -> Problem {
    Problem::new(
        409,
        "idempotency-conflict",
        "idempotency_key: this key was used for a different request; a key names one request (same operations, same values)",
    )
}

pub(super) const UNNAMED: &str = "a node you may not read";

/// A member that never goes out: the refusal's `target` is the value of a reference field. It
/// holds the referring node's path, the field, and whether the request wrote it.
const REF_FIELD: &str = "ref-field";

/// The field an index part is taken from; a key part has none.
fn index_field(src: &IdxSrc) -> Option<&str> {
    match src {
        IdxSrc::Key(_) => None,
        IdxSrc::Field(name, _) => Some(name),
        IdxSrc::Expr(_, src, _) => index_field(src),
    }
}

/// What a sentence may go on with right after a path, and a key may end with.
const PUNCTUATION: [char; 3] = [':', ',', '.'];

/// The node path `word` names, if it is one: the guard's form (`Agg/Root=key/Type=key`) is
/// read as the path it stands for.
fn read_path(word: &str, aggs: &[&str]) -> Option<String> {
    let (agg, rest) = word.split_once('/')?;
    // `{id}` is a grant's template, not a key.
    if !aggs.contains(&agg) || rest.is_empty() || word.contains('{') {
        return None;
    }
    let mut path = agg.to_string();
    for (i, seg) in rest.split('/').enumerate() {
        path.push('/');
        match seg.split_once('=') {
            Some((_, key)) if i == 0 => path.push_str(key),
            Some((ty, key)) => {
                path.push_str(ty);
                path.push('/');
                path.push_str(key);
            }
            None => path.push_str(seg),
        }
    }
    Some(path)
}

/// What stands in a sentence around a path. None of them is in a path: keys are
/// percent-encoded there.
fn between_words(c: char) -> bool {
    c.is_whitespace() || matches!(c, '(' | ')' | ';' | '"' | '`' | '[' | ']')
}

/// The node paths written in `text`: where each starts and what it may name. A key may end
/// with `.`, `:` or (a composite key) `,`, as a sentence may go on with them, so each place has
/// every reading, with none to all of these cut, the longest first.
fn paths_in(text: &str, aggs: &[&str]) -> Vec<(usize, Vec<(usize, String)>)> {
    let mut found = vec![];
    let mut at = 0;
    for piece in text.split_inclusive(between_words) {
        let start = at;
        at += piece.len();
        let mut word = piece.trim_end_matches(between_words);
        let mut readings = vec![];
        loop {
            readings.extend(read_path(word, aggs).map(|path| (start + word.len(), path)));
            let Some(shorter) = word.strip_suffix(PUNCTUATION) else { break };
            word = shorter;
        }
        if !readings.is_empty() {
            found.push((start, readings));
        }
    }
    found
}

/// `text` without the node paths the caller may not be told: of the readings of a place, the
/// longest that may not be told goes.
pub(super) fn unnamed(text: &str, aggs: &[&str], may_name: &mut dyn FnMut(&str) -> bool) -> String {
    let mut out = text.to_string();
    for (start, readings) in paths_in(text, aggs).into_iter().rev() {
        if let Some((end, _)) = readings.iter().find(|(_, path)| !may_name(path)) {
            out.replace_range(start..*end, UNNAMED);
        }
    }
    out
}

/// A problem's member without the node paths the caller may not be told: a member that is such
/// a path, or a list of names holding one, goes as a whole.
pub(super) fn scrubbed(v: Value, aggs: &[&str], may_name: &mut dyn FnMut(&str) -> bool) -> Option<Value> {
    match v {
        Value::String(s) => {
            // A member that is a path is one as a whole: nothing of it is punctuation.
            if !s.contains(between_words)
                && let Some(path) = read_path(&s, aggs)
            {
                return may_name(&path).then_some(Value::String(s));
            }
            Some(Value::String(unnamed(&s, aggs, may_name)))
        }
        Value::Array(list) => {
            let names = list.iter().all(Value::is_string);
            let n = list.len();
            let kept: Vec<Value> = list.into_iter().filter_map(|v| scrubbed(v, aggs, may_name)).collect();
            (!names || kept.len() == n).then_some(Value::Array(kept))
        }
        Value::Object(o) => Some(Value::Object(o.into_iter().filter_map(|(k, v)| Some((k, scrubbed(v, aggs, may_name)?))).collect())),
        other => Some(other),
    }
}

/// Where the node at `path` came from: the `(to, path)` of the moves and copies of the
/// transaction undone, the last first (`path` itself when it is below no `to`).
fn taken_from(path: &str, moved: &[(&str, &str)]) -> String {
    let mut from = path.to_string();
    for (to, at) in moved.iter().rev() {
        if let Some(below) = from.strip_prefix(to).and_then(|r| r.strip_prefix('/')) {
            from = format!("{at}/{below}");
        }
    }
    from
}

#[cfg(test)]
mod taken_from_tests {
    use super::{read_path, taken_from};

    #[test]
    fn chained_moves_are_undone_the_last_first_and_both_path_forms_are_one() {
        let moved = [("Customer/C2", "Customer/C1"), ("Customer/C3", "Customer/C2")];
        assert_eq!(taken_from("Customer/C3/Account/A", &moved), "Customer/C1/Account/A");
        let guard = read_path("Customer/Customer=C3/Account=A", &["Customer"]).unwrap();
        assert_eq!(taken_from(&guard, &moved), "Customer/C1/Account/A");
        assert_eq!(taken_from("Customer/C30/Account/A", &moved), "Customer/C30/Account/A");
        assert_eq!(taken_from("Customer/C3", &moved), "Customer/C3");
    }
}

/// The marker a transaction ends with when its idempotency key has a stored result.
const REPLAY: &str = "idempotency-replay";

impl Native {
    pub(crate) fn write(&self, app: &App, caller: &Caller, ops: &[WriteOp]) -> Result<Value, Problem> {
        self.write_keyed(app, caller, ops, None)
    }

    /// [`Native::write`] under an idempotency key (`"idempotency_key"` of `POST /v1/txn`).
    pub(crate) fn write_keyed(&self, app: &App, caller: &Caller, ops: &[WriteOp], idem: Option<&str>) -> Result<Value, Problem> {
        if !caller.identity.profiles.contains(&oliviadb_mcp::Profile::Memory) {
            return Err(Problem::new(
                403,
                "forbidden",
                "writes need the write scope (oliviadb.write): give the API key the `write` scope, or the token the oliviadb.write scope",
            ));
        }
        let v = self.view(app, caller)?;
        self.write_idem(app, &v, ops, None, None, None, idem).map(|(r, _)| r)
    }

    /// [`Native::write`] under a given view. With `dry` the transaction runs to its end
    /// (every check, every limit) and is then dropped: the answer holds what it would have
    /// written. `hook` runs inside a real transaction, before it commits.
    pub(crate) fn write_view(
        &self,
        app: &App,
        v: &View,
        ops: &[WriteOp],
        hook: Option<Hook<'_>>,
        dry: Option<&mut Option<Dry>>,
    ) -> Result<(Value, u64), Problem> {
        self.write_gated(app, v, ops, hook, dry, None)
    }

    pub(super) fn write_gated(
        &self,
        app: &App,
        v: &View,
        ops: &[WriteOp],
        hook: Option<Hook<'_>>,
        dry: Option<&mut Option<Dry>>,
        gate: Option<Gate<'_>>,
    ) -> Result<(Value, u64), Problem> {
        self.write_idem(app, v, ops, hook, dry, gate, None)
    }

    /// [`Native::write_gated`] with an idempotency key (spec/schema.md 6.4). The key's record
    /// (a hash of the request and its results) is read and written in the transaction that
    /// does the writes: a repeat of a request that committed finds the record and answers the
    /// stored results with `"replayed": true`; the same key with another request is a 409
    /// `idempotency-conflict`; a request that did not commit leaves no record, and two requests
    /// with one key at the same time conflict, so the one that commits second replays.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn write_idem(
        &self,
        app: &App,
        v: &View,
        ops: &[WriteOp],
        hook: Option<Hook<'_>>,
        dry: Option<&mut Option<Dry>>,
        gate: Option<Gate<'_>>,
        idem: Option<&str>,
    ) -> Result<(Value, u64), Problem> {
        // A bound value is read by whoever gave the name: the path of the next operation holds
        // it. Decided from the scope, before anything is looked at or written.
        if !v.caller.identity.profiles.contains(&oliviadb_mcp::Profile::Read)
            && let Some(i) = ops.iter().position(|o| !o.bind.is_empty())
        {
            let why = "`as` reads the value it binds: it needs the read scope (oliviadb.read). Use a key with read, or give the new node an id of your own (a UUIDv7) instead of a counter";
            return Err(at_op(Problem::new(403, "forbidden", why), i));
        }
        self.write_named(app, v, ops, hook, dry, gate, idem).map_err(|p| self.without_hidden(app, v.caller, ops, p))
    }

    /// Whether a read of `path` would answer `v`, found without any effect of a read: no call
    /// of the quota, no observe record, no note of what is read often. The freshness a profile
    /// asks of reads does not apply: nothing is read for the caller.
    pub(super) fn would_read(&self, v: &View, path: &str) -> bool {
        let Ok((agg, psteps, list)) = self.parse(path, false) else { return false };
        let access = if list.is_some() { Access::List { limit: Some(1) } } else { Access::Get };
        if !v.guard.check(&agg.guard_path(&psteps, list), &access).allowed {
            return false;
        }
        let tenant = &v.caller.identity.tenant;
        self.read_at(None, |mut src, _| {
            let (steps, _) = agg.resolve(&mut src, tenant, &psteps, false)?;
            let above = if list.is_some() { steps.len() } else { steps.len() - 1 };
            if !self.ancestors_visible(v, &mut src, agg, &steps, above)? {
                return Ok(false);
            }
            if list.is_some() {
                return Ok(true);
            }
            let k = agg.key(tenant, &steps)?;
            let Some(stored) = src.get(&k)? else { return Ok(false) };
            match self.open_value(&mut src, agg, tenant, &k, &stored, true)? {
                Opened::Fields(fields, _) => self.admits(v, &mut src, &agg.types[steps.last().expect("a node").ty], &fields),
                _ => Ok(false),
            }
        })
        .is_ok_and(|seen| seen)
    }

    /// Whether `v` reads the node at `path` and sees each of these fields of it in clear.
    pub(super) fn sees_fields(&self, v: &View, path: &str, fields: &[&str]) -> bool {
        let Ok((agg, steps, list)) = self.parse(path, false) else { return false };
        let Some(ty) = list.or_else(|| steps.last().map(|s| s.ty)) else { return false };
        let d = v.guard.check(&agg.guard_path(&steps, list), &Access::Get);
        d.allowed && fields.iter().all(|f| Self::field_shown(v, agg, &agg.types[ty], &d, f))
    }

    /// The record a refusal names because fields of it link it to the request (`existing`:
    /// the owner of a unique value, or a referrer), when `v` does not see those fields and
    /// the request did not write them: its name would tell their values.
    pub(super) fn hidden_link(&self, v: &View, ops: &[WriteOp], p: &Problem) -> Option<String> {
        let member = |name: &str| p.members.iter().find(|(n, _)| *n == name).and_then(|(_, x)| x.as_str());
        let path = member("existing")?;
        let fields: Vec<&str> = match (member("field"), member("index")) {
            (Some(field), _) => vec![field],
            (None, Some(name)) => {
                let ix = self.indexes.iter().find(|ix| ix.name == name)?;
                ix.parts.iter().map(|(src, _)| src).chain(ix.cond.iter().map(|c| &c.src)).filter_map(index_field).collect()
            }
            _ => return None,
        };
        let wrote = ops.iter().any(|o| o.path == path && fields.iter().all(|f| o.fields.as_ref().is_some_and(|m| m.contains_key(*f))));
        (!fields.is_empty() && !wrote && !self.sees_fields(v, path, &fields)).then(|| path.to_string())
    }

    /// The texts an operation writes into the reference fields of its node.
    fn ref_values<'o>(&self, o: &'o WriteOp) -> Vec<&'o str> {
        let Ok((agg, steps, list)) = self.parse(&o.path, false) else { return vec![] };
        let Some(ty) = list.or_else(|| steps.last().map(|s| s.ty)) else { return vec![] };
        agg.types[ty]
            .refs
            .iter()
            .filter_map(|r| match o.fields.as_ref()?.get(&r.field)? {
                Json::Str(t) => Some(t.as_str()),
                _ => None,
            })
            .collect()
    }

    /// Whether a node with this path is stored (false for a text that names none).
    fn stored(&self, tenant: &str, path: &str) -> bool {
        // A path the sentence goes on after (`Merchant/M1,`, `Party/ZZ/Note:`): what the schema
        // does not take for a path is no node's path with that punctuation. Its shorter
        // readings are looked up on their own.
        if path.ends_with(PUNCTUATION) && self.parse(path, false).is_err() {
            return false;
        }
        let mut found = false;
        let mut look = |src: &mut dyn Src| -> Result<(), Problem> {
            let (agg, psteps, None) = self.parse(path, false)? else { return Ok(()) };
            let (steps, _) = agg.resolve(src, tenant, &psteps, false)?;
            found = src.get(&agg.key(tenant, &steps)?)?.is_some();
            Ok(())
        };
        let read = match &self.store {
            Some(store) => store.read(&mut |src, _| look(src)),
            None => self.mem.state.native_read(|db, _| look(&mut super::Snap { db, txn: oliviadb_core::Txn::new(u64::MAX) })),
        };
        // A node that cannot be looked up is not said to be absent.
        found || read.is_err()
    }

    /// An answer that refuses a write names another node (in its text or in a member:
    /// `target`, `existing`, `cycle`, ...), whatever its status, only when the request named
    /// it, the caller may read it (spec/schema.md 6: a row the caller may not see is as
    /// absent), or it is the value of a reference field the caller wrote or reads in clear
    /// ([`REF_FIELD`]). Whether a node is stored does not matter. A node at or below the
    /// `to` of a `move` or `copy` is named as the node it is taken from may be. The reason
    /// and the other members stay.
    fn without_hidden(&self, app: &App, caller: &Caller, ops: &[WriteOp], mut p: Problem) -> Problem {
        // No operation after the one refused (`op_index`) has run.
        let ran = p.members.iter().find(|(n, _)| *n == "op_index").and_then(|(_, i)| i.as_u64()).map_or(ops.len(), |i| ops.len().min(i as usize + 1));
        let moved: Vec<(&str, &str)> =
            ops[..ran].iter().filter(|o| matches!(o.op.as_str(), "move" | "copy")).filter_map(|o| Some((o.to.as_deref()?, o.path.as_str()))).collect();
        // What the request names: its paths and the values of the reference fields it writes.
        // No other text of it: a list of guesses in a field must not learn which is stored.
        // A `read` or `delete` that passed says nothing: a hidden node reads as null, so a
        // list of guesses would count as named. Only a write, or the operation refused, counts.
        let refused = p.members.iter().find(|(n, _)| *n == "op_index").and_then(|(_, i)| i.as_u64());
        let named: Vec<&str> = ops[..ran]
            .iter()
            .enumerate()
            .filter(|(i, o)| refused == Some(*i as u64) || matches!(o.op.as_str(), "insert" | "put" | "update" | "move" | "copy"))
            .flat_map(|(_, o)| [Some(o.path.as_str()), o.to.as_deref()].into_iter().flatten().chain(self.ref_values(o)))
            .collect();
        // A path the request names, or one above it, says nothing new.
        // What the caller reads and sees is judged by its own profile: the one that applies a
        // proposal holds no grant to read.
        let own = self.view(app, caller).ok();
        let told = |path: &str| {
            named.iter().any(|n| n.strip_prefix(path).is_some_and(|r| r.is_empty() || r.starts_with('/')))
                || own.as_ref().is_some_and(|v| self.would_read(v, path))
        };
        let link = p.members.iter().position(|(n, _)| *n == REF_FIELD).map(|i| p.members.remove(i).1);
        let shown = link.as_ref().is_some_and(|l| {
            l[2] == true || own.as_ref().is_some_and(|v| l[0].as_str().zip(l[1].as_str()).is_some_and(|(node, f)| self.sees_fields(v, node, &[f])))
        });
        let target = p.members.iter().find(|(n, _)| shown && *n == "target").and_then(|(_, t)| t.as_str()).map(String::from);
        let denied = own.as_ref().and_then(|v| self.hidden_link(v, &ops[..ran], &p));
        // A reference value the caller does not see goes, whatever else it may read as.
        if link.is_some()
            && !shown
            && let Some(value) = p.members.iter().find(|(n, _)| *n == "target").and_then(|(_, t)| t.as_str()).map(String::from)
        {
            p.detail = p.detail.replacen(&format!("refers to {value},"), &format!("refers to {UNNAMED},"), 1);
            p.members.retain(|(n, _)| *n != "target");
        }
        let mut seen: BTreeMap<String, bool> = BTreeMap::new();
        let exact = |path: &str| {
            let from = taken_from(path, &moved);
            // A type's path (`Order/Line: ...`) reads like a node's, and names none.
            let type_path = || self.aggs.values().any(|a| a.types.iter().any(|t| t.tpath == path));
            told(path) || target.as_deref() == Some(path) || (from != path && told(&from)) || (type_path() && !self.stored(&caller.identity.tenant, path))
        };
        let mut may_name = |path: &str| {
            *seen.entry(path.to_string()).or_insert_with(|| {
                // What follows a path in a sentence is read with it, unless a node has that key.
                let mut word = path;
                loop {
                    if denied.as_deref() == Some(word) {
                        break false;
                    }
                    if exact(word) {
                        break true;
                    }
                    match word.strip_suffix(PUNCTUATION) {
                        Some(shorter) if !self.stored(&caller.identity.tenant, word) => word = shorter,
                        _ => break false,
                    }
                }
            })
        };
        let aggs: Vec<&str> = self.aggs.keys().map(String::as_str).collect();
        p.detail = unnamed(&p.detail, &aggs, &mut may_name);
        p.members = std::mem::take(&mut p.members).into_iter().filter_map(|(n, v)| Some((n, scrubbed(v, &aggs, &mut may_name)?))).collect();
        p
    }

    #[allow(clippy::too_many_arguments)]
    fn write_named(
        &self,
        app: &App,
        v: &View,
        ops: &[WriteOp],
        hook: Option<Hook<'_>>,
        dry: Option<&mut Option<Dry>>,
        gate: Option<Gate<'_>>,
        idem: Option<&str>,
    ) -> Result<(Value, u64), Problem> {
        let keep_ms = match (idem, &v.guard.profile.idempotency) {
            (None, _) => 0,
            // 1 to 255 characters, as spec/schema.md 6.4 says (OliviaDB/oliviadb#570: the server counted bytes).
            (Some(k), _) if k.is_empty() || k.chars().count() > 255 || k.chars().any(|c| c.is_control()) => {
                return Err(inv("idempotency_key: 1 to 255 characters, no control characters"));
            }
            (Some(_), None) => {
                return Err(inv(format!(
                    "idempotency_key: profile {} does not declare `idempotency keep <duration>`, so the server keeps no result for a key",
                    v.guard.profile.name
                )));
            }
            (Some(_), Some(d)) => oliviadb_schema::ir::duration_ms(d).unwrap_or(0),
        };
        let idem_rec = idem.map(|k| {
            use sha2::{Digest, Sha256};
            let scope = format!("{}\0{}\0{}\0{k}", v.tenant(), v.caller.identity.principal, v.guard.profile.name);
            let body: String = Sha256::digest(format!("{ops:?}").as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
            (super::rk(b"idem", scope.as_bytes()), body)
        });
        // The operations and their paths, without any value: what a repeat is still compared
        // by once the request's hash has been erased with a subject.
        let shape = idem.map(|_| {
            use sha2::{Digest, Sha256};
            let text: Vec<(&str, &str)> = ops.iter().map(|o| (o.op.as_str(), o.path.as_str())).collect();
            Sha256::digest(format!("{text:?}").as_bytes()).iter().map(|b| format!("{b:02x}")).collect::<String>()
        });
        let replay: std::cell::RefCell<Option<(Value, u64)>> = std::cell::RefCell::new(None);
        if ops.is_empty() {
            return Err(inv("no operations"));
        }
        let caller = v.caller;
        let mut dry = dry;
        let mut parsed = vec![];
        let mut named: BTreeSet<&str> = BTreeSet::new();
        for (i, o) in ops.iter().enumerate() {
            for r in refs(&o.path) {
                if !named.contains(r) {
                    return Err(inv(format!("${r}: no earlier operation of this transaction binds it (\"as\")")));
                }
            }
            for (n, _) in &o.bind {
                if !ident(n) || !named.insert(n) {
                    return Err(inv(format!("as {n}: a name of letters, digits and _ , not used twice in the transaction")));
                }
            }
            // `+` assigns a new key: only an insert (or the put that creates a node) has one to assign. On another
            // operation the path would name a key the caller never wrote (issue 597).
            if wants_auto(&o.path) && !matches!(o.op.as_str(), "insert" | "put") {
                return Err(at_op(inv(format!("{} {}: `+` (an assigned key) is only for an insert path", o.op, o.path)), i));
            }
            let probe;
            let plain = refs(&o.path).is_empty() && !wants_auto(&o.path);
            let o = if plain {
                o
            } else {
                probe = WriteOp { path: substitute(&o.path, None)?, ..o.clone() };
                &probe
            };
            parsed.push(self.prepare(app, v, o, plain).map_err(|p| at_op(p, i))?);
        }
        let q = v.guard.quota(super::now_ms());
        if !q.allowed {
            return Err(problem_of(&q));
        }
        Native::observe(app, v, &ops[0].path, &q);
        let limits = app.access.as_ref().map(|a| a.txn.clone()).unwrap_or_default();
        let r = self.transact(|tx| {
            // The mutations so far by the path they resolved to: one mutation per resolved key.
            let mut resolved: Vec<(usize, String)> = vec![];
            if let Some(gate) = gate {
                gate(tx)?;
            }
            if let Some((ik, hash)) = &idem_rec
                && let Some(old) = tx.get(ik)?
            {
                let old: Value = serde_json::from_slice(&old).map_err(|_| internal("idempotency record: bad JSON"))?;
                if old["exp"].as_u64().unwrap_or(0) > super::now_ms() {
                    // A record whose answer is sealed or erased holds no request hash in
                    // clear: what can be compared is compared below.
                    if old["hash"].as_str().is_some_and(|h| h != hash) {
                        return Err(other_request());
                    }
                    // The version the request committed at, when the record has it (it is put there
                    // right after the commit); else the version this call read.
                    let at = old["version"].as_str().and_then(|v| v.parse::<u64>().ok()).unwrap_or_else(|| tx.read_ts());
                    *replay.borrow_mut() = Some((old.clone(), at));
                    return Err(Problem::new(0, REPLAY, "replayed"));
                }
            }
            if idem_rec.is_some() {
                super::collect_subjects();
            }
            let mut registered = vec![];
            // The schema the data is written with, so that a later schema keeps its codes.
            if !self.deployed_recorded.load(Ordering::Relaxed) {
                tx.put(&super::rk(b"deployed", b""), &self.deployed)?;
            }
            let mut b = Batch { max_bytes: Some(limits.max_bytes), ..Batch::default() };
            let mut commit_time: Option<String> = None;
            for (i, (o, (agg, steps, list))) in ops.iter().zip(&parsed).enumerate() {
                // A path with `$name` is parsed again with the values bound so far.
                let late;
                let (o, agg, steps, list) = if refs(&o.path).is_empty() && !wants_auto(&o.path) {
                    (o, *agg, steps.clone(), *list)
                } else {
                    let mut l = WriteOp { path: substitute(&o.path, Some(&b.bound)).map_err(|p| at_op(p, i))?, ..o.clone() };
                    let (a, s, li) = self.prepare(app, v, &l, true).map_err(|p| at_op(p, i))?;
                    if wants_auto(&o.path) {
                        let n = self.take_counter(tx, v.tenant(), a, &s, li, &l.path)?;
                        l.path = format!("{}{n}", l.path.strip_suffix('0').unwrap_or(&l.path));
                    }
                    late = l;
                    let (a, s, li) = self.prepare(app, v, &late, true).map_err(|p| at_op(p, i))?;
                    (&late, a, s, li)
                };
                // `auto commit_time`: one time for every node this transaction inserts.
                let stamped;
                let o = if o.op == "insert" {
                    let stamp = auto_time_fields(agg, &steps, list);
                    if stamp.is_empty() {
                        o
                    } else {
                        let now = commit_time.get_or_insert_with(commit_time_text).clone();
                        let mut f = o.fields.clone().unwrap_or_default();
                        for name in &stamp {
                            if f.contains_key(name) {
                                return Err(inv(format!("{}: {name} is `auto commit_time`: the server writes it, do not give it", o.path)).with("field", name.clone()));
                            }
                            f.insert(name.clone(), Json::Str(now.clone()));
                        }
                        stamped = WriteOp { fields: Some(f), ..o.clone() };
                        &stamped
                    }
                } else {
                    o
                };
                if matches!(o.op.as_str(), "insert" | "update" | "put" | "delete" | "move" | "copy") {
                    // Two operations that name the same key once their `$name` is replaced are one
                    // mistake (a name bound twice, a sequence used twice): refused, where a plain repeat
                    // of a path is the caller's own choice.
                    let via_name = !refs(&ops[i].path).is_empty();
                    if let Some((j, _)) = resolved.iter().find(|(j, p)| *p == o.path && (via_name || !refs(&ops[*j].path).is_empty())) {
                        return Err(at_op(
                            inv(format!("{}: operation {i} names the key operation {j} names, after $name is replaced; one mutation per key", o.path))
                                .with("reason", "alias")
                                .with("alias_of", *j as u64),
                            i,
                        ));
                    }
                    resolved.push((i, o.path.clone()));
                }
                let had = b.results.len();
                if o.op == "read" {
                    // Results stay staged until the backend validates the entire attempt.
                    let mut value = match self.get_with(app, caller, &o.path, &BTreeMap::new(), None, Some(tx), None, None) {
                        Ok(rep) => rep.into_value(),
                        Err(p) if p.status == 404 => Value::Null,
                        Err(p) => return Err(at_op(p, i)),
                    };
                    // Only the outer reply's confirmed commit version is meaningful.
                    if let Some(node) = value.as_object_mut() {
                        node.remove("version");
                    }
                    b.results.push(json!({"op": "read", "path": o.path, "value": value}));
                } else {
                    self.apply(v, tx, &mut b, &mut registered, o, agg, &steps, list).map_err(|p| at_op(p, i))?;
                }
                if o.op == "read" || o.returning.is_some() || o.add.is_some() {
                    b.answered = b.answered.saturating_add(b.results[had..].iter().map(json_len).sum());
                }
                if b.records.len() > limits.max_records as usize {
                    app.count_txn_refused(413);
                    return Err(Problem::new(
                        413,
                        "txn-too-large",
                        format!("one transaction writes at least {} records; this server's txn_limits.max_records is {}", b.records.len(), limits.max_records),
                    )
                    .with("limit", limits.max_records as u64)
                    .with("scope", "server"));
                }
                if tx.buffered_bytes() > limits.max_bytes.saturating_mul(WORK_FACTOR) {
                    return Err(over_work(Some(app), "writes", tx.buffered_bytes(), limits.max_bytes));
                }
                if b.answered > limits.max_bytes.saturating_mul(ANSWER_FACTOR) {
                    return Err(over_work(Some(app), "answers", b.answered, limits.max_bytes));
                }

            }
            // A cascade deletes only what the profile could delete itself (spec/schema.md 6.2:
            // a transaction writes nothing a single write of the profile could not).
            for (gp, shown, rule) in &b.cascaded {
                let d = v.guard.check(gp, &Access::Delete);
                if !d.allowed {
                    app.count_txn_refused(d.status);
                    // The referrer's name tells the value of its reference field.
                    let field = rule.rsplit('.').next().unwrap_or_default();
                    let linked = self.view(app, v.caller).is_ok_and(|own| self.sees_fields(&own, shown, &[field]));
                    let named = if linked { shown.as_str() } else { UNNAMED };
                    // The reason names the node too.
                    let why = if linked { format!(" ({})", d.reason) } else { String::new() };
                    let mut p = problem_of(&d);
                    p.detail = format!(
                        "{}: profile {}: the delete cascades into {named} ({rule}, on delete cascade), and the profile has no grant to delete it{why}; grant `delete` on it or delete the referring records first",
                        oliviadb_mcp::REFUSED_BY_PROFILE,
                        v.guard.profile.name,
                    );
                    return Err(if linked { p.with("target", named) } else { p });
                }
                Native::observe(app, v, gp, &d);
            }
            // The server's limits (spec server-limits.md 7), then the profile's scope
            // (spec/schema.md 6.2): records counted with cascades and reference rules.
            if b.records.len() > limits.max_records as usize {
                app.count_txn_refused(413);
                return Err(Problem::new(
                    413,
                    "txn-too-large",
                    format!("one transaction writes {} records; this server's txn_limits.max_records is {}", b.records.len(), limits.max_records),
                )
                .with("limit", limits.max_records as u64)
                .with("scope", "server"));
            }
            let bytes = tx.write_bytes();
            if bytes > limits.max_bytes {
                app.count_txn_refused(413);
                return Err(Problem::new(
                    413,
                    "txn-too-large",
                    format!("one transaction writes {bytes} bytes; this server's txn_limits.max_bytes is {}", limits.max_bytes),
                )
                .with("limit", limits.max_bytes as u64)
                .with("scope", "server"));
            }
            let d = v.guard.txn(&b.records.iter().cloned().collect::<Vec<_>>(), limits.default_records);
            if !d.allowed {
                app.count_txn_refused(d.status);
                return Err(problem_of(&d));
            }
            Native::observe(app, v, &ops[0].path, &d);
            if let Some(h) = hook {
                h(tx, &b)?;
            }
            if let Some(slot) = dry.as_deref_mut() {
                *slot = Some((b.results, b.records, tx.read_ts()));
                return Err(Problem::new(0, DRY, "dry run"));
            }
            if let Some((ik, hash)) = &idem_rec {
                // Results of a transaction that touched a subject's data are sealed under the
                // keys of those subjects: erasing one of them makes the stored results
                // unreadable, here and in every copy of the store.
                let subjects: Vec<String> = super::collected_subjects().into_iter().filter(|id| self.mem.keys.kek(id, false).is_ok()).collect();
                // Written in the same transaction as the writes: a record is proof that they
                // committed.
                let mut rec = json!({"v": IDEM_RECORD, "exp": super::now_ms().saturating_add(keep_ms), "shape": shape});
                if subjects.is_empty() {
                    rec["hash"] = json!(hash);
                    rec["results"] = json!(b.results);
                } else {
                    // The request's hash is of its values too.
                    let plain = json!({"hash": hash, "results": b.results}).to_string();
                    rec["sealed"] = json!(self.mem.keys.seal(&subjects, plain.as_bytes(), ik).map_err(|e| internal(format!("key store: {e}")))?);
                    // What stays readable after an erasure: which nodes, never their values.
                    rec["results"] = json!(without_values(&b.results));
                }
                tx.put(ik, rec.to_string().as_bytes())?;
            }
            Ok((b.results, b.records, registered))
        });
        // A transaction that failed may have left the collection on.
        super::collected_subjects();
        match r {
            Err(p) if p.kind == DRY => Ok((Value::Null, 0)),
            Err(p) if p.kind == REPLAY => {
                let (old, ts) = replay.borrow_mut().take().ok_or_else(|| internal("replay without a stored result"))?;
                let (ik, hash) = idem_rec.as_ref().ok_or_else(|| internal("replay without a key"))?;
                let results = match old.get("sealed") {
                    Some(s) => {
                        let s: oliviadb_memory::crypto::Sealed = serde_json::from_value(s.clone()).map_err(|_| internal("idempotency record: bad seal"))?;
                        match self.mem.keys.open(&s, ik) {
                            Ok(plain) => {
                                let mut plain: Value = serde_json::from_slice(&plain).map_err(|_| internal("idempotency record: bad JSON"))?;
                                if plain["hash"].as_str() != Some(hash.as_str()) {
                                    return Err(other_request());
                                }
                                Some(plain["results"].take())
                            }
                            Err(oliviadb_memory::crypto::CryptoError::Shredded(_)) => None,
                            Err(e) => return Err(internal(format!("idempotency record: {e}"))),
                        }
                    }
                    None if old["erased"] == json!(true) => None,
                    None => old.get("results").cloned(),
                };
                let out = match results {
                    Some(results) => json!({"results": results, "version": big(ts), "replayed": true}),
                    // The answer was erased with its subject: the writes are done all the same.
                    // The request can only be compared by its operations and paths, or for a
                    // record of 0.6.8 by their number.
                    None => {
                        let kept = old["results"].clone();
                        let other = match old["shape"].as_str() {
                            Some(s) => shape.as_deref() != Some(s),
                            None => kept.as_array().is_some_and(|k| k.len() != ops.len()),
                        };
                        if other {
                            return Err(other_request());
                        }
                        json!({"results": kept, "version": big(ts), "replayed": true, "erased": true,
                            "results_omitted": true, "request_compared": false})
                    }
                };
                Ok((out, ts))
            }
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
                        // The service key a request made on behalf of this principal came through.
                        "key": v.caller.key_id,
                        "profile": v.guard.profile.name,
                        "purpose": v.guard.profile.purpose,
                        "records": records.iter().map(|(a, k)| json!([a, k])).collect::<Vec<_>>(),
                        "version": rep.version.to_string(),
                        "attempts": rep.attempts,
                        // The write of an approved proposal: which one, and who approved it.
                        "proposal": v.via.as_ref().map(|x| x.0.clone()),
                        "approved_by": v.via.as_ref().map(|x| x.1.clone()),
                        "approval_reason": v.via.as_ref().map(|x| x.2.clone()),
                    }));
                }
                // Layouts the transaction registered are known from now on.
                for (aname, ty, number) in registered {
                    let t = &self.aggs[&aname].types[ty];
                    self.codecs.write_ok().insert(number, t.codec.clone());
                    t.layout.store(number, Ordering::Relaxed);
                }
                // The key's record learns the version the request committed at, so that a replay
                // answers it. A failure here leaves the record as it is: a replay then names the
                // version it read (spec/schema.md 6.4).
                if let Some((ik, _)) = &idem_rec {
                    let version = rep.version.to_string();
                    let _ = self.transact(|tx| {
                        if let Some(old) = tx.get(ik)?
                            && let Ok(mut rec) = serde_json::from_slice::<Value>(&old)
                        {
                            rec["version"] = json!(version);
                            tx.put(ik, rec.to_string().as_bytes())?;
                        }
                        Ok(())
                    });
                }
                let mut out = json!({"results": results, "version": big(rep.version), "attempts": rep.attempts});
                if idem.is_some() {
                    out["replayed"] = json!(false);
                }
                Ok((out, rep.version))
            }
            Err(e) => Err(e),
        }
    }

    /// What a request's operation needs before its transaction runs: the aggregate, the
    /// path's steps and the listing, after the checks that need no data and the profile's
    /// grant (recorded in observe mode when `observe`).
    fn prepare<'a>(&'a self, app: &App, v: &View, o: &WriteOp, observe: bool) -> Result<(&'a Agg, Vec<PStep>, Option<usize>), Problem> {
        let caller = v.caller;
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
            "move" | "copy" => self.relocate_access(v, o, agg, &steps, list)?,
            // Insert or update, whichever applies: either grant admits the request
            // here; the transaction checks the one it uses.
            "put" => {
                let upd = Access::Update { fields: o.fields.as_ref().map(|f| f.keys().cloned().collect()).unwrap_or_default() };
                let gp = agg.guard_path(&steps, list);
                if v.guard.check(&gp, &Access::Insert).allowed { Access::Insert } else { upd }
            }
            "read" => {
                super::need(caller, oliviadb_mcp::Profile::Read, "reads need the read scope (oliviadb.read)")?;
                if o.fields.is_some()
                    || o.position.is_some()
                    || o.since.is_some()
                    || o.if_exists
                    || o.add.is_some()
                    || !o.where_conds.is_empty()
                    || !o.after.is_empty()
                    || o.if_version.is_some()
                    || o.returning.is_some()
                {
                    return Err(inv("transaction read accepts only a path"));
                }
                return Ok((agg, steps, list));
            }
            // A precondition: the node is as it was at version `since` (a read).
            "unchanged" => {
                self.local_only("unchanged")?;
                if o.since.is_none() {
                    return Err(inv(format!("unchanged {}: since missing", o.path)));
                }
                Access::Get
            }
            // A precondition on the node's field values (a read).
            "check" => {
                self.local_only("check")?;
                if o.cond.is_none() {
                    return Err(inv(format!("check {}: where missing", o.path)));
                }
                Access::Get
            }
            x => return Err(inv(format!("op {x:?}: insert, update, put, delete, move, copy, unchanged or check"))),
        };
        // A position names whatever twin stands there when the transaction runs, not the one
        // the caller read (or checked): a read-check-write guard cannot rest on it.
        if matches!(o.op.as_str(), "unchanged" | "check") && steps.iter().any(|s| matches!(s.ord, Some(Ord::Pos(_)))) {
            return Err(inv(format!(
                "{} {}: a twin named by position (@n) is whatever stands there at commit; name it by its ordinal (~ordinal)",
                o.op, o.path
            )));
        }
        if !matches!(o.op.as_str(), "insert" | "put" | "move" | "copy") && (list.is_some() || steps.is_empty()) {
            return Err(inv(format!("{}: a write names one node (the path ends with its key)", o.path)));
        }
        if o.add.is_some() && o.op != "update" {
            return Err(inv("add: updates only"));
        }
        if o.cond.is_some() && o.op != "check" {
            return Err(inv("where: checks only"));
        }
        if !o.where_conds.is_empty() && !matches!(o.op.as_str(), "update" | "put" | "delete") {
            return Err(inv(format!("where: a condition on the node, for update, put and delete (a {} has none; `check` is its own operation)", o.op)));
        }
        if !o.after.is_empty() && !matches!(o.op.as_str(), "update" | "put") {
            return Err(inv("after: a condition on the node an update or put leaves"));
        }
        if o.if_version.is_some() && !matches!(o.op.as_str(), "update" | "put" | "delete") {
            return Err(inv("if_version: for update, put and delete (unchanged is its own operation, with since)"));
        }
        if o.aggregate && o.if_version.is_none() && o.op != "unchanged" {
            return Err(inv("scope: aggregate belongs to unchanged or if_version"));
        }
        if o.returning.is_some() && !matches!(o.op.as_str(), "update" | "put") {
            return Err(inv("returning: updates and puts only"));
        }
        if !o.where_conds.is_empty() || !o.after.is_empty() {
            // A condition tells the caller something about the node: it needs the read grant (as `check`).
            let gp = agg.guard_path(&steps, list);
            let d = v.guard.check(&gp, &Access::Get);
            if !d.allowed {
                return Err(problem_of(&d));
            }
        }
        if o.op == "check"
            && (o.fields.is_some()
                || o.add.is_some()
                || o.position.is_some()
                || o.since.is_some()
                || o.if_exists
                || o.if_version.is_some()
                || !o.after.is_empty())
        {
            return Err(inv("check takes a path and where only"));
        }
        if !o.bind.is_empty() {
            let Some(add) = &o.add else { return Err(inv("as: an update with add names the values it binds")) };
            for (n, f) in &o.bind {
                match f {
                    Some(f) if add.contains_key(f) => {}
                    Some(f) => return Err(inv(format!("as {n}: {f} is not a field of add")).with("field", f.clone())),
                    None if add.len() == 1 => {}
                    None => return Err(inv(format!("as {n}: add has several fields, name the one: {{\"{n}\": \"field\"}}"))),
                }
            }
        }
        if let (Some(f), Some(a)) = (&o.fields, &o.add)
            && let Some(both) = a.keys().find(|k| f.contains_key(*k))
        {
            return Err(inv(format!("{both}: in fields and in add")).with("field", both.clone()));
        }
        if o.to.is_some() && !matches!(o.op.as_str(), "move" | "copy") {
            return Err(inv("to: moves and copies only"));
        }
        if !matches!(o.op.as_str(), "delete" | "unchanged" | "check" | "move" | "copy") && o.fields.is_none() && o.add.is_none() {
            return Err(inv(format!("{} {}: fields missing", o.op, o.path)));
        }
        if o.position.is_some() && !matches!(o.op.as_str(), "insert" | "put" | "move" | "copy") {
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
        if observe {
            Native::observe(app, v, &gp, &d);
        }
        Ok((agg, steps, list))
    }

    /// `If-Match` / `If-None-Match` against the node as this transaction reads it: 412 when
    /// the condition does not hold. The validator is that of a read of the node by this
    /// caller ([`super::node_etag`]), so a caller must be allowed to read what it conditions on.
    #[allow(clippy::too_many_arguments)]
    fn check_cond(
        &self,
        v: &View,
        tx: &mut dyn Transaction,
        agg: &Agg,
        psteps: &[PStep],
        list: Option<usize>,
        steps: &[Step],
        k: &[u8],
        old: Option<&[u8]>,
        c: &super::Cond,
        path: &str,
    ) -> Result<(), Problem> {
        let failed = |what: String| Problem::new(412, "precondition-failed", format!("{path}: {what}"));
        // The node as the caller reads it (None: absent, or hidden by a `rows` rule).
        let shown = |tx: &mut dyn Transaction| -> Result<Option<Vec<u8>>, Problem> {
            let Some(stored) = old else { return Ok(None) };
            let d = v.guard.check(&agg.guard_path(psteps, list), &Access::Get);
            if !d.allowed {
                return Err(problem_of(&d));
            }
            let mut out = vec![];
            Ok(self.render_into(&mut out, v, tx, agg, steps, k, stored, &d, None)?.then_some(out))
        };
        match c {
            super::Cond::NoneMatchAny => {
                if old.is_some() {
                    return Err(failed("If-None-Match: * and the node exists".into()));
                }
            }
            super::Cond::Match(tags) => {
                let Some(body) = shown(tx)? else { return Err(failed("If-Match and the node does not exist".into())) };
                let now = super::node_etag(&body).unwrap_or_default();
                // Weak comparison is not offered by a write (RFC 9110 13.1.1: If-Match uses the strong one).
                if !tags.iter().any(|t| t == "*" || *t == now) {
                    return Err(failed(format!("If-Match does not hold; the node's ETag is {now}")).with("etag", now));
                }
            }
        }
        Ok(())
    }

    /// A node's stored bytes when its record is one the caller's `rows` rule admits, else None.
    #[allow(clippy::too_many_arguments)]
    fn shown_to(
        &self,
        v: &View,
        tx: &mut dyn Transaction,
        agg: &Agg,
        tenant: &str,
        k: &[u8],
        ty: &TypeInfo,
        stored: Option<Vec<u8>>,
    ) -> Result<Option<Vec<u8>>, Problem> {
        let Some(s) = stored else { return Ok(None) };
        Ok(match self.open_value(tx, agg, tenant, k, &s, true)? {
            Opened::Fields(f, _) => self.admits(v, tx, ty, &f)?.then_some(s),
            _ => None,
        })
    }

    /// Whether a decision shows a field unmasked: what a caller may learn the value of.
    /// Whether the read grant covers the field (a mask aside).
    pub(super) fn granted_field(d: &Decision, f: &str) -> bool {
        !(d.fields.as_ref().is_some_and(|x| !x.iter().any(|n| n == f)) || d.except.iter().any(|e| e == f))
    }

    pub(super) fn field_shown(v: &View, agg: &Agg, ty: &TypeInfo, d: &Decision, f: &str) -> bool {
        !(d.fields.as_ref().is_some_and(|x| !x.iter().any(|n| n == f)) || d.except.iter().any(|e| e == f) || Native::mask_of(v, agg, ty, f).is_some())
    }

    /// The refusal of the node a write would leave quotes the value it cannot hold, which after
    /// `add`, or for a field the request did not give, comes from what is stored. A caller that
    /// does not read the field (no read scope, no `get` grant, or a field the grant does not show)
    /// is told the field only.
    fn unquoted(v: &View, agg: &Agg, ty: &TypeInfo, psteps: &[PStep], list: Option<usize>, o: &WriteOp, p: Problem) -> Problem {
        let named = p.members.iter().find(|(n, _)| *n == "field").and_then(|(_, f)| f.as_str()).map(String::from);
        let added = |f: &str| o.add.as_ref().is_some_and(|a| a.contains_key(f));
        let given = |f: &str| !added(f) && o.fields.as_ref().is_some_and(|m| m.contains_key(f));
        let reads = v.caller.identity.profiles.contains(&oliviadb_mcp::Profile::Read);
        let d = v.guard.check(&agg.guard_path(psteps, list), &Access::Get);
        let shown = |f: &str| reads && d.allowed && Self::field_shown(v, agg, ty, &d, f);
        let hidden = match &named {
            Some(f) => (!given(f) && !shown(f)).then(|| f.clone()),
            // A sentence that names no field may quote any of those added to.
            None => o.add.iter().flat_map(|a| a.keys()).find(|f| !shown(f)).cloned(),
        };
        let Some(f) = hidden else { return p };
        inv(format!("{}.{f}: the value is outside what the field holds", ty.name)).with("field", f)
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

    /// The next value of the `auto per_parent` key part that `path` (its last part `0` here) ends
    /// with. The counter is stored under the parent's path in the transaction that uses it,
    /// so a refused transaction leaves no gap, a deleted node's value is not given again, and two
    /// inserts under one parent conflict and one retries (spec/schema.md 4.11).
    fn take_counter(&self, tx: &mut dyn Transaction, tenant: &str, agg: &Agg, psteps: &[PStep], list: Option<usize>, path: &str) -> Result<i64, Problem> {
        let last = psteps.last().filter(|_| list.is_none()).ok_or_else(|| inv(format!("{path}: `+` ends a path with a key")))?;
        let node = &agg.types[last.ty].node;
        if !node.key.last().is_some_and(|k| k.auto) {
            return Err(inv(format!("{path}: `+` asks for an assigned key, and the last key part of {} is not `auto per_parent`", node.name)));
        }
        let scope = path.strip_suffix('0').unwrap_or(path);
        let ck = super::rk(b"auto", format!("{tenant}\0{scope}").as_bytes());
        let mut next = match tx.get(&ck)? {
            Some(b) => i64::from_be_bytes(b.try_into().map_err(|_| internal("auto counter: bad length"))?),
            None => 0,
        };
        loop {
            next = next.checked_add(1).ok_or_else(|| Problem::new(409, "counter-exhausted", format!("{path}: the key part counter is exhausted")))?;
            // A key written by hand under the counter is skipped, not overwritten.
            let probe = format!("{scope}{next}");
            let (a, ps, l) = self.parse(&probe, false)?;
            let (steps, _) = a.resolve(tx, tenant, &ps, true)?;
            if l.is_some() || tx.get(&a.key(tenant, &steps)?)?.is_none() {
                break;
            }
        }
        tx.put(&ck, &next.to_be_bytes())?;
        Ok(next)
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
        if matches!(o.op.as_str(), "move" | "copy") {
            return self.relocate(v, tx, b, reg, o, agg, psteps);
        }
        let tenant = v.tenant().to_string();
        let insert = o.op == "insert" || o.op == "put";
        let (mut steps, mut unnamed) = agg.resolve(tx, &tenant, psteps, insert)?;
        if let Some(lt) = list {
            steps.push(Step { ty: lt, key: vec![], ord: None });
            unnamed = true;
        }
        let n = steps.len();
        let ty = &agg.types[steps[n - 1].ty];
        // What the caller wrote: a new twin's ordinal is chosen below, so a message about its absent
        // parent must not show an ordinal that never existed (issue 265).
        let written = agg.path_text(&steps).trim_end_matches('/').to_string();
        if insert && agg.twin(steps[n - 1].ty) && unnamed {
            steps[n - 1].ord = Some(self.place(tx, agg, &tenant, &steps, o.position.as_ref())?);
        } else if o.position.is_some() {
            return Err(inv("position: only for a new twin (a path without ~ordinal)"));
        }
        let path = agg.path_text(&steps);
        let missing = || Problem::new(404, "not-found", format!("{path}: not found")).with("reason", "node-missing");
        if !self.ancestors_visible(v, tx, agg, &steps, n - 1)? {
            return Err(missing());
        }
        if o.op == "unchanged" {
            let k = agg.key(&tenant, &steps)?;
            self.version_holds(v, tx, agg, &tenant, &k, ty, &path, o.since.unwrap(), o.aggregate, "unchanged")?;
            b.results.push(json!({"op": "unchanged", "path": path}));
            return Ok(());
        }
        if o.op == "check" {
            let k = agg.key(&tenant, &steps)?;
            let stored = tx.get(&k)?.ok_or_else(missing)?;
            let fields = match self.open_value(tx, agg, &tenant, &k, &stored, true)? {
                Opened::Fields(f, _) => {
                    if !self.admits(v, tx, ty, &f)? {
                        return Err(missing());
                    }
                    f
                }
                _ => return Err(missing()),
            };
            let d = v.guard.check(&agg.guard_path(psteps, list), &Access::Get);
            let given = Json::Obj(o.cond.clone().unwrap());
            Self::parse_where(v, agg, ty, &d, "check", &given)?.check(&fields, &path, &given)?;
            b.results.push(json!({"op": "check", "path": path}));
            return Ok(());
        }
        if n > 1 && tx.get(&agg.key(&tenant, &steps[..n - 1])?)?.is_none() {
            return Err(Problem::new(404, "not-found", format!("{written}: the parent {} does not exist", agg.path_text(&steps[..n - 1])))
                .with("reason", "parent-missing"));
        }
        let k = agg.key(&tenant, &steps)?;
        let old = tx.get(&k)?;
        if let Some(c) = &o.precond {
            self.check_cond(v, tx, agg, psteps, list, &steps, &k, old.as_deref(), c, &path)?;
        }
        // A proposal applies to the nodes as it saw them: one that was changed or deleted
        // since (and was not made by this very proposal) is a conflict.
        if let Some(base) = o.base
            && o.op != "insert"
            && !b.inserted.contains(&path)
        {
            let then = tx
                .get_at(&k, base)?
                .ok_or_else(|| Problem::new(410, "gone", format!("{path}: version {base} the proposal was made against is older than the versions kept")))?;
            if old != then {
                return Err(Problem::new(412, "precondition-failed", format!("{path} changed since version {base}, which the proposal was made against")));
            }
        }
        if let Some(since) = o.if_version {
            self.version_holds(v, tx, agg, &tenant, &k, ty, &path, since, o.aggregate, "if_version")?;
        }
        if o.op == "insert" {
            b.inserted.insert(path.clone());
        }
        let old_fields = match &old {
            Some(s) => match self.open_value(tx, agg, &tenant, &k, s, true)? {
                Opened::Fields(f, _) => {
                    if !self.admits(v, tx, ty, &f)? {
                        return Err(missing());
                    }
                    Some(f)
                }
                _ => return Err(missing()),
            },
            None => None,
        };
        match &old_fields {
            Some(f) => self.guard_conds(v, agg, ty, psteps, list, &o.where_conds, "where", f, &path)?,
            // A put that creates the node has nothing the conditions could hold of; an update or delete
            // of a node that is not there is 404 below (a delete with `if_exists` deletes nothing).
            None if o.op == "put" && !o.where_conds.is_empty() => {
                return Err(self.condition_problem(&o.where_conds[0], "where", 0, &path, vec![]).with("reason", "node-missing"));
            }
            None => {}
        }
        b.records.insert((agg.name.clone(), agg.seg_text(&steps[0])));
        // put: an update when the node exists, an insert when not; the grant of the one
        // it is.
        let op = match o.op.as_str() {
            "put" => {
                let (op, access) = match &old {
                    Some(_) if o.merge => ("update", Access::Update { fields: o.fields.as_ref().map(|f| f.keys().cloned().collect()).unwrap_or_default() }),
                    // A put replaces the node: a field it sets to another value, or leaves out
                    // (it is cleared), is a change the update grant must cover; a field it
                    // sends unchanged is not (#256).
                    Some(_) => {
                        let given = o.fields.as_ref();
                        let mut fields: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
                        for (n, x) in given.into_iter().flatten() {
                            // An absent field and a field sent as null are the same value: no change (#581).
                            if old_fields.as_ref().and_then(|f| f.iter().find(|(m, _)| m == n)).map_or(!matches!(x, Json::Null), |(_, was)| was != x) {
                                fields.insert(n.clone());
                            }
                        }
                        // A field left out is cleared: a change, unless it was absent already (absent to
                        // absent is no change; adding an optional field to a schema must not make a
                        // client that does not know it fail under a field-restricted grant, #581).
                        for (n, was) in old_fields.iter().flatten() {
                            if !matches!(was, Json::Null) && given.is_none_or(|g| !g.contains_key(n)) {
                                fields.insert(n.clone());
                            }
                        }
                        ("update", Access::Update { fields: fields.into_iter().collect() })
                    }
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
        let mut added: Vec<(String, Json)> = vec![];
        let new = match op {
            "insert" => {
                if old.is_some() {
                    return Err(Problem::new(409, "conflict", format!("{path}: the node exists")).with("reason", "exists"));
                }
                // `string(n)` is at most n bytes of UTF-8 (docs/schema-language.md), for a key
                // part as for a field (#255). Only a new node is checked: keys written before
                // the check stay readable, updatable and deletable.
                for (part, kv) in ty.key.iter().zip(&steps[n - 1].key) {
                    if let (oliviadb_schema::ir::Type::String { len, .. }, oliviadb_core::typedkey::KeyValue::Str(s)) = (&part.ty, kv)
                        && s.len() > *len as usize
                    {
                        return Err(inv(format!("{}.{}: {} bytes of UTF-8, at most {len}", ty.name, part.name, s.len()))
                            .with("field", part.name.clone())
                            .with("limit", *len as u64));
                    }
                }
                o.fields.clone().unwrap()
            }
            // A put over an existing node replaces it: only the body's fields remain, and the
            // node must then be as complete as a new one (a missing required field is refused
            // by the codec, as on create). PATCH ("update") merges (#256).
            "update" if o.op == "put" && !o.merge => {
                old_fields.as_ref().ok_or_else(missing)?;
                o.fields.clone().unwrap_or_default()
            }
            "update" => {
                let mut cur: BTreeMap<String, Json> = old_fields.clone().ok_or_else(missing)?.into_iter().collect();
                let none = BTreeMap::new();
                let given = o.fields.as_ref().unwrap_or(&none);
                // An update refuses what an insert refuses (#448): a field the type does not
                // have, and a key field, which the update cannot change (the key is the path).
                for f in given.keys() {
                    if ty.key.iter().any(|k| k.name == *f) {
                        return Err(inv(format!("{}: field {f} is part of the key; an update cannot change a key", ty.tpath)).with("field", f.clone()));
                    }
                    if !ty.codec.names().any(|n| n == f) {
                        return Err(inv(format!("{}: no field {f}", ty.name)).with("field", f.clone()));
                    }
                }
                for (f, x) in given {
                    cur.insert(f.clone(), x.clone());
                }
                if let Some(add) = &o.add {
                    let types = ty.codec.fields();
                    for (f, d) in add {
                        let t = types.iter().find(|x| &x.name == f).ok_or_else(|| inv(format!("add {f}: no such field of {path}")).with("field", f.clone()))?;
                        // The range check of a sum would give the stored value away.
                        let read = v.guard.check(&agg.guard_path(psteps, list), &Access::Get);
                        if Native::mask_of(v, agg, ty, f).is_some() || (read.allowed && !Self::granted_field(&read, f)) {
                            return Err(Problem::new(
                                403,
                                "forbidden",
                                format!("{}: add {f}: the profile does not see this field in clear", oliviadb_mcp::REFUSED_BY_PROFILE),
                            )
                            .with("field", f.clone()));
                        }
                        // An absent optional field arrives as null: `add` does not treat it as 0 (#280).
                        let now = cur.get(f).filter(|x| !matches!(x, Json::Null)).ok_or_else(|| {
                            inv(format!("add {f}: {path} has no value of it (add does not start from 0; write the field first)")).with("field", f.clone())
                        })?;
                        let sum = oliviadb_schema::codec::add_value(&t.ty, now, d).map_err(|e| inv(format!("add {f}: {e}")))?;
                        added.push((f.clone(), sum.clone()));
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
                    // The discriminator was not changed, so the field the request gave belongs to
                    // another case: say that (it names the field), not the field of the kept case
                    // that the stripped node is now missing (issue 130).
                    if ty.codec.encode(&cur).is_err() {
                        return Err(Self::unquoted(v, agg, ty, psteps, list, o, field_problem(e)));
                    }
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
                // A profile without row rules hides nothing: its deletes look at nothing more.
                if !v.guard.profile.rows.is_empty() {
                    self.check_dependents(v, tx, b, agg, &k)?;
                }
                let deleted = self.delete_tree(tx, b, &tenant, agg, &k, false)?;
                b.results.push(json!({"op": "delete", "path": path, "deleted": deleted}));
                return Ok(());
            }
        };
        let mut new = new;
        let targets = self.check_refs(tx, agg, &tenant, &steps, &mut new, old_fields.as_deref()).map_err(|p| {
            let Some(field) = p.members.iter().find(|(n, _)| *n == "field").and_then(|(_, f)| f.as_str()).map(String::from) else {
                return p;
            };
            let wrote = o.fields.as_ref().is_some_and(|f| f.contains_key(&field));
            let link = json!([o.path, field, wrote]);
            p.with(REF_FIELD, link)
        })?;
        if !o.after.is_empty() {
            let left: Vec<(String, Json)> = new.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            self.guard_conds(v, agg, ty, psteps, list, &o.after, "after", &left, &path)?;
        }
        let data = ty.codec.encode(&new).map_err(|e| Self::unquoted(v, agg, ty, psteps, list, o, field_problem(e)))?;
        let shown: Vec<(String, Json)> = new.into_iter().collect();
        if !self.admits(v, tx, ty, &shown)? {
            return Err(Problem::new(
                403,
                "forbidden",
                format!("{}: {path}: the profile's rows do not admit what this write leaves", oliviadb_mcp::REFUSED_BY_PROFILE),
            ));
        }
        // Index and reference entries: the old ones go, the new ones come.
        let mut old_e = vec![];
        if let Some(f) = &old_fields {
            old_e = self.index_entries(agg, &tenant, &steps, &k, f, tx)?;
            for (field, t) in self.ref_targets(agg, &tenant, &steps, f)? {
                old_e.push((super::index::ref_key(&tenant, &t, &k), field.into_bytes()));
            }
        }
        let mut new_e = self.index_entries(agg, &tenant, &steps, &k, &shown, tx)?;
        for (field, t) in targets {
            new_e.push((super::index::ref_key(&tenant, &t, &k), field.into_bytes()));
        }
        for (ek, _) in &old_e {
            if !new_e.iter().any(|(nk, _)| nk == ek) {
                self.remove_entry(tx, &tenant, ek, &k)?;
            }
        }
        for (ek, ev) in &new_e {
            self.add_entry(tx, &tenant, ek, ev, old_e.iter().any(|(old, _)| old == ek))?;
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
        let mut result = json!({"op": op, "path": path});
        if !added.is_empty() || o.returning.is_some() {
            // The new values of the fields added to and of the fields asked for with `returning`, for
            // the ones the caller may read; a name bound by `as` is a value added to, as the key of a
            // later operation's path. A key without the read scope is answered only what the request
            // itself gave: a sum, a stored or a defaulted value needs `read`.
            let d = v.guard.check(&agg.guard_path(psteps, list), &Access::Get);
            let reads = v.caller.identity.profiles.contains(&oliviadb_mcp::Profile::Read);
            let gave = |f: &str| o.fields.as_ref().is_some_and(|g| g.contains_key(f)) && o.add.as_ref().is_none_or(|a| a.iter().all(|(n, _)| n != f));
            let mut values = serde_json::Map::new();
            for (f, x) in &added {
                if reads && d.allowed && Self::field_shown(v, agg, ty, &d, f) {
                    values.insert(f.clone(), super::sv(x));
                }
            }
            match &o.returning {
                None => {}
                Some(Returning::All) => {
                    for (f, x) in &shown {
                        if (reads || gave(f)) && d.allowed && Self::field_shown(v, agg, ty, &d, f) {
                            values.insert(f.clone(), super::sv(x));
                        }
                    }
                }
                Some(Returning::Fields(names)) => {
                    let known = ty.codec.fields();
                    for f in names {
                        if !known.iter().any(|k| k.name == *f) {
                            return Err(inv(format!("returning {f}: no such field of {path}")).with("field", f.clone()));
                        }
                        if !(reads || gave(f)) {
                            return Err(
                                Problem::new(403, "forbidden", format!("returning {f}: reads need the read scope (oliviadb.read)")).with("field", f.clone())
                            );
                        }
                        if !(d.allowed && Self::field_shown(v, agg, ty, &d, f)) {
                            return Err(Problem::new(
                                403,
                                "forbidden",
                                format!("{}: returning {f}: the profile does not show it of {path}", oliviadb_mcp::REFUSED_BY_PROFILE),
                            )
                            .with("field", f.clone()));
                        }
                        let x = shown.iter().find(|(n, _)| n == f).map_or(Json::Null, |(_, x)| x.clone());
                        values.insert(f.clone(), super::sv(&x));
                    }
                }
            }
            for (name, f) in &o.bind {
                let f = f.clone().or_else(|| added.first().map(|(f, _)| f.clone())).unwrap();
                let Some((_, x)) = added.iter().find(|(n, _)| *n == f) else { continue };
                if !(d.allowed && Self::field_shown(v, agg, ty, &d, &f)) {
                    return Err(Problem::new(
                        403,
                        "forbidden",
                        format!("{}: as {name}: the profile does not show {f} of {path}", oliviadb_mcp::REFUSED_BY_PROFILE),
                    ));
                }
                b.bound.insert(name.clone(), text_of(x));
            }
            if !(values.is_empty() && !reads && o.returning.is_none()) {
                result["values"] = Value::Object(values);
            }
        }
        b.results.push(result);
        Ok(())
    }

    /// The conditions of one phase (`where` or `after`) over the node's fields: the first that is not
    /// true is the 412 `condition-failed`, with its place in the list.
    #[allow(clippy::too_many_arguments)]
    fn guard_conds(
        &self,
        v: &View,
        agg: &Agg,
        ty: &TypeInfo,
        psteps: &[PStep],
        list: Option<usize>,
        conds: &[Guard],
        phase: &'static str,
        fields: &[(String, Json)],
        path: &str,
    ) -> Result<(), Problem> {
        if conds.is_empty() {
            return Ok(());
        }
        let d = v.guard.check(&agg.guard_path(psteps, list), &Access::Get);
        for (i, g) in conds.iter().enumerate() {
            let f = Self::parse_guard(v, agg, ty, &d, phase, &g.cond).map_err(|p| p.with("condition", i as u64))?;
            if !f.holds(fields, phase).map_err(|p| p.with("condition", i as u64))? {
                let more = f.failure_members(fields)?;
                return Err(self.condition_problem(g, phase, i, path, more));
            }
        }
        Ok(())
    }

    fn condition_problem(&self, g: &Guard, phase: &'static str, i: usize, path: &str, more: Vec<(&'static str, Value)>) -> Problem {
        let what = match &g.name {
            Some(n) => format!("condition {n:?} ({phase} #{i})"),
            None => format!("condition #{i} ({phase})"),
        };
        let mut p = Problem::new(412, "condition-failed", format!("{path}: {what} does not hold: {}", g.cond.canonical()))
            .with("path", path.to_string())
            .with("phase", phase)
            .with("condition", i as u64);
        if let Some(n) = &g.name {
            p = p.with("condition_name", n.as_str());
        }
        for (k, x) in more {
            p = p.with(k, x);
        }
        p
    }

    /// The node (with `aggregate`: the node and its subtree) is as it was at version `since`, as the caller
    /// sees it: `unchanged` and `if_version`. 412 `not-yet-visible` for a version this transaction cannot
    /// read yet, 410 for one older than the versions kept, 412 `precondition-failed` when it changed.
    #[allow(clippy::too_many_arguments)]
    fn version_holds(
        &self,
        v: &View,
        tx: &mut dyn Transaction,
        agg: &Agg,
        tenant: &str,
        k: &[u8],
        ty: &TypeInfo,
        path: &str,
        since: u64,
        aggregate: bool,
        what: &'static str,
    ) -> Result<(), Problem> {
        if since > tx.read_ts() {
            return Err(Problem::new(412, "not-yet-visible", format!("{what} {path}: version {since} is newer than this transaction reads")));
        }
        let gone = || Problem::new(410, "gone", format!("{what} {path}: version {since} is older than the versions kept"));
        if aggregate {
            // Every key of the subtree, as it was and as it is: a changed value, a node added or a node
            // removed since is a change (a range read is recorded, so a node inserted by a concurrent
            // transaction conflicts as well). A `rows` rule would let a change of a hidden node show.
            if agg.types.iter().any(|t| Self::has_rows(v, t)) {
                return Err(inv(format!(
                    "{what} {path}: scope aggregate: the profile has rows rules in this aggregate, a change of a node it hides would show"
                )));
            }
            const MAX_SUBTREE: usize = 100_000;
            let end = oliviadb_core::pathkey::prefix_successor(k);
            let then = tx.scan_at(k, end.as_deref(), since, MAX_SUBTREE)?.ok_or_else(gone)?;
            let too_big = || {
                Problem::new(413, "txn-too-large", format!("{what} {path}: scope aggregate: the subtree has more than {MAX_SUBTREE} nodes"))
                    .with("limit", MAX_SUBTREE as u64)
                    .with("scope", "server")
            };
            let then = then.ok_or_else(too_big)?;
            let now = Src::scan(tx, k, end.as_deref())?;
            if now.len() > MAX_SUBTREE {
                return Err(too_big());
            }
            if now != then {
                return Err(Problem::new(412, "precondition-failed", format!("{path}: the node or something below it changed since version {since}"))
                    .with("path", path.to_string())
                    .with("reason", "changed")
                    .with("scope", "aggregate")
                    .with("since", big(since)));
            }
            return Ok(());
        }
        let then = tx.get_at(k, since)?.ok_or_else(gone)?;
        let now = tx.get(k)?;
        // The precondition is about the node as the caller sees it: a record the `rows` rule hides is as a
        // record that is not there (it did not change, whatever its stored bytes did), as the answer to
        // `check` for it is 404.
        let (then, now) = (self.shown_to(v, tx, agg, tenant, k, ty, then)?, self.shown_to(v, tx, agg, tenant, k, ty, now)?);
        if now != then {
            return Err(Problem::new(412, "precondition-failed", format!("{path} changed since version {since}"))
                .with("path", path.to_string())
                .with("reason", "changed")
                .with("since", big(since)));
        }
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
    pub(super) fn place_twin(&self, tx: &mut dyn Transaction, agg: &Agg, tenant: &str, steps: &[Step], position: Option<&Json>) -> Result<Vec<u8>, Problem> {
        self.place(tx, agg, tenant, steps, position)
    }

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
            ords.iter().position(|x| *x == o).ok_or_else(|| Problem::new(404, "not-found", "position: no such twin").with("reason", "node-missing"))
        };
        let between = |lo: Option<&Vec<u8>>, hi: Option<&Vec<u8>>| oliviadb_core::pathkey::ordinal_between(lo.map(|x| x.as_slice()), hi.map(|x| x.as_slice()));
        // Twins of one key list in the key's direction: a new twin goes after the older ones, but before
        // them when the key's first part is `desc` (newest first, #378).
        let newest_first = agg.types[s.ty].key.first().is_some_and(|p| p.desc);
        let ord = match position {
            None if newest_first => between(None, ords.first()),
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
        };
        ordinal_fits(&agg.types[s.ty].tpath, &ord)?;
        Ok(ord)
    }

    /// Delete a node and its subtree, its index and reference entries, and apply the
    /// `on delete` rules of references to what goes (`erasure`: a data subject's
    /// erasure, which no reference can stop). The number of nodes deleted.
    /// Whether the subject's key of a record is lost or does not open.
    fn key_is_missing(&self, agg: &Agg, tenant: &str, steps: &[Step]) -> bool {
        agg.subject && self.mem.keys.kek(&Self::subject_kek(agg, tenant, &steps[0]), false).is_err_and(|e| e.is_missing_key())
    }

    /// Remove every index and reference entry that leads to `node`, found by looking at the
    /// entries, not at the record.
    fn remove_entries_of(&self, tx: &mut dyn Transaction, agg: &Agg, tenant: &str, ty: usize, node: &[u8]) -> Result<(), Problem> {
        for ix in self.indexes.iter().filter(|ix| ix.agg == agg.name && ix.ty == ty) {
            let prefix = super::index::ix_prefix(tenant, &ix.name);
            let end = oliviadb_core::pathkey::prefix_successor(&prefix);
            for (k, v) in Src::scan(tx, &prefix, end.as_deref())? {
                if v == node {
                    tx.delete(&k)?;
                }
            }
        }
        let prefix = super::index::refs_prefix(tenant);
        let end = oliviadb_core::pathkey::prefix_successor(&prefix);
        for (k, _) in Src::scan(tx, &prefix, end.as_deref())? {
            // prefix, the target's length, the target, the referrer
            let rest = &k[prefix.len()..];
            if let Some(n) = rest.get(..4).and_then(|n| n.try_into().ok()).map(u32::from_be_bytes)
                && rest.get(4 + n as usize..) == Some(node)
            {
                tx.delete(&k)?;
            }
        }
        Ok(())
    }

    /// Refuses the delete of the node at `root` when a node it would take with it (below it, or
    /// through `on delete cascade`) is hidden by the row rules of the profile (spec/schema.md
    /// 6.2). It goes over what [`Native::delete_tree`] will remove before anything is removed,
    /// so that `via` rules still reach the nodes that go.
    fn check_dependents(&self, v: &View, tx: &mut dyn Transaction, b: &Batch, agg: &Agg, root: &[u8]) -> Result<(), Problem> {
        let tenant = v.tenant();
        let mut work: Vec<(String, Vec<u8>)> = vec![(agg.name.clone(), root.to_vec())];
        let mut seen: std::collections::BTreeSet<Vec<u8>> = Default::default();
        while let Some((aname, top)) = work.pop() {
            let agg = &self.aggs[&aname];
            let end = oliviadb_core::pathkey::prefix_successor(&top);
            // The same bound as the delete's own, before the subtree is read.
            if let Some(max) = b.max_bytes {
                let room = max.saturating_mul(WORK_FACTOR).saturating_sub(tx.buffered_bytes());
                if !tx.fits(&top, end.as_deref(), usize::MAX, room, true)? {
                    return Err(over_work(None, "writes", max.saturating_mul(WORK_FACTOR).saturating_add(1), max));
                }
            }
            let ns = agg.ns(tenant).len();
            let referenced = self.is_referenced(agg);
            for (k, stored) in &Src::scan(tx, &top, end.as_deref())? {
                if !seen.insert(k.clone()) {
                    continue;
                }
                // The node the request names has been checked.
                if k != root {
                    self.check_dependent(v, tx, agg, &agg.steps_of(&k[ns..])?, k, stored, *k == top)?;
                }
                if !referenced {
                    continue;
                }
                let rp = super::index::ref_prefix(tenant, k);
                let end = oliviadb_core::pathkey::prefix_successor(&rp);
                for (rk, field) in Src::scan(tx, &rp, end.as_deref())? {
                    let referrer = rk[rp.len()..].to_vec();
                    let Some((ra, rty)) = self.type_of(tenant, &referrer) else { continue };
                    let mut fields = vec![String::from_utf8_lossy(&field).into_owned()];
                    if let Some(stored) = tx.get(&referrer)?
                        && let Ok(rsteps) = ra.steps_of(&referrer[ra.ns(tenant).len()..])
                        && let Opened::Fields(rf, _) = self.open_value(tx, ra, tenant, &referrer, &stored, true)?
                    {
                        let all: Vec<String> = self.ref_targets(ra, tenant, &rsteps, &rf)?.into_iter().filter(|(_, t)| t == k).map(|(f, _)| f).collect();
                        if !all.is_empty() {
                            fields = all;
                        }
                    }
                    // As the delete decides: restrict over cascade over keep (a restrict refuses
                    // the delete there).
                    let rules: Vec<OnDelete> = fields.iter().filter_map(|f| ra.types[rty].refs.iter().find(|r| r.field == *f)).map(|r| r.on_delete).collect();
                    if rules.iter().any(|r| matches!(r, OnDelete::Cascade)) && !rules.iter().any(|r| matches!(r, OnDelete::Restrict)) {
                        work.push((ra.name.clone(), referrer));
                    }
                }
            }
        }
        Ok(())
    }

    /// One node of [`Native::check_dependents`]. The refusal names nothing: not the node, its
    /// class or how many there are. `top` is the first node of a subtree, whose ancestors are
    /// checked too.
    #[allow(clippy::too_many_arguments)]
    fn check_dependent(&self, v: &View, tx: &mut dyn Transaction, agg: &Agg, steps: &[Step], k: &[u8], stored: &[u8], top: bool) -> Result<(), Problem> {
        let hidden = || Problem::new(403, "forbidden", format!("{}: the record has dependents this profile may not delete", oliviadb_mcp::REFUSED_BY_PROFILE));
        let n = steps.len();
        let ty = &agg.types[steps[n - 1].ty];
        let ruled = |i: usize| Self::has_rows(v, &agg.types[steps[i].ty]);
        if !(ruled(n - 1) || (top && (0..n - 1).any(ruled))) {
            return Ok(());
        }
        if top && !self.ancestors_visible(v, tx, agg, steps, n - 1)? {
            return Err(hidden());
        }
        if !Self::has_rows(v, ty) {
            return Ok(());
        }
        match self.open_value(tx, agg, v.tenant(), k, stored, true)? {
            Opened::Fields(f, _) if self.admits(v, tx, ty, &f)? => Ok(()),
            _ => Err(hidden()),
        }
    }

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
            // Every node found is deleted, so its key is written: a subtree whose keys alone
            // are over the bound is refused before it is read.
            if let Some(max) = b.max_bytes {
                let room = max.saturating_mul(WORK_FACTOR).saturating_sub(tx.buffered_bytes());
                if !tx.fits(&top, end.as_deref(), usize::MAX, room, true)? {
                    return Err(over_work(None, "writes", max.saturating_mul(WORK_FACTOR).saturating_add(1), max));
                }
            }
            let nodes = Src::scan(tx, &top, end.as_deref())?;
            gone.push(top.clone());
            let ns = agg.ns(tenant).len();
            let referenced = self.is_referenced(agg);
            for (k, stored) in &nodes {
                let steps = agg.steps_of(&k[ns..])?;
                b.records.insert((agg.name.clone(), agg.seg_text(&steps[0])));
                // Erasing a record whose key is lost: it cannot say which entries are its
                // own, so every entry of its type is looked at for one that leads to it.
                if erasure && self.key_is_missing(agg, tenant, &steps) {
                    self.remove_entries_of(tx, agg, tenant, steps.last().unwrap().ty, k)?;
                } else if let Opened::Fields(f, _) = self.open_value(tx, agg, tenant, k, stored, true)? {
                    for (ek, _) in self.index_entries(agg, tenant, &steps, k, &f, tx)? {
                        self.remove_entry(tx, tenant, &ek, k)?;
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
                let referrers = if referenced { Src::scan(tx, &rp, end.as_deref())? } else { vec![] };
                for (rk, field) in referrers {
                    let referrer = rk[rp.len()..].to_vec();
                    if gone.iter().any(|g| referrer.starts_with(g)) {
                        continue;
                    }
                    let Some((ra, rty)) = self.type_of(tenant, &referrer) else { continue };
                    let field = String::from_utf8_lossy(&field).into_owned();
                    // The entry holds one field, the last that was written, though a record may
                    // refer to this node through several: read the record and take the
                    // strictest rule of them all, restrict over cascade over keep (#489).
                    let mut fields = vec![field.clone()];
                    if let Some(stored) = tx.get(&referrer)?
                        && let Ok(rsteps) = ra.steps_of(&referrer[ra.ns(tenant).len()..])
                        && !(erasure && self.key_is_missing(ra, tenant, &rsteps))
                        && let Opened::Fields(rf, _) = self.open_value(tx, ra, tenant, &referrer, &stored, true)?
                    {
                        let all: Vec<String> = self.ref_targets(ra, tenant, &rsteps, &rf)?.into_iter().filter(|(_, t)| t == k).map(|(f, _)| f).collect();
                        if !all.is_empty() {
                            fields = all;
                        }
                    }
                    let rank = |f: &String| match ra.types[rty].refs.iter().find(|r| r.field == *f).map(|r| r.on_delete).unwrap_or(OnDelete::Keep) {
                        OnDelete::Restrict => 2,
                        OnDelete::Cascade => 1,
                        OnDelete::Keep => 0,
                    };
                    let field = fields.iter().max_by_key(|f| rank(f)).cloned().unwrap_or(field);
                    let info = if erasure {
                        let r = ra.types[rty].refs.iter().filter(|r| fields.contains(&r.field));
                        r.clone().find(|r| r.on_erase == OnErase::Cascade).or_else(|| r.clone().next())
                    } else {
                        ra.types[rty].refs.iter().find(|r| r.field == field)
                    };
                    let rule = info.map(|r| r.on_delete).unwrap_or(OnDelete::Keep);
                    match rule {
                        // Erasing a data subject: a referrer goes with it when its ref says
                        // `on erase cascade` (whatever `on delete` says); otherwise it stays.
                        _ if erasure => {
                            if info.is_some_and(|r| r.on_erase == OnErase::Cascade) {
                                work.push((ra.name.clone(), referrer));
                            }
                        }
                        OnDelete::Restrict => {
                            return Err(Problem::new(
                                409,
                                "conflict",
                                format!("{} is referred to by {} ({field}, on delete restrict)", self.node_path(tenant, k), self.node_path(tenant, &referrer)),
                            )
                            .with("reason", "referenced")
                            .with("target", self.node_path(tenant, k))
                            .with("existing", self.node_path(tenant, &referrer))
                            .with("field", field.as_str()));
                        }
                        OnDelete::Cascade => {
                            if let Ok(rs) = ra.steps_of(&referrer[ra.ns(tenant).len()..]) {
                                b.cascaded.push((ra.guard_path_of(&rs), ra.path_text(&rs), format!("{}.{field}", ra.types[rty].name)));
                            }
                            work.push((ra.name.clone(), referrer));
                        }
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
        old: Option<&[(String, Json)]>,
    ) -> Result<Vec<(String, Vec<u8>)>, Problem> {
        let ty = &agg.types[steps.last().unwrap().ty];
        let mut out = vec![];
        for r in &ty.refs {
            let Some(Json::Str(val)) = fields.get(&r.field).cloned() else { continue };
            if val.is_empty() {
                if r.optional {
                    // "No reference" is null, never the empty text (#449).
                    fields.insert(r.field.clone(), Json::Null);
                } else if !old.is_some_and(|o| o.iter().any(|(n, v)| *n == r.field && matches!(v, Json::Str(s) if s.is_empty()))) {
                    // A required ref names a target. A node stored before this check with an
                    // empty value stays updatable while the field is left as it is.
                    return Err(inv(format!(
                        "{}: {} is a required ref and cannot be empty; name its target, or declare the field optional and leave it out",
                        ty.tpath, r.field
                    ))
                    .with("field", r.field.as_str())
                    .with("reason", "empty-ref"));
                }
                continue;
            }
            let (ta, tsteps) = self.ref_resolve(agg, tenant, steps, r, &val)?;
            let tk = ta.key(tenant, &tsteps)?;
            if src.get(&tk)?.is_none() {
                let target = ta.path_text(&tsteps);
                return Err(inv(format!("{}: {} refers to {}, which does not exist", ty.tpath, r.field, target))
                    .with("field", r.field.as_str())
                    .with("target", target));
            }
            let canon = self.ref_text(ta, r, &tsteps);
            fields.insert(r.field.clone(), Json::Str(canon));
            out.push((r.field.clone(), tk));
        }
        Ok(out)
    }
}

/// Issue 126: ordinals grow where inserts crowd one place, and every key below the twin carries
/// the ordinal. Past [`MAX_ORDINAL`] bytes the insert is refused, while the twin's subtree still
/// fits in the path key bound (an eighth of it), instead of letting the keys become unusable at
/// the bound itself.
/// The `auto commit_time` fields of the type an insert writes.
fn auto_time_fields(agg: &Agg, psteps: &[PStep], list: Option<usize>) -> Vec<String> {
    let ty = match list {
        Some(t) => t,
        None => match psteps.last() {
            Some(s) => s.ty,
            None => return vec![],
        },
    };
    agg.types[ty].node.fields.iter().filter(|f| f.auto_time).map(|f| f.name.clone()).collect()
}

/// The server's clock as a timestamp value, to the microsecond.
fn commit_time_text() -> String {
    let micros = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as i64).unwrap_or(0);
    oliviadb_schema::codec::timestamp_text(micros)
}

pub(crate) fn ordinal_fits(tpath: &str, ord: &[u8]) -> Result<(), Problem> {
    if ord.len() > MAX_ORDINAL {
        return Err(inv(format!(
            "{tpath}: the new twin's ordinal would be {} bytes, at most {MAX_ORDINAL} (path keys are at most {MAX_PATH_KEY} bytes and every key below the twin carries it); insert at the end or the start of the list, or write the list again in the order it is read",
            ord.len()
        ))
        .with("limit", MAX_ORDINAL as u64));
    }
    Ok(())
}

/// A codec refusal as the problem of the field it is about: `Type.field: ...`, `Type: field
/// f missing`, `Type: field f belongs to a variant case ...` and `Type: no field f` carry `field`;
/// an overflow ("at most N") carries `limit` (issues 130, 151). The text stays the detail.
pub(crate) fn field_problem(e: String) -> Problem {
    let word = |s: &str| s.chars().take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '#' | '@' | '$' | '-')).collect::<String>();
    let field = if let Some((head, _)) = e.split_once(": ")
        && let Some((ty, f)) = head.split_once('.')
        && !ty.contains(' ')
        && !f.contains(' ')
    {
        Some(f.to_string())
    } else {
        ["field ", "no field "].iter().find_map(|k| e.split_once(": ").and_then(|(_, rest)| rest.strip_prefix(k)).map(word)).filter(|w| !w.is_empty())
    };
    let limit = e.rsplit_once("at most ").map(|(_, n)| word(n)).and_then(|n| n.parse::<u64>().ok());
    let mut p = inv(e);
    if let Some(f) = field {
        p = p.with("field", f);
    }
    if let Some(l) = limit {
        p = p.with("limit", l);
    }
    p
}

#[cfg(test)]
mod ordinal_tests {
    use super::*;

    #[test]
    fn a_twin_ordinal_past_the_bound_is_refused_before_the_path_key_bound() {
        // Issue 126; the bound is an eighth of spec/path-keys.md's 8,192 bytes (format 2, "Length").
        assert!(ordinal_fits("Doc/Line", &[2u8; 1024]).is_ok());
        let e = ordinal_fits("Doc/Line", &[2u8; 1025]).unwrap_err();
        assert_eq!(e.status, 422);
        assert!(e.detail.contains("Doc/Line") && e.detail.contains("1025 bytes") && e.detail.contains("at most 1024"), "{}", e.detail);
    }
}
