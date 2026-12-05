// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Multiple positioning (PCB `POS=M`): IMS 15.5 Application Programming, chapter 15 "Current
//! position in the database after each call", "Multiple positioning" and the sections after
//! it, printed pages 250-255
//! (https://www.ibm.com/docs/en/SSEPH2_15.5.0/pdf/IMS_15.5_Application_Programming.pdf).
//!
//! **What the manual says, and what OliviaDB does with it.**
//!
//! * With single positioning IMS keeps one hierarchic path; retrieving a segment clears the
//!   positions of its dependents and of the segments on the same level. With multiple
//!   positioning IMS keeps a position in each hierarchic path of the database record:
//!   retrieving a segment clears its dependents' positions only (p.250). OliviaDB keeps, per
//!   PCB, one position per segment type of the view ([`Multi::pos`]); a retrieval sets the
//!   types of the segment's path, drops its dependents' positions and those that lie under
//!   another occurrence of a common parent (they belong to a parent that is no longer the
//!   position).
//! * Qualified GN and GNP move forward from the position in the path their SSAs name (p.253):
//!   the call starts after the deepest position on the target's path.
//! * GU and ISRT differ only when SSAs are missing (p.253): a missing level takes its
//!   qualification from the position at that level; with no position there IMS assumes a
//!   segment type, that is the level is unqualified. A missing level above the first SSA is
//!   built; one between two SSAs where a position exists is refused, because the page does
//!   not say how a position under another parent qualifies it.
//! * DLET and REPL are not affected (p.253); a DLET drops the positions of the deleted
//!   segment's dependents, which are gone with it.
//! * Unqualified GN and GNP start from the position of the preceding call on the PCB, and
//!   after a successful one only the retrieved segment's path keeps positions (p.254-255,
//!   rules 1 and 2). The cases the page calls unpredictable are refused with an error that
//!   names them: a qualified GN or GNP in another path after an unqualified one (rule 2), and
//!   an unqualified GN or GNP when a position lies where the call could reach (rule 3). An
//!   unqualified GN or GNP after a call that ended without a position (GE, a failed ISRT) is
//!   refused too: the page has it start from the position of the preceding call and does
//!   not say what that is after an unsuccessful one. One case is settled by the reference
//!   runs: an unqualified GNP after a GNP that ended GE ends GE again, under the same parent
//!   (suite fp1, step F1: unqualified GNPs through a DEDB record with more than two
//!   dependent segment types, which both manual pages give multiple positioning).
//! * A GU for a root resets every position; as a path call (command code D) it does not
//!   (p.255). A path call GU of another root than the positioned one is refused: the page
//!   gives that case only for the same root.
//! * CHKP, SYNC, ROLB and ROLS cancel position (Application Programming, chapter 15, p.241):
//!   every position is reset, as with single positioning ([`Program::reset_positions`]); an
//!   XRST repositions with one GU per PCB (Application Programming APIs, "XRST call",
//!   "Position in the database after issuing XRST", p.75), so after it only that path is
//!   positioned.
//! * After an ISRT the PCB is positioned on the inserted segment in its path, as a retrieval
//!   would position it: the page names no other effect of ISRT on positions.
//!
//! Multiple positioning is built for physical databases (HDAM, HIDAM, HISAM, SHISAM, PHDAM,
//! PHIDAM, DEDB). It is refused at schedule for HSAM and SHSAM (not supported by IMS: Application
//! Programming APIs, "DB PCB statement", POS=, p.678; Database Administration, chapter 15
//! "Full-function database types", p.126), and for logical databases, secondary processing
//! sequences and index databases read as databases (not built; the pages give no rules
//! of their own for them).
//!
//! **DEDBs.** Two pages of IMS 15.5 speak of them, and differ:
//!
//! * Application Programming, chapter 15, "Multiple positioning", p.250
//!   (https://www.ibm.com/docs/en/SSEPH2_15.5.0/pdf/IMS_15.5_Application_Programming.pdf):
//!   "The POS operand for a DEDB is disregarded. DEDBs support multiple positioning only."
//! * Application Programming APIs, "DB PCB statement", POS=, p.677-678
//!   (https://www.ibm.com/docs/en/SSEPH2_15.5.0/pdf/IMS_15.5_Application_Programming_APIs.pdf):
//!   single positioning is the default; "For DEDBs having more than two dependent segments,
//!   the default is POS=MULTIPLE", and a POS value coded for a DEDB does not override the
//!   default chosen by the number of dependent segments.
//!
//! Both say that POS= on a DEDB PCB has no effect, and both give multiple positioning to a
//! DEDB with more than two dependent segment types: OliviaDB does that (counting the DBD's
//! segment types below the root). For a DEDB with one or two dependent segment types they
//! disagree (multiple on p.250, single on p.678). Where no two segment types of the DBD share
//! a parent, the hierarchy has a single hierarchic path and the two kinds of positioning are
//! the same (a level holds one position either way): such a PCB runs with single positioning.
//! Where the two dependent types share the root as their parent (a sequential and a direct
//! dependent, say), the results can differ, and no page settles which IMS gives: each call
//! is run under both readings ([`Program::dispatch_two_readings`]), and a call whose results
//! differ (status, I/O area or PCB feedback), or that multiple positioning leaves
//! unpredictable, is refused with an error that names both pages. REPL, DLET and FLD are
//! not affected by positioning (p.253) and run once; an ISRT is refused only when the
//! readings hold different roots and its SSAs do not name one. No reference run tells the
//! two apart: the Fast Path suite fp1 reads a DEDB with more than two dependent segment
//! types in ways where single and multiple positioning agree.

