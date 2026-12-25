// SPDX-License-Identifier: Apache-2.0
//! JSON numbers on the wire (issues 855 and 856). Expected values come from the standards, not from
//! what the server printed:
//!
//! * a float64 survives a round trip bit for bit: IEEE 754-2019 section 5.12.2 (a decimal text of
//!   at most 17 significant digits converts back to the same binary64 with round to nearest) and
//!   the shortest text that does so, which is what Rust's `{:e}` writes;
//! * RFC 8259 section 6 lets an implementation limit the range and precision of numbers it accepts.
//!   The rule of OliviaDB (spec/native-protocol.md, "Integers on the wire"): an integer in a
//!   request must lie in -2^63 ..= 2^64 - 1 (what int64 and uint64 hold), else 422 naming where;
//!   an integer in an answer whose absolute value is above 2^53 - 1 is a decimal string, as
//!   `Number.isSafeInteger` of a JavaScript client needs; smaller integers are numbers.
mod common;
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, Caller, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema numbers version 1
aggregate Num {
  key id: string(8)
  1 u: uint64
  2 i: int64
  3 f: float64
}
profile w for service "svc" {
  txn scope aggregate
  insert Num
  get Num/{id}
  update Num/{id}
}
"#;

fn identity() -> Identity {
    Identity { tenant: "t".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] }
}

fn app(name: &str) -> (App, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-server-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-jn"))).unwrap());
    let k = ApiKey { id: None, expires_ms: None, sha256: sha256(b"key-a"), identity: identity(), attrs: HashMap::new(), act_for: vec![] };
    let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![k] }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    (app, d)
}

async fn start(name: &str) -> (std::net::SocketAddr, std::path::PathBuf) {
    let (app, d) = app(name);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    (a, d)
}

/// One request with the body exactly as given (number literals are the test's own text).
async fn raw(a: std::net::SocketAddr, method: &str, path: &str, body: &str) -> (u16, Value, String) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: t\r\nconnection: close\r\nauthorization: Token key-a\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    let status: u16 = head.split(' ').nth(1).unwrap().parse().unwrap();
    let body = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        let mut o = String::new();
        let mut r = rest;
        while let Some((n, tail)) = r.split_once("\r\n") {
            let n = usize::from_str_radix(n.trim(), 16).unwrap_or(0);
            if n == 0 {
                break;
            }
            o.push_str(&tail[..n]);
            r = &tail[n + 2..];
        }
        o
    } else {
        rest.to_string()
    };
    (status, serde_json::from_str(&body).unwrap_or(Value::Null), body)
}

/// A sequence of "random" 64-bit patterns (xorshift64*, fixed seed: the same values every run).
fn bits(seed: u64) -> impl Iterator<Item = u64> {
    let mut x = seed;
    std::iter::repeat_with(move || {
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    })
}

/// Doubles to try: random bit patterns (subnormals included, and every exponent), the neighbours of
/// powers of ten, the neighbours of powers of two, the extremes, and numbers of 16 and 17 digits.
fn doubles() -> Vec<f64> {
    let mut v: Vec<f64> = bits(0x9E37_79B9_7F4A_7C15).take(3000).map(f64::from_bits).collect();
    v.extend(bits(7).take(500).map(|b| f64::from_bits(b & 0x800F_FFFF_FFFF_FFFF))); // subnormals
    for k in -300..=300 {
        let p = format!("1e{k}").parse::<f64>().unwrap();
        v.extend([p, f64::from_bits(p.to_bits() + 1), f64::from_bits(p.to_bits() - 1)]);
    }
    for k in -1000..=1000 {
        let p = 2f64.powi(k);
        v.extend([p, f64::from_bits(p.to_bits() + 1), f64::from_bits(p.to_bits() - 1)]);
    }
    v.extend([f64::MAX, f64::MIN_POSITIVE, 5e-324, -5e-324, 0.1, 0.2, 0.1 + 0.2, 123_456_789.123_456_79, 9_007_199_254_740_992.0, 1.8446744073709552e19]);
    v.extend(bits(99).take(1000).map(|b| (b >> 11) as f64 / (1u64 << 53) as f64 * 1e9));
    v.retain(|x| x.is_finite());
    v
}

