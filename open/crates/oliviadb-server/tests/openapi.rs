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