use super::*;

/// The positions of a PCB with multiple positioning.
#[derive(Default, Debug, Clone)]
pub(super) struct Multi {
    /// Per view type: the segment the PCB is positioned on at that type.
    pos: BTreeMap<usize, Vec<u8>>,
    /// The segment the last call positioned on; `None` after a call that ended without
    /// one (rule 1 needs it for an unqualified GN or GNP).
    last: Option<Vec<u8>>,
    /// After a successful unqualified GN or GNP: the path (view types from the root) that
    /// kept its positions. A qualified GN or GNP in another path is unpredictable (rule 2)
    /// until a GU of a root or another reset.
    one_path: Option<Vec<usize>>,
    /// The last call was an unqualified or qualified GNP that ended GE: an unqualified GNP
    /// after it ends GE too, where Application Programming ("Mixing qualified and unqualified
    /// GN and GNP calls", rule 1) is silent; the reference runs settle it (module docs).
    gnp_ended: bool,
}

impl Multi {
    pub(super) fn clear(&mut self) {
        *self = Multi::default();
    }
}

/// The single-positioning state of a PCB, saved before a call that borrows it.
pub(super) struct Saved {
    cur: Option<Vec<u8>>,
    resume: Resume,
    over: Option<Vec<u8>>,
}

/// What a call needs to know about its SSAs, read before the call runs.
struct Shape {
    /// The target's path (view types from the root).
    path: Vec<usize>,
    /// Indexes in `path` of the levels the SSAs name.
    named: Vec<usize>,
    /// The first SSA is a path call ("Resetting position with multiple positioning", p.255).
    first_d: bool,
    /// Some SSA clears position (Application Programming APIs, IMS 15.5, "A command code", p.202).
    clear: bool,
}

/// The position state of a PCB a call under two readings puts back.
type Kept = (Option<Vec<u8>>, Resume, Option<Vec<u8>>, Option<Vec<HeldSeg>>, Option<Multi>);
/// A unit of work's buffered writes.
type Writes = BTreeMap<Vec<u8>, Option<Vec<u8>>>;

const PAGE: &str = "IMS Application Programming, \"Mixing qualified and unqualified GN and GNP calls\", p.254-255";

impl Program {
    /// Whether DB PCB `i` uses multiple positioning (set at schedule; see the module docs
    /// for where it is refused).
    pub(super) fn check_multiple(st: &mut PcbState) -> Result<()> {
        // DEDBs: POS= is disregarded; the DBD decides (module docs, "DEDBs").
        if let Some(Space::Phys(store)) = st.space.as_deref()
            && store.dbd.access == Access::Dedb
        {
            let segs = &store.dbd.segments;
            let dependents = segs.iter().filter(|s| s.parent.is_some()).count();
            let siblings = segs.iter().enumerate().any(|(a, x)| x.parent.is_some() && segs[a + 1..].iter().any(|y| y.parent == x.parent));
            if dependents > 2 || siblings {
                st.multi = Some(Multi::default());
                st.two_readings = dependents <= 2;
            }
            return Ok(());
        }
        if !st.def.pos_multiple {
            return Ok(());
        }
        let refuse = |why: &str| Err(Error::Invalid(format!("PCB {} POS=M: {why}", st.def.dbd)));
        match st.space.as_deref() {
            Some(Space::Phys(store)) => match store.dbd.access {
                Access::Hsam | Access::Shsam => {
                    refuse("HSAM does not support multiple positioning (IMS Application Programming APIs, \"DB PCB statement\", POS=, p.678)")
                }
                _ => {
                    st.multi = Some(Multi::default());
                    Ok(())
                }
            },
            Some(Space::Log(_)) => refuse("multiple positioning through a logical database is not supported"),
            Some(Space::Sec(_)) => refuse("multiple positioning with a secondary processing sequence (PROCSEQ=) is not supported"),
            Some(Space::Idx(_)) => refuse("multiple positioning on an index database read as a database is not supported"),
            None => Ok(()),
        }
    }

