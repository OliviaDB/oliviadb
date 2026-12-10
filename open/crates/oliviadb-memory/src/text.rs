// SPDX-License-Identifier: Apache-2.0
//! Text utilities for recall: normalization, tokens, token counting, a BM25 index and
//! the embedder interface with a built-in lexical (feature-hashing) embedder.

use oliviadb_core::fxhash::FxHashMap;
use std::collections::HashMap;

/// Lower-case alphanumeric words (Unicode letters and digits), apostrophes dropped.
pub fn words(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    for c in s.chars() {
        if c.is_alphanumeric() {
            cur.extend(c.to_lowercase());
        } else if c == '\'' || c == '’' {
            continue;
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Normalized form of a name or value (alias keys, verification): words joined by a space.
pub fn normalize(s: &str) -> String {
    words(s).join(" ")
}

/// Words of `s` with their notation made canonical, so that a value stated in another form of
/// the same number or quantity matches: digit groups merged (`9 090`, `9,090` and `9090`), a
/// number and its unit split (`30s` is `30` `s`), an ISO 8601 duration prefix dropped (`PT30S`),
/// and the common units spelled one way (second(s), sec, s -> `s`; millisecond(s) -> `ms`;
/// minute(s), min -> `min`; hour(s), hr -> `h`; day(s) -> `d`). Dates and the unit `m` (minute
/// or metre) are not converted. Used only to verify a fact against its episode.
pub fn canonical_words(s: &str) -> Vec<String> {
    let mut parts: Vec<String> = vec![];
    for w in words(s) {
        let mut cur = String::new();
        let mut digit = false;
        for c in w.chars() {
            if !cur.is_empty() && c.is_ascii_digit() != digit {
                parts.push(std::mem::take(&mut cur));
            }
            digit = c.is_ascii_digit();
            cur.push(c);
        }
        parts.push(cur);
    }
    let mut out: Vec<String> = vec![];
    let mut grouped = false;
    for t in parts {
        let num = |x: &str| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit());
        if num(&t) && t.len() == 3 && out.last().is_some_and(|l| num(l) && (l.len() <= 3 || grouped)) {
            out.last_mut().unwrap().push_str(&t);
            grouped = true;
            continue;
        }
        grouped = false;
        out.push(t);
    }
    let mut res: Vec<String> = vec![];
    for (i, t) in out.iter().enumerate() {
        if (t == "pt" || t == "p") && out.get(i + 1).is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit())) {
            continue;
        }
        res.push(
            match t.as_str() {
                "s" | "sec" | "secs" | "second" | "seconds" => "s",
                "ms" | "millisecond" | "milliseconds" => "ms",
                "min" | "mins" | "minute" | "minutes" => "min",
                "h" | "hr" | "hrs" | "hour" | "hours" => "h",
                "d" | "day" | "days" => "d",
                x => x,
            }
            .to_string(),
        );
    }
    res
}

/// Whether `value` occurs in `text` as words, or as the same number or quantity in another
/// notation ([`canonical_words`]).
pub fn value_in_text(text: &str, value: &str) -> bool {
    if normalize(text).contains(&normalize(value)) {
        return true;
    }
    let v = canonical_words(value);
    !v.is_empty() && canonical_words(text).windows(v.len()).any(|w| w == v.as_slice())
}

/// The words of `text` closest to `value`: the window of about the value's length with the
/// most of the value's words, for a rejection to quote so the caller can retry with the
/// text's own wording. `None` when no word of the value occurs.
pub fn closest_span(text: &str, value: &str) -> Option<String> {
    let v: std::collections::HashSet<String> = canonical_words(value).into_iter().collect();
    let ws: Vec<&str> = text.split_whitespace().collect();
    if v.is_empty() || ws.is_empty() {
        return None;
    }
    let len = (value.split_whitespace().count() + 1).min(ws.len());
    let score = |w: &[&str]| canonical_words(&w.join(" ")).iter().filter(|t| v.contains(*t)).count();
    let (mut best, mut at) = (0, 0);
    for (i, w) in ws.windows(len).enumerate() {
        let s = score(w);
        if s > best {
            (best, at) = (s, i);
        }
    }
    (best > 0).then(|| ws[at..at + len].join(" ").chars().take(80).collect())
}

