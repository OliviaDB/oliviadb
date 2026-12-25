// SPDX-License-Identifier: Apache-2.0
//! Watching in API 2 (spec sdk-dsl 3.8) against a server; the same writes and expected changes, worked out
//! by hand, as watch.py, watch.ts and Watch.java.

use books_lister_v2 as lister;
use lister::AccountChange;
use oliviadb::dsl::{Change, Op};
use oliviadb::v2::db::Db;
use std::io::{Read, Write};

fn write(method: &str, path: &str, body: &str) {
    let url = std::env::var("OLIVIADB_URL").unwrap();
    let addr = url.trim_start_matches("http://");
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    std::write!(
        s,
        "{method} /v1/aggregates/{path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\nauthorization: Token k-loader\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    assert!(out.starts_with("HTTP/1.1 2"), "{method} {path}: {out}");
}

fn brief(c: &Option<AccountChange>) -> Option<String> {
    c.as_ref().map(|c| match c {
        AccountChange::Account(a) => format!("Account {} {}", a.key.id, a.owner.as_ref().map(|r| r.text()).unwrap_or_else(|| "-".into())),
        AccountChange::Txn(t) => format!("Txn {} {}", t.key.seq, t.note),
    })
}

fn row(c: &Change<AccountChange>) -> (Op, String, Option<String>, Option<String>) {
    (c.op, c.type_.clone(), brief(&c.before), brief(&c.after))
}

fn main() {
    let url = std::env::var("OLIVIADB_URL").unwrap();
    let db = Db::new(oliviadb::Client::builder([url.as_str()]).api_key("k-ops").build().unwrap());
    let mut every = db.changes(lister::watch_accounts(None)).stream().unwrap();
    let a7 = lister::AccountKey { id: "A7".into() };
    let mut one = db.changes(lister::watch_accounts(Some(&a7))).stream().unwrap();
    write("POST", "Account/A6", r#"{"fields":{"owner":"K1"}}"#);
    write("POST", "Account/A7", r#"{"fields":{"owner":"K2"}}"#);
    write("POST", "Account/A6/Txn/1", r#"{"fields":{"note":"t"}}"#);
    write("PATCH", "Account/A6", r#"{"fields":{"owner":"K2"}}"#);
    write("DELETE", "Account/A6/Txn/1", "");
    let s = |x: &str| Some(x.to_string());
    let expected = [
        (Op::Insert, "Account".to_string(), None, s("Account A6 K1")),
        (Op::Insert, "Account".to_string(), None, s("Account A7 K2")),
        (Op::Insert, "Txn".to_string(), None, s("Txn 1 t")),
        (Op::Replace, "Account".to_string(), s("Account A6 K1"), s("Account A6 K2")),
        (Op::Delete, "Txn".to_string(), s("Txn 1 t"), None),
    ];
    let got: Vec<_> = (0..expected.len()).map(|_| row(&every.next().unwrap().unwrap())).collect();
    assert_eq!(got, expected);
    let seen = one.next().unwrap().unwrap();
    assert_eq!((seen.op, seen.path.as_str(), brief(&seen.after)), (Op::Insert, "Account/A7", s("Account A7 K2")));
    // A stream goes on from its position: nothing is left of the writes above.
    let position = every.position().unwrap().to_string();
    write("PATCH", "Account/A7", r#"{"fields":{"owner":"K1"}}"#);
    let mut again = db.changes(lister::watch_accounts(None)).from(&position).stream().unwrap();
    let next = again.next().unwrap().unwrap();
    assert_eq!((next.op, next.path.as_str()), (Op::Replace, "Account/A7"));
    println!("rust watch ok");
}
