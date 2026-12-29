// SPDX-License-Identifier: Apache-2.0
//! The Q command code and the DEQ call (OliviaDB/oliviadb#1170). Expected behaviour is
//! the IMS 15.5 manuals': Application Programming APIs, "Q command code" (with
//! "Considerations for root and dependent segments"), "DEQ call"; Database
//! Administration, "Locking for Q command codes"; System Utilities, PSBGEN MAXQ=;
//! Messages and Codes, abend U0779 and status codes GL.

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::sync::Arc;

const DBD: &str = "         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=8
         FIELD NAME=(PKEY,SEQ,U),BYTES=4,START=1
         SEGM  NAME=STOCK,PARENT=PART,BYTES=8
         FIELD NAME=(SKEY,SEQ,U),BYTES=4,START=1
";

fn psb(name: &str, procopt: &str, maxq: Option<u32>) -> String {
    let maxq = maxq.map_or(String::new(), |n| format!(",MAXQ={n}"));
    format!(
        "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT={procopt},KEYLEN=8
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=STOCK,PARENT=PART
         PSBGEN LANG=COBOL,PSBNAME={name},CMPAT=YES{maxq}
"
    )
}

fn system(online: bool) -> System {
    let vfs = SimVfs::new(1);
    let v: Arc<dyn Vfs> = vfs.clone();
    let mut sys = System::open(v, "q", Options::tiny()).unwrap();
    sys.define_dbd(DBD).unwrap();
    for (n, o, q) in [("UPD", "A", Some(100)), ("RO", "G", Some(100)), ("TWO", "A", Some(2)), ("NOQ", "A", None)] {
        sys.define_psb(&psb(n, o, q)).unwrap();
    }
    let mut p = Prog::new(&mut sys, "UPD");
    for r in ["P001", "P002"] {
        assert_eq!(p.db(&mut sys, "ISRT", &format!("{r}data"), &["PART     "]), Status::OK);
        for c in ["S001", "S002"] {
            assert_eq!(p.db(&mut sys, "ISRT", &format!("{c}data"), &[&at("PART", "PKEY", r), "STOCK    "]), Status::OK);
        }
    }
    p.p.terminate(&mut sys).unwrap();
    sys.online = online;
    sys
}

struct Prog {
    p: Program,
    pcb: Vec<u8>,
    iopcb: Vec<u8>,
}

impl Prog {
    fn new(sys: &mut System, psb: &str) -> Prog {
        let p = sys.schedule(psb, Runtime::ASCII_BE).unwrap();
        let mut pcb = vec![0u8; 80];
        p.init_mask(PcbRef::Db(0), &mut pcb);
        let mut iopcb = vec![0u8; p.mask_len(PcbRef::Io)];
        p.init_mask(PcbRef::Io, &mut iopcb);
        Prog { p, pcb, iopcb }
    }

    fn db(&mut self, sys: &mut System, f: &str, data: &str, ssas: &[&str]) -> Status {
        let mut io = vec![b' '; 32];
        io[..data.len()].copy_from_slice(data.as_bytes());
        let ssas: Vec<&[u8]> = ssas.iter().map(|s| s.as_bytes()).collect();
        self.p.call(sys, format!("{f:4}").as_bytes(), PcbRef::Db(0), &mut self.pcb, &mut io, &ssas)
    }

    fn io(&mut self, sys: &mut System, f: &str, args: &[&str]) -> Status {
        let mut a: Vec<Vec<u8>> = args.iter().map(|s| s.as_bytes().to_vec()).collect();
        let mut a: Vec<&mut [u8]> = a.iter_mut().map(|v| v.as_mut_slice()).collect();
        self.p.call_io(sys, format!("{f:4}").as_bytes(), &mut self.iopcb, &mut a)
    }

    /// GU/GHU of a root, with command codes (`""`, `"*QA"`).
    fn root(&mut self, sys: &mut System, f: &str, r: &str, codes: &str) -> Status {
        self.db(sys, f, "", &[&coded("PART", codes, "PKEY", r)])
    }

