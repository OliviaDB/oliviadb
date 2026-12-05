// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! OliviaDB's own regression tests of the DL/I layer on a synthetic bank database. They pin
//! engineering properties (ordering, persistence, deletes of subtrees, insert rules,
//! typed qualifications, runtimes).

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::ebcdic::Charset;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::sync::Arc;

const BANK: &str = "         DBD   NAME=BANKDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=CUST,PARENT=0,BYTES=24
         FIELD NAME=(CUSTNO,SEQ,U),BYTES=6,START=1,TYPE=C
         FIELD NAME=CNAME,BYTES=12,START=7,TYPE=C
         FIELD NAME=BRANCH,BYTES=2,START=19,TYPE=C
         FIELD NAME=SCORE,BYTES=2,START=21,TYPE=H
         SEGM  NAME=ACCT,PARENT=CUST,BYTES=16
         FIELD NAME=(ACCTNO,SEQ,U),BYTES=4,START=1,TYPE=C
         FIELD NAME=BAL,BYTES=5,START=5,TYPE=P
         SEGM  NAME=TXN,PARENT=ACCT,BYTES=12
         FIELD NAME=(TDATE,SEQ,M),BYTES=4,START=1,TYPE=C
         FIELD NAME=AMT,BYTES=4,START=5,TYPE=P
         SEGM  NAME=NOTE,PARENT=CUST,BYTES=(30,6),RULES=(,FIRST)
         FIELD NAME=NTEXT,BYTES=20,START=3,TYPE=C
         SEGM  NAME=ADDR,PARENT=CUST,BYTES=10,RULES=(,HERE)
         DBDGEN
         FINISH
         END
";

const PSB_LOAD: &str = "         PCB   TYPE=DB,DBDNAME=BANKDB,PROCOPT=L,KEYLEN=14
         SENSEG NAME=CUST,PARENT=0
         SENSEG NAME=ACCT,PARENT=CUST
         SENSEG NAME=TXN,PARENT=ACCT
         SENSEG NAME=NOTE,PARENT=CUST
         SENSEG NAME=ADDR,PARENT=CUST
         PSBGEN LANG=COBOL,PSBNAME=BANKL,CMPAT=YES
         END
";

const PSB_ALL: &str = "         PCB   TYPE=DB,DBDNAME=BANKDB,PROCOPT=A,KEYLEN=14
         SENSEG NAME=CUST,PARENT=0
         SENSEG NAME=ACCT,PARENT=CUST
         SENSEG NAME=TXN,PARENT=ACCT
         SENSEG NAME=NOTE,PARENT=CUST
         SENSEG NAME=ADDR,PARENT=CUST
         PCB   TYPE=DB,DBDNAME=BANKDB,PROCOPT=G,KEYLEN=10
         SENSEG NAME=CUST,PARENT=0
         SENSEG NAME=ACCT,PARENT=CUST
         PSBGEN LANG=COBOL,PSBNAME=BANKA,CMPAT=YES
         END
";

struct Run {
    prog: Program,
    rt: Runtime,
    pcbs: Vec<Vec<u8>>,
}

impl Run {
    fn new(sys: &mut System, psb: &str, rt: Runtime) -> Run {
        let prog = sys.schedule(psb, rt).unwrap();
        let mut pcbs = vec![];
        for i in 0..prog.pcb_count() {
            let mut m = vec![0u8; prog.mask_len(PcbRef::Db(i))];
            prog.init_mask(PcbRef::Db(i), &mut m);
            pcbs.push(m);
        }
        Run { prog, rt, pcbs }
    }

    /// One call on PCB `p`: SSAs and I/O data written in ASCII, converted to the
    /// program's character set (binary fields given as raw bytes stay raw).
    fn call(&mut self, sys: &mut System, p: usize, func: &str, ssas: &[&[u8]], io: &[u8]) -> (Status, Vec<u8>) {
        let cs = self.rt.charset;
        let f = cs.encode(format!("{func:<4}").as_bytes());
        let ssas: Vec<Vec<u8>> = ssas.iter().map(|s| text(cs, s)).collect();
        let refs: Vec<&[u8]> = ssas.iter().map(|s| s.as_slice()).collect();
        let mut area = vec![cs.space(); 64];
        area[..io.len()].copy_from_slice(io);
        let st = self.prog.call(sys, &f, PcbRef::Db(p), &mut self.pcbs[p], &mut area, &refs);
        (st, area)
    }

