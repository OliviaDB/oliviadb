// SPDX-License-Identifier: Apache-2.0
//! Crash tests of the node's Raft log on the simulated file system.
//!
//! Each seed drives a log of up to eight groups with random batches (hard states, appends,
//! appends that replace a suffix, compactions, received snapshots, groups removed and
//! added) over small segments, so segments are begun and removed all the time. Faults:
//! failed appends and syncs, a power loss placed at any operation (in a write, while it
//! begins a segment, while it removes segments, during recovery), torn writes with garbage
//! in the kept part.
//!
//! The expected log is a model kept by the test from the rules the log follows (\[R\] Figure
//! 2, AppendEntries receiver rule 3: a new entry at an index replaces the stored one and all
//! that follow it; \[R\] 7 and Figure 13: compaction and a received snapshot discard the log
//! up to the snapshot), applied only to batches the log acknowledged. After every crash and
//! recovery each group's state and entries, read back from the files, must equal the model
//! exactly: an acknowledged entry lost, a replaced or compacted entry back, or another
//! group's entry would show. A batch whose write failed may be there or not, but whole.
//!
//! \[R\] D. Ongaro and J. Ousterhout, "In Search of an Understandable Consensus Algorithm
//! (Extended Version)", USENIX ATC 2014.

use oliviadb_core::Error;
use oliviadb_core::rng::Rng;
use oliviadb_core::sim::{Faults, SimVfs};
use oliviadb_raft::{Entry, HardState, Membership, SnapshotMeta};
use oliviadb_raftlog::{Batch, GroupId, Mutation, Op, Options, RaftLog};
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct G {
    hs: HardState,
    snap: SnapshotMeta,
    log: Vec<Entry>,
}

impl G {
    fn last(&self) -> u64 {
        self.snap.index + self.log.len() as u64
    }
    fn term_at(&self, i: u64) -> u64 {
        if i == self.snap.index { self.snap.term } else { self.log[(i - self.snap.index - 1) as usize].term }
    }
}

type Model = BTreeMap<GroupId, G>;

fn model_op(m: &mut Model, g: GroupId, op: &Op) {
    if let Op::Remove = op {
        m.remove(&g);
        return;
    }
    let x = m.entry(g).or_default();
    match op {
        Op::HardState(hs) => x.hs = *hs,
        Op::Snapshot(meta) => {
            x.snap = meta.clone();
            x.log.clear();
        }
        Op::Compact(meta) => {
            x.log.drain(..(meta.index - x.snap.index) as usize);
            x.snap = meta.clone();
        }
        Op::Entries(es) => {
            x.log.truncate((es[0].index - x.snap.index - 1) as usize);
            x.log.extend(es.iter().cloned());
        }
        Op::Remove => unreachable!(),
    }
}

fn model_batch(m: &mut Model, b: &Batch) {
    for (g, op) in b.ops() {
        model_op(m, *g, op);
    }
}

fn read_back(log: &RaftLog) -> Result<Model, String> {
    let mut m = Model::new();
    for g in log.groups().collect::<Vec<_>>() {
        let (hs, snap, es) = log.restore(g).map_err(|e| format!("reading group {g}: {e}"))?;
        m.insert(g, G { hs, snap, log: es });
    }
    Ok(m)
}

/// Where two models differ, in words.
fn diff(got: &Model, want: &Model) -> String {
    for (g, w) in want {
        let Some(x) = got.get(g) else { return format!("group {g} is gone") };
        if x.hs != w.hs {
            return format!("group {g}: hard state {:?}, acknowledged {:?}", x.hs, w.hs);
        }
        if x.snap != w.snap {
            return format!("group {g}: snapshot {:?}, acknowledged {:?}", x.snap, w.snap);
        }
        if x.last() < w.last() {
            return format!("group {g}: acknowledged entries {}..={} lost", x.last() + 1, w.last());
        }
        if x.last() > w.last() {
            return format!("group {g}: entries {}..={} back after they were replaced", w.last() + 1, x.last());
        }
        if let Some(k) = (0..w.log.len()).find(|&k| x.log[k] != w.log[k]) {
            return format!("group {g}: entry {} differs: {:?} instead of {:?}", w.log[k].index, x.log[k], w.log[k]);
        }
    }
    if let Some(g) = got.keys().find(|g| !want.contains_key(g)) {
        return format!("group {g} is there and should not be");
    }
    "no difference".into()
}

