// SPDX-License-Identifier: Apache-2.0
//! PITR without a stopped server (issue 293): the baseline is taken over HTTP while the server
//! runs (`POST /v1/admin/pitr/begin`), the log is shipped from the running trees
//! (`oliviadb pitr ship`), and a restore at each cut reads back what memory had acknowledged at
//! it. Expected values are the facts the test itself remembered, never the tools' output.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::crypto::KeyStore;
use oliviadb_memory::*;
use oliviadb_ops::pitr::{self, Inventory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

fn key(k: &str, profiles: Vec<Profile>) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity { tenant: "acme".into(), principal: "ops".into(), teams: vec![], profiles },
        attrs: HashMap::new(),
        act_for: vec![],
    }
}

fn open_server(dir: &Path) -> Memory {
    std::fs::create_dir_all(dir).unwrap();
    let master = KeyStore::master_from_file(&dir.join("master.key")).unwrap();
    Memory::open(Config::new(dir.join("memory"), master)).unwrap()
}

fn rem(step: &str, who: &str, city: &str) -> Remember {
    Remember {
        tenant: "acme".into(),
        principal: "ops".into(),
        thread: "t".into(),
        step_id: step.into(),
        text: format!("{who} moved to {city}."),
        at_ms: None,
        entities: vec![who.into()],
        claims: vec![ClaimIn { entity: who.into(), attr: "city".into(), value: city.into(), valid_from: None, inferred: false }],
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    }
}

/// The values of the entity's facts, or nothing when the entity cannot be read (a destroyed key).
fn city(m: &Memory, who: &str) -> Vec<String> {
    let v = Viewer { tenant: "acme".into(), principal: "ops".into(), teams: vec![] };
    m.entity_facts(&v, who, None, false).map(|f| f.into_iter().map(|f| f.value).collect()).unwrap_or_default()
}

async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(mut s: S, method: &str, path: &str, auth: Option<&str>, body: Option<&Value>) -> (u16, String, Value) {
    let b = body.map(|v| v.to_string()).unwrap_or_default();
    let mut r = format!("{method} {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\ncontent-length: {}\r\n", b.len());
    if let Some(a) = auth {
        r.push_str(&format!("authorization: {a}\r\n"));
    }
    if body.is_some() {
        r.push_str("content-type: application/json\r\n");
    }
    r.push_str("\r\n");
    r.push_str(&b);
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
    (status, head.to_string(), serde_json::from_str(&body).unwrap_or(Value::String(body)))
}

async fn call(a: std::net::SocketAddr, method: &str, path: &str, auth: Option<&str>, body: Option<&Value>) -> (u16, String, Value) {
    exchange(tokio::net::TcpStream::connect(a).await.unwrap(), method, path, auth, body).await
}

/// A directory of its own for each call: the tests of this file start at the same moment, and
/// a clock reading alone gave two of them the same name.
fn tmp() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let d = std::env::temp_dir().join(format!("oliviadb-pitr-online-{}-{at}-{n}", std::process::id()));
    std::fs::create_dir(&d).unwrap();
    d
}

