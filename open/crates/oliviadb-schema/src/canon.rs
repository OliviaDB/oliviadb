// SPDX-License-Identifier: Apache-2.0
//! The canonical JSON of the IR (`spec/schema/oliviadb-schema.schema.json`): object keys
//! sorted, no white space ([`Json::canonical`]); absent options, empty lists and false
//! flags are left out, so one schema has exactly one text. Reading refuses members the
//! format does not have.

use crate::ir::*;
use oliviadb_core::json::Json;
use std::collections::BTreeMap;

type Obj = BTreeMap<String, Json>;

fn s(v: &str) -> Json {
    Json::Str(v.to_string())
}

fn put(o: &mut Obj, k: &str, v: Json) {
    o.insert(k.to_string(), v);
}

fn put_str(o: &mut Obj, k: &str, v: &Option<String>) {
    if let Some(x) = v {
        put(o, k, s(x));
    }
}

fn put_list<T>(o: &mut Obj, k: &str, v: &[T], f: impl Fn(&T) -> Json) {
    if !v.is_empty() {
        put(o, k, Json::Arr(v.iter().map(f).collect()));
    }
}

fn put_true(o: &mut Obj, k: &str, b: bool) {
    if b {
        put(o, k, Json::Bool(true));
    }
}

fn strs(v: &[String]) -> Json {
    Json::Arr(v.iter().map(|x| s(x)).collect())
}

pub fn type_text(t: &Type) -> Option<String> {
    Some(match t {
        Type::String { len, collation, chars } => {
            let unit = if *chars { " chars" } else { "" };
            match collation {
                None => format!("string({len}{unit})"),
                Some(c) => format!("string({len}{unit},{c})"),
            }
        }
        Type::Bytes(n) => format!("bytes({n})"),
        Type::Int { bits, signed } => format!("{}int{bits}", if *signed { "" } else { "u" }),
        Type::Decimal { precision, scale } => format!("decimal({precision},{scale})"),
        Type::Date => "date".into(),
        Type::Timestamp => "timestamp".into(),
        Type::Bool => "bool".into(),
        Type::Float64 => "float64".into(),
        Type::Text => "text".into(),
        Type::Enum(_) | Type::Ref { .. } => return None,
    })
}

pub fn type_json(t: &Type) -> Json {
    if let Some(x) = type_text(t) {
        return s(&x);
    }
    let mut o = Obj::new();
    match t {
        Type::Enum(vals) => put(
            &mut o,
            "enum",
            Json::Arr(
                vals.iter()
                    .map(|v| {
                        let mut e = Obj::new();
                        put(&mut e, "name", s(&v.name));
                        put(&mut e, "value", s(&v.value));
                        put_str(&mut e, "label", &v.label);
                        Json::Obj(e)
                    })
                    .collect(),
            ),
        ),
        Type::Ref { target, on_delete, on_erase, by } => {
            put(&mut o, "ref", s(target));
            put(&mut o, "on_delete", s(on_delete.word()));
            if let Some(by) = by {
                put(&mut o, "by", s(by));
            }
            // Only when it is not the default, so that the hashes of existing schemas stay.
            if *on_erase != OnErase::Keep {
                put(&mut o, "on_erase", s(on_erase.word()));
            }
        }
        _ => unreachable!(),
    }
    Json::Obj(o)
}

fn key_json(k: &KeyPart) -> Json {
    let mut o = Obj::new();
    put(&mut o, "name", s(&k.name));
    put(&mut o, "type", type_json(&k.ty));
    put_true(&mut o, "desc", k.desc);
    put_true(&mut o, "auto", k.auto);
    Json::Obj(o)
}

fn field_json(f: &Field) -> Json {
    let mut o = Obj::new();
    put(&mut o, "number", Json::Int(f.number as i64));
    put(&mut o, "name", s(&f.name));
    put(&mut o, "type", type_json(&f.ty));
    put_true(&mut o, "optional", f.optional);
    put_true(&mut o, "auto_time", f.auto_time);
    put_true(&mut o, "acyclic", f.acyclic);
    if let Some(b) = &f.backfill {
        put(&mut o, "backfill", s(b));
    }
    put_str(&mut o, "pii", &f.pii);
    put_str(&mut o, "label", &f.label);
    put_str(&mut o, "description", &f.description);
    if let Some(i) = &f.ims {
        put(&mut o, "ims", i.clone());
    }
    Json::Obj(o)
}

