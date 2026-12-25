// SPDX-License-Identifier: Apache-2.0
//! Reading backwards against a model of the history (OliviaDB/oliviadb#1026). Every side (the
//! backward walk, the forward walk and the point read) is compared with the model, never with
//! another cursor, so that an error they share does not pass. Keys share prefixes, parents are
//! deleted over their children and written again, and the states are memtables, immutable
//! memtables of the background mode, level tables, a bulk load, after compaction, a
//! reorganisation, a reopen and with a moving GC watermark.
//!
//! `OLIVIADB_MODEL_SEEDS` (default 40) sets the number of histories.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::pathkey::prefix_successor;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::{Db, Options};
use std::collections::BTreeMap;
use std::sync::Arc;

type Key = Vec<u8>;
/// Per key, its versions in ascending order; `None` is a delete.
type Model = BTreeMap<Key, Vec<(u64, Option<Vec<u8>>)>>;

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

const BYTES: [u8; 4] = [0x00, 0x01, b'a', 0xff];

fn some_bytes(r: &mut Rng) -> Key {
    (0..1 + r.below(3)).map(|_| BYTES[r.below(BYTES.len())]).collect()
}

fn existing(r: &mut Rng, m: &Model) -> Option<Key> {
    (!m.is_empty()).then(|| m.keys().nth(r.below(m.len())).unwrap().clone())
}

/// A root, or a child of a key there is.
fn new_key(r: &mut Rng, m: &Model) -> Key {
    match existing(r, m) {
        Some(mut k) if r.below(2) == 0 && k.len() < 10 => {
            k.extend(some_bytes(r));
            k
        }
        _ => some_bytes(r),
    }
}

fn batch(r: &mut Rng, m: &Model, step: usize) -> Vec<(Key, Option<Vec<u8>>)> {
    let mut ops = BTreeMap::new();
    for i in 0..1 + r.below(8) {
        let value = format!("{step}.{i}").into_bytes();
        match r.below(8) {
            // A delete, of a parent too (its children stay).
            0 | 1 => ops.insert(existing(r, m).unwrap_or_else(|| some_bytes(r)), None),
            // A key written again, deleted ones among them.
            2 | 3 => ops.insert(existing(r, m).unwrap_or_else(|| some_bytes(r)), Some(value)),
            _ => ops.insert(new_key(r, m), Some(value)),
        };
    }
    ops.into_iter().collect()
}

fn record(m: &mut Model, ts: u64, ops: &[(Key, Option<Vec<u8>>)]) {
    for (k, v) in ops {
        m.entry(k.clone()).or_default().push((ts, v.clone()));
    }
}

fn visible(versions: &[(u64, Option<Vec<u8>>)], ts: u64) -> Option<&Vec<u8>> {
    versions.iter().rev().find(|v| v.0 <= ts).and_then(|v| v.1.as_ref())
}

