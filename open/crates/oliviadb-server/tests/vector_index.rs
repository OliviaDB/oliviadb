// SPDX-License-Identifier: Apache-2.0
//! Aggregate exact cosine kNN: hand-derived neighbors and distances, independent of the
//! index results (cosine distance is 1 - the dot product of unit vectors).

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::text::{Embedder, Reranker};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{AuthConfig, Caller};
use oliviadb_server::native;
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};

const BASE: &str = r#"schema docs version 1
aggregate Doc {
  key id: string(8)
  subject id
  1 title: string(40)
  2 team: string(8)
  child Note [n: int32] unique {
    1 summary: string(40)
    2 private: string(40) pii
    3 topic: string(12)
  }
}
profile editor for service "edit" {
  get Doc/{id}/**
  search Doc by text budget 10000 tokens
  insert Doc
  insert Doc/{id}/Note
  update Doc/{id}/Note/{n}
  delete Doc/{id}/Note/{n}
}
profile restricted for service "limited" {
  rows Doc where team = "red"
  mask Doc/Note.private redact
  mask Doc/Note.topic partial(1)
  get Doc/{id}/Note/{n}
  search Doc by text budget 10000 tokens
}
profile projected for service "projected" {
  get Doc/{id}/Note/{n} fields(summary, topic)
  search Doc by text budget 10000 tokens
}
profile nosearch for service "nosearch" { get Doc/{id}/** }
profile noget for service "noget" { search Doc by text budget 10000 tokens }
"#;
const VECTOR: &str = "index note_vec vector on Doc/Note(summary, private pii) using axes\n";
const PATH: &str = "/v1/vector-search/note_vec";

struct Temp(PathBuf);
impl Temp {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("oliviadb-vector-{name}-{}", std::process::id()));
        std::fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

type EmbedGate = (mpsc::Sender<()>, Mutex<mpsc::Receiver<()>>);

#[derive(Default)]
struct Axes {
    built: AtomicUsize,
    exit_after: Option<usize>,
    gate: Option<EmbedGate>,
}
impl Embedder for Axes {
    fn embed(&self, s: &str) -> Vec<f32> {
        match s {
            "east" => vec![1.0, 0.0],
            "northeast" => vec![3.0, 4.0],
            "north" => vec![0.0, 1.0],
            "west" => vec![-1.0, 0.0],
            s => panic!("unexpected embedding: {s}"),
        }
    }
    fn try_embed_batch(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, String> {
        let prev = self.built.fetch_add(texts.len(), Ordering::Relaxed);
        if prev == 0
            && let Some((entered, release)) = &self.gate
        {
            entered.send(()).unwrap();
            release.lock().unwrap().recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        }
        if self.exit_after.is_some_and(|n| prev >= n) {
            std::process::exit(76);
        }
        Ok(texts.iter().map(|t| self.embed(t)).collect())
    }
    fn dims(&self) -> usize {
        2
    }
    fn model_id(&self) -> &str {
        "axes"
    }
}

struct Rank;
impl Reranker for Rank {
    fn score(&self, text: &str, documents: &[&str]) -> Vec<f32> {
        assert_eq!(text, "east");
        assert!(!documents.iter().any(|d| d.contains('\n')), "masked field reached the reranker");
        documents.iter().map(|s| if *s == "west" { 10.0 } else { 0.0 }).collect()
    }
    fn model_id(&self) -> &str {
        "fixture-rank"
    }
}

fn app(dir: &Path, schema: &str, model: Arc<dyn Embedder>) -> Arc<App> {
    let mut config = Config::new(dir, oliviadb_testkit::key("fixture-vector"));
    config.embedder = model;
    config.reranker = Some(Arc::new(Rank));
    let mem = Arc::new(Memory::open(config).unwrap());
    let schema = oliviadb_schema::load(schema).unwrap();
    Arc::new(
        App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(schema, false).unwrap().with_txn(Default::default(), true).unwrap())
            .with_native_data()
            .unwrap(),
    )
}

fn caller(principal: &str, tenant: &str) -> Caller {
    Caller {
        key_id: None,
        identity: Identity {
            tenant: tenant.into(),
            principal: principal.into(),
            teams: vec![],
            profiles: vec![Profile::Read, Profile::Memory, Profile::Admin],
        },
        user: None,
        attrs: Default::default(),
        method: "vector-test",
    }
}

fn req(app: &App, c: &Caller, method: &str, path: &str, body: Value) -> Result<Value, oliviadb_server::Problem> {
    native::handle(app, c, method, path, &BTreeMap::new(), body.to_string().as_bytes()).unwrap().map(|(_, v)| v)
}
fn post(app: &App, c: &Caller, path: &str, fields: Value) -> Value {
    req(app, c, "POST", &format!("/v1/aggregates/{path}"), json!({"fields": fields})).unwrap()
}
fn knn(app: &App, c: &Caller, body: Value) -> Value {
    req(app, c, "POST", PATH, body).unwrap()
}
fn maintain(app: &App) -> usize {
    app.native.as_ref().unwrap().maintain().unwrap().index_ops
}
fn paths(v: &Value) -> Vec<&str> {
    v["results"].as_array().unwrap().iter().map(|x| x["path"].as_str().unwrap()).collect()
}

#[test]
fn published_example() {
    let dir = Temp::new("example");
    let schema = include_str!("../../../../spec/schema/examples/vector.olv");
    let db = app(&dir.0, schema, Arc::new(Axes::default()));
    let c = caller("catalog", "t");
    post(&db, &c, "Library/Guide", json!({}));
    post(
        &db,
        &c,
        "Library/Guide/Passage/1",
        json!({"title":"Ice safety","body":"Check the thickness of the ice before crossing a frozen lake.","topic":"outdoors"}),
    );
    maintain(&db);
    let response = req(&db, &c, "POST", "/v1/vector-search/passages", json!({"query":"Ice safety","filter":{"topic":"outdoors"},"limit":3})).unwrap();
    assert_eq!(paths(&response), ["Library/Guide/Passage/1"]);
    assert!(response["results"][0]["distance"].as_f64().unwrap() < 1e-6);
}

#[test]
fn ddl_requires_pii_opt_in_and_roundtrips() {
    let src = format!("{BASE}{VECTOR}");
    let s = oliviadb_schema::load(&src).unwrap();
    let c = oliviadb_schema::canon::canonical(&s);
    assert_eq!(oliviadb_schema::canon::parse_json(&c).unwrap(), s);
    assert_eq!(oliviadb_schema::load(&oliviadb_schema::fmt::format(&s)).unwrap(), s);
    for (ddl, msg) in [
        ("index bad vector on Doc/Note(private)", "personal data"),
        ("index bad vector on Doc/Note(n)", "needs a text or string field"),
        ("index bad vector on Doc/Note(summary, summary)", "indexed twice"),
    ] {
        assert!(format!("{:?}", oliviadb_schema::load(&format!("{BASE}{ddl}")).unwrap_err()).contains(msg));
    }
}

#[test]
fn nearest_async_filters_profiles_schema_change_delete_and_erase() {
    let dir = Temp::new("functional");
    let edit = caller("edit", "t");
    let limited = caller("limited", "t");
    let model = Arc::new(Axes::default());
    let schema = format!("{BASE}{VECTOR}");
    let db = app(&dir.0, &schema, model.clone());
    post(&db, &edit, "Doc/A", json!({"title":"east", "team":"red"}));
    post(&db, &edit, "Doc/B", json!({"title":"west", "team":"blue"}));
    post(&db, &edit, "Doc/A/Note/1", json!({"summary":"west", "private":"east", "topic":"arts"}));
    post(&db, &edit, "Doc/A/Note/2", json!({"summary":"northeast", "private":"north", "topic":"music"}));
    let w = post(&db, &edit, "Doc/B/Note/1", json!({"summary":"east", "private":"east", "topic":"arts"}));
    let error = req(&db, &edit, "POST", PATH, json!({"vector":[2,0], "min_version":w["version"], "wait_ms":0})).unwrap_err();
    assert_eq!((error.status, error.retryable), (503, true));
    assert_eq!(model.built.load(Ordering::Relaxed), 0);
    let r = std::thread::scope(|s| {
        let worker = s.spawn(|| knn(&db, &edit, json!({"query":"east", "min_version":w["version"], "wait_ms":5000})));
        assert_eq!(maintain(&db), 3);
        worker.join().unwrap()
    });
    assert_eq!(paths(&r), ["Doc/A/Note/1", "Doc/B/Note/1", "Doc/A/Note/2"]);
    assert_eq!(r["results"][0]["distance"], 0.0);
    assert!((r["results"][2]["distance"].as_f64().unwrap() - 0.4).abs() < 1e-6);
    assert_eq!(paths(&knn(&db, &edit, json!({"vector":[3,4], "limit":1, "filter":{"topic":"music"}}))), ["Doc/A/Note/2"]);
    let hidden = knn(&db, &limited, json!({"query":"east"}));
    assert_eq!(paths(&hidden), ["Doc/A/Note/2", "Doc/A/Note/1"]);
    assert_eq!(hidden["results"][1]["distance"], 2.0);
    assert_ne!(hidden["results"][1]["fields"]["private"], "east");
    assert_eq!(paths(&knn(&db, &limited, json!({"query":"east", "rerank":true}))), ["Doc/A/Note/1", "Doc/A/Note/2"]);
    assert_eq!(paths(&knn(&db, &limited, json!({"query":"east", "filter":{"topic":"arts"}}))), Vec::<&str>::new());
    let fields = knn(&db, &caller("projected", "t"), json!({"query":"east"}));
    assert_eq!(paths(&fields), ["Doc/B/Note/1", "Doc/A/Note/2", "Doc/A/Note/1"]);
    assert!(fields["results"][2]["fields"].get("private").is_none());
    assert_eq!(req(&db, &caller("nosearch", "t"), "POST", PATH, json!({"query":"east"})).unwrap_err().status, 403);
    assert!(paths(&knn(&db, &caller("noget", "t"), json!({"query":"east"}))).is_empty());
    assert!(paths(&knn(&db, &caller("edit", "other"), json!({"query":"east"}))).is_empty());
    for bad in [json!({"vector": [0,0]}), json!({"vector":[1]}), json!({"vector":[1,2],"query":"east"}), json!({"vector":[1,2],"rerank":true})] {
        assert_eq!(req(&db, &edit, "POST", PATH, bad).unwrap_err().status, 422);
    }

    let w = req(&db, &edit, "PATCH", "/v1/aggregates/Doc/A/Note/2", json!({"fields":{"summary":"north"}})).unwrap();
    let stale = knn(&db, &limited, json!({"query":"east"}));
    assert_eq!(paths(&stale), ["Doc/A/Note/1"], "a stale vector cannot score new text");
    assert_eq!(req(&db, &edit, "POST", PATH, json!({"query":"east", "min_version":w["version"],"wait_ms":0})).unwrap_err().status, 503);
    maintain(&db);
    assert_eq!(knn(&db, &limited, json!({"query":"east", "min_version":w["version"]}))["results"][0]["distance"], 1.0);
    drop(db);

    // Replace the index declaration. Its old vectors must not answer under the new projection.
    let schema = format!("{}index note_vec vector on Doc/Note(summary)\n", BASE.replace("version 1", "version 2"));
    let db = app(&dir.0, &schema, model);
    assert_eq!(req(&db, &edit, "POST", PATH, json!({"query":"east"})).unwrap_err().status, 503);
    maintain(&db);
    assert_eq!(paths(&knn(&db, &edit, json!({"query":"east"}))), ["Doc/B/Note/1", "Doc/A/Note/2", "Doc/A/Note/1"]);
    req(&db, &edit, "DELETE", "/v1/aggregates/Doc/B/Note/1", json!({})).unwrap();
    assert_eq!(paths(&knn(&db, &edit, json!({"query":"east"}))), ["Doc/A/Note/2", "Doc/A/Note/1"]);
    assert_eq!(maintain(&db), 1);
    let asked = req(&db, &edit, "POST", "/v1/admin/aggregates/erase", json!({"aggregate":"Doc", "subject":"A"})).unwrap();
    let state = asked["request_state"].as_str().unwrap();
    db.core.confirm(state.strip_prefix("ae_").unwrap(), "t", "second-operator").unwrap();
    let erased = req(&db, &edit, "POST", "/v1/admin/aggregates/erase", json!({"aggregate":"Doc", "subject":"A", "request_state": state})).unwrap();
    assert_eq!(erased["key_destroyed"], true);
    assert!(paths(&knn(&db, &edit, json!({"query":"east"}))).is_empty());
    assert_eq!(maintain(&db), 2);
    let m = knn(&db, &edit, json!({"query":"east", "min_version":erased["version"], "wait_ms":0}));
    assert!(paths(&m).is_empty());
    assert_eq!(m["search_method"], "exact");
    let mem = db.core.memory();
    mem.state.native_read(|tree, at| {
        let mut it = tree.iter(at);
        it.seek(b"\xff\xffVnote_vec\0").unwrap();
        assert!(!it.valid() || !it.key().starts_with(b"\xff\xffVnote_vec\0"), "erased vectors must be tombstoned");
    });
}

#[test]
fn build_replays_writes_made_while_embedding() {
    let dir = Temp::new("replay");
    let (started, building) = mpsc::channel();
    let (continue_build, release) = mpsc::sync_channel(0);
    let model = Arc::new(Axes { gate: Some((started, Mutex::new(release))), ..Axes::default() });
    let c = caller("edit", "t");
    let initial = format!("{BASE}{VECTOR}");
    let db = app(&dir.0, &initial, model.clone());
    post(&db, &c, "Doc/A", json!({"title":"east", "team":"red"}));
    post(&db, &c, "Doc/A/Note/1", json!({"summary":"east", "private":"", "topic":"old"}));
    std::thread::scope(|s| {
        let join = s.spawn(|| maintain(&db));
        building.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        let r = req(&db, &c, "DELETE", "/v1/aggregates/Doc/A/Note/1", json!({}));
        let w = req(&db, &c, "POST", "/v1/aggregates/Doc/A/Note/2", json!({"fields":{"summary":"east", "private":"", "topic":"new"}}));
        continue_build.send(()).unwrap();
        r.unwrap();
        let w = w.unwrap();
        join.join().unwrap();
        assert_eq!(paths(&knn(&db, &c, json!({"query":"east","min_version":w["version"],"wait_ms":0}))), ["Doc/A/Note/2"]);
    });
    drop(db);
    let db = app(&dir.0, &BASE.replace("version 1", "version 2"), model);
    assert_eq!(req(&db, &c, "POST", PATH, json!({"query":"east"})).unwrap_err().status, 404);
    assert_eq!(maintain(&db), 1, "dropping the index removes the one vector still stored");
    assert_eq!(maintain(&db), 0);
}

#[test]
fn recover_build_after_process_exit() {
    const ROOT: &str = r#"schema bulk version 1
aggregate Doc { key id: int32 1 body: string(12) }
index note_vec vector on Doc(body)
profile editor for service "edit" { get Doc/{id} insert Doc search Doc by text budget 1000 tokens }
"#;
    const CHILD: &str = "OLIVIADB_VECTOR_CRASH_FIXTURE";
    if let Some(dir) = std::env::var_os(CHILD) {
        let db = app(Path::new(&dir), ROOT, Arc::new(Axes { exit_after: Some(256), ..Axes::default() }));
        let c = caller("edit", "t");
        for i in 0..300 {
            post(&db, &c, &format!("Doc/{i}"), json!({"body": if i == 299 {"east"} else {"west"}}));
        }
        maintain(&db);
        panic!("fixture should exit while embedding the second page");
    }
    let dir = Temp::new("crash");
    let status =
        std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", "recover_build_after_process_exit"]).env(CHILD, &dir.0).status().unwrap();
    assert_eq!(status.code(), Some(76));
    let model = Arc::new(Axes::default());
    let db = app(&dir.0, ROOT, model.clone());
    let c = caller("edit", "t");
    assert_eq!(req(&db, &c, "POST", PATH, json!({"query":"east"})).unwrap_err().status, 503);
    assert_eq!(maintain(&db), 44, "resume after 256 records, not from scratch");
    assert_eq!(model.built.load(Ordering::Relaxed), 44);
    assert_eq!(paths(&knn(&db, &c, json!({"query":"east", "limit":2}))), ["Doc/299", "Doc/0"]);
}

#[test]
fn readd_after_partial_index_removal_rebuilds_deleted_prefix() {
    const SCHEMA: &str = r#"schema bulk version 1
aggregate Doc {
  key id: string(8)
  child Note [n: int32] unique { 1 summary: string(12) }
}
profile editor for service "edit" {
  get Doc/{id}/**
  search Doc by text budget 1000 tokens
  insert Doc
  insert Doc/{id}/Note
}
"#;
    const INDEX: &str = "index note_vec vector on Doc/Note(summary)\n";
    let dir = Temp::new("partial-drop");
    let c = caller("edit", "t");
    let model = Arc::new(Axes::default());
    let db = app(&dir.0, &format!("{SCHEMA}{INDEX}"), model.clone());
    post(&db, &c, "Doc/A", json!({}));
    for first in (0..4097).step_by(512) {
        let ops: Vec<_> = (first..(first + 512).min(4097))
            .map(|n| json!({"op":"insert", "path":format!("Doc/A/Note/{n}"), "fields":{"summary":if n == 0 {"east"} else {"west"}}}))
            .collect();
        req(&db, &c, "POST", "/v1/txn", json!({"ops":ops})).unwrap();
    }
    assert_eq!(maintain(&db) + maintain(&db), 4097);
    assert_eq!(paths(&knn(&db, &c, json!({"query":"east", "limit":1}))), ["Doc/A/Note/0"]);
    drop(db);

    let db = app(&dir.0, &SCHEMA.replace("version 1", "version 2"), model.clone());
    assert_eq!(maintain(&db), 4096);
    drop(db);

    let db = app(&dir.0, &format!("{}{INDEX}", SCHEMA.replace("version 1", "version 3")), model);
    let error = req(&db, &c, "POST", PATH, json!({"query":"east"})).unwrap_err();
    assert_eq!((error.status, error.retryable), (503, true));
    assert_eq!(maintain(&db) + maintain(&db), 4098); // Remove the last old row and rebuild all 4097.
    assert_eq!(paths(&knn(&db, &c, json!({"query":"east", "limit":1}))), ["Doc/A/Note/0"]);
}

const ANN_SCHEMA: &str = r#"schema ann version 1
aggregate Doc {
  key id: int32
  1 body: string(16)
  2 extra: string(16)
  3 scope: string(8)
}
index note_vec vector on Doc(body, extra)
profile editor for service "edit" {
  get Doc/{id}
  search Doc by text budget 10000 tokens
  insert Doc
  update Doc/{id}
  delete Doc/{id}
  txn scope cross max 256 records on (Doc)
}
profile masked for service "mask" {
  get Doc/{id}
  mask Doc.extra redact
  search Doc by text budget 10000 tokens
}
profile projected for service "projected" {
  get Doc/{id} fields(body, scope)
  search Doc by text budget 10000 tokens
}
profile scoped for service "scoped" {
  get Doc/{id}
  rows Doc where scope = "open"
  search Doc by text budget 10000 tokens
}
"#;

#[derive(Default)]
struct Continuous {
    embedded: AtomicUsize,
    crash: bool,
}
impl Embedder for Continuous {
    fn embed(&self, text: &str) -> Vec<f32> {
        let mut x = text.parse::<u64>().unwrap() + 1;
        (0..64)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                ((x >> 40) as f32 - (1 << 23) as f32) / (1 << 23) as f32
            })
            .collect()
    }
    fn try_embed_batch(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, String> {
        let n = self.embedded.fetch_add(texts.len(), Ordering::Relaxed);
        if self.crash && n >= 257 {
            std::process::exit(76);
        }
        Ok(texts.iter().map(|t| self.embed(t)).collect())
    }
    fn dims(&self) -> usize {
        64
    }
    fn model_id(&self) -> &str {
        "continuous-vector-fixture"
    }
}

fn load_ann(db: &App, c: &Caller, rows: usize) -> Value {
    let mut last = Value::Null;
    for first in (0..rows).step_by(256) {
        let ops: Vec<_> = (first..(first + 256).min(rows))
            .map(|n| {
                json!({"op":"insert","path":format!("Doc/{n}"),"fields":{"body":n.to_string(),"extra": if n == 4 {"900000"} else {""},
                "scope":if n % 2 == 0 {"closed"} else {"open"}}})
            })
            .collect();
        last = req(db, c, "POST", "/v1/txn", json!({"ops":ops})).unwrap()["version"].clone();
    }
    last
}

#[test]
fn hnsw_recall_visibility_and_incremental_changes() {
    let dir = Temp::new("ann");
    let model = Arc::new(Continuous::default());
    let db = app(&dir.0, ANN_SCHEMA, model.clone());
    let edit = caller("edit", "ann");
    let other = caller("edit", "other");
    let rows = 3300;
    let version = load_ann(&db, &edit, rows);
    post(&db, &other, "Doc/9999", json!({"body":"900000","extra":"","scope":"open"}));
    assert_eq!(req(&db, &edit, "POST", PATH, json!({"query":"7","min_version":version,"wait_ms":0})).unwrap_err().status, 503);
    assert_eq!(maintain(&db), rows + 1);
    let mut correct = 0;
    let reps = 24;
    for q in 0..reps {
        // Off-corpus query vectors, not just lookups of identical indexed vectors.
        let query = (11000 + q * 917).to_string();
        let ann = knn(&db, &edit, json!({"query":query,"min_version":version}));
        let exact = knn(&db, &edit, json!({"query":query,"exact":true}));
        assert_eq!(ann["search_method"], "hnsw");
        assert_eq!(exact["search_method"], "exact");
        let want = paths(&exact);
        assert_eq!(want.len(), 10);
        assert_eq!(paths(&ann).len(), 10);
        correct += paths(&ann).into_iter().filter(|p| want.contains(p)).count();
    }
    assert!(correct * 100 >= 95 * reps * 10, "default recall@10 {correct}/{}", reps * 10);

    assert_eq!(req(&db, &edit, "POST", PATH, json!({"query":"7","exact":true,"ef_search":90})).unwrap_err().status, 422);
    assert_eq!(req(&db, &edit, "POST", PATH, json!({"query":"7","ef_search":4097})).unwrap_err().status, 422);
    let target = knn(&db, &edit, json!({"query":"900000","ef_search":512}));
    assert_eq!(paths(&target)[0], "Doc/4"); // Matches the second field; not the other tenant's Doc/9999.
    assert_eq!(target["search_method"], "hnsw");
    let small = knn(&db, &other, json!({"query":"900000"}));
    assert_eq!(small["search_method"], "exact");
    assert_eq!(paths(&small), ["Doc/9999"]);
    for who in ["mask", "projected", "scoped"] {
        let profile = caller(who, "ann");
        let r = knn(&db, &profile, json!({"query":"900000"}));
        assert_eq!(r["search_method"], "exact");
        assert_ne!(paths(&r)[0], "Doc/4");
    }

    let delete = req(&db, &edit, "DELETE", "/v1/aggregates/Doc/4", json!({})).unwrap();
    // Current rows, not ANN candidates, determine visibility even before catch-up.
    assert!(!paths(&knn(&db, &edit, json!({"query":"900000"}))).contains(&"Doc/4"));
    assert_eq!(maintain(&db), 1);
    let deleted = knn(&db, &edit, json!({"query":"900000","min_version":delete["version"]}));
    assert_eq!(deleted["search_method"], "hnsw");
    assert!(!paths(&deleted).contains(&"Doc/4"));
    let new = post(&db, &edit, "Doc/4000", json!({"body":"900000","extra":"","scope":"open"}));
    assert_eq!(maintain(&db), 1);
    let added = knn(&db, &edit, json!({"query":"900000","min_version":new["version"]}));
    assert_eq!(added["search_method"], "hnsw");
    assert_eq!(paths(&added)[0], "Doc/4000");
    let n = model.embedded.load(Ordering::Relaxed);
    drop(db);

    let db = app(&dir.0, ANN_SCHEMA, model.clone());
    assert_eq!(knn(&db, &edit, json!({"query":"900000"}))["search_method"], "exact");
    assert_eq!(maintain(&db), 0);
    let rebuilt = knn(&db, &edit, json!({"query":"900000","min_version":new["version"]}));
    assert_eq!(rebuilt["search_method"], "hnsw");
    assert_eq!(paths(&rebuilt)[0], "Doc/4000");
    assert_eq!(model.embedded.load(Ordering::Relaxed), n, "rehydration must not call the embedding provider");
}

#[test]
fn hnsw_recovers_partial_durable_build() {
    const CHILD: &str = "OLIVIADB_ANN_CRASH_FIXTURE";
    const ROWS: usize = 1500;
    let edit = caller("edit", "ann");
    if let Some(dir) = std::env::var_os(CHILD) {
        let db = app(Path::new(&dir), ANN_SCHEMA, Arc::new(Continuous { crash: true, ..Continuous::default() }));
        load_ann(&db, &edit, ROWS);
        maintain(&db);
        panic!("fixture should exit while building a later page");
    }
    let dir = Temp::new("ann-crash");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "hnsw_recovers_partial_durable_build"])
        .env(CHILD, &dir.0)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(76));
    let model = Arc::new(Continuous::default());
    let db = app(&dir.0, ANN_SCHEMA, model.clone());
    assert_eq!(req(&db, &edit, "POST", PATH, json!({"query":"900000"})).unwrap_err().status, 503);
    assert_eq!(maintain(&db), ROWS - 256);
    assert_eq!(model.embedded.load(Ordering::Relaxed), ROWS - 256, "committed first page must not be re-embedded");
    let r = knn(&db, &edit, json!({"query":"900000"}));
    assert_eq!(r["search_method"], "hnsw");
    assert_eq!(paths(&r)[0], "Doc/4");
}

#[test]
fn a_waiting_search_does_not_take_the_slots_of_other_callers() {
    let dir = Temp::new("slots");
    let edit = caller("edit", "t");
    let db = app(&dir.0, &format!("{BASE}{VECTOR}"), Arc::new(Axes::default()));
    post(&db, &edit, "Doc/A", json!({"title":"east", "team":"red"}));
    post(&db, &edit, "Doc/A/Note/1", json!({"summary":"east", "private":"east", "topic":"arts"}));
    maintain(&db);
    // A version this node has not committed cannot be waited for: a clear 4xx at once.
    let latest = post(&db, &edit, "Doc/A/Note/2", json!({"summary":"north", "private":"east", "topic":"music"}));
    maintain(&db);
    let ahead = latest["version"].as_u64().unwrap_or_else(|| latest["version"].as_str().unwrap().parse().unwrap()) + (1u64 << 40);
    let started = std::time::Instant::now();
    let e = req(&db, &edit, "POST", PATH, json!({"query":"east", "min_version": ahead, "wait_ms": 5000})).unwrap_err();
    assert!((400..500).contains(&e.status), "{} {}", e.status, e.detail);
    assert!(started.elapsed() < std::time::Duration::from_secs(2), "refused without waiting");
    // A committed write the index has not applied yet: searches that ask for it wait.
    let w = post(&db, &edit, "Doc/A/Note/3", json!({"summary":"west", "private":"east", "topic":"arts"}));
    let waiting = json!({"query":"east", "min_version": w["version"], "wait_ms": 5000});
    std::thread::scope(|s| {
        let waiters: Vec<_> = (0..2).map(|_| s.spawn(|| req(&db, &edit, "POST", PATH, waiting.clone()))).collect();
        std::thread::sleep(std::time::Duration::from_millis(400));
        // One caller cannot go on past its share of the waiting searches ...
        let more = req(&db, &edit, "POST", PATH, waiting.clone()).unwrap_err();
        assert_eq!((more.status, more.retryable), (429, true), "{}", more.detail);
        // ... and the waiting ones hold no slot: other callers, in the same tenant and in
        // another, are answered while they wait.
        for who in [caller("limited", "t"), caller("edit", "other"), caller("projected", "t")] {
            let r = req(&db, &who, "POST", PATH, json!({"query":"east"}));
            assert!(r.is_ok(), "{}: {:?}", who.identity.principal, r.err().map(|e| (e.status, e.detail)));
        }
        maintain(&db);
        for w in waiters {
            assert!(w.join().unwrap().is_ok());
        }
    });
}
