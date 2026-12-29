// SPDX-License-Identifier: Apache-2.0
//! A data key file that is lost or damaged is not an erasure: what it protects is never
//! reported as absent, no new key takes its place, and with the file put back everything is
//! there again.
use oliviadb_core::clock::ManualClock;
use oliviadb_memory::state::Put;
use oliviadb_memory::*;
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn open(d: &Path) -> Memory {
    let mut c = Config::new(d, oliviadb_testkit::key("master-9"));
    c.clock = Arc::new(ManualClock::new(1_700_000_000_000));
    Memory::open(c).unwrap()
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-lostkey-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn key_file(d: &Path, id: &str) -> PathBuf {
    d.join("keys").join(id.bytes().map(|b| format!("{b:02x}")).collect::<String>())
}

/// The id of the one subject key of the tenant (its file is named by the id's bytes in hex).
fn subject_key(d: &Path) -> String {
    let prefix = "s:acme:".bytes().map(|b| format!("{b:02x}")).collect::<String>();
    let name = std::fs::read_dir(d.join("keys")).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).find(|n| n.starts_with(&prefix)).unwrap();
    String::from_utf8((0..name.len()).step_by(2).map(|i| u8::from_str_radix(&name[i..i + 2], 16).unwrap()).collect()).unwrap()
}

fn note(m: &Memory, step: &str, entities: &[&str]) -> Result<RememberResult, MemError> {
    m.remember(&Remember {
        tenant: "acme".into(),
        principal: "agent".into(),
        thread: "th".into(),
        step_id: step.into(),
        text: format!("Ann Lee ordered crate {step}."),
        at_ms: None,
        entities: entities.iter().map(|e| e.to_string()).collect(),
        claims: vec![],
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    })
}

fn episodes(m: &Memory) -> Result<Vec<String>, MemError> {
    let v = Viewer { tenant: "acme".into(), principal: "agent".into(), teams: vec![] };
    Ok(m.episodes_as(&v, "agent", Some("th"), &Policy::allow_all(), &HashMap::new())?.into_iter().map(|e| e.text).collect())
}

/// What a lost or damaged key of agent memory does, for one key: `entities` are the ones of
/// the notes.
fn lose(name: &str, id_of: impl Fn(&Path) -> String, entities: &[&str]) {
    for damage in ["missing", "empty", "flipped"] {
        let d = dir(&format!("{name}-{damage}"));
        let m = open(&d);
        note(&m, "one", entities).unwrap();
        note(&m, "two", entities).unwrap();
        let all = episodes(&m).unwrap();
        assert_eq!(all.len(), 2);
        let file = key_file(&d, &id_of(&d));
        drop(m);
        let good = std::fs::read(&file).unwrap();
        match damage {
            "missing" => std::fs::remove_file(&file).unwrap(),
            "empty" => std::fs::write(&file, b"").unwrap(),
            _ => {
                let mut bad = good.clone();
                bad[good.len() / 2] ^= 1;
                std::fs::write(&file, bad).unwrap();
            }
        }
        let m = open(&d);
        let problems = m.key_problems().unwrap();
        // The open knows the keys of tenants and subjects, not of threads: a missing one is
        // found by the read that needs it.
        if !(name == "thread" && damage == "missing") {
            assert!(problems.iter().any(|p| p.contains(file.to_str().unwrap())), "{name} {damage}: the start names the file: {problems:?}");
        }
        // Listed, each saying which file is missing instead of its text.
        let listed = episodes(&m).unwrap();
        let named = format!("keys/{}", file.file_name().unwrap().to_str().unwrap());
        assert_eq!(listed.len(), 2, "{name} {damage}");
        // The name of a key file says whose key it is: only the start and the check give it.
        assert!(listed.iter().all(|t| t.starts_with("[unreadable: ") && !t.contains(&named) && !t.contains("keys/")), "{name} {damage}: {listed:?}");
        assert!(note(&m, "three", entities).is_err(), "{name} {damage}: a write is refused");
        assert_eq!(file.exists(), damage != "missing", "{name} {damage}: no new key in its place");
        drop(m);
        std::fs::write(&file, &good).unwrap();
        let m = open(&d);
        assert_eq!(m.key_problems().unwrap(), Vec::<String>::new());
        assert_eq!(episodes(&m).unwrap(), all, "{name} {damage}: with the file back");
        note(&m, "three", entities).unwrap();
        std::fs::remove_dir_all(&d).unwrap();
    }
}

#[test]
fn a_lost_thread_key_is_not_an_empty_thread() {
    lose("thread", |_| "t:acme:agent:th".into(), &[]);
}

