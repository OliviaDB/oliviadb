// SPDX-License-Identifier: Apache-2.0
//! Filtered HNSW search and the bound on its exact fallback. Recall is measured against the
//! exact scan of the same index (`exact: true`), which is the reference for the approximate path.
//! The graph widens with the share of candidates that pass a filter instead of scanning every
//! row, and a tenant larger than `OLIVIADB_VECTOR_FALLBACK_ROWS` is not scanned at all.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::text::Embedder;
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{AuthConfig, Caller};
use oliviadb_server::native;
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

const SCHEMA: &str = r#"schema filtered version 1
aggregate Doc {
  key id: int32
  1 body: string(16)
  2 scope: string(8)
}
index doc_vec vector on Doc(body)
profile editor for service "edit" {
  get Doc/{id}
  search Doc by text budget 100000 tokens
  insert Doc
  txn scope cross max 256 records on (Doc)
}
"#;
const PATH: &str = "/v1/vector-search/doc_vec";

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

struct Uniform;
impl Embedder for Uniform {
    fn embed(&self, text: &str) -> Vec<f32> {
        let mut x = text.parse::<u64>().unwrap() + 1;
        (0..64)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                ((x >> 40) as f32 - (1 << 23) as f32) / (1 << 23) as f32
            })
            .collect()
    }
    fn dims(&self) -> usize {
        64
    }
    fn model_id(&self) -> &str {
        "uniform-filter-fixture"
    }
}

fn setup(name: &str) -> (Temp, App, Caller) {
    setup_with(name, SCHEMA)
}

fn setup_with(name: &str, schema: &str) -> (Temp, App, Caller) {
    // Read once by the first search of the process, so it cannot differ between the tests of
    // this file, which run at the same time. 0: no tenant is small enough for the fallback scan.
    // SAFETY: set before any thread of this file reads the environment.
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe { std::env::set_var("OLIVIADB_VECTOR_FALLBACK_ROWS", "0") });
    let dir = std::env::temp_dir().join(format!("oliviadb-vector-{name}-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut config = Config::new(&dir, oliviadb_testkit::key("fixture-vector-filtered"));
    config.embedder = Arc::new(Uniform);
    let mem = Arc::new(Memory::open(config).unwrap());
    let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap().with_txn(Default::default(), true).unwrap())
        .with_native_data()
        .unwrap();
    let c = Caller {
        key_id: None,
        identity: Identity { tenant: "t".into(), principal: "edit".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory, Profile::Admin] },
        user: None,
        attrs: Default::default(),
        method: "vector-filtered-test",
    };
    (Temp(dir), app, c)
}

fn req(app: &App, c: &Caller, method: &str, path: &str, body: Value) -> Value {
    native::handle(app, c, method, path, &BTreeMap::new(), body.to_string().as_bytes()).unwrap().unwrap_or_else(|e| panic!("{} {}", e.status, e.detail)).1
}

fn load(app: &App, c: &Caller, rows: usize, scope: impl Fn(usize) -> String) {
    for first in (0..rows).step_by(256) {
        let ops: Vec<_> = (first..(first + 256).min(rows))
            .map(|n| json!({"op":"insert","path":format!("Doc/{n}"),"fields":{"body":n.to_string(),"scope":scope(n)}}))
            .collect();
        req(app, c, "POST", "/v1/txn", json!({"ops":ops}));
    }
    let mut built = 0;
    while built < rows {
        let n = app.native.as_ref().unwrap().maintain().unwrap().index_ops;
        assert_ne!(n, 0, "index stalled at {built}");
        built += n;
    }
}

fn paths(v: &Value) -> Vec<&str> {
    v["results"].as_array().unwrap().iter().map(|x| x["path"].as_str().unwrap()).collect()
}

#[test]
fn a_filter_that_keeps_one_row_in_forty_holds_recall_without_a_scan() {
    let (_dir, app, c) = setup("filtered-recall");
    let rows = 6000;
    load(&app, &c, rows, |n| format!("s{}", n % 40));
    let (mut hit, mut total) = (0, 0);
    for q in 0..30 {
        let query = (20_000 + q * 811).to_string();
        let filter = json!({"scope": format!("s{}", q % 40)});
        let approx = req(&app, &c, "POST", PATH, json!({"query":query,"limit":10,"filter":filter}));
        let exact = req(&app, &c, "POST", PATH, json!({"query":query,"limit":10,"filter":filter,"exact":true}));
        assert_eq!(approx["search_method"], "hnsw", "query {q} fell back to a scan");
        assert!(approx.get("complete").is_none());
        let want = paths(&exact);
        assert_eq!(want.len(), 10);
        hit += paths(&approx).iter().filter(|p| want.contains(p)).count();
        total += 10;
    }
    assert!(hit * 100 >= total * 95, "filtered recall@10 {hit}/{total}");
}