fn check(db: &Db, m: &Model, r: &mut Rng, wm: u64, what: &str) {
    let last = db.last_ts();
    let ts = if r.below(2) == 0 || last <= wm { last } else { wm + r.below((last - wm) as usize + 1) as u64 };
    let live: Vec<(Key, Vec<u8>)> = m.iter().filter_map(|(k, v)| visible(v, ts).map(|v| (k.clone(), v.clone()))).collect();
    let bound = |r: &mut Rng| -> Option<Key> {
        match r.below(5) {
            0 => existing(r, m),
            1 => existing(r, m).map(|mut k| {
                k.push(0);
                k
            }),
            2 => existing(r, m).and_then(|k| prefix_successor(&k)),
            3 => Some(some_bytes(r)),
            _ => None,
        }
    };
    for _ in 0..4 {
        let upper = bound(r);
        let lower = if r.below(2) == 0 { existing(r, m) } else { None };
        let mut want: Vec<(Key, Vec<u8>)> =
            live.iter().filter(|(k, _)| lower.as_ref().is_none_or(|l| k >= l) && upper.as_ref().is_none_or(|u| k < u)).cloned().collect();
        want.reverse();
        let mut it = db.iter_rev(ts);
        it.set_lower_bound(lower.clone());
        it.seek_before(upper.as_deref()).unwrap();
        let mut got = vec![];
        while it.valid() {
            got.push((it.key().to_vec(), it.value().to_vec()));
            it.next().unwrap();
        }
        assert_eq!(got, want, "{what}: backwards at {ts} of {last} (watermark {wm}), from {lower:?} to before {upper:?}");

        let from = upper.unwrap_or_default();
        let mut it = db.iter(ts);
        it.seek(&from).unwrap();
        let mut got = vec![];
        while it.valid() {
            got.push((it.key().to_vec(), it.value().to_vec()));
            it.next().unwrap();
        }
        let want: Vec<(Key, Vec<u8>)> = live.iter().filter(|(k, _)| *k >= from).cloned().collect();
        assert_eq!(got, want, "{what}: forwards at {ts} from {from:?}");
    }
    for (k, v) in m {
        assert_eq!(db.get(k, ts).unwrap().as_ref(), visible(v, ts), "{what}: point read of {k:?} at {ts}");
    }
}

fn options(background: bool) -> Options {
    let mut o = Options::tiny();
    o.block_size = 96;
    o.table_target_bytes = 256;
    o.l0_compaction_trigger = 2;
    o.max_levels = 5;
    o.background = background;
    o
}

fn history(seed: u64, background: bool, bulk: bool) {
    let vfs = SimVfs::new(seed);
    let clock = Arc::new(ManualClock::new(1000));
    let open = || Db::open(vfs.clone(), "r", options(background), clock.clone()).unwrap();
    let mut db = open();
    let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut m = Model::new();
    if bulk {
        let mut first = Model::new();
        for _ in 0..200 {
            let k = new_key(&mut r, &first);
            first.insert(k, vec![]);
        }
        let ts = db.next_version();
        let mut load = db.bulk_load().unwrap();
        for k in first.keys() {
            load.add(k, ts, Some(b"bulk")).unwrap();
            m.insert(k.clone(), vec![(ts, Some(b"bulk".to_vec()))]);
        }
        db.finish_bulk_load(load, ts, 0).unwrap();
    }
    let mut wm = 0;
    for step in 0..300 {
        let what = format!("seed {seed} background {background} bulk {bulk} step {step}");
        clock.advance(1);
        match r.below(16) {
            0 => db.flush().unwrap(),
            1 => db.maintain().unwrap(),
            2 => db.compact_all().unwrap(),
            // (refused while one is queued or running)
            3 if step % 3 == 0 => drop(db.request_reorg().ok()),
            4 if step % 3 == 0 => {
                drop(db);
                db = open();
            }
            5 => {
                let last = db.last_ts();
                if last > wm {
                    wm += r.below((last - wm) as usize + 1) as u64;
                    db.set_gc_watermark(wm).unwrap();
                }
            }
            _ => {
                let ops = batch(&mut r, &m, step);
                let ts = db.commit(&ops).unwrap();
                record(&mut m, ts, &ops);
            }
        }
        // The watermark is not persisted by every path: what the tree keeps is at least this.
        if step % 7 == 6 {
            check(&db, &m, &mut r, wm, &what);
        }
    }
    check(&db, &m, &mut r, wm, "end");
}

fn seeds() -> u64 {
    std::env::var("OLIVIADB_MODEL_SEEDS").ok().and_then(|v| v.parse().ok()).unwrap_or(40)
}

#[test]
fn reading_backwards_matches_the_model() {
    for seed in 1..=seeds() {
        history(seed, false, false);
    }
}

#[test]
fn reading_backwards_matches_the_model_in_background_mode() {
    for seed in 1..=seeds() {
        history(seed, true, false);
    }
}

#[test]
fn reading_backwards_matches_the_model_after_a_bulk_load() {
    for seed in 1..=seeds() {
        history(seed, seed % 2 == 0, true);
    }
}
