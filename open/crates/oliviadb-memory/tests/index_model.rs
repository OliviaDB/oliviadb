// SPDX-License-Identifier: Apache-2.0
//! The recall index on disk (spec `memory-index.md`) against the model: the same random
//! histories of REMEMBER, RETRACT, FEEDBACK, CONSOLIDATE and subject erasure on this crate
//! and on `oliviadb-memory-model` (the crate as of c111746, its index held whole in process
//! memory), with RECALL and the navigation calls compared after every step. The on-disk
//! memory is also reopened now and then (nothing is rebuilt), and run with a small index
//! budget so that the caches evict. After every erasure no index entry of an erased record
//! is left in the trees.

use oliviadb_core::clock::ManualClock;
use oliviadb_memory as new;
use oliviadb_memory_model as old;
use std::sync::Arc;

const T0: u64 = 1_700_000_000_000;
const DAY: u64 = 86_400_000;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn pick<'a>(&mut self, v: &[&'a str]) -> &'a str {
        v[self.below(v.len())]
    }
}

const PEOPLE: &[&str] = &["Ann Lee", "Bob Stone", "Cara Diaz", "Dan Wu"];
const WORDS: &[&str] = &[
    "coffee",
    "garden",
    "piano",
    "invoice",
    "flight",
    "Paris",
    "Berlin",
    "doctor",
    "meeting",
    "budget",
    "yesterday",
    "last week",
    "running",
    "painted",
    "moved",
    "lunch",
    "contract",
    "visited",
    "today",
    "concert",
];
const CITIES: &[&str] = &["Paris", "Berlin", "Lisbon"];
const JOBS: &[&str] = &["nurse", "pilot", "baker"];
const THREADS: &[&str] = &["t1", "t2", "t3"];
const AGENTS: &[&str] = &["agent-a", "agent-b"];

fn dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-ixmodel-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

/// One operation, built the same way for both crates.
macro_rules! remember {
    ($m:ident, $c:ident, $step:expr, $agent:expr, $thread:expr, $text:expr, $at:expr, $vf:expr, $ents:expr, $claims:expr, $dur:expr, $vis:expr) => {
        $m.remember(&$c::Remember {
            tenant: "acme".into(),
            principal: $agent.to_string(),
            thread: $thread.to_string(),
            step_id: $step.to_string(),
            text: $text.to_string(),
            at_ms: Some($at),
            entities: $ents.iter().map(|s: &&str| s.to_string()).collect(),
            claims: $claims
                .iter()
                .map(|(e, a, v): &(&str, &str, &str)| $c::ClaimIn {
                    entity: e.to_string(),
                    attr: a.to_string(),
                    value: v.to_string(),
                    valid_from: $vf,
                    inferred: false,
                })
                .collect(),
            durability: if $dur { $c::Durability::Durable } else { $c::Durability::Session },
            visibility: match $vis {
                0 => $c::Visibility::Private,
                1 => $c::Visibility::Team("ops".into()),
                _ => $c::Visibility::Tenant,
            },
        })
    };
}

macro_rules! recall {
    ($c:ident, $agent:expr, $teams:expr, $thread:expr, $query:expr, $budget:expr, $valid_at:expr, $known_at:expr) => {
        $c::Recall {
            tenant: "acme".into(),
            principal: $agent.to_string(),
            teams: $teams,
            thread: $thread,
            query: $query.to_string(),
            budget: $budget,
            min_ts: None,
            known_at: $known_at,
            valid_at: $valid_at,
            already: vec![],
            alternatives: false,
        }
    };
}

/// The built-in embedder with its vectors stored, as a model embedder's are (the built-in
/// one's are computed again from the text instead).
struct Stored(new::text::HashEmbedder);
impl new::text::Embedder for Stored {
    fn embed(&self, s: &str) -> Vec<f32> {
        self.0.embed(s)
    }
    fn model_id(&self) -> &str {
        self.0.model_id()
    }
    fn dims(&self) -> usize {
        self.0.dims
    }
}

