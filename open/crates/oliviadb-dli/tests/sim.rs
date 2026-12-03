// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Deterministic simulation of DL/I programs over simulated storage: seeded random
//! programs (ISRT, GU, GN, GHU+REPL, GHU+DLET), committed or abandoned, with write and
//! sync errors, read corruption and crashes between and during programs. Checked after
//! every call and every reopen:
//!
//! * a committed program's changes survive crashes, an abandoned one's never appear,
//!   and a commit that failed is all or nothing;
//! * no segment exists without its parent; an unqualified GN sweep returns exactly the
//!   committed segments, in hierarchic order;
//! * an engine failure surfaces as status AO and changes nothing.

use oliviadb_core::Options;
use oliviadb_core::rng::Rng;
use oliviadb_core::sim::{Faults, SimVfs};
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::collections::BTreeMap;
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
const SEGS: [(&str, usize, usize); 4] = [("ROOT", 3, 12), ("MID", 2, 10), ("LEAF", 2, 8), ("SIDE", 1, 6)];

/// A segment path: (segment index, key) from the root.
type Path = Vec<(usize, Vec<u8>)>;
type Model = BTreeMap<Path, Vec<u8>>;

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
            let k: Vec<u8> = (0..n).map(|i| if i + 1 == n { b'0' + r.below(4) as u8 } else { b'A' + r.below(2) as u8 }).collect();
            (s, k)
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
                let f = ["RK", "MK", "LK", "SK"][*s];
                let mut v = format!("{name}({f:<8}= ").into_bytes();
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
    fn call(&mut self, sys: &mut System, f: &str, ssas: &[Vec<u8>], io: &mut [u8]) -> Status {
        let refs: Vec<&[u8]> = ssas.iter().map(|s| s.as_slice()).collect();
        self.prog.call(sys, format!("{f:<4}").as_bytes(), PcbRef::Db(0), &mut self.pcb, io, &refs)
    }
}

fn open(vfs: &Arc<SimVfs>) -> Result<System, String> {
    let v: Arc<dyn Vfs> = vfs.clone();
    for _ in 0..50 {
        match System::open(v.clone(), "sim", Options::tiny()) {
            Ok(mut s) => {
                s.define_dbd(DBD).unwrap();
                s.define_psb(PSB).unwrap();
                return Ok(s);
            }
            Err(_) => continue,
        }
    }
    Err("could not reopen".into())
}

/// Committed contents through an unqualified GN sweep, or `None` if a read failed
/// (injected corruption; the caller retries).
fn sweep(sys: &mut System) -> Option<Model> {
    let mut p = Prog { prog: sys.schedule("SIMPSB", Runtime::ASCII_BE).unwrap(), pcb: vec![0; 64] };
    p.prog.init_mask(PcbRef::Db(0), &mut p.pcb);
    let mut out = Model::new();
    let mut path: Path = vec![];
    loop {
        let mut io = vec![b' '; 16];
        let st = p.call(sys, "GN", &[], &mut io);
        if st == Status::GB {
            break;
        }
        if st.0 == *b"AO" {
            return None;
        }
        assert!(st.is_ok() || st == Status::GA || st == Status::GK, "sweep status {st}");
        let seg = SEGS.iter().position(|s| p.pcb[20..28].starts_with(s.0.as_bytes()) && p.pcb[20 + s.0.len()] == b' ').unwrap();
        let level = (p.pcb[8] - b'0') as usize * 10 + (p.pcb[9] - b'0') as usize;
        assert!(level >= 1 && level <= path.len() + 1, "orphan or skipped level at {path:?}");
        path.truncate(level - 1);
        path.push((seg, io[..SEGS[seg].1].to_vec()));
        let key: Path = path.clone();
        assert!(out.keys().next_back().is_none_or(|k| k < &key), "GN out of hierarchic order");
        out.insert(key, io[..SEGS[seg].2].to_vec());
    }
    p.prog.abort();
    Some(out)
}

fn check(sys: &mut System, want: &Model, alt: Option<&Model>) -> Result<bool, String> {
    for _ in 0..30 {
        if let Some(got) = sweep(sys) {
            if &got == want {
                return Ok(false);
            }
            if alt == Some(&got) {
                return Ok(true);
            }
            return Err(format!("contents differ: {} segments, want {}", got.len(), want.len()));
        }
    }
    Err("sweep kept failing".into())
}

