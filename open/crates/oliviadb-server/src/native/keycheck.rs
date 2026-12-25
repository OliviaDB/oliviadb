// SPDX-License-Identifier: Apache-2.0
//! The data keys that records of subject aggregates need and that cannot be had
//! (OliviaDB/oliviadb#1045). Read from the records' keys alone: one seek and one look for a key
//! file for each record of such an aggregate, no record decrypted. A large store pays that at
//! every start.

use super::Native;
use oliviadb_core::pathkey::{self, Comp};
use oliviadb_memory::key::prefix_end;
use oliviadb_memory::state::NATIVE;

impl Native {
    /// One message for each missing data key of a record, as the start says them.
    pub fn missing_keys(&self) -> Result<Vec<String>, String> {
        let text = |e: &dyn std::fmt::Display| e.to_string();
        let mut out = vec![];
        self.mem.state.with_tree(|db| {
            let mut it = db.iter(u64::MAX);
            it.seek(NATIVE).map_err(|e| text(&e))?;
            while it.valid() && it.key().starts_with(NATIVE) {
                let k = it.key().to_vec();
                // `a`, tenant, 0, aggregate, 0, path
                let mut parts = k[NATIVE.len()..].splitn(3, |&b| b == 0);
                let (Some(tenant), Some(name), Some(body)) = (parts.next(), parts.next(), parts.next()) else {
                    it.next().map_err(|e| text(&e))?;
                    continue;
                };
                let ns = k.len() - body.len();
                let tenant = String::from_utf8_lossy(tenant);
                let Some(agg) = self.aggs.get(String::from_utf8_lossy(name).as_ref()).filter(|a| a.subject) else {
                    it.seek(&prefix_end(&k[..ns])).map_err(|e| text(&e))?;
                    continue;
                };
                let mut comps: Vec<Comp> = vec![];
                let root = pathkey::split(&agg.core, body, &mut comps).ok().and_then(|()| agg.steps_of(&body[..comps.first()?.end]).ok()?.into_iter().next());
                let Some(root) = root else {
                    it.next().map_err(|e| text(&e))?;
                    continue;
                };
                // Not `subject_kek`: that notes the subject for the request in work.
                let id = format!("n:{tenant}:{}:{}", agg.name, agg.seg_text(&root));
                if !self.mem.keys.present(&id) {
                    out.extend(self.mem.keys.expect(&id));
                }
                it.seek(&prefix_end(&k[..ns + comps[0].end])).map_err(|e| text(&e))?;
            }
            Ok(out)
        })
    }
}
