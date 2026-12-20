// SPDX-License-Identifier: Apache-2.0
//! The compact DL/I call frames of the native protocol (spec/dli-programs.md 3.9, HELLO
//! option `dli_compact`): a call's PCB mask and areas are sent as the bytes that differ from
//! what both ends last held for the same program and PCB, and a result's mask and areas as
//! the bytes that differ from the request's. The server and the client library share this
//! codec; it never sees a connection, only byte strings.
//!
//! Both ends keep a [`Shadow`] per (program, PCB): the mask and the areas as they were after
//! the last compact exchange (the result's mask; each area as the call wrote it, else as the
//! request had it). A shadow changes only when a compact result is delivered, so a request
//! that was refused (ERROR) leaves both ends as they were.

use std::fmt;

/// A malformed compact frame.
#[derive(Debug)]
pub struct Bad(pub &'static str);

impl fmt::Display for Bad {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a malformed compact frame: {}", self.0)
    }
}

/// The state both ends hold for one program's PCB.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Shadow {
    pub mask: Vec<u8>,
    pub areas: Vec<Vec<u8>>,
}

/// A call as the program makes it (the fields of a DLI_CALL, spec 3.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub prog: u32,
    pub pcb: u16,
    pub func: [u8; 4],
    pub seq: u64,
    pub mask: Vec<u8>,
    pub areas: Vec<Vec<u8>>,
}

pub fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn put_lp(out: &mut Vec<u8>, b: &[u8]) {
    put_varint(out, b.len() as u64);
    out.extend_from_slice(b);
}

/// A cursor over a body.
pub struct Cur<'a> {
    pub b: &'a [u8],
    pub p: usize,
}

impl<'a> Cur<'a> {
    pub fn new(b: &'a [u8]) -> Cur<'a> {
        Cur { b, p: 0 }
    }
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], Bad> {
        let e = self.p.checked_add(n).filter(|e| *e <= self.b.len()).ok_or(Bad("a short body"))?;
        let s = &self.b[self.p..e];
        self.p = e;
        Ok(s)
    }
    pub fn varint(&mut self) -> Result<u64, Bad> {
        let mut v = 0u64;
        for i in 0..10 {
            let x = self.take(1)?[0];
            v |= u64::from(x & 0x7F) << (7 * i);
            if x & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(Bad("a varint longer than 10 bytes"))
    }
    pub fn lp(&mut self) -> Result<&'a [u8], Bad> {
        let n = usize::try_from(self.varint()?).map_err(|_| Bad("a length out of range"))?;
        self.take(n)
    }
    pub fn rest(&self) -> &'a [u8] {
        &self.b[self.p..]
    }
}

/// Equal stretches shorter than this between two differing runs are sent inside one run.
const MERGE: usize = 3;

/// The first index at or after `from` where `new` has a byte `old` does not (a byte past the end of
/// `old` differs), or `new.len()`. Equal stretches are skipped eight bytes at a time.
fn first_difference(old: &[u8], new: &[u8], from: usize) -> usize {
    let m = old.len().min(new.len());
    let mut i = from;
    while i + 8 <= m && old[i..i + 8] == new[i..i + 8] {
        i += 8;
    }
    while i < m && old[i] == new[i] {
        i += 1;
    }
    i
}

/// `new` against `old` (empty when there is none): its length, then the differing runs as
/// (gap since the end of the last run, bytes). Bytes of `new` past the end of `old` differ.
pub fn put_delta(out: &mut Vec<u8>, old: &[u8], new: &[u8]) {
    let mut runs: Vec<(usize, usize)> = vec![];
    let mut i = 0;
    while i < new.len() {
        i = first_difference(old, new, i);
        if i >= new.len() {
            break;
        }
        let start = i;
        let mut end = i + 1;
        let mut j = end;
        while j < new.len() {
            if old.get(j) != Some(&new[j]) {
                end = j + 1;
                j += 1;
            } else if j - end < MERGE {
                j += 1;
            } else {
                break;
            }
        }
        runs.push((start, end));
        i = end;
    }
    put_varint(out, new.len() as u64);
    put_varint(out, runs.len() as u64);
    let mut at = 0;
    for (s, e) in runs {
        put_varint(out, (s - at) as u64);
        put_lp(out, &new[s..e]);
        at = e;
    }
}