    fn kfb(&self, p: usize) -> Vec<u8> {
        let m = &self.pcbs[p];
        let n = self.rt.read_fullword(&m[28..32]) as usize;
        self.rt.charset.decode(&m[36..36 + n])
    }

    fn seg(&self, p: usize) -> String {
        String::from_utf8_lossy(&self.rt.charset.decode(&self.pcbs[p][20..28])).trim_end().to_string()
    }
}

/// ASCII text to program bytes, leaving bytes marked as raw (`\x01`..`\x1f` never
/// appear in test text) untouched: tests pass binary values as raw bytes.
fn text(cs: Charset, s: &[u8]) -> Vec<u8> {
    s.iter().map(|&b| if !(0x20..0x80).contains(&b) { b } else { cs.encode_byte(b) }).collect()
}

fn system(vfs: &Arc<SimVfs>) -> System {
    let v: Arc<dyn Vfs> = vfs.clone();
    let mut sys = System::open(v, "bank", Options::tiny()).unwrap();
    sys.define_dbd(BANK).unwrap();
    sys.define_psb(PSB_LOAD).unwrap();
    sys.define_psb(PSB_ALL).unwrap();
    sys
}

fn cust(no: &str, name: &str, branch: &str, score: i16) -> Vec<u8> {
    let mut v = format!("{no:<6}{name:<12}{branch:<2}").into_bytes();
    v.extend_from_slice(&score.to_be_bytes());
    v.extend_from_slice(b"  ");
    v
}

fn packed(v: i64, len: usize) -> Vec<u8> {
    let digits = format!("{:0w$}", v.unsigned_abs(), w = len * 2 - 1);
    let mut nibbles: Vec<u8> = digits.bytes().map(|d| d - b'0').collect();
    nibbles.push(if v < 0 { 0xD } else { 0xC });
    nibbles.chunks(2).map(|c| (c[0] << 4) | c[1]).collect()
}

fn acct(no: &str, bal: i64) -> Vec<u8> {
    let mut v = no.as_bytes().to_vec();
    v.extend_from_slice(&packed(bal, 5));
    v.extend_from_slice(b"       ");
    v
}

fn load(sys: &mut System, rt: Runtime) {
    let mut r = Run::new(sys, "BANKL", rt);
    let enc = |v: Vec<u8>| -> Vec<u8> { text(rt.charset, &v) };
    for (no, name, br, score) in [("C00010", "ADA", "NY", 700), ("C00020", "BOB", "LA", -5), ("C00030", "CY", "NY", 650)] {
        assert_eq!(r.call(sys, 0, "ISRT", &[b"CUST     "], &enc(cust(no, name, br, score))).0, Status::OK);
        for (a, bal) in [("A001", 1500i64), ("A002", -20)] {
            assert_eq!(r.call(sys, 0, "ISRT", &[b"ACCT     "], &enc(acct(a, bal))).0, Status::OK);
            for d in ["2601", "2601", "2602"] {
                let mut t = d.as_bytes().to_vec();
                t.extend_from_slice(&packed(100, 4));
                t.extend_from_slice(b"    ");
                assert_eq!(r.call(sys, 0, "ISRT", &[b"TXN      "], &enc(t)).0, Status::OK);
            }
        }
    }
    r.prog.terminate(sys).unwrap();
}