#[test]
fn a_filter_that_keeps_too_few_rows_is_not_answered_by_scanning_a_large_tenant() {
    let (_dir, app, c) = setup("filtered-bound");
    load(&app, &c, 1500, |n| if n % 500 == 0 { "rare".into() } else { "common".into() });
    let body = json!({"query":"7","limit":10,"filter":{"scope":"rare"}});
    let bounded = req(&app, &c, "POST", PATH, body.clone());
    assert_eq!(bounded["search_method"], "hnsw");
    assert_eq!(bounded["complete"], false);
    let mut got = paths(&bounded);
    got.sort_unstable();
    assert_eq!(got, ["Doc/0", "Doc/1000", "Doc/500"]); // every match, from the widened graph search
    let mut exact_body = body;
    exact_body["exact"] = json!(true);
    let exact = req(&app, &c, "POST", PATH, exact_body);
    assert_eq!(exact["search_method"], "exact");
    assert!(exact.get("complete").is_none());
    assert_eq!(paths(&exact).len(), 3);
}

// Expected results come from the exact scan of the same index (`exact: true`), and from the
// rule of the condition language (spec/native-protocol.md 4.6): `or`, `not`, `ne` over a field.
#[test]
fn a_where_condition_filters_inside_the_search_and_keeps_recall() {
    let (_dir, app, c) = setup("filtered-where");
    load(&app, &c, 6000, |n| format!("s{}", n % 40));
    let wh = json!({"or": [{"scope": "s3"}, {"scope": "s17"}], "not": {"scope": {"eq": "s3"}}});
    let (mut hit, mut total) = (0, 0);
    for q in 0..20 {
        let query = (30_000 + q * 733).to_string();
        let approx = req(&app, &c, "POST", PATH, json!({"query":query,"limit":10,"where":wh}));
        let exact = req(&app, &c, "POST", PATH, json!({"query":query,"limit":10,"where":wh,"exact":true}));
        assert_eq!(approx["search_method"], "hnsw", "query {q} fell back to a scan");
        let want = paths(&exact);
        assert_eq!(want.len(), 10);
        // Only scope s17 satisfies the condition: every hit is a multiple of 40 away from 17.
        assert!(want.iter().all(|p| p[4..].parse::<usize>().unwrap() % 40 == 17));
        assert!(approx["matched"].as_u64().unwrap() >= 10 && approx["examined"].as_u64().unwrap() >= approx["matched"].as_u64().unwrap());
        hit += paths(&approx).iter().filter(|p| want.contains(p)).count();
        total += 10;
    }
    assert!(hit * 100 >= total * 95, "where recall@10 {hit}/{total}");
}

#[test]
fn a_where_that_names_no_field_or_a_bad_comparison_is_refused() {
    let (_dir, app, c) = setup("filtered-where-bad");
    load(&app, &c, 10, |n| format!("s{n}"));
    for wh in [json!({"nope": "x"}), json!({"scope": {"gt": null}}), json!({"or": []}), json!({})] {
        let r = native::handle(&app, &c, "POST", PATH, &BTreeMap::new(), json!({"query":"1","where":wh}).to_string().as_bytes()).unwrap();
        assert_eq!(r.unwrap_err().status, 422, "{wh}");
    }
}

// GHSA-2fh3-66fp-x773: `examined` counts only records the caller may see, so it is the same
// whether the records the profile's `rows` hide are there or not.
#[test]
fn examined_counts_only_records_the_profile_shows() {
    const HIDING: &str = r#"schema hiding version 1
aggregate Doc {
  key id: int32
  1 body: string(16)
  2 scope: string(8)
  3 owner: string(8)
}
index doc_vec vector on Doc(body)
profile loader for service "load" {
  insert Doc
  txn scope cross max 256 records on (Doc)
}
profile reader for service "edit" {
  rows Doc where owner = "me"
  get Doc/{id}
  search Doc by text budget 100000 tokens
}
"#;
    let count = |name: &str, hidden: usize| {
        let (_dir, app, mut c) = setup_with(name, HIDING);
        c.identity.principal = "load".into();
        let ops: Vec<_> = (0..20 + hidden)
            .map(|n| json!({"op":"insert","path":format!("Doc/{n}"),"fields":{"body":n.to_string(),"scope":"s","owner":if n < 20 { "me" } else { "other" }}}))
            .collect();
        req(&app, &c, "POST", "/v1/txn", json!({"ops":ops}));
        let mut built = 0;
        while built < 20 + hidden {
            let n = app.native.as_ref().unwrap().maintain().unwrap().index_ops;
            assert_ne!(n, 0);
            built += n;
        }
        c.identity.principal = "edit".into();
        let v = req(&app, &c, "POST", PATH, json!({"query":"7","limit":50,"filter":{"scope":"s"},"exact":true}));
        (v["examined"].clone(), v["matched"].clone())
    };
    assert_eq!(count("examined-alone", 0), (json!(20), json!(20)));
    assert_eq!(count("examined-among-hidden", 40), (json!(20), json!(20)));
}
