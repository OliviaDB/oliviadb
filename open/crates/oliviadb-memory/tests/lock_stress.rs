// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Every kind of memory call at once from many threads, with a deadlock detector: the
//! calls take the recall index's, the durable tree's and the session tree's locks in the
//! order `crate::lockorder` checks (a call that breaks it panics). A watchdog fails the
//! test when no call completes for 20 seconds while threads are still running.

use oliviadb_memory::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

const PEOPLE: [&str; 6] = ["Ann Lee", "Bob Stone", "Cara Diaz", "Dan Wu", "Eve Ng", "Fay Ho"];

fn rem(m: &Memory, n: u64) -> Result<RememberResult, MemError> {
    let p = PEOPLE[(n % 6) as usize];
    m.remember(&Remember {
        tenant: "acme".into(),
        principal: format!("agent{}", n % 3),
        thread: format!("t{}", n % 5),
        step_id: format!("s{n}"),
        text: format!("{p} paid invoice {n} in Lisbon; {p} lives in Lisbon."),
        at_ms: None,
        entities: vec![p.into()],
        claims: vec![ClaimIn { entity: p.into(), attr: "city".into(), value: "Lisbon".into(), valid_from: None, inferred: false }],
        durability: if n.is_multiple_of(3) { Durability::Session } else { Durability::Durable },
        visibility: Visibility::Tenant,
    })
}

fn rec(n: u64) -> Recall {
    Recall {
        tenant: "acme".into(),
        principal: format!("agent{}", n % 3),
        teams: vec![],
        thread: if n.is_multiple_of(2) { Some(format!("t{}", n % 5)) } else { None },
        query: format!("{} invoice Lisbon", PEOPLE[(n % 6) as usize]),
        budget: 400,
        min_ts: None,
        known_at: None,
        valid_at: None,
        already: vec![],
    }
}

#[test]
fn all_calls_at_once_never_deadlock() {
    let d = std::env::temp_dir().join(format!("oliviadb-lockstress-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut c = Config::new(&d, oliviadb_testkit::key("master-4"));
    c.index_budget_bytes = 1 << 20;
    let m = Arc::new(Memory::open(c).unwrap());
    for n in 0..60 {
        rem(&m, n).unwrap();
    }
    let done = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let next = Arc::new(AtomicU64::new(1000));
    let v = Viewer { tenant: "acme".into(), principal: "agent0".into(), teams: vec![] };
    let mut hs = vec![];
    for kind in 0..12u64 {
        for _ in 0..2 {
            let (m, done, stop, next, v) = (m.clone(), done.clone(), stop.clone(), next.clone(), v.clone());
            hs.push(std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let n = next.fetch_add(1, Ordering::Relaxed);
                    let p = PEOPLE[(n % 6) as usize];
                    match kind {
                        0 | 1 => {
                            let _ = rem(&m, n);
                        }
                        2 | 3 => {
                            // A row predicate that reads memory again while RECALL runs.
                            let _ = m.recall_with(&rec(n), &|t, e| m.entity_attrs(t, e).is_ok());
                        }
                        4 => {
                            if let Ok(pk) = m.recall(&rec(n)) {
                                let refs: Vec<String> = pk.items.iter().take(1).map(|i| i.r#ref.clone()).collect();
                                let _ = m.feedback("acme", pk.id, &refs, None, Outcome::Success);
                            }
                        }
                        5 => {
                            let _ = m.consolidate("acme", 1);
                        }
                        6 => {
                            if let Ok(f) = m.entity_facts(&v, p, None, true)
                                && let Some(x) = f.first()
                            {
                                let _ = m.retract(&Viewer { tenant: "acme".into(), principal: "agent0".into(), teams: vec![] }, x.id, "stress", true);
                            }
                        }
                        7 => {
                            let _ = m.episodes(&v, "agent0", None);
                            let _ = m.entity_names(&v);
                            let _ = m.changes_since(&v, &[p.to_string()], 0);
                        }
                        8 => {
                            let _ = m.changes_as(&v, &Policy::allow_all(), &Default::default(), "start", 50);
                            let _ = m.expand(&v, n);
                        }
                        9 => {
                            if n.is_multiple_of(40) {
                                let _ = m.erase_subject("acme", p);
                            } else {
                                let _ = m.set_entity_attrs("acme", p, &[("tier", "gold")]);
                            }
                        }
                        10 => {
                            if n.is_multiple_of(50) {
                                let _ = m.purge_index();
                            }
                            let _ = m.index_resident_bytes();
                            m.with_tree(n.is_multiple_of(2), |db| db.last_ts());
                        }
                        _ => {
                            let _ = m.assert_fact("acme", "agent0", p, "tier", "silver", "stress", SourceKind::Agent, None);
                        }
                    }
                    done.fetch_add(1, Ordering::Relaxed);
                }
            }));
        }
    }
    let t0 = Instant::now();
    let mut last = (0, Instant::now());
    while t0.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(200));
        let n = done.load(Ordering::Relaxed);
        if n != last.0 {
            last = (n, Instant::now());
        }
        assert!(last.1.elapsed() < Duration::from_secs(20), "no call completed for 20 s: a deadlock ({n} calls done)");
        assert!(!hs.iter().any(|h| h.is_finished()), "a thread ended early (a panic: the lock order?)");
    }
    stop.store(true, Ordering::Relaxed);
    let deadline = Instant::now() + Duration::from_secs(30);
    for h in hs {
        while !h.is_finished() {
            assert!(Instant::now() < deadline, "threads did not stop: a deadlock");
            std::thread::sleep(Duration::from_millis(50));
        }
        h.join().expect("no thread panicked");
    }
    assert!(done.load(Ordering::Relaxed) > 100, "the calls ran");
    let _ = std::fs::remove_dir_all(&d);
}