    /// GU/GHU of a dependent.
    fn stock(&mut self, sys: &mut System, f: &str, r: &str, s: &str, codes: &str) -> Status {
        self.db(sys, f, "", &[&at("PART", "PKEY", r), &coded("STOCK", codes, "SKEY", s)])
    }
}

fn coded(seg: &str, codes: &str, field: &str, key: &str) -> String {
    format!("{seg:8}{codes}({field:8} ={key})")
}

fn at(seg: &str, field: &str, key: &str) -> String {
    coded(seg, "", field, key)
}

/// A reserves P001 with class B and moves to P002.
fn reserved(sys: &mut System, psb: &str) -> Prog {
    let mut a = Prog::new(sys, psb);
    assert_eq!(a.root(sys, "GU", "P001", "*QB"), Status::OK);
    assert_eq!(a.root(sys, "GU", "P002", ""), Status::OK);
    a
}

#[test]
fn a_reserved_root_is_closed_to_update_pcbs_and_open_to_read_only_ones() {
    let mut sys = system(true);
    let mut a = reserved(&mut sys, "UPD");
    let mut b = Prog::new(&mut sys, "UPD");
    assert_eq!(b.root(&mut sys, "GU", "P001", ""), Status::WAIT);
    assert_eq!(b.root(&mut sys, "GHU", "P001", ""), Status::WAIT);
    // "cannot access any of the segments in that database record"
    assert_eq!(b.stock(&mut sys, "GU", "P001", "S001", ""), Status::WAIT);
    assert_eq!(sys.locks().blockers(b.p.id()), vec![a.p.id()]);
    let mut r = Prog::new(&mut sys, "RO");
    assert_eq!(r.root(&mut sys, "GU", "P001", ""), Status::OK);
    assert_eq!(r.root(&mut sys, "GHU", "P001", ""), Status::OK);
    r.p.terminate(&mut sys).unwrap();
    assert_eq!(a.io(&mut sys, "DEQ", &["B"]), Status::OK);
    assert_eq!(b.root(&mut sys, "GHU", "P001", ""), Status::OK);
}

/// The reporter's flow: the holder goes back to the root it reserved, holds and replaces
/// it while another program waits for it.
#[test]
fn the_holder_comes_back_to_its_reservation_past_a_waiter() {
    let mut sys = system(true);
    let mut a = reserved(&mut sys, "UPD");
    let mut b = Prog::new(&mut sys, "UPD");
    assert_eq!(b.root(&mut sys, "GHU", "P001", ""), Status::WAIT);
    assert_eq!(a.root(&mut sys, "GHU", "P001", ""), Status::OK);
    assert_eq!(a.db(&mut sys, "REPL", "P001new ", &[]), Status::OK);
    assert_eq!(b.root(&mut sys, "GHU", "P001", ""), Status::WAIT);
    a.p.sync_point(&mut sys).unwrap();
    assert_eq!(b.root(&mut sys, "GHU", "P001", ""), Status::OK);
}

/// Q asks for a share lock: it waits for a get-hold for update and for an uncommitted
/// change (Database Administration, "Locking for Q command codes").
#[test]
fn q_waits_for_a_holder_and_for_an_uncommitted_change() {
    let mut sys = system(true);
    let mut b = Prog::new(&mut sys, "UPD");
    let mut a = Prog::new(&mut sys, "UPD");
    assert_eq!(b.root(&mut sys, "GHU", "P001", ""), Status::OK);
    assert_eq!(a.root(&mut sys, "GU", "P001", "*QA"), Status::WAIT);
    assert_eq!(b.db(&mut sys, "REPL", "P001new ", &[]), Status::OK);
    assert_eq!(b.root(&mut sys, "GU", "P002", ""), Status::OK);
    assert_eq!(a.root(&mut sys, "GU", "P001", "*QA"), Status::WAIT);
    b.p.sync_point(&mut sys).unwrap();
    assert_eq!(a.root(&mut sys, "GU", "P001", "*QA"), Status::OK);
}

