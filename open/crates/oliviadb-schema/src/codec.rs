// SPDX-License-Identifier: Apache-2.0
//! Layouts of node types declared in the schema language, and the open decoder and
//! encoder of their bytes (`spec/schema.md` 4.1, "Layouts of the schema language").
//!
//! A declared node type gets one layout (`source.kind = "dsl"`), derived from its
//! fields in field-number order:
//!
//! | logical type | encoding | bytes | JSON value |
//! |---|---|---|---|
//! | `string(n)` | `char(1208)` (UTF-8), padded with spaces | n | string, trailing spaces removed |
//! | `bytes(n)` | `bytes` | n | lower-case hexadecimal string |
//! | `intN`, `uintN` | `binary-be` | N/8 | integer (a string beyond 2^53 - 1) |
//! | `decimal(p,s)` | `packed` (sign nibble C or D), scale s | p/2 + 1 | string `-123.45` |
//! | `date` | `binary-be`, days since 1970-01-01 | 4 | string `YYYY-MM-DD` |
//! | `timestamp` | `binary-be`, microseconds since 1970-01-01T00:00:00Z | 8 | string `YYYY-MM-DDTHH:MM:SS.ffffffZ` |
//! | `bool` | `binary-be` unsigned, 0 or 1 | 1 | true or false |
//! | `float64` | `float-ieee`, big-endian | 8 | number |
//! | `enum` | `char(1208)` of the stored value, padded | longest stored value | the member's name |
//! | `text` | in the tail: varint length, UTF-8 | variable | string |
//! | `ref` | in the tail: varint length, the target's path | variable | string |
//!
//! A node type with optional fields has presence bytes at the end of the fixed area (a set bit:
//! the field has a value; `spec/schema.md` 4.1); an absent field's slot holds the type's default
//! bytes and a `text` or `ref` has the empty tail entry.
//!
//! The fixed fields come first; then, for each `variant on`, an area as long as its
//! longest case, where the fields of the case the discriminator selects lie (zeros
//! otherwise); then the tail of `text` fields, each a varint length and its bytes. Each
//! field of the layout JSON carries its logical type (`"type"`, as in the schema's
//! canonical JSON), so a reader decodes any version by the layout its writer recorded,
//! whatever the schema says now.

use crate::canon::{parse_type_json, type_json};
use crate::ir::{NodeType, Type};
use oliviadb_core::json::Json;
use oliviadb_core::layout::Layout;
use oliviadb_core::typedkey::KeyValue;
use std::collections::BTreeMap;
use std::sync::OnceLock;

/// The CCSID of UTF-8, the character encoding of schema-language layouts.
pub const UTF8: u32 = 1208;

type Obj = BTreeMap<String, Json>;

