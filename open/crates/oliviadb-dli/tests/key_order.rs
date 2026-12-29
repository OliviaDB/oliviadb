// SPDX-License-Identifier: Apache-2.0
//! EBCDIC key order for programs that run in ASCII (OliviaDB/oliviadb#1085).
//!
//! The expected results are those of the same calls on the same data kept in EBCDIC, whose
//! order is the IBM collating sequence (code page 037: lower-case letters, then upper-case,
//! then digits; LOW-VALUES lowest, HIGH-VALUES highest): that run uses no key translation.
//! The run with ASCII data and the setting must give the same segments, key feedback and
//! status codes, its characters translated to code page 037.

use oliviadb_core::Options;
use oliviadb_core::cp037::A2E;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::ebcdic::Charset;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::sync::Arc;

fn dbd(access: &str) -> String {
    format!(
        "         DBD   NAME=KEYDB,ACCESS={access}
         SEGM  NAME=ROOT,PARENT=0,BYTES=14
         FIELD NAME=(RKEY,SEQ,U),BYTES=4,START=1
         FIELD NAME=RNAME,BYTES=6,START=5,TYPE=C
         FIELD NAME=RCITY,BYTES=4,START=11,TYPE=C
         LCHILD NAME=(XCITY,CIX),PTR=INDX
         XDFLD NAME=CITYX,SRCH=RCITY
         SEGM  NAME=CHILD,PARENT=ROOT,BYTES=10
         FIELD NAME=(CKEY,SEQ,U),BYTES=6,START=1
         FIELD NAME=CNUM,BYTES=2,START=3,TYPE=P
         FIELD NAME=CTEXT,BYTES=4,START=7
         SEGM  NAME=TWIN,PARENT=CHILD,BYTES=4
         FIELD NAME=(TKEY,SEQ,M),BYTES=2,START=1
         DBDGEN
         FINISH
         END
"
    )
}

const CIX: &str = "         DBD   NAME=CIX,ACCESS=INDEX
         SEGM  NAME=XCITY,PARENT=0,BYTES=4
         FIELD NAME=(CITY,SEQ,M),BYTES=4,START=1
         LCHILD NAME=(ROOT,KEYDB),INDEX=CITYX,PTR=SNGL
         DBDGEN
         FINISH
         END
";

const PSB: &str = "         PCB   TYPE=DB,DBDNAME=KEYDB,PROCOPT=A,KEYLEN=12
         SENSEG NAME=ROOT,PARENT=0
         SENSEG NAME=CHILD,PARENT=ROOT
         SENSEG NAME=TWIN,PARENT=CHILD
         PCB   TYPE=DB,DBDNAME=KEYDB,PROCOPT=A,KEYLEN=12,PROCSEQ=CIX
         SENSEG NAME=ROOT,PARENT=0
         SENSEG NAME=CHILD,PARENT=ROOT
         PCB   TYPE=DB,DBDNAME=CIX,PROCOPT=G,KEYLEN=4
         SENSEG NAME=XCITY,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=KEYPSB,CMPAT=YES
         END
";

/// A part of an I/O area or an SSA: characters (in the run's character set) or bytes that are
/// the same in both (packed, LOW-VALUES, HIGH-VALUES).
#[derive(Clone, Copy)]
enum P<'a> {
    T(&'a str),
    B(&'a [u8]),
}
use P::{B, T};

fn bytes(cs: Charset, parts: &[P]) -> Vec<u8> {
    let mut v = vec![];
    for p in parts {
        match p {
            T(s) => v.extend(cs.encode(s.as_bytes())),
            B(b) => v.extend_from_slice(b),
        }
    }
    v
}

/// The character positions of each segment's data and of its key, written by hand from the
/// DBD above (CHILD: positions 3-4 are packed, so a character key with a packed part).
fn data_chars(seg: &str) -> &'static [(usize, usize)] {
    match seg {
        "ROOT" => &[(0, 14)],
        "CHILD" => &[(0, 2), (4, 10)],
        "TWIN" => &[(0, 2)],
        "XCITY" => &[(0, 4)],
        _ => panic!("{seg}"),
    }
}

