// SPDX-License-Identifier: Apache-2.0
//! `on delete restrict` against cascades of the same delete (spec/schema.md 4.20): a reference held
//! by another record refuses the delete whether or not a cascade would remove that record too, so
//! the answer depends on the data and the schema only. It is the reading of `RESTRICT` in the
//! PostgreSQL manual ("even if the state after the action would not violate the foreign key
//! constraint", <https://www.postgresql.org/docs/18/sql-createtable.html>) applied to cascades too.

mod common;

use common::T;
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// A schema with a profile that may do everything the tests do on the `(name, key path)` types.
fn schema(body: &str, types: &[&str]) -> String {
    let mut p = String::from("profile app for service \"svc\" {\n  consistency strong\n  txn scope cross\n");
    for t in types {
        for verb in ["get", "insert", "update", "delete"] {
            // An insert grant names the type: without the last key.
            let t = if verb == "insert" { &t[..t.rfind('/').unwrap()] } else { t };
            p.push_str(&format!("  {verb} {t}\n"));
        }
    }
    format!("schema s version 1\n{body}{p}}}\n")
}

fn put(t: &T, p: &str, f: Value) {
    t.ok("POST", &format!("/v1/aggregates/{p}"), json!({"fields": f}));
}

fn exists(t: &T, p: &str) -> bool {
    match t.run("GET", &format!("/v1/aggregates/{p}"), Value::Null) {
        Ok(_) => true,
        Err(e) if e.status == 404 => false,
        Err(e) => panic!("{p}: {} {}", e.status, e.detail),
    }
}

fn bank(payment_account: &str) -> String {
    schema(
        &format!(
            "aggregate Customer {{\n  key id: string(8)\n  1 name: string(20)\n}}\n\
             aggregate Account {{\n  key id: string(8)\n  1 owner: ref Customer on delete cascade\n}}\n\
             aggregate Payment {{\n  key id: string(8)\n  1 customer: ref Customer on delete cascade\n  \
             2 account: ref Account on delete {payment_account}\n}}\n"
        ),
        &["Customer/{id}", "Account/{id}", "Payment/{id}"],
    )
}

fn seed_bank(t: &T) {
    put(t, "Customer/c1", json!({"name": "Ada"}));
    put(t, "Account/a1", json!({"owner": "c1"}));
    put(t, "Payment/p1", json!({"customer": "c1", "account": "a1"}));
}

#[test]
fn restrict_refuses_although_a_cascade_would_remove_the_referrer() {
    let t = T::with_schema("prec-bank", &bank("restrict"));
    seed_bank(&t);
    let e = t.run("DELETE", "/v1/aggregates/Customer/c1", Value::Null).unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    assert_eq!(e.detail, "Account/a1 is referred to by Payment/p1 (account, on delete restrict)");
    assert!(exists(&t, "Customer/c1") && exists(&t, "Account/a1") && exists(&t, "Payment/p1"));
    // The payments first, in the same transaction.
    t.txn(json!([{"op": "delete", "path": "Payment/p1"}, {"op": "delete", "path": "Customer/c1"}])).unwrap_or_else(|e| panic!("{}", e.detail));
    assert!(!exists(&t, "Customer/c1") && !exists(&t, "Account/a1") && !exists(&t, "Payment/p1"));
}

#[test]
fn cascade_or_keep_on_the_reference_let_the_delete_through() {
    for rule in ["cascade", "keep"] {
        let t = T::with_schema(&format!("prec-bank-{rule}"), &bank(rule));
        seed_bank(&t);
        t.ok("DELETE", "/v1/aggregates/Customer/c1", Value::Null);
        // With `keep` the payment still goes: its own `customer` ref cascades.
        assert!(!exists(&t, "Payment/p1"), "{rule}");
        assert!(!exists(&t, "Account/a1"));
    }
}

/// The same graph under two sets of names used to give two answers.
#[test]
fn the_names_do_not_decide() {
    for referrer in ["A", "Z"] {
        let body = format!(
            "aggregate X {{\n  key id: string(8)\n}}\n\
             aggregate Y {{\n  key id: string(8)\n  1 x: ref X on delete cascade\n}}\n\
             aggregate {referrer} {{\n  key id: string(8)\n  1 x: ref X on delete cascade\n  2 y: ref Y on delete restrict\n}}\n"
        );
        let r = format!("{referrer}/{{id}}");
        let t = T::with_schema(&format!("prec-names-{referrer}"), &schema(&body, &["X/{id}", "Y/{id}", &r]));
        put(&t, "X/x0", json!({}));
        put(&t, "Y/y0", json!({"x": "x0"}));
        put(&t, &format!("{referrer}/r0"), json!({"x": "x0", "y": "y0"}));
        let e = t.run("DELETE", "/v1/aggregates/X/x0", Value::Null).unwrap_err();
        assert_eq!(e.status, 409, "{referrer}: {}", e.detail);
    }
}

