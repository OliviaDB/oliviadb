// SPDX-License-Identifier: Apache-2.0
//! The replica's applier and the insert rule of twins without a unique sequence field
//! (DBD SEGM RULES=(,FIRST|LAST|HERE)): a captured insert names the segment, its parent's
//! concatenated key and its data, not where among its twins the program put it. For a segment
//! without a unique key the FIRST, LAST or HERE rule of the SEGM statement says where it goes
//! (IMS 15.5 Application Programming APIs, "ISRT command", Usage). FIRST puts it before the
//! twins, LAST after them. HERE puts it at the program's position, which the log does not
//! carry: the applier refuses such an insert among twins, naming it, instead of putting it
//! last.

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::capture::{Change, ChangeKind, ChangeSource, Unit};
use oliviadb_dli::{PcbRef, Runtime, Status, System};
use std::sync::Arc;

const RT: Runtime = Runtime::ASCII_BE;

fn dbd(rule: &str) -> String {
    format!(
        "         DBD   NAME=NOTES,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=R,PARENT=0,BYTES=4\n         FIELD NAME=(RK,SEQ,U),BYTES=4,START=1\n         SEGM  NAME=N,PARENT=R,BYTES=4,RULES=(,{rule})\n"
    )
}

const PSB: &str = "         PCB   TYPE=DB,DBDNAME=NOTES,PROCOPT=G,KEYLEN=4\n         SENSEG NAME=R,PARENT=0\n         SENSEG NAME=N,PARENT=R\n         PSBGEN LANG=COBOL,PSBNAME=NREAD\n";

struct Once(Option<Vec<Unit>>);
impl ChangeSource for Once {
    fn parents_only_ckey(&self) -> bool {
        true
    }
    fn units(&mut self) -> oliviadb_dli::system::Result<Vec<Unit>> {
        Ok(self.0.take().unwrap_or_default())
    }
}

fn ins(seg: &str, ckey: &[u8], data: &[u8]) -> Change {
    Change { dbd: "NOTES".into(), segment: seg.into(), kind: ChangeKind::Insert, ckey: ckey.to_vec(), data: data.to_vec(), before: None, time: 0 }
}

/// Root R001, then notes N1, N2, N3 inserted one unit each; the notes under R001 as read.
fn run(rule: &str) -> Result<Vec<String>, String> {
    let vfs = SimVfs::new(3);
    let v: Arc<dyn Vfs> = vfs.clone();
    let mut sys = System::open(v, "r", Options::tiny()).unwrap();
    sys.define_dbd(&dbd(rule)).unwrap();
    sys.define_psb(PSB).unwrap();
    let mut units = vec![Unit { changes: vec![ins("R", b"", b"R001")], time: 1 }];
    for (i, n) in ["N1  ", "N2  ", "N3  "].into_iter().enumerate() {
        units.push(Unit { changes: vec![ins("N", b"R001", n.as_bytes())], time: 2 + i as u64 });
    }
    sys.apply_changes(&mut Once(Some(units)), RT).map_err(|e| e.to_string())?;
    let mut p = sys.schedule("NREAD", RT).unwrap();
    let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut m);
    let mut out = vec![];
    loop {
        let mut io = vec![b' '; 8];
        if p.call(&mut sys, b"GN  ", PcbRef::Db(0), &mut m, &mut io, &[b"N        "]) != Status::OK {
            break;
        }
        out.push(String::from_utf8_lossy(&io[..2]).into_owned());
    }
    p.terminate(&mut sys).unwrap();
    Ok(out)
}

#[test]
fn first_and_last_place_twins_and_here_is_refused() {
    assert_eq!(run("LAST").unwrap(), ["N1", "N2", "N3"]);
    assert_eq!(run("FIRST").unwrap(), ["N3", "N2", "N1"]);
    let e = run("HERE").unwrap_err();
    assert!(e.contains("RULES=(,HERE)") && e.contains("does not say where"), "{e}");
}