#[test]
fn hierarchic_sequence_and_persistence() {
    let vfs = SimVfs::new(1);
    let mut sys = system(&vfs);
    load(&mut sys, Runtime::EBCDIC);
    drop(sys);
    // Reopen: the data and the namespace assignment survive.
    let mut sys = system(&vfs);
    let mut r = Run::new(&mut sys, "BANKA", Runtime::EBCDIC);
    let mut seen = vec![];
    loop {
        let (st, _) = r.call(&mut sys, 0, "GN", &[], &[]);
        if st == Status::GB {
            break;
        }
        assert!(st.is_ok() || st == Status::GA || st == Status::GK, "{st}");
        seen.push((r.seg(0), r.kfb(0)));
    }
    assert_eq!(seen.len(), 3 * (1 + 2 * 4));
    assert_eq!(seen[0], ("CUST".into(), b"C00010".to_vec()));
    assert_eq!(seen[1], ("ACCT".into(), b"C00010A001".to_vec()));
    assert_eq!(seen[2], ("TXN".into(), b"C00010A0012601".to_vec()));
    assert_eq!(seen[3], ("TXN".into(), b"C00010A0012601".to_vec()));
    assert_eq!(seen[4], ("TXN".into(), b"C00010A0012602".to_vec()));
    assert_eq!(seen[5], ("ACCT".into(), b"C00010A002".to_vec()));
    // Fully qualified GU at three levels.
    let (st, io) = r.call(&mut sys, 0, "GU", &[b"CUST    (CUSTNO  = C00020)", b"ACCT    (ACCTNO  = A002)", b"TXN     (TDATE   = 2602)"], &[]);
    assert_eq!(st, Status::OK);
    assert_eq!(r.kfb(0), b"C00020A0022602");
    assert_eq!(&Charset::Ebcdic.decode(&io[..4]), b"2602");
    r.prog.terminate(&mut sys).unwrap();
}

#[test]
fn typed_and_boolean_qualifications() {
    let vfs = SimVfs::new(2);
    let mut sys = system(&vfs);
    load(&mut sys, Runtime::EBCDIC);
    let mut r = Run::new(&mut sys, "BANKA", Runtime::EBCDIC);
    // Fields are compared byte by byte whatever their TYPE= (System Utilities,
    // SC19-3662-04, "FIELD statement", TYPE=, PDF p.136). Packed: the balance -20
    // (X'000000020D') is not below +0 (X'000000000C') bytewise.
    let mut q = b"ACCT    (BAL     < ".to_vec();
    q.extend_from_slice(&packed(0, 5));
    q.push(b')');
    assert_eq!(r.call(&mut sys, 0, "GU", &[&q], &[]).0, Status::GE);
    // Halfword binary: the score -5 (X'FFFB') is above 1000 (X'03E8') bytewise.
    let mut q = b"CUST    (SCORE   > ".to_vec();
    q.extend_from_slice(&1000i16.to_be_bytes());
    q.push(b')');
    assert_eq!(r.call(&mut sys, 0, "GU", &[&q], &[]).0, Status::OK);
    assert_eq!(r.kfb(0), b"C00020");
    // AND binds tighter than OR: (BRANCH = LA & SCORE > 0) | CUSTNO = C00030; the score
    // X'FFFB' is above X'0000'.
    let mut q = b"CUST    (BRANCH  = LA&SCORE   > ".to_vec();
    q.extend_from_slice(&0i16.to_be_bytes());
    q.extend_from_slice(b"|CUSTNO  = C00030)");
    assert_eq!(r.call(&mut sys, 0, "GU", &[&q], &[]).0, Status::OK);
    assert_eq!(r.kfb(0), b"C00020");
    assert_eq!(r.call(&mut sys, 0, "GN", &[&q], &[]).0, Status::OK);
    assert_eq!(r.kfb(0), b"C00030");
    assert_eq!(r.call(&mut sys, 0, "GN", &[&q], &[]).0, Status::GB);
    // Ranges on the key.
    assert_eq!(r.call(&mut sys, 0, "GU", &[b"CUST    (CUSTNO  > C00010&CUSTNO  < C00030)"], &[]).0, Status::OK);
    assert_eq!(r.kfb(0), b"C00020");
    assert_eq!(r.call(&mut sys, 0, "GU", &[b"CUST    (CUSTNO  >=C00031)"], &[]).0, Status::GE);
    r.prog.abort();
}

