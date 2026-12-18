// SPDX-License-Identifier: Apache-2.0
//! A query parameter a route does not take is refused by name, not ignored (issue 173: a
//! misspelled `offset` or `limt`, `tree=1`, looked like a read that worked).

mod common;

use common::T;
use serde_json::Value;

#[test]
fn an_unknown_query_parameter_is_refused_by_name() {
    let t = T::new("params");
    t.account("A1");
    for (path, param) in [
        ("/v1/aggregates/Account/A1?offset=5", "offset"),
        ("/v1/aggregates/Account?limt=5", "limt"),
        ("/v1/aggregates/Account/A1?tree=true&each=1&levels=2", "levels"),
        ("/v1/proposals?stauts=pending", "stauts"),
    ] {
        let e = t.run("GET", path, Value::Null).unwrap_err();
        assert_eq!(e.status, 400, "{path}: {}", e.detail);
        assert!(e.detail.contains(param) && e.detail.contains("unknown query parameter"), "{path}: {}", e.detail);
        assert_eq!(e.json()["parameter"], param, "{path}");
    }
    // Writes take no query parameters either.
    for (method, path) in [("PATCH", "/v1/aggregates/Account/A1?force=1"), ("DELETE", "/v1/aggregates/Account/A1?hard=1"), ("POST", "/v1/txn?dry=1")] {
        let e = t.run(method, path, serde_json::json!({})).unwrap_err();
        assert_eq!(e.status, 400, "{method} {path}: {}", e.detail);
        assert!(e.detail.contains("unknown query parameter"), "{method} {path}: {}", e.detail);
    }
    // The documented parameters still work together.
    assert_eq!(t.ok("GET", "/v1/aggregates/Account/A1?tree=false", Value::Null)["fields"]["status"], "open");
}
