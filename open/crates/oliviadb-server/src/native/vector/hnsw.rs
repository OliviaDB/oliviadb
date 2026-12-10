// SPDX-License-Identifier: Apache-2.0
//! Malkov & Yashunin, “Efficient and robust approximate nearest neighbor search using
//! Hierarchical Navigable Small World graphs”, IEEE TPAMI 42(4), 2020, algorithms 1–5.
//! https://doi.org/10.1109/TPAMI.2018.2889473

use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::convert::Infallible;
use std::sync::Arc;

pub(super) const SMALL: usize = 1024;
pub(super) const MAX_EF: usize = 4096;

#[derive(Clone, Copy)]
pub(super) struct Params {
    pub m: usize,
    pub construction: usize,
    pub search: usize,
}

fn setting(name: &str, default: usize, range: std::ops::RangeInclusive<usize>) -> Result<usize, String> {
    match std::env::var(name) {
        Ok(raw) => raw.parse().ok().filter(|n| range.contains(n)).ok_or_else(|| format!("{name} must be {}..={}", range.start(), range.end())),
        Err(std::env::VarError::NotPresent) => Ok(default),
        Err(e) => Err(format!("{name}: {e}")),
    }
}

pub(super) fn cache_bytes() -> Result<usize, String> {
    setting("OLIVIADB_VECTOR_CACHE_MIB", 3072, 0..=32768)?.checked_mul(1 << 20).ok_or_else(|| "OLIVIADB_VECTOR_CACHE_MIB overflows address space".into())
}

impl Params {
    pub fn from_env() -> Result<Self, String> {
        let m = setting("OLIVIADB_VECTOR_M", 32, 4..=64)?;
        let construction = setting("OLIVIADB_VECTOR_EF_CONSTRUCTION", 128, m..=1024)?;
        let search = setting("OLIVIADB_VECTOR_EF_SEARCH", 4096, 1..=MAX_EF)?;
        Ok(Self { m, construction, search })
    }
}

// Some embedders emit sign vectors (all components of equal nonzero magnitude).
// Pack these losslessly for cosine traversal; ordinary embeddings keep the
// floating-point fast path. Candidate distances still use the original floats.
enum Words {
    Inline([u64; 4]),
    Heap(Box<[u64]>),
}

struct Signs {
    words: Words,
    dims: usize,
    mag: f32,
}

impl Signs {
    fn new(coords: &[f32]) -> Option<Self> {
        let mag = coords.first()?.abs();
        if mag == 0.0 || coords.iter().any(|v| v.abs() != mag) {
            return None;
        }
        let words = coords.chunks(64).map(|w| w.iter().enumerate().fold(0, |mask, (i, v)| mask | (u64::from(v.is_sign_negative()) << i)));
        let words = if coords.len() <= 256 {
            let mut inline = [0; 4];
            for (dst, bits) in inline.iter_mut().zip(words) {
                *dst = bits;
            }
            Words::Inline(inline)
        } else {
            Words::Heap(words.collect())
        };
        Some(Self { words, dims: coords.len(), mag })
    }

    fn component(&self, words: &[u64], i: usize) -> f32 {
        if words[i / 64] & (1 << (i % 64)) == 0 { self.mag } else { -self.mag }
    }

    fn words(&self) -> &[u64] {
        match &self.words {
            Words::Inline(w) => w,
            Words::Heap(w) => w,
        }
    }
}

#[derive(Clone, Copy)]
enum Metric<'a> {
    Float(&'a [f32]),
    Packed(&'a Signs),
}

impl Metric<'_> {
    #[inline]
    fn score(self, other: Self) -> f32 {
        match (self, other) {
            (Self::Packed(a), Self::Packed(b)) => {
                let differ: u32 = a.words().iter().zip(b.words()).map(|(x, y)| (x ^ y).count_ones()).sum();
                (a.dims as i32 - 2 * differ as i32) as f32 * (a.mag * b.mag)
            }
            (Self::Float(a), Self::Float(b)) => dot(a, b),
            (Self::Float(a), Self::Packed(b)) | (Self::Packed(b), Self::Float(a)) => {
                let words = b.words();
                a.iter().enumerate().map(|(i, v)| v * b.component(words, i)).sum()
            }
        }
    }
}