#[test]
fn updates_deletes_and_units_of_work() {
    let vfs = SimVfs::new(3);
    let mut sys = system(&vfs);
    load(&mut sys, Runtime::EBCDIC);
    let e = |s: &[u8]| Charset::Ebcdic.encode(s);
    let mut r = Run::new(&mut sys, "BANKA", Runtime::EBCDIC);
    // REPL without a hold, with a changed key, then properly.
    assert_eq!(r.call(&mut sys, 0, "REPL", &[], &e(b"C00010NEWNAME")).0, Status::DJ);
    let (st, io) = r.call(&mut sys, 0, "GHU", &[b"CUST    (CUSTNO  = C00010)"], &[]);
    assert_eq!(st, Status::OK);
    let mut changed = io[..24].to_vec();
    changed[..6].copy_from_slice(&e(b"C00099"));
    assert_eq!(r.call(&mut sys, 0, "REPL", &[], &changed).0, Status::DA);
    let (_, io) = r.call(&mut sys, 0, "GHU", &[b"CUST    (CUSTNO  = C00010)"], &[]);
    let mut renamed = io[..24].to_vec();
    renamed[6..18].copy_from_slice(&e(b"ADA LOVELACE"));
    assert_eq!(r.call(&mut sys, 0, "REPL", &[], &renamed).0, Status::OK);
    // DLET of an account removes its transactions; the other PCB sees it at once.
    let (_, io) = r.call(&mut sys, 0, "GHU", &[b"CUST    (CUSTNO  = C00010)", b"ACCT    (ACCTNO  = A001)"], &[]);
    assert_eq!(r.call(&mut sys, 0, "DLET", &[], &io[..16]).0, Status::OK);
    assert_eq!(r.call(&mut sys, 1, "GU", &[b"CUST    (CUSTNO  = C00010)", b"ACCT    (ACCTNO  = A001)"], &[]).0, Status::GE);
    assert_eq!(r.call(&mut sys, 0, "GU", &[b"CUST    (CUSTNO  = C00010)", b"ACCT    (ACCTNO  = A001)", b"TXN      "], &[]).0, Status::GE);
    // PROCOPT=G cannot insert.
    assert_eq!(r.call(&mut sys, 1, "ISRT", &[b"CUST     "], &e(b"C00040")).0, Status::AM);
    // Abort: nothing of this program remains.
    r.prog.abort();
    let mut r = Run::new(&mut sys, "BANKA", Runtime::EBCDIC);
    let (st, io) = r.call(&mut sys, 0, "GU", &[b"CUST    (CUSTNO  = C00010)", b"ACCT    (ACCTNO  = A001)"], &[]);
    assert_eq!(st, Status::OK);
    let _ = io;
    let (_, io) = r.call(&mut sys, 0, "GU", &[b"CUST    (CUSTNO  = C00010)"], &[]);
    assert_eq!(&Charset::Ebcdic.decode(&io[6..18]), b"ADA         ");
    r.prog.terminate(&mut sys).unwrap();
}

#[test]
fn insert_rules_for_twins() {
    let vfs = SimVfs::new(4);
    let mut sys = system(&vfs);
    load(&mut sys, Runtime::ASCII_BE);
    let mut r = Run::new(&mut sys, "BANKA", Runtime::ASCII_BE);
    // NOTE: unkeyed, RULES=FIRST, variable length (LL in front).
    for t in ["first note", "second note", "third note"] {
        let mut v = vec![0u8, 22];
        v.extend_from_slice(format!("{t:<20}").as_bytes());
        assert_eq!(r.call(&mut sys, 0, "ISRT", &[b"CUST    (CUSTNO  = C00020)", b"NOTE     "], &v).0, Status::OK);
    }
    assert_eq!(r.call(&mut sys, 0, "GU", &[b"CUST    (CUSTNO  = C00020)"], &[]).0, Status::OK);
    let mut notes = vec![];
    loop {
        let (st, io) = r.call(&mut sys, 0, "GNP", &[b"NOTE     "], &[]);
        if st != Status::OK {
            assert_eq!(st, Status::GE);
            break;
        }
        assert_eq!(&io[..2], &[0, 22]);
        notes.push(String::from_utf8_lossy(&io[2..22]).trim_end().to_string());
    }
    assert_eq!(notes, ["third note", "second note", "first note"]);
    // TXN: non-unique key, default rule LAST: equal keys keep insertion order.
    let mut t = b"2601".to_vec();
    t.extend_from_slice(&packed(7, 4));
    t.extend_from_slice(b"LAST");
    assert_eq!(r.call(&mut sys, 0, "ISRT", &[b"CUST    (CUSTNO  = C00030)", b"ACCT    (ACCTNO  = A001)", b"TXN      "], &t).0, Status::OK);
    assert_eq!(r.call(&mut sys, 0, "GU", &[b"CUST    (CUSTNO  = C00030)", b"ACCT    (ACCTNO  = A001)"], &[]).0, Status::OK);
    let mut dates = vec![];
    while let (Status::OK, io) = r.call(&mut sys, 0, "GNP", &[], &[]) {
        dates.push(String::from_utf8_lossy(&io[..4]).to_string() + &String::from_utf8_lossy(&io[8..12]));
    }
    assert_eq!(dates, ["2601    ", "2601    ", "2601LAST", "2602    "]);
    // A unique key twice: II, and the PCB names the segment.
    assert_eq!(r.call(&mut sys, 0, "ISRT", &[b"CUST     "], &cust("C00020", "DUP", "NY", 1)).0, Status::II);
    assert_eq!(r.seg(0), "CUST");
    r.prog.terminate(&mut sys).unwrap();
}

