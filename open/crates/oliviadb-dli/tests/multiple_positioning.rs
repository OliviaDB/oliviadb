// SPDX-License-Identifier: Apache-2.0
//! Multiple positioning (PCB POS=M), from IMS 15.5 Application Programming, chapter 15,
//! "Multiple positioning" and the sections after it, printed pages 250-255
//! (https://www.ibm.com/docs/en/SSEPH2_15.5.0/pdf/IMS_15.5_Application_Programming.pdf).
//!
//! * Table 41 (p.252): four call sequences, each with the result of single and of multiple
//!   positioning, on the hierarchy of Figure 56 (p.251). Both columns are checked, on two
//!   PCBs of one PSB over the same database (POS=S and POS=M). The figure stops at A2; the
//!   table's "C under next A" and "E under next A" need a third record, A3 with C31 and E311.
//! * The first example (p.250-251), rules 1 to 3 of "Mixing qualified and unqualified GN and
//!   GNP calls" (p.254-255) and "Resetting position with multiple positioning" (p.255), on the
//!   hierarchy of Figure 55 (p.251), with a second record A2 for the reset.
//! * The unpredictable cases of rules 2 and 3 are refused, naming the rule.
//! * GU and ISRT with missing SSAs take the missing levels from the position at each level
//!   ("How multiple positioning affects your program", GU and ISRT, p.253).
//! * POS=M where it is not built, or not supported by IMS (HSAM), is refused at schedule.

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::sync::Arc;

const RT: Runtime = Runtime::ASCII_BE;

fn dbd(name: &str, segs: &[(&str, &str)]) -> String {
    let mut s = format!("         DBD   NAME={name},ACCESS=(HIDAM,VSAM)\n");
    for (seg, parent) in segs {
        s += &format!("         SEGM  NAME={seg},PARENT={parent},BYTES=4\n         FIELD NAME=({seg}KEY,SEQ,U),BYTES=4,START=1\n");
    }
    s
}

fn psb(name: &str, dbd: &str, segs: &[(&str, &str)]) -> String {
    let mut s = String::new();
    for pos in ["S", "M"] {
        s += &format!("         PCB   TYPE=DB,DBDNAME={dbd},PROCOPT=AP,KEYLEN=16,POS={pos}\n");
        for (seg, parent) in segs {
            s += &format!("         SENSEG NAME={seg},PARENT={parent}\n");
        }
    }
    s + &format!("         PSBGEN LANG=COBOL,PSBNAME={name}\n")
}

/// Figure 56: A over B and C, C over D and E.
const FIG56: &[(&str, &str)] = &[("A", "0"), ("B", "A"), ("C", "A"), ("D", "C"), ("E", "C")];
/// Figure 55: A over B and E, B over C and D, E over F.
const FIG55: &[(&str, &str)] = &[("A", "0"), ("B", "A"), ("C", "B"), ("D", "B"), ("E", "A"), ("F", "E")];

struct Run {
    sys: System,
    prog: Program,
    masks: Vec<Vec<u8>>,
}

/// An SSA: `A` unqualified, `A=A1` qualified on the key, a `*` part for command codes.
fn ssa(s: &str) -> Vec<u8> {
    let (name, key) = match s.split_once('=') {
        Some((n, k)) => (n, Some(k)),
        None => (s, None),
    };
    let (seg, cc) = match name.split_once('*') {
        Some((n, c)) => (n, Some(c)),
        None => (name, None),
    };
    let mut out = format!("{seg:<8}");
    if let Some(c) = cc {
        out += &format!("*{c}");
    }
    match key {
        Some(k) => out += &format!("({:<8}= {k:<4})", format!("{seg}KEY")),
        None if cc.is_none() => out.push(' '),
        None => {}
    }
    out.into_bytes()
}

