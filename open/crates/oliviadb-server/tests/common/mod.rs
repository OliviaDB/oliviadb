// SPDX-License-Identifier: Apache-2.0
//! The ledger schema and a caller of its `teller` profile, for the native transaction tests.
#![allow(dead_code)]

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{AuthConfig, Caller};
use oliviadb_server::{AccessProfiles, App, MemoryOnly, Problem};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

pub const SCHEMA: &str = r#"schema ledger version 1
aggregate Account {
  key id: string(4)
  1 balance: decimal(9,2)
  2 next_seq: int64
  3 status: enum { open = "O", closed = "C" }
  4 owner: string(20)
  5 peer: ref Account optional
  child Entry [seq: int64] unique {
    1 amount: decimal(9,2)
    2 tag: string(8)
  }
}
index entry_by_tag on Account/Entry(tag) unique
profile teller for service "svc" {
  get Account/{id}
  get Account/{id}/Entry/{seq}
  insert Account
  update Account/{id} fields(balance, next_seq, status, peer)
  insert Account/{id}/Entry
  list Account/{id}/Entry limit 5
  mask Account.owner partial(2)
}
"#;

pub struct T {
    pub app: App,
    pub caller: Caller,
}

impl T {
    pub fn new(name: &str) -> T {
        T::with_schema(name, SCHEMA)
    }

    pub fn with_schema(name: &str, schema: &str) -> T {
        let d = std::env::temp_dir().join(format!("oliviadb-server-native-txn-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        T::open(&d, schema, "master-9")
    }

    /// The server over the store in `dir`, as after a restart, under the master key `master`.
    pub fn open(dir: &std::path::Path, schema: &str, master: &str) -> T {
        let mem = Arc::new(Memory::open(Config::new(dir, oliviadb_testkit::key(master))).unwrap());
        Self::serve(mem, schema).unwrap()
    }

    /// [`T::open`] where a refused deploy is the answer a test wants.
    pub fn try_open(d: &std::path::Path, schema: &str) -> Result<T, String> {
        Self::serve(Arc::new(Memory::open(Config::new(d, oliviadb_testkit::key("master-9"))).unwrap()), schema)
    }

    /// The server over a memory the test opened itself.
    pub fn serve(mem: Arc<Memory>, schema: &str) -> Result<T, String> {
        let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap())
            .with_native_data()?;
        let caller = Caller {
            key_id: None,
            identity: Identity { tenant: "t".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
            user: None,
            attrs: HashMap::new(),
            method: "api-key",
        };
        Ok(T { app, caller })
    }

    pub fn run(&self, m: &str, p: &str, body: Value) -> Result<Value, Problem> {
        let q: BTreeMap<String, String> = match p.split_once('?') {
            Some((_, qs)) => qs.split('&').filter_map(|kv| kv.split_once('=')).map(|(a, b)| (a.to_string(), b.to_string())).collect(),
            None => BTreeMap::new(),
        };
        let path = p.split('?').next().unwrap();
        let b = if body.is_null() { String::new() } else { body.to_string() };
        oliviadb_server::native::handle(&self.app, &self.caller, m, path, &q, b.as_bytes()).unwrap().map(|(_, v)| v)
    }

    pub fn ok(&self, m: &str, p: &str, body: Value) -> Value {
        self.run(m, p, body).unwrap_or_else(|e| panic!("{m} {p}: {} {}", e.status, e.detail))
    }

    pub fn txn(&self, ops: Value) -> Result<Value, Problem> {
        self.run("POST", "/v1/txn", json!({ "ops": ops }))
    }

    pub fn account(&self, id: &str) {
        self.ok(
            "POST",
            &format!("/v1/aggregates/Account/{id}"),
            json!({"fields": {"balance": "0.00", "next_seq": 0, "status": "open", "owner": "Ada Lovelace", "peer": ""}}),
        );
    }
}

/// `GET path` of a server on the store in `dir`, as an administrator asks it.
pub fn admin_get(dir: &std::path::Path, schema: &str, path: &str) -> Value {
    use std::io::{Read, Write};
    const TOKEN: &str = "fixture-not-a-secret";
    let mem = Arc::new(Memory::open(Config::new(dir, oliviadb_testkit::key("master-9"))).unwrap());
    let identity = Identity { tenant: "t".into(), principal: "op".into(), teams: vec![], profiles: vec![Profile::Admin] };
    let key = oliviadb_server::auth::ApiKey {
        id: None,
        expires_ms: None,
        sha256: oliviadb_server::auth::sha256(TOKEN.as_bytes()),
        identity,
        attrs: Default::default(),
        act_for: vec![],
    };
    let auth = AuthConfig { jwt: None, api_keys: vec![key] };
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let at = listener.local_addr().unwrap();
    rt.spawn(oliviadb_server::serve(Arc::new(app), listener, None));
    let mut conn = std::net::TcpStream::connect(at).unwrap();
    write!(conn, "GET {path} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\nauthorization: Token {TOKEN}\r\n\r\n").unwrap();
    let mut data = String::new();
    conn.read_to_string(&mut data).unwrap();
    serde_json::from_str(data.split_once("\r\n\r\n").unwrap().1).unwrap()
}
