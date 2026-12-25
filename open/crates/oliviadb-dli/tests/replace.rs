// SPDX-License-Identifier: Apache-2.0
//! `System::replace_records`: replacing the contents of a database is all or nothing.
//! Input that is invalid, a failure in the middle of the load and a power loss at any
//! point of the write leave the old contents byte for byte; a good reload replaces them,
//! the secondary index entries of the old segments included.

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::System;
use oliviadb_dli::ebcdic::Charset;
use oliviadb_dli::pcb::Runtime;
use std::sync::Arc;

const RT: Runtime = Runtime::ASCII_BE;

const DBD: &str = "         DBD   NAME=BANKDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=CUST,PARENT=0,BYTES=16
         FIELD NAME=(CNO,SEQ,U),BYTES=8,START=1,TYPE=C
         SEGM  NAME=NOTE,PARENT=CUST,BYTES=12
         FIELD NAME=NTEXT,BYTES=12,START=1,TYPE=C
         DBDGEN
         FINISH
         END
";

fn open(vfs: &Arc<SimVfs>) -> System {
    let v: Arc<dyn Vfs> = vfs.clone();
    let mut sys = System::open(v, "rp", Options::tiny()).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys
}

fn cust(i: u32) -> Vec<u8> {
    format!("{:08}{:08}", i, i * 7).into_bytes()
}

fn note(i: u32) -> Vec<u8> {
    format!("note {i:07}").into_bytes()
}

/// `n` customers (segment 0) with one note each (segment 1), starting at key `from`.
fn recs(from: u32, n: u32) -> Vec<(usize, Vec<u8>)> {
    (from..from + n).flat_map(|i| [(0, cust(i)), (1, note(i))]).collect()
}

fn contents(sys: &mut System) -> Vec<(Vec<u8>, Vec<u8>)> {
    let st = sys.store("BANKDB").unwrap();
    let pre = st.prefix().to_vec();
    let mut it = sys.db_at(st.db_ix).iter(u64::MAX);
    it.seek(&pre).unwrap();
    let mut out = vec![];
    while it.valid() && it.key().starts_with(&pre) {
        out.push((it.key().to_vec(), it.value().to_vec()));
        it.next().unwrap();
    }
    out
}

fn replace(sys: &mut System, r: Vec<(usize, Vec<u8>)>) -> Result<u64, String> {
    let st = sys.store("BANKDB").unwrap();
    sys.replace_records(&st, r, RT, &[], |_, _| Ok(())).map(|x| x.0).map_err(|e| e.to_string())
}

fn loaded(vfs: &Arc<SimVfs>) -> System {
    let mut sys = open(vfs);
    assert_eq!(replace(&mut sys, recs(1, 20)).unwrap(), 40);
    sys
}

#[test]
fn a_good_reload_replaces_the_contents() {
    let vfs = SimVfs::new(1);
    let mut sys = loaded(&vfs);
    let old = contents(&mut sys);
    assert_eq!(replace(&mut sys, recs(100, 5)).unwrap(), 10);
    let new = contents(&mut sys);
    assert_eq!(new.len(), 10);
    assert!(new.iter().all(|n| !old.iter().any(|o| o.0 == n.0)));
}

/// Root keys given out of key order (each root still followed by its own dependents) are
/// accepted: the engine keeps its segments in key order, so the result is byte for byte the
/// one that the same segments in key order give. The documented rule (`replace_records`:
/// "hierarchic sequence" is the parent-before-child order of each root's subtree, not a sort
/// of the roots) is therefore not a restriction on the order of the roots. Refs #366.
#[test]
fn root_keys_out_of_key_order_give_the_contents_of_key_order() {
    let in_order = {
        let vfs = SimVfs::new(5);
        let mut sys = open(&vfs);
        assert_eq!(replace(&mut sys, recs(1, 12)).unwrap(), 24);
        contents(&mut sys)
    };
    let vfs = SimVfs::new(6);
    let mut sys = open(&vfs);
    // 12, 11, ... 1: every root's note follows it, the roots descend.
    let shuffled: Vec<(usize, Vec<u8>)> = (1..=12u32).rev().flat_map(|i| [(0, cust(i)), (1, note(i))]).collect();
    assert_eq!(replace(&mut sys, shuffled).unwrap(), 24);
    assert_eq!(contents(&mut sys), in_order);
    // The same through the check alone.
    let st = sys.store("BANKDB").unwrap();
    let again: Vec<(usize, Vec<u8>)> = [5u32, 2, 9, 1].iter().flat_map(|&i| [(0, cust(i)), (1, note(i))]).collect();
    assert_eq!(sys.check_records(&st, again, RT, &[]).unwrap(), 8);
}

