// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! DL/I call latency on one node, in process (the affine local call: no network, no
//! shared-memory hop), EBCDIC runtime, a synthetic bank database on the local file
//! system. Every call is timed individually; p50, p99 and p99.9 are reported.
//!
//! `cargo bench -p oliviadb-dli --bench dli` (env `OLIVIADB_BENCH_CUSTOMERS`, default 50000:
//! 50000 customers, 3 accounts each, 10 transactions per account = 2.0 M segments).

use oliviadb_core::Options;
use oliviadb_core::rng::Rng;
use oliviadb_core::vfs::OsVfs;
use oliviadb_dli::ebcdic::Charset;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::time::Instant;

const DBD: &str = "         DBD   NAME=BANKDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=CUST,PARENT=0,BYTES=60
         FIELD NAME=(CUSTNO,SEQ,U),BYTES=10,START=1,TYPE=C
         FIELD NAME=CNAME,BYTES=30,START=11,TYPE=C
         FIELD NAME=BRANCH,BYTES=4,START=41,TYPE=C
         SEGM  NAME=ACCT,PARENT=CUST,BYTES=40
         FIELD NAME=(ACCTNO,SEQ,U),BYTES=12,START=1,TYPE=C
         FIELD NAME=BAL,BYTES=8,START=13,TYPE=P
         SEGM  NAME=TXN,PARENT=ACCT,BYTES=48
         FIELD NAME=(TXNID,SEQ,U),BYTES=8,START=1,TYPE=C
         FIELD NAME=AMT,BYTES=6,START=9,TYPE=P
";

fn psb(name: &str, procopt: &str) -> String {
    format!(
        "         PCB   TYPE=DB,DBDNAME=BANKDB,PROCOPT={procopt},KEYLEN=30\n         SENSEG NAME=CUST,PARENT=0\n         SENSEG NAME=ACCT,PARENT=CUST\n         SENSEG NAME=TXN,PARENT=ACCT\n         PSBGEN LANG=COBOL,PSBNAME={name},CMPAT=YES\n"
    )
}

struct P {
    prog: Program,
    pcb: Vec<u8>,
    io: Vec<u8>,
    f: [Vec<u8>; 6],
}

const GU: usize = 0;
const GN: usize = 1;
const GNP: usize = 2;
const ISRT: usize = 3;
const GHU: usize = 4;
const REPL: usize = 5;

impl P {
    fn new(sys: &mut System, psb: &str) -> P {
        let prog = sys.schedule(psb, Runtime::EBCDIC).unwrap();
        let mut pcb = vec![0u8; prog.mask_len(PcbRef::Db(0))];
        prog.init_mask(PcbRef::Db(0), &mut pcb);
        let e = |s: &str| Charset::Ebcdic.encode(s.as_bytes());
        P { prog, pcb, io: vec![0x40; 256], f: [e("GU  "), e("GN  "), e("GNP "), e("ISRT"), e("GHU "), e("REPL")] }
    }

    #[inline]
    fn call(&mut self, sys: &mut System, f: usize, ssas: &[&[u8]]) -> Status {
        self.prog.call(sys, &self.f[f], PcbRef::Db(0), &mut self.pcb, &mut self.io, ssas)
    }
}

fn e(s: &str) -> Vec<u8> {
    Charset::Ebcdic.encode(s.as_bytes())
}

struct Lat(Vec<u32>);

impl Lat {
    fn report(&mut self, what: &str) {
        self.0.sort_unstable();
        let n = self.0.len();
        let p = |q: f64| self.0[((n as f64 * q) as usize).min(n - 1)] as f64 / 1000.0;
        let mean = self.0.iter().map(|&x| x as f64).sum::<f64>() / n as f64 / 1000.0;
        println!("{what:44} n={n:>8}  p50 {:7.2} us  p99 {:7.2} us  p99.9 {:7.2} us  mean {:6.2} us", p(0.50), p(0.99), p(0.999), mean);
    }
}

