// SPDX-License-Identifier: Apache-2.0
//! A `state_search` filter with a mistake in it is refused, never a filter that matches nothing
//! (docs/mcp.md "Searching agent state", OliviaDB/oliviadb#928).

use oliviadb_mcp::{Profile, Server};
use oliviadb_memory::{Config, Memory};
use serde_json::{Value, json};
use std::sync::Arc;

fn server(name: &str) -> (Server, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("oliviadb-mcp-filters-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mem = Arc::new(Memory::open(Config::new(&dir, oliviadb_testkit::key("master-filters"))).unwrap());
    (Server::new(mem, "acme", "claude", vec![], vec![Profile::Read, Profile::Memory]), dir)
}

fn keys(srv: &Server, filter: Value) -> Result<Vec<String>, String> {
    match srv.call_tool("state_search", &json!({"namespace_prefix": ["f"], "filter": filter})) {
        Ok(v) => Ok(v["items"].as_array().unwrap().iter().map(|i| i["key"].as_str().unwrap().to_string()).collect()),
        Err(e) => Err(e.expect("granted")),
    }
}

#[test]
fn a_filter_with_a_mistake_is_refused_and_every_documented_operator_works() {
    let (srv, dir) = server("ops");
    srv.call_tool("state_put", &json!({"namespace": ["f"], "key": "d1", "value": {"kind": "billing", "n": 9, "tags": ["a"], "o": {"t": "Invoice 7"}}}))
        .unwrap();
    // The examples of the issue: each was an empty result.
    for (f, names) in [
        (json!({"kind": {"$in": "billing"}}), "$in"),
        (json!({"kind": {"$regex": "bill"}}), "$regex"),
        (json!({"n": {"$ge": 5}}), "$gte"),
        (json!({"n": {"$gte": 5, "x": 1}}), "`x`"),
        (json!({"$or": {"kind": "billing"}}), "$or"),
        (json!({"$nor": []}), "$nor"),
        (json!({"$not": []}), "$not"),
        (json!({"$and": [{"n": {"$exists": "yes"}}]}), "$exists"),
        (json!({"kind": {"$contains": 1}}), "$contains"),
        (json!({"n": {"$lt": [1]}}), "$lt"),
        // An empty operator object kept every document (OliviaDB/oliviadb#1004).
        (json!({"kind": {}}), "empty operator object"),
        (json!({"$and": [{"o": {}}]}), "empty operator object"),
    ] {
        let e = keys(&srv, f.clone()).expect_err(&f.to_string());
        assert!(e.contains("filter") && e.contains(names), "{f}: {e}");
    }
    for f in [
        json!({"kind": "billing"}),
        json!({"kind": {"$eq": "billing"}}),
        json!({"kind": {"$ne": "x"}}),
        json!({"n": {"$gt": 8, "$gte": 9, "$lt": 10, "$lte": 9}}),
        json!({"kind": {"$in": ["billing"]}}),
        json!({"kind": {"$nin": ["x"]}}),
        json!({"kind": {"$exists": true}, "gone": {"$exists": false}}),
        json!({"o.t": {"$contains": "Invoice"}}),
        json!({"/o/t": {"$icontains": "INVOICE"}}),
        json!({"tags": {"$has": "a"}}),
        json!({"o": {"t": "Invoice 7"}}),
        json!({"$and": [{"n": 9}], "$or": [{"n": 1}, {"kind": "billing"}], "$not": {"n": 1}}),
    ] {
        assert_eq!(keys(&srv, f.clone()).unwrap(), ["d1"], "{f}");
    }
    // `$or` over no filters keeps nothing: the logical answer, not a refusal.
    assert_eq!(keys(&srv, json!({"$or": []})).unwrap(), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(dir);
}
