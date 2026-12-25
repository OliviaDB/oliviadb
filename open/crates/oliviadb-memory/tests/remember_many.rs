// SPDX-License-Identifier: Apache-2.0
//! One `remember` with many new names: the keys of the new subjects, each synced to disk, are
//! made before the store's write locks are taken, and one call takes a bounded number of
//! entities and facts.

use oliviadb_memory::crypto::KeyMirror;
use oliviadb_memory::memory::{Config, Memory, REMEMBER_MAX_ENTITIES, REMEMBER_MAX_FACTS};
use oliviadb_memory::model::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

fn call(tenant: &str, step: &str, entities: Vec<String>, claims: Vec<ClaimIn>) -> Remember {
    let text = format!("{} work at Acme.", entities.join(", "));
    Remember {
        tenant: tenant.into(),
        principal: "p".into(),
        thread: "th".into(),
        step_id: step.into(),
        text,
        at_ms: None,
        entities,
        claims,
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    }
}

fn names(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("Unit {i:05}")).collect()
}

fn dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("orm-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn key_files(d: &std::path::Path) -> usize {
    std::fs::read_dir(d.join("keys")).unwrap().count()
}

/// While the key of a new subject is being made, another tenant writes.
#[derive(Default)]
struct Writes {
    memory: OnceLock<Arc<Memory>>,
    subjects: AtomicUsize,
    held: Mutex<Vec<String>>,
}

impl KeyMirror for Writes {
    fn changed(&self, _file: &str, contents: Option<&[u8]>) {
        let Some(m) = self.memory.get().cloned() else { return };
        // The first key made in the big call: one of its subjects or its thread.
        if contents.is_none() || self.subjects.fetch_add(1, Ordering::SeqCst) != 0 {
            return;
        }
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || tx.send(m.remember(&call("other", "o1", vec![], vec![])).map(|_| ())));
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => {}
            x => self.held.lock().unwrap().push(format!("{x:?}")),
        }
    }
}

#[test]
fn another_tenant_writes_while_the_keys_of_new_names_are_made() {
    let d = dir("locks");
    let w = Arc::new(Writes::default());
    let mut c = Config::new(&d, oliviadb_testkit::key("master-many"));
    c.key_mirror = Some(w.clone());
    let m = Arc::new(Memory::open(c).unwrap());
    // Its tenant and thread keys are there before anything is measured.
    m.remember(&call("other", "o0", vec![], vec![])).unwrap();
    m.remember(&call("big", "b0", vec![], vec![])).unwrap();
    w.memory.set(m.clone()).ok().unwrap();
    m.remember(&call("big", "b1", names(20), vec![])).unwrap();
    assert!(w.subjects.load(Ordering::SeqCst) >= 20);
    assert_eq!(*w.held.lock().unwrap(), Vec::<String>::new());
    // Names that only a fact brings, the fact accepted as inferred.
    let made = w.subjects.load(Ordering::SeqCst);
    let facts = (0..20)
        .map(|i| ClaimIn { entity: format!("Factname{i} Person"), attr: "employer".into(), value: "Acme".into(), valid_from: None, inferred: true })
        .collect();
    m.remember(&call("big", "b2", vec![], facts)).unwrap();
    assert!(w.subjects.load(Ordering::SeqCst) >= made + 20);
    assert_eq!(*w.held.lock().unwrap(), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&d);
}

/// How the keys of a call reach the key mirror (a pair copies them to its standby).
#[derive(Default)]
struct Batches {
    single: AtomicUsize,
    batches: Mutex<Vec<usize>>,
}

impl KeyMirror for Batches {
    fn changed(&self, _file: &str, _contents: Option<&[u8]>) {
        self.single.fetch_add(1, Ordering::SeqCst);
    }

    fn changed_all(&self, files: &[(String, Option<Vec<u8>>)]) {
        self.batches.lock().unwrap().push(files.len());
    }
}

