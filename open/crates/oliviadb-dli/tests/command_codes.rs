// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Command codes A, G and O (Application Programming APIs, IMS 15.5, "Command code
//! reference", Tables 56 and 57, p.201-202; "A command code", p.202; "G command code",
//! p.206; "O command code", p.207). Expected results follow the manual's rules: A clears
//! position so the GN starts at the beginning of the database; G searches without
//! randomizing, in sequence from the current position; O addresses data by its 1-based
//! position in the physical segment and its length, given as two 4-byte binary values in
//! place of a field name (or names a field). A and G belong to GN and GHN only.

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::ebcdic::Charset;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::sync::Arc;

const DBD: &str = "         DBD   NAME=LABDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=LAB,PARENT=0,BYTES=32
         FIELD NAME=(LABNO,SEQ,U),BYTES=4,START=1,TYPE=C
         FIELD NAME=CITY,BYTES=10,START=5,TYPE=C
         FIELD NAME=STATE,BYTES=2,START=30,TYPE=C
         DBDGEN
         FINISH
         END
";

const HDAM: &str = "         DBD   NAME=HASHDB,ACCESS=(HDAM,VSAM),RMNAME=(OLVHASH1,2,40)
         SEGM  NAME=ROOT,PARENT=0,BYTES=8
         FIELD NAME=(RKEY,SEQ,U),BYTES=4,START=1,TYPE=C
         DBDGEN
         FINISH
         END
";

const PSB: &str = "         PCB   TYPE=DB,DBDNAME=LABDB,PROCOPT=A,KEYLEN=4
         SENSEG NAME=LAB,PARENT=0
         PCB   TYPE=DB,DBDNAME=HASHDB,PROCOPT=A,KEYLEN=4
         SENSEG NAME=ROOT,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=CCPSB
         END
";

struct Run {
    prog: Program,
    rt: Runtime,
    pcbs: Vec<Vec<u8>>,
}

/// ASCII text to program bytes; bytes below X'20' are raw (binary values).
fn text(cs: Charset, s: &[u8]) -> Vec<u8> {
    s.iter().map(|&b| if !(0x20..0x80).contains(&b) { b } else { cs.encode_byte(b) }).collect()
}

impl Run {
    fn new(sys: &mut System, rt: Runtime) -> Run {
        let prog = sys.schedule("CCPSB", rt).unwrap();
        let mut pcbs = vec![];
        for i in 0..prog.pcb_count() {
            let mut m = vec![0u8; prog.mask_len(PcbRef::Db(i))];
            prog.init_mask(PcbRef::Db(i), &mut m);
            pcbs.push(m);
        }
        Run { prog, rt, pcbs }
    }

    fn call(&mut self, sys: &mut System, p: usize, func: &str, ssas: &[&[u8]], io: &[u8]) -> (Status, Vec<u8>) {
        let cs = self.rt.charset;
        let f = cs.encode(format!("{func:<4}").as_bytes());
        let ssas: Vec<Vec<u8>> = ssas.iter().map(|s| text(cs, s)).collect();
        let refs: Vec<&[u8]> = ssas.iter().map(|s| s.as_slice()).collect();
        let mut area = vec![cs.space(); 40];
        let io = text(cs, io);
        area[..io.len()].copy_from_slice(&io);
        let st = self.prog.call(sys, &f, PcbRef::Db(p), &mut self.pcbs[p], &mut area, &refs);
        (st, area)
    }

    /// The key feedback (the root key), as text.
    fn key(&self, p: usize) -> String {
        let m = &self.pcbs[p];
        let n = self.rt.read_fullword(&m[28..32]) as usize;
        String::from_utf8_lossy(&self.rt.charset.decode(&m[36..36 + n])).into_owned()
    }
}

fn lab(no: &str, city: &str, state: &str) -> Vec<u8> {
    format!("{no:<4}{city:<10}{:<15}{state:<2} ", "").into_bytes()
}

