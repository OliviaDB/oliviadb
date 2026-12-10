// SPDX-License-Identifier: Apache-2.0
//! The closed-loop tools at a scale where a scan of the tenant would show: 20 000 episodes in
//! 100 threads, results exact and calls fast. The bounds are loose (a hundred times what the
//! measurements in docs/agent-memory-internals.md show) so that a slow CI machine passes and a
//! call that reads the tenant or the whole thread does not. The 100 000 and 1 000 000 episode
//! measurements are `examples/closed_loop_latency.rs`.

use oliviadb_memory::*;
use std::collections::HashMap;
use std::time::Instant;

const N: u64 = 20_000;
const T0: u64 = 1_700_000_000_000;

#[test]
fn search_and_windows_cost_what_they_return() {
    let d = std::env::temp_dir().join(format!("oliviadb-loop-scale-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let m = Memory::open(Config::new(&d, oliviadb_testkit::key("master-loop"))).unwrap();
    let ids = std::sync::Mutex::new(vec![0u64; N as usize]);
    std::thread::scope(|s| {
        for k in 0..16u64 {
            let (m, ids) = (&m, &ids);
            s.spawn(move || {
                for n in (k..N).step_by(16) {
                    let r = m
                        .remember(&Remember {
                            tenant: "t".into(),
                            principal: "p".into(),
                            thread: format!("th{}", n % 100),
                            step_id: format!("s{n}"),
                            text: format!("episode {n} about refund and invoice, unique marker zq{n}"),
                            at_ms: Some(T0 + n * 1000),
                            entities: vec![],
                            claims: vec![],
                            durability: Durability::Durable,
                            visibility: Visibility::Private,
                        })
                        .unwrap();
                    ids.lock().unwrap()[n as usize] = r.episode;
                }
            });
        }
    });
    let ids = ids.into_inner().unwrap();
    let v = Viewer { tenant: "t".into(), principal: "p".into(), teams: vec![] };
    let (pol, user) = (Policy::allow_all(), HashMap::new());
    let (mut search, mut around, mut page) = (vec![], vec![], vec![]);
    for i in 0..200u64 {
        let n = (i * 97) % N;
        let t = Instant::now();
        let h = m.search_as(&v, &Search { query: format!("zq{n}"), ..Default::default() }, &pol, &user).unwrap();
        search.push(t.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(h.iter().map(|x| x.id).collect::<Vec<_>>(), vec![ids[n as usize]]);
        let thread = format!("th{}", n % 100);
        let t = Instant::now();
        let w = m
            .read_as(
                &v,
                &ReadWindow { thread: thread.clone(), around: Some(ids[n as usize]), before: Some(5), after: Some(5), ..Default::default() },
                &pol,
                &user,
            )
            .unwrap();
        around.push(t.elapsed().as_secs_f64() * 1000.0);
        // The thread holds every hundredth episode: 5 before and 5 after, at most.
        let want: Vec<u64> = (0..=10u64).map(|k| n as i64 + (k as i64 - 5) * 100).filter(|x| (0..N as i64).contains(x)).map(|x| ids[x as usize]).collect();
        assert_eq!(w.episodes.iter().map(|e| e.id).collect::<Vec<_>>(), want);
        let t = Instant::now();
        let p = m.read_as(&v, &ReadWindow { thread, since: Some(T0 + n * 1000), limit: Some(20), ..Default::default() }, &pol, &user).unwrap();
        page.push(t.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(p.episodes[0].id, ids[n as usize]);
    }
    for (name, mut l) in [("search", search), ("around", around), ("page", page)] {
        l.sort_by(|a, b| a.total_cmp(b));
        let p99 = l[l.len() * 99 / 100];
        assert!(p99 < 250.0, "{name}: p99 {p99:.1} ms");
    }
    drop(m);
    let _ = std::fs::remove_dir_all(&d);
}
