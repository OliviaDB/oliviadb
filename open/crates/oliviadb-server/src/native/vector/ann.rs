// SPDX-License-Identifier: Apache-2.0
//! The graph is a disposable acceleration structure. Only the exact rows and
//! checkpoint are authoritative. Rehydrate at one MVCC version without embedding
//! again, then apply subsequent committed operations in the maintenance worker.

use super::hnsw::{Breadth, Candidate, Graph, Params, SMALL, Vector};
use oliviadb_core::sync::RwLockExt;

/// The first breadth of an adaptive search.
const ADAPTIVE_MIN: usize = 128;
use super::{Ops, Problem, internal};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

pub(super) struct Ann {
    params: Params,
    limit: usize,
    cache: RwLock<Cache>,
}

#[derive(Default)]
struct Cache {
    graphs: HashMap<Vec<u8>, Graph>,
    charge: usize,
    over_limit: bool,
    checkpoint: Vec<u8>,
    resume: Option<(u64, Vec<u8>)>,
    rebuild: bool,
}

impl Ann {
    pub fn new(params: Params, limit: usize) -> Self {
        Self { params, limit, cache: RwLock::new(Cache::default()) }
    }

    pub fn candidates(
        &self,
        checkpoint: &[u8],
        tenant: &str,
        query: &[f32],
        breadth: (Option<usize>, usize, bool),
        charge: impl FnMut() -> Result<(), Problem>,
    ) -> Result<Option<Vec<Candidate>>, Problem> {
        // Never block a query on construction or hold this lock while reading the tree.
        let _held = oliviadb_memory::Held::new();
        let Ok(c) = self.cache.try_read() else { return Ok(None) };
        if c.resume.is_some() || c.checkpoint != checkpoint {
            return Ok(None);
        }
        let Some(graph) = c.graphs.get(tenant.as_bytes()).filter(|g| g.len() > SMALL) else { return Ok(None) };
        let (ef, take, filtered) = breadth;
        let breadth = match ef {
            Some(n) => Breadth::Fixed(n.max(take)),
            None => Breadth::Adaptive { min: ADAPTIVE_MIN, max: self.params.search.max(take) },
        };
        graph.search(query, breadth, take, filtered, charge)
    }

    /// The widest breadth a query without `ef_search` reaches (`OLIVIADB_VECTOR_EF_SEARCH`).
    pub fn widest(&self) -> usize {
        self.params.search
    }

    /// Whether a search the graph could not answer may be answered by an exact scan of this
    /// tenant: only when the scan is short (`OLIVIADB_VECTOR_FALLBACK_ROWS`).
    pub fn scan_is_cheap(&self, tenant: &str) -> bool {
        self.cache.try_read().ok().and_then(|c| c.graphs.get(tenant.as_bytes()).map(Graph::len)).is_none_or(|n| n <= self.params.fallback)
    }

    // Called only by the single maintenance worker. None means synchronized.
    pub fn resume_at(&self, checkpoint: &[u8], visible: u64, gc: u64) -> Option<(u64, Vec<u8>)> {
        let _held = oliviadb_memory::Held::new();
        let mut c = self.cache.write_ok();
        if c.checkpoint == checkpoint && !c.rebuild {
            match &c.resume {
                None => return None,
                Some((at, after)) if *at >= gc => return Some((*at, after.clone())),
                _ => {}
            }
        }
        *c = Cache { checkpoint: checkpoint.to_vec(), resume: Some((visible, vec![])), ..Cache::default() };
        c.resume.clone()
    }

    pub fn hydrate(&self, prefix: &[u8], dims: usize, ops: &Ops, more: bool) -> Result<(), Problem> {
        let _held = oliviadb_memory::Held::new();
        let mut c = self.cache.write_ok();
        self.apply(&mut c, prefix, dims, ops)?;
        if c.over_limit || !more {
            c.resume = None;
        } else if let Some((_, after)) = &mut c.resume {
            after.clone_from(&ops.last().expect("nonempty hydration page").0);
        }
        Ok(())
    }

