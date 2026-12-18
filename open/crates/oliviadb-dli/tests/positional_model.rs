// SPDX-License-Identifier: Apache-2.0
//! Call sequences against a reference model, with the position the calls establish: seeded
//! programs of ISRT, qualified GU, unqualified GN, unqualified GNP, GHN with DLET or REPL.
//! `tests/sim.rs` checks what a program leaves in the database (and across crashes); this
//! checks what each call returns and where it leaves the position.
//!
//! The model is a map from segment path to data in hierarchic order, and the rules are those of
//! IBM's *IMS Application Programming* manual: a GN returns the next segment of the database
//! after the current position, GB at the end; a GNP returns the next dependent of the parent a
//! GU or GN established, GE when there is none; a DLET removes a segment with its dependents and
//! leaves the position at it, so the next GN returns what followed the deleted subtree; an ISRT
//! of a segment that exists is II, of one without its parent GE. After a failed call the model
//! does not know the position and issues no positional call until a GU or GN sets it again.
//! `OLIVIADB_SIM_SEEDS` sets the number of seeds (default 40; the nightly run sets 2000).

use oliviadb_core::Options;
use oliviadb_core::rng::Rng;
use oliviadb_core::sim::{Faults, SimVfs};
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::collections::BTreeMap;
use std::ops::Bound;
use std::sync::Arc;

const DBD: &str = "         DBD   NAME=SIMDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ROOT,PARENT=0,BYTES=12
         FIELD NAME=(RK,SEQ,U),BYTES=3,START=1
         SEGM  NAME=MID,PARENT=ROOT,BYTES=10
         FIELD NAME=(MK,SEQ,U),BYTES=2,START=1
         SEGM  NAME=LEAF,PARENT=MID,BYTES=8
         FIELD NAME=(LK,SEQ,U),BYTES=2,START=1
         SEGM  NAME=SIDE,PARENT=ROOT,BYTES=6
         FIELD NAME=(SK,SEQ,U),BYTES=1,START=1
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=SIMDB,PROCOPT=A,KEYLEN=7
         SENSEG NAME=ROOT,PARENT=0
         SENSEG NAME=MID,PARENT=ROOT
         SENSEG NAME=LEAF,PARENT=MID
         SENSEG NAME=SIDE,PARENT=ROOT
         PSBGEN LANG=COBOL,PSBNAME=SIMPSB,CMPAT=YES
";
/// Name, key length, data length.
const SEGS: [(&str, usize, usize); 4] = [("ROOT", 3, 12), ("MID", 2, 10), ("LEAF", 2, 8), ("SIDE", 1, 6)];

type Path = Vec<(usize, Vec<u8>)>;
type Model = BTreeMap<Path, Vec<u8>>;

#[derive(Clone, PartialEq, Debug)]
enum Pos {
    Start,
    At(Path),
    Unknown,
}

fn parent_of(seg: usize) -> Option<usize> {
    match seg {
        0 => None,
        1 | 3 => Some(0),
        _ => Some(1),
    }
}

fn random_path(r: &mut Rng, seg: usize) -> Path {
    let mut chain = vec![seg];
    while let Some(p) = parent_of(*chain.last().unwrap()) {
        chain.push(p);
    }
    chain.reverse();
    chain
        .into_iter()
        .map(|s| {
            let n = SEGS[s].1;
            (s, (0..n).map(|i| if i + 1 == n { b'0' + r.below(3) as u8 } else { b'A' + r.below(2) as u8 }).collect())
        })
        .collect()
}

fn ssas(p: &Path, qualify_last: bool) -> Vec<Vec<u8>> {
    p.iter()
        .enumerate()
        .map(|(i, (s, k))| {
            let name = format!("{:<8}", SEGS[*s].0);
            if i + 1 == p.len() && !qualify_last {
                format!("{name} ").into_bytes()
            } else {
                let mut v = format!("{name}({:<8}= ", ["RK", "MK", "LK", "SK"][*s]).into_bytes();
                v.extend_from_slice(k);
                v.push(b')');
                v
            }
        })
        .collect()
}

fn data_for(p: &Path, r: &mut Rng) -> Vec<u8> {
    let (s, k) = p.last().unwrap();
    let mut d = k.clone();
    while d.len() < SEGS[*s].2 {
        d.push(b'a' + r.below(26) as u8);
    }
    d
}

struct Prog {
    prog: Program,
    pcb: Vec<u8>,
}