/// Two programs reserve one dependent and both want to replace it: one deadlock victim at
/// once, and the other goes on.
#[test]
fn two_reservations_of_one_segment_then_two_holds_are_a_deadlock() {
    let mut sys = system(true);
    let mut a = Prog::new(&mut sys, "UPD");
    let mut b = Prog::new(&mut sys, "UPD");
    assert_eq!(a.stock(&mut sys, "GU", "P001", "S001", "*QA"), Status::OK);
    assert_eq!(b.stock(&mut sys, "GU", "P001", "S001", "*QA"), Status::OK);
    assert_eq!(a.stock(&mut sys, "GHU", "P001", "S001", ""), Status::WAIT);
    assert_eq!(b.stock(&mut sys, "GHU", "P001", "S001", ""), Status::DEADLOCK);
    assert_eq!(b.p.abend_code(), Some("U0777"));
    assert_eq!(a.stock(&mut sys, "GHU", "P001", "S001", ""), Status::OK);
}

/// A reserved root is closed to another update program's Q as well: it cannot take a
/// second reservation, so no such deadlock arises on a root.
#[test]
fn a_second_update_program_cannot_reserve_a_reserved_root() {
    let mut sys = system(true);
    let _a = reserved(&mut sys, "UPD");
    let mut b = Prog::new(&mut sys, "UPD");
    assert_eq!(b.root(&mut sys, "GU", "P001", "*QA"), Status::WAIT);
}

#[test]
fn q_and_holds_crosswise_are_a_deadlock() {
    let mut sys = system(true);
    let mut a = Prog::new(&mut sys, "UPD");
    let mut b = Prog::new(&mut sys, "UPD");
    // Each has an uncommitted change (a get-hold alone goes when its PCB moves on).
    for (p, r) in [(&mut a, "P001"), (&mut b, "P002")] {
        assert_eq!(p.root(&mut sys, "GHU", r, ""), Status::OK);
        assert_eq!(p.db(&mut sys, "REPL", &format!("{r}new "), &[]), Status::OK);
    }
    assert_eq!(a.root(&mut sys, "GU", "P002", "*QA"), Status::WAIT);
    assert_eq!(b.root(&mut sys, "GU", "P001", "*QA"), Status::DEADLOCK);
    assert_eq!(a.root(&mut sys, "GU", "P002", "*QA"), Status::OK);
}

#[test]
fn a_reserved_dependent_is_read_but_not_held_or_deleted() {
    let mut sys = system(true);
    let mut a = Prog::new(&mut sys, "UPD");
    assert_eq!(a.stock(&mut sys, "GU", "P001", "S001", "*QA"), Status::OK);
    assert_eq!(a.root(&mut sys, "GU", "P002", ""), Status::OK);
    let mut b = Prog::new(&mut sys, "UPD");
    assert_eq!(b.stock(&mut sys, "GU", "P001", "S001", ""), Status::OK);
    assert_eq!(b.stock(&mut sys, "GHU", "P001", "S001", ""), Status::WAIT);
    let mut r = Prog::new(&mut sys, "RO");
    assert_eq!(r.stock(&mut sys, "GHU", "P001", "S001", ""), Status::WAIT);
    r.p.terminate(&mut sys).unwrap();
    assert_eq!(b.db(&mut sys, "ISRT", "S003new ", &[&at("PART", "PKEY", "P001"), "STOCK    "]), Status::OK);
    assert_eq!(b.stock(&mut sys, "GHU", "P001", "S002", ""), Status::OK);
    b.p.sync_point(&mut sys).unwrap();
    // Deleting the parent deletes the reserved segment.
    assert_eq!(b.root(&mut sys, "GHU", "P001", ""), Status::OK);
    assert_eq!(b.db(&mut sys, "DLET", "P001data", &[]), Status::WAIT);
    a.p.sync_point(&mut sys).unwrap();
    assert_eq!(b.db(&mut sys, "DLET", "P001data", &[]), Status::OK);
}