fn membership(rng: &mut Rng) -> Membership {
    let mut m = Membership::with_voters((1..=1 + rng.below(5)).collect::<Vec<_>>());
    if rng.chance(1, 3) {
        m.learners.insert(10 + rng.below(3));
    }
    m
}

/// A random valid batch against the acknowledged model.
fn gen_batch(rng: &mut Rng, m: &Model, next_group: &mut GroupId) -> Batch {
    let mut scratch = m.clone();
    let mut b = Batch::new();
    for _ in 0..1 + rng.below(6) {
        let g = if scratch.is_empty() || (scratch.len() < 8 && rng.chance(1, 12)) {
            *next_group += 1;
            *next_group
        } else {
            *scratch.keys().nth(rng.below(scratch.len() as u64) as usize).unwrap()
        };
        let x = scratch.get(&g).cloned().unwrap_or_default();
        let last = x.last();
        let r = rng.below(100);
        let op = if r < 15 {
            let vote = if rng.chance(1, 3) { None } else { Some(1 + rng.below(5)) };
            Op::HardState(HardState { term: x.hs.term + rng.below(2), vote })
        } else if r < 27 && last > x.snap.index {
            let i = x.snap.index + 1 + rng.below(last - x.snap.index);
            Op::Compact(SnapshotMeta { index: i, term: x.term_at(i), membership: membership(rng) })
        } else if r < 30 {
            let i = x.snap.index + 1 + rng.below(last - x.snap.index + 20);
            let term = x.term_at(last) + rng.below(3);
            Op::Snapshot(SnapshotMeta { index: i, term, membership: membership(rng) })
        } else if r < 32 && scratch.len() > 1 {
            Op::Remove
        } else {
            let start = if last > x.snap.index && rng.chance(1, 5) { x.snap.index + 1 + rng.below(last - x.snap.index) } else { last + 1 };
            let mut term = x.term_at(start - 1);
            let mut es = Vec::new();
            for k in 0..1 + rng.below(8) {
                if rng.chance(1, 4) {
                    term += 1;
                }
                let index = start + k;
                // The data name their group, index and term, so an entry of another group
                // or another write cannot pass for this one.
                let mut data = format!("g{g} i{index} t{term} s{} ", rng.next_u64()).into_bytes();
                let pad = rng.below(160) as usize;
                data.extend((0..pad).map(|_| rng.below(256) as u8));
                let conf = if rng.chance(1, 20) { Some(membership(rng)) } else { None };
                es.push(Entry { term, index, data, conf });
            }
            Op::Entries(es)
        };
        model_op(&mut scratch, g, &op);
        b.push(g, op);
    }
    b
}

struct Report {
    writes: u64,
    crashes: u64,
    removed: u64,
    torn: u64,
}

/// Opens the log after a crash or a failure, with faults (and sometimes a second power loss
/// during recovery) until an open succeeds.
fn reopen(vfs: &Arc<SimVfs>, rng: &mut Rng, opts: &Options, crashes: &mut u64, torn: &mut u64) -> Result<RaftLog, String> {
    for _ in 0..200 {
        if rng.chance(1, 4) {
            vfs.power_off_after(Some(rng.below(3)));
        }
        let r = RaftLog::open(vfs.clone(), "raft", opts.clone());
        vfs.power_off_after(None);
        match r {
            Ok(log) => {
                if log.stats().torn_bytes > 0 {
                    *torn += 1;
                }
                return Ok(log);
            }
            Err(Error::Io(_)) => {
                vfs.crash();
                *crashes += 1;
            }
            Err(e) => return Err(format!("recovery: {e}")),
        }
    }
    Err("recovery never succeeded".into())
}

