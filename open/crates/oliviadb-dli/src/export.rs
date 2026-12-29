// SPDX-License-Identifier: Apache-2.0
//! JSON export (`spec/schema.md` 4.6): a database as of a version, one JSON document per
//! database record (a root and its dependents, nested), each segment decoded by the layout
//! its writer recorded with that version, else the node type's default valid at the
//! version it was written, else given as its bytes.
//!
//! ```text
//! {"dbd":"CUSTDB","segment":"CUST","layout":"sha256:...","fields":{"CNO":"C001",...},
//!  "children":[{"segment":"ACCT","layout":null,"data":"x:...", ...}]}
//! ```
//!
//! `layout` is the layout's identity (`null`: none); `variant` (1-based) appears when the
//! writer recorded one; `data` (hexadecimal) appears when no layout decodes the segment.

use crate::system::{Error, Result, System};
use oliviadb_core::json::Json;
use std::collections::{BTreeMap, HashMap};
use std::io::Write;

struct Open {
    level: usize,
    obj: BTreeMap<String, Json>,
    children: Vec<Json>,
}

fn close(o: Open) -> Json {
    let mut obj = o.obj;
    if !o.children.is_empty() {
        obj.insert("children".into(), Json::Arr(o.children));
    }
    Json::Obj(obj)
}

impl System {
    /// Write database `dbd` as of version `at` (`u64::MAX`: the latest) as JSON lines, one
    /// per database record; returns the segment count.
    pub fn export_json(&mut self, dbd: &str, at: u64, out: &mut dyn Write) -> Result<u64> {
        self.export_records(dbd, at, out, false)
    }

    /// The text extract of database `dbd` as of version `at` (`oliviadb extract`,
    /// docs/operations.md): a header line `{"oliviadb_extract":1,"dbd":..,"version":".."}`, then
    /// the JSON export's records, each layout's definition on a line of its own
    /// (`{"layout":"sha256:..","definition":{..}}`) before the first record that uses it.
    /// Lossless: a segment whose fields do not give back its bytes exactly (bytes outside
    /// every field, values the field's encoding does not round-trip) also carries `data`,
    /// and one whose length differs from the DBD's carries `length`. [`System::load_text`]
    /// reads it back. Returns the segment count.
    pub fn extract_text(&mut self, dbd: &str, at: u64, out: &mut dyn Write) -> Result<u64> {
        let io = |e: std::io::Error| Error::Invalid(format!("text extract: {e}"));
        let st = self.store(dbd)?;
        let v = if at == u64::MAX { self.db_at(st.db_ix).last_ts() } else { at };
        let mut h = BTreeMap::new();
        h.insert("oliviadb_extract".to_string(), Json::Int(1));
        h.insert("dbd".to_string(), Json::Str(dbd.to_string()));
        h.insert("version".to_string(), Json::Str(v.to_string()));
        out.write_all(Json::Obj(h).canonical().as_bytes()).map_err(io)?;
        out.write_all(b"\n").map_err(io)?;
        self.export_records(dbd, v, out, true)
    }

