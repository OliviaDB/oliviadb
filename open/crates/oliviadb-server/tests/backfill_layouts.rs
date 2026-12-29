// SPDX-License-Identifier: Apache-2.0
//! spec/schema.md 4.5, "Allowed with a backfill": a field is added `optional` and later made
//! required with a `backfill`. A record without a stored value for the field reads the backfill
//! in every reader, be it written while the field was optional or before the field existed. The
//! expected values are the schemas' own texts and what the requests of the test stored.
mod common;
use common::T;
use oliviadb_server::sql::{NativeProvider, SqlUser};
use oliviadb_sql::data::Provider;
use oliviadb_sql::exec::{Limits, Session};
use oliviadb_sql::wire::Verifier;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

fn schema(version: u32, body: &str, indexes: &str, rules: &str) -> String {
    format!(
        "schema shop version {version}\naggregate Customer {{\n  key id: string(8)\n  1 name: string(20)\n{body}}}\n{indexes}\
         profile app for service \"svc\" {{\n  consistency strong, as_of allowed\n  get Customer/{{id}}\n  list Customer scan\n  insert Customer\n  update Customer/{{id}}\n  watch Customer/*\n{rules}}}\n\
         profile narrow for service \"narrow\" {{\n  list Customer fields({listed}) limit 100\n}}\n",
        listed = if body.contains("(credit)") {
            "credit"
        } else if body.contains("(n)") {
            "n"
        } else {
            "name"
        }
    )
}

const GRADE: &str = "index by_grade on Customer(grade)\n";
const CREDIT: &str = "index by_credit on Customer(credit)\n";
const LISTED: &str = "  listing index include (credit)\n";

fn v1() -> String {
    schema(1, "", "", "")
}
fn v2() -> String {
    schema(2, "  2 grade: string(8) optional\n  3 credit: int32 optional\n", GRADE, "  lookup by_grade -> Customer\n")
}
fn v3(grade: &str, credit: &str, rules: &str) -> String {
    let body = format!("  2 grade: string(8) backfill \"{grade}\"\n  3 credit: int32 backfill \"{credit}\"\n{LISTED}");
    schema(3, &body, &format!("{GRADE}{CREDIT}"), &format!("  lookup by_grade -> Customer\n  lookup by_credit -> Customer\n{rules}"))
}

fn settle(t: &T) {
    let n = t.app.native.as_ref().unwrap();
    for _ in 0..50 {
        if n.maintain().unwrap().index_ops == 0 {
            return;
        }
    }
    panic!("maintenance does not come to rest");
}

fn open(d: &Path, schema: &str) -> T {
    let t = T::open(d, schema, "master-9");
    settle(&t);
    t
}

fn insert(t: &T, id: &str, fields: Value) {
    t.ok("POST", &format!("/v1/aggregates/Customer/{id}"), json!({ "fields": fields }));
}

fn patch(t: &T, id: &str, fields: Value) {
    t.ok("PATCH", &format!("/v1/aggregates/Customer/{id}"), json!({ "fields": fields }));
}

fn fields(t: &T, id: &str) -> Value {
    t.ok("GET", &format!("/v1/aggregates/Customer/{id}"), Value::Null)["fields"].clone()
}

fn listed(t: &T, query: &str) -> BTreeMap<String, Value> {
    let v = t.ok("GET", &format!("/v1/aggregates/Customer?limit=100{query}"), Value::Null);
    v["nodes"].as_array().unwrap().iter().map(|n| (n["key"]["id"].as_str().unwrap().to_string(), n["fields"].clone())).collect()
}

/// The listing of a caller who sees the field of the listing index only: read from its entries.
fn covered(t: &mut T) -> BTreeMap<String, Value> {
    t.caller.identity.principal = "narrow".into();
    let all = listed(t, "");
    t.caller.identity.principal = "svc".into();
    all
}

fn found(t: &T, index: &str, key: &str) -> Vec<String> {
    let v = t.ok("GET", &format!("/v1/lookup/{index}?key={key}"), Value::Null);
    let mut ids: Vec<String> =
        v["results"].as_array().unwrap().iter().map(|r| r["record"].as_str().unwrap().trim_start_matches("Customer/").to_string()).collect();
    ids.sort();
    ids
}

