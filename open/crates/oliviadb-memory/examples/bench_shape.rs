// SPDX-License-Identifier: Apache-2.0
//! In-process probe in the network benchmark's shape (bench/run.sh `recall` and `remember`):
//! 20 000 episodes of 12 words from the benchmark's 24-word vocabulary about 5 000 people,
//! each with one fact, then RECALL of two words (budget 500) and REMEMBER from N threads
//! (default 16) for S seconds each. Prints calls per second, p50/p99 and CPU per call (every
//! thread of the process). `cargo run --release -p oliviadb-memory --example bench_shape
//! [threads] [seconds]`. Run it with the store on the same kind of disk as the server's.

use oliviadb_memory::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

/// The benchmark's episode n: entity, text, topic.
fn episode(n: u64) -> (String, String, String) {
    let mut r = Rng(n.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let ent = format!("P{:05}", n % 5000);
    let words: Vec<&str> = (0..12).map(|_| WORDS[r.below(WORDS.len() as u64) as usize]).collect();
    (ent.clone(), format!("{ent} asked about {}.", words.join(" ")), WORDS[r.below(WORDS.len() as u64) as usize].to_string())
}

fn remember(m: &Memory, n: u64) {
    let (ent, text, topic) = episode(n);
    m.remember(&Remember {
        tenant: "bench".into(),
        principal: "bench".into(),
        thread: format!("t{}", n % 100),
        step_id: format!("s{n}"),
        text,
        at_ms: None,
        entities: vec![ent.clone()],
        claims: vec![ClaimIn { entity: ent, attr: "topic".into(), value: topic, valid_from: None, inferred: false }],
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    })
    .unwrap();
}

/// Run `f` from `threads` threads for `secs` seconds: (calls, sorted latencies in us, CPU us per call).
fn run(threads: usize, secs: f64, f: impl Fn(u64) + Sync) -> (u64, Vec<f64>, f64) {
    let stop = AtomicBool::new(false);
    let next = AtomicU64::new(1_000_000);
    let lats = std::sync::Mutex::new(vec![]);
    let c0 = cpu();
    let t0 = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                let mut mine = vec![];
                while !stop.load(Ordering::Relaxed) {
                    let n = next.fetch_add(1, Ordering::Relaxed);
                    let t = Instant::now();
                    f(n);
                    mine.push(t.elapsed().as_secs_f64() * 1e6);
                }
                lats.lock().unwrap().extend(mine);
            });
        }
        while t0.elapsed().as_secs_f64() < secs {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        stop.store(true, Ordering::Relaxed);
    });
    let mut l = lats.into_inner().unwrap();
    l.sort_by(|a, b| a.total_cmp(b));
    let n = l.len() as u64;
    (n, l, (cpu() - c0) * 1e6 / n.max(1) as f64)
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let threads: usize = a.get(1).and_then(|x| x.parse().ok()).unwrap_or(16);
    let secs: f64 = a.get(2).and_then(|x| x.parse().ok()).unwrap_or(20.0);
    let d = std::env::temp_dir().join(format!("probe-shape-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut c = Config::new(&d, oliviadb_testkit::key("master-1"));
    c.cache_bytes = Some(512 << 20);
    let m = Arc::new(Memory::open(c).unwrap());
    let t0 = Instant::now();
    std::thread::scope(|s| {
        for k in 0..16u64 {
            let m = &m;
            s.spawn(move || {
                for n in (k..20_000).step_by(16) {
                    remember(m, n);
                }
            });
        }
    });
    println!("load: 20000 episodes in {:.1} s", t0.elapsed().as_secs_f64());
    let report = |name: &str, (n, l, cpu): (u64, Vec<f64>, f64)| {
        println!(
            "{name}: {threads} threads {:.0}/s p50 {:.2} ms p99 {:.2} ms cpu {:.0} us/call",
            n as f64 / secs,
            l[l.len() / 2] / 1000.0,
            l[l.len() * 99 / 100] / 1000.0,
            cpu
        );
    };
    report(
        "recall",
        run(threads, secs, |n| {
            let mut r = Rng(n | 1);
            let q = format!("{} {}", WORDS[r.below(24) as usize], WORDS[r.below(24) as usize]);
            m.recall(&Recall {
                tenant: "bench".into(),
                principal: "bench".into(),
                teams: vec![],
                thread: None,
                query: q,
                budget: 500,
                min_ts: None,
                known_at: None,
                valid_at: None,
                already: vec![],
                alternatives: false,
            })
            .unwrap();
        }),
    );
    let st = |m: &Memory| {
        let mut v = vec![];
        for t in [true, false] {
            m.with_tree(t, |d| v.push((d.stats.stalls, d.stats.stall_micros / 1000, d.stats.compactions, d.stats.bytes_compacted >> 20)));
        }
        v
    };
    let before = st(&m);
    report("remember", run(threads, secs, |n| remember(&m, n)));
    println!("trees (stalls, stall ms, compactions, MiB compacted) before/after remember: {before:?} {:?}", st(&m));
    let c0 = Memory::index_list_copies();
    let mixed = run(threads, secs, |n| {
        if n % 2 == 0 {
            let mut r = Rng(n | 1);
            let q = format!("{} {}", WORDS[r.below(24) as usize], WORDS[r.below(24) as usize]);
            m.recall(&Recall {
                tenant: "bench".into(),
                principal: "bench".into(),
                teams: vec![],
                thread: None,
                query: q,
                budget: 500,
                min_ts: None,
                known_at: None,
                valid_at: None,
                already: vec![],
                alternatives: false,
            })
            .unwrap();
        } else {
            remember(&m, n);
        }
    });
    report("mixed recall+remember", mixed);
    println!("posting lists copied by writes while read: {}", Memory::index_list_copies() - c0);
    let _ = std::fs::remove_dir_all(&d);
}