impl Prog {
    fn new(sys: &mut System) -> Prog {
        let mut p = Prog { prog: sys.schedule("SIMPSB", Runtime::ASCII_BE).unwrap(), pcb: vec![0; 64] };
        p.prog.init_mask(PcbRef::Db(0), &mut p.pcb);
        p
    }
    fn call(&mut self, sys: &mut System, f: &str, ssas: &[Vec<u8>], io: &mut [u8]) -> Status {
        let refs: Vec<&[u8]> = ssas.iter().map(|s| s.as_slice()).collect();
        self.prog.call(sys, format!("{f:<4}").as_bytes(), PcbRef::Db(0), &mut self.pcb, io, &refs)
    }
    /// The segment a successful retrieval left in the I/O area: its path position is checked by the caller.
    fn level_and_name(&self) -> (usize, String) {
        let level = (self.pcb[8] - b'0') as usize * 10 + (self.pcb[9] - b'0') as usize;
        let name = String::from_utf8_lossy(&self.pcb[20..28]).trim_end().to_string();
        (level, name)
    }
}

fn next_after(m: &Model, p: &Pos) -> Option<(Path, Vec<u8>)> {
    match p {
        Pos::Start => m.iter().next(),
        Pos::At(p) => m.range::<Path, _>((Bound::Excluded(p), Bound::Unbounded)).next(),
        Pos::Unknown => None,
    }
    .map(|(k, v)| (k.clone(), v.clone()))
}

#[derive(Default, Debug)]
pub struct Counts {
    gn: u64,
    gb: u64,
    gnp: u64,
    gnp_ge: u64,
    dlet: u64,
    repl: u64,
    isrt: u64,
    gu: u64,
}