#[test]
fn little_endian_runtime_writes_little_endian_fullwords() {
    let vfs = SimVfs::new(5);
    let mut sys = system(&vfs);
    load(&mut sys, Runtime::ASCII_LE);
    let mut r = Run::new(&mut sys, "BANKA", Runtime::ASCII_LE);
    assert_eq!(r.call(&mut sys, 0, "GU", &[b"CUST    (CUSTNO  = C00010)", b"ACCT     "], &[]).0, Status::OK);
    assert_eq!(&r.pcbs[0][28..32], &10i32.to_le_bytes());
    assert_eq!(&r.pcbs[0][32..36], &5i32.to_le_bytes());
    assert_eq!(&r.pcbs[0][..8], b"BANKDB  ");
    r.prog.abort();
}

#[test]
fn ssa_errors() {
    let vfs = SimVfs::new(6);
    let mut sys = system(&vfs);
    load(&mut sys, Runtime::EBCDIC);
    let mut r = Run::new(&mut sys, "BANKA", Runtime::EBCDIC);
    assert_eq!(r.call(&mut sys, 0, "GU", &[b"NOSUCH   "], &[]).0, Status::AC);
    assert_eq!(r.call(&mut sys, 0, "GU", &[b"ACCT     ", b"CUST     "], &[]).0, Status::AC);
    assert_eq!(r.call(&mut sys, 0, "GU", &[b"CUST    (NOFIELD = X)"], &[]).0, Status::AK);
    assert_eq!(r.call(&mut sys, 0, "GU", &[b"CUST    (CUSTNO  ?? C00010)"], &[]).0, Status::AJ);
    // TXN is not sensitive through PCB 2.
    assert_eq!(r.call(&mut sys, 1, "GU", &[b"TXN      "], &[]).0, Status::AC);
    assert_eq!(r.call(&mut sys, 0, "XXXX", &[], &[]).0, Status::AD);
    assert_eq!(r.call(&mut sys, 0, "GNP", &[], &[]).0, Status::GP);
    r.prog.abort();
}