/// The inverse of [`put_delta`]: the bytes `new` is, given `old`. `limit` is the most bytes a
/// field may have.
pub fn get_delta(r: &mut Cur<'_>, old: &[u8], limit: usize) -> Result<Vec<u8>, Bad> {
    let n = usize::try_from(r.varint()?).map_err(|_| Bad("a length out of range"))?;
    if n > limit {
        return Err(Bad("a field longer than the frame limit"));
    }
    let mut new = Vec::with_capacity(n);
    new.extend_from_slice(&old[..n.min(old.len())]);
    new.resize(n, 0);
    let mut at = 0usize;
    for _ in 0..r.varint()? {
        let gap = usize::try_from(r.varint()?).map_err(|_| Bad("a length out of range"))?;
        let run = r.lp()?;
        let s = at.checked_add(gap).ok_or(Bad("a run out of range"))?;
        let e = s.checked_add(run.len()).filter(|e| *e <= n).ok_or(Bad("a run past the end of its field"))?;
        new[s..e].copy_from_slice(run);
        at = e;
    }
    Ok(new)
}

/// A call as a compact request body: program, PCB, function, sequence number, the mask and
/// the areas as deltas against `shadow`. Whatever follows (read-ahead fields) is the caller's.
pub fn put_call(out: &mut Vec<u8>, c: &Call, shadow: Option<&Shadow>) {
    let areas: Vec<&[u8]> = c.areas.iter().map(Vec::as_slice).collect();
    put_call_parts(out, c.prog, c.pcb, c.func, c.seq, &c.mask, &areas, shadow);
}

/// [`put_call`] for a caller that holds the mask and the areas as slices and need not copy them.
#[allow(clippy::too_many_arguments)]
pub fn put_call_parts(out: &mut Vec<u8>, prog: u32, pcb: u16, func: [u8; 4], seq: u64, mask: &[u8], areas: &[&[u8]], shadow: Option<&Shadow>) {
    put_varint(out, u64::from(prog));
    put_varint(out, u64::from(pcb));
    out.extend_from_slice(&func);
    put_varint(out, seq);
    put_delta(out, shadow.map_or(&[][..], |s| &s.mask), mask);
    put_varint(out, areas.len() as u64);
    for (i, a) in areas.iter().enumerate() {
        put_delta(out, shadow.and_then(|s| s.areas.get(i)).map_or(&[][..], |a| a), a);
    }
}

/// The program and PCB of a compact request body, to find its shadow.
pub fn peek_call(body: &[u8]) -> Result<(u32, u16), Bad> {
    let mut r = Cur::new(body);
    let p = u32::try_from(r.varint()?).map_err(|_| Bad("a program number out of range"))?;
    let pcb = u16::try_from(r.varint()?).map_err(|_| Bad("a PCB number out of range"))?;
    Ok((p, pcb))
}

/// A compact request body: the call, and the bytes after the areas.
pub fn get_call<'a>(body: &'a [u8], shadow: Option<&Shadow>, limit: usize) -> Result<(Call, &'a [u8]), Bad> {
    let mut r = Cur::new(body);
    let prog = u32::try_from(r.varint()?).map_err(|_| Bad("a program number out of range"))?;
    let pcb = u16::try_from(r.varint()?).map_err(|_| Bad("a PCB number out of range"))?;
    let func: [u8; 4] = r.take(4)?.try_into().expect("4 bytes");
    let seq = r.varint()?;
    let mask = get_delta(&mut r, shadow.map_or(&[][..], |s| &s.mask), limit)?;
    let n = r.varint()?;
    if n > 64 {
        return Err(Bad("more than 64 areas"));
    }
    let mut areas = vec![];
    for i in 0..n as usize {
        areas.push(get_delta(&mut r, shadow.and_then(|s| s.areas.get(i)).map_or(&[][..], |a| a), limit)?);
    }
    Ok((Call { prog, pcb, func, seq, mask, areas }, r.rest()))
}

/// The fields of a DLI_CALL body (spec 3.2) for a call: the standard form.
pub fn put_std_call(out: &mut Vec<u8>, c: &Call) {
    out.extend_from_slice(&c.prog.to_be_bytes());
    out.extend_from_slice(&c.pcb.to_be_bytes());
    out.extend_from_slice(&c.func);
    out.extend_from_slice(&c.seq.to_be_bytes());
    put_lp(out, &c.mask);
    put_varint(out, c.areas.len() as u64);
    for a in &c.areas {
        put_lp(out, a);
    }
}

/// A DLI_RESULT body taken apart: the fields before the PCB mask, the mask, the areas the
/// call wrote and the fields after them (updates, error text: copied as they are).
struct StdResult<'a> {
    rc: i32,
    abend: &'a [u8],
    used: u64,
    mask: &'a [u8],
    areas: Vec<(u64, &'a [u8])>,
    tail: &'a [u8],
}

fn std_result(body: &[u8]) -> Result<StdResult<'_>, Bad> {
    let mut r = Cur::new(body);
    let rc = i32::from_be_bytes(r.take(4)?.try_into().expect("4 bytes"));
    let abend = r.lp()?;
    let used = r.varint()?;
    let mask = r.lp()?;
    let mut areas = vec![];
    for _ in 0..r.varint()? {
        let i = r.varint()?;
        areas.push((i, r.lp()?));
    }
    Ok(StdResult { rc, abend, used, mask, areas, tail: r.rest() })
}