/// One seed. With `tamper` the model forgets one deleted subtree, which the run must report.
fn run(seed: u64, calls: usize, tamper: bool) -> Result<Counts, String> {
    let mut r = Rng::new(seed);
    let vfs = SimVfs::with_faults(r.next_u64(), Faults::NONE);
    let v: Arc<dyn Vfs> = vfs.clone();
    let mut sys = System::open(v, "pos", Options::tiny()).map_err(|e| e.to_string())?;
    sys.define_dbd(DBD).unwrap();
    sys.define_psb(PSB).unwrap();
    let mut m = Model::new();
    let mut c = Counts::default();
    let mut pos = Pos::Start;
    let mut parent: Option<Path> = None;
    let mut p = Prog::new(&mut sys);
    let mut tampered = false;
    for n in 0..calls {
        let fail = |what: String| format!("seed {seed} call {n}: {what}");
        let seg = r.below(4) as usize;
        let path = random_path(&mut r, seg);
        // Seed the database: the first calls insert, then the mix is mostly positional.
        let kind = if n < 30 { 0 } else { r.below(10) };
        match kind {
            0 | 1 => {
                c.isrt += 1;
                let mut io = data_for(&path, &mut r);
                io.resize(16, b' ');
                let st = p.call(&mut sys, "ISRT", &ssas(&path, false), &mut io);
                let want = if path.len() > 1 && !m.contains_key(&path[..path.len() - 1]) {
                    Status::GE
                } else if m.contains_key(&path) {
                    Status::II
                } else {
                    Status::OK
                };
                if st != want {
                    return Err(fail(format!("ISRT {path:?}: {st}, want {want}")));
                }
                parent = None;
                if st.is_ok() {
                    m.insert(path.clone(), io[..SEGS[seg].2].to_vec());
                    pos = Pos::At(path);
                } else {
                    pos = Pos::Unknown;
                }
            }
            2 | 3 => {
                c.gu += 1;
                let mut io = vec![b' '; 16];
                let st = p.call(&mut sys, "GU", &ssas(&path, true), &mut io);
                match m.get(&path) {
                    Some(d) if st.is_ok() && &io[..d.len()] == d.as_slice() => {
                        pos = Pos::At(path.clone());
                        parent = Some(path);
                    }
                    None if st == Status::GE => {
                        pos = Pos::Unknown;
                        parent = None;
                    }
                    w => return Err(fail(format!("GU {path:?}: {st}, model {w:?}"))),
                }
            }
            4..=6 => {
                // GN, or GHN followed by DLET or REPL.
                if pos == Pos::Unknown {
                    continue;
                }
                let hold = kind == 6;
                c.gn += 1;
                let mut io = vec![b' '; 16];
                let st = p.call(&mut sys, if hold { "GHN" } else { "GN" }, &[], &mut io);
                match next_after(&m, &pos) {
                    None if st == Status::GB => {
                        c.gb += 1;
                        pos = Pos::Unknown;
                        parent = None;
                    }
                    Some((k, d)) if st.is_ok() || st == Status::GA || st == Status::GK => {
                        let (level, name) = p.level_and_name();
                        let (s, _) = k.last().unwrap();
                        if level != k.len() || name != SEGS[*s].0 || io[..d.len()] != d[..] {
                            return Err(fail(format!("GN from {pos:?}: got level {level} {name} {:?}, model {k:?}", String::from_utf8_lossy(&io))));
                        }
                        pos = Pos::At(k.clone());
                        parent = Some(k.clone());
                        if hold && r.chance(1, 2) {
                            if r.chance(1, 2) {
                                c.repl += 1;
                                let mut nd = data_for(&k, &mut r);
                                nd.resize(16, b' ');
                                let st = p.call(&mut sys, "REPL", &[], &mut nd);
                                if !st.is_ok() {
                                    return Err(fail(format!("REPL {k:?}: {st}")));
                                }
                                m.insert(k, nd[..d.len()].to_vec());
                            } else {
                                c.dlet += 1;
                                let st = p.call(&mut sys, "DLET", &[], &mut io);
                                if !st.is_ok() {
                                    return Err(fail(format!("DLET {k:?}: {st}")));
                                }
                                // Position stays at the deleted segment; the next GN returns what followed its subtree.
                                let skip = tamper && !tampered && m.keys().any(|x| x.starts_with(&k) && x.len() > k.len());
                                tampered |= skip;
                                m.retain(|x, _| !x.starts_with(&k) || (skip && x.len() > k.len()));
                                parent = None;
                            }
                        }
                    }
                    w => return Err(fail(format!("GN from {pos:?}: {st}, model {w:?}"))),
                }
            }
            _ => {
                let (Some(par), Pos::At(_)) = (&parent, &pos) else { continue };
                c.gnp += 1;
                let mut io = vec![b' '; 16];
                let st = p.call(&mut sys, "GNP", &[], &mut io);
                match next_after(&m, &pos).filter(|(k, _)| k.starts_with(par) && k.len() > par.len()) {
                    None if st == Status::GE => {
                        c.gnp_ge += 1;
                        pos = Pos::Unknown;
                    }
                    Some((k, d)) if st.is_ok() || st == Status::GA || st == Status::GK => {
                        let (level, name) = p.level_and_name();
                        let (s, _) = k.last().unwrap();
                        if level != k.len() || name != SEGS[*s].0 || io[..d.len()] != d[..] {
                            return Err(fail(format!("GNP under {par:?}: got level {level} {name}, model {k:?}")));
                        }
                        pos = Pos::At(k);
                    }
                    w => return Err(fail(format!("GNP under {par:?} from {pos:?}: {st}, model {w:?}"))),
                }
            }
        }
    }
    p.prog.terminate(&mut sys).map_err(|e| format!("seed {seed}: commit: {e:?}"))?;
    // A new program sweeps the database: every segment of the model, in order, and then GB.
    let mut q = Prog::new(&mut sys);
    let mut at = Pos::Start;
    loop {
        let mut io = vec![b' '; 16];
        let st = q.call(&mut sys, "GN", &[], &mut io);
        match next_after(&m, &at) {
            None if st == Status::GB => break,
            Some((k, d)) if (st.is_ok() || st == Status::GA || st == Status::GK) && io[..d.len()] == d[..] => at = Pos::At(k),
            w => return Err(format!("seed {seed} final sweep from {at:?}: {st}, model {w:?}")),
        }
    }
    q.prog.abort();
    Ok(c)
}

fn seeds() -> u64 {
    std::env::var("OLIVIADB_SIM_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(40)
}

#[test]
fn positional_calls_follow_the_reference_model() {
    let mut t = Counts::default();
    for seed in 1..=seeds() {
        let c = run(seed, 400, false).unwrap_or_else(|e| panic!("{e}"));
        t.gn += c.gn;
        t.gb += c.gb;
        t.gnp += c.gnp;
        t.gnp_ge += c.gnp_ge;
        t.dlet += c.dlet;
        t.repl += c.repl;
        t.isrt += c.isrt;
        t.gu += c.gu;
    }
    // The run reaches every kind of call and the ends of both sweeps.
    assert!(t.gn > 500 && t.gb > 5 && t.gnp > 100 && t.gnp_ge > 5 && t.dlet > 20 && t.repl > 20 && t.isrt > 500 && t.gu > 100, "{t:?}");
}

/// The check can fail: a model that forgets part of a deleted subtree disagrees with the engine.
#[test]
fn a_model_that_forgets_a_deleted_dependent_is_caught() {
    let caught = (1..=40).filter(|s| run(*s, 400, true).is_err()).count();
    assert!(caught >= 10, "caught in {caught} of 40 seeds");
}
