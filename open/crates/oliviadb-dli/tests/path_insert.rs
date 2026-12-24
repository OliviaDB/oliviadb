// SPDX-License-Identifier: Apache-2.0
//! ISRT with command code D, a path insert (IMS 15.6 Application Programming APIs,
//! https://www.ibm.com/docs/en/SSEPH2_15.6.0/pdf/IMS_15.6_Application_Programming_APIs.pdf).
//! "D command code": "Your program just specifies D on the first segment that you want IMS to
//! insert. IMS inserts the segments in the path that follow." "ISRT call": "An ISRT call
//! must have at least one unqualified SSA for each segment that is added to the database
//! [...] all the SSAs below and including the SSA containing the D command code must be
//! unqualified."
//!
//! So wherever a D stands among the levels, a path insert stores what inserting the same
//! segments one call at a time stores, and the check is clean after it. The reference is the
//! level-by-level insert, not the path insert's own output.

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::ebcdic::Charset;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::sync::Arc;

const RT: Runtime = Runtime::ASCII_BE;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Key {
    Unique,
    Twins,
    None,
}

#[derive(Clone, Debug)]
struct Shape {
    /// The key of each level below the root (the root's is unique).
    keys: Vec<Key>,
    /// Variable-length segments, one flag per level.
    variable: Vec<bool>,
    /// A sibling type declared after the chain's child, one flag per level above the last.
    sibling: Vec<bool>,
    hdam: bool,
}

impl Shape {
    fn plain(depth: usize) -> Shape {
        Shape { keys: vec![Key::Unique; depth], variable: vec![false; depth], sibling: vec![false; depth], hdam: false }
    }

    fn depth(&self) -> usize {
        self.keys.len()
    }

    fn sources(&self) -> (String, String) {
        let access = if self.hdam { "ACCESS=HDAM,RMNAME=(OLVHASH1,1,10)" } else { "ACCESS=(HIDAM,VSAM)" };
        let mut dbd = format!("         DBD   NAME=PDB,{access}\n");
        let mut psb = "         PCB   TYPE=DB,DBDNAME=PDB,PROCOPT=AP,KEYLEN=80\n".to_string();
        let mut extra = vec![];
        for n in 1..=self.depth() {
            let parent = if n == 1 { "0".into() } else { format!("S{:02}", n - 1) };
            let bytes = if self.variable[n - 1] { "(20,8)".to_string() } else { "12".into() };
            dbd += &format!("         SEGM  NAME=S{n:02},PARENT={parent},BYTES={bytes}\n");
            psb += &format!("         SENSEG NAME=S{n:02},PARENT={parent}\n");
            // The key follows the size field of a variable-length segment.
            let start = if self.variable[n - 1] { 3 } else { 1 };
            match if n == 1 { Key::Unique } else { self.keys[n - 1] } {
                Key::Unique => dbd += &format!("         FIELD NAME=(K{n:02},SEQ,U),BYTES=4,START={start}\n"),
                Key::Twins => dbd += &format!("         FIELD NAME=(K{n:02},SEQ,M),BYTES=4,START={start}\n"),
                Key::None => {}
            }
            if n < self.depth() && self.sibling[n - 1] {
                extra.push(n);
            }
        }
        for n in extra {
            dbd += &format!("         SEGM  NAME=B{n:02},PARENT=S{n:02},BYTES=12\n");
            psb += &format!("         SENSEG NAME=B{n:02},PARENT=S{n:02}\n");
        }
        psb += "         PSBGEN LANG=COBOL,PSBNAME=PPSB,CMPAT=YES\n";
        (dbd, psb)
    }

    /// The I/O area of the segment of level `n` of record `r`.
    fn data(&self, n: usize, r: usize) -> Vec<u8> {
        let key = format!("{:04}", r * 100 + n);
        if self.variable[n - 1] {
            let len = 10 + n % 5;
            let mut d = vec![0, len as u8];
            d.extend_from_slice(key.as_bytes());
            d.resize(len, b'a' + n as u8);
            d
        } else {
            let mut d = key.into_bytes();
            d.resize(12, b'a' + n as u8);
            d
        }
    }
}

struct Db {
    sys: System,
    p: Program,
    mask: Vec<u8>,
}

