// SPDX-License-Identifier: Apache-2.0
//! Two `ref` fields of one record to the same target (OliviaDB/oliviadb#489): the delete of the
//! target obeys the strictest `on delete` rule of the two (restrict over cascade over keep),
//! whatever the order of the fields, for a root and for a child node. Expected results follow from
//! docs/schema-language.md "References", not from an earlier run.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema twoefs version 1
aggregate T { key id: string(4)
  1 name: string(8) }
aggregate Srr { key id: string(4)
  1 a: ref T on delete restrict
  2 b: ref T on delete restrict
}
aggregate Prr { key id: string(4)
  child Item [n: string(4)] unique {
    1 a: ref T on delete restrict
    2 b: ref T on delete restrict
  }
}
aggregate Src { key id: string(4)
  1 a: ref T on delete restrict
  2 b: ref T on delete cascade
}
aggregate Prc { key id: string(4)
  child Item [n: string(4)] unique {
    1 a: ref T on delete restrict
    2 b: ref T on delete cascade
  }
}
aggregate Srk { key id: string(4)
  1 a: ref T on delete restrict
  2 b: ref T on delete keep
}
aggregate Prk { key id: string(4)
  child Item [n: string(4)] unique {
    1 a: ref T on delete restrict
    2 b: ref T on delete keep
  }
}
aggregate Scr { key id: string(4)
  1 a: ref T on delete cascade
  2 b: ref T on delete restrict
}
aggregate Pcr { key id: string(4)
  child Item [n: string(4)] unique {
    1 a: ref T on delete cascade
    2 b: ref T on delete restrict
  }
}
aggregate Scc { key id: string(4)
  1 a: ref T on delete cascade
  2 b: ref T on delete cascade
}
aggregate Pcc { key id: string(4)
  child Item [n: string(4)] unique {
    1 a: ref T on delete cascade
    2 b: ref T on delete cascade
  }
}
aggregate Sck { key id: string(4)
  1 a: ref T on delete cascade
  2 b: ref T on delete keep
}
aggregate Pck { key id: string(4)
  child Item [n: string(4)] unique {
    1 a: ref T on delete cascade
    2 b: ref T on delete keep
  }
}
aggregate Skr { key id: string(4)
  1 a: ref T on delete keep
  2 b: ref T on delete restrict
}
aggregate Pkr { key id: string(4)
  child Item [n: string(4)] unique {
    1 a: ref T on delete keep
    2 b: ref T on delete restrict
  }
}
aggregate Skc { key id: string(4)
  1 a: ref T on delete keep
  2 b: ref T on delete cascade
}
aggregate Pkc { key id: string(4)
  child Item [n: string(4)] unique {
    1 a: ref T on delete keep
    2 b: ref T on delete cascade
  }
}
aggregate Skk { key id: string(4)
  1 a: ref T on delete keep
  2 b: ref T on delete keep
}
aggregate Pkk { key id: string(4)
  child Item [n: string(4)] unique {
    1 a: ref T on delete keep
    2 b: ref T on delete keep
  }
}
profile loader for service "loader" {
  consistency strong
  txn scope cross
  insert T
  get T/{id}
  update T/{id}
  delete T/{id}
  insert Srr
  get Srr/{id}
  delete Srr/{id}
  insert Prr
  insert Prr/{id}/Item
  get Prr/{id}/Item/{n}
  delete Prr/{id}/Item/{n}
  insert Src
  get Src/{id}
  delete Src/{id}
  insert Prc
  insert Prc/{id}/Item
  get Prc/{id}/Item/{n}
  delete Prc/{id}/Item/{n}
  insert Srk
  update Srk/{id}
  get Srk/{id}
  delete Srk/{id}
  insert Prk
  insert Prk/{id}/Item
  get Prk/{id}/Item/{n}
  delete Prk/{id}/Item/{n}
  insert Scr
  get Scr/{id}
  delete Scr/{id}
  insert Pcr
  insert Pcr/{id}/Item
  get Pcr/{id}/Item/{n}
  delete Pcr/{id}/Item/{n}
  insert Scc
  get Scc/{id}
  delete Scc/{id}
  insert Pcc
  insert Pcc/{id}/Item
  get Pcc/{id}/Item/{n}
  delete Pcc/{id}/Item/{n}
  insert Sck
  get Sck/{id}
  delete Sck/{id}
  insert Pck
  insert Pck/{id}/Item
  get Pck/{id}/Item/{n}
  delete Pck/{id}/Item/{n}
  insert Skr
  get Skr/{id}
  delete Skr/{id}
  insert Pkr
  insert Pkr/{id}/Item
  get Pkr/{id}/Item/{n}
  delete Pkr/{id}/Item/{n}
  insert Skc
  get Skc/{id}
  delete Skc/{id}
  insert Pkc
  insert Pkc/{id}/Item
  get Pkc/{id}/Item/{n}
  delete Pkc/{id}/Item/{n}
  insert Skk
  get Skk/{id}
  delete Skk/{id}
  insert Pkk
  insert Pkk/{id}/Item
  get Pkk/{id}/Item/{n}
  delete Pkk/{id}/Item/{n}
}
"#;