enum Coordinates {
    Float(Box<[f32]>),
    Packed(Signs),
}

pub(super) struct Vector {
    slot: u8,
    hash: [u8; 32],
    coords: Coordinates,
}

impl Vector {
    pub fn new(slot: u8, hash: [u8; 32], coords: Box<[f32]>) -> Self {
        let coords = Signs::new(&coords).map_or_else(|| Coordinates::Float(coords), Coordinates::Packed);
        Self { slot, hash, coords }
    }
    fn metric(&self) -> Metric<'_> {
        match &self.coords {
            Coordinates::Float(v) => Metric::Float(v),
            Coordinates::Packed(v) => Metric::Packed(v),
        }
    }

    fn write(&self, out: &mut Vec<u8>) {
        match self.metric() {
            Metric::Float(v) => out.extend(v.iter().flat_map(|x| x.to_le_bytes())),
            Metric::Packed(v) => {
                let words = v.words();
                out.extend((0..v.dims).flat_map(|i| v.component(words, i).to_le_bytes()));
            }
        }
    }
}

pub(super) struct Candidate {
    pub key: Arc<[u8]>,
    pub vectors: Vec<Arc<Vector>>,
}

impl Candidate {
    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = vec![0];
        for v in &self.vectors {
            bytes[0] |= 1 << v.slot;
            bytes.extend_from_slice(&v.hash);
            v.write(&mut bytes);
        }
        bytes
    }
}

struct Vertex {
    // A deleted vertex can still route through its old edges but has neither a label
    // nor coordinates. Rebuilds prune these routing-only vertices.
    data: Option<(Arc<[u8]>, Arc<Vector>)>,
    links: Vec<Vec<Scored>>,
}

#[derive(Clone, Copy)]
struct Scored(f32, u32);

impl Ord for Scored {
    fn cmp(&self, rhs: &Self) -> Ordering {
        self.0.total_cmp(&rhs.0).then_with(|| rhs.1.cmp(&self.1))
    }
}
impl PartialOrd for Scored {
    fn partial_cmp(&self, rhs: &Self) -> Option<Ordering> {
        Some(self.cmp(rhs))
    }
}
impl PartialEq for Scored {
    fn eq(&self, rhs: &Self) -> bool {
        self.cmp(rhs).is_eq()
    }
}
impl Eq for Scored {}

#[inline]
fn dot(a: &[f32], b: &[f32]) -> f32 {
    // Independent lanes let the compiler vectorize without relaxing FP semantics.
    let (a, ar) = a.as_chunks::<8>();
    let (b, br) = b.as_chunks::<8>();
    let mut s = [0.0; 8];
    for (a, b) in a.iter().zip(b) {
        for i in 0..8 {
            s[i] += a[i] * b[i];
        }
    }
    s.into_iter().sum::<f32>() + ar.iter().zip(br).map(|(x, y)| x * y).sum::<f32>()
}

#[derive(Default)]
struct Visited {
    bits: Vec<u64>,
    dirty: Vec<usize>,
}
impl Visited {
    fn clear(&mut self, n: usize) {
        self.bits.resize(n.div_ceil(64), 0);
        for i in self.dirty.drain(..) {
            self.bits[i] = 0;
        }
    }
    fn insert(&mut self, id: u32) -> bool {
        let i = id as usize / 64;
        let b = &mut self.bits[i];
        let mask = 1 << (id % 64);
        let new = *b & mask == 0;
        if *b == 0 {
            self.dirty.push(i);
        }
        *b |= mask;
        new
    }
}

pub(super) struct Graph {
    p: Params,
    pub accounted: usize,
    nodes: Vec<Vertex>,
    by_row: HashMap<Arc<[u8]>, Vec<u32>>,
    entry: Option<u32>,
    live: usize,
    rng: u64,
    visited: Visited,
}

impl Graph {
    pub fn new(p: Params) -> Self {
        Self { p, accounted: 0, nodes: vec![], by_row: HashMap::new(), entry: None, live: 0, rng: 47, visited: Visited::default() }
    }

    pub fn len(&self) -> usize {
        self.by_row.len()
    }

    pub fn garbage(&self) -> usize {
        self.nodes.len() - self.live
    }