impl Db {
    fn new(dbd: &str, psb: &str, psbname: &str) -> Db {
        let vfs: Arc<dyn Vfs> = SimVfs::new(4);
        let mut sys = System::open(vfs, "dl", Options::tiny()).unwrap();
        sys.randomizers.register("*", Arc::new(oliviadb_dli::randomizer::OlvHash1));
        for d in dbd.split("\n---\n") {
            sys.define_dbd(d).unwrap();
        }
        sys.define_psb(psb).unwrap();
        let p = sys.schedule(psbname, RT).unwrap();
        let mut mask = vec![0u8; p.mask_len(PcbRef::Db(0))];
        p.init_mask(PcbRef::Db(0), &mut mask);
        Db { sys, p, mask }
    }

    fn of(s: &Shape) -> Db {
        let (dbd, psb) = s.sources();
        Db::new(&dbd, &psb, "PPSB")
    }

    fn call(&mut self, func: &str, ssas: &[String], io: &mut [u8]) -> Status {
        let f = format!("{func:<4}");
        let ssas: Vec<&[u8]> = ssas.iter().map(|s| s.as_bytes()).collect();
        self.p.call(&mut self.sys, f.as_bytes(), PcbRef::Db(0), &mut self.mask, io, &ssas)
    }

    fn sync_and_check(&mut self) {
        self.p.sync_point(&mut self.sys).unwrap();
        let at = self.sys.db.last_ts();
        let r = self.sys.check(at, Charset::Ascii).unwrap();
        assert!(r.findings.is_empty(), "{:#?}", r.findings);
    }

    /// The segments of the first `n` records, each read by GU of its root and GNP.
    fn dump_of_records(&mut self, n: usize) -> Vec<Vec<u8>> {
        let mut out = vec![];
        for r in 1..=n {
            let mut io = vec![0; 64];
            assert_eq!(self.call("GU", &[format!("S01     (K01     = {:04})", r * 100 + 1)], &mut io), Status::OK);
            loop {
                out.push(io[..12].to_vec());
                let st = self.call("GNP", &[], &mut io);
                if st == Status::GE {
                    break;
                }
                assert!([Status::OK, Status(*b"GA"), Status(*b"GK")].contains(&st), "{st:?}");
            }
        }
        out
    }

    /// The whole database as GN returns it: segment name, level, data.
    fn dump(&mut self) -> Vec<(String, String, Vec<u8>)> {
        self.p.backout(&mut self.sys);
        let mut out = vec![];
        let mut first = vec!["S01     ".to_string()];
        loop {
            let mut io = vec![0; 2048];
            let st = if let Some(s) = first.pop() { self.call("GU", &[s], &mut io) } else { self.call("GN", &[], &mut io) };
            if st == Status(*b"GB") || st == Status::GE {
                return out;
            }
            assert!([Status::OK, Status(*b"GA"), Status(*b"GK")].contains(&st), "{st:?} after {out:?}");
            let level = String::from_utf8_lossy(&self.mask[8..10]).into_owned();
            let name = String::from_utf8_lossy(&self.mask[20..28]).into_owned();
            let n: usize = name[1..3].parse().unwrap();
            let len = if io[0] == 0 { io[1] as usize } else { 12 };
            assert!(n >= 1);
            out.push((name, level, io[..len].to_vec()));
        }
    }
}

fn ssa(seg: usize, d: bool) -> String {
    format!("S{seg:02}     {}", if d { "*D " } else { "" })
}

/// The level-by-level reference: record `r` down to `depth`, one ISRT per segment, each under
/// the one before.
fn one_by_one(db: &mut Db, s: &Shape, r: usize, from: usize, depth: usize) {
    for n in from..=depth {
        let st = db.call("ISRT", &[ssa(n, false)], &mut s.data(n, r));
        assert_eq!(st, Status::OK, "{s:?}: level {n} alone");
    }
}

/// Record `r` as one path insert: levels before `from` one by one, then one ISRT whose SSAs
/// carry D where `marks` says (`marks[0]` is level `from`, always set).
fn by_path(db: &mut Db, s: &Shape, r: usize, from: usize, depth: usize, marks: &[bool]) {
    one_by_one(db, s, r, 1, from - 1);
    let ssas: Vec<String> = (from..=depth).map(|n| ssa(n, marks[n - from])).collect();
    let mut io: Vec<u8> = (from..=depth).flat_map(|n| s.data(n, r)).collect();
    assert_eq!(db.call("ISRT", &ssas, &mut io), Status::OK, "{s:?}: D {marks:?} from level {from}");
}