/// How A ends its unit of work; the program when it goes on.
type End = fn(Prog, &mut System) -> Option<Prog>;

#[test]
fn every_end_of_the_unit_of_work_releases_reservations() {
    let ends: [(&str, End); 6] = [
        ("sync point", |mut a, s| {
            a.p.sync_point(s).unwrap();
            Some(a)
        }),
        ("CHKP", |mut a, s| {
            assert_eq!(a.io(s, "CHKP", &["CHK00001"]), Status::OK);
            Some(a)
        }),
        ("ROLB", |mut a, s| {
            assert_eq!(a.io(s, "ROLB", &[]), Status::OK);
            Some(a)
        }),
        ("ROLL", |mut a, s| {
            a.io(s, "ROLL", &[]);
            assert_eq!(a.p.abend_code(), Some("U0778"));
            Some(a)
        }),
        ("terminate", |a, s| {
            a.p.terminate(s).unwrap();
            None
        }),
        ("lost program", |a, _| {
            drop(a);
            None
        }),
    ];
    for (what, end) in ends {
        let mut sys = system(true);
        let a = reserved(&mut sys, "UPD");
        let mut b = Prog::new(&mut sys, "UPD");
        assert_eq!(b.root(&mut sys, "GHU", "P001", ""), Status::WAIT, "{what}");
        let _a = end(a, &mut sys);
        assert_eq!(b.root(&mut sys, "GHU", "P001", ""), Status::OK, "{what}");
    }
}

#[test]
fn rols_to_a_token_keeps_reservations() {
    let mut sys = system(true);
    let mut a = Prog::new(&mut sys, "UPD");
    assert_eq!(a.io(&mut sys, "SETS", &["\0\u{4}\0\0", "TOK1"]), Status::OK);
    assert_eq!(a.root(&mut sys, "GU", "P001", "*QA"), Status::OK);
    assert_eq!(a.io(&mut sys, "ROLS", &["\0\u{4}\0\0", "TOK1"]), Status::OK);
    let mut b = Prog::new(&mut sys, "UPD");
    assert_eq!(b.root(&mut sys, "GHU", "P001", ""), Status::WAIT);
}

#[test]
fn deq_releases_a_class_but_not_what_another_class_or_an_update_keeps() {
    let mut sys = system(true);
    let mut a = Prog::new(&mut sys, "UPD");
    assert_eq!(a.stock(&mut sys, "GU", "P001", "S001", "*QA"), Status::OK);
    assert_eq!(a.stock(&mut sys, "GU", "P001", "S001", "*QB"), Status::OK);
    assert_eq!(a.stock(&mut sys, "GU", "P001", "S002", "*QB"), Status::OK);
    assert_eq!(a.root(&mut sys, "GU", "P002", ""), Status::OK);
    let mut b = Prog::new(&mut sys, "UPD");
    let mut held = |sys: &mut System, s: &str| {
        let st = b.stock(sys, "GHU", "P001", s, "");
        b.root(sys, "GU", "P002", "");
        st
    };
    assert_eq!(a.io(&mut sys, "DEQ", &["A"]), Status::OK);
    assert_eq!(held(&mut sys, "S001"), Status::WAIT, "class B still has it");
    assert_eq!(held(&mut sys, "S002"), Status::WAIT);
    // A valid class is A to J ("DEQ call", i/o area).
    for bad in ["K", "1", " "] {
        assert_eq!(a.io(&mut sys, "DEQ", &[bad]), Status::GL, "{bad:?}");
    }
    assert_eq!(a.io(&mut sys, "DEQ", &["J"]), Status::OK);
    assert_eq!(a.io(&mut sys, "DEQ", &["B"]), Status::OK);
    assert_eq!(held(&mut sys, "S001"), Status::OK);
    assert_eq!(held(&mut sys, "S002"), Status::OK);
    // "Segments modified by your program, until your program reaches a commit point".
    let mut sys = system(true);
    let mut a = Prog::new(&mut sys, "UPD");
    assert_eq!(a.stock(&mut sys, "GHU", "P001", "S001", "*QA"), Status::OK);
    assert_eq!(a.db(&mut sys, "REPL", "S001new ", &[]), Status::OK);
    assert_eq!(a.root(&mut sys, "GU", "P002", ""), Status::OK);
    assert_eq!(a.io(&mut sys, "DEQ", &["A"]), Status::OK);
    let mut b = Prog::new(&mut sys, "UPD");
    assert_eq!(b.stock(&mut sys, "GHU", "P001", "S001", ""), Status::WAIT);
}