fn key(k: &str, principal: &str, profiles: Vec<Profile>) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity { tenant: "acme".into(), principal: principal.into(), teams: vec![], profiles },
        attrs: HashMap::new(),
        act_for: vec![],
    }
}

async fn start(name: &str) -> std::net::SocketAddr {
    let d = std::env::temp_dir().join(format!("oliviadb-server-two-refs-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-7"))).unwrap());
    let auth = AuthConfig {
        jwt: None,
        api_keys: vec![
            key("k-loader", "loader", vec![Profile::Read, Profile::Memory]),
            key("k-ops", "ops", vec![Profile::Read, Profile::Admin]),
            key("k-ops2", "ops2", vec![Profile::Read, Profile::Admin]),
        ],
    };
    let ap = AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap();
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly)).with_profiles(ap).with_native_data().unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    a
}

async fn call(a: std::net::SocketAddr, method: &str, path: &str, k: &str, body: Option<Value>) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.map(|v| v.to_string()).unwrap_or_default();
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\nauthorization: Token {k}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    let status: u16 = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, serde_json::from_str(rest).unwrap_or(Value::String(rest.to_string())))
}

async fn put(a: std::net::SocketAddr, path: &str, fields: Value) {
    let (st, v) = call(a, "POST", &format!("/v1/aggregates/{path}"), "k-loader", Some(json!({"fields": fields}))).await;
    assert_eq!(st, 201, "{path}: {v}");
}

async fn status(a: std::net::SocketAddr, path: &str) -> u16 {
    call(a, "GET", &format!("/v1/aggregates/{path}"), "k-loader", None).await.0
}

const RULES: [&str; 3] = ["restrict", "cascade", "keep"];

#[tokio::test(flavor = "multi_thread")]
async fn the_strictest_on_delete_rule_of_two_refs_to_one_target_applies() {
    let a = start("nine").await;
    for ra in RULES {
        for rb in RULES {
            let n = format!("{}{}", &ra[..1], &rb[..1]);
            let restrict = ra == "restrict" || rb == "restrict";
            let cascade = ra == "cascade" || rb == "cascade";
            for (agg, rec) in [(format!("S{n}"), format!("S{n}/X1")), (format!("P{n}"), format!("P{n}/X1/Item/I1"))] {
                put(a, &format!("T/{agg}"), json!({"name": "t"})).await;
                if agg.starts_with('P') {
                    put(a, &format!("{agg}/X1"), json!({})).await;
                }
                put(a, &rec, json!({"a": agg.clone(), "b": agg.clone()})).await;
                let (st, v) = call(a, "DELETE", &format!("/v1/aggregates/T/{agg}"), "k-loader", None).await;
                let case = format!("{agg}: a {ra}, b {rb}");
                if restrict {
                    assert_eq!(st, 409, "{case}: {v}");
                    assert_eq!(status(a, &format!("T/{agg}")).await, 200, "{case}: the target stays");
                    assert_eq!(status(a, &rec).await, 200, "{case}: the referrer stays");
                } else {
                    assert_eq!(st, 200, "{case}: {v}");
                    assert_eq!(status(a, &rec).await, if cascade { 404 } else { 200 }, "{case}");
                }
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_one_of_two_refs_keeps_the_other_protected() {
    let a = start("change").await;
    put(a, "T/T1", json!({"name": "t"})).await;
    put(a, "T/T2", json!({"name": "t"})).await;
    put(a, "Srk/X1", json!({"a": "T1", "b": "T1"})).await;
    // `a` (restrict) moves away: `b` (keep) still points to T1, so T1 may go.
    let (st, v) = call(a, "PATCH", "/v1/aggregates/Srk/X1", "k-loader", Some(json!({"fields": {"a": "T2"}}))).await;
    assert_eq!(st, 200, "{v}");
    // `b` moves away too: T2 is protected by `a`.
    let (st, v) = call(a, "DELETE", "/v1/aggregates/T/T2", "k-loader", None).await;
    assert_eq!(st, 409, "{v}");
    // `a` moves back to T1 while `b` moves to T2: T1 is protected.
    let (st, v) = call(a, "PATCH", "/v1/aggregates/Srk/X1", "k-loader", Some(json!({"fields": {"a": "T1", "b": "T2"}}))).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) = call(a, "DELETE", "/v1/aggregates/T/T1", "k-loader", None).await;
    assert_eq!(st, 409, "{v}");
}
