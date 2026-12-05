// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Listing indexes (spec/schema.md 4.8): a listing read from a type's listing index answers
//! exactly what the listing over the nodes answers (the same nodes, order, version, fields,
//! masks and row rules), on random histories of inserts, updates and deletes, for profiles the
//! index serves and one it cannot (a field outside `include`). The index is built online from
//! nodes written before it was declared, and nothing a profile does not show leaves through it.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{AuthConfig, Caller};
use oliviadb_server::native::{self, Reply};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

const BASE: &str = r#"schema li version 1
aggregate Cust {
  key id: string(6)
  1 name: string(10)
  2 branch: string(4)
  3 note: string(20)
  child Acct [n: int16] unique {
    1 bal: int32
    2 memo: string(8)
  }
  child Item [i: int16] unique { 1 x: int16 }
}
profile full for service "svc" {
  get Cust/{id}/**
  list Cust limit 100
  list Cust/{id}/Acct
  list Cust/{id}/Item
  insert Cust
  insert Cust/{id}/Acct
  insert Cust/{id}/Item
  update Cust/{id}
  update Cust/{id}/Acct/{n}
  delete Cust/{id}
  delete Cust/{id}/Acct/{n}
}
profile narrow for service "nar" {
  rows Cust where branch = $user.b
  mask Cust.name partial(2)
  list Cust limit 100 fields(name, branch)
  list Cust/{id}/Acct fields(bal)
}
profile wide for service "wide" {
  list Cust limit 100
}
"#;

fn with_index(src: &str) -> String {
    src.replace("  3 note: string(20)\n", "  3 note: string(20)\n  listing index include (name, branch)\n")
        .replace("    2 memo: string(8)\n", "    2 memo: string(8)\n    listing index include (bal)\n")
        .replace("{ 1 x: int16 }", "{ 1 x: int16 listing index }")
}

fn app(dir: &Path, schema: &str) -> App {
    let mem = Arc::new(Memory::open(Config::new(dir, oliviadb_testkit::key("master-6"))).unwrap());
    App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap()
}

fn caller(principal: &str) -> Caller {
    Caller {
        key_id: None,
        identity: Identity { tenant: "t".into(), principal: principal.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs: [("b".to_string(), "B1".to_string())].into_iter().collect::<HashMap<_, _>>(),
        method: "api-key",
    }
}

fn call(app: &App, who: &Caller, m: &str, p: &str, body: Option<Value>) -> Result<Value, (u16, String)> {
    let (path, q): (&str, BTreeMap<String, String>) = match p.split_once('?') {
        Some((a, qs)) => (a, qs.split('&').filter_map(|kv| kv.split_once('=')).map(|(a, b)| (a.to_string(), b.to_string())).collect()),
        None => (p, BTreeMap::new()),
    };
    let b = body.map(|v| v.to_string()).unwrap_or_default();
    match native::handle_reply(app, who, m, &format!("/v1/aggregates/{path}"), &q, b.as_bytes()).unwrap() {
        Ok((_, Reply::Raw(r))) => Ok(serde_json::from_slice(&r).unwrap()),
        Ok((_, Reply::Json(v))) => Ok(v),
        Err(e) => Err((e.status, e.detail)),
    }
}

/// A small deterministic generator (xorshift).
struct Rng(u64);
impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

fn random_writes(app: &App, r: &mut Rng, n: usize) {
    let w = caller("svc");
    let branches = ["B1", "B2"];
    for _ in 0..n {
        let c = format!("C{:05}", r.below(40));
        let res = match r.below(9) {
            0..=2 => call(
                app,
                &w,
                "POST",
                &format!("Cust/{c}"),
                Some(
                    json!({"fields": {"name": format!("N{}", r.below(1000)), "branch": branches[r.below(2) as usize], "note": format!("secret {}", r.below(100))}}),
                ),
            ),
            3 => call(app, &w, "PATCH", &format!("Cust/{c}"), Some(json!({"fields": {"name": format!("M{}", r.below(1000))}}))),
            4 => call(app, &w, "PATCH", &format!("Cust/{c}"), Some(json!({"fields": {"note": format!("other {}", r.below(100))}}))),
            5 => call(app, &w, "DELETE", &format!("Cust/{c}"), None),
            6 => call(app, &w, "POST", &format!("Cust/{c}/Acct/{}", r.below(6)), Some(json!({"fields": {"bal": r.below(10000) as i64, "memo": "hidden"}}))),
            7 => call(app, &w, "PATCH", &format!("Cust/{c}/Acct/{}", r.below(6)), Some(json!({"fields": {"bal": r.below(10000) as i64}}))),
            _ => call(app, &w, "POST", &format!("Cust/{c}/Item/{}", r.below(6)), Some(json!({"fields": {"x": r.below(100) as i64}}))),
        };
        // Conflicts (a node that exists, or is not there) are part of a random history.
        if let Err((st, e)) = &res {
            assert!(matches!(st, 404 | 409), "{st} {e}");
        }
    }
}

/// The same listing with the index and over the nodes: equal answers.
fn compare(app: &App, r: &mut Rng, rounds: usize) {
    for _ in 0..rounds {
        let c = format!("C{:05}", r.below(40));
        let (who, path) = match r.below(5) {
            0 => ("svc", "Cust".to_string()),
            1 => ("nar", "Cust".to_string()),
            2 => ("wide", "Cust".to_string()),
            3 => (["svc", "nar"][r.below(2) as usize], format!("Cust/{c}/Acct")),
            _ => ("svc", format!("Cust/{c}/Item")),
        };
        let mut q = format!("{path}?limit={}", 1 + r.below(12));
        if r.below(2) == 0 {
            q.push_str(&format!("&after={}", if path == "Cust" { format!("C{:05}", r.below(40)) } else { r.below(6).to_string() }));
        }
        if r.below(3) == 0 {
            q.push_str(&format!("&to={}", if path == "Cust" { format!("C{:05}", r.below(40)) } else { r.below(6).to_string() }));
        }
        let who = caller(who);
        let with = call(app, &who, "GET", &q, None);
        native::LISTING_INDEX_OFF.store(true, Ordering::Relaxed);
        let without = call(app, &who, "GET", &q, None);
        native::LISTING_INDEX_OFF.store(false, Ordering::Relaxed);
        assert_eq!(with, without, "{} {q}", who.identity.principal);
        // Nothing the profile does not show: the note and memo never reach `nar`.
        if who.identity.principal == "nar"
            && let Ok(v) = &with
        {
            let t = v.to_string();
            assert!(!t.contains("secret") && !t.contains("other") && !t.contains("hidden"), "{q}: {t}");
        }
    }
}

/// One test at a time: the hook that turns the index off is process-wide.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn listings_from_the_index_answer_as_listings_over_the_nodes() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let d = std::env::temp_dir().join(format!("oliviadb-listing-index-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    // Nodes written before the index is declared; the index is built online.
    {
        let a = app(&d, BASE);
        random_writes(&a, &mut Rng(7), 300);
    }
    let a = app(&d, &with_index(BASE));
    let reads0 = native::listing_index_reads();
    compare(&a, &mut Rng(8), 40);
    assert_eq!(native::listing_index_reads(), reads0, "not read before it is built");
    a.native.as_ref().unwrap().maintain().unwrap();
    let mut r = Rng(9);
    for _ in 0..20 {
        random_writes(&a, &mut r, 40);
        compare(&a, &mut r, 40);
    }
    assert!(native::listing_index_reads() > reads0 + 200, "the index served the listings it covers");
    let c = a.native.as_ref().unwrap().check_listings().unwrap();
    assert_eq!(c.len(), 3, "{c:?}");
    assert!(c.values().all(|&n| n == 0), "entries as the nodes: {c:?}");
    // Dropped from the schema: the next pass deletes the entries and the mark; declared
    // again, the index is built again.
    assert!(a.native.as_ref().unwrap().listing_keys_held() > 0);
    drop(a);
    let a = app(&d, BASE);
    a.native.as_ref().unwrap().maintain().unwrap();
    assert_eq!(a.native.as_ref().unwrap().listing_keys_held(), 0);
    random_writes(&a, &mut r, 50);
    drop(a);
    let a = app(&d, &with_index(BASE));
    a.native.as_ref().unwrap().maintain().unwrap();
    assert!(a.native.as_ref().unwrap().check_listings().unwrap().values().all(|&n| n == 0));
    compare(&a, &mut r, 60);
    // `wide` shows the note, which no entry carries: its listings read the nodes.
    let before = native::listing_index_reads();
    for _ in 0..10 {
        call(&a, &caller("wide"), "GET", "Cust?limit=5", None).unwrap();
    }
    assert_eq!(native::listing_index_reads(), before);
    let _ = std::fs::remove_dir_all(&d);
}

/// The online build while writers go on: the build's snapshot misses their changes, and the
/// journal's catch-up (read again where the index is marked complete) brings them in. After
/// the writers stop, every listing answers as over the nodes.
#[test]
fn the_index_built_while_writers_write_is_complete() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let d = std::env::temp_dir().join(format!("oliviadb-listing-index-build-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    {
        let a = app(&d, BASE);
        random_writes(&a, &mut Rng(21), 300);
    }
    let a = Arc::new(app(&d, &with_index(BASE)));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writer = {
        let (a, stop) = (a.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut r = Rng(22);
            let mut n = 0;
            while !stop.load(Ordering::Relaxed) || n < 200 {
                random_writes(&a, &mut r, 10);
                n += 10;
            }
        })
    };
    a.native.as_ref().unwrap().maintain().unwrap();
    stop.store(true, Ordering::Relaxed);
    writer.join().unwrap();
    compare(&a, &mut Rng(23), 300);
    assert!(a.native.as_ref().unwrap().check_listings().unwrap().values().all(|&n| n == 0));
    let _ = std::fs::remove_dir_all(&d);
}

/// The changes a build's snapshot misses, made between the snapshot and the build's writes
/// (deletes, and updates of included fields, whose entries the build would write back as the
/// snapshot had them): the catch-up from the change journal leaves every entry as the nodes.
#[test]
fn changes_between_the_snapshot_and_the_writes_are_caught_up() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let d = std::env::temp_dir().join(format!("oliviadb-listing-index-race-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    {
        let a = app(&d, BASE);
        let w = caller("svc");
        for i in 0..30 {
            call(&a, &w, "POST", &format!("Cust/C{i:05}"), Some(json!({"fields": {"name": format!("N{i}"), "branch": "B1", "note": "n"}}))).unwrap();
        }
    }
    let a = Arc::new(app(&d, &with_index(BASE)));
    {
        let a2 = a.clone();
        *native::maint::LISTING_BUILD_HOOK.lock().unwrap() = Some(Box::new(move || {
            let w = caller("svc");
            for i in 0..10 {
                call(&a2, &w, "DELETE", &format!("Cust/C{i:05}"), None).unwrap();
                call(&a2, &w, "PATCH", &format!("Cust/C{:05}", i + 10), Some(json!({"fields": {"name": "Changed"}}))).unwrap();
            }
        }));
    }
    a.native.as_ref().unwrap().maintain().unwrap();
    *native::maint::LISTING_BUILD_HOOK.lock().unwrap() = None;
    // `nar` reads only included fields (and its row rule's): its listing is the index's.
    let who = caller("nar");
    let reads = native::listing_index_reads();
    let with = call(&a, &who, "GET", "Cust?limit=100", None).unwrap();
    assert_eq!(native::listing_index_reads(), reads + 1);
    native::LISTING_INDEX_OFF.store(true, Ordering::Relaxed);
    let without = call(&a, &who, "GET", "Cust?limit=100", None).unwrap();
    native::LISTING_INDEX_OFF.store(false, Ordering::Relaxed);
    assert_eq!(with, without);
    assert_eq!(with["nodes"].as_array().unwrap().len(), 20);
    drop(a);
    let _ = std::fs::remove_dir_all(&d);
}