fn obj(pairs: Vec<(&str, Json)>) -> Json {
    Json::Obj(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

/// The fixed width and encoding of a type, `None` for the tail (`text`, `ref`).
fn shape(t: &Type) -> Result<Option<Shape>, String> {
    Ok(Some(match t {
        // A string of n characters has room for the longest UTF-8 form of n scalar values
        // (RFC 3629: 4 bytes each), spec/schema.md 4.17.
        Type::String { len, chars, .. } => (*len as usize * if *chars { 4 } else { 1 }, format!("char({UTF8})"), 0, false),
        Type::Bytes(n) => (*n as usize, "bytes".into(), 0, false),
        Type::Int { bits, signed } => (*bits as usize / 8, "binary-be".into(), 0, *signed),
        Type::Decimal { precision, scale } => (*precision as usize / 2 + 1, "packed".into(), *scale as u32, true),
        Type::Date => (4, "binary-be".into(), 0, true),
        Type::Timestamp => (8, "binary-be".into(), 0, true),
        Type::Bool => (1, "binary-be".into(), 0, false),
        Type::Float64 => (8, "float-ieee".into(), 0, true),
        Type::Enum(vals) => (vals.iter().map(|v| v.value.len()).max().unwrap_or(0).max(1), format!("char({UTF8})"), 0, false),
        Type::Text | Type::Ref { .. } => return Ok(None),
    }))
}

/// The shape of a fixed field: (length, encoding, scale, signed).
type Shape = (usize, String, u32, bool);

fn field_json(number: u32, name: &str, ty: &Type, offset: usize, (len, enc, scale, signed): Shape, bit: Option<usize>) -> Json {
    let mut o: Obj = BTreeMap::new();
    o.insert("number".into(), Json::Int(number as i64));
    o.insert("name".into(), Json::Str(name.into()));
    o.insert("offset".into(), Json::Int(offset as i64));
    o.insert("length".into(), Json::Int(len as i64));
    o.insert("encoding".into(), Json::Str(enc));
    if scale > 0 {
        o.insert("scale".into(), Json::Int(scale as i64));
    }
    // The layout parser takes fields as signed unless told otherwise.
    if !signed {
        o.insert("signed".into(), Json::Bool(false));
    }
    o.insert("type".into(), type_json(ty));
    if let Some(b) = bit {
        o.insert("optional".into(), Json::Bool(true));
        o.insert("bit".into(), Json::Int(b as i64));
    }
    Json::Obj(o)
}

/// The layout of a declared node type, as JSON without `source` (its identity, `spec/schema.md`
/// 4.2), or why it cannot have one.
pub fn layout_json(n: &NodeType) -> Result<Json, String> {
    let mut fields = vec![];
    let mut tail = vec![];
    let mut off = 0usize;
    let mut common: Vec<_> = n.fields.iter().collect();
    common.sort_by_key(|f| f.number);
    // The optional fields take the bits of the presence bytes in field-number order.
    let bits: BTreeMap<u32, usize> = common.iter().filter(|f| f.optional).enumerate().map(|(i, f)| (f.number, i)).collect();
    for f in common {
        match shape(&f.ty).map_err(|e| format!("{}.{}: {e}", n.name, f.name))? {
            Some(sh) => {
                let len = sh.0;
                fields.push(field_json(f.number, &f.name, &f.ty, off, sh, bits.get(&f.number).copied()));
                off += len;
            }
            None => tail.push(tail_json(f, None, bits.get(&f.number).copied())),
        }
    }
    let mut variants = vec![];
    let mut case_tail = vec![];
    for v in &n.variants {
        let base = off;
        let mut area = 0;
        for c in &v.cases {
            let mut o = base;
            let mut fs = vec![];
            let mut cf: Vec<_> = c.fields.iter().collect();
            cf.sort_by_key(|f| f.number);
            for f in cf {
                let Some(sh) = shape(&f.ty).map_err(|e| format!("{}.{}: {e}", n.name, f.name))? else {
                    // In the tail, present when the case is selected.
                    case_tail.push(tail_json(f, Some((v.discriminator, &c.values)), None));
                    continue;
                };
                let len = sh.0;
                fs.push(field_json(f.number, &f.name, &f.ty, o, sh, None));
                o += len;
            }
            area = area.max(o - base);
            variants.push(obj(vec![
                ("discriminator", Json::Int(v.discriminator as i64)),
                ("values", Json::Arr(c.values.iter().map(|x| Json::Str(x.clone())).collect())),
                ("fields", Json::Arr(fs)),
            ]));
        }
        off += area;
    }
    tail.extend(case_tail);
    let presence = (!bits.is_empty()).then(|| {
        let p = obj(vec![("offset", Json::Int(off as i64)), ("length", Json::Int(bits.len().div_ceil(8) as i64))]);
        off += bits.len().div_ceil(8);
        p
    });
    let mut o: Obj = BTreeMap::new();
    if let Some(p) = presence {
        o.insert("presence".into(), p);
    }
    o.insert("node_type".into(), Json::Str(n.name.clone()));
    o.insert("length".into(), Json::Int(off as i64));
    o.insert("fields".into(), Json::Arr(fields));
    o.insert("variants".into(), Json::Arr(variants));
    if !tail.is_empty() {
        o.insert("tail".into(), Json::Arr(tail));
    }
    Ok(Json::Obj(o))
}

fn tail_json(f: &crate::ir::Field, when: Option<(u32, &[String])>, bit: Option<usize>) -> Json {
    let mut v = vec![
        ("number", Json::Int(f.number as i64)),
        ("name", Json::Str(f.name.clone())),
        ("encoding", Json::Str(format!("char({UTF8})"))),
        ("type", type_json(&f.ty)),
    ];
    if let Some((d, values)) = when {
        v.push(("discriminator", Json::Int(d as i64)));
        v.push(("values", Json::Arr(values.iter().map(|x| Json::Str(x.clone())).collect())));
    }
    if let Some(b) = bit {
        v.push(("optional", Json::Bool(true)));
        v.push(("bit", Json::Int(b as i64)));
    }
    obj(v)
}

/// The source member of a schema-language layout (registry metadata).
pub fn dsl_source(aggregate: &str, type_path: &str, text: &str) -> oliviadb_core::layout::Source {
    oliviadb_core::layout::Source::with_text("dsl", &format!("{aggregate}:{type_path}"), text)
}

#[derive(Debug, Clone)]
struct Slot {
    number: u32,
    name: String,
    offset: usize,
    length: usize,
    scale: u32,
    ty: Type,
    /// The bit of the presence bytes of an optional field.
    bit: Option<usize>,
    /// The name the writer's layout gave the field, where it has another one now.
    was: Option<String>,
    /// The deployed layout has no field of this number: its bytes are passed over.
    gone: bool,
}

#[derive(Debug, Clone)]
struct Case {
    discriminator: u32,
    values: Vec<String>,
    fields: Vec<Slot>,
}

/// Decodes and encodes the data of one node type by one layout of the schema language.
#[derive(Debug, Clone)]
pub struct Codec {
    pub node_type: String,
    /// The layout's registry id (`sha256:...`).
    pub id: String,
    /// The id of the deployed layout, on a [`Codec::follow`] of an older one.
    shown: Option<String>,
    length: usize,
    fixed: Vec<Slot>,
    cases: Vec<Case>,
    tail: Vec<Tail>,
    /// The presence bytes: offset in the fixed area and length.
    presence: Option<(usize, usize)>,
    /// The `backfill` values of the type's required fields, by number (only [`Codec::of`] knows
    /// them: a backfill is not part of a layout): what a version without a value for the field
    /// reads, written while the field was optional or before it existed.
    backfills: Vec<(u32, Json)>,
    placed: OnceLock<(Vec<Placed>, Vec<PlacedCase>)>,
}

/// A variable-length field after the fixed area: `text` or `ref` (the target's path, as
/// text), present when its case is selected (`when`: discriminator and values).
#[derive(Debug, Clone)]
struct Tail {
    number: u32,
    name: String,
    ty: Type,
    when: Option<(u32, Vec<String>)>,
    bit: Option<usize>,
    was: Option<String>,
    gone: bool,
}

/// A field of a layout, as [`Codec::fields`] lists them.
#[derive(Debug, Clone)]
pub struct FieldInfo {
    pub number: u32,
    pub name: String,
    pub ty: Type,
    /// The field belongs to a variant case.
    pub in_case: bool,
    /// The field may have no value.
    pub optional: bool,
}

fn slot(j: &Json, f: &oliviadb_core::layout::Field) -> Result<Slot, String> {
    let ty = j.get("type").ok_or_else(|| format!("field {} has no logical type: not a layout of the schema language", f.name))?;
    let ty = parse_type_json(ty).map_err(|e| format!("field {}: {e}", f.name))?;
    let want = shape(&ty)?.ok_or_else(|| format!("field {}: text at a fixed offset", f.name))?;
    if want.0 != f.length || want.2 != f.scale {
        return Err(format!("field {}: its length or scale does not fit its type", f.name));
    }
    let bit = j.get("bit").and_then(|v| v.as_int()).map(|b| b as usize);
    if j.get("optional").and_then(|v| v.as_bool()) == Some(true) && bit.is_none() {
        return Err(format!("field {}: optional without a presence bit", f.name));
    }
    Ok(Slot { number: f.number, name: f.name.clone(), offset: f.offset, length: f.length, scale: f.scale, ty, bit, was: None, gone: false })
}

impl Codec {
    /// The codec of a layout of the schema language (every field carries its type).
    pub fn new(l: &Layout) -> Result<Codec, String> {
        let cj = &l.content;
        let fj = cj.get("fields").and_then(|v| v.as_arr()).unwrap_or(&[]);
        let fixed = l.fields.iter().zip(fj).map(|(f, j)| slot(j, f)).collect::<Result<Vec<_>, _>>()?;
        let vj = cj.get("variants").and_then(|v| v.as_arr()).unwrap_or(&[]);
        let mut cases = vec![];
        for (v, j) in l.variants.iter().zip(vj) {
            let fj = j.get("fields").and_then(|v| v.as_arr()).unwrap_or(&[]);
            let fields = v.fields.iter().zip(fj).map(|(f, j)| slot(j, f)).collect::<Result<Vec<_>, _>>()?;
            cases.push(Case { discriminator: v.discriminator, values: v.values.clone(), fields });
        }
        let mut tail = vec![];
        for t in cj.get("tail").and_then(|v| v.as_arr()).unwrap_or(&[]) {
            let n = t.get("number").and_then(|v| v.as_int()).ok_or("a tail field without number")?;
            let name = t.get("name").and_then(|v| v.as_str()).ok_or("a tail field without name")?;
            let ty = parse_type_json(t.get("type").ok_or_else(|| format!("tail field {name} without type"))?)?;
            if !matches!(ty, Type::Text | Type::Ref { .. }) || t.get("encoding").and_then(|v| v.as_str()) != Some("char(1208)") {
                return Err(format!("tail field {name}: only text and ref in char(1208) are known"));
            }
            let values = || t.get("values").and_then(|v| v.as_arr()).unwrap_or(&[]).iter().filter_map(|x| x.as_str().map(String::from)).collect();
            let when = t.get("discriminator").and_then(|v| v.as_int()).map(|d| (d as u32, values()));
            let bit = t.get("bit").and_then(|v| v.as_int()).map(|b| b as usize);
            tail.push(Tail { number: n as u32, name: name.to_string(), ty, when, bit, was: None, gone: false });
        }
        let presence = match cj.get("presence") {
            None => None,
            Some(p) => {
                let off = p.get("offset").and_then(|v| v.as_int()).ok_or("presence without offset")? as usize;
                let len = p.get("length").and_then(|v| v.as_int()).ok_or("presence without length")? as usize;
                if off + len > l.length {
                    return Err("the presence bytes lie outside the fixed area".into());
                }
                Some((off, len))
            }
        };
        let bits = fixed.iter().filter_map(|s| s.bit).chain(tail.iter().filter_map(|t| t.bit));
        if bits.clone().max().is_some_and(|m| presence.is_none_or(|(_, len)| m >= len * 8)) {
            return Err("an optional field's presence bit lies outside the presence bytes".into());
        }
        Ok(Codec {
            node_type: l.node_type.clone(),
            id: l.id(),
            shown: None,
            length: l.length,
            fixed,
            cases,
            tail,
            presence,
            backfills: vec![],
            placed: OnceLock::new(),
        })
    }

    /// The codec of a node type's current layout.
    pub fn of(n: &NodeType) -> Result<Codec, String> {
        let (l, _) = Layout::from_json(&layout_json(n)?).map_err(|e| e.to_string())?;
        let mut c = Codec::new(&l)?;
        for f in n.all_fields() {
            if let Some(b) = &f.backfill {
                c.backfills.push((f.number, backfill_value(&f.ty, b).map_err(|e| format!("{}.{}: backfill {b:?}: {e}", n.name, f.name))?));
            }
        }
        Ok(c)
    }

    fn backfill(&self, number: u32) -> Option<&Json> {
        self.backfills.iter().find(|(n, _)| *n == number).map(|(_, v)| v)
    }

    /// Whether a version written with `older` can hold no value for a field that is required
    /// under this layout and has a `backfill`: the field is optional in `older`.
    pub fn backfills_over(&self, older: &Codec) -> bool {
        older.fixed.iter().any(|s| s.bit.is_some() && self.backfill(s.number).is_some())
    }

    /// The number and `backfill` of the field this layout calls `name`, when a version written
    /// with one of `written` can hold no value for it: the field is optional there, or not there.
    /// What an index over the field holds then depends on the backfill. Null for a field that is
    /// optional here and was required in between: a version older than it read the type's
    /// default then, and none now.
    pub fn backfill_read(&self, written: &[&Codec], name: &str) -> Option<(u32, &Json)> {
        let s = self.fixed.iter().find(|s| s.name == name)?;
        let v = match self.backfill(s.number) {
            Some(v) => v,
            None => {
                let of = |w: &Codec| w.fixed.iter().find(|o| o.number == s.number).map(|o| o.bit.is_some());
                let was_required = s.bit.is_some() && written.iter().any(|w| of(w) == Some(false)) && written.iter().any(|w| of(w).is_none());
                return was_required.then_some((s.number, &Json::Null));
            }
        };
        let has = |w: &&&Codec| w.fixed.iter().any(|o| o.number == s.number && o.bit.is_none());
        (!written.iter().all(|w| has(&w))).then_some((s.number, v))
    }

    /// The fields a version written with an older layout read as under this one: a null of a
    /// field that is required here and has a `backfill` becomes the backfill value.
    pub fn backfill_fields(&self, fields: &mut [(String, Json)]) {
        if self.backfills.is_empty() {
            return;
        }
        for (k, v) in fields.iter_mut() {
            if matches!(v, Json::Null)
                && let Some(b) = self.fixed.iter().find(|s| s.name == *k).and_then(|s| self.backfill(s.number))
            {
                *v = b.clone();
            }
        }
    }

    /// `data` (written with this layout) with the backfill value of `cur` in every field that is
    /// absent and required under `cur`, its presence bit set; `None` when nothing is absent.
    pub fn backfill_bytes(&self, cur: &Codec, data: &[u8]) -> Result<Option<Vec<u8>>, String> {
        let Some((off, _)) = self.presence else { return Ok(None) };
        let mut out: Option<Vec<u8>> = None;
        for s in &self.fixed {
            let (Some(b), Some(v)) = (s.bit, cur.backfill(s.number)) else { continue };
            if self.present(data, Some(b)) {
                continue;
            }
            let d = out.get_or_insert_with(|| data.to_vec());
            encode_value(&s.ty, s.scale, v, &mut d[s.offset..s.offset + s.length]).map_err(|e| format!("{}.{}: backfill: {e}", self.node_type, s.name))?;
            d[off + b / 8] |= 1 << (b % 8);
        }
        Ok(out)
    }

    /// Whether an optional field has a value in `data` (a required field always has one).
    fn present(&self, data: &[u8], bit: Option<usize>) -> bool {
        match (bit, self.presence) {
            (Some(b), Some((off, _))) => data.get(off + b / 8).is_some_and(|x| x >> (b % 8) & 1 == 1),
            _ => true,
        }
    }

    /// Whether a conditional tail field's case is selected by `data`'s fixed area.
    fn tail_selected(&self, t: &Tail, data: &[u8]) -> Result<bool, String> {
        let Some((d, values)) = &t.when else { return Ok(true) };
        let s = self.fixed.iter().find(|s| s.number == *d).ok_or("a variant's discriminator is not a fixed field")?;
        Ok(values.contains(&raw_text(&data[s.offset..s.offset + s.length])?))
    }

    /// The cases whose discriminator value is in the fixed area of `data`.
    fn selected<'a>(&'a self, data: &[u8]) -> Result<Vec<&'a Case>, String> {
        let mut out = vec![];
        for c in &self.cases {
            let d = self.fixed.iter().find(|s| s.number == c.discriminator).ok_or("a variant's discriminator is not a fixed field")?;
            let stored = raw_text(&data[d.offset..d.offset + d.length])?;
            if c.values.contains(&stored) {
                out.push(c);
            }
        }
        Ok(out)
    }

    /// The fields of a node's data, in field-number order (a variant's after the common
    /// ones, `text` fields last).
    pub fn decode(&self, data: &[u8]) -> Result<Vec<(String, Json)>, String> {
        let bad = |m: String| format!("{} ({}): {m}", self.node_type, self.id);
        if data.len() < self.length {
            return Err(bad(format!("{} bytes, the layout has {}", data.len(), self.length)));
        }
        let mut out = vec![];
        for s in self.fixed.iter().filter(|s| !s.gone) {
            if !self.present(data, s.bit) {
                out.push((s.name.clone(), Json::Null));
                continue;
            }
            out.push((s.name.clone(), decode_value(&s.ty, s.scale, &data[s.offset..s.offset + s.length]).map_err(|e| bad(format!("{}: {e}", s.name)))?));
        }
        for c in self.selected(data).map_err(bad)? {
            for s in c.fields.iter().filter(|s| !s.gone) {
                out.push((s.name.clone(), decode_value(&s.ty, s.scale, &data[s.offset..s.offset + s.length]).map_err(|e| bad(format!("{}: {e}", s.name)))?));
            }
        }
        let mut p = self.length;
        for t in &self.tail {
            if !self.tail_selected(t, data).map_err(bad)? {
                continue;
            }
            let name = &t.name;
            let n = oliviadb_core::codec::get_varint(data, &mut p).map_err(|_| bad(format!("{name}: truncated")))? as usize;
            let b = data.get(p..p.saturating_add(n)).ok_or_else(|| bad(format!("{name}: truncated")))?;
            if t.gone {
            } else if !self.present(data, t.bit) {
                out.push((name.clone(), Json::Null));
            } else {
                out.push((name.clone(), Json::Str(String::from_utf8(b.to_vec()).map_err(|_| bad(format!("{name}: not UTF-8")))?)));
            }
            p += n;
        }
        if p != data.len() {
            return Err(bad(format!("{} bytes after the last field", data.len() - p)));
        }
        Ok(out)
    }

    /// The data of a node from its fields (by name). Every common field and every field
    /// of the case the discriminator selects must be given, and nothing else.
    pub fn encode(&self, fields: &BTreeMap<String, Json>) -> Result<Vec<u8>, String> {
        let mut data = vec![0u8; self.length];
        let mut used = 0;
        let get = |name: &str| fields.get(name).ok_or_else(|| format!("{}: field {name} missing", self.node_type));
        let mut set_bits: Vec<usize> = vec![];
        for s in &self.fixed {
            let slot = &mut data[s.offset..s.offset + s.length];
            if let Some(b) = s.bit {
                // An optional field: missing or null is absent (its slot holds the type's default).
                match fields.get(&s.name) {
                    None | Some(Json::Null) => {
                        used += usize::from(fields.contains_key(&s.name));
                        encode_value(&s.ty, s.scale, &default_value(&s.ty), slot).map_err(|e| format!("{}.{}: {e}", self.node_type, s.name))?;
                    }
                    Some(v) => {
                        encode_value(&s.ty, s.scale, v, slot).map_err(|e| format!("{}.{}: {e}", self.node_type, s.name))?;
                        set_bits.push(b);
                        used += 1;
                    }
                }
                continue;
            }
            let v = get(&s.name)?;
            if matches!(v, Json::Null) {
                return Err(format!("{}.{}: the field is required; null is not a value of it", self.node_type, s.name));
            }
            encode_value(&s.ty, s.scale, v, slot).map_err(|e| format!("{}.{}: {e}", self.node_type, s.name))?;
            used += 1;
        }
        for c in self.selected(&data)? {
            for s in &c.fields {
                encode_value(&s.ty, s.scale, get(&s.name)?, &mut data[s.offset..s.offset + s.length])
                    .map_err(|e| format!("{}.{}: {e}", self.node_type, s.name))?;
                used += 1;
            }
        }
        for t in &self.tail {
            if !self.tail_selected(t, &data[..self.length])? {
                continue;
            }
            let name = &t.name;
            if let Some(b) = t.bit {
                match fields.get(name) {
                    None | Some(Json::Null) => {
                        used += usize::from(fields.contains_key(name));
                        oliviadb_core::codec::put_varint(&mut data, 0);
                        continue;
                    }
                    Some(_) => set_bits.push(b),
                }
            }
            let v = get(name)?;
            if matches!(v, Json::Null) {
                return Err(format!("{}.{name}: the field is required; null is not a value of it", self.node_type));
            }
            let Json::Str(t) = v else { return Err(format!("{}.{name}: a string expected", self.node_type)) };
            oliviadb_core::codec::put_varint(&mut data, t.len() as u64);
            data.extend_from_slice(t.as_bytes());
            used += 1;
        }
        if let Some((off, _)) = self.presence {
            for b in set_bits {
                data[off + b / 8] |= 1 << (b % 8);
            }
        }
        if used != fields.len() {
            let known: Vec<&str> = self.names().collect();
            if let Some(x) = fields.keys().find(|k| !known.contains(&k.as_str())) {
                return Err(format!("{}: no field {x}", self.node_type));
            }
            // The given field that no selected case holds: the one that is wrong (not the first
            // field of any case, which may be the right one).
            let mut chosen: Vec<&str> = self.fixed.iter().map(|s| s.name.as_str()).collect();
            for c in self.selected(&data)? {
                chosen.extend(c.fields.iter().map(|s| s.name.as_str()));
            }
            for t in &self.tail {
                if self.tail_selected(t, &data[..self.length])? {
                    chosen.push(t.name.as_str());
                }
            }
            let x = fields.keys().find(|k| !chosen.contains(&k.as_str())).unwrap_or_else(|| fields.keys().next().unwrap());
            return Err(format!("{}: field {x} belongs to a variant case the discriminator does not select", self.node_type));
        }
        Ok(data)
    }

    /// Every field name of the layout.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.fixed
            .iter()
            .filter(|s| !s.gone)
            .map(|s| s.name.as_str())
            .chain(self.cases.iter().flat_map(|c| c.fields.iter().filter(|s| !s.gone).map(|s| s.name.as_str())))
            .chain(self.tail.iter().filter(|t| !t.gone).map(|t| t.name.as_str()))
    }

    /// Every field of the layout with its number and type.
    pub fn fields(&self) -> Vec<FieldInfo> {
        let mut v: Vec<FieldInfo> = self
            .fixed
            .iter()
            .filter(|s| !s.gone)
            .map(|s| FieldInfo { number: s.number, name: s.name.clone(), ty: s.ty.clone(), in_case: false, optional: s.bit.is_some() })
            .collect();
        v.extend(self.cases.iter().flat_map(|c| {
            c.fields.iter().filter(|s| !s.gone).map(|s| FieldInfo {
                number: s.number,
                name: s.name.clone(),
                ty: s.ty.clone(),
                in_case: true,
                optional: s.bit.is_some(),
            })
        }));
        v.extend(self.tail.iter().filter(|t| !t.gone).map(|t| FieldInfo {
            number: t.number,
            name: t.name.clone(),
            ty: t.ty.clone(),
            in_case: t.when.is_some(),
            optional: t.bit.is_some(),
        }));
        v
    }

    /// `older` (the layout a version was written with) as it reads under this, the deployed
    /// layout of its type: every field by its number under the name it has now, and a field
    /// this layout does not have passed over (`spec/schema.md` 4.22). The bytes are read where
    /// the writer put them. `None` when every field of `older` is here under its name.
    pub fn follow(&self, older: &Codec) -> Option<Codec> {
        if self.id == older.id {
            return None;
        }
        let names: BTreeMap<u32, String> = self.fields().into_iter().map(|f| (f.number, f.name)).collect();
        if older.fields().iter().all(|f| names.get(&f.number) == Some(&f.name)) {
            return None;
        }
        let mut c = older.clone();
        c.shown = Some(self.id.clone());
        c.placed = OnceLock::new();
        let follow = |number: u32, name: &mut String, was: &mut Option<String>, gone: &mut bool| match names.get(&number) {
            Some(now) if now != name => *was = Some(std::mem::replace(name, now.clone())),
            Some(_) => {}
            None => *gone = true,
        };
        for s in c.fixed.iter_mut().chain(c.cases.iter_mut().flat_map(|k| k.fields.iter_mut())) {
            follow(s.number, &mut s.name, &mut s.was, &mut s.gone);
        }
        for t in &mut c.tail {
            follow(t.number, &mut t.name, &mut t.was, &mut t.gone);
        }
        Some(c)
    }

    /// Whether a version written with `older` holds, for the field this layout calls `name`,
    /// what a reader that goes by names would not find: the field under another name, or another
    /// field under this one.
    pub fn renamed_since(&self, older: &Codec, name: &str) -> bool {
        let now = self.fields().into_iter().find(|f| f.name == name).map(|f| f.number);
        older.fields().into_iter().any(|f| (Some(f.number) == now) != (f.name == name))
    }

    /// The layout id an answer with this codec's names carries.
    pub fn shown_id(&self) -> &str {
        self.shown.as_deref().unwrap_or(&self.id)
    }

    /// Under a [`Codec::follow`]: the writer's name of the field that is `name` now.
    pub fn written_name<'a>(&'a self, name: &'a str) -> &'a str {
        let fixed = self.fixed.iter().chain(self.cases.iter().flat_map(|c| c.fields.iter()));
        fixed
            .filter(|s| !s.gone && s.name == name)
            .find_map(|s| s.was.as_deref())
            .or_else(|| self.tail.iter().filter(|t| !t.gone && t.name == name).find_map(|t| t.was.as_deref()))
            .unwrap_or(name)
    }

    /// Under a [`Codec::follow`]: where the bytes of the fields passed over lie, for a reader
    /// that is handed the node's bytes and must not be handed theirs.
    pub fn gone_at(&self) -> Vec<FieldAt> {
        let fixed = self.fixed.iter().chain(self.cases.iter().flat_map(|c| c.fields.iter())).filter(|s| s.gone);
        fixed
            .map(|s| FieldAt::Fixed { offset: s.offset, length: s.length, scale: s.scale, ty: s.ty.clone(), presence: self.presence_of(s.bit) })
            .chain(self.tail.iter().enumerate().filter(|(_, t)| t.gone).map(|(i, t)| FieldAt::Tail(i, self.presence_of(t.bit))))
            .collect()
    }

    /// The fields of this layout that `older` (an earlier layout of the type) does not
    /// have, each with null, its `backfill` or its type's default: what a version written with `older` reads
    /// as under this layout, and what a change of it adds.
    pub fn defaults_since(&self, older: &Codec) -> Vec<(String, Json)> {
        let had: Vec<u32> = older.fields().iter().map(|f| f.number).collect();
        self.fields().into_iter().filter(|f| !had.contains(&f.number)).map(|f| (f.name.clone(), self.unwritten_value(&f))).collect()
    }

    /// What a version written before the field `f` of this layout existed reads for it: null
    /// when the field is optional, its `backfill` when it has one, else the type's default
    /// ([`default_value`]).
    fn unwritten_value(&self, f: &FieldInfo) -> Json {
        if f.optional {
            return Json::Null;
        }
        self.backfill(f.number).cloned().unwrap_or_else(|| default_value(&f.ty))
    }

    /// [`Codec::defaults_since`] for one field, by its number.
    pub fn default_of(&self, number: u32) -> Option<Json> {
        self.fields().into_iter().find(|f| f.number == number).map(|f| self.unwritten_value(&f))
    }
}

