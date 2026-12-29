// SPDX-License-Identifier: Apache-2.0
//! A page of a principal's own records starts at its cursor and reads about as many records as it
//! returns, however many the tenant holds (OliviaDB/oliviadb#1168). The order, `(recorded time,
//! id)`, and the cursors are those of the listing before.

use oliviadb_core::clock::ManualClock;
use oliviadb_memory::*;
use std::collections::HashMap;
use std::sync::Arc;

fn dir(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("oliviadb-mem-listing-{name}-{}", std::process::id()))
}

fn config(name: &str) -> Config {
    let _ = std::fs::remove_dir_all(dir(name));
    reopen(name)
}

fn reopen(name: &str) -> Config {
    let d = dir(name);
    let mut c = Config::new(&d, oliviadb_testkit::key("master-7"));
    c.clock = Arc::new(ManualClock::new(1_700_000_000_000));
    c
}

fn viewer(principal: &str) -> Viewer {
    Viewer { tenant: "acme".into(), principal: principal.into(), teams: vec![] }
}

fn note(m: &Memory, who: &str, thread: &str, step: &str) -> u64 {
    m.remember(&Remember {
        tenant: "acme".into(),
        principal: who.into(),
        thread: thread.into(),
        step_id: step.into(),
        text: format!("note {step} of {who}"),
        at_ms: None,
        entities: vec![],
        claims: vec![],
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    })
    .unwrap()
    .episode
}

fn fact(m: &Memory, who: &str, i: usize) -> u64 {
    let entity = format!("Customer {who} {i}");
    match m.assert_fact_as("acme", who, &entity, "city", "Riga", "crm:1", SourceKind::System, None, Visibility::Tenant).unwrap().0 {
        Decision::New(id) => id,
        d => panic!("{d:?}"),
    }
}

/// Every page of `limit` records from the start: the ids, and the most records a page after the
/// first one read.
fn walk(m: &Memory, f: &OwnFilter, limit: usize) -> (Vec<u64>, u64) {
    let (all, none) = (Policy::allow_all(), HashMap::new());
    let (mut ids, mut after, mut most, mut pages) = (vec![], None, 0, 0);
    loop {
        let before = m.listing_reads();
        let (page, next) = m.own_records(&viewer("bob"), &all, &none, f, after, limit).unwrap();
        if pages > 0 {
            most = most.max(m.listing_reads() - before);
        }
        pages += 1;
        ids.extend(page.iter().map(|r| r["id"].as_u64().unwrap()));
        match next {
            Some(n) => after = Some(n),
            None => return (ids, most),
        }
    }
}

fn kind(k: &str) -> OwnFilter {
    OwnFilter { kind: Some(k.into()), ..Default::default() }
}

/// `n` records of each sort: bob's episodes in two threads and his facts, and carol's episodes.
struct Written {
    all: Vec<u64>,
    episodes: Vec<u64>,
    facts: Vec<u64>,
    thread_a: Vec<u64>,
}

fn write(m: &Memory, n: usize) -> Written {
    let mut w = Written { all: vec![], episodes: vec![], facts: vec![], thread_a: vec![] };
    for i in 0..n {
        let t = if i % 2 == 0 { "a" } else { "b" };
        let e = note(m, "bob", t, &format!("b{i}"));
        note(m, "carol", "a", &format!("c{i}"));
        let f = fact(m, "bob", i);
        w.all.extend([e, f]);
        w.episodes.push(e);
        w.facts.push(f);
        if t == "a" {
            w.thread_a.push(e);
        }
    }
    w
}

#[test]
fn a_page_reads_about_as_many_records_as_it_returns() {
    for n in [40usize, 400] {
        let m = Memory::open(config(&format!("grow-{n}"))).unwrap();
        let w = write(&m, n);
        let thread = OwnFilter { thread: Some("a".into()), ..Default::default() };
        for (what, f, want) in [
            ("all", OwnFilter::default(), &w.all),
            ("episodes", kind("episode"), &w.episodes),
            ("facts", kind("fact"), &w.facts),
            ("thread", thread, &w.thread_a),
        ] {
            let (ids, most) = walk(&m, &f, 10);
            assert_eq!(&ids, want, "{what} of {n}");
            assert!(most <= 11, "{what} of {n}: a page of 10 read {most} records");
        }
    }
}

#[test]
fn writes_and_retractions_reach_the_listing_and_old_cursors_hold() {
    let (all, none) = (Policy::allow_all(), HashMap::new());
    let m = Memory::open(config("writes")).unwrap();
    let mut w = write(&m, 30);
    assert_eq!(walk(&m, &OwnFilter::default(), 10).0, w.all);
    let (_, cursor) = m.own_records(&viewer("bob"), &all, &none, &OwnFilter::default(), None, 10).unwrap();

    let late = note(&m, "bob", "a", "late");
    w.all.push(late);
    m.retract_episode(&viewer("bob"), w.episodes[20], "wrong", false).unwrap();
    let active: Vec<u64> = w.all.iter().copied().filter(|i| *i != w.episodes[20]).collect();
    let (ids, most) = walk(&m, &OwnFilter::default(), 10);
    assert_eq!(ids, active);
    assert!(most <= 12, "a page of 10 read {most} records");
    assert_eq!(walk(&m, &OwnFilter { status: Some("any".into()), ..Default::default() }, 10).0, w.all);

    // The cursor given before the writes continues behind its record.
    let (rest, _) = m.own_records(&viewer("bob"), &all, &none, &OwnFilter::default(), cursor, 1000).unwrap();
    assert_eq!(rest.iter().map(|r| r["id"].as_u64().unwrap()).collect::<Vec<_>>(), active[10..]);

    drop(m);
    let m = Memory::open(reopen("writes")).unwrap();
    assert_eq!(walk(&m, &OwnFilter::default(), 10).0, active, "after a restart");
}

/// A budget too small to keep the order of the tenant's records: every page reads them all, and
/// lists the same records.
#[test]
fn without_room_for_the_order_the_listing_is_the_same() {
    let mut c = config("small");
    c.index_budget_bytes = 4096;
    let m = Memory::open(c).unwrap();
    let w = write(&m, 60);
    assert_eq!(walk(&m, &OwnFilter::default(), 10).0, w.all);
    assert_eq!(walk(&m, &kind("fact"), 7).0, w.facts);
}
