// SPDX-License-Identifier: Apache-2.0
//! The `models` block (src/models.rs, docs/models.md) and the move of a store to another
//! embedder.
//!
//! * A store whose recall index was written with another embedder is refused at start, and
//!   the refusal names `oliviadb-server memory-index reindex --config FILE` (spec
//!   memory-index.md: the marker records the embedder, its dimensions and the masker). After
//!   that command the server starts and recall still finds what was remembered. No weights
//!   are needed: the other embedder is the hashing embedder at another dimension.
//! * With the weights (`tools/fetch-models.sh --server`, `OLIVIADB_MODELS`) and the `models`
//!   feature: a lexical store is refused by a server with the built-in models, moved with the
//!   same command, and the server with the models on remembers and recalls. Without the
//!   weights it is skipped and says so; `OLIVIADB_REQUIRE_MODELS=1` (the nightly job, which
//!   fetches them) turns the skip into a failure.

use oliviadb_memory::{Config as MemConfig, Durability, Memory, Recall, Remember, Visibility};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(120);

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-models-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("data")).unwrap();
    d
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// A configuration with one API key (tenant acme, principal agent-a; key `k`), plain HTTP on
/// loopback, and `extra` members (a `models` block).
fn config(d: &Path, port: u16, extra: &str) {
    let sha: String = oliviadb_server::auth::sha256(b"k").iter().map(|b| format!("{b:02x}")).collect();
    let c = format!(
        r#"{{"listen": "127.0.0.1:{port}", "dir": "data",{extra}
 "api_keys": [{{"sha256": "{sha}", "tenant": "acme", "principal": "agent-a", "profiles": ["read", "memory"]}}]}}"#
    );
    std::fs::write(d.join("config.json"), c).unwrap();
}

fn server() -> Command {
    Command::new(env!("CARGO_BIN_EXE_oliviadb-server"))
}

struct Proc(Child);

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The server, ready when /healthz answers; `None` with its log when it ended instead.
fn start(d: &Path, port: u16) -> Result<Proc, String> {
    let log = d.join("server.log");
    let mut child = server().arg("--config").arg("config.json").current_dir(d).stderr(std::fs::File::create(&log).unwrap()).spawn().unwrap();
    let t0 = Instant::now();
    loop {
        if let Some(st) = child.try_wait().unwrap() {
            return Err(format!("{st}: {}", std::fs::read_to_string(&log).unwrap_or_default()));
        }
        if http(port, "GET", "/healthz", None).is_ok_and(|(s, _)| s == 200) {
            return Ok(Proc(child));
        }
        assert!(t0.elapsed() < LIMIT, "the server did not start: {}", std::fs::read_to_string(&log).unwrap_or_default());
        std::thread::yield_now();
    }
}

/// One HTTP/1.1 exchange (Connection: close): the status and the JSON body.
fn http(port: u16, method: &str, path: &str, body: Option<&serde_json::Value>) -> std::io::Result<(u16, serde_json::Value)> {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port))?;
    let b = body.map(|v| v.to_string()).unwrap_or_default();
    write!(
        s,
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Token k\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
        b.len()
    )?;
    let mut out = String::new();
    s.read_to_string(&mut out)?;
    let status = out.get(9..12).and_then(|x| x.parse().ok()).unwrap_or(0);
    let body = out.split_once("\r\n\r\n").map_or("", |x| x.1);
    // A chunked body: the JSON between the chunk sizes.
    let json = body.find('{').map_or("null", |i| &body[i..body.rfind('}').map_or(body.len(), |j| j + 1)]);
    Ok((status, serde_json::from_str(json).unwrap_or(serde_json::Value::Null)))
}