/// References between nodes of one record that the delete removes do not refuse it, and neither
/// do the references held by what the request names.
#[test]
fn references_inside_a_record_and_of_the_requested_record_do_not_refuse() {
    let body = "aggregate C {\n  key id: string(8)\n  1 main: ref D on delete restrict optional\n  \
        child Account [no: string(8)] unique { 1 label: string(8) }\n  \
        child Card [no: string(8)] unique {\n    1 account: ref ../Account on delete restrict\n  }\n  \
        child Mandate [no: string(8)] unique {\n    1 account: ref ../Account on delete cascade\n  }\n  \
        child Token [no: string(8)] unique {\n    1 account: ref ../Account on delete cascade\n    2 mandate: ref ../Mandate on delete restrict\n  }\n}\n\
        aggregate D {\n  key id: string(8)\n  1 owner: ref C on delete cascade\n}\n";
    let t = T::with_schema(
        "prec-inside",
        &schema(body, &["C/{id}", "C/{id}/Account/{no}", "C/{id}/Card/{no}", "C/{id}/Mandate/{no}", "C/{id}/Token/{no}", "D/{id}"]),
    );
    put(&t, "C/c1", json!({}));
    put(&t, "C/c1/Account/a1", json!({"label": "one"}));
    put(&t, "C/c1/Mandate/m1", json!({"account": "a1"}));
    put(&t, "C/c1/Token/t1", json!({"account": "a1", "mandate": "m1"}));
    // Token and Mandate both go with the account, inside one record.
    t.ok("DELETE", "/v1/aggregates/C/c1/Account/a1", Value::Null);
    assert!(!exists(&t, "C/c1/Token/t1") && !exists(&t, "C/c1/Mandate/m1"));
    // A card that is not removed refuses the delete of its account.
    put(&t, "C/c1/Account/a2", json!({"label": "two"}));
    put(&t, "C/c1/Card/k1", json!({"account": "a2"}));
    let e = t.run("DELETE", "/v1/aggregates/C/c1/Account/a2", Value::Null).unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    // The whole record, with its own restrict reference to a record that goes with it.
    put(&t, "D/d1", json!({"owner": "c1"}));
    t.ok("PATCH", "/v1/aggregates/C/c1", json!({"fields": {"main": "d1"}}));
    t.ok("DELETE", "/v1/aggregates/C/c1", Value::Null);
    assert!(!exists(&t, "D/d1"));
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) % n as u64) as usize
    }

    fn order(&mut self, n: usize) -> Vec<usize> {
        let mut v: Vec<usize> = (0..n).collect();
        for i in (1..n).rev() {
            v.swap(i, self.below(i + 1));
        }
        v
    }
}

const RULES: [&str; 3] = ["restrict", "cascade", "keep"];
/// Records per aggregate.
const RECORDS: usize = 2;

/// Sets of records per schema: opening a store costs far more than a delete.
const SETS: usize = 8;

/// Aggregates with two refs each; record `r` of aggregate `a` is node `a * RECORDS + r`.
struct Graph {
    fields: Vec<[(usize, usize); 2]>,
    sets: Vec<Data>,
}

/// The references of one set of records, and the record that is deleted.
struct Data {
    values: Vec<[Option<usize>; 2]>,
    victim: usize,
}

impl Graph {
    fn random(rng: &mut Rng) -> Graph {
        let n = 3 + rng.below(2);
        // Cascades twice as often as the other rules, so that deletes reach far.
        let fields: Vec<[(usize, usize); 2]> = (0..n).map(|_| [0, 1].map(|_| (rng.below(n), [0, 1, 1, 2][rng.below(4)]))).collect();
        let sets = (0..SETS)
            .map(|_| Data {
                values: (0..n * RECORDS).map(|u| [0, 1].map(|f| (rng.below(4) > 0).then(|| fields[u / RECORDS][f].0 * RECORDS + rng.below(RECORDS)))).collect(),
                victim: rng.below(n * RECORDS),
            })
            .collect();
        Graph { fields, sets }
    }