#[test]
fn each_q_level_of_a_path_is_reserved_and_a_call_that_finds_nothing_reserves_nothing() {
    let mut sys = system(true);
    let mut a = Prog::new(&mut sys, "UPD");
    assert_eq!(a.stock(&mut sys, "GU", "P001", "S009", "*QA"), Status::GE);
    assert_eq!(a.db(&mut sys, "GU", "", &[&coded("PART", "*QA", "PKEY", "P002"), &at("STOCK", "SKEY", "S001")]), Status::OK);
    assert_eq!(a.root(&mut sys, "GU", "P001", ""), Status::OK);
    let mut b = Prog::new(&mut sys, "UPD");
    assert_eq!(b.root(&mut sys, "GU", "P002", ""), Status::WAIT);
    assert_eq!(a.root(&mut sys, "GU", "P002", ""), Status::OK);
    let mut c = Prog::new(&mut sys, "UPD");
    assert_eq!(c.stock(&mut sys, "GHU", "P001", "S001", ""), Status::OK);
}

#[test]
fn maxq_bounds_the_q_calls_between_sync_points() {
    let mut sys = system(true);
    let mut a = Prog::new(&mut sys, "TWO");
    assert_eq!(a.root(&mut sys, "GU", "P001", "*QA"), Status::OK);
    assert_eq!(a.root(&mut sys, "GU", "P002", "*QA"), Status::OK);
    assert_eq!(a.io(&mut sys, "DEQ", &["A"]), Status::OK);
    a.p.sync_point(&mut sys).unwrap();
    assert_eq!(a.root(&mut sys, "GU", "P001", "*QA"), Status::OK);
    // DEQ gives no call back.
    assert_eq!(a.io(&mut sys, "DEQ", &["A"]), Status::OK);
    assert_eq!(a.root(&mut sys, "GHU", "P002", "*QA"), Status::OK);
    assert_eq!(a.db(&mut sys, "REPL", "P002new ", &[]), Status::OK);
    assert_ne!(a.root(&mut sys, "GU", "P001", "*QA"), Status::OK);
    assert_eq!(a.p.abend_code(), Some("U0779"));
    // Backed out, its locks gone.
    let mut b = Prog::new(&mut sys, "UPD");
    let mut io = vec![b' '; 32];
    assert_eq!(b.p.call(&mut sys, b"GHU ", PcbRef::Db(0), &mut b.pcb, &mut io, &[at("PART", "PKEY", "P002").as_bytes()]), Status::OK);
    assert_eq!(&io[..8], b"P002data");
}

/// 0.7.1: a PSB without MAXQ reserves all the same and is warned about once; IMS would end
/// it with U0779 (the default is 0).
#[test]
fn without_maxq_the_reservation_is_made_and_the_psb_warned_about_once() {
    let mut sys = system(true);
    let mut a = reserved(&mut sys, "NOQ");
    assert_eq!(a.root(&mut sys, "GU", "P001", "*QA"), Status::OK);
    assert_eq!(a.p.abend_code(), None);
    assert_eq!(sys.maxq_warned(), vec!["NOQ".to_string()]);
    let mut b = Prog::new(&mut sys, "UPD");
    assert_eq!(b.root(&mut sys, "GHU", "P001", ""), Status::WAIT);
}

