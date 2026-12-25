// SPDX-License-Identifier: Apache-2.0
//! Closed-loop retrieval over the memory log: search, windows, the verbatim guarantee of
//! REMEMBER (docs/agent-memory.md, "Search and read").

use oliviadb_core::clock::ManualClock;
use oliviadb_memory::*;
use std::collections::HashMap;
use std::sync::Arc;

fn dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-loop-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn open(name: &str) -> (Memory, std::path::PathBuf, Arc<ManualClock>) {
    let d = dir(name);
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let mut c = Config::new(&d, oliviadb_testkit::key("master-loop"));
    c.clock = clock.clone();
    (Memory::open(c).unwrap(), d, clock)
}

fn rem(principal: &str, step: &str, thread: &str, text: &str, at: Option<u64>, vis: Visibility) -> Remember {
    Remember {
        tenant: "acme".into(),
        principal: principal.into(),
        thread: thread.into(),
        step_id: step.into(),
        text: text.into(),
        at_ms: at,
        entities: vec![],
        claims: vec![],
        durability: Durability::Durable,
        visibility: vis,
    }
}

fn viewer(p: &str) -> Viewer {
    Viewer { tenant: "acme".into(), principal: p.into(), teams: vec![] }
}

fn user() -> HashMap<String, String> {
    HashMap::new()
}

/// The episode text as the viewer reads it back from the log.
fn stored_text(m: &Memory, principal: &str, thread: &str, id: u64) -> Option<String> {
    m.episodes(&viewer(principal), principal, Some(thread)).into_iter().find(|e| e.id == id).map(|e| e.text)
}

#[test]
fn remember_keeps_the_episode_verbatim_when_extraction_fails() {
    let (m, d, _) = open("verbatim");
    let text = "Dana moved to Lisbon in May.  Odd   spacing, UPPER and \u{00e9}\u{4e2d} stay as written.";
    // Bad claims of every kind: empty fields, a value the text does not hold, an attribute
    // too large to be a key, a claim about an entity the text does not name.
    let mut r = rem("agent-a", "s1", "t1", text, None, Visibility::Private);
    r.entities = vec!["Dana".into()];
    let huge = "x".repeat(2_000_000);
    r.claims = vec![
        ClaimIn { entity: "".into(), attr: "".into(), value: "".into(), valid_from: None, inferred: false },
        ClaimIn { entity: "Dana".into(), attr: "city".into(), value: "Paris".into(), valid_from: None, inferred: false },
        ClaimIn { entity: "Dana".into(), attr: huge.clone(), value: "Lisbon".into(), valid_from: None, inferred: false },
        ClaimIn { entity: "Dana".into(), attr: "city".into(), value: huge, valid_from: None, inferred: true },
        ClaimIn { entity: "Nobody".into(), attr: "city".into(), value: "Lisbon".into(), valid_from: None, inferred: false },
    ];
    let res = m.remember(&r).expect("extraction failures never fail the write of the episode");
    assert_eq!(res.decisions.len(), 5);
    assert!(res.decisions.iter().all(|d| matches!(d, Decision::Rejected(_))), "{:?}", res.decisions);
    assert_eq!(stored_text(&m, "agent-a", "t1", res.episode).as_deref(), Some(text));
    // Wrong but supported facts are stored as facts and the episode is the evidence: the
    // log is untouched whatever happens to the claim afterwards.
    let mut r2 = rem("agent-a", "s2", "t1", "Dana lives in Porto now, not Lisbon.", None, Visibility::Private);
    r2.entities = vec!["Dana".into()];
    r2.claims = vec![ClaimIn { entity: "Dana".into(), attr: "city".into(), value: "Lisbon".into(), valid_from: None, inferred: false }];
    let res2 = m.remember(&r2).unwrap();
    let fact = m.entity_facts(&viewer("agent-a"), "Dana", Some("city"), false).unwrap();
    assert_eq!(fact[0].value, "Lisbon");
    let v = viewer("agent-a");
    let fid = fact[0].id;
    m.retract(&v, fid, "wrong", true).unwrap();
    assert_eq!(stored_text(&m, "agent-a", "t1", res2.episode).as_deref(), Some("Dana lives in Porto now, not Lisbon."));
    assert_eq!(stored_text(&m, "agent-a", "t1", res.episode).as_deref(), Some(text));
    drop(m);
    let _ = std::fs::remove_dir_all(d);
}