    fn export_records(&mut self, dbd: &str, at: u64, out: &mut dyn Write, text: bool) -> Result<u64> {
        let io = |e: std::io::Error| Error::Invalid(format!("JSON export: {e}"));
        let st = self.store(dbd)?;
        let ix = st.db_ix;
        let mut layouts: HashMap<u32, Option<crate::registry::LayoutEntry>> = HashMap::new();
        let mut defaults: HashMap<(usize, u64), Option<u32>> = HashMap::new();
        let db = self.db_at(ix);
        let mut it = db.iter(at);
        let pre = st.prefix();
        it.seek(&pre)?;
        let mut comps = vec![];
        let mut stack: Vec<Open> = vec![];
        let mut n = 0u64;
        let mut defined: std::collections::HashSet<u32> = Default::default();
        let emit = |root: Json, out: &mut dyn Write| -> Result<()> {
            out.write_all(root.canonical().as_bytes()).map_err(io)?;
            out.write_all(b"\n").map_err(io)
        };
        while it.valid() && it.key().starts_with(&pre) {
            if !st.split(it.key(), &mut comps) || comps.is_empty() {
                return Err(Error::Engine(oliviadb_core::Error::Corruption("undecodable segment key".into())));
            }
            let ty = comps.last().unwrap().ty;
            let level = comps.len();
            let seg = &st.dbd.segments[ty];
            let meta = st.meta_of(it.value());
            let data = st.data(it.value()).to_vec();
            let mut number = meta.layout;
            if number == 0 && st.meta {
                let v = it.version();
                number = match defaults.get(&(ty, v)) {
                    Some(d) => d.unwrap_or(0),
                    None => {
                        let d = self.default_in(ix, dbd, &seg.name, v)?;
                        defaults.insert((ty, v), d);
                        d.unwrap_or(0)
                    }
                };
            }
            let entry = if number == 0 {
                None
            } else {
                if let std::collections::hash_map::Entry::Vacant(v) = layouts.entry(number) {
                    let Some(e) = self.layout_in(ix, number, u64::MAX)? else {
                        return Err(Error::Engine(oliviadb_core::Error::Corruption(format!(
                            "{dbd}.{}: a version names layout {number}, which the registry does not hold",
                            seg.name
                        ))));
                    };
                    v.insert(Some(e));
                }
                layouts[&number].as_ref()
            };
            let mut obj = BTreeMap::new();
            obj.insert("segment".into(), Json::Str(seg.name.clone()));
            match entry {
                Some(e) => {
                    if text && defined.insert(number) {
                        let mut d = BTreeMap::new();
                        d.insert("layout".to_string(), Json::Str(e.id()));
                        d.insert("definition".to_string(), e.layout.content.clone());
                        out.write_all(Json::Obj(d).canonical().as_bytes()).map_err(io)?;
                        out.write_all(b"\n").map_err(io)?;
                    }
                    obj.insert("layout".into(), Json::Str(e.id()));
                    let fs: BTreeMap<String, Json> = crate::decode::fields(&e.layout, &data, meta.variant).into_iter().collect();
                    if text {
                        if crate::decode::encode(&e.layout, &fs, data.len()).ok().as_deref() != Some(&data[..]) {
                            obj.insert("data".into(), Json::Str(format!("x:{}", data.iter().map(|x| format!("{x:02X}")).collect::<String>())));
                        } else if data.len() != seg.bytes {
                            obj.insert("length".into(), Json::Int(data.len() as i64));
                        }
                    }
                    obj.insert("fields".into(), Json::Obj(fs));
                }
                None => {
                    obj.insert("layout".into(), Json::Null);
                    obj.insert("data".into(), Json::Str(format!("x:{}", data.iter().map(|x| format!("{x:02X}")).collect::<String>())));
                }
            }
            if let Some(v) = meta.variant {
                obj.insert("variant".into(), Json::Int(v as i64));
            }
            while stack.last().is_some_and(|o| o.level >= level) {
                let o = stack.pop().unwrap();
                let j = close(o);
                match stack.last_mut() {
                    Some(p) => p.children.push(j),
                    None => emit(j, out)?,
                }
            }
            if level == 1 {
                obj.insert("dbd".into(), Json::Str(dbd.to_string()));
            }
            stack.push(Open { level, obj, children: vec![] });
            n += 1;
            it.next()?;
        }
        while let Some(o) = stack.pop() {
            let j = close(o);
            match stack.last_mut() {
                Some(p) => p.children.push(j),
                None => emit(j, out)?,
            }
        }
        Ok(n)
    }
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    let h = s.strip_prefix("x:")?;
    (0..h.len()).step_by(2).map(|i| h.get(i..i + 2).and_then(|x| u8::from_str_radix(x, 16).ok())).collect()
}

impl System {
    /// Load a text extract ([`System::extract_text`]) into its database (normally empty):
    /// the layouts it defines are registered (a layout already held keeps its number), each
    /// segment's data is built from its fields by its layout (or taken from `data`), and
    /// the database is loaded as from an unload: keys rebuilt from the data, secondary
    /// indexes and logical-relationship entries rebuilt, every segment recording its
    /// layout and variant. Returns (database, segment count).
    pub fn load_text(&mut self, inp: impl std::io::BufRead, rt: crate::pcb::Runtime) -> Result<(String, u64)> {
        let (dbd, n, _) = self.load_text_with(inp, rt, &crate::unload::LoadOptions::default())?;
        Ok((dbd, n))
    }

    /// As [`System::load_text`], streaming: the extract is read a line at a time and its
    /// segments loaded in chunks of `opts.chunk`, so memory does not grow with the extract.
    /// Also returns what the load held in memory at its largest.
    pub fn load_text_with(
        &mut self,
        inp: impl std::io::BufRead,
        rt: crate::pcb::Runtime,
        opts: &crate::unload::LoadOptions,
    ) -> Result<(String, u64, crate::unload::LoadStats)> {
        self.load_text_mode(inp, rt, opts, None, false)
    }