    pub fn delete(&mut self, key: &[u8]) {
        if let Some(ids) = self.by_row.remove(key) {
            self.live -= ids.len();
            for id in ids {
                self.nodes[id as usize].data = None;
            }
            if self.live == 0 {
                *self = Self::new(self.p);
            }
        }
    }

    pub fn insert(&mut self, key: Arc<[u8]>, vectors: Vec<Vector>) {
        self.delete(&key);
        let ids = vectors.into_iter().map(|v| self.add(key.clone(), v)).collect::<Vec<_>>();
        if !ids.is_empty() {
            self.by_row.insert(key, ids);
        }
    }

    pub fn search<E>(&self, query: &[f32], ef: usize, shortlist: usize, mut charge: impl FnMut() -> Result<(), E>) -> Result<Option<Vec<Candidate>>, E> {
        let Some(entry) = self.entry else { return Ok(None) };
        let signs = Signs::new(query);
        let query = signs.as_ref().map_or(Metric::Float(query), Metric::Packed);
        let mut visited = Visited::default();
        let layer = self.nodes[entry as usize].links.len() - 1;
        let entry = self.descend(query, entry, layer, 0, &mut visited, &mut charge)?;
        let found = self.layer(query, entry, 0, ef, &mut visited, &mut charge)?;
        if found.first().zip(found.last()).is_none_or(|(a, b)| a.0 == b.0) {
            // A flat candidate score offers no localization evidence. This includes
            // duplicate-heavy corpora that can otherwise hide isolated outliers.
            return Ok(None);
        }
        let mut rows = HashSet::new();
        Ok(Some(
            found
                .into_iter()
                .filter_map(|Scored(_, id)| {
                    let key = &self.nodes[id as usize].data.as_ref().unwrap().0;
                    rows.insert(key).then(|| Candidate {
                        key: key.clone(),
                        vectors: self.by_row[key].iter().map(|&id| self.nodes[id as usize].data.as_ref().unwrap().1.clone()).collect(),
                    })
                })
                .take(shortlist)
                .collect(),
        ))
    }

