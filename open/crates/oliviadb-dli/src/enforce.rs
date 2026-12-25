// SPDX-License-Identifier: Apache-2.0
//! Access profiles in the DL/I call path (`spec/schema.md` 6): a program's calls under
//! the profile declared for it.
//!
//! An imported PSB is a profile whose grants reproduce its SENSEG and PROCOPT statements
//! ([`crate::ir::from_psb`]). A profile for a program may keep fewer of those grants; it
//! cannot add any (a DL/I program sees what its PSB gives and nothing else). What the
//! profile takes away is enforced by narrowing the PSB the program runs under, so every
//! refusal is one the engine already gives for a PSB without the segment or option, with
//! the status code DL/I gives for it:
//!
//! * a segment none of whose grants the profile keeps is not sensitive (its SENSEG is
//!   left out; so are the SENSEGs under it, which must not be granted either);
//! * an option the profile takes from every sensitive segment of a PCB that had it is
//!   taken from the PCB's PROCOPT (G for `get` and `list`, which DL/I does not tell
//!   apart; I `insert`, R `update`, D `delete`);
//! * I, R or D taken from some segments only is taken from those segments' SENSEG
//!   PROCOPT (which overrides the PCB's, System Utilities, SC19-3662-04, "SENSEG
//!   statement", PDF p.312; an ISRT, REPL or DLET of such a segment gets AM, Messages and
//!   Codes, Volume 4, GC19-4243-03, "AM", PDF p.134).
//!
//! What a PSB cannot express is refused when the profiles are loaded, never approximated:
//! `get` and `list` taken from some segments of a PCB and not others (the engine refuses
//! a PCB whose segments do not agree on G), `update` or `delete` without `get` (R and D
//! include G), a segment granted under one that is not,
//! a PCB left without any segment, `fields(...)` other than the segment's SENFLDs, a
//! PROCSEQ PCB without its `lookup`, and rows, masks, quotas, limits, `except`, `by`,
//! `scan`, `propose` and verbs DL/I has no call for.
//! `scan` on a `list` grant is accepted: it says that listing reads in sequence, which a GN does, and
//! grants nothing.
//!
//! In observe mode the program runs under its whole PSB and [`Narrowed::observe`] says,
//! for each call, what the profile would have refused.

use crate::dbd::Dbd;
use crate::psb::{PcbKind, Psb};
use oliviadb_schema::ir::{Grant, PrincipalKind, Profile, Schema, Verb};
use oliviadb_schema::path::{GrantPath, Step};
use std::sync::Arc;

/// What a profile takes from one PCB of the PSB.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PcbNarrowing {
    /// Segments that are not sensitive under the profile.
    pub removed: Vec<String>,
    /// PROCOPT letters taken away (`G`, `I`, `R`, `D`).
    pub letters: Vec<char>,
    /// Letters (`I`, `R`, `D`) taken from some segments only, given as their SENSEG PROCOPT.
    pub segment_letters: Vec<(String, Vec<char>)>,
}

/// A program's PSB under its profile.
#[derive(Debug, Clone)]
pub struct Narrowed {
    pub profile: String,
    pub purpose: Option<String>,
    pub observe: bool,
    /// The PSB the program runs under when the profile is enforced.
    pub psb: Psb,
    /// Per PCB of the PSB (in order; the I/O PCB is not among them).
    pub pcbs: Vec<PcbNarrowing>,
}

impl Narrowed {
    /// Whether the profile takes nothing away.
    pub fn is_whole(&self) -> bool {
        self.pcbs.iter().all(|p| p.removed.is_empty() && p.letters.is_empty() && p.segment_letters.is_empty())
    }

