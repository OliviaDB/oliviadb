// SPDX-License-Identifier: Apache-2.0
//! The data keys that the records of a tree name by where they are stored, and that are neither
//! in the key directory nor erased (OliviaDB/oliviadb#1045). Read from the keys of the records
//! alone, one seek for each tenant, thread, entity: no record is decrypted.

use crate::crypto::KeyStore;
use crate::key::{key, parts, prefix_end};
use oliviadb_core::{Db, Result};

/// What `tree` needs and `keys` cannot give, one message a key, as the server says them at its
/// start. `state`: the tree of agent state, else one of agent memory.
pub fn missing(keys: &KeyStore, tree: &mut Db, state: bool) -> Result<Vec<String>> {
    let mut wanted = vec![];
    let mut it = tree.iter(u64::MAX);
    if state {
        // `s`, tenant, separator, scope, ...
        it.seek(b"s")?;
        while it.valid() && it.key().first() == Some(&b's') {
            let Some(end) = it.key()[1..].iter().position(|&b| b == crate::state::SEP) else { break };
            let head = it.key()[..end + 2].to_vec();
            wanted.push(format!("state:{}", String::from_utf8_lossy(&head[1..=end])));
            it.seek(&prefix_end(&head))?;
        }
    } else {
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        let mut tenants = vec![];
        it.seek(b"")?;
        while it.valid() && it.key()[0] != 0xFF {
            let tenant = parts(it.key())[0].clone();
            it.seek(&prefix_end(&key(&[&tenant])))?;
            tenants.push(tenant);
        }
        for t in &tenants {
            // Aliases are kept under the tenant's key.
            let aliases = key(&[t, b"A"]);
            it.seek(&aliases)?;
            if it.valid() && it.key().starts_with(&aliases) {
                wanted.push(format!("k:{}", text(t)));
            }
            let episodes = key(&[t, b"T"]);
            it.seek(&episodes)?;
            while it.valid() && it.key().starts_with(&episodes) {
                let p = parts(it.key());
                if p.len() < 4 {
                    break;
                }
                wanted.push(format!("t:{}:{}:{}", text(t), text(&p[2]), text(&p[3])));
                it.seek(&prefix_end(&key(&[t, b"T", &p[2], &p[3]])))?;
            }
        }
    }
    drop(it);
    Ok(wanted.into_iter().filter(|id| !keys.present(id)).filter_map(|id| keys.expect(&id)).collect())
}
