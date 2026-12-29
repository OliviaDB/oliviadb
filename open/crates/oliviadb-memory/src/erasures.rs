//! The erasures a process was asked for, and the writes that waited for a model across one.
//! Such a write was made from what was read, or said, before the erasure: it stores nothing.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard};

/// What a refused write says (answered as 409).
pub const WAITED_ACROSS_AN_ERASURE: &str =
    "conflict: a subject was erased while this call waited for the models, so nothing of it was stored; send it again only if what it says may still be stored";

#[derive(Default)]
struct Count {
    begun: u64,
    running: u64,
}

#[derive(Default)]
pub(crate) struct Erasures {
    /// Per tenant.
    of: Mutex<HashMap<String, Count>>,
    /// Held for reading from a write's check to its commit, and taken for writing when an
    /// erasure begins: what was checked before is committed before the erasure reads.
    commits: RwLock<()>,
}

impl Erasures {
    fn counts(&self) -> MutexGuard<'_, HashMap<String, Count>> {
        self.of.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// An erasure of this tenant is under way from here until the returned value is dropped:
    /// until nothing of the subject can be read any more.
    pub(crate) fn begin<'a>(&'a self, tenant: &'a str) -> Erasing<'a> {
        let _commits = self.commits.write().unwrap_or_else(PoisonError::into_inner);
        let mut of = self.counts();
        let c = of.entry(tenant.into()).or_default();
        c.begun += 1;
        c.running += 1;
        Erasing { of: self, tenant }
    }

    /// Taken before a model is asked.
    pub(crate) fn mark(&self, tenant: &str) -> u64 {
        self.counts().get(tenant).map_or(0, |c| c.begun)
    }

    /// Whether an erasure of the tenant began since `mark`, or one is still running.
    pub(crate) fn since(&self, tenant: &str, mark: u64) -> bool {
        self.counts().get(tenant).is_some_and(|c| c.begun != mark || c.running != 0)
    }

    /// To be held by a writer across its check ([`Erasures::since`]) and its commit.
    pub(crate) fn committing(&self) -> RwLockReadGuard<'_, ()> {
        self.commits.read().unwrap_or_else(PoisonError::into_inner)
    }
}

pub(crate) struct Erasing<'a> {
    of: &'a Erasures,
    tenant: &'a str,
}

impl Drop for Erasing<'_> {
    fn drop(&mut self) {
        if let Some(c) = self.of.counts().get_mut(self.tenant) {
            c.running -= 1;
            // A write whose mark was taken meanwhile may have read what was erased.
            c.begun += 1;
        }
    }
}
