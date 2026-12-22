// SPDX-License-Identifier: Apache-2.0
//! Which position a call keeps: every combination of no code, a qualification, U, V and a
//! left-out SSA on the levels above the segment, for every depth of the position, against a
//! model written from the manuals (not from the engine):
//!
//! * U "prevents position from being moved from a segment" and is ignored on a qualified SSA
//!   (Application Programming APIs, IMS 15.5, "U command code",
//!   https://www.ibm.com/docs/en/SSEPH2_15.5.0/com.ibm.ims155.doc.apr/ims_ucmdcode.htm);
//! * V uses "the position that is established at that level and above as a qualification"
//!   and is ignored on a qualified level ("V command code",
//!   https://www.ibm.com/docs/en/SSEPH2_15.5.0/com.ibm.ims155.doc.apr/ims_vcmdcode.htm);
//! * an unqualified SSA is satisfied by the first occurrence on a correct path; a left-out SSA
//!   comes from the position when that level has one, else it is unqualified, and a call
//!   without the root SSA does not move from the root of the position ("ISRT call" and
//!   "GU/GHU call", https://www.ibm.com/docs/en/SSEPH2_15.5.0/com.ibm.ims155.doc.apr/ims_isrtcall.htm
//!   and https://www.ibm.com/docs/en/SSEPH2_15.5.0/com.ibm.ims155.doc.apr/ims_gughucall.htm).
//!
//! The manuals do not say what an unqualified SSA without a code means above a level held
//! by U; the model takes the held segment's parents, as for V.

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::sync::Arc;

const HIDAM: &str = "ACCESS=(HIDAM,VSAM)";
const HDAM: &str = "ACCESS=(HDAM,VSAM),RMNAME=(OLVHASH1,2,40)";

fn dbd(access: &str) -> String {
    format!(
        "         DBD   NAME=TREEDB,{access}
         SEGM  NAME=ROOT,PARENT=0,BYTES=8
         FIELD NAME=(RKEY,SEQ,U),BYTES=4,START=1,TYPE=C
         SEGM  NAME=PAR,PARENT=ROOT,BYTES=8
         FIELD NAME=PNAME,BYTES=4,START=1,TYPE=C
         SEGM  NAME=MID,PARENT=PAR,BYTES=8
         FIELD NAME=(MKEY,SEQ,M),BYTES=4,START=1,TYPE=C
         SEGM  NAME=LEAF,PARENT=MID,BYTES=8
         FIELD NAME=LNAME,BYTES=4,START=1,TYPE=C
         DBDGEN
         FINISH
         END
"
    )
}

const PSB: &str = "         PCB   TYPE=DB,DBDNAME=TREEDB,PROCOPT=A,KEYLEN=8
         SENSEG NAME=ROOT,PARENT=0
         SENSEG NAME=PAR,PARENT=ROOT
         SENSEG NAME=MID,PARENT=PAR
         SENSEG NAME=LEAF,PARENT=MID
         PSBGEN LANG=COBOL,PSBNAME=TREEP
         END
";

const SEGS: [&str; 4] = ["ROOT", "PAR", "MID", "LEAF"];
const FIELDS: [&str; 4] = ["RKEY", "PNAME", "MKEY", "LNAME"];
/// The two values of a level: the first and the second occurrence under every parent.
const NAMES: [[&str; 2]; 4] = [["R001", "R002"], ["P001", "P002"], ["M001", "M002"], ["L001", "L002"]];

struct Run {
    prog: Program,
    mask: Vec<u8>,
}

impl Run {
    fn new(sys: &mut System) -> Run {
        let prog = sys.schedule("TREEP", Runtime::ASCII_BE).unwrap();
        let mut mask = vec![0u8; prog.mask_len(PcbRef::Db(0))];
        prog.init_mask(PcbRef::Db(0), &mut mask);
        Run { prog, mask }
    }

    fn call(&mut self, sys: &mut System, func: &str, ssas: &[String], data: &str) -> (Status, String) {
        let f = format!("{func:<4}");
        let refs: Vec<&[u8]> = ssas.iter().map(|s| s.as_bytes()).collect();
        let mut io = [b' '; 40];
        io[..data.len()].copy_from_slice(data.as_bytes());
        let st = self.prog.call(sys, f.as_bytes(), PcbRef::Db(0), &mut self.mask, &mut io, &refs);
        (st, String::from_utf8_lossy(&io[..8]).into_owned())
    }

    /// The segment name in the PCB mask.
    fn seg(&self) -> String {
        String::from_utf8_lossy(&self.mask[20..28]).trim_end().to_string()
    }
}

/// A segment of the database: the data of the segments from the root down to it.
type Path = Vec<String>;