    /// As [`System::load_text_with`], into an empty database that is to keep EBCDIC key order
    /// ([`System::keep_ebcdic_order`]).
    pub fn load_text_ebcdic_order(
        &mut self,
        inp: impl std::io::BufRead,
        rt: crate::pcb::Runtime,
        opts: &crate::unload::LoadOptions,
    ) -> Result<(String, u64, crate::unload::LoadStats)> {
        self.load_text_mode(inp, rt, opts, None, true)
    }

    /// Replace the contents of the extract's database with the extract, all or nothing
    /// ([`System::replace_records`]'s rule, for a text extract): the whole extract is read
    /// and checked first with the database untouched, then the old segments and the new ones
    /// are written as ONE commit. The database may hold data. The cost is memory: the extract
    /// and the old keys are held at once (the chunked [`System::load_text_with`] holds one
    /// chunk, but loads into an empty database only). An extract with no segment would empty the
    /// database, which is also what a failed export leaves: refused unless `allow_empty`.
    pub fn replace_text(&mut self, inp: impl std::io::BufRead, rt: crate::pcb::Runtime, allow_empty: bool) -> Result<(String, u64)> {
        let opts = crate::unload::LoadOptions { chunk: usize::MAX, sorted: Some(false) };
        let (dbd, n, _) = self.load_text_mode(inp, rt, &opts, Some(allow_empty), false)?;
        Ok((dbd, n))
    }

    fn load_text_mode(
        &mut self,
        inp: impl std::io::BufRead,
        rt: crate::pcb::Runtime,
        opts: &crate::unload::LoadOptions,
        // `Some(allow_empty)`: the extract replaces what the database holds.
        replace: Option<bool>,
        keep_order: bool,
    ) -> Result<(String, u64, crate::unload::LoadStats)> {
        let bad = |line: usize, what: String| Error::Invalid(format!("text extract line {line}: {what}"));
        let mut lines = inp.lines().enumerate();
        let (_, first) = lines.next().ok_or_else(|| Error::Invalid("text extract: empty".into()))?;
        let first = first.map_err(text_read_error)?;
        let h = Json::parse(&first).map_err(|e| bad(1, e.to_string()))?;
        if h.get("oliviadb_extract").and_then(|v| v.as_int()) != Some(1) {
            return Err(bad(1, "not an OliviaDB text extract (no oliviadb_extract:1 header)".into()));
        }
        let dbd = h.get("dbd").and_then(|v| v.as_str()).ok_or_else(|| bad(1, "no dbd".into()))?.to_string();
        if keep_order {
            self.keep_ebcdic_order(&dbd)?;
        }
        let st = self.store(&dbd)?;
        crate::keyorder::admits(&st, rt).map_err(Error::Invalid)?;
        // The layouts the extract defines (registered as they come: a layout already held keeps
        // its number) and the chunk of segments being gathered.
        let mut table: Vec<(u32, oliviadb_core::layout::Layout)> = vec![];
        let mut by_id: HashMap<String, usize> = HashMap::new();
        let mut recs: Vec<(usize, Vec<u8>)> = vec![];
        let mut metas: Vec<oliviadb_core::meta::Meta> = vec![];
        let mut ld: Option<crate::unload::Loader> = None;
        let mut count = 0u64;
        for (i, l) in lines {
            let n = i + 1;
            let l = l.map_err(text_read_error)?;
            if l.trim().is_empty() {
                continue;
            }
            let j = Json::parse_decimals(&l).map_err(|e| bad(n, e.to_string()))?;
            if let Some(def) = j.get("definition") {
                let (layout, _) = oliviadb_core::layout::Layout::from_json(def).map_err(|e| bad(n, e.to_string()))?;
                let id = j.get("layout").and_then(|v| v.as_str()).unwrap_or("");
                if layout.id() != id {
                    return Err(bad(n, format!("layout {id}: its definition has digest {}", layout.id())));
                }
                let entry = self.register_layout(&dbd, &layout.canonical())?;
                by_id.insert(id.to_string(), table.len());
                table.push((entry.number, layout));
                continue;
            }
            if j.get("dbd").and_then(|v| v.as_str()) != Some(dbd.as_str()) {
                return Err(bad(n, format!("a record not of database {dbd}")));
            }
            let mut stack = vec![&j];
            while let Some(o) = stack.pop() {
                let name = o.get("segment").and_then(|v| v.as_str()).ok_or_else(|| bad(n, "a segment without its name".into()))?;
                let si = st.dbd.segment(name).ok_or_else(|| bad(n, format!("segment {name} not in {dbd}")))?;
                let seg = &st.dbd.segments[si];
                let lix = match o.get("layout") {
                    Some(Json::Str(id)) => Some(*by_id.get(id).ok_or_else(|| bad(n, format!("layout {id} used before its definition")))?),
                    _ => None,
                };
                let variant = o.get("variant").and_then(|v| v.as_int()).unwrap_or(0) as u32;
                let data = match (o.get("data").and_then(|v| v.as_str()), lix) {
                    (Some(d), _) => unhex(d).ok_or_else(|| bad(n, format!("{name}: data is not x:hex")))?,
                    (None, Some(x)) => {
                        let fields = match o.get("fields") {
                            Some(Json::Obj(m)) => m.clone(),
                            _ => BTreeMap::new(),
                        };
                        // Looked at before anything is allocated for it.
                        let len = match o.get("length") {
                            None => seg.bytes,
                            Some(v) => v
                                .as_int()
                                .filter(|n| (0..=seg.bytes as i64).contains(n))
                                .ok_or_else(|| bad(n, format!("{name}: length must be 0 to {}", seg.bytes)))? as usize,
                        };
                        crate::decode::encode(&table[x].1, &fields, len).map_err(|e| bad(n, format!("{name}: {e}")))?
                    }
                    (None, None) => return Err(bad(n, format!("{name}: neither a layout nor data"))),
                };
                if let Some(why) = bad_length(seg, &data, rt) {
                    return Err(bad(n, why));
                }
                recs.push((si, data));
                metas.push(oliviadb_core::meta::Meta { layout: lix.map_or(0, |x| table[x].0), variant: (variant != 0).then_some(variant) });
                count += 1;
                if let Some(Json::Arr(c)) = o.get("children") {
                    stack.extend(c.iter().rev());
                }
            }
            // A chunk is closed between database records, so a root's whole record is in one.
            if recs.len() >= opts.chunk.max(1) {
                let l = match &mut ld {
                    Some(l) => l,
                    None => ld.insert(self.loader(&st, rt, opts)?),
                };
                self.load_chunk(l, std::mem::take(&mut recs), Some(std::mem::take(&mut metas)))?;
            }
        }
        let mut l = match ld {
            Some(l) => l,
            None => self.loader(&st, rt, opts)?,
        };
        if let Some(allow_empty) = replace {
            if count == 0 && !allow_empty {
                return Err(Error::Invalid(format!(
                    "text extract: it holds no segment and would empty {dbd} (an export that failed leaves such a file); give --allow-empty to do that"
                )));
            }
            l.atomic = true;
            self.stage_clear(&mut l, &[], rt)?;
        }
        self.load_chunk(&mut l, recs, Some(metas))?;
        let stats = l.stats().clone();
        let n = self.finish_load(l)?;
        if n != count {
            return Err(Error::Invalid(format!("text extract: {count} segments read, {n} loaded")));
        }
        Ok((dbd, n, stats))
    }
}