fn zigzag(v: i32) -> u64 {
    u64::from(((v << 1) ^ (v >> 31)) as u32)
}

fn unzigzag(v: u64) -> i32 {
    let v = v as u32;
    ((v >> 1) as i32) ^ -((v & 1) as i32)
}

/// What a result is a delta against: the mask and the areas of the request, or of the result
/// before it.
pub type Base<'a> = (&'a [u8], &'a [Vec<u8>]);

/// A DLI_RESULT body as a compact result body: return code, abend text, bytes used, the mask
/// and the written areas as deltas against `base`, then the updates and error text as they are.
/// Also the shadow the result leaves.
pub fn compact_result(body: &[u8], base: Base<'_>) -> Result<(Vec<u8>, Shadow), Bad> {
    let s = std_result(body)?;
    let mut out = vec![];
    put_varint(&mut out, zigzag(s.rc));
    put_lp(&mut out, s.abend);
    put_varint(&mut out, s.used);
    put_delta(&mut out, base.0, s.mask);
    put_varint(&mut out, s.areas.len() as u64);
    let mut shadow = Shadow { mask: s.mask.to_vec(), areas: base.1.to_vec() };
    for (i, a) in &s.areas {
        put_varint(&mut out, *i);
        let at = usize::try_from(*i).map_err(|_| Bad("an area index out of range"))?;
        put_delta(&mut out, base.1.get(at).map_or(&[][..], |a| a), a);
        if at < shadow.areas.len() {
            shadow.areas[at] = a.to_vec();
        }
    }
    out.extend_from_slice(s.tail);
    Ok((out, shadow))
}

/// The inverse of [`compact_result`]: the DLI_RESULT body, and the shadow.
pub fn expand_result<A: AsRef<[u8]>>(body: &[u8], base: (&[u8], &[A]), limit: usize) -> Result<(Vec<u8>, Shadow), Bad> {
    let mut r = Cur::new(body);
    let rc = unzigzag(r.varint()?);
    let abend = r.lp()?;
    let used = r.varint()?;
    let mask = get_delta(&mut r, base.0, limit)?;
    let n = r.varint()?;
    if n > 64 {
        return Err(Bad("more than 64 areas"));
    }
    let mut shadow = Shadow { mask: mask.clone(), areas: base.1.iter().map(|a| a.as_ref().to_vec()).collect() };
    let mut written = vec![];
    for _ in 0..n {
        let i = r.varint()?;
        let at = usize::try_from(i).map_err(|_| Bad("an area index out of range"))?;
        let a = get_delta(&mut r, base.1.get(at).map_or(&[][..], |a| a.as_ref()), limit)?;
        if at < shadow.areas.len() {
            shadow.areas[at] = a.clone();
        }
        written.push((i, a));
    }
    let mut out = rc.to_be_bytes().to_vec();
    put_lp(&mut out, abend);
    put_varint(&mut out, used);
    put_lp(&mut out, &mask);
    put_varint(&mut out, written.len() as u64);
    for (i, a) in &written {
        put_varint(&mut out, *i);
        put_lp(&mut out, a);
    }
    out.extend_from_slice(r.rest());
    Ok((out, shadow))
}

/// A DLI_RESULTS body (spec 3.6: the call's result, the results run ahead of it, and whatever
/// follows) as a compact one: the first result against the request, each result ahead against
/// the one before it. Also the shadow the first result leaves.
pub fn compact_results(body: &[u8], request: Base<'_>) -> Result<(Vec<u8>, Shadow), Bad> {
    let mut r = Cur::new(body);
    let first = r.lp()?;
    let (c, shadow) = compact_result(first, request)?;
    let mut out = vec![];
    put_lp(&mut out, &c);
    let n = r.varint()?;
    put_varint(&mut out, n);
    let mut prev = shadow.clone();
    for _ in 0..n {
        let x = r.lp()?;
        let (c, s) = compact_result(x, (&prev.mask, &prev.areas))?;
        put_lp(&mut out, &c);
        prev = s;
    }
    out.extend_from_slice(r.rest());
    Ok((out, shadow))
}