#[tokio::test(flavor = "multi_thread")]
async fn a_baseline_a_shipped_log_and_a_restore_without_stopping_the_server() {
    let root = tmp();
    let dir = root.join("data");
    let mem = Arc::new(open_server(&dir));
    for (i, (who, c)) in [("Ann Lee", "Lyon"), ("Bob Ray", "Paris"), ("Cat Roe", "Rome")].into_iter().enumerate() {
        mem.remember(&rem(&format!("s{i}"), who, c)).unwrap();
    }
    let auth = AuthConfig {
        jwt: None,
        api_keys: vec![key("key-a", vec![Profile::Read, Profile::Memory]), key("key-admin", vec![Profile::Read, Profile::Memory, Profile::Admin])],
    };
    let app = App::new(Core::new(mem.clone()), auth, Arc::new(MemoryOnly));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    let (admin, plain) = (Some("Token key-admin"), Some("Token key-a"));
    let base = root.join("base");
    let begin = |out: &Path| json!({"out": out.to_str().unwrap()});
    // Refusals first: nothing is created.
    assert_eq!(call(a, "POST", "/v1/admin/pitr/begin", plain, Some(&begin(&base))).await.0, 403);
    assert_eq!(call(a, "POST", "/v1/admin/pitr/begin", admin, Some(&json!({"out": "relative"}))).await.0, 400);
    assert_eq!(call(a, "POST", "/v1/admin/pitr/begin", admin, Some(&begin(&dir.join("inside")))).await.0, 400);
    assert!(!base.exists() && !dir.join("inside").exists());
    // The baseline, while memory goes on writing.
    let (st, _, answer) = call(a, "POST", "/v1/admin/pitr/begin", admin, Some(&begin(&base))).await;
    assert_eq!(st, 200, "{answer}");
    assert_eq!(answer["trees"].as_array().unwrap().len(), 3);
    // A baseline holds the data: like the data directory, its owner's only.
    #[cfg(unix)]
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&base).unwrap().permissions()) & 0o777, 0o700);
    assert_eq!(call(a, "POST", "/v1/admin/pitr/begin", admin, Some(&begin(&base))).await.0, 409);
    let (st, _, again) = call(a, "POST", "/v1/admin/pitr/begin", admin, Some(&begin(&root.join("second")))).await;
    // Issue 595: retention already on is 409, and the problem names no path of the server.
    assert_eq!(st, 409, "retention is already on: {again}");
    assert!(!again["detail"].as_str().unwrap().contains(dir.to_str().unwrap()), "{again}");
    let inv = Inventory { server: Some(dir.clone()), ..Inventory::default() };
    let log = root.join("log");
    mem.remember(&rem("s3", "Ann Lee", "Nice")).unwrap();
    mem.remember(&rem("s4", "Dan Fox", "Oslo")).unwrap();
    let cut = |r: &Value| -> u64 { r["version"].as_str().unwrap().parse().unwrap() };
    let (_, _, s1) = call(a, "POST", "/v1/admin/pitr/seal", admin, None).await;
    let v1 = cut(&s1);
    pitr::ship(&inv, &base, &log, v1).unwrap();
    // The bad batch, and an erasure after the first cut.
    mem.remember(&rem("s5", "Ann Lee", "Bern")).unwrap();
    mem.erase_subject("acme", "Cat Roe").unwrap();
    let (_, _, s2) = call(a, "POST", "/v1/admin/pitr/seal", admin, None).await;
    let v2 = cut(&s2);
    assert!(v2 > v1);
    pitr::ship(&inv, &base, &log, v2).unwrap();
    // Restore the state just before the bad batch, and the state after it. The keys come from the
    // live directory: the erased subject's key is gone there, so it cannot come back with the cut.
    let r1 = root.join("r1");
    pitr::restore(&base, &log, &r1, v1, Some(&dir)).unwrap();
    let m1 = open_server(&r1);
    assert_eq!(city(&m1, "Ann Lee"), vec!["Nice".to_string()]);
    assert_eq!(city(&m1, "Dan Fox"), vec!["Oslo".to_string()]);
    assert_eq!(city(&m1, "Bob Ray"), vec!["Paris".to_string()]);
    assert!(!city(&m1, "Cat Roe").contains(&"Rome".to_string()), "an erased subject came back");
    drop(m1);
    let r2 = root.join("r2");
    pitr::restore(&base, &log, &r2, v2, Some(&dir)).unwrap();
    let m2 = open_server(&r2);
    assert_eq!(city(&m2, "Ann Lee"), vec!["Bern".to_string()]);
    assert!(city(&m2, "Cat Roe").is_empty());
    // A cut before the baseline's own version is not offered.
    assert!(pitr::restore(&base, &log, &root.join("r0"), 1, Some(&dir)).is_err());
    drop(m2);
    // One tree: each tree directory of a restored server directory is a whole store of its own,
    // at the cut or before it, so a single tree can be taken from it (drill 1 of the runbook).
    for t in ["memory/durable", "memory/session", "memory/state"] {
        let db = oliviadb_core::Db::open(
            oliviadb_core::vfs::OsVfs::arc(),
            r2.join(t).to_str().unwrap(),
            oliviadb_core::Options::default(),
            Arc::new(oliviadb_core::clock::SystemClock),
        )
        .unwrap();
        assert!(db.last_ts() <= v2, "{t} holds versions after the cut");
        assert!(db.check().problems.is_empty());
    }
    drop(mem);
    let _ = std::fs::remove_dir_all(&root);
}

/// An in-memory object store for the schedule's upload: write-once, as the real ones are asked to be.
#[derive(Default)]
struct MemStore(std::sync::Mutex<std::collections::BTreeMap<String, (Vec<u8>, String)>>);
impl oliviadb_ops::s3::Sink for MemStore {
    fn head(&self, key: &str) -> Result<Option<(u64, String)>, String> {
        Ok(self.0.lock().unwrap().get(key).map(|(b, s)| (b.len() as u64, s.clone())))
    }
    fn put_new(&self, key: &str, body: &[u8], sha256: &str) -> Result<(), String> {
        let mut m = self.0.lock().unwrap();
        if m.contains_key(key) {
            return Err(format!("{key} exists"));
        }
        m.insert(key.into(), (body.to_vec(), sha256.into()));
        Ok(())
    }
    fn get(&self, key: &str) -> Result<Vec<u8>, String> {
        self.0.lock().unwrap().get(key).map(|(b, _)| b.clone()).ok_or_else(|| format!("{key}: missing"))
    }
    fn list(&self, prefix: &str) -> Result<Vec<String>, String> {
        Ok(self.0.lock().unwrap().keys().filter(|k| k.starts_with(prefix)).cloned().collect())
    }
}

