// SPDX-License-Identifier: Apache-2.0
//! Before publishing a changed unique declaration (spec/schema.md 4.5), while the
//! server or offline command has exclusive ownership. No writes to the store.
//! Sort tenant-qualified entry digests in bounded runs on anonymous scratch files;
//! neither values nor paths go to scratch. Revisit just the two offending positions
//! for diagnostics. A digest collision can never admit a duplicate.
use oliviadb_core::{Db, layout::Layout, meta::Meta, pathkey};
use oliviadb_memory::{
    crypto::{CryptoError, KeyStore},
    state::{NATIVE, NATIVE_LAYOUTS},
};
use oliviadb_schema::{
    Schema,
    codec::{Codec, key_text},
    ordered::{IndexInfo, pct_encode_into},
};
use std::{
    collections::HashMap,
    fs::File,
    io::{self, BufReader, BufWriter, Read, Seek, Write},
};

type Row = [u8; 40]; // digest, then ordinal in the native range
type Pair = (u64, u64);
const RUN: usize = 65536;

fn next(input: &mut BufReader<File>) -> io::Result<Option<Row>> {
    let mut row = [0; 40];
    if input.read(&mut row[..1])? == 0 {
        return Ok(None);
    }
    input.read_exact(&mut row[1..])?;
    Ok(Some(row))
}

fn merge(left: File, right: File) -> io::Result<File> {
    let (mut l, mut r) = (BufReader::new(left), BufReader::new(right));
    let mut out = BufWriter::new(tempfile::tempfile()?);
    let (mut a, mut b) = (next(&mut l)?, next(&mut r)?);
    while let (Some(x), Some(y)) = (a, b) {
        if x < y {
            out.write_all(&x)?;
            a = next(&mut l)?;
        } else {
            out.write_all(&y)?;
            b = next(&mut r)?;
        }
    }
    if let Some(row) = a.or(b) {
        out.write_all(&row)?;
    }
    io::copy(&mut l, &mut out)?;
    io::copy(&mut r, &mut out)?;
    out.rewind()?;
    out.into_inner().map_err(|e| e.into_error())
}

#[derive(Default)]
struct Runs {
    rows: Vec<Row>,
    levels: Vec<Option<File>>,
}
impl Runs {
    fn add(&mut self, entry: &[u8], pos: u64) -> io::Result<()> {
        let mut row = [0; 40];
        row[..32].copy_from_slice(&oliviadb_core::sha256::digest(entry));
        row[32..].copy_from_slice(&pos.to_be_bytes());
        self.rows.push(row);
        if self.rows.len() == RUN {
            self.spill()?;
        }
        Ok(())
    }
    fn spill(&mut self) -> io::Result<()> {
        self.rows.sort_unstable();
        let mut f = tempfile::tempfile()?;
        f.write_all(self.rows.as_flattened())?;
        f.rewind()?;
        self.rows.clear();
        // Like carrying in binary: at most one run of each power-of-two size.
        for level in &mut self.levels {
            match level.take() {
                Some(other) => f = merge(other, f)?,
                None => {
                    *level = Some(f);
                    return Ok(());
                }
            }
        }
        self.levels.push(Some(f));
        Ok(())
    }
    fn duplicate(mut self) -> io::Result<Option<Pair>> {
        let pair =
            |a: Row, b: Row| (a[..32] == b[..32]).then(|| (u64::from_be_bytes(a[32..].try_into().unwrap()), u64::from_be_bytes(b[32..].try_into().unwrap())));
        if self.levels.is_empty() {
            self.rows.sort_unstable();
            return Ok(self.rows.windows(2).find_map(|w| pair(w[0], w[1])));
        }
        if !self.rows.is_empty() {
            self.spill()?;
        }
        let mut files = self.levels.into_iter().flatten();
        let first = files.next().unwrap();
        let mut input = BufReader::new(files.try_fold(first, merge)?);
        let mut last = None;
        while let Some(row) = next(&mut input)? {
            if let Some(p) = last.and_then(|a| pair(a, row)) {
                return Ok(Some(p));
            }
            last = Some(row);
        }
        Ok(None)
    }
}

#[test]
fn duplicates_across_spills() {
    // Force carries and a partial last run. Integers encoded at fixed
    // width are distinct; repeat 17 only in the final run.
    let mut runs = Runs::default();
    let last = 2 * RUN as u64 + 1;
    for i in 0..last {
        runs.add(&i.to_be_bytes(), i).unwrap();
    }
    runs.add(&17u64.to_be_bytes(), last).unwrap();
    assert_eq!(runs.duplicate().unwrap(), Some((17, last)));
}