/// What SQL answers over the server's native aggregates.
fn sql(t: T, queries: &[&str]) -> Vec<Vec<Vec<Option<String>>>> {
    let user = SqlUser {
        verifier: Verifier::from_password("change-me", b"0123456789abcdef", 4096),
        tenant: "t".into(),
        principal: "svc".into(),
        attrs: Default::default(),
        limits: Limits { scan_rows: None, timeout_ms: Some(10_000) },
        profile: true,
    };
    let p = NativeProvider { app: Arc::new(t.app), users: [("u".to_string(), user)].into_iter().collect() };
    queries
        .iter()
        .map(|q| {
            let (limits, (tables, data)) = (p.user("u").unwrap().1, p.open("u", [0; 32], None).unwrap());
            let mut session = Session::with_data(tables, data, limits);
            oliviadb_sql::server::text_rows(&session.query(q).unwrap_or_else(|e| panic!("{q}: {e}")))
        })
        .collect()
}

/// OLD* written before the fields existed, PATCHED too and written again while they were optional,
/// MID and MIDVAL written while they were optional, MIDVAL with values that are the empty ones.
fn stored(d: &Path) {
    let t = open(d, &v1());
    for id in ["OLD1", "OLD2", "OLD3", "PATCHED"] {
        insert(&t, id, json!({"name": "old"}));
    }
    drop(t);
    let t = open(d, &v2());
    insert(&t, "MID", json!({"name": "mid"}));
    insert(&t, "MIDVAL", json!({"name": "mid", "grade": "", "credit": 0}));
    patch(&t, "PATCHED", json!({"name": "again"}));
    assert_eq!(fields(&t, "OLD1"), json!({"name": "old", "grade": null, "credit": null}));
}

const FILLED: [&str; 5] = ["MID", "OLD1", "OLD2", "OLD3", "PATCHED"];

#[test]
fn every_reader_gives_the_backfill_to_a_record_older_than_the_field() {
    let d = tempfile::tempdir().unwrap();
    stored(d.path());
    let mut t = open(d.path(), &v3("std", "7", ""));
    let list = listed(&t, "");
    for id in FILLED {
        let f = fields(&t, id);
        assert_eq!((&f["grade"], &f["credit"]), (&json!("std"), &json!(7)), "{id}");
        assert_eq!(list[id], f, "{id} in the listing");
    }
    assert_eq!((&list["MIDVAL"]["grade"], &list["MIDVAL"]["credit"]), (&json!(""), &json!(0)));
    // The index that was there before the change, and the one that came with it.
    assert_eq!((found(&t, "by_grade", "std"), found(&t, "by_grade", "")), (FILLED.map(String::from).to_vec(), vec!["MIDVAL".to_string()]));
    assert_eq!((found(&t, "by_credit", "7"), found(&t, "by_credit", "0")), (FILLED.map(String::from).to_vec(), vec!["MIDVAL".to_string()]));
    assert_eq!(listed(&t, "&where={\"credit\":7}").into_keys().collect::<Vec<_>>(), FILLED);
    assert_eq!(covered(&mut t)["OLD1"]["credit"], 7, "the listing index");
    t.txn(json!([{"op": "check", "path": "Customer/OLD1", "where": {"credit": 7, "grade": "std"}}])).unwrap();
    let rows = sql(
        t,
        &[
            "select id from customer where grade = 'std' order by id",
            "select id from customer where credit = 7 order by id",
            "select id, grade, credit from customer where id = 'OLD1'",
            "select sum(credit) from customer",
        ],
    );
    let ids: Vec<Vec<Option<String>>> = FILLED.iter().map(|i| vec![Some(i.to_string())]).collect();
    assert_eq!((&rows[0], &rows[1]), (&ids, &ids));
    assert_eq!(rows[2], [[Some("OLD1".into()), Some("std".into()), Some("7".into())]]);
    assert_eq!(rows[3], [[Some("35".into())]]);
}

