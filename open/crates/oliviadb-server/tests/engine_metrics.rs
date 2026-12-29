// SPDX-License-Identifier: Apache-2.0
//! The engine's `/metrics` for write amplification, stall reasons and the trees' locks
//! (`docs/observability.md`; OliviaDB/oliviadb#1027): each condition is produced and the
//! number seen to move. A stall needs a held background thread; the engine's own tests make
//! one (`oliviadb-core/tests/background.rs`), and here its series are read.

use oliviadb_core::Db;
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{App, MemoryOnly};
use std::collections::HashMap;
use std::sync::{Arc, mpsc};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn scrape(a: std::net::SocketAddr) -> String {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    s.write_all(b"GET /metrics HTTP/1.1\r\nhost: test\r\nconnection: close\r\nauthorization: Token k\r\n\r\n").await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    out.split_once("\r\n\r\n").unwrap().1.to_string()
}

fn value(scrape: &str, series: &str) -> f64 {
    let line = scrape.lines().find_map(|l| l.strip_prefix(series).and_then(|r| r.strip_prefix(' ')));
    line.unwrap_or_else(|| panic!("no series {series} in\n{scrape}")).parse().unwrap()
}

/// Commit some keys to the tree and write its memtable out as a level 0 table.
fn write_table(db: &mut Db, round: u32) {
    for i in 0..200u32 {
        let key = format!("zz-test/{:06}", i * 7 + round % 7).into_bytes();
        db.commit(&[(key, Some(vec![b'x'; 100]))]).unwrap();
    }
    db.flush().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn flushes_compactions_and_locks_move_their_series() {
    let d = std::env::temp_dir().join(format!("oliviadb-engine-metrics-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("engine-metrics"))).unwrap());
    let identity = Identity { tenant: "acme".into(), principal: "ops".into(), teams: vec![], profiles: vec![Profile::Admin] };
    let key = ApiKey { id: None, expires_ms: None, sha256: sha256(b"k"), identity, attrs: HashMap::new(), act_for: vec![] };
    let app = Arc::new(App::new(Core::new(mem.clone()), AuthConfig { jwt: None, api_keys: vec![key] }, Arc::new(MemoryOnly)));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(app, l, None));

    let before = scrape(a).await;
    let flushed = "oliviadb_tree_bytes_flushed_total{tree=\"state\"}";
    let read = "oliviadb_tree_compaction_read_bytes_total{tree=\"state\",level=\"1\"}";
    let written = "oliviadb_tree_compaction_written_bytes_total{tree=\"state\",level=\"1\"}";
    let amp = "oliviadb_tree_write_amplification{tree=\"state\"}";
    for reason in ["memtables", "level0"] {
        assert!(value(&before, &format!("oliviadb_tree_stall_reason_microseconds_total{{tree=\"state\",reason=\"{reason}\"}}")) >= 0.0);
    }

    // Tables of level 0 until a compaction has merged them into level 1.
    for round in 0..8 {
        mem.state.with_tree(|db| write_table(db, round));
    }
    let after = scrape(a).await;
    assert!(value(&after, flushed) > value(&before, flushed) + 8.0 * 200.0, "{after}");
    assert!(value(&after, read) > value(&before, read), "{after}");
    assert!(value(&after, written) > value(&before, written), "{after}");
    let ratio = value(&after, amp);
    let compacted: f64 = value(&after, "oliviadb_tree_bytes_flushed_total{tree=\"state\"}");
    assert!(ratio > 1.0 && compacted > 0.0, "{ratio}");

    // A writer holds the state tree for longer than the set time, and a reader waits for it.
    let waits = "oliviadb_tree_lock_waits_total{tree=\"state\"}";
    let waited = "oliviadb_tree_lock_wait_microseconds_total{tree=\"state\"}";
    let holds = "oliviadb_tree_lock_long_holds_total{tree=\"state\"}";
    let durable = "oliviadb_tree_lock_long_holds_total{tree=\"durable\"}";
    let before = scrape(a).await;
    let (locked, is_locked) = mpsc::channel();
    let holder = {
        let mem = mem.clone();
        std::thread::spawn(move || {
            mem.state.with_tree(|_| {
                locked.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(1200));
            })
        })
    };
    is_locked.recv().unwrap();
    mem.state.native_read(|_, _| ());
    holder.join().unwrap();
    mem.with_tree(true, |_| std::thread::sleep(Duration::from_millis(1100)));
    let after = scrape(a).await;
    assert!(value(&after, waits) > value(&before, waits), "{after}");
    assert!(value(&after, waited) - value(&before, waited) > 500_000.0, "the reader waited about 1.2 s");
    assert_eq!(value(&after, holds) - value(&before, holds), 1.0, "{after}");
    assert_eq!(value(&after, durable) - value(&before, durable), 1.0, "{after}");
}
