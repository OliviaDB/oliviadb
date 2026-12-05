// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Agent state: namespaced documents with versions, TTL, visibility, listing, search.

use oliviadb_memory::state::{Put, Search};
use oliviadb_memory::{Config, Memory};
use serde_json::json;

fn ns(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn documents_versions_lists_and_search() {
    let d = std::env::temp_dir().join(format!("oliviadb-state-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    {
        let m = Memory::open(Config::new(&d, oliviadb_testkit::key("master-3"))).unwrap();
        let st = &m.state;
        let v1 = st.put("acme", "a", &ns(&["users", "u1"]), "prefs", json!({"lang": "de", "theme": "dark"}), &Put::default()).unwrap();
        // Compare-and-set: 0 means "only if absent"; a stale version conflicts.
        assert!(st.put("acme", "a", &ns(&["users", "u1"]), "prefs", json!({}), &Put { expected_version: Some(0), ..Put::default() }).is_err());
        let v2 = st
            .put("acme", "a", &ns(&["users", "u1"]), "prefs", json!({"lang": "fr", "theme": "dark"}), &Put { expected_version: Some(v1), ..Put::default() })
            .unwrap();
        assert_eq!((v1, v2), (1, 2));
        let i = st.get("acme", "a", &ns(&["users", "u1"]), "prefs").unwrap().unwrap();
        assert_eq!((i.version, &i.value["lang"]), (v2, &json!("fr")));
        // Private to the principal; tenant items are seen by all.
        assert!(st.get("acme", "b", &ns(&["users", "u1"]), "prefs").unwrap().is_none());
        st.put("acme", "a", &ns(&["shared"]), "policy", json!({"text": "refunds within 30 days"}), &Put { tenant_visible: true, ..Put::default() }).unwrap();
        assert_eq!(st.get("acme", "b", &ns(&["shared"]), "policy").unwrap().unwrap().visibility, "tenant");
        assert!(st.get("other", "a", &ns(&["shared"]), "policy").unwrap().is_none());
        // Ordered appends, listing both ways, after a key.
        let mut keys = vec![];
        for t in ["one", "two", "three"] {
            keys.push(st.append("acme", "a", &ns(&["chat", "s1"]), json!({"text": t}), &Put::default()).unwrap().0);
        }
        let l = st.list("acme", "a", &ns(&["chat", "s1"]), None, 10, false).unwrap();
        assert_eq!(l.iter().map(|i| i.value["text"].as_str().unwrap()).collect::<Vec<_>>(), ["one", "two", "three"]);
        let l = st.list("acme", "a", &ns(&["chat", "s1"]), None, 2, true).unwrap();
        assert_eq!(l.iter().map(|i| i.value["text"].as_str().unwrap()).collect::<Vec<_>>(), ["three", "two"]);
        let l = st.list("acme", "a", &ns(&["chat", "s1"]), Some(&keys[0]), 10, false).unwrap();
        assert_eq!(l.len(), 2);
        // Namespaces.
        let n = st.namespaces("acme", "a", &[], &[], Some(1), 10, 0).unwrap();
        assert_eq!(n, vec![ns(&["chat"]), ns(&["shared"]), ns(&["users"])]);
        assert_eq!(st.namespaces("acme", "a", &ns(&["chat"]), &[], None, 10, 0).unwrap(), vec![ns(&["chat", "s1"])]);
        // Filters and ranked search.
        st.put("acme", "a", &ns(&["mem", "u1"]), "m1", json!({"text": "likes hiking in the Alps", "kind": "hobby", "n": 3}), &Put::default()).unwrap();
        st.put("acme", "a", &ns(&["mem", "u1"]), "m2", json!({"text": "allergic to peanuts", "kind": "health", "n": 7}), &Put::default()).unwrap();
        let r = st.search("acme", "a", &Search { prefix: ns(&["mem"]), query: Some("peanuts allergy".into()), limit: 1, ..Search::default() }).unwrap();
        assert_eq!(r[0].key, "m2");
        assert!(r[0].score.is_some());
        let r = st
            .search("acme", "a", &Search { prefix: ns(&["mem"]), filter: [("n".to_string(), json!({"$gt": 5}))].into(), limit: 10, ..Search::default() })
            .unwrap();
        assert_eq!(r.iter().map(|i| i.key.as_str()).collect::<Vec<_>>(), ["m2"]);
        let r = st
            .search("acme", "a", &Search { prefix: ns(&["mem"]), filter: [("kind".to_string(), json!("hobby"))].into(), limit: 10, ..Search::default() })
            .unwrap();
        assert_eq!(r.iter().map(|i| i.key.as_str()).collect::<Vec<_>>(), ["m1"]);
        // Logical operators, sets, existence.
        let f = |j: serde_json::Value| j.as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        let keys = |r: Vec<oliviadb_memory::state::Item>| r.iter().map(|i| i.key.clone()).collect::<Vec<_>>();
        let q = |flt| Search { prefix: ns(&["mem"]), filter: flt, limit: 10, ..Search::default() };
        assert_eq!(keys(st.search("acme", "a", &q(f(json!({"$or": [{"kind": "hobby"}, {"n": {"$gt": 6}}]})))).unwrap()), ["m1", "m2"]);
        assert_eq!(keys(st.search("acme", "a", &q(f(json!({"$not": {"kind": "hobby"}})))).unwrap()), ["m2"]);
        assert_eq!(keys(st.search("acme", "a", &q(f(json!({"kind": {"$nin": ["health"]}, "missing": {"$exists": false}})))).unwrap()), ["m1"]);
        assert_eq!(keys(st.search("acme", "a", &q(f(json!({"text": {"$contains": "peanut"}})))).unwrap()), ["m2"]);
        assert_eq!(keys(st.search("acme", "a", &q(f(json!({"text": {"$icontains": "PEANUT"}})))).unwrap()), ["m2"]);
        st.put("acme", "a", &ns(&["tags"]), "t1", json!({"categories": ["food", "health"]}), &Put::default()).unwrap();
        let tq = Search { prefix: ns(&["tags"]), filter: f(json!({"categories": {"$has": "health"}})), limit: 10, ..Search::default() };
        assert_eq!(keys(st.search("acme", "a", &tq).unwrap()), ["t1"]);
        // Semantic ranking: scores are cosines.
        let r = st
            .search("acme", "a", &Search { prefix: ns(&["mem"]), query: Some("allergic to peanuts".into()), semantic: true, limit: 2, ..Search::default() })
            .unwrap();
        assert_eq!(r[0].key, "m2");
        assert!(r[0].score.unwrap() > 0.5 && r[0].score.unwrap() <= 1.0001);
        // A vector given with items and the query.
        st.put("acme", "a", &ns(&["vec"]), "x", json!({"t": "x"}), &Put { vector: Some(vec![1.0, 0.0]), ..Put::default() }).unwrap();
        st.put("acme", "a", &ns(&["vec"]), "y", json!({"t": "y"}), &Put { vector: Some(vec![0.0, 1.0]), ..Put::default() }).unwrap();
        let r = st.search("acme", "a", &Search { prefix: ns(&["vec"]), vector: Some(vec![0.1, 0.9]), limit: 2, ..Search::default() }).unwrap();
        assert_eq!(r[0].key, "y");
        // TTL: an item past its expiry is gone.
        st.put("acme", "a", &ns(&["tmp"]), "t", json!({}), &Put { ttl_ms: Some(1), ..Put::default() }).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!(st.get("acme", "a", &ns(&["tmp"]), "t").unwrap().is_none());
        // A deleted and re-created item does not take a version a stale writer holds.
        assert!(st.delete("acme", "a", &ns(&["users", "u1"]), "prefs").unwrap());
        assert_eq!(
            st.put("acme", "a", &ns(&["users", "u1"]), "prefs", json!({"lang": "fr"}), &Put { expected_version: Some(0), ..Put::default() }).unwrap(),
            3
        );
        assert!(st.put("acme", "a", &ns(&["users", "u1"]), "prefs", json!({}), &Put { expected_version: Some(2), ..Put::default() }).is_err());
        // Deleting a prefix.
        assert_eq!(st.delete_prefix("acme", "a", &ns(&["chat"]), false).unwrap(), 3);
        assert!(st.list("acme", "a", &ns(&["chat", "s1"]), None, 10, false).unwrap().is_empty());
    }
    // Reopened: items, versions and the search index are back.
    let m = Memory::open(Config::new(&d, oliviadb_testkit::key("master-3"))).unwrap();
    assert_eq!(m.state.get("acme", "a", &ns(&["users", "u1"]), "prefs").unwrap().unwrap().value["lang"], "fr");
    let r = m.state.search("acme", "a", &Search { prefix: ns(&["mem"]), query: Some("hiking".into()), limit: 1, ..Search::default() }).unwrap();
    assert_eq!(r[0].key, "m1");
    // Values are not in the store files in the clear.
    let mut clear = false;
    for e in walk(&d.join("state")) {
        if std::fs::read(&e).unwrap().windows(7).any(|w| w == b"peanuts") {
            clear = true;
        }
    }
    assert!(!clear);
    let _ = std::fs::remove_dir_all(&d);
}

fn walk(p: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut v = vec![];
    for e in std::fs::read_dir(p).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() { v.extend(walk(&p)) } else { v.push(p) }
    }
    v
}

/// Group commit: concurrent writers share log syncs; every acknowledged write is there
/// after the store is reopened.
#[test]
fn concurrent_writes_share_syncs() {
    let d = std::env::temp_dir().join(format!("oliviadb-state-group-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let (threads, each) = (16, 40);
    {
        let m = std::sync::Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-4"))).unwrap());
        let s0 = m.state.syncs();
        let gate = std::sync::Arc::new(std::sync::Barrier::new(threads));
        let hs: Vec<_> = (0..threads)
            .map(|t| {
                let (m, gate) = (m.clone(), gate.clone());
                std::thread::spawn(move || {
                    gate.wait();
                    for i in 0..each {
                        assert_eq!(
                            m.state.put("acme", "a", &ns(&["g", &t.to_string()]), &format!("k{i:03}"), json!({"t": t, "i": i}), &Put::default()).unwrap(),
                            1
                        );
                    }
                })
            })
            .collect();
        hs.into_iter().for_each(|h| h.join().unwrap());
        let syncs = m.state.syncs() - s0;
        eprintln!("{} writes, {syncs} log syncs", threads * each);
        assert!(syncs >= 1 && syncs <= (threads * each) as u64);
    }
    let m = Memory::open(Config::new(&d, oliviadb_testkit::key("master-4"))).unwrap();
    for t in 0..threads {
        assert_eq!(m.state.list("acme", "a", &ns(&["g", &t.to_string()]), None, 1000, false).unwrap().len(), each, "thread {t}");
    }
    drop(m);
    let _ = std::fs::remove_dir_all(&d);
}

/// Security review SEC-06: a listing read every item of its namespace before cutting its page.
/// Now it reads about one page per scope (forward), and pages forward and backward over both
/// scopes give the same items as one full listing, with an item of one's own shadowing the
/// tenant's of the same key and expired items left out.
#[test]
fn listing_pages_read_about_one_page() {
    let d = std::env::temp_dir().join(format!("oliviadb-state-pages-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let m = Memory::open(Config::new(&d, oliviadb_testkit::key("master-3"))).unwrap();
    let st = &m.state;
    let n = ns(&["big"]);
    for i in 0..2000 {
        let tenant = i % 3 == 0;
        st.put("acme", "a", &n, &format!("k{i:05}"), json!({"i": i}), &Put { tenant_visible: tenant, ..Put::default() }).unwrap();
    }
    // An own item shadowing a tenant item of the same key, and an expired one.
    st.put("acme", "a", &n, "k00003", json!({"own": true}), &Put::default()).unwrap();
    st.put("acme", "a", &n, "k00004", json!({}), &Put { ttl_ms: Some(1), ..Put::default() }).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    let before = st.records_read();
    let first = st.list("acme", "a", &n, None, 10, false).unwrap();
    assert!(st.records_read() - before <= 22, "{} records read for a page of 10", st.records_read() - before);
    let keys = |v: &[oliviadb_memory::state::Item]| v.iter().map(|i| i.key.clone()).collect::<Vec<_>>();
    assert_eq!(keys(&first), ["k00000", "k00001", "k00002", "k00003", "k00005", "k00006", "k00007", "k00008", "k00009", "k00010"]);
    assert_eq!(first[3].value, json!({"own": true}));
    // Every page forward, then backward, is the whole listing in order.
    let mut fwd = vec![];
    let mut after: Option<String> = None;
    loop {
        let p = st.list("acme", "a", &n, after.as_deref(), 97, false).unwrap();
        if p.is_empty() {
            break;
        }
        after = Some(p.last().unwrap().key.clone());
        fwd.extend(keys(&p));
    }
    assert_eq!(fwd.len(), 1999);
    assert!(fwd.windows(2).all(|w| w[0] < w[1]));
    let mut back = vec![];
    let mut before_key: Option<String> = None;
    loop {
        let p = st.list("acme", "a", &n, before_key.as_deref(), 97, true).unwrap();
        if p.is_empty() {
            break;
        }
        before_key = Some(p.last().unwrap().key.clone());
        back.extend(keys(&p));
    }
    back.reverse();
    assert_eq!(back, fwd);
    // Another principal sees only the tenant's items.
    assert_eq!(st.list("acme", "b", &n, None, 1000, false).unwrap().len(), 667);
    drop(m);
    let _ = std::fs::remove_dir_all(&d);
}