impl Run {
    fn new(name: &str, segs: &[(&str, &str)], records: &[&str]) -> Run {
        let v: Arc<dyn Vfs> = SimVfs::new(5);
        let mut sys = System::open(v, "mp", Options::tiny()).unwrap();
        sys.define_dbd(&dbd("POSDB", segs)).unwrap();
        sys.define_psb(&psb(name, "POSDB", segs)).unwrap();
        let prog = sys.schedule(name, RT).unwrap();
        let masks = (0..prog.pcb_count())
            .map(|i| {
                let mut m = vec![0u8; prog.mask_len(PcbRef::Db(i))];
                prog.init_mask(PcbRef::Db(i), &mut m);
                m
            })
            .collect();
        let mut r = Run { sys, prog, masks };
        // Each record: a path of keys from the root, as "A1/C11/D111".
        for rec in records {
            let keys: Vec<&str> = rec.split('/').collect();
            let mut ssas: Vec<String> = keys[..keys.len() - 1].iter().map(|k| format!("{}={k}", &k[..1])).collect();
            let last = keys[keys.len() - 1];
            ssas.push(last[..1].to_string());
            let refs: Vec<&str> = ssas.iter().map(|s| s.as_str()).collect();
            let (st, _) = r.call(0, "ISRT", &refs, last);
            assert_eq!(st, Status::OK, "load {rec}");
        }
        r.sync();
        r
    }

    fn call(&mut self, p: usize, func: &str, ssas: &[&str], data: &str) -> (Status, String) {
        let ssas: Vec<Vec<u8>> = ssas.iter().map(|s| ssa(s)).collect();
        let refs: Vec<&[u8]> = ssas.iter().map(|s| s.as_slice()).collect();
        let mut io = vec![b' '; 16];
        io[..data.len()].copy_from_slice(data.as_bytes());
        let st = self.prog.call(&mut self.sys, format!("{func:<4}").as_bytes(), PcbRef::Db(p), &mut self.masks[p], &mut io, &refs);
        (st, String::from_utf8_lossy(&io[..4]).trim_end().to_string())
    }

    /// The segment a retrieval returned, or "Not found" (GE, GB) as Table 41 writes it.
    fn get(&mut self, p: usize, func: &str, ssas: &[&str]) -> String {
        let (st, io) = self.call(p, func, ssas, "");
        match st {
            Status::OK | Status::GA | Status::GK => io,
            Status::GE | Status::GB => "Not found".into(),
            other => panic!("{func} {ssas:?}: status {other:?} ({:?})", self.prog.last_error()),
        }
    }

    /// The call is refused (AO) and the reason contains `what`.
    fn refused(&mut self, p: usize, func: &str, ssas: &[&str], what: &str) {
        let (st, _) = self.call(p, func, ssas, "");
        assert_eq!(st, Status::AO, "{func} {ssas:?}");
        let e = self.prog.last_error().unwrap_or_default().to_string();
        assert!(e.contains(what), "{e}");
    }

    fn sync(&mut self) {
        self.prog.sync_point(&mut self.sys).unwrap();
    }

    fn key(&self, p: usize) -> String {
        let m = &self.masks[p];
        let n = RT.read_fullword(&m[28..32]) as usize;
        String::from_utf8_lossy(&m[36..36 + n]).into_owned()
    }
}

/// Figure 56, with A3 for "next A".
const FIG56_DATA: &[&str] = &[
    "A1",
    "A1/B11",
    "A1/B12",
    "A1/B13",
    "A1/C11",
    "A1/C11/D111",
    "A1/C11/D112",
    "A1/C11/E111",
    "A1/C11/E112",
    "A1/C12",
    "A1/C12/E121",
    "A1/C13",
    "A2",
    "A2/B21",
    "A2/B22",
    "A2/B23",
    "A2/C21",
    "A2/C21/D221",
    "A2/C21/E221",
    "A3",
    "A3/C31",
    "A3/C31/E311",
];

