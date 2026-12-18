// SPDX-License-Identifier: Apache-2.0
//! Optimistic transactions over agent state (`StateStore::transact`, the `state_update`
//! tool). Expected results are arithmetic over what the threads did (a counter equals the
//! increments made, a transfer conserves the total) and the operations' definitions.

use oliviadb_memory::state::{Put, StateError, TxPolicy, apply_update};
use oliviadb_memory::{Config, Memory};
use serde_json::json;
use std::sync::Arc;

fn ns(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn mem(tag: &str) -> (Arc<Memory>, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-state-tx-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    (Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-5"))).unwrap()), d)
}

#[test]
fn concurrent_increments_are_all_counted() {
    let (m, d) = mem("inc");
    let (threads, each) = (8, 40);
    let hs: Vec<_> = (0..threads)
        .map(|t| {
            let m = m.clone();
            std::thread::spawn(move || {
                let mut retried = 0;
                for _ in 0..each {
                    // Agents of two principals share the tenant-visible tally.
                    let principal = if t % 2 == 0 { "a" } else { "b" };
                    let (_, rep) = m
                        .state
                        .transact("acme", principal, TxPolicy::default(), |tx| {
                            let cur = tx.get(&ns(&["tally"]), "votes")?;
                            let read = cur.as_ref().map_or(0, |i| i.version);
                            let next = apply_update(cur.map(|i| i.value), &[json!({"op": "inc", "path": "/yes", "by": 1})]).map_err(StateError::Invalid)?;
                            std::thread::sleep(std::time::Duration::from_micros(300));
                            // A shared tally: the other principal changes it with the version it read.
                            let opt = Put { tenant_visible: true, shared: true, expected_version: Some(read), index: Some(vec![]), ..Put::default() };
                            tx.put(&ns(&["tally"]), "votes", next, &opt)
                        })
                        .unwrap();
                    retried += (rep.attempts > 1) as u32;
                }
                retried
            })
        })
        .collect();
    let retried: u32 = hs.into_iter().map(|h| h.join().unwrap()).sum();
    let item = m.state.get("acme", "a", &ns(&["tally"]), "votes").unwrap().unwrap();
    assert_eq!(item.value["yes"], json!(threads * each));
    assert_eq!(item.version, (threads * each) as u64);
    assert!(retried > 0, "the threads contended");
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn a_transfer_between_documents_is_atomic() {
    let (m, d) = mem("xfer");
    let p = Put { index: Some(vec![]), ..Put::default() };
    m.state.put("acme", "a", &ns(&["acct"]), "x", json!({"bal": 100}), &p).unwrap();
    m.state.put("acme", "a", &ns(&["acct"]), "y", json!({"bal": 0}), &p).unwrap();
    let hs: Vec<_> = (0..4)
        .map(|t| {
            let (m, p) = (m.clone(), p.clone());
            std::thread::spawn(move || {
                for i in 0..30 {
                    let (from, to) = if (t + i) % 2 == 0 { ("x", "y") } else { ("y", "x") };
                    m.state
                        .transact("acme", "a", TxPolicy::default(), |tx| {
                            let f = tx.get(&ns(&["acct"]), from)?.unwrap().value["bal"].as_i64().unwrap();
                            let g = tx.get(&ns(&["acct"]), to)?.unwrap().value["bal"].as_i64().unwrap();
                            if f >= 7 {
                                tx.put(&ns(&["acct"]), from, json!({"bal": f - 7}), &p)?;
                                tx.put(&ns(&["acct"]), to, json!({"bal": g + 7}), &p)?;
                            }
                            Ok(())
                        })
                        .unwrap();
                }
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    let bal = |k| m.state.get("acme", "a", &ns(&["acct"]), k).unwrap().unwrap().value["bal"].as_i64().unwrap();
    assert_eq!(bal("x") + bal("y"), 100);
    assert!(bal("x") >= 0 && bal("y") >= 0);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn a_failing_body_writes_nothing() {
    let (m, d) = mem("fail");
    m.state.put("acme", "a", &ns(&["n"]), "k", json!({"v": 1}), &Put::default()).unwrap();
    let e = m
        .state
        .transact("acme", "a", TxPolicy::default(), |tx| {
            tx.put(&ns(&["n"]), "other", json!({"v": 9}), &Put::default())?;
            // Compare-and-set inside the transaction: the version is 1, not 5.
            tx.put(&ns(&["n"]), "k", json!({"v": 2}), &Put { expected_version: Some(5), ..Put::default() })
        })
        .unwrap_err();
    assert!(matches!(e, StateError::Conflict { expected: 5, actual: 1 }), "{e}");
    assert!(m.state.get("acme", "a", &ns(&["n"]), "other").unwrap().is_none());
    assert_eq!(m.state.get("acme", "a", &ns(&["n"]), "k").unwrap().unwrap().value["v"], 1);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn update_operations() {
    // From the definitions in `apply_update`'s documentation.
    let ops = [
        json!({"op": "inc", "path": "/n", "by": 2}),
        json!({"op": "inc", "path": "/n", "by": 3}),
        json!({"op": "inc", "path": "/w/f", "by": 0.5}),
        json!({"op": "set", "path": "/a~1b", "value": "x"}),
        json!({"op": "merge", "value": {"m": true}}),
        json!({"op": "remove", "path": "/gone"}),
    ];
    let r = apply_update(Some(json!({"gone": 1, "keep": 2})), &ops).unwrap();
    assert_eq!(r, json!({"n": 5, "w": {"f": 0.5}, "a/b": "x", "m": true, "keep": 2}));
    assert!(apply_update(Some(json!({"n": "text"})), &[json!({"op": "inc", "path": "/n", "by": 1})]).is_err());
    assert!(apply_update(None, &[json!({"op": "inc", "path": "/n", "by": i64::MAX}), json!({"op": "inc", "path": "/n", "by": 1})]).is_err());
    assert!(apply_update(None, &[json!({"op": "drop"})]).is_err());
}

/// Issue 417: `inc` without `by` says what is missing, not that the field is not a number.
#[test]
fn inc_without_by_names_the_missing_argument() {
    let e = apply_update(Some(json!({"n": 1})), &[json!({"op": "inc", "path": "/n"})]).unwrap_err();
    assert!(e.contains("inc needs by (a number)"), "{e}");
}

/// Issue 273: a non-empty path without the leading `/` is refused (RFC 6901 section 3), not read as
/// the root, which replaced the whole document. The empty path stays the root.
#[test]
fn a_path_without_a_leading_slash_is_refused() {
    let doc = json!({"owner": "x", "n": 1});
    for op in ["set", "inc", "remove"] {
        let e = apply_update(Some(doc.clone()), &[json!({"op": op, "path": "owner", "value": "y", "by": 1})]).unwrap_err();
        assert!(e.contains("starts with `/`"), "{op}: {e}");
    }
    let r = apply_update(Some(doc.clone()), &[json!({"op": "set", "path": "/owner", "value": "y"})]).unwrap();
    assert_eq!(r, json!({"owner": "y", "n": 1}));
    assert_eq!(apply_update(Some(doc), &[json!({"op": "set", "path": "", "value": 5})]).unwrap(), json!(5));
}

#[test]
fn team_items_are_seen_and_changed_by_the_team_only() {
    let (m, d) = mem("team");
    let (t, u) = (ns(&["T"]), ns(&["U"]));
    let item = ns(&["team", "notes"]);
    let team = |name: &str| Put { team: Some(name.into()), shared: true, index: Some(vec![]), ..Put::default() };
    // Ann (team T) writes a team item; the write needs membership.
    m.state.transact_as("acme", "ann", &t, TxPolicy::default(), |tx| tx.put(&item, "k", json!({"v": 1}), &team("T"))).unwrap();
    let outside = m.state.transact_as("acme", "eve", &u, TxPolicy::default(), |tx| tx.put(&item, "k", json!({"v": 9}), &team("T")));
    assert!(matches!(outside, Err(StateError::Forbidden(_))), "{outside:?}");
    // A teammate reads it (labelled team) and changes it with the version it read (shared).
    let ((v, ver), _) = m
        .state
        .transact_as("acme", "bob", &t, TxPolicy::default(), |tx| {
            let cur = tx.get_in(Some("T"), &item, "k")?.unwrap();
            assert_eq!(cur.visibility, "team");
            let opt = Put { expected_version: Some(cur.version), ..team("T") };
            let ver = tx.put(&item, "k", json!({"v": 2}), &opt)?;
            Ok((cur.value, ver))
        })
        .unwrap();
    assert_eq!((v, ver), (json!({"v": 1}), 2));
    // An outsider's reads do not show it: neither a plain read, nor a listing, nor the tenant's scope.
    let policy = oliviadb_memory::policy::Policy::allow_all();
    macro_rules! view_of {
        ($p:expr, $teams:expr) => {
            m.state_view("acme", $p, &policy, $teams, false).unwrap()
        };
    }
    let (teams_t, teams_u) = (&t[..], &u[..]);
    assert_eq!(view_of!("bob", teams_t).get(&item, "k").unwrap().unwrap().value, json!({"v": 2}));
    assert_eq!(view_of!("bob", teams_t).list_page(&item, None, 10, false).unwrap().items.len(), 1);
    assert!(view_of!("eve", teams_u).get(&item, "k").unwrap().is_none());
    assert!(view_of!("eve", teams_u).list_page(&item, None, 10, false).unwrap().items.is_empty());
    assert!(view_of!("eve", &[]).get(&item, "k").unwrap().is_none());
    let g = m.state.transact_as("acme", "eve", &u, TxPolicy::default(), |tx| tx.get_in(Some("T"), &item, "k"));
    assert!(matches!(g, Err(StateError::Forbidden(_))), "reading a team of which the caller is no member is refused");
    assert!(m.state.transact_as("acme", "eve", &u, TxPolicy::default(), |tx| tx.get_in(None, &item, "k")).unwrap().0.is_none());
    // A tenant item of the same name is another item, visible to all.
    let tenant = Put { tenant_visible: true, shared: true, index: Some(vec![]), ..Put::default() };
    m.state.transact_as("acme", "ann", &t, TxPolicy::default(), |tx| tx.put(&item, "k", json!({"v": 7}), &tenant)).unwrap();
    assert_eq!(view_of!("eve", teams_u).get(&item, "k").unwrap().unwrap().visibility, "tenant");
    assert_eq!(view_of!("bob", teams_t).get(&item, "k").unwrap().unwrap().visibility, "team", "the team's item comes before the tenant's");
    // A principal cannot be named like a team scope; a team item is not a tenant item.
    assert!(oliviadb_memory::state::StateStore::validate_identity("acme", "\u{2}team:T").is_err());
    let both = Put { team: Some("T".into()), tenant_visible: true, ..Put::default() };
    assert!(m.state.transact_as("acme", "ann", &t, TxPolicy::default(), |tx| tx.put(&item, "z", json!(1), &both)).is_err());
    let _ = std::fs::remove_dir_all(d);
}

/// Writers of one scope index their items while holding no lock for the terms and the
/// embedding (`StateStore::index_with`); every item is found afterwards by its own word, an
/// item rewritten leaves its old words, and a document with an empty index list is not
/// indexed. Expected values are the words the threads wrote.
#[test]
fn concurrent_writers_leave_every_item_searchable() {
    use oliviadb_memory::state::Search;
    let (m, d) = mem("index");
    let (threads, each) = (8, 25);
    let hs: Vec<_> = (0..threads)
        .map(|t| {
            let m = m.clone();
            std::thread::spawn(move || {
                for i in 0..each {
                    let word = format!("zq{t}x{i}");
                    m.state.put("acme", "a", &ns(&["docs"]), &format!("d{t}-{i}"), json!({"note": word.clone()}), &Put::default()).unwrap();
                    if i % 5 == 0 {
                        // Rewritten: the old word must go.
                        m.state.put("acme", "a", &ns(&["docs"]), &format!("d{t}-{i}"), json!({"note": format!("rw{t}y{i}")}), &Put::default()).unwrap();
                    }
                }
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    let find = |w: &str| {
        m.state
            .search("acme", "a", &Search { prefix: ns(&["docs"]), query: Some(w.into()), limit: 1, ..Search::default() })
            .unwrap()
            .into_iter()
            .map(|i| i.key)
            .collect::<Vec<_>>()
    };
    for t in 0..threads {
        for i in 0..each {
            let (word, key) = (format!("zq{t}x{i}"), format!("d{t}-{i}"));
            if i % 5 == 0 {
                assert!(!find(&word).contains(&key), "{key} still found by its old word");
                assert!(find(&format!("rw{t}y{i}")).contains(&key), "{key} not found by its new word");
            } else {
                assert!(find(&word).contains(&key), "{key} not found by {word}");
            }
        }
    }
    m.state.put("acme", "a", &ns(&["docs"]), "unindexed", json!({"note": "qqqnever"}), &Put { index: Some(vec![]), ..Put::default() }).unwrap();
    assert!(!find("qqqnever").contains(&"unindexed".to_string()));
    let _ = std::fs::remove_dir_all(d);
}

/// A put of a key the attempt just read uses what the read found; a write or delete of the key
/// in the same attempt must not leave the old read behind (versions: 1, 2 and 3 in one
/// attempt, then a delete and a re-create, 4, as the version record outlives a delete).
#[test]
fn a_put_after_a_get_in_one_attempt_sees_the_attempts_own_writes() {
    let (m, d) = mem("seen");
    let n = ns(&["rmw"]);
    let o = |exp: Option<u64>| Put { expected_version: exp, index: Some(vec![]), ..Put::default() };
    m.state.put("acme", "a", &n, "x", json!({"n": 1}), &o(None)).unwrap();
    let (v, _) = m
        .state
        .transact("acme", "a", TxPolicy::default(), |tx| {
            let cur = tx.get(&n, "x")?.unwrap();
            assert_eq!(cur.version, 1);
            let v2 = tx.put(&n, "x", json!({"n": 2}), &o(Some(1)))?;
            let v3 = tx.put(&n, "x", json!({"n": 3}), &o(Some(2)))?;
            // A stale expectation still conflicts.
            assert!(matches!(tx.put(&n, "x", json!({"n": 9}), &o(Some(1))), Err(StateError::Conflict { expected: 1, actual: 3 })));
            Ok((v2, v3))
        })
        .unwrap();
    assert_eq!(v, (2, 3));
    let (v4, _) = m
        .state
        .transact("acme", "a", TxPolicy::default(), |tx| {
            assert_eq!(tx.get(&n, "x")?.unwrap().value, json!({"n": 3}));
            assert!(tx.delete(&n, "x")?);
            assert!(tx.get(&n, "x")?.is_none());
            tx.put(&n, "x", json!({"n": 4}), &o(Some(0)))
        })
        .unwrap();
    assert_eq!(v4, 4);
    let item = m.state.get("acme", "a", &n, "x").unwrap().unwrap();
    assert_eq!((item.version, item.value), (4, json!({"n": 4})));
    let _ = std::fs::remove_dir_all(d);
}