    fn shape(&self, i: usize, ssas: &[&[u8]]) -> Option<Shape> {
        let sch = self.pcbs[i].ssa.clone();
        let mut parsed: Vec<Ssa> = vec![];
        for raw in ssas {
            let prev = parsed.last().map(|s| s.seg);
            parsed.push(ssa::parse_in(self.rt.charset, !self.rt.big_endian, &sch, raw, prev).ok()?);
        }
        let last = parsed.last()?;
        let path = self.vpath(i, last.seg);
        let named: Vec<usize> = parsed.iter().filter_map(|s| path.iter().position(|&x| x == s.seg)).collect();
        Some(Shape { path, named, first_d: parsed[0].has(b'D'), clear: parsed.iter().any(|s| s.has(b'A')) })
    }

    /// The deepest position on `path[..upto]`, each level under the one above.
    fn path_position(&self, i: usize, path: &[usize], upto: usize) -> Option<Vec<u8>> {
        let m = self.pcbs[i].multi.as_ref()?;
        let mut best: Option<&Vec<u8>> = None;
        for vt in &path[..upto.min(path.len())] {
            match m.pos.get(vt) {
                Some(k) if best.is_none_or(|b| k.starts_with(b)) => best = Some(k),
                _ => break,
            }
        }
        best.cloned()
    }

    /// Positions after the PCB reached `key` (a retrieval or an insert): the types of its
    /// path take it, its dependents lose theirs, and so does any position under another
    /// occurrence of a parent the two paths share.
    fn multi_reached(&mut self, i: usize, key: &[u8]) {
        let comps = self.comps_of(i, key);
        let path: Vec<usize> = comps.iter().map(|c| c.ty).collect();
        let paths: BTreeMap<usize, Vec<usize>> =
            self.pcbs[i].multi.as_ref().map(|m| m.pos.keys().map(|&t| (t, self.vpath(i, t))).collect()).unwrap_or_default();
        let Some(m) = self.pcbs[i].multi.as_mut() else { return };
        m.pos.retain(|vt, k| {
            if path.contains(vt) {
                return true;
            }
            let vp = &paths[vt];
            let common = vp.iter().zip(&path).take_while(|(a, b)| a == b).count();
            common < path.len() && common > 0 && k.starts_with(&key[..comps[common - 1].end])
        });
        for c in &comps {
            m.pos.insert(c.ty, key[..c.end].to_vec());
        }
        m.last = Some(key.to_vec());
    }