/// Table 41: each row is (call, SSA, single, multiple).
fn table41(rows: &[(&str, &str, &str, &str)]) {
    let mut r = Run::new("T41", FIG56, FIG56_DATA);
    for (pcb, col) in [(0, 2), (1, 3)] {
        for row in rows {
            let ssa = row.1;
            let ssas: Vec<&str> = if ssa.is_empty() { vec![] } else { vec![ssa] };
            let got = r.get(pcb, row.0, &ssas);
            let want = if col == 2 { row.2 } else { row.3 };
            // "C under next A": the first C of A3.
            let want = match want {
                "C under next A" => "C31",
                "E under next A" => "E311",
                w => w,
            };
            assert_eq!(got, want, "{} {ssa} with POS={}", row.0, if pcb == 0 { "S" } else { "M" });
        }
    }
}

#[test]
fn table_41_example_1() {
    table41(&[
        ("GU", "A=A1", "A1", "A1"),
        ("GNP", "B", "B11", "B11"),
        ("GNP", "C", "C11", "C11"),
        ("GNP", "B", "Not found", "B12"),
        ("GNP", "C", "C12", "C12"),
        ("GNP", "B", "Not found", "B13"),
        ("GNP", "C", "C13", "C13"),
        ("GNP", "B", "Not found", "Not found"),
        ("GNP", "C", "Not found", "Not found"),
    ]);
}

#[test]
fn table_41_example_2() {
    table41(&[("GU", "A=A1", "A1", "A1"), ("GN", "B", "B11", "B11"), ("GN", "C", "C11", "C11"), ("GN", "B", "B21", "B12"), ("GN", "C", "C21", "C12")]);
}

#[test]
fn table_41_example_3() {
    table41(&[("GU", "A=A1", "A1", "A1"), ("GN", "C", "C11", "C11"), ("GN", "B", "B21", "B11"), ("GN", "B", "B22", "B12"), ("GN", "C", "C21", "C12")]);
}

#[test]
fn table_41_example_4() {
    table41(&[
        ("GU", "A=A1", "A1", "A1"),
        ("GN", "B", "B11", "B11"),
        ("GN", "C", "C11", "C11"),
        ("GN", "D", "D111", "D111"),
        ("GN", "E", "E111", "E111"),
        ("GN", "B", "B21", "B12"),
        ("GN", "D", "D221", "D112"),
        ("GN", "C", "C under next A", "C12"),
        ("GN", "E", "E under next A", "E121"),
    ]);
}

/// Figure 55, with C112 (the figure shows it) and a second record for the reset.
const FIG55_DATA: &[&str] =
    &["A1", "A1/B11", "A1/B11/C111", "A1/B11/C112", "A1/B11/D111", "A1/B12", "A1/B13", "A1/E11", "A1/E11/F111", "A2", "A2/B21", "A2/E21"];

#[test]
fn positions_on_the_same_level_are_kept() {
    // p.250-251: after GU A1/B11/C111 and GN E11, single positioning cancels B11 and C111,
    // multiple positioning keeps them: the next GN C continues under B11.
    let mut r = Run::new("F55", FIG55, FIG55_DATA);
    assert_eq!(r.get(1, "GU", &["A=A1", "B=B11", "C=C111"]), "C111");
    assert_eq!(r.get(1, "GN", &["E=E11"]), "E11");
    assert_eq!(r.get(1, "GN", &["C"]), "C112");
    assert_eq!(r.key(1), "A1  B11 C112");
    assert_eq!(r.get(0, "GU", &["A=A1", "B=B11", "C=C111"]), "C111");
    assert_eq!(r.get(0, "GN", &["E=E11"]), "E11");
    assert_eq!(r.get(0, "GN", &["C"]), "Not found");
}

