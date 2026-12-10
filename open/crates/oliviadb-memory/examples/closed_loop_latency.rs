// SPDX-License-Identifier: Apache-2.0
//! Latency of the closed-loop tools (search, windows) at scale, in process: N episodes of 12
//! words from a 24-word vocabulary plus one rare word (`ticket<k>`, 50 000 kinds) and an
//! entity, 100 threads, then search and read calls timed one by one. `cargo run --release -p
//! oliviadb-memory --example closed_loop_latency [episodes] [calls]` (default 100 000 and
//! 300). Run it with the store on the same kind of disk as the server's.

use oliviadb_memory::*;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

const WORDS: &[&str] = &[
    "invoice",
    "refund",
    "travel",
    "card",
    "limit",
    "loan",
    "mortgage",
    "salary",
    "transfer",
    "branch",
    "address",
    "phone",
    "fraud",
    "dispute",
    "savings",
    "rate",
    "fee",
    "statement",
    "pension",
    "insurance",
    "deposit",
    "withdrawal",
    "currency",
    "budget",
];

fn text(n: u64) -> (String, String) {
    let mut x = n.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = |m: u64| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x % m
    };
    let ent = format!("P{:05}", n % 5000);
    let words: Vec<&str> = (0..12).map(|_| WORDS[next(WORDS.len() as u64) as usize]).collect();
    (ent.clone(), format!("{ent} asked about {} ticket{}.", words.join(" "), n % 50_000))
}

fn pct(mut l: Vec<f64>) -> (f64, f64) {
    l.sort_by(|a, b| a.total_cmp(b));
    (l[l.len() / 2], l[l.len() * 99 / 100])
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let total: u64 = a.get(1).and_then(|x| x.parse().ok()).unwrap_or(100_000);
    let calls: u64 = a.get(2).and_then(|x| x.parse().ok()).unwrap_or(300);
    let d = std::env::temp_dir().join(format!("probe-loop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut c = Config::new(&d, oliviadb_testkit::key("master-1"));
    c.cache_bytes = Some(512 << 20);
    let m = Arc::new(Memory::open(c).unwrap());
    let t0 = Instant::now();
    let base = 1_700_000_000_000u64;
    let samples = std::sync::Mutex::new(vec![]);
    std::thread::scope(|s| {
        for k in 0..16u64 {
            let (m, samples) = (&m, &samples);
            s.spawn(move || {
                for n in (k..total).step_by(16) {
                    let (ent, t) = text(n);
                    let r = m
                        .remember(&Remember {
                            tenant: "bench".into(),
                            principal: "bench".into(),
                            thread: format!("t{}", n % 100),
                            step_id: format!("s{n}"),
                            text: t,
                            at_ms: Some(base + n * 1000),
                            entities: vec![ent],
                            claims: vec![],
                            durability: Durability::Durable,
                            visibility: Visibility::Private,
                        })
                        .unwrap();
                    if n % 97 == 0 {
                        samples.lock().unwrap().push((n, r.episode));
                    }
                }
            });
        }
    });
    println!("load: {total} episodes in {:.1} s", t0.elapsed().as_secs_f64());
    let samples = samples.into_inner().unwrap();
    let v = Viewer { tenant: "bench".into(), principal: "bench".into(), teams: vec![] };
    let (pol, user) = (Policy::allow_all(), HashMap::new());
    let run = |name: &str, f: &dyn Fn(u64) -> usize| {
        let mut lat = vec![];
        let mut got = 0;
        for i in 0..calls {
            let t = Instant::now();
            got += f(i);
            lat.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        let (p50, p99) = pct(lat);
        println!("{name}: p50 {p50:.2} ms p99 {p99:.2} ms ({} results per call)", got / calls as usize);
    };
    let search = |q: String, thread: Option<String>, since: Option<u64>| {
        m.search_as(&v, &Search { query: q, thread, since, until: since.map(|s| s + 3_600_000_000), ..Default::default() }, &pol, &user).unwrap().len()
    };
    run("search rare word (ticket<k>)", &|i| search(format!("ticket{}", (i * 7919) % 50_000), None, None));
    run("search entity name", &|i| search(format!("P{:05}", (i * 31) % 5000), None, None));
    run("search rare word in a thread", &|i| search(format!("ticket{}", (i * 7919) % 50_000), Some(format!("t{}", (i * 7919) % 100)), None));
    run("search one common word", &|_| search("refund".into(), None, None));
    run("search two common words, one thread, a time range", &|i| {
        search("refund fraud".into(), Some(format!("t{}", i % 100)), Some(base + (total / 2) * 1000))
    });
    run("read 5 before and 5 after an episode", &|i| {
        let (_, id) = samples[(i as usize * 13) % samples.len()];
        let n = samples[(i as usize * 13) % samples.len()].0;
        m.read_as(&v, &ReadWindow { thread: format!("t{}", n % 100), around: Some(id), before: Some(5), after: Some(5), ..Default::default() }, &pol, &user)
            .unwrap()
            .episodes
            .len()
    });
    run("read a page of 20 from a time", &|i| {
        let n = samples[(i as usize * 13) % samples.len()].0;
        m.read_as(&v, &ReadWindow { thread: format!("t{}", n % 100), since: Some(base + n * 1000), limit: Some(20), ..Default::default() }, &pol, &user)
            .unwrap()
            .episodes
            .len()
    });
    run("read newest 20 of a thread", &|i| {
        m.read_as(&v, &ReadWindow { thread: format!("t{}", i % 100), descending: true, limit: Some(20), ..Default::default() }, &pol, &user)
            .unwrap()
            .episodes
            .len()
    });
    println!("done");
    drop(m);
    let _ = std::fs::remove_dir_all(&d);
}