    /// Before the single-positioning code runs a call on a PCB with multiple positioning:
    /// refuse what the manual leaves unpredictable, and lend the call the position of the
    /// path it names. Returns what to put back if the call ends without a position.
    fn multi_before(&mut self, i: usize, f: Func, ssas: &[&[u8]]) -> Result<Option<Saved>> {
        let base = f.base();
        let shape = self.shape(i, ssas);
        if base == Func::Gn && shape.as_ref().is_some_and(|s| s.clear) {
            self.pcbs[i].multi.as_mut().unwrap().clear();
        }
        let m = self.pcbs[i].multi.clone().unwrap();
        let name = |me: &Self| me.pcbs[i].def.dbd.clone();
        if matches!(f, Func::Repl | Func::Dlet | Func::Fld) {
            return Ok(None);
        }
        if ssas.is_empty() {
            if base == Func::Gu || f == Func::Isrt || m.pos.is_empty() {
                return Ok(None);
            }
            // Rule 1: from the position of the preceding call.
            let Some(last) = m.last.clone() else {
                // After a GNP that ended GE, under the same parent: GE again (reference runs,
                // suite fp1; Application Programming, "Mixing qualified and unqualified GN and
                // GNP calls", rule 1, does not say).
                if base == Func::Gnp && m.gnp_ended {
                    return Ok(None);
                }
                return Err(Error::Invalid(format!(
                    "PCB {} POS=M: an unqualified {} after a call that ended without a position: IMS starts it from the position of the preceding call ({PAGE}, rule 1) and does not say what that is after an unsuccessful call",
                    name(self),
                    if base == Func::Gnp { "GNP" } else { "GN" }
                )));
            };
            // Rule 3: a position the call could reach makes it unpredictable.
            let scope = if base == Func::Gnp { self.pcbs[i].parent.clone().unwrap_or_default() } else { vec![] };
            if let Some((_, k)) = m.pos.iter().find(|(_, k)| k.as_slice() > last.as_slice() && k.starts_with(&scope)) {
                let comps = self.comps_of(i, k);
                let seg = comps.last().map(|c| self.pcbs[i].vtypes[c.ty].name.clone()).unwrap_or_default();
                return Err(Error::Invalid(format!(
                    "PCB {} POS=M: an unqualified {} when a position is held on a segment the call could reach ({seg}): the result is unpredictable ({PAGE}, rule 3)",
                    name(self),
                    if base == Func::Gnp { "GNP" } else { "GN" }
                )));
            }
            return Ok(None);
        }
        // A malformed SSA: the call itself reports it.
        let Some(shape) = shape else { return Ok(None) };
        // Rule 2: after an unqualified GN or GNP only its path keeps positions.
        if matches!(base, Func::Gn | Func::Gnp)
            && let Some(one) = &m.one_path
        {
            let n = one.len().min(shape.path.len());
            if one[..n] != shape.path[..n] {
                let seg = self.pcbs[i].vtypes[*shape.path.last().unwrap()].name.clone();
                return Err(Error::Invalid(format!(
                    "PCB {} POS=M: a qualified {} for {seg}, in another hierarchic path than the unqualified call before it: the result is unpredictable ({PAGE}, rule 2); a GU for a root resets the positions",
                    name(self),
                    if base == Func::Gnp { "GNP" } else { "GN" }
                )));
            }
        }
        // GU and ISRT with a missing level between two SSAs where a position is held.
        if matches!(base, Func::Gu) || f == Func::Isrt {
            let (lo, hi) = (shape.named.iter().min().copied().unwrap_or(0), shape.named.iter().max().copied().unwrap_or(0));
            if let Some(j) = (lo..hi).find(|j| !shape.named.contains(j) && m.pos.contains_key(&shape.path[*j])) {
                let seg = self.pcbs[i].vtypes[shape.path[j]].name.clone();
                return Err(Error::Invalid(format!(
                    "PCB {} POS=M: no SSA for {seg} between two SSAs while a position is held at that level: IMS qualifies a missing level from its position (IMS Application Programming, \"How multiple positioning affects your program\", GU and ISRT, p.253) but does not say how one under another parent qualifies it; give its SSA",
                    name(self)
                )));
            }
        }
        // A path call GU of a root keeps the positions (p.255) for that root; whether it is
        // another root is known after the call ([`Program::multi_after`]).
        let upto = if f == Func::Isrt { shape.path.len() - 1 } else { shape.path.len() };
        let over = self.path_position(i, &shape.path, upto);
        let p = &mut self.pcbs[i];
        let saved = Saved { cur: p.cur.clone(), resume: p.resume.clone(), over: over.clone() };
        if let Some(k) = over {
            p.resume = Resume::From(key_successor(&k));
            p.cur = Some(k);
        } else if !m.pos.is_empty() {
            p.cur = None;
        }
        Ok(Some(saved))
    }

