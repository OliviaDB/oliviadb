// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The deterministic simulator for the storage engine.
//!
//! A seed fixes everything: the workload (puts, deletes, batches, flushes, watermark
//! moves, snapshot reads, full scans), the storage faults (write and sync errors, read
//! corruption of tables, crashes with torn tails) and the simulated clock. After every
//! step the engine is checked against a plain in-memory model of what must be visible:
//!
//! * every acknowledged commit survives every crash;
//! * a commit that failed (I/O error) is all-or-nothing after the next crash;
//! * after a write failure the engine refuses further writes until reopened;
//! * reads at a past timestamp (above the GC watermark) see exactly that version;
//! * corruption is reported as an error, never returned as data.
//!
//! A failing seed replays exactly: `oliviadb-sim --seed N`.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::rng::Rng;
use oliviadb_core::sim::{Faults, SimVfs};
use oliviadb_core::vfs::Vfs;
use oliviadb_core::{Db, Error, Node, Options};
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Debug, Clone, Copy)]
pub struct Config {
    pub steps: usize,
    pub keys: u64,
    /// Inject storage faults (errors, read corruption, torn tails).
    pub faults: bool,
}

impl Default for Config {
    fn default() -> Config {
        Config { steps: 2000, keys: 300, faults: true }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Report {
    pub commits: u64,
    pub failed_commits: u64,
    pub crashes: u64,
    pub flushes: u64,
    pub compactions: u64,
    pub snapshot_reads: u64,
    pub scans: u64,
    pub corruption_detected: u64,
}

/// A write batch: keys and values (`None`: delete).
type Batch = Vec<(Vec<u8>, Option<Vec<u8>>)>;

/// History of one key: (version, value or tombstone), oldest first.
type History = BTreeMap<Vec<u8>, Vec<(u64, Option<Vec<u8>>)>>;

fn visible(h: &History, key: &[u8], ts: u64) -> Option<Vec<u8>> {
    h.get(key)?.iter().rev().find(|(t, _)| *t <= ts).and_then(|(_, v)| v.clone())
}

fn key_of(r: &mut Rng, keys: u64) -> Vec<u8> {
    // Hierarchy-like keys of varying length with shared prefixes.
    let k = r.below(keys);
    let mut v = format!("r{:04}", k / 10).into_bytes();
    if !k.is_multiple_of(10) {
        v.extend_from_slice(format!("/c{}", k % 10).as_bytes());
    }
    v
}

fn faults_for(on: bool) -> Faults {
    if !on {
        return Faults::NONE;
    }
    Faults { write_error: (1, 400), sync_error: (1, 400), read_corrupt: (1, 300), read_corrupt_prefix: "t-", torn_tail: true, torn_garbage: (1, 3) }
}

/// Retry a read that hit injected (transient) corruption; any other error fails the run.
fn retry<T>(mut f: impl FnMut() -> oliviadb_core::Result<T>, rep: &mut Report) -> Result<T, String> {
    for _ in 0..50 {
        match f() {
            Ok(v) => return Ok(v),
            Err(Error::Corruption(_)) => rep.corruption_detected += 1,
            Err(e) => return Err(format!("read failed: {e}")),
        }
    }
    Err("read kept failing".into())
}

/// One tree of the simulated node and the model of what it must show.
struct Tree {
    name: &'static str,
    db: Db,
    hist: History,
    /// A commit whose outcome is unknown (it failed with an I/O error).
    maybe: Option<Batch>,
    acked_ts: Vec<u64>,
}

/// Run one seed. `Err` describes the first violated invariant. Two trees share one
/// node (block cache, open files, memtable budget), as ranges do, each checked against
/// its own model.
pub fn run(seed: u64, cfg: Config) -> Result<Report, String> {
    let mut rng = Rng::new(seed);
    let vfs = SimVfs::with_faults(rng.next_u64(), faults_for(cfg.faults));
    let dynvfs: Arc<dyn Vfs> = vfs.clone();
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let mut rep = Report::default();
    let open_tree = |name: &str, node: &Arc<Node>, rep: &mut Report| -> Result<Db, String> {
        let opts = Options { sync: true, node: Some(node.clone()), ..Options::tiny() };
        // Opening reads files: transient read corruption may hit it; retry.
        for _ in 0..50 {
            match Db::open(dynvfs.clone(), name, opts.clone(), clock.clone()) {
                Ok(db) => return Ok(db),
                Err(Error::Corruption(_)) => rep.corruption_detected += 1,
                Err(Error::Io(_)) if cfg.faults => {}
                Err(e) => return Err(format!("open failed: {e}")),
            }
        }
        Err("open kept failing".into())
    };
    // A small node: few open files and a tight memtable budget, so that eviction and
    // early flushes happen.
    let new_node = || Node::new(64 << 10, 3, 24 << 10);
    let mut node = new_node();
    let mut trees: Vec<Tree> = vec![];
    for name in ["db", "db2"] {
        trees.push(Tree { name, db: open_tree(name, &node, &mut rep)?, hist: BTreeMap::new(), maybe: None, acked_ts: vec![] });
    }
    for step in 0..cfg.steps {
        clock.advance(rng.below(3));
        let action = rng.below(100);
        let t = rng.below(trees.len() as u64) as usize;
        let fail = |what: &str| format!("seed {seed} step {step} tree {t}: {what}");
        if action < 55 {
            // A batch of writes.
            let n = 1 + rng.below(12) as usize;
            let mut ops: BTreeMap<Vec<u8>, Option<Vec<u8>>> = BTreeMap::new();
            for _ in 0..n {
                let k = key_of(&mut rng, cfg.keys);
                let v = if rng.chance(1, 6) {
                    None
                } else {
                    let mut v = vec![0u8; 1 + rng.below(80) as usize];
                    rng.fill(&mut v);
                    Some(v)
                };
                ops.insert(k, v);
            }
            let ops: Vec<_> = ops.into_iter().collect();
            let tr = &mut trees[t];
            match tr.db.commit(&ops) {
                Ok(ts) => {
                    if tr.maybe.is_some() {
                        return Err(fail("a write was accepted after a failed one (engine not poisoned)"));
                    }
                    for (k, v) in &ops {
                        tr.hist.entry(k.clone()).or_default().push((ts, v.clone()));
                    }
                    tr.acked_ts.push(ts);
                    rep.commits += 1;
                }
                Err(Error::Io(_)) | Err(Error::Poisoned) => {
                    rep.failed_commits += 1;
                    if tr.maybe.is_none() && !matches!(tr.db.commit(&[]), Err(Error::Poisoned)) {
                        return Err(fail("engine not poisoned after a failed write"));
                    }
                    if tr.maybe.is_none() {
                        tr.maybe = Some(ops);
                    }
                }
                Err(e) => return Err(fail(&format!("commit: unexpected error {e}"))),
            }
        } else if action < 70 {
            // Point read, latest or at a past version above the watermark.
            let k = key_of(&mut rng, cfg.keys);
            let tr = &trees[t];
            let wm = tr.db.gc_watermark();
            let ts = if rng.chance(1, 2) || tr.acked_ts.is_empty() {
                u64::MAX
            } else {
                let cands: Vec<u64> = tr.acked_ts.iter().copied().filter(|&x| x >= wm).collect();
                if cands.is_empty() { u64::MAX } else { cands[rng.below(cands.len() as u64) as usize] }
            };
            let got = retry(|| tr.db.get(&k, ts), &mut rep)?;
            let want = visible(&tr.hist, &k, ts);
            if got != want {
                return Err(fail(&format!("get {:?} at {ts}: got {got:?}, want {want:?}", String::from_utf8_lossy(&k))));
            }
            if ts != u64::MAX {
                rep.snapshot_reads += 1;
            }
        } else if action < 76 {
            // Full scan, latest or at a past version.
            let tr = &trees[t];
            let wm = tr.db.gc_watermark();
            let ts = match tr.acked_ts.iter().copied().filter(|&x| x >= wm).collect::<Vec<_>>() {
                c if !c.is_empty() && rng.chance(1, 2) => c[rng.below(c.len() as u64) as usize],
                _ => u64::MAX,
            };
            let got = retry(
                || {
                    let mut it = tr.db.iter(ts);
                    it.seek(b"")?;
                    let mut v = vec![];
                    while it.valid() {
                        v.push((it.key().to_vec(), it.value().to_vec()));
                        it.next()?;
                    }
                    Ok(v)
                },
                &mut rep,
            )?;
            let want: Vec<(Vec<u8>, Vec<u8>)> = tr.hist.keys().filter_map(|k| visible(&tr.hist, k, ts).map(|v| (k.clone(), v))).collect();
            if got != want {
                return Err(fail(&format!("scan at {ts}: {} keys, want {}", got.len(), want.len())));
            }
            rep.scans += 1;
        } else if action < 80 {
            match trees[t].db.flush() {
                Ok(()) | Err(Error::Io(_)) | Err(Error::Poisoned) => {}
                Err(Error::Corruption(_)) => rep.corruption_detected += 1,
                Err(e) => return Err(fail(&format!("flush: {e}"))),
            }
        } else if action < 83 && !trees[t].acked_ts.is_empty() {
            // Move the GC watermark to some acknowledged version.
            let tr = &mut trees[t];
            let x = tr.acked_ts[tr.acked_ts.len() - 1 - rng.below(tr.acked_ts.len().min(20) as u64) as usize];
            match tr.db.set_gc_watermark(x) {
                Ok(()) | Err(Error::Io(_)) | Err(Error::Poisoned) => {}
                Err(e) => return Err(fail(&format!("watermark: {e}"))),
            }
        } else if action < 88 || trees.iter().any(|x| x.db.is_poisoned()) {
            // Crash the node and recover every tree.
            let names: Vec<&'static str> = trees.iter().map(|x| x.name).collect();
            let mut states: Vec<(History, Option<Batch>, Vec<u64>)> = vec![];
            for tr in trees.drain(..) {
                rep.flushes += tr.db.stats.flushes;
                rep.compactions += tr.db.stats.compactions;
                states.push((tr.hist, tr.maybe, tr.acked_ts));
            }
            vfs.crash();
            rep.crashes += 1;
            node = new_node();
            for (name, (mut hist, maybe, mut acked_ts)) in names.into_iter().zip(states) {
                let db = open_tree(name, &node, &mut rep)?;
                if let Some(ops) = maybe {
                    // All or nothing: look at the first key, then require the rest to agree.
                    let mut applied: Option<bool> = None;
                    for (k, v) in &ops {
                        let got = retry(|| db.get(k, u64::MAX), &mut rep)?;
                        let with = v.clone();
                        let without = visible(&hist, k, u64::MAX);
                        let this = if with == without {
                            None
                        } else if got == with {
                            Some(true)
                        } else if got == without {
                            Some(false)
                        } else {
                            return Err(fail("failed commit left a value that is neither old nor new"));
                        };
                        match (applied, this) {
                            (Some(a), Some(b)) if a != b => return Err(fail("failed commit applied partially")),
                            (None, Some(b)) => applied = Some(b),
                            _ => {}
                        }
                    }
                    if applied == Some(true) {
                        let ts = db.last_ts();
                        for (k, v) in &ops {
                            hist.entry(k.clone()).or_default().push((ts, v.clone()));
                        }
                        acked_ts.push(ts);
                    }
                }
                trees.push(Tree { name, db, hist, maybe: None, acked_ts });
            }
        }
    }
    for tr in &trees {
        rep.flushes += tr.db.stats.flushes;
        rep.compactions += tr.db.stats.compactions;
    }
    Ok(rep)
}