#[test]
fn a_change_of_an_older_record_stores_the_backfill() {
    let d = tempfile::tempdir().unwrap();
    stored(d.path());
    let t = open(d.path(), &v3("std", "7", ""));
    patch(&t, "OLD1", json!({"name": "new"}));
    t.txn(json!([{"op": "update", "path": "Customer/OLD2", "add": {"credit": 1}}])).unwrap();
    for _ in 0..2 {
        assert_eq!(fields(&t, "OLD1"), json!({"name": "new", "grade": "std", "credit": 7}));
        assert_eq!(fields(&t, "OLD2"), json!({"name": "old", "grade": "std", "credit": 8}));
        assert_eq!((found(&t, "by_credit", "8"), found(&t, "by_credit", "0")), (vec!["OLD2".to_string()], vec!["MIDVAL".to_string()]));
        settle(&t);
    }
    drop(t);
    // Another backfill is read by the records that still have no value, in the indexes too.
    let mut t = open(d.path(), &v3("other", "9", "").replace("version 3", "version 4"));
    assert_eq!(fields(&t, "OLD1"), json!({"name": "new", "grade": "std", "credit": 7}));
    assert_eq!(listed(&t, "")["OLD1"], fields(&t, "OLD1"));
    assert_eq!(covered(&mut t)["OLD1"]["credit"], 7, "the listing index");
    for (index, key, want) in
        [("by_grade", "std", vec!["OLD1", "OLD2"]), ("by_grade", "other", vec!["MID", "OLD3", "PATCHED"]), ("by_credit", "9", vec!["MID", "OLD3", "PATCHED"])]
    {
        assert_eq!(found(&t, index, key), want, "{index} {key}");
    }
}

#[test]
fn a_mask_and_a_rule_see_the_backfill_of_an_older_record() {
    let d = tempfile::tempdir().unwrap();
    stored(d.path());
    let t = open(d.path(), &v3("standard", "7", "  mask Customer.grade partial(2)\n  rows Customer where credit = \"7\"\n"));
    assert_eq!(fields(&t, "OLD1")["grade"], fields(&t, "MID")["grade"]);
    assert_eq!(fields(&t, "OLD1")["grade"], "******rd");
    assert_eq!(listed(&t, "").into_keys().collect::<Vec<_>>(), FILLED);
}

#[test]
fn a_renamed_field_keeps_its_backfill_by_number() {
    let d = tempfile::tempdir().unwrap();
    stored(d.path());
    let next = v3("std", "7", "").replace("2 grade: string(8)", "2 level: string(8) renamed from grade").replace("Customer(grade)", "Customer(level)");
    let t = open(d.path(), &next);
    for id in FILLED {
        assert_eq!(fields(&t, id)["level"], "std", "{id}");
    }
    assert_eq!(fields(&t, "MIDVAL")["level"], "");
    assert_eq!(found(&t, "by_grade", "std"), FILLED);
}

/// Two records that both read the backfill have one value: a `unique` index refuses the schema.
#[test]
fn a_unique_index_is_checked_with_the_backfill() {
    let d = tempfile::tempdir().unwrap();
    let unique = |s: String| s.replace("index by_grade on Customer(grade)", "index by_grade on Customer(grade) unique");
    drop(open(d.path(), &v1()));
    let t = open(d.path(), &unique(v2()));
    insert(&t, "A", json!({"name": "a"}));
    insert(&t, "B", json!({"name": "b"}));
    drop(t);
    let e = T::try_open(d.path(), &unique(v3("std", "7", ""))).err().expect("two records with one value");
    assert!(e.contains("by_grade") && e.contains("Customer/A") && e.contains("Customer/B"), "{e}");
    let t = open(d.path(), &unique(v2()));
    patch(&t, "B", json!({"grade": "own"}));
    drop(t);
    let t = open(d.path(), &unique(v3("std", "7", "")));
    let e = t.run("POST", "/v1/aggregates/Customer/C", json!({"fields": {"name": "c", "grade": "std", "credit": 1}})).unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
}