/// The inverse of [`compact_results`].
pub fn expand_results<A: AsRef<[u8]>>(body: &[u8], request: (&[u8], &[A]), limit: usize) -> Result<(Vec<u8>, Shadow), Bad> {
    let mut r = Cur::new(body);
    let (first, shadow) = expand_result(r.lp()?, request, limit)?;
    let mut out = vec![];
    put_lp(&mut out, &first);
    let n = r.varint()?;
    put_varint(&mut out, n);
    let mut prev = shadow.clone();
    for _ in 0..n {
        let (x, s) = expand_result(r.lp()?, (&prev.mask, &prev.areas), limit)?;
        put_lp(&mut out, &x);
        prev = s;
    }
    out.extend_from_slice(r.rest());
    Ok((out, shadow))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delta_round(old: &[u8], new: &[u8]) -> usize {
        let mut b = vec![];
        put_delta(&mut b, old, new);
        let got = get_delta(&mut Cur::new(&b), old, 1 << 20).unwrap();
        assert_eq!(got, new);
        b.len()
    }

    #[test]
    fn a_delta_carries_only_the_bytes_that_differ() {
        let old = vec![7u8; 200];
        // Nothing differs: the length (2 bytes: 200) and an empty run list.
        assert_eq!(delta_round(&old, &old), 3);
        let mut new = old.clone();
        new[10] = 1;
        new[150] = 2;
        // Length 2, count 1, then (gap, len, byte) twice.
        assert_eq!(delta_round(&old, &new), 2 + 1 + 3 + 3 + 1);
        // No base: the whole field in one run.
        assert!(delta_round(&[], &old) <= 200 + 6);
        delta_round(&old, &old[..50]);
        delta_round(&old[..50], &old);
        delta_round(&old, &[]);
    }

    /// The word-at-a-time skip finds what the byte-at-a-time loop finds.
    #[test]
    fn first_difference_is_the_first_byte_that_differs() {
        let naive = |old: &[u8], new: &[u8], from: usize| (from..new.len()).find(|&i| old.get(i) != Some(&new[i])).unwrap_or(new.len());
        let mut x = 0x2545_F491_4F6C_DD1Du64;
        let mut rnd = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for _ in 0..5000 {
            let (lo, ln) = ((rnd() % 40) as usize, (rnd() % 40) as usize);
            let old: Vec<u8> = (0..lo).map(|_| (rnd() % 3) as u8).collect();
            let mut new: Vec<u8> = old.iter().copied().cycle().take(ln).collect();
            if !new.is_empty() && rnd() % 2 == 0 {
                let k = (rnd() as usize) % new.len();
                new[k] ^= 1;
            }
            let from = (rnd() as usize) % (new.len() + 1);
            assert_eq!(first_difference(&old, &new, from), naive(&old, &new, from), "{old:?} {new:?} {from}");
        }
    }

    #[test]
    fn a_delta_that_runs_past_its_field_is_refused() {
        let mut b = vec![];
        put_varint(&mut b, 4);
        put_varint(&mut b, 1);
        put_varint(&mut b, 3);
        put_lp(&mut b, b"xy");
        assert!(get_delta(&mut Cur::new(&b), &[], 100).is_err());
        let mut b = vec![];
        put_varint(&mut b, 1 << 30);
        put_varint(&mut b, 0);
        assert!(get_delta(&mut Cur::new(&b), &[], 100).is_err(), "a length over the limit");
    }

    #[test]
    fn a_call_round_trips_against_its_shadow() {
        let c = Call { prog: 3, pcb: 1, func: *b"GU  ", seq: 0, mask: vec![9; 40], areas: vec![vec![0; 16], b"ACCT    (ACCTNO  = 000007)".to_vec()] };
        let mut b = vec![];
        put_call(&mut b, &c, None);
        let (got, rest) = get_call(&b, None, 1 << 20).unwrap();
        assert_eq!((got, rest.len()), (c.clone(), 0));
        let shadow = Shadow { mask: c.mask.clone(), areas: c.areas.clone() };
        let mut d = c.clone();
        d.areas[1] = b"ACCT    (ACCTNO  = 000008)".to_vec();
        let mut b2 = vec![];
        put_call(&mut b2, &d, Some(&shadow));
        assert!(b2.len() < b.len() / 2);
        assert_eq!(get_call(&b2, Some(&shadow), 1 << 20).unwrap().0, d);
    }

    #[test]
    fn a_result_round_trips_against_its_request() {
        let mut std = (-2i32).to_be_bytes().to_vec();
        put_lp(&mut std, b"U0777");
        put_varint(&mut std, 16);
        put_lp(&mut std, &[5u8; 40]);
        put_varint(&mut std, 1);
        put_varint(&mut std, 0);
        put_lp(&mut std, b"000007100.00     ");
        put_varint(&mut std, 0);
        put_lp(&mut std, b"boom");
        let areas = vec![vec![0u8; 16], b"ACCT".to_vec()];
        let (c, shadow) = compact_result(&std, (&[5u8; 40], &areas)).unwrap();
        let (back, shadow2) = expand_result(&c, (&[5u8; 40], &areas), 1 << 20).unwrap();
        assert_eq!(back, std);
        assert_eq!(shadow, shadow2);
        assert_eq!(shadow.areas[0], b"000007100.00     ");
        assert_eq!(shadow.areas[1], b"ACCT");
        assert!(c.len() < std.len());
    }
}