fn run(seed: u64, faults: bool) -> Result<(u64, u64, u64), String> {
    let mut r = Rng::new(seed);
    let f = if faults {
        Faults { write_error: (1, 300), sync_error: (1, 300), read_corrupt: (1, 400), read_corrupt_prefix: "t-", torn_tail: true, torn_garbage: (1, 3) }
    } else {
        Faults::NONE
    };
    let vfs = SimVfs::with_faults(r.next_u64(), f);
    let mut sys = open(&vfs)?;
    let mut committed = Model::new();
    let (mut commits, mut crashes, mut calls) = (0, 0, 0);
    for prog_no in 0..60 {
        let mut work = committed.clone();
        let mut p = Prog { prog: sys.schedule("SIMPSB", Runtime::ASCII_BE).unwrap(), pcb: vec![0; 64] };
        p.prog.init_mask(PcbRef::Db(0), &mut p.pcb);
        let ncalls = 1 + r.below(25);
        for _ in 0..ncalls {
            calls += 1;
            let seg = r.below(4) as usize;
            let path = random_path(&mut r, seg);
            let fail = |m: String| format!("seed {seed} program {prog_no}: {m}");
            match r.below(4) {
                0 | 1 => {
                    let mut io = data_for(&path, &mut r);
                    io.resize(16, b' ');
                    let st = p.call(&mut sys, "ISRT", &ssas(&path, false), &mut io);
                    let parent_ok = path.len() == 1 || work.contains_key(&path[..path.len() - 1]);
                    let want = if !parent_ok {
                        Status::GE
                    } else if work.contains_key(&path) {
                        Status::II
                    } else {
                        Status::OK
                    };
                    if st.0 == *b"AO" {
                        continue;
                    }
                    if st != want {
                        return Err(fail(format!("ISRT {path:?}: {st}, want {want}")));
                    }
                    if st.is_ok() {
                        work.insert(path.clone(), io[..SEGS[seg].2].to_vec());
                    }
                }
                2 => {
                    let mut io = vec![b' '; 16];
                    let st = p.call(&mut sys, "GU", &ssas(&path, true), &mut io);
                    if st.0 == *b"AO" {
                        continue;
                    }
                    match work.get(&path) {
                        Some(d) if st.is_ok() && &io[..d.len()] == d.as_slice() => {}
                        None if st == Status::GE => {}
                        w => return Err(fail(format!("GU {path:?}: {st}, model {w:?}"))),
                    }
                }
                _ => {
                    let mut io = vec![b' '; 16];
                    let st = p.call(&mut sys, "GHU", &ssas(&path, true), &mut io);
                    if st.0 == *b"AO" {
                        continue;
                    }
                    if work.contains_key(&path) != st.is_ok() {
                        return Err(fail(format!("GHU {path:?}: {st}")));
                    }
                    if st.is_ok() {
                        if r.chance(1, 2) {
                            let mut nd = data_for(&path, &mut r);
                            nd.resize(16, b' ');
                            let st = p.call(&mut sys, "REPL", &[], &mut nd);
                            if st.is_ok() {
                                work.insert(path.clone(), nd[..SEGS[seg].2].to_vec());
                            } else if st.0 != *b"AO" {
                                return Err(fail(format!("REPL {st}")));
                            }
                        } else {
                            let st = p.call(&mut sys, "DLET", &[], &mut io);
                            if st.is_ok() {
                                work.retain(|k, _| !k.starts_with(&path));
                            } else if st.0 != *b"AO" {
                                return Err(fail(format!("DLET {st}")));
                            }
                        }
                    }
                }
            }
        }
        match r.below(10) {
            0 => {
                // Crash in the middle of the program: nothing of it may survive.
                drop(p);
                drop(sys);
                vfs.crash();
                crashes += 1;
                sys = open(&vfs)?;
                check(&mut sys, &committed, None).map_err(|e| format!("seed {seed} after crash mid-program: {e}"))?;
            }
            1 => p.prog.abort(),
            _ => match p.prog.terminate(&mut sys) {
                Ok(()) => {
                    committed = work;
                    commits += 1;
                }
                Err(_) => {
                    // Unknown outcome: after a crash it is all or nothing.
                    drop(sys);
                    vfs.crash();
                    crashes += 1;
                    sys = open(&vfs)?;
                    if check(&mut sys, &committed, Some(&work)).map_err(|e| format!("seed {seed} after failed commit: {e}"))? {
                        committed = work;
                    }
                }
            },
        }
        if r.chance(1, 8) {
            drop(sys);
            vfs.crash();
            crashes += 1;
            sys = open(&vfs)?;
            check(&mut sys, &committed, None).map_err(|e| format!("seed {seed} after crash: {e}"))?;
        }
    }
    check(&mut sys, &committed, None).map_err(|e| format!("seed {seed} at end: {e}"))?;
    Ok((commits, crashes, calls))
}

#[test]
fn dli_programs_over_simulated_storage() {
    let (mut commits, mut crashes, mut calls) = (0, 0, 0);
    for seed in 1..=25 {
        let (a, b, c) = run(seed, false).unwrap_or_else(|e| panic!("{e}"));
        commits += a;
        crashes += b;
        calls += c;
    }
    for seed in 100..=140 {
        let (a, b, c) = run(seed, true).unwrap_or_else(|e| panic!("{e}"));
        commits += a;
        crashes += b;
        calls += c;
    }
    assert!(commits > 1000 && crashes > 300 && calls > 20000, "{commits} {crashes} {calls}");
}
