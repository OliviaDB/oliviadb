// SPDX-License-Identifier: Apache-2.0
//! Segment search arguments, as described in the IMS "Application Programming APIs"
//! manual: an 8-byte segment name, optionally `*` and command codes, optionally a
//! qualification `(field op value [connector field op value]...)`. Field names are 8
//! bytes, relational operators 2 bytes, values exactly as long as the field. `*` and `&`
//! join qualification statements with a dependent AND, `+` and `|` with OR, `#` with an
//! independent AND. Dependent AND binds tighter than OR, OR tighter than independent AND.
//! With command code C the parenthesized value is the segment's concatenated key; with
//! Q the code is followed by a class letter A-J.
//!
//! SSAs are parsed against the schema a PCB sees ([`SsaSchema`]): its segment types,
//! and per type the fields a qualification may name (sensitive fields, the sequence
//! field, indexed fields of a secondary processing sequence). Names and operators arrive
//! in the program's character set; values stay raw.

use crate::dbd::{Dbd, Field};
use crate::ebcdic::Charset;
use crate::status::Status;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
}

/// A field a qualification may name, as the PCB sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SsaField {
    pub name: [u8; 8],
    /// Offset and length in the stored node value the search evaluates against.
    pub field: Field,
    /// The field is (a prefix of) the key that orders occurrences of the segment type,
    /// compared bytewise: bounds on it are bounds on the stored order.
    pub ordering: bool,
    /// An indexed field (XDFLD) of a secondary processing sequence.
    pub indexed: bool,
    /// A field of an MSDB: compared by its type (see [`Cond::eval`]).
    pub typed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SsaSeg {
    pub name: [u8; 8],
    pub parent: Option<usize>,
    pub fields: Vec<SsaField>,
    /// Length of the concatenated key down to this type (for command code C).
    pub ckey_len: usize,
    /// Field index of the type's own sequence field, if any.
    pub seq: Option<usize>,
    /// Whether occurrences are identified by a unique key (point lookups possible).
    pub unique: bool,
    /// Where the physical segment starts in the stored node value, and its largest length
    /// (BYTES=): command code O addresses data by position in the physical segment
    /// (Application Programming APIs, IMS 15.5, "O command code", p.207).
    pub phys_off: usize,
    pub max_len: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SsaSchema {
    pub segs: Vec<SsaSeg>,
    /// A DEDB: an invalid Q lock class is AJ there and GL in full function (Application
    /// Programming APIs, IMS 15.5, "Q command code").
    pub dedb: bool,
}

fn name8(cs: Charset, n: &str) -> [u8; 8] {
    let mut v = [b' '; 8];
    for (i, b) in n.bytes().take(8).enumerate() {
        v[i] = b;
    }
    cs.encode(&v).try_into().unwrap()
}

impl SsaSchema {
    /// The schema of a whole physical database: every segment and every field.
    pub fn physical(dbd: &Dbd, cs: Charset) -> SsaSchema {
        let mut segs = vec![];
        for s in &dbd.segments {
            let fields = s
                .fields
                .iter()
                .map(|f| SsaField {
                    name: name8(cs, &f.name),
                    field: f.clone(),
                    ordering: f.seq.is_some() && matches!(f.ftype, b'C' | b'X'),
                    indexed: false,
                    typed: dbd.access == crate::dbd::Access::Msdb,
                })
                .collect();
            segs.push(SsaSeg {
                name: name8(cs, &s.name),
                parent: s.parent,
                fields,
                ckey_len: 0,
                seq: s.seq,
                unique: s.unique_key(),
                phys_off: 0,
                max_len: s.bytes,
            });
        }
        for (i, s) in segs.iter_mut().enumerate() {
            s.ckey_len = dbd.concat_key_len(i);
        }
        SsaSchema { segs, dedb: dbd.access == crate::dbd::Access::Dedb }
    }

    pub fn name8(cs: Charset, n: &str) -> [u8; 8] {
        name8(cs, n)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cond {
    pub field: Field,
    pub ordering: bool,
    pub indexed: bool,
    pub typed: bool,
    pub op: Op,
    pub value: Vec<u8>,
    /// The positions of the field, counted from its start, that are compared and bounded in
    /// code page 037: those of characters in a database with EBCDIC key order
    /// ([`crate::keyorder`]), else none. Set from the database after parsing.
    pub mask: crate::keyorder::Mask,
}

/// OR of AND groups.
pub type Dnf = Vec<Vec<Cond>>;

/// A qualification: independent-AND terms, each in disjunctive normal form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Qual {
    pub terms: Vec<Dnf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ssa {
    pub seg: usize,
    /// Command codes (ISO-8859-1 letters, `-` for the null command code).
    pub cmd: Vec<u8>,
    pub qual: Option<Qual>,
    /// With command code C: the concatenated key given instead of a qualification.
    pub ckey: Option<Vec<u8>>,
    /// DEDB subset pointer command codes with their pointer numbers (R, S, Z, W, M).
    pub ssp: Vec<(u8, u8)>,
    /// The lock classes of the Q command codes: bit 0 for A, to bit 9 for J; 0 without Q
    /// (Application Programming APIs, IMS 15.5, "Q command code").
    pub q: u16,
}

impl Ssa {
    pub fn has(&self, c: u8) -> bool {
        self.cmd.contains(&c)
    }
}

/// An SSA that could not be used. `seg` is the segment when its name was recognized;
/// `keep` means the PCB feedback is left as it was (OliviaDB's behaviour for a
/// malformed concatenated key; no manual states it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SsaError {
    pub status: Status,
    pub seg: Option<usize>,
    pub keep: bool,
}

/// Command codes of full-function and DEDB calls (Application Programming APIs, IMS 15.5,
/// "Command code reference", Table 56, p.201).
const CMD_CODES: &[u8] = b"ACDFGLMNOPQRSUVW-";

/// How many bytes an SSA has, for callers that only have a pointer (`read(i)` returns byte
/// `i`), found as IMS finds it: by the segment's field lengths. The 8-byte segment name, then
/// a blank (9 bytes), or command codes up to a blank, or a qualification: each statement is an
/// 8-byte field name (or, with command code O, two binary fullwords, position and length), a
/// 2-byte operator and a value as long as the field (or the given length), followed by `)` or a
/// connector; with command code C the concatenated key's length (Application Programming APIs,
/// IMS 15.5, "Segment search arguments" and "O command code", p.207). A value may hold any byte,
/// `)` included. Where the schema does not know the segment or a field (the call then fails
/// with AC or AK), the SSA is taken up to its first `)` ([`extent`]).
pub fn extent_in(cs: Charset, little_endian: bool, sch: &SsaSchema, max: usize, read: impl Fn(usize) -> u8) -> usize {
    if max <= 8 {
        return max;
    }
    let name: Vec<u8> = (0..8).map(&read).collect();
    let Some(s) = sch.segs.iter().find(|s| s.name[..] == name[..]) else { return extent(cs, max, read) };
    let at = |i: usize| if i < max { Some(cs.decode_byte(read(i))) } else { None };
    let mut i = 8;
    let mut cmd = vec![];
    match at(i) {
        Some(b' ') | None => return 9.min(max),
        Some(b'*') => {
            i += 1;
            loop {
                match at(i) {
                    None => return max,
                    Some(b' ') => return i + 1,
                    Some(b'(') => break,
                    Some(c) if b"QRSZWM".contains(&c) => {
                        cmd.push(c);
                        // A Q without its class letter is one byte: the call fails with GL
                        // (Application Programming APIs, IMS 15.5, "Q command code").
                        i += if c == b'Q' && !at(i + 1).is_some_and(|d| (b'A'..=b'J').contains(&d)) { 1 } else { 2 };
                    }
                    Some(c) => {
                        cmd.push(c);
                        i += 1;
                    }
                }
            }
        }
        Some(b'(') => {}
        Some(_) => return extent(cs, max, read),
    }
    if cmd.contains(&b'C') {
        return (i + 2 + s.ckey_len).min(max);
    }
    i += 1;
    loop {
        if i + 8 > max {
            return max;
        }
        let fname: Vec<u8> = (i..i + 8).map(&read).collect();
        let len = match s.fields.iter().find(|f| f.name[..] == fname[..]) {
            Some(f) => f.field.len,
            None if cmd.contains(&b'O') => {
                let a: [u8; 4] = fname[4..].try_into().unwrap();
                (if little_endian { u32::from_le_bytes(a) } else { u32::from_be_bytes(a) }) as usize
            }
            None => return extent(cs, max, read),
        };
        i = i.saturating_add(10).saturating_add(len);
        match at(i) {
            Some(b')') => return i + 1,
            Some(b'*' | b'&' | b'+' | b'|' | b'#') => i += 1,
            None => return max,
            Some(_) => return extent(cs, max, read),
        }
    }
}

/// How many bytes of an SSA the parser will read when the segment's fields are not known:
/// the 9th byte decides (blank: 9 bytes; `*` or `(`: up to and including the first `)` or
/// the blank after the command codes). `read(i)` returns byte `i`.
pub fn extent(cs: Charset, max: usize, read: impl Fn(usize) -> u8) -> usize {
    if max <= 8 {
        return max;
    }
    let sp = cs.space();
    let lp = cs.encode_byte(b'(');
    let rp = cs.encode_byte(b')');
    let mut i = 8;
    let b = read(i);
    if b == sp {
        return 9;
    }
    if b == cs.encode_byte(b'*') {
        i += 1;
        while i < max {
            let c = read(i);
            if c == sp {
                return i + 1;
            }
            if c == lp {
                break;
            }
            i += 1;
        }
    }
    while i < max {
        if read(i) == rp {
            return i + 1;
        }
        i += 1;
    }
    max
}

fn op_of(a: u8, b: u8) -> Option<Op> {
    // a, b already decoded to ISO-8859-1. 0xAC is the not sign. The symbolic and
    // alphabetic operators are those of Application Programming, SC19-3646-04, "SSA coding
    // rules", Table 38 "Relational operators" (PDF p.258); `!=` and `=!` are OliviaDB's own
    // spellings of the not sign, which the manual does not list.
    Some(match (a, b) {
        (b'=', b' ') | (b' ', b'=') | (b'E', b'Q') => Op::Eq,
        (b'>', b'=') | (b'=', b'>') | (b'G', b'E') => Op::Ge,
        (b'<', b'=') | (b'=', b'<') | (b'L', b'E') => Op::Le,
        (b'>', b' ') | (b' ', b'>') | (b'G', b'T') => Op::Gt,
        (b'<', b' ') | (b' ', b'<') | (b'L', b'T') => Op::Lt,
        (0xAC, b'=') | (b'=', 0xAC) | (b'!', b'=') | (b'=', b'!') | (b'N', b'E') => Op::Ne,
        _ => return None,
    })
}

/// Parse one SSA against a database description's physical schema.
pub fn parse(cs: Charset, dbd: &Dbd, bytes: &[u8], prev: Option<usize>) -> Result<Ssa, SsaError> {
    parse_with(cs, &SsaSchema::physical(dbd, cs), bytes, prev)
}

/// Parse one SSA against a PCB's schema. `prev` is the segment of the previous SSA of
/// the call (`None` for the first): SSAs must go down the hierarchy.
pub fn parse_with(cs: Charset, sch: &SsaSchema, bytes: &[u8], prev: Option<usize>) -> Result<Ssa, SsaError> {
    parse_in(cs, false, sch, bytes, prev)
}

/// [`parse_with`] for a runtime whose binary values are little-endian when `little_endian`
/// (command code O's position and length, Application Programming APIs, IMS 15.5, "O command
/// code", p.207; big-endian, the source system's, otherwise).
pub fn parse_in(cs: Charset, little_endian: bool, sch: &SsaSchema, bytes: &[u8], prev: Option<usize>) -> Result<Ssa, SsaError> {
    let err = |status: &'static [u8; 2], seg: Option<usize>| SsaError { status: Status(*status), seg, keep: false };
    if bytes.len() < 8 {
        return Err(err(b"AH", None));
    }
    let Some(seg) = sch.segs.iter().position(|s| s.name[..] == bytes[..8]) else { return Err(err(b"AC", None)) };
    if let Some(p) = prev {
        let mut a = sch.segs[seg].parent;
        let mut ok = false;
        while let Some(x) = a {
            if x == p {
                ok = true;
                break;
            }
            a = sch.segs[x].parent;
        }
        if !ok {
            return Err(err(b"AC", None));
        }
    }
    let s = &sch.segs[seg];
    let mut i = 8;
    let at = |i: usize| bytes.get(i).map(|&b| cs.decode_byte(b));
    let mut cmd = vec![];
    let mut ssp: Vec<(u8, u8)> = vec![];
    let mut q = 0u16;
    match at(i) {
        None | Some(b' ') => return Ok(Ssa { seg, cmd, qual: None, ckey: None, ssp, q }),
        Some(b'*') => {
            i += 1;
            loop {
                match at(i) {
                    None | Some(b' ') => return Ok(Ssa { seg, cmd, qual: None, ckey: None, ssp, q }),
                    Some(b'(') => break,
                    Some(b'Q') => {
                        // Q takes a class letter A-J: "If the lock class is not a letter
                        // (A-J), IMS returns the status code GL" (full function), AJ for
                        // Fast Path (Application Programming APIs, IMS 15.5, "Q command
                        // code").
                        match at(i + 1) {
                            Some(c) if (b'A'..=b'J').contains(&c) => {
                                cmd.push(b'Q');
                                q |= 1 << (c - b'A');
                                i += 2;
                            }
                            _ => return Err(err(if sch.dedb { b"AJ" } else { b"GL" }, Some(seg))),
                        }
                    }
                    // Subset pointer codes take a pointer number 1-8, else AJ; one R per
                    // SSA (Application Programming APIs, "DEDB command codes for DL/I";
                    // Messages and Codes, Volume 4, GC19-4243-03, "AJ", PDF p.133). R not
                    // with F is OliviaDB's rule; the manuals do not state it.
                    Some(c) if b"RSZWM".contains(&c) => match at(i + 1) {
                        Some(d) if (b'1'..=b'8').contains(&d) => {
                            if c == b'R' && (ssp.iter().any(|x| x.0 == b'R') || cmd.contains(&b'F')) {
                                return Err(err(b"AJ", Some(seg)));
                            }
                            ssp.push((c, d - b'0'));
                            if !cmd.contains(&c) {
                                cmd.push(c);
                            }
                            i += 2;
                        }
                        _ => return Err(err(b"AJ", Some(seg))),
                    },
                    Some(b'F') if ssp.iter().any(|x| x.0 == b'R') => return Err(err(b"AJ", Some(seg))),
                    Some(c) if CMD_CODES.contains(&c) => {
                        cmd.push(c);
                        i += 1;
                    }
                    Some(_) => return Err(err(b"AJ", Some(seg))),
                }
            }
        }
        Some(b'(') => {}
        Some(_) => return Err(err(b"AJ", Some(seg))),
    }
    if cmd.contains(&b'C') {
        let n = s.ckey_len;
        let bad = SsaError { status: Status::AJ, seg: Some(seg), keep: true };
        let Some(v) = bytes.get(i + 1..i + 1 + n) else { return Err(bad) };
        if at(i + 1 + n) != Some(b')') {
            return Err(bad);
        }
        return Ok(Ssa { seg, cmd, qual: None, ckey: Some(v.to_vec()), ssp, q });
    }
    i += 1;
    let mut terms: Vec<Dnf> = vec![vec![vec![]]];
    loop {
        let Some(fname) = bytes.get(i..i + 8) else { return Err(err(b"AJ", Some(seg))) };
        // Command code O: a field name, or the data's position (1-based, in the physical
        // segment) and length as two 4-byte binary values in its place; at least 1, at most
        // the segment's size (Application Programming APIs, IMS 15.5, "O command code",
        // p.207). Out of those bounds: AJ (the manual names no status; OliviaDB's choice).
        let by_pos;
        let f = match s.fields.iter().find(|f| f.name[..] == *fname) {
            Some(f) => f,
            None if cmd.contains(&b'O') => {
                let int = |b: &[u8]| -> usize {
                    let a: [u8; 4] = b.try_into().unwrap();
                    (if little_endian { u32::from_le_bytes(a) } else { u32::from_be_bytes(a) }) as usize
                };
                let (pos, len) = (int(&fname[..4]), int(&fname[4..]));
                if pos < 1 || len < 1 || pos - 1 + len > s.max_len {
                    return Err(err(b"AJ", Some(seg)));
                }
                by_pos = SsaField {
                    name: [0; 8],
                    field: Field { name: String::new(), start: s.phys_off + pos - 1, len, ftype: b'C', seq: None },
                    ordering: false,
                    indexed: false,
                    typed: false,
                };
                &by_pos
            }
            None => return Err(err(b"AK", Some(seg))),
        };
        i += 8;
        let (Some(a), Some(b)) = (at(i), at(i + 1)) else { return Err(err(b"AJ", Some(seg))) };
        let Some(op) = op_of(a, b) else { return Err(err(b"AJ", Some(seg))) };
        i += 2;
        let Some(value) = bytes.get(i..i + f.field.len) else { return Err(err(b"AJ", Some(seg))) };
        i += f.field.len;
        terms.last_mut().unwrap().last_mut().unwrap().push(Cond {
            field: f.field.clone(),
            ordering: f.ordering,
            indexed: f.indexed,
            typed: f.typed,
            op,
            value: value.to_vec(),
            mask: Default::default(),
        });
        match at(i) {
            Some(b')') => break,
            Some(b'*') | Some(b'&') => {}
            Some(b'+') | Some(b'|') => terms.last_mut().unwrap().push(vec![]),
            Some(b'#') => terms.push(vec![vec![]]),
            _ => return Err(err(b"AJ", Some(seg))),
        }
        i += 1;
    }
    Ok(Ssa { seg, cmd, qual: Some(Qual { terms }), ckey: None, ssp, q })
}

/// Decode a packed-decimal field: (negative, digits without leading zeros), or `None` if
/// it is not valid packed decimal.
fn packed(b: &[u8]) -> Option<(bool, Vec<u8>)> {
    let mut digits = Vec::with_capacity(b.len() * 2);
    for (k, &x) in b.iter().enumerate() {
        let (hi, lo) = (x >> 4, x & 0xF);
        if hi > 9 {
            return None;
        }
        digits.push(hi);
        if k + 1 == b.len() {
            if lo < 0xA {
                return None;
            }
            let neg = lo == 0xB || lo == 0xD;
            let start = digits.iter().position(|&d| d != 0).unwrap_or(digits.len());
            return Some((neg && start < digits.len(), digits[start..].to_vec()));
        }
        if lo > 9 {
            return None;
        }
        digits.push(lo);
    }
    None
}

fn cmp_magnitude(a: &[u8], b: &[u8]) -> std::cmp::Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

fn cmp_decimal(a: (bool, Vec<u8>), b: (bool, Vec<u8>)) -> std::cmp::Ordering {
    use std::cmp::Ordering::*;
    match (a.0, b.0) {
        (false, true) => Greater,
        (true, false) => Less,
        (false, false) => cmp_magnitude(&a.1, &b.1),
        (true, true) => cmp_magnitude(&b.1, &a.1),
    }
}

fn signed(b: &[u8], big_endian: bool) -> i64 {
    let mut v: i64 = 0;
    let bytes: Vec<u8> = if big_endian { b.to_vec() } else { b.iter().rev().copied().collect() };
    for (k, &x) in bytes.iter().enumerate() {
        if k == 0 {
            v = (x as i8) as i64;
        } else {
            v = (v << 8) | x as i64;
        }
    }
    v
}

/// Compare field data with a value according to the field's type: packed decimal (`P`)
/// arithmetically, halfword and fullword binary (`H`, `F`) as signed integers, everything
/// else bytewise. Used by the FLD call's verify operations on MSDB and DEDB fields; SSA
/// qualifications compare bytewise ([`Cond::eval`]).
pub fn compare(f: &Field, data: &[u8], value: &[u8], big_endian: bool) -> std::cmp::Ordering {
    match f.ftype {
        b'P' => match (packed(data), packed(value)) {
            (Some(a), Some(b)) => cmp_decimal(a, b),
            _ => data.cmp(value),
        },
        b'H' | b'F' if data.len() <= 8 => signed(data, big_endian).cmp(&signed(value, big_endian)),
        _ => data.cmp(value),
    }
}

impl Cond {
    pub fn eval(&self, data: &[u8], big_endian: bool) -> bool {
        let f = &self.field;
        let Some(d) = data.get(f.start..f.start + f.len) else { return false };
        // DL/I calls compare fields byte by byte, whatever the field's TYPE= (System
        // Utilities, SC19-3662-04, "FIELD statement", TYPE=, PDF p.136, which excepts the
        // fields of an MSDB). An MSDB field is compared by its type (a packed field of an MSDB
        // arithmetically).
        let c = if self.typed { compare(f, d, &self.value, big_endian) } else { self.mask.encode(d).cmp(&self.mask.encode(&self.value)) };
        use std::cmp::Ordering::*;
        match self.op {
            Op::Eq => c == Equal,
            Op::Ne => c != Equal,
            Op::Gt => c == Greater,
            Op::Ge => c != Less,
            Op::Lt => c == Less,
            Op::Le => c != Greater,
        }
    }
}

pub fn eval_dnf(d: &Dnf, data: &[u8], big_endian: bool) -> bool {
    d.iter().any(|g| g.iter().all(|c| c.eval(data, big_endian)))
}

type Bound = Option<(Vec<u8>, bool)>;

fn dnf_range(d: &Dnf) -> (Bound, Bound) {
    let mut lo_all: Bound = None;
    let mut hi_all: Bound = None;
    for (gi, g) in d.iter().enumerate() {
        let mut lo: Bound = None;
        let mut hi: Bound = None;
        for c in g.iter().filter(|c| c.ordering) {
            // Bounds are on stored keys.
            let v = c.mask.encode(&c.value).into_owned();
            let tighter_lo = |cur: &Bound, v: &Vec<u8>, inc: bool| match cur {
                None => true,
                Some((x, xi)) => v > x || (v == x && !inc && *xi),
            };
            let tighter_hi = |cur: &Bound, v: &Vec<u8>, inc: bool| match cur {
                None => true,
                Some((x, xi)) => v < x || (v == x && !inc && *xi),
            };
            match c.op {
                Op::Eq => {
                    if tighter_lo(&lo, &v, true) {
                        lo = Some((v.clone(), true));
                    }
                    if tighter_hi(&hi, &v, true) {
                        hi = Some((v, true));
                    }
                }
                Op::Ge | Op::Gt => {
                    let inc = c.op == Op::Ge;
                    if tighter_lo(&lo, &v, inc) {
                        lo = Some((v, inc));
                    }
                }
                Op::Le | Op::Lt => {
                    let inc = c.op == Op::Le;
                    if tighter_hi(&hi, &v, inc) {
                        hi = Some((v, inc));
                    }
                }
                Op::Ne => {}
            }
        }
        if gi == 0 {
            lo_all = lo;
            hi_all = hi;
        } else {
            lo_all = match (lo_all, lo) {
                (Some(a), Some(b)) => Some(if b.0 < a.0 || (b.0 == a.0 && b.1) { b } else { a }),
                _ => None,
            };
            hi_all = match (hi_all, hi) {
                (Some(a), Some(b)) => Some(if b.0 > a.0 || (b.0 == a.0 && b.1) { b } else { a }),
                _ => None,
            };
        }
        if lo_all.is_none() && hi_all.is_none() {
            break;
        }
    }
    (lo_all, hi_all)
}

impl Qual {
    /// A qualification of plain dependent ANDs and ORs (one term).
    pub fn single(&self) -> Option<&Dnf> {
        if self.terms.len() == 1 { Some(&self.terms[0]) } else { None }
    }

    /// Evaluate on one node: every independent-AND term against the same node (which is
    /// what an independent AND means outside a secondary processing sequence).
    pub fn eval(&self, data: &[u8], big_endian: bool) -> bool {
        self.terms.iter().all(|t| eval_dnf(t, data, big_endian))
    }

    /// Bounds on the ordering key implied by the qualification (prefix bounds: a bound
    /// shorter than the key compares with the key's prefix of its length).
    pub fn key_range(&self) -> (Bound, Bound) {
        // Independent-AND terms each bound the node; intersecting needs care with
        // prefixes, so only a single term gives bounds.
        match self.single() {
            Some(d) => dnf_range(d),
            None => (None, None),
        }
    }

    /// The stored key value if the qualification pins the sequence field to one value.
    pub fn exact_key(&self, key_len: usize) -> Option<Vec<u8>> {
        let d = self.single()?;
        match d.as_slice() {
            [g] if g.len() == 1 && g[0].ordering && g[0].op == Op::Eq && g[0].value.len() == key_len => Some(g[0].mask.encode(&g[0].value).into_owned()),
            _ => None,
        }
    }

    /// Whether the qualification bounds the ordering key (in any independent-AND term):
    /// a GN that runs past such a bound ends with GE rather than GB (OliviaDB's behaviour;
    /// no manual states it).
    pub fn bounded(&self) -> bool {
        self.terms.iter().any(|t| {
            let (lo, hi) = dnf_range(t);
            lo.is_some() || hi.is_some()
        })
    }

    /// Whether the qualification gives the key a maximum: every alternative bounds it
    /// from above (=, <, <=, or a range), so a search for it ends at a known key.
    pub fn has_max(&self) -> bool {
        !self.terms.is_empty() && self.terms.iter().all(|t| dnf_range(t).1.is_some())
    }

    pub fn names_indexed(&self) -> bool {
        self.terms.iter().flatten().flatten().any(|c| c.indexed)
    }

    pub fn names_ordering(&self) -> bool {
        self.terms.iter().flatten().flatten().any(|c| c.ordering)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ebcdic::to_ebcdic;

    fn dbd() -> Dbd {
        Dbd::parse("         DBD   NAME=D,ACCESS=HIDAM\n         SEGM  NAME=ROOT,PARENT=0,BYTES=20\n         FIELD NAME=(RKEY,SEQ,U),BYTES=4,START=1\n         FIELD NAME=AMT,BYTES=3,START=5,TYPE=P\n         SEGM  NAME=CHILD,PARENT=ROOT,BYTES=10\n         FIELD NAME=(CKEY,SEQ,U),BYTES=2,START=1\n").unwrap()
    }

    #[test]
    fn parse_forms() {
        let d = dbd();
        let e = |s: &str| to_ebcdic(s.as_bytes());
        let s = parse(Charset::Ebcdic, &d, &e("ROOT     "), None).unwrap();
        assert!(s.qual.is_none());
        let s = parse(Charset::Ebcdic, &d, &e("ROOT    *DL(RKEY    >=K001&RKEY    <=K009|RKEY    = Z000)"), None).unwrap();
        assert_eq!(s.cmd, b"DL");
        let q = s.qual.as_ref().unwrap();
        assert_eq!(q.terms[0].len(), 2);
        assert_eq!(q.terms[0][0].len(), 2);
        assert_eq!(q.terms[0][0][0].op, Op::Ge);
        let (lo, hi) = q.key_range();
        assert_eq!(lo, Some((e("K001"), true)));
        assert_eq!(hi, Some((e("Z000"), true)));
        let s = parse(Charset::Ebcdic, &d, &e("ROOT    (RKEY    = K001#AMT     = ABC)"), None).unwrap();
        assert_eq!(s.qual.unwrap().terms.len(), 2);
        assert_eq!(parse(Charset::Ebcdic, &d, &e("NOSUCH   "), None).unwrap_err().status, Status(*b"AC"));
        assert_eq!(parse(Charset::Ebcdic, &d, &e("ROOT    (NOFLD   = X)"), None).unwrap_err().status, Status(*b"AK"));
        assert_eq!(parse(Charset::Ebcdic, &d, &e("ROOT    (RKEY    ?? K001)"), None).unwrap_err().status, Status(*b"AJ"));
        assert_eq!(parse(Charset::Ebcdic, &d, &e("ROOT     "), Some(1)).unwrap_err().status, Status(*b"AC"));
        assert_eq!(parse(Charset::Ebcdic, &d, &e("ROOT    *Q(RKEY    = K001)"), None).unwrap_err().status, Status(*b"GL"));
        assert_eq!(parse(Charset::Ebcdic, &d, &e("ROOT    *QZ "), None).unwrap_err().status, Status(*b"GL"));
        assert_eq!(parse(Charset::Ebcdic, &d, &e("ROOT    *QA "), None).unwrap().cmd, b"Q");
        let c = parse(Charset::Ebcdic, &d, &e("CHILD   *C(K001AB)"), None).unwrap();
        assert_eq!(c.ckey.unwrap(), e("K001AB"));
        let bad = parse(Charset::Ebcdic, &d, &e("CHILD   *C(K001)"), None).unwrap_err();
        assert!(bad.keep);
        let s = parse(Charset::Ascii, &d, b"CHILD   (CKEY    = AB)", Some(0)).unwrap();
        assert_eq!(s.seg, 1);
    }

    /// Subset pointer numbers are 1 to 8; anything else, or no number, is AJ (Messages and
    /// Codes, Volume 4, GC19-4243-03, "AJ", PDF p.133).
    #[test]
    fn subset_pointer_numbers() {
        let d = dbd();
        let e = |s: &str| to_ebcdic(s.as_bytes());
        for n in 1..=8 {
            assert!(parse(Charset::Ebcdic, &d, &e(&format!("CHILD   *S{n} ")), Some(0)).is_ok(), "S{n}");
        }
        for bad in ["CHILD   *S9 ", "CHILD   *S0 ", "CHILD   *R ", "CHILD   *M9 "] {
            assert_eq!(parse(Charset::Ebcdic, &d, &e(bad), Some(0)).unwrap_err().status, Status(*b"AJ"), "{bad}");
        }
    }

    #[test]
    fn typed_compare() {
        let d = dbd();
        let amt = d.segments[0].field("AMT").unwrap();
        assert_eq!(compare(amt, &[0x00, 0x01, 0x2C], &[0x00, 0x50, 0x0D], true), std::cmp::Ordering::Greater);
        assert_eq!(compare(amt, &[0x00, 0x01, 0x2C], &[0x00, 0x01, 0x2F], true), std::cmp::Ordering::Equal);
        assert_eq!(compare(amt, &[0x00, 0x50, 0x0D], &[0x00, 0x01, 0x2D], true), std::cmp::Ordering::Less);
        let h = Field { name: "H".into(), start: 0, len: 2, ftype: b'H', seq: None };
        assert_eq!(compare(&h, &[0xFF, 0xFF], &[0x00, 0x01], true), std::cmp::Ordering::Less);
    }

    /// Lengths from the fields (Application Programming APIs, IMS 15.5, "Segment search
    /// arguments", "O command code" p.207): a packed value holding X'5D' does not end the
    /// SSA; O's length comes from its second fullword; C takes the concatenated key's length;
    /// an unknown field falls back to the first `)`.
    #[test]
    fn extent_in_reads_values_by_field_length() {
        let d = dbd();
        let sch = SsaSchema::physical(&d, Charset::Ebcdic);
        let e = |s: &str| to_ebcdic(s.as_bytes());
        let len = |b: &[u8]| extent_in(Charset::Ebcdic, false, &sch, b.len(), |i| b[i]);
        let tail = e(")XXXX");
        // The value is read by length, whatever its bytes.
        let s = [e("ROOT    (AMT     = "), vec![0x5D, 0x5D, 0x1C], tail.clone()].concat();
        assert_eq!(len(&s), 9 + 8 + 2 + 3 + 1);
        let s = [e("ROOT    (AMT     = "), vec![0x00, 0x5D, 0x1C], e("&RKEY    = K001"), tail.clone()].concat();
        assert_eq!(len(&s), 9 + 13 + 1 + 14 + 1);
        let s = [e("ROOT    *O("), vec![0, 0, 0, 5, 0, 0, 0, 0x5D], e("= "), vec![0x40; 0x5D], tail.clone()].concat();
        assert_eq!(len(&s), 11 + 8 + 2 + 0x5D + 1);
        let s = [e("CHILD   *C(K001"), vec![0x5D, 0x00], tail.clone()].concat();
        assert_eq!(len(&s), 11 + 6 + 1);
        assert_eq!(len(&e("ROOT    *DL XXXX")), 12);
        assert_eq!(len(&e("ROOT     XX")), 9);
        assert_eq!(len(&e("ROOT    (NOFIELD = AB)XX")), 22);
        assert_eq!(len(&e("NOSEG   (RKEY    = K001)XX")), 24);
    }

    #[test]
    fn extent_stops_where_the_parser_stops() {
        let s = to_ebcdic(b"ROOT    (RKEY    = K001)XXXXXXXX");
        assert_eq!(extent(Charset::Ebcdic, s.len(), |i| s[i]), 24);
        let s = to_ebcdic(b"ROOT     XXXX");
        assert_eq!(extent(Charset::Ebcdic, s.len(), |i| s[i]), 9);
        let s = to_ebcdic(b"ROOT    *D XXX");
        assert_eq!(extent(Charset::Ebcdic, s.len(), |i| s[i]), 11);
    }
}
