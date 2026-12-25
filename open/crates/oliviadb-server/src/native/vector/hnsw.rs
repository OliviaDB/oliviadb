// SPDX-License-Identifier: Apache-2.0
//! Malkov & Yashunin, “Efficient and robust approximate nearest neighbor search using
//! Hierarchical Navigable Small World graphs”, IEEE TPAMI 42(4), 2020, algorithms 1–5.
//! <https://doi.org/10.1109/TPAMI.2018.2889473>

use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::convert::Infallible;
use std::sync::Arc;

pub(super) const SMALL: usize = 1024;
pub(super) const MAX_EF: usize = 4096;
/// The widest default breadth an operator can configure (a request may ask for `MAX_EF`).
const MAX_ADAPTIVE_EF: usize = 16_384;
/// Doublings of the breadth over which the best results must not change before an adaptive search stops (three: two is fooled by a traversal that stays in one cluster).
const STEADY: usize = 3;

/// How wide a query searches the base layer.
#[derive(Clone, Copy)]
pub(super) enum Breadth {
    Fixed(usize),
    Adaptive { min: usize, max: usize },
}

#[derive(Clone, Copy)]
pub(super) struct Params {
    pub m: usize,
    pub construction: usize,
    pub search: usize,
    pub fallback: usize,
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
        let search = setting("OLIVIADB_VECTOR_EF_SEARCH", 8192, 1..=MAX_ADAPTIVE_EF)?;
        let fallback = setting("OLIVIADB_VECTOR_FALLBACK_ROWS", 250_000, 0..=1_000_000)?;
        Ok(Self { m, construction, search, fallback })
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

/// The state of one best-first traversal of a layer, so a traversal can be resumed with a
/// larger breadth without visiting again what it has already scored (Algorithm 2 with a
/// growing `ef`). `spill` keeps the visited vertices that did not fit the beam: a larger
/// beam starts from them.
#[derive(Default)]
struct Beam {
    open: BinaryHeap<Scored>,
    best: BinaryHeap<Reverse<Scored>>,
    spill: BinaryHeap<Scored>,
    dead: Vec<u32>,
}

impl Beam {
    fn visit<E>(&mut self, g: &Graph, query: Metric<'_>, id: u32, ef: usize, seen: &mut Visited, charge: &mut impl FnMut() -> Result<(), E>) -> Result<(), E> {
        if !seen.insert(id) {
            return Ok(());
        }
        charge()?;
        if let Some(v) = g.metric(id) {
            let s = Scored(query.score(v), id);
            if self.best.len() < ef || s > self.best.peek().unwrap().0 {
                self.open.push(s);
                if self.best.len() == ef
                    && let Some(Reverse(out)) = self.best.pop()
                {
                    self.spill.push(out);
                }
                self.best.push(Reverse(s));
            } else {
                self.spill.push(s);
            }
        } else {
            self.dead.push(id);
        }
        Ok(())
    }