fn key_chars(seg: &str) -> (usize, &'static [(usize, usize)]) {
    match seg {
        "ROOT" => (4, &[(0, 4)]),
        "CHILD" => (6, &[(0, 2), (4, 6)]),
        "TWIN" => (2, &[(0, 2)]),
        "XCITY" => (4, &[(0, 4)]),
        _ => panic!("{seg}"),
    }
}

/// ASCII bytes to what the EBCDIC run has: the character positions in code page 037, LOW-VALUES
/// and HIGH-VALUES as they are.
fn as_ebcdic(b: &mut [u8], at: usize, ranges: &[(usize, usize)]) {
    for &(a, e) in ranges {
        for x in b.iter_mut().take(at + e).skip(at + a) {
            if *x != 0xFF {
                *x = A2E[*x as usize];
            }
        }
    }
}

/// The ASCII data of the comparisons is plain: no byte of a character position is X'9F'.
struct Db {
    sys: System,
    prog: Program,
    rt: Runtime,
    masks: Vec<Vec<u8>>,
    log: Vec<String>,
}

/// Roots by the low nibbles of the key bytes, so that the placement depends on which bytes
/// the module is given.
struct ByKeyBytes;
impl oliviadb_dli::randomizer::Randomizer for ByKeyBytes {
    fn randomize(&self, key: &[u8], rm: &oliviadb_dli::dbd::Rmname) -> (u32, u32) {
        let s: u32 = key.iter().map(|&b| u32::from(b)).sum();
        (1 + s % rm.blocks, 1)
    }
}

const ROOTS: &[(&[P], &str, &str)] = &[
    (&[T("a1  ")], "lower ", "rome"),
    (&[T("A1  ")], "upper ", "ROME"),
    (&[T("ZZ  ")], "zz    ", "Zug "),
    (&[T("1A  ")], "digit ", "1abc"),
    (&[T("aZ  ")], "az    ", "zug "),
    (&[T("9999")], "nines ", "ROME"),
    (&[B(&[0, 0, 0, 0])], "low   ", "    "),
    (&[B(&[0xFF, 0xFF, 0xFF, 0xFF])], "high  ", "Oslo"),
    (&[T("M"), B(&[0xFF, 0xFF, 0xFF])], "mhigh ", "oslo"),
];

const CHILDREN: &[&[P]] = &[
    &[T("a1"), B(&[0x12, 0x3C]), T("x "), T("text")],
    &[T("A1"), B(&[0x12, 0x3C]), T("x "), T("TEXT")],
    &[T("A1"), B(&[0x00, 0x1C]), T("x "), T("9xyz")],
    &[T("1A"), B(&[0x99, 0x9C]), T("a1"), T("Text")],
    &[T("zz"), B(&[0x00, 0x1D]), T("1 "), T("    ")],
    &[B(&[0xFF, 0xFF]), B(&[0x12, 0x3C]), T("  "), T("hi  ")],
];

impl Db {
    fn new(access: &str, rt: Runtime, ordered: bool) -> Db {
        let v: Arc<dyn Vfs> = SimVfs::new(11);
        let mut sys = System::open(v, "keys", Options::tiny()).unwrap();
        sys.randomizers.register("BYKEY", Arc::new(ByKeyBytes));
        sys.define_dbd(&dbd(access)).unwrap();
        sys.define_dbd(CIX).unwrap();
        sys.define_psb(PSB).unwrap();
        if ordered {
            sys.keep_ebcdic_order("KEYDB").unwrap();
        }
        let prog = sys.schedule("KEYPSB", rt).unwrap();
        let masks = (0..prog.pcb_count())
            .map(|i| {
                let mut m = vec![0u8; prog.mask_len(PcbRef::Db(i))];
                prog.init_mask(PcbRef::Db(i), &mut m);
                m
            })
            .collect();
        Db { sys, prog, rt, masks, log: vec![] }
    }