#[test]
fn a_lost_subject_key_is_not_an_erasure() {
    lose("subject", subject_key, &["Ann Lee"]);
}

#[test]
fn a_lost_state_key_is_not_an_empty_store() {
    let ns = vec!["users".to_string(), "u1".to_string()];
    for damage in ["missing", "empty"] {
        let d = dir(&format!("state-{damage}"));
        let m = open(&d);
        m.state.put("acme", "a", &ns, "prefs", json!({"lang": "fr"}), &Put::default()).unwrap();
        let file = key_file(&d, "state:acme");
        drop(m);
        let good = std::fs::read(&file).unwrap();
        if damage == "missing" {
            std::fs::remove_file(&file).unwrap();
        } else {
            std::fs::write(&file, b"").unwrap();
        }
        let m = open(&d);
        assert!(m.key_problems().unwrap().iter().any(|p| p.contains(file.to_str().unwrap())));
        assert!(m.state.get("acme", "a", &ns, "prefs").is_err(), "{damage}: the read fails");
        assert!(m.state.put("acme", "a", &ns, "prefs", json!({}), &Put::default()).is_err(), "{damage}: a write over it is refused");
        assert!(m.state.put("acme", "a", &ns, "other", json!({}), &Put::default()).is_err(), "{damage}: and a new item");
        assert_eq!(file.exists(), damage != "missing");
        drop(m);
        std::fs::write(&file, &good).unwrap();
        let m = open(&d);
        assert_eq!(m.state.get("acme", "a", &ns, "prefs").unwrap().unwrap().value["lang"], "fr");
        std::fs::remove_dir_all(&d).unwrap();
    }
}

/// An erasure that stopped at any step: the record of it is there first, and from then on the
/// key is gone for every reader; the next open removes what is left of the file. What the store
/// still has of the person is shown to nobody, and goes when the erasure is finished.
#[test]
fn an_erasure_stopped_half_way_is_an_erasure() {
    for left in ["whole", "wiped", "removed"] {
        let d = dir(&format!("erase-{left}"));
        let m = open(&d);
        note(&m, "one", &["Ann Lee"]).unwrap();
        let file = key_file(&d, &subject_key(&d));
        drop(m);
        std::fs::write(file.with_extension("destroyed"), b"").unwrap();
        match left {
            "wiped" => std::fs::write(&file, vec![0; std::fs::read(&file).unwrap().len()]).unwrap(),
            "removed" => std::fs::remove_file(&file).unwrap(),
            _ => {}
        }
        let m = open(&d);
        assert!(!file.exists(), "{left}: the removal is finished");
        assert_eq!(m.key_problems().unwrap(), Vec::<String>::new(), "{left}: an erasure is no problem");
        assert_eq!(episodes(&m).unwrap(), Vec::<String>::new(), "{left}: the episode is hidden, silently");
        assert_eq!(m.len(), 1, "{left}: and still there");
        m.finish_interrupted_erasures(&|_| {}).unwrap();
        assert_eq!((m.len(), m.has_interrupted_erasures().unwrap()), (0, false), "{left}: finished");
        std::fs::remove_dir_all(&d).unwrap();
    }
}

#[test]
fn a_lost_master_key_is_not_made_anew_beside_a_store() {
    let d = dir("master");
    std::fs::create_dir_all(&d).unwrap();
    let master = d.join("master.key");
    let k = crypto::KeyStore::master_from_file(&master).unwrap();
    let mut c = Config::new(d.join("memory"), k);
    c.clock = Arc::new(ManualClock::new(1_700_000_000_000));
    note(&Memory::open(c).unwrap(), "one", &[]).unwrap();
    std::fs::remove_file(&master).unwrap();
    let e = crypto::KeyStore::master_from_file(&master).expect_err("refused").to_string();
    assert!(e.contains(master.to_str().unwrap()) && e.contains("backup"), "{e}");
    assert!(!master.exists());
    std::fs::remove_dir_all(&d).unwrap();
}