fn main() {
    let ncust: u64 = std::env::var("OLIVIADB_BENCH_CUSTOMERS").ok().and_then(|v| v.parse().ok()).unwrap_or(50_000);
    let dir = std::env::temp_dir().join(format!("oliviadb-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let opts = Options { sync: false, ..Options::default() };
    let mut sys = System::open(OsVfs::arc(), dir.to_str().unwrap(), opts.clone()).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys.define_psb(&psb("LOADPSB", "L")).unwrap();
    sys.define_psb(&psb("READPSB", "A")).unwrap();

    // Load in hierarchic sequence.
    let t0 = Instant::now();
    let mut p = P::new(&mut sys, "LOADPSB");
    let (sc, sa, st) = (e("CUST     "), e("ACCT     "), e("TXN      "));
    let mut lat = Lat(Vec::with_capacity((ncust * 34) as usize));
    let mut nseg = 0u64;
    for c in 0..ncust {
        let rec = e(&format!("{:010}{:<30}{:<4}{:16}", c * 7, format!("CUSTOMER {c}"), "B001", ""));
        p.io[..60].copy_from_slice(&rec);
        let t = Instant::now();
        assert_eq!(p.call(&mut sys, ISRT, &[&sc]), Status::OK);
        lat.0.push(t.elapsed().as_nanos() as u32);
        for a in 0..3 {
            let mut rec = e(&format!("{:012}", a));
            rec.extend_from_slice(&[0, 0, 0, 0, 0, 0x12, 0x34, 0x5C]);
            rec.extend_from_slice(&e(&format!("{:20}", "")));
            p.io[..40].copy_from_slice(&rec);
            let t = Instant::now();
            assert_eq!(p.call(&mut sys, ISRT, &[&sa]), Status::OK);
            lat.0.push(t.elapsed().as_nanos() as u32);
            for x in 0..10 {
                let mut rec = e(&format!("{:08}", x));
                rec.extend_from_slice(&[0, 0, 0, 0x10, 0x00, 0x0C]);
                rec.extend_from_slice(&e(&format!("{:34}", "")));
                p.io[..48].copy_from_slice(&rec);
                let t = Instant::now();
                assert_eq!(p.call(&mut sys, ISRT, &[&st]), Status::OK);
                lat.0.push(t.elapsed().as_nanos() as u32);
            }
            nseg += 11;
        }
        nseg += 1;
    }
    p.prog.terminate(&mut sys).unwrap();
    sys.db.flush().unwrap();
    let load_s = t0.elapsed().as_secs_f64();
    println!("database: {ncust} customers, {nseg} segments, loaded in {load_s:.2} s ({:.0} segments/s)", nseg as f64 / load_s);
    lat.report("ISRT, load mode (PROCOPT=L)");
    println!("tables per level: {:?}", sys.db.level_counts());

    let mut p = P::new(&mut sys, "READPSB");
    // Warm the block cache with one sequential pass, then time a full GN pass.
    while p.call(&mut sys, GN, &[]) != Status::GB {}
    let mut lat = Lat(Vec::with_capacity(nseg as usize));
    loop {
        let t = Instant::now();
        let st = p.call(&mut sys, GN, &[]);
        lat.0.push(t.elapsed().as_nanos() as u32);
        if st == Status::GB {
            break;
        }
    }
    lat.report("GN unqualified, whole database (hot)");

    // GNP through each record of a random sample.
    let mut r = Rng::new(42);
    let mut lat = Lat(vec![]);
    for _ in 0..20_000 {
        let c = r.below(ncust) * 7;
        let q = e(&format!("CUST    (CUSTNO  = {c:010})"));
        assert_eq!(p.call(&mut sys, GU, &[&q]), Status::OK);
        loop {
            let t = Instant::now();
            let st = p.call(&mut sys, GNP, &[]);
            lat.0.push(t.elapsed().as_nanos() as u32);
            if st == Status::GE {
                break;
            }
        }
    }
    lat.report("GNP unqualified within a record (hot)");

    // Profiling aid: OLIVIADB_BENCH_GU3_LOOP=n repeats the three-level GU n times first.
    if let Some(n) = std::env::var("OLIVIADB_BENCH_GU3_LOOP").ok().and_then(|v| v.parse::<u64>().ok()) {
        for _ in 0..n {
            let c = r.below(ncust) * 7;
            let q1 = e(&format!("CUST    (CUSTNO  = {c:010})"));
            let q2 = e(&format!("ACCT    (ACCTNO  = {:012})", r.below(3)));
            let q3 = e(&format!("TXN     (TXNID   = {:08})", r.below(10)));
            p.call(&mut sys, GU, &[&q1, &q2, &q3]);
        }
    }
    // GU by root key with three qualified levels, random records.
    let mut lat = Lat(vec![]);
    let mut lat1 = Lat(vec![]);
    let mut misses = Lat(vec![]);
    for i in 0..200_000u64 {
        let c = r.below(ncust) * 7;
        let a = r.below(3);
        let x = r.below(10);
        let q1 = e(&format!("CUST    (CUSTNO  = {c:010})"));
        let q2 = e(&format!("ACCT    (ACCTNO  = {a:012})"));
        let q3 = e(&format!("TXN     (TXNID   = {x:08})"));
        let t = Instant::now();
        let st = p.call(&mut sys, GU, &[&q1, &q2, &q3]);
        lat.0.push(t.elapsed().as_nanos() as u32);
        assert_eq!(st, Status::OK);
        if i % 2 == 0 {
            let t = Instant::now();
            assert_eq!(p.call(&mut sys, GU, &[&q1]), Status::OK);
            lat1.0.push(t.elapsed().as_nanos() as u32);
        } else {
            let q = e(&format!("CUST    (CUSTNO  = {:010})", c + 1));
            let t = Instant::now();
            assert_eq!(p.call(&mut sys, GU, &[&q]), Status::GE);
            misses.0.push(t.elapsed().as_nanos() as u32);
        }
    }
    lat.report("GU, 3 qualified levels, random record (hot)");
    let (h, m) = sys.db.cache_stats();
    println!("block cache so far: {h} hits, {m} misses; node cache {:.1} MiB", sys.db.node().cache_used() as f64 / 1048576.0);
    lat1.report("GU, root key, random record (hot)");
    misses.report("GU, root key not found (GE)");

    // GHU + REPL on random transactions, committed at the end.
    let mut lat = Lat(vec![]);
    for _ in 0..50_000 {
        let c = r.below(ncust) * 7;
        let q1 = e(&format!("CUST    (CUSTNO  = {c:010})"));
        let q2 = e(&format!("ACCT    (ACCTNO  = {:012})", r.below(3)));
        assert_eq!(p.call(&mut sys, GHU, &[&q1, &q2]), Status::OK);
        p.io[13] = 0x99;
        let t = Instant::now();
        assert_eq!(p.call(&mut sys, REPL, &[]), Status::OK);
        lat.0.push(t.elapsed().as_nanos() as u32);
    }
    lat.report("REPL after GHU (unit of work buffer)");
    let t = Instant::now();
    p.prog.terminate(&mut sys).unwrap();
    println!("commit of 50000 replaced segments: {:.2} ms (sync off)", t.elapsed().as_secs_f64() * 1000.0);

    // Cold: reopen (empty block cache), random root GUs.
    drop(sys);
    let mut sys = System::open(OsVfs::arc(), dir.to_str().unwrap(), opts).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys.define_psb(&psb("READPSB", "A")).unwrap();
    let mut p = P::new(&mut sys, "READPSB");
    let mut lat = Lat(vec![]);
    for _ in 0..20_000 {
        let q = e(&format!("CUST    (CUSTNO  = {:010})", r.below(ncust) * 7));
        let t = Instant::now();
        assert_eq!(p.call(&mut sys, GU, &[&q]), Status::OK);
        lat.0.push(t.elapsed().as_nanos() as u32);
    }
    lat.report("GU, root key, after reopen (OS page cache warm)");
    let (h, m) = sys.db.cache_stats();
    println!("block cache: {h} hits, {m} misses");
    p.prog.abort();
    drop(sys);
    let _ = std::fs::remove_dir_all(&dir);
}