/// Every record of `plan` (first D level, D marks) inserted both ways; the databases and the
/// check must agree.
fn same_both_ways(s: &Shape, plan: &[(usize, Vec<bool>)]) {
    let (mut path, mut single) = (Db::of(s), Db::of(s));
    let depth = s.depth();
    for (r, (from, marks)) in plan.iter().enumerate() {
        by_path(&mut path, s, r + 1, *from, depth, marks);
        one_by_one(&mut single, s, r + 1, 1, depth);
        path.sync_and_check();
        single.sync_and_check();
    }
    assert_eq!(path.dump(), single.dump(), "{s:?} {plan:?}");
}

/// Every first level and every subset of D on the levels below it.
fn every_subset(depth: usize) -> Vec<(usize, Vec<bool>)> {
    let mut out = vec![];
    for from in 1..depth {
        for bits in 0..1u32 << (depth - from) {
            let mut m = vec![true];
            m.extend((0..depth - from).map(|b| bits >> b & 1 == 1));
            out.push((from, m));
        }
    }
    out
}

#[test]
fn every_subset_of_d_over_2_3_and_5_levels() {
    for depth in [2, 3, 5] {
        same_both_ways(&Shape::plain(depth), &every_subset(depth));
    }
}

#[test]
fn twins_no_keys_variable_lengths_siblings_and_hdam() {
    for keys in [Key::Twins, Key::None] {
        let mut s = Shape::plain(3);
        s.keys = vec![Key::Unique, keys, keys];
        same_both_ways(&s, &every_subset(3));
    }
    let mut s = Shape::plain(5);
    s.variable = vec![false, true, false, true, true];
    s.sibling = vec![true, true, true, true, false];
    same_both_ways(&s, &every_subset(5));
    let mut s = Shape::plain(3);
    s.hdam = true;
    same_both_ways(&s, &every_subset(3));
}

#[test]
fn random_hierarchies_and_subsets_up_to_15_levels() {
    let mut x = 0x9E37_79B9_97F4_A7C1u64;
    let mut next = move |n: usize| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x % n as u64) as usize
    };
    for case in 0..60 {
        let depth = if case < 4 { 15 } else { 2 + next(14) };
        let mut s = Shape::plain(depth);
        for n in 1..depth {
            s.keys[n] = [Key::Unique, Key::Twins, Key::None][next(3)];
            s.variable[n] = next(4) == 0;
            s.sibling[n - 1] = next(4) == 0;
        }
        s.hdam = next(3) == 0;
        let plan: Vec<(usize, Vec<bool>)> = (0..6)
            .map(|_| {
                let from = 1 + next(depth - 1);
                let mut m = vec![true];
                m.extend((0..depth - from).map(|_| next(2) == 1));
                (from, m)
            })
            .collect();
        same_both_ways(&s, &plan);
    }
}

/// A level below the first D without an SSA, with a qualified one or with a C key: refused,
/// nothing inserted. The manual requires an unqualified SSA for each segment added and does
/// not name the status; AJ is OliviaDB's.
#[test]
fn a_level_below_d_without_an_unqualified_ssa_is_aj() {
    let s = Shape::plain(3);
    let io = || (1..=3).flat_map(|n| s.data(n, 1)).collect::<Vec<u8>>();
    let bad: [Vec<String>; 4] = [
        vec![ssa(1, true), ssa(3, false)],
        vec![ssa(1, true), "S02     (K02     = 0102)".into(), ssa(3, false)],
        vec![ssa(1, true), "S02     *D(K02     = 0102)".into(), ssa(3, false)],
        vec!["S01     *D(K01     = 0101)".into(), ssa(2, false), ssa(3, false)],
    ];
    for ssas in bad {
        let mut db = Db::of(&s);
        assert_eq!(db.call("ISRT", &ssas, &mut io()), Status::AJ, "{ssas:?}");
        db.sync_and_check();
        assert_eq!(db.dump(), vec![], "{ssas:?}");
    }
    // Above the first D an SSA may be qualified or left out.
    for upper in [vec!["S01     (K01     = 0101)".to_string()], vec![]] {
        let mut db = Db::of(&s);
        one_by_one(&mut db, &s, 1, 1, 1);
        let mut ssas = upper.clone();
        ssas.extend([ssa(2, true), ssa(3, false)]);
        let mut below: Vec<u8> = (2..=3).flat_map(|n| s.data(n, 1)).collect();
        assert_eq!(db.call("ISRT", &ssas, &mut below), Status::OK, "{ssas:?}");
        db.sync_and_check();
        assert_eq!(db.dump().len(), 3);
    }
}