fn node_json(n: &NodeType) -> Json {
    let mut o = Obj::new();
    put(&mut o, "name", s(&n.name));
    put(&mut o, "key_format", Json::Int(n.key_format as i64));
    put_list(&mut o, "key", &n.key, key_json);
    put(&mut o, "twins", s(n.twins.word()));
    put_list(&mut o, "fields", &n.fields, field_json);
    put_list(&mut o, "variants", &n.variants, |v| {
        let mut x = Obj::new();
        put(&mut x, "discriminator", Json::Int(v.discriminator as i64));
        put(
            &mut x,
            "cases",
            Json::Arr(
                v.cases
                    .iter()
                    .map(|c| {
                        let mut y = Obj::new();
                        put(&mut y, "values", strs(&c.values));
                        put(&mut y, "fields", Json::Arr(c.fields.iter().map(field_json).collect()));
                        Json::Obj(y)
                    })
                    .collect(),
            ),
        );
        Json::Obj(x)
    });
    put_list(&mut o, "children", &n.children, node_json);
    put_list(&mut o, "refs", &n.refs, |r| {
        let mut x = Obj::new();
        put(&mut x, "name", s(&r.name));
        put(&mut x, "target", s(&r.target));
        put(&mut x, "on_delete", s(r.on_delete.word()));
        if let Some(i) = &r.ims {
            put(&mut x, "ims", i.clone());
        }
        Json::Obj(x)
    });
    if let Some(t) = &n.tier {
        let mut x = Obj::new();
        put(&mut x, "level", s(&t.level));
        put(&mut x, "after", s(&t.after));
        put(&mut o, "tier", Json::Obj(x));
    }
    if !n.conditions.is_empty() {
        put(
            &mut o,
            "conditions",
            Json::Arr(
                n.conditions
                    .iter()
                    .map(|c| {
                        let mut x = Obj::new();
                        put(&mut x, "name", s(&c.name));
                        put(&mut x, "expr", s(&c.expr));
                        if c.after {
                            put(&mut x, "after", Json::Bool(true));
                        }
                        Json::Obj(x)
                    })
                    .collect(),
            ),
        );
    }
    if !n.checks.is_empty() {
        put(
            &mut o,
            "checks",
            Json::Arr(
                n.checks
                    .iter()
                    .map(|c| {
                        let mut x = Obj::new();
                        put(&mut x, "name", s(&c.name));
                        put(&mut x, "expr", s(&c.expr));
                        Json::Obj(x)
                    })
                    .collect(),
            ),
        );
    }
    if let Some(r) = &n.owned {
        put(&mut o, "owned", s(r));
    }
    if !n.retired.is_empty() {
        put(&mut o, "retired", Json::Arr(n.retired.iter().map(|x| Json::Int(*x as i64)).collect()));
    }
    if let Some(e) = &n.expires {
        let mut x = Obj::new();
        put(&mut x, "field", s(&e.field));
        if let Some(a) = &e.after {
            put(&mut x, "after", s(a));
        }
        put(&mut o, "expires", Json::Obj(x));
    }
    if let Some(inc) = &n.listing_index {
        let mut x = Obj::new();
        if !inc.is_empty() {
            put(&mut x, "include", strs(inc));
        }
        put(&mut o, "listing_index", Json::Obj(x));
    }
    if let Some(c) = n.code {
        put(&mut o, "code", Json::Int(c as i64));
    }
    if let Some(g) = &n.group {
        put(&mut o, "group", Json::Str(g.clone()));
    }
    if let Some(i) = &n.ims {
        put(&mut o, "ims", i.clone());
    }
    Json::Obj(o)
}

fn aggregate_json(a: &Aggregate) -> Json {
    let mut o = Obj::new();
    put(&mut o, "name", s(&a.name));
    put(&mut o, "root", node_json(&a.root));
    if let Some(p) = &a.placement {
        let mut x = Obj::new();
        put(&mut x, "hash", strs(&p.on));
        put(&mut x, "buckets", Json::Int(p.buckets as i64));
        put(&mut o, "placement", Json::Obj(x));
    }
    if let Some(p) = &a.partition {
        let mut x = Obj::new();
        put(&mut x, "range", strs(&p.on));
        put(&mut o, "partition", Json::Obj(x));
    }
    put_str(&mut o, "residency", &a.residency);
    put_str(&mut o, "history", &a.history);
    put_str(&mut o, "subject", &a.subject);
    if let Some(i) = &a.ims {
        put(&mut o, "ims", i.clone());
    }
    Json::Obj(o)
}

pub(crate) fn index_json(i: &Index) -> Json {
    let mut o = Obj::new();
    put(&mut o, "name", s(&i.name));
    put(&mut o, "on", s(&i.on));
    put(
        &mut o,
        "parts",
        Json::Arr(
            i.parts
                .iter()
                .map(|p| {
                    let mut x = Obj::new();
                    put(&mut x, "field", s(&p.field));
                    put_true(&mut x, "desc", p.desc);
                    if let Some(f) = &p.func {
                        put(&mut x, "func", s(f.name()));
                        if let crate::ir::IdxFn::Prefix(n) = f {
                            put(&mut x, "arg", Json::Int(*n as i64));
                        }
                    }
                    Json::Obj(x)
                })
                .collect(),
        ),
    );
    put_true(&mut o, "unique", i.unique);
    put(&mut o, "mode", s(if i.asynchronous { "async" } else { "sync" }));
    if let Some(v) = &i.vector {
        let mut x = Obj::new();
        put_str(&mut x, "embedder", &v.embedder);
        put_list(&mut x, "pii", &v.pii, |p| s(p));
        put(&mut o, "vector", Json::Obj(x));
    }
    if let Some(t) = &i.text {
        let mut x = Obj::new();
        put(&mut x, "language", s(&t.language));
        put_list(&mut x, "pii", &t.pii, |p| s(p));
        put(&mut o, "text", Json::Obj(x));
    }
    if let Some(c) = &i.cond {
        let mut x = Obj::new();
        put(&mut x, "field", s(&c.field));
        put(
            &mut x,
            "op",
            s(match c.op {
                IndexOp::Eq => "eq",
                IndexOp::Ne => "ne",
                IndexOp::In => "in",
                IndexOp::Present => "present",
            }),
        );
        if c.op != IndexOp::Present {
            put(&mut x, "values", strs(&c.values));
        }
        put(&mut o, "where", Json::Obj(x));
    }
    if let Some(x) = &i.ims {
        put(&mut o, "ims", x.clone());
    }
    Json::Obj(o)
}