    fn translates(&self) -> bool {
        self.rt.charset == Charset::Ascii
    }

    /// One call on PCB `pcb` (from 0). The line recorded holds the status and, when a segment
    /// came back, its name, key feedback and data as the EBCDIC run writes them.
    fn call(&mut self, pcb: usize, func: &str, io: &[P], ssas: &[&[P]]) -> Status {
        let cs = self.rt.charset;
        let f = cs.encode(format!("{func:<4}").as_bytes());
        let ssas: Vec<Vec<u8>> = ssas.iter().map(|s| bytes(cs, s)).collect();
        let refs: Vec<&[u8]> = ssas.iter().map(|s| s.as_slice()).collect();
        let mut area = vec![cs.space(); 40];
        let data = bytes(cs, io);
        area[..data.len()].copy_from_slice(&data);
        let st = self.prog.call(&mut self.sys, &f, PcbRef::Db(pcb), &mut self.masks[pcb], &mut area, &refs);
        let mut line = format!("{func} {} {}", pcb, String::from_utf8_lossy(&st.0));
        if matches!(st, Status::OK | Status::GA | Status::GK) && matches!(func, "GN" | "GNP" | "GU") {
            let m = &self.masks[pcb];
            let seg = String::from_utf8_lossy(&cs.decode(&m[20..28])).trim_end().to_string();
            let n = self.rt.read_fullword(&m[28..32]) as usize;
            let mut kfb = m[36..36 + n].to_vec();
            let mut len = 0;
            for &(a, e) in data_chars(&seg) {
                len = len.max(a.max(e));
            }
            let mut got = area[..len].to_vec();
            if self.translates() {
                as_ebcdic(&mut got, 0, data_chars(&seg));
                // Key feedback: the keys down to the segment, root first.
                let path: &[&str] = match seg.as_str() {
                    "ROOT" => &["ROOT"],
                    "CHILD" => &["ROOT", "CHILD"],
                    "TWIN" => &["ROOT", "CHILD", "TWIN"],
                    _ => &["XCITY"],
                };
                let mut at = 0;
                for (i, s) in path.iter().enumerate() {
                    // Through the secondary index the root's part is the search field.
                    let s = if pcb == 1 && i == 0 { "XCITY" } else { s };
                    let (l, ranges) = key_chars(s);
                    as_ebcdic(&mut kfb, at, ranges);
                    at += l;
                }
            }
            line += &format!(" {seg} kfb={kfb:02X?} data={got:02X?}");
        }
        self.log.push(line);
        st
    }

    /// The call repeated until it does not return a segment.
    fn walk(&mut self, pcb: usize, func: &str, ssas: &[&[P]]) {
        for _ in 0..200 {
            let st = self.call(pcb, func, &[], ssas);
            if !matches!(st, Status::OK | Status::GA | Status::GK) {
                return;
            }
        }
        panic!("no end");
    }

    fn load(&mut self) {
        for (key, name, city) in ROOTS {
            let mut io: Vec<P> = key.to_vec();
            io.extend([T(name), T(city)]);
            assert_eq!(self.call(0, "ISRT", &io, &[&[T("ROOT     ")]]), Status::OK);
            let mut ssa: Vec<P> = vec![T("ROOT    (RKEY    = ")];
            ssa.extend_from_slice(key);
            ssa.push(T(")"));
            for (i, child) in CHILDREN.iter().enumerate() {
                assert_eq!(self.call(0, "ISRT", child, &[&ssa, &[T("CHILD    ")]]), Status::OK);
                if i < 2 {
                    for t in ["b1", "A2", "B1", "b1", "11"] {
                        let c: Vec<P> = vec![T("CHILD   (CKEY    = "), child[0], child[1], child[2], T(")")];
                        assert_eq!(self.call(0, "ISRT", &[T(t), T("tw")], &[&ssa, &c, &[T("TWIN     ")]]), Status::OK);
                    }
                }
            }
        }
    }