const STOP: &[&str] = &[
    "a", "an", "the", "and", "or", "of", "to", "in", "on", "at", "for", "with", "is", "are", "was", "were", "be", "been", "it", "that", "this", "as", "by",
    "from", "do", "did", "does", "what", "when", "where", "who", "how", "which", "i", "you", "he", "she", "they", "we", "my", "your", "his", "her", "their",
    "our", "me", "him", "them", "have", "has", "had", "not", "but", "so", "if", "about", "would", "could", "should", "will", "can", "there", "any", "all",
    "some",
];

/// Index terms: words without stop words, with a light suffix stripping.
pub fn terms(s: &str) -> Vec<String> {
    words(s).into_iter().filter(|w| !STOP.contains(&w.as_str())).map(|w| stem(&w)).collect()
}

fn stem(w: &str) -> String {
    for suf in ["ing", "ed", "es", "s"] {
        if w.len() > suf.len() + 2 && w.ends_with(suf) {
            return w[..w.len() - suf.len()].to_string();
        }
    }
    w.to_string()
}

/// Counts tokens the way a model's tokenizer would (approximately or exactly).
pub trait TokenCounter: Send + Sync {
    fn count(&self, s: &str) -> usize;
    fn name(&self) -> &str;
}

/// About four characters per token, the usual estimate for English BPE tokenizers.
pub struct ApproxTokens;

impl TokenCounter for ApproxTokens {
    fn count(&self, s: &str) -> usize {
        s.chars().count().div_ceil(4)
    }
    fn name(&self) -> &str {
        "approx-4cpt"
    }
}

/// Turns text into a vector (unit length).
pub trait Embedder: Send + Sync {
    fn embed(&self, s: &str) -> Vec<f32>;
    /// A search query (models trained with a query instruction add it here; default: as text).
    fn embed_query(&self, s: &str) -> Vec<f32> {
        self.embed(s)
    }
    /// Identifies the model and its version (stored with vectors).
    fn model_id(&self) -> &str;
    /// Whether the recall index stores this embedder's vectors (spec memory-index.md). An
    /// embedder whose vectors cost little to compute again from the text returns false: the
    /// index then keeps none, and a reader embeds the document's text when it needs one.
    fn stored(&self) -> bool {
        true
    }
    fn dims(&self) -> usize;
    /// [`Embedder::embed`] for an embedder that can fail (a model behind a network service):
    /// the agent memory calls only the `try_` forms, and turns an error into a retryable
    /// "unavailable" refusal of the request (nothing written). An embedder that can fail
    /// stores its vectors ([`Embedder::stored`] true): the memory never computes them again
    /// where it could not answer an error.
    fn try_embed(&self, s: &str) -> Result<Vec<f32>, String> {
        Ok(self.embed(s))
    }
    /// [`Embedder::embed_query`] that can fail.
    fn try_embed_query(&self, s: &str) -> Result<Vec<f32>, String> {
        Ok(self.embed_query(s))
    }
    /// The vectors of several texts in their order (one request to a service where it takes
    /// several texts).
    fn try_embed_batch(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, String> {
        texts.iter().map(|t| self.try_embed(t)).collect()
    }
}

/// Scores how well passages answer a query (a cross-encoder); higher is better.
pub trait Reranker: Send + Sync {
    fn score(&self, query: &str, passages: &[&str]) -> Vec<f32>;
    fn model_id(&self) -> &str;
    /// [`Reranker::score`] for a reranker that can fail (a service): one score per passage.
    fn try_score(&self, query: &str, passages: &[&str]) -> Result<Vec<f32>, String> {
        Ok(self.score(query, passages))
    }
}

/// Feature hashing of terms and character trigrams: lexical, deterministic, no model.
/// The default until a neural embedder is configured.
/// The model id of the built-in word-hashing embedder (no meaning search).
pub const HASH_EMBEDDER_ID: &str = "oliviadb-hash-v1";

pub struct HashEmbedder {
    pub dims: usize,
}

impl Embedder for HashEmbedder {
    fn embed(&self, s: &str) -> Vec<f32> {
        let mut v = vec![0f32; self.dims];
        let mut add = |f: &str, w: f32| {
            let h = fnv(f.as_bytes());
            let i = (h % self.dims as u64) as usize;
            v[i] += if (h >> 63) == 0 { w } else { -w };
        };
        for t in terms(s) {
            add(&t, 1.0);
            let padded: Vec<char> = format!(" {t} ").chars().collect();
            for g in padded.windows(3) {
                add(&g.iter().collect::<String>(), 0.3);
            }
        }
        unit(&mut v);
        v
    }
    fn model_id(&self) -> &str {
        HASH_EMBEDDER_ID
    }
    /// Feature hashing costs microseconds: its vectors are not stored.
    fn stored(&self) -> bool {
        false
    }
    fn dims(&self) -> usize {
        self.dims
    }
}

pub fn fnv(b: &[u8]) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for &x in b {
        h ^= x as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}

pub fn unit(v: &mut [f32]) {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 0.0 {
        for x in v.iter_mut() {
            *x /= n;
        }
    }
}

pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    // Eight running sums the compiler can keep in vector registers (one sum in order is a
    // chain of dependent additions); the brute-force vector search is this loop.
    let n = a.len().min(b.len());
    let ((ac, ar), (bc, br)) = (a[..n].as_chunks::<8>(), b[..n].as_chunks::<8>());
    let tail: f32 = ar.iter().zip(br).map(|(x, y)| x * y).sum();
    let mut acc = [0f32; 8];
    for (x, y) in ac.iter().zip(bc) {
        for i in 0..8 {
            acc[i] += x[i] * y[i];
        }
    }
    acc.iter().sum::<f32>() + tail
}

