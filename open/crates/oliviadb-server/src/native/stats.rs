// SPDX-License-Identifier: Apache-2.0
//! One pass over the state tree that holds the native aggregates, their indexes and agent
//! state, counting records and bytes per node type and per index. The pass reads a single
//! snapshot and takes no lock a writer waits for.

use super::{Native, Problem, keys::ReadView};
use oliviadb_core::pathkey;
use oliviadb_memory::state::{NATIVE, NATIVE_JOURNAL, NATIVE_LAYOUTS};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct Counts {
    pub records: u64,
    pub key_bytes: u64,
    pub value_bytes: u64,
}

impl Counts {
    fn add(&mut self, key: &[u8], value: &[u8]) {
        self.records += 1;
        self.key_bytes += key.len() as u64;
        self.value_bytes += value.len() as u64;
    }
}

/// `(tenant, aggregate, node type path)` of nodes; `(tenant, kind, name)` of index entries;
/// `("", "system", name)` of the rest.
pub(crate) type Name = (String, String, String);

#[derive(Default)]
pub(crate) struct Scan {
    pub version: u64,
    pub types: BTreeMap<Name, Counts>,
    pub indexes: BTreeMap<Name, Counts>,
    pub system: BTreeMap<&'static str, Counts>,
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

impl Native {
    pub(crate) fn type_scan(&self) -> Result<Scan, Problem> {
        self.read_at(None, |mut view: ReadView<'_>, visible| {
            let mut scan = Scan { version: visible, ..Scan::default() };
            let mut cursor = view.cursor(b"", None)?;
            let mut comps = vec![];
            while cursor.valid() {
                let (k, v) = (cursor.key(), cursor.value());
                if k.starts_with(NATIVE) {
                    let rest = &k[NATIVE.len()..];
                    let name = (|| {
                        let t = rest.iter().position(|b| *b == 0)?;
                        let a = rest[t + 1..].iter().position(|b| *b == 0)? + t + 1;
                        let agg = self.aggs.get(&*String::from_utf8_lossy(&rest[t + 1..a]))?;
                        pathkey::split(&agg.core, &rest[a + 1..], &mut comps).ok()?;
                        let ty = &agg.types[comps.last()?.ty];
                        Some((text(&rest[..t]), agg.name.clone(), ty.tpath.clone()))
                    })();
                    let name = name.unwrap_or_else(|| (String::new(), "unknown".into(), "unreadable key".into()));
                    scan.types.entry(name).or_default().add(k, v);
                } else if k.first() == Some(&b'x') && k.get(1) != Some(&0) {
                    // `x <tenant> 0 <kind> ...`: 1 references, 2 named index, 4 listing index.
                    let name = (|| {
                        let t = k[1..].iter().position(|b| *b == 0)? + 1;
                        let tenant = text(&k[1..t]);
                        let body = &k[t + 1..];
                        Some(match *body.first()? {
                            1 => (tenant, "reference".to_string(), String::new()),
                            2 => {
                                let n = body[1..].iter().position(|b| *b == 0)?;
                                (tenant, "index".to_string(), text(&body[1..1 + n]))
                            }
                            4 => {
                                let n = body[1..].iter().position(|b| *b == 0)?;
                                let code = u16::from_be_bytes(body.get(2 + n..4 + n)?.try_into().ok()?);
                                (tenant, "listing".to_string(), format!("{}#{code}", text(&body[1..1 + n])))
                            }
                            other => (tenant, "other".to_string(), format!("kind {other}")),
                        })
                    })();
                    let name = name.unwrap_or_else(|| (String::new(), "other".into(), "x".into()));
                    scan.indexes.entry(name).or_default().add(k, v);
                } else {
                    let class = if k.starts_with(NATIVE_JOURNAL) {
                        "journal"
                    } else if k.starts_with(NATIVE_LAYOUTS) {
                        "layouts"
                    } else if k.starts_with(b"x\0") {
                        // Marks of the index build and check: no tenant's, no index.
                        "index_marks"
                    } else if k.starts_with(b"\xff\xffV") || k.starts_with(b"\xff\xffW") {
                        "vector"
                    } else {
                        "agent_state"
                    };
                    scan.system.entry(class).or_default().add(k, v);
                }
                cursor.advance()?;
            }
            Ok(scan)
        })
    }
}