fn run(seed: u64, mutation: Mutation, steps: usize) -> Result<Report, String> {
    let mut rng = Rng::new(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x5EED);
    let io = rng.chance(1, 2);
    let faults = Faults {
        write_error: if io { (1, 60) } else { (0, 1) },
        sync_error: if io { (1, 60) } else { (0, 1) },
        torn_tail: true,
        torn_garbage: (1, 3),
        ..Faults::NONE
    };
    let vfs = SimVfs::with_faults(rng.next_u64(), faults);
    let opts = Options { segment_bytes: [600, 2_000, 8_000][rng.below(3) as usize], mutation };
    let (mut crashes, mut torn) = (0, 0);
    let mut log = reopen(&vfs, &mut rng, &opts, &mut crashes, &mut torn)?;
    let mut acked = Model::new();
    let mut next_group = 0;
    let mut writes = 0;
    let mut removed = 0;
    for step in 0..steps {
        let r = rng.below(100);
        if r < 8 {
            // Power loss between writes, or a clean restart.
            removed += log.stats().segments_removed;
            drop(log);
            if r < 6 {
                vfs.crash();
                crashes += 1;
            }
            log = reopen(&vfs, &mut rng, &opts, &mut crashes, &mut torn)?;
            let got = read_back(&log)?;
            if got != acked {
                return Err(format!("step {step}: after a restart: {}", diff(&got, &acked)));
            }
            continue;
        }
        let b = gen_batch(&mut rng, &acked, &mut next_group);
        let mut pending = acked.clone();
        model_batch(&mut pending, &b);
        let cut = rng.chance(1, 8);
        if cut {
            vfs.power_off_after(Some(rng.below(5)));
        }
        let syncs = log.stats().syncs;
        let res = log.write(&b);
        if trace() {
            let ops: Vec<String> = b
                .ops()
                .iter()
                .map(|(g, op)| match op {
                    Op::Entries(es) => format!("g{g} entries {}..={} t{}", es[0].index, es.last().unwrap().index, es[0].term),
                    Op::Compact(m) => format!("g{g} compact {} t{}", m.index, m.term),
                    Op::Snapshot(m) => format!("g{g} snapshot {} t{}", m.index, m.term),
                    Op::HardState(h) => format!("g{g} hs {:?}", h),
                    Op::Remove => format!("g{g} remove"),
                })
                .collect();
            eprintln!("step {step} cut {cut} -> {:?} segs {:?}: {}", res.as_ref().err().map(|e| e.to_string()), log.segments(), ops.join(", "));
        }
        match &res {
            Ok(()) => {
                writes += 1;
                acked = pending.clone();
                if mutation == Mutation::None && log.stats().syncs != syncs + 1 {
                    return Err(format!("step {step}: a batch took {} syncs", log.stats().syncs - syncs));
                }
                if !cut {
                    let got = read_back(&log)?;
                    if got != acked {
                        return Err(format!("step {step}: after a write: {}", diff(&got, &acked)));
                    }
                }
            }
            Err(Error::Invalid(e)) => return Err(format!("step {step}: a valid batch was refused: {e}")),
            Err(_) => {}
        }
        if cut || res.is_err() {
            removed += log.stats().segments_removed;
            drop(log);
            if cut || rng.chance(1, 2) {
                vfs.crash();
                crashes += 1;
            } else {
                vfs.power_off_after(None);
            }
            log = reopen(&vfs, &mut rng, &opts, &mut crashes, &mut torn)?;
            if trace() {
                eprintln!("  reopened: segs {:?} torn {}", log.segments(), log.stats().torn_bytes);
            }
            let got = read_back(&log)?;
            if got == pending {
                acked = pending;
            } else if got != acked {
                let what = if res.is_ok() { "an acknowledged batch" } else { "a failed batch" };
                return Err(format!("step {step}: after a crash in {what}: {}", diff(&got, &acked)));
            }
        }
    }
    removed += log.stats().segments_removed;
    drop(log);
    vfs.crash();
    crashes += 1;
    let log = reopen(&vfs, &mut rng, &opts, &mut crashes, &mut torn)?;
    let got = read_back(&log)?;
    if got != acked {
        return Err(format!("at the end: {}", diff(&got, &acked)));
    }
    Ok(Report { writes, crashes, removed, torn })
}