/// BM25 over documents identified by u64 ids (k1 = 1.2, b = 0.75).
#[derive(Default)]
pub struct Bm25 {
    /// Term to document to (term frequency, document length): the length beside each
    /// posting saves a lookup per posting when scoring.
    postings: FxHashMap<String, IdMap<(u32, u32)>>,
    lens: IdMap<u32>,
    /// Each document's distinct terms, so that removing (or replacing) one touches its own
    /// postings only (it used to sweep every term of the index: most of a REMEMBER's time
    /// in the benchmark's profile once the index held some thousand episodes).
    doc_terms: IdMap<Box<[String]>>,
    total: u64,
}

impl Bm25 {
    pub fn add(&mut self, id: u64, text: &str) {
        self.remove(id);
        let ts = terms(text);
        let dl = ts.len() as u32;
        self.lens.insert(id, dl);
        self.total += ts.len() as u64;
        let mut distinct: Vec<String> = Vec::new();
        for t in ts {
            let p = self.postings.entry(t.clone()).or_default();
            let n = p.entry(id).or_insert((0, dl));
            if n.0 == 0 {
                distinct.push(t);
            }
            n.0 += 1;
        }
        self.doc_terms.insert(id, distinct.into_boxed_slice());
    }

    pub fn remove(&mut self, id: u64) {
        if let Some(l) = self.lens.remove(&id) {
            self.total -= l as u64;
            for t in self.doc_terms.remove(&id).unwrap_or_default() {
                if let Some(p) = self.postings.get_mut(&t) {
                    p.remove(&id);
                    if p.is_empty() {
                        self.postings.remove(&t);
                    }
                }
            }
        }
    }

    /// The best `k` documents for `query` passing `keep`, by score.
    pub fn search(&self, query: &str, k: usize, keep: impl Fn(u64) -> bool) -> Vec<(u64, f32)> {
        let n = self.lens.len().max(1) as f32;
        let avg = (self.total as f32 / n).max(1.0);
        let mut acc: IdMap<f32> = IdMap::default();
        let mut seen = std::collections::HashSet::new();
        for t in terms(query) {
            if !seen.insert(t.clone()) {
                continue;
            }
            let Some(p) = self.postings.get(&t) else { continue };
            let idf = ((n - p.len() as f32 + 0.5) / (p.len() as f32 + 0.5) + 1.0).ln();
            for (&id, &(tf, dl)) in p {
                let (tf, dl) = (tf as f32, dl as f32);
                *acc.entry(id).or_default() += idf * tf * 2.2 / (tf + 1.2 * (0.25 + 0.75 * dl / avg));
            }
        }
        top_k(acc.into_iter().collect(), k, keep)
    }
}