fn system(rt: Runtime) -> (System, Run) {
    let v: Arc<dyn Vfs> = SimVfs::new(3);
    let mut sys = System::open(v, "cc", Options::tiny()).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys.define_dbd(HDAM).unwrap();
    sys.define_psb(PSB).unwrap();
    let mut r = Run::new(&mut sys, rt);
    for (no, city, st) in [("L001", "SAN JOSE", "CA"), ("L002", "ARMONK", "NY"), ("L003", "AUSTIN", "TX"), ("L004", "SAN MATEO", "CA")] {
        assert_eq!(r.call(&mut sys, 0, "ISRT", &[b"LAB      "], &lab(no, city, st)).0, Status::OK);
    }
    for k in 0..12 {
        assert_eq!(r.call(&mut sys, 1, "ISRT", &[b"ROOT     "], format!("K{k:03}DATA").as_bytes()).0, Status::OK);
    }
    (sys, r)
}

/// Position and length as two 4-byte binary values in the runtime's byte order.
fn pos_len(rt: Runtime, pos: u32, len: u32) -> Vec<u8> {
    let mut v = vec![];
    for x in [pos, len] {
        v.extend_from_slice(&if rt.big_endian { x.to_be_bytes() } else { x.to_le_bytes() });
    }
    v
}

#[test]
fn o_qualifies_by_position_and_length_or_by_field_name() {
    for rt in [Runtime::EBCDIC, Runtime::ASCII_LE] {
        let (mut sys, mut r) = system(rt);
        // STATE is at 30 for 2 bytes: by position it finds what by name it finds.
        let by_pos = |state: &str| [b"LAB     *O(".to_vec(), pos_len(rt, 30, 2), format!("= {state})").into_bytes()].concat();
        let (st, io) = r.call(&mut sys, 0, "GU", &[&by_pos("NY")], b"");
        assert_eq!(st, Status::OK);
        assert_eq!(r.key(0), "L002");
        assert!(String::from_utf8_lossy(&rt.charset.decode(&io)).starts_with("L002ARMONK"));
        let mut by_pos_keys = vec![];
        let (mut st, _) = r.call(&mut sys, 0, "GU", &[&by_pos("CA")], b"");
        while st == Status::OK {
            by_pos_keys.push(r.key(0));
            st = r.call(&mut sys, 0, "GN", &[&by_pos("CA")], b"").0;
        }
        let mut by_name_keys = vec![];
        let (mut st2, _) = r.call(&mut sys, 0, "GU", &[b"LAB     *O(STATE   = CA)"], b"");
        while st2 == Status::OK {
            by_name_keys.push(r.key(0));
            st2 = r.call(&mut sys, 0, "GN", &[b"LAB     *O(STATE   = CA)"], b"").0;
        }
        assert_eq!(by_pos_keys, ["L001", "L004"]);
        assert_eq!(by_name_keys, by_pos_keys);
        assert_eq!(st, st2);
        // Data no field names: the city's first three bytes at 5.
        let (st, _) = r.call(&mut sys, 0, "GU", &[&[b"LAB     *O(".to_vec(), pos_len(rt, 5, 3), b"= AUS)".to_vec()].concat()], b"");
        assert_eq!((st, r.key(0)), (Status::OK, "L003".to_string()));
        // Position 0, a length of 0, or past the segment's 32 bytes: refused.
        for (p, l) in [(0, 2), (30, 0), (31, 3)] {
            let ssa = [b"LAB     *O(".to_vec(), pos_len(rt, p, l), b"= ".to_vec(), vec![b'X'; l as usize], b")".to_vec()].concat();
            assert_eq!(r.call(&mut sys, 0, "GU", &[&ssa], b"").0, Status::AJ, "{p} {l}");
        }
        // Without O, the same bytes are an unknown field name.
        let ssa = [b"LAB     (".to_vec(), pos_len(rt, 30, 2), b"= CA)".to_vec()].concat();
        assert_eq!(r.call(&mut sys, 0, "GU", &[&ssa], b"").0, Status::AK);
    }
}

