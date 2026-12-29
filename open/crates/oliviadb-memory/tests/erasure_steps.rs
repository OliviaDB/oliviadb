// SPDX-License-Identifier: Apache-2.0
//! An erasure works in steps and beside other callers (OliviaDB/oliviadb#1234). Whatever is
//! called between two steps, wherever the process is killed, and whichever version began it:
//! nothing of the person is served meanwhile, and nothing is left at the end.

use oliviadb_core::clock::ManualClock;
use oliviadb_memory::state::{Put, Search, StateError};
use oliviadb_memory::*;
use std::collections::{HashMap, HashSet};
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Every point an erasure can be stopped at (`Config::erase_stop`).
const POINTS: std::ops::RangeInclusive<u8> = 1..=9;

fn config(d: &Path, stop: Option<u8>) -> Config {
    let mut c = Config::new(d, oliviadb_testkit::key("master-1234"));
    c.clock = Arc::new(ManualClock::new(1_700_000_000_000));
    c.erase_stop = stop;
    c
}

fn open(d: &Path, stop: Option<u8>) -> Memory {
    Memory::open(config(d, stop)).unwrap()
}

fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-ersteps-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn remember(m: &Memory, step: &str, about: &[&str], text: &str, fact: Option<(&str, &str, &str)>, durability: Durability) -> Result<u64, MemError> {
    m.remember(&Remember {
        tenant: "t".into(),
        principal: "agent".into(),
        thread: "th".into(),
        step_id: step.into(),
        text: text.into(),
        at_ms: None,
        entities: about.iter().map(|s| s.to_string()).collect(),
        claims: fact.into_iter().map(|(e, a, v)| ClaimIn { entity: e.into(), attr: a.into(), value: v.into(), valid_from: None, inferred: false }).collect(),
        durability,
        visibility: Visibility::Tenant,
    })
    .map(|r| r.episode)
}

fn ns() -> Vec<String> {
    vec!["prefs".into()]
}

fn viewer() -> Viewer {
    Viewer { tenant: "t".into(), principal: "agent".into(), teams: vec![] }
}

/// Alice, also known as Ally, and Bob, with one episode about both.
fn fill(m: &Memory) {
    let day = "met on March 10, 2025";
    for i in 0..5 {
        remember(m, &format!("a{i}"), &["Alice"], &format!("Alice {day} note {i}"), None, Durability::Durable).unwrap();
        remember(m, &format!("s{i}"), &["Alice"], &format!("Alice {day} aside {i}"), None, Durability::Session).unwrap();
    }
    remember(m, "f1", &["Alice"], "Alice lives in Zurich", Some(("Alice", "city", "Zurich")), Durability::Durable).unwrap();
    remember(m, "both", &["Alice", "Bob"], "Alice met Bob in Geneva", None, Durability::Durable).unwrap();
    remember(m, "b", &["Bob"], &format!("Bob {day}, likes tea"), Some(("Bob", "drink", "tea")), Durability::Durable).unwrap();
    m.add_alias("t", "Alice", "Ally").unwrap();
    remember(m, "f2", &["Ally"], "Ally has the phone 5551234", Some(("Ally", "phone", "5551234")), Durability::Durable).unwrap();
    m.state.put("t", "agent", &ns(), "alice", serde_json::json!({"subject": "Alice", "theme": "darkmode"}), &Put::default()).unwrap();
    m.state.put("t", "agent", &ns(), "bob", serde_json::json!({"subject": "Bob", "theme": "light"}), &Put::default()).unwrap();
}

/// What identifies Alice in the store: her entity's id and her episodes' and claims' ids.
struct Traces {
    eid: String,
    ids: HashSet<u64>,
}

fn traces_of(m: &Memory) -> Traces {
    let x = m.export_subject("t", "Alice").unwrap();
    let ids = ["claims", "episodes"].iter().flat_map(|k| x[k].as_array().unwrap()).map(|r| r["id"].as_u64().unwrap()).collect();
    Traces { eid: x["id"].as_str().unwrap().into(), ids }
}

/// The keys of the tenant that still name one of those ids. The step records (`IP`) stay by
/// design: they hold an episode's id and sealed decisions. The counts (`QS`) are keyed by a
/// commit's time, which may be the number an id is.
fn left(m: &Memory, t: &Traces) -> Vec<String> {
    let mut out = vec![];
    for durable in [true, false] {
        m.with_tree(durable, |db| {
            let mut it = db.iter(u64::MAX);
            it.seek(b"t\0").unwrap();
            while it.valid() && it.key().starts_with(b"t\0") {
                let p = key::parts(it.key());
                let named = |b: &[u8]| b == t.eid.as_bytes() || <[u8; 8]>::try_from(b).is_ok_and(|b| t.ids.contains(&u64::from_be_bytes(b)));
                if p[1] != b"IP" && p[1] != b"QS" && (p.iter().any(|x| named(x)) || it.value().windows(t.eid.len()).any(|w| w == t.eid.as_bytes())) {
                    out.push(format!("{} {}", if durable { "durable" } else { "session" }, String::from_utf8_lossy(it.key()).escape_debug()));
                }
                it.next().unwrap();
            }
        });
    }
    out
}

