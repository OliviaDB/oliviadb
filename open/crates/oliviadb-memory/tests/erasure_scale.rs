// SPDX-License-Identifier: Apache-2.0
//! OliviaDB/oliviadb#1234: erasing a person must derive DAY keys from the episode's own timestamp
//! and text without scanning the tenant's other DAY entries (falling back to at most ONE pass
//! when text cannot be decrypted), work in bounded steps so writers of other tenants get in
//! between, and block/hide the subject while an interrupted erasure is pending.

use oliviadb_core::clock::ManualClock;
use oliviadb_memory::state::StateError;
use oliviadb_memory::*;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

fn config(d: &Path, stop: Option<u8>) -> Config {
    let mut c = Config::new(d, oliviadb_testkit::key("master-1234"));
    c.unsynced = true;
    c.clock = Arc::new(ManualClock::new(1_700_000_000_000));
    c.erase_stop = stop;
    c
}

fn remember_ep(m: &Memory, tenant: &str, step: &str, who: &str, text: &str) -> u64 {
    m.remember(&Remember {
        tenant: tenant.into(),
        principal: "agent".into(),
        thread: "th".into(),
        step_id: step.into(),
        text: text.into(),
        at_ms: None,
        entities: vec![who.into()],
        claims: vec![],
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    })
    .unwrap()
    .episode
}

fn count_day_entries_for(m: &Memory, tenant: &str, ids: &HashSet<u64>) -> (usize, usize) {
    let mut matched = 0usize;
    let mut total = 0usize;
    m.with_tree(true, |db| {
        let pre = oliviadb_memory::key::key(&[tenant.as_bytes(), b"QY"]);
        let mut it = db.iter(u64::MAX);
        it.seek(&pre).unwrap();
        while it.valid() && it.key().starts_with(&pre) {
            total += 1;
            let p = oliviadb_memory::key::parts(it.key());
            if let Some(id) = p.last().and_then(|x| <[u8; 8]>::try_from(x.as_slice()).ok()).map(u64::from_be_bytes)
                && ids.contains(&id)
            {
                matched += 1;
            }
            it.next().unwrap();
        }
    });
    (matched, total)
}

