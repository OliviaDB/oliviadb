// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Latency of REMEMBER and RECALL on a populated memory (local disk, durable class
//! synced per commit). `cargo bench -p oliviadb-memory --bench memory`; OLIVIADB_MEM_N episodes.

use oliviadb_memory::*;
use std::time::Instant;

fn pct(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() as f64 - 1.0) * p) as usize]
}

fn main() {
    let n: usize = std::env::var("OLIVIADB_MEM_N").ok().and_then(|v| v.parse().ok()).unwrap_or(5000);
    let d = std::env::temp_dir().join(format!("oliviadb-mem-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let m = Memory::open(Config::new(&d, oliviadb_testkit::key("master-1"))).unwrap();
    let people = ["Alice", "Bob", "Carol", "Dave", "Erin", "Frank", "Grace", "Heidi", "Ivan", "Judy"];
    let cities = ["Paris", "Lyon", "Oslo", "Bergen", "Rome", "Milan", "Porto", "Lisbon"];
    let topics = ["hiking", "chess", "painting", "the new job", "a trip", "a concert", "the garden", "a book"];
    for (class, label) in [(Durability::Session, "session"), (Durability::Durable, "durable")] {
        let mut lat = vec![];
        let t0 = Instant::now();
        for i in 0..n {
            let p = people[i % people.len()];
            let c = cities[(i / 7) % cities.len()];
            let text = format!("{p} talked about {} and said they live in {c} now (note {i}).", topics[i % topics.len()]);
            let r = Remember {
                tenant: "bench".into(),
                principal: "agent".into(),
                thread: format!("t{}", i % 50),
                step_id: format!("{label}-{i}"),
                text,
                at_ms: None,
                entities: vec![p.into()],
                claims: vec![ClaimIn { entity: p.into(), attr: "location".into(), value: c.into(), valid_from: None, inferred: false }],
                durability: class,
                visibility: Visibility::Tenant,
            };
            let s = Instant::now();
            m.remember(&r).unwrap();
            lat.push(s.elapsed().as_secs_f64() * 1e6);
        }
        let el = t0.elapsed().as_secs_f64();
        // Write amplification: bytes logged, flushed and compacted per episode, both trees.
        let mut b = [0u64; 3];
        for tree in [true, false] {
            m.with_tree(tree, |d| {
                b[0] += d.stats.bytes_logged;
                b[1] += d.stats.bytes_flushed;
                b[2] += d.stats.bytes_compacted;
            });
        }
        println!(
            "WRITTEN after {label}: logged {:.0} B, flushed {:.0} B, compacted {:.0} B per episode (cumulative)",
            b[0] as f64 / n as f64 / if label == "durable" { 2.0 } else { 1.0 },
            b[1] as f64 / n as f64 / if label == "durable" { 2.0 } else { 1.0 },
            b[2] as f64 / n as f64 / if label == "durable" { 2.0 } else { 1.0 }
        );
        println!(
            "REMEMBER ({label} episode + 1 claim, durable claim)  n={n}  p50 {:8.1} us  p99 {:8.1} us  ({:.0}/s)",
            pct(&mut lat, 0.5),
            pct(&mut lat, 0.99),
            n as f64 / el
        );
    }
    // Group commit: concurrent durable writers share log syncs.
    let m = std::sync::Arc::new(m);
    for threads in [1usize, 8, 32] {
        let per = 2000 / threads;
        let s0 = m.durable_syncs();
        let t0 = Instant::now();
        let hs: Vec<_> = (0..threads)
            .map(|t| {
                let m = m.clone();
                std::thread::spawn(move || {
                    for i in 0..per {
                        let p = format!("Person{}", t * 1000 + i % 20);
                        let text = format!("{p} said they live in City{} (thread {t} note {i}).", i % 9);
                        m.remember(&Remember {
                            tenant: "bench".into(),
                            principal: format!("agent{t}"),
                            thread: format!("g{t}"),
                            step_id: format!("g{threads}-{t}-{i}"),
                            text,
                            at_ms: None,
                            entities: vec![p.clone()],
                            claims: vec![ClaimIn { entity: p, attr: "location".into(), value: format!("City{}", i % 9), valid_from: None, inferred: false }],
                            durability: Durability::Durable,
                            visibility: Visibility::Tenant,
                        })
                        .unwrap();
                    }
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        let el = t0.elapsed().as_secs_f64();
        let n = per * threads;
        println!(
            "REMEMBER durable, {threads:2} concurrent writers: {n} calls in {el:.2} s ({:.0}/s), {} log syncs ({:.1} calls per sync)",
            n as f64 / el,
            m.durable_syncs() - s0,
            n as f64 / (m.durable_syncs() - s0).max(1) as f64
        );
    }
    let mut lat = vec![];
    let mut toks = 0;
    for i in 0..500 {
        let q = Recall {
            tenant: "bench".into(),
            principal: "agent".into(),
            teams: vec![],
            thread: Some(format!("t{}", i % 50)),
            query: format!("where does {} live and what about {}", people[i % 10], topics[i % 8]),
            budget: 1000,
            min_ts: None,
            known_at: None,
            valid_at: None,
            already: vec![],
        };
        let s = Instant::now();
        let p = m.recall(&q).unwrap();
        lat.push(s.elapsed().as_secs_f64() * 1e6);
        toks += p.tokens;
    }
    println!(
        "RECALL (budget 1000 tokens, {} nodes)  n=500  p50 {:8.1} us  p99 {:8.1} us  mean pack {} tokens",
        m.len(),
        pct(&mut lat, 0.5),
        pct(&mut lat, 0.99),
        toks / 500
    );
    let _ = std::fs::remove_dir_all(&d);
}