    /// After the call: the positions it established, or the state put back.
    #[allow(clippy::too_many_arguments)]
    fn multi_after(&mut self, i: usize, f: Func, ssas: &[&[u8]], st: Status, saved: Option<Saved>, before: Multi, dlets: usize) -> Result<Status> {
        let base = f.base();
        let ok = matches!(st, Status::OK | Status::GA | Status::GK);
        self.pcbs[i].multi.as_mut().unwrap().gnp_ended = base == Func::Gnp && st == Status::GE;
        let restore = |me: &mut Self, saved: Option<Saved>| {
            if let Some(s) = saved {
                let p = &mut me.pcbs[i];
                if p.cur == s.over || s.over.is_none() {
                    p.cur = s.cur;
                    p.resume = s.resume;
                }
            }
        };
        match f {
            Func::Repl | Func::Fld => return Ok(st),
            Func::Dlet => {
                if ok {
                    let gone: Vec<Vec<u8>> = self.dlets[dlets..].iter().filter(|(j, _)| *j == i).map(|(_, k)| k.clone()).collect();
                    let m = self.pcbs[i].multi.as_mut().unwrap();
                    m.pos.retain(|_, k| !gone.iter().any(|d| k.len() > d.len() && k.starts_with(d)));
                }
                return Ok(st);
            }
            Func::Isrt => {
                if ok {
                    let key = self.pcbs[i].cur.clone().unwrap_or_default();
                    self.multi_reached(i, &key);
                } else {
                    restore(self, saved);
                    self.pcbs[i].multi.as_mut().unwrap().last = None;
                }
                return Ok(st);
            }
            _ => {}
        }
        if st == Status::GB {
            self.pcbs[i].multi.as_mut().unwrap().clear();
            return Ok(st);
        }
        if st == Status::GE {
            self.pcbs[i].multi.as_mut().unwrap().last = None;
            return Ok(st);
        }
        if !ok {
            restore(self, saved);
            return Ok(st);
        }
        let key = self.pcbs[i].cur.clone().unwrap_or_default();
        let comps = self.comps_of(i, &key);
        let shape = self.shape(i, ssas);
        let root_target = comps.len() == 1;
        if base == Func::Gu && root_target {
            let path_call = shape.as_ref().is_some_and(|s| s.first_d);
            let same = before.pos.get(&comps[0].ty).is_some_and(|k| *k == key);
            if path_call && same {
                // Positions in this record are kept.
                self.pcbs[i].multi.as_mut().unwrap().last = Some(key);
                return Ok(st);
            }
            if path_call && before.pos.len() > 1 {
                // Put the positions back as they were and refuse.
                *self.pcbs[i].multi.as_mut().unwrap() = before;
                restore(self, saved);
                return Err(Error::Invalid(format!(
                    "PCB {} POS=M: a path call GU (command code D) of another root than the one positioned on: IMS keeps the positions for a path call GU of a root and gives that case for the same root only (IMS Application Programming, \"Resetting position with multiple positioning\", p.255)",
                    self.pcbs[i].def.dbd
                )));
            }
            self.pcbs[i].multi.as_mut().unwrap().clear();
        }
        self.multi_reached(i, &key);
        if ssas.is_empty() && base != Func::Gu {
            // Rule 2: only the retrieved segment's path keeps positions.
            let path: Vec<usize> = comps.iter().map(|c| c.ty).collect();
            let m = self.pcbs[i].multi.as_mut().unwrap();
            m.pos.retain(|vt, _| path.contains(vt));
            m.one_path = Some(path);
        }
        Ok(st)
    }

    /// A call on a DB PCB with multiple positioning (`dispatch` for such PCBs).
    pub(super) fn dispatch_multi(&mut self, sys: &mut System, f: Func, i: usize, mask: &mut DbMask, io: &mut [u8], ssas: &[&[u8]]) -> Result<Status> {
        let before = self.pcbs[i].multi.clone().unwrap();
        let saved = match self.multi_before(i, f, ssas) {
            Ok(s) => s,
            Err(e) => {
                *self.pcbs[i].multi.as_mut().unwrap() = before;
                return Err(e);
            }
        };
        let dlets = self.dlets.len();
        let st = match f {
            Func::Fld => return self.dispatch_single(sys, f, i, mask, io, ssas),
            Func::Isrt => self.isrt(sys, i, mask, io, ssas),
            Func::Repl => self.repl(sys, i, mask, io, ssas),
            Func::Dlet => self.dlet(sys, i, mask, io, ssas),
            _ => self.get(sys, f, i, mask, io, ssas),
        }?;
        self.multi_after(i, f, ssas, st, saved, before, dlets)
    }