#[test]
fn unqualified_calls_and_the_unpredictable_cases() {
    let mut r = Run::new("F55", FIG55, FIG55_DATA);
    // Rule 1: the unqualified GN goes on from the last call's position (E11).
    assert_eq!(r.get(1, "GU", &["A=A1"]), "A1");
    assert_eq!(r.get(1, "GN", &["B"]), "B11");
    assert_eq!(r.get(1, "GN", &["E"]), "E11");
    assert_eq!(r.get(1, "GN", &[]), "F111");
    // Rule 2: a qualified call in another path is unpredictable: refused.
    r.refused(1, "GN", &["B"], "rule 2");
    // The refused call changed nothing; in the same path a call goes on.
    assert_eq!(r.get(1, "GU", &["A=A1", "E=E11"]), "E11");
    r.refused(1, "GN", &["B"], "rule 2");
    // A GU for the root resets every position.
    assert_eq!(r.get(1, "GU", &["A=A1"]), "A1");
    assert_eq!(r.get(1, "GN", &["B"]), "B11");

    // Rule 3: E11 is held where the unqualified GN could reach: refused.
    assert_eq!(r.get(1, "GU", &["A=A1"]), "A1");
    assert_eq!(r.get(1, "GN", &["E"]), "E11");
    assert_eq!(r.get(1, "GN", &["D"]), "D111");
    assert_eq!(r.get(1, "GN", &["B"]), "B12");
    assert_eq!(r.get(1, "GN", &["B"]), "B13");
    r.refused(1, "GN", &[], "rule 3");
    // A GNP stays under its parent (B13), where E11 is not: it ends GE.
    assert_eq!(r.get(1, "GNP", &[]), "Not found");
    // The refused call changed nothing.
    assert_eq!(r.get(1, "GN", &["F"]), "F111");

    // After an unsuccessful call an unqualified GN has no position to start from.
    assert_eq!(r.get(1, "GU", &["A=A1"]), "A1");
    assert_eq!(r.get(1, "GN", &["B=B13"]), "B13");
    assert_eq!(r.get(1, "GNP", &["C"]), "Not found");
    r.refused(1, "GN", &[], "rule 1");
}

#[test]
fn resetting_position() {
    // p.255: with positions on B11 and E11, a GU for root A1 cancels them; a path call GU
    // for A1 does not; a GU for A2 goes to the next record.
    let mut r = Run::new("F55", FIG55, FIG55_DATA);
    let at = |r: &mut Run| {
        assert_eq!(r.get(1, "GU", &["A=A1"]), "A1");
        assert_eq!(r.get(1, "GN", &["B"]), "B11");
        assert_eq!(r.get(1, "GN", &["E"]), "E11");
    };
    at(&mut r);
    assert_eq!(r.get(1, "GU", &["A=A1"]), "A1");
    assert_eq!(r.get(1, "GN", &["B"]), "B11");
    at(&mut r);
    assert_eq!(r.get(1, "GU", &["A*D=A1"]), "A1");
    assert_eq!(r.get(1, "GN", &["B"]), "B12");
    at(&mut r);
    assert_eq!(r.get(1, "GU", &["A=A2"]), "A2");
    assert_eq!(r.get(1, "GN", &["B"]), "B21");
    // A path call GU of another root: the page gives the case for the same root only.
    at(&mut r);
    r.refused(1, "GU", &["A*D=A2"], "path call GU");
    assert_eq!(r.get(1, "GN", &["B"]), "B12");
    // A sync point cancels position (Application Programming, chapter 15, p.241).
    at(&mut r);
    r.sync();
    assert_eq!(r.get(1, "GN", &["E"]), "E11");
    assert_eq!(r.get(1, "GN", &["B"]), "B11");
}