/// The value a required field without a `backfill` has in a version written before the field
/// existed (`spec/schema.md` 4.5): an empty string, zero, false, the first member of an enum, 1970-01-01 for a date
/// and 1970-01-01T00:00:00Z for a timestamp, bytes of zeros, an empty reference.
pub fn default_value(t: &Type) -> Json {
    match t {
        Type::String { .. } | Type::Text | Type::Ref { .. } => Json::Str(String::new()),
        Type::Bytes(n) => Json::Str("00".repeat(*n as usize)),
        Type::Int { .. } => Json::Int(0),
        Type::Decimal { scale, .. } => Json::Str(decimal_text(0, *scale as u32)),
        Type::Date => Json::Str(date_text(0)),
        Type::Timestamp => Json::Str(timestamp_text(0)),
        Type::Bool => Json::Bool(false),
        Type::Float64 => Json::Num("0.0".into()),
        Type::Enum(v) => Json::Str(v.first().map(|x| x.name.clone()).unwrap_or_default()),
    }
}

/// A `backfill` (the value's text form, `spec/schema.md` 7) as the JSON value of its type, or
/// why it is not one: `"0"` for an integer, `"12.50"` for a decimal, `"2000-01-01"` for a date,
/// `"false"` for a bool, a member's name for an enum. Checked against the type's encoder.
pub fn backfill_value(ty: &Type, text: &str) -> Result<Json, String> {
    let v = match ty {
        Type::Int { .. } => int_json(text.parse::<i128>().map_err(|_| format!("{text:?} is not an integer"))?),
        Type::Bool => match text {
            "true" => Json::Bool(true),
            "false" => Json::Bool(false),
            _ => return Err(format!("{text:?} is not true or false")),
        },
        Type::Float64 => {
            text.parse::<f64>().ok().filter(|f| f.is_finite()).ok_or_else(|| format!("{text:?} is not a number"))?;
            Json::Num(text.to_string())
        }
        _ => Json::Str(text.to_string()),
    };
    // The value as a node that stores it shows it (`12.5` in a decimal of scale 2 as `12.50`).
    if let Some((len, _, scale, _)) = shape(ty)? {
        let mut b = vec![0u8; len];
        encode_value(ty, scale, &v, &mut b)?;
        return decode_value(ty, scale, &b);
    }
    Ok(v)
}