#[test]
fn a_q_without_a_class_is_gl_online_and_aj_in_batch() {
    // Batch: the reference suite `cmd`, step C3ENQ (`*Q` and `*QZ`, both AJ there). Online: the
    // manual, "Q command code"; no reference run shows it.
    for (online, want) in [(false, Status::AJ), (true, Status(*b"GL"))] {
        let mut sys = system(online);
        let mut a = Prog::new(&mut sys, "UPD");
        for codes in ["*Q", "*QK", "*QZ", "*Q1"] {
            assert_eq!(a.root(&mut sys, "GU", "P001", codes), want, "online={online} {codes}");
        }
    }
}

/// "IMS ignores Q in non-data sharing batch programs": a program not said to be online or
/// a BMP behaves as it did before 0.7.1.
#[test]
fn a_batch_program_goes_on_ignoring_q() {
    let mut sys = system(false);
    let mut a = reserved(&mut sys, "NOQ");
    for _ in 0..3 {
        assert_eq!(a.root(&mut sys, "GU", "P001", "*QA"), Status::OK);
    }
    assert_eq!(a.root(&mut sys, "GU", "P002", ""), Status::OK);
    let mut b = Prog::new(&mut sys, "UPD");
    assert_eq!(b.root(&mut sys, "GU", "P001", ""), Status::OK);
    assert_eq!(b.root(&mut sys, "GHU", "P001", ""), Status::OK);
    for class in ["A", "B", "1", "9"] {
        assert_eq!(a.io(&mut sys, "DEQ", &[class]), Status::OK, "{class}");
    }
    assert_eq!(a.io(&mut sys, "DEQ", &["K"]), Status::GL);
    assert_eq!(a.p.abend_code(), None);
    assert!(sys.maxq_warned().is_empty());
}

/// A BMP is an online program.
#[test]
fn a_bmp_reserves() {
    let mut sys = system(false);
    let mut a = Prog::new(&mut sys, "UPD");
    a.p.set_bmp(true);
    assert_eq!(a.root(&mut sys, "GU", "P001", "*QA"), Status::OK);
    assert_eq!(a.root(&mut sys, "GU", "P002", ""), Status::OK);
    // A program that is not online still respects the reservation.
    let mut b = Prog::new(&mut sys, "UPD");
    assert_eq!(b.root(&mut sys, "GHU", "P001", ""), Status::WAIT);
}

/// Through a server (spec/dli-programs.md 3.6): a call that reserves is never run ahead,
/// and a new reservation has another program's read-ahead of the record taken back, so
/// that nothing is given that was read before the reservation.
#[test]
fn a_reservation_and_a_read_ahead_do_not_overlap() {
    let mut sys = system(true);
    let mut b = Prog::new(&mut sys, "UPD");
    assert_eq!(b.db(&mut sys, "GN", "", &["PART     "]), Status::OK);
    b.p.speculate(&sys, true);
    assert_eq!(b.stock(&mut sys, "GU", "P001", "S001", "*QA"), Status::WAIT);
    let before = sys.locks().positional(b.p.lock_id(), 0);
    assert_eq!(b.db(&mut sys, "GN", "", &["PART     "]), Status::OK);
    let after = sys.locks().positional(b.p.lock_id(), 0);
    b.p.speculate(&sys, false);
    sys.locks().begin_batch(b.p.lock_id(), oliviadb_dli::lock::AheadBatch::new(1, 0, vec![before, after], vec![]));
    let mut a = Prog::new(&mut sys, "UPD");
    assert_eq!(a.root(&mut sys, "GU", "P002", "*QA"), Status::WAIT);
    assert_eq!(sys.locks().take_revokes(), vec![(b.p.lock_id(), 1)]);
    assert!(sys.locks().revoked(b.p.lock_id(), 1, 0));
    assert_eq!(a.root(&mut sys, "GU", "P002", "*QA"), Status::OK);
}
