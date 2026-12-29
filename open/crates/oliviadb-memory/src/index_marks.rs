// SPDX-License-Identifier: Apache-2.0
//! The records a server of native aggregates keeps in the state tree about unique indexes
//! that do not hold, and their report: the server writes them (`oliviadb-server`,
//! `native/build.rs`) and `oliviadb check --server-dir` reads them without the schema.

use oliviadb_core::{Db, Result};
use serde_json::Value;

/// `WORK` + index name: an index is being built.
pub const WORK: &[u8] = b"x\0\x07";
/// `CONFLICT` + index name: the duplicate that stops the build, as a message.
pub const CONFLICT: &[u8] = b"x\0\x08";
/// `DUPLICATES` + index name: the duplicates an upgrade check met, `{"more": n, "pairs":
/// [[entry, node, message], ...]}`.
pub const DUPLICATES: &[u8] = b"x\0\x0a";

/// One line per duplicate the records name, as `GET /v1/admin/check` reports them.
pub fn index_conflicts(db: &mut Db) -> Result<Vec<String>> {
    let bad = |name: &str| oliviadb_core::Error::Corruption(format!("duplicate list of unique index {name}"));
    let records = |db: &mut Db, prefix: &[u8]| -> Result<Vec<(String, Vec<u8>)>> {
        let mut out = vec![];
        let mut it = db.iter(u64::MAX);
        it.seek(prefix)?;
        while it.valid() && it.key().starts_with(prefix) {
            out.push((String::from_utf8_lossy(&it.key()[prefix.len()..]).into_owned(), it.value().to_vec()));
            it.next()?;
        }
        Ok(out)
    };
    let mut out = vec![];
    for (name, _) in records(db, WORK)? {
        if let Some(message) = db.get(&[CONFLICT, name.as_bytes()].concat(), u64::MAX)? {
            out.push(String::from_utf8_lossy(&message).into_owned());
        }
    }
    for (name, v) in records(db, DUPLICATES)? {
        let v: Value = serde_json::from_slice(&v).map_err(|_| bad(&name))?;
        for pair in v["pairs"].as_array().ok_or_else(|| bad(&name))? {
            out.push(pair[2].as_str().ok_or_else(|| bad(&name))?.to_string());
        }
        if let Some(n) = v["more"].as_u64().filter(|n| *n > 0) {
            out.push(format!("unique index {name}: {n} more duplicates, listed once those above are resolved"));
        }
    }
    Ok(out)
}