/// A secondary index on a segment the path insert passes through or ends at: the check reads
/// the index against the data.
#[test]
fn a_path_insert_maintains_a_secondary_index() {
    for source in ["S02", "S03"] {
        let key = if source == "S02" { "K02" } else { "K03" };
        let dbd = format!(
            "         DBD   NAME=PDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=S01,PARENT=0,BYTES=12
         FIELD NAME=(K01,SEQ,U),BYTES=4,START=1
         LCHILD NAME=(XSEG,PIX),PTR=INDX
         XDFLD NAME=XF,SRCH={key},SEGMENT={source}
         SEGM  NAME=S02,PARENT=S01,BYTES=12
         FIELD NAME=(K02,SEQ,U),BYTES=4,START=1
         SEGM  NAME=S03,PARENT=S02,BYTES=12
         FIELD NAME=(K03,SEQ,U),BYTES=4,START=1
---
         DBD   NAME=PIX,ACCESS=INDEX
         SEGM  NAME=XSEG,PARENT=0,BYTES=4
         FIELD NAME=(XK,SEQ,U),BYTES=4,START=1
         LCHILD NAME=(S01,PDB),INDEX=XF"
        );
        let s = Shape::plain(3);
        let mut db = Db::new(&dbd, &s.sources().1, "PPSB");
        by_path(&mut db, &s, 1, 1, 3, &[true, false, false]);
        db.sync_and_check();
        assert_eq!(db.dump().len(), 3, "{source}");
    }
}

/// A logical DBD over the same three segments: the engine takes another way for it.
#[test]
fn a_path_insert_through_a_logical_dbd_stores_every_level() {
    let s = Shape::plain(3);
    let logical = "         DBD   NAME=PLOG,ACCESS=LOGICAL
         DATASET LOGICAL
         SEGM  NAME=S01,PARENT=0,SOURCE=((S01,DATA,PDB))
         SEGM  NAME=S02,PARENT=S01,SOURCE=((S02,DATA,PDB))
         SEGM  NAME=S03,PARENT=S02,SOURCE=((S03,DATA,PDB))";
    let (dbd, psb) = s.sources();
    let psb = psb.replace("DBDNAME=PDB", "DBDNAME=PLOG");
    for marks in [[true, false, false], [true, false, true], [true, true, false]] {
        let mut db = Db::new(&format!("{dbd}---\n{logical}"), &psb, "PPSB");
        by_path(&mut db, &s, 1, 1, 3, &marks);
        db.sync_and_check();
        assert_eq!(db.dump().len(), 3, "{marks:?}");
    }
}

/// After a path insert: a path get with any D, a path replace (N keeps a level), and a path
/// delete of a lower level.
#[test]
fn path_get_replace_and_delete_after_a_path_insert() {
    let s = Shape::plain(3);
    let mut db = Db::of(&s);
    by_path(&mut db, &s, 1, 1, 3, &[true, false, false]);
    let all = ["S01     *D(K01     = 0101)".to_string(), ssa(2, true), ssa(3, false)];
    let mut io = vec![0; 36];
    assert_eq!(db.call("GHU", &all, &mut io), Status::OK);
    assert_eq!(io, (1..=3).flat_map(|n| s.data(n, 1)).collect::<Vec<u8>>());
    io[4] = b'Z';
    io[28] = b'Y';
    assert_eq!(db.call("REPL", &["S01     *N ".to_string()], &mut io), Status::OK);
    db.sync_and_check();
    let d = db.dump();
    assert_eq!((d[0].2[4], d[2].2[4]), (b'b', b'Y'));
    assert_eq!(db.call("GHU", &all, &mut [0; 36]), Status::OK);
    assert_eq!(db.call("DLET", &["S02      ".to_string()], &mut io), Status::OK);
    db.sync_and_check();
    assert_eq!(db.dump().len(), 1);
}

