// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Portable unload and reload of a database (format in `spec/unload-format.md`): the
//! segments in hierarchic sequence, each with its level, name and data as stored. A
//! reload rebuilds keys from the data (sequence fields, the randomizer for HDAM roots,
//! ordinals in unload order for non-unique and unkeyed twins) and the secondary indexes.

use crate::pcb::Runtime;
use crate::system::{Error, Result, System};
use oliviadb_core::Txn;
use oliviadb_core::pathkey::ordinal_between;
use std::collections::HashMap;
use std::io::{Read, Write};

pub const MAGIC: &[u8; 8] = b"HDBUNL01";
/// Version 2: a layout table after the header, a writer layout per record.
pub const MAGIC2: &[u8; 8] = b"HDBUNL02";

/// Reload commits every this many segments.
const COMMIT_EVERY: u64 = 10_000;

fn io(e: std::io::Error) -> Error {
    Error::Invalid(format!("unload file: {e}"))
}

impl System {
    /// Write database `dbd` (committed contents) to `out`; returns the segment count.
    pub fn export_database(&mut self, dbd: &str, out: &mut dyn Write) -> Result<u64> {
        let store = self.store(dbd)?;
        out.write_all(MAGIC).map_err(io)?;
        out.write_all(&(dbd.len() as u16).to_be_bytes()).map_err(io)?;
        out.write_all(dbd.as_bytes()).map_err(io)?;
        let db = self.db_at(store.db_ix);
        let mut it = db.iter(u64::MAX);
        let pre = store.prefix();
        it.seek(&pre)?;
        let mut comps = vec![];
        let mut n = 0;
        while it.valid() && it.key().starts_with(&pre) {
            if !store.split(it.key(), &mut comps) || comps.is_empty() {
                return Err(Error::Engine(oliviadb_core::Error::Corruption("undecodable segment key".into())));
            }
            let seg = &store.dbd.segments[comps.last().unwrap().ty];
            let data = store.data(it.value());
            out.write_all(&[seg.level, seg.name.len() as u8]).map_err(io)?;
            out.write_all(seg.name.as_bytes()).map_err(io)?;
            out.write_all(&(data.len() as u32).to_be_bytes()).map_err(io)?;
            out.write_all(data).map_err(io)?;
            n += 1;
            it.next()?;
        }
        out.write_all(&[0]).map_err(io)?;
        Ok(n)
    }

    /// Write database `dbd` to `out` in unload format version 2: every layout its stored
    /// versions record (digest and canonical JSON), then the records, each with the index of
    /// its writer's layout in that table and its variant, so a reload into another store
    /// keeps them (renumbered by digest). Returns the segment count.
    pub fn export_database_layouts(&mut self, dbd: &str, out: &mut dyn Write) -> Result<u64> {
        let store = self.store(dbd)?;
        let ix = store.db_ix;
        let pre = store.prefix();
        // First pass: the layouts the versions name.
        let mut numbers: Vec<u32> = vec![];
        {
            let mut it = self.db_at(ix).iter(u64::MAX);
            it.seek(&pre)?;
            while it.valid() && it.key().starts_with(&pre) {
                let n = store.meta_of(it.value()).layout;
                if n != 0 && !numbers.contains(&n) {
                    numbers.push(n);
                }
                it.next()?;
            }
        }
        out.write_all(MAGIC2).map_err(io)?;
        out.write_all(&(dbd.len() as u16).to_be_bytes()).map_err(io)?;
        out.write_all(dbd.as_bytes()).map_err(io)?;
        out.write_all(&(numbers.len() as u32).to_be_bytes()).map_err(io)?;
        for &n in &numbers {
            let e = self.layout_in(ix, n, u64::MAX)?.ok_or_else(|| {
                Error::Engine(oliviadb_core::Error::Corruption(format!("{dbd}: a version names layout {n}, which the registry does not hold")))
            })?;
            let j = e.layout.canonical();
            out.write_all(&e.digest).map_err(io)?;
            out.write_all(&(j.len() as u32).to_be_bytes()).map_err(io)?;
            out.write_all(j.as_bytes()).map_err(io)?;
        }
        let db = self.db_at(ix);
        let mut it = db.iter(u64::MAX);
        it.seek(&pre)?;
        let mut comps = vec![];
        let mut count = 0;
        while it.valid() && it.key().starts_with(&pre) {
            if !store.split(it.key(), &mut comps) || comps.is_empty() {
                return Err(Error::Engine(oliviadb_core::Error::Corruption("undecodable segment key".into())));
            }
            let seg = &store.dbd.segments[comps.last().unwrap().ty];
            let meta = store.meta_of(it.value());
            let data = store.data(it.value());
            let idx = if meta.layout == 0 { 0 } else { numbers.iter().position(|&n| n == meta.layout).unwrap() as u32 + 1 };
            out.write_all(&[seg.level, seg.name.len() as u8]).map_err(io)?;
            out.write_all(seg.name.as_bytes()).map_err(io)?;
            out.write_all(&(data.len() as u32).to_be_bytes()).map_err(io)?;
            out.write_all(data).map_err(io)?;
            out.write_all(&idx.to_be_bytes()).map_err(io)?;
            out.write_all(&meta.variant.unwrap_or(0).to_be_bytes()).map_err(io)?;
            count += 1;
            it.next()?;
        }
        out.write_all(&[0]).map_err(io)?;
        Ok(count)
    }

