// SPDX-License-Identifier: Apache-2.0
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

/// How a load runs.
#[derive(Clone, Debug)]
pub struct LoadOptions {
    /// Segments read and loaded at a time: the most a load holds in memory.
    pub chunk: usize,
    /// `Some(true)`: write the segments straight into sorted tables of the tree (needs the
    /// input in key order, which hierarchic sequence is for keyed twins, and a database
    /// without secondary indexes or logical relationships; without WAL retention nothing is
    /// logged, while with WAL retention active the loaded entries are also streamed into a
    /// retained WAL generation in bounded-memory chunks before one manifest edit installs the
    /// tables, so a failed load leaves the database as it was and PITR replays the load
    /// exactly). `Some(false)`: ordinary commits every `COMMIT_EVERY` segments.
    /// `None`: sorted when the database allows it.
    pub sorted: Option<bool>,
}

impl Default for LoadOptions {
    fn default() -> Self {
        LoadOptions { chunk: LOAD_CHUNK, sorted: None }
    }
}

/// Segments per chunk of a load unless told otherwise.
pub const LOAD_CHUNK: usize = 50_000;

/// What a load held in memory at its largest.
#[derive(Clone, Debug, Default)]
pub struct LoadStats {
    pub chunks: u64,
    /// The most segments of one chunk.
    pub peak_segments: usize,
    /// The most bytes a sorted load's table buffer held.
    pub peak_bytes: usize,
    /// Root segments loaded.
    pub roots: u64,
}

enum Mode {
    Txn(Txn),
    Sorted { bls: Vec<(u16, Box<oliviadb_core::BulkLoad>)>, ts: u64, codec: Option<std::sync::Arc<crate::meta::MetaCodec>> },
}

/// A streaming load in progress ([`System::loader`]).
pub struct Loader {
    /// The stored key of each chunk's first segment and the segments loaded before it: where
    /// in the input a key is, for a refusal that does not show it.
    runs: Vec<(Vec<u8>, u64)>,
    store: std::sync::Arc<crate::store::Store>,
    rt: Runtime,
    pub chunk: usize,
    /// The key of the last segment at each level.
    stack: Vec<Vec<u8>>,
    /// The last ordinal of each twin chain, per level (a chain ends with its parent).
    last_ord: Vec<HashMap<Vec<u8>, Vec<u8>>>,
    mode: Mode,
    n: u64,
    keys: bool,
    out_keys: Vec<Vec<u8>>,
    /// No commit before [`System::finish_load`]: everything buffered is one batch.
    pub(crate) atomic: bool,
    /// Segments loaded with at least one non-plain ASCII key (`is_plain_ascii_key`),
    /// committed as `knonplain:` catalog markers when a sorted bulk load finishes.
    nonplain: std::collections::BTreeSet<usize>,
    pub stats: LoadStats,
}

impl Loader {
    pub fn stats(&self) -> &LoadStats {
        &self.stats
    }
}

