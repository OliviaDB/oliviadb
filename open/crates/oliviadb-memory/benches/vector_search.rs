// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! RECALL's vector channel: `VecIndex::search` (8-bit scan, exact rescoring) against
//! `VecIndex::search_exact` (every vector scored in floats) and the earlier layout (a map
//! of separately allocated vectors, scanned in floats), on random unit vectors
//! (docs/benchmarks.md, "Vector search").
//!
//!   cargo bench -p oliviadb-memory --bench vector_search [-- VECTORS [DIMENSIONS]]
//!
//! Every quantized result is compared with the exact scan's; prints the time per query of
//! the three, top 100 of all vectors, 50 queries.

use oliviadb_memory::text::{IdMap, VecIndex, cosine, top_k, unit};
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).filter(|a| a != "--bench").collect();
    let n: u64 = args.first().and_then(|s| s.parse().ok()).unwrap_or(90_000);
    let d: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(384);
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 40) as f32 / (1u64 << 24) as f32 - 0.5
    };
    let mut vector = || {
        let mut v: Vec<f32> = (0..d).map(|_| rnd()).collect();
        unit(&mut v);
        v
    };
    let mut ix = VecIndex::default();
    let mut old: IdMap<Vec<f32>> = IdMap::default();
    for id in 0..n {
        let v = vector();
        old.insert(id, v.clone());
        ix.add(id, v);
    }
    let qs: Vec<Vec<f32>> = (0..50).map(|_| vector()).collect();
    let per = |f: &dyn Fn(&[f32])| {
        let t = Instant::now();
        for q in &qs {
            f(q);
        }
        t.elapsed() / qs.len() as u32
    };
    let before = per(&|q| {
        std::hint::black_box(top_k(old.iter().map(|(id, x)| (*id, cosine(q, x))).collect(), 100, |_| true));
    });
    let exact = per(&|q| {
        std::hint::black_box(ix.search_exact(q, 100, |_| true));
    });
    let quantized = per(&|q| {
        std::hint::black_box(ix.search(q, 100, |_| true));
    });
    for q in &qs {
        assert_eq!(ix.search(q, 100, |_| true), ix.search_exact(q, 100, |_| true), "the quantized search differs from the exact scan");
    }
    println!("{n} vectors of {d} dimensions, top 100, per query:");
    println!("  map of vectors, floats (before)  {before:?}");
    println!("  contiguous, floats (exact scan)  {exact:?}");
    println!("  contiguous, 8-bit scan + rescore {quantized:?}  (results equal to the exact scan)");
}