/// An ISRT or REPL image of another length than the segment's refuses its unit of work
/// (OliviaDB/oliviadb#1129), as `load` refuses it; a variable-length segment by its size field.
#[test]
fn an_image_of_the_wrong_length_refuses_its_unit() {
    let dbd = "         DBD   NAME=NOTES,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=R,PARENT=0,BYTES=8\n         FIELD NAME=(RK,SEQ,U),BYTES=4,START=1\n         SEGM  NAME=V,PARENT=R,BYTES=(10,4)\n         FIELD NAME=(VK,SEQ,U),BYTES=2,START=3\n";
    let change = |seg: &str, kind, data: &[u8]| Change {
        dbd: "NOTES".into(),
        segment: seg.into(),
        kind,
        ckey: if seg == "R" { vec![] } else { b"R001".to_vec() },
        data: data.to_vec(),
        before: None,
        time: 0,
    };
    let v: Arc<dyn Vfs> = SimVfs::new(3);
    let mut sys = System::open(v, "r", Options::tiny()).unwrap();
    sys.define_dbd(dbd).unwrap();
    let mut apply = |time, changes| sys.apply_changes(&mut Once(Some(vec![Unit { changes, time }])), RT).map_err(|e| e.to_string());
    use ChangeKind::{Insert, Replace};
    apply(1, vec![change("R", Insert, b"R001abcd"), change("V", Insert, b"\0\x06V1ab")]).unwrap();
    for (bad, say) in [
        (change("R", Insert, b"R002abc"), "segment R holds 7 bytes, the DBD says 8"),
        (change("R", Replace, b"R001abcde"), "segment R holds 9 bytes, the DBD says 8"),
        (change("R", Insert, b""), "segment R holds 0 bytes"),
        (change("V", Insert, b"\0\x09V2ab"), "its size field says 9"),
        (change("V", Replace, b"\0\x0bV1abcdefg"), "the DBD allows 2 to 10"),
    ] {
        // The good change before it in the same unit is not applied either.
        let e = apply(2, vec![change("R", Insert, b"R009good"), bad]).unwrap_err();
        assert!(e.contains(say) && e.contains("not applied"), "{say}: {e}");
    }
    let rep = apply(2, vec![change("R", Insert, b"R009good"), change("V", Replace, b"\0\x05V1x")]).unwrap();
    assert_eq!((rep.units, rep.changes, rep.mismatches), (1, 2, 0));
}

const TREE: &str = "         DBD   NAME=NOTES,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=R,PARENT=0,BYTES=4\n         FIELD NAME=(RK,SEQ,U),BYTES=4,START=1\n         SEGM  NAME=C,PARENT=R,BYTES=4\n         FIELD NAME=(CK,SEQ,U),BYTES=2,START=1\n         SEGM  NAME=G,PARENT=C,BYTES=4\n         FIELD NAME=(GK,SEQ,U),BYTES=2,START=1\n         SEGM  NAME=N,PARENT=R,BYTES=4\n         FIELD NAME=(NK,SEQ,M),BYTES=2,START=1\n         SEGM  NAME=M,PARENT=N,BYTES=4\n         FIELD NAME=(MK,SEQ,U),BYTES=2,START=1\n";

fn change(seg: &str, kind: ChangeKind, ckey: &[u8], data: &[u8]) -> Change {
    Change { kind, ..ins(seg, ckey, data) }
}

fn tree() -> impl FnMut(u64, Vec<Change>) -> Result<(usize, usize), String> {
    let v: Arc<dyn Vfs> = SimVfs::new(3);
    let mut sys = System::open(v, "r", Options::tiny()).unwrap();
    sys.define_dbd(TREE).unwrap();
    move |time, changes| {
        let r = sys.apply_changes(&mut Once(Some(vec![Unit { changes, time }])), RT).map_err(|e| e.to_string())?;
        Ok((r.changes, r.mismatches))
    }
}

/// An ISRT whose parent is not in the copy refuses its unit (OliviaDB/oliviadb#1129): ISRT of a
/// dependent needs the parent (status GE, IMS 15.5 Application Programming APIs, "ISRT call").
#[test]
fn an_insert_without_its_parent_refuses_its_unit() {
    use ChangeKind::{Delete, Insert, Replace};
    let mut apply = tree();
    apply(1, vec![change("R", Insert, b"", b"R001")]).unwrap();
    for (bad, seg, parent) in [
        (change("C", Insert, b"R404", b"C1ab"), "C", "R"),
        (change("G", Insert, b"R001C4", b"G1ab"), "G", "C"),
        (change("M", Insert, b"R001N4", b"M1ab"), "M", "N"),
    ] {
        // The good change before it in the same unit is not applied either (below: no mismatch).
        let e = apply(2, vec![change("R", Insert, b"", b"R002"), bad]).unwrap_err();
        for say in [format!("segment {seg}"), format!("parent segment {parent}"), "does not exist".into(), "not applied".into()] {
            assert!(e.contains(&say), "{say}: {e}");
        }
        assert!(!e.contains("R404") && !e.contains("R001") && !e.contains("C4") && !e.contains("N4"), "key contents: {e}");
    }
    // Parent and child, and grandchild, in one unit; a child after its parent in the same unit.
    let unit = vec![change("R", Insert, b"", b"R002"), change("C", Insert, b"R002", b"C1ab"), change("G", Insert, b"R002C1", b"G1ab")];
    assert_eq!(apply(2, unit).unwrap(), (3, 0));
    // A parent deleted earlier in the unit is not there.
    let e = apply(3, vec![change("C", Delete, b"R002", b"C1ab"), change("G", Insert, b"R002C1", b"G2ab")]).unwrap_err();
    assert!(e.contains("parent segment C"), "{e}");
    // DLET and REPL of a segment that is not there, parent or not: counted, not refused.
    let unit = vec![change("C", Delete, b"R404", b"C9ab"), change("G", Replace, b"R001C4", b"G9ab")];
    assert_eq!(apply(3, unit).unwrap(), (2, 2));
}