    /// Run to the end of the traversal for breadth `ef`; call again with a larger `ef` to resume.
    fn expand<E>(
        &mut self,
        g: &Graph,
        query: Metric<'_>,
        layer: usize,
        ef: usize,
        seen: &mut Visited,
        charge: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<(), E> {
        // A larger beam takes the best of what the smaller one set aside.
        while self.best.len() < ef {
            let Some(s) = self.spill.pop() else { break };
            self.open.push(s);
            self.best.push(Reverse(s));
        }
        loop {
            let id = if let Some(id) = self.dead.pop() {
                id
            } else if let Some(candidate) = self.open.pop() {
                if self.best.len() == ef && candidate < self.best.peek().unwrap().0 {
                    self.open.push(candidate);
                    break;
                }
                candidate.1
            } else {
                break;
            };
            for &Scored(_, next) in &g.nodes[id as usize].links[layer] {
                self.visit(g, query, next, ef, seen, charge)?;
            }
        }
        Ok(())
    }

    fn sorted(self) -> Vec<Scored> {
        self.best.into_sorted_vec().into_iter().map(|Reverse(s)| s).collect()
    }

    fn top(&self, k: usize) -> Vec<u32> {
        let mut all: Vec<_> = self.best.iter().map(|Reverse(s)| *s).collect();
        all.sort_unstable_by(|a, b| b.cmp(a));
        all.truncate(k);
        all.into_iter().map(|s| s.1).collect()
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

    pub fn search<E>(
        &self,
        query: &[f32],
        breadth: Breadth,
        take: usize,
        filtered: bool,
        mut charge: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<Vec<Candidate>>, E> {
        let Some(entry) = self.entry else { return Ok(None) };
        let signs = Signs::new(query);
        let query = signs.as_ref().map_or(Metric::Float(query), Metric::Packed);
        let mut visited = Visited::default();
        let layer = self.nodes[entry as usize].links.len() - 1;
        let entry = self.descend(query, entry, layer, 0, &mut visited, &mut charge)?;
        let (mut ef, max) = match breadth {
            Breadth::Fixed(n) => (n, n),
            Breadth::Adaptive { min, max } => (min.max(take).min(max), max),
        };
        let mut beam = Beam::default();
        visited.clear(self.nodes.len());
        beam.visit(self, query, entry, ef, &mut visited, &mut charge)?;
        let (mut prior, mut steady) = (vec![], 0);
        loop {
            beam.expand(self, query, 0, ef, &mut visited, &mut charge)?;
            if ef >= max {
                break;
            }
            // Adaptive breadth: widen until the best `take` have not changed for two
            // doublings. Each step resumes the traversal, so the cost is that of the last.
            let top = beam.top(take);
            steady = if top == prior { steady + 1 } else { 0 };
            if steady >= STEADY {
                break;
            }
            prior = top;
            ef = (ef * 2).min(max);
        }
        let shortlist = if filtered { ef } else { (4 * take).max(128).min(ef) };
        let found = beam.sorted();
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
        let mut beam = Beam::default();
        seen.clear(self.nodes.len());
        beam.visit(self, query, entry, ef, seen, charge)?;
        beam.expand(self, query, layer, ef, seen, charge)?;
        Ok(beam.sorted())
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
            // A routing-only vertex has no coordinates: it only fills spare slots.
            let Some(v) = self.metric(id) else {
                pruned.push(candidate);
                continue;
            };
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
                } else if edges.iter().min().is_some_and(|worst| edge > *worst) {
                    // Algorithm 4 again on the full list plus the new edge, as the paper does
                    // for a neighbor that overflows. Replacing the weakest edge instead builds
                    // 25 percent faster at 200 000 vectors but leaves clusters of near-identical
                    // links: the nearest results then keep changing as the breadth grows, which
                    // the adaptive search reads as "not yet found" (tests below).
                    let mut all = edges.clone();
                    all.push(edge);
                    all.sort_unstable_by(|a, b| b.cmp(a));
                    let kept = self.select(all, cap);
                    self.nodes[neighbor as usize].links[layer] = kept;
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

    // Unit vectors drawn around a few centres: the kind of structure text embeddings have.
    fn clustered(rows: usize, dims: usize, seed: u64) -> Vec<Vec<f32>> {
        let mut x = seed;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 11) as f32 / (1u64 << 53) as f32 - 0.5
        };
        let centres: Vec<Vec<f32>> = (0..24).map(|_| (0..dims).map(|_| next()).collect()).collect();
        (0..rows)
            .map(|i| {
                let mut v: Vec<f32> = centres[i % 24].iter().map(|c| c + 0.25 * next()).collect();
                let n = v.iter().map(|a| a * a).sum::<f32>().sqrt();
                v.iter_mut().for_each(|a| *a /= n);
                v
            })
            .collect()
    }

    fn build(vectors: &[Vec<f32>], m: usize) -> Graph {
        let mut g = Graph::new(Params { m, construction: 100, search: 4096, fallback: 0 });
        for (i, v) in vectors.iter().enumerate() {
            g.insert(Arc::from((i as u64).to_le_bytes().as_slice()), vec![Vector::new(0, [0; 32], v.clone().into_boxed_slice())]);
        }
        g
    }

    fn truth(vectors: &[Vec<f32>], q: &[f32], k: usize) -> Vec<f32> {
        let mut s: Vec<f32> = vectors.iter().map(|v| dot(q, v)).collect();
        s.sort_by(|a, b| b.total_cmp(a));
        s.truncate(k);
        s
    }

    fn run(g: &Graph, q: &[f32], mode: Breadth) -> (Vec<f32>, usize) {
        let mut visits = 0;
        let found = g
            .search(q, mode, 10, false, || {
                visits += 1;
                Ok::<(), Infallible>(())
            })
            .unwrap()
            .unwrap();
        let mut got: Vec<f32> = found.iter().map(|c| Metric::Float(q).score(c.vectors[0].metric())).collect();
        got.sort_by(|a, b| b.total_cmp(a));
        got.truncate(10);
        (got, visits)
    }

    #[test]
    fn adaptive_breadth_stops_early_where_the_data_is_easy_and_keeps_recall() {
        let vectors = clustered(12_000, 32, 7);
        let g = build(&vectors, 16);
        let queries = clustered(40, 32, 99);
        let (mut fixed, mut adaptive, mut hit, mut fixedhit) = (0, 0, 0, 0);
        for q in &queries {
            let t = truth(&vectors, q, 10);
            let (fg, fv) = run(&g, q, Breadth::Fixed(4096));
            fixed += fv;
            fixedhit += fg.iter().filter(|s| **s >= t[9] - 1e-6).count();
            let (got, visits) = run(&g, q, Breadth::Adaptive { min: 128, max: 4096 });
            adaptive += visits;
            hit += got.iter().filter(|s| **s >= t[9] - 1e-6).count();
        }
        assert!(hit + 8 >= fixedhit, "adaptive recall {hit}/400, fixed {fixedhit}/400, visits {adaptive} vs {fixed}");
        // The reference is a fixed search at the widest breadth, which is what every query cost
        // before the breadth adapted.
        assert!(adaptive * 3 < fixed * 2, "adaptive visited {adaptive}, fixed {fixed}");
    }

    #[test]
    fn a_resumed_traversal_is_as_good_as_a_fresh_one_at_the_same_breadth() {
        let vectors = clustered(8_000, 32, 3);
        let g = build(&vectors, 16);
        let (mut resumed, mut fresh) = (0, 0);
        for q in &clustered(40, 32, 5) {
            let t = truth(&vectors, q, 10);
            let score = |got: &[f32]| got.iter().filter(|s| **s >= t[9] - 1e-6).count();
            // Adaptive search that cannot stop early (min == max is fixed), so make it climb:
            // the same final breadth reached through 16 -> 32 -> 64 -> 128 -> 256.
            let mut beam = Beam::default();
            let mut seen = Visited::default();
            seen.clear(g.nodes.len());
            let query = Metric::Float(q);
            let entry = g.entry.unwrap();
            let layer = g.nodes[entry as usize].links.len() - 1;
            let mut free = || Ok::<(), Infallible>(());
            let entry = g.descend(query, entry, layer, 0, &mut seen, &mut free).unwrap();
            seen.clear(g.nodes.len());
            beam.visit(&g, query, entry, 16, &mut seen, &mut free).unwrap();
            for ef in [16, 32, 64, 128, 256] {
                beam.expand(&g, query, 0, ef, &mut seen, &mut free).unwrap();
            }
            let mut got: Vec<f32> = beam.sorted().iter().map(|Scored(s, _)| *s).collect();
            got.truncate(10);
            resumed += score(&got);
            fresh += score(&run(&g, q, Breadth::Fixed(256)).0);
        }
        assert!(resumed + 4 >= fresh, "resumed {resumed}, fresh {fresh}");
    }

    #[test]
    fn reciprocal_pruning_keeps_degree_caps_through_deletes_and_reinserts() {
        let vectors = clustered(3_000, 16, 11);
        let mut g = build(&vectors, 8);
        for i in (0..3_000u64).step_by(3) {
            g.delete(&i.to_le_bytes());
        }
        for (i, v) in clustered(1_500, 16, 12).into_iter().enumerate() {
            g.insert(Arc::from((10_000 + i as u64).to_le_bytes().as_slice()), vec![Vector::new(0, [0; 32], v.into_boxed_slice())]);
        }
        for node in &g.nodes {
            for (layer, links) in node.links.iter().enumerate() {
                assert!(links.len() <= 8 * if layer == 0 { 2 } else { 1 }, "degree {} at layer {layer}", links.len());
                let mut ids: Vec<_> = links.iter().map(|l| l.1).collect();
                ids.sort_unstable();
                ids.dedup();
                assert_eq!(ids.len(), links.len(), "duplicate link");
            }
        }
        let q = &clustered(1, 16, 13)[0];
        assert_eq!(run(&g, q, Breadth::Fixed(256)).0.len(), 10);
    }

    // Opt-in measurement of graph quality without the tree: recall@10 against a brute-force
    // scan of the same vectors, and search latency, per breadth.
    //   OLIVIADB_ANN_ROWS=200000 OLIVIADB_ANN_DATA=sign|gauss|clusters \
    //   cargo test --release -p oliviadb-server --lib ann_quality -- --ignored --nocapture
    #[test]
    #[ignore = "measurement"]
    fn ann_quality() {
        let var = |n: &str, d: usize| std::env::var(n).ok().and_then(|s| s.parse().ok()).unwrap_or(d);
        let rows = var("OLIVIADB_ANN_ROWS", 200_000);
        let dims = var("OLIVIADB_ANN_DIMS", 256);
        let data = std::env::var("OLIVIADB_ANN_DATA").unwrap_or_else(|_| "sign".into());
        let mut x = 88172645463325252u64;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let gauss = |next: &mut dyn FnMut() -> u64| {
            let u = |n: u64| ((n >> 11) + 1) as f64 / (1u64 << 53) as f64;
            ((-2.0 * u(next()).ln()).sqrt() * (std::f64::consts::TAU * u(next())).cos()) as f32
        };
        let centers: Vec<Vec<f32>> = (0..64).map(|_| (0..dims).map(|_| gauss(&mut next)).collect()).collect();
        let make = |next: &mut dyn FnMut() -> u64| -> Vec<f32> {
            let mut v: Vec<f32> = match data.as_str() {
                "sign" => (0..dims).map(|_| if next() & 1 == 0 { 1.0 } else { -1.0 }).collect(),
                "gauss" => (0..dims).map(|_| gauss(next)).collect(),
                _ => {
                    let c = &centers[(next() % 64) as usize];
                    c.iter().map(|m| m + 0.6 * gauss(next)).collect()
                }
            };
            let n = v.iter().map(|a| a * a).sum::<f32>().sqrt();
            v.iter_mut().for_each(|a| *a /= n);
            v
        };
        let mut g = Graph::new(Params::from_env().unwrap());
        let all: Vec<Vec<f32>> = (0..rows).map(|_| make(&mut next)).collect();
        let t = std::time::Instant::now();
        for (i, v) in all.iter().enumerate() {
            g.insert(Arc::from(i.to_le_bytes().as_slice()), vec![Vector::new(0, [0; 32], v.clone().into_boxed_slice())]);
        }
        eprintln!("{data} {rows}x{dims}: M={} efc={} built in {:.1}s", g.p.m, g.p.construction, t.elapsed().as_secs_f64());
        let queries: Vec<Vec<f32>> = (0..60).map(|_| make(&mut next)).collect();
        let truth: Vec<(Vec<usize>, f32)> = queries
            .iter()
            .map(|q| {
                let mut s: Vec<(f32, usize)> = all.iter().enumerate().map(|(i, v)| (dot(q, v), i)).collect();
                s.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
                (s[..10].iter().map(|x| x.1).collect(), s[9].0)
            })
            .collect();
        let max = var("OLIVIADB_ANN_MAX", 4096);
        let modes = [Breadth::Fixed(256), Breadth::Fixed(1024), Breadth::Fixed(4096), Breadth::Fixed(8192), Breadth::Adaptive { min: 128, max }];
        for mode in modes {
            let (mut strict, mut tie, mut times, mut visits) = (0, 0, vec![], 0usize);
            for (q, (ids, boundary)) in queries.iter().zip(&truth) {
                let start = std::time::Instant::now();
                let mut n = 0;
                let found = g
                    .search(q, mode, 10, true, || {
                        n += 1;
                        Ok::<(), Infallible>(())
                    })
                    .unwrap()
                    .unwrap_or_default();
                times.push(start.elapsed());
                visits += n;
                let mut got: Vec<(f32, usize)> =
                    found.iter().map(|c| (Metric::Float(q).score(c.vectors[0].metric()), usize::from_le_bytes(c.key[..8].try_into().unwrap()))).collect();
                got.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
                got.truncate(10);
                strict += got.iter().filter(|(_, i)| ids.contains(i)).count();
                tie += got.iter().filter(|(s, _)| *s >= boundary - 1e-6).count();
            }
            times.sort();
            let label = match mode {
                Breadth::Fixed(n) => format!("ef {n}"),
                Breadth::Adaptive { max, .. } => format!("adaptive max {max}"),
            };
            let d = (10 * queries.len()) as f64;
            eprintln!(
                "{label}: recall@10 strict {:.4} tie-aware {:.4} visits {} p50 {:.2} ms p95 {:.2} ms",
                strict as f64 / d,
                tie as f64 / d,
                visits / queries.len(),
                times[30].as_secs_f64() * 1e3,
                times[56].as_secs_f64() * 1e3
            );
        }
    }
}