    /// Every way of asking by key and by character field, then changes, then again.
    fn scenario(&mut self) {
        self.load();
        self.queries();
        // Changes that move entries in the key order and in the index.
        let hold = [T("ROOT    (RKEY    = A1  )")];
        assert_eq!(self.call(0, "GHU", &[], &[&hold]), Status::OK);
        assert_eq!(self.call(0, "REPL", &[T("A1  "), T("new   "), T("Alba")], &[]), Status::OK);
        assert_eq!(self.call(0, "GHU", &[], &[&[T("ROOT    (RKEY    = ZZ  )")]]), Status::OK);
        assert_eq!(self.call(0, "DLET", &[T("ZZ  "), T("zz    "), T("Zug ")], &[]), Status::OK);
        for k in ["m1  ", "M1  ", "1m  "] {
            assert_eq!(self.call(0, "ISRT", &[T(k), T("late  "), T("alba")], &[&[T("ROOT     ")]]), Status::OK);
        }
        assert_eq!(self.call(0, "ISRT", &[T("M1  "), T("again "), T("alba")], &[&[T("ROOT     ")]]), Status::II);
        self.walk(0, "GN", &[]);
        self.walk(1, "GN", &[]);
        self.walk(2, "GN", &[]);
    }

    fn queries(&mut self) {
        self.walk(0, "GN", &[]);
        // The first call of each walk starts over.
        let pivots: &[&[P]] = &[&[T("A1  ")], &[T("a1  ")], &[T("9999")], &[T("M   ")], &[B(&[0, 0, 0, 0])], &[B(&[0xFF, 0xFF, 0xFF, 0xFF])]];
        for op in ["= ", "> ", ">=", "< ", "<=", "NE"] {
            for p in pivots {
                let mut ssa: Vec<P> = vec![T("ROOT    (RKEY    "), T(op)];
                ssa.extend_from_slice(p);
                ssa.push(T(")"));
                self.call(0, "GU", &[], &[&ssa]);
                self.walk(0, "GN", &[&ssa]);
                // Position after the search, found or not.
                self.call(0, "GN", &[], &[]);
                // The same on a character field that is no key.
                let mut ssa: Vec<P> = vec![T("ROOT    (RCITY   "), T(op)];
                ssa.extend_from_slice(p);
                ssa.push(T(")"));
                self.call(0, "GU", &[], &[&ssa]);
                self.walk(0, "GN", &[&ssa]);
            }
            for (key, ..) in &ROOTS[..3] {
                let mut root: Vec<P> = vec![T("ROOT    (RKEY    = ")];
                root.extend_from_slice(key);
                root.push(T(")"));
                for c in [&CHILDREN[1], &CHILDREN[0], &CHILDREN[5]] {
                    // On the key, which has a packed part, and on the character field.
                    let child: Vec<P> = vec![T("CHILD   (CKEY    "), T(op), c[0], c[1], c[2], T(")")];
                    self.call(0, "GU", &[], &[&root]);
                    self.walk(0, "GNP", &[&child]);
                    self.call(0, "GN", &[], &[]);
                    let text: Vec<P> = vec![T("CHILD   (CTEXT   "), T(op), c[3], T(")")];
                    self.call(0, "GU", &[], &[&root]);
                    self.walk(0, "GNP", &[&text]);
                }
                for t in ["A2", "b1"] {
                    let twin = [T("TWIN    (TKEY    "), T(op), T(t), T(")")];
                    self.call(0, "GU", &[], &[&root]);
                    self.walk(0, "GNP", &[&twin]);
                }
            }
        }
        // Position after GE: a key that is not there, then what follows it.
        for k in ["B   ", "b   ", "5   ", "A0  "] {
            self.call(0, "GU", &[], &[&[T("ROOT    (RKEY    = "), T(k), T(")")]]);
            self.call(0, "GN", &[], &[]);
            self.call(0, "GU", &[], &[&[T("ROOT    (RKEY    = A1  )")], &[T("CHILD   (CKEY    = "), T(k), T("  )")]]);
            self.call(0, "GN", &[], &[]);
        }
        // Boolean qualifications, a range and command codes.
        let range = [T("ROOT    (RKEY    >=aZ  &RKEY    <=ZZ  )")];
        self.call(0, "GU", &[], &[&range]);
        self.walk(0, "GN", &[&range]);
        let either = [T("ROOT    (RKEY    < A1  |RKEY    > ZZ  )")];
        self.call(0, "GU", &[], &[&either]);
        self.walk(0, "GN", &[&either]);
        let ck: Vec<P> = vec![T("CHILD   *C(1A  "), CHILDREN[1][0], CHILDREN[1][1], CHILDREN[1][2], T(")")];
        self.call(0, "GU", &[], &[&ck]);
        self.call(0, "GU", &[], &[&[T("ROOT    *L(RKEY    < 9   )")]]);
        self.call(0, "GU", &[], &[&[T("ROOT    *F ")]]);
        // The secondary processing sequence and the index read as a database.
        self.walk(1, "GN", &[]);
        self.walk(2, "GN", &[]);
        for op in ["= ", "> ", ">=", "< ", "<="] {
            for city in ["ROME", "rome", "1abc", "Zug "] {
                let ssa = [T("ROOT    (CITYX   "), T(op), T(city), T(")")];
                self.call(1, "GU", &[], &[&ssa]);
                self.walk(1, "GN", &[&ssa]);
                let ssa = [T("XCITY   (CITY    "), T(op), T(city), T(")")];
                self.call(2, "GU", &[], &[&ssa]);
                self.walk(2, "GN", &[&ssa]);
            }
        }
    }
}