#[test]
fn hdam_with_a_registered_randomizer() {
    struct ByLastDigit;
    impl oliviadb_dli::randomizer::Randomizer for ByLastDigit {
        fn randomize(&self, key: &[u8], rm: &oliviadb_dli::dbd::Rmname) -> (u32, u32) {
            let d = (key.last().copied().unwrap_or(0) & 0x0F) as u32;
            (1 + d % rm.blocks, 1 + (d / rm.blocks) % rm.anchors)
        }
    }
    let vfs = SimVfs::new(7);
    let v: Arc<dyn Vfs> = vfs.clone();
    let mut sys = System::open(v, "h", Options::tiny()).unwrap();
    sys.randomizers.register("LASTDIG", Arc::new(ByLastDigit));
    sys.define_dbd("         DBD   NAME=HDB1,ACCESS=(HDAM,VSAM),RMNAME=(LASTDIG,2,5,100)\n         SEGM  NAME=R,PARENT=0,BYTES=8\n         FIELD NAME=(K,SEQ,U),BYTES=4,START=1\n").unwrap();
    sys.define_psb(
        "         PCB   TYPE=DB,DBDNAME=HDB1,PROCOPT=A,KEYLEN=4\n         SENSEG NAME=R,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=HP,CMPAT=YES\n",
    )
    .unwrap();
    let mut r = Run::new(&mut sys, "HP", Runtime::ASCII_BE);
    for k in ["K003", "K011", "K001", "K002", "K013", "K007"] {
        assert_eq!(r.call(&mut sys, 0, "ISRT", &[b"R        "], format!("{k}DATA").as_bytes()).0, Status::OK);
    }
    assert!(sys.notes().is_empty());
    r.prog.terminate(&mut sys).unwrap();
    let mut r = Run::new(&mut sys, "HP", Runtime::ASCII_BE);
    let mut order = vec![];
    while let (Status::OK, io) = r.call(&mut sys, 0, "GN", &[], &[]) {
        order.push(String::from_utf8_lossy(&io[..4]).to_string());
    }
    // Last digit d: block 1 + d % 5, anchor 1 + (d / 5) % 2; synonyms by key.
    // 1 -> (2,1), 2 -> (3,1), 7 -> (3,2), 3 -> (4,1).
    assert_eq!(order, ["K001", "K011", "K002", "K007", "K003", "K013"]);
    assert_eq!(r.call(&mut sys, 0, "GU", &[b"R       (K       = K013)"], &[]).0, Status::OK);
    assert_eq!(r.kfb(0), b"K013");
    r.prog.terminate(&mut sys).unwrap();
}

/// A DBD naming a randomizing module nobody registered is refused when the database is
/// first used, with an error naming the module: IMS does not run an HDAM database without
/// its module, and another module would order unqualified GN differently. OLVHASH1
/// registered under `*` is the installation's explicit choice of OliviaDB's order.
#[test]
fn hdam_with_an_unregistered_randomizer_is_refused() {
    let dbd = "         DBD   NAME=HDB2,ACCESS=(HDAM,VSAM),RMNAME=(NOSUCH,2,5,100)\n         SEGM  NAME=R,PARENT=0,BYTES=8\n         FIELD NAME=(K,SEQ,U),BYTES=4,START=1\n";
    let psb = "         PCB   TYPE=DB,DBDNAME=HDB2,PROCOPT=A,KEYLEN=4\n         SENSEG NAME=R,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=HP2,CMPAT=YES\n";
    let vfs = SimVfs::new(8);
    let v: Arc<dyn Vfs> = vfs.clone();
    let mut sys = System::open(v, "h", Options::tiny()).unwrap();
    sys.define_dbd(dbd).unwrap();
    sys.define_psb(psb).unwrap();
    let e = sys.store("HDB2").err().expect("an unregistered module is refused").to_string();
    assert!(e.contains("randomizing module NOSUCH is not registered"), "{e}");
    match sys.schedule("HP2", Runtime::ASCII_BE) {
        Err(e) => assert!(e.to_string().contains("NOSUCH"), "{e}"),
        Ok(mut prog) => {
            let mut m = vec![0u8; prog.mask_len(PcbRef::Db(0))];
            prog.init_mask(PcbRef::Db(0), &mut m);
            let mut io = vec![b' '; 16];
            let st = prog.call(&mut sys, b"ISRT", PcbRef::Db(0), &mut m, &mut io, &[b"R        "]);
            assert_ne!(st, Status::OK, "the call is not run with another module");
            prog.abort();
        }
    }
    // The installation's explicit choice: OLVHASH1 for every module not registered.
    sys.randomizers.register("*", Arc::new(oliviadb_dli::randomizer::OlvHash1));
    let mut r = Run::new(&mut sys, "HP2", Runtime::ASCII_BE);
    assert_eq!(r.call(&mut sys, 0, "ISRT", &[b"R        "], b"K001DATA").0, Status::OK);
    r.prog.terminate(&mut sys).unwrap();
}