fn grant_json(g: &Grant) -> Json {
    let mut o = Obj::new();
    put(&mut o, "verb", s(g.verb.word()));
    put(&mut o, "path", s(g.declared.as_deref().unwrap_or(&g.path)));
    if let Some(f) = &g.fields {
        put(&mut o, "fields", strs(f));
    }
    put_list(&mut o, "except", &g.except, |x| s(x));
    put_str(&mut o, "by", &g.by);
    if let Some(l) = g.limit {
        put(&mut o, "limit", Json::Int(l as i64));
    }
    put_str(&mut o, "target", &g.target);
    if let Some(b) = g.budget {
        put(&mut o, "budget", Json::Int(b as i64));
    }
    put_true(&mut o, "scan", g.scan);
    put_true(&mut o, "propose", g.propose);
    Json::Obj(o)
}

fn profile_json(p: &Profile) -> Json {
    let mut o = Obj::new();
    put(&mut o, "name", s(&p.name));
    let mut pr = Obj::new();
    put(&mut pr, "kind", s(p.kind.word()));
    put(&mut pr, "id", s(&p.id));
    put(&mut o, "principal", Json::Obj(pr));
    put_list(&mut o, "identities", &p.identities, |i| {
        let mut x = Obj::new();
        put(&mut x, "kind", s(&i.kind));
        put(&mut x, "attr", s(&i.attr));
        put(&mut x, "value", s(&i.value));
        Json::Obj(x)
    });
    put(&mut o, "mode", s(if p.observe { "observe" } else { "enforce" }));
    let mut c = Obj::new();
    match p.consistency.level {
        Level::Strong => put(&mut c, "level", s("strong")),
        Level::Follower { max_lag_ms } => {
            put(&mut c, "level", s("follower"));
            if let Some(m) = max_lag_ms {
                put(&mut c, "max_lag_ms", Json::Int(m as i64));
            }
        }
    }
    put_true(&mut c, "as_of", p.consistency.as_of);
    put(&mut o, "consistency", Json::Obj(c));
    put(&mut o, "txn_scope", s(if p.cross_aggregate { "cross" } else { "aggregate" }));
    if let Some(m) = p.txn_max_records {
        put(&mut o, "txn_max_records", Json::Int(m as i64));
    }
    put_list(&mut o, "txn_on", &p.txn_on, |a| s(a));
    put_str(&mut o, "idempotency", &p.idempotency);
    put_str(&mut o, "purpose", &p.purpose);
    put_list(&mut o, "rows", &p.rows, |r| {
        let mut x = Obj::new();
        put(&mut x, "on", s(&r.on));
        match &r.cond {
            None if r.via.is_some() => put_str(&mut x, "via", &r.via),
            None => put(&mut x, "all", Json::Bool(true)),
            Some(c) => {
                put(&mut x, "field", s(&c.field));
                put(
                    &mut x,
                    "op",
                    s(match c.op {
                        RowOp::Eq => "eq",
                        RowOp::Ne => "ne",
                        RowOp::In => "in",
                    }),
                );
                put(&mut x, "values", strs(&c.values));
            }
        }
        Json::Obj(x)
    });
    put_list(&mut o, "masks", &p.masks, |m| {
        let mut x = Obj::new();
        put(&mut x, "on", s(&m.on));
        put(&mut x, "field", s(&m.field));
        match m.how {
            MaskHow::Redact => put(&mut x, "how", s("redact")),
            MaskHow::Token => put(&mut x, "how", s("token")),
            MaskHow::Partial(n) | MaskHow::PartialFixed(n) => {
                put(&mut x, "how", s("partial"));
                put(&mut x, "keep", Json::Int(n as i64));
                if matches!(m.how, MaskHow::PartialFixed(_)) {
                    put(&mut x, "fixed", Json::Bool(true));
                }
            }
        }
        Json::Obj(x)
    });
    put_list(&mut o, "pii_masked", &p.pii_masked, |x| s(x));
    put_list(&mut o, "approves", &p.approves, |x| s(x));
    put_list(&mut o, "grants", &p.grants, grant_json);
    if let Some(q) = &p.quota {
        let mut x = Obj::new();
        put(&mut x, "calls", Json::Int(q.calls as i64));
        put(&mut x, "per", s(&q.per));
        put(&mut o, "quota", Json::Obj(x));
    }
    if let Some(i) = &p.ims {
        put(&mut o, "ims", i.clone());
    }
    Json::Obj(o)
}