/// One lost subject key: what is about others reads as before, and every answer that holds a
/// record of the subject says which file is missing where the text would be.
#[test]
fn a_lost_subject_key_leaves_the_other_subjects_readable() {
    let d = dir("others");
    let m = open(&d);
    note(&m, "one", &["Ann Lee"]).unwrap();
    let ann = key_file(&d, &subject_key(&d));
    m.remember(&Remember {
        tenant: "acme".into(),
        principal: "agent".into(),
        thread: "th2".into(),
        step_id: "two".into(),
        text: "Bob Stone ordered a melon.".into(),
        at_ms: None,
        entities: vec!["Bob Stone".into()],
        claims: vec![],
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    })
    .unwrap();
    drop(m);
    std::fs::remove_file(&ann).unwrap();
    let m = open(&d);
    let v = Viewer { tenant: "acme".into(), principal: "agent".into(), teams: vec![] };
    let all = Policy::allow_all();
    let named = format!("keys/{}", ann.file_name().unwrap().to_str().unwrap());
    let recall = m
        .recall(&Recall {
            tenant: "acme".into(),
            principal: "agent".into(),
            teams: vec![],
            thread: None,
            query: "Bob Stone melon".into(),
            budget: 400,
            min_ts: None,
            known_at: None,
            valid_at: None,
            already: vec![],
            alternatives: false,
        })
        .unwrap();
    assert!(recall.items.iter().any(|i| i.text.contains("Bob Stone ordered a melon.")), "{:?}", recall.items);
    let own = m.own_records(&v, &all, &HashMap::new(), &OwnFilter::default(), None, 100).unwrap().0;
    let own = serde_json::to_string(&own).unwrap();
    assert!(own.contains("melon") && own.contains("[unreadable: ") && !own.contains(&named), "{own}");
    let export = m.export_subject("acme", "Bob Stone").unwrap().to_string();
    assert!(export.contains("melon") && !export.contains("unreadable"), "{export}");
    let export = m.export_subject("acme", "Ann Lee").unwrap().to_string();
    assert!(export.contains("[unreadable: ") && !export.contains(&named), "{export}");
    let names = m.entity_names_as(&v, &all, &HashMap::new()).unwrap();
    assert!(names.iter().any(|n| n == "Bob Stone") && names.iter().any(|n| n.starts_with("[unreadable: ") && !n.contains(&named)), "{names:?}");
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_master_key_that_opens_nothing_is_said_so() {
    let d = dir("wrong-master");
    note(&open(&d), "one", &[]).unwrap();
    let mut c = Config::new(&d, oliviadb_testkit::key("another-master"));
    c.clock = Arc::new(ManualClock::new(1_700_000_000_000));
    // Refused at the open or by the start's check of the keys, whichever reads a key first.
    let e = match Memory::open(c) {
        Ok(m) => m.key_problems().expect_err("refused").to_string(),
        Err(e) => e.to_string(),
    };
    assert!(e.contains("master"), "{e}");
    std::fs::remove_dir_all(&d).unwrap();
}

/// A name whose key could not be used when the memory was opened is read again once the file
/// is back, in the same process (OliviaDB/oliviadb#995).
#[test]
fn a_name_is_read_once_its_key_file_is_back() {
    for damage in ["unreadable", "missing"] {
        let d = dir(&format!("name-back-{damage}"));
        let v = Viewer { tenant: "acme".into(), principal: "agent".into(), teams: vec![] };
        let m = open(&d);
        note(&m, "s1", &["Ann Lee"]).unwrap();
        let id = subject_key(&d);
        drop(m);
        let (file, aside) = (key_file(&d, &id), d.join("aside"));
        std::fs::rename(&file, &aside).unwrap();
        if damage == "unreadable" {
            // A directory in its place: reading fails for every user, root too.
            std::fs::create_dir(&file).unwrap();
        }
        let m = open(&d);
        assert!(!m.entity_names(&v).unwrap().contains(&"Ann Lee".to_string()), "{damage}");
        // Listed all the same, saying why: not left out as an erased one is.
        let listed = m.entity_names(&v).unwrap();
        assert!(listed.iter().any(|n| n.starts_with("[unreadable: ")), "{damage}: {listed:?}");
        if damage == "unreadable" {
            std::fs::remove_dir(&file).unwrap();
        }
        std::fs::rename(&aside, &file).unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !m.entity_names(&v).unwrap().contains(&"Ann Lee".to_string()) {
            assert!(std::time::Instant::now() < end, "{damage}: {:?}", m.entity_names(&v).unwrap());
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(!m.entity_names(&v).unwrap().iter().any(|n| n.starts_with("[unreadable: ")), "{damage}");
    }
}

/// While a subject's key file cannot be read, a recall of that person fails instead of
/// answering with blank records, and answers again in the same process once the file is back
/// (OliviaDB/oliviadb#995).
#[test]
fn recall_fails_while_a_subject_key_cannot_be_read() {
    let d = dir("recall-unreadable");
    let m = open(&d);
    let r = m
        .remember(&Remember {
            tenant: "acme".into(),
            principal: "agent".into(),
            thread: "th".into(),
            step_id: "s1".into(),
            text: "Ann Lee ordered crate s1 in Pisa.".into(),
            at_ms: None,
            entities: vec!["Ann Lee".into()],
            claims: vec![ClaimIn { entity: "Ann Lee".into(), attr: "city".into(), value: "Pisa".into(), valid_from: None, inferred: false }],
            durability: Durability::Durable,
            visibility: Visibility::Tenant,
        })
        .unwrap();
    assert_eq!(m.entity_facts(&Viewer { tenant: "acme".into(), principal: "agent".into(), teams: vec![] }, "Ann Lee", None, false).unwrap().len(), 1, "{r:?}");
    let id = subject_key(&d);
    drop(m);
    let (file, aside) = (key_file(&d, &id), d.join("aside"));
    std::fs::rename(&file, &aside).unwrap();
    // A directory in its place: reading fails for every user, root too.
    std::fs::create_dir(&file).unwrap();
    let m = open(&d);
    let ask = || {
        m.recall(&Recall {
            tenant: "acme".into(),
            principal: "agent".into(),
            teams: vec![],
            thread: None,
            query: "Ann Lee city Pisa order".into(),
            budget: 400,
            min_ts: None,
            known_at: None,
            valid_at: None,
            already: vec![],
            alternatives: false,
        })
    };
    let e = ask().map(|p| p.items).expect_err("not a blank answer").to_string();
    assert!(e.starts_with("key store: "), "a server's 503, retryable: {e}");
    std::fs::remove_dir(&file).unwrap();
    std::fs::rename(&aside, &file).unwrap();
    let after = ask().unwrap().items;
    assert!(after.iter().any(|i| i.text.contains("Ann Lee ordered crate s1 in Pisa.")), "{after:?}");
    // The first recall after the file is back shows the name, not the pseudonym.
    let shown = format!("{after:?}");
    assert!(shown.contains("Pisa") && !shown.contains(id.rsplit(':').next().unwrap()) && !shown.contains("unreadable"), "{shown}");
    assert!(after.iter().any(|i| i.text.contains("Ann Lee city: Pisa") || i.facts.iter().any(|f| f.entity == "Ann Lee")), "{shown}");
    std::fs::remove_dir_all(&d).unwrap();
}

/// The agent-state tree alone, with no key directory and no list of trees, gets a first master key
/// when it holds no record (an offline schema step writes the catalog, `00 00`, only); what shows
/// that a memory was opened there, or a record, keeps the refusal.
#[test]
fn only_a_state_tree_without_records_that_no_memory_opened_gets_a_first_master_key() {
    use oliviadb_core::{Db, Options, clock::SystemClock, vfs::OsVfs};
    let d = dir("first-master");
    let master = d.join("master.key");
    let tree = d.join("memory/state");
    std::fs::create_dir_all(&tree).unwrap();
    let commit = |key: &[u8], value: Option<&[u8]>| {
        let mut db = Db::open(OsVfs::arc(), tree.to_str().unwrap(), Options::default(), Arc::new(SystemClock)).unwrap();
        db.commit(&[(key.to_vec(), value.map(<[u8]>::to_vec))]).unwrap();
    };
    commit(b"\0\0L/schema", Some(b"{}"));
    let refused = |what: &str| {
        let e = crypto::KeyStore::master_from_file(&master).expect_err(what).to_string();
        assert!(e.contains("master key file is missing"), "{what}: {e}");
        assert!(!master.exists(), "{what}");
        e
    };
    for shows in ["memory/keys", "memory/TREES", "memory/durable/CURRENT", "memory/session/CURRENT"] {
        let p = d.join(shows);
        if shows == "memory/keys" {
            std::fs::create_dir_all(&p).unwrap();
            refused(shows);
            std::fs::remove_dir(&p).unwrap();
        } else {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, b"state\n").unwrap();
            refused(shows);
            std::fs::remove_file(&p).unwrap();
        }
    }
    // An agent-state item (`s`) or a native record (`a`): the hint says where the keys go.
    for key in [b"sacme\0x", b"aacme\0x"] {
        commit(key, Some(b"sealed"));
        let e = refused("a record");
        assert!(
            e.contains("restore --store")
                && e.contains(d.join("memory").join("keys").to_str().unwrap())
                && e.contains(d.join("memory").join("TREES").to_str().unwrap()),
            "{e}"
        );
        commit(key, None);
    }
    crypto::KeyStore::master_from_file(&master).unwrap();
    assert!(master.exists());
    std::fs::remove_dir_all(&d).unwrap();
}
