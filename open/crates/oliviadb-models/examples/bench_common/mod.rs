// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Shared by the memory benchmarks: cached embedder, dataset time parsing, the plain
//! retrieval baselines, memory construction.
#![allow(dead_code)]

use oliviadb_memory::text::{Bm25, Embedder, TokenCounter, cosine, fnv};
use oliviadb_memory::*;
use oliviadb_models::*;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

pub const BUDGETS: [usize; 3] = [1000, 2000, 4000];

pub struct Cached {
    pub inner: Arc<dyn Embedder>,
    pub name: String,
    pub cache: Mutex<HashMap<u64, Vec<f32>>>,
    pub dims: usize,
}

impl Embedder for Cached {
    fn embed(&self, s: &str) -> Vec<f32> {
        self.get(fnv(s.as_bytes()), || self.inner.embed(s))
    }
    fn embed_query(&self, s: &str) -> Vec<f32> {
        self.get(fnv(format!("\u{1}query\u{1}{s}").as_bytes()), || self.inner.embed_query(s))
    }
    fn model_id(&self) -> &str {
        self.inner.model_id()
    }
    fn dims(&self) -> usize {
        self.dims
    }
}

impl Cached {
    fn get(&self, h: u64, f: impl FnOnce() -> Vec<f32>) -> Vec<f32> {
        if let Some(v) = self.cache.lock().unwrap().get(&h) {
            return v.clone();
        }
        let v = f();
        self.cache.lock().unwrap().insert(h, v.clone());
        v
    }
}

/// An embedder by name with its on-disk cache.
pub fn open_embedder(name: &str, cache_dir: &std::path::Path) -> Arc<Cached> {
    let (inner, dims): (Arc<dyn Embedder>, usize) = match name {
        "minilm" => (Arc::new(MiniLm::load(&models_dir()).unwrap()), 384),
        "bge-small" => (Arc::new(BgeEmbedder::load(&models_dir(), "bge-small").unwrap()), 384),
        "bge-base" => (Arc::new(BgeEmbedder::load(&models_dir(), "bge-base").unwrap()), 768),
        "granite-small" => (Arc::new(ModernEmbedder::load(&models_dir(), "granite-small").unwrap()), 384),
        "harrier" => (
            Arc::new(
                DecoderEmbedder::load(&models_dir(), "harrier-0.6b", "Given a question, retrieve the conversation messages that answer the question").unwrap(),
            ),
            1024,
        ),
        "granite-base" => (Arc::new(ModernEmbedder::load(&models_dir(), "granite-base").unwrap()), 768),
        _ => panic!("unknown embedder {name}"),
    };
    Arc::new(Cached { inner, name: name.into(), cache: Mutex::new(load_cache(cache_dir, name, dims)), dims })
}

pub fn save_embedder(e: &Cached, cache_dir: &std::path::Path) {
    save_cache(cache_dir, &e.name, e.dims, &e.cache.lock().unwrap());
}

/// A cross-encoder with a memo of (query, passage) scores, kept on disk.
pub struct CachedReranker {
    inner: Box<dyn oliviadb_memory::text::Reranker>,
    pub name: String,
    pub cache: Mutex<HashMap<u64, f32>>,
}

impl oliviadb_memory::text::Reranker for CachedReranker {
    fn score(&self, query: &str, passages: &[&str]) -> Vec<f32> {
        let hs: Vec<u64> = passages.iter().map(|p| fnv(format!("{query}\u{1}{p}").as_bytes())).collect();
        let miss: Vec<usize> = {
            let c = self.cache.lock().unwrap();
            (0..passages.len()).filter(|&i| !c.contains_key(&hs[i])).collect()
        };
        if !miss.is_empty() && std::env::var_os("OLIVIADB_RR_RECORD").is_some() {
            // Record mode: the pairs the reranker would score are appended to the file (JSON
            // lines) for scoring elsewhere; the scores returned here are zeros.
            use std::io::Write;
            let path = std::env::var_os("OLIVIADB_RR_RECORD").unwrap();
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
            let mut buf = String::new();
            for &i in &miss {
                buf.push_str(&serde_json::json!({"q": query, "p": passages[i]}).to_string());
                buf.push('\n');
            }
            f.write_all(buf.as_bytes()).unwrap();
            return vec![0.0; passages.len()];
        }
        if !miss.is_empty() {
            let ps: Vec<&str> = miss.iter().map(|&i| passages[i]).collect();
            let v = self.inner.score(query, &ps);
            let mut c = self.cache.lock().unwrap();
            for (k, &i) in miss.iter().enumerate() {
                c.insert(hs[i], v[k]);
            }
        }
        let c = self.cache.lock().unwrap();
        hs.iter().map(|h| c[h]).collect()
    }
    fn model_id(&self) -> &str {
        self.inner.model_id()
    }
}

