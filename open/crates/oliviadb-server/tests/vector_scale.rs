// SPDX-License-Identifier: Apache-2.0
//! Opt-in disk-backed benchmark, no model files: OLIVIADB_VECTOR_ROWS=1000000
//! cargo test --release -p oliviadb-server --test vector_scale -- --ignored --nocapture

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::text::Embedder;
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{AuthConfig, Caller};
use oliviadb_server::{AccessProfiles, App, MemoryOnly, native};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const SCHEMA: &str = r#"schema scale version 1
aggregate Corpus {
  key id: string(4)
  child Item [n: int32] unique { 1 body: string(16) 2 category: int32 }
}
profile editor for service "edit" {
  get Corpus/{id}/**
  search Corpus by text budget 2000 tokens
  insert Corpus
  insert Corpus/{id}/Item
  update Corpus/{id}/Item/{n}
}
"#;

struct Store(PathBuf);
impl Drop for Store {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

struct Dense;
impl Embedder for Dense {
    fn embed(&self, text: &str) -> Vec<f32> {
        let mut x = text.parse::<u64>().unwrap() + 1;
        (0..256)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                if x & 1 == 0 { 1.0 } else { -1.0 }
            })
            .collect()
    }
    fn dims(&self) -> usize {
        256
    }
    fn model_id(&self) -> &str {
        "dense-fixture-v1"
    }
}

fn open(dir: &Path, schema: &str) -> App {
    let mut cfg = Config::new(dir, oliviadb_testkit::key("fixture-vector-scale"));
    cfg.embedder = Arc::new(Dense);
    let mem = Arc::new(Memory::open(cfg).unwrap());
    App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap()
}

fn call(app: &App, method: &str, path: &str, body: Value) -> Value {
    let c = Caller {
        key_id: None,
        identity: Identity { tenant: "fixture".into(), principal: "edit".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs: Default::default(),
        method: "benchmark",
    };
    native::handle(app, &c, method, path, &BTreeMap::new(), body.to_string().as_bytes()).unwrap().unwrap_or_else(|e| panic!("{} {}", e.status, e.detail)).1
}

fn bytes(path: &Path) -> u64 {
    std::fs::read_dir(path)
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            if e.file_type().unwrap().is_dir() { bytes(&e.path()) } else { e.metadata().unwrap().len() }
        })
        .sum()
}

fn files(app: &App, path: &Path) -> u64 {
    app.core.memory().state.with_tree(|db| {
        db.flush().unwrap();
        db.compact_full().unwrap();
    });
    bytes(path)
}

fn finish_build(app: &App, rows: usize) {
    let mut built = 0;
    let start = Instant::now();
    while built < rows {
        let n = app.native.as_ref().unwrap().maintain().unwrap().index_ops;
        assert_ne!(n, 0, "checkpoint stalled at {built}");
        if (built + n) / 100_000 > built / 100_000 && built + n < rows {
            eprintln!("build progress: {} of {rows} rows in {:.2}s", built + n, start.elapsed().as_secs_f64());
        }
        built += n;
    }
    assert_eq!(built, rows);
}

fn summary(tag: &str, mut ts: Vec<Duration>) {
    ts.sort_unstable();
    let ms = |i: usize| ts[i].as_secs_f64() * 1000.0;
    eprintln!("{tag}: n={} p50={:.3} ms p95={:.3} ms max={:.3} ms", ts.len(), ms(ts.len() / 2), ms((ts.len() * 95).div_ceil(100) - 1), ms(ts.len() - 1));
}

#[test]
#[ignore = "disk-backed scale benchmark"]
fn scale() {
    let rows = std::env::var("OLIVIADB_VECTOR_ROWS").ok().and_then(|s| s.parse::<usize>().ok()).unwrap_or(100_000);
    assert!((2_000..=1_000_000).contains(&rows));
    let dir = Store(std::env::temp_dir().join(format!("oliviadb-vector-scale-{}", std::process::id())));
    std::fs::create_dir(&dir.0).unwrap();
    let app = open(&dir.0, SCHEMA);
    call(&app, "POST", "/v1/aggregates/Corpus/set", json!({"fields":{}}));
    let start = Instant::now();
    for i in (0..rows).step_by(512) {
        let ops: Vec<_> = (i..(i + 512).min(rows))
            .map(|j| json!({"op":"insert", "path":format!("Corpus/set/Item/{j}"), "fields":{"body":j.to_string(), "category": (j % 17)}}))
            .collect();
        call(&app, "POST", "/v1/txn", json!({"ops":ops}));
    }
    let load = start.elapsed();
    let before = files(&app, &dir.0);
    drop(app);
    let app = open(&dir.0, &format!("{}index vec vector on Corpus/Item(body)\n", SCHEMA.replace("version 1", "version 2")));
    let start = Instant::now();
    finish_build(&app, rows);
    let build = start.elapsed();
    let after = files(&app, &dir.0);
    eprintln!(
        "{rows} rows × 256 dims: load {:.2}s, build {:.2}s ({:.0} rows/s), logical disk {before} -> {after} bytes (+{})",
        load.as_secs_f64(),
        build.as_secs_f64(),
        rows as f64 / build.as_secs_f64(),
        after.saturating_sub(before)
    );
    let samples = std::env::var("OLIVIADB_VECTOR_SAMPLES").ok().and_then(|s| s.parse::<usize>().ok()).unwrap_or(24);
    assert!((1..=200).contains(&samples));
    let prepare = |n: usize, filtered| {
        let id = (n * 9719 + 1) % (rows - 1) + 1;
        let mut body = json!({"query":id.to_string(), "limit":10});
        if filtered {
            body["filter"] = json!({"category":id % 17});
        }
        body
    };
    let run = |body: Value| {
        let start = Instant::now();
        let reply = call(&app, "POST", "/v1/vector-search/vec", body);
        (reply, start.elapsed())
    };
    for filtered in [false, true] {
        let mut approx_times = Vec::new();
        let mut exact_times = Vec::new();
        let (mut strict, mut tie_aware, mut methods) = (0, 0, 0);
        for n in 0..samples {
            let mut body = prepare(n, filtered);
            let (approx, at) = run(body.clone());
            assert_eq!(approx["results"].as_array().unwrap().len(), 10);
            methods += usize::from(approx["search_method"] == "hnsw");
            body["exact"] = json!(true);
            let (exact, et) = run(body);
            assert_eq!(exact["search_method"], "exact");
            approx_times.push(at);
            exact_times.push(et);
            let a = approx["results"].as_array().unwrap();
            let e = exact["results"].as_array().unwrap();
            strict += a.iter().filter(|a| e.iter().any(|e| a["path"] == e["path"])).count();
            let boundary = e.last().unwrap()["distance"].as_f64().unwrap();
            tie_aware += a.iter().filter(|a| a["distance"].as_f64().unwrap() <= boundary + 1e-12).count();
        }
        let label = if filtered { "filtered" } else { "unfiltered" };
        summary(&format!("{label} warm default"), approx_times);
        summary(&format!("{label} warm exact"), exact_times);
        let denom = (samples * 10) as f64;
        eprintln!("{label} default recall@10: strict {:.4}, tie-aware {:.4}, used HNSW {methods}/{samples}", strict as f64 / denom, tie_aware as f64 / denom);
    }
    let write = |n: usize| {
        let begin = Instant::now();
        call(&app, "PATCH", "/v1/aggregates/Corpus/set/Item/0", json!({"fields":{"body": (rows+n%2).to_string()}}));
        begin.elapsed()
    };
    const WRITES: usize = 128;
    summary("write RTT without queries", (0..WRITES).map(write).collect());
    app.native.as_ref().unwrap().maintain().unwrap();
    let done = AtomicBool::new(false);
    let mut queries = vec![];
    let mut writes = vec![];
    let mut used_ann = 0;
    std::thread::scope(|s| {
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = s.spawn(|| {
            let mut tx = Some(tx);
            for n in 0..WRITES {
                writes.push(write(n));
                if let Some(tx) = tx.take() {
                    tx.send(()).unwrap();
                }
                if (n + 1) % 32 == 0 {
                    app.native.as_ref().unwrap().maintain().unwrap();
                }
            }
            done.store(true, Ordering::Release);
        });
        rx.recv().unwrap();
        while queries.len() < 2 * samples || !done.load(Ordering::Acquire) {
            let (reply, t) = run(prepare(samples + queries.len(), false));
            used_ann += usize::from(reply["search_method"] == "hnsw");
            queries.push(t);
        }
        worker.join().unwrap();
    });
    eprintln!("concurrent searches used HNSW {used_ann}/{}", queries.len());
    summary("default kNN during writes and index catch-up", queries);
    summary("write RTT during default kNN", writes);
}
