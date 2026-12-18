// SPDX-License-Identifier: Apache-2.0
//! Every integrity rule through every write path (OliviaDB/oliviadb#451; rule 12 of Codd's list: no
//! lower-level interface bypasses integrity). Rules are the rows, write paths the columns; each
//! cell is "refused, with this status", "not possible on this path" (`None`), or a documented
//! exception (docs/schema-language.md "Integrity on every write path"). Expected statuses follow
//! from the documentation of keys, uniqueness, parents and references (docs/schema-language.md),
//! not from an earlier run.
//!
//! Paths covered here: `POST`/`PATCH`/`DELETE /v1/aggregates/...`, `PUT`, and the operations of
//! `POST /v1/txn` (what MCP, proposals and the native protocol also call: one `write` in the
//! server). Paths with their own code (SQL writes to DL/I data, bulk load, `oliviadb migrate`,
//! restore and point-in-time recovery, the Redis facade) are not columns yet: they are listed as
//! open in docs/schema-language.md "Integrity on every write path", and a column is added to
//! `PATHS` when one is tested.

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema integ version 1
aggregate Boss { key id: string(4)
  1 name: string(8) }
aggregate Dept { key id: string(4)
  1 name: string(8)
  child Emp [n: string(4)] unique {
    1 name: string(8)
    2 email: string(20) optional
    3 boss: ref Boss on delete restrict
  }
}
index emp_email on Dept/Emp(email) unique
aggregate Task { key id: string(4)
  1 boss: ref Boss on delete cascade }
aggregate Memo { key id: string(4)
  1 boss: ref Boss on delete keep }
aggregate Pay { key id: string(4)
  1 payer: ref Boss on delete restrict
  2 payee: ref Boss on delete keep }
profile app for service "svc" {
  consistency strong
  txn scope cross
  insert Boss
  get Boss/{id}
  delete Boss/{id}
  insert Dept
  get Dept/{id}
  insert Dept/{id}/Emp
  update Dept/{id}/Emp/{n}
  get Dept/{id}/Emp/{n}
  delete Dept/{id}/Emp/{n}
  insert Task
  get Task/{id}
  delete Task/{id}
  insert Memo
  get Memo/{id}
  delete Memo/{id}
  insert Pay
  get Pay/{id}
  delete Pay/{id}
}
"#;

/// A write path: how to insert, update and delete one node on it.
struct Path {
    name: &'static str,
    insert: fn(&T, &str, Value) -> Result<Value, oliviadb_server::Problem>,
    /// `None`: this path has no update of an existing node by changed fields (a `put` replaces).
    update: fn(&T, &str, Value) -> Result<Value, oliviadb_server::Problem>,
    delete: fn(&T, &str) -> Result<Value, oliviadb_server::Problem>,
}

fn post(t: &T, p: &str, f: Value) -> Result<Value, oliviadb_server::Problem> {
    t.run("POST", &format!("/v1/aggregates/{p}"), json!({"fields": f}))
}
fn patch(t: &T, p: &str, f: Value) -> Result<Value, oliviadb_server::Problem> {
    t.run("PATCH", &format!("/v1/aggregates/{p}"), json!({"fields": f}))
}
fn del(t: &T, p: &str) -> Result<Value, oliviadb_server::Problem> {
    t.run("DELETE", &format!("/v1/aggregates/{p}"), Value::Null)
}
fn put_new(t: &T, p: &str, f: Value) -> Result<Value, oliviadb_server::Problem> {
    t.run("PUT", &format!("/v1/aggregates/{p}"), json!({"fields": f}))
}
fn txn_insert(t: &T, p: &str, f: Value) -> Result<Value, oliviadb_server::Problem> {
    t.txn(json!([{"op": "insert", "path": p, "fields": f}]))
}
fn txn_update(t: &T, p: &str, f: Value) -> Result<Value, oliviadb_server::Problem> {
    t.txn(json!([{"op": "update", "path": p, "fields": f}]))
}
fn txn_delete(t: &T, p: &str) -> Result<Value, oliviadb_server::Problem> {
    t.txn(json!([{"op": "delete", "path": p}]))
}

const PATHS: [Path; 3] = [
    Path { name: "HTTP POST/PATCH/DELETE", insert: post, update: patch, delete: del },
    // `PUT` on a node that exists replaces it with the whole body, so its update is a put too.
    Path { name: "HTTP PUT", insert: put_new, update: put_new, delete: del },
    Path { name: "txn insert/update/delete", insert: txn_insert, update: txn_update, delete: txn_delete },
];

fn fixture(name: &str) -> T {
    let t = T::with_schema(&format!("integ-{name}"), SCHEMA);
    for b in ["B1", "B2"] {
        t.ok("POST", &format!("/v1/aggregates/Boss/{b}"), json!({"fields": {"name": "boss"}}));
    }
    t.ok("POST", "/v1/aggregates/Dept/D1", json!({"fields": {"name": "dept"}}));
    t.ok("POST", "/v1/aggregates/Dept/D1/Emp/E1", json!({"fields": {"name": "ann", "email": "a@x", "boss": "B1"}}));
    t.ok("POST", "/v1/aggregates/Dept/D1/Emp/E2", json!({"fields": {"name": "bob", "email": "b@x", "boss": "B1"}}));
    t
}