    fn metric(&self, id: u32) -> Option<Metric<'_>> {
        self.nodes[id as usize].data.as_ref().map(|(_, v)| v.metric())
    }

    fn random_level(&mut self) -> usize {
        // Geometric tail P(level >= l) = M^(-l), as in Algorithm 1.
        self.rng = self.rng.wrapping_add(0x9e3779b97f4a7c15);
        let mut x = self.rng;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
        let u = (((x ^ (x >> 31)) >> 11) + 1) as f64 / (1u64 << 53) as f64;
        (-u.ln() / (self.p.m as f64).ln()) as usize
    }

    fn descend<E>(
        &self,
        query: Metric<'_>,
        mut entry: u32,
        top: usize,
        bottom: usize,
        visited: &mut Visited,
        charge: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<u32, E> {
        for layer in (bottom + 1..=top).rev() {
            if let Some(Scored(_, best)) = self.layer(query, entry, layer, 1, visited, charge)?.first() {
                entry = *best;
            }
        }
        Ok(entry)
    }

    fn layer<E>(
        &self,
        query: Metric<'_>,
        entry: u32,
        layer: usize,
        ef: usize,
        seen: &mut Visited,
        charge: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<Vec<Scored>, E> {
        let mut open = BinaryHeap::with_capacity(ef);
        let mut best = BinaryHeap::with_capacity(ef);
        let mut dead = Vec::new();
        seen.clear(self.nodes.len());
        let mut visit = |id, seen: &mut Visited, open: &mut BinaryHeap<Scored>, best: &mut BinaryHeap<Reverse<Scored>>, dead: &mut Vec<u32>| {
            if !seen.insert(id) {
                return Ok(());
            }
            charge()?;
            if let Some(v) = self.metric(id) {
                let s = Scored(query.score(v), id);
                if best.len() < ef || s > best.peek().unwrap().0 {
                    open.push(s);
                    if best.len() == ef {
                        best.pop();
                    }
                    best.push(Reverse(s));
                }
            } else {
                dead.push(id);
            }
            Ok(())
        };
        visit(entry, seen, &mut open, &mut best, &mut dead)?;
        loop {
            let id = if let Some(id) = dead.pop() {
                id
            } else if let Some(candidate) = open.pop() {
                if best.len() == ef && candidate < best.peek().unwrap().0 {
                    break;
                }
                candidate.1
            } else {
                break;
            };
            for &Scored(_, next) in &self.nodes[id as usize].links[layer] {
                visit(next, seen, &mut open, &mut best, &mut dead)?;
            }
        }
        Ok(best.into_sorted_vec().into_iter().map(|Reverse(s)| s).collect())
    }

    fn select(&self, candidates: Vec<Scored>, cap: usize) -> Vec<Scored> {
        // Algorithm 4: keep a neighbor if it is closer to the center than to any
        // retained neighbor. Then fill from pruned neighbors (keepPrunedConnections).
        if candidates.len() <= cap {
            return candidates;
        }
        let mut keep = Vec::with_capacity(cap);
        let mut pruned = Vec::new();
        for candidate @ Scored(s, id) in candidates {
            let v = self.metric(id).unwrap();
            if keep.iter().all(|Scored(_, other)| v.score(self.metric(*other).unwrap()) <= s) {
                keep.push(candidate);
                if keep.len() == cap {
                    return keep;
                }
            } else {
                pruned.push(candidate);
            }
        }
        keep.extend(pruned.into_iter().take(cap - keep.len()));
        keep
    }

    fn add(&mut self, key: Arc<[u8]>, vector: Vector) -> u32 {
        let level = self.random_level();
        let id = self.nodes.len() as u32;
        let mut links = vec![vec![]; level + 1];
        let mut visited = std::mem::take(&mut self.visited);
        let top = self.entry.map(|entry| self.nodes[entry as usize].links.len() - 1);
        if let (Some(entry), Some(top)) = (self.entry, top) {
            let mut free = || Ok::<(), Infallible>(());
            let mut entry = self.descend(vector.metric(), entry, top, level, &mut visited, &mut free).unwrap();
            for layer in (0..=top.min(level)).rev() {
                let found = self.layer(vector.metric(), entry, layer, self.p.construction, &mut visited, &mut free).unwrap();
                if let Some(best) = found.first() {
                    entry = best.1;
                }
                links[layer] = self.select(found, self.p.m);
            }
        }
        self.visited = visited;
        self.nodes.push(Vertex { data: Some((key, Arc::new(vector))), links });
        self.live += 1;
        if top.is_none_or(|top| level > top) {
            self.entry = Some(id);
        }
        for layer in 0..=level {
            let cap = self.p.m * if layer == 0 { 2 } else { 1 };
            for Scored(score, neighbor) in self.nodes[id as usize].links[layer].clone() {
                let edge = Scored(score, id);
                // Algorithm 3 for reciprocal pruning. Cache edge similarities so
                // this does not rescore a neighbor's full list on each insertion.
                let edges = &self.nodes[neighbor as usize].links[layer];
                if edges.len() < cap {
                    self.nodes[neighbor as usize].links[layer].push(edge);
                } else if let Some((i, prior)) = edges.iter().enumerate().min_by_key(|(_, s)| **s)
                    && edge > *prior
                {
                    self.nodes[neighbor as usize].links[layer][i] = edge;
                }
            }
        }
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_are_lossless_for_partial_words_and_mixed_metrics() {
        for dims in [2, 64, 65, 256, 257] {
            let a: Vec<_> = (0..dims).map(|i| if i % 3 == 0 { -0.5 } else { 0.5 }).collect();
            let b: Vec<_> = (0..dims).map(|i| if i % 5 == 0 { -0.25 } else { 0.25 }).collect();
            let sa = Signs::new(&a).unwrap();
            let sb = Signs::new(&b).unwrap();
            // The terms are dyadic rationals, so their small sum is exact in f32.
            let expected = a.iter().zip(&b).map(|(x, y)| x * y).sum::<f32>();
            assert_eq!(Metric::Packed(&sa).score(Metric::Packed(&sb)), expected);
            assert_eq!(Metric::Packed(&sa).score(Metric::Float(&b)), expected);
            assert_eq!(Metric::Float(&a).score(Metric::Packed(&sb)), expected);
            let v = Vector::new(0, [0; 32], a.clone().into_boxed_slice());
            let mut raw = vec![];
            v.write(&mut raw);
            assert_eq!(raw, a.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>());
        }
    }
}