/// A line of a text extract that cannot be read: bytes that are no UTF-8 text are refused as data; a
/// failure of the operating system is an I/O error, not a refusal (issue 613).
fn text_read_error(e: std::io::Error) -> Error {
    match e.kind() {
        std::io::ErrorKind::InvalidData | std::io::ErrorKind::UnexpectedEof => Error::Invalid(format!("text extract: {e}")),
        _ => Error::Engine(oliviadb_core::Error::Io(e)),
    }
}

/// Why `data` cannot be an occurrence of `seg` (`oliviadb check`, `bad-length`): the length is
/// the DBD's BYTES, or for a variable-length segment what its size field says, at most the
/// maximum and reaching the end of the sequence field (Messages and Codes, Volume 4,
/// GC19-4243-03, "V1", PDF p.157; Database Administration, SC19-3652-04, "How to specify
/// variable-length segments", PDF p.391; OliviaDB/oliviadb#612, #1129, #1216).
pub fn bad_length(seg: &crate::dbd::Segment, data: &[u8], rt: crate::Runtime) -> Option<String> {
    let (name, len) = (&seg.name, data.len());
    if seg.is_variable() {
        if len < 2 || len > seg.bytes {
            return Some(format!("segment {name} holds {len} bytes, the DBD allows 2 to {}", seg.bytes));
        }
        // A program reads as far as the size field says.
        let ll = [data[0], data[1]];
        let ll = if rt.big_endian { u16::from_be_bytes(ll) } else { u16::from_le_bytes(ll) } as usize;
        if ll != len {
            return Some(format!("segment {name} holds {len} bytes, its size field says {ll}"));
        }
        let seq_end = seg.seq_field().map_or(0, |f| f.start + f.len);
        if ll < seq_end {
            return Some(format!("segment {name} holds {len} bytes, which does not reach the end of its sequence field (byte {seq_end})"));
        }
        None
    } else {
        (len != seg.bytes).then(|| format!("segment {name} holds {len} bytes, the DBD says {}", seg.bytes))
    }
}