fn emp(email: &str) -> Value {
    json!({"name": "cy", "email": email, "boss": "B1"})
}

/// Refused with `status`; and nothing was written (the node is as before).
fn refused(path: &Path, rule: &str, r: Result<Value, oliviadb_server::Problem>, status: u16) {
    match r {
        Err(e) => assert_eq!(e.status, status, "{} / {rule}: {}", path.name, e.detail),
        Ok(v) => panic!("{} / {rule}: accepted, expected {status}: {v}", path.name),
    }
}

#[test]
fn every_rule_holds_on_every_write_path() {
    for path in &PATHS {
        let new = |n: &str| format!("Dept/D1/Emp/{n}");
        // Parent exists.
        let t = fixture("parent");
        refused(path, "parent exists", (path.insert)(&t, "Dept/D9/Emp/E1", emp("c@x")), 404);
        // Unique key: not possible on a put (it replaces a node that exists).
        if path.name != "HTTP PUT" {
            refused(path, "unique key", (path.insert)(&t, &new("E1"), emp("c@x")), 409);
        }
        // Unique index, on insert and on update.
        refused(path, "unique index (insert)", (path.insert)(&t, &new("E3"), emp("a@x")), 409);
        let upd = |f: Value| {
            if path.name == "HTTP PUT" {
                json!({"name": "ann", "email": "a@x", "boss": "B1"})
                    .as_object()
                    .cloned()
                    .map(|mut o| {
                        o.extend(f.as_object().unwrap().clone());
                        Value::Object(o)
                    })
                    .unwrap()
            } else {
                f
            }
        };
        refused(path, "unique index (update)", (path.update)(&t, &new("E2"), upd(json!({"email": "a@x"}))), 409);
        // Type and length.
        refused(path, "length (insert)", (path.insert)(&t, &new("E3"), json!({"name": "far too long a name", "boss": "B1"})), 422);
        refused(path, "length (update)", (path.update)(&t, &new("E1"), upd(json!({"name": "far too long a name"}))), 422);
        refused(path, "type", (path.insert)(&t, &new("E3"), json!({"name": 5, "boss": "B1"})), 422);
        // Required field.
        refused(path, "required field", (path.insert)(&t, &new("E3"), json!({"email": "c@x", "boss": "B1"})), 422);
        // Ref target exists; required ref empty (#449).
        refused(path, "ref target (insert)", (path.insert)(&t, &new("E3"), json!({"name": "cy", "boss": "B9"})), 422);
        refused(path, "ref target (update)", (path.update)(&t, &new("E1"), upd(json!({"boss": "B9"}))), 422);
        refused(path, "empty required ref (insert)", (path.insert)(&t, &new("E3"), json!({"name": "cy", "boss": ""})), 422);
        refused(path, "empty required ref (update)", (path.update)(&t, &new("E1"), upd(json!({"boss": ""}))), 422);
        // Unknown field (an update too: #448); a key field cannot be updated.
        refused(path, "unknown field (insert)", (path.insert)(&t, &new("E3"), json!({"name": "cy", "boss": "B1", "bogus": 1})), 422);
        refused(path, "unknown field (update)", (path.update)(&t, &new("E1"), upd(json!({"bogus": 1}))), 422);
        refused(path, "key field (update)", (path.update)(&t, &new("E1"), upd(json!({"n": "E9"}))), 422);
        // Nothing of the above was written.
        assert_eq!(t.ok("GET", "/v1/aggregates/Dept/D1/Emp/E1", Value::Null)["fields"]["boss"], "B1", "{}", path.name);
        assert_eq!(t.run("GET", "/v1/aggregates/Dept/D1/Emp/E3", Value::Null).unwrap_err().status, 404, "{}", path.name);

        // on delete restrict / cascade / keep.
        let t = fixture("delete");
        refused(path, "on delete restrict", (path.delete)(&t, "Boss/B1"), 409);
        t.ok("POST", "/v1/aggregates/Task/K1", json!({"fields": {"boss": "B2"}}));
        t.ok("POST", "/v1/aggregates/Memo/M1", json!({"fields": {"boss": "B2"}}));
        (path.delete)(&t, "Boss/B2").unwrap_or_else(|e| panic!("{} / cascade+keep: {}", path.name, e.detail));
        assert_eq!(t.run("GET", "/v1/aggregates/Task/K1", Value::Null).unwrap_err().status, 404, "{}: cascade deletes the task", path.name);
        assert_eq!(t.ok("GET", "/v1/aggregates/Memo/M1", Value::Null)["path"], "Memo/M1", "{}: keep keeps the memo", path.name);
        // Two refs of one record to one target: the strictest rule (#489).
        let t = fixture("two");
        t.ok("POST", "/v1/aggregates/Pay/P1", json!({"fields": {"payer": "B2", "payee": "B2"}}));
        refused(path, "two refs, restrict wins", (path.delete)(&t, "Boss/B2"), 409);
    }
}