fn same(a: &[String], b: &[String]) {
    for (i, (x, y)) in a.iter().zip(b).enumerate() {
        assert_eq!(x, y, "call {i}; the calls before: {:#?}", &a[i.saturating_sub(4)..i]);
    }
    assert_eq!(a.len(), b.len());
}

#[test]
fn ascii_with_the_setting_answers_as_ebcdic() {
    for access in ["(HIDAM,VSAM)", "(HDAM,VSAM),RMNAME=(BYKEY,1,5,500)", "(HISAM,VSAM)"] {
        let mut reference = Db::new(access, Runtime::EBCDIC, false);
        reference.scenario();
        let mut ordered = Db::new(access, Runtime::ASCII_BE, true);
        ordered.scenario();
        same(&reference.log, &ordered.log);
        assert!(reference.log.len() > 1000, "{}", reference.log.len());
        for Db { mut sys, prog, rt, .. } in [reference, ordered] {
            prog.terminate(&mut sys).unwrap();
            let report = sys.check(u64::MAX, rt.charset).unwrap();
            assert!(report.findings.is_empty(), "{:?}", report.findings);
        }
    }
}

/// The order of code page 037, written out: lower-case letters, upper-case letters, digits.
#[test]
fn roots_come_in_the_order_of_the_ibm_collating_sequence() {
    let mut db = Db::new("(HIDAM,VSAM)", Runtime::ASCII_BE, true);
    for k in ["1A", "ZZ", "A1", "a1"] {
        assert_eq!(db.call(0, "ISRT", &[T(k), T("  n     city")], &[&[T("ROOT     ")]]), Status::OK);
    }
    let mut got = vec![];
    let mut area = vec![b' '; 40];
    let mut func: &[u8] = b"GU  ";
    while db.prog.call(&mut db.sys, func, PcbRef::Db(0), &mut db.masks[0], &mut area, &[b"ROOT     "]) == Status::OK {
        got.push(String::from_utf8_lossy(&area[..2]).into_owned());
        func = b"GN  ";
    }
    assert_eq!(got, ["a1", "A1", "ZZ", "1A"]);
}

