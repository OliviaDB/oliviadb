// SPDX-License-Identifier: Apache-2.0
//! spec/oliviadb-api.openapi.json is the generated document, and openapi/oliviadb-api.openapi.json
//! of this crate (the copy that `/v1/openapi.json` serves and that the published crate carries)
//! is the same text (OLIVIADB_WRITE_OPENAPI=1 rewrites both).

#[test]
fn openapi_is_current() {
    let want = serde_json::to_string_pretty(&oliviadb_server::openapi::document()).unwrap() + "\n";
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let spec = root.join("../../../spec/oliviadb-api.openapi.json");
    let copy = root.join("openapi/oliviadb-api.openapi.json");
    if std::env::var("OLIVIADB_WRITE_OPENAPI").is_ok() {
        std::fs::write(&spec, &want).unwrap();
        std::fs::write(&copy, &want).unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(&spec).unwrap_or_default(),
        want,
        "spec/oliviadb-api.openapi.json is stale: OLIVIADB_WRITE_OPENAPI=1 cargo test -p oliviadb-server --test openapi"
    );
    assert_eq!(
        std::fs::read_to_string(&copy).unwrap_or_default(),
        want,
        "openapi/oliviadb-api.openapi.json is stale: OLIVIADB_WRITE_OPENAPI=1 cargo test -p oliviadb-server --test openapi"
    );
}

/// Issue 590: every array schema of the document has `items` (a generator drops a response whose array has none).
#[test]
fn every_array_schema_has_items() {
    fn walk(v: &serde_json::Value, path: &str, bad: &mut Vec<String>) {
        match v {
            serde_json::Value::Object(o) => {
                if o.get("type").and_then(|t| t.as_str()) == Some("array") && !o.contains_key("items") {
                    bad.push(path.to_string());
                }
                for (k, x) in o {
                    walk(x, &format!("{path}/{k}"), bad);
                }
            }
            serde_json::Value::Array(a) => a.iter().enumerate().for_each(|(i, x)| walk(x, &format!("{path}/{i}"), bad)),
            _ => {}
        }
    }
    let mut bad = vec![];
    walk(&oliviadb_server::openapi::document(), "", &mut bad);
    assert!(bad.is_empty(), "array schemas without items: {bad:#?}");
}

/// OliviaDB/oliviadb#259: the answer of `GET /v1/aggregates/{path}` is a node, an ancestors answer, a descendants
/// count, a page or a count: five alternatives that a generator turns into `any` when they are inline and
/// untagged; each is a named component (OpenAPI 3.1.0, 4.8.24 Schema Object: `$ref` to a component).
#[test]
fn the_alternatives_of_a_node_read_are_named_components() {
    let d = oliviadb_server::openapi::document();
    let one = d["paths"]["/v1/aggregates/{path}"]["get"]["responses"]["200"]["content"]["application/json"]["schema"]["oneOf"].as_array().unwrap();
    assert_eq!(one.len(), 5);
    for alt in one {
        let r = alt["$ref"].as_str().unwrap_or_else(|| panic!("an inline alternative: {alt}"));
        let name = r.strip_prefix("#/components/schemas/").unwrap();
        assert!(d["components"]["schemas"].get(name).is_some(), "{name} is not a component");
    }
    let names: Vec<&str> = one.iter().filter_map(|a| a["$ref"].as_str()).collect();
    for want in ["NativeNode", "NativeAncestors", "NativeDescendants", "NativePage", "NativeCount"] {
        assert!(names.contains(&format!("#/components/schemas/{want}").as_str()), "{want} in {names:?}");
    }
}

/// OliviaDB/oliviadb#259: the operator and protocol routes the network API document listed as missing are in it
/// (docs/network-api.md lists each: `/v1/admin/stats`, `/v1/admin/check`, `/metrics`, `/mcp`).
#[test]
fn the_operator_and_protocol_routes_are_in_the_document() {
    let d = oliviadb_server::openapi::document();
    for (p, m) in [("/v1/admin/stats", "get"), ("/v1/admin/check", "get"), ("/metrics", "get"), ("/mcp", "post")] {
        assert!(d["paths"][p][m].is_object(), "{m} {p} is not in the document");
    }
}

/// Refs OliviaDB/oliviadb#975: deprecated HTTP aliases and request properties carry `"deprecated": true`
/// in OpenAPI, while erase routes with an unresolved docs/code conflict stay unmarked.
#[test]
fn deprecated_openapi_operations_and_properties_are_marked() {
    let d = oliviadb_server::openapi::document();
    assert_eq!(d["paths"]["/v1/aggregates:batch-get"]["post"]["deprecated"], serde_json::json!(true));
    assert!(d["paths"]["/v1/aggregates:batchGet"]["post"].get("deprecated").is_none());
    assert_eq!(d["components"]["schemas"]["state_put_request"]["properties"]["expected_version"]["deprecated"], serde_json::json!(true));
    assert!(d["components"]["schemas"]["state_put_request"]["properties"]["expected_revision"].get("deprecated").is_none());
    assert_eq!(d["components"]["schemas"]["memory_read_request"]["properties"]["before"]["deprecated"], serde_json::json!(true));
    assert_eq!(d["components"]["schemas"]["memory_read_request"]["properties"]["after"]["deprecated"], serde_json::json!(true));
    // Erase route spellings have an unresolved docs/code conflict and must not be marked deprecated yet.
    for p in ["/v1/admin/aggregates/erase", "/v1/admin/aggregates:erase", "/v1/admin/subjects/erase", "/v1/admin/subjects:erase"] {
        assert!(d["paths"][p]["post"].get("deprecated").is_none(), "{p} must not be marked deprecated");
    }
}
