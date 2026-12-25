// SPDX-License-Identifier: Apache-2.0
//! The recall index as entries of the memory trees (spec `memory-index.md`, format 1):
//! key builders and the encodings of the document entry, the vector entry, the
//! statistics delta and the format marker.

use crate::crypto::{Sealed, hmac};
use crate::key::{be, key, push};

/// Second key component of each index entry (every one starts with `Q`).
pub const DOC: &[u8] = b"QD";
pub const POST: &[u8] = b"QP";
pub const MPOST: &[u8] = b"QN";
pub const VEC: &[u8] = b"QV";
pub const MENTION: &[u8] = b"QM";
pub const ACTIVE: &[u8] = b"QA";
pub const THREAD: &[u8] = b"QT";
pub const DAY: &[u8] = b"QY";
pub const STATS: &[u8] = b"QS";
/// The format marker's key (no tenant).
pub const MARKER: &[u8] = b"\xFF\xFFQ";
pub const ANALYZER: &str = "oliviadb-terms-v1";
pub const FORMAT: u16 = 1;

/// Whether `k` is a key of the index (its second component starts with `Q`), or the
/// marker: the keys with a short history.
pub fn is_index_key(k: &[u8]) -> bool {
    if k == MARKER {
        return true;
    }
    // The first component ends at the first unescaped 00 01.
    let mut i = 0;
    while i + 1 < k.len() {
        if k[i] == 0 {
            if k[i + 1] == 1 {
                return k.get(i + 2) == Some(&b'Q');
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    false
}

/// A term's token: the first 16 bytes of HMAC-SHA-256 under the tenant key of
/// `"Q" 00 term`.
pub fn token(tenant_key: &[u8; 32], term: &str) -> [u8; 16] {
    let mut d = Vec::with_capacity(term.len() + 2);
    d.extend_from_slice(b"Q\0");
    d.extend_from_slice(term.as_bytes());
    hmac(tenant_key, &d)[..16].try_into().unwrap()
}

pub fn doc_key(tenant: &str, id: u64) -> Vec<u8> {
    key(&[tenant.as_bytes(), DOC, &be(id)])
}
pub fn vec_key(tenant: &str, id: u64) -> Vec<u8> {
    key(&[tenant.as_bytes(), VEC, &be(id)])
}
pub fn post_key(tenant: &str, masked: bool, tok: &[u8; 16], id: u64) -> Vec<u8> {
    key(&[tenant.as_bytes(), if masked { MPOST } else { POST }, tok, &be(id)])
}
pub fn post_prefix(tenant: &str, masked: bool, tok: &[u8; 16]) -> Vec<u8> {
    key(&[tenant.as_bytes(), if masked { MPOST } else { POST }, tok])
}
pub fn mention_key(tenant: &str, eid: &str, id: u64) -> Vec<u8> {
    key(&[tenant.as_bytes(), MENTION, eid.as_bytes(), &be(id)])
}
pub fn mention_prefix(tenant: &str, eid: &str) -> Vec<u8> {
    key(&[tenant.as_bytes(), MENTION, eid.as_bytes()])
}
pub fn active_key(tenant: &str, eid: &str, attr: &str, id: u64) -> Vec<u8> {
    key(&[tenant.as_bytes(), ACTIVE, eid.as_bytes(), attr.as_bytes(), &be(id)])
}
pub fn active_prefix(tenant: &str, eid: &str, attr: &str) -> Vec<u8> {
    key(&[tenant.as_bytes(), ACTIVE, eid.as_bytes(), attr.as_bytes()])
}
pub fn thread_key(tenant: &str, thread: &str, at_ms: u64, id: u64) -> Vec<u8> {
    key(&[tenant.as_bytes(), THREAD, thread.as_bytes(), &be(u64::MAX - at_ms), &be(id)])
}
pub fn thread_prefix(tenant: &str, thread: &str) -> Vec<u8> {
    key(&[tenant.as_bytes(), THREAD, thread.as_bytes()])
}
pub fn day_bytes(day: i64) -> [u8; 4] {
    ((day + (1i64 << 31)).clamp(0, u32::MAX as i64) as u32).to_be_bytes()
}
pub fn day_key(tenant: &str, day: i64, id: u64) -> Vec<u8> {
    key(&[tenant.as_bytes(), DAY, &day_bytes(day), &be(id)])
}
pub fn day_prefix(tenant: &str, day: i64) -> Vec<u8> {
    key(&[tenant.as_bytes(), DAY, &day_bytes(day)])
}
pub fn stats_key(tenant: &str, ts: u64) -> Vec<u8> {
    key(&[tenant.as_bytes(), STATS, &be(ts)])
}
pub fn family_prefix(tenant: &str, fam: &[u8]) -> Vec<u8> {
    key(&[tenant.as_bytes(), fam])
}

/// The last component of a key as an id (8 bytes big-endian).
pub fn last_id(k: &[u8]) -> Option<u64> {
    let p = crate::key::parts(k);
    p.last().and_then(|x| <[u8; 8]>::try_from(x.as_slice()).ok()).map(u64::from_be_bytes)
}

// ---- byte encoding --------------------------------------------------------------

pub struct W(pub Vec<u8>);

impl W {
    pub fn u8(&mut self, x: u8) {
        self.0.push(x);
    }
    pub fn u32(&mut self, x: u32) {
        self.0.extend_from_slice(&x.to_le_bytes());
    }
    pub fn u64(&mut self, x: u64) {
        self.0.extend_from_slice(&x.to_le_bytes());
    }
    pub fn f32(&mut self, x: f32) {
        self.0.extend_from_slice(&x.to_le_bytes());
    }
    pub fn var(&mut self, mut x: u64) {
        while x >= 0x80 {
            self.0.push((x as u8) | 0x80);
            x >>= 7;
        }
        self.0.push(x as u8);
    }
    pub fn svar(&mut self, x: i64) {
        self.var(((x << 1) ^ (x >> 63)) as u64);
    }
    pub fn lp(&mut self, b: &[u8]) {
        self.var(b.len() as u64);
        self.0.extend_from_slice(b);
    }
    pub fn opt(&mut self, x: Option<u64>) {
        match x {
            None => self.u8(0),
            Some(v) => {
                self.u8(1);
                self.u64(v);
            }
        }
    }
}

pub struct R<'a> {
    b: &'a [u8],
    i: usize,
}

pub type Res<T> = std::result::Result<T, String>;

impl<'a> R<'a> {
    pub fn new(b: &'a [u8]) -> R<'a> {
        R { b, i: 0 }
    }
    fn take(&mut self, n: usize) -> Res<&'a [u8]> {
        if self.i + n > self.b.len() {
            return Err("index entry: truncated".into());
        }
        let s = &self.b[self.i..self.i + n];
        self.i += n;
        Ok(s)
    }
    pub fn u8(&mut self) -> Res<u8> {
        Ok(self.take(1)?[0])
    }
    pub fn u32(&mut self) -> Res<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    pub fn u64(&mut self) -> Res<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    pub fn f32(&mut self) -> Res<f32> {
        Ok(f32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    pub fn var(&mut self) -> Res<u64> {
        let mut x = 0u64;
        for s in (0..64).step_by(7) {
            let b = self.u8()?;
            x |= ((b & 0x7F) as u64) << s;
            if b & 0x80 == 0 {
                return Ok(x);
            }
        }
        Err("index entry: varint too long".into())
    }
    pub fn svar(&mut self) -> Res<i64> {
        let z = self.var()?;
        Ok(((z >> 1) as i64) ^ -((z & 1) as i64))
    }
    pub fn lp(&mut self) -> Res<&'a [u8]> {
        let n = self.var()? as usize;
        self.take(n)
    }
    pub fn str(&mut self) -> Res<String> {
        String::from_utf8(self.lp()?.to_vec()).map_err(|e| format!("index entry: {e}"))
    }
    pub fn opt(&mut self) -> Res<Option<u64>> {
        Ok(match self.u8()? {
            0 => None,
            _ => Some(self.u64()?),
        })
    }
    pub fn done(&self) -> bool {
        self.i == self.b.len()
    }
}

// ---- document entry -------------------------------------------------------------

/// Visibility as stored: 0 private, 1 team (with its name), 2 tenant.
#[derive(Debug, Clone, PartialEq)]
pub struct DocEntry {
    pub episode: bool,
    pub record_key: Vec<u8>,
    pub author: String,
    pub visibility: (u8, String),
    pub thread: String,
    pub at_ms: u64,
    pub recorded_ts: u64,
    pub superseded_ts: Option<u64>,
    pub valid_from: u64,
    pub valid_to: Option<u64>,
    /// 0 active, 1 superseded, 2 disputed, 3 retracted (with the reason).
    pub status: (u8, String),
    pub trust: f32,
    pub conf: f32,
    pub attr: String,
    pub cold: bool,
    pub risk: f32,
    pub entities: Vec<String>,
    pub mentions: Vec<String>,
    pub dl: u32,
    pub tokens: Vec<[u8; 16]>,
    pub mdl: u32,
    pub mtokens: Vec<[u8; 16]>,
}

impl DocEntry {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = W(Vec::with_capacity(160 + 16 * (self.tokens.len() + self.mtokens.len())));
        w.u8(1);
        w.u8(self.episode as u8);
        w.lp(&self.record_key);
        w.lp(self.author.as_bytes());
        w.u8(self.visibility.0);
        w.lp(self.visibility.1.as_bytes());
        w.lp(self.thread.as_bytes());
        w.u64(self.at_ms);
        w.u64(self.recorded_ts);
        w.opt(self.superseded_ts);
        w.u64(self.valid_from);
        w.opt(self.valid_to);
        w.u8(self.status.0);
        w.lp(self.status.1.as_bytes());
        w.f32(self.trust);
        w.f32(self.conf);
        w.lp(self.attr.as_bytes());
        w.u8(self.cold as u8);
        w.f32(self.risk);
        for l in [&self.entities, &self.mentions] {
            w.var(l.len() as u64);
            for e in l {
                w.lp(e.as_bytes());
            }
        }
        for (dl, toks) in [(self.dl, &self.tokens), (self.mdl, &self.mtokens)] {
            w.var(dl as u64);
            w.var(toks.len() as u64);
            for t in toks {
                w.0.extend_from_slice(t);
            }
        }
        w.0
    }

    pub fn decode(b: &[u8]) -> Res<DocEntry> {
        let mut r = R::new(b);
        if r.u8()? != 1 {
            return Err("document entry: unknown version".into());
        }
        let episode = r.u8()? == 1;
        let record_key = r.lp()?.to_vec();
        let author = r.str()?;
        let visibility = (r.u8()?, r.str()?);
        let thread = r.str()?;
        let at_ms = r.u64()?;
        let recorded_ts = r.u64()?;
        let superseded_ts = r.opt()?;
        let valid_from = r.u64()?;
        let valid_to = r.opt()?;
        let status = (r.u8()?, r.str()?);
        let trust = r.f32()?;
        let conf = r.f32()?;
        let attr = r.str()?;
        let cold = r.u8()? == 1;
        let risk = r.f32()?;
        let mut lists = [vec![], vec![]];
        for l in lists.iter_mut() {
            let n = r.var()?;
            for _ in 0..n {
                l.push(r.str()?);
            }
        }
        let [entities, mentions] = lists;
        let mut toks = [(0u32, vec![]), (0u32, vec![])];
        for t in toks.iter_mut() {
            t.0 = r.var()? as u32;
            let n = r.var()?;
            for _ in 0..n {
                t.1.push(<[u8; 16]>::try_from(r.take(16)?).unwrap());
            }
        }
        let [(dl, tokens), (mdl, mtokens)] = toks;
        if !r.done() {
            return Err("document entry: trailing bytes".into());
        }
        Ok(DocEntry {
            episode,
            record_key,
            author,
            visibility,
            thread,
            at_ms,
            recorded_ts,
            superseded_ts,
            valid_from,
            valid_to,
            status,
            trust,
            conf,
            attr,
            cold,
            risk,
            entities,
            mentions,
            dl,
            tokens,
            mdl,
            mtokens,
        })
    }
}

// ---- vector entry ---------------------------------------------------------------

/// A vector with its 8-bit copy (`q`, `scale`) and `qnorm = scale·|q|`.
#[derive(Debug, Clone, PartialEq)]
pub struct Coded {
    pub x: Vec<f32>,
    pub q: Vec<i8>,
    pub scale: f32,
    pub qnorm: f32,
}

impl Coded {
    pub fn of(x: Vec<f32>) -> Coded {
        let (q, scale) = crate::text::quantize(&x);
        let qnorm = scale * q.iter().map(|&b| (b as f32) * (b as f32)).sum::<f32>().sqrt();
        Coded { x, q, scale, qnorm }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct VecEntry {
    pub model: String,
    pub plain: Coded,
    pub masked: Option<Coded>,
}

impl VecEntry {
    pub fn encode(&self) -> Vec<u8> {
        let d = self.plain.x.len();
        let mut w = W(Vec::with_capacity(16 + self.model.len() + 2 * 4 * d));
        w.u8(1);
        w.lp(self.model.as_bytes());
        w.u32(d as u32);
        // The vector only: its 8-bit copy is derived by the reader.
        let put = |w: &mut W, c: &Coded| {
            for &v in &c.x {
                w.f32(v);
            }
        };
        put(&mut w, &self.plain);
        match &self.masked {
            Some(m) => {
                w.u8(1);
                put(&mut w, m);
            }
            None => w.u8(0),
        }
        w.0
    }

    pub fn decode(b: &[u8]) -> Res<VecEntry> {
        let mut r = R::new(b);
        if r.u8()? != 1 {
            return Err("vector entry: unknown version".into());
        }
        let model = r.str()?;
        let d = r.u32()? as usize;
        let get = |r: &mut R| -> Res<Coded> {
            // Four bytes a component: not more than the bytes that are there.
            let mut x = Vec::with_capacity(d.min(b.len() / 4));
            for _ in 0..d {
                x.push(r.f32()?);
            }
            Ok(Coded::of(x))
        };
        let plain = get(&mut r)?;
        let masked = if r.u8()? == 1 { Some(get(&mut r)?) } else { None };
        if !r.done() {
            return Err("vector entry: trailing bytes".into());
        }
        Ok(VecEntry { model, plain, masked })
    }
}

/// A sealed value as bytes: `n:varint (lp(kek id) lp(wrapped share))*n lp(body)`.
pub fn sealed_bytes(s: &Sealed) -> Vec<u8> {
    let mut w = W(Vec::with_capacity(s.body.len() + 64 * s.wraps.len() + 8));
    w.var(s.wraps.len() as u64);
    for (id, wr) in &s.wraps {
        w.lp(id.as_bytes());
        w.lp(wr);
    }
    w.lp(&s.body);
    w.0
}

pub fn sealed_of(b: &[u8]) -> Res<Sealed> {
    let mut r = R::new(b);
    let n = r.var()?;
    let mut wraps = vec![];
    for _ in 0..n {
        wraps.push((r.str()?, r.lp()?.to_vec()));
    }
    let body = r.lp()?.to_vec();
    Ok(Sealed { wraps, body })
}

// ---- statistics delta -----------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Stats {
    pub docs: i64,
    pub len: i64,
    pub mdocs: i64,
    pub mlen: i64,
    pub max_id: u64,
    pub max_time: u64,
}

impl Stats {
    pub fn add(&mut self, o: &Stats) {
        self.docs += o.docs;
        self.len += o.len;
        self.mdocs += o.mdocs;
        self.mlen += o.mlen;
        self.max_id = self.max_id.max(o.max_id);
        self.max_time = self.max_time.max(o.max_time);
    }
    pub fn is_empty(&self) -> bool {
        *self == Stats::default()
    }
    pub fn encode(&self) -> Vec<u8> {
        let mut w = W(vec![1]);
        w.svar(self.docs);
        w.svar(self.len);
        w.svar(self.mdocs);
        w.svar(self.mlen);
        w.u64(self.max_id);
        w.u64(self.max_time);
        w.0
    }
    pub fn decode(b: &[u8]) -> Res<Stats> {
        let mut r = R::new(b);
        if r.u8()? != 1 {
            return Err("statistics delta: unknown version".into());
        }
        let s = Stats { docs: r.svar()?, len: r.svar()?, mdocs: r.svar()?, mlen: r.svar()?, max_id: r.u64()?, max_time: r.u64()? };
        if !r.done() {
            return Err("statistics delta: trailing bytes".into());
        }
        Ok(s)
    }
}

// ---- format marker --------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Marker {
    pub format: u16,
    pub complete: bool,
    pub model: String,
    pub dims: u32,
    pub masker: String,
    pub analyzer: String,
    pub cursor: Vec<u8>,
}

impl Marker {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = W(b"OLVQ".to_vec());
        w.0.extend_from_slice(&self.format.to_le_bytes());
        w.u8(self.complete as u8);
        w.lp(self.model.as_bytes());
        w.u32(self.dims);
        w.lp(self.masker.as_bytes());
        w.lp(self.analyzer.as_bytes());
        w.lp(&self.cursor);
        w.0
    }
    pub fn decode(b: &[u8]) -> Res<Marker> {
        if !b.starts_with(b"OLVQ") {
            return Err("index marker: bad magic".into());
        }
        let mut r = R::new(&b[4..]);
        let format = u16::from_le_bytes([r.u8()?, r.u8()?]);
        Ok(Marker { format, complete: r.u8()? == 1, model: r.str()?, dims: r.u32()?, masker: r.str()?, analyzer: r.str()?, cursor: r.lp()?.to_vec() })
    }
}

/// Append a component to a prefix key (the next level of a prefix).
pub fn with(prefix: &[u8], part: &[u8]) -> Vec<u8> {
    let mut k = prefix.to_vec();
    push(&mut k, part);
    k
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_round_trip() {
        let d = DocEntry {
            episode: true,
            record_key: key(&[b"t", b"T", b"p\0q"]),
            author: "ann".into(),
            visibility: (1, "ops".into()),
            thread: "th".into(),
            at_ms: 5,
            recorded_ts: 6,
            superseded_ts: Some(7),
            valid_from: 5,
            valid_to: None,
            status: (3, "wrong".into()),
            trust: 0.5,
            conf: 1.0,
            attr: String::new(),
            cold: true,
            risk: 0.25,
            entities: vec!["e1".into(), "e2".into()],
            mentions: vec!["e3".into()],
            dl: 12,
            tokens: vec![[1; 16], [2; 16]],
            mdl: 0,
            mtokens: vec![],
        };
        assert_eq!(DocEntry::decode(&d.encode()).unwrap(), d);
        let v = VecEntry { model: "m".into(), plain: Coded::of(vec![0.6, -0.8, 0.0]), masked: Some(Coded::of(vec![0.0, 0.0, 0.0])) };
        assert_eq!(VecEntry::decode(&v.encode()).unwrap(), v);
        assert_eq!(v.plain.q, vec![95, -127, 0]);
        let s = Stats { docs: -3, len: 40, mdocs: 1, mlen: -2, max_id: 9, max_time: 10 };
        assert_eq!(Stats::decode(&s.encode()).unwrap(), s);
        let m = Marker { format: 1, complete: false, model: "h".into(), dims: 256, masker: "".into(), analyzer: ANALYZER.into(), cursor: vec![0, 1] };
        assert_eq!(Marker::decode(&m.encode()).unwrap(), m);
        for x in [0i64, 1, -1, i64::MAX, i64::MIN] {
            let mut w = W(vec![]);
            w.svar(x);
            assert_eq!(R::new(&w.0).svar().unwrap(), x);
        }
    }

    #[test]
    fn index_keys_are_told_from_record_keys() {
        assert!(is_index_key(&doc_key("t\0x", 1)));
        assert!(is_index_key(&post_key("t", false, &[0; 16], 1)));
        assert!(is_index_key(MARKER));
        assert!(!is_index_key(&key(&[b"t", b"T", b"p"])));
        assert!(!is_index_key(&key(&[b"t\0Q", b"C"])));
        assert!(!is_index_key(b"\xFF\xFFJ"));
    }

    #[test]
    fn days_and_threads_sort_as_the_spec_says() {
        assert!(day_key("t", -1, 0) < day_key("t", 0, 0) && day_key("t", 0, 9) < day_key("t", 1, 0));
        assert!(thread_key("t", "a", 10, 1) < thread_key("t", "a", 5, 1));
        assert_eq!(last_id(&thread_key("t", "a", 10, 77)), Some(77));
    }
}