pub fn to_json(sc: &Schema) -> Json {
    let mut o = Obj::new();
    put(&mut o, "name", s(&sc.name));
    put(&mut o, "version", Json::Int(sc.version));
    put_list(&mut o, "aggregates", &sc.aggregates, aggregate_json);
    put_list(&mut o, "indexes", &sc.indexes, index_json);
    put_list(&mut o, "profiles", &sc.profiles, profile_json);
    put_list(&mut o, "views", &sc.views, view_json);
    Json::Obj(o)
}

fn view_json(v: &ViewDef) -> Json {
    let mut o = Obj::new();
    put(&mut o, "name", s(&v.name));
    put(&mut o, "from", s(&v.from));
    let columns = v.columns.iter().map(|(n, src)| {
        let mut c = Obj::new();
        put(&mut c, "name", s(n));
        put(&mut c, "source", s(src));
        Json::Obj(c)
    });
    put(&mut o, "columns", Json::Arr(columns.collect()));
    Json::Obj(o)
}

fn view_from(v: &Json, at: &str) -> Res<ViewDef> {
    let mut r = R::new(v, at)?;
    let name = r.str("name")?;
    let from = r.str("from")?;
    let mut columns = vec![];
    for (i, c) in r.list("columns")?.iter().enumerate() {
        let mut y = R::new(c, &format!("{at}.columns[{i}]"))?;
        columns.push((y.str("name")?, y.str("source")?));
        y.done()?;
    }
    r.done()?;
    Ok(ViewDef { name, from, columns })
}

/// The canonical text of a schema.
pub fn canonical(sc: &Schema) -> String {
    to_json(sc).canonical()
}

// ---- reading -----------------------------------------------------------------------------

/// A reader over one JSON object: takes members by name and refuses the ones left.
struct R<'a> {
    at: String,
    o: &'a Obj,
    seen: Vec<&'static str>,
}

type Res<T> = Result<T, String>;

