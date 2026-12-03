// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The cost of reaching the DL/I server: the same call (GU of a root by key, random keys
//! over 20 000 roots, all in the cache) in process, over TCP, and through the local call
//! path's shared-memory slot (wake and poll). Every call is timed individually; p50, p99
//! and p99.9 are reported, in microseconds.
//!
//! `cargo bench -p oliviadb-ops --bench call_paths` (env `OLIVIADB_BENCH_CALLS`, default 100000
//! per path).

use oliviadb_core::rng::Rng;
use oliviadb_dli::{PcbRef, Runtime};
use oliviadb_ops::client::{Client, LocalMode};
use oliviadb_ops::server;
use std::time::Instant;

const DBD: &str = "         DBD   NAME=BENCHDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ROOT,PARENT=0,BYTES=60
         FIELD NAME=(RK,SEQ,U),BYTES=8,START=1
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=BENCHDB,PROCOPT=A,KEYLEN=8
         SENSEG NAME=ROOT,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=BENCHPSB,CMPAT=YES
";
const ROOTS: u64 = 20_000;

fn key(i: u64) -> String {
    format!("K{i:07}")
}

fn ssa(i: u64) -> Vec<u8> {
    format!("ROOT    (RK      = {})", key(i)).into_bytes()
}

fn report(name: &str, mut t: Vec<f64>) {
    t.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let q = |p: f64| t[((t.len() as f64 * p) as usize).min(t.len() - 1)];
    println!("{name:<24} p50 {:>7.2} µs   p99 {:>7.2} µs   p99.9 {:>7.2} µs", q(0.5), q(0.99), q(0.999));
}

fn timed(n: usize, rng: &mut Rng, mut call: impl FnMut(u64)) -> Vec<f64> {
    for _ in 0..n / 20 {
        call(rng.below(ROOTS));
    }
    let mut t = Vec::with_capacity(n);
    for _ in 0..n {
        let k = rng.below(ROOTS);
        let t0 = Instant::now();
        call(k);
        t.push(t0.elapsed().as_nanos() as f64 / 1000.0);
    }
    t
}

fn main() {
    let n: usize = std::env::var("OLIVIADB_BENCH_CALLS").ok().and_then(|v| v.parse().ok()).unwrap_or(100_000);
    let root = std::env::temp_dir().join(format!("olv-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let lib = root.join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("benchdb.dbd"), DBD).unwrap();
    std::fs::write(lib.join("benchpsb.psb"), PSB).unwrap();
    let sock = root.join("s");
    let mut cfg = server::Config::new(root.join("store"));
    cfg.libs = vec![lib];
    cfg.runtime = Runtime::ASCII_BE;
    cfg.local = Some(sock.clone());
    let srv = server::start(&cfg).unwrap();
    let addr = srv.addr.to_string();
    let mut c = Client::connect(&addr).unwrap();
    c.schedule("BENCHPSB").unwrap();
    for i in 0..ROOTS {
        let mut d = key(i).into_bytes();
        d.resize(60, b'.');
        assert_eq!(c.call("ISRT", 1, &d, &[b"ROOT     "]).unwrap().status, "  ");
        if i % 1000 == 999 {
            c.sync().unwrap();
        }
    }
    c.term().unwrap();
    let mut rng = Rng::new(7);

    // In process: the server's own system, no hop.
    let mut prog = srv.with_system(|sys| sys.schedule("BENCHPSB", Runtime::ASCII_BE).unwrap());
    let mut mask = vec![0u8; prog.mask_len(PcbRef::Db(0))];
    prog.init_mask(PcbRef::Db(0), &mut mask);
    let mut io = vec![0u8; 60];
    let t = timed(n, &mut rng, |k| {
        let s = ssa(k);
        let st = srv.with_system(|sys| prog.call(sys, b"GU  ", PcbRef::Db(0), &mut mask, &mut io, &[&s]));
        assert_eq!(st.as_str(), "  ");
    });
    report("in process", t);
    srv.with_system(|sys| prog.terminate(sys).unwrap());

    for (name, mode) in [("TCP (loopback)", None), ("local, wake", Some(LocalMode::Wake)), ("local, poll", Some(LocalMode::Poll))] {
        let mut c = match mode {
            None => Client::connect(&addr).unwrap(),
            Some(m) => Client::connect_local(&sock, m).unwrap(),
        };
        c.schedule("BENCHPSB").unwrap();
        let io = [0u8; 60];
        let t = timed(n, &mut rng, |k| {
            let r = c.call("GU", 1, &io, &[&ssa(k)]).unwrap();
            assert_eq!(r.status, "  ");
        });
        report(name, t);
        c.term().unwrap();
    }
    let _ = std::fs::remove_dir_all(&root);
}