fn open_new(d: &std::path::Path, clock: Arc<ManualClock>, budget: usize, stored: bool) -> new::Memory {
    let mut c = new::Config::new(d, oliviadb_testkit::key("master-9"));
    c.clock = clock;
    c.index_budget_bytes = budget;
    // The model predates the outdated marks on episodes (issue 72); they are tested in
    // oliviadb-mcp/tests/features.rs.
    c.mark_outdated = false;
    if stored {
        c.embedder = Arc::new(Stored(new::text::HashEmbedder { dims: 256 }));
    }
    new::Memory::open(c).unwrap()
}

fn open_old(d: &std::path::Path, clock: Arc<ManualClock>) -> old::Memory {
    let mut c = old::Config::new(d, oliviadb_testkit::key("master-9"));
    c.clock = clock;
    old::Memory::open(c).unwrap()
}

/// Index keys (second component starting with `Q`) of the trees naming `id` as their last
/// component.
fn index_keys_of(m: &new::Memory, ids: &[u64]) -> Vec<String> {
    let mut out = vec![];
    for durable in [true, false] {
        m.with_tree(durable, |db| {
            let mut it = db.iter(u64::MAX);
            it.seek(b"").unwrap();
            while it.valid() {
                let k = it.key().to_vec();
                // Statistics deltas are keyed by commit version, not by document.
                if new::rindex::is_index_key(&k)
                    && !k.starts_with(&new::rindex::family_prefix("acme", new::rindex::STATS))
                    && let Some(id) = new::rindex::last_id(&k)
                    && ids.contains(&id)
                {
                    out.push(format!("{} {:?}", if durable { "durable" } else { "session" }, String::from_utf8_lossy(&k)));
                }
                it.next().unwrap();
            }
        });
    }
    out
}

