// SPDX-License-Identifier: Apache-2.0
//! A tree read sees one version (OliviaDB/oliviadb#1023; spec/native-protocol.md 4.8): a writer
//! replaces a whole subtree in one transaction while readers read it as a tree, over HTTP, batchGet
//! and MCP. The native protocol's row form is in `wire.rs`.

mod common;
mod snapshot;

use common::T;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use snapshot::{SCHEMA, Writer, check};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Reads for two seconds beside the writer.
fn while_rewriting(t: &Arc<T>, mut read: impl FnMut(&T)) {
    let w = t.clone();
    let writer = Writer::start(move |ops| {
        w.txn(Value::Array(ops)).unwrap_or_else(|p| panic!("{} {}", p.status, p.detail));
    });
    let until = Instant::now() + Duration::from_secs(2);
    let mut reads = 0;
    while Instant::now() < until {
        read(t);
        reads += 1;
    }
    writer.finish(reads);
}

#[test]
fn a_tree_get_sees_one_version() {
    let t = Arc::new(T::with_schema("one-version-get", SCHEMA));
    while_rewriting(&t, |t| {
        let tree = t.ok("GET", "/v1/aggregates/Crate/C1?tree=true", Value::Null);
        check(&tree);
        assert!(tree["version"].is_string(), "the answer names its version: {tree}");
        // The same version read again gives the same tree.
        let again = t.ok("GET", &format!("/v1/aggregates/Crate/C1?tree=true&as_of={}", tree["version"].as_str().unwrap()), Value::Null);
        assert_eq!(again, tree);
    });
}

#[test]
fn a_batch_get_of_trees_sees_one_version() {
    let t = Arc::new(T::with_schema("one-version-batch", SCHEMA));
    while_rewriting(&t, |t| {
        let r = t.ok("POST", "/v1/aggregates:batchGet", json!({"paths": ["Crate/C1", "Crate/C1"], "tree": true}));
        let (a, b) = (&r["results"][0]["node"], &r["results"][1]["node"]);
        check(a);
        assert_eq!(a, b, "one batch, one version: {r}");
        assert!(r["version"].is_string(), "the answer names its version: {r}");
    });
}

#[test]
fn a_tree_read_over_mcp_sees_one_version() {
    let T { app, caller } = T::with_schema("one-version-mcp", SCHEMA);
    let app = Arc::new(app);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let protocol = oliviadb_server::mcp::PROTOCOL;
    let mut h = hyper::HeaderMap::new();
    h.insert("mcp-protocol-version", protocol.parse().unwrap());
    h.insert("mcp-method", "tools/call".parse().unwrap());
    h.insert("mcp-name", "aggregate_read".parse().unwrap());
    let msg = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
        "name": "aggregate_read", "arguments": {"path": "Crate/C1", "tree": true},
        "_meta": {"io.modelcontextprotocol/protocolVersion": protocol}}})
    .to_string();
    let (a, c) = (app.clone(), caller.clone());
    let writer = Writer::start(move |ops| {
        let body = json!({ "ops": ops }).to_string();
        let r = oliviadb_server::native::handle(&a, &c, "POST", "/v1/txn", &Default::default(), body.as_bytes()).unwrap();
        r.unwrap_or_else(|p| panic!("{} {}", p.status, p.detail));
    });
    let until = Instant::now() + Duration::from_secs(2);
    let mut reads = 0;
    while Instant::now() < until {
        let r = oliviadb_server::mcp::post(&app, &caller, &h, msg.as_bytes());
        let body = rt.block_on(r.into_body().collect()).unwrap().to_bytes();
        let answer: Value = serde_json::from_slice(&body).unwrap();
        assert_ne!(answer["result"]["isError"], true, "{answer}");
        check(&answer["result"]["structuredContent"]);
        reads += 1;
    }
    writer.finish(reads);
}

/// The control of the tests above: a reader that takes a version per node (one request for the
/// root, one for each listing) does see mixtures beside this writer, and `check` finds them.
#[test]
fn a_read_with_a_version_per_node_is_caught() {
    let t = Arc::new(T::with_schema("one-version-control", SCHEMA));
    let mut mixed = 0;
    while_rewriting(&t, |t| {
        let get = |p: String| t.run("GET", &format!("/v1/aggregates/{p}"), Value::Null);
        let Ok(mut tree) = get("Crate/C1".into()) else { return };
        let Ok(boxes) = get("Crate/C1/Box".into()) else { return };
        let mut boxes = boxes["nodes"].as_array().cloned().unwrap_or_default();
        for b in &mut boxes {
            let Some(path) = b["path"].as_str().map(str::to_string) else { return };
            let items = get(format!("{path}/Item")).map(|v| v["nodes"].clone()).unwrap_or(json!([]));
            b["children"] = json!({ "Item": items });
        }
        tree["children"] = json!({ "Box": boxes });
        mixed += u32::from(std::panic::catch_unwind(|| check(&tree)).is_err());
    });
    assert!(mixed > 0, "the writer and the checks would not notice a mixture");
}