fn finish(m: &Memory) -> Vec<String> {
    let lines = std::sync::Mutex::new(vec![]);
    m.finish_interrupted_erasures(&|l| lines.lock().unwrap().push(l.to_string())).unwrap();
    let lines = lines.into_inner().unwrap();
    assert!(lines.iter().all(|l| !l.contains("Alice") && !l.contains("Ally")), "{lines:?}");
    lines
}

fn gone(m: &Memory, t: &Traces, what: &str) {
    assert_eq!(left(m, t), Vec::<String>::new(), "{what}");
    assert!(!m.has_interrupted_erasures().unwrap(), "{what}");
    assert!(m.keys.is_destroyed(&format!("s:t:{}", t.eid)), "{what}");
    assert!(matches!(m.export_subject("t", "Alice"), Err(MemError::NotFound(_))), "{what}");
    assert_eq!(m.entity_names(&viewer()).unwrap(), ["Bob"], "{what}");
    assert_eq!(m.export_subject("t", "Bob").unwrap()["claims"].as_array().unwrap().len(), 1, "{what}");
    assert!(m.state.get("t", "agent", &ns(), "bob").unwrap().is_some(), "{what}");
    // The counts recall ranks with are of what is there: Bob's episode and his fact.
    assert_eq!(m.len(), 2, "{what}");
}

fn refused<T: std::fmt::Debug>(r: Result<T, MemError>, what: &str) {
    assert!(matches!(&r, Err(MemError::Unavailable(e)) if e.contains("erasure of this subject")), "{what}: {r:?}");
}

