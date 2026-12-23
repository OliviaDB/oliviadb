// SPDX-License-Identifier: Apache-2.0
//! Native aggregates: twins (unkeyed and duplicate-keyed node types addressed by ordinal
//! or position), references and their `on delete` rules, and the garbage collection of
//! history. Expected values follow from the schema below and the requests made: order
//! of twins from the positions asked for, rules from the declarations.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{AuthConfig, Caller};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

const SCHEMA: &str = r#"schema docs version 1
aggregate Doc {
  key id: string(4)
  history 1s
  child Note ordered { 1 text: text }
  child Line [n: int32] duplicate { 1 qty: int16 }
  child Pin [p: string(2)] unique { 1 line: ref ../Line on delete cascade }
  child Mark [m: string(2)] unique { 1 line: ref ../Line on delete keep }
  child Hold [h: string(2)] unique { 1 line: ref ../Line }
  child Acct [a: string(2)] unique { 1 bal: decimal(9,2) 2 n: int16 3 f: float64 4 name: string(4) }
}
aggregate Tag {
  key id: string(4)
  1 doc: ref Doc on delete cascade
}
aggregate Num {
  key id: string(4)
  1 u: uint64
  2 ts: timestamp
  3 s: string(6)
}
profile w for service "svc" {
  txn scope aggregate
  get Doc/{id}/**
  list Doc limit 100
  list Doc/{id}/Note
  list Doc/{id}/Line
  insert Doc
  insert Doc/{id}/Note
  insert Doc/{id}/Line
  insert Doc/{id}/Pin
  insert Doc/{id}/Mark
  insert Doc/{id}/Hold
  insert Doc/{id}/Acct
  update Doc/{id}/Acct/{a} fields(bal, n, f)
  update Doc/{id}/Line/{n}
  delete Doc/{id}
  delete Doc/{id}/Line/{n}
  delete Doc/{id}/Hold/{h}
  delete Doc/{id}/Pin/{p}
  insert Tag
  delete Tag/{id}
  insert Num
  get Num/{id}
  update Num/{id}
  get Tag/{id}
  watch Doc/**
}
"#;

struct T {
    app: App,
    caller: Caller,
}

impl T {
    fn new(name: &str) -> T {
        let d = std::env::temp_dir().join(format!("oliviadb-server-native-more-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-5"))).unwrap());
        let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
            .with_native_data()
            .unwrap();
        let caller = Caller {
            key_id: None,
            identity: Identity { tenant: "t".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
            user: None,
            attrs: HashMap::new(),
            method: "api-key",
        };
        T { app, caller }
    }

    fn run(&self, m: &str, p: &str, body: Value) -> Result<Value, (u16, String)> {
        let q: BTreeMap<String, String> = match p.split_once('?') {
            Some((_, qs)) => qs.split('&').filter_map(|kv| kv.split_once('=')).map(|(a, b)| (a.to_string(), b.to_string())).collect(),
            None => BTreeMap::new(),
        };
        let path = p.split('?').next().unwrap();
        let b = if body.is_null() { String::new() } else { body.to_string() };
        oliviadb_server::native::handle(&self.app, &self.caller, m, path, &q, b.as_bytes()).unwrap().map(|(_, v)| v).map_err(|e| (e.status, e.detail))
    }

    fn ok(&self, m: &str, p: &str, body: Value) -> Value {
        self.run(m, p, body).unwrap_or_else(|e| panic!("{m} {p}: {e:?}"))
    }
}

fn texts(v: &Value, f: &str) -> Vec<Value> {
    v["nodes"].as_array().unwrap().iter().map(|n| n["fields"][f].clone()).collect()
}

#[test]
fn twins_by_ordinal_and_position() {
    let t = T::new("twins");
    t.ok("POST", "/v1/aggregates/Doc/D1", json!({"fields": {}}));
    // Unkeyed: appended by default, or first, or after a named twin.
    let a = t.ok("POST", "/v1/aggregates/Doc/D1/Note", json!({"fields": {"text": "a"}}));
    t.ok("POST", "/v1/aggregates/Doc/D1/Note", json!({"fields": {"text": "b"}, "position": "first"}));
    let b_path = t.ok("GET", "/v1/aggregates/Doc/D1/Note/@0", Value::Null)["path"].as_str().unwrap().to_string();
    let b_seg = b_path.rsplit('/').next().unwrap().to_string();
    assert!(b_seg.starts_with('~'), "{b_path}");
    t.ok("POST", "/v1/aggregates/Doc/D1/Note", json!({"fields": {"text": "c"}, "position": {"after": b_seg}}));
    let l = t.ok("GET", "/v1/aggregates/Doc/D1/Note", Value::Null);
    assert_eq!(texts(&l, "text"), [json!("b"), json!("c"), json!("a")]);
    // The ordinal is the twin's identity: the first insert's path still names "a".
    let p = a["path"].as_str().unwrap();
    assert_eq!(t.ok("GET", &format!("/v1/aggregates/{p}"), Value::Null)["fields"]["text"], "a");
    assert_eq!(t.ok("GET", "/v1/aggregates/Doc/D1/Note/@1", Value::Null)["fields"]["text"], "c");
    assert_eq!(t.run("GET", "/v1/aggregates/Doc/D1/Note/@3", Value::Null).unwrap_err().0, 404);
    // Duplicate keys: in key order, equal keys in the order inserted.
    for (n, q) in [(5, 1), (3, 2), (5, 3)] {
        t.ok("POST", &format!("/v1/aggregates/Doc/D1/Line/{n}"), json!({"fields": {"qty": q}}));
    }
    let l = t.ok("GET", "/v1/aggregates/Doc/D1/Line", Value::Null);
    assert_eq!(texts(&l, "qty"), [json!(2), json!(1), json!(3)]);
    // A duplicate needs its twin named for anything but an insert.
    assert_eq!(t.run("GET", "/v1/aggregates/Doc/D1/Line/5", Value::Null).unwrap_err().0, 422);
    t.ok("PATCH", "/v1/aggregates/Doc/D1/Line/5@1", json!({"fields": {"qty": 30}}));
    let l = t.ok("GET", "/v1/aggregates/Doc/D1/Line", Value::Null);
    assert_eq!(texts(&l, "qty"), [json!(2), json!(1), json!(30)]);
    // Paging over twins goes on after the last one returned.
    let p1 = t.ok("GET", "/v1/aggregates/Doc/D1/Line?limit=2", Value::Null);
    let p2 = t.ok("GET", &format!("/v1/aggregates/Doc/D1/Line?limit=2&after={}", p1["next"].as_str().unwrap()), Value::Null);
    assert_eq!(texts(&p2, "qty"), [json!(30)]);
    let d = t.ok("DELETE", "/v1/aggregates/Doc/D1/Line/5@0", Value::Null);
    assert_eq!(d["deleted"], 1);
    assert_eq!(texts(&t.ok("GET", "/v1/aggregates/Doc/D1/Line", Value::Null), "qty"), [json!(2), json!(30)]);
}

#[test]
fn references_and_their_delete_rules() {
    let t = T::new("refs");
    t.ok("POST", "/v1/aggregates/Doc/D1", json!({"fields": {}}));
    let l5 = t.ok("POST", "/v1/aggregates/Doc/D1/Line/5", json!({"fields": {"qty": 1}}))["path"].as_str().unwrap().to_string();
    let l7 = t.ok("POST", "/v1/aggregates/Doc/D1/Line/7", json!({"fields": {"qty": 2}}))["path"].as_str().unwrap().to_string();
    let seg = |p: &str| p.rsplit('/').next().unwrap().to_string();
    // A reference names an existing node; a twin by its ordinal.
    assert_eq!(t.run("POST", "/v1/aggregates/Doc/D1/Pin/p1", json!({"fields": {"line": "9~80"}})).unwrap_err().0, 422);
    assert_eq!(t.run("POST", "/v1/aggregates/Doc/D1/Pin/p1", json!({"fields": {"line": "5@0"}})).unwrap_err().0, 422);
    t.ok("POST", "/v1/aggregates/Doc/D1/Pin/p1", json!({"fields": {"line": seg(&l5)}}));
    t.ok("POST", "/v1/aggregates/Doc/D1/Mark/m1", json!({"fields": {"line": seg(&l5)}}));
    t.ok("POST", "/v1/aggregates/Doc/D1/Hold/h1", json!({"fields": {"line": seg(&l7)}}));
    // restrict (the default): line 7 cannot go while h1 refers to it.
    let (st, why) = t.run("DELETE", &format!("/v1/aggregates/{l7}"), Value::Null).unwrap_err();
    assert_eq!(st, 409, "{why}");
    assert!(why.contains("on delete restrict"), "{why}");
    // cascade takes p1 with line 5; keep leaves m1, its reference dangling.
    t.ok("DELETE", &format!("/v1/aggregates/{l5}"), Value::Null);
    assert_eq!(t.run("GET", "/v1/aggregates/Doc/D1/Pin/p1", Value::Null).unwrap_err().0, 404);
    assert_eq!(t.ok("GET", "/v1/aggregates/Doc/D1/Mark/m1", Value::Null)["fields"]["line"], seg(&l5));
    // Once h1 is gone, line 7 may go.
    t.ok("DELETE", "/v1/aggregates/Doc/D1/Hold/h1", Value::Null);
    t.ok("DELETE", &format!("/v1/aggregates/{l7}"), Value::Null);
    // A cascade into another aggregate record is outside txn scope aggregate: refused,
    // nothing deleted.
    t.ok("POST", "/v1/aggregates/Tag/T1", json!({"fields": {"doc": "D1"}}));
    let (st, why) = t.run("DELETE", "/v1/aggregates/Doc/D1", Value::Null).unwrap_err();
    assert_eq!(st, 403, "{why}");
    assert!(why.contains("one aggregate record"), "{why}");
    assert!(t.run("GET", "/v1/aggregates/Doc/D1", Value::Null).is_ok());
    assert!(t.run("GET", "/v1/aggregates/Tag/T1", Value::Null).is_ok());
}

#[test]
fn history_is_collected_after_its_window() {
    let t = T::new("gc");
    let n = t.app.native.as_ref().unwrap();
    n.min_history_ms.store(0, std::sync::atomic::Ordering::Relaxed);
    let v1 = t.ok("POST", "/v1/aggregates/Doc/D1", json!({"fields": {}}))["version"].clone();
    t.ok("POST", "/v1/aggregates/Doc/D1/Line/1", json!({"fields": {"qty": 1}}));
    let v1 = v1.as_str().map(String::from).unwrap_or_else(|| v1.to_string());
    assert!(t.run("GET", &format!("/v1/aggregates/Doc/D1?as_of={v1}"), Value::Null).is_err(), "w has no as_of");
    let (recs, _) = n.changes(&t.app, &t.caller, &["Doc".to_string()], "start", 10).unwrap();
    assert_eq!(recs.len(), 2);
    // `history 1s`: after more than a second, a pass gives both versions up.
    std::thread::sleep(std::time::Duration::from_millis(1300));
    let rep = n.maintain().unwrap();
    assert!(rep.gc_watermark > 0);
    let (recs, _) = n.changes(&t.app, &t.caller, &["Doc".to_string()], "start", 10).unwrap();
    assert_eq!(recs.len(), 0);
    let e = n.changes(&t.app, &t.caller, &["Doc".to_string()], &format!("agg_{v1}"), 10).unwrap_err();
    assert_eq!(e.status, 410, "{}", e.detail);
    // The data itself stays.
    assert_eq!(t.ok("GET", "/v1/aggregates/Doc/D1/Line/1@0", Value::Null)["fields"]["qty"], 1);
}

/// Issue 468: a backlog of expired change journal entries is trimmed in bounded commits, a pass
/// that stops at its limit leaves the rest for the next one (also when the watermark did not
/// move again, as after a crash between the watermark and the trim), and nothing is skipped.
#[test]
fn expired_journal_is_trimmed_in_portions_and_resumes() {
    use std::sync::atomic::Ordering::Relaxed;
    let t = T::new("trim");
    let n = t.app.native.as_ref().unwrap();
    n.min_history_ms.store(0, Relaxed);
    for i in 0..60 {
        t.ok("POST", &format!("/v1/aggregates/Doc/D{i}"), json!({"fields": {}}));
    }
    let (recs, _) = n.changes(&t.app, &t.caller, &["Doc".to_string()], "start", 100).unwrap();
    assert_eq!(recs.len(), 60);
    std::thread::sleep(std::time::Duration::from_millis(1300));
    // Portions of 10 entries, two commits per pass.
    n.trim_portion_keys.store(10, Relaxed);
    n.trim_pass_portions.store(2, Relaxed);
    let r1 = n.maintain().unwrap();
    assert_eq!((r1.journal_trimmed, r1.journal_portions, r1.journal_left), (20, 2, true), "{r1:?}");
    // The watermark is already persisted and does not move; the next pass still continues.
    let r2 = n.maintain().unwrap();
    assert_eq!((r2.journal_trimmed, r2.journal_portions, r2.journal_left), (20, 2, true), "{r2:?}");
    n.trim_pass_portions.store(u64::MAX, Relaxed);
    let r3 = n.maintain().unwrap();
    assert_eq!((r3.journal_trimmed, r3.journal_portions, r3.journal_left), (20, 2, false), "{r3:?}");
    let r4 = n.maintain().unwrap();
    assert_eq!((r4.journal_trimmed, r4.journal_left), (0, false), "{r4:?}");
    let (recs, _) = n.changes(&t.app, &t.caller, &["Doc".to_string()], "start", 100).unwrap();
    assert_eq!(recs.len(), 0);
}

/// `/v1/txn` operations beyond insert, update and delete: `put` (an insert when the node
/// is absent, an update when present, each under its own grant), `delete` with
/// `if_exists`, and `unchanged` (a precondition: the node as it was at a version; 412
/// when it changed, the transaction writing nothing).
#[test]
fn put_if_exists_and_unchanged() {
    let t = T::new("ops");
    let ver = |v: &Value| v["version"].as_str().map(String::from).unwrap_or_else(|| v["version"].to_string());
    t.ok("POST", "/v1/aggregates/Doc/D1", json!({"fields": {}}));
    let r = t.ok("POST", "/v1/txn", json!({"ops": [{"op": "put", "path": "Doc/D1/Line/1~01", "fields": {"qty": 1}}]}));
    assert_eq!(r["results"][0]["op"], "insert", "{r}");
    let r = t.ok("POST", "/v1/txn", json!({"ops": [{"op": "put", "path": "Doc/D1/Line/1~01", "fields": {"qty": 2}}]}));
    assert_eq!(r["results"][0]["op"], "update", "{r}");
    let v1 = ver(&r);
    assert_eq!(t.ok("GET", "/v1/aggregates/Doc/D1/Line/1~01", Value::Null)["fields"]["qty"], 2);
    // put needs the grant of what it does: Tag has insert but no update.
    t.ok("POST", "/v1/aggregates/Tag/T1", json!({"fields": {"doc": "D1"}}));
    let e = t.run("POST", "/v1/txn", json!({"ops": [{"op": "put", "path": "Tag/T1", "fields": {"doc": ""}}]})).unwrap_err();
    assert_eq!(e.0, 403, "{}", e.1);
    // delete if_exists: a missing node deletes nothing and is no error.
    let r = t.ok("POST", "/v1/txn", json!({"ops": [{"op": "delete", "path": "Doc/D1/Line/9~01", "if_exists": true}]}));
    assert_eq!(r["results"][0]["deleted"], 0);
    assert_eq!(t.run("POST", "/v1/txn", json!({"ops": [{"op": "delete", "path": "Doc/D1/Line/9~01"}]})).unwrap_err().0, 404);
    // unchanged since v1: holds, and the write in the same transaction goes through.
    let ops = |q: i64| json!({"ops": [{"op": "unchanged", "path": "Doc/D1/Line/1~01", "since": v1}, {"op": "update", "path": "Doc/D1/Line/1~01", "fields": {"qty": q}}]});
    t.ok("POST", "/v1/txn", ops(3));
    // Now the line changed after v1: 412, and qty stays 3.
    let e = t.run("POST", "/v1/txn", ops(4)).unwrap_err();
    assert_eq!(e.0, 412, "{}", e.1);
    assert!(e.1.contains("changed since version"), "{}", e.1);
    assert_eq!(t.ok("GET", "/v1/aggregates/Doc/D1/Line/1~01", Value::Null)["fields"]["qty"], 3);
    // An absent node that stays absent is unchanged.
    t.ok("POST", "/v1/txn", json!({"ops": [{"op": "unchanged", "path": "Doc/D1/Line/7~01", "since": v1}]}));
    assert_eq!(t.run("POST", "/v1/txn", json!({"ops": [{"op": "unchanged", "path": "Doc/D1/Line/1~01"}]})).unwrap_err().0, 422, "since missing");
}

/// `update` with `add`: numbers added to the current values in the transaction (a
/// relative update). Expected values are the sums of the requests' numbers; decimals
/// exactly at the field's scale; concurrent increments are all kept (serializable).
#[test]
fn relative_updates_add_to_the_current_values() {
    let t = T::new("add");
    t.ok("POST", "/v1/aggregates/Doc/D1", json!({"fields": {}}));
    t.ok("POST", "/v1/aggregates/Doc/D1/Acct/A1", json!({"fields": {"bal": "100.00", "n": 5, "f": 1.5, "name": "x"}}));
    let get = |f: &str| t.ok("GET", "/v1/aggregates/Doc/D1/Acct/A1", Value::Null)["fields"][f].clone();
    // A payment: the balance changed and nothing read first, in one transaction.
    t.ok("POST", "/v1/txn", json!({"ops": [{"op": "update", "path": "Doc/D1/Acct/A1", "add": {"bal": "-12.5"}}]}));
    assert_eq!(get("bal"), "87.50");
    t.ok("PATCH", "/v1/aggregates/Doc/D1/Acct/A1", json!({"add": {"bal": 3, "n": -7, "f": 0.25}}));
    assert_eq!((get("bal"), get("n")), (json!("90.50"), json!(-2)));
    assert_eq!(get("f").as_f64(), Some(1.75));
    // fields and add together, each field in one of them.
    t.ok("PATCH", "/v1/aggregates/Doc/D1/Acct/A1", json!({"fields": {"n": 10}, "add": {"bal": "0.05"}}));
    assert_eq!((get("bal"), get("n")), (json!("90.55"), json!(10)));
    let status = |body: Value| t.run("POST", "/v1/txn", body).unwrap_err();
    let upd = |add: Value| json!({"ops": [{"op": "update", "path": "Doc/D1/Acct/A1", "add": add}]});
    // More fraction digits than the scale, a sum beyond the type, a text field, a field
    // in both, add with another operation, a field the grant does not allow.
    assert_eq!(status(upd(json!({"bal": "0.001"}))).0, 422);
    assert_eq!(status(upd(json!({"bal": "9999999.99"}))).0, 422, "decimal(9,2) holds at most 9999999.99");
    assert_eq!(status(upd(json!({"n": 32758}))).0, 422, "int16 holds at most 32767");
    assert_eq!(status(json!({"ops": [{"op": "update", "path": "Doc/D1/Acct/A1", "fields": {"n": 1}, "add": {"n": 1}}]})).0, 422);
    assert_eq!(status(json!({"ops": [{"op": "put", "path": "Doc/D1/Acct/A1", "fields": {"n": 1}, "add": {"bal": 1}}]})).0, 422);
    assert_eq!(status(upd(json!({"name": 1}))).0, 403);
    assert_eq!(status(json!({"ops": [{"op": "update", "path": "Doc/D1/Acct/A9", "add": {"n": 1}}]})).0, 404);
    // Refused requests changed nothing.
    assert_eq!((get("bal"), get("n")), (json!("90.55"), json!(10)));
    // Concurrent increments: none is lost.
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                for _ in 0..20 {
                    t.ok("POST", "/v1/txn", upd(json!({"n": 1, "bal": "0.01"})));
                }
            });
        }
    });
    assert_eq!((get("bal"), get("n")), (json!("92.15"), json!(170)));
}

#[test]
fn listings_skip_subtrees_of_every_size() {
    // A listing returns the children of one level in key order and skips each child's
    // subtree, whether it is empty, a few entries or many (`keys::children`: children of a
    // type with child types are skipped with a seek, leaves with a step). Expected: every
    // document once, in key order, page by page; every line (a leaf) of one document.
    let t = T::new("skip");
    let sizes = [0usize, 1, 3, 7, 8, 9, 15, 16, 17, 40, 0, 2];
    let ids: Vec<String> = (0..sizes.len()).map(|i| format!("D{i:02}")).collect();
    for (id, &n) in ids.iter().zip(&sizes) {
        t.ok("POST", &format!("/v1/aggregates/Doc/{id}"), json!({"fields": {}}));
        for k in 0..n {
            // Half of the subtree as notes, half as lines (two child types under each doc).
            if k % 2 == 0 {
                t.ok("POST", &format!("/v1/aggregates/Doc/{id}/Note"), json!({"fields": {"text": format!("{k}")}}));
            } else {
                t.ok("POST", &format!("/v1/aggregates/Doc/{id}/Line/{k}"), json!({"fields": {"qty": k}}));
            }
        }
    }
    let paths = |v: &Value| v["nodes"].as_array().unwrap().iter().map(|n| n["path"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let want: Vec<String> = ids.iter().map(|i| format!("Doc/{i}")).collect();
    assert_eq!(paths(&t.ok("GET", "/v1/aggregates/Doc?limit=100", Value::Null)), want);
    for page in [1, 2, 5] {
        let mut got = vec![];
        let mut after: Option<String> = None;
        loop {
            let q = match &after {
                Some(a) => format!("/v1/aggregates/Doc?limit={page}&after={a}"),
                None => format!("/v1/aggregates/Doc?limit={page}"),
            };
            let v = t.ok("GET", &q, Value::Null);
            got.extend(paths(&v));
            match v["next"].as_str() {
                Some(n) => after = Some(n.to_string()),
                None => break,
            }
        }
        assert_eq!(got, want, "pages of {page}");
    }
    // Leaves: the lines of the largest document, every one in key order.
    let lines = t.ok("GET", "/v1/aggregates/Doc/D09/Line?limit=100", Value::Null);
    let want: Vec<Value> = (0..40).filter(|k| k % 2 == 1).map(|k| json!(k)).collect();
    assert_eq!(texts(&lines, "qty"), want);
}

#[test]
fn reads_write_the_json_text_the_value_path_wrote() {
    // Reads write their answer as JSON text straight from the stored nodes. The text must be
    // what serde_json writes for the same value (keys in sorted order, its escaping and its
    // numbers), so that answers are unchanged by the change of path. Checked: the text equals
    // serde_json's writing of the value parsed from it, and the values are those written.
    let t = T::new("rawjson");
    let raw = |p: &str| -> Vec<u8> {
        let (path, q) = match p.split_once('?') {
            Some((a, qs)) => (a, qs.split('&').filter_map(|kv| kv.split_once('=')).map(|(a, b)| (a.to_string(), b.to_string())).collect()),
            None => (p, BTreeMap::new()),
        };
        match oliviadb_server::native::handle_reply(&t.app, &t.caller, "GET", path, &q, b"").unwrap().unwrap() {
            (200, oliviadb_server::native::Reply::Raw(b)) => b,
            (st, _) => panic!("{p}: {st}, not a written read"),
        }
    };
    let same = |b: &[u8]| {
        let v: Value = serde_json::from_slice(b).unwrap();
        assert_eq!(String::from_utf8(b.to_vec()).unwrap(), serde_json::to_string(&v).unwrap());
        v
    };
    t.ok("POST", "/v1/aggregates/Doc/D1", json!({"fields": {}}));
    t.ok("POST", "/v1/aggregates/Doc/D1/Acct/a1", json!({"fields": {"bal": "12.30", "n": -7, "f": 0.1, "name": "q\"\\"}}));
    t.ok("POST", "/v1/aggregates/Doc/D1/Acct/z9", json!({"fields": {"bal": "-0.05", "n": 32767, "f": -1e300, "name": "\u{1}\t/<"}}));
    for x in ["one", "two \"quoted\"", "три"] {
        t.ok("POST", "/v1/aggregates/Doc/D1/Note", json!({"fields": {"text": x}}));
    }
    let v = same(&raw("/v1/aggregates/Doc/D1/Acct/a1"));
    assert_eq!(v["fields"], json!({"bal": "12.30", "f": 0.1, "n": -7, "name": "q\"\\"}));
    assert_eq!(v["key"], json!({"a": "a1"}));
    assert_eq!(v["path"], "Doc/D1/Acct/a1");
    assert!(v["version"].is_u64() || v["version"].as_str().is_some_and(|x| x.parse::<u64>().is_ok()), "a version: {}", v["version"]);
    let v = same(&raw("/v1/aggregates/Doc/D1/Acct?limit=1"));
    assert_eq!(v["nodes"][0]["fields"]["name"], "q\"\\");
    assert_eq!(v["next"], "a1");
    let v = same(&raw("/v1/aggregates/Doc/D1/Acct?limit=1&after=a1"));
    assert_eq!((v["nodes"][0]["fields"]["name"].as_str(), v["nodes"][0]["fields"]["f"].as_f64()), (Some("\u{1}\t/<"), Some(-1e300)));
    assert_eq!(v["next"], "z9", "a full page names the last node");
    let v = same(&raw("/v1/aggregates/Doc/D1/Acct?limit=5&after=z9"));
    assert_eq!((v["nodes"].as_array().unwrap().len(), &v["next"]), (0, &Value::Null));
    // Twins: the ordinal in the key object ("~" sorts after the letters).
    let v = same(&raw("/v1/aggregates/Doc/D1/Note?limit=10"));
    let notes = v["nodes"].as_array().unwrap();
    assert_eq!(notes.iter().map(|n| n["fields"]["text"].as_str().unwrap()).collect::<Vec<_>>(), ["one", "two \"quoted\"", "три"]);
    assert!(notes.iter().all(|n| n["key"]["~"].as_str().is_some_and(|o| !o.is_empty())), "{v}");
    assert_eq!(v["next"], Value::Null);
}

#[test]
fn a_tree_read_with_at_most_each_children_per_listing() {
    // `tree=true` gives the node with its subtree, `children` by type (each type the
    // profile grants a listing of); `each=N` keeps the first N of every listing in key
    // order (docs/network-api.md, "Reads"). Expected from the nodes inserted below.
    let t = T::new("each");
    t.ok("POST", "/v1/aggregates/Doc/D1", json!({"fields": {}}));
    for n in [4, 1, 3, 2] {
        t.ok("POST", &format!("/v1/aggregates/Doc/D1/Line/{n}"), json!({"fields": {"qty": n}}));
    }
    for a in ["b2", "a1", "c3"] {
        t.ok("POST", &format!("/v1/aggregates/Doc/D1/Acct/{a}"), json!({"fields": {"bal": "1.00", "n": 1, "f": 1.5, "name": a}}));
    }
    let q = |p: &str| -> (Vec<u8>, Value) {
        let (path, qs) = p.split_once('?').unwrap();
        let q: BTreeMap<String, String> = qs.split('&').filter_map(|kv| kv.split_once('=')).map(|(a, b)| (a.to_string(), b.to_string())).collect();
        match oliviadb_server::native::handle_reply(&t.app, &t.caller, "GET", path, &q, b"").unwrap().unwrap() {
            (200, oliviadb_server::native::Reply::Raw(b)) => {
                let v: Value = serde_json::from_slice(&b).unwrap();
                assert_eq!(String::from_utf8(b.clone()).unwrap(), serde_json::to_string(&v).unwrap(), "serde_json's text");
                (b, v)
            }
            (st, _) => panic!("{p}: {st}"),
        }
    };
    let (_, all) = q("/v1/aggregates/Doc/D1?tree=true");
    let kids = &all["children"];
    let names: Vec<&String> = kids.as_object().unwrap().keys().collect();
    assert_eq!(names, ["Acct", "Hold", "Line", "Mark", "Note", "Pin"], "every child type the profile grants");
    let qty = |v: &Value| v["children"]["Line"].as_array().unwrap().iter().map(|n| n["fields"]["qty"].as_i64().unwrap()).collect::<Vec<_>>();
    assert_eq!(qty(&all), [1, 2, 3, 4]);
    let (_, two) = q("/v1/aggregates/Doc/D1?tree=true&each=2");
    assert_eq!(qty(&two), [1, 2]);
    let accts: Vec<&str> = two["children"]["Acct"].as_array().unwrap().iter().map(|n| n["key"]["a"].as_str().unwrap()).collect();
    assert_eq!(accts, ["a1", "b2"]);
    assert_eq!(two["fields"], all["fields"]);
    assert!(two["version"].is_u64() || two["version"].is_string());
    // Issue 15: a listing that `each` cut says where it went on, as a plain listing's `next`
    // (the last key shown); one that ended within `each` says nothing; no cut, no member.
    // Line is a twin type: its key text carries the position (`2~02`), as a listing's `next` does.
    let (_, plain) = q("/v1/aggregates/Doc/D1/Line?limit=2");
    assert_eq!(two["next"], json!({"Doc/D1/Acct": "b2", "Doc/D1/Line": plain["next"]}), "{two}");
    assert!(all.get("next").is_none(), "{all}");
    // The published OpenAPI document accepts these answers, the `next` map of a cut tree among
    // them (JSON Schema 2020-12 validator on the response schema of GET /v1/aggregates/{path}).
    let doc = oliviadb_server::openapi::document();
    let mut schema = doc["paths"]["/v1/aggregates/{path}"]["get"]["responses"]["200"]["content"]["application/json"]["schema"].clone();
    schema["components"] = doc["components"].clone();
    let validator = jsonschema::validator_for(&schema).unwrap();
    for (what, answer) in [("tree", &all), ("tree cut by each", &two)] {
        let errs: Vec<String> = validator.iter_errors(answer).map(|e| e.to_string()).collect();
        assert!(errs.is_empty(), "{what}: {errs:?}");
    }
    let (_, three) = q("/v1/aggregates/Doc/D1?tree=true&each=3");
    assert_eq!(three["next"], json!({"Doc/D1/Line": q("/v1/aggregates/Doc/D1/Line?limit=3").1["next"]}), "Acct has exactly 3: {three}");
    let (_, four) = q("/v1/aggregates/Doc/D1?tree=true&each=4");
    assert!(four.get("next").is_none(), "{four}");
    // The `next` is an `after` of the listing (`as_of` the tree's version where the profile allows it).
    let (_, rest) = q(&format!("/v1/aggregates/Doc/D1/Line?limit=10&after={}", two["next"]["Doc/D1/Line"].as_str().unwrap()));
    let rest: Vec<i64> = rest["nodes"].as_array().unwrap().iter().map(|n| n["fields"]["qty"].as_i64().unwrap()).collect();
    assert_eq!(rest, [3, 4]);
    assert_eq!(t.run("GET", "/v1/aggregates/Doc/D1?each=2", Value::Null).unwrap_err().0, 400, "each needs tree=true");
    assert_eq!(
        t.run("GET", "/v1/aggregates/Doc/D1?tree=true&each=0", Value::Null).unwrap_err().0,
        422,
        "an each out of range is a refused value: 422 (docs/network-api.md)"
    );
}

#[test]
fn a_tree_over_the_node_limit_is_cut_with_a_continuation_not_refused() {
    // Issue 15: a tree of more than 1000 nodes (docs/network-api.md, "Reads") used to answer
    // 422. It is cut: 1000 nodes below the root (the root is not counted), and every listing the limit stopped is named in `next` with
    // the position to go on from (an empty text when the listing was not started), so a
    // client that lists each cut listing from there reaches every node once. The count
    // expected is the number inserted below.
    let t = T::new("treecut");
    t.ok("POST", "/v1/aggregates/Doc/D1", json!({"fields": {}}));
    let mut ops = Vec::new();
    for n in 0..700 {
        ops.push(json!({"op": "insert", "path": format!("Doc/D1/Line/{n:04}"), "fields": {"qty": n}}));
    }
    for n in 0..500 {
        ops.push(json!({"op": "insert", "path": "Doc/D1/Note", "fields": {"text": format!("n{n}")}}));
    }
    for a in ["a1", "b2"] {
        ops.push(json!({"op": "insert", "path": format!("Doc/D1/Acct/{a}"), "fields": {"bal": "1.00", "n": 1, "f": 1.5, "name": a}}));
    }
    t.ok("POST", "/v1/txn", json!({"ops": ops}));
    let q = |p: &str| -> Value {
        let (path, qs) = p.split_once('?').unwrap();
        let q: BTreeMap<String, String> = qs.split('&').filter_map(|kv| kv.split_once('=')).map(|(a, b)| (a.to_string(), b.to_string())).collect();
        match oliviadb_server::native::handle_reply(&t.app, &t.caller, "GET", path, &q, b"").unwrap().unwrap() {
            (200, oliviadb_server::native::Reply::Raw(b)) => serde_json::from_slice(&b).unwrap(),
            (st, _) => panic!("{p}: {st}"),
        }
    };
    let tree = q("/v1/aggregates/Doc/D1?tree=true");
    let shown: usize = tree["children"].as_object().unwrap().values().map(|l| l.as_array().unwrap().len()).sum();
    assert_eq!(shown, 1000, "the limit, not the 1202 nodes below the root");
    let cuts = tree["next"].as_object().expect("a cut tree names its cut listings");
    let mut total = shown;
    for (listing, next) in cuts {
        let next = next.as_str().unwrap();
        let after = if next.is_empty() { String::new() } else { format!("&after={next}") };
        let rest = q(&format!("/v1/aggregates/{listing}?limit=1000{after}"));
        assert_eq!(rest["next"], Value::Null, "{listing}");
        total += rest["nodes"].as_array().unwrap().len();
    }
    assert_eq!(total, 1202, "the tree and its continuations together are every node below the root: {tree}");
    // Within the limit nothing is cut; `each` and the limit together cut both ways.
    let small = q("/v1/aggregates/Doc/D1?tree=true&each=100");
    assert_eq!(small["next"].as_object().unwrap().len(), 2, "Line and Note cut by each: {small}");
}

#[test]
fn only_small_reads_skip_the_blocking_pool() {
    // A node without its subtree and a listing with a limit of at most 64 are read on the
    // receiving task (a listing under a budget of nodes read, native::inline); listings
    // without such a limit, subtrees and writes are handed to the blocking pool
    // (native::small_read, docs in its comment).
    let t = T::new("small");
    let q = |s: &str| -> BTreeMap<String, String> { s.split('&').filter_map(|kv| kv.split_once('=')).map(|(a, b)| (a.to_string(), b.to_string())).collect() };
    let small = |m: &str, p: &str, qs: &str| oliviadb_server::native::small_read(&t.app, m, p, &q(qs));
    assert!(small("GET", "/v1/aggregates/Doc/D1", ""));
    assert!(small("GET", "/v1/aggregates/Doc/D1/Acct/a1", "as_of=5"));
    assert!(!small("GET", "/v1/aggregates/Doc/D1/Acct", ""), "a listing without a limit");
    assert!(small("GET", "/v1/aggregates/Doc", "limit=10"), "a listing of roots with a small limit");
    assert!(small("GET", "/v1/aggregates/Doc/D1/Acct", "limit=64"), "the largest small limit");
    assert!(!small("GET", "/v1/aggregates/Doc/D1/Acct", "limit=65"), "a listing over it");
    assert!(!small("GET", "/v1/aggregates/Doc", "limit=10&tree=true"), "with subtrees");
    assert!(!small("GET", "/v1/aggregates/Doc/D1", "tree=true"), "a subtree");
    assert!(!small("POST", "/v1/aggregates/Doc/D1", ""), "a write");
    assert!(!small("GET", "/v1/lookup/none", "key=x"), "no such index");
}

/// Values at the edges (issue 125). RFC 8259 section 6 allows any size of integer: a uint64 above
/// i64::MAX sent as a JSON number is accepted (it was refused as malformed JSON). A timestamp
/// whose offset carries it past year 9999 (or before year 1) is refused in the way a value that
/// is not a timestamp is, so that no value the server returns is one it refuses to take back.
#[test]
fn values_at_the_edges_of_their_types() {
    let t = T::new("edges");
    for (id, u) in [("N1", json!(u64::MAX)), ("N2", json!(9_223_372_036_854_775_808u64))] {
        t.ok("POST", &format!("/v1/aggregates/Num/{id}"), json!({"fields": {"u": u, "ts": "2026-01-01T00:00:00Z", "s": "a"}}));
        let got = t.ok("GET", &format!("/v1/aggregates/Num/{id}"), Value::Null);
        assert_eq!(got["fields"]["u"], json!(u.to_string()), "{got}");
    }
    let (st, why) =
        t.run("POST", "/v1/aggregates/Num/N3", json!({"fields": {"u": "18446744073709551616", "ts": "2026-01-01T00:00:00Z", "s": "a"}})).unwrap_err();
    assert_eq!(st, 422, "{why}");
    let (st, why) = t.run("POST", "/v1/aggregates/Num/N4", json!({"fields": {"u": 1, "ts": "9999-12-31T23:59:59-01:00", "s": "a"}})).unwrap_err();
    assert_eq!(st, 422, "{why}");
    assert!(why.contains("9999-12-31T23:59:59.999999Z"), "{why}");
    t.ok("POST", "/v1/aggregates/Num/N5", json!({"fields": {"u": 1, "ts": "9999-12-31T23:59:59.999999Z", "s": "a"}}));
    t.ok("POST", "/v1/aggregates/Num/N6", json!({"fields": {"u": 1, "ts": "0001-01-01T00:00:00Z", "s": "a"}}));
    let (st, _) = t.run("POST", "/v1/aggregates/Num/N7", json!({"fields": {"u": 1, "ts": "0001-01-01T00:00:00+01:00", "s": "a"}})).unwrap_err();
    assert_eq!(st, 422);
    // string(n) has CHAR semantics (docs/schema-language.md, Types): trailing blanks are not kept.
    t.ok("POST", "/v1/aggregates/Num/N8", json!({"fields": {"u": 1, "ts": "2026-01-01T00:00:00Z", "s": "ab   "}}));
    assert_eq!(t.ok("GET", "/v1/aggregates/Num/N8", Value::Null)["fields"]["s"], "ab");
}

/// A 422 about one field carries `field`, and an overflow carries `limit` (issues 130, 151); a
/// field of a variant case the discriminator does not select is the one named, not another.
#[test]
fn problems_about_a_field_name_it() {
    let t = T::new("problem-members");
    let members = |body: Value| {
        let b = body.to_string();
        let p = oliviadb_server::native::handle(&t.app, &t.caller, "POST", "/v1/aggregates/Num/N1", &BTreeMap::new(), b.as_bytes()).unwrap().unwrap_err();
        (p.status, p.members.clone())
    };
    let (st, m) = members(json!({"fields": {"u": 1, "ts": "2026-01-01T00:00:00Z", "s": "a much too long text"}}));
    assert_eq!(st, 422);
    assert!(m.contains(&("field", json!("s"))) && m.contains(&("limit", json!(6))), "{m:?}");
    let (st, m) = members(json!({"fields": {"u": 1, "ts": "2026-01-01T00:00:00Z"}}));
    assert_eq!(st, 422);
    assert!(m.contains(&("field", json!("s"))), "{m:?}");
}

/// A path built with an empty child id (`Doc/D1/`) must not name the parent: deleting it would
/// delete the whole record.
#[test]
fn an_empty_path_segment_is_refused_not_trimmed() {
    let t = T::new("empty-segment");
    t.ok("POST", "/v1/aggregates/Doc/D1", json!({"fields": {}}));
    t.ok("POST", "/v1/aggregates/Doc/D1/Line/1", json!({"fields": {"qty": 1}}));
    for p in ["Doc/D1/", "Doc/D1//", "//Doc/D1", "/Doc/D1/", "Doc//D1", "Doc/D1/Line/", "/"] {
        let url = format!("/v1/aggregates/{p}");
        for (m, body) in [("GET", Value::Null), ("PUT", json!({"fields": {}})), ("PATCH", json!({"fields": {}})), ("DELETE", Value::Null)] {
            let (st, why) = t.run(m, &url, body).unwrap_err();
            assert_eq!(st, 422, "{m} {p}: {why}");
            assert!(why.contains("empty path segment"), "{m} {p}: {why}");
        }
        let (st, why) = t.run("POST", "/v1/txn", json!({"ops": [{"op": "delete", "path": p}]})).unwrap_err();
        assert!(st == 422 && why.contains("empty path segment"), "txn {p}: {st} {why}");
    }
    assert_eq!(texts(&t.ok("GET", "/v1/aggregates/Doc/D1/Line", Value::Null), "qty"), [json!(1)]);
}