/// An error of reading or writing an unload file. A file that ends early or holds bytes that are no
/// text is a file the load refuses (invalid); a failure of the operating system (an unreadable file,
/// a disk error) is an I/O error of the engine, not a refusal of the data (issue 613).
pub(crate) fn io(e: std::io::Error) -> Error {
    match e.kind() {
        std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::InvalidData => Error::Invalid(format!("unload file: {e}")),
        _ => Error::Engine(oliviadb_core::Error::Io(e)),
    }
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

    /// The committed segments of database `dbd` in hierarchic sequence as (segment name, image),
    /// each handed to `each`, which stops the walk by returning `false`. Returns the number of
    /// segments handed over. The records are what [`System::replace_records`] takes once the names
    /// are turned into segment indexes.
    pub fn for_each_record(&mut self, dbd: &str, each: &mut dyn FnMut(&str, &[u8]) -> bool) -> Result<u64> {
        let store = self.store(dbd)?;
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
            n += 1;
            if !each(&seg.name, store.data(it.value())) {
                break;
            }
            it.next()?;
        }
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
        Ok(self.import_database_with(dbd, inp, rt, &LoadOptions::default())?.0)
    }

    /// Check an unload stream's header, framing, segment names, levels and lengths against
    /// `dbd` without writing anything to the store (OliviaDB/oliviadb#1216).
    pub fn check_unload(&self, dbd: &str, inp: &mut dyn Read, rt: Runtime) -> Result<()> {
        let def = self.dbd(dbd).ok_or_else(|| Error::Invalid(format!("DBD {dbd} not defined")))?;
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
            return Err(Error::Invalid(format!("unload file holds database {}, not {dbd}", safe_name(&name))));
        }
        let mut table_len = 0usize;
        if v2 {
            let mut c4 = [0u8; 4];
            inp.read_exact(&mut c4).map_err(io)?;
            table_len = u32::from_be_bytes(c4) as usize;
            for _ in 0..table_len {
                let mut d = [0u8; 32];
                inp.read_exact(&mut d).map_err(io)?;
                inp.read_exact(&mut c4).map_err(io)?;
                let j = read_announced(inp, u32::from_be_bytes(c4))?;
                let j = String::from_utf8(j).map_err(|_| Error::Invalid("unload file: a layout is not UTF-8".into()))?;
                let (layout, _) = oliviadb_core::layout::Layout::parse(&j).map_err(|e| Error::Invalid(e.to_string()))?;
                if layout.digest() != d {
                    return Err(Error::Invalid("unload file: a layout's digest does not match its JSON".into()));
                }
            }
        }
        let mut seg_no = 0u64;
        loop {
            let mut h = [0u8; 2];
            inp.read_exact(&mut h[..1]).map_err(io)?;
            if h[0] == 0 {
                break;
            }
            seg_no += 1;
            inp.read_exact(&mut h[1..]).map_err(io)?;
            let level = h[0] as usize;
            let mut sname = vec![0u8; h[1] as usize];
            inp.read_exact(&mut sname).map_err(io)?;
            let mut l4 = [0u8; 4];
            inp.read_exact(&mut l4).map_err(io)?;
            let data = read_announced(inp, u32::from_be_bytes(l4))?;
            let sname_str = std::str::from_utf8(&sname).ok();
            let seg = sname_str
                .and_then(|s| def.segment(s))
                .ok_or_else(|| Error::Invalid(format!("unload file: segment {seg_no}: segment {} not in {dbd}", safe_name(&sname))))?;
            let sname = sname_str.unwrap();
            if def.segments[seg].level as usize != level {
                return Err(Error::Invalid(format!("unload file: segment {seg_no}: {sname} at level {level}, the DBD says {}", def.segments[seg].level)));
            }
            if let Some(why) = crate::export::bad_length(&def.segments[seg], &data, rt) {
                return Err(Error::Invalid(format!("unload file: segment {seg_no}: {why}")));
            }
            if v2 {
                let mut l4 = [0u8; 4];
                inp.read_exact(&mut l4).map_err(io)?;
                let i = u32::from_be_bytes(l4) as usize;
                if i > table_len {
                    return Err(Error::Invalid(format!("unload file: segment {seg_no}: layout index {i} not in the table")));
                }
                inp.read_exact(&mut l4).map_err(io)?;
            }
        }
        Ok(())
    }

    /// As [`System::import_database`], with the load's options (chunk size, sorted or not).
    pub fn import_database_with(&mut self, dbd: &str, inp: &mut dyn Read, rt: Runtime, opts: &LoadOptions) -> Result<(u64, LoadStats)> {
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
            return Err(Error::Invalid(format!("unload file holds database {}, not {dbd}", safe_name(&name))));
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
                let j = read_announced(inp, u32::from_be_bytes(c4))?;
                let j = String::from_utf8(j).map_err(|_| Error::Invalid("unload file: a layout is not UTF-8".into()))?;
                let e = self.register_layout(dbd, &j)?;
                if e.digest != d {
                    return Err(Error::Invalid("unload file: a layout's digest does not match its JSON".into()));
                }
                table.push(e.number);
            }
        }
        // Read the records a chunk at a time and load each as it comes: memory holds one chunk
        // of segments whatever the size of the file.
        let mut ld = self.loader(&store, rt, opts)?;
        let mut recs: Vec<(usize, Vec<u8>)> = vec![];
        let mut metas: Vec<oliviadb_core::meta::Meta> = vec![];
        let mut seg_no = 0u64;
        loop {
            let mut h = [0u8; 2];
            inp.read_exact(&mut h[..1]).map_err(io)?;
            if h[0] == 0 {
                break;
            }
            seg_no += 1;
            inp.read_exact(&mut h[1..]).map_err(io)?;
            let level = h[0] as usize;
            let mut sname = vec![0u8; h[1] as usize];
            inp.read_exact(&mut sname).map_err(io)?;
            let mut l4 = [0u8; 4];
            inp.read_exact(&mut l4).map_err(io)?;
            let data = read_announced(inp, u32::from_be_bytes(l4))?;
            let sname_str = std::str::from_utf8(&sname).ok();
            let seg = sname_str
                .and_then(|s| store.dbd.segment(s))
                .ok_or_else(|| Error::Invalid(format!("unload file: segment {seg_no}: segment {} not in {dbd}", safe_name(&sname))))?;
            let sname = sname_str.unwrap();
            if store.dbd.segments[seg].level as usize != level {
                return Err(Error::Invalid(format!("unload file: segment {seg_no}: {sname} at level {level}, the DBD says {}", store.dbd.segments[seg].level)));
            }
            if let Some(why) = crate::export::bad_length(&store.dbd.segments[seg], &data, rt) {
                return Err(Error::Invalid(format!("unload file: segment {seg_no}: {why}")));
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
            if recs.len() >= ld.chunk {
                self.load_chunk(&mut ld, std::mem::take(&mut recs), v2.then(|| std::mem::take(&mut metas)))?;
            }
        }
        self.load_chunk(&mut ld, recs, v2.then_some(metas))?;
        let stats = ld.stats().clone();
        Ok((self.finish_load(ld)?, stats))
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

    /// Replace the contents of a database with `recs` (segments in hierarchic sequence) as
    /// one atomic step; returns the number of segments and their full keys in record order.
    ///
    /// `recs` must be in hierarchic sequence (each root's subtree contiguous, parents before
    /// children) but the roots need not be in key order: the database stores its segments in
    /// key order, so the result equals that of the input sorted by root key (a repeated key
    /// is refused; test `root_keys_out_of_key_order_give_the_contents_of_key_order`).
    ///
    /// The whole input is checked first, with the database untouched: the hierarchic
    /// sequence, parent types, keys (and duplicate keys), index entries. Then the old
    /// segments and the secondary index and logical relationship entries they own, every
    /// key under each prefix of `clear` (other namespaces the reload owns), and the new
    /// segments and entries are written as ONE commit batch. `finish` runs on that batch
    /// after the segments, with their keys, and adds what else belongs to the new
    /// contents (for example subset pointers). Nothing is written when any step fails
    /// (the error is returned and the database is as it was), and a crash before the
    /// commit's log record is durable leaves the old contents, one after leaves the new:
    /// the batch is applied all or nothing (`Db::commit`). The cost is memory: the batch
    /// holds the old keys and the new segments at once, where [`System::load_records`]
    /// commits every `COMMIT_EVERY` segments.
    pub fn replace_records<F>(
        &mut self,
        store: &std::sync::Arc<crate::store::Store>,
        recs: Vec<(usize, Vec<u8>)>,
        rt: Runtime,
        clear: &[Vec<u8>],
        finish: F,
    ) -> Result<(u64, Vec<Vec<u8>>)>
    where
        F: FnOnce(&mut Txn, &[Vec<u8>]) -> Result<()>,
    {
        let opts = LoadOptions { sorted: Some(false), ..LoadOptions::default() };
        let mut ld = self.loader(store, rt, &opts)?;
        ld.keys = true;
        ld.atomic = true;
        self.stage_clear(&mut ld, clear, rt)?;
        self.load_chunk(&mut ld, recs, None)?;
        let keys = std::mem::take(&mut ld.out_keys);
        if let Mode::Txn(txn) = &mut ld.mode {
            finish(txn, &keys)?;
        }
        Ok((self.finish_load(ld)?, keys))
    }

    /// Whether `store`'s database holds any segment.
    pub fn holds_segments(&mut self, store: &std::sync::Arc<crate::store::Store>) -> Result<bool> {
        let pre = store.prefix().to_vec();
        let mut it = self.db_at(store.db_ix).iter(u64::MAX);
        it.seek(&pre)?;
        Ok(it.valid() && it.key().starts_with(&pre))
    }

    /// Check what [`System::replace_records`] would load (hierarchic sequence, parent
    /// types, keys, index entries) without writing anything.
    pub fn check_records(&mut self, store: &std::sync::Arc<crate::store::Store>, recs: Vec<(usize, Vec<u8>)>, rt: Runtime, clear: &[Vec<u8>]) -> Result<u64> {
        let opts = LoadOptions { sorted: Some(false), ..LoadOptions::default() };
        let mut ld = self.loader(store, rt, &opts)?;
        ld.atomic = true;
        self.stage_clear(&mut ld, clear, rt)?;
        self.load_chunk(&mut ld, recs, None)?;
        Ok(ld.n)
    }

    /// Buffer, in the loader's batch, the deletion of everything a replace removes.
    pub(crate) fn stage_clear(&mut self, ld: &mut Loader, clear: &[Vec<u8>], rt: Runtime) -> Result<()> {
        let store = ld.store.clone();
        let dx = store.db_ix;
        let pre = store.prefix().to_vec();
        let mut dels: Vec<Vec<u8>> = vec![];
        let mut idx: Vec<crate::store::IndexWrite> = vec![];
        {
            let lpk = |d: &str, g: &str, ck: &[u8]| self.lp_key(d, g, ck);
            let mut it = self.db_at(dx).iter(u64::MAX);
            it.seek(&pre)?;
            while it.valid() && it.key().starts_with(&pre) {
                // The entries the old segment owns elsewhere go with it.
                let data = store.data(it.value()).to_vec();
                idx.extend(store.index_writes(it.key(), Some(&data), None, rt.charset, &lpk).map_err(Error::Invalid)?);
                dels.push(it.key().to_vec());
                it.next()?;
            }
            for p in clear {
                it.seek(p)?;
                while it.valid() && it.key().starts_with(p) {
                    dels.push(it.key().to_vec());
                    it.next()?;
                }
            }
        }
        if let Mode::Txn(txn) = &mut ld.mode {
            for (k, v) in idx {
                match v {
                    Some(v) => txn.put(&k, &v),
                    None => txn.delete(&k),
                }
            }
            for k in dels {
                txn.delete(&k);
            }
        }
        Ok(())
    }

    fn load_records_meta(
        &mut self,
        store: &std::sync::Arc<crate::store::Store>,
        recs: Vec<(usize, Vec<u8>)>,
        metas: Option<Vec<oliviadb_core::meta::Meta>>,
        rt: Runtime,
        keys: Option<&mut Vec<Vec<u8>>>,
    ) -> Result<u64> {
        let opts = LoadOptions { sorted: Some(false), ..LoadOptions::default() };
        let mut ld = self.loader(store, rt, &opts)?;
        ld.keys = keys.is_some();
        self.load_chunk(&mut ld, recs, metas)?;
        if let Some(k) = keys {
            k.append(&mut ld.out_keys);
        }
        self.finish_load(ld)
    }

    /// Start a streaming load of segments in hierarchic sequence into `store`'s database.
    /// Feed it chunks with [`System::load_chunk`] and end it with [`System::finish_load`];
    /// memory holds the chunk being loaded and the keys of the segments open at each level,
    /// whatever the size of the load.
    pub fn loader(&mut self, store: &std::sync::Arc<crate::store::Store>, rt: Runtime, opts: &LoadOptions) -> Result<Loader> {
        crate::keyorder::admits(store, rt).map_err(Error::Invalid)?;
        let dx = store.db_ix;
        let no_entries = store.indexes.is_empty() && store.lc_links.iter().all(|l| l.is_none());
        // A sorted load of a grouped database writes one run of keys per group (each group
        // has its own namespace, so its keys are in order among themselves).
        let grouped = store.grouped();
        let sorted = match opts.sorted {
            Some(true) if !no_entries => {
                return Err(Error::Invalid(format!(
                    "{}: a sorted load cannot maintain secondary index or logical relationship entries (their keys are not in segment order); load unsorted",
                    store.dbd.name
                )));
            }
            Some(s) => s,
            // With EBCDIC key order the input of a reload need not be in the stored order.
            None => no_entries && store.order.get().is_none(),
        };
        let mode = if sorted {
            let codec = self.meta_codec(dx, None)?;
            let db = self.db_at(dx);
            let bls = if grouped { vec![] } else { vec![(0, Box::new(db.bulk_load_disjoint()?))] };
            Mode::Sorted { bls, ts: db.next_version(), codec }
        } else {
            Mode::Txn(self.data_txn(dx)?)
        };
        Ok(Loader {
            store: store.clone(),
            rt,
            chunk: opts.chunk.max(1),
            stack: vec![],
            last_ord: vec![],
            mode,
            n: 0,
            keys: false,
            out_keys: vec![],
            atomic: false,
            nonplain: std::collections::BTreeSet::new(),
            stats: LoadStats::default(),
            runs: vec![],
        })
    }

    /// Load the next `recs` (hierarchic sequence continues where the last chunk ended).
    /// `metas` gives each record's version header (writer layout and variant) when the
    /// store keeps headers.
    pub fn load_chunk(&mut self, ld: &mut Loader, recs: Vec<(usize, Vec<u8>)>, metas: Option<Vec<oliviadb_core::meta::Meta>>) -> Result<()> {
        let store = ld.store.clone();
        let dx = store.db_ix;
        ld.stats.peak_segments = ld.stats.peak_segments.max(recs.len());
        ld.stats.roots += recs.iter().filter(|r| r.0 == 0).count() as u64;
        ld.stats.chunks += 1;
        let mut chunk_starts = true;
        for (i, (seg, data)) in recs.into_iter().enumerate() {
            let sname =
                store.dbd.segments.get(seg).map(|g| g.name.clone()).ok_or_else(|| Error::Invalid(format!("segment code {} not in the DBD", seg + 1)))?;
            if let Some(why) = crate::export::bad_length(&store.dbd.segments[seg], &data, ld.rt) {
                return Err(Error::Invalid(format!("segment {} of the input: {why}", ld.n + 1)));
            }
            let level = store.dbd.segments[seg].level as usize;
            if ld.stack.len() + 1 < level {
                return Err(Error::Invalid(format!("{sname} at level {level} out of hierarchic sequence")));
            }
            ld.stack.truncate(level - 1);
            ld.last_ord.truncate(level);
            let parent = if level == 1 { store.prefix().to_vec() } else { ld.stack[level - 2].clone() };
            if level > 1 && store.dbd.segments[seg].parent.is_some_and(|p| store.split_last_type(&parent) != Some(p)) {
                return Err(Error::Invalid(format!("{sname} does not follow its parent segment type")));
            }
            let keybytes = store.key_of(seg, &data).to_vec();
            let kp = store.key_prefix(&parent, seg, &keybytes).map_err(Error::Invalid)?;
            let full = if store.schema.types[seg].ordinal {
                while ld.last_ord.len() < level {
                    ld.last_ord.push(HashMap::new());
                }
                let chains = &mut ld.last_ord[level - 1];
                let ord = ordinal_between(chains.get(&kp).map(|v| v.as_slice()), None);
                chains.insert(kp.clone(), ord.clone());
                let mut f = kp;
                f.extend_from_slice(&ord);
                f.push(0);
                f
            } else {
                if let Mode::Txn(txn) = &ld.mode
                    && txn.get(self.db_at(dx), &kp)?.is_some()
                {
                    // Text where every byte of the key is printable ASCII, else its bytes (an EBCDIC
                    // key, a binary one).
                    let key = match std::str::from_utf8(&keybytes) {
                        Ok(t) if t.bytes().all(|b| b == b' ' || b.is_ascii_graphic()) => format!("'{t}'"),
                        _ => format!("X'{}'", keybytes.iter().map(|b| format!("{b:02X}")).collect::<String>()),
                    };
                    let key = oliviadb_core::db::key_text(|| key);
                    return Err(Error::Invalid(format!("segment {} of the input: {sname} key {key} appears twice", ld.n + 1)));
                }
                kp
            };
            let meta = metas.as_ref().and_then(|m| m.get(i)).filter(|_| store.meta);
            let nonplain = !crate::store::is_plain_ascii_key(&keybytes);
            match &mut ld.mode {
                Mode::Txn(txn) => {
                    match meta {
                        Some(m) => txn.put_stored(&full, &m.wrap(&data)),
                        None => txn.put(&full, &data),
                    }
                    if nonplain {
                        txn.put(&store.nonplain_key(seg), &[1]);
                    }
                    let lpk = |d: &str, g: &str, ck: &[u8]| self.lp_key(d, g, ck);
                    for (k, v) in store.index_writes(&full, None, Some(&data), ld.rt.charset, &lpk).map_err(Error::Invalid)? {
                        match v {
                            Some(v) => txn.put(&k, &v),
                            None => txn.delete(&k),
                        }
                    }
                }
                Mode::Sorted { bls, ts, codec } => {
                    if nonplain {
                        ld.nonplain.insert(seg);
                    }
                    use oliviadb_core::meta::ValueCodec;
                    let stored = match (meta, codec) {
                        (Some(m), _) => m.wrap(&data),
                        (None, Some(c)) if c.has_meta(&full) => c.writer_meta(&full).wrap(&data),
                        _ => data,
                    };
                    let db = self.db_at(dx);
                    let (phys, ns) = match db.stored_key(&full) {
                        Some(k) => {
                            let ns = u16::from_be_bytes([k[0], k[1]]);
                            (Some(k), ns)
                        }
                        None => (None, u16::from_be_bytes([full[0], full[1]])),
                    };
                    let at = match bls.iter().position(|(n, _)| *n == ns) {
                        Some(i) => i,
                        None => {
                            bls.push((ns, Box::new(db.bulk_load_disjoint()?)));
                            bls.len() - 1
                        }
                    };
                    let bl = &mut bls[at].1;
                    bl.add(phys.as_deref().unwrap_or(&full), *ts, Some(&stored)).map_err(|e| match e {
                        oliviadb_core::Error::Invalid(m) => {
                            let detail = oliviadb_core::db::key_text(|| m);
                            Error::Invalid(format!(
                                "segment {} of the input ({sname}): the input is not in key order or repeats a key, so it cannot be loaded sorted; load unsorted. Detail: {detail}",
                                ld.n + 1
                            ))
                        }
                        e => Error::Engine(e),
                    })?;
                    ld.stats.peak_bytes = ld.stats.peak_bytes.max(bls[at].1.peak_buffered_bytes());
                }
            }
            if std::mem::take(&mut chunk_starts) {
                ld.runs.push((full.clone(), ld.n));
            }
            if ld.keys {
                ld.out_keys.push(full.clone());
            }
            ld.stack.push(full);
            ld.n += 1;
            if let Mode::Txn(txn) = &mut ld.mode
                && !ld.atomic
                && ld.n.is_multiple_of(COMMIT_EVERY)
            {
                txn.commit(self.db_mut(dx))?;
            }
        }
        Ok(())
    }

    /// End a load: commit what is buffered (or install the sorted tables); returns the
    /// segment count.
    pub fn finish_load(&mut self, mut ld: Loader) -> Result<u64> {
        let dx = ld.store.db_ix;
        match ld.mode {
            Mode::Txn(mut txn) => {
                txn.commit(self.db_mut(dx))?;
            }
            Mode::Sorted { bls, ts, .. } => {
                let wm = self.db_at(dx).gc_watermark();
                for (_, bl) in bls {
                    if let Err(e) = self.db_mut(dx).finish_bulk_load(*bl, ts, wm) {
                        return Err(name_duplicate_key(&ld.store, &ld.runs, ld.n, e));
                    }
                }
                if !ld.nonplain.is_empty() {
                    let mut t = Txn::latest();
                    for seg in &ld.nonplain {
                        t.put(&ld.store.nonplain_key(*seg), &[1]);
                    }
                    t.commit(self.db_mut(dx))?;
                }
            }
        }
        ld.mode = Mode::Txn(Txn::latest());
        Ok(ld.n)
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
        let mut recs: Vec<(usize, Vec<u8>)> =
            self.dataset(ds)?.into_iter().filter(|r| !r.is_empty() && r[0] > 0).map(|r| (r[0] as usize - 1, r[1..].to_vec())).collect();
        // Records given as fixed-length records (`oliviadb_dataset_write`) are padded to one
        // length: what follows a segment (its BYTES, or what its size field says) is not part
        // of it. A record shorter than its segment is refused by the load.
        for (seg, data) in &mut recs {
            let Some(g) = store.dbd.segments.get(*seg) else { continue };
            let len = if !g.is_variable() {
                g.bytes
            } else if let [a, b, ..] = data[..] {
                usize::from(if rt.big_endian { u16::from_be_bytes([a, b]) } else { u16::from_le_bytes([a, b]) }).clamp(2, g.bytes)
            } else {
                continue;
            };
            data.truncate(len);
        }
        self.replace_records(&store, recs, rt, &[], |_, _| Ok(()))?;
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

/// A bulk load refused because the database already holds keys in its range: the error names the segment
/// and key of the first stored one (decoded with the store's key layout) and says what to use instead
/// (issue 613). Any other error is unchanged.
fn name_duplicate_key(store: &crate::store::Store, runs: &[(Vec<u8>, u64)], loaded: u64, e: oliviadb_core::Error) -> Error {
    const MARK: &str = "(first key found: 0x";
    let oliviadb_core::Error::Invalid(m) = &e else { return e.into() };
    let Some((head, tail)) = m.split_once(MARK) else { return e.into() };
    let hex = tail.trim_end_matches(')');
    let key: Option<Vec<u8>> = (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()).collect();
    let mut comps = vec![];
    let Some(key) = key.filter(|k| store.split(k, &mut comps) && !comps.is_empty()) else {
        return Error::Invalid(format!("{} (use --replace to replace the contents)", head.trim_end()));
    };
    let last = comps.last().unwrap();
    let kb = store.key_bytes(&key, last);
    let text = if !kb.is_empty() && kb.iter().all(|b| (0x20..0x7f).contains(b)) {
        format!("{:?}", String::from_utf8_lossy(&kb))
    } else {
        format!("X'{}'", hex_of(&kb))
    };
    // The input's segments are counted by chunk: the last chunk that starts at or before the
    // stored key is where the input reaches it.
    let near = runs.iter().rposition(|(first, _)| first <= &key).map(|i| {
        let to = runs.get(i + 1).map_or(loaded, |r| r.1);
        format!(", which segments {} to {} of the input reach", runs[i].1 + 1, to)
    });
    let name = &store.dbd.segments[last.ty].name;
    let text = oliviadb_core::db::key_text(|| text);
    Error::Invalid(format!(
        "{} already holds a {name} segment in the key range of the load{}: key {text}; use --replace to replace the contents",
        store.dbd.name,
        near.unwrap_or_default()
    ))
}

fn hex_of(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

/// Format a name read from an unload file for an error message: printable ASCII as text,
/// raw/EBCDIC or binary bytes as `x:` hex (OliviaDB/oliviadb-enterprise#46 item 2).
fn safe_name(b: &[u8]) -> String {
    if !b.is_empty() && b.iter().all(|c| (0x20..=0x7E).contains(c)) { String::from_utf8_lossy(b).into_owned() } else { format!("x:{}", hex_of(b)) }
}
/// The next `n` bytes of an unload, `n` as the file says it: memory grows with the bytes that
/// are there, so a damaged length is a short file and not an allocation of its size.
fn read_announced(inp: &mut (impl std::io::Read + ?Sized), n: u32) -> Result<Vec<u8>> {
    let mut v = Vec::new();
    std::io::Read::take(inp, u64::from(n)).read_to_end(&mut v).map_err(io)?;
    if v.len() < n as usize {
        return Err(io(std::io::ErrorKind::UnexpectedEof.into()));
    }
    Ok(v)
}