    pub fn committed(&self, prefix: &[u8], dims: usize, ops: &Ops, checkpoint: Vec<u8>, clear: bool) -> Result<(), Problem> {
        let _held = oliviadb_memory::Held::new();
        let mut c = self.cache.write_ok();
        if clear {
            *c = Cache::default();
        } else if let Err(e) = self.apply(&mut c, prefix, dims, ops) {
            // Commit has already happened. An incomplete graph is never published.
            *c = Cache::default();
            return Err(e);
        }
        c.checkpoint = checkpoint;
        Ok(())
    }

    fn apply(&self, c: &mut Cache, prefix: &[u8], dims: usize, ops: &Ops) -> Result<(), Problem> {
        if c.over_limit {
            return Ok(());
        }
        let slot = 32 + dims * 4;
        for (k, stored) in ops {
            let rel = k.strip_prefix(prefix).ok_or_else(|| internal("invalid ANN index prefix"))?;
            let split = rel.iter().position(|&b| b == 0).ok_or_else(|| internal("invalid ANN tenant prefix"))?;
            let (tenant, key) = (&rel[..split], &rel[split + 1..]);
            if let Some(graph) = c.graphs.get_mut(tenant) {
                let prior = graph.accounted;
                graph.delete(key);
                if graph.len() == 0 {
                    c.charge -= prior;
                    c.graphs.remove(tenant);
                }
            }
            if let Some(stored) = stored {
                let (&present, bytes) = stored.split_first().ok_or_else(|| internal("empty ANN vector row"))?;
                let n = present.count_ones() as usize;
                if n == 0 || bytes.len() != n * slot {
                    return Err(internal("invalid ANN vector row size"));
                }
                // Charge even tombstones at their original size until a rebuild. Include
                // spare Vec/HashMap capacity, links at both layers, and per-row keys.
                let charge = key.len() + 128 + n * (dims * 4 + dims.div_ceil(64) * 8 + 208 + self.params.m * 48);
                if c.charge + charge > self.limit {
                    // When churn filled the budget, retry from live rows before
                    // deciding that the working set itself exceeds the allowance.
                    let rebuild = c.resume.is_none() && c.graphs.values().any(|g| g.garbage() != 0);
                    *c = Cache { checkpoint: std::mem::take(&mut c.checkpoint), rebuild, over_limit: !rebuild, ..Cache::default() };
                    break;
                }
                c.charge += charge;
                let graph = c.graphs.entry(tenant.to_vec()).or_insert_with(|| Graph::new(self.params));
                graph.accounted += charge;
                graph.insert(
                    Arc::from(key),
                    (0..8)
                        .filter(|i| present & (1 << i) != 0)
                        .zip(bytes.chunks_exact(slot))
                        .map(|(slot, v)| {
                            Vector::new(slot, v[..32].try_into().unwrap(), v[32..].as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect())
                        })
                        .collect(),
                );
            }
            if let Some(graph) = c.graphs.get(tenant)
                && graph.garbage() > 1024 + graph.len() / 4
            {
                c.rebuild = true;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_the_last_row_releases_the_tenants_budget() {
        let c = Ann::new(Params { m: 4, construction: 8, search: 16, fallback: 0 }, 1024);
        let mut cache = Cache::default();
        let k = b"idx\0tenant\0row";
        let mut v = vec![1];
        v.extend([0; 32]);
        v.extend(1.0f32.to_le_bytes());
        for _ in 0..4 {
            c.apply(&mut cache, b"idx\0", 1, &vec![(k.to_vec(), Some(v.clone()))]).unwrap();
            assert!(cache.charge > 0);
            c.apply(&mut cache, b"idx\0", 1, &vec![(k.to_vec(), None)]).unwrap();
            assert_eq!(cache.charge, 0);
            assert!(cache.graphs.is_empty());
        }
    }
}