    /// Load an unload file into database `dbd` (normally empty); `rt` gives the
    /// character set for NULLVAL of secondary indexes. Returns the segment count.
    pub fn import_database(&mut self, dbd: &str, inp: &mut dyn Read, rt: Runtime) -> Result<u64> {
        let store = self.store(dbd)?;
        let mut magic = [0u8; 8];
        inp.read_exact(&mut magic).map_err(io)?;
        let v2 = &magic == MAGIC2;
        if &magic != MAGIC && !v2 {
            return Err(Error::Invalid("not an OliviaDB unload file".into()));
        }
        let mut l2 = [0u8; 2];
        inp.read_exact(&mut l2).map_err(io)?;
        let mut name = vec![0u8; u16::from_be_bytes(l2) as usize];
        inp.read_exact(&mut name).map_err(io)?;
        if name != dbd.as_bytes() {
            return Err(Error::Invalid(format!("unload file holds database {}, not {dbd}", String::from_utf8_lossy(&name))));
        }
        // Version 2: the layout table, registered here (the same layout keeps its number;
        // a new one gets the next).
        let mut table: Vec<u32> = vec![];
        if v2 {
            let mut c4 = [0u8; 4];
            inp.read_exact(&mut c4).map_err(io)?;
            for _ in 0..u32::from_be_bytes(c4) {
                let mut d = [0u8; 32];
                inp.read_exact(&mut d).map_err(io)?;
                inp.read_exact(&mut c4).map_err(io)?;
                let mut j = vec![0u8; u32::from_be_bytes(c4) as usize];
                inp.read_exact(&mut j).map_err(io)?;
                let j = String::from_utf8(j).map_err(|_| Error::Invalid("unload file: a layout is not UTF-8".into()))?;
                let e = self.register_layout(dbd, &j)?;
                if e.digest != d {
                    return Err(Error::Invalid("unload file: a layout's digest does not match its JSON".into()));
                }
                table.push(e.number);
            }
        }
        // Read the records, then load them.
        let mut recs: Vec<(usize, Vec<u8>)> = vec![];
        let mut metas: Vec<oliviadb_core::meta::Meta> = vec![];
        loop {
            let mut h = [0u8; 2];
            inp.read_exact(&mut h[..1]).map_err(io)?;
            if h[0] == 0 {
                break;
            }
            inp.read_exact(&mut h[1..]).map_err(io)?;
            let level = h[0] as usize;
            let mut sname = vec![0u8; h[1] as usize];
            inp.read_exact(&mut sname).map_err(io)?;
            let mut l4 = [0u8; 4];
            inp.read_exact(&mut l4).map_err(io)?;
            let mut data = vec![0u8; u32::from_be_bytes(l4) as usize];
            inp.read_exact(&mut data).map_err(io)?;
            let sname = String::from_utf8_lossy(&sname).to_string();
            let seg = store.dbd.segment(&sname).ok_or_else(|| Error::Invalid(format!("unload file: segment {sname} not in {dbd}")))?;
            if store.dbd.segments[seg].level as usize != level {
                return Err(Error::Invalid(format!("unload file: {sname} at level {level}, the DBD says {}", store.dbd.segments[seg].level)));
            }
            if v2 {
                let mut l4 = [0u8; 4];
                inp.read_exact(&mut l4).map_err(io)?;
                let i = u32::from_be_bytes(l4) as usize;
                let layout =
                    if i == 0 { 0 } else { *table.get(i - 1).ok_or_else(|| Error::Invalid(format!("unload file: layout index {i} not in the table")))? };
                inp.read_exact(&mut l4).map_err(io)?;
                let v = u32::from_be_bytes(l4);
                metas.push(oliviadb_core::meta::Meta { layout, variant: (v != 0).then_some(v) });
            }
            recs.push((seg, data));
        }
        self.load_records_meta(&store, recs, v2.then_some(metas), rt, None)
    }

