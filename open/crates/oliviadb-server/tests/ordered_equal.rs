// SPDX-License-Identifier: Apache-2.0
//! spec/schema.md 3, 4.5 (OliviaDB/oliviadb#887): an index built over stored data holds exactly
//! the entries that writers keep for one declared before the data. The same writes run on two
//! stores, one of each kind, some of them while the build runs; the index keys and their values
//! are compared byte for byte.
mod common;
use common::T;
use oliviadb_server::native::build::BUILD_HOOK;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const BASE: &str = r#"schema shop version 1
aggregate Customer {
 key id: string(6)
 1 name: string(20)
 2 email: string(30) optional
 3 tier: string(2)
 4 until: timestamp optional
 5 code: string(8) optional
 expires at until
 child Account [iban: string(8)] unique {
  1 bic: string(8)
 }
}
aggregate Order {
 key no: string(6)
 1 by: ref Customer on delete keep optional
}
profile p for service "svc" {
 get Customer/{id}
 insert Customer
 update Customer/{id}
 delete Customer/{id}
 get Customer/{id}/Account/{iban}
 insert Customer/{id}/Account
 update Customer/{id}/Account/{iban}
 delete Customer/{id}/Account/{iban}
 get Order/{no}
 insert Order
 update Order/{no}
 delete Order/{no}
}
"#;

const INDEXES: &str = r#"index cust_name on Customer(name)
index cust_lower on Customer(lower(email))
index cust_gold on Customer(email) where tier = "G"
index cust_code on Customer(code) unique
index cust_later on Customer(name, tier) async
index order_by on Order(by)
index acct_bic on Customer/Account(bic)
"#;

fn indexed() -> String {
    BASE.replace("version 1", "version 2").replace("profile p", &format!("{INDEXES}profile p"))
}

const PAST: &str = "2000-01-01T00:00:00Z";
const FAR: &str = "2999-01-01T00:00:00Z";
/// More than one page of a build.
const CUSTOMERS: usize = 700;

fn id(i: usize) -> String {
    format!("c{i:04}")
}

/// The customer order `i` refers to: an odd one (no code) that is not expired.
fn referred(i: usize) -> String {
    id((3..).step_by(2).filter(|c: &usize| !c.is_multiple_of(11)).nth(i).unwrap())
}

fn customer(i: usize) -> Value {
    let mut f = json!({"name": format!("name{}", i % 7), "tier": if i.is_multiple_of(3) { "G" } else { "S" }});
    if !i.is_multiple_of(5) {
        f["email"] = json!(format!("U{i}@X.org"));
    }
    if i.is_multiple_of(2) {
        f["code"] = json!(format!("k{i}"));
    }
    // Expired, live for long, and no expiry.
    match i % 11 {
        0 => f["until"] = json!(PAST),
        1 => f["until"] = json!(FAR),
        _ => {}
    }
    f
}

fn post(t: &T, path: &str, fields: Value) {
    t.ok("POST", &format!("/v1/aggregates/{path}"), json!({ "fields": fields }));
}

fn load(t: &T) {
    for i in 0..CUSTOMERS {
        post(t, &format!("Customer/{}", id(i)), customer(i));
        if i.is_multiple_of(4) && !i.is_multiple_of(11) {
            post(t, &format!("Customer/{}/Account/DE{i}", id(i)), json!({"bic": format!("b{}", i % 3)}));
        }
    }
    for i in 0..40 {
        // The referred customers have no code: a node with a unique value is not renamed
        // while that index is built.
        post(t, &format!("Order/o{i}"), json!({"by": referred(i)}));
    }
}

/// The writes of one step: updates, deletes, inserts, an expiry that passes, a rename with its
/// referrers, on nodes early and late in the key order.
fn step(t: &T, n: usize, rename: bool) {
    let at = |base: usize| {
        // An odd node that is not expired: no code, and it may be changed.
        let mut i = base + n * 22;
        while i.is_multiple_of(2) || i.is_multiple_of(11) {
            i += 1;
        }
        i
    };
    for base in [5, CUSTOMERS - 150] {
        let i = at(base);
        t.txn(json!([{"op": "update", "path": format!("Customer/{}", id(i)), "fields": {"name": "moved", "email": "New@X.org", "tier": "G"}}])).unwrap();
        t.txn(json!([{"op": "delete", "path": format!("Customer/{}", id(i + 24))}])).unwrap();
        post(t, &format!("Customer/n{n}{base:04}"), json!({"name": "new", "tier": "G", "email": "n@x.org"}));
        post(t, &format!("Customer/{}/Account/NL{n}", id(i)), json!({"bic": "b9"}));
    }
    if !rename {
        return;
    }
    let from = referred(n * 3);
    t.txn(json!([{"op": "move", "path": format!("Customer/{from}"), "to": format!("Customer/r{n:04}"), "rewrite_refs": true}])).unwrap();
}

