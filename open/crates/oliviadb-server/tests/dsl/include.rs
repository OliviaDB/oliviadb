// SPDX-License-Identifier: Apache-2.0
//! Include of API 2 (spec sdk-dsl 3.7) against a server; the same steps and expectations, worked out by
//! hand from the data of dsl_server::start_include, as include.py, include.ts and Include.java.

use books_lister_v2 as lister;
use books_plain_v2 as plain;
use oliviadb::v2::db::Db;
use oliviadb::v2::Snapshot;
use std::io::{Read, Write};

fn client(key: &str) -> oliviadb::Client {
    let url = std::env::var("OLIVIADB_URL").unwrap();
    oliviadb::Client::builder([url.as_str()]).api_key(key).build().unwrap()
}

fn rename(name: &str) {
    let url = std::env::var("OLIVIADB_URL").unwrap();
    let addr = url.trim_start_matches("http://");
    let body = format!("{{\"fields\":{{\"name\":\"{name}\"}}}}");
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    write!(
        s,
        "PATCH /v1/aggregates/Customer/K1 HTTP/1.1\r\nhost: test\r\nconnection: close\r\nauthorization: Token k-loader\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    assert!(out.starts_with("HTTP/1.1 200"), "{out}");
}

fn main() {
    let db = Db::new(client("k-ops"));
    let other = Db::new(client("k-poster"));
    let a = lister::list_accounts().limit(5);
    let page = db.list(&a).unwrap();
    let got = db.include(&page, lister::AccountInclude::owner()).unwrap();
    let names: Vec<(&str, &str)> = got.targets.iter().map(|(k, c)| (k.as_str(), c.name.as_str())).collect();
    assert_eq!(names, [("K1", "Ann"), ("K2", "Bob")]);
    assert!(got.one_state);
    assert_eq!(got.failed.keys().collect::<Vec<_>>(), ["K3"]);
    assert_eq!(got.failed["K3"].status(), Some(404));
    assert_eq!(got.get(page.items[0].owner.as_ref().unwrap()).unwrap().name, "Ann");
    assert!(page.items[3].owner.is_none());
    // A target of a child type: the reference names both levels.
    let last = db.include(&page, lister::AccountInclude::last()).unwrap();
    assert_eq!(last.get(page.items[0].last.as_ref().unwrap()).unwrap().note, "first");
    assert_eq!(last.targets.keys().collect::<Vec<_>>(), ["A2/1"]);
    assert!(last.failed.is_empty());

    // The targets are read at the page's version, or as they are now when the profile has no as_of.
    let old = other.list(&plain::list_accounts().limit(5)).unwrap();
    let page = db.list(&a).unwrap();
    rename("Zed");
    assert_eq!(db.include(&page, lister::AccountInclude::owner()).unwrap().targets["K1"].name, "Ann");
    let now = other.include(&old, plain::AccountInclude::owner()).unwrap();
    assert_eq!(now.targets["K1"].name, "Zed");
    assert!(!now.one_state);
    rename("Ann");

    // A page whose items name nothing is one state also without as_of.
    let a4 = || plain::AccountKey { id: "A4".into() };
    let empty = other.list(&plain::list_accounts().from(a4()).to(a4())).unwrap();
    let none = other.include(&empty, plain::AccountInclude::owner()).unwrap();
    assert!(none.targets.is_empty() && none.failed.is_empty() && none.one_state);

    // `snapshot` required: no include without as_of.
    let strict = other.list(&plain::list_accounts().limit(2).snapshot(Snapshot::Required)).unwrap();
    let refused = other.include(&strict, plain::AccountInclude::owner()).err().unwrap();
    assert_eq!(refused.status(), Some(403), "{refused}");

    // More targets than one batchGet takes.
    let b = lister::list_accounts().from(lister::AccountKey { id: "B100".into() }).limit(200);
    let page = db.list(&b).unwrap();
    let many = db.include(&page, lister::AccountInclude::owner()).unwrap();
    assert_eq!(many.page.items.len(), 105);
    assert_eq!(many.targets.len(), 105);
    assert_eq!(many.targets["C204"].name, "n204");
    println!("rust include ok");
}
