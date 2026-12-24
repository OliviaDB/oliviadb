// SPDX-License-Identifier: Apache-2.0
//! A power cut at every changing file operation of `System::remove_misplaced`, over two
//! stores: each store is as it was or repaired, the database opens and checks, and a second
//! removal finishes the work. The damage is written here beside the engine: an S03 stored
//! directly under its root, what releases up to 0.6.10 left.

use oliviadb_core::clock::SystemClock;
use oliviadb_core::sim::SimVfs;
use oliviadb_dli::ebcdic::Charset;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::collections::BTreeSet;
use std::sync::Arc;

const DATABASES: [&str; 2] = ["PDB", "QDB"];
const RECORDS: usize = 3;

fn source(db: &str) -> (String, String) {
    let dbd = format!(
        "         DBD   NAME={db},ACCESS=(HIDAM,VSAM)
         SEGM  NAME=S01,PARENT=0,BYTES=12
         FIELD NAME=(K01,SEQ,U),BYTES=4,START=1
         SEGM  NAME=S02,PARENT=S01,BYTES=12
         FIELD NAME=(K02,SEQ,U),BYTES=4,START=1
         SEGM  NAME=S03,PARENT=S02,BYTES=12
         FIELD NAME=(K03,SEQ,U),BYTES=4,START=1
         DBDGEN
         FINISH
         END
"
    );
    let psb = format!(
        "         PCB   TYPE=DB,DBDNAME={db},PROCOPT=AP,KEYLEN=12
         SENSEG NAME=S01,PARENT=0
         SENSEG NAME=S02,PARENT=S01
         SENSEG NAME=S03,PARENT=S02
         PSBGEN LANG=COBOL,PSBNAME=P{db},CMPAT=YES
         END
"
    );
    (dbd, psb)
}

fn open(v: &Arc<SimVfs>) -> System {
    let mut sys = System::open_with_clock(v.clone(), "main", oliviadb_dli::store_options(None), Arc::new(SystemClock)).unwrap();
    sys.map_database("QDB", "other").unwrap();
    for db in DATABASES {
        let (dbd, psb) = source(db);
        sys.define_dbd(&dbd).unwrap();
        sys.define_psb(&psb).unwrap();
    }
    sys
}

fn schedule(sys: &mut System, db: &str) -> (Program, Vec<u8>) {
    let p = sys.schedule(&format!("P{db}"), Runtime::ASCII_BE).unwrap();
    let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut m);
    (p, m)
}

/// Every segment of every database in GN order.
fn dump(sys: &mut System) -> Vec<String> {
    let mut out = vec![];
    for db in DATABASES {
        let (mut p, mut m) = schedule(sys, db);
        loop {
            let mut io = vec![0u8; 36];
            let st = p.call(sys, b"GN  ", PcbRef::Db(0), &mut m, &mut io, &[]);
            if st == Status(*b"GB") {
                break;
            }
            assert!([Status::OK, Status(*b"GA"), Status(*b"GK")].contains(&st), "{db}: {st:?}");
            out.push(format!("{db} {}", String::from_utf8_lossy(&io[..12])));
        }
    }
    out
}

/// Both databases loaded and damaged in two records each; returns the good segments.
fn damaged(v: &Arc<SimVfs>) -> Vec<String> {
    let mut sys = open(v);
    for db in DATABASES {
        let (mut p, mut m) = schedule(&mut sys, db);
        for r in 1..=RECORDS {
            for (ssa, seg) in [("S01      ", 'A'), ("S02      ", 'B'), ("S03      ", 'C')] {
                let mut io = format!("{seg}{r:03}........").into_bytes();
                io.resize(36, b'.');
                assert_eq!(p.call(&mut sys, b"ISRT", PcbRef::Db(0), &mut m, &mut io, &[ssa.as_bytes()]), Status::OK);
            }
        }
        p.sync_point(&mut sys).unwrap();
    }
    let good = dump(&mut sys);
    for db in DATABASES {
        let st = sys.store(db).unwrap();
        let pre = st.prefix();
        let mut keys = vec![];
        let mut it = sys.db_at(st.db_ix).iter(u64::MAX);
        it.seek(&pre).unwrap();
        while it.valid() && it.key().starts_with(&pre) {
            keys.push((it.key().to_vec(), it.value().to_vec()));
            it.next().unwrap();
        }
        drop(it);
        // Keys: the namespace, then per level a type code of 2 bytes and a key of 4.
        let level = 6;
        let roots: Vec<_> = keys.iter().filter(|k| k.0.len() == pre.len() + level).map(|k| k.0.clone()).collect();
        let low = keys.iter().find(|k| k.0.len() == pre.len() + 3 * level).unwrap();
        let ops: Vec<_> = [0, 2].iter().map(|&r| ([&roots[r][..], &low.0[pre.len() + 2 * level..]].concat(), Some(low.1.clone()))).collect();
        sys.db_mut(st.db_ix).commit(&ops).unwrap();
    }
    good
}

#[test]
fn a_power_cut_during_the_removal_leaves_each_store_old_or_repaired() {
    let mut states = BTreeSet::new();
    let mut ops = 0;
    loop {
        let v = SimVfs::new(ops);
        let good = damaged(&v);
        let mut sys = open(&v);
        let found = sys.misplaced_segments().unwrap();
        assert_eq!(found.len(), 4);
        v.power_off_after(Some(ops));
        let done = sys.remove_misplaced(&found).is_ok();
        drop(sys);
        v.crash();

        let mut sys = open(&v);
        let left = sys.misplaced_segments().unwrap();
        for db in DATABASES {
            let n = left.iter().filter(|m| m.database == db).count();
            assert!(n == 0 || n == 2, "cut after {ops} operations: {db} has {n} of 2 left");
        }
        if done {
            assert!(left.is_empty(), "a removal that returned is durable");
        }
        states.insert(DATABASES.map(|db| left.iter().any(|m| m.database == db)));
        assert_eq!(sys.check(u64::MAX, Charset::Ascii).unwrap().exit_code() != 2, left.is_empty());
        assert_eq!(sys.remove_misplaced(&left).unwrap(), left.len());
        assert_eq!(sys.check(u64::MAX, Charset::Ascii).unwrap().exit_code(), 0);
        assert_eq!(dump(&mut sys), good, "cut after {ops} operations");
        if done {
            break;
        }
        ops += 1;
        assert!(ops < 200, "the removal never finished");
    }
    println!("{ops} cut points, states (PDB left, QDB left): {states:?}");
    // Neither store done, the first one only, both.
    assert!(states.len() >= 3, "{states:?} after {ops} cut points");
}