#[test]
fn the_setting_is_chosen_on_an_empty_database_only() {
    let mut db = Db::new("(HIDAM,VSAM)", Runtime::ASCII_BE, false);
    assert_eq!(db.call(0, "ISRT", &[T("A1  "), T("name  "), T("city")], &[&[T("ROOT     ")]]), Status::OK);
    let Db { mut sys, prog, .. } = db;
    prog.terminate(&mut sys).unwrap();
    let e = sys.keep_ebcdic_order("KEYDB").unwrap_err().to_string();
    assert!(e.contains("KEYDB holds data") && e.contains("empty database"), "{e}");
    // Data in EBCDIC is in the order already; its programs are refused on a database that
    // translates its keys.
    let mut db = Db::new("(HIDAM,VSAM)", Runtime::ASCII_BE, true);
    let e = db.sys.schedule("KEYPSB", Runtime::EBCDIC).err().unwrap().to_string();
    assert!(e.contains("runtime ebcdic is refused"), "{e}");
    // Said again it changes nothing.
    db.sys.keep_ebcdic_order("KEYDB").unwrap();
}

/// The store holds the note that makes a version without the option refuse it, and keeps it
/// through a reopen.
#[test]
fn the_store_says_that_it_needs_this_version() {
    let sim = SimVfs::new(5);
    let v: Arc<dyn Vfs> = sim.clone();
    let mut sys = System::open(v.clone(), "s", Options::tiny()).unwrap();
    sys.define_dbd(&dbd("(HIDAM,VSAM)")).unwrap();
    sys.define_dbd(CIX).unwrap();
    let report = sys.keep_ebcdic_order("KEYDB").unwrap();
    assert_eq!(report.keys, ["ROOT.RKEY: positions 1-4", "CHILD.CKEY: positions 1-2,5-6", "TWIN.TKEY: positions 1-2"]);
    assert_eq!(report.by_default, ["ROOT.RKEY", "TWIN.TKEY"]);
    assert_eq!(report.overlapped, ["CHILD.CKEY"]);
    let current = |v: &Arc<dyn Vfs>| oliviadb_core::current::Current::read(v.as_ref(), "s").unwrap();
    assert!(current(&v).ebcdic_key_order);
    drop(sys);
    let mut sys = System::open(v.clone(), "s", Options::tiny()).unwrap();
    sys.define_dbd(&dbd("(HIDAM,VSAM)")).unwrap();
    sys.define_dbd(CIX).unwrap();
    assert!(sys.store("KEYDB").unwrap().order.get().is_some());
    assert!(current(&v).ebcdic_key_order);
}

#[test]
fn a_layout_that_contradicts_the_key_is_refused() {
    let mut db = Db::new("(HIDAM,VSAM)", Runtime::ASCII_BE, true);
    let layout = |enc: &str| {
        format!(
            "{{\"node_type\":\"CHILD\",\"length\":10,\"fields\":[{{\"number\":1,\"name\":\"N\",\"offset\":0,\"length\":2,\"encoding\":\"{enc}\"}}],\"variants\":[]}}"
        )
    };
    let e = db.sys.register_layout("KEYDB", &layout("packed")).unwrap_err().to_string();
    assert!(e.contains("field N is not characters") && e.contains("1-2,5-6"), "{e}");
    db.sys.register_layout("KEYDB", &layout("char(819)")).unwrap();
}

/// The keys (first two bytes) of the roots in hierarchic sequence.
fn root_order(sys: &mut System) -> Vec<String> {
    let mut p = sys.schedule("KEYPSB", Runtime::ASCII_BE).unwrap();
    let mut mask = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut mask);
    let mut area = vec![b' '; 40];
    let mut got = vec![];
    let mut func: &[u8] = b"GU  ";
    while p.call(sys, func, PcbRef::Db(0), &mut mask, &mut area, &[b"ROOT     "]) == Status::OK {
        got.push(String::from_utf8_lossy(&area[..2]).into_owned());
        func = b"GN  ";
    }
    p.terminate(sys).unwrap();
    got
}

