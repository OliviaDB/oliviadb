// SPDX-License-Identifier: Apache-2.0
//! The synced trees of agent memory and agent state keep zero-filled space ahead of their
//! write-ahead logs (issue #210), so that a log sync persists the data and not also a new file
//! length. What is counted is the length of the log files: a log written without the option is
//! as long as its records (core `tests/log_prealloc.rs` shows both), with it a multiple of the
//! step. Recovery over a stale zero tail is tested in core.
// Preallocation is a Unix feature: on other systems the file has nothing to test.
#![cfg(unix)]

use oliviadb_memory::*;
use std::path::Path;

fn logs(dir: &Path) -> Vec<u64> {
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    rd.map(|e| e.unwrap()).filter(|e| e.file_name().to_string_lossy().starts_with("wal-")).map(|e| e.metadata().unwrap().len()).collect()
}

#[cfg(unix)]
#[test]
fn memory_and_state_logs_are_preallocated() {
    let d = std::env::temp_dir().join(format!("oliviadb-prealloc-mem-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut c = Config::new(&d, oliviadb_testkit::key("master-prealloc"));
    c.cache_bytes = Some(8 << 20); // the agent-state tree is opened by Memory::open too
    let m = Memory::open(c).unwrap();
    let step = oliviadb_core::db::LOG_PREALLOC;
    m.state.put("acme", "a", &["ns".to_string()], "k", serde_json::json!({"v": 1}), &oliviadb_memory::state::Put::default()).unwrap();
    for tree in ["durable", "state"] {
        let l = logs(&d.join(tree));
        assert!(!l.is_empty(), "{tree} has a log");
        assert!(l.iter().all(|n| *n > 0 && n % step == 0), "{tree}: log lengths {l:?} are not whole steps of {step}");
    }
    // The session tree holds nothing that outlives the process: no space is kept for it.
    assert!(logs(&d.join("session")).iter().all(|n| *n < step));
    drop(m);
    // Reopened over the zero tails: the stores open.
    let mut c = Config::new(&d, oliviadb_testkit::key("master-prealloc"));
    c.cache_bytes = Some(8 << 20);
    drop(Memory::open(c).unwrap());
    let _ = std::fs::remove_dir_all(&d);
}