#[test]
fn erasing_1000_episodes_with_0_and_30000_others_bounds_work_and_other_tenant_wait() {
    for other_count in [0usize, 30_000usize] {
        let dir = std::env::temp_dir().join(format!("oliviadb-erscale-{other_count}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let m = Arc::new(Memory::open(config(&dir, None)).unwrap());

        let mut alice_ids = HashSet::with_capacity(1_000);
        for i in 0..1_000 {
            alice_ids.insert(remember_ep(&m, "t", &format!("a-{i}"), "Alice", &format!("Alice met on March 10, 2025 note {i}")));
        }
        for i in 0..other_count {
            remember_ep(&m, "t", &format!("b-{i}"), "Bob", &format!("Bob met on March 11, 2025 note {i}"));
        }
        remember_ep(&m, "other", "o-init", "Carol", "Carol init");

        // Sanity check: Alice's DAY entries exist before erasure (2 per episode: base day + 2025-03-10).
        let (alice_days_before, _) = count_day_entries_for(&m, "t", &alice_ids);
        assert_eq!(alice_days_before, 2_000, "other_count={other_count}");

        m.reset_day_entries_scanned();
        let stop = Arc::new(AtomicBool::new(false));
        let m2 = m.clone();
        let stop2 = stop.clone();
        let writer = std::thread::spawn(move || {
            let mut max_wait = Duration::ZERO;
            let mut writes = 0u64;
            while !stop2.load(Ordering::Relaxed) {
                let t0 = Instant::now();
                remember_ep(&m2, "other", &format!("o-{writes}"), "Carol", "Carol ping");
                max_wait = max_wait.max(t0.elapsed());
                writes += 1;
            }
            (writes, max_wait)
        });
        std::thread::sleep(Duration::from_millis(15));

        let t0 = Instant::now();
        let rep = m.erase_subject("t", "Alice").unwrap();
        let erase_dur = t0.elapsed();
        stop.store(true, Ordering::Relaxed);
        let (writes, max_wait) = writer.join().unwrap();

        let scanned = m.day_entries_scanned();
        let (alice_days_after, total_days_after) = count_day_entries_for(&m, "t", &alice_ids);
        eprintln!(
            "other_count={other_count}: erase={erase_dur:?} day_entries_scanned={scanned} other_writes={writes} longest_other_wait={max_wait:?} remaining_days={total_days_after}"
        );
        assert_eq!(rep.episodes_shredded, 1_000);
        // Zero scan of other episodes' DAY entries in both 0-other and 30,000-other tenants.
        assert_eq!(scanned, 0, "other_count={other_count}: normal erasure must not scan tenant DAY entries");
        assert_eq!(alice_days_after, 0, "all of Alice's DAY entries must be deleted");
        assert_eq!(total_days_after, other_count * 2, "all of Bob's DAY entries must stay intact");
        assert!(
            max_wait < Duration::from_millis(500),
            "other_count={other_count}: other tenant waited {max_wait:?} during {erase_dur:?} erasure ({writes} writes)"
        );
        // Nothing of Alice remains readable.
        assert!(matches!(m.export_subject("t", "Alice"), Err(MemError::NotFound(_))));
        drop(m);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn fallback_single_pass_after_kek_destroyed_scans_day_family_at_most_once() {
    let dir = std::env::temp_dir().join(format!("oliviadb-erfb-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut alice_ids = HashSet::new();
    {
        let m = Memory::open(config(&dir, Some(3))).unwrap();
        // 300 episodes (> 256 so progress logging triggers) + 1,000 others.
        for i in 0..300 {
            alice_ids.insert(remember_ep(&m, "t", &format!("a-{i}"), "Alice", &format!("Alice met on March 10, 2025 note {i}")));
        }
        for i in 0..1_000 {
            remember_ep(&m, "t", &format!("b-{i}"), "Bob", &format!("Bob met on March 11, 2025 note {i}"));
        }
        // Stop right after KEK destruction (point 3): text can no longer be decrypted on restart.
        let e = m.erase_subject("t", "Alice").unwrap_err().to_string();
        assert!(e.contains("erasure point 3"), "{e}");
    }
    let m = Memory::open(config(&dir, None)).unwrap();
    assert!(m.has_interrupted_erasures().unwrap());
    m.reset_day_entries_scanned();
    let lines = std::sync::Mutex::new(vec![]);
    m.finish_interrupted_erasures(&|l| lines.lock().unwrap().push(l.to_string())).unwrap();
    let scanned = m.day_entries_scanned();
    let lines = lines.into_inner().unwrap();
    // Single pass over the tenant's DAY entries (~2,600 entries), never 300 * 2,600 = 780,000.
    assert!(scanned <= 3_000, "fallback must scan DAY family at most once, scanned {scanned}");
    assert!(lines.iter().any(|l| l.contains("256/300 records removed")), "expected progress log line: {lines:?}");
    assert!(lines.iter().all(|l| !l.contains("Alice")), "no PII in logs: {lines:?}");
    let (alice_days_after, total_days_after) = count_day_entries_for(&m, "t", &alice_ids);
    assert_eq!(alice_days_after, 0, "all of Alice's DAY entries must be gone after fallback");
    assert_eq!(total_days_after, 2_000, "all of Bob's DAY entries must stay intact");
    assert!(!m.has_interrupted_erasures().unwrap());
    drop(m);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pending_interrupted_erasure_blocks_reads_and_writes_of_that_subject_until_finished() {
    let dir = std::env::temp_dir().join(format!("oliviadb-erblk-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    {
        let m = Memory::open(config(&dir, Some(1))).unwrap();
        remember_ep(&m, "t", "a-1", "Alice", "Alice met on 2025-03-10");
        remember_ep(&m, "t", "b-1", "Bob", "Bob met on 2025-03-11");
        m.state.put("t", "agent", &["prefs".into()], "alice", serde_json::json!({"subject": "Alice", "theme": "dark"}), &Default::default()).unwrap();
        m.state.put("t", "agent", &["prefs".into()], "bob", serde_json::json!({"subject": "Bob", "theme": "light"}), &Default::default()).unwrap();
        let e = m.erase_subject("t", "Alice").unwrap_err().to_string();
        assert!(e.contains("erasure point 1"), "{e}");
    }
    // Reopen without calling finish_interrupted_erasures yet (simulates port open while recovery runs).
    let m = Memory::open(config(&dir, None)).unwrap();
    assert!(m.has_interrupted_erasures().unwrap());
    let v = Viewer { tenant: "t".into(), principal: "agent".into(), teams: vec![] };
    // Reads hide Alice while Bob remains visible.
    assert_eq!(m.entity_names(&v).unwrap(), vec!["Bob"]);
    assert!(m.episodes(&v, "agent", None).iter().all(|e| !e.text.contains("Alice")));
    // Export and writes touching Alice are refused (Unavailable / 503).
    assert!(matches!(m.export_subject("t", "Alice"), Err(MemError::Unavailable(_))));
    let w_err = m.remember(&Remember {
        tenant: "t".into(),
        principal: "agent".into(),
        thread: "th".into(),
        step_id: "a-new".into(),
        text: "Alice returned".into(),
        at_ms: None,
        entities: vec!["Alice".into()],
        claims: vec![],
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    });
    assert!(matches!(w_err, Err(MemError::Unavailable(_))), "{w_err:?}");
    // State reads and writes for Alice are refused, while Bob works.
    assert!(matches!(m.state.get("t", "agent", &["prefs".into()], "alice"), Err(StateError::Unavailable(_))));
    assert!(matches!(
        m.state.put("t", "agent", &["prefs".into()], "alice2", serde_json::json!({"subject": "Alice", "k": 1}), &Default::default()),
        Err(StateError::Unavailable(_))
    ));
    assert!(m.state.get("t", "agent", &["prefs".into()], "bob").unwrap().is_some());
    remember_ep(&m, "t", "b-2", "Bob", "Bob still writable");

    // Once recovery finishes, Alice is gone and Bob is intact.
    m.finish_interrupted_erasures(&|_| {}).unwrap();
    assert!(!m.has_interrupted_erasures().unwrap());
    assert!(matches!(m.export_subject("t", "Alice"), Err(MemError::NotFound(_))));
    assert_eq!(m.export_subject("t", "Bob").unwrap()["episodes"].as_array().unwrap().len(), 2);
    drop(m);
    let _ = std::fs::remove_dir_all(&dir);
}