/// Every write about the person is refused from the erasure's record to its end, also when her
/// names cannot be read any more (the store is opened again after the key is destroyed).
#[test]
fn no_write_reaches_a_person_under_erasure() {
    for point in POINTS {
        let d = dir(&format!("w{point}"));
        let mut m = open(&d, Some(point));
        fill(&m);
        let t = traces_of(&m);
        let fact = *t.ids.iter().max().unwrap();
        m.erase_subject("t", "Alice").unwrap_err();
        for reopened in [false, true] {
            if reopened {
                drop(m);
                m = open(&d, None);
            }
            if point == 1 && !reopened {
                // Recorded, not yet marked: only a test stops here and goes on.
                continue;
            }
            if point == 5 {
                continue;
            }
            let what = format!("point {point}, reopened {reopened}");
            // Once the aliases are deleted and the store is opened again, no name leads to her:
            // a write under it is about somebody new.
            if !(reopened && matches!(point, 4 | 6 | 7 | 8 | 9)) {
                refused(m.assert_fact("t", "agent", "Alice", "city", "Basel", "x", SourceKind::Agent, None), &what);
                refused(m.rectify("t", "Ally", "city", "Bern", "r1"), &what);
                refused(m.remove_alias("t", "Alice", "Ally"), &what);
                refused(m.add_alias("t", "Alice", "Lissy"), &what);
                refused(m.set_entity_attrs("t", "Alice", &[("a", "b")]), &what);
                refused(m.legal_hold("t", "Alice", "court", u64::MAX), &what);
                refused(remember(&m, "new", &["Alice"], "Alice again", Some(("Alice", "city", "Basel")), Durability::Durable), &what);
                refused(m.export_subject("t", "Alice"), &what);
            }
            if matches!(point, 1..=3) {
                refused(m.retract(&viewer(), fact, "wrong", false), &what);
            }
            assert!(!left(&m, &t).is_empty(), "{what}: this test looks at an erasure under way");
        }
        drop(m);
        let m = open(&d, None);
        finish(&m);
        gone(&m, &t, &format!("point {point}"));
        drop(m);
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// Facts asserted about the person while she is erased are refused or erased with her; none is
/// acknowledged and left behind.
#[test]
fn facts_asserted_during_an_erasure_leave_nothing() {
    let d = dir("race");
    let mut c = config(&d, None);
    c.unsynced = true;
    let m = Arc::new(Memory::open(c).unwrap());
    fill(&m);
    for i in 0..3000 {
        remember(&m, &format!("x{i}"), &["Alice"], &format!("Alice note {i}"), None, Durability::Durable).unwrap();
    }
    let mut t = traces_of(&m);
    let (acked, over) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
    let writer = {
        let (m, acked, over) = (m.clone(), acked.clone(), over.clone());
        std::thread::spawn(move || {
            let mut ids = vec![];
            let mut i = 0;
            // Up to the first refusal: a write after the erasure's end would be about a new person.
            while !over.load(Ordering::SeqCst) {
                match m.assert_fact("t", "agent", "Alice", &format!("salary{i}"), &format!("secret{i}"), "x", SourceKind::Agent, None) {
                    Ok((Decision::New(id), _)) => ids.push(id),
                    Err(MemError::Unavailable(_)) => return ids,
                    r => panic!("{r:?}"),
                }
                acked.fetch_add(1, Ordering::SeqCst);
                i += 1;
            }
            ids
        })
    };
    while acked.load(Ordering::SeqCst) < 50 {
        std::thread::yield_now();
    }
    let rep = m.erase_subject("t", "Alice").unwrap();
    over.store(true, Ordering::SeqCst);
    let ids = writer.join().unwrap();
    assert!(rep.claims_deleted >= ids.len(), "{} of {}", rep.claims_deleted, ids.len());
    t.ids.extend(ids);
    gone(&m, &t, "race");
    let (changes, _) = m.changes_as(&viewer(), &Policy::allow_all(), &HashMap::new(), "start", 100_000).unwrap();
    assert!(changes.iter().all(|c| c.attr.as_ref().is_none_or(|a| !a.starts_with("salary"))), "the change stream names what was erased");
    drop(m);
    let _ = std::fs::remove_dir_all(&d);
}

/// Two callers erase the same person at once: each record is counted out once.
#[test]
fn two_erasures_of_one_person_at_once() {
    let d = dir("twice");
    let mut c = config(&d, None);
    c.unsynced = true;
    let m = Arc::new(Memory::open(c).unwrap());
    fill(&m);
    for i in 0..2000 {
        remember(&m, &format!("x{i}"), &["Alice"], &format!("Alice note {i}"), None, Durability::Durable).unwrap();
    }
    let t = traces_of(&m);
    let both = Arc::new(std::sync::Barrier::new(2));
    let run = |m: Arc<Memory>, both: Arc<std::sync::Barrier>| {
        std::thread::spawn(move || {
            both.wait();
            m.erase_subject("t", "Alice").map(|r| r.episodes_shredded)
        })
    };
    let (a, b) = (run(m.clone(), both.clone()), run(m.clone(), both));
    let r = [a.join().unwrap(), b.join().unwrap()];
    assert!(r.iter().all(|r| matches!(r, Ok(_) | Err(MemError::NotFound(_)))), "{r:?}");
    assert_eq!(r.iter().flatten().sum::<usize>(), 2013, "{r:?}");
    gone(&m, &t, "twice");
    drop(m);
    let m = open(&d, None);
    gone(&m, &t, "twice, reopened");
    drop(m);
    let _ = std::fs::remove_dir_all(&d);
}

/// What a server does before its ports open leaves nothing to be read, wherever the erasure was
/// stopped: the slow rest runs beside the callers.
#[test]
fn nothing_can_be_read_once_an_interrupted_erasure_is_prepared() {
    for point in POINTS {
        let d = dir(&format!("r{point}"));
        let m = open(&d, Some(point));
        fill(&m);
        let t = traces_of(&m);
        m.erase_subject("t", "Alice").unwrap_err();
        drop(m);
        let m = open(&d, None);
        assert_eq!(m.prepare_interrupted_erasures(&|_| {}).unwrap(), 1);
        let what = format!("point {point}");
        assert!(m.keys.is_destroyed(&format!("s:t:{}", t.eid)), "{what}");
        let ours = |i: &oliviadb_memory::state::Item| i.key == "bob";
        assert!(m.state.list("t", "agent", &ns(), None, 10, false).unwrap().iter().all(ours), "{what}");
        let s = Search { prefix: ns(), query: Some("darkmode".into()), limit: 5, ..Default::default() };
        assert!(m.state.search("t", "agent", &s).unwrap().iter().all(ours), "{what}");
        assert!(m.state.transact("t", "agent", Default::default(), |tx| tx.get(&ns(), "alice")).unwrap().0.is_none(), "{what}");
        let v = viewer();
        let texts = [
            serde_json::to_string(&m.export_subject("t", "Bob").unwrap()).unwrap(),
            format!("{:?}", m.episodes(&v, "agent", None)),
            format!(
                "{:?}",
                m.own_records(&v, &Policy::allow_all(), &HashMap::new(), &OwnFilter { status: Some("any".into()), ..Default::default() }, None, 100)
            ),
            format!("{:?}", m.changes_as(&v, &Policy::allow_all(), &HashMap::new(), "start", 1000).unwrap().0),
            format!("{:?}", m.entity_names(&v).unwrap()),
        ];
        for x in &texts {
            assert!(!["Alice", "Ally", "Zurich", "Geneva", "5551234"].iter().any(|w| x.contains(w)), "{what}: {x}");
            assert!(!x.is_empty());
        }
        assert_eq!(m.export_subject("t", "Bob").unwrap()["episodes"].as_array().unwrap().len(), 1, "{what}: only his own");
        assert_eq!(m.finish_interrupted_erasures_until(&|_| {}, &|| false).unwrap(), 0);
        gone(&m, &t, &what);
        drop(m);
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// While names can be read, a document about the person is refused by every way to write one.
#[test]
fn state_documents_about_a_person_under_erasure_are_refused() {
    let d = dir("state");
    let m = open(&d, Some(2));
    fill(&m);
    m.erase_subject("t", "Alice").unwrap_err();
    let doc = || serde_json::json!({"subject": "Alice"});
    let r = [
        m.state.put("t", "agent", &ns(), "x", doc(), &Put::default()).map(|_| ()),
        m.state.append("t", "agent", &ns(), doc(), &Put::default()).map(|_| ()),
        m.state.transact("t", "agent", Default::default(), |tx| tx.put(&ns(), "y", doc(), &Put::default())).map(|_| ()),
    ];
    assert!(r.iter().all(|r| matches!(r, Err(StateError::Unavailable(_)))), "{r:?}");
    drop(m);
    let _ = std::fs::remove_dir_all(&d);
}

/// A transaction that wrote a document about the person before the erasure began and would commit
/// while it runs is refused: the erasure has looked for her documents already. One about Bob
/// commits.
#[test]
fn a_transaction_open_when_an_erasure_begins_leaves_no_document() {
    let d = dir("open-tx");
    let m = open(&d, Some(2));
    fill(&m);
    let mut erased = false;
    let mut write = |who: &str| {
        m.state.transact("t", "agent", Default::default(), |tx| {
            let v = tx.put(&ns(), "late", serde_json::json!({"subject": who}), &Put::default())?;
            if !std::mem::replace(&mut erased, true) {
                // Stopped once her documents are deleted: under way, as a long one is.
                m.erase_subject("t", "Alice").unwrap_err();
            }
            Ok(v)
        })
    };
    let r = write("Alice");
    assert!(matches!(&r, Err(StateError::Unavailable(e)) if e.contains("erasure of this subject")), "{r:?}");
    assert!(m.state.subject_items("t", "Alice").unwrap().is_empty());
    write("Bob").unwrap();
    assert_eq!(m.state.subject_items("t", "Bob").unwrap().len(), 2);
    drop(m);
    let _ = std::fs::remove_dir_all(&d);
}

/// An erasure that failed after its first deletions is completed by repeating it, in the same
/// process and without a restart.
#[test]
fn repeating_a_failed_erasure_completes_it() {
    // One batch holds all of a tree here: the repeat has none left to stop at.
    for point in [8, 9] {
        let d = dir(&format!("again{point}"));
        let m = open(&d, Some(point));
        fill(&m);
        let t = traces_of(&m);
        m.erase_subject("t", "Alice").unwrap_err();
        assert!(!left(&m, &t).is_empty());
        let rep = match m.erase_subject("t", "Alice") {
            Ok(r) => r,
            Err(e) => panic!("point {point}: {e}"),
        };
        assert!(rep.finished_interrupted);
        gone(&m, &t, &format!("point {point}"));
        drop(m);
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// A server that is stopped ends the recovery between two steps, and the next start goes on.
#[test]
fn a_stop_ends_the_recovery_between_two_steps() {
    let d = dir("stop");
    let m = open(&d, Some(1));
    fill(&m);
    let t = traces_of(&m);
    m.erase_subject("t", "Alice").unwrap_err();
    drop(m);
    let mut stops = 0;
    for asked in 0..12 {
        let m = open(&d, None);
        let n = AtomicUsize::new(0);
        let left_over = m.finish_interrupted_erasures_until(&|_| {}, &|| n.fetch_add(1, Ordering::SeqCst) >= asked).unwrap();
        assert_eq!(left_over, m.has_interrupted_erasures().unwrap() as usize, "after {asked} steps");
        if left_over == 0 {
            break;
        }
        stops += 1;
    }
    assert!(stops > 3, "it ended at {stops} different steps");
    let m = open(&d, None);
    finish(&m);
    gone(&m, &t, "stopped");
    drop(m);
    let _ = std::fs::remove_dir_all(&d);
}

/// The claims about others that rest on an erased episode alone are named for review.
#[test]
fn claims_that_rest_on_an_erased_episode_are_named() {
    let d = dir("review");
    let m = open(&d, None);
    fill(&m);
    remember(&m, "c", &["Alice"], "Alice says Carl plays chess", Some(("Carl", "game", "chess")), Durability::Durable).unwrap();
    let carl = m.export_subject("t", "Carl").unwrap()["claims"][0]["id"].as_u64();
    // As far as the text names him he is in the claim alone: the episode is about Alice.
    let rep = m.erase_subject("t", "Alice").unwrap();
    assert_eq!(rep.needs_review, carl.into_iter().collect::<Vec<_>>());
    drop(m);
    let _ = std::fs::remove_dir_all(&d);
}

/// The child of the next test: erases up to the point it is told, says so, and waits.
#[test]
fn erase_up_to_a_point_and_wait_to_be_killed() {
    let Ok(at) = std::env::var("OLIVIADB_TEST_ERASE_AT") else { return };
    let (point, d) = at.split_once(' ').unwrap();
    let m = open(Path::new(d), Some(point.parse().unwrap()));
    let r = if m.has_interrupted_erasures().unwrap() { finish(&m).pop().unwrap() } else { m.erase_subject("t", "Alice").unwrap_err().to_string() };
    println!("\nstopped: {r}");
    loop {
        std::thread::park();
    }
}

fn kill_at(d: &Path, point: u8) {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "erase_up_to_a_point_and_wait_to_be_killed", "--nocapture"])
        .env("OLIVIADB_TEST_ERASE_AT", format!("{point} {}", d.display()))
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let out = std::io::BufReader::new(child.stdout.take().unwrap());
    let line = out.lines().map_while(Result::ok).find(|l| l.starts_with("stopped: ")).expect("the child ended early");
    assert!(line.contains(&format!("erasure point {point}")), "{line}");
    // SIGKILL (TerminateProcess on Windows): nothing of the process runs any more.
    child.kill().unwrap();
    child.wait().unwrap();
}

/// `kill -9` at every step of an erasure, and at every step of the recovery after it.
#[test]
fn a_kill_at_every_step_leaves_an_erasure_that_the_next_start_finishes() {
    for point in POINTS {
        let d = dir(&format!("k{point}"));
        let m = open(&d, None);
        fill(&m);
        let t = traces_of(&m);
        drop(m);
        kill_at(&d, point);
        let m = open(&d, None);
        assert!(m.has_interrupted_erasures().unwrap(), "point {point}");
        finish(&m);
        gone(&m, &t, &format!("killed at {point}"));
        drop(m);
        let _ = std::fs::remove_dir_all(&d);
    }
    for point in [3, 4, 6, 7, 8, 9] {
        let d = dir(&format!("kk{point}"));
        let m = open(&d, None);
        fill(&m);
        let t = traces_of(&m);
        drop(m);
        kill_at(&d, 1);
        kill_at(&d, point);
        let m = open(&d, None);
        finish(&m);
        gone(&m, &t, &format!("recovery killed at {point}"));
        drop(m);
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// Stores that 0.7.0 left at each of its five points (it had one lock from the claims to the
/// entity's record, so none in between): [`fill`] and a stopped erasure, run on its sources.
#[test]
fn an_erasure_that_0_7_0_began_is_finished() {
    let d = dir("v070");
    std::fs::create_dir_all(&d).unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/half_erased_0_7_0.tar.gz");
    let ok = Command::new("tar").arg("xzf").arg(&fixture).arg("-C").arg(&d).status().unwrap().success();
    assert!(ok, "tar");
    for n in 1..=5 {
        let store = d.join(format!("p{n}"));
        let eid = std::fs::read_to_string(store.join("erased")).unwrap();
        let (eid, ids) = eid.trim().split_once(' ').unwrap();
        let t = Traces { eid: eid.into(), ids: ids.split(',').map(|i| i.parse().unwrap()).collect() };
        let m = open(&store.join("memory"), None);
        let lines = finish(&m);
        assert!(lines.last().unwrap().starts_with("finished the erasure"), "{lines:?}");
        gone(&m, &t, &format!("0.7.0 at {n}"));
        drop(m);
        // The format is as it was: opened again, there is nothing to do.
        assert!(finish(&open(&store.join("memory"), None)).is_empty());
    }
    let _ = std::fs::remove_dir_all(&d);
}
