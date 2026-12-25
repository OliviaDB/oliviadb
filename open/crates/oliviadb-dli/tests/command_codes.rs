// SPDX-License-Identifier: Apache-2.0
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

const NOTES: &str = "         DBD   NAME=NOTEDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=CUST,PARENT=0,BYTES=8
         FIELD NAME=(CUSTNO,SEQ,U),BYTES=4,START=1,TYPE=C
         SEGM  NAME=NOTE,PARENT=CUST,BYTES=8
         SEGM  NAME=LINE,PARENT=NOTE,BYTES=8
         DBDGEN
         FINISH
         END
";

const NOTEPSB: &str = "         PCB   TYPE=DB,DBDNAME=NOTEDB,PROCOPT=A,KEYLEN=4
         SENSEG NAME=CUST,PARENT=0
         SENSEG NAME=NOTE,PARENT=CUST
         SENSEG NAME=LINE,PARENT=NOTE
         PSBGEN LANG=COBOL,PSBNAME=CCPSB
         END
";

/// "Using the V command code on an SSA is similar to using a U command code in that SSA and all
/// preceding SSA", and V and U apply to ISRT (Command code reference, IMS 13,
/// https://www.ibm.com/docs/en/SSEPH2_13.1.0/com.ibm.ims13.doc.apr/ims_cmdcodref.htm): an ISRT
/// under NOTE*V or NOTE*U inserts under the NOTE the position is on, not under the first one.
#[test]
fn isrt_under_the_current_position_with_u_and_v() {
    for code in ["V", "U"] {
        let v: Arc<dyn Vfs> = SimVfs::new(3);
        let mut sys = System::open(v, "cc", Options::tiny()).unwrap();
        sys.define_dbd(NOTES).unwrap();
        sys.define_psb(NOTEPSB).unwrap();
        let mut r = Run::new(&mut sys, Runtime::EBCDIC);
        let mut ok = |sys: &mut System, f: &str, ssas: &[&[u8]], io: &[u8]| {
            let (st, out) = r.call(sys, 0, f, ssas, io);
            assert!(st == Status::OK || st.0 == *b"GK" || st.0 == *b"GA", "{code}: {f} {st:?}");
            String::from_utf8_lossy(&Runtime::EBCDIC.charset.decode(&out[..8])).trim_end().to_string()
        };
        let cust: &[u8] = b"CUST    (CUSTNO   =C001)";
        ok(&mut sys, "ISRT", &[b"CUST     "], b"C001    ");
        ok(&mut sys, "ISRT", &[cust, b"NOTE     "], b"first   ");
        ok(&mut sys, "ISRT", &[cust, b"NOTE     "], b"second  ");
        ok(&mut sys, "GU", &[cust], b"");
        ok(&mut sys, "GN", &[b"NOTE     "], b"");
        assert_eq!(ok(&mut sys, "GN", &[b"NOTE     "], b""), "second");
        let note = format!("NOTE    *{code} ");
        ok(&mut sys, "ISRT", &[note.as_bytes(), b"LINE     "], b"new line");
        ok(&mut sys, "GU", &[cust], b"");
        assert_eq!(ok(&mut sys, "GN", &[b"LINE     "], b""), "new line", "{code}");
        // The line is under the second NOTE: the get under it finds it.
        ok(&mut sys, "GU", &[cust], b"");
        assert_eq!(ok(&mut sys, "GN", &[b"NOTE     "], b""), "first");
        let (st, _) = r.call(&mut sys, 0, "GNP", &[b"LINE     "], b"");
        assert_eq!(st.0, *b"GE", "{code}: the first NOTE has no LINE");
    }
}

/// CUST C001 and C002, each with the NOTEs "first" and "second" (no sequence field).
fn notes(seed: u64) -> (System, Run) {
    let v: Arc<dyn Vfs> = SimVfs::new(seed);
    let mut sys = System::open(v, "cc", Options::tiny()).unwrap();
    sys.define_dbd(NOTES).unwrap();
    sys.define_psb(NOTEPSB).unwrap();
    let mut r = Run::new(&mut sys, Runtime::EBCDIC);
    load_notes(&mut sys, &mut r);
    (sys, r)
}

