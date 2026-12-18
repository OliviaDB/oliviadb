// SPDX-License-Identifier: Apache-2.0
//! Randomizing modules for hashed (HDAM) placement of roots. A randomizer maps a root key
//! to a relative block number (1..=blocks) and a root anchor point within the block
//! (1..=anchors), from the RMNAME= parameters of the database description. Unqualified GN
//! visits roots by block, then anchor point, then key (the synonym chain order of unique
//! keys), so the randomizer fixes the order programs observe.
//!
//! Randomizers are pluggable: an installation registers its own module under the name
//! its DBDs use (from Rust, or through the C ABI of `oliviadb-dli-ffi`). OliviaDB ships one of its
//! own, `OLVHASH1`; no vendor module is included. A DBD that names a module that is not
//! registered is refused when the database is first used, with an error naming the module:
//! IMS cannot run an HDAM database without its randomizing module, and another module would
//! place the roots, and so order unqualified GN, differently from the source system. An
//! installation that accepts that order registers `OLVHASH1` (or any module) under `*`,
//! which serves every module name not registered on its own.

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

    /// The module for `name`, or the one registered under `*` (which serves every module
    /// name not registered on its own); an error naming the module when neither is there.
    pub fn get(&self, name: &str) -> Result<Arc<dyn Randomizer>, String> {
        match self.map.get(&name.to_ascii_uppercase()).or_else(|| self.map.get("*")) {
            Some(r) => Ok(r.clone()),
            None => Err(format!(
                "randomizing module {name} is not registered: register the installation's module under that name \
                 (or OLVHASH1 under \"*\" to accept a different order of roots)"
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rm(blocks: u32, anchors: u32) -> Rmname {
        Rmname { module: "OLVHASH1".into(), anchors, blocks, bytes: 0 }
    }

    /// OLVHASH1 is FNV-1a over the key (64-bit; offset basis 0xCBF29CE484222325, prime
    /// 0x100000001B3: the published FNV-1a test vectors give 0xAF63DC4C8601EC8C for "a" and
    /// 0x85944171F73967E8 for "foobar", the offset basis for the empty key), block = 1 + h mod
    /// blocks, anchor = 1 + (h div blocks) mod anchors. The expected places are those values
    /// worked out from the hashes above.
    #[test]
    fn olvhash1_places_by_fnv_1a() {
        let z = OlvHash1;
        assert_eq!(z.randomize(b"", &rm(1000, 7)), (38, 1));
        assert_eq!(z.randomize(b"a", &rm(1000, 7)), (997, 5));
        assert_eq!(z.randomize(b"foobar", &rm(1000, 7)), (969, 4));
        assert_eq!(z.randomize(b"a", &rm(97, 13)), (48, 8));
        assert_eq!(z.randomize(b"foobar", &rm(97, 13)), (94, 5));
        // No blocks or anchors given: one of each.
        assert_eq!(z.randomize(b"a", &rm(0, 0)), (1, 1));
        assert_eq!(z.try_randomize(b"a", &rm(97, 13)), Ok((48, 8)));
    }

    #[test]
    fn a_function_randomizer_returns_its_places_and_its_errors() {
        let f = FnRandomizer(Box::new(|k, r| if k == b"bad" { Err("no".into()) } else { Ok((k.len() as u32 + 4, r.anchors + 2)) }));
        assert_eq!(f.randomize(b"abc", &rm(10, 3)), (7, 5));
        assert_eq!(f.try_randomize(b"abc", &rm(10, 3)), Ok((7, 5)));
        assert_eq!(f.try_randomize(b"bad", &rm(10, 3)), Err("no".to_string()));
        // The infallible form falls back to the first block and anchor.
        assert_eq!(f.randomize(b"bad", &rm(10, 3)), (1, 1));
    }
}