/// Every index entry and reference entry, as stored.
fn entries(t: &T) -> Vec<(Vec<u8>, Vec<u8>)> {
    t.app.core.memory().state.native_read(|db, at| {
        let mut out = vec![];
        let mut it = db.iter(at);
        it.seek(b"x").unwrap();
        while it.valid() && it.key().starts_with(b"x") {
            // `x\0...` are the marks and positions of the indexes, not entries.
            if it.key().get(1) != Some(&0) {
                out.push((it.key().to_vec(), it.value().to_vec()));
            }
            it.next().unwrap();
        }
        out
    })
}

fn settle(t: &T) {
    let n = t.app.native.as_ref().unwrap();
    for _ in 0..20 {
        let r = n.maintain().unwrap();
        if r.index_ops == 0 {
            return;
        }
    }
    panic!("maintenance does not come to rest");
}

const STEPS: usize = 4;

#[test]
fn a_built_index_equals_a_maintained_one() {
    // A rename rewrites the references to the node.
    equal(|s| s, true);
}

/// Values sealed under the data subject's key (such a node is not moved).
#[test]
fn a_built_index_equals_a_maintained_one_over_sealed_values() {
    equal(|s| s.replace(" key id: string(6)\n", " key id: string(6)\n subject id\n"), false);
}

/// The two tests share the build's one hook.
static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn equal(vary: fn(String) -> String, rename: bool) {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let (base, indexed) = (vary(BASE.to_string()), vary(indexed()));
    // Declared before the writes.
    let a_dir = tempfile::tempdir().unwrap();
    let a = T::try_open(a_dir.path(), &indexed).unwrap();
    load(&a);
    for n in 0..STEPS {
        step(&a, n, rename);
    }
    settle(&a);

    // Declared after them; the steps run between the pages of the build.
    let b_dir = tempfile::tempdir().unwrap();
    let b = T::try_open(b_dir.path(), &base).unwrap();
    load(&b);
    drop(b);
    let b = Arc::new(T::try_open(b_dir.path(), &indexed).unwrap());
    let done = Arc::new(AtomicUsize::new(0));
    // The first step before the build starts.
    step(&b, 0, rename);
    done.store(1, Ordering::SeqCst);
    fn arm(b: Arc<T>, done: Arc<AtomicUsize>, rename: bool) {
        *BUILD_HOOK.lock().unwrap() = Some(Box::new(move || {
            let n = done.fetch_add(1, Ordering::SeqCst);
            if n < STEPS {
                step(&b, n, rename);
                arm(b.clone(), done.clone(), rename);
            }
        }));
    }
    arm(b.clone(), done.clone(), rename);
    settle(&b);
    BUILD_HOOK.lock().unwrap().take();
    assert!(done.load(Ordering::SeqCst) >= STEPS, "the writes did not run during the build");

    let (a, b) = (entries(&a), entries(&b));
    let text = |e: &(Vec<u8>, Vec<u8>)| format!("{} -> {}", String::from_utf8_lossy(&e.0).escape_debug(), String::from_utf8_lossy(&e.1).escape_debug());
    let only = |x: &[(Vec<u8>, Vec<u8>)], y: &[(Vec<u8>, Vec<u8>)]| x.iter().filter(|e| !y.contains(e)).take(10).map(text).collect::<Vec<_>>();
    assert!(a == b, "entries differ\nonly maintained: {:#?}\nonly built: {:#?}", only(&a, &b), only(&b, &a));
    for ix in ["cust_name", "cust_lower", "cust_gold", "cust_code", "cust_later", "order_by", "acct_bic"] {
        let name = format!("\u{2}{ix}\0");
        assert!(a.iter().any(|(k, _)| k.windows(name.len()).any(|w| w == name.as_bytes())), "no entry of {ix}");
    }
}

/// A reference that goes by a unique index over stored data: until the index holds the stored
/// values, an absent one is not reported as missing.
#[test]
fn a_reference_by_an_index_being_built_waits() {
    let old = r#"schema bank version 1
aggregate Part {
 key no: string(4)
 1 sku: string(8)
}
aggregate Item {
 key no: string(4)
 1 n: int32
}
profile p for service "svc" {
 insert Part
 get Part/{no}
 insert Item
 get Item/{no}
}
"#;
    let new = old
        .replace("version 1", "version 2")
        .replace(" 1 n: int32", " 1 n: int32\n 2 part: ref Part by part_sku optional")
        .replace("profile p", "index part_sku on Part(sku) unique\nprofile p");
    let d = tempfile::tempdir().unwrap();
    let t = T::try_open(d.path(), old).unwrap();
    post(&t, "Part/p1", json!({"sku": "s1"}));
    drop(t);
    let t = T::try_open(d.path(), &new).unwrap();
    let body = json!({"fields": {"n": 1, "part": "s1"}});
    let e = t.run("POST", "/v1/aggregates/Item/a", body.clone()).unwrap_err();
    assert_eq!((e.status, e.kind, e.retryable), (503, "index-building", true), "{}", e.detail);
    settle(&t);
    t.ok("POST", "/v1/aggregates/Item/a", body);
}