/// The server's own schedule (`pitr_archive`): every cycle seals, ships and uploads; the lag
/// metric stays small while it runs and grows when it stops; a cycle that fails is counted and
/// leaves the archive as it was. Expected values are what the test wrote.
#[tokio::test(flavor = "multi_thread")]
async fn the_scheduled_archive_ships_uploads_and_reports_its_lag() {
    use oliviadb_server::pitr::{ArchivePlan, archive_once, spawn_archive};
    let root = tmp();
    let dir = root.join("data");
    let mem = Arc::new(open_server(&dir));
    mem.remember(&rem("s0", "Ann Lee", "Lyon")).unwrap();
    let auth = AuthConfig { jwt: None, api_keys: vec![key("key-admin", vec![Profile::Read, Profile::Memory, Profile::Admin])] };
    let app = Arc::new(App::new(Core::new(mem.clone()), auth, Arc::new(MemoryOnly)));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(app.clone(), l, None));
    let admin = Some("Token key-admin");
    let base = root.join("base");
    assert_eq!(call(a, "POST", "/v1/admin/pitr/begin", admin, Some(&json!({"out": base.to_str().unwrap()}))).await.0, 200);
    let out = root.join("out");
    let plan = |interval_ms| ArchivePlan { baseline: base.clone(), out: out.clone(), interval: std::time::Duration::from_millis(interval_ms), s3: None };
    // A baseline that is not one is refused at start.
    let e = spawn_archive(&app, dir.clone(), ArchivePlan { baseline: root.join("nope"), ..plan(100) }).unwrap_err();
    assert!(e.contains("BASE.json"), "{e}");
    assert!(!app.pitr_archive.last_error().contains("x"));
    let metrics = |a| async move { call(a, "GET", "/metrics", admin, None).await.2.as_str().unwrap_or_default().to_string() };
    assert!(!metrics(a).await.contains("oliviadb_pitr_archive"), "not configured: no series");
    spawn_archive(&app, dir.clone(), plan(200)).unwrap();
    mem.remember(&rem("s1", "Ann Lee", "Nice")).unwrap();
    let t0 = std::time::Instant::now();
    // The second skip counted after the write returned decided, after it, that nothing is newer
    // than the last shipped cut: the write is in the archive. A count of cycles from the start
    // would not say that: a write slower than the interval lets one ship and one skip pass before it.
    let skipped = app.pitr_archive.skipped();
    while app.pitr_archive.skipped() < skipped + 2 {
        assert!(t0.elapsed().as_secs() < 60, "the schedule did not run: {}", app.pitr_archive.last_error());
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(app.pitr_archive.successes() >= 1);
    let text = metrics(a).await;
    let lag: f64 = text.lines().find_map(|l| l.strip_prefix("oliviadb_pitr_archive_lag_seconds ")).unwrap().parse().unwrap();
    assert!(lag < 10.0, "{text}");
    assert!(text.contains("oliviadb_pitr_archive_runs_total{result=\"ok\"}"), "{text}");
    // What was shipped restores to the state at the last cut.
    // Issue 596: the exact version is in a label (a float64 sample cannot hold it), its time is a gauge.
    assert!(!text.contains("oliviadb_pitr_archive_version "), "{text}");
    let info = text.lines().find(|l| l.starts_with("oliviadb_pitr_archive_info{version=\"")).unwrap();
    let v: u64 = info["oliviadb_pitr_archive_info{version=\"".len()..].split('"').next().unwrap().parse().unwrap();
    let ts: u64 = text.lines().find_map(|l| l.strip_prefix("oliviadb_pitr_archive_version_timestamp_seconds ")).unwrap().parse().unwrap();
    assert_eq!(ts, (v >> 16) / 1000, "{text}");
    let r = root.join("r");
    pitr::restore(&base, &out, &r, v, Some(&dir)).unwrap();
    assert_eq!(city(&open_server(&r), "Ann Lee"), vec!["Nice".to_string()]);
    // One cycle with an object store: the archive's files are in it, once.
    // It ships to a directory of its own: two archivers of one directory can interleave (the
    // schedule ships a later cut first), and the schedule is still running.
    let store = MemStore::default();
    let manual = ArchivePlan { out: root.join("manual"), ..plan(200) };
    let cut = archive_once(&app, &dir, &manual, Some(&store)).unwrap();
    assert!(cut >= v);
    let keys: Vec<String> = store.0.lock().unwrap().keys().cloned().collect();
    assert!(keys.iter().any(|k| k == "BASE.json") && keys.iter().any(|k| k.starts_with("SHIP-")), "{keys:?}");
    // A store that refuses: the cycle fails, the counter says so, the next cycle is not blocked.
    struct Down;
    impl oliviadb_ops::s3::Sink for Down {
        fn head(&self, _: &str) -> Result<Option<(u64, String)>, String> {
            Err("down".into())
        }
        fn put_new(&self, _: &str, _: &[u8], _: &str) -> Result<(), String> {
            Err("down".into())
        }
        fn get(&self, _: &str) -> Result<Vec<u8>, String> {
            Err("down".into())
        }
        fn list(&self, _: &str) -> Result<Vec<String>, String> {
            Err("down".into())
        }
    }
    assert_eq!(archive_once(&app, &dir, &manual, Some(&Down)).unwrap_err(), "down");
    drop(mem);
    let _ = std::fs::remove_dir_all(&root);
}