    /// The model: what goes is the closure of the victim over cascading references; the delete is
    /// refused when another record than the victim holds a restricting reference to one of them
    /// that is not a reference to itself.
    fn model(&self, d: &Data) -> Option<BTreeSet<usize>> {
        let edges: Vec<(usize, usize, &str)> =
            (0..d.values.len()).flat_map(|u| (0..2).filter_map(move |f| d.values[u][f].map(|v| (u, v, RULES[self.fields[u / RECORDS][f].1])))).collect();
        let mut gone = BTreeSet::from([d.victim]);
        while let Some(&(u, ..)) = edges.iter().find(|(u, v, rule)| *rule == "cascade" && gone.contains(v) && !gone.contains(u)) {
            gone.insert(u);
        }
        let refused = edges.iter().any(|&(u, v, rule)| rule == "restrict" && gone.contains(&v) && u != d.victim && u != v);
        (!refused).then_some(gone)
    }

    /// Run every delete with the aggregates, fields and records named and declared in a random
    /// order.
    fn run(&self, rng: &mut Rng, case: &str) -> Vec<Option<BTreeSet<usize>>> {
        let n = self.fields.len();
        let nodes = n * RECORDS;
        let names = rng.order(n);
        let keys = rng.order(nodes);
        let agg = |a: usize| format!("K{}", names[a]);
        let path = |set: usize, u: usize| format!("{}/s{set}r{}", agg(u / RECORDS), keys[u]);
        let fname = if rng.below(2) == 0 { ["x", "y"] } else { ["y", "x"] };
        let mut body = String::new();
        for a in rng.order(n) {
            body.push_str(&format!("aggregate {} {{\n  key id: string(8)\n", agg(a)));
            for (i, f) in rng.order(2).into_iter().enumerate() {
                let (to, rule) = self.fields[a][f];
                body.push_str(&format!("  {} {}: ref {} on delete {} optional\n", i + 1, fname[f], agg(to), RULES[rule]));
            }
            body.push_str("}\n");
        }
        let types: Vec<String> = (0..n).map(|a| format!("{}/{{id}}", agg(a))).collect();
        let t = T::with_schema(case, &schema(&body, &types.iter().map(String::as_str).collect::<Vec<_>>()));
        let mut answers = vec![];
        for (set, d) in self.sets.iter().enumerate() {
            for u in 0..nodes {
                put(&t, &path(set, u), json!({}));
            }
            let want = |u: usize| -> Value {
                let fields: serde_json::Map<String, Value> =
                    (0..2).filter_map(|f| d.values[u][f].map(|v| (fname[f].to_string(), json!(format!("s{set}r{}", keys[v]))))).collect();
                Value::Object(fields)
            };
            for (u, values) in d.values.iter().enumerate() {
                if values.iter().any(Option::is_some) {
                    t.ok("PATCH", &format!("/v1/aggregates/{}", path(set, u)), json!({"fields": want(u)}));
                }
            }
            answers.push(match t.run("DELETE", &format!("/v1/aggregates/{}", path(set, d.victim)), Value::Null) {
                Ok(_) => Some((0..nodes).filter(|&u| !exists(&t, &path(set, u))).collect()),
                Err(e) => {
                    assert_eq!(e.status, 409, "{case}: {}", e.detail);
                    for u in 0..nodes {
                        let got = t.ok("GET", &format!("/v1/aggregates/{}", path(set, u)), Value::Null);
                        for (f, v) in want(u).as_object().unwrap() {
                            assert_eq!(&got["fields"][f], v, "{case}: a refused delete changed {}", path(set, u));
                        }
                    }
                    None
                }
            });
        }
        drop(t);
        let _ = std::fs::remove_dir_all(std::env::temp_dir().join(format!("oliviadb-server-native-txn-{case}-{}", std::process::id())));
        answers
    }
}

#[test]
fn random_graphs_answer_as_the_model_under_every_naming() {
    let mut rng = Rng(20260722);
    let (mut refused, mut cascaded, mut wrong) = (0, 0, vec![]);
    for g in 0..18 {
        let graph = Graph::random(&mut rng);
        let model: Vec<_> = graph.sets.iter().map(|d| graph.model(d)).collect();
        refused += model.iter().filter(|m| m.is_none()).count();
        cascaded += model.iter().filter(|m| m.as_ref().is_some_and(|m| m.len() > 1)).count();
        for p in 0..3 {
            let got = graph.run(&mut rng, &format!("rnd-{g}-{p}"));
            for (set, (got, model)) in got.iter().zip(&model).enumerate() {
                if got != model {
                    wrong.push(format!("graph {g} naming {p} set {set}: {got:?}, model {model:?}"));
                }
            }
        }
    }
    assert!(refused > 20 && cascaded > 20, "the graphs are too tame: {refused} refused, {cascaded} cascaded");
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}