    /// For a call let through in observe mode: why the profile would have refused it, if
    /// it would have. `pcb` is the database PCB's index, `func` the call function (four
    /// characters), `ssa_segments` the segment names the SSAs name, `returned` the
    /// segment the call returned or reached (the PCB mask's segment name).
    pub fn observe(&self, pcb: usize, func: &str, ssa_segments: &[String], returned: Option<&str>) -> Option<String> {
        let n = self.pcbs.get(pcb)?;
        let func = func.trim();
        let letter = match func {
            "ISRT" => Some('I'),
            "REPL" => Some('R'),
            "DLET" => Some('D'),
            f if f.starts_with('G') => Some('G'),
            _ => None,
        };
        if let Some(l) = letter.filter(|l| n.letters.contains(l)) {
            return Some(format!("{func} on PCB {}: the profile takes PROCOPT {l} from it", pcb + 1));
        }
        // The segment an ISRT inserts (its last SSA), or a REPL or DLET changes (held).
        let target = if func == "ISRT" { ssa_segments.last().map(|s| s.as_str()) } else { returned };
        if let (Some(l), Some(t)) = (letter, target)
            && n.segment_letters.iter().any(|(x, ls)| x == t && ls.contains(&l))
        {
            return Some(format!("{func} of {t} on PCB {}: the profile takes PROCOPT {l} from {t}", pcb + 1));
        }
        if let Some(s) = ssa_segments.iter().find(|s| n.removed.contains(s)) {
            return Some(format!("{func} on PCB {}: an SSA names {s}, which is not sensitive under the profile", pcb + 1));
        }
        if let Some(s) = returned.filter(|s| n.removed.iter().any(|r| r == s)) {
            return Some(format!("{func} on PCB {}: reached {s}, which is not sensitive under the profile", pcb + 1));
        }
        None
    }
}

/// Whether profile grant `p` covers the grant `i` a PSB implies: the same verb on a path
/// that reaches it (`{k}` and `*` alike, `**` everything from there on).
fn covers(p: &Grant, i: &Grant) -> bool {
    if p.verb != i.verb {
        return false;
    }
    if p.verb == Verb::Lookup {
        return p.path == i.path;
    }
    let (Ok(a), Ok(b)) = (GrantPath::parse(&p.path), GrantPath::parse(&i.path)) else { return false };
    if a.aggregate != b.aggregate {
        return false;
    }
    for (k, s) in a.steps.iter().enumerate() {
        match (s, b.steps.get(k)) {
            (Step::Rest, _) => return true,
            (Step::Key(_) | Step::Any, Some(Step::Key(_) | Step::Any)) => {}
            (Step::Type(x), Some(Step::Type(y))) if x == y => {}
            _ => return false,
        }
    }
    a.steps.len() == b.steps.len()
}

/// The PROCOPT letter a verb belongs to.
fn letter(v: Verb) -> Option<char> {
    match v {
        Verb::Get | Verb::List => Some('G'),
        Verb::Insert => Some('I'),
        Verb::Update => Some('R'),
        Verb::Delete => Some('D'),
        _ => None,
    }
}

/// A PROCOPT without `letters` (`A` written out as GIRD first; `K` goes with G).
fn strip(procopt: &str, letters: &[char]) -> String {
    let mut out = String::new();
    for c in procopt.chars() {
        let part = if c == 'A' { "GIRD".to_string() } else { c.to_string() };
        for x in part.chars() {
            let gone = letters.contains(&x) || (x == 'K' && letters.contains(&'G'));
            if !gone && !out.contains(x) {
                out.push(x);
            }
        }
    }
    out
}