#[test]
fn gu_and_isrt_take_missing_levels_from_the_position_at_each_level() {
    let mut r = Run::new("T41", FIG56, FIG56_DATA);
    // Position on C12 in the C path, then on B11 in the B path (single positioning moves on
    // to B21).
    for (p, b) in [(0, "B21"), (1, "B11")] {
        assert_eq!(r.get(p, "GU", &["A=A1"]), "A1");
        assert_eq!(r.get(p, "GN", &["C"]), "C11");
        assert_eq!(r.get(p, "GN", &["C"]), "C12");
        assert_eq!(r.get(p, "GN", &["B"]), b);
    }
    // GU E: A and C missing. Multiple positioning qualifies them from A1 and C12.
    assert_eq!(r.get(1, "GU", &["E"]), "E121");
    assert_eq!(r.key(1), "A1  C12 E121");
    // Single positioning holds B21 under A2: there is no position at C (unqualified), and
    // "If the SSA for the root level is missing, and IMS has position established on a
    // root, IMS does not move from that root" (Application Programming APIs, IMS 15.5,
    // "GU/GHU call",
    // https://www.ibm.com/docs/en/SSEPH2_15.5.0/com.ibm.ims155.doc.apr/ims_gughucall.htm).
    assert_eq!(r.get(0, "GU", &["E"]), "E221");
    // A missing level between two SSAs where a position is held: refused.
    r.refused(1, "GU", &["A=A1", "E"], "no SSA for C");
    // ISRT E with A and C missing: under C12, the position in the C path.
    assert_eq!(r.get(1, "GN", &["B"]), "B12");
    assert_eq!(r.call(1, "ISRT", &["E"], "E122").0, Status::OK);
    assert_eq!(r.key(1), "A1  C12 E122");
    assert_eq!(r.get(1, "GNP", &["E"]), "Not found");
    assert_eq!(r.get(1, "GU", &["A=A1", "C=C12", "E=E122"]), "E122");
    // With no position at a missing level the level is unqualified: after a reset, GU E
    // finds the first E of the database.
    r.sync();
    assert_eq!(r.get(1, "GU", &["E"]), "E111");
}

#[test]
fn dlet_drops_the_positions_under_the_deleted_segment() {
    let mut r = Run::new("T41", FIG56, FIG56_DATA);
    assert_eq!(r.get(1, "GU", &["A=A1"]), "A1");
    assert_eq!(r.get(1, "GN", &["B"]), "B11");
    assert_eq!(r.get(1, "GN", &["D"]), "D111");
    assert_eq!(r.get(1, "GHN", &["C"]), "C12");
    // C12 replaced, C11 deleted with D111: the B path keeps B11.
    assert_eq!(r.call(1, "REPL", &[], "C12").0, Status::OK);
    assert_eq!(r.get(1, "GHU", &["A=A1", "C=C11"]), "C11");
    assert_eq!(r.call(1, "DLET", &[], "C11").0, Status::OK);
    assert_eq!(r.get(1, "GN", &["B"]), "B12");
    assert_eq!(r.get(1, "GN", &["C"]), "C12");
    assert_eq!(r.get(1, "GN", &["E"]), "E121");
}

#[test]
fn pos_m_is_refused_where_it_is_not_built() {
    // HSAM: IMS does not support multiple positioning (Application Programming APIs, "DB PCB
    // statement", POS=, p.678).
    let v: Arc<dyn Vfs> = SimVfs::new(7);
    let mut sys = System::open(v, "mp", Options::tiny()).unwrap();
    sys.define_dbd("         DBD   NAME=SEQDB,ACCESS=HSAM\n         DATASET DD1=SEQIN,DD2=SEQOUT\n         SEGM  NAME=R,PARENT=0,BYTES=4\n         FIELD NAME=(RKEY,SEQ,U),BYTES=4,START=1\n")
        .unwrap();
    sys.define_psb("         PCB   TYPE=DB,DBDNAME=SEQDB,PROCOPT=G,KEYLEN=4,POS=M\n         SENSEG NAME=R,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=SEQM\n")
        .unwrap();
    let e = sys.schedule("SEQM", RT).err().expect("refused").to_string();
    assert!(e.contains("POS=M") && e.contains("HSAM"), "{e}");
}