pub fn open_reranker(name: &str, cache_dir: &std::path::Path) -> Arc<CachedReranker> {
    let inner: Box<dyn oliviadb_memory::text::Reranker> = match name {
        "ce-gte-modernbert" => Box::new(ModernReranker::load(&models_dir(), name).unwrap()),
        _ => Box::new(CrossEncoder::load(&models_dir(), name).unwrap()),
    };
    let mut m = HashMap::new();
    if let Ok(b) = std::fs::read(cache_dir.join(format!("{name}-rr-cache.bin"))) {
        for c in b.as_chunks::<12>().0 {
            m.insert(u64::from_le_bytes(c[..8].try_into().unwrap()), f32::from_le_bytes(c[8..].try_into().unwrap()));
        }
    }
    Arc::new(CachedReranker { inner, name: name.into(), cache: Mutex::new(m) })
}

pub fn save_reranker(r: &CachedReranker, cache_dir: &std::path::Path) {
    let mut b = Vec::new();
    for (k, v) in r.cache.lock().unwrap().iter() {
        b.extend_from_slice(&k.to_le_bytes());
        b.extend_from_slice(&v.to_le_bytes());
    }
    let _ = std::fs::write(cache_dir.join(format!("{}-rr-cache.bin", r.name)), b);
}

/// Days from the civil date (UTC), Howard Hinnant's algorithm.
pub fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn month(s: &str) -> i64 {
    ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"]
        .iter()
        .position(|m| s.to_lowercase().starts_with(m))
        .map_or(1, |i| i as i64 + 1)
}

/// "2023/05/20 (Sat) 02:21" → ms.
pub fn lme_time(s: &str) -> u64 {
    let n: Vec<i64> = s.split(|c: char| !c.is_ascii_digit()).filter(|x| !x.is_empty()).filter_map(|x| x.parse().ok()).collect();
    if n.len() < 5 {
        return 0;
    }
    ((days(n[0], n[1], n[2]) * 86_400 + n[3] * 3600 + n[4] * 60) * 1000) as u64
}

/// "1:56 pm on 8 May, 2023" → ms.
pub fn locomo_time(s: &str) -> u64 {
    let w: Vec<&str> = s.split([' ', ',']).filter(|x| !x.is_empty()).collect();
    let (hm, ampm) = (w.first().copied().unwrap_or("0:00"), w.get(1).copied().unwrap_or("am"));
    let (h, m) = hm.split_once(':').map_or((0, 0), |(a, b)| (a.parse().unwrap_or(0), b.parse().unwrap_or(0)));
    let h = (h % 12) + if ampm.eq_ignore_ascii_case("pm") { 12 } else { 0 };
    let (d, mo, y) =
        (w.get(3).and_then(|x| x.parse().ok()).unwrap_or(1), month(w.get(4).copied().unwrap_or("jan")), w.get(5).and_then(|x| x.parse().ok()).unwrap_or(2023));
    ((days(y, mo, d) * 86_400 + h * 3600 + m * 60) * 1000) as u64
}

/// A baseline context: items in rank order, full texts, until the budget is used.
pub fn fill(order: &[usize], texts: &[String], budget: usize, tk: &dyn TokenCounter) -> Vec<usize> {
    let mut b = budget;
    let mut out = vec![];
    for &i in order {
        let c = tk.count(&texts[i]) + 6;
        if c <= b {
            b -= c;
            out.push(i);
        }
    }
    out
}

pub fn rrf(a: &[usize], b: &[usize]) -> Vec<usize> {
    let mut s: HashMap<usize, f32> = HashMap::new();
    for l in [a, b] {
        for (r, &i) in l.iter().enumerate() {
            *s.entry(i).or_default() += 1.0 / (60.0 + r as f32 + 1.0);
        }
    }
    let mut v: Vec<(usize, f32)> = s.into_iter().collect();
    v.sort_by(|x, y| y.1.total_cmp(&x.1).then(x.0.cmp(&y.0)));
    v.into_iter().map(|x| x.0).collect()
}

/// Rankings of all candidates by BM25, vector and hybrid.
pub fn baselines(query: &str, texts: &[String], emb: &Cached) -> [Vec<usize>; 3] {
    let mut bm = Bm25::default();
    for (i, t) in texts.iter().enumerate() {
        bm.add(i as u64, t);
    }
    let mut kw: Vec<usize> = bm.search(query, texts.len(), |_| true).into_iter().map(|x| x.0 as usize).collect();
    let seen: HashSet<usize> = kw.iter().copied().collect();
    kw.extend((0..texts.len()).filter(|i| !seen.contains(i)));
    let q = emb.embed(query);
    let mut vs: Vec<(usize, f32)> = texts.iter().enumerate().map(|(i, t)| (i, cosine(&q, &emb.embed(t)))).collect();
    vs.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let vec: Vec<usize> = vs.into_iter().map(|x| x.0).collect();
    let hy = rrf(&kw, &vec);
    [kw, vec, hy]
}

