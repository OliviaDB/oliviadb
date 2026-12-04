// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Test-only helpers. This crate is a dev-dependency of the crates that need it and is
//! never linked into a binary that ships.
//!
//! Tests, benches and examples that open an encrypted store need a master key. They used
//! to write it as literal bytes (`[3u8; 32]`); a key in the source is the habit a reader
//! must not copy into production code, and code scanners rightly flag it. Here a test
//! names its key by a label instead, and the bytes are derived at run time:
//! SHA-256 of a fixed domain string and the label. Equal labels give equal keys (a test
//! that reopens a store with the same label gets its data back), different labels give
//! unrelated keys (a test of the wrong-key refusal uses two labels).
//!
//! Production keys come from the server's key file or the operator (see the server's
//! configuration); nothing here is suitable for them.

use sha2::{Digest, Sha256};

/// The domain string mixed into every derived key, so that test keys never equal a hash
/// of the label alone.
const DOMAIN: &[u8] = b"oliviadb test key v1\0";

/// A 32-byte test key named by `label`; the same label always gives the same key.
pub fn key(label: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(DOMAIN);
    h.update(label.as_bytes());
    h.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::key;

    #[test]
    fn equal_labels_give_equal_keys_and_different_labels_differ() {
        assert_eq!(key("memory"), key("memory"));
        assert_ne!(key("memory"), key("server"));
        assert!(key("").iter().any(|b| *b != 0));
    }
}
