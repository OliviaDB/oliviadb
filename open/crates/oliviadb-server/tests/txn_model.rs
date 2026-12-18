// SPDX-License-Identifier: Apache-2.0
//! The server's transaction path against a reference model: seeded sequences of
//! `POST /v1/txn` with 1 to 4 operations (insert, update by `fields` and by `add`, delete with
//! and without `if_exists`, `check` conditions, entries under a unique index), in which the
//! model applies the operations in order on a copy and says whether the transaction commits.
//! A transaction with a failing operation must change nothing (all or nothing, spec
//! native-protocol.md "Transactions"); a committed one must show exactly the model's state.
//! `OLIVIADB_SIM_SEEDS` sets the seeds (default 12; the nightly run sets 300).

mod common;

use common::T;
use oliviadb_core::rng::Rng;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const SCHEMA: &str = r#"schema sim version 1
aggregate Acct {
  key id: string(4)
  1 n: int64
  2 note: string(8)
  child Ent [seq: int64] unique {
    1 tag: string(8)
  }
}
index ent_by_tag on Acct/Ent(tag) unique
profile sim for service "svc" {
  get Acct/{id}
  get Acct/{id}/Ent/{seq}
  insert Acct
  update Acct/{id}
  delete Acct/{id}
  insert Acct/{id}/Ent
  delete Acct/{id}/Ent/{seq}
  txn scope cross max 16 records on (Acct)
}
"#;

const IDS: [&str; 4] = ["A1", "A2", "A3", "A4"];
const TAGS: [&str; 5] = ["t0", "t1", "t2", "t3", "t4"];

#[derive(Clone, Default, PartialEq, Debug)]
struct Model {
    accts: BTreeMap<String, (i64, String)>,
    ents: BTreeMap<(String, i64), String>,
}

/// Apply one operation to the model: `false` if the engine must refuse it.
fn apply(m: &mut Model, op: &Value, tamper: bool) -> bool {
    let path = op["path"].as_str().unwrap();
    let parts: Vec<&str> = path.split('/').collect();
    let id = parts[1].to_string();
    match (op["op"].as_str().unwrap(), parts.len()) {
        ("insert", 2) => {
            if m.accts.contains_key(&id) {
                return false;
            }
            m.accts.insert(id, (op["fields"]["n"].as_i64().unwrap(), op["fields"]["note"].as_str().unwrap().to_string()));
            true
        }
        ("insert", 4) => {
            let (seq, tag) = (parts[3].parse::<i64>().unwrap(), op["fields"]["tag"].as_str().unwrap().to_string());
            if !m.accts.contains_key(&id) || m.ents.contains_key(&(id.clone(), seq)) || (!tamper && m.ents.values().any(|t| *t == tag)) {
                return false;
            }
            m.ents.insert((id, seq), tag);
            true
        }
        ("update", 2) => {
            let Some(a) = m.accts.get_mut(&id) else { return false };
            if let Some(n) = op["fields"]["n"].as_i64() {
                a.0 = n;
            }
            if let Some(x) = op["fields"]["note"].as_str() {
                a.1 = x.to_string();
            }
            if let Some(d) = op["add"]["n"].as_i64() {
                a.0 += d;
            }
            true
        }
        ("delete", 2) => {
            if !m.accts.contains_key(&id) {
                return op["if_exists"] == json!(true);
            }
            // A parent with entries is not deleted by this simulation (cascade is tested elsewhere).
            assert!(!m.ents.keys().any(|(a, _)| *a == id));
            m.accts.remove(&id);
            true
        }
        ("delete", 4) => m.ents.remove(&(id, parts[3].parse().unwrap())).is_some(),
        ("check", 2) => m.accts.get(&id).is_some_and(|a| json!(a.0) == op["where"]["n"]),
        (o, n) => panic!("model: {o} of {n} parts"),
    }
}