fn trace() -> bool {
    std::env::var("RAFTLOG_TRACE").is_ok()
}

fn parse_seed(raw: Option<&str>) -> Result<u64, String> {
    match raw {
        None => Ok(0),
        Some(s) => s.parse().map_err(|e| format!("invalid RAFTLOG_SEED {s:?}: {e}")),
    }
}

/// Runs a single seed (for reproducing or tracing one failure with `RAFTLOG_TRACE=1`).
/// Reads `RAFTLOG_SEED` and defaults to `0` when unset so `cargo test -- --ignored` runs cleanly.
#[test]
#[ignore = "single-seed reproducer; set RAFTLOG_SEED (default 0) and optionally RAFTLOG_TRACE=1"]
fn one_seed() {
    let seed = parse_seed(std::env::var("RAFTLOG_SEED").ok().as_deref()).unwrap_or_else(|e| panic!("{e}"));
    if let Err(e) = run(seed, Mutation::None, 400) {
        panic!("seed {seed}: {e}");
    }
}

#[test]
fn one_seed_defaults_when_env_unset() {
    assert_eq!(parse_seed(None), Ok(0));
    assert_eq!(parse_seed(Some("42")), Ok(42));
    assert!(parse_seed(Some("not-a-number")).is_err());
    assert!(parse_seed(Some("")).is_err());
}

fn seeds() -> u64 {
    std::env::var("RAFTLOG_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(300)
}

#[test]
fn crash_sweep() {
    let (mut writes, mut crashes, mut removed, mut torn) = (0, 0, 0, 0);
    for seed in 0..seeds() {
        match run(seed, Mutation::None, 400) {
            Ok(r) => {
                writes += r.writes;
                crashes += r.crashes;
                removed += r.removed;
                torn += r.torn;
            }
            Err(e) => panic!("seed {seed}: {e}"),
        }
    }
    eprintln!("raftlog crash sweep: {} seeds, {writes} writes, {crashes} crashes, {removed} segments removed, {torn} torn tails cut", seeds());
    // The sweep must reach what it claims to test.
    assert!(removed > 1000 && torn > 50 && crashes > 1000, "too few removals ({removed}), torn tails ({torn}) or crashes ({crashes})");
}

/// Each deliberately broken variant is caught by some seed. (A recovery that skips the
/// checksum is caught by a directed scenario in `log.rs`: random runs rarely keep a whole
/// torn record with garbage in it.)
fn caught(m: Mutation) -> (u64, String) {
    for seed in 0..500 {
        if let Err(e) = run(seed, m, 400) {
            return (seed, e);
        }
    }
    panic!("mutation {m:?} survived 500 seeds");
}

#[test]
fn mutation_no_sync_loses_acknowledged_entries() {
    let (seed, e) = caught(Mutation::NoSync);
    eprintln!("NoSync caught by seed {seed}: {e}");
}

#[test]
fn mutation_keep_truncated_resurrects_entries() {
    let (seed, e) = caught(Mutation::KeepTruncated);
    eprintln!("KeepTruncated caught by seed {seed}: {e}");
}

#[test]
fn mutation_remove_live_segment_loses_entries() {
    let (seed, e) = caught(Mutation::RemoveLiveSegment);
    eprintln!("RemoveLiveSegment caught by seed {seed}: {e}");
}

#[test]
fn mutation_trust_recovered_loses_writes_after_a_failed_sync() {
    let (seed, e) = caught(Mutation::TrustRecovered);
    eprintln!("TrustRecovered caught by seed {seed}: {e}");
}

#[test]
fn mutation_no_tail_cut_loses_later_writes() {
    let (seed, e) = caught(Mutation::NoTailCut);
    eprintln!("NoTailCut caught by seed {seed}: {e}");
}
