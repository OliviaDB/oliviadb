// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Randomizing modules for hashed (HDAM) placement of roots. A randomizer maps a root key
//! to a relative block number (1..=blocks) and a root anchor point within the block
//! (1..=anchors), from the RMNAME= parameters of the database description. Unqualified GN
//! visits roots by block, then anchor point, then key (the synonym chain order of unique
//! keys), so the randomizer fixes the order programs observe.
//!
//! Randomizers are pluggable: an installation registers its own module under the name
//! its DBDs use (from Rust, or through the C ABI of `oliviadb-dli-ffi`). OliviaDB ships one of its
//! own, `OLVHASH1`; no vendor module is included. A DBD that names a module that is not
//! registered is opened with `OLVHASH1` and the substitution is reported, because root
//! order then differs from the source system's.

use crate::dbd::Rmname;
use std::collections::HashMap;
use std::sync::Arc;

pub trait Randomizer: Send + Sync {
    /// (relative block number, anchor point), both 1-based.
    fn randomize(&self, key: &[u8], rm: &Rmname) -> (u32, u32);

    /// As [`Randomizer::randomize`], for modules that can fail (the call then fails with
    /// status AO). `rm` carries all RMNAME parameters, including the module name.
    fn try_randomize(&self, key: &[u8], rm: &Rmname) -> Result<(u32, u32), String> {
        Ok(self.randomize(key, rm))
    }
}

/// OliviaDB's own randomizer: FNV-1a over the key bytes, spread over blocks then anchors.
pub struct OlvHash1;

impl Randomizer for OlvHash1 {
    fn randomize(&self, key: &[u8], rm: &Rmname) -> (u32, u32) {
        let mut h: u64 = 0xCBF2_9CE4_8422_2325;
        for &b in key {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01B3);
        }
        let blocks = rm.blocks.max(1) as u64;
        let anchors = rm.anchors.max(1) as u64;
        (1 + (h % blocks) as u32, 1 + ((h / blocks) % anchors) as u32)
    }
}

/// The function behind a [`FnRandomizer`].
pub type RandomizerFn = Box<dyn Fn(&[u8], &Rmname) -> Result<(u32, u32), String> + Send + Sync>;

/// A randomizer given as a function that may fail (used by the C ABI).
pub struct FnRandomizer(pub RandomizerFn);

impl Randomizer for FnRandomizer {
    fn randomize(&self, key: &[u8], rm: &Rmname) -> (u32, u32) {
        (self.0)(key, rm).unwrap_or((1, 1))
    }
    fn try_randomize(&self, key: &[u8], rm: &Rmname) -> Result<(u32, u32), String> {
        (self.0)(key, rm)
    }
}

#[derive(Clone)]
pub struct Registry {
    map: HashMap<String, Arc<dyn Randomizer>>,
}

impl Default for Registry {
    fn default() -> Registry {
        let mut map: HashMap<String, Arc<dyn Randomizer>> = HashMap::new();
        map.insert("OLVHASH1".into(), Arc::new(OlvHash1));
        Registry { map }
    }
}

impl Registry {
    pub fn register(&mut self, name: &str, r: Arc<dyn Randomizer>) {
        self.map.insert(name.to_ascii_uppercase(), r);
    }

    /// The module for `name` (or the one registered under `*`, which serves every
    /// module name not registered on its own), or OliviaDB's own with `true` (substituted).
    pub fn get(&self, name: &str) -> (Arc<dyn Randomizer>, bool) {
        match self.map.get(&name.to_ascii_uppercase()).or_else(|| self.map.get("*")) {
            Some(r) => (r.clone(), false),
            None => (self.map["OLVHASH1"].clone(), true),
        }
    }
}