impl<'a> R<'a> {
    fn new(v: &'a Json, at: &str) -> Res<R<'a>> {
        match v {
            Json::Obj(o) => Ok(R { at: at.to_string(), o, seen: vec![] }),
            _ => Err(format!("{at}: an object expected")),
        }
    }

    fn opt(&mut self, k: &'static str) -> Option<&'a Json> {
        self.seen.push(k);
        self.o.get(k)
    }

    fn req(&mut self, k: &'static str) -> Res<&'a Json> {
        let at = self.at.clone();
        self.opt(k).ok_or_else(|| format!("{at}: member {k} missing"))
    }

    fn str(&mut self, k: &'static str) -> Res<String> {
        let at = self.at.clone();
        self.req(k)?.as_str().map(String::from).ok_or_else(|| format!("{at}.{k}: a string expected"))
    }

    fn ostr(&mut self, k: &'static str) -> Res<Option<String>> {
        let at = self.at.clone();
        match self.opt(k) {
            None => Ok(None),
            Some(v) => v.as_str().map(|x| Some(x.to_string())).ok_or_else(|| format!("{at}.{k}: a string expected")),
        }
    }

    fn oint(&mut self, k: &'static str) -> Res<Option<i64>> {
        let at = self.at.clone();
        match self.opt(k) {
            None => Ok(None),
            Some(v) => v.as_int().map(Some).ok_or_else(|| format!("{at}.{k}: an integer expected")),
        }
    }

    fn uint(&mut self, k: &'static str) -> Res<u64> {
        let at = self.at.clone();
        self.oint(k)?.and_then(|i| u64::try_from(i).ok()).ok_or_else(|| format!("{at}.{k}: a non-negative integer expected"))
    }

    fn flag(&mut self, k: &'static str) -> Res<bool> {
        let at = self.at.clone();
        match self.opt(k) {
            None => Ok(false),
            Some(v) => v.as_bool().ok_or_else(|| format!("{at}.{k}: a boolean expected")),
        }
    }

    fn list(&mut self, k: &'static str) -> Res<&'a [Json]> {
        let at = self.at.clone();
        match self.opt(k) {
            None => Ok(&[]),
            Some(v) => v.as_arr().ok_or_else(|| format!("{at}.{k}: an array expected")),
        }
    }

    fn strs(&mut self, k: &'static str) -> Res<Vec<String>> {
        let at = self.at.clone();
        self.list(k)?.iter().map(|x| x.as_str().map(String::from).ok_or_else(|| format!("{at}.{k}: strings expected"))).collect()
    }

    fn ims(&mut self) -> Option<Json> {
        self.opt("ims").cloned()
    }

    fn done(self) -> Res<()> {
        match self.o.keys().find(|k| !self.seen.contains(&k.as_str())) {
            Some(k) => Err(format!("{}: unknown member {k}", self.at)),
            None => Ok(()),
        }
    }
}

/// A type from its text (`string(12)`, `decimal(18,2)`, ...): the same words as the
/// language.
pub fn parse_type_text(t: &str) -> Option<Type> {
    let (head, args) = match t.find('(') {
        Some(i) if t.ends_with(')') => (&t[..i], Some(&t[i + 1..t.len() - 1])),
        Some(_) => return None,
        None => (t, None),
    };
    let nums = |a: &str| -> Option<Vec<u32>> { a.split(',').map(|x| x.trim().parse().ok()).collect() };
    Some(match (head, args) {
        ("string", Some(a)) => {
            let (n, c) = match a.split_once(',') {
                None => (a, None),
                Some((n, c)) => (n, Some(c.trim().to_string())),
            };
            let n = n.trim();
            let (n, chars) = match n.strip_suffix("chars") {
                Some(x) => (x.trim(), true),
                None => (n, false),
            };
            Type::String { len: n.parse().ok()?, collation: c, chars }
        }
        ("bytes", Some(a)) => Type::Bytes(a.trim().parse().ok()?),
        ("decimal", Some(a)) => {
            let n = nums(a)?;
            let (p, sc) = match n[..] {
                [p] => (p, 0),
                [p, sc] => (p, sc),
                _ => return None,
            };
            Type::Decimal { precision: u8::try_from(p).ok()?, scale: u8::try_from(sc).ok()? }
        }
        ("date", None) => Type::Date,
        ("timestamp", None) => Type::Timestamp,
        ("bool", None) => Type::Bool,
        ("float64", None) => Type::Float64,
        ("text", None) => Type::Text,
        (h, None) => {
            let (signed, rest) = match h.strip_prefix("uint") {
                Some(r) => (false, r),
                None => (true, h.strip_prefix("int")?),
            };
            let bits: u8 = rest.parse().ok()?;
            if ![8, 16, 32, 64].contains(&bits) {
                return None;
            }
            Type::Int { bits, signed }
        }
        _ => return None,
    })
}

/// A type from its canonical JSON (a layout field's `"type"`).
pub fn parse_type_json(v: &Json) -> Result<Type, String> {
    type_from(v, "type")
}

fn type_from(v: &Json, at: &str) -> Res<Type> {
    if let Some(t) = v.as_str() {
        return parse_type_text(t).ok_or_else(|| format!("{at}: unknown type {t:?}"));
    }
    let mut r = R::new(v, at)?;
    let t = if r.o.contains_key("enum") {
        let mut vals = vec![];
        for (i, e) in r.list("enum")?.iter().enumerate() {
            let mut x = R::new(e, &format!("{at}.enum[{i}]"))?;
            vals.push(EnumValue { name: x.str("name")?, value: x.str("value")?, label: x.ostr("label")? });
            x.done()?;
        }
        Type::Enum(vals)
    } else {
        let target = r.str("ref")?;
        let w = r.str("on_delete")?;
        let on_erase = match r.ostr("on_erase")? {
            None => OnErase::Keep,
            Some(e) => OnErase::from_word(&e).ok_or_else(|| format!("{at}.on_erase: {e:?}"))?,
        };
        let by = r.ostr("by")?;
        Type::Ref { target, on_delete: OnDelete::from_word(&w).ok_or_else(|| format!("{at}.on_delete: {w:?}"))?, on_erase, by }
    };
    r.done()?;
    Ok(t)
}

fn field_from(v: &Json, at: &str) -> Res<Field> {
    let mut r = R::new(v, at)?;
    let number = u32::try_from(r.uint("number")?).map_err(|_| format!("{at}.number: too large"))?;
    let name = r.str("name")?;
    let ty = type_from(r.req("type")?, &format!("{at}.type"))?;
    let optional = r.flag("optional")?;
    let backfill = r.ostr("backfill")?;
    let auto_time = r.flag("auto_time")?;
    let acyclic = r.flag("acyclic")?;
    let f = Field {
        number,
        pin: Pin::Written,
        renamed_from: vec![],
        former: vec![],
        name,
        ty,
        optional,
        backfill,
        auto_time,
        acyclic,
        pii: r.ostr("pii")?,
        label: r.ostr("label")?,
        description: r.ostr("description")?,
        ims: r.ims(),
    };
    r.done()?;
    Ok(f)
}

fn node_from(v: &Json, at: &str) -> Res<NodeType> {
    let mut r = R::new(v, at)?;
    let mut n = NodeType::new(&r.str("name")?);
    let at = format!("{at}({})", n.name);
    n.key_format = match r.uint("key_format")? {
        1 => 1,
        2 => 2,
        k => return Err(format!("{at}.key_format: {k} (1 or 2)")),
    };
    for (i, k) in r.list("key")?.iter().enumerate() {
        let mut x = R::new(k, &format!("{at}.key[{i}]"))?;
        let name = x.str("name")?;
        let ty = type_from(x.req("type")?, &format!("{at}.key[{i}].type"))?;
        n.key.push(KeyPart { name, ty, desc: x.flag("desc")?, auto: x.flag("auto")? });
        x.done()?;
    }
    let tw = r.str("twins")?;
    n.twins = Twins::from_word(&tw).ok_or_else(|| format!("{at}.twins: {tw:?}"))?;
    for (i, f) in r.list("fields")?.iter().enumerate() {
        n.fields.push(field_from(f, &format!("{at}.fields[{i}]"))?);
    }
    for (i, v) in r.list("variants")?.iter().enumerate() {
        let vat = format!("{at}.variants[{i}]");
        let mut x = R::new(v, &vat)?;
        let discriminator = u32::try_from(x.uint("discriminator")?).map_err(|_| format!("{vat}.discriminator: too large"))?;
        let mut cases = vec![];
        for (j, c) in x.list("cases")?.iter().enumerate() {
            let cat = format!("{vat}.cases[{j}]");
            let mut y = R::new(c, &cat)?;
            let values = y.strs("values")?;
            let fields = y.list("fields")?.iter().enumerate().map(|(k, f)| field_from(f, &format!("{cat}.fields[{k}]"))).collect::<Res<_>>()?;
            y.done()?;
            cases.push(Case { values, fields });
        }
        x.done()?;
        n.variants.push(Variant { discriminator, cases });
    }
    for (i, c) in r.list("children")?.iter().enumerate() {
        n.children.push(node_from(c, &format!("{at}.children[{i}]"))?);
    }
    for (i, f) in r.list("refs")?.iter().enumerate() {
        let rat = format!("{at}.refs[{i}]");
        let mut x = R::new(f, &rat)?;
        let name = x.str("name")?;
        let target = x.str("target")?;
        let w = x.str("on_delete")?;
        let on_delete = OnDelete::from_word(&w).ok_or_else(|| format!("{rat}.on_delete: {w:?}"))?;
        n.refs.push(Ref { name, target, on_delete, ims: x.ims() });
        x.done()?;
    }
    if let Some(t) = r.opt("tier") {
        let mut x = R::new(t, &format!("{at}.tier"))?;
        n.tier = Some(Tier { level: x.str("level")?, after: x.str("after")? });
        x.done()?;
    }
    if let Some(cs) = r.opt("checks") {
        let at = format!("{at}.checks");
        for (i, c) in cs.as_arr().ok_or_else(|| format!("{at}: an array expected"))?.iter().enumerate() {
            let mut x = R::new(c, &format!("{at}[{i}]"))?;
            n.checks.push(Check { name: x.str("name")?, expr: x.str("expr")? });
            x.done()?;
        }
    }
    if let Some(cs) = r.opt("conditions") {
        let at = format!("{at}.conditions");
        for (i, c) in cs.as_arr().ok_or_else(|| format!("{at}: an array expected"))?.iter().enumerate() {
            let mut x = R::new(c, &format!("{at}[{i}]"))?;
            let after = match x.opt("after") {
                None => false,
                Some(b) => b.as_bool().ok_or_else(|| format!("{at}[{i}].after: true or false"))?,
            };
            n.conditions.push(Condition { name: x.str("name")?, expr: x.str("expr")?, after });
            x.done()?;
        }
    }
    n.owned = r.ostr("owned")?;
    if let Some(v) = r.opt("retired") {
        let Json::Arr(a) = v else { return Err(format!("{at}.retired: a list of field numbers")) };
        for x in a {
            let Json::Int(i) = x else { return Err(format!("{at}.retired: a list of field numbers")) };
            n.retired.push(u32::try_from(*i).map_err(|_| format!("{at}.retired: too large"))?);
        }
    }
    if let Some(t) = r.opt("expires") {
        let mut x = R::new(t, &format!("{at}.expires"))?;
        n.expires = Some(Expiry { field: x.str("field")?, after: x.ostr("after")? });
        x.done()?;
    }
    if let Some(t) = r.opt("listing_index") {
        let mut x = R::new(t, &format!("{at}.listing_index"))?;
        n.listing_index = Some(x.strs("include")?);
        x.done()?;
    }
    n.code = match r.oint("code")? {
        None => None,
        Some(c) => Some(u16::try_from(c).map_err(|_| format!("{at}.code: {c} out of range"))?),
    };
    n.group = r.ostr("group")?;
    n.ims = r.ims();
    r.done()?;
    Ok(n)
}

fn aggregate_from(v: &Json, at: &str) -> Res<Aggregate> {
    let mut r = R::new(v, at)?;
    let name = r.str("name")?;
    let at = format!("{at}({name})");
    let root = node_from(r.req("root")?, &format!("{at}.root"))?;
    let placement = match r.opt("placement") {
        None => None,
        Some(p) => {
            let mut x = R::new(p, &format!("{at}.placement"))?;
            let pl = Placement { on: x.strs("hash")?, buckets: x.uint("buckets")? };
            x.done()?;
            Some(pl)
        }
    };
    let partition = match r.opt("partition") {
        None => None,
        Some(p) => {
            let mut x = R::new(p, &format!("{at}.partition"))?;
            let pa = Partition { on: x.strs("range")? };
            x.done()?;
            Some(pa)
        }
    };
    let a =
        Aggregate { name, root, placement, partition, residency: r.ostr("residency")?, history: r.ostr("history")?, subject: r.ostr("subject")?, ims: r.ims() };
    r.done()?;
    Ok(a)
}

fn index_from(v: &Json, at: &str) -> Res<Index> {
    let mut r = R::new(v, at)?;
    let name = r.str("name")?;
    let at = format!("{at}({name})");
    let on = r.str("on")?;
    let mut parts = vec![];
    for (i, p) in r.list("parts")?.iter().enumerate() {
        let mut x = R::new(p, &format!("{at}.parts[{i}]"))?;
        let field = x.str("field")?;
        let desc = x.flag("desc")?;
        let func = match x.ostr("func")? {
            None => None,
            Some(f) => {
                let arg = x.oint("arg")?.and_then(|a| u32::try_from(a).ok());
                Some(crate::ir::IdxFn::from_name(&f, arg).map_err(|e| format!("{at}.parts[{i}].func: {e}"))?)
            }
        };
        parts.push(IndexPart { field, desc, func });
        x.done()?;
    }
    let unique = r.flag("unique")?;
    let asynchronous = match r.str("mode")?.as_str() {
        "sync" => false,
        "async" => true,
        m => return Err(format!("{at}.mode: {m:?} (sync or async)")),
    };
    let vector = if let Some(v) = r.opt("vector") {
        let mut x = R::new(v, &format!("{at}.vector"))?;
        let v = VectorIndex { embedder: x.ostr("embedder")?, pii: x.strs("pii")? };
        x.done()?;
        Some(v)
    } else {
        None
    };
    let text = if let Some(v) = r.opt("text") {
        let mut x = R::new(v, &format!("{at}.text"))?;
        let t = TextIndex { language: x.str("language")?, pii: x.strs("pii")? };
        x.done()?;
        Some(t)
    } else {
        None
    };
    let cond = if let Some(v) = r.opt("where") {
        let mut x = R::new(v, &format!("{at}.where"))?;
        let field = x.str("field")?;
        let op = match x.str("op")?.as_str() {
            "eq" => IndexOp::Eq,
            "ne" => IndexOp::Ne,
            "in" => IndexOp::In,
            "present" => IndexOp::Present,
            o => return Err(format!("{at}.where.op: {o:?} (eq, ne, in or present)")),
        };
        let values = if op == IndexOp::Present { vec![] } else { x.strs("values")? };
        if (op == IndexOp::Present) != values.is_empty() || (op != IndexOp::In && values.len() > 1) {
            return Err(format!("{at}.where: the values do not fit the operator"));
        }
        x.done()?;
        Some(IndexCond { field, op, values })
    } else {
        None
    };
    let i = Index { name, on, parts, unique, asynchronous, vector, text, ims: r.ims(), cond };
    r.done()?;
    Ok(i)
}

fn profile_from(v: &Json, at: &str) -> Res<Profile> {
    let mut r = R::new(v, at)?;
    let name = r.str("name")?;
    let at = format!("{at}({name})");
    let mut pr = R::new(r.req("principal")?, &format!("{at}.principal"))?;
    let kw = pr.str("kind")?;
    let kind = PrincipalKind::from_word(&kw).ok_or_else(|| format!("{at}.principal.kind: {kw:?}"))?;
    let mut p = Profile::new(&name, kind, &pr.str("id")?);
    pr.done()?;
    for (i, x) in r.list("identities")?.iter().enumerate() {
        let mut y = R::new(x, &format!("{at}.identities[{i}]"))?;
        p.identities.push(IdentityBinding { kind: y.str("kind")?, attr: y.str("attr")?, value: y.str("value")? });
        y.done()?;
    }
    p.observe = match r.str("mode")?.as_str() {
        "enforce" => false,
        "observe" => true,
        m => return Err(format!("{at}.mode: {m:?} (enforce or observe)")),
    };
    let mut c = R::new(r.req("consistency")?, &format!("{at}.consistency"))?;
    let level = match c.str("level")?.as_str() {
        "strong" => Level::Strong,
        "follower" => Level::Follower { max_lag_ms: c.oint("max_lag_ms")?.map(|m| m.max(0) as u64) },
        l => return Err(format!("{at}.consistency.level: {l:?} (strong or follower)")),
    };
    p.consistency = Consistency { level, as_of: c.flag("as_of")? };
    c.done()?;
    p.cross_aggregate = match r.str("txn_scope")?.as_str() {
        "aggregate" => false,
        "cross" => true,
        t => return Err(format!("{at}.txn_scope: {t:?} (aggregate or cross)")),
    };
    p.txn_max_records = match r.oint("txn_max_records")? {
        None => None,
        Some(m) if (2..=u32::MAX as i64).contains(&m) => Some(m as u32),
        Some(m) => return Err(format!("{at}.txn_max_records: {m} (at least 2)")),
    };
    for (i, x) in r.list("txn_on")?.iter().enumerate() {
        p.txn_on.push(x.as_str().ok_or_else(|| format!("{at}.txn_on[{i}]: an aggregate name"))?.to_string());
    }
    if !p.cross_aggregate && (p.txn_max_records.is_some() || !p.txn_on.is_empty()) {
        return Err(format!("{at}: txn_max_records and txn_on need txn_scope cross"));
    }
    p.purpose = r.ostr("purpose")?;
    p.idempotency = r.ostr("idempotency")?;
    for (i, x) in r.list("rows")?.iter().enumerate() {
        let rat = format!("{at}.rows[{i}]");
        let mut y = R::new(x, &rat)?;
        let on = y.str("on")?;
        let via = y.ostr("via")?;
        let cond = if via.is_some() || y.flag("all")? {
            None
        } else {
            let field = y.str("field")?;
            let op = match y.str("op")?.as_str() {
                "eq" => RowOp::Eq,
                "ne" => RowOp::Ne,
                "in" => RowOp::In,
                o => return Err(format!("{rat}.op: {o:?}")),
            };
            Some(RowCond { field, op, values: y.strs("values")? })
        };
        y.done()?;
        p.rows.push(Rows { on, cond, via });
    }
    for (i, x) in r.list("masks")?.iter().enumerate() {
        let mat = format!("{at}.masks[{i}]");
        let mut y = R::new(x, &mat)?;
        let on = y.str("on")?;
        let field = y.str("field")?;
        let how = match y.str("how")?.as_str() {
            "redact" => MaskHow::Redact,
            "token" => MaskHow::Token,
            "partial" => {
                let n = u32::try_from(y.uint("keep")?).map_err(|_| format!("{mat}.keep: too large"))?;
                if y.flag("fixed")? { MaskHow::PartialFixed(n) } else { MaskHow::Partial(n) }
            }
            h => return Err(format!("{mat}.how: {h:?}")),
        };
        y.done()?;
        p.masks.push(Mask { on, field, how });
    }
    p.pii_masked = r.strs("pii_masked")?;
    p.approves = r.strs("approves")?;
    for (i, x) in r.list("grants")?.iter().enumerate() {
        let gat = format!("{at}.grants[{i}]");
        let mut y = R::new(x, &gat)?;
        let vw = y.str("verb")?;
        let verb = Verb::from_word(&vw).ok_or_else(|| format!("{gat}.verb: {vw:?}"))?;
        let mut g = Grant::new(verb, &y.str("path")?);
        g.fields = match y.opt("fields") {
            None => None,
            Some(_) => Some(y.strs("fields")?),
        };
        g.except = y.strs("except")?;
        g.by = y.ostr("by")?;
        g.limit = y.oint("limit")?.map(|l| l.max(0) as u64);
        g.target = y.ostr("target")?;
        g.budget = y.oint("budget")?.map(|l| l.max(0) as u64);
        g.scan = y.flag("scan")?;
        g.propose = y.flag("propose")?;
        y.done()?;
        p.grants.push(g);
    }
    if let Some(q) = r.opt("quota") {
        let mut y = R::new(q, &format!("{at}.quota"))?;
        p.quota = Some(Quota { calls: y.uint("calls")?, per: y.str("per")? });
        y.done()?;
    }
    p.ims = r.ims();
    r.done()?;
    Ok(p)
}

pub fn from_json(v: &Json) -> Res<Schema> {
    let mut r = R::new(v, "schema")?;
    let name = r.str("name")?;
    let version = r.oint("version")?.ok_or("schema: member version missing")?;
    let aggregates = r.list("aggregates")?.iter().enumerate().map(|(i, a)| aggregate_from(a, &format!("aggregates[{i}]"))).collect::<Res<_>>()?;
    let indexes = r.list("indexes")?.iter().enumerate().map(|(i, a)| index_from(a, &format!("indexes[{i}]"))).collect::<Res<_>>()?;
    let profiles = r.list("profiles")?.iter().enumerate().map(|(i, a)| profile_from(a, &format!("profiles[{i}]"))).collect::<Res<_>>()?;
    let views = r.list("views")?.iter().enumerate().map(|(i, a)| view_from(a, &format!("views[{i}]"))).collect::<Res<_>>()?;
    r.done()?;
    Ok(Schema { name, version, aggregates, indexes, profiles, views })
}

/// Read a schema from its JSON text (any formatting; members as the format has them).
pub fn parse_json(text: &str) -> Res<Schema> {
    let mut sc = from_json(&Json::parse(text).map_err(|e| e.to_string())?)?;
    crate::path::expand_gaps(&mut sc);
    Ok(sc)
}
