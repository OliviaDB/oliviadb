// SPDX-License-Identifier: Apache-2.0
//! `move` and `copy` of a subtree in a transaction (spec/native-protocol.md 4.9, issue 241).
//! Expected values follow from the nodes inserted below and the rules stated there: the whole
//! subtree under the new path in the one transaction, indexes following, nothing half done.

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema mv version 1
aggregate Org {
  key id: string(4)
  1 name: string(12)
  child Note ordered { 1 text: text }
  child Dept [id: string(4)] unique {
    1 name: string(12)
    2 code: string(6)
    child Team [id: string(4)] unique {
      1 name: string(12)
      child Member [id: string(4)] unique { 1 name: string(12) }
    }
    child Link [id: string(4)] unique { 1 peer: ref ../Team }
  }
}
index dept_by_code on Org/Dept(code) unique
profile all for service "svc" {
  consistency strong, as_of allowed
  txn scope cross
  get Org/{id}/**
  list Org
  list Org/{id}/Note
  list Org/{id}/Dept
  list Org/{id}/Dept/{d}/Team
  list Org/{id}/Dept/{d}/Team/{t}/Member
  insert Org
  insert Org/{id}/Note
  insert Org/{id}/Dept
  insert Org/{id}/Dept/{d}/Team
  insert Org/{id}/Dept/{d}/Team/{t}/Member
  insert Org/{id}/Dept/{d}/Link
  delete Org/{id}/Note/{n}
  delete Org/{id}/Dept/{d}
  delete Org/{id}/Dept/{d}/Team/{t}
  delete Org/{id}/Dept/{d}/Team/{t}/Member/{m}
  lookup dept_by_code -> Org
}
profile nodelete for service "nd" {
  get Org/{id}/**
  list Org
  insert Org
  insert Org/{id}/Dept
  insert Org/{id}/Dept/{d}/Team
  insert Org/{id}/Dept/{d}/Team/{t}/Member
}
profile nodeletebelow for service "nb" {
  get Org/{id}/**
  insert Org/{id}/Dept
  insert Org/{id}/Dept/{d}/Team
  insert Org/{id}/Dept/{d}/Team/{t}/Member
  delete Org/{id}/Dept/{d}
}
profile noinsertbelow for service "ni" {
  get Org/{id}/**
  insert Org/{id}/Dept
  delete Org/{id}/Dept/{d}
  delete Org/{id}/Dept/{d}/Team/{t}
  delete Org/{id}/Dept/{d}/Team/{t}/Member/{m}
}
profile noreadbelow for service "nr" {
  get Org/{id}
  get Org/{id}/Dept/{d}
  insert Org/{id}/Dept
  insert Org/{id}/Dept/{d}/Team
  insert Org/{id}/Dept/{d}/Team/{t}/Member
  delete Org/{id}/Dept/{d}
}
"#;

fn put(t: &T, p: &str, f: Value) {
    t.ok("POST", &format!("/v1/aggregates/{p}"), json!({"fields": f}));
}

fn seed(t: &T) {
    put(t, "Org/O1", json!({"name": "Acme"}));
    put(t, "Org/O2", json!({"name": "Beta"}));
    put(t, "Org/O1/Dept/D1", json!({"name": "Sales", "code": "S1"}));
    put(t, "Org/O1/Dept/D1/Team/T1", json!({"name": "North"}));
    put(t, "Org/O1/Dept/D1/Team/T2", json!({"name": "South"}));
    put(t, "Org/O1/Dept/D1/Team/T1/Member/M1", json!({"name": "Ann"}));
    put(t, "Org/O1/Dept/D1/Team/T1/Member/M2", json!({"name": "Bob"}));
}

fn exists(t: &T, p: &str) -> bool {
    match t.run("GET", &format!("/v1/aggregates/{p}"), Value::Null) {
        Ok(_) => true,
        Err(e) if e.status == 404 => false,
        Err(e) => panic!("{p}: {} {}", e.status, e.detail),
    }
}

fn count(t: &T, p: &str) -> Value {
    t.ok("GET", &format!("/v1/aggregates/{p}?descendants=true"), Value::Null)["by_type"].clone()
}

#[test]
fn a_move_rewrites_the_subtree_under_the_new_parent_in_one_transaction() {
    let t = T::with_schema("mv-move", SCHEMA);
    seed(&t);
    let before = t.ok("GET", "/v1/aggregates/Org/O1/Dept/D1?descendants=true", Value::Null);
    let r = t.txn(json!([{"op": "move", "path": "Org/O1/Dept/D1", "to": "Org/O2/Dept/D1"}])).unwrap();
    assert_eq!(r["results"][0], json!({"op": "move", "path": "Org/O1/Dept/D1", "to": "Org/O2/Dept/D1", "nodes": 5}));
    // Nothing is left at the old place; everything is at the new one, with its fields.
    for p in ["Org/O1/Dept/D1", "Org/O1/Dept/D1/Team/T1", "Org/O1/Dept/D1/Team/T1/Member/M2"] {
        assert!(!exists(&t, p), "{p} is still there");
    }
    assert_eq!(t.ok("GET", "/v1/aggregates/Org/O2/Dept/D1", Value::Null)["fields"]["name"], "Sales");
    assert_eq!(t.ok("GET", "/v1/aggregates/Org/O2/Dept/D1/Team/T1/Member/M2", Value::Null)["fields"]["name"], "Bob");
    let after = t.ok("GET", "/v1/aggregates/Org/O2/Dept/D1?descendants=true", Value::Null);
    assert_eq!((after["count"].clone(), after["by_type"].clone()), (before["count"].clone(), before["by_type"].clone()));
    assert_eq!(count(&t, "Org/O1"), json!({}));
    // The unique index follows: the code leads to the new record, and is free to be moved back.
    let l = t.ok("GET", "/v1/lookup/dept_by_code?key=S1", Value::Null);
    assert_eq!(l["results"][0]["path"], "Org/O2/Dept/D1", "{l}");
    t.txn(json!([{"op": "move", "path": "Org/O2/Dept/D1", "to": "Org/O1/Dept/D1"}])).unwrap();
    assert_eq!(t.ok("GET", "/v1/lookup/dept_by_code?key=S1", Value::Null)["results"][0]["path"], "Org/O1/Dept/D1");
}

#[test]
fn a_move_to_another_key_renames_the_node() {
    let t = T::with_schema("mv-rename", SCHEMA);
    seed(&t);
    t.txn(json!([{"op": "move", "path": "Org/O1/Dept/D1", "to": "Org/O1/Dept/D9"}])).unwrap();
    assert!(!exists(&t, "Org/O1/Dept/D1"));
    assert_eq!(count(&t, "Org/O1/Dept/D9"), json!({"Member": 2, "Team": 2}));
}

#[test]
fn a_copy_leaves_the_source_and_a_unique_index_refuses_the_second_key() {
    let t = T::with_schema("mv-copy", SCHEMA);
    seed(&t);
    // Teams carry no unique index: a copy is a second subtree.
    let r = t.txn(json!([{"op": "copy", "path": "Org/O1/Dept/D1/Team/T1", "to": "Org/O1/Dept/D1/Team/T3"}])).unwrap();
    assert_eq!(r["results"][0]["nodes"], 3);
    assert_eq!(count(&t, "Org/O1/Dept/D1"), json!({"Member": 4, "Team": 3}));
    assert_eq!(t.ok("GET", "/v1/aggregates/Org/O1/Dept/D1/Team/T3/Member/M1", Value::Null)["fields"]["name"], "Ann");
    assert!(exists(&t, "Org/O1/Dept/D1/Team/T1/Member/M1"));
    // A department's code is unique: the copy is refused whole, and nothing of it is written.
    let e = t.txn(json!([{"op": "copy", "path": "Org/O1/Dept/D1", "to": "Org/O2/Dept/D1"}])).unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    assert!(e.detail.contains("dept_by_code"), "{}", e.detail);
    assert!(!exists(&t, "Org/O2/Dept/D1") && !exists(&t, "Org/O2/Dept/D1/Team/T1"));
}

#[test]
fn a_move_and_the_reads_after_it_are_one_snapshot() {
    let t = T::with_schema("mv-snapshot", SCHEMA);
    seed(&t);
    let v0 = t.ok("GET", "/v1/aggregates/Org/O1/Dept/D1", Value::Null)["version"].as_str().unwrap().to_string();
    let r = t.txn(json!([{"op": "move", "path": "Org/O1/Dept/D1", "to": "Org/O2/Dept/D1"}])).unwrap();
    let v1 = r["version"].as_str().unwrap().to_string();
    // At the move's own version the subtree is at the new place only.
    assert!(t.run("GET", &format!("/v1/aggregates/Org/O2/Dept/D1/Team/T1/Member/M1?as_of={v1}"), Value::Null).is_ok());
    assert_eq!(t.run("GET", &format!("/v1/aggregates/Org/O1/Dept/D1?as_of={v1}"), Value::Null).unwrap_err().status, 404);
    // At the version before it, the subtree is at the old place and not at the new one.
    assert!(t.run("GET", &format!("/v1/aggregates/Org/O1/Dept/D1/Team/T1?as_of={v0}"), Value::Null).is_ok());
    assert_eq!(t.run("GET", &format!("/v1/aggregates/Org/O2/Dept/D1?as_of={v0}"), Value::Null).unwrap_err().status, 404);
}

#[test]
fn a_twin_is_moved_among_its_siblings_by_position() {
    let t = T::with_schema("mv-twin", SCHEMA);
    seed(&t);
    for x in ["a", "b", "c"] {
        t.ok("POST", "/v1/aggregates/Org/O1/Note", json!({"fields": {"text": x}}));
    }
    let list = |t: &T| -> (Vec<String>, Vec<String>) {
        let l = t.ok("GET", "/v1/aggregates/Org/O1/Note", Value::Null);
        let n = l["nodes"].as_array().unwrap();
        (n.iter().map(|x| x["fields"]["text"].as_str().unwrap().to_string()).collect(), n.iter().map(|x| x["path"].as_str().unwrap().to_string()).collect())
    };
    let (texts, paths) = list(&t);
    assert_eq!(texts, ["a", "b", "c"]);
    // c to the front.
    t.txn(json!([{"op": "move", "path": paths[2], "to": "Org/O1/Note", "position": "first"}])).unwrap();
    assert_eq!(list(&t).0, ["c", "a", "b"]);
    // a after b.
    let (_, paths) = list(&t);
    t.txn(json!([{"op": "move", "path": paths[1], "to": "Org/O1/Note", "position": {"after": paths[2].rsplit('/').next().unwrap()}}])).unwrap();
    assert_eq!(list(&t).0, ["c", "b", "a"]);
    // A twin under another parent, last.
    let (_, paths) = list(&t);
    t.txn(json!([{"op": "move", "path": paths[0], "to": "Org/O2/Note"}])).unwrap();
    assert_eq!(t.ok("GET", "/v1/aggregates/Org/O2/Note", Value::Null)["nodes"][0]["fields"]["text"], "c");
    assert_eq!(list(&t).0, ["b", "a"]);
}

#[test]
fn what_cannot_be_relocated_is_refused_by_name_and_nothing_is_written() {
    let t = T::with_schema("mv-refuse", SCHEMA);
    seed(&t);
    put(&t, "Org/O2/Dept/D2", json!({"name": "Ops", "code": "O1"}));
    let refused = |ops: Value, status: u16, word: &str| {
        let e = t.txn(ops).unwrap_err();
        assert_eq!(e.status, status, "{}", e.detail);
        assert!(e.detail.contains(word), "{word}: {}", e.detail);
    };
    refused(json!([{"op": "move", "path": "Org/O1/Dept/D1", "to": "Org/O2/Dept/D2"}]), 409, "exists");
    refused(json!([{"op": "move", "path": "Org/O1/Dept/D1", "to": "Org/O1/Dept/D1/Team/T1/Dept/D7"}]), 422, "type");
    refused(json!([{"op": "move", "path": "Org/O1/Dept/D1/Team/T1", "to": "Org/O1/Dept/D1/Team/T1"}]), 422, "itself");
    refused(json!([{"op": "move", "path": "Org/O1/Dept/D1", "to": "Org/O9/Dept/D1"}]), 404, "parent");
    refused(json!([{"op": "move", "path": "Org/O1/Dept/D8", "to": "Org/O2/Dept/D8"}]), 404, "not found");
    refused(json!([{"op": "move", "path": "Org/O1/Dept/D1", "to": "Org/O2/Note"}]), 422, "type");
    refused(json!([{"op": "move", "path": "Org/O1/Dept/D1"}]), 422, "to");
    refused(json!([{"op": "copy", "path": "Org/O1/Dept/D1", "to": "Org/O2/Dept/D3", "fields": {}}]), 422, "path, to and position");
    refused(json!([{"op": "update", "path": "Org/O1/Dept/D1", "to": "Org/O2/Dept/D3", "fields": {"name": "x"}}]), 422, "to");
    // A subtree with a reference (a position that would have to be resolved again) is refused.
    put(&t, "Org/O1/Dept/D1/Link/L1", json!({"peer": "T1"}));
    refused(json!([{"op": "copy", "path": "Org/O1/Dept/D1", "to": "Org/O2/Dept/D4"}]), 422, "reference");
    // Nothing of it was written.
    assert!(exists(&t, "Org/O1/Dept/D1/Team/T1"));
    assert!(!exists(&t, "Org/O2/Dept/D4"));
}

#[test]
fn the_profile_needs_delete_to_move_and_insert_to_place() {
    let mut t = T::with_schema("mv-grants", SCHEMA);
    seed(&t);
    t.caller.identity.principal = "nd".into();
    // Without delete a move is refused, a copy (get and insert) is not.
    let e = t.txn(json!([{"op": "move", "path": "Org/O1/Dept/D1/Team/T2", "to": "Org/O1/Dept/D1/Team/T4"}])).unwrap_err();
    assert_eq!(e.status, 403, "{}", e.detail);
    assert!(exists(&t, "Org/O1/Dept/D1/Team/T2"));
    t.txn(json!([{"op": "copy", "path": "Org/O1/Dept/D1/Team/T2", "to": "Org/O1/Dept/D1/Team/T4"}])).unwrap();
    assert!(exists(&t, "Org/O1/Dept/D1/Team/T4") && exists(&t, "Org/O1/Dept/D1/Team/T2"));
    // Insert is needed at the destination (no Note insert in this profile).
    let e = t.txn(json!([{"op": "copy", "path": "Org/O1/Dept/D1/Team/T2", "to": "Org/O1/Note/~9"}])).unwrap_err();
    assert!(e.status == 403 || e.status == 422, "{} {}", e.status, e.detail);
}

#[test]
fn readers_of_one_snapshot_see_the_subtree_in_exactly_one_place_while_it_moves() {
    // A move back and forth while a reader asks for both places in one batch (one snapshot):
    // every answer has the subtree at one place, whole, never at both and never at neither.
    let t = T::with_schema("mv-readers", SCHEMA);
    seed(&t);
    let done = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            for i in 0..40 {
                let (a, b) = if i % 2 == 0 { ("Org/O1/Dept/D1", "Org/O2/Dept/D1") } else { ("Org/O2/Dept/D1", "Org/O1/Dept/D1") };
                t.txn(json!([{"op": "move", "path": a, "to": b}])).unwrap();
            }
            done.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        let mut reads = 0;
        while !done.load(std::sync::atomic::Ordering::SeqCst) || reads < 5 {
            let r = t.ok("POST", "/v1/aggregates:batchGet", json!({"paths": ["Org/O1/Dept/D1", "Org/O2/Dept/D1"], "tree": true}));
            let ok: Vec<&Value> = r["results"].as_array().unwrap().iter().filter(|x| x["status"] == 200).collect();
            assert_eq!(ok.len(), 1, "the subtree is in one place: {r}");
            let node = &ok[0]["node"];
            assert_eq!(node["children"]["Team"].as_array().unwrap().len(), 2, "whole: {r}");
            assert_eq!(node["children"]["Team"][0]["children"]["Member"].as_array().unwrap().len(), 2, "whole: {r}");
            reads += 1;
        }
    });
}

#[test]
fn two_moves_to_the_same_place_leave_one_winner_and_the_other_refused() {
    // Two transactions move different departments to one destination (issue 208's case): the
    // second to commit finds the place taken and is refused, whole; the loser stays where it was.
    for round in 0..8 {
        let t = T::with_schema(&format!("mv-race-{round}"), SCHEMA);
        seed(&t);
        put(&t, "Org/O1/Dept/D2", json!({"name": "Ops", "code": "O1"}));
        put(&t, "Org/O1/Dept/D2/Team/T9", json!({"name": "Late"}));
        let results: Vec<Result<Value, oliviadb_server::Problem>> = std::thread::scope(|s| {
            let hs: Vec<_> = ["Org/O1/Dept/D1", "Org/O1/Dept/D2"]
                .into_iter()
                .map(|src| {
                    let t = &t;
                    s.spawn(move || t.txn(json!([{"op": "move", "path": src, "to": "Org/O2/Dept/D5"}])))
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let wins = results.iter().filter(|r| r.is_ok()).count();
        assert_eq!(wins, 1, "round {round}: {results:?}");
        let lost = results.iter().find_map(|r| r.as_ref().err()).unwrap();
        assert_eq!(lost.status, 409, "{}", lost.detail);
        // The loser is whole where it was; the destination holds the winner's subtree only.
        let moved_d1 = results[0].is_ok();
        let (stay, go) = if moved_d1 { ("Org/O1/Dept/D2", "Org/O1/Dept/D1") } else { ("Org/O1/Dept/D1", "Org/O1/Dept/D2") };
        assert!(exists(&t, stay) && !exists(&t, go));
        assert!(count(&t, "Org/O2/Dept/D5").get("Team").is_some());
        assert_eq!(t.ok("GET", "/v1/aggregates/Org/O2/Dept/D5", Value::Null)["fields"]["name"], if moved_d1 { "Sales" } else { "Ops" });
    }
}

#[test]
fn move_and_copy_refusals_carry_the_reason_member_of_the_other_operations() {
    // docs/write-conditions.md: 404 `node-missing` or `parent-missing`; 409 `exists` or `unique-index`.
    // Issue 584: move and copy answered the same statuses without `reason`.
    let t = T::with_schema("mv-reason", SCHEMA);
    seed(&t);
    put(&t, "Org/O1/Dept/D2", json!({"name": "Ops", "code": "O2"}));
    let reason = |op: Value| {
        let e = t.txn(json!([op])).unwrap_err();
        (e.status, e.json()["reason"].clone())
    };
    assert_eq!(reason(json!({"op": "move", "path": "Org/O1/Dept/D1/Team/T1", "to": "Org/NOPE/Dept/D1/Team/T1"})), (404, json!("parent-missing")));
    assert_eq!(reason(json!({"op": "move", "path": "Org/O1/Dept/D1/Team/NOPE", "to": "Org/O1/Dept/D1/Team/T9"})), (404, json!("node-missing")));
    assert_eq!(reason(json!({"op": "copy", "path": "Org/O1/Dept/D1/Team/T1", "to": "Org/O1/Dept/D1/Team/T2"})), (409, json!("exists")));
    assert_eq!(reason(json!({"op": "copy", "path": "Org/O1/Dept/D1", "to": "Org/O2/Dept/D1"})), (409, json!("unique-index")));
}

/// A node that a reference points at is not moved (409), and a schema that declares no reference
/// to an aggregate moves and deletes its nodes without a search for referrers (OliviaDB/oliviadb#426):
/// the result is the same, the work is not.
#[test]
fn a_referred_node_stays_and_an_unreferenced_subtree_moves() {
    let t = T::with_schema("mv-referred", SCHEMA);
    seed(&t);
    put(&t, "Org/O1/Dept/D1/Link/L1", json!({"peer": "T1"}));
    let e = t.txn(json!([{"op": "move", "path": "Org/O1/Dept/D1/Team/T1", "to": "Org/O1/Dept/D1/Team/T9"}])).unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    assert!(e.detail.contains("referred to"), "{}", e.detail);
    assert!(exists(&t, "Org/O1/Dept/D1/Team/T1/Member/M1") && !exists(&t, "Org/O1/Dept/D1/Team/T9"));

    let plain = SCHEMA.replace("    child Link [id: string(4)] unique { 1 peer: ref ../Team }\n", "").replace("  insert Org/{id}/Dept/{d}/Link\n", "");
    assert!(!plain.contains("ref "), "the schema declares no reference");
    let t = T::with_schema("mv-unreferenced", &plain);
    seed(&t);
    t.txn(json!([{"op": "move", "path": "Org/O1/Dept/D1/Team/T1", "to": "Org/O1/Dept/D1/Team/T9"}])).unwrap();
    assert!(exists(&t, "Org/O1/Dept/D1/Team/T9/Member/M2") && !exists(&t, "Org/O1/Dept/D1/Team/T1"));
    t.txn(json!([{"op": "delete", "path": "Org/O1/Dept/D1/Team/T9"}])).unwrap();
    assert!(!exists(&t, "Org/O1/Dept/D1/Team/T9/Member/M1"));
}

/// spec/native-protocol.md 4.9: a move needs delete at the source and insert at the
/// destination, a copy get at the source and insert, on every node of the subtree. A refusal
/// names the right that is missing, and a node below the one named only to who may read it.
#[test]
fn a_refusal_below_the_named_node_names_the_missing_right() {
    let mut t = T::with_schema("mv-grants-below", SCHEMA);
    seed(&t);
    let mut refused = |who: &str, op: &str| {
        t.caller.identity.principal = who.into();
        let e = t.txn(json!([{"op": op, "path": "Org/O1/Dept/D1", "to": "Org/O2/Dept/D1"}])).unwrap_err();
        assert_eq!(e.status, 403, "{}", e.detail);
        e.detail
    };
    let said = refused("nb", "move");
    assert!(said.contains("does not grant delete Org/O1/Dept/D1/Team/T1, which is part of the subtree"), "{said}");
    let said = refused("ni", "move");
    assert!(said.contains("does not grant insert Org/O2/Dept/D1/Team/T1, which is part of the subtree"), "{said}");
    for (op, right) in [("move", "delete"), ("copy", "get")] {
        let said = refused("nr", op);
        assert!(said.ends_with(&format!("does not grant {right} on a node of the subtree that you may not read")), "{said}");
        assert!(!said.contains("T1") && !said.contains("Team"), "{said}");
    }
}