fn writer(db: &Db, no: u32) -> Result<Codec, String> {
    let get =
        |kind: &[u8], id: &[u8]| db.get(&[NATIVE_LAYOUTS, kind, id].concat(), u64::MAX).map_err(err)?.ok_or_else(|| format!("missing writer layout {no}"));
    let entry = get(b"d/", &get(b"n/", &no.to_be_bytes())?)?;
    let (layout, _) = Layout::parse(std::str::from_utf8(entry.get(4..).ok_or("short layout entry")?).map_err(err)?).map_err(err)?;
    Codec::new(&layout)
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn nodes(db: &Db, agg: &str, mut visit: impl FnMut(u64, &str, &[u8], &[u8], &[u8]) -> Result<(), String>) -> Result<(), String> {
    let mut it = db.iter(u64::MAX);
    it.seek(NATIVE).map_err(err)?;
    let mut pos = 0;
    while it.valid() && it.key().starts_with(NATIVE) {
        let k = it.key();
        let mut split = k[NATIVE.len()..].splitn(3, |b| *b == 0);
        let tenant = std::str::from_utf8(split.next().unwrap()).map_err(err)?;
        if split.next() == Some(agg.as_bytes()) {
            visit(pos, tenant, split.next().ok_or("short native key")?, k, it.value())?;
            pos += 1;
        }
        it.next().map_err(err)?;
    }
    Ok(())
}

/// A server directory supplies its own key store. A bare tree cannot
/// validate sealed data; fail closed if the scan encounters any.
pub(crate) fn offline(db: &Db, old: &Schema, new: &Schema, dir: &std::path::Path) -> Result<(), String> {
    let sealed = new.indexes.iter().any(|ix| {
        ix.ordered()
            && ix.unique
            && (old.index(&ix.name) != Some(ix) || oliviadb_schema::plan::backfill_changes(old, new, ix))
            && new.aggregate(ix.on.split('/').next().unwrap()).is_some_and(|a| a.subject.is_some())
    });
    let keys = dir.join(crate::backup::SERVER_KEYS);
    let master = dir.join(crate::backup::MASTER_KEY);
    let store = if sealed && keys.is_dir() && master.is_file() { Some(KeyStore::existing(&keys, &master).map_err(err)?) } else { None };
    validate(db, Some(old), new, store.as_ref())
}

/// Validate every new or redefined unique index, and every one over a field whose `backfill`
/// changes (records without a value then have that one), before publishing any change.
pub fn validate(db: &Db, old: Option<&Schema>, new: &Schema, keys: Option<&KeyStore>) -> Result<(), String> {
    let changes = |i: &oliviadb_schema::ir::Index| {
        old.and_then(|o| o.index(&i.name)) != Some(i) || old.is_some_and(|o| oliviadb_schema::plan::backfill_changes(o, new, i))
    };
    for ix in new.indexes.iter().filter(|i| i.ordered() && i.unique && changes(i)) {
        let agg = new.aggregate(ix.on.split('/').next().unwrap()).ok_or("unknown aggregate")?;
        if agg.root.key_format != 2 {
            continue;
        }
        let mut types = vec![];
        agg.root.walk(&agg.name, &mut types);
        let ty = types.iter().position(|(p, _)| p == &ix.on).ok_or("unknown indexed type")?;
        let info = IndexInfo::new(ix, ty, types[ty].1)?;
        let core = oliviadb_schema::core::core_schema(agg, 0)?;
        let cur = Codec::of(types[ty].1)?;
        let mut codecs = HashMap::new();
        let mut runs = Runs::default();
        let key = |body: &[u8], c: &pathkey::Comp| if types[c.ty].1.key.is_empty() { Ok(vec![]) } else { pathkey::typed_key(&core, body, c).map_err(err) };
        let segment = |body: &[u8], c: &pathkey::Comp| -> Result<String, String> {
            let mut out = String::new();
            for (i, (p, v)) in types[c.ty].1.key.iter().zip(key(body, c)?).enumerate() {
                if i > 0 {
                    out.push(',');
                }
                pct_encode_into(&mut out, &key_text(&p.ty, &v));
            }
            if core.types[c.ty].ordinal {
                out.push('~');
                for b in &body[c.key_end..c.end - 1] {
                    out.push_str(&format!("{b:02x}"));
                }
            }
            Ok(out)
        };
        nodes(db, &agg.name, |pos, tenant, body, k, stored| {
            let mut parts = vec![];
            pathkey::split(&core, body, &mut parts).map_err(err)?;
            let last = parts.last().ok_or("empty native path")?;
            if last.ty != ty {
                return Ok(());
            }
            let (meta, h) = Meta::decode(stored).ok_or("native node without writer layout")?;
            let plain;
            let data = if agg.subject.is_some() {
                let keys = keys.ok_or_else(|| format!("unique index {}: deploy with the server to validate encrypted subjects", ix.name))?;
                let id = format!("n:{tenant}:{}:{}", agg.name, segment(body, &parts[0])?);
                plain = match keys.open_for_scan(&id, &stored[h..], k) {
                    Ok(data) => data,
                    Err(CryptoError::Shredded(_)) => return Ok(()),
                    Err(e) => return Err(err(e)),
                };
                &plain[..]
            } else {
                &stored[h..]
            };
            if let std::collections::hash_map::Entry::Vacant(e) = codecs.entry(meta.layout) {
                // The writer's fields by number under the names the index asks for.
                let written = writer(db, meta.layout)?;
                e.insert(cur.follow(&written).unwrap_or(written));
            }
            let codec = &codecs[&meta.layout];
            let mut fields = codec.decode(data)?;
            if cur.id != codec.id {
                cur.backfill_fields(&mut fields);
                fields.extend(cur.defaults_since(codec));
            }
            let mut entry = [tenant.as_bytes(), &[0]].concat();
            if info.encode(&mut entry, &key(body, last)?, &fields)? {
                runs.add(&entry, pos).map_err(err)?;
            }
            Ok(())
        })?;
        if let Some((a, b)) = runs.duplicate().map_err(err)? {
            let mut first = String::new();
            nodes(db, &agg.name, |pos, tenant, body, _, _| {
                if pos != a && pos != b {
                    return Ok(());
                }
                let mut parts = vec![];
                pathkey::split(&core, body, &mut parts).map_err(err)?;
                let mut path = agg.name.clone();
                for (i, c) in parts.iter().enumerate() {
                    if i > 0 {
                        path.push('/');
                        path.push_str(&types[c.ty].1.name);
                    }
                    path.push('/');
                    path.push_str(&segment(body, c)?);
                }
                if pos == b {
                    return Err(format!("unique index {}: duplicate in tenant {tenant}: {first} and {path}", ix.name));
                }
                first = path;
                Ok(())
            })?;
            return Err("duplicate owners changed during schema deployment".into());
        }
    }
    Ok(())
}