/// A parent with a non-unique sequence field: the concatenated key names it only while there is
/// one occurrence with that key.
#[test]
fn a_child_of_a_non_unique_parent() {
    use ChangeKind::{Insert, Replace};
    let mut apply = tree();
    apply(1, vec![change("R", Insert, b"", b"R001"), change("N", Insert, b"R001", b"N1ab")]).unwrap();
    assert_eq!(apply(2, vec![change("M", Insert, b"R001N1", b"M1ab")]).unwrap(), (1, 0));
    assert_eq!(apply(3, vec![change("M", Replace, b"R001N1", b"M1cd")]).unwrap(), (1, 0));
    apply(4, vec![change("N", Insert, b"R001", b"N1cd")]).unwrap();
    let e = apply(5, vec![change("M", Insert, b"R001N1", b"M2ab")]).unwrap_err();
    assert!(e.contains("parent segment N") && e.contains("2 occurrences") && e.contains("not applied"), "{e}");
}

/// A variable-length image must reach the end of the sequence field (status V1, Messages and
/// Codes Volume 4, "V1"), in ISRT and in REPL.
#[test]
fn a_variable_image_short_of_its_sequence_field_refuses_its_unit() {
    let dbd = "         DBD   NAME=NOTES,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=R,PARENT=0,BYTES=(10,4)\n         FIELD NAME=(RK,SEQ,U),BYTES=2,START=3\n";
    let v: Arc<dyn Vfs> = SimVfs::new(3);
    let mut sys = System::open(v, "r", Options::tiny()).unwrap();
    sys.define_dbd(dbd).unwrap();
    for kind in [ChangeKind::Insert, ChangeKind::Replace] {
        let unit = Unit { changes: vec![change("R", kind, b"", b"\0\x03V")], time: 1 };
        let e = sys.apply_changes(&mut Once(Some(vec![unit])), RT).unwrap_err().to_string();
        assert!(e.contains("sequence field") && e.contains("not applied"), "{e}");
    }
}

/// A `ckey` whose length disagrees with the parents' keys (too short, too long, or non-empty for
/// a root) refuses its unit of work naming the segment and both lengths (OliviaDB/oliviadb#1217).
#[test]
fn a_ckey_of_wrong_length_or_non_empty_for_root_refuses_its_unit() {
    use ChangeKind::{Delete, Insert, Replace};
    let mut apply = tree();
    apply(1, vec![change("R", Insert, b"", b"R001")]).unwrap();
    for (bad, want) in [
        (change("C", Insert, b"R001zz", b"C1ab"), "ckey of segment C is 6 bytes, the parents' keys are 4"),
        (change("C", Insert, b"R0", b"C1ab"), "ckey of segment C is 2 bytes, the parents' keys are 4"),
        (change("C", Replace, b"R001C1", b"C1ab"), "ckey of segment C is 6 bytes, the parents' keys are 4"),
        (change("C", Delete, b"R001zz", b"C1ab"), "ckey of segment C is 6 bytes, the parents' keys are 4"),
        (change("R", Insert, b"R002", b"R002"), "ckey of segment R is 4 bytes, the parents' keys are 0 (a root has no parent)"),
        (change("R", Replace, b"x", b"R001"), "ckey of segment R is 1 bytes, the parents' keys are 0 (a root has no parent)"),
    ] {
        let e = apply(2, vec![change("R", Insert, b"", b"R009"), bad]).unwrap_err();
        assert!(e.contains(want) && e.contains("not applied"), "{want}: {e}");
    }
    // None of the refused units applied R009.
    assert_eq!(apply(2, vec![change("R", Insert, b"", b"R009")]).unwrap(), (1, 0));
}