/// IEEE 754 round trip of a float64 in a state document, over HTTP.
#[tokio::test(flavor = "multi_thread")]
async fn float64_in_a_state_document_round_trips_bit_for_bit() {
    let (a, d) = start("jn-state-float").await;
    let vals = doubles();
    assert!(vals.len() > 6000);
    for chunk in vals.chunks(100) {
        let items: Vec<String> = chunk.iter().enumerate().map(|(i, x)| format!(r#"{{"key":"k{i}","value":{{"v":{x:e}}},"index":false}}"#)).collect();
        let body = format!(r#"{{"namespace":["f"],"items":[{}]}}"#, items.join(","));
        let (st, _, text) = raw(a, "POST", "/v1/state/put", &body).await;
        assert_eq!(st, 200, "{text}");
        let keys: Vec<String> = (0..chunk.len()).map(|i| format!("\"k{i}\"")).collect();
        let (st, got, text) = raw(a, "POST", "/v1/state/get_many", &format!(r#"{{"namespace":["f"],"keys":[{}]}}"#, keys.join(","))).await;
        assert_eq!(st, 200, "{text}");
        let docs = got["items"].as_array().or_else(|| got["documents"].as_array()).unwrap_or_else(|| panic!("{text}"));
        for (x, doc) in chunk.iter().zip(docs) {
            let back = doc["value"]["v"].as_f64().unwrap_or_else(|| panic!("{x:e} came back as {doc}"));
            assert_eq!(back.to_bits(), x.to_bits(), "{x:e} came back as {back:e}");
        }
    }
    let _ = std::fs::remove_dir_all(d);
}

/// The same for a typed float64 field, over HTTP, and written through the native entry point.
#[tokio::test(flavor = "multi_thread")]
async fn float64_field_round_trips_bit_for_bit() {
    let (a, d) = start("jn-field-float").await;
    for (n, x) in doubles().into_iter().take(1500).enumerate() {
        let body = format!(r#"{{"fields":{{"u":1,"i":1,"f":{x:e}}}}}"#);
        let (st, _, text) = raw(a, "POST", &format!("/v1/aggregates/Num/N{n}"), &body).await;
        assert_eq!(st, 201, "{x:e}: {text}");
        let (st, got, text) = raw(a, "GET", &format!("/v1/aggregates/Num/N{n}"), "").await;
        assert_eq!(st, 200, "{text}");
        let back = got["fields"]["f"].as_f64().unwrap_or_else(|| panic!("{x:e} came back as {got}"));
        assert_eq!(back.to_bits(), x.to_bits(), "{x:e} came back as {back:e}");
    }
    let _ = std::fs::remove_dir_all(d);
}

/// The integers of the issue, as number literals, in a state document: the answer's rule.
#[tokio::test(flavor = "multi_thread")]
async fn integers_in_a_state_document_follow_the_documented_rule() {
    let (a, d) = start("jn-state-int").await;
    let cases: [(&str, bool); 11] = [
        ("9007199254740991", false), // 2^53 - 1: a number
        ("9007199254740992", true),  // 2^53: a string
        ("9007199254740993", true),
        ("9223372036854775807", true),  // 2^63 - 1
        ("18446744073709551615", true), // 2^64 - 1
        ("-9007199254740991", false),
        ("-9007199254740992", true),
        ("-9007199254740993", true),
        ("-9223372036854775808", true), // -2^63
        ("0", false),
        ("1", false),
    ];
    for (n, (lit, text)) in cases.iter().enumerate() {
        let (st, _, t) = raw(a, "POST", "/v1/state/put", &format!(r#"{{"namespace":["i"],"key":"k{n}","value":{{"v":{lit}}}}}"#)).await;
        assert_eq!(st, 200, "{lit}: {t}");
        let (st, got, t) = raw(a, "POST", "/v1/state/get", &format!(r#"{{"namespace":["i"],"key":"k{n}"}}"#)).await;
        assert_eq!(st, 200, "{t}");
        let v = &got["value"]["v"];
        if *text {
            assert_eq!(v, &Value::String((*lit).to_string()), "{lit} came back as {v}");
        } else {
            assert!(v.is_number(), "{lit} came back as {v}");
            assert_eq!(v.as_i64(), lit.parse::<i64>().ok(), "{lit}");
        }
    }
    // The same rule inside lists and objects, and in the listing of the namespace.
    let (st, _, t) = raw(a, "POST", "/v1/state/put", r#"{"namespace":["i"],"key":"deep","value":{"a":[1,{"b":9007199254740993}]}}"#).await;
    assert_eq!(st, 200, "{t}");
    let (_, got, _) = raw(a, "POST", "/v1/state/list", r#"{"namespace":["i"]}"#).await;
    let deep = got["items"].as_array().unwrap().iter().find(|d| d["key"] == "deep").unwrap();
    assert_eq!(deep["value"]["a"][1]["b"], json!("9007199254740993"));
    let _ = std::fs::remove_dir_all(d);
}

/// An integer that int64 and uint64 cannot hold is refused, never stored as a float: 422, and the
/// problem names the member.
#[tokio::test(flavor = "multi_thread")]
async fn integers_beyond_64_bits_are_refused_naming_the_member() {
    let (a, d) = start("jn-state-range").await;
    for lit in ["18446744073709551616", "-9223372036854775809", "123456789012345678901234567890", "-18446744073709551616"] {
        let (st, got, t) = raw(a, "POST", "/v1/state/put", &format!(r#"{{"namespace":["r"],"key":"k","value":{{"x":[1,{{"big":{lit}}}]}}}}"#)).await;
        assert_eq!(st, 422, "{lit}: {t}");
        assert!(got["type"].as_str().unwrap().ends_with("/invalid-request"), "{t}");
        assert!(got["detail"].as_str().unwrap().contains("value.x[1].big"), "{t}");
        assert!(got["detail"].as_str().unwrap().contains(lit), "{t}");
        let (_, doc, _) = raw(a, "POST", "/v1/state/get", r#"{"namespace":["r"],"key":"k"}"#).await;
        assert!(doc.is_null() || doc["value"].is_null(), "nothing was stored: {doc}");
    }
    // Floats are floats: a literal with a fraction or an exponent is not an integer, whatever its size.
    for lit in ["1e30", "1.5e19", "18446744073709551616.0", "-1E400"] {
        let (st, _, t) = raw(a, "POST", "/v1/state/put", &format!(r#"{{"namespace":["r"],"key":"f","value":{{"x":{lit}}}}}"#)).await;
        if lit == "-1E400" {
            assert!(st == 400 || st == 422, "{lit} is no float64 (it is infinite) and must be refused: {st} {t}");
        } else {
            assert_eq!(st, 200, "{lit}: {t}");
        }
    }
    // A member of a string is no number: digits inside a string are untouched.
    let (st, _, t) = raw(a, "POST", "/v1/state/put", r#"{"namespace":["r"],"key":"s","value":{"text":"18446744073709551616","n":1}}"#).await;
    assert_eq!(st, 200, "{t}");
    let _ = std::fs::remove_dir_all(d);
}

/// Typed fields: int64 and uint64 at the edges, as numbers and as strings, over HTTP.
#[tokio::test(flavor = "multi_thread")]
async fn typed_64_bit_fields_at_the_edges() {
    let (a, d) = start("jn-typed").await;
    // (literal, accepted by uint64, accepted by int64)
    let cases = [
        ("9007199254740991", true, true),
        ("9007199254740992", true, true),
        ("9007199254740993", true, true),
        ("9223372036854775807", true, true),
        ("9223372036854775808", true, false),
        ("18446744073709551615", true, false),
        ("18446744073709551616", false, false),
        ("-9223372036854775808", false, true),
        ("-9223372036854775809", false, false),
        ("-1", false, true),
    ];
    for (n, (lit, u_ok, i_ok)) in cases.iter().enumerate() {
        for as_string in [false, true] {
            let v = if as_string { format!("\"{lit}\"") } else { (*lit).to_string() };
            for (field, ok) in [("u", *u_ok), ("i", *i_ok)] {
                let (u, i) = if field == "u" { (v.as_str(), "1") } else { ("1", v.as_str()) };
                let id = format!("N{n}{}{field}", if as_string { "s" } else { "n" });
                let (st, got, t) = raw(a, "POST", &format!("/v1/aggregates/Num/{id}"), &format!(r#"{{"fields":{{"u":{u},"i":{i},"f":1.5}}}}"#)).await;
                if ok {
                    assert_eq!(st, 201, "{field} = {v}: {t}");
                    let (_, back, t) = raw(a, "GET", &format!("/v1/aggregates/Num/{id}"), "").await;
                    let shown = &back["fields"][field];
                    let safe = lit.parse::<i128>().is_ok_and(|x| x.unsigned_abs() < (1 << 53));
                    if safe {
                        assert_eq!(shown, &Value::from(lit.parse::<i64>().unwrap()), "{field} = {v}: {t}");
                    } else {
                        assert_eq!(shown, &Value::String((*lit).to_string()), "{field} = {v}: {t}");
                    }
                } else {
                    assert_eq!(st, 422, "{field} = {v} must be refused: {t}");
                    assert_eq!(got["field"], json!(field), "{field} = {v}: {t}");
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(d);
}

/// The native entry point without HTTP takes the same bytes the same way.
#[test]
fn native_handler_takes_the_same_numbers() {
    let (app, d) = app("jn-native");
    let caller = Caller { key_id: None, identity: identity(), user: None, attrs: HashMap::new(), method: "api-key" };
    let q = BTreeMap::new();
    let call = |m: &str, p: &str, b: &str| oliviadb_server::native::handle(&app, &caller, m, p, &q, b.as_bytes()).unwrap();
    call("POST", "/v1/aggregates/Num/A", r#"{"fields":{"u":18446744073709551615,"i":-9223372036854775808,"f":0.1}}"#).unwrap();
    let got = call("GET", "/v1/aggregates/Num/A", "").unwrap().1;
    assert_eq!(got["fields"]["u"], json!("18446744073709551615"));
    assert_eq!(got["fields"]["i"], json!("-9223372036854775808"));
    assert_eq!(got["fields"]["f"].as_f64().unwrap().to_bits(), 0.1f64.to_bits());
    let e = call("POST", "/v1/aggregates/Num/B", r#"{"fields":{"u":18446744073709551616,"i":1,"f":0.5}}"#).unwrap_err();
    assert_eq!(e.status, 422);
    let _ = std::fs::remove_dir_all(d);
}