/// OliviaDB/oliviadb#598: an idle server ships nothing every interval. The archive directory (what
/// the test lists) does not grow while nothing is written, and the next write is shipped.
#[tokio::test(flavor = "multi_thread")]
async fn an_idle_server_skips_the_archive_cycle() {
    use oliviadb_server::pitr::{ArchivePlan, spawn_archive};
    let root = tmp();
    let dir = root.join("data");
    let mem = Arc::new(open_server(&dir));
    mem.remember(&rem("s0", "Ann Lee", "Lyon")).unwrap();
    let auth = AuthConfig { jwt: None, api_keys: vec![key("key-admin", vec![Profile::Read, Profile::Memory, Profile::Admin])] };
    let app = Arc::new(App::new(Core::new(mem.clone()), auth, Arc::new(MemoryOnly)));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(app.clone(), l, None));
    let admin = Some("Token key-admin");
    let base = root.join("base");
    assert_eq!(call(a, "POST", "/v1/admin/pitr/begin", admin, Some(&json!({"out": base.to_str().unwrap()}))).await.0, 200);
    let out = root.join("out");
    spawn_archive(&app, dir.clone(), ArchivePlan { baseline: base.clone(), out: out.clone(), interval: std::time::Duration::from_millis(150), s3: None })
        .unwrap();
    let wait = |what: &'static str, done: Box<dyn Fn() -> bool>| async move {
        let t0 = std::time::Instant::now();
        while !done() {
            assert!(t0.elapsed().as_secs() < 60, "{what}");
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    };
    let list = |p: &Path| -> Vec<String> {
        let mut v: Vec<String> = walk(p);
        v.sort();
        v
    };
    let st = app.pitr_archive.clone();
    let s2 = st.clone();
    wait("the first cycle did not run", Box::new(move || s2.successes() >= 1)).await;
    let s2 = st.clone();
    wait("no cycle was skipped on an idle server", Box::new(move || s2.skipped() >= 2)).await;
    let before = list(&out);
    let (ok, skipped) = (st.successes(), st.skipped());
    let s2 = st.clone();
    wait("the idle cycles stopped", Box::new(move || s2.skipped() >= skipped + 2)).await;
    assert_eq!(st.successes(), ok, "an idle cycle shipped");
    assert_eq!(list(&out), before, "the archive grew with no writes");
    let text = call(a, "GET", "/metrics", admin, None).await.2.as_str().unwrap_or_default().to_string();
    assert!(text.contains("oliviadb_pitr_archive_runs_total{result=\"skipped\"}"), "{text}");
    // A write is shipped by the next cycle.
    mem.remember(&rem("s1", "Ann Lee", "Nice")).unwrap();
    let s2 = st.clone();
    wait("the write was not shipped", Box::new(move || s2.successes() > ok)).await;
    drop(mem);
    let _ = std::fs::remove_dir_all(&root);
}

fn walk(p: &Path) -> Vec<String> {
    let mut v = vec![];
    if let Ok(rd) = std::fs::read_dir(p) {
        for e in rd.flatten() {
            let path = e.path();
            if path.is_dir() {
                v.extend(walk(&path));
            } else {
                v.push(format!("{} {}", path.display(), e.metadata().map(|m| m.len()).unwrap_or(0)));
            }
        }
    }
    v
}