/// Every stored key of the database, with its value.
fn entries(db: &Db) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut it = db.sys.db.iter(db.sys.db.last_ts());
    let pre = [0u8, 1];
    it.seek(&pre).unwrap();
    let mut out = vec![];
    while it.valid() && it.key().starts_with(&pre) {
        out.push((it.key().to_vec(), it.value().to_vec()));
        it.next().unwrap();
    }
    out
}

/// The damage releases up to 0.6.10 left: in each of `records`, an S03 stored directly under
/// its root. Written beside the engine, which no longer writes such a key.
fn damage(db: &mut Db, records: &[usize]) {
    let s = Shape::plain(3);
    let mut other = Db::of(&s);
    one_by_one(&mut other, &s, 9, 1, 3);
    other.p.sync_point(&mut other.sys).unwrap();
    let (deepest, value) = entries(&other).into_iter().max_by_key(|e| e.0.len()).unwrap();
    let roots: Vec<Vec<u8>> = entries(db).into_iter().map(|e| e.0).filter(|k| k.len() == 8).collect();
    let ops: Vec<_> = records.iter().map(|&r| ([roots[r - 1].clone(), deepest[14..].to_vec()].concat(), Some(value.clone()))).collect();
    db.sys.db.commit(&ops).unwrap();
}

/// The recipe of the upgrade note for a damaged database: the check names every damaged
/// record; its good segments are read; GHU of the root and DLET remove the record, the
/// damaged segment with it; the record is inserted again.
#[test]
fn a_damaged_record_is_found_read_removed_and_inserted_again() {
    let mut s = Shape::plain(3);
    s.sibling = vec![true, false, false];
    let mut db = Db::of(&s);
    let sib = |r: usize| format!("BB{r:010}").into_bytes();
    for r in 1..=3 {
        one_by_one(&mut db, &s, r, 1, 3);
        assert_eq!(db.call("ISRT", &[format!("S01     (K01     = {:04})", r * 100 + 1), "B01      ".into()], &mut sib(r)), Status::OK);
    }
    db.p.sync_point(&mut db.sys).unwrap();
    let good = db.dump_of_records(3);
    damage(&mut db, &[1, 3]);
    let at = db.sys.db.last_ts();
    let found = db.sys.check(at, Charset::Ascii).unwrap().findings;
    let messages: Vec<&str> = found.iter().map(|f| f.message.as_str()).collect();
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert!(messages[0].starts_with("root 1 of database PDB "), "{messages:?}");
    assert!(messages[1].starts_with("root 3 of database PDB "), "{messages:?}");
    for r in [1usize, 3] {
        let root = format!("S01     (K01     = {:04})", r * 100 + 1);
        // The good segments, by GNP under the root and by the path.
        let mut io = vec![0; 64];
        assert_eq!(db.call("GU", std::slice::from_ref(&root), &mut io), Status::OK);
        assert_eq!(db.call("GNP", &[], &mut io), Status::OK);
        assert_eq!(&io[..12], s.data(2, r).as_slice());
        assert_eq!(db.call("GNP", &[], &mut io), Status::OK);
        assert_eq!(&io[..12], s.data(3, r).as_slice());
        assert_eq!(db.call("GNP", &[], &mut io), Status(*b"AO"));
        // A segment type the DBD declares after the damaged one cannot be read: the search
        // passes the damaged entry. It comes from the source or a backup.
        assert_eq!(db.call("GU", &[root.clone(), "B01      ".into()], &mut io), Status(*b"AO"));
        // Remove the record and insert it again.
        assert_eq!(db.call("GHU", std::slice::from_ref(&root), &mut io), Status::OK);
        assert_eq!(db.call("DLET", &[], &mut io), Status::OK);
        db.p.sync_point(&mut db.sys).unwrap();
        one_by_one(&mut db, &s, r, 1, 3);
        assert_eq!(db.call("ISRT", &[root, "B01      ".into()], &mut sib(r)), Status::OK);
    }
    db.sync_and_check();
    assert_eq!(db.dump_of_records(3), good);
}