const T0: u64 = 1_700_000_000_000;
const MIN: u64 = 60_000;

fn put(m: &Memory, p: &str, step: &str, thread: &str, text: &str, at: u64, vis: Visibility) -> u64 {
    m.remember(&rem(p, step, thread, text, Some(at), vis)).unwrap().episode
}

fn all() -> Policy {
    Policy::allow_all()
}

fn search(m: &Memory, who: &str, s: Search) -> Vec<Hit> {
    m.search_as(&viewer(who), &s, &all(), &user()).unwrap()
}

fn s(q: &str) -> Search {
    Search { query: q.into(), ..Default::default() }
}

#[test]
fn search_ranks_by_bm25_and_filters_before_ranking() {
    let (m, d, _) = open("rank");
    // BM25 (Robertson and Zaragoza, "The Probabilistic Relevance Framework", k1 = 1.2,
    // b = 0.75): among documents with the term, more occurrences rank higher, and one
    // occurrence in a short text beats one in a long text.
    let two = put(&m, "agent-a", "s1", "t1", "zebra zebra crossing", T0, Visibility::Private);
    let short = put(&m, "agent-a", "s2", "t1", "a zebra crossing", T0 + MIN, Visibility::Private);
    let long = put(
        &m,
        "agent-a",
        "s3",
        "t2",
        "we talked about many other things for a long while, the weather, the train timetable, lunch and one zebra crossing",
        T0 + 2 * MIN,
        Visibility::Private,
    );
    let _none = put(&m, "agent-a", "s4", "t2", "nothing relevant here", T0 + 3 * MIN, Visibility::Private);
    let hits = search(&m, "agent-a", s("zebra"));
    assert_eq!(hits.iter().map(|h| h.id).collect::<Vec<_>>(), vec![two, short, long]);
    assert!(hits.windows(2).all(|w| w[0].score >= w[1].score));
    assert!(hits.iter().all(|h| h.kind == "episode" && h.snippet.contains("zebra")));
    // Filters apply before ranking: the limit counts only what passes.
    let t2 = search(&m, "agent-a", Search { thread: Some("t2".into()), ..s("zebra") });
    assert_eq!(t2.iter().map(|h| h.id).collect::<Vec<_>>(), vec![long]);
    let since = search(&m, "agent-a", Search { since: Some(T0 + MIN), limit: Some(1), ..s("zebra") });
    assert_eq!(since.iter().map(|h| h.id).collect::<Vec<_>>(), vec![short]);
    let until = search(&m, "agent-a", Search { until: Some(T0), ..s("zebra") });
    assert_eq!(until.iter().map(|h| h.id).collect::<Vec<_>>(), vec![two]);
    assert!(matches!(m.search_as(&viewer("agent-a"), &s(""), &all(), &user()), Err(MemError::Invalid(_))));
    assert!(matches!(m.search_as(&viewer("agent-a"), &Search { limit: Some(101), ..s("zebra") }, &all(), &user()), Err(MemError::Invalid(_))));
    drop(m);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn search_by_entity_and_facts() {
    let (m, d, _) = open("entity");
    let mut r = rem("agent-a", "s1", "t1", "Dana moved to Lisbon and started a bakery.", Some(T0), Visibility::Private);
    r.entities = vec!["Dana".into()];
    r.claims = vec![ClaimIn { entity: "Dana".into(), attr: "city".into(), value: "Lisbon".into(), valid_from: Some(T0), inferred: false }];
    let e1 = m.remember(&r).unwrap().episode;
    let mut r = rem("agent-a", "s2", "t1", "Omar also likes Lisbon in spring.", Some(T0 + MIN), Visibility::Private);
    r.entities = vec!["Omar".into()];
    let _e2 = m.remember(&r).unwrap().episode;
    let by_entity = search(&m, "agent-a", Search { entity: Some("Dana".into()), ..s("Lisbon") });
    assert!(by_entity.iter().any(|h| h.id == e1 && h.entities == vec!["Dana".to_string()]));
    assert!(by_entity.iter().all(|h| h.entities.contains(&"Dana".to_string())), "{by_entity:?}");
    let facts = search(&m, "agent-a", Search { kind: SearchKind::Facts, ..s("Lisbon") });
    assert_eq!(facts.len(), 1);
    assert_eq!((facts[0].kind.as_str(), facts[0].attr.as_deref()), ("fact", Some(oliviadb_memory::memory::canonical_attr("city").as_str())));
    assert!(facts[0].snippet.contains("Lisbon"));
    assert!(search(&m, "agent-a", Search { entity: Some("Nobody".into()), ..s("Lisbon") }).is_empty());
    let eps = search(&m, "agent-a", Search { kind: SearchKind::Episodes, ..s("Lisbon") });
    assert_eq!(eps.len(), 2);
    drop(m);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn long_episodes_give_a_snippet_around_the_match_and_say_so() {
    let (m, d, _) = open("snippet");
    let text = format!("{} the quokka is mentioned once here {}", "filler words ".repeat(80), "more filler ".repeat(80));
    let id = put(&m, "agent-a", "s1", "t1", &text, T0, Visibility::Private);
    let h = search(&m, "agent-a", s("quokka"));
    assert_eq!(h.len(), 1);
    assert!(h[0].truncated && h[0].snippet.contains("quokka") && h[0].snippet.chars().count() < 300, "{}", h[0].snippet);
    // The window gives the whole text.
    let w = m.read_as(&viewer("agent-a"), &ReadWindow { thread: "t1".into(), around: Some(id), ..Default::default() }, &all(), &user()).unwrap();
    assert_eq!(w.episodes[0].text, text);
    drop(m);
    let _ = std::fs::remove_dir_all(d);
}

fn ids(w: &Window) -> Vec<u64> {
    w.episodes.iter().map(|e| e.id).collect()
}

fn win(thread: &str) -> ReadWindow {
    ReadWindow { thread: thread.into(), ..Default::default() }
}

#[test]
fn windows_around_an_episode_and_over_time_ranges_page_exactly() {
    let (m, d, _) = open("window");
    let mut e = vec![];
    for i in 0..30u64 {
        // Two episodes share a time; another thread interleaves.
        let at = T0 + (i / 2) * MIN;
        e.push(put(&m, "agent-a", &format!("a{i}"), "t1", &format!("turn {i}"), at, Visibility::Private));
        put(&m, "agent-a", &format!("b{i}"), "other", &format!("noise {i}"), at, Visibility::Private);
    }
    let v = viewer("agent-a");
    let read = |w: &ReadWindow| m.read_as(&v, w, &all(), &user()).unwrap();
    let w = read(&ReadWindow { around: Some(e[10]), before: Some(2), after: Some(3), ..win("t1") });
    assert_eq!(ids(&w), e[8..=13].to_vec());
    assert_eq!(w.episodes[2].text, "turn 10");
    // Edges: the first and last episodes have fewer neighbours.
    assert_eq!(ids(&read(&ReadWindow { around: Some(e[0]), before: Some(3), after: Some(1), ..win("t1") })), e[0..=1].to_vec());
    assert_eq!(ids(&read(&ReadWindow { around: Some(e[29]), before: Some(1), after: Some(5), ..win("t1") })), e[28..=29].to_vec());
    // The episode must be in the thread asked for.
    assert!(matches!(m.read_as(&v, &ReadWindow { around: Some(e[1]), ..win("other") }, &all(), &user()), Err(MemError::NotFound(_))));
    // A time range, oldest first, in pages of 7 that together give every episode once.
    let mut got = vec![];
    let mut cursor = None;
    loop {
        let w = read(&ReadWindow { limit: Some(7), cursor: cursor.clone(), ..win("t1") });
        got.extend(ids(&w));
        match w.next {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    assert_eq!(got, e);
    // Newest first, bounded by time.
    let mut got = vec![];
    let mut cursor = None;
    loop {
        let w =
            read(&ReadWindow { limit: Some(4), descending: true, since: Some(T0 + 3 * MIN), until: Some(T0 + 9 * MIN), cursor: cursor.clone(), ..win("t1") });
        got.extend(ids(&w));
        match w.next {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    let mut want: Vec<u64> = e[6..=19].to_vec();
    want.reverse();
    assert_eq!(got, want);
    // A range far from the data is empty, not an error.
    assert!(read(&ReadWindow { since: Some(T0 + 1000 * MIN), ..win("t1") }).episodes.is_empty());
    // A budget cuts a page and the cursor continues exactly there.
    let w = read(&ReadWindow { budget: Some(16), limit: Some(20), ..win("t1") });
    assert!(!w.episodes.is_empty() && w.episodes.len() < 20 && w.next.is_some() && w.tokens <= 16, "{} {:?}", w.episodes.len(), w.next);
    let w2 = read(&ReadWindow { cursor: w.next.clone(), limit: Some(1), ..win("t1") });
    assert_eq!(w2.episodes[0].id, e[w.episodes.len()]);
    drop(m);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn an_episode_larger_than_the_budget_is_cut_and_flagged() {
    let (m, d, _) = open("big");
    let text = "word ".repeat(5000);
    let id = put(&m, "agent-a", "s1", "t1", &text, T0, Visibility::Private);
    let w = m.read_as(&viewer("agent-a"), &ReadWindow { budget: Some(64), ..win("t1") }, &all(), &user()).unwrap();
    assert_eq!(ids(&w), vec![id]);
    assert!(w.episodes[0].truncated && w.episodes[0].chars == text.chars().count() && w.episodes[0].text.len() < text.len());
    assert!(text.starts_with(&w.episodes[0].text));
    drop(m);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn principals_are_isolated_and_shared_episodes_are_found() {
    let (m, d, _) = open("iso");
    let mine = put(&m, "agent-a", "s1", "t1", "private plan about the marmot project", T0, Visibility::Private);
    let shared = put(&m, "agent-a", "s2", "t1", "shared note about the marmot budget", T0 + MIN, Visibility::Tenant);
    let theirs = put(&m, "agent-b", "s1", "t1", "agent b marmot diary", T0 + 2 * MIN, Visibility::Private);
    let a = search(&m, "agent-a", s("marmot"));
    let b = search(&m, "agent-b", s("marmot"));
    let set = |h: &[Hit]| {
        let mut v: Vec<u64> = h.iter().map(|x| x.id).collect();
        v.sort();
        v
    };
    let mut want_a = vec![mine, shared];
    want_a.sort();
    let mut want_b = vec![shared, theirs];
    want_b.sort();
    assert_eq!(set(&a), want_a);
    assert_eq!(set(&b), want_b);
    // The window of the same thread name shows each principal only its own and shared ones.
    let wa = m.read_as(&viewer("agent-a"), &win("t1"), &all(), &user()).unwrap();
    assert_eq!(ids(&wa), vec![mine, shared]);
    let wb = m.read_as(&viewer("agent-b"), &win("t1"), &all(), &user()).unwrap();
    assert_eq!(ids(&wb), vec![shared, theirs]);
    // Asking for another principal's private episode by id answers as a missing one.
    assert!(matches!(m.read_as(&viewer("agent-b"), &ReadWindow { around: Some(mine), ..win("t1") }, &all(), &user()), Err(MemError::NotFound(_))));
    // Another tenant sees nothing.
    let other = Viewer { tenant: "other".into(), principal: "agent-a".into(), teams: vec![] };
    assert!(m.search_as(&other, &s("marmot"), &all(), &user()).unwrap().is_empty());
    drop(m);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn policies_apply_to_search_and_windows() {
    let (m, d, _) = open("policy");
    let mut r = rem("agent-a", "s1", "t1", "Bruno holds passport R987654 and lives in Rome.", Some(T0), Visibility::Private);
    r.entities = vec!["Bruno".into()];
    r.claims = vec![
        ClaimIn { entity: "Bruno".into(), attr: "passport".into(), value: "R987654".into(), valid_from: Some(T0), inferred: false },
        ClaimIn { entity: "Bruno".into(), attr: "risk".into(), value: "highrisk".into(), valid_from: Some(T0), inferred: false },
    ];
    let bruno = m.remember(&r).unwrap().episode;
    let mut r = rem("agent-a", "s2", "t1", "Alice holds passport P123456 and lives in Paris.", Some(T0 + MIN), Visibility::Private);
    r.entities = vec!["Alice".into()];
    r.claims = vec![ClaimIn { entity: "Alice".into(), attr: "passport".into(), value: "P123456".into(), valid_from: Some(T0), inferred: false }];
    let alice = m.remember(&r).unwrap().episode;
    m.set_entity_attrs("acme", "Alice", &[("branch", "A")]).unwrap();
    m.set_entity_attrs("acme", "Bruno", &[("branch", "B")]).unwrap();
    let u: HashMap<String, String> = [("branch".to_string(), "A".to_string())].into();
    let branch = Policy {
        name: "branch".into(),
        predicates: vec![Predicate { attr: "branch".into(), op: Op::Eq, values: vec!["$user.branch".into()] }],
        all_entities: false,
        attributes: None,
        masks: vec![],
        mask_personal_data: false,
    };
    let v = viewer("agent-a");
    // Row predicate: the other branch's episode and facts are invisible, even by exact value.
    let h = m.search_as(&v, &s("passport"), &branch, &u).unwrap();
    assert_eq!(h.iter().map(|x| x.id).filter(|i| *i == alice || *i == bruno).collect::<Vec<_>>(), vec![alice]);
    assert!(m.search_as(&v, &s("R987654"), &branch, &u).unwrap().is_empty());
    let w = m.read_as(&v, &win("t1"), &branch, &u).unwrap();
    assert_eq!(ids(&w), vec![alice]);
    // Hidden and masked attributes: a hidden attribute's facts are not found, a masked one
    // is not searchable by value.
    let pol = Policy { attributes: Some(vec!["risk".into(), "passport".into()]), masks: vec![("passport".into(), MaskHow::Redact)], ..Policy::allow_all() };
    let f = m.search_as(&v, &Search { kind: SearchKind::Facts, ..s("R987654 highrisk") }, &pol, &HashMap::new()).unwrap();
    assert!(f.iter().all(|x| x.attr.as_deref() == Some("risk")), "{f:?}");
    // Personal data masking needs a masker: refused without one, never silently off.
    let pii = Policy { mask_personal_data: true, ..Policy::allow_all() };
    assert!(matches!(m.search_as(&v, &s("passport"), &pii, &HashMap::new()), Err(MemError::Invalid(_))));
    assert!(matches!(m.read_as(&v, &win("t1"), &pii, &HashMap::new()), Err(MemError::Invalid(_))));
    drop(m);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn erasure_removes_a_subject_from_search_and_windows() {
    let (m, d, _) = open("erase");
    let mut r = rem("agent-a", "s1", "t1", "Ann Lee shared her narwhal collection.", Some(T0), Visibility::Private);
    r.entities = vec!["Ann Lee".into()];
    r.claims = vec![ClaimIn { entity: "Ann Lee".into(), attr: "hobby".into(), value: "narwhal".into(), valid_from: Some(T0), inferred: false }];
    let ann = m.remember(&r).unwrap().episode;
    let other = put(&m, "agent-a", "s2", "t1", "Unrelated narwhal documentary on Friday.", T0 + MIN, Visibility::Private);
    assert_eq!(search(&m, "agent-a", s("narwhal")).len(), 3);
    m.erase_subject("acme", "Ann Lee").unwrap();
    let h = search(&m, "agent-a", s("narwhal"));
    assert_eq!(h.iter().map(|x| x.id).collect::<Vec<_>>(), vec![other]);
    assert!(search(&m, "agent-a", Search { entity: Some("Ann Lee".into()), ..s("narwhal") }).is_empty());
    let w = m.read_as(&viewer("agent-a"), &win("t1"), &all(), &user()).unwrap();
    assert_eq!(ids(&w), vec![other]);
    assert!(matches!(m.read_as(&viewer("agent-a"), &ReadWindow { around: Some(ann), ..win("t1") }, &all(), &user()), Err(MemError::NotFound(_))));
    drop(m);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn as_of_transaction_time_search_sees_what_memory_knew() {
    let (m, d, clock) = open("asof");
    put(&m, "agent-a", "s1", "t1", "first sighting of the pangolin", T0, Visibility::Private);
    let known = m.last_ts();
    clock.advance(10 * MIN);
    put(&m, "agent-a", "s2", "t1", "second pangolin sighting", T0 + 5 * MIN, Visibility::Private);
    assert_eq!(search(&m, "agent-a", s("pangolin")).len(), 2);
    let then = search(&m, "agent-a", Search { known_at: Some(known), ..s("pangolin") });
    assert_eq!(then.len(), 1);
    assert!(then[0].snippet.contains("first"));
    let w = m.read_as(&viewer("agent-a"), &ReadWindow { known_at: Some(known), ..win("t1") }, &all(), &user()).unwrap();
    assert_eq!(w.episodes.len(), 1);
    assert!(matches!(
        m.search_as(&viewer("agent-a"), &Search { min_ts: Some(u64::MAX), ..s("pangolin") }, &all(), &user()),
        Err(MemError::NotYetVisible { .. })
    ));
    drop(m);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn windows_and_search_work_with_a_cache_too_small_for_the_documents() {
    // A 64 KiB recall-index budget evicts document entries all the time: every read
    // goes to the trees while a scan of the thread index is in progress.
    let d = dir("tiny");
    let mut c = Config::new(&d, oliviadb_testkit::key("master-loop"));
    c.index_budget_bytes = 64 * 1024;
    let m = Memory::open(c).unwrap();
    let mut e = vec![];
    for i in 0..1500u64 {
        let mut r = rem("agent-a", &format!("s{i}"), "t1", &format!("turn {i} about the okapi"), Some(T0 + i * 1000), Visibility::Private);
        r.durability = if i % 2 == 0 { Durability::Durable } else { Durability::Session };
        e.push(m.remember(&r).unwrap().episode);
    }
    let v = viewer("agent-a");
    let w = m.read_as(&v, &ReadWindow { around: Some(e[700]), before: Some(100), after: Some(99), ..win("t1") }, &all(), &user()).unwrap();
    assert_eq!(ids(&w), e[600..=799].to_vec());
    let mut got = vec![];
    let mut cursor = None;
    loop {
        let w = m.read_as(&v, &ReadWindow { limit: Some(200), descending: true, cursor: cursor.clone(), ..win("t1") }, &all(), &user()).unwrap();
        got.extend(ids(&w));
        match w.next {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    let mut want = e.clone();
    want.reverse();
    assert_eq!(got, want);
    assert_eq!(m.search_as(&v, &Search { limit: Some(100), thread: Some("t1".into()), ..s("okapi") }, &all(), &user()).unwrap().len(), 100);
    drop(m);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn times_read_and_write_as_the_manuals_of_the_calendar_say() {
    // 1_700_000_000 s since the epoch is Tuesday 14 November 2023, 22:13:20 UTC (the value
    // of `date -u -d @1700000000`).
    assert_eq!(oliviadb_memory::iso(1_700_000_000_000), "2023-11-14T22:13:20Z");
    assert_eq!(oliviadb_memory::parse_time("2023-11-14T22:13:20Z"), Some(1_700_000_000_000));
    assert_eq!(oliviadb_memory::parse_time("2023-11-14"), Some(1_699_920_000_000));
    assert_eq!(oliviadb_memory::parse_time("2023-11-14T22:13Z"), Some(1_700_000_000_000 - 20_000));
    assert_eq!(oliviadb_memory::parse_time("1700000000000"), Some(1_700_000_000_000));
    // RFC 3339 5.8: fractions of a second, and "1996-12-19T16:39:57-08:00" is equivalent to
    // "1996-12-20T00:39:57Z". JavaScript's toISOString writes ".000Z" (OliviaDB/oliviadb#926).
    let t = |x: &str| oliviadb_memory::parse_time(x);
    assert_eq!(t("1985-04-12T23:20:50.52Z"), t("1985-04-12T23:20:50Z").map(|ms| ms + 520));
    assert_eq!(t("1996-12-19T16:39:57-08:00"), t("1996-12-20T00:39:57Z"));
    assert_eq!(t("2023-11-15T00:13:20.000+02:00"), Some(1_700_000_000_000));
    assert_eq!(t("2023-11-14T22:13:20.123456789Z"), Some(1_700_000_000_123));
    // RFC 3339 5.6 (NOTE): `t` and `z` may be lowercase (OliviaDB/oliviadb#1002).
    assert_eq!(t("2023-11-14T22:13:20z"), Some(1_700_000_000_000));
    assert_eq!(t("2023-11-14t22:13:20Z"), Some(1_700_000_000_000));
    assert_eq!(t("2023-11-14t22:13:20.000z"), Some(1_700_000_000_000));
    for bad in [
        "2023-11-14T22:13:20.Z",
        "2023-11-14T22:13:20+2:00",
        "2023-11-14T22:13:20+24:00",
        "2023-11-14+02:00",
        "2023-11-14T22:13.5Z",
        "1970-01-01T00:00:00+01:00",
        // A clock without `Z` or an offset is not RFC 3339 (OliviaDB/oliviadb#1001).
        "2023-11-14T22:13:20",
        "2023-11-14T22:13",
        "2023-11-14T22:13:20.5",
    ] {
        assert_eq!(t(bad), None, "{bad}");
    }
    // The leap day, and the start of the epoch.
    assert_eq!(oliviadb_memory::parse_time("2024-02-29T00:00:00Z"), Some(1_709_164_800_000));
    assert_eq!(oliviadb_memory::parse_time("1970-01-01"), Some(0));
    for bad in ["yesterday", "2023-13-01", "2023-11-14T25:00:00Z", "2023-11", "", "2026-02-31", "2023-02-29", "2024-04-31", "2024-01-01T-1:00:00Z"] {
        assert_eq!(oliviadb_memory::parse_time(bad), None, "{bad}");
    }
}

#[test]
fn consolidation_never_replaces_the_log() {
    let (m, d, clock) = open("consolidate");
    let text = "First paragraph of an old call. The tapir was mentioned only here, in the second sentence.";
    let id = put(&m, "agent-a", "s1", "t1", text, T0, Visibility::Private);
    clock.advance(400 * 86_400_000);
    let rep = m.consolidate("acme", 0).unwrap();
    assert_eq!(rep.cooled_episodes, 0);
    // A detail that a summary of the first sentence would have lost is still found, and the
    // window gives the episode as it was written.
    let hits = search(&m, "agent-a", s("tapir"));
    assert_eq!(hits.iter().map(|h| h.id).collect::<Vec<_>>(), vec![id]);
    assert_eq!(stored_text(&m, "agent-a", "t1", id).as_deref(), Some(text));
    drop(m);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn search_finds_words_next_to_an_identifier() {
    let (m, d, _) = open("ident");
    // After an erasure of another person, as in the guide.
    let mut a = rem("agent-a", "a1", "support-ann", "Ann Lee called: she moved to Lyon.", None, Visibility::Private);
    a.entities = vec!["Ann Lee".into()];
    m.remember(&a).unwrap();
    m.erase_subject("acme", "Ann Lee").unwrap();
    let text = "Bo Chen asked to move his appointment from Monday to Thursday. The invoice number is INV-48213.";
    let mut r = rem("agent-a", "s1", "support-bo", text, None, Visibility::Private);
    r.entities = vec!["Bo Chen".into()];
    let id = m.remember(&r).unwrap().episode;
    let h = search(&m, "agent-a", Search { kind: SearchKind::Episodes, ..s("invoice number") });
    assert_eq!(h.iter().map(|x| x.id).collect::<Vec<_>>(), vec![id]);
    drop(m);
    let _ = std::fs::remove_dir_all(d);
}