fn raw_text(b: &[u8]) -> Result<String, String> {
    let s = std::str::from_utf8(b).map_err(|_| "not UTF-8".to_string())?;
    Ok(s.trim_end_matches(' ').to_string())
}

/// An integer as JSON: a number up to 2^53 - 1 in magnitude, else its decimal string
/// (`docs/network-api.md`: clients with doubles would round it).
pub fn int_json(v: i128) -> Json {
    if v.unsigned_abs() < (1u128 << 53) { Json::Int(v as i64) } else { Json::Str(v.to_string()) }
}

/// `cur + delta` for a field of type `ty` (a relative update, `docs/network-api.md`):
/// integers and decimals exactly (a decimal delta with more fraction digits than the
/// field's scale is refused; the sum's range is checked when it is encoded), `float64` in
/// binary floating point. Other types are refused.
pub fn add_value(ty: &Type, cur: &Json, delta: &Json) -> Result<Json, String> {
    let text = |v: &Json| -> Result<String, String> {
        match v {
            Json::Int(i) => Ok(i.to_string()),
            Json::Str(s) | Json::Num(s) => Ok(s.clone()),
            _ => Err("a number expected".into()),
        }
    };
    match ty {
        Type::Int { .. } => {
            let sum = json_int(cur)?.checked_add(json_int(delta)?).ok_or("the sum overflows")?;
            Ok(int_json(sum))
        }
        Type::Decimal { scale, .. } => {
            // 38 digits: the widest unscaled value; the field's precision is checked by
            // the encoder.
            let a = parse_decimal(&text(cur)?, 38, *scale as u32)?;
            let d = parse_decimal(&text(delta)?, 38, *scale as u32)?;
            let sum = a.checked_add(d).ok_or("the sum overflows")?;
            Ok(Json::Str(decimal_text(sum, *scale as u32)))
        }
        Type::Float64 => {
            let f = |v: &Json| -> Result<f64, String> { text(v)?.parse::<f64>().map_err(|_| "a number expected".to_string()) };
            let sum = f(cur)? + f(delta)?;
            if !sum.is_finite() {
                return Err("the sum is not finite".into());
            }
            Ok(Json::Num(sum.to_string()))
        }
        _ => Err("only integer, decimal and float64 fields take a relative update".into()),
    }
}

/// Compare two values of a field of type `ty` (a precondition on a field's value,
/// `docs/network-api.md`, `check`): integers and decimals by number (a decimal with more
/// fraction digits than the field's scale is refused), `float64` as binary floating point,
/// strings, dates and timestamps by their text (both in the form the node shows them), a
/// boolean, an enum member, bytes or a reference only by equality: `None` for the order of
/// those: the answer is (equal, order), the order `None` there, so that the caller refuses `gt`,
/// `ge`, `lt` and `le` on them.
pub fn compare_value(ty: &Type, a: &Json, b: &Json) -> Result<(bool, Option<std::cmp::Ordering>), String> {
    let text = |v: &Json| -> Result<String, String> {
        match v {
            Json::Int(i) => Ok(i.to_string()),
            Json::Str(s) | Json::Num(s) => Ok(s.clone()),
            Json::Bool(x) => Ok(x.to_string()),
            _ => Err("a scalar value expected".into()),
        }
    };
    let ord = match ty {
        Type::Int { .. } => Some(json_int(a)?.cmp(&json_int(b)?)),
        Type::Decimal { scale, .. } => Some(parse_decimal(&text(a)?, 38, *scale as u32)?.cmp(&parse_decimal(&text(b)?, 38, *scale as u32)?)),
        Type::Float64 => {
            let f = |v: &Json| -> Result<f64, String> { text(v)?.parse::<f64>().map_err(|_| "a number expected".to_string()) };
            f(a)?.partial_cmp(&f(b)?)
        }
        Type::String { .. } | Type::Text => Some(text(a)?.cmp(&text(b)?)),
        // Dates and timestamps are compared as the days and instants they are, not as text
        // (`...05Z` sorts after `...05.311754Z` as text), and a value that is not one is refused.
        Type::Date => Some(parse_date(&text(a)?)?.cmp(&parse_date(&text(b)?)?)),
        Type::Timestamp => Some(parse_timestamp_cmp(&text(a)?)?.cmp(&parse_timestamp_cmp(&text(b)?)?)),
        Type::Bool | Type::Enum(_) | Type::Bytes(_) | Type::Ref { .. } => return Ok((text(a)? == text(b)?, None)),
    };
    Ok((ord == Some(std::cmp::Ordering::Equal), ord))
}

pub fn decimal_text(unscaled: i128, scale: u32) -> String {
    let neg = unscaled < 0;
    let digits = unscaled.unsigned_abs().to_string();
    let s = scale as usize;
    let body = if s == 0 {
        digits
    } else {
        let d = format!("{digits:0>width$}", width = s + 1);
        format!("{}.{}", &d[..d.len() - s], &d[d.len() - s..])
    };
    if neg { format!("-{body}") } else { body }
}

/// Days since 1970-01-01 of a civil date (proleptic Gregorian).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The civil date of a day number.
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