fn load_notes(sys: &mut System, r: &mut Run) {
    for c in ["C001", "C002"] {
        assert_eq!(r.call(sys, 0, "ISRT", &[b"CUST     "], format!("{c}    ").as_bytes()).0, Status::OK);
        let cust = format!("CUST    (CUSTNO   ={c})");
        for n in ["first   ", "second  "] {
            assert_eq!(r.call(sys, 0, "ISRT", &[cust.as_bytes(), b"NOTE     "], n.as_bytes()).0, Status::OK);
        }
    }
}

/// Position on the second NOTE of a customer, through GU and two GNPs.
fn on_second_note(sys: &mut System, r: &mut Run, cust: &str) {
    let ssa = format!("CUST    (CUSTNO   ={cust})");
    assert_eq!(r.call(sys, 0, "GU", &[ssa.as_bytes()], b"").0, Status::OK);
    for _ in 0..2 {
        assert_eq!(r.call(sys, 0, "GNP", &[b"NOTE     "], b"").0, Status::OK);
    }
}

/// Where the line went: (customer, which of its notes), by reading under every NOTE.
fn placed(sys: &mut System, r: &mut Run) -> Vec<(String, usize)> {
    let mut found = vec![];
    for c in ["C001", "C002"] {
        let ssa = format!("CUST    (CUSTNO   ={c})");
        for n in 1..=2 {
            assert_eq!(r.call(sys, 0, "GU", &[ssa.as_bytes()], b"").0, Status::OK);
            if (0..n).any(|_| r.call(sys, 0, "GNP", &[b"NOTE     "], b"").0 != Status::OK) {
                break;
            }
            // The LINEs of this NOTE only: U on the NOTE SSA.
            let under: [&[u8]; 3] = [b"CUST    *U ", b"NOTE    *U ", b"LINE     "];
            if r.call(sys, 0, "GN", &under, b"").0 == Status::OK {
                found.push((c.to_string(), n));
            }
        }
    }
    found
}

/// ISRT with U and V where only part of the path has a position. V "use[s] the position that is
/// established at that level and above as a qualification" and "is ignored for that level and for
/// any higher level that contains a qualified SSA" (Command code reference, "V command code"); an
/// unqualified SSA without a position is satisfied by the first occurrence, a missing position is
/// no error (Application Programming APIs, IMS 15, "ISRT call", "Mix qualified and unqualified
/// SSA").
#[test]
fn isrt_with_u_and_v_where_the_position_is_partial() {
    let c1: &[u8] = b"CUST    (CUSTNO   =C001)";
    let line = b"new line";
    let isrt = |sys: &mut System, r: &mut Run, ssas: &[&[u8]]| {
        assert_eq!(r.call(sys, 0, "ISRT", ssas, line).0, Status::OK, "{}", String::from_utf8_lossy(&ssas.concat()))
    };
    let at = |c: &str, n: usize| vec![(c.to_string(), n)];

    // The position is on C002 but on none of its NOTEs (after a not-found call): V still keeps
    // the customer.
    let (mut sys, mut r) = notes(11);
    assert_eq!(r.call(&mut sys, 0, "GU", &[b"CUST    (CUSTNO   =C002)", b"NOTE     ", b"LINE     "], b"").0, Status::GE);
    assert_eq!(r.call(&mut sys, 0, "GU", &[b"CUST    (CUSTNO   =C002)"], b"").0, Status::OK);
    isrt(&mut sys, &mut r, &[b"CUST     ", b"NOTE    *V ", b"LINE     "]);
    assert_eq!(placed(&mut sys, &mut r), at("C002", 1));

    // A qualified customer and the position under it: V on the NOTE holds.
    let (mut sys, mut r) = notes(12);
    on_second_note(&mut sys, &mut r, "C001");
    isrt(&mut sys, &mut r, &[c1, b"NOTE    *V ", b"LINE     "]);
    assert_eq!(placed(&mut sys, &mut r), at("C001", 2));

    // V on the segment being inserted covers the levels above it.
    let (mut sys, mut r) = notes(13);
    on_second_note(&mut sys, &mut r, "C002");
    isrt(&mut sys, &mut r, &[b"NOTE     ", b"LINE    *V "]);
    assert_eq!(placed(&mut sys, &mut r), at("C002", 2));

    // The position is under another customer than the qualification names: V has no effect.
    for code in ["V", "U"] {
        let (mut sys, mut r) = notes(14);
        on_second_note(&mut sys, &mut r, "C002");
        let note = format!("NOTE    *{code} ");
        isrt(&mut sys, &mut r, &[c1, note.as_bytes(), b"LINE     "]);
        assert_eq!(placed(&mut sys, &mut r), at("C001", 1), "{code}");
    }

    // No position at all (the end of the database was reached): the first occurrence of each
    // unqualified SSA.
    let (mut sys, mut r) = notes(15);
    while r.call(&mut sys, 0, "GN", &[], b"").0 != Status(*b"GB") {}
    isrt(&mut sys, &mut r, &[b"CUST     ", b"NOTE    *V ", b"LINE     "]);
    assert_eq!(placed(&mut sys, &mut r), at("C001", 1));

    // The NOTE the position was on is deleted: the first NOTE left under the same customer.
    let (mut sys, mut r) = notes(16);
    assert_eq!(r.call(&mut sys, 0, "GU", &[b"CUST    (CUSTNO   =C002)"], b"").0, Status::OK);
    assert_eq!(r.call(&mut sys, 0, "GNP", &[b"NOTE     "], b"").0, Status::OK);
    assert_eq!(r.call(&mut sys, 0, "GHNP", &[b"NOTE     "], b"").0, Status::OK);
    assert_eq!(r.call(&mut sys, 0, "DLET", &[], b"second  ").0, Status::OK);
    isrt(&mut sys, &mut r, &[b"CUST     ", b"NOTE    *V ", b"LINE     "]);
    assert_eq!(placed(&mut sys, &mut r), at("C002", 1));
}