/// The keys of a call's new names are told to the mirror at once: a mirror that commits each
/// change holds up a node's own work for as long as there are names.
#[test]
fn the_keys_of_new_names_reach_the_mirror_in_one_step() {
    let d = dir("mirror");
    let w = Arc::new(Batches::default());
    let mut c = Config::new(&d, oliviadb_testkit::key("master-many"));
    c.key_mirror = Some(w.clone());
    let m = Memory::open(c).unwrap();
    m.remember(&call("t", "s0", vec![], vec![])).unwrap();
    let before = w.single.load(Ordering::SeqCst);
    m.remember(&call("t", "s1", names(50), vec![])).unwrap();
    assert_eq!(*w.batches.lock().unwrap(), [50]);
    assert_eq!(w.single.load(Ordering::SeqCst), before, "a key of a new name was told on its own");
    // The same step again with other names: their keys are made, not used, and taken away,
    // each in one step too.
    let others: Vec<String> = names(40).into_iter().map(|n| format!("Other {n}")).collect();
    let _ = m.remember(&call("t", "s1", others, vec![]));
    assert_eq!(*w.batches.lock().unwrap(), [50, 40, 40]);
    assert_eq!(w.single.load(Ordering::SeqCst), before, "an unused key was told on its own");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_call_takes_a_bounded_number_of_entities_and_facts() {
    let d = dir("limit");
    let m = Memory::open(Config::new(&d, oliviadb_testkit::key("master-many"))).unwrap();
    let fact = |i: usize| ClaimIn { entity: "Ann".into(), attr: format!("a{i}"), value: "Acme".into(), valid_from: None, inferred: true };
    let e = m.remember(&call("t", "s1", names(REMEMBER_MAX_ENTITIES + 1), vec![])).unwrap_err();
    assert!(e.to_string().contains("at most"), "{e}");
    let e = m.remember(&call("t", "s2", vec!["Ann".into()], (0..=REMEMBER_MAX_FACTS).map(fact).collect())).unwrap_err();
    assert!(e.to_string().contains("at most"), "{e}");
    let _ = std::fs::remove_dir_all(&d);
}

/// Keys made ahead and not used do not stay: a replayed step, and a name that joins an entity
/// by likeness, add none.
#[test]
fn an_unused_key_is_not_left_behind() {
    let d = dir("unused");
    let m = Memory::open(Config::new(&d, oliviadb_testkit::key("master-many"))).unwrap();
    m.remember(&call("t", "s1", vec!["Robert Albertson".into()], vec![])).unwrap();
    let before = key_files(&d);
    let joined = m.remember(&call("t", "s2", vec!["Bob Albertson".into()], vec![])).unwrap();
    assert_eq!(joined.matched.len(), 1, "{joined:?}");
    assert_eq!(key_files(&d), before);
    let again = m.remember(&call("t", "s2", vec!["Bob Albertson".into()], vec![])).unwrap();
    assert!(again.replayed);
    assert_eq!(key_files(&d), before);
    let _ = std::fs::remove_dir_all(&d);
}

/// The measurement: `--ignored --nocapture`, release build. How long a call with 1000 new
/// names takes, and how long another tenant's write waits meanwhile.
#[test]
#[ignore]
fn a_thousand_new_names() {
    let d = dir("measure");
    let m = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-many"))).unwrap());
    m.remember(&call("other", "o0", vec![], vec![])).unwrap();
    let big = {
        let m = m.clone();
        std::thread::spawn(move || {
            let t = Instant::now();
            m.remember(&call("big", "b1", names(1000), vec![])).unwrap();
            t.elapsed()
        })
    };
    let mut worst = Duration::ZERO;
    let mut n = 0;
    while !big.is_finished() {
        std::thread::sleep(Duration::from_millis(50));
        n += 1;
        let t = Instant::now();
        m.remember(&call("other", &format!("w{n}"), vec![], vec![])).unwrap();
        worst = worst.max(t.elapsed());
    }
    println!("1000 new names: {:?}; the longest write of another tenant meanwhile: {worst:?} ({n} writes)", big.join().unwrap());
    let _ = std::fs::remove_dir_all(&d);
}

/// The measurement for names that share their other word: what the candidates cost.
#[test]
#[ignore]
fn a_thousand_names_sharing_a_word() {
    let d = dir("shared");
    let m = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-many"))).unwrap());
    m.remember(&call("other", "o0", vec![], vec![])).unwrap();
    // Four letters each, so that no name is a number.
    let word = |mut i: usize| {
        (0..4)
            .map(|_| {
                let c = (b'a' + (i % 26) as u8) as char;
                i /= 26;
                c
            })
            .collect::<String>()
    };
    for round in 0..4 {
        let names: Vec<String> = (round * 1000..(round + 1) * 1000).map(|i| format!("Q{} Smithson", word(i * 7919))).collect();
        let big = {
            let m = m.clone();
            std::thread::spawn(move || {
                let t = Instant::now();
                m.remember(&call("big", &format!("s{round}"), names, vec![])).unwrap();
                t.elapsed()
            })
        };
        let (mut worst, mut n) = (Duration::ZERO, 0);
        while !big.is_finished() {
            std::thread::sleep(Duration::from_millis(50));
            n += 1;
            let t = Instant::now();
            m.remember(&call("other", &format!("w{round}-{n}"), vec![], vec![])).unwrap();
            worst = worst.max(t.elapsed());
        }
        println!("1000 names sharing a word, {} there before: {:?}; another tenant waited at most {worst:?} ({n} writes)", round * 1000, big.join().unwrap());
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// The measurement for facts: 1000 facts of new names, stated in the text and inferred.
#[test]
#[ignore]
fn a_thousand_facts_of_new_names() {
    let d = dir("facts");
    let m = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-many"))).unwrap());
    m.remember(&call("other", "o0", vec![], vec![])).unwrap();
    for (step, inferred) in [("stated", false), ("inferred", true)] {
        let fact = |i: usize| ClaimIn { entity: format!("{step} person {i:05}"), attr: "employer".into(), value: "Acme".into(), valid_from: None, inferred };
        let mut req = call("big", step, vec![], (0..1000).map(fact).collect());
        if !inferred {
            req.text = (0..1000).map(|i| format!("{step} person {i:05} works at Acme.")).collect::<Vec<_>>().join(" ");
        }
        let big = {
            let m = m.clone();
            std::thread::spawn(move || {
                let t = Instant::now();
                let r = m.remember(&req).unwrap();
                (t.elapsed(), r.decisions.len())
            })
        };
        let (mut worst, mut n) = (Duration::ZERO, 0);
        while !big.is_finished() {
            std::thread::sleep(Duration::from_millis(50));
            n += 1;
            let t = Instant::now();
            m.remember(&call("other", &format!("{step}-{n}"), vec![], vec![])).unwrap();
            worst = worst.max(t.elapsed());
        }
        let (took, decided) = big.join().unwrap();
        println!("1000 facts ({step}): {took:?}, {decided} decisions; another tenant waited at most {worst:?} ({n} writes)");
    }
    let _ = std::fs::remove_dir_all(&d);
}