fn run(seed: u64, steps: usize, budget: usize, stored: bool) {
    let mut r = Rng(seed);
    let (dn, dold) = (dir(&format!("new-{seed}-{budget}-{stored}")), dir(&format!("old-{seed}-{budget}-{stored}")));
    let (cn, co) = (Arc::new(ManualClock::new(T0)), Arc::new(ManualClock::new(T0)));
    let mut mn = open_new(&dn, cn.clone(), budget, stored);
    let mo = open_old(&dold, co.clone());
    let mut claims: Vec<u64> = vec![];
    let mut packs: Vec<(u64, Vec<String>)> = vec![];
    let mut all_docs: Vec<u64> = vec![];
    let mut erased: Vec<String> = vec![];
    for step in 0..steps {
        cn.advance(1000);
        co.advance(1000);
        let at = T0 - r.below(60) as u64 * DAY + step as u64;
        // Facts are told in the order they became true (valid_from rising with the steps,
        // spread over the 60 days the episodes and `valid_at` questions cover). The model
        // is memory as of c111746, which let a fact told late with an earlier valid_from
        // replace the current one; the crate keeps the current one (bitemporal insertion,
        // spec memory-index.md), so out-of-order facts are tested in tests/memory.rs and
        // the server's tests, not against the model.
        let vf = Some(T0 - 60 * DAY + step as u64 * (60 * DAY / steps as u64));
        match r.below(20) {
            0..=8 => {
                let agent = r.pick(AGENTS);
                let thread = r.pick(THREADS);
                let p1 = r.pick(PEOPLE);
                let p2 = r.pick(PEOPLE);
                let (w1, w2, w3) = (r.pick(WORDS), r.pick(WORDS), r.pick(WORDS));
                let city = r.pick(CITIES);
                let job = r.pick(JOBS);
                let text = format!("{p1} talked about {w1} and {w2}; {p1} lives in {city} and works as a {job}. Later {p2} mentioned {w3}.");
                let ents: Vec<&str> = if r.below(2) == 0 { vec![p1] } else { vec![p1, p2] };
                let mut cl: Vec<(&str, &str, &str)> = vec![];
                if r.below(2) == 0 {
                    cl.push((p1, "lives_in", city));
                }
                if r.below(3) == 0 {
                    cl.push((p1, "job", job));
                }
                let dur = r.below(3) != 0;
                // The reference model keeps one timeline per attribute; this crate keeps one
                // per visibility scope. Claims of one person are therefore all written in one
                // scope (by one author when private), so that both answer alike; the scopes
                // themselves are tested in scoped_timelines.rs.
                let vis = PEOPLE.iter().position(|x| *x == p1).unwrap_or(0) as u64 % 3;
                let agent = if vis == 0 { AGENTS[0] } else { agent };
                let sid = format!("s{step}");
                let a = remember!(mn, new, sid, agent, thread, text, at, vf, ents, cl, dur, vis).unwrap();
                let b = remember!(mo, old, sid, agent, thread, text, at, vf, ents, cl, dur, vis).unwrap();
                assert_eq!(format!("{:?}", a.decisions), format!("{:?}", b.decisions), "step {step}: decisions");
                assert_eq!(a.episode, b.episode);
                all_docs.push(a.episode);
                for d in &a.decisions {
                    let s = format!("{d:?}");
                    for part in s.split(|c: char| !c.is_ascii_digit()).filter(|x| x.len() > 6) {
                        if let Ok(id) = part.parse::<u64>() {
                            claims.push(id);
                            all_docs.push(id);
                        }
                    }
                }
            }
            9 if !claims.is_empty() => {
                let c = claims[r.below(claims.len())];
                // The model retracts any claim of the tenant; the store only its author's or,
                // for a curator, one the curator can see: the model follows where the store did.
                let v = new::Viewer { tenant: "acme".into(), principal: "agent-a".into(), teams: vec!["ops".into()] };
                let a = mn.retract(&v, c, "wrong", true).map(|_| ());
                if a.is_ok() {
                    let b = mo.retract("acme", c, "wrong").map(|_| ());
                    assert!(b.is_ok(), "step {step}: retract {c}: {a:?} / {b:?}");
                }
            }
            10 if !packs.is_empty() => {
                let (pack, refs) = packs[r.below(packs.len())].clone();
                let used: Vec<String> = refs.iter().take(1 + r.below(2)).cloned().collect();
                let a = mn.feedback("acme", pack, &used, None, new::Outcome::Success).unwrap();
                let b = mo.feedback("acme", pack, &used, None, old::Outcome::Success).unwrap();
                assert_eq!(a, b);
            }
            11 if step % 7 == 0 => {
                // No episode is cooled here: the model keeps a cooled episode's day entries of
                // its old text (it never removes day entries) until it is reopened, and reopened
                // it indexes claims under entity ids (its rebuild reads claims before entity
                // names). The crate no longer cools (`consolidation_keeps_the_text_entries`); the model still does.
                let a = mn.consolidate("acme", 1000 * DAY).unwrap();
                let b = mo.consolidate("acme", 1000 * DAY).unwrap();
                assert_eq!(
                    (a.decayed_utility, a.cooled_episodes, a.disputes_found),
                    (b.decayed_utility, b.cooled_episodes, b.disputes_found),
                    "step {step}: consolidate"
                );
            }
            12 if step % 11 == 0 => {
                let p = r.pick(PEOPLE);
                if !erased.contains(&p.to_string()) {
                    let a = mn.erase_subject("acme", p);
                    let b = mo.erase_subject("acme", p);
                    assert_eq!(a.is_ok(), b.is_ok());
                    if let (Ok(a), Ok(mut b)) = (a, b) {
                        // The model lists claims for review in hash-map order: compared as sets.
                        b.needs_review.sort_unstable();
                        assert_eq!((a.claims_deleted, a.episodes_shredded, &a.needs_review), (b.claims_deleted, b.episodes_shredded, &b.needs_review));
                        erased.push(p.to_string());
                    }
                }
            }
            13 if step % 13 == 0 => {
                drop(mn);
                mn = open_new(&dn, cn.clone(), budget, stored);
            }
            _ => {
                let agent = r.pick(AGENTS);
                let query = format!("{} {} {}", r.pick(PEOPLE), r.pick(WORDS), r.pick(&["where does", "what job", "when did", "who"]));
                let thread = if r.below(3) == 0 { Some(r.pick(THREADS).to_string()) } else { None };
                let teams = if r.below(2) == 0 { vec!["ops".to_string()] } else { vec![] };
                let valid_at = if r.below(5) == 0 { Some(T0 - r.below(60) as u64 * DAY) } else { None };
                let budget_t = 150 + r.below(800);
                let a = mn.recall(&recall!(new, agent, teams.clone(), thread.clone(), query, budget_t, valid_at, None)).unwrap();
                let b = mo.recall(&recall!(old, agent, teams, thread, query, budget_t, valid_at, None)).unwrap();
                if a.text != b.text {
                    for (x, y) in a.items.iter().zip(b.items.iter()) {
                        eprintln!("{} {} {:.6} {:?} | {} {} {:.6} {:?}", x.node, x.kind, x.score, x.channels, y.node, y.kind, y.score, y.channels);
                    }
                }
                assert_eq!(a.text, b.text, "step {step}: recall {query:?} as {agent}");
                assert_eq!(
                    a.items.iter().map(|i| (i.node, i.kind.clone(), i.tokens)).collect::<Vec<_>>(),
                    b.items.iter().map(|i| (i.node, i.kind.clone(), i.tokens)).collect::<Vec<_>>()
                );
                assert_eq!(a.id, b.id);
                packs.push((a.id, a.items.iter().map(|i| i.r#ref.clone()).collect()));
            }
        }
        // Navigation calls agree too.
        if step % 5 == 0 {
            let vn = new::Viewer { tenant: "acme".into(), principal: "agent-a".into(), teams: vec!["ops".into()] };
            let vo = old::Viewer { tenant: "acme".into(), principal: "agent-a".into(), teams: vec!["ops".into()] };
            assert_eq!(mn.entity_names(&vn).unwrap(), mo.entity_names(&vo), "step {step}: entity names");
            let p = r.pick(PEOPLE);
            let fa = mn.entity_facts(&vn, p, None, true).unwrap();
            let fb = mo.entity_facts(&vo, p, None, true).unwrap();
            // The model has one timeline per attribute: it lacks the scope and version fields
            // of the scoped timelines, which this data (one scope) does not exercise.
            let fa: Vec<_> = fa.iter().map(|f| (f.id, &f.attr, &f.value, f.valid_from, f.valid_to, &f.status, f.trust)).collect();
            let fb: Vec<_> = fb.iter().map(|f| (f.id, &f.attr, &f.value, f.valid_from, f.valid_to, &f.status, f.trust)).collect();
            assert_eq!(format!("{fa:?}"), format!("{fb:?}"), "step {step}: facts of {p}");
            let ea = mn.episodes(&vn, "agent-a", None);
            let eb = mo.episodes(&vo, "agent-a", None);
            assert_eq!(format!("{ea:?}"), format!("{eb:?}"), "step {step}: episodes");
        }
    }
    // Every document the model no longer has has no index entry on disk.
    let vo = old::Viewer { tenant: "acme".into(), principal: "agent-a".into(), teams: vec!["ops".into()] };
    let gone: Vec<u64> = all_docs
        .iter()
        .copied()
        .filter(|id| {
            mo.expand(&vo, *id).is_none()
                && mn.expand(&new::Viewer { tenant: "acme".into(), principal: "agent-a".into(), teams: vec!["ops".into()] }, *id).is_none()
        })
        .collect();
    let erased_ids: Vec<u64> = gone
        .into_iter()
        .filter(|id| {
            !mn.with_tree(true, |db| db.get(&new::rindex::doc_key("acme", *id), u64::MAX).unwrap().is_some())
                && !mn.with_tree(false, |db| db.get(&new::rindex::doc_key("acme", *id), u64::MAX).unwrap().is_some())
        })
        .collect();
    let left = index_keys_of(&mn, &erased_ids);
    assert!(left.is_empty(), "index entries of deleted records: {left:?}");
    assert!(mn.index_resident_bytes() <= budget + 4096, "resident {} over the budget {budget}", mn.index_resident_bytes());
    let _ = std::fs::remove_dir_all(&dn);
    let _ = std::fs::remove_dir_all(&dold);
}

#[test]
fn the_disk_index_answers_as_the_in_memory_index() {
    for seed in [1u64, 2, 3] {
        run(seed * 0x9E37_79B9, 300, 256 << 20, false);
    }
}

#[test]
fn stored_vectors_answer_the_same() {
    // Vectors in sealed vector entries (as for a model embedder), with a small budget too.
    run(6 * 0x9E37_79B9, 250, 256 << 20, true);
    run(7 * 0x9E37_79B9, 200, 64 << 10, true);
}

#[test]
fn a_small_budget_changes_nothing_but_memory() {
    // 64 KiB: most posting lists, documents and every tenant's vectors are read from disk.
    for seed in [4u64, 5] {
        run(seed * 0x9E37_79B9, 250, 64 << 10, false);
    }
}

/// A store written by the model (before index format 1) is refused, built by the build
/// tool (interrupted after its first commit and run again: it goes on after the cursor), and
/// then answers as the model does; a drop removes the index, after which it is refused again.
#[test]
fn a_store_written_before_the_format_is_built_resumably_then_answers_as_before() {
    let d = dir("upgrade");
    let clock = Arc::new(ManualClock::new(T0));
    // Two models write the same history: one store is upgraded, the other stays open as the
    // oracle (a reopened model indexes claims under entity ids: its rebuild reads claims
    // before entity names).
    let mo = open_old(&d, clock.clone());
    let oracle = open_old(&dir("upgrade-oracle"), clock.clone());
    let mut r = Rng(77);
    for i in 0..2000 {
        clock.advance(1000);
        let p = r.pick(PEOPLE);
        let text = format!("{p} talked about {} and {} on day {i}; {p} lives in {}.", r.pick(WORDS), r.pick(WORDS), r.pick(CITIES));
        let cl: Vec<(&str, &str, &str)> = if i % 10 == 0 { vec![(p, "lives_in", "Paris")] } else { vec![] };
        let text = if i % 10 == 0 { format!("{text} {p} lives in Paris.") } else { text };
        let th = r.pick(THREADS);
        let at = T0 - (i % 50) as u64 * DAY + i as u64;
        remember!(mo, old, format!("s{i}"), "agent-a", th, text, at, None, [p], cl, i % 4 == 0, 2).unwrap();
        remember!(oracle, old, format!("s{i}"), "agent-a", th, text, at, None, [p], cl, i % 4 == 0, 2).unwrap();
    }
    drop(mo);
    let cfg = |c: Arc<ManualClock>| {
        let mut x = new::Config::new(&d, oliviadb_testkit::key("master-9"));
        x.clock = c;
        x.mark_outdated = false;
        x.allow_format_upgrade = true; // a store written before the mark
        x
    };
    let e = new::Memory::open(cfg(clock.clone())).err().expect("an unindexed store is refused");
    assert!(e.to_string().contains("memory-index build"), "{e}");
    // Interrupted after its first commit of 1024 records.
    let r1 = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        new::Memory::build_index(cfg(clock.clone()), |_, n| {
            if n >= 1024 {
                panic!("interrupted");
            }
        })
    }));
    assert!(r1.is_err());
    let e = new::Memory::open(cfg(clock.clone())).err().expect("a store being built is refused");
    assert!(e.to_string().contains("being built"), "{e}");
    let more = new::Memory::build_index(cfg(clock.clone()), |_, _| {}).unwrap();
    assert!(more < 2000 + 200, "the second run started over: {more}");
    let mn = new::Memory::open(cfg(clock.clone())).unwrap();
    let mo = &oracle;
    for (i, q) in ["Ann Lee coffee", "who lives in Paris", "Dan Wu budget last week", "Cara Diaz piano"].iter().enumerate() {
        let a = mn.recall(&recall!(new, "agent-a", vec![], None, q, 300 + 100 * i, None, None)).unwrap();
        let b = mo.recall(&recall!(old, "agent-a", vec![], None, q, 300 + 100 * i, None, None)).unwrap();
        assert_eq!(a.text, b.text, "{q}");
    }
    drop(mn);
    let removed = new::Memory::drop_index(cfg(clock.clone())).unwrap();
    assert!(removed > 2000);
    assert!(new::Memory::open(cfg(clock.clone())).is_err());
    let _ = std::fs::remove_dir_all(&d);
}
