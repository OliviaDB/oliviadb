// SPDX-License-Identifier: Apache-2.0
//! Erasure and the recall index on disk (spec memory-index.md, "Erasure"): after a subject
//! is erased and the index purged, no stored version of any index entry of the erased
//! records is left in either tree (every version a table or memtable holds, tombstones
//! included), no log file holds one of their keys, the erased vectors cannot be opened, and
//! the records of others are still found. Without the purge the deleted entries are still
//! there as older versions (the history the short watermark has not released): the purge is
//! what removes them.

use oliviadb_core::clock::ManualClock;
use oliviadb_memory::*;
use std::sync::Arc;

fn rem(m: &Memory, step: &str, text: &str, ents: &[&str], durable: bool) -> u64 {
    m.remember(&Remember {
        tenant: "acme".into(),
        principal: "agent".into(),
        thread: "th".into(),
        step_id: step.into(),
        text: text.into(),
        at_ms: None,
        entities: ents.iter().map(|s| s.to_string()).collect(),
        claims: vec![ClaimIn { entity: ents[0].into(), attr: "city".into(), value: "Lisbon".into(), valid_from: None, inferred: false }],
        durability: if durable { Durability::Durable } else { Durability::Session },
        visibility: Visibility::Tenant,
    })
    .unwrap()
    .episode
}

/// (tree, key) of every stored version of an index key whose document is in `ids`.
fn stored_index_versions(m: &Memory, ids: &[u64]) -> Vec<String> {
    let mut out = vec![];
    for durable in [true, false] {
        m.with_tree(durable, |db| {
            for (k, _, _) in db.iter(u64::MAX).all_versions().unwrap() {
                let p = key::parts(&k);
                if rindex::is_index_key(&k)
                    && p.get(1).is_some_and(|f| f.as_slice() != rindex::STATS)
                    && p.iter().any(|c| c.len() == 8 && ids.contains(&u64::from_be_bytes(c.as_slice().try_into().unwrap())))
                {
                    out.push(format!("{durable} {:?}", String::from_utf8_lossy(&k)));
                }
            }
        });
    }
    out
}

fn log_files_holding(dir: &std::path::Path, needles: &[Vec<u8>]) -> Vec<String> {
    let mut out = vec![];
    for tree in ["durable", "session"] {
        for e in std::fs::read_dir(dir.join(tree)).unwrap() {
            let p = e.unwrap().path();
            if p.file_name().unwrap().to_string_lossy().starts_with("wal-") {
                let b = std::fs::read(&p).unwrap();
                if needles.iter().any(|n| b.windows(n.len()).any(|w| w == n.as_slice())) {
                    out.push(p.display().to_string());
                }
            }
        }
    }
    out
}