#[test]
fn a_starts_a_gn_at_the_beginning_of_the_database() {
    let (mut sys, mut r) = system(Runtime::EBCDIC);
    assert_eq!(r.call(&mut sys, 0, "GU", &[b"LAB     (LABNO   = L004)"], b"").0, Status::OK);
    // From L004 a GN for NY finds nothing further on.
    assert_ne!(r.call(&mut sys, 0, "GN", &[b"LAB     (STATE   = NY)"], b"").0, Status::OK);
    assert_eq!(r.call(&mut sys, 0, "GU", &[b"LAB     (LABNO   = L004)"], b"").0, Status::OK);
    // With A it starts at the beginning and finds L002.
    assert_eq!(r.call(&mut sys, 0, "GN", &[b"LAB     *A(STATE   = NY)"], b"").0, Status::OK);
    assert_eq!(r.key(0), "L002");
    // A and G belong to GN and GHN (Table 57).
    assert_eq!(r.call(&mut sys, 0, "GHN", &[b"LAB     *A(STATE   = TX)"], b"").0, Status::OK);
    assert_eq!(r.key(0), "L003");
    for f in ["GU", "GNP", "ISRT"] {
        assert_eq!(r.call(&mut sys, 0, f, &[b"LAB     *A(STATE   = TX)"], b"").0, Status::AJ, "{f} A");
        assert_eq!(r.call(&mut sys, 0, f, &[b"LAB     *G(STATE   = TX)"], b"").0, Status::AJ, "{f} G");
    }
}

#[test]
fn g_searches_the_randomized_roots_in_sequence() {
    let (mut sys, mut r) = system(Runtime::EBCDIC);
    // The roots in the order GN visits them (by block and anchor point), from the first.
    let mut order = vec![];
    let (mut st, _) = r.call(&mut sys, 1, "GU", &[b"ROOT     "], b"");
    while st == Status::OK {
        order.push(r.key(1));
        st = r.call(&mut sys, 1, "GN", &[b"ROOT     "], b"").0;
    }
    assert_eq!(order.len(), 12);
    // Positioned on the fourth root, G searches on from there: a root further on is found,
    // one passed already is not (the search runs to the end of the database).
    let at = |r: &mut Run, sys: &mut System, k: &str| {
        let ssa = format!("ROOT    (RKEY    = {k})");
        assert_eq!(r.call(sys, 1, "GU", &[ssa.as_bytes()], b"").0, Status::OK);
    };
    at(&mut r, &mut sys, &order[3]);
    let ahead = format!("ROOT    *G(RKEY    = {})", order[8]);
    assert_eq!(r.call(&mut sys, 1, "GN", &[ahead.as_bytes()], b"").0, Status::OK);
    assert_eq!(r.key(1), order[8]);
    at(&mut r, &mut sys, &order[3]);
    at(&mut r, &mut sys, &order[3]);
    let behind = format!("ROOT    *G(RKEY    = {})", order[1]);
    assert_ne!(r.call(&mut sys, 1, "GN", &[behind.as_bytes()], b"").0, Status::OK);
    // With A as well, the sequential search starts at the beginning: found.
    let both = format!("ROOT    *AG(RKEY    = {})", order[1]);
    assert_eq!(r.call(&mut sys, 1, "GN", &[both.as_bytes()], b"").0, Status::OK);
    assert_eq!(r.key(1), order[1]);
}

/// RLSE on a DB PCB (Application Programming APIs, IMS 15.5, "RLSE call", p.30): blank
/// status, and "all database position information is lost": an unqualified GN then starts
/// at the beginning of the database again.
#[test]
fn rlse_loses_the_pcbs_position() {
    let (mut sys, mut r) = system(Runtime::EBCDIC);
    assert_eq!(r.call(&mut sys, 0, "GU", &[b"LAB     (LABNO   = L003)"], b"").0, Status::OK);
    assert_eq!(r.call(&mut sys, 0, "RLSE", &[], b"").0, Status::OK);
    assert_eq!(r.call(&mut sys, 0, "GN", &[], b"").0, Status::OK);
    assert_eq!(r.key(0), "L001");
}