/// Writes go on while the indexes are built again; what they hold in the end is what the
/// records say.
#[test]
fn an_index_built_again_beside_writers_is_complete() {
    let d = tempfile::tempdir().unwrap();
    let t = open(d.path(), &v1());
    for i in 0..600 {
        insert(&t, &format!("O{i:04}"), json!({"name": "old"}));
    }
    drop(t);
    let t = open(d.path(), &v2());
    for i in 0..300 {
        insert(&t, &format!("M{i:04}"), json!({"name": "mid"}));
    }
    drop(t);
    let t = T::open(d.path(), &v3("std", "7", ""), "master-9");
    assert_eq!(t.run("GET", "/v1/lookup/by_grade?key=std", Value::Null).unwrap_err().kind, "index-building");
    let done = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|s| {
        for w in 0..3 {
            let (t, done) = (&t, &done);
            s.spawn(move || {
                for i in 0..200 {
                    let id = format!("{}{:04}", if i % 3 == 0 { "M" } else { "O" }, (i * 7 + w * 97) % 300);
                    let op = match i % 4 {
                        0 => json!([{"op": "update", "path": format!("Customer/{id}"), "fields": {"name": "touched"}}]),
                        1 => json!([{"op": "update", "path": format!("Customer/{id}"), "fields": {"grade": format!("g{w}")}}]),
                        2 => json!([{"op": "update", "path": format!("Customer/{id}"), "add": {"credit": 1}}]),
                        _ => json!([{"op": "insert", "path": format!("Customer/N{w}{i:04}"), "fields": {"name": "n", "grade": "std", "credit": 7}}]),
                    };
                    loop {
                        match t.txn(op.clone()) {
                            Ok(_) => break,
                            Err(e) if e.retryable || e.status == 409 => std::thread::yield_now(),
                            Err(e) => panic!("{op}: {} {}", e.status, e.detail),
                        }
                    }
                }
                done.store(true, std::sync::atomic::Ordering::Release);
            });
        }
        while !done.load(std::sync::atomic::Ordering::Acquire) {
            t.app.native.as_ref().unwrap().maintain().unwrap();
        }
    });
    settle(&t);
    assert!(t.app.native.as_ref().unwrap().check_listings().unwrap().values().all(|n| *n == 0));
    drop(t);
    let t = open(d.path(), &v3("std", "7", ""));
    let rows = sql(t, &["select id, grade, credit from customer order by id"]).remove(0);
    let t = open(d.path(), &v3("std", "7", ""));
    let mut by: BTreeMap<(&str, String), Vec<String>> = BTreeMap::new();
    for r in &rows {
        let [id, grade, credit] = [0, 1, 2].map(|i| r[i].clone().unwrap());
        by.entry(("by_grade", grade)).or_default().push(id.clone());
        by.entry(("by_credit", credit)).or_default().push(id);
    }
    assert!(rows.len() == 1050 && by.len() > 4, "{} rows, {} values", rows.len(), by.len());
    for ((index, key), want) in by {
        let (mut got, mut after) = (vec![], String::new());
        loop {
            let v = t.ok("GET", &format!("/v1/lookup/{index}?key={key}&limit=100{after}"), Value::Null);
            got.extend(v["results"].as_array().unwrap().iter().map(|r| r["record"].as_str().unwrap().trim_start_matches("Customer/").to_string()));
            match v["next"].as_str() {
                Some(n) => after = format!("&after={n}"),
                None => break,
            }
        }
        got.sort();
        assert_eq!(got, want, "{index} {key}");
    }
}

const UNTIL: &str = "  expires at until\n";
/// 2026-01-01T00:00:00Z.
const NOW: i64 = 1_767_225_600_000_000;

fn expiring(version: u32, field: &str) -> String {
    schema(version, &format!("  2 until: timestamp{field}\n{UNTIL}"), "", "")
}

fn swept(d: &Path, schema: &str) -> T {
    let t = open(d, schema);
    let n = t.app.native.as_ref().unwrap();
    n.set_expiry_clock_us(NOW);
    for _ in 0..3 {
        n.sweep_expired().unwrap();
    }
    t
}