pub fn date_text(days: i64) -> String {
    let mut s = Vec::with_capacity(10);
    push_date(&mut s, days);
    String::from_utf8(s).expect("ASCII")
}

/// Appends `n` as `width` decimal digits (`n` < 10^width).
fn push_digits(s: &mut Vec<u8>, mut n: u32, width: usize) {
    let mut b = [b'0'; 10];
    for i in (0..width).rev() {
        b[i] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    s.extend_from_slice(&b[..width]);
}

/// `YYYY-MM-DD` of a day number, written without the formatting machinery (a timestamp in a
/// path or a field is written for every node read); years outside 0..=9999 as `format!`
/// writes them.
fn push_date(s: &mut Vec<u8>, days: i64) {
    let (y, m, d) = civil_from_days(days);
    if (0..=9999).contains(&y) {
        push_digits(s, y as u32, 4);
    } else {
        s.extend_from_slice(format!("{y:04}").as_bytes());
    }
    s.push(b'-');
    push_digits(s, m, 2);
    s.push(b'-');
    push_digits(s, d, 2);
}

pub fn parse_date(s: &str) -> Result<i64, String> {
    let bad = || format!("{s:?} is not a date (YYYY-MM-DD)");
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return Err(bad());
    }
    let n = |r: std::ops::Range<usize>| s.get(r).filter(|x| x.bytes().all(|c| c.is_ascii_digit())).and_then(|x| x.parse::<u32>().ok()).ok_or_else(bad);
    let (y, m, d) = (n(0..4)? as i64, n(5..7)?, n(8..10)?);
    if !(1..=12).contains(&m) || d < 1 || d > days_in_month(y, m) {
        return Err(bad());
    }
    Ok(days_from_civil(y, m, d))
}

/// An instant to compare: [`parse_timestamp`], but with a fraction of up to 9 digits (the
/// microseconds, then the nanoseconds as a second part), as ISO 8601 (RFC 3339 5.6) allows any
/// number of fraction digits.
pub fn parse_timestamp_cmp(s: &str) -> Result<(i64, u32), String> {
    if let Some(dot) = s.find('.') {
        let digits = s[dot + 1..].bytes().take_while(u8::is_ascii_digit).count();
        if digits > 6 {
            if digits > 9 {
                return Err(format!("{s:?}: a fraction of at most 9 digits"));
            }
            let (keep, extra) = (&s[dot + 1..dot + 7], &s[dot + 7..dot + 1 + digits]);
            let micros = parse_timestamp(&format!("{}{keep}{}", &s[..dot + 1], &s[dot + 1 + digits..]))?;
            let nanos = format!("{extra:0<3}").parse::<u32>().map_err(|_| format!("{s:?} is not a timestamp"))?;
            return Ok((micros, nanos));
        }
    }
    Ok((parse_timestamp(s)?, 0))
}

pub fn timestamp_text(micros: i64) -> String {
    let mut s = Vec::with_capacity(27);
    push_timestamp(&mut s, micros);
    String::from_utf8(s).expect("ASCII")
}

/// [`timestamp_text`], appended.
fn push_timestamp(s: &mut Vec<u8>, micros: i64) {
    let days = micros.div_euclid(86_400_000_000);
    let rem = micros.rem_euclid(86_400_000_000);
    let (h, mi, sec, f) = (rem / 3_600_000_000, rem / 60_000_000 % 60, rem / 1_000_000 % 60, rem % 1_000_000);
    push_date(s, days);
    s.push(b'T');
    push_digits(s, h as u32, 2);
    s.push(b':');
    push_digits(s, mi as u32, 2);
    s.push(b':');
    push_digits(s, sec as u32, 2);
    s.push(b'.');
    push_digits(s, f as u32, 6);
    s.push(b'Z');
}

/// RFC 3339 date-time: `YYYY-MM-DDTHH:MM:SS[.fraction](Z|+HH:MM|-HH:MM)`, to
/// microseconds since the epoch (a fraction finer than microseconds is refused).
pub fn parse_timestamp(s: &str) -> Result<i64, String> {
    let bad = || format!("{s:?} is not a timestamp (YYYY-MM-DDTHH:MM:SS[.ffffff]Z)");
    // ASCII only, so that the fixed positions below are character boundaries.
    if !s.is_ascii() || s.len() < 20 || !matches!(s.as_bytes()[10], b'T' | b't') {
        return Err(bad());
    }
    let days = parse_date(&s[..10]).map_err(|_| bad())?;
    let t = &s[11..];
    let b = t.as_bytes();
    if b.len() < 9 || b[2] != b':' || b[5] != b':' {
        return Err(bad());
    }
    let n = |x: &str| if x.len() == 2 && x.bytes().all(|c| c.is_ascii_digit()) { x.parse::<i64>().map_err(|_| bad()) } else { Err(bad()) };
    let (h, mi, sec) = (n(&t[0..2])?, n(&t[3..5])?, n(&t[6..8])?);
    if h > 23 || mi > 59 || sec > 59 {
        return Err(bad());
    }
    let mut rest = &t[8..];
    let mut frac = 0i64;
    if let Some(r) = rest.strip_prefix('.') {
        let k = r.bytes().take_while(|c| c.is_ascii_digit()).count();
        if k == 0 || k > 6 {
            return Err(format!("{s:?}: a fraction of 1 to 6 digits (microseconds)"));
        }
        frac = r[..k].parse::<i64>().map_err(|_| bad())? * 10i64.pow(6 - k as u32);
        rest = &r[k..];
    }
    let offset = match rest {
        "Z" | "z" => 0,
        o if o.len() == 6 && (o.starts_with('+') || o.starts_with('-')) && o.as_bytes()[3] == b':' => {
            let (oh, om) = (n(&o[1..3])?, n(&o[4..6])?);
            if oh > 23 || om > 59 {
                return Err(bad());
            }
            let v = (oh * 60 + om) * 60_000_000;
            if o.starts_with('+') { v } else { -v }
        }
        _ => return Err(bad()),
    };
    let micros = days * 86_400_000_000 + ((h * 60 + mi) * 60 + sec) * 1_000_000 + frac - offset;
    // Normalised to UTC the value must still be a year the text form writes with four digits
    // (0001..9999): a value the server returns can then be written back (issue 125).
    let (lo, hi) = (parse_date("0001-01-01").map_err(|_| bad())? * 86_400_000_000, (parse_date("9999-12-31").map_err(|_| bad())? + 1) * 86_400_000_000 - 1);
    if micros < lo || micros > hi {
        return Err(format!("{s:?} is outside 0001-01-01T00:00:00Z to 9999-12-31T23:59:59.999999Z in UTC"));
    }
    Ok(micros)
}

/// A decimal's text (`-12.5`, `3`, `0.25`) as the unscaled integer at `scale`; more
/// fraction digits than the scale, or more digits than `precision`, are refused.
pub fn parse_decimal(s: &str, precision: u32, scale: u32) -> Result<i128, String> {
    let (neg, body) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let (ip, fp) = body.split_once('.').unwrap_or((body, ""));
    if (ip.is_empty() && fp.is_empty()) || !ip.bytes().chain(fp.bytes()).all(|c| c.is_ascii_digit()) {
        return Err(format!("{s:?} is not a decimal number"));
    }
    if fp.len() > scale as usize {
        return Err(format!("{s:?} has more than {scale} fraction digits"));
    }
    let digits = format!("{ip}{fp:0<width$}", width = scale as usize);
    let digits = digits.trim_start_matches('0');
    if digits.len() > precision as usize {
        return Err(format!("{s:?} has more than {precision} digits"));
    }
    let v: i128 = if digits.is_empty() { 0 } else { digits.parse().map_err(|_| format!("{s:?} is too large"))? };
    Ok(if neg { -v } else { v })
}

pub fn packed_decode(b: &[u8]) -> Result<i128, String> {
    let mut v: i128 = 0;
    for (i, &x) in b.iter().enumerate() {
        let (hi, lo) = (x >> 4, x & 15);
        if hi > 9 {
            return Err(format!("packed digit {hi:X}"));
        }
        v = v * 10 + hi as i128;
        if i + 1 < b.len() {
            if lo > 9 {
                return Err(format!("packed digit {lo:X}"));
            }
            v = v * 10 + lo as i128;
        } else {
            return match lo {
                0xC | 0xF | 0xA | 0xE => Ok(v),
                0xD | 0xB => Ok(-v),
                s => Err(format!("packed sign {s:X}")),
            };
        }
    }
    Err("empty packed field".into())
}

fn packed_encode(v: i128, out: &mut [u8]) -> Result<(), String> {
    let digits = v.unsigned_abs().to_string();
    let n = out.len() * 2 - 1;
    if digits.len() > n {
        return Err(format!("{v} needs more than {n} digits"));
    }
    let mut nib: Vec<u8> = vec![0; n - digits.len()];
    nib.extend(digits.bytes().map(|c| c - b'0'));
    nib.push(if v < 0 { 0xD } else { 0xC });
    for (i, o) in out.iter_mut().enumerate() {
        *o = (nib[2 * i] << 4) | nib[2 * i + 1];
    }
    Ok(())
}

pub fn be_int(b: &[u8], signed: bool) -> i128 {
    let mut v: i128 = if signed && b.first().is_some_and(|x| x & 0x80 != 0) { -1 } else { 0 };
    for &x in b {
        v = (v << 8) | x as i128;
    }
    v
}