const SEQ_DBDS: [&str; 3] = [
    "         DBD   NAME=SEQDB,ACCESS=HSAM
         DATASET DD1=SQIN,DD2=SQOUT
         SEGM  NAME=R,PARENT=0,BYTES=8
         FIELD NAME=(RK,SEQ,U),BYTES=3,START=1
         SEGM  NAME=C,PARENT=R,BYTES=4
         FIELD NAME=(CK,SEQ,U),BYTES=2,START=1
",
    "         DBD   NAME=FLAT,ACCESS=SHSAM
         DATASET DD1=FLIN,DD2=FLOUT
         SEGM  NAME=F,PARENT=0,BYTES=6
         FIELD NAME=(FK,SEQ,U),BYTES=2,START=1
",
    "         DBD   NAME=GDB,ACCESS=(GSAM,BSAM)
         DATASET DD1=GIN,DD2=GOUT,RECFM=F,RECORD=10
",
];

const SEQ_PSB_LOAD: &str = "         PCB   TYPE=DB,DBDNAME=SEQDB,PROCOPT=LS,KEYLEN=5
         SENSEG NAME=R,PARENT=0
         SENSEG NAME=C,PARENT=R
         PCB   TYPE=DB,DBDNAME=FLAT,PROCOPT=LS,KEYLEN=2
         SENSEG NAME=F,PARENT=0
         PCB   TYPE=GSAM,DBDNAME=GDB,PROCOPT=LS
         PSBGEN LANG=COBOL,PSBNAME=SEQL,CMPAT=YES
";

const SEQ_PSB_READ: &str = "         PCB   TYPE=DB,DBDNAME=SEQDB,PROCOPT=GS,KEYLEN=5
         SENSEG NAME=R,PARENT=0
         SENSEG NAME=C,PARENT=R
         PCB   TYPE=DB,DBDNAME=FLAT,PROCOPT=GS,KEYLEN=2
         SENSEG NAME=F,PARENT=0
         PCB   TYPE=GSAM,DBDNAME=GDB,PROCOPT=GS
         PSBGEN LANG=COBOL,PSBNAME=SEQR,CMPAT=YES
";