#[test]
fn input_out_of_hierarchic_sequence_leaves_the_old_contents() {
    let vfs = SimVfs::new(2);
    let mut sys = loaded(&vfs);
    let old = contents(&mut sys);
    let e = replace(&mut sys, vec![(1, note(1))]).unwrap_err();
    assert!(e.contains("out of hierarchic sequence"), "{e}");
    assert_eq!(contents(&mut sys), old);
}

#[test]
fn a_failure_after_many_good_segments_leaves_the_old_contents() {
    let vfs = SimVfs::new(3);
    let mut sys = loaded(&vfs);
    let old = contents(&mut sys);
    // Good for 30 segments, then a repeated root key.
    let mut r = recs(200, 15);
    r.push((0, cust(200)));
    let e = replace(&mut sys, r).unwrap_err();
    // Which record to delete: the segment and its key (OliviaDB/oliviadb#966).
    let key = std::str::from_utf8(&cust(200)[..8]).unwrap().to_string();
    // The record's number in the input; its key only when asked for.
    assert!(e.contains("of the input") && e.contains("appears twice") && !e.contains(&key), "{e}");
    assert!(e.contains("--show-keys"), "{e}");
    assert_eq!(contents(&mut sys), old);
    // The same through the check alone, which writes nothing.
    let st = sys.store("BANKDB").unwrap();
    let mut r = recs(200, 15);
    r.push((0, cust(200)));
    assert!(sys.check_records(&st, r, RT, &[]).is_err());
    assert_eq!(sys.check_records(&st, recs(200, 15), RT, &[]).unwrap(), 30);
    assert_eq!(contents(&mut sys), old);
}

#[test]
fn the_finish_step_failing_leaves_the_old_contents() {
    let vfs = SimVfs::new(4);
    let mut sys = loaded(&vfs);
    let old = contents(&mut sys);
    let st = sys.store("BANKDB").unwrap();
    let e = sys.replace_records(&st, recs(300, 4), RT, &[], |_, keys| {
        assert_eq!(keys.len(), 8);
        Err(oliviadb_dli::system::Error::Invalid("injected".into()))
    });
    assert!(e.is_err());
    assert_eq!(contents(&mut sys), old);
}

/// Power off after every possible number of file operations of the reload: after the
/// crash the database is entirely the old one or entirely the new one.
#[test]
fn a_power_loss_at_any_point_of_the_reload_leaves_old_or_new() {
    let mut old_seen = 0;
    let mut new_seen = 0;
    for ops in 0..60 {
        let vfs = SimVfs::new(10 + ops);
        let (old, new) = {
            let mut sys = loaded(&vfs);
            let old = contents(&mut sys);
            let mut other = open(&SimVfs::new(99));
            replace(&mut other, recs(100, 5)).unwrap();
            (old, contents(&mut other))
        };
        let mut sys = open(&vfs);
        vfs.power_off_after(Some(ops));
        let _ = replace(&mut sys, recs(100, 5));
        drop(sys);
        vfs.crash();
        let mut sys = open(&vfs);
        let got = contents(&mut sys);
        if got == old {
            old_seen += 1;
        } else if got == new {
            new_seen += 1;
        } else {
            panic!("after a power loss at operation {ops} the database is neither the old nor the new contents ({} entries)", got.len());
        }
    }
    assert!(old_seen > 0 && new_seen > 0, "old {old_seen}, new {new_seen}");
}

/// A finding of `check` says where it is, and carries no key unless `--show-keys` asked.
#[test]
fn a_check_finding_carries_no_key_unasked() {
    let vfs = SimVfs::new(11);
    let mut sys = loaded(&vfs);
    // The first root goes, its note stays.
    let (root, _) = contents(&mut sys).remove(0);
    let st = sys.store("BANKDB").unwrap();
    sys.db_mut(st.db_ix).commit(&[(root.clone(), None)]).unwrap();
    let rep = sys.check(u64::MAX, Charset::Ascii).unwrap();
    let orphan = rep.findings.iter().find(|f| f.code == "orphan").unwrap_or_else(|| panic!("{}", rep.to_text()));
    assert!(orphan.key.is_none() && orphan.message.contains("--show-keys") && orphan.message.contains("in key sequence"), "{orphan:?}");
    let key = oliviadb_core::table::hexs(&root);
    let text = rep.to_text() + &rep.to_json().canonical();
    assert!(!text.contains(&key) && !text.contains(&format!("{:08}", 1)), "{text}");
}
