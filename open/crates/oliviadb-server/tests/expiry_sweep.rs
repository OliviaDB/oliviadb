// SPDX-License-Identifier: Apache-2.0
//! What a pass of the removal of expired nodes reads: the values of types that expire and no
//! others, and at most 8 MiB of them (and one more value). The bounds follow from that.

mod common;

use common::T;
/// The bound of one pass, as the changelog states it.
const SWEEP_BYTES: usize = 8 << 20;
use serde_json::json;

const SCHEMA: &str = r#"schema s version 1
aggregate Doc {
  key id: string(8)
  1 body: text
  child Mark [id: string(4)] unique { 1 until: timestamp optional expires at until }
}
aggregate Plain { key id: string(8) 1 body: text }
aggregate Tok { key id: string(8) 1 body: text 2 until: timestamp optional expires at until }
profile svc for service "svc" {
  insert Doc
  insert Doc/{id}/Mark
  insert Plain
  insert Tok
}
"#;

#[test]
fn a_pass_reads_no_value_of_a_type_that_does_not_expire() {
    let t = T::with_schema("sweep-types", SCHEMA);
    let big = "x".repeat(100_000);
    for i in 0..40 {
        t.ok("POST", &format!("/v1/aggregates/Plain/p{i}"), json!({"fields": {"body": big}}));
        t.ok("POST", &format!("/v1/aggregates/Doc/d{i}"), json!({"fields": {"body": big}}));
    }
    let n = t.app.native.as_ref().unwrap();
    let rep = n.sweep_expired().unwrap();
    assert_eq!((rep.bytes, rep.found), (0, 0), "{rep:?}");
    for i in 0..3 {
        t.ok("POST", &format!("/v1/aggregates/Tok/t{i}"), json!({"fields": {"body": "y"}}));
        t.ok("POST", &format!("/v1/aggregates/Doc/d{i}/Mark/m"), json!({"fields": {}}));
    }
    let rep = n.sweep_expired().unwrap();
    assert!(rep.bytes > 0 && rep.bytes < 2_000, "{rep:?}");
}

#[test]
fn a_pass_reads_a_bounded_number_of_bytes() {
    let t = T::with_schema("sweep-bytes", SCHEMA);
    let big = "x".repeat(500_000);
    let n = 2 * SWEEP_BYTES / big.len() + 2;
    for i in 0..n {
        t.ok("POST", &format!("/v1/aggregates/Tok/t{i:03}"), json!({"fields": {"body": big}}));
    }
    let native = t.app.native.as_ref().unwrap();
    let mut seen = 0;
    let mut passes = 0;
    while seen < n {
        let rep = native.sweep_expired().unwrap();
        assert!(rep.bytes < SWEEP_BYTES + big.len() + 1_000, "{rep:?}");
        seen += rep.examined;
        passes += 1;
        assert!(rep.examined > 0 && passes <= n, "{rep:?}");
    }
    assert!(passes >= 3, "{passes}");
}