/// The PSB `psb` under `profile` (a profile for the program, from schema `sc`). `dbd_of`
/// gives the DBDs the PCBs name.
pub fn narrow(psb: &Psb, profile: &Profile, sc: &Schema, dbd_of: &dyn Fn(&str) -> Option<Arc<Dbd>>) -> Result<Narrowed, String> {
    let name = &profile.name;
    let open = |what: &str| Err(format!("profile {name}: {what} is not enforced in the DL/I call path"));
    if profile.kind != PrincipalKind::Program {
        return Err(format!("profile {name} is not for a program"));
    }
    if !profile.rows.is_empty() {
        return open("rows");
    }
    if !profile.masks.is_empty() {
        return open("mask");
    }
    if !profile.pii_masked.is_empty() {
        return open("pii masked");
    }
    if profile.quota.is_some() {
        return open("quota");
    }
    if profile.consistency.as_of {
        return open("as_of allowed");
    }
    for g in &profile.grants {
        let w = g.verb.word();
        if letter(g.verb).is_none() && g.verb != Verb::Lookup {
            return open(&format!("{w} {} (DL/I has no call for it)", g.path));
        }
        if !g.except.is_empty() || g.by.is_some() || g.limit.is_some() || g.budget.is_some() || (g.scan && g.verb != Verb::List) || g.propose {
            return open(&format!("{w} {} with except, by, limit, budget, scan or propose", g.path));
        }
    }
    let index_of = |ixdbd: &str| -> Option<(String, String)> {
        sc.indexes
            .iter()
            .find(|i| i.ims.as_ref().and_then(|j| j.get("index_dbd")).and_then(|v| v.as_str()) == Some(ixdbd))
            .map(|i| (i.name.clone(), i.on.split('/').next().unwrap_or("").to_string()))
    };
    let implied = crate::ir::from_psb(psb, dbd_of, &index_of);
    // Nothing beyond the PSB.
    for g in &profile.grants {
        if !implied.grants.iter().any(|i| covers(g, i)) {
            return Err(format!(
                "profile {name} grants {} {}, which PSB {} does not give (a profile narrows a PSB, it cannot widen it)",
                g.verb.word(),
                g.path,
                psb.name
            ));
        }
    }
    for i in implied.grants.iter().filter(|i| i.verb == Verb::Lookup) {
        if !profile.grants.iter().any(|g| covers(g, i)) {
            return open(&format!("taking away lookup {} (the PCB with PROCSEQ would have to go)", i.path));
        }
    }
    let mut out = psb.clone();
    let mut pcbs = vec![];
    for (pi, pcb) in psb.pcbs.iter().enumerate() {
        let mut nar = PcbNarrowing::default();
        let d = match pcb.kind {
            PcbKind::Db => dbd_of(&pcb.dbd),
            _ => None,
        };
        let Some(d) = d else {
            pcbs.push(nar);
            continue;
        };
        // Per sensitive segment: the letters the PSB gives it and those the profile keeps.
        let mut segs: Vec<(String, Vec<char>, Vec<char>)> = vec![];
        for sg in &pcb.sensegs {
            let Some(si) = d.segment(&sg.name) else { continue };
            let opt = sg.procopt.as_deref().unwrap_or(&pcb.procopt);
            let mut given: Vec<char> = vec![];
            let mut kept: Vec<char> = vec![];
            let (mut get, mut list) = (false, false);
            for v in crate::ir::verbs(opt) {
                let ends_key = matches!(v, Verb::Get | Verb::Update | Verb::Delete);
                let mut ig = Grant::new(v, &crate::ir::grant_path(&d, si, ends_key));
                let keeps: Vec<&Grant> = profile.grants.iter().filter(|g| covers(g, &ig)).collect();
                if matches!(v, Verb::Get | Verb::List | Verb::Update) && !sg.senflds.is_empty() {
                    ig.fields = Some(sg.senflds.iter().map(|f| f.name.clone()).collect());
                }
                for g in &keeps {
                    if let Some(f) = &g.fields
                        && ig.fields.as_ref().is_none_or(|want| want.iter().any(|x| !f.contains(x)))
                    {
                        return open(&format!("fields({}) on {} (field sensitivity is the PSB's SENFLDs)", f.join(", "), ig.path));
                    }
                }
                let l = letter(v).unwrap();
                if !given.contains(&l) {
                    given.push(l);
                }
                match v {
                    Verb::Get => get = !keeps.is_empty(),
                    Verb::List => list = !keeps.is_empty(),
                    _ if !keeps.is_empty() => kept.push(l),
                    _ => {}
                }
            }
            if get != list {
                return open(&format!(
                    "{} of {} without {} (DL/I gives both with G)",
                    if get { "get" } else { "list" },
                    sg.name,
                    if get { "list" } else { "get" }
                ));
            }
            if get {
                kept.insert(0, 'G');
            }
            if !get && (kept.contains(&'R') || kept.contains(&'D')) {
                return open(&format!("update or delete of {} without get (R and D include G)", sg.name));
            }
            segs.push((sg.name.clone(), given, kept));
        }
        // Segments the profile keeps nothing of, and what is under them.
        for (n, given, kept) in &segs {
            if !given.is_empty() && kept.is_empty() {
                nar.removed.push(n.clone());
            }
        }
        for sg in &pcb.sensegs {
            if let Some(p) = &sg.parent
                && nar.removed.contains(p)
                && !nar.removed.contains(&sg.name)
            {
                if segs.iter().any(|(n, g, k)| n == &sg.name && !g.is_empty() && !k.is_empty()) {
                    return open(&format!("{} granted under {p}, which is not (a SENSEG's parent is sensitive)", sg.name));
                }
                nar.removed.push(sg.name.clone());
            }
        }
        let left: Vec<&(String, Vec<char>, Vec<char>)> = segs.iter().filter(|(n, g, _)| !g.is_empty() && !nar.removed.contains(n)).collect();
        if !segs.is_empty() && left.is_empty() && !nar.removed.is_empty() {
            return open(&format!("taking every segment of PCB {} (the PCB would have to go)", pi + 1));
        }
        for l in ['G', 'I', 'R', 'D'] {
            let had: Vec<_> = left.iter().filter(|(_, g, _)| g.contains(&l)).collect();
            let keep = had.iter().filter(|(_, _, k)| k.contains(&l)).count();
            if keep == had.len() {
                continue;
            }
            if keep == 0 {
                nar.letters.push(l);
                continue;
            }
            let some: Vec<&str> = had.iter().filter(|(_, _, k)| !k.contains(&l)).map(|(n, _, _)| n.as_str()).collect();
            if l == 'G' {
                // The engine has no segment that is passed over for want of G.
                return open(&format!("get and list taken from {} and not from the rest of PCB {}", some.join(", "), pi + 1));
            }
            for n in some {
                match nar.segment_letters.iter_mut().find(|(x, _)| x == n) {
                    Some((_, v)) => v.push(l),
                    None => nar.segment_letters.push((n.to_string(), vec![l])),
                }
            }
        }
        let o = &mut out.pcbs[pi];
        o.sensegs.retain(|s| !nar.removed.contains(&s.name));
        let pcb_opt = o.procopt.clone();
        if !nar.letters.is_empty() {
            o.procopt = strip(&o.procopt, &nar.letters);
            for s in &mut o.sensegs {
                if let Some(p) = &s.procopt {
                    s.procopt = Some(strip(p, &nar.letters));
                }
            }
        }
        // Options taken from some segments only: their own SENSEG PROCOPT.
        for (n, ls) in &nar.segment_letters {
            if let Some(sg) = o.sensegs.iter_mut().find(|s| &s.name == n) {
                let base = sg.procopt.clone().unwrap_or_else(|| pcb_opt.clone());
                let all: Vec<char> = nar.letters.iter().chain(ls.iter()).copied().collect();
                sg.procopt = Some(strip(&base, &all));
            }
        }
        pcbs.push(nar);
    }
    Ok(Narrowed { profile: name.clone(), purpose: profile.purpose.clone(), observe: profile.observe, psb: out, pcbs })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_procopt() {
        assert_eq!(strip("A", &['I']), "GRD");
        assert_eq!(strip("AP", &['D', 'R']), "GIP");
        assert_eq!(strip("GO", &[]), "GO");
        assert_eq!(strip("GIR", &['I']), "GR");
    }

    #[test]
    fn grant_cover() {
        let g = |v, p: &str| Grant::new(v, p);
        assert!(covers(&g(Verb::Get, "D/**"), &g(Verb::Get, "D/{K}/C/{L}")));
        assert!(covers(&g(Verb::List, "D/**"), &g(Verb::List, "D")));
        assert!(covers(&g(Verb::Get, "D/*/C/{x}"), &g(Verb::Get, "D/{K}/C/{L}")));
        assert!(!covers(&g(Verb::Get, "D/{K}"), &g(Verb::Get, "D/{K}/C/{L}")));
        assert!(!covers(&g(Verb::Get, "D/{K}/C/{L}"), &g(Verb::Get, "D/{K}")));
        assert!(!covers(&g(Verb::Insert, "D/**"), &g(Verb::Get, "D/{K}")));
    }
}