    /// Insert segments given in hierarchic sequence as (segment index, data) into the
    /// store: keys rebuilt from the data, twin order from the sequence, indexes and
    /// logical-child entries maintained.
    pub fn load_records(&mut self, store: &std::sync::Arc<crate::store::Store>, recs: Vec<(usize, Vec<u8>)>, rt: Runtime) -> Result<u64> {
        self.load_records_meta(store, recs, None, rt, None)
    }

    /// As [`System::load_records`], also giving each record's full key (in record order).
    pub fn load_records_keys(
        &mut self,
        store: &std::sync::Arc<crate::store::Store>,
        recs: Vec<(usize, Vec<u8>)>,
        rt: Runtime,
        keys: &mut Vec<Vec<u8>>,
    ) -> Result<u64> {
        self.load_records_meta(store, recs, None, rt, Some(keys))
    }

    /// As [`System::load_records`], each segment written with its version header (writer
    /// layout and variant) when `metas` gives one per record and the store keeps headers.
    fn load_records_meta(
        &mut self,
        store: &std::sync::Arc<crate::store::Store>,
        recs: Vec<(usize, Vec<u8>)>,
        metas: Option<Vec<oliviadb_core::meta::Meta>>,
        rt: Runtime,
        mut keys: Option<&mut Vec<Vec<u8>>>,
    ) -> Result<u64> {
        let dx = store.db_ix;
        let mut txn = self.data_txn(dx)?;
        // The key of the last segment at each level, and the last ordinal per twin chain.
        let mut stack: Vec<Vec<u8>> = vec![];
        let mut last_ord: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
        let mut n = 0u64;
        for (i, (seg, data)) in recs.into_iter().enumerate() {
            let sname =
                store.dbd.segments.get(seg).map(|g| g.name.clone()).ok_or_else(|| Error::Invalid(format!("segment code {} not in the DBD", seg + 1)))?;
            let level = store.dbd.segments[seg].level as usize;
            if stack.len() + 1 < level {
                return Err(Error::Invalid(format!("{sname} at level {level} out of hierarchic sequence")));
            }
            stack.truncate(level - 1);
            let parent = if level == 1 { store.prefix().to_vec() } else { stack[level - 2].clone() };
            if level > 1 && store.dbd.segments[seg].parent.is_some_and(|p| store.split_last_type(&parent) != Some(p)) {
                return Err(Error::Invalid(format!("{sname} does not follow its parent segment type")));
            }
            let keybytes = store.key_of(seg, &data).to_vec();
            let kp = store.key_prefix(&parent, seg, &keybytes).map_err(Error::Invalid)?;
            let full = if store.schema.types[seg].ordinal {
                let ord = ordinal_between(last_ord.get(&kp).map(|v| v.as_slice()), None);
                last_ord.insert(kp.clone(), ord.clone());
                let mut f = kp;
                f.extend_from_slice(&ord);
                f.push(0);
                f
            } else {
                if txn.get(self.db_at(dx), &kp)?.is_some() {
                    return Err(Error::Invalid(format!("{sname} key appears twice")));
                }
                kp
            };
            match metas.as_ref().and_then(|m| m.get(i)) {
                Some(m) if store.meta => txn.put_stored(&full, &m.wrap(&data)),
                _ => txn.put(&full, &data),
            }
            let lpk = |d: &str, g: &str, ck: &[u8]| self.lp_key(d, g, ck);
            for (k, v) in store.index_writes(&full, None, Some(&data), rt.charset, &lpk).map_err(Error::Invalid)? {
                match v {
                    Some(v) => txn.put(&k, &v),
                    None => txn.delete(&k),
                }
            }
            if let Some(k) = keys.as_deref_mut() {
                k.push(full.clone());
            }
            stack.push(full);
            n += 1;
            if n.is_multiple_of(COMMIT_EVERY) {
                txn.commit(self.db_mut(dx))?;
            }
        }
        txn.commit(self.db_mut(dx))?;
        Ok(n)
    }

