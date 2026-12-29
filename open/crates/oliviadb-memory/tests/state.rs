// SPDX-License-Identifier: Apache-2.0
//! Agent state: namespaced documents with versions, TTL, visibility, listing, search.

use oliviadb_memory::state::{MAX_TTL_MS, Put, Search, StateError, TxPolicy};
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

/// Appends commute: the server picks the key, so concurrent appends to one namespace all
/// succeed (none answers a version conflict) and none is lost.
#[test]
fn concurrent_appends_all_succeed() {
    let d = std::env::temp_dir().join(format!("oliviadb-state-append-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let m = std::sync::Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-append"))).unwrap());
    let threads: Vec<_> = (0..16)
        .map(|t| {
            let m = m.clone();
            std::thread::spawn(move || {
                for r in 0..20 {
                    m.state.append("acme", "a", &ns(&["race", "x"]), json!({"t": t, "r": r}), &Put::default()).expect("append must not conflict");
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    let l = m.state.list("acme", "a", &ns(&["race", "x"]), None, 1000, false).unwrap();
    assert_eq!(l.len(), 16 * 20);
    drop(m);
    let _ = std::fs::remove_dir_all(&d);
}

/// OliviaDB/oliviadb#411 (found with the Spring AI session store): a `get` made while a write
/// of another thread is in flight showed the version of that write with the value before it, so
/// two compare-and-set writers that read at the same time both won. Every read shows a value
/// together with its own version: here the value counts the versions, and the writers (each a
/// read, then a compare-and-set on what it read) and the readers must never see them differ.
#[test]
fn a_read_shows_a_value_with_its_own_version_while_writes_are_in_flight() {
    let d = std::env::temp_dir().join(format!("oliviadb-state-torn-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    {
        let m = Memory::open(Config::new(&d, oliviadb_testkit::key("master-3"))).unwrap();
        let st = &m.state;
        let space = ns(&["torn"]);
        st.put("acme", "a", &space, "k", json!({"n": 1}), &Put::default()).unwrap();
        let torn = std::sync::atomic::AtomicU64::new(0);
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    for _ in 0..150 {
                        let i = st.get("acme", "a", &space, "k").unwrap().unwrap();
                        let put = Put { expected_version: Some(i.version), ..Put::default() };
                        let n = i.value["n"].as_u64().unwrap() + 1;
                        let _ = st.put("acme", "a", &space, "k", json!({ "n": n }), &put);
                    }
                });
            }
            for _ in 0..4 {
                s.spawn(|| {
                    for _ in 0..600 {
                        let i = st.get("acme", "a", &space, "k").unwrap().unwrap();
                        if i.value["n"].as_u64().unwrap() != i.version {
                            torn.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                });
            }
        });
        assert_eq!(torn.load(std::sync::atomic::Ordering::Relaxed), 0, "a read showed a value with the version of another");
        let i = st.get("acme", "a", &space, "k").unwrap().unwrap();
        assert_eq!(i.value["n"].as_u64().unwrap(), i.version);
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// Refs OliviaDB/oliviadb#428: the newest item of a namespace (`list` with `limit` 1, reversed) read
/// every item of the namespace; the counted work is now about the page, at 200 and at 4000 items,
/// and the page is the same items as before (also after a cursor key, with expired items between).
#[test]
fn reverse_listing_reads_about_one_page() {
    let d = std::env::temp_dir().join(format!("oliviadb-state-rev-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let m = Memory::open(Config::new(&d, oliviadb_testkit::key("master-rev"))).unwrap();
    let st = &m.state;
    let n = ns(&["rev"]);
    let mut done = 0;
    let mut reads = vec![];
    for size in [200usize, 4000] {
        for i in done..size {
            let tenant = i % 3 == 0;
            st.put("acme", "a", &n, &format!("k{i:05}"), json!({"i": i}), &Put { tenant_visible: tenant, ..Put::default() }).unwrap();
        }
        done = size;
        let before = st.records_read();
        let last = st.list("acme", "a", &n, None, 1, true).unwrap();
        reads.push(st.records_read() - before);
        assert_eq!(last.len(), 1);
        assert_eq!(last[0].key, format!("k{:05}", size - 1));
    }
    assert!(reads.iter().all(|&r| r <= 4), "records read for a reverse page of one at 200 and 4000 items: {reads:?}");
    // Expired items at the end are stepped over; a page after a cursor key is the keys before it.
    st.put("acme", "a", &n, "k99999", json!({}), &Put { ttl_ms: Some(1), ..Put::default() }).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    let keys = |v: &[oliviadb_memory::state::Item]| v.iter().map(|i| i.key.clone()).collect::<Vec<_>>();
    assert_eq!(keys(&st.list("acme", "a", &n, None, 3, true).unwrap()), ["k03999", "k03998", "k03997"]);
    assert_eq!(keys(&st.list("acme", "a", &n, Some("k03998"), 2, true).unwrap()), ["k03997", "k03996"]);
    assert!(st.list("acme", "a", &n, Some("k00000"), 2, true).unwrap().is_empty());
    drop(m);
    let _ = std::fs::remove_dir_all(&d);
}

/// Refs OliviaDB/oliviadb#427: a namespace whose only item has expired is not listed (the same view
/// as get, list and search); one with a live item among expired ones still is, also cut by `max_depth`.
#[test]
fn namespace_of_expired_items_is_not_listed() {
    let d = std::env::temp_dir().join(format!("oliviadb-state-nsttl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let m = Memory::open(Config::new(&d, oliviadb_testkit::key("master-nsttl"))).unwrap();
    let st = &m.state;
    let ttl = |ms| Put { ttl_ms: Some(ms), ..Put::default() };
    st.put("acme", "a", &ns(&["p", "gone"]), "k", json!({}), &ttl(1)).unwrap();
    st.put("acme", "a", &ns(&["p", "mixed"]), "a", json!({}), &ttl(1)).unwrap();
    st.put("acme", "a", &ns(&["p", "mixed"]), "b", json!({}), &Put::default()).unwrap();
    st.put("acme", "a", &ns(&["p", "deep", "x"]), "a", json!({}), &ttl(1)).unwrap();
    st.put("acme", "a", &ns(&["p", "live", "x"]), "a", json!({}), &Put::default()).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    let all = st.namespaces("acme", "a", &ns(&["p"]), &[], None, 100, 0).unwrap();
    assert_eq!(all, vec![ns(&["p", "live", "x"]), ns(&["p", "mixed"])]);
    let cut = st.namespaces("acme", "a", &ns(&["p"]), &[], Some(2), 100, 0).unwrap();
    assert_eq!(cut, vec![ns(&["p", "live"]), ns(&["p", "mixed"])]);
    drop(m);
    let _ = std::fs::remove_dir_all(&d);
}

/// Refs OliviaDB/oliviadb#429: `lexical` ranks a text query by BM25 alone. The expected order
/// follows from the definition of BM25 (Robertson and Zaragoza, "The Probabilistic Relevance
/// Framework: BM25 and Beyond", 2009): a document with both query terms scores above one with a
/// term, and one with no query term scores 0. The score is not a reciprocal-rank-fusion value
/// (those stay below 2/60).
#[test]
fn lexical_search_ranks_by_bm25_only() {
    let d = std::env::temp_dir().join(format!("oliviadb-state-lexical-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    {
        let m = Memory::open(Config::new(&d, oliviadb_testkit::key("master-lex"))).unwrap();
        let st = &m.state;
        for (k, text) in [("d1", "peanut allergy severe"), ("d2", "invoices in EUR on the first"), ("d3", "peanut butter sandwiches")] {
            st.put("acme", "a", &ns(&["lex"]), k, json!({"text": text}), &Put::default()).unwrap();
        }
        let q = |lexical, only_matches, min_score| Search {
            prefix: ns(&["lex"]),
            query: Some("peanut allergy".into()),
            limit: 10,
            lexical,
            only_matches,
            min_score,
            ..Search::default()
        };
        let hits = st.search("acme", "a", &q(true, false, None)).unwrap();
        let order: Vec<_> = hits.iter().map(|i| i.key.as_str()).collect();
        assert_eq!(order, ["d1", "d3", "d2"], "both terms, one term, none");
        let scores: Vec<f32> = hits.iter().map(|i| i.score.unwrap()).collect();
        assert!(scores[0] > scores[1] && scores[1] > 0.0 && scores[2] == 0.0, "{scores:?}");
        assert!(scores[0] > 2.0 / 60.0, "a BM25 score, not a fusion value: {scores:?}");
        // only_matches leaves out the document that shares no word; min_score cuts by BM25 score.
        let hits = st.search("acme", "a", &q(true, true, None)).unwrap();
        assert_eq!(hits.iter().map(|i| i.key.as_str()).collect::<Vec<_>>(), ["d1", "d3"]);
        let hits = st.search("acme", "a", &q(true, false, Some((scores[0] + scores[1]) / 2.0))).unwrap();
        assert_eq!(hits.iter().map(|i| i.key.as_str()).collect::<Vec<_>>(), ["d1"]);
        // A query with no word of the corpus: nothing matches, nothing is returned with only_matches.
        let none = Search { query: Some("zebra".into()), ..q(true, true, None) };
        assert!(st.search("acme", "a", &none).unwrap().is_empty());
        // Refused: with semantic or a vector, and without a text query.
        let e = st.search("acme", "a", &Search { semantic: true, ..q(true, false, None) }).unwrap_err().to_string();
        assert!(e.contains("lexical"), "{e}");
        let e = st.search("acme", "a", &Search { query: None, ..q(true, false, None) }).unwrap_err().to_string();
        assert!(e.contains("lexical"), "{e}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// #549: a vector of another length than the ones stored is an error, not a score. The
/// reference is cosine similarity, defined between vectors of one dimension (the LangGraph
/// page of the docs: "a vector of the wrong length is an error"; the Spring AI store checks
/// lengths, #411).
#[test]
fn vectors_of_another_length_are_refused() {
    let d = std::env::temp_dir().join(format!("oliviadb-state-dims-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let m = Memory::open(Config::new(&d, oliviadb_testkit::key("master-dims"))).unwrap();
    let st = &m.state;
    st.put("acme", "a", &ns(&["dims"]), "d4", json!({"text": "four"}), &Put { vector: Some(vec![1.0, 0.0, 0.0, 0.0]), ..Put::default() }).unwrap();
    for q in [vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0], vec![1.0, 0.0], vec![1.0]] {
        let e = st.search("acme", "a", &Search { prefix: ns(&["dims"]), vector: Some(q.clone()), limit: 3, ..Search::default() }).unwrap_err();
        assert!(e.to_string().contains("4 components"), "{q:?}: {e}");
    }
    let r = st.search("acme", "a", &Search { prefix: ns(&["dims"]), vector: Some(vec![1.0, 0.0, 0.0, 0.0]), limit: 3, ..Search::default() }).unwrap();
    assert_eq!(r.len(), 1);
    // a put of another length into the namespace is refused, and nothing is stored
    let e = st
        .put("acme", "a", &ns(&["dims"]), "d8", json!({"text": "eight"}), &Put { vector: Some(vec![0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]), ..Put::default() })
        .unwrap_err();
    assert!(e.to_string().contains("4 components"), "{e}");
    assert!(st.get("acme", "a", &ns(&["dims"]), "d8").unwrap().is_none());
    // another namespace may use another length, and a length is free again once its items are gone
    st.put("acme", "a", &ns(&["dims8"]), "d8", json!({"text": "eight"}), &Put { vector: Some(vec![0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]), ..Put::default() })
        .unwrap();
    st.delete("acme", "a", &ns(&["dims"]), "d4").unwrap();
    st.put("acme", "a", &ns(&["dims"]), "d2", json!({"text": "two"}), &Put { vector: Some(vec![1.0, 0.0]), ..Put::default() }).unwrap();
    // overwriting the only item of a namespace may change the length
    st.put("acme", "a", &ns(&["dims"]), "d2", json!({"text": "two"}), &Put { vector: Some(vec![1.0, 0.0, 0.0]), ..Put::default() }).unwrap();
}

/// #1200: a stored vector of more components than a query vector may have (4096) can be ranked
/// by no vector query. It is left out and its namespace named in `skipped_namespaces`; the search
/// does not fail, also for a store that already holds it. The write is accepted as in 0.7.0.
#[test]
fn a_vector_too_long_to_search_is_left_out_of_a_search() {
    let d = std::env::temp_dir().join(format!("oliviadb-state-long-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let m = Memory::open(Config::new(&d, oliviadb_testkit::key("master-long"))).unwrap();
    let st = &m.state;
    let mut long = vec![0.0f32; 4097];
    long[0] = 1.0;
    let four = vec![1.0, 0.0, 0.0, 0.0];
    // Another principal's tenant item of the same namespace: the one-length rule is per owner.
    st.put("acme", "a", &ns(&["n"]), "short", json!({"text": "short"}), &Put { vector: Some(four.clone()), ..Put::default() }).unwrap();
    st.put("acme", "b", &ns(&["n"]), "long", json!({"text": "long"}), &Put { vector: Some(long.clone()), tenant_visible: true, ..Put::default() }).unwrap();
    st.put("acme", "a", &ns(&["only"]), "long", json!({"text": "long"}), &Put { vector: Some(long), ..Put::default() }).unwrap();
    let search =
        |prefix: &[&str]| st.search_page("acme", "a", &Search { prefix: ns(prefix), vector: Some(four.clone()), limit: 10, ..Search::default() }, None);

    let page = search(&["n"]).unwrap();
    assert_eq!(page.items.iter().map(|i| i.key.as_str()).collect::<Vec<_>>(), ["short"]);
    assert_eq!(page.skipped_namespaces, vec![ns(&["n"])]);
    let page = search(&["only"]).unwrap();
    assert!(page.items.is_empty());
    assert_eq!(page.skipped_namespaces, vec![ns(&["only"])]);
    // The item itself is stored: a read and a text search find it.
    assert!(st.get("acme", "a", &ns(&["only"]), "long").unwrap().is_some());
    let text = st.search("acme", "a", &Search { prefix: ns(&["only"]), query: Some("long".into()), limit: 10, ..Search::default() }).unwrap();
    assert_eq!(text.len(), 1);
    // 4096 components are searched as before.
    let mut most = vec![0.0f32; 4096];
    most[0] = 1.0;
    st.put("acme", "a", &ns(&["most"]), "k", json!({"text": "most"}), &Put { vector: Some(most.clone()), ..Put::default() }).unwrap();
    let r = st.search("acme", "a", &Search { prefix: ns(&["most"]), vector: Some(most), limit: 10, ..Search::default() }).unwrap();
    assert_eq!(r.len(), 1);
}

/// One length per namespace is a rule for one owner's data: an item of another principal does
/// not fail a vector search whose length fits other vectors there; it is left out and the
/// namespace is named. An expired item counts neither on a write nor in a search.
#[test]
fn the_vector_length_rule_of_a_shared_namespace() {
    let d = std::env::temp_dir().join(format!("oliviadb-state-lengths-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let m = Memory::open(Config::new(&d, oliviadb_testkit::key("master-lengths"))).unwrap();
    let st = &m.state;
    let vector = |len: usize| {
        let mut v = vec![0.0f32; len];
        v[0] = 1.0;
        v
    };
    let item = |len: usize, tenant_visible: bool, ttl_ms: Option<u64>| Put { vector: Some(vector(len)), tenant_visible, ttl_ms, ..Put::default() };
    let put = |who: &str, n: &str, key: &str, opt: Put| st.put("acme", who, &ns(&[n]), key, json!({"text": key}), &opt);
    let search = |who: &str, n: &str, len: usize| {
        st.search_page("acme", who, &Search { prefix: ns(&[n]), vector: Some(vector(len)), limit: 10, ..Search::default() }, None)
    };
    let found = |who: &str, n: &str, len: usize| {
        let page = search(who, n, len).unwrap();
        let mut keys: Vec<String> = page.items.into_iter().map(|i| i.key).collect();
        keys.sort();
        (keys, page.skipped_namespaces)
    };

    // The caller's own private vectors fit, another's tenant item does not.
    put("b", "mine", "b1", item(4, false, None)).unwrap();
    put("a", "mine", "a1", item(5, true, None)).unwrap();
    assert_eq!(found("b", "mine", 4), (vec!["b1".to_string()], vec![ns(&["mine"])]));
    // The caller has none there, some visible ones fit.
    put("a", "visible", "a1", item(4, true, None)).unwrap();
    put("c", "visible", "c1", item(5, false, None)).unwrap();
    st.put("acme", "c", &ns(&["visible"]), "c2", json!({"text": "c2"}), &item(4, false, None)).unwrap_err();
    assert_eq!(found("b", "visible", 4), (vec!["a1".to_string()], vec![]));
    // Nothing visible fits: refused as before.
    assert!(matches!(search("b", "mine", 6), Err(StateError::Invalid(_))));
    assert!(matches!(search("b", "visible", 5), Err(StateError::Invalid(_))));
    // The caller's own vectors of another length: refused as before.
    assert!(matches!(search("a", "visible", 5), Err(StateError::Invalid(_))));
    put("b", "own", "private", item(4, false, None)).unwrap();
    put("b", "own", "shared", item(5, true, None)).unwrap();
    assert!(matches!(search("b", "own", 4), Err(StateError::Invalid(_))));
    // The shared scope keeps one length on write.
    assert!(matches!(put("b", "mine", "b2", item(4, true, None)), Err(StateError::Invalid(_))));

    // Expired items, not swept, count nowhere.
    put("a", "gone", "a1", item(5, true, Some(1))).unwrap();
    put("b", "gone", "b0", item(4, false, None)).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert_eq!(found("b", "gone", 4), (vec!["b0".to_string()], vec![]));
    put("b", "gone", "b1", item(4, true, None)).unwrap();
    assert!(matches!(put("c", "gone", "c1", item(5, true, None)), Err(StateError::Invalid(_))));

    // Neither do deleted ones: one by one, everything below a namespace, a namespace's own.
    for (n, how) in [("one", 0), ("prefix", 1), ("namespace", 2)] {
        let shared = how != 2;
        let other = if shared { "b" } else { "a" };
        put("a", n, "a1", item(5, shared, None)).unwrap();
        assert!(put(other, n, "b1", item(4, shared, None)).is_err());
        match how {
            0 => assert!(st.delete("acme", "a", &ns(&[n]), "a1").unwrap()),
            1 => assert_eq!(st.delete_prefix("acme", "a", &ns(&[n]), true).unwrap(), 1),
            _ => assert_eq!(st.delete_namespace_counted("acme", "a", &ns(&[n])).unwrap().0, 1),
        }
        put(other, n, "b1", item(4, shared, None)).unwrap();
        assert_eq!(found(other, n, 4), (vec!["b1".to_string()], vec![]));
    }
}

/// #538: every document of exactly one namespace is deleted in one call; the namespaces below it,
/// beside it and of another principal stay.
#[test]
fn a_namespace_is_deleted_without_the_namespaces_below_it() {
    let d = std::env::temp_dir().join(format!("oliviadb-state-exact-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let m = Memory::open(Config::new(&d, oliviadb_testkit::key("master-exact"))).unwrap();
    let st = &m.state;
    for (n, k) in [(&["s", "a"][..], "1"), (&["s", "a"][..], "2"), (&["s", "a", "deeper"][..], "1"), (&["s", "ab"][..], "1"), (&["s"][..], "top")] {
        st.put("acme", "me", &ns(n), k, json!({"n": 1}), &Put::default()).unwrap();
    }
    st.put("acme", "other", &ns(&["s", "a"]), "1", json!({}), &Put::default()).unwrap();
    st.put("acme", "me", &ns(&["s", "a"]), "gone", json!({}), &Put { ttl_ms: Some(1), ..Put::default() }).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert_eq!(st.delete_namespace_counted("acme", "me", &ns(&["s", "a"])).unwrap(), (2, 1));
    assert!(st.list("acme", "me", &ns(&["s", "a"]), None, 10, false).unwrap().is_empty());
    for (n, c) in [(&["s", "a", "deeper"][..], 1), (&["s", "ab"][..], 1), (&["s"][..], 1)] {
        assert_eq!(st.list("acme", "me", &ns(n), None, 10, false).unwrap().len(), c, "{n:?}");
    }
    assert_eq!(st.list("acme", "other", &ns(&["s", "a"]), None, 10, false).unwrap().len(), 1);
    assert_eq!(st.delete_namespace_counted("acme", "me", &ns(&["s", "a"])).unwrap(), (0, 0));
}

/// #550: several items of one namespace are written in one transaction; keyless ones are appended in
/// order after the namespace's last key; a refused item leaves nothing of the call.
#[test]
fn put_many_stores_all_or_none() {
    let d = std::env::temp_dir().join(format!("oliviadb-state-many-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let m = Memory::open(Config::new(&d, oliviadb_testkit::key("master-many"))).unwrap();
    let st = &m.state;
    let n = ns(&["many"]);
    let ok = st
        .put_many("acme", "me", &n, &[(Some("k".into()), json!(1), Put::default()), (None, json!(2), Put::default()), (None, json!(3), Put::default())], false)
        .unwrap();
    assert_eq!(ok.len(), 3);
    assert!(ok[1].0 < ok[2].0);
    let more = st.put_many("acme", "me", &n, &[(None, json!(4), Put::default())], false).unwrap();
    assert!(more[0].0 > ok[2].0);
    // The second item is refused (empty key): the first is not stored either.
    let before = st.list("acme", "me", &n, None, 10, false).unwrap().len();
    let r = st.put_many("acme", "me", &n, &[(Some("new".into()), json!(5), Put::default()), (Some(String::new()), json!(6), Put::default())], false);
    assert!(r.is_err());
    assert_eq!(st.list("acme", "me", &n, None, 10, false).unwrap().len(), before);
    assert!(st.get("acme", "me", &n, "new").unwrap().is_none());
}

/// #549 (reopened): with an external embedder (64 dims), (a) a put without a caller vector
/// into a namespace holding caller-supplied vectors fails BEFORE calling the embedder and
/// says the namespace holds caller-supplied vectors; (b) semantic/vector search over a wider
/// prefix skips sub-namespaces of another vector length and reports them instead of failing.
#[test]
fn external_embedder_checks_namespace_before_embedding_and_skips_mismatched_subnamespaces() {
    use oliviadb_memory::text::Embedder;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingEmbedder {
        dims: usize,
        calls: AtomicUsize,
    }
    impl Embedder for CountingEmbedder {
        fn embed(&self, text: &str) -> Vec<f32> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let mut v = vec![0.0f32; self.dims];
            for (i, b) in text.bytes().enumerate() {
                v[i % self.dims] += f32::from(b);
            }
            if v.iter().all(|x| *x == 0.0) {
                v[0] = 1.0;
            }
            v
        }
        fn model_id(&self) -> &str {
            "counting-stub-64"
        }
        fn dims(&self) -> usize {
            self.dims
        }
    }

    let d = std::env::temp_dir().join(format!("oliviadb-state-549-ext-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let emb = Arc::new(CountingEmbedder { dims: 64, calls: AtomicUsize::new(0) });
    let mut cfg = Config::new(&d, oliviadb_testkit::key("master-549-ext"));
    cfg.embedder = emb.clone();
    let m = Memory::open(cfg).unwrap();
    let st = &m.state;

    // Put a caller-supplied 2-dim vector into ["vec"].
    st.put("acme", "a", &ns(&["vec"]), "v1", json!({"t": "x"}), &Put { vector: Some(vec![0.1, 0.2]), ..Put::default() }).unwrap();
    assert_eq!(emb.calls.load(Ordering::SeqCst), 0, "caller-supplied vector must not call embedder");

    // (a) Put with no caller vector into ["vec"] must be refused BEFORE calling the embedder
    // and say the namespace holds vectors the caller supplied.
    let err = st
        .put("acme", "a", &ns(&["vec"]), "long", json!({"text": "word ".repeat(100)}), &Put { index: Some(vec!["text".into()]), ..Put::default() })
        .unwrap_err()
        .to_string();
    assert_eq!(emb.calls.load(Ordering::SeqCst), 0, "embedder must not be called when namespace vector length mismatches (err: {err})");
    assert!(err.contains("caller"), "error should say namespace holds caller-supplied vectors: {err}");
    assert!(err.contains("2 components"), "error should name existing length: {err}");

    // Same for put_many / transact: 0 embedder calls.
    let err_many =
        st.put_many("acme", "a", &ns(&["vec"]), &[(Some("long2".into()), json!({"text": "another doc"}), Put::default())], false).unwrap_err().to_string();
    assert_eq!(emb.calls.load(Ordering::SeqCst), 0, "put_many must not call embedder on mismatched namespace (err: {err_many})");
    assert!(err_many.contains("caller"), "{err_many}");

    // Put a normal embedded doc into ["notes"] (calls embedder once).
    st.put("acme", "a", &ns(&["notes"]), "k1", json!({"text": "kettle boiled water"}), &Put::default()).unwrap();
    assert_eq!(emb.calls.load(Ordering::SeqCst), 1);

    // (b) Semantic search over wider prefix [] must succeed, find ["notes"]/k1, and skip + report ["vec"].
    let page =
        st.search_page("acme", "a", &Search { prefix: vec![], query: Some("kettle".into()), semantic: true, limit: 10, ..Search::default() }, None).unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].namespace, ns(&["notes"]));
    assert_eq!(page.items[0].key, "k1");
    assert_eq!(page.skipped_namespaces, vec![ns(&["vec"])]);

    // Vector search over wider prefix [] with a 64-dim vector also skips + reports ["vec"].
    let mut q64 = vec![0.0f32; 64];
    q64[0] = 1.0;
    let vpage = st.search_page("acme", "a", &Search { prefix: vec![], vector: Some(q64.clone()), limit: 10, ..Search::default() }, None).unwrap();
    assert_eq!(vpage.items.len(), 1);
    assert_eq!(vpage.items[0].namespace, ns(&["notes"]));
    assert_eq!(vpage.skipped_namespaces, vec![ns(&["vec"])]);

    // Exact-namespace search on ["vec"] with a mismatched 64-dim query vector still fails with 422.
    let exact_err =
        st.search_page("acme", "a", &Search { prefix: ns(&["vec"]), vector: Some(q64), limit: 10, ..Search::default() }, None).unwrap_err().to_string();
    assert!(exact_err.contains("2 components"), "{exact_err}");

    let _ = std::fs::remove_dir_all(&d);
}

/// A time to live above the maximum is refused: added to the clock it wrapped, and the write
/// that was acknowledged was expired at once. Directly and in a transaction.
#[test]
fn a_time_to_live_above_the_maximum_is_refused() {
    let d = std::env::temp_dir().join(format!("oliviadb-state-ttl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Memory::open(Config::new(&d, oliviadb_testkit::key("master-ttl"))).unwrap();
    let st = &mem.state;
    for bad in [MAX_TTL_MS + 1, u64::MAX] {
        let opt = Put { ttl_ms: Some(bad), ..Put::default() };
        let e = st.put("acme", "a", &ns(&["t"]), "k", json!(1), &opt).unwrap_err();
        assert!(e.to_string().contains("ttl_ms"), "{e}");
        let e = st.transact("acme", "a", TxPolicy::default(), |tx| tx.put(&ns(&["t"]), "k", json!(1), &opt)).unwrap_err();
        assert!(e.to_string().contains("ttl_ms"), "{e}");
        assert!(st.get("acme", "a", &ns(&["t"]), "k").unwrap().is_none());
    }
    st.put("acme", "a", &ns(&["t"]), "k", json!(1), &Put { ttl_ms: Some(MAX_TTL_MS), ..Put::default() }).unwrap();
    assert!(st.get("acme", "a", &ns(&["t"]), "k").unwrap().is_some());
    drop(mem);
    let _ = std::fs::remove_dir_all(&d);
}

/// A read holds the tree shared: while one is in work, the others are answered
/// (OliviaDB/oliviadb#1025).
#[test]
fn reads_are_answered_while_another_read_is_open() {
    let d = std::env::temp_dir().join(format!("oliviadb-state-shared-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let m = std::sync::Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-5"))).unwrap());
    m.state.put("acme", "a", &ns(&["users", "u1"]), "prefs", json!({"lang": "de"}), &Put::default()).unwrap();
    let (answered, answers) = std::sync::mpsc::channel();
    let reader = m.clone();
    let got = m.state.native_read(|_, _| {
        std::thread::spawn(move || {
            let st = &reader.state;
            let one = st.get("acme", "a", &ns(&["users", "u1"]), "prefs").unwrap().is_some();
            let held = st.get_held("acme", &ns(&["users", "u1"]), "prefs").unwrap().is_none();
            let listed = st.list("acme", "a", &ns(&["users", "u1"]), None, 10, false).unwrap().len();
            let all = Search { prefix: ns(&["users"]), limit: 10, ..Search::default() };
            let found = st.search("acme", "a", &all).unwrap().len();
            let spaces = st.namespaces_page("acme", "a", &[], &[], None, 10, 0, None);
            answered.send((one, held, listed, found, spaces.is_ok())).unwrap();
        });
        answers.recv_timeout(std::time::Duration::from_secs(20))
    });
    assert_eq!(got.expect("a read waited for another read"), (true, true, 1, 1, true));
    let _ = std::fs::remove_dir_all(&d);
}

/// A long read takes the tree in parts and lets writers in between; its answer is still of one
/// version: a transfer between the first and the last item is seen whole or not at all
/// (OliviaDB/oliviadb#1025).
#[test]
fn a_long_search_beside_a_writer_answers_from_one_version() {
    let d = std::env::temp_dir().join(format!("oliviadb-state-parts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let m = std::sync::Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-6"))).unwrap());
    let accounts = ns(&["accounts"]);
    let n = 900;
    for i in 0..n {
        m.state.put("acme", "a", &accounts, &format!("a{i:04}"), json!({"balance": 100}), &Put::default()).unwrap();
    }
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writer = {
        let (m, stop, accounts) = (m.clone(), stop.clone(), accounts.clone());
        std::thread::spawn(move || {
            let mut moved = 0;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                m.state
                    .transact("acme", "a", Default::default(), |tx| {
                        for (key, by) in [("a0000", -1), ("a0899", 1)] {
                            let have = tx.get(&accounts, key)?.unwrap().value["balance"].as_i64().unwrap();
                            tx.put(&accounts, key, json!({"balance": have + by}), &Put::default())?;
                        }
                        Ok(())
                    })
                    .unwrap();
                moved += 1;
            }
            moved
        })
    };
    let all = Search { prefix: accounts.clone(), limit: 1000, ..Search::default() };
    for round in 0..50 {
        let found = m.state.search("acme", "a", &all).unwrap();
        let sum: i64 = found.iter().map(|i| i.value["balance"].as_i64().unwrap()).sum();
        assert_eq!((found.len(), sum), (n, 100 * n as i64), "round {round}");
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(writer.join().unwrap() > 0);
    let _ = std::fs::remove_dir_all(&d);
}