/// The best `k` of `v` passing `keep`, by score (ties by id): the filter runs on the
/// best candidates first, so a cheap selection replaces a full sort.
pub fn top_k(mut v: Vec<(u64, f32)>, k: usize, keep: impl Fn(u64) -> bool) -> Vec<(u64, f32)> {
    let cmp = |a: &(u64, f32), b: &(u64, f32)| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0));
    let mut want = (k * 4).max(16);
    loop {
        if want < v.len() {
            v.select_nth_unstable_by(want, cmp);
        }
        let mut head: Vec<(u64, f32)> = v[..want.min(v.len())].to_vec();
        head.sort_by(cmp);
        let out: Vec<(u64, f32)> = head.into_iter().filter(|(id, _)| keep(*id)).take(k).collect();
        if out.len() == k || want >= v.len() {
            return out;
        }
        want *= 4;
    }
}

/// A hasher for document ids: ids are a time and a counter, alike in their low bits, so
/// the value is mixed (the SplitMix64 finaliser) before the table takes bits of it; one
/// multiply-xorshift round instead of SipHash's, for maps keyed by our own ids only.
#[derive(Default, Clone, Copy)]
pub struct IdHasher(u64);

impl std::hash::Hasher for IdHasher {
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ b as u64).wrapping_mul(0x100_0000_01b3);
        }
    }
    fn write_u64(&mut self, i: u64) {
        self.0 ^= i;
    }
    fn finish(&self) -> u64 {
        let mut z = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

pub type IdMap<V> = HashMap<u64, V, std::hash::BuildHasherDefault<IdHasher>>;

/// Exact nearest neighbours by cosine (dot product: the vectors are unit vectors, as the
/// embedders and `unit` make them).
///
/// The vectors of the index's dimension lie back to back in one array (they were a map of
/// separate vectors: a scan of 90 000 vectors of 384 dimensions took 46-56 ms, back to
/// back 5-6 ms), and beside them as 8-bit integers with a scale per vector: x̃ = s·x̂,
/// |x − x̃| ≤ s·√d/2. A search quantizes the query the same way (q̃ = t·q̂), scans the 8-bit
/// copies with integer dot products (another factor of two) for approximate scores
/// s·t·(q̂·x̂) = q̃·x̃, then computes exact scores, with the same `cosine` as an exact scan, in
/// order of the approximate ones, and stops when no remaining vector can reach the k-th
/// exact score: |q·x − q̃·x̃| ≤ |q|·|x − x̃| + |q − q̃|·|x̃| ≤ |q|·s·√d/2 + t·√d/2·|x̃|, plus a
/// margin for the floating-point sums. The result is therefore the exact one (the same ids,
/// scores and order as a full exact scan; tested against it), not an approximation.
/// Vectors of another length (agent state accepts vectors of any length) are kept apart
/// and scanned exactly.
#[derive(Default)]
pub struct VecIndex {
    /// Length of the vectors in the arrays (that of the first vector added).
    dim: usize,
    ids: Vec<u64>,
    floats: Vec<f32>,
    bytes: Vec<i8>,
    scales: Vec<f32>,
    /// |x̃| of each quantized vector.
    norms: Vec<f32>,
    pos: IdMap<usize>,
    /// Vectors whose length is not `dim`.
    odd: IdMap<Vec<f32>>,
}

/// Below this many vectors a search is a plain exact scan.
const QUANTIZED_FROM: usize = 512;

impl VecIndex {
    pub fn add(&mut self, id: u64, v: Vec<f32>) {
        self.remove(id);
        if self.ids.is_empty() && self.dim == 0 && !v.is_empty() {
            self.dim = v.len();
        }
        if v.len() != self.dim || v.is_empty() {
            self.odd.insert(id, v);
            return;
        }
        let (q, scale) = quantize(&v);
        self.norms.push(scale * q.iter().map(|&b| (b as f32) * (b as f32)).sum::<f32>().sqrt());
        self.bytes.extend_from_slice(&q);
        self.floats.extend_from_slice(&v);
        self.scales.push(scale);
        self.pos.insert(id, self.ids.len());
        self.ids.push(id);
    }

    pub fn remove(&mut self, id: u64) {
        if self.odd.remove(&id).is_some() {
            return;
        }
        let Some(i) = self.pos.remove(&id) else { return };
        let last = self.ids.len() - 1;
        let d = self.dim;
        if i != last {
            self.floats.copy_within(last * d..(last + 1) * d, i * d);
            self.bytes.copy_within(last * d..(last + 1) * d, i * d);
            self.scales[i] = self.scales[last];
            self.norms[i] = self.norms[last];
            self.ids[i] = self.ids[last];
            self.pos.insert(self.ids[i], i);
        }
        self.ids.pop();
        self.scales.pop();
        self.norms.pop();
        self.floats.truncate(last * d);
        self.bytes.truncate(last * d);
    }

    pub fn get(&self, id: u64) -> Option<&[f32]> {
        if let Some(&i) = self.pos.get(&id) {
            return Some(&self.floats[i * self.dim..(i + 1) * self.dim]);
        }
        self.odd.get(&id).map(|v| v.as_slice())
    }

    fn row(&self, i: usize) -> &[f32] {
        &self.floats[i * self.dim..(i + 1) * self.dim]
    }

    /// The best `k` vectors for `q` passing `keep`, by cosine (ties by id): the same as an
    /// exact scan of every vector.
    pub fn search(&self, q: &[f32], k: usize, keep: impl Fn(u64) -> bool) -> Vec<(u64, f32)> {
        let n = self.ids.len();
        if n < QUANTIZED_FROM || k == 0 {
            return self.search_exact(q, k, keep);
        }
        let cmp = |a: &(u64, f32), b: &(u64, f32)| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0));
        // Exact candidates: the vectors of another length, and every vector when the query
        // has another length (cosine then runs over the common prefix).
        let mut best: Vec<(u64, f32)> = self.odd.iter().filter(|(id, _)| keep(**id)).map(|(id, x)| (*id, cosine(q, x))).collect();
        if q.len() != self.dim {
            best.extend((0..n).filter(|&i| keep(self.ids[i])).map(|i| (self.ids[i], cosine(q, self.row(i)))));
            best.sort_by(cmp);
            best.truncate(k);
            return best;
        }
        best.sort_by(cmp);
        best.truncate(k);
        let qn = q.iter().map(|x| x * x).sum::<f32>().sqrt();
        let (qb, t) = quantize(q);
        let half_root_d = (self.dim as f32).sqrt() / 2.0;
        // Per vector the approximate score; the largest error bound over all vectors.
        let mut approx: Vec<(u32, f32)> = Vec::with_capacity(n);
        let mut bound = 0f32;
        let mut xmax = 0f32;
        for i in 0..n {
            let s = self.scales[i];
            approx.push((i as u32, dot_i8(&qb, &self.bytes[i * self.dim..(i + 1) * self.dim]) as f32 * s * t));
            bound = bound.max(qn * s * half_root_d + t * half_root_d * self.norms[i]);
            xmax = xmax.max(self.norms[i] + s * half_root_d);
        }
        // Rounding: the exact scores are f32 sums of d products (relative error far below
        // 1e-4 of |q|·|x|), the approximate ones a rounded product of an exact integer.
        let margin = bound + 1e-4 * qn * xmax + 1e-6;
        let by_approx = |a: &(u32, f32), b: &(u32, f32)| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0));
        let mut done = 0;
        let mut window = (k * 8).max(64);
        loop {
            let end = (done + window).min(n);
            if end < n {
                approx[done..].select_nth_unstable_by(end - done, by_approx);
            }
            approx[done..end].sort_by(by_approx);
            for &(i, a) in &approx[done..end] {
                if best.len() == k && a + margin < best[k - 1].1 {
                    return best;
                }
                let id = self.ids[i as usize];
                if !keep(id) {
                    continue;
                }
                let e = (id, cosine(q, self.row(i as usize)));
                let at = best.partition_point(|x| cmp(x, &e).is_lt());
                if at < k {
                    best.insert(at, e);
                    best.truncate(k);
                }
            }
            if end == n {
                return best;
            }
            done = end;
            window *= 4;
        }
    }

    /// Every vector scored exactly (the reference the quantized search is tested against).
    pub fn search_exact(&self, q: &[f32], k: usize, keep: impl Fn(u64) -> bool) -> Vec<(u64, f32)> {
        let mut all: Vec<(u64, f32)> = (0..self.ids.len()).map(|i| (self.ids[i], cosine(q, self.row(i)))).collect();
        all.extend(self.odd.iter().map(|(id, x)| (*id, cosine(q, x))));
        top_k(all, k, keep)
    }

    pub fn len(&self) -> usize {
        self.ids.len() + self.odd.len()
    }
    /// Length of the vectors kept back to back.
    pub fn dim(&self) -> usize {
        self.dim
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A vector as 8-bit integers and their scale: v ≈ scale · q, each component within
/// scale / 2.
pub fn quantize(v: &[f32]) -> (Vec<i8>, f32) {
    let max = v.iter().fold(0f32, |m, x| m.max(x.abs()));
    let scale = if max > 0.0 { max / 127.0 } else { 1.0 };
    (v.iter().map(|x| (x / scale).round().clamp(-127.0, 127.0) as i8).collect(), scale)
}

/// The exact dot product of two 8-bit vectors (sixteen running 32-bit sums the compiler
/// keeps in vector registers; no overflow below 133 000 dimensions).
fn dot_i8(a: &[i8], b: &[i8]) -> i32 {
    let n = a.len().min(b.len());
    let ((ac, ar), (bc, br)) = (a[..n].as_chunks::<16>(), b[..n].as_chunks::<16>());
    let tail: i32 = ar.iter().zip(br).map(|(x, y)| *x as i32 * *y as i32).sum();
    let mut acc = [0i32; 16];
    for (x, y) in ac.iter().zip(bc) {
        for i in 0..16 {
            acc[i] += x[i] as i32 * y[i] as i32;
        }
    }
    acc.iter().sum::<i32>() + tail
}

/// Finds people named in text (personal-data detection) for the mention index.
pub trait MentionFinder: Send + Sync {
    fn persons(&self, text: &str) -> Vec<String>;
}

/// Classifies untrusted text (prompt injection) at write time: 0 harmless … 1 attack.
pub trait TextGuard: Send + Sync {
    fn risk(&self, text: &str) -> f32;
    fn model_id(&self) -> &str;
}

/// Finds personal data in text for the masked sensitivity class: (start, end, kind).
pub trait TextMasker: Send + Sync {
    fn spans(&self, text: &str) -> Vec<(usize, usize, String)>;
    /// Names the masker and its version (stored in the recall index's marker: a store's
    /// masked entries are those of one masker).
    fn masker_id(&self) -> &str {
        "masker"
    }
}

/// `text` with every span replaced by `[KIND]`.
pub fn apply_mask(text: &str, spans: &[(usize, usize, String)]) -> String {
    let mut v: Vec<&(usize, usize, String)> = spans.iter().collect();
    v.sort_by_key(|s| s.0);
    let mut out = String::new();
    let mut at = 0;
    for (s, e, k) in v {
        if *s < at || *e > text.len() {
            continue;
        }
        out += &text[at..*s];
        out += &format!("[{k}]");
        at = *e;
    }
    out += &text[at..];
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bm25_and_embedder() {
        let mut b = Bm25::default();
        b.add(1, "Alice works at Acme as an engineer");
        b.add(2, "Bob likes hiking in the Alps");
        b.add(3, "Acme moved its office to Berlin");
        let r = b.search("where does Alice work", 3, |_| true);
        assert_eq!(r[0].0, 1);
        b.remove(1);
        assert!(b.search("alice", 3, |_| true).is_empty());
        let e = HashEmbedder { dims: 256 };
        let a = e.embed("hiking trip in the mountains");
        assert!(cosine(&a, &e.embed("Bob went hiking")) > cosine(&a, &e.embed("Acme office in Berlin")));
    }

    /// Replacing and removing documents leaves the index as if only the remaining texts
    /// had been added (removal touches the document's own postings only), scores included.
    #[test]
    fn bm25_replace_and_remove_equal_a_fresh_index() {
        let texts = ["Alice works at Acme", "Bob likes hiking", "Acme moved to Berlin", "hiking near Berlin with Alice"];
        let mut b = Bm25::default();
        for (i, t) in texts.iter().enumerate() {
            b.add(i as u64 + 1, t);
        }
        b.add(2, "Bob likes sailing and sailing");
        b.remove(3);
        b.remove(3);
        let mut fresh = Bm25::default();
        fresh.add(1, texts[0]);
        fresh.add(2, "Bob likes sailing and sailing");
        fresh.add(4, texts[3]);
        for q in ["alice", "hiking", "sailing", "berlin acme", "moved"] {
            assert_eq!(b.search(q, 10, |_| true), fresh.search(q, 10, |_| true), "{q}");
        }
        assert!(b.search("moved", 10, |_| true).is_empty());
        assert_eq!(b.postings.len(), fresh.postings.len());
    }

    /// The eight-lane dot product is the dot product (any length, a tail included).
    #[test]
    fn cosine_is_the_dot_product() {
        for n in [0usize, 3, 8, 13, 256, 259] {
            let a: Vec<f32> = (0..n).map(|i| (i as f32 * 0.37).sin()).collect();
            let b: Vec<f32> = (0..n).map(|i| (i as f32 * 0.11).cos()).collect();
            let plain: f64 = a.iter().zip(&b).map(|(x, y)| *x as f64 * *y as f64).sum();
            assert!((cosine(&a, &b) as f64 - plain).abs() < 1e-4, "{n}");
        }
    }

    /// The quantized search gives exactly what a scan of every vector gives (ids, scores,
    /// order), with filters, ties, removals, replacements and vectors of another length,
    /// on random unit vectors and on near-duplicates whose scores differ by less than the
    /// quantization error.
    #[test]
    fn vector_search_equals_the_exact_scan() {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 40) as f32 / (1u64 << 24) as f32 - 0.5
        };
        let d = 64;
        let mut ix = VecIndex::default();
        let mut base: Vec<f32> = (0..d).map(|_| rnd()).collect();
        unit(&mut base);
        for id in 0..3000u64 {
            let mut v: Vec<f32> = if id % 3 == 0 {
                // Near-duplicates of one vector: scores within the quantization error.
                base.iter().map(|x| x + rnd() * 1e-3).collect()
            } else {
                (0..d).map(|_| rnd()).collect()
            };
            unit(&mut v);
            ix.add(id, v);
        }
        ix.add(9_000, vec![0.5; 10]); // another length
        ix.add(9_001, base.clone()); // an exact tie with the query below
        ix.add(9_002, base.clone());
        for id in (0..3000).step_by(7) {
            ix.remove(id);
        }
        for id in (1..3000).step_by(11) {
            let mut v: Vec<f32> = (0..d).map(|_| rnd()).collect();
            unit(&mut v);
            ix.add(id, v);
        }
        assert!(ix.len() > QUANTIZED_FROM);
        let mut queries = vec![base.clone()];
        for _ in 0..30 {
            let mut q: Vec<f32> = (0..d).map(|_| rnd()).collect();
            unit(&mut q);
            queries.push(q);
        }
        queries.push(vec![0.5; 10]);
        for q in &queries {
            for k in [1, 5, 40, 100] {
                for keep in [0u64, 2, 5] {
                    let f = |id: u64| keep == 0 || !id.is_multiple_of(keep);
                    assert_eq!(ix.search(q, k, f), ix.search_exact(q, k, f), "k {k} keep {keep}");
                }
            }
        }
        assert_eq!(ix.get(9_001), Some(base.as_slice()));
        assert_eq!(ix.get(7), None);
    }
}
