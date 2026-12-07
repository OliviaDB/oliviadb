// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Regression for issue #12: iterator work counts include keys skipped by MVCC
//! and transaction merges, not just segments returned to the call engine.

use oliviadb_core::{Options, iterator_work, sim::SimVfs};
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};

const ROOT: &[u8] = b"ROOT     ";
const ITEM: &[u8] = b"ITEM     ";

fn setup(rule: &str) -> (System, Program) {
    let mut sys = System::open(SimVfs::new(12), "work", Options::default()).unwrap();
    sys.define_dbd(&format!(
        "         DBD   NAME=WORK,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ROOT,PARENT=0,BYTES=4
         FIELD NAME=(ID,SEQ,U),BYTES=4,START=1
         SEGM  NAME=ITEM,PARENT=ROOT,BYTES=1,RULES=(,{rule})
"
    ))
    .unwrap();
    sys.define_psb(
        "         PCB   TYPE=DB,DBDNAME=WORK,PROCOPT=A,KEYLEN=4
         SENSEG NAME=ROOT,PARENT=0
         SENSEG NAME=ITEM,PARENT=ROOT
         PSBGEN LANG=COBOL,PSBNAME=WORKPSB,CMPAT=YES
",
    )
    .unwrap();
    let p = sys.schedule("WORKPSB", Runtime::ASCII_LE).unwrap();
    (sys, p)
}

fn call(p: &mut Program, sys: &mut System, f: &[u8], ssas: &[&[u8]], io: &mut [u8]) -> Status {
    p.call(sys, f, PcbRef::Db(0), &mut [0; 40], io, ssas)
}

fn load_and_delete(sys: &mut System, p: &mut Program, n: usize) -> usize {
    for i in 0..n {
        let mut key: [u8; 4] = format!("{i:04}").into_bytes().try_into().unwrap();
        assert_eq!(call(p, sys, b"ISRT", &[ROOT], &mut key), Status::OK);
        for item in b"abc" {
            assert_eq!(call(p, sys, b"ISRT", &[ITEM], &mut [*item]), Status::OK);
        }
    }
    p.sync_point(sys).unwrap();
    for i in 0..n {
        let mut key = [0; 4];
        assert_eq!(call(p, sys, b"GHU ", &[ROOT], &mut key), Status::OK);
        assert_eq!(key.as_slice(), format!("{i:04}").as_bytes());
        assert_eq!(call(p, sys, b"DLET", &[], &mut key), Status::OK);
    }
    let before = iterator_work::visits();
    assert_eq!(call(p, sys, b"GHU ", &[ROOT], &mut [0; 4]), Status::GE);
    let work = iterator_work::visits() - before;
    p.sync_point(sys).unwrap();
    work
}

#[test]
fn reload_only_visits_keys_in_the_twin_group() {
    // IMS System Utilities, SC19-3662-04, SEGM statement parameter description,
    // RULES= (p. 89): without a sequence field, FIRST prepends, LAST appends,
    // and HERE inserts before the positioned twin (or first without one).
    for (rule, order) in [("FIRST", b"cba"), ("LAST", b"abc"), ("HERE", b"cba")] {
        let reload_work = |n| {
            let (mut sys, mut p) = setup(rule);
            load_and_delete(&mut sys, &mut p, n);
            assert_eq!(call(&mut p, &mut sys, b"ISRT", &[ROOT], &mut b"0000".to_owned()), Status::OK);
            let before = iterator_work::visits();
            // For HERE each insert leaves position on the new twin.
            for item in b"abc" {
                assert_eq!(call(&mut p, &mut sys, b"ISRT", &[ITEM], &mut [*item]), Status::OK);
            }
            let work = iterator_work::visits() - before;
            assert_eq!(call(&mut p, &mut sys, b"GU  ", &[ROOT], &mut [0; 4]), Status::OK);
            for &want in order {
                let mut io = [0];
                assert_eq!(call(&mut p, &mut sys, b"GNP ", &[ITEM], &mut io), Status::OK);
                assert_eq!(io, [want]);
            }
            assert_eq!(call(&mut p, &mut sys, b"GNP ", &[ITEM], &mut [0]), Status::GE);
            work
        };
        let (small, large) = (reload_work(8), reload_work(96));
        assert!(large <= small && large <= 24, "{rule}: {small} vs {large} keys visited");
    }
}

#[test]
fn first_root_lookup_does_not_revisit_all_pending_deletes() {
    let work = |n| {
        let (mut sys, mut p) = setup("LAST");
        load_and_delete(&mut sys, &mut p, n)
    };
    let (small, large) = (work(8), work(96));
    assert!(large <= small && large <= 12, "last GHU: {small} vs {large} keys visited");
}

#[test]
fn first_root_hint_does_not_hide_earlier_inserts_or_backout() {
    let (mut sys, mut p) = setup("FIRST");
    for key in [b"0002", b"0003"] {
        assert_eq!(call(&mut p, &mut sys, b"ISRT", &[ROOT], &mut key.to_owned()), Status::OK);
    }
    p.sync_point(&mut sys).unwrap();
    let mut io = [0; 4];
    for (f, want) in [(b"GHU ", b"0002"), (b"DLET", b"0002"), (b"GHU ", b"0003")] {
        let ssas: &[&[u8]] = if f == b"DLET" { &[] } else { &[ROOT] };
        assert_eq!(call(&mut p, &mut sys, f, ssas, &mut io), Status::OK);
        assert_eq!(&io, want);
    }
    p.backout(&mut sys);
    assert_eq!(call(&mut p, &mut sys, b"GU  ", &[ROOT], &mut io), Status::OK);
    assert_eq!(&io, b"0002");
    let mut other = sys.schedule("WORKPSB", Runtime::ASCII_LE).unwrap();
    assert_eq!(call(&mut other, &mut sys, b"ISRT", &[ROOT], &mut b"0001".to_owned()), Status::OK);
    assert_eq!(call(&mut p, &mut sys, b"GHU ", &[ROOT], &mut io), Status::WAIT);
    other.sync_point(&mut sys).unwrap();
    assert_eq!(call(&mut p, &mut sys, b"GHU ", &[ROOT], &mut io), Status::OK);
    assert_eq!(&io, b"0001");
    assert_eq!(call(&mut p, &mut sys, b"ISRT", &[ROOT], &mut b"0000".to_owned()), Status::OK);
    assert_eq!(call(&mut p, &mut sys, b"GU  ", &[ROOT], &mut io), Status::OK);
    assert_eq!(&io, b"0000");
}
