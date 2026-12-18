// SPDX-License-Identifier: Apache-2.0
//! Real answers of the native API validate against the schemas of `/openapi.json`
//! (OliviaDB/oliviadb#313): a client generated from the document must be able to read them.
//! The expected shapes come from the document, which is the published contract (OpenAPI 3.1,
//! JSON Schema 2020-12); the answers come from the server.

mod common;

use common::T;
use serde_json::{Value, json};

/// Validate `answer` against the response schema of `method path` for `status`.
fn valid(doc: &Value, path: &str, method: &str, status: &str, answer: &Value) {
    let schema = &doc["paths"][path][method]["responses"][status]["content"]["application/json"]["schema"];
    assert!(!schema.is_null(), "no schema for {method} {path} {status}");
    let root = json!({"$ref": "#/x", "x": schema, "components": doc["components"]});
    let v = jsonschema::validator_for(&root).unwrap_or_else(|e| panic!("{path}: {e}"));
    let errs: Vec<String> = v.iter_errors(answer).map(|e| format!("{} at {}", e, e.instance_path())).collect();
    assert!(errs.is_empty(), "{method} {path} {status}: {errs:?}\nanswer: {answer}");
}

#[test]
fn native_answers_match_the_openapi_document() {
    let doc = oliviadb_server::openapi::document();
    let t = T::new("openapiconf");
    t.account("A1");
    let txn = |ops: Value| t.ok("POST", "/v1/txn", json!({ "ops": ops }));
    // A transaction made only of checks writes nothing: its version is still a string.
    let r = txn(json!([{"op": "check", "path": "Account/A1", "where": {"status": "open"}}]));
    assert!(r["version"].is_string(), "{r}");
    valid(&doc, "/v1/txn", "post", "200", &r);
    // The documented op `read` is accepted and answers the node.
    let r = txn(json!([{"op": "read", "path": "Account/A1"}, {"op": "read", "path": "Account/NONE"}]));
    assert_eq!(r["results"][0]["value"]["fields"]["status"], "open", "{r}");
    assert_eq!(r["results"][1]["value"], Value::Null, "{r}");
    valid(&doc, "/v1/txn", "post", "200", &r);
    // Writes with the other ops.
    let r = txn(json!([{"op": "update", "path": "Account/A1", "fields": {"balance": "1.00"}, "add": {"next_seq": 1}},
        {"op": "insert", "path": "Account/A1/Entry/1", "fields": {"amount": "1.00", "tag": "t1"}}]));
    valid(&doc, "/v1/txn", "post", "200", &r);
    let r = t.ok("GET", "/v1/aggregates/Account/A1", Value::Null);
    valid(&doc, "/v1/aggregates/{path}", "get", "200", &r);
    let r = t.ok("GET", "/v1/aggregates/Account/A1/Entry?limit=5", Value::Null);
    valid(&doc, "/v1/aggregates/{path}", "get", "200", &r);
    let r = t.ok("GET", "/v1/aggregates/Account/A1/Entry?count=true&limit=5", Value::Null);
    valid(&doc, "/v1/aggregates/{path}", "get", "200", &r);
}