/// A fixed field's value from its bytes (the layout table at the top of this module).
pub fn decode_value(ty: &Type, scale: u32, b: &[u8]) -> Result<Json, String> {
    Ok(match ty {
        Type::String { .. } => Json::Str(raw_text(b)?),
        Type::Bytes(_) => Json::Str(b.iter().map(|x| format!("{x:02x}")).collect()),
        Type::Int { signed, .. } => int_json(be_int(b, *signed)),
        Type::Decimal { .. } => Json::Str(decimal_text(packed_decode(b)?, scale)),
        Type::Date => Json::Str(date_text(be_int(b, true) as i64)),
        Type::Timestamp => Json::Str(timestamp_text(be_int(b, true) as i64)),
        Type::Bool => match b {
            [0] => Json::Bool(false),
            [1] => Json::Bool(true),
            _ => return Err(format!("bool byte {:02X}", b[0])),
        },
        Type::Float64 => {
            let f = f64::from_be_bytes(b.try_into().map_err(|_| "float64 of another length")?);
            if !f.is_finite() {
                return Err("a float64 that is not finite".into());
            }
            Json::Num(format!("{f:?}"))
        }
        Type::Enum(vals) => {
            let stored = raw_text(b)?;
            Json::Str(
                vals.iter().find(|v| v.value == stored).map(|v| v.name.clone()).ok_or_else(|| format!("stored value {stored:?} is no member of the enum"))?,
            )
        }
        Type::Text | Type::Ref { .. } => return Err("not a fixed field".into()),
    })
}

/// An integer from JSON: a number, or a string of digits.
pub fn json_int(v: &Json) -> Result<i128, String> {
    match v {
        Json::Int(i) => Ok(*i as i128),
        Json::Str(s) | Json::Num(s) => s.parse::<i128>().map_err(|_| format!("{s:?} is not an integer")),
        _ => Err("an integer expected".into()),
    }
}

fn put_be(v: i128, signed: bool, out: &mut [u8]) -> Result<(), String> {
    let bits = out.len() as u32 * 8;
    let (lo, hi) = if signed { (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1) } else { (0, (1i128 << bits) - 1) };
    if v < lo || v > hi {
        return Err(format!("{v} is outside {lo}..={hi}"));
    }
    let b = v.to_be_bytes();
    out.copy_from_slice(&b[16 - out.len()..]);
    Ok(())
}

fn put_text(s: &str, out: &mut [u8]) -> Result<(), String> {
    if s.len() > out.len() {
        return Err(format!("{} bytes of UTF-8, at most {}", s.len(), out.len()));
    }
    out.fill(b' ');
    out[..s.len()].copy_from_slice(s.as_bytes());
    Ok(())
}

fn str_of(v: &Json) -> Result<&str, String> {
    v.as_str().ok_or_else(|| "a string expected".to_string())
}

fn encode_value(ty: &Type, scale: u32, v: &Json, out: &mut [u8]) -> Result<(), String> {
    match ty {
        Type::String { len, chars: true, .. } => {
            let s = str_of(v)?;
            let n = s.chars().count();
            if n > *len as usize {
                return Err(format!("{n} characters, at most {len}"));
            }
            put_text(s, out)
        }
        Type::String { .. } => put_text(str_of(v)?, out),
        Type::Bytes(n) => {
            let h = str_of(v)?;
            let b = unhex(h)?;
            if b.len() != *n as usize {
                return Err(format!("{} bytes, bytes({n}) wants {n}", b.len()));
            }
            out.copy_from_slice(&b);
            Ok(())
        }
        Type::Int { signed, .. } => put_be(json_int(v)?, *signed, out),
        Type::Decimal { precision, .. } => {
            let text = match v {
                Json::Int(i) => i.to_string(),
                Json::Str(s) | Json::Num(s) => s.clone(),
                _ => return Err("a decimal (string or number) expected".into()),
            };
            packed_encode(parse_decimal(&text, *precision as u32, scale)?, out)
        }
        Type::Date => put_be(parse_date(str_of(v)?)? as i128, true, out),
        Type::Timestamp => put_be(parse_timestamp(str_of(v)?)? as i128, true, out),
        Type::Bool => {
            out[0] = v.as_bool().ok_or("true or false expected")? as u8;
            Ok(())
        }
        Type::Float64 => {
            let f: f64 = match v {
                Json::Int(i) => *i as f64,
                Json::Num(s) => s.parse().map_err(|_| format!("{s:?} is not a number"))?,
                _ => return Err("a number expected".into()),
            };
            if !f.is_finite() {
                return Err("a finite number expected".into());
            }
            out.copy_from_slice(&f.to_be_bytes());
            Ok(())
        }
        Type::Enum(vals) => {
            let n = str_of(v)?;
            let m = vals
                .iter()
                .find(|x| x.name == n)
                .ok_or_else(|| format!("{n:?} is no member ({})", vals.iter().map(|x| x.name.as_str()).collect::<Vec<_>>().join(", ")))?;
            put_text(&m.value, out)
        }
        Type::Text | Type::Ref { .. } => Err("not a fixed field".into()),
    }
}

pub fn unhex(h: &str) -> Result<Vec<u8>, String> {
    oliviadb_core::sha256::unhex(h).ok_or_else(|| format!("{h:?} is not hexadecimal bytes"))
}

/// A key part's value from the text of a path component (percent-decoded).
pub fn key_from_text(ty: &Type, s: &str) -> Result<KeyValue, String> {
    Ok(match ty {
        Type::String { .. } | Type::Text => KeyValue::Str(s.to_string()),
        Type::Enum(vals) => KeyValue::Str(vals.iter().find(|v| v.name == s).map(|v| v.value.clone()).ok_or_else(|| format!("{s:?} is no member of the enum"))?),
        Type::Bytes(n) => {
            let b = unhex(s)?;
            if b.len() != *n as usize {
                return Err(format!("{s:?}: bytes({n}) wants {n} bytes"));
            }
            KeyValue::Bytes(b)
        }
        Type::Int { signed: true, bits } => {
            let v: i128 = s.parse().map_err(|_| format!("{s:?} is not an integer"))?;
            let m = 1i128 << (bits - 1);
            if v < -m || v >= m {
                return Err(format!("{s:?} is outside int{bits}"));
            }
            KeyValue::Int(v)
        }
        Type::Int { signed: false, bits } => {
            let v: u128 = s.parse().map_err(|_| format!("{s:?} is not an unsigned integer"))?;
            if *bits < 128 && v >> bits != 0 {
                return Err(format!("{s:?} is outside uint{bits}"));
            }
            KeyValue::Uint(v)
        }
        Type::Decimal { precision, scale } => KeyValue::Int(parse_decimal(s, *precision as u32, *scale as u32)?),
        Type::Date => KeyValue::Int(parse_date(s)? as i128),
        Type::Timestamp => KeyValue::Int(parse_timestamp(s)? as i128),
        Type::Bool => KeyValue::Bool(match s {
            "true" => true,
            "false" => false,
            _ => return Err(format!("{s:?} is not true or false")),
        }),
        Type::Float64 => KeyValue::Float(s.parse::<f64>().ok().filter(|f| f.is_finite()).ok_or_else(|| format!("{s:?} is not a finite number"))?),
        Type::Ref { .. } => KeyValue::Str(s.to_string()),
    })
}

/// A key part's value from JSON (a request body): strings as in paths, numbers too.
pub fn key_from_json(ty: &Type, v: &Json) -> Result<KeyValue, String> {
    match (ty, v) {
        (Type::Bool, Json::Bool(b)) => Ok(KeyValue::Bool(*b)),
        (_, Json::Str(s)) | (_, Json::Num(s)) => key_from_text(ty, s),
        (_, Json::Int(i)) => key_from_text(ty, &i.to_string()),
        _ => Err("a key value is a string, a number or a bool".into()),
    }
}

/// A key part's value as JSON (as fields are shown).
pub fn key_json(ty: &Type, v: &KeyValue) -> Json {
    match (ty, v) {
        (Type::Enum(vals), KeyValue::Str(s)) => Json::Str(vals.iter().find(|x| x.value == *s).map_or_else(|| s.clone(), |x| x.name.clone())),
        (Type::Decimal { scale, .. }, KeyValue::Int(i)) => Json::Str(decimal_text(*i, *scale as u32)),
        (Type::Date, KeyValue::Int(i)) => Json::Str(date_text(*i as i64)),
        (Type::Timestamp, KeyValue::Int(i)) => Json::Str(timestamp_text(*i as i64)),
        (_, KeyValue::Int(i)) => int_json(*i),
        (_, KeyValue::Uint(u)) => int_json(*u as i128),
        (_, KeyValue::Float(f)) => Json::Num(format!("{f:?}")),
        (_, KeyValue::Bool(b)) => Json::Bool(*b),
        (_, KeyValue::Bytes(b)) => Json::Str(b.iter().map(|x| format!("{x:02x}")).collect()),
        (_, KeyValue::Str(s)) => Json::Str(s.clone()),
    }
}

/// A key part's value as path text (the inverse of [`key_from_text`]).
pub fn key_text(ty: &Type, v: &KeyValue) -> String {
    match key_json(ty, v) {
        Json::Str(s) | Json::Num(s) => s,
        Json::Int(i) => i.to_string(),
        Json::Bool(b) => b.to_string(),
        o => o.canonical(),
    }
}

/// Why an aggregate cannot be served natively, if it cannot.
pub fn unservable(a: &crate::ir::Aggregate) -> Option<String> {
    let mut all = vec![];
    a.root.walk(&a.name, &mut all);
    for (p, n) in &all {
        if n.key_format != 2 && !n.key.is_empty() {
            return Some(format!("{p}: only node types with typed (format 2) keys are served natively; format 1 is the DL/I format"));
        }
        if !n.refs.is_empty() {
            return Some(format!("{p}: ref statements (relationships without a field) are not served natively; declare a ref field"));
        }
        if let Err(e) = layout_json(n) {
            return Some(e);
        }
    }
    if a.root.key.is_empty() {
        return Some(format!("{}: a root needs a key", a.name));
    }
    if let Some(s) = &a.subject
        && (a.root.key.len() != 1 || a.root.key[0].name != *s || a.root.twins != crate::ir::Twins::Unique)
    {
        return Some(format!("{}: subject {s} must be the root's (unique, one-part) key: the subject's key seals the whole record", a.name));
    }
    None
}

