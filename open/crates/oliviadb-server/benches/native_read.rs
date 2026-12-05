// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Native reads in process, without HTTP: `native::handle` for a page of 100 records
//! (`GET /v1/aggregates/Customer?limit=100`) and for one record's subtree (a customer with
//! 10 accounts of 10 transactions each), each answer serialized as the server sends it
//! (docs/benchmarks.md, "Native read rendering"). Prints the time per request and per node.
//!
//!   cargo bench -p oliviadb-server --bench native_read [-- CUSTOMERS]   (OLIVIADB_BENCH_REPS: requests per measure, 300)

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{AuthConfig, Caller};
use oliviadb_server::{AccessProfiles, App, MemoryOnly, native};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Instant;

const SCHEMA: &str = r#"schema bank version 1
aggregate Customer {
  key id: string(12)
  1 name: string(20) pii(name)
  2 tax_id: string(12)
  3 branch: string(4)
  4 since: date
  child Account [number: string(8)] unique {
    1 currency: string(3)
    2 balance: decimal(18,2)
    3 status: enum { open = "O", closed = "C" }
    child Txn [posted: timestamp desc, seq: int32] unique {
      1 amount: decimal(18,2)
      2 note: text
    }
  }
}
profile admin for service "svc" {
  get Customer/{id}/**
  list Customer limit 1000
  insert Customer
  insert Customer/{id}/Account
  insert Customer/{id}/Account/{n}/Txn
}
"#;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).filter(|a| a != "--bench").collect();
    let customers: usize = args.first().and_then(|s| s.parse().ok()).unwrap_or(2_000);
    let d = std::env::temp_dir().join(format!("oliviadb-native-read-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-7"))).unwrap());
    let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    let caller = Caller {
        key_id: None,
        identity: Identity { tenant: "acme".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs: HashMap::new(),
        method: "api-key",
    };
    let q = BTreeMap::new();
    let call = |method: &str, path: &str, q: &BTreeMap<String, String>, body: serde_json::Value| -> String {
        let (st, v) = native::handle(&app, &caller, method, path, q, body.to_string().as_bytes()).expect("a native route").expect("no problem");
        assert!(st < 300, "{st} {v}");
        v.to_string()
    };
    for c in 0..customers {
        let id = format!("C{c:07}");
        call(
            "POST",
            &format!("/v1/aggregates/Customer/{id}"),
            &q,
            json!({"fields": {"name": format!("Customer {c}"), "tax_id": format!("{c:012}"), "branch": "B1", "since": "2015-01-01"}}),
        );
    }
    let rich = "C0000000";
    for a in 0..10 {
        call(
            "POST",
            &format!("/v1/aggregates/Customer/{rich}/Account/A{a:07}"),
            &q,
            json!({"fields": {"currency": "EUR", "balance": "100.50", "status": "open"}}),
        );
        for t in 0..10 {
            call(
                "POST",
                &format!("/v1/aggregates/Customer/{rich}/Account/A{a:07}/Txn/2026-01-{:02}T03:04:05.000000Z,{t}", t + 1),
                &q,
                json!({"fields": {"amount": "-20.00", "note": "coffee beans and a receipt"}}),
            );
        }
    }
    let page_q: BTreeMap<String, String> = [("limit".to_string(), "100".to_string())].into();
    let reps: u32 = std::env::var("OLIVIADB_BENCH_REPS").ok().and_then(|s| s.parse().ok()).unwrap_or(300);
    let run = |path: &str, q: &BTreeMap<String, String>| {
        let mut bytes = 0;
        let t = Instant::now();
        for _ in 0..reps {
            bytes = call("GET", path, q, json!(null)).len();
        }
        (t.elapsed() / reps, bytes)
    };
    let (page, pb) = run("/v1/aggregates/Customer", &page_q);
    let (tree, tb) = run(&format!("/v1/aggregates/Customer/{rich}"), &BTreeMap::from([("tree".to_string(), "true".to_string())]));
    println!("{customers} customers; per request (answer bytes):");
    println!("  page of 100 records        {page:?} ({pb} bytes, {:?} per record)", page / 100);
    println!("  subtree of 111 nodes       {tree:?} ({tb} bytes, {:?} per node)", tree / 111);
    let _ = std::fs::remove_dir_all(&d);
}