/// Position lost: "the CHKP and SYNC (commit point) calls cancel position" and "the ROLS and ROLB
/// calls also cancel your position in the database" (IMS 15, Application Programming), so V has
/// nothing to use and the first occurrences are taken. A not-found GNP keeps the parent's
/// position ("Position after an unsuccessful retrieval or ISRT call").
#[test]
fn isrt_with_v_after_the_position_was_cancelled_or_not_found() {
    let at = |c: &str, n: usize| vec![(c.to_string(), n)];
    let ssas: [&[u8]; 3] = [b"CUST     ", b"NOTE    *V ", b"LINE     "];
    for call in ["CHKP", "ROLB"] {
        let v: Arc<dyn Vfs> = SimVfs::new(21);
        let mut sys = System::open(v, "cc", Options::tiny()).unwrap();
        sys.define_dbd(NOTES).unwrap();
        sys.define_psb(&NOTEPSB.replace("PSBNAME=CCPSB", "PSBNAME=CCPSB,CMPAT=YES")).unwrap();
        sys.dynamic_backout = true;
        let mut r = Run::new(&mut sys, Runtime::EBCDIC);
        let mut io = vec![0u8; r.prog.mask_len(PcbRef::Io)];
        r.prog.init_mask(PcbRef::Io, &mut io);
        load_notes(&mut sys, &mut r);
        let chkp = |sys: &mut System, r: &mut Run, io: &mut Vec<u8>, f: &str| {
            let cs = r.rt.charset;
            let mut id = cs.encode(b"CHKPT001");
            let mut none: [&mut [u8]; 0] = [];
            let mut one: [&mut [u8]; 1] = [&mut id];
            let args: &mut [&mut [u8]] = if f == "CHKP" { &mut one } else { &mut none };
            assert_eq!(r.prog.call_io(sys, &cs.encode(f.as_bytes()), io, args), Status::OK, "{f}");
        };
        chkp(&mut sys, &mut r, &mut io, "CHKP");
        on_second_note(&mut sys, &mut r, "C002");
        chkp(&mut sys, &mut r, &mut io, call);
        assert_eq!(r.call(&mut sys, 0, "ISRT", &ssas, b"new line").0, Status::OK, "{call}");
        assert_eq!(placed(&mut sys, &mut r), at("C001", 1), "{call}");
    }

    // GNP past the last NOTE, and GNP for a LINE when there is none: the parent keeps its
    // position, so the LINE stays in C002. Which NOTE of C002 is not asserted: the manual does
    // not say it for a level the SSAs of the failed call do not qualify.
    for (seed, seg) in [(22, &b"NOTE     "[..]), (23, b"LINE     ")] {
        let (mut sys, mut r) = notes(seed);
        on_second_note(&mut sys, &mut r, "C002");
        assert_eq!(r.call(&mut sys, 0, "GNP", &[seg], b"").0, Status::GE);
        assert_eq!(r.call(&mut sys, 0, "ISRT", &ssas, b"new line").0, Status::OK);
        let found = placed(&mut sys, &mut r);
        assert_eq!(found.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["C002"], "{}", String::from_utf8_lossy(seg));
    }
}