/// spec/schema.md 4.12: a node expires at the value of its field, and one without a value does not.
/// For a record without a stored value that is the backfill.
#[test]
fn a_record_without_a_stored_value_expires_at_the_backfill() {
    let d = tempfile::tempdir().unwrap();
    insert(&open(d.path(), &v1()), "OLD", json!({"name": "old"}));
    let t = swept(d.path(), &expiring(2, " optional"));
    insert(&t, "MID", json!({"name": "mid"}));
    insert(&t, "PAST", json!({"name": "past", "until": "2025-12-31T23:59:59Z"}));
    drop(t);
    let t = swept(d.path(), &expiring(3, " backfill \"2099-01-01T00:00:00Z\""));
    assert_eq!(listed(&t, "").into_keys().collect::<Vec<_>>(), ["MID", "OLD"]);
    assert_eq!(fields(&t, "OLD")["until"], "2099-01-01T00:00:00.000000Z");
    patch(&t, "OLD", json!({"name": "changed"}));
    drop(t);
    // A backfill that has passed: the record that still reads it goes, as an expiry.
    let t = swept(d.path(), &expiring(4, " backfill \"2025-06-01T00:00:00Z\""));
    assert_eq!(listed(&t, "").into_keys().collect::<Vec<_>>(), ["OLD"]);
    let all = t.app.native.as_ref().unwrap().changes(&t.app, &t.caller, &["Customer/*".to_string()], "start", 100).unwrap().0;
    let gone: Vec<_> = all.iter().filter(|c| c["op"] == "delete").map(|c| (c["path"].as_str().unwrap(), &c["expired"])).collect();
    assert_eq!(gone, [("Customer/PAST", &json!(true)), ("Customer/MID", &json!(true))]);
}

/// 1970-01-01T00:00:00Z is what a record older than a required timestamp reads, and what a change
/// of another field then stores: it says that there is no value, so it expires nothing.
#[test]
fn the_empty_timestamp_expires_nothing() {
    for rule in [UNTIL, "  expires 15min after until\n"] {
        let d = tempfile::tempdir().unwrap();
        let t = open(d.path(), &v1());
        insert(&t, "OLD", json!({"name": "old"}));
        insert(&t, "TOUCHED", json!({"name": "old"}));
        drop(t);
        let next = expiring(2, "").replace(UNTIL, rule);
        let t = swept(d.path(), &next);
        patch(&t, "TOUCHED", json!({"name": "new"}));
        insert(&t, "SET", json!({"name": "x", "until": "1970-01-01T00:00:00.000001Z"}));
        drop(t);
        let t = swept(d.path(), &next);
        assert_eq!(listed(&t, "").into_keys().collect::<Vec<_>>(), ["OLD", "TOUCHED"], "{rule}");
    }
}

/// The fields of the random runs: name, type, the values used, the type's empty value.
const KINDS: [(&str, &str, [&str; 4]); 3] = [
    ("s", "string(8)", ["", "a", "std", "new"]),
    ("n", "int32", ["0", "1", "7", "9"]),
    ("d", "date", ["1970-01-01", "2020-02-29", "2026-01-01", "2099-12-31"]),
];

#[derive(Clone, PartialEq, Debug)]
enum Decl {
    Absent,
    Optional,
    /// Required with the type's empty value for older records.
    Plain,
    Backfill(usize),
}

fn seen(kind: usize, v: usize) -> Value {
    let text = KINDS[kind].2[v];
    if kind == 1 { json!(text.parse::<i64>().unwrap()) } else { json!(text) }
}

