// SPDX-License-Identifier: Apache-2.0
//! The byte-level vectors of the native protocol (`spec/conformance/native-frames.json`,
//! OliviaDB/oliviadb#437). The bytes were written from spec/native-protocol.md sections 2, 3 and 8
//! by `spec/conformance/native_frame_vectors.py` with an encoder of its own, not by this server: the
//! test checks that the server's frame and field codecs read and write exactly those bytes. A
//! client runs the same file in its own tests.

use oliviadb_server::wire::{self, Rd};
use serde_json::Value;

fn vectors() -> Value {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../spec/conformance/native-frames.json");
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))).unwrap();
    assert_eq!(v["version"], 1, "a version this test does not know");
    v
}

fn unhex(v: &Value) -> Vec<u8> {
    let s = v.as_str().unwrap();
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

#[test]
fn varints_are_leb128() {
    for c in vectors()["varints"].as_array().unwrap() {
        let (value, bytes): (u64, Vec<u8>) = (c["value"].as_str().unwrap().parse().unwrap(), unhex(&c["hex"]));
        let mut out = vec![];
        wire::put_varint(&mut out, value);
        assert_eq!(out, bytes, "{c}");
        let mut r = Rd::new(&bytes);
        assert_eq!(r.varint().unwrap(), value, "{c}");
        r.end().unwrap();
    }
}

#[test]
fn frames_are_written_and_read_as_the_vectors_say() {
    let v = vectors();
    for c in v["frames"].as_array().unwrap().iter().chain(v["messages"].as_array().unwrap()) {
        let (op, flags, stream) =
            (c["op"].as_u64().unwrap() as u8, c.get("flags").and_then(Value::as_u64).unwrap_or(0) as u8, c["stream"].as_u64().unwrap() as u32);
        let (body, bytes) = (unhex(&c["body"]), unhex(&c["bytes"]));
        let mut out = vec![];
        wire::encode(&mut out, op, flags, stream, &body);
        assert_eq!(out, bytes, "{}", c["name"]);
        let (f, used) = wire::parse(&bytes, 1 << 20).unwrap().unwrap();
        assert_eq!((f.op, f.flags, f.stream, f.body, used), (op, flags, stream, body, bytes.len()), "{}", c["name"]);
    }
}

/// Walks `entries` over the reader and compares each value (the walk is the vectors' own grammar,
/// `spec/conformance/README.md`; it does not use the server's decoders of any one message).
fn walk(r: &mut Rd, entries: &Value, at: &str) {
    for (i, e) in entries.as_array().unwrap().iter().enumerate() {
        let (ty, want) = (e[0].as_str().unwrap(), &e[1]);
        let here = format!("{at}[{i}] {ty}");
        match ty {
            "u8" => assert_eq!(r.u8().unwrap() as u64, want.as_u64().unwrap(), "{here}"),
            "u16" => assert_eq!(r.u16().unwrap() as u64, want.as_u64().unwrap(), "{here}"),
            "u32" => assert_eq!(r.u32().unwrap() as u64, want.as_u64().unwrap(), "{here}"),
            "i32" => assert_eq!(i32::from_be_bytes(r.take(4).unwrap().try_into().unwrap()) as i64, want.as_i64().unwrap(), "{here}"),
            "u64" => assert_eq!(u64::from_be_bytes(r.take(8).unwrap().try_into().unwrap()).to_string(), want.as_str().unwrap(), "{here}"),
            "varint" => assert_eq!(r.varint().unwrap().to_string(), want.as_str().unwrap(), "{here}"),
            "str" => assert_eq!(r.str().unwrap(), want.as_str().unwrap(), "{here}"),
            "lp" => assert_eq!(r.lp().unwrap(), unhex(want).as_slice(), "{here}"),
            "raw" => {
                let b = unhex(want);
                assert_eq!(r.take(b.len()).unwrap(), b.as_slice(), "{here}");
            }
            "list_varint" | "list_u16" => {
                let items = want.as_array().unwrap();
                let n = if ty == "list_varint" { r.varint().unwrap() } else { r.u16().unwrap() as u64 };
                assert_eq!(n as usize, items.len(), "{here}: count");
                for (k, item) in items.iter().enumerate() {
                    walk(r, item, &format!("{here} item {k}"));
                }
            }
            other => panic!("an entry type this test does not know: {other}"),
        }
    }
}

#[test]
fn message_bodies_are_read_as_the_vectors_say() {
    for m in vectors()["messages"].as_array().unwrap() {
        let (name, body) = (m["name"].as_str().unwrap(), unhex(&m["body"]));
        let mut r = Rd::new(&body);
        walk(&mut r, &m["entries"], name);
        r.end().unwrap_or_else(|_| panic!("{name}: bytes left over"));
        // A REQUEST body is also the HTTP route the server maps it to.
        if name == "request-get" {
            let q = wire::request(&body).unwrap();
            assert_eq!((q.method.as_str(), q.path.as_str(), q.query.get("limit").map(String::as_str)), ("GET", "/v1/aggregates/Account/A1", Some("2")));
        }
        if name == "request-txn" {
            let q = wire::request(&body).unwrap();
            assert_eq!((q.method.as_str(), q.path.as_str(), q.body.as_slice()), ("POST", "/v1/txn", b"{}".as_slice()));
        }
    }
}

#[test]
fn headers_that_cannot_be_frames_are_refused_and_cut_frames_wait() {
    let v = vectors();
    for c in v["refusals"].as_array().unwrap() {
        let e = wire::parse(&unhex(&c["bytes"]), c["max_frame"].as_u64().unwrap() as u32).expect_err(c["name"].as_str().unwrap());
        assert_eq!(e.code, c["code"].as_str().unwrap(), "{}", c["name"]);
    }
    for c in v["incomplete"].as_array().unwrap() {
        assert!(wire::parse(&unhex(&c["bytes"]), c["max_frame"].as_u64().unwrap() as u32).unwrap().is_none(), "{}", c["name"]);
    }
}