    /// A call on a DEDB PCB that the two pages position differently (module docs, "DEDBs"):
    /// a retrieval runs under multiple positioning on copies of the mask and the I/O area
    /// (subset pointers it sets are put back), then under single positioning as the call;
    /// different results refuse it and leave the PCB as it was. The positions of the
    /// multiple reading are kept beside the single ones for the calls that follow.
    pub(super) fn dispatch_two_readings(&mut self, sys: &mut System, f: Func, i: usize, mask: &mut DbMask, io: &mut [u8], ssas: &[&[u8]]) -> Result<Status> {
        let dependents =
            |me: &Self| me.pcbs[i].space.as_ref().and_then(|s| s.store()).map_or(0, |st| st.dbd.segments.iter().filter(|s| s.parent.is_some()).count());
        let differ = |me: &Self, what: String| {
            Error::Invalid(format!(
                "PCB {}: a DEDB with {} dependent segment types, which IMS Application Programming (\"Multiple positioning\", p.250) positions with multiple positioning and IMS Application Programming APIs (\"DB PCB statement\", POS=, p.678) with single positioning; {what}, so the call is refused",
                me.pcbs[i].def.dbd,
                dependents(me)
            ))
        };
        match f {
            // Positioning plays no part in them (Application Programming, p.253).
            Func::Repl | Func::Dlet | Func::Fld => return self.dispatch_multi(sys, f, i, mask, io, ssas),
            Func::Isrt => {
                // The levels the SSAs leave out come from the position; with both dependent
                // types under the root, that is the root.
                if let Some(shape) = self.shape(i, ssas)
                    && shape.path.len() > 1
                    && !shape.named.contains(&0)
                {
                    let single = self.pcbs[i].cur.as_ref().and_then(|k| self.comps_of(i, k).first().map(|c| k[..c.end].to_vec()));
                    let multiple = self.pcbs[i].multi.as_ref().and_then(|m| m.pos.get(&shape.path[0]).cloned());
                    if single != multiple {
                        return Err(differ(self, "this ISRT names no root and the two hold different roots for it".into()));
                    }
                }
                return self.dispatch_multi(sys, f, i, mask, io, ssas);
            }
            _ => {}
        }
        let keep = |p: &PcbState| (p.cur.clone(), p.resume.clone(), p.parent.clone(), p.hold.clone(), p.multi.clone());
        fn put(p: &mut PcbState, k: Kept) {
            (p.cur, p.resume, p.parent, p.hold, p.multi) = k;
        }
        let start = keep(&self.pcbs[i]);
        // A subset pointer code that sets a pointer writes: the multiple reading's writes are
        // put back before the single reading runs.
        let sets_pointer = {
            let sch = self.pcbs[i].ssa.clone();
            ssas.iter().any(|raw| ssa::parse_in(self.rt.charset, !self.rt.big_endian, &sch, raw, None).is_ok_and(|s| s.ssp.iter().any(|x| x.0 != b'R')))
        };
        let writes = if sets_pointer { Some(self.txns.iter().map(|t| t.writes().clone()).collect::<Vec<_>>()) } else { None };
        let put_writes = |me: &mut Self, w: &Option<Vec<Writes>>| {
            if let Some(w) = w {
                for (t, w) in me.txns.iter_mut().zip(w.iter().cloned()) {
                    t.restore(w);
                }
            }
        };
        let error = self.last_error.clone();
        // Multiple positioning, on copies.
        let mut mem = mask.mem.to_vec();
        let mut area = io.to_vec();
        let multiple = {
            let mut m = DbMask { mem: &mut mem, rt: mask.rt, keylen: mask.keylen };
            self.dispatch_multi(sys, f, i, &mut m, &mut area, ssas)
        };
        let reached =
            |me: &Self| me.pcbs[i].cur.as_ref().and_then(|k| me.comps_of(i, k).last().map(|c| me.pcbs[i].vtypes[c.ty].name.clone())).unwrap_or_default();
        let m_seg = reached(self);
        let after = self.pcbs[i].multi.clone();
        put(&mut self.pcbs[i], start.clone());
        put_writes(self, &writes);
        self.last_error = error;
        if let Ok(st) = multiple
            && (st == Status::WAIT || st == Status::DEADLOCK)
        {
            return Ok(st);
        }
        // Single positioning, as the call.
        let shadow = self.pcbs[i].multi.take();
        let single = self.dispatch_single(sys, f, i, mask, io, ssas);
        self.pcbs[i].multi = shadow;
        let st = match single {
            Ok(st) if st == Status::WAIT || st == Status::DEADLOCK => {
                put(&mut self.pcbs[i], start);
                put_writes(self, &writes);
                return Ok(st);
            }
            Ok(st) => st,
            Err(e) => {
                put(&mut self.pcbs[i], start);
                put_writes(self, &writes);
                return Err(e);
            }
        };
        let s_seg = reached(self);
        let same = matches!(&multiple, Ok(m) if *m == st && area == *io && mem == *mask.mem);
        if !same {
            put(&mut self.pcbs[i], start);
            put_writes(self, &writes);
            let m = match &multiple {
                Ok(m) => format!("{m} at {m_seg}"),
                Err(e) => format!("refused: {e}"),
            };
            return Err(differ(self, format!("this call gives {st} at {s_seg} under single positioning and {m} under multiple positioning")));
        }
        self.pcbs[i].multi = after;
        Ok(st)
    }
}