pub fn memory(dir: &std::path::Path, emb: Arc<Cached>) -> Memory {
    let _ = std::fs::remove_dir_all(dir);
    let mut cfg = Config::new(dir, oliviadb_testkit::key("master-5"));
    cfg.embedder = emb;
    cfg.summaries = match std::env::var("OLIVIADB_SUMMARY").as_deref() {
        Ok("query") => SummaryMode::QueryRelevant,
        Ok("full") => SummaryMode::FullText,
        Ok("hybrid") => SummaryMode::Hybrid,
        Ok("first") => SummaryMode::FirstSentence,
        _ => cfg.summaries,
    };
    Memory::open(cfg).unwrap()
}

pub fn recall(m: &Memory, tenant: &str, q: &str, budget: usize, valid_at: Option<u64>) -> ContextPack {
    m.recall(&Recall {
        tenant: tenant.into(),
        principal: "user".into(),
        teams: vec![],
        thread: None,
        query: q.into(),
        budget,
        min_ts: None,
        known_at: None,
        valid_at,
        already: vec![],
    })
    .unwrap()
}

/// Embeddings are a pure function of the text: cached on disk between runs.
pub fn load_cache(dir: &std::path::Path, name: &str, dims: usize) -> HashMap<u64, Vec<f32>> {
    let mut m = HashMap::new();
    let file = if name == "minilm" { "minilm-cache.bin".to_string() } else { format!("{name}-cache.bin") };
    if let Ok(b) = std::fs::read(dir.join(file)) {
        for c in b.chunks_exact(8 + dims * 4) {
            let k = u64::from_le_bytes(c[..8].try_into().unwrap());
            m.insert(k, c[8..].as_chunks::<4>().0.iter().map(|x| f32::from_le_bytes(*x)).collect());
        }
    }
    m
}

pub fn save_cache(dir: &std::path::Path, name: &str, dims: usize, m: &HashMap<u64, Vec<f32>>) {
    let _ = dims;
    let mut b = Vec::new();
    for (k, v) in m {
        b.extend_from_slice(&k.to_le_bytes());
        for x in v {
            b.extend_from_slice(&x.to_le_bytes());
        }
    }
    let file = if name == "minilm" { "minilm-cache.bin".to_string() } else { format!("{name}-cache.bin") };
    let tmp = dir.join(format!("{file}.tmp"));
    if std::fs::write(&tmp, b).is_ok() {
        let _ = std::fs::rename(tmp, dir.join(file));
    }
}

/// An OliviaDB configuration by name: `oliviadb` is the current default (bge-small, the ms-marco
/// MiniLM-L6 cross-encoder over the best 80 candidates); `+`-separated options:
/// `norerank` (no reranker), `notemporal` (no time in questions), `old` (the default before 2026-12: MiniLM, no plain-hybrid
/// ranking, no reranker), an embedder name (`minilm`, ...), `ce6`/`ce12`/`cegte` (cross-encoder),
/// `replace` (cross-encoder order alone), `topN` (candidates reranked), `nodedupe`.
pub struct Variant {
    pub name: String,
    pub embedder: String,
    pub reranker: Option<String>,
    pub old: bool,
    pub replace: bool,
    pub top: Option<usize>,
    pub nodedupe: bool,
    /// Time in questions off (`Config::temporal`).
    pub notemporal: bool,
}

impl Variant {
    pub fn parse(s: &str) -> Variant {
        let mut v = Variant {
            name: s.into(),
            embedder: "bge-small".into(),
            reranker: Some("ce-minilm-l6".into()),
            old: false,
            replace: false,
            top: None,
            nodedupe: false,
            notemporal: false,
        };
        for o in s.split('+').skip(1) {
            match o {
                "old" => {
                    v.old = true;
                    v.embedder = "minilm".into();
                    v.reranker = None;
                }
                "norerank" => v.reranker = None,
                "minilm" | "bge-small" | "bge-base" | "granite-small" | "granite-base" | "harrier" => v.embedder = o.into(),
                "ce6" => v.reranker = Some("ce-minilm-l6".into()),
                "ce12" => v.reranker = Some("ce-minilm-l12".into()),
                "cegte" => v.reranker = Some("ce-gte-modernbert".into()),
                "replace" => v.replace = true,
                "nodedupe" => v.nodedupe = true,
                "notemporal" => v.notemporal = true,
                t if t.starts_with("top") => v.top = t[3..].parse().ok(),
                _ => panic!("unknown variant option {o}"),
            }
        }
        v
    }
}

pub fn memory_variant(dir: &std::path::Path, emb: Arc<Cached>, rr: Option<Arc<CachedReranker>>, v: &Variant) -> Memory {
    let _ = std::fs::remove_dir_all(dir);
    let mut cfg = Config::new(dir, oliviadb_testkit::key("master-5"));
    cfg.embedder = emb;
    cfg.plain_hybrid = !v.old;
    if let Some(r) = rr {
        cfg.reranker = Some(r);
    }
    if v.replace {
        cfg.rerank_mix = RerankMix::Replace;
    }
    if let Some(t) = v.top {
        cfg.rerank_top = t;
    }
    if v.nodedupe {
        cfg.dedupe_cos = 2.0;
    }
    if v.notemporal || v.old {
        cfg.temporal = false;
    }
    Memory::open(cfg).unwrap()
}