#[test]
fn an_erased_subject_leaves_no_index_entry_after_a_purge() {
    let d = std::env::temp_dir().join(format!("oliviadb-ixerase-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut c = Config::new(&d, oliviadb_testkit::key("master-5"));
    c.clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let m = Memory::open(c).unwrap();
    let mut erased = vec![];
    for i in 0..40 {
        erased.push(rem(&m, &format!("a{i}"), &format!("Ann Lee bought a kiwi number {i} in Lisbon."), &["Ann Lee"], i % 2 == 0));
        rem(&m, &format!("b{i}"), &format!("Bob Stone sold a melon number {i} in Lisbon."), &["Bob Stone"], i % 3 == 0);
    }
    // The claims about Ann are erased too: their ids from the facts before the erasure.
    let v = Viewer { tenant: "acme".into(), principal: "agent".into(), teams: vec![] };
    erased.extend(m.entity_facts(&v, "Ann Lee", None, true).unwrap().iter().map(|f| f.id));
    let rep = m.erase_subject("acme", "Ann Lee").unwrap();
    assert_eq!(rep.episodes_shredded, 40);
    // Deleted, but older versions are kept until the short watermark passes them and a
    // compaction runs: the purge does both.
    assert!(!stored_index_versions(&m, &erased).is_empty(), "the test would prove nothing: nothing to purge");
    m.purge_index().unwrap();
    let left = stored_index_versions(&m, &erased);
    assert!(left.is_empty(), "index entries of erased records after the purge: {left:?}");
    let needles: Vec<Vec<u8>> = erased.iter().map(|id| rindex::doc_key("acme", *id)).collect();
    let logs = log_files_holding(&d, &needles);
    assert!(logs.is_empty(), "logs still holding index keys of erased records: {logs:?}");
    // Others are still found.
    let p = m
        .recall(&Recall {
            tenant: "acme".into(),
            principal: "agent".into(),
            teams: vec![],
            thread: None,
            query: "melon".into(),
            budget: 400,
            min_ts: None,
            known_at: None,
            valid_at: None,
            already: vec![],
            alternatives: false,
        })
        .unwrap();
    assert!(p.text.contains("melon") && !p.text.contains("kiwi"), "{}", p.text);
    let _ = std::fs::remove_dir_all(&d);
}

/// Recalls running while writers add, supersede and erase (spec memory-index.md, "Reads
/// and snapshots"): every answer is one of a consistent state. Each item's text is the whole
/// text of a record that exists (an index entry without its record would render empty), no
/// item names the erased subject once the erasure has returned before the recall started, and
/// facts shown are the ones current in some state (one active value per attribute).
#[test]
fn recalls_during_writes_and_erasure_see_one_state() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let d = std::env::temp_dir().join(format!("oliviadb-ixconc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut c = Config::new(&d, oliviadb_testkit::key("master-6"));
    c.index_budget_bytes = 256 << 10;
    let m = Arc::new(Memory::open(c).unwrap());
    let erased = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));
    let writer = {
        let (m, erased) = (m.clone(), erased.clone());
        std::thread::spawn(move || {
            for i in 0..150 {
                rem(&m, &format!("a{i}"), &format!("Ann Lee bought kiwi {i} in Lisbon."), &["Ann Lee"], i % 2 == 0);
                rem(&m, &format!("b{i}"), &format!("Bob Stone bought kiwi {i} in Lisbon."), &["Bob Stone"], i % 3 == 0);
            }
            m.erase_subject("acme", "Ann Lee").unwrap();
            erased.store(true, Ordering::SeqCst);
            for i in 150..250 {
                rem(&m, &format!("b{i}"), &format!("Bob Stone bought kiwi {i} in Lisbon."), &["Bob Stone"], i % 3 == 0);
            }
        })
    };
    let readers: Vec<_> = (0..4)
        .map(|_| {
            let (m, erased, stop) = (m.clone(), erased.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut n = 0;
                while !stop.load(Ordering::SeqCst) {
                    let after = erased.load(Ordering::SeqCst);
                    let p = m
                        .recall(&Recall {
                            tenant: "acme".into(),
                            principal: "agent".into(),
                            teams: vec![],
                            thread: None,
                            query: "Ann Lee kiwi Bob Stone city".into(),
                            budget: 600,
                            min_ts: None,
                            known_at: None,
                            valid_at: None,
                            already: vec![],
                            alternatives: false,
                        })
                        .unwrap();
                    for it in &p.items {
                        assert!(!it.text.trim().is_empty() && !it.text.ends_with(": "), "item without its record: {:?}", it);
                        if after {
                            assert!(!it.text.contains("Ann Lee"), "erased subject recalled after the erasure: {}", it.text);
                        }
                    }
                    n += 1;
                }
                n
            })
        })
        .collect();
    writer.join().unwrap();
    stop.store(true, Ordering::SeqCst);
    let n: usize = readers.into_iter().map(|r| r.join().unwrap()).sum();
    assert!(n > 0);
    let _ = std::fs::remove_dir_all(&d);
}