fn ssa(level: usize, qual: Option<usize>, code: char) -> String {
    let name = SEGS[level];
    match qual {
        Some(v) => format!("{name:<8}({:<8} ={})", FIELDS[level], NAMES[level][v]),
        None if code == ' ' => format!("{name:<8} "),
        None => format!("{name:<8}*{code} "),
    }
}

/// The database in hierarchic order.
fn dump(sys: &mut System, r: &mut Run) -> Vec<Path> {
    let mut out: Vec<Path> = vec![];
    let mut path: Path = vec![];
    let (mut st, mut data) = r.call(sys, "GU", &[ssa(0, None, ' ')], "");
    while st != Status(*b"GB") {
        assert!(st == Status::OK || st.0 == *b"GA" || st.0 == *b"GK", "dump {st:?}");
        let level = SEGS.iter().position(|s| *s == r.seg()).unwrap();
        path.truncate(level);
        path.push(data);
        out.push(path.clone());
        (st, data) = r.call(sys, "GN", &[], "");
    }
    out
}

/// Two roots, two PARs under each, two MIDs under each, two LEAFs under each; the data is the
/// name (the same under every parent) and a number that tells the segments apart.
fn load(access: &str, seed: u64) -> System {
    let v: Arc<dyn Vfs> = SimVfs::new(seed);
    let mut sys = System::open(v, "pt", Options::tiny()).unwrap();
    sys.define_dbd(&dbd(access)).unwrap();
    sys.define_psb(PSB).unwrap();
    sys.randomizers.register("*", Arc::new(oliviadb_dli::randomizer::OlvHash1));
    let mut r = Run::new(&mut sys);
    let mut tag = 0;
    fn add(sys: &mut System, r: &mut Run, tag: &mut u32, path: &mut Vec<usize>) {
        let level = path.len();
        for (v, name) in NAMES[level].iter().enumerate() {
            path.push(v);
            *tag += 1;
            let mut ssas: Vec<String> = path.iter().enumerate().take(level).map(|(l, &v)| ssa(l, Some(v), ' ')).collect();
            // PAR has no sequence field: qualified by name, LAST is where it goes anyway.
            ssas.push(ssa(level, None, ' '));
            let data = format!("{name}{tag:04}");
            let (st, _) = r.call(sys, "ISRT", &ssas, &data);
            assert_eq!(st, Status::OK, "load {ssas:?}");
            if level < 3 {
                add(sys, r, tag, path);
            }
            path.pop();
        }
    }
    add(&mut sys, &mut r, &mut tag, &mut vec![]);
    r.prog.terminate(&mut sys).unwrap();
    sys
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Code {
    /// No SSA for this level (only above the first SSA of the call).
    Omit,
    Plain,
    /// Qualified with the value the position has at this level, or the other one.
    Qual(usize),
    U,
    V,
}

const CODES: [Code; 6] = [Code::Omit, Code::Plain, Code::Qual(1), Code::Qual(0), Code::U, Code::V];

/// Every choice of codes for `levels` levels above the segment; SSAs are left out only from
/// the top down.
fn combinations(levels: usize) -> Vec<Vec<Code>> {
    let mut all: Vec<Vec<Code>> = vec![vec![]];
    for _ in 0..levels {
        all = all
            .iter()
            .flat_map(|c| {
                CODES.iter().filter(|&&n| n != Code::Omit || c.iter().all(|&x| x == Code::Omit)).map(move |&n| {
                    let mut c = c.clone();
                    c.push(n);
                    c
                })
            })
            .collect();
    }
    all
}

fn ssas_of(codes: &[Code], target: char) -> Vec<String> {
    let mut out = vec![];
    for (l, c) in codes.iter().enumerate() {
        match c {
            Code::Omit => {}
            Code::Plain => out.push(ssa(l, None, ' ')),
            Code::Qual(v) => out.push(ssa(l, Some(*v), ' ')),
            Code::U => out.push(ssa(l, None, 'U')),
            Code::V => out.push(ssa(l, None, 'V')),
        }
    }
    out.push(ssa(codes.len(), None, target));
    out
}

/// How many leading levels of the position hold for this call.
fn held(codes: &[Code], target: char, position: &Path) -> usize {
    let fits = |l: usize| match codes[l] {
        Code::Qual(v) => position[l].starts_with(NAMES[l][v]),
        _ => true,
    };
    let valid = (0..codes.len().min(position.len())).take_while(|&l| fits(l)).count();
    let u = (0..valid).filter(|&l| codes[l] == Code::U).map(|l| l + 1).max().unwrap_or(0);
    let top_v = if target == 'V' { Some(codes.len()) } else { codes.iter().rposition(|&c| c == Code::V) };
    let v = top_v.map_or(0, |v| valid.min(v + 1));
    let left_out = codes.iter().take_while(|&&c| c == Code::Omit).count().min(valid);
    u.max(v).max(left_out)
}

/// Whether the segment at `path` is under the held position and satisfies the qualifications.
fn matches(path: &Path, codes: &[Code], position: &Path, held: usize) -> bool {
    path[..held] == position[..held]
        && codes.iter().enumerate().all(|(l, c)| match c {
            Code::Qual(v) => path[l].starts_with(NAMES[l][*v]),
            _ => true,
        })
}

/// Establish a position `depth` levels deep, on the second occurrence at every level (of the
/// second root in database order); depth 0 is no position.
fn position(sys: &mut System, r: &mut Run, all: &[Path], depth: usize) -> Path {
    if depth == 0 {
        while r.call(sys, "GN", &[], "").0 != Status(*b"GB") {}
        return vec![];
    }
    let second = all.iter().filter(|p| p.len() == 1).nth(1).unwrap()[0].clone();
    let root = format!("ROOT    (RKEY     ={})", &second[..4]);
    let (st, mut data) = r.call(sys, "GU", &[root], "");
    assert_eq!(st, Status::OK);
    let mut at = vec![data.clone()];
    for level in 1..depth {
        for _ in 0..2 {
            let st;
            (st, data) = r.call(sys, "GNP", &[ssa(level, None, ' ')], "");
            assert!(st == Status::OK || st.0 == *b"GA" || st.0 == *b"GK", "position {st:?}");
        }
        at.push(data.clone());
    }
    at
}

struct Failures(Vec<String>, usize);

impl Failures {
    fn check(&mut self, ok: bool, what: impl FnOnce() -> String) {
        self.1 += 1;
        if !ok {
            self.0.push(what());
        }
    }

    fn done(self) {
        let n = self.0.len();
        assert!(n == 0, "{n} of {} cases differ:\n{}", self.1, self.0.iter().take(20).cloned().collect::<Vec<_>>().join("\n"));
    }
}

#[test]
fn isrt_keeps_the_position_the_codes_name() {
    let mut f = Failures(vec![], 0);
    for (access, seed) in [(HIDAM, 1), (HDAM, 2)] {
        let mut sys = load(access, seed);
        let mut r = Run::new(&mut sys);
        let all = dump(&mut sys, &mut r);
        r.prog.abort();
        // The segment inserted is a MID (3 levels) or a LEAF (4 levels).
        for levels in [2, 3] {
            for codes in combinations(levels) {
                for target in [' ', 'U', 'V'] {
                    for depth in 0..=4 {
                        let mut r = Run::new(&mut sys);
                        let at = position(&mut sys, &mut r, &all, depth);
                        // With no SSA but the segment's, a level without a position is GE
                        // (the manual: "you must be sure that current position is at the
                        // correct place").
                        let expected = if codes.iter().all(|&c| c == Code::Omit) && at.len() < levels {
                            None
                        } else {
                            let held = held(&codes, target, &at);
                            all.iter().find(|p| p.len() == levels && matches(p, &codes, &at, held)).cloned()
                        };
                        let ssas = ssas_of(&codes, target);
                        // A key that sorts last among its twins.
                        let (st, _) = r.call(&mut sys, "ISRT", &ssas, "M009NEW ");
                        let got = (st == Status::OK).then(|| {
                            let new = dump(&mut sys, &mut r).into_iter().find(|p| p.last().unwrap().ends_with("NEW ")).unwrap();
                            new[..levels].to_vec()
                        });
                        f.check(got == expected, || format!("{access} position {at:?} ISRT {ssas:?}: {st:?} under {got:?}, expected {expected:?}"));
                        r.prog.abort();
                    }
                }
            }
        }
    }
    f.done();
}

#[test]
fn gets_keep_the_position_the_codes_name() {
    let mut f = Failures(vec![], 0);
    for (access, seed) in [(HIDAM, 3), (HDAM, 4)] {
        let mut sys = load(access, seed);
        let mut r = Run::new(&mut sys);
        let all = dump(&mut sys, &mut r);
        r.prog.abort();
        for levels in [2, 3] {
            for codes in combinations(levels) {
                for func in ["GU", "GHU", "GN", "GHN", "GNP", "GHNP"] {
                    // GNP needs the parentage the GU on the root sets.
                    for depth in usize::from(func.ends_with("NP"))..=4 {
                        let mut r = Run::new(&mut sys);
                        let at = position(&mut sys, &mut r, &all, depth);
                        // A GU goes to the first segment that fits; GN and GNP go forward
                        // from the position, and a left-out SSA holds nothing for them.
                        let forward = !func.ends_with('U');
                        let held = if forward {
                            let codes: Vec<Code> = codes.iter().map(|&c| if c == Code::Omit { Code::Plain } else { c }).collect();
                            held(&codes, ' ', &at)
                        } else {
                            held(&codes, ' ', &at)
                        };
                        let after = if forward && depth > 0 { all.iter().position(|p| *p == at).unwrap() + 1 } else { 0 };
                        let root = if func.ends_with("NP") { Some(&at[0]) } else { None };
                        let expected = all[after..]
                            .iter()
                            .find(|p| p.len() == levels + 1 && root.is_none_or(|r| p[0] == *r) && matches(p, &codes, &at, held))
                            .map(|p| p[levels].clone());
                        let ssas = ssas_of(&codes, ' ');
                        let (st, data) = r.call(&mut sys, func, &ssas, "");
                        let got = (st == Status::OK || st.0 == *b"GA" || st.0 == *b"GK").then_some(data);
                        f.check(got == expected, || format!("{access} position {at:?} {func} {ssas:?}: {st:?} {got:?}, expected {expected:?}"));
                        r.prog.abort();
                    }
                }
            }
        }
    }
    f.done();
}

/// "If used in conjunction with command code F or L, the U command code is disregarded at the
/// level and all lower levels of SSA for that call" ("U command code"). F is disregarded on
/// GU and GHU, and F and L at the root ("F command code",
/// https://www.ibm.com/docs/en/SSEPH2_15.5.0/com.ibm.ims155.doc.apr/ims_fcmdcode.htm, "L
/// command code", .../ims_lcmdcode.htm): there U holds.
#[test]
fn f_and_l_put_u_aside() {
    let mut f = Failures(vec![], 0);
    let mut sys = load(HIDAM, 5);
    let mut r = Run::new(&mut sys);
    let all = dump(&mut sys, &mut r);
    r.prog.abort();
    let at = |names: &[&str]| {
        all.iter().filter(|p| p.len() == names.len()).filter(|p| p.iter().zip(names).all(|(d, n)| d.starts_with(n))).map(|p| p.to_vec()).collect::<Vec<_>>()
    };
    let ssa_cc = |level: usize, cc: &str| format!("{:<8}*{cc} ", SEGS[level]);
    let plain = |level: usize| ssa(level, None, ' ');
    // The position is on R002 and on one of its PARs and that PAR's first MID; the call names
    // the other PAR with F or L.
    for (on, code, expected) in [("P001", "LU", "P002"), ("P002", "FU", "P001")] {
        for func in ["ISRT", "GU", "GN", "GNP"] {
            // F is disregarded on a GU: U holds the PAR of the position.
            let expected = if func == "GU" && code == "FU" { on } else { expected };
            // A GN or GNP goes forward; F backs it up, L takes the last.
            let mut r = Run::new(&mut sys);
            // Parentage stays at the root: GU on it, then GNPs.
            assert_eq!(r.call(&mut sys, "GU", &[ssa(0, Some(1), ' ')], "").0, Status::OK);
            for _ in 0..if on == "P001" { 1 } else { 2 } {
                let (st, _) = r.call(&mut sys, "GNP", &[plain(1)], "");
                assert!(st == Status::OK || st.0 == *b"GK" || st.0 == *b"GA", "{st:?}");
            }
            assert_eq!(r.call(&mut sys, "GNP", &[plain(2)], "").0.0[0], b' ');
            let parent = at(&["R002", expected]).remove(0);
            // U on the MID level below is disregarded too: the first MID and LEAF of that PAR.
            let ssas = [ssa(0, None, 'U'), ssa_cc(1, code), ssa_cc(2, "U"), plain(3)];
            let first = all.iter().find(|p| p.len() == 4 && p[..2] == parent[..]).unwrap().clone();
            if func == "ISRT" {
                let (st, _) = r.call(&mut sys, func, &ssas, "L009NEW ");
                let new = dump(&mut sys, &mut r).into_iter().find(|p| p.last().unwrap().ends_with("NEW "));
                let got = new.map(|p| p[..3].to_vec());
                f.check(st == Status::OK && got.as_deref() == Some(&first[..3]), || format!("{on} ISRT *{code}: {st:?} {got:?}, expected {first:?}"));
            } else {
                // On a GU with F, U holds the MID of the position, the first of its PAR.
                let (st, data) = r.call(&mut sys, func, &ssas, "");
                let ok = (st == Status::OK || st.0 == *b"GA" || st.0 == *b"GK") && data == first[3];
                f.check(ok, || format!("{on} {func} *{code}: {st:?} {data:?}, expected {:?}", first[3]));
            }
            r.prog.abort();
        }
    }
    f.done();
}
