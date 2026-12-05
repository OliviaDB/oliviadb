// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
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