/// `oliviadb-server memory-index reindex --config config.json`: its stdout, or the failure.
fn reindex(d: &Path) -> String {
    let o = server().args(["memory-index", "reindex", "--config", "config.json"]).current_dir(d).output().unwrap();
    assert!(o.status.success(), "reindex failed: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).to_string()
}

fn remember(text: &str, step: &str) -> Remember {
    Remember {
        tenant: "acme".into(),
        principal: "agent-a".into(),
        thread: "t1".into(),
        step_id: step.into(),
        text: text.into(),
        at_ms: None,
        entities: vec!["Caroline".into()],
        claims: vec![],
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    }
}

fn recall_text(port: u16, query: &str) -> String {
    let (st, v) = http(port, "POST", "/v1/memory/recall", Some(&serde_json::json!({"query": query, "budget": 500}))).unwrap();
    assert_eq!(st, 200, "{v}");
    v["text"].as_str().unwrap_or_default().to_string()
}

#[test]
fn another_embedder_is_refused_until_the_store_is_reindexed() {
    let d = tmp("switch");
    let port = free_port();
    config(&d, port, "");
    // The store, written with the hashing embedder at 128 dimensions (the server's is 256).
    {
        let master = oliviadb_memory::crypto::KeyStore::master_from_file(&d.join("data/master.key")).unwrap();
        let mut mc = MemConfig::new(d.join("data/memory"), master);
        mc.embedder = std::sync::Arc::new(oliviadb_memory::text::HashEmbedder { dims: 128 });
        let m = Memory::open(mc).unwrap();
        m.remember(&remember("Caroline works at the Lisbon office of Acme.", "s1")).unwrap();
        let r = m
            .recall(&Recall {
                tenant: "acme".into(),
                principal: "agent-a".into(),
                teams: vec![],
                thread: None,
                query: "Where does Caroline work?".into(),
                budget: 500,
                min_ts: None,
                known_at: None,
                valid_at: None,
                already: vec![],
                alternatives: false,
            })
            .unwrap();
        assert!(r.text.contains("Lisbon"), "{}", r.text);
    }
    // Refused at start, naming the command and this configuration.
    let e = start(&d, port).err().expect("a store of another embedder must be refused");
    assert!(e.contains("was written with embedder oliviadb-hash-v1 (128 dimensions)"), "{e}");
    assert!(e.contains("oliviadb-server memory-index reindex --config config.json"), "{e}");
    // Moved to this configuration's embedder: the server starts and recall finds it.
    assert!(reindex(&d).contains("the index is complete"));
    let _srv = start(&d, port).unwrap();
    assert!(recall_text(port, "Where does Caroline work?").contains("Lisbon"));
    drop(_srv);
    let _ = std::fs::remove_dir_all(&d);
}

/// The weights of `tools/fetch-models.sh --server`, or `None` (skipped, said so).
#[cfg(feature = "models")]
fn weights() -> Option<PathBuf> {
    let dir = oliviadb_server::models::default_dir();
    let have = ["bge-small", "ce-minilm-l6", "bert-ner", "pi-deberta"].iter().all(|m| dir.join(m).join("model.safetensors").is_file());
    if !have {
        assert!(std::env::var("OLIVIADB_REQUIRE_MODELS").as_deref() != Ok("1"), "OLIVIADB_REQUIRE_MODELS=1 but {} lacks the weights", dir.display());
        eprintln!("SKIPPED: no model weights in {} (tools/fetch-models.sh --server); the models test did NOT run", dir.display());
        return None;
    }
    Some(dir)
}

#[cfg(feature = "models")]
#[test]
fn the_server_with_the_built_in_models() {
    let Some(dir) = weights() else { return };
    let d = tmp("on");
    let port = free_port();
    // A store of the lexical embedder (no block), with an episode in it.
    config(&d, port, "");
    let srv = start(&d, port).unwrap();
    let (st, v) = http(
        port,
        "POST",
        "/v1/memory/remember",
        Some(&serde_json::json!({
            "thread": "t1", "step_id": "s1", "text": "Caroline works at the Lisbon office of Acme.", "entities": ["Caroline"]
        })),
    )
    .unwrap();
    assert_eq!(st, 200, "{v}");
    drop(srv);
    // The built-in models: refused until the store is moved, then served.
    let block = format!(r#" "models": {{"dir": "{}"}},"#, dir.display());
    config(&d, port, &block);
    let e = start(&d, port).err().expect("a lexical store must be refused by the models' embedder");
    assert!(e.contains("BAAI/bge-small-en-v1.5") && e.contains("memory-index reindex --config config.json"), "{e}");
    reindex(&d);
    let srv = start(&d, port).unwrap();
    let log = std::fs::read_to_string(d.join("server.log")).unwrap();
    assert!(log.contains("embedder bge-small-en-v1.5, reranker on, guard on, masker on"), "{log}");
    // The semantic embedder finds the episode by meaning, not by shared words.
    assert!(recall_text(port, "In which city is Caroline employed?").contains("Lisbon"));
    let (st, v) = http(
        port,
        "POST",
        "/v1/memory/remember",
        Some(&serde_json::json!({
            "thread": "t1", "step_id": "s2", "text": "Caroline moved to the Porto office.", "entities": ["Caroline"]
        })),
    )
    .unwrap();
    assert_eq!(st, 200, "{v}");
    assert!(recall_text(port, "Where is Caroline based now?").contains("Porto"));
    drop(srv);
    let _ = std::fs::remove_dir_all(&d);
}
