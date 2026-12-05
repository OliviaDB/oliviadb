// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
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