fn empty(name: &str) -> System {
    let v: Arc<dyn Vfs> = SimVfs::new(13);
    let mut sys = System::open(v, name, Options::tiny()).unwrap();
    sys.define_dbd(&dbd("(HIDAM,VSAM)")).unwrap();
    sys.define_dbd(CIX).unwrap();
    sys.define_psb(PSB).unwrap();
    sys
}

/// An existing database changes its order by unload and load into an empty one, though the
/// unload is in the other order.
#[test]
fn unload_and_load_change_the_order() {
    let mut old = empty("old");
    let mut p = old.schedule("KEYPSB", Runtime::ASCII_BE).unwrap();
    let mut mask = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut mask);
    for k in ["1A", "ZZ", "A1", "a1"] {
        let mut io = format!("{k}  name  city").into_bytes();
        assert_eq!(p.call(&mut old, b"ISRT", PcbRef::Db(0), &mut mask, &mut io, &[b"ROOT     "]), Status::OK);
    }
    p.terminate(&mut old).unwrap();
    assert_eq!(root_order(&mut old), ["1A", "A1", "ZZ", "a1"]);

    let load = |from: &mut System, ordered: bool| {
        let mut text = vec![];
        from.extract_text("KEYDB", u64::MAX, &mut text).unwrap();
        let mut to = empty("new");
        let opts = oliviadb_dli::unload::LoadOptions::default();
        if ordered {
            to.load_text_ebcdic_order(&text[..], Runtime::ASCII_BE, &opts).unwrap();
        } else {
            to.load_text_with(&text[..], Runtime::ASCII_BE, &opts).unwrap();
        }
        let report = to.check(u64::MAX, Charset::Ascii).unwrap();
        assert!(report.findings.is_empty(), "{:?}", report.findings);
        to
    };
    let mut new = load(&mut old, true);
    assert_eq!(root_order(&mut new), ["a1", "A1", "ZZ", "1A"]);
    let mut back = load(&mut new, false);
    assert_eq!(root_order(&mut back), ["1A", "A1", "ZZ", "a1"]);
}

/// `check` reads a stored key back through the order: a key left in byte order is found.
#[test]
fn check_reports_a_key_that_is_not_in_the_order() {
    let mut sys = empty("chk");
    sys.keep_ebcdic_order("KEYDB").unwrap();
    let mut p = sys.schedule("KEYPSB", Runtime::ASCII_BE).unwrap();
    let mut mask = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut mask);
    let mut io = b"A1  name  city".to_vec();
    assert_eq!(p.call(&mut sys, b"ISRT", PcbRef::Db(0), &mut mask, &mut io, &[b"ROOT     "]), Status::OK);
    p.terminate(&mut sys).unwrap();
    // Move the root to the key its bytes would make without the setting.
    let ix = sys.store("KEYDB").unwrap().db_ix;
    let stored: Vec<u8> = b"A1  ".iter().map(|&b| if b == b' ' { A2E[32] } else { A2E[usize::from(b)] }).collect();
    let (mut old, mut value) = (vec![], vec![]);
    {
        let db = sys.db_at(ix);
        let mut it = db.iter(u64::MAX);
        it.seek(&[]).unwrap();
        while it.valid() {
            let k = it.key();
            if it.value().windows(4).any(|w| w == b"name") && k.windows(4).any(|w| w == stored) {
                (old, value) = (k.to_vec(), it.value().to_vec());
            }
            it.next().unwrap();
        }
    }
    assert!(!old.is_empty(), "the root's key is stored in code page 037");
    let at = old.windows(4).position(|w| w == stored).unwrap();
    let mut new = old.clone();
    new[at..at + 4].copy_from_slice(b"A1  ");
    sys.db_mut(ix).commit(&[(old, None), (new, Some(value))]).unwrap();
    let report = sys.check(u64::MAX, Charset::Ascii).unwrap();
    assert!(report.findings.iter().any(|f| format!("{f:?}").contains("key-mismatch")), "{:?}", report.findings);
}
