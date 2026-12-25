// SPDX-License-Identifier: Apache-2.0
//! Native Protocol §§5–6 and Schema §6.2: an alternate store must not bypass the
//! typed handler or acknowledge staged transaction results on a backend error.
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{AuthConfig, Caller};
use oliviadb_server::native::keys::{Kvs, Src};
use oliviadb_server::native::store::{Body, ReadBody, Store, Transaction};
use oliviadb_server::{AccessProfiles, App, MemoryOnly, Problem, native};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
struct Data {
    rows: BTreeMap<Vec<u8>, Vec<u8>>,
    version: u64,
}

impl Src for Data {
    fn get(&mut self, k: &[u8]) -> Result<Option<Vec<u8>>, Problem> {
        Ok(self.rows.get(k).cloned())
    }

    fn scan(&mut self, start: &[u8], end: Option<&[u8]>) -> Result<Kvs, Problem> {
        Ok(self.rows.range(start.to_vec()..).take_while(|(k, _)| end.is_none_or(|e| k.as_slice() < e)).map(|(k, v)| (k.clone(), v.clone())).collect())
    }
}

impl Transaction for Data {
    fn read_ts(&self) -> u64 {
        self.version
    }
    fn get_at(&mut self, _: &[u8], _: u64) -> Result<Option<Option<Vec<u8>>>, Problem> {
        Err(Problem::new(501, "not-implemented", "test store history"))
    }
    fn put(&mut self, k: &[u8], v: &[u8]) -> Result<(), Problem> {
        self.rows.insert(k.to_vec(), v.to_vec());
        Ok(())
    }
    fn delete(&mut self, k: &[u8]) -> Result<(), Problem> {
        self.rows.remove(k);
        Ok(())
    }
    fn write_bytes(&self) -> usize {
        self.rows.iter().map(|(k, v)| k.len() + v.len()).sum()
    }
}

#[derive(Default)]
struct Backend {
    data: Mutex<Data>,
    unknown: std::sync::atomic::AtomicBool,
}

impl Store for Backend {
    fn confirm(&self) -> Result<(), Problem> {
        Ok(())
    }

    fn read(&self, body: &mut ReadBody<'_>) -> Result<(), Problem> {
        let mut data = self.data.lock().unwrap();
        let version = data.version;
        body(&mut *data, version)
    }

    fn transact(&self, body: &mut Body<'_>) -> Result<oliviadb_core::otx::TxReport, Problem> {
        let mut data = self.data.lock().unwrap();
        let mut next = data.clone();
        body(&mut next)?;
        if self.unknown.swap(false, std::sync::atomic::Ordering::Relaxed) {
            return Err(Problem::outcome_unknown(None, "injected lost commit reply"));
        }
        next.version += 1;
        let version = next.version;
        *data = next;
        Ok(oliviadb_core::otx::TxReport { version, attempts: 1, pessimistic: 0 })
    }
}

#[test]
fn aggregate_requests_use_one_alternate_store_including_layouts_and_reads() {
    let schema = oliviadb_schema::load(
        r#"schema seam version 1
aggregate Reg {
  key id: int32
  1 val: int32
}
profile p for service "test" {
  get Reg/{id}
  list Reg
  insert Reg
  update Reg/{id}
  txn scope cross max 4 records
}
"#,
    )
    .unwrap();
    let dir = std::env::temp_dir().join(format!("oliviadb-native-store-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mem = Arc::new(Memory::open(Config::new(&dir, oliviadb_testkit::key("backend-seam"))).unwrap());
    let app = || {
        App::new(Core::new(mem.clone()), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(schema.clone(), false).unwrap())
    };
    let caller = Caller {
        key_id: None,
        identity: Identity { tenant: "t".into(), principal: "test".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs: HashMap::new(),
        method: "test",
    };
    let backend = Arc::new(Backend::default());
    let n = app().with_native_store(backend.clone()).unwrap();
    let request = |a: &App, m, p, b: &str| native::handle(a, &caller, m, p, &BTreeMap::new(), b.as_bytes()).unwrap();
    let commit = |a: &App| {
        request(
            a,
            "POST",
            "/v1/txn",
            r#"{"ops":[
        {"op":"insert","path":"Reg/9","fields":{"val":99}},
        {"op":"insert","path":"Reg/-2","fields":{"val":11}},
        {"op":"read","path":"Reg"},
        {"op":"read","path":"Reg/3"}]}"#,
        )
    };
    backend.unknown.store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(commit(&n).unwrap_err().kind, "outcome-unknown");
    assert_eq!(request(&n, "GET", "/v1/aggregates/Reg/9", "").unwrap_err().status, 404);
    let result = commit(&n).unwrap().1;
    let nodes = &result["results"][2]["value"]["nodes"];
    assert_eq!(nodes[0]["fields"]["val"], 11);
    assert_eq!(nodes[1]["fields"]["val"], 99);
    assert!(result["results"][3]["value"].is_null());
    let n = app().with_native_store(backend).unwrap();
    assert_eq!(request(&n, "GET", "/v1/aggregates/Reg/9", "").unwrap().1["fields"]["val"], 99);
    let local = app().with_native_data().unwrap();
    assert_eq!(request(&local, "GET", "/v1/aggregates/Reg/9", "").unwrap_err().status, 404);
    // `read` is a transaction operation of the built-in store too (#313: the OpenAPI document lists it).
    assert_eq!(commit(&local).unwrap().0, 200);
    drop((local, n, mem));
    std::fs::remove_dir_all(dir).unwrap();
}

/// A limit, stated in docs/proposals.md ("Limits"): proposals are kept in the built-in native
/// store, so a server whose native data sit in an alternate store answers every proposals
/// route with 501 `not-implemented` and does not store anything there.
#[test]
fn proposals_are_not_supported_by_an_alternate_store() {
    let schema = oliviadb_schema::load(
        r#"schema seam version 1
aggregate Reg {
  key id: int32
  1 val: int32
}
profile ag for agent "agent" {
  get Reg/{id}
  propose update Reg/{id}
}
profile p for service "test" {
  get Reg/{id}
  approve proposals of ag
}
"#,
    );
    let schema = schema.unwrap();
    let dir = std::env::temp_dir().join(format!("oliviadb-native-store-proposals-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let mem = Arc::new(Memory::open(Config::new(&dir, oliviadb_testkit::key("backend-seam-2"))).unwrap());
    let backend = Arc::new(Backend::default());
    let app = App::new(Core::new(mem.clone()), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(schema, false).unwrap())
        .with_native_store(backend)
        .unwrap();
    let caller = Caller {
        key_id: None,
        identity: Identity { tenant: "t".into(), principal: "test".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs: HashMap::new(),
        method: "test",
    };
    let body = br#"{"reason":"r","ops":[{"op":"update","path":"Reg/1","fields":{"val":2}}]}"#;
    for (m, p, b) in
        [("POST", "/v1/proposals", &body[..]), ("GET", "/v1/proposals", b""), ("GET", "/v1/proposals/x", b""), ("POST", "/v1/proposals/x/approve", b"{}")]
    {
        let e = native::handle(&app, &caller, m, p, &BTreeMap::new(), b).unwrap().unwrap_err();
        assert_eq!((e.status, e.kind), (501, "not-implemented"), "{m} {p}");
    }
    drop((app, mem));
    std::fs::remove_dir_all(dir).unwrap();
}
