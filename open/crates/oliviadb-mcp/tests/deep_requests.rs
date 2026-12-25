// SPDX-License-Identifier: Apache-2.0
//! Over stdio too, a request nested too deeply for the JSON reader is answered with its id and
//! the reason, not as invalid JSON (issue 1064).

use oliviadb_mcp::{Core, Identity, Server};
use oliviadb_memory::{Config, Memory};
use serde_json::{Value, json};
use std::sync::Arc;

#[test]
fn a_deep_request_is_answered_with_its_id() {
    let d = std::env::temp_dir().join(format!("oliviadb-deep-stdio-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-deep-stdio"))).unwrap());
    let s = Server::session(Core::new(mem), Identity { tenant: "acme".into(), principal: "a".into(), teams: vec![], profiles: vec![] });
    let line = |d: usize| {
        format!(
            r#"{{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{{"name":"state_put","arguments":{{"value":{}1{}}}}}}}"#,
            "[".repeat(d),
            "]".repeat(d)
        )
    };
    let lines = format!("{}\n{}\n{{\"jsonrpc\":\n", line(125), line(100_000));
    let mut out = vec![];
    s.serve(std::io::Cursor::new(lines), &mut out).unwrap();
    let out: Vec<Value> = String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    for r in &out[..2] {
        assert_eq!((&r["id"], &r["error"]["code"]), (&json!(7), &json!(-32602)), "{r}");
        assert!(r["error"]["message"].as_str().unwrap().contains("100 levels"), "{r}");
    }
    assert_eq!(out[2]["error"]["code"], json!(-32700), "{}", out[2]);
    drop(s);
    let _ = std::fs::remove_dir_all(&d);
}