#[test]
fn sequential_databases_and_gsam_data_sets() {
    let vfs = SimVfs::new(5);
    let v: Arc<dyn Vfs> = vfs.clone();
    let mut sys = System::open(v, "seq", Options::tiny()).unwrap();
    for d in SEQ_DBDS {
        sys.define_dbd(d).unwrap();
    }
    sys.define_psb(SEQ_PSB_LOAD).unwrap();
    sys.define_psb(SEQ_PSB_READ).unwrap();
    let rt = Runtime::ASCII_BE;
    // Load step: SQOUT, FLOUT and GOUT name data set ONE; the inputs are dummies.
    sys.set_dd("SQIN", None);
    sys.set_dd("FLIN", None);
    sys.set_dd("GIN", None);
    for dd in ["SQOUT", "FLOUT", "GOUT"] {
        sys.set_dd(dd, Some(&format!("ONE.{dd}")));
    }
    let mut r = Run::new(&mut sys, "SEQL", rt);
    for (k, ks) in [("A01", ["01", "02"]), ("A02", ["01", "03"])] {
        assert_eq!(r.call(&mut sys, 0, "ISRT", &[b"R        "], format!("{k}ROOT").as_bytes()).0, Status::OK);
        for c in ks {
            assert_eq!(r.call(&mut sys, 0, "ISRT", &[b"C        "], format!("{c}CC").as_bytes()).0, Status::OK);
        }
    }
    for f in ["10FLAT", "20FLAT"] {
        assert_eq!(r.call(&mut sys, 1, "ISRT", &[b"F        "], f.as_bytes()).0, Status::OK);
    }
    for g in ["REC1", "REC2", "REC3"] {
        assert_eq!(r.call(&mut sys, 2, "ISRT", &[], g.as_bytes()).0, Status::OK);
    }
    r.prog.terminate(&mut sys).unwrap();
    // The HSAM load wrote its data set: one record per segment, code then data.
    let hs = sys.dataset("ONE.SQOUT").unwrap();
    assert_eq!(hs.iter().map(|r| r[0]).collect::<Vec<u8>>(), vec![1, 2, 2, 1, 2, 2]);
    assert_eq!(&hs[0][1..], b"A01ROOT ");
    assert_eq!(sys.dataset("ONE.FLOUT").unwrap().len(), 2);
    let out = sys.dataset("ONE.GOUT").unwrap();
    assert_eq!(out.len(), 3);
    assert_eq!(out[1], Charset::Ascii.encode(b"REC2      "));

    // Read step: the inputs name what the load wrote.
    sys.clear_dds();
    for (i, o) in [("SQIN", "SQOUT"), ("FLIN", "FLOUT"), ("GIN", "GOUT")] {
        sys.set_dd(i, Some(&format!("ONE.{o}")));
        sys.set_dd(o, None);
    }
    let mut r = Run::new(&mut sys, "SEQR", rt);
    let mut seen = vec![];
    loop {
        let (st, _) = r.call(&mut sys, 0, "GN", &[], b"");
        if st == Status::GB {
            break;
        }
        seen.push(format!("{}:{}", r.seg(0), String::from_utf8_lossy(&r.kfb(0))));
    }
    assert_eq!(seen, ["R:A01", "C:A0101", "C:A0102", "R:A02", "C:A0201", "C:A0203"]);
    // Backwards: GU to an earlier root, a qualified child.
    assert_eq!(r.call(&mut sys, 0, "GU", &[b"R       (RK      = A01)", b"C       (CK      = 02)"], b"").0, Status::OK);
    // Sequential databases are not updated outside a load.
    assert_eq!(r.call(&mut sys, 0, "ISRT", &[b"R        "], b"A09ROOT").0, Status::AM);
    assert_eq!(r.call(&mut sys, 0, "GHU", &[b"R       (RK      = A02)"], b"").0, Status::OK);
    assert_eq!(r.call(&mut sys, 0, "REPL", &[], b"A02NEWW").0, Status::AM);
    assert_eq!(r.call(&mut sys, 0, "DLET", &[], b"").0, Status::DJ);
    assert_eq!(r.call(&mut sys, 1, "GN", &[], b"").1[..6], Charset::Ascii.encode(b"10FLAT"));
    // GSAM: GN to the end (GB), then from the first record again; GU with an RSA.
    let mut recs = vec![];
    loop {
        let (st, io) = r.call(&mut sys, 2, "GN", &[], b"");
        if st == Status::GB {
            break;
        }
        recs.push(String::from_utf8_lossy(&Charset::Ascii.decode(&io[..4])).to_string());
    }
    assert_eq!(recs, ["REC1", "REC2", "REC3"]);
    assert_eq!(Charset::Ascii.decode(&r.call(&mut sys, 2, "GN", &[], b"").1[..4]), b"REC1");
    let rsa = 3u64.to_be_bytes();
    let (st, io) = r.call(&mut sys, 2, "GU", &[&rsa], b"");
    assert_eq!((st, Charset::Ascii.decode(&io[..4])), (Status::OK, b"REC3".to_vec()));
    // A GU without an RSA: AH (Messages and Codes, Volume 4, GC19-4243-03, "AH"). The
    // documented reset, a fullword 1 then a fullword 0 (Application Programming,
    // SC19-3646-04, "Resetting the position in a GSAM Database"), reads the first record.
    assert_eq!(r.call(&mut sys, 2, "GU", &[], b"").0, Status::AH);
    let reset = [0u8, 0, 0, 1, 0, 0, 0, 0];
    let (st, io) = r.call(&mut sys, 2, "GU", &[&reset], b"");
    assert_eq!((st, Charset::Ascii.decode(&io[..4])), (Status::OK, b"REC1".to_vec()));
    assert_eq!(r.call(&mut sys, 2, "CLSE", &[], b"").0, Status::OK);
    assert_eq!(Charset::Ascii.decode(&r.call(&mut sys, 2, "GN", &[], b"").1[..4]), b"REC1");
    assert_eq!(r.prog.mask_len(PcbRef::Db(2)), 48);
    r.prog.terminate(&mut sys).unwrap();
}