    /// Remove every segment of a database (and its index and relationship entries kept in
    /// other namespaces are left to the reload, which rewrites them).
    pub fn clear_database(&mut self, store: &std::sync::Arc<crate::store::Store>) -> Result<()> {
        let pre = store.prefix().to_vec();
        let dx = store.db_ix;
        let mut t = Txn::latest();
        {
            let mut it = self.db_at(dx).iter(u64::MAX);
            it.seek(&pre)?;
            while it.valid() && it.key().starts_with(&pre) {
                t.delete(it.key());
                it.next()?;
            }
        }
        t.commit(self.db_mut(dx))?;
        Ok(())
    }

    /// HSAM/SHSAM: rebuild the working copy of database `dbd` from data set `ds`, whose
    /// records are `segment code (1-based, DBD order) ‖ segment data` in hierarchic
    /// sequence. An empty or absent data set gives an empty database.
    pub(crate) fn load_sequential(&mut self, dbd: &str, ds: &str, rt: Runtime) -> Result<()> {
        let store = self.sequential_store(dbd, ds)?;
        let pre = store.prefix().to_vec();
        let dx = store.db_ix;
        let mut t = Txn::latest();
        {
            let mut it = self.db_at(dx).iter(u64::MAX);
            it.seek(&pre)?;
            while it.valid() && it.key().starts_with(&pre) {
                t.delete(it.key());
                it.next()?;
            }
        }
        t.commit(self.db_mut(dx))?;
        let recs: Vec<(usize, Vec<u8>)> =
            self.dataset(ds)?.into_iter().filter(|r| !r.is_empty() && r[0] > 0).map(|r| (r[0] as usize - 1, r[1..].to_vec())).collect();
        self.load_records(&store, recs, rt)?;
        Ok(())
    }

    /// HSAM/SHSAM: write the working copy of `dbd` back to data set `ds` as records.
    pub(crate) fn save_sequential(&mut self, dbd: &str, ds: &str) -> Result<u64> {
        let store = self.sequential_store(dbd, ds)?;
        let pre = store.prefix().to_vec();
        let mut recs = vec![];
        {
            let mut it = self.db_at(store.db_ix).iter(u64::MAX);
            it.seek(&pre)?;
            let mut comps = vec![];
            while it.valid() && it.key().starts_with(&pre) {
                if store.split(it.key(), &mut comps) && !comps.is_empty() {
                    let mut r = vec![comps.last().unwrap().ty as u8 + 1];
                    r.extend_from_slice(store.data(it.value()));
                    recs.push(r);
                }
                it.next()?;
            }
        }
        let n = recs.len() as u64;
        self.put_dataset(ds, &recs)?;
        Ok(n)
    }
}