// ---- JSON written straight from a node's data ----
//
// A read writes each node's fields as JSON text. Decoding them first into `Json` values
// costs a `String` per field name and one or more per value; for a dossier of 200 nodes that
// was the largest stage of the read (docs/benchmarks.md, "The cost per node, stage by
// stage"). For a layout whose fields lie at places that do not depend on the data (no
// variant cases, no conditional tail fields) the reader finds each field's place once
// ([`Codec::fields_at`]) and writes each value from its bytes ([`write_json`]): the same text
// that [`Codec::decode`] and serde_json's writer give (the server's tests compare the two).

/// Where a field of a plain layout ([`Codec::is_plain`]) lies in a node's data.
#[derive(Debug, Clone)]
pub enum FieldAt {
    /// In the fixed area; `presence` for an optional field: the byte of the presence bytes
    /// and the mask of its bit (a set bit: the field has a value).
    Fixed { offset: usize, length: usize, scale: u32, ty: Type, presence: Option<(usize, u8)> },
    /// The n-th field of the tail (`text`, `ref`), with its `presence` as above.
    Tail(usize, Option<(usize, u8)>),
}

impl FieldAt {
    /// The presence byte and mask of an optional field.
    pub fn presence(&self) -> Option<(usize, u8)> {
        match self {
            FieldAt::Fixed { presence, .. } | FieldAt::Tail(_, presence) => *presence,
        }
    }

    /// Whether the field has a value in a node's fixed area `data` (a required field always has).
    pub fn is_present(&self, data: &[u8]) -> bool {
        self.presence().is_none_or(|(i, m)| data.get(i).is_some_and(|b| b & m != 0))
    }
}

impl Codec {
    /// Whether every field lies at a place that does not depend on the data: no variant
    /// cases and no conditional tail fields.
    pub fn is_plain(&self) -> bool {
        self.cases.is_empty() && self.tail.iter().all(|t| t.when.is_none())
    }

    /// The fields of a plain layout in the order [`Codec::decode`] returns them, each with
    /// its place; `None` for a layout that is not plain.
    pub fn fields_at(&self) -> Option<Vec<(String, FieldAt)>> {
        if !self.is_plain() {
            return None;
        }
        let mut v: Vec<(String, FieldAt)> = self
            .fixed
            .iter()
            .filter(|s| !s.gone)
            .map(|s| {
                (s.name.clone(), FieldAt::Fixed { offset: s.offset, length: s.length, scale: s.scale, ty: s.ty.clone(), presence: self.presence_of(s.bit) })
            })
            .collect();
        v.extend(self.tail.iter().enumerate().filter(|(_, t)| !t.gone).map(|(i, t)| (t.name.clone(), FieldAt::Tail(i, self.presence_of(t.bit)))));
        Some(v)
    }

    /// The byte of the presence bytes and the mask of an optional field's bit.
    fn presence_of(&self, bit: Option<usize>) -> Option<(usize, u8)> {
        let (b, (off, _)) = (bit?, self.presence?);
        Some((off + b / 8, 1 << (b % 8)))
    }

    /// The tail fields of a plain layout's `data`, in order, into `out` (cleared first);
    /// the same checks of the data's length as [`Codec::decode`].
    pub fn tail_of<'a>(&self, data: &'a [u8], out: &mut Vec<&'a [u8]>) -> Result<(), String> {
        out.clear();
        let bad = |m: String| format!("{} ({}): {m}", self.node_type, self.id);
        if data.len() < self.length {
            return Err(bad(format!("{} bytes, the layout has {}", data.len(), self.length)));
        }
        let mut p = self.length;
        for t in &self.tail {
            let name = &t.name;
            let n = oliviadb_core::codec::get_varint(data, &mut p).map_err(|_| bad(format!("{name}: truncated")))? as usize;
            out.push(data.get(p..p.saturating_add(n)).ok_or_else(|| bad(format!("{name}: truncated")))?);
            p += n;
        }
        if p != data.len() {
            return Err(bad(format!("{} bytes after the last field", data.len() - p)));
        }
        Ok(())
    }

    /// A field's value as [`Codec::decode`] gives it (`tails` from [`Codec::tail_of`]).
    pub fn decode_at(&self, at: &FieldAt, data: &[u8], tails: &[&[u8]]) -> Result<Json, String> {
        let bad = |m: String| format!("{} ({}): {m}", self.node_type, self.id);
        if !at.is_present(data) {
            return Ok(Json::Null);
        }
        match at {
            FieldAt::Fixed { offset, length, scale, ty, .. } => decode_value(ty, *scale, &data[*offset..*offset + *length]).map_err(bad),
            FieldAt::Tail(i, _) => Ok(Json::Str(String::from_utf8(tails[*i].to_vec()).map_err(|_| bad("a text field that is not UTF-8".into()))?)),
        }
    }

    /// A field's value written as JSON text into `out`: the text serde_json writes for the
    /// value [`Codec::decode_at`] gives. False, with nothing written, for `float64` (the
    /// caller writes [`Codec::decode_at`]'s value as it writes any number).
    pub fn write_json(&self, at: &FieldAt, data: &[u8], tails: &[&[u8]], out: &mut Vec<u8>) -> Result<bool, String> {
        let bad = |m: String| format!("{} ({}): {m}", self.node_type, self.id);
        if !at.is_present(data) {
            out.extend_from_slice(b"null");
            return Ok(true);
        }
        let (ty, scale, b) = match at {
            FieldAt::Tail(i, _) => {
                let t = std::str::from_utf8(tails[*i]).map_err(|_| bad("a text field that is not UTF-8".into()))?;
                write_json_str(out, t);
                return Ok(true);
            }
            FieldAt::Fixed { offset, length, scale, ty, .. } => (ty, *scale, &data[*offset..*offset + *length]),
        };
        match ty {
            Type::String { .. } => write_json_str(out, raw_str(b).map_err(bad)?),
            Type::Bytes(_) => {
                const HEX: &[u8; 16] = b"0123456789abcdef";
                out.push(b'"');
                for &x in b {
                    out.push(HEX[(x >> 4) as usize]);
                    out.push(HEX[(x & 15) as usize]);
                }
                out.push(b'"');
            }
            Type::Int { signed, .. } => {
                // int_json: a number below 2^53 in magnitude, else its digits as a string.
                let v = be_int(b, *signed);
                let quote = v.unsigned_abs() >= (1u128 << 53);
                if quote {
                    out.push(b'"');
                }
                push_int(out, v);
                if quote {
                    out.push(b'"');
                }
            }
            Type::Decimal { .. } => {
                out.push(b'"');
                push_decimal(out, packed_decode(b).map_err(bad)?, scale);
                out.push(b'"');
            }
            Type::Date => {
                out.push(b'"');
                push_date(out, be_int(b, true) as i64);
                out.push(b'"');
            }
            Type::Timestamp => {
                out.push(b'"');
                push_timestamp(out, be_int(b, true) as i64);
                out.push(b'"');
            }
            Type::Bool => match b {
                [0] => out.extend_from_slice(b"false"),
                [1] => out.extend_from_slice(b"true"),
                _ => return Err(bad(format!("bool byte {:02X}", b[0]))),
            },
            Type::Float64 => return Ok(false),
            Type::Enum(vals) => {
                let stored = raw_str(b).map_err(bad)?;
                let m = vals.iter().find(|v| v.value == stored).ok_or_else(|| bad(format!("stored value {stored:?} is no member of the enum")))?;
                write_json_str(out, &m.name);
            }
            Type::Text | Type::Ref { .. } => return Err(bad("not a fixed field".into())),
        }
        Ok(true)
    }
}

/// [`raw_text`], borrowed.
fn raw_str(b: &[u8]) -> Result<&str, String> {
    Ok(std::str::from_utf8(b).map_err(|_| "not UTF-8".to_string())?.trim_end_matches(' '))
}

/// A field of a layout as the native protocol's type descriptor gives it
/// (spec/native-protocol.md section 5): its place in a node's data.
#[derive(Debug, Clone)]
pub struct Placed {
    pub number: u32,
    pub name: String,
    pub ty: Type,
    /// In the tail (`offset` is then the index among the tail fields).
    pub tail: bool,
    pub offset: usize,
    pub length: usize,
    pub scale: u32,
    /// An optional field: the byte of the presence bytes in the fixed area and the bit in it
    /// (0 least significant); a set bit means the field has a value.
    pub presence: Option<(usize, u8)>,
}

/// A variant case of a layout: its discriminator field, the stored values that select it,
/// its fields.
#[derive(Debug, Clone)]
pub struct PlacedCase {
    pub discriminator: u32,
    pub values: Vec<String>,
    pub fields: Vec<Placed>,
}

impl Codec {
    /// The length of the fixed area (the common fields and the variants' areas).
    pub fn fixed_len(&self) -> usize {
        self.length
    }

