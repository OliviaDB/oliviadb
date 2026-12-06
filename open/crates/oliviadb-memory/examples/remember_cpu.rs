// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! In-process probe: REMEMBER (each call syncs the log once, as a durable write does) and
//! RECALL latency and CPU per call (every thread of the process: background flushes and
//! compactions included), on 20 000 episodes. `cargo run --release -p oliviadb-memory
//! --example remember_cpu`.
use oliviadb_core::clock::SystemClock;
use oliviadb_core::vfs::OsVfs;
use oliviadb_core::{Db, Options};
use oliviadb_memory::*;
use std::sync::Arc;
use std::time::Instant;
/// CPU seconds of the process (user and system): getrusage(2) with RUSAGE_SELF (0).
#[cfg(unix)]
fn cpu() -> f64 {
    #[repr(C)]
    struct Timeval {
        sec: i64,
        #[cfg(target_os = "macos")]
        usec: i32,
        #[cfg(not(target_os = "macos"))]
        usec: i64,
    }
    #[repr(C)]
    struct Rusage {
        utime: Timeval,
        stime: Timeval,
        rest: [i64; 14],
    }
    unsafe extern "C" {
        fn getrusage(who: i32, u: *mut Rusage) -> i32;
    }
    let mut u: Rusage = unsafe { std::mem::zeroed() };
    unsafe { getrusage(0, &mut u) };
    let t = |v: &Timeval| v.sec as f64 + v.usec as f64 * 1e-6;
    t(&u.utime) + t(&u.stime)
}

/// CPU seconds of the process (user and kernel): GetProcessTimes, whose FILETIMEs count
/// 100-nanosecond units.
#[cfg(windows)]
fn cpu() -> f64 {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn GetProcessTimes(p: *mut std::ffi::c_void, creation: *mut u64, exit: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
    }
    let (mut c, mut e, mut k, mut u) = (0u64, 0u64, 0u64, 0u64);
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) };
    (k + u) as f64 * 1e-7
}

fn main() {
    let n = 20000;
    let d = std::env::temp_dir().join(format!("probe-rem-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let opts = Options { sync: false, ..Options::default() };
    let open = |t: &str| Db::open(OsVfs::arc(), d.join(t).to_str().unwrap(), opts.clone(), Arc::new(SystemClock)).unwrap();
    let m = Memory::open_with_trees(Config::new(&d, oliviadb_testkit::key("master-1")), open("durable"), open("session")).unwrap();
    let people = ["Alice", "Bob", "Carol", "Dave", "Erin", "Frank", "Grace", "Heidi", "Ivan", "Judy"];
    let cities = ["Paris", "Lyon", "Oslo", "Bergen", "Rome", "Milan", "Porto", "Lisbon"];
    let topics = ["hiking", "chess", "painting", "the new job", "a trip", "a concert", "the garden", "a book"];
    let mut lat = vec![];
    let c0 = cpu();
    let t0 = Instant::now();
    for i in 0..n {
        let p = people[i % 10];
        let c = cities[(i / 7) % 8];
        let r = Remember {
            tenant: "bench".into(),
            principal: "agent".into(),
            thread: format!("t{}", i % 50),
            step_id: format!("s{i}"),
            text: format!("{p} talked about {} and said they live in {c} now (note {i}).", topics[i % 8]),
            at_ms: None,
            entities: vec![p.into()],
            claims: vec![ClaimIn { entity: p.into(), attr: "location".into(), value: c.into(), valid_from: None, inferred: false }],
            durability: Durability::Durable,
            visibility: Visibility::Tenant,
        };
        let s = Instant::now();
        m.remember(&r).unwrap();
        lat.push(s.elapsed().as_secs_f64() * 1e6);
    }
    let cpu_us = (cpu() - c0) * 1e6 / n as f64;
    lat.sort_by(|a, b| a.total_cmp(b));
    println!(
        "remember: cpu {cpu_us:.1} us/op (all threads), p50 {:.1} us p99 {:.1} us, wall {:.2} s",
        lat[n / 2],
        lat[n * 99 / 100],
        t0.elapsed().as_secs_f64()
    );
    for pass in 0..2 {
        let mut lat = vec![];
        let c0 = cpu();
        for i in 0..1000 {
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
            m.recall(&q).unwrap();
            lat.push(s.elapsed().as_secs_f64() * 1e6);
        }
        let cpu_us = (cpu() - c0) * 1e6 / 1000.0;
        lat.sort_by(|a, b| a.total_cmp(b));
        println!("recall pass {pass}: cpu {cpu_us:.1} us/op, p50 {:.1} us p99 {:.1} us", lat[500], lat[990]);
    }
    let _ = std::fs::remove_dir_all(&d);
}