fn op(r: &mut Rng, m: &Model) -> Value {
    let id = IDS[r.below(IDS.len() as u64) as usize];
    let acct = format!("Acct/{id}");
    let has_ents = m.ents.keys().any(|(a, _)| a == id);
    match r.below(10) {
        0 | 1 => json!({"op": "insert", "path": acct, "fields": {"n": r.below(100) as i64, "note": "x"}}),
        2 | 3 => json!({"op": "update", "path": acct, "fields": {"n": r.below(100) as i64}}),
        4 => json!({"op": "update", "path": acct, "add": {"n": r.below(9) as i64 - 4}}),
        5 if !has_ents => json!({"op": "delete", "path": acct, "if_exists": r.chance(1, 2)}),
        6 => {
            // Sometimes the value the model holds, sometimes another.
            let n = m.accts.get(id).map_or(0, |a| a.0) + r.below(2) as i64;
            json!({"op": "check", "path": acct, "where": {"n": n}})
        }
        7 | 8 => json!({"op": "insert", "path": format!("{acct}/Ent/{}", 1 + r.below(4)), "fields": {"tag": TAGS[r.below(TAGS.len() as u64) as usize]}}),
        9 => {
            let seq = 1 + r.below(4);
            json!({"op": "delete", "path": format!("{acct}/Ent/{seq}")})
        }
        _ => json!({"op": "update", "path": acct, "fields": {"note": "y"}}),
    }
}

/// The engine's state, read back: accounts and entries as the model holds them.
fn read(t: &T) -> Model {
    let mut m = Model::default();
    for id in IDS {
        if let Ok(v) = t.run("GET", &format!("/v1/aggregates/Acct/{id}"), Value::Null) {
            m.accts.insert(id.to_string(), (v["fields"]["n"].as_i64().unwrap(), v["fields"]["note"].as_str().unwrap().to_string()));
            for seq in 1..=4 {
                if let Ok(e) = t.run("GET", &format!("/v1/aggregates/Acct/{id}/Ent/{seq}"), Value::Null) {
                    m.ents.insert((id.to_string(), seq), e["fields"]["tag"].as_str().unwrap().to_string());
                }
            }
        }
    }
    m
}

#[derive(Default, Debug)]
struct Counts {
    committed: u64,
    refused: u64,
}

fn run(seed: u64, txns: usize, tamper: bool) -> Result<Counts, String> {
    let mut r = Rng::new(seed);
    let t = T::with_schema(&format!("txsim-{seed}-{tamper}"), SCHEMA);
    let mut m = Model::default();
    let mut c = Counts::default();
    for n in 0..txns {
        // The ops of a transaction see each other's effects (each is generated against the model
        // as the earlier ones left it); the first refusal refuses all, and ends the transaction.
        let mut next = m.clone();
        let mut ops: Vec<Value> = vec![];
        let mut ok = true;
        for _ in 0..1 + r.below(4) {
            let o = op(&mut r, &next);
            ok = apply(&mut next, &o, tamper);
            ops.push(o);
            if !ok {
                break;
            }
        }
        let got = t.txn(json!(ops));
        if got.is_ok() != ok {
            return Err(format!("seed {seed} txn {n}: {ops:?}: engine {:?}, model commits {ok}", got.map(|_| ()).map_err(|e| (e.status, e.detail))));
        }
        if ok {
            m = next;
            c.committed += 1;
        } else {
            c.refused += 1;
        }
        if !ok || n % 10 == 9 {
            let seen = read(&t);
            if seen != m {
                return Err(format!("seed {seed} txn {n}: {ops:?}: state differs\nengine {seen:?}\nmodel  {m:?}"));
            }
        }
    }
    Ok(c)
}

fn seeds() -> u64 {
    std::env::var("OLIVIADB_SIM_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(12)
}

#[test]
fn transactions_follow_the_reference_model() {
    let (mut committed, mut refused) = (0, 0);
    for seed in 1..=seeds() {
        let c = run(seed, 120, false).unwrap_or_else(|e| panic!("{e}"));
        committed += c.committed;
        refused += c.refused;
    }
    // Both outcomes are exercised in quantity.
    assert!(committed > 100 * seeds() / 10 && refused > 100 * seeds() / 10, "committed {committed}, refused {refused}");
}

/// The check can fail: a model that ignores the unique index disagrees with the engine.
#[test]
fn a_model_without_the_unique_index_is_caught() {
    assert!((1..=12).any(|s| run(s, 120, true).is_err()));
}