/// Schemas and writes in random order against a model: a record holds for each field a value or
/// none, a write under a schema stores what the record then reads, and a field without a value
/// reads null, the backfill or the type's empty value as the schema of the moment says.
#[test]
fn random_orders_of_optional_required_and_other_backfills() {
    for seed in 0..6u64 {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut rnd = |n: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 11) as usize % n
        };
        let d = tempfile::tempdir().unwrap();
        let mut decl = [Decl::Absent, Decl::Absent, Decl::Absent];
        let mut indexed = [false; 3];
        let mut listing = false;
        let mut model: BTreeMap<String, [Option<usize>; 3]> = BTreeMap::new();
        let mut log = vec![];
        for version in 1..=7u32 {
            if version > 1 {
                for (f, now) in decl.iter_mut().enumerate() {
                    *now = match (&*now, rnd(3)) {
                        (Decl::Absent, 0) => Decl::Optional,
                        (Decl::Absent, 1) if rnd(4) == 0 => Decl::Plain,
                        (Decl::Optional, 0 | 1) | (Decl::Backfill(_), 0) => Decl::Backfill(rnd(4)),
                        (Decl::Backfill(_) | Decl::Plain, 1) if rnd(2) == 0 => Decl::Optional,
                        (same, _) => same.clone(),
                    };
                    indexed[f] |= *now != Decl::Absent && rnd(2) == 0;
                }
                listing = matches!(decl[1], Decl::Plain | Decl::Backfill(_)) && rnd(2) == 0;
            }
            let (mut body, mut ix, mut rules) = (String::new(), String::new(), String::new());
            for (f, (name, ty, values)) in KINDS.iter().enumerate() {
                let how = match &decl[f] {
                    Decl::Absent => continue,
                    Decl::Optional => " optional".to_string(),
                    Decl::Plain => String::new(),
                    Decl::Backfill(b) => format!(" backfill \"{}\"", values[*b]),
                };
                body += &format!("  {} {name}: {ty}{how}\n", f + 2);
                if indexed[f] {
                    ix += &format!("index by_{name} on Customer({name})\n");
                    rules += &format!("  lookup by_{name} -> Customer\n");
                }
            }
            if listing {
                body += "  listing index include (n)\n";
            }
            log.push(format!("{body}{ix}"));
            let text = schema(version, &body, &ix, &rules);
            let mut t = T::try_open(d.path(), &text).unwrap_or_else(|e| panic!("seed {seed}: {e}\n{}", log.join("--\n")));
            settle(&t);
            let read = |f: usize, v: Option<usize>| match (&decl[f], v) {
                (Decl::Absent, _) => None,
                (Decl::Optional, None) => Some(Value::Null),
                (Decl::Plain, None) => Some(seen(f, 0)),
                (Decl::Backfill(b), None) => Some(seen(f, *b)),
                (_, Some(v)) => Some(seen(f, v)),
            };
            let holds = |f: usize, v: Option<usize>| match (&decl[f], v) {
                (_, Some(v)) => Some(v),
                (Decl::Plain, None) => Some(0),
                (Decl::Backfill(b), None) => Some(*b),
                _ => None,
            };
            let check = |t: &mut T, model: &BTreeMap<String, [Option<usize>; 3]>, when: &str| {
                let at = || format!("seed {seed}, version {version}, {when}\n{}", log.join("--\n"));
                let list = listed(t, "");
                assert_eq!(list.len(), model.len(), "{}", at());
                for (id, stored) in model {
                    let one = fields(t, id);
                    assert_eq!(list[id], one, "{id}: {}", at());
                    for (f, (name, ..)) in KINDS.iter().enumerate() {
                        assert_eq!(one.get(*name), read(f, stored[f]).as_ref(), "{id}.{name}: {}", at());
                    }
                }
                if listing {
                    for (id, v) in covered(t) {
                        assert_eq!(Some(&v["n"]), read(1, model[&id][1]).as_ref(), "{id} in the listing index: {}", at());
                    }
                }
                for (f, (name, _, values)) in KINDS.iter().enumerate().filter(|(f, _)| indexed[*f]) {
                    for (v, key) in values.iter().enumerate() {
                        let want: Vec<&String> = model.iter().filter(|(_, s)| read(f, s[f]) == Some(seen(f, v))).map(|(id, _)| id).collect();
                        assert_eq!(found(t, &format!("by_{name}"), key).iter().collect::<Vec<_>>(), want, "by_{name} {key:?}: {}", at());
                    }
                }
            };
            check(&mut t, &model, "opened");
            for i in 0..6 {
                let mut set = serde_json::Map::new();
                let ids: Vec<String> = model.keys().cloned().collect();
                let new = ids.is_empty() || rnd(2) == 0;
                let id = if new { format!("R{version}{i}") } else { ids[rnd(ids.len())].clone() };
                let before = model.get(&id).cloned().unwrap_or_default();
                let mut after = [0, 1, 2].map(|f| if new { None } else { holds(f, before[f]) });
                for f in 0..3 {
                    let required = matches!(decl[f], Decl::Plain | Decl::Backfill(_));
                    if decl[f] == Decl::Absent || !(new && required || rnd(3) == 0) {
                        continue;
                    }
                    let v = if !required && rnd(3) == 0 { None } else { Some(rnd(4)) };
                    set.insert(KINDS[f].0.into(), v.map_or(Value::Null, |v| seen(f, v)));
                    after[f] = v;
                }
                set.insert("name".into(), json!(format!("w{version}{i}")));
                if new {
                    insert(&t, &id, Value::Object(set));
                } else {
                    patch(&t, &id, Value::Object(set));
                }
                model.insert(id, after);
            }
            settle(&t);
            check(&mut t, &model, "written");
        }
    }
}