    /// Every field with its place: the common fixed fields and the unconditional and
    /// conditional tail fields in order, then the variant cases with their fields.
    pub fn placed(&self) -> (Vec<Placed>, Vec<PlacedCase>) {
        let slot = |s: &Slot| Placed {
            number: s.number,
            name: s.name.clone(),
            ty: s.ty.clone(),
            tail: false,
            offset: s.offset,
            length: s.length,
            scale: s.scale,
            presence: self.presence.zip(s.bit).map(|((off, _), b)| (off + b / 8, (b % 8) as u8)),
        };
        let mut v: Vec<Placed> = self.fixed.iter().filter(|s| !s.gone).map(slot).collect();
        v.extend(self.tail.iter().enumerate().filter(|(_, t)| !t.gone).map(|(i, t)| Placed {
            number: t.number,
            name: t.name.clone(),
            ty: t.ty.clone(),
            tail: true,
            offset: i,
            length: 0,
            scale: 0,
            presence: self.presence.zip(t.bit).map(|((off, _), b)| (off + b / 8, (b % 8) as u8)),
        }));
        let cases = self
            .cases
            .iter()
            .map(|c| PlacedCase { discriminator: c.discriminator, values: c.values.clone(), fields: c.fields.iter().filter(|s| !s.gone).map(slot).collect() })
            .collect();
        (v, cases)
    }

    /// The same placement data as [`Self::placed`], borrowed from this immutable layout.
    /// Useful when the same layout describes rows across many requests.
    pub fn placed_ref(&self) -> (&[Placed], &[PlacedCase]) {
        let (fields, cases) = self.placed.get_or_init(|| self.placed());
        (fields, cases)
    }

    /// A field's default ([`Codec::defaults_since`]) as layout bytes of its type: what a
    /// reader of the native protocol's rows decodes like any stored field.
    pub fn default_bytes(&self, number: u32) -> Option<Vec<u8>> {
        let f = self.fields().into_iter().find(|f| f.number == number)?;
        if f.optional {
            // Absent: the descriptor's empty default (`spec/native-protocol.md` 5).
            return Some(vec![]);
        }
        let v = self.unwritten_value(&f);
        match shape(&f.ty).ok()? {
            Some((len, _, scale, _)) => {
                let mut b = vec![0u8; len];
                encode_value(&f.ty, scale, &v, &mut b).ok()?;
                Some(b)
            }
            // Text and references: their default is the empty string, as stored in a tail.
            None => Some(vec![0]),
        }
    }
}

/// The logical type as a descriptor names it: the schema's type text (`decimal(18,2)`), or
/// the canonical JSON of an enum or a reference (members and stored values, target).
pub fn type_name(t: &Type) -> String {
    crate::canon::type_text(t).unwrap_or_else(|| crate::canon::type_json(t).canonical())
}

/// Appends an integer's decimal digits.
fn push_int(out: &mut Vec<u8>, v: i128) {
    if v < 0 {
        out.push(b'-');
    }
    let mut n = v.unsigned_abs();
    let mut b = [0u8; 40];
    let mut i = b.len();
    loop {
        i -= 1;
        b[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    out.extend_from_slice(&b[i..]);
}

/// [`decimal_text`], appended.
fn push_decimal(out: &mut Vec<u8>, unscaled: i128, scale: u32) {
    if unscaled < 0 {
        out.push(b'-');
    }
    let mut n = unscaled.unsigned_abs();
    // Digits from the right, at least scale + 1 of them (zeros before the point).
    let mut b = [0u8; 80];
    let mut i = b.len();
    let s = scale as usize;
    let mut count = 0;
    while n > 0 || count <= s {
        if s > 0 && count == s {
            i -= 1;
            b[i] = b'.';
        }
        i -= 1;
        b[i] = b'0' + (n % 10) as u8;
        n /= 10;
        count += 1;
    }
    out.extend_from_slice(&b[i..]);
}

/// A JSON string, escaped as serde_json escapes (`"`, `\\`, `\b`, `\f`, `\n`, `\r`, `\t`,
/// other control characters as `\u00xx` with lower-case digits; everything else as is).
pub fn write_json_str(out: &mut Vec<u8>, s: &str) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push(b'"');
    let b = s.as_bytes();
    let mut start = 0;
    for (i, &c) in b.iter().enumerate() {
        let esc: &[u8] = match c {
            b'"' => b"\\\"",
            b'\\' => b"\\\\",
            0x08 => b"\\b",
            0x0C => b"\\f",
            b'\n' => b"\\n",
            b'\r' => b"\\r",
            b'\t' => b"\\t",
            0..=0x1F => {
                out.extend_from_slice(&b[start..i]);
                out.extend_from_slice(b"\\u00");
                out.push(HEX[(c >> 4) as usize]);
                out.push(HEX[(c & 15) as usize]);
                start = i + 1;
                continue;
            }
            _ => continue,
        };
        out.extend_from_slice(&b[start..i]);
        out.extend_from_slice(esc);
        start = i + 1;
    }
    out.extend_from_slice(&b[start..]);
    out.push(b'"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates() {
        // Hand-checked: 2000-03-01 is day 11017 (30 years of 365 days, 7 leap days to
        // 2000, Jan 31 + Feb 29 days in 2000); 1969-12-31 is day -1.
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 30 * 365 + 7 + 31 + 29);
        assert_eq!(days_from_civil(1969, 12, 31), -1);
        for d in [-800_000i64, -1, 0, 59, 11_017, 20_000, 2_932_896] {
            let (y, m, dd) = civil_from_days(d);
            assert_eq!(days_from_civil(y, m, dd), d);
        }
        assert!(parse_date("2023-02-29").is_err());
        assert_eq!(parse_date("2024-02-29").unwrap(), days_from_civil(2024, 2, 29));
        assert_eq!(parse_timestamp("1970-01-01T00:00:01.5Z").unwrap(), 1_500_000);
        assert_eq!(parse_timestamp("1970-01-01T01:00:00+01:00").unwrap(), 0);
        assert_eq!(timestamp_text(-1), "1969-12-31T23:59:59.999999Z");
        assert!(parse_timestamp("1970-01-01T00:00:00.1234567Z").is_err());
    }

    /// Refs OliviaDB/oliviadb#305. The expected order is that of the instants (RFC 3339), which
    /// the text form does not give: `...05Z` is before `...05.311754Z`'s second boundary.
    #[test]
    fn dates_and_timestamps_compare_as_instants_not_as_text() {
        use std::cmp::Ordering::*;
        let s = |x: &str| Json::Str(x.into());
        let ts = |a: &str, b: &str| compare_value(&Type::Timestamp, &s(a), &s(b)).map(|r| r.1);
        // Stored text with a fraction against a bound without one.
        assert_eq!(ts("2026-12-15T15:03:05.311754Z", "2026-12-15T15:03:05Z").unwrap(), Some(Greater));
        assert_eq!(ts("2026-12-15T15:03:06.220000Z", "2026-12-15T15:03:06Z").unwrap(), Some(Greater));
        // An offset is an instant: 16:03:06+01:00 is 15:03:06Z.
        assert_eq!(ts("2026-12-15T15:03:06.000000Z", "2026-12-15T16:03:06+01:00").unwrap(), Some(Equal));
        assert_eq!(ts("2026-12-15T15:03:05.5Z", "2026-12-15T16:03:06+01:00").unwrap(), Some(Less));
        // Any fraction length up to nanoseconds.
        assert_eq!(ts("2026-12-15T15:03:05.123456Z", "2026-12-15T15:03:05.123456789Z").unwrap(), Some(Less));
        assert!(ts("2026-12-15T15:03:05Z", "banana").is_err());
        let d = |a: &str, b: &str| compare_value(&Type::Date, &s(a), &s(b)).map(|r| r.1);
        assert_eq!(d("2026-12-15", "2026-12-16").unwrap(), Some(Less));
        assert!(d("2026-12-15", "banana").is_err());
        assert!(d("2026-12-15", "2026-13-01").is_err());
    }

    #[test]
    fn decimals() {
        assert_eq!(parse_decimal("12.5", 5, 2).unwrap(), 1250);
        assert_eq!(parse_decimal("-0.01", 5, 2).unwrap(), -1);
        assert!(parse_decimal("1.234", 5, 2).is_err());
        assert!(parse_decimal("1234.5", 5, 2).is_err());
        assert_eq!(decimal_text(-1, 2), "-0.01");
        assert_eq!(decimal_text(1250, 2), "12.50");
        // Packed: 3 bytes hold 5 digits and the sign; -1250 is 01 25 0D.
        let mut b = [0u8; 3];
        packed_encode(-1250, &mut b).unwrap();
        assert_eq!(b, [0x01, 0x25, 0x0D]);
        assert_eq!(packed_decode(&b).unwrap(), -1250);
        assert!(packed_encode(123_456, &mut b).is_err());
    }

    /// The digit writer gives what the formatting machinery gave, including years before
    /// 0 and after 9999 and the ends of a day.
    #[test]
    fn date_and_timestamp_text_as_formatted() {
        let old_date = |days: i64| {
            let (y, m, d) = civil_from_days(days);
            format!("{y:04}-{m:02}-{d:02}")
        };
        let old_ts = |micros: i64| {
            let days = micros.div_euclid(86_400_000_000);
            let rem = micros.rem_euclid(86_400_000_000);
            let (h, mi, s, f) = (rem / 3_600_000_000, rem / 60_000_000 % 60, rem / 1_000_000 % 60, rem % 1_000_000);
            format!("{}T{h:02}:{mi:02}:{s:02}.{f:06}Z", old_date(days))
        };
        let mut days: Vec<i64> = (-800_000..3_000_000).step_by(997).collect();
        days.extend([-719_528, -719_529, 0, 1, 2_932_896, 2_932_897, -1]);
        for d in days {
            assert_eq!(date_text(d), old_date(d), "{d}");
        }
        let mut ts: Vec<i64> = (-20i64..20).map(|i| i * 86_400_000_000 / 7 + i * 13).collect();
        ts.extend([0, -1, 86_399_999_999, 86_400_000_000, 1_767_323_045_000_000, -62_135_596_800_000_000, 253_402_300_799_999_999]);
        for t in ts {
            assert_eq!(timestamp_text(t), old_ts(t), "{t}");
        }
    }
}
