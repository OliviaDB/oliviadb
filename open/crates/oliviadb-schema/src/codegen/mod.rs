// SPDX-License-Identifier: Apache-2.0
//! Typed models and queries (`spec/sdk-dsl.md`, docs/typed-clients.md).
//!
//! [`model`] works out, from the schema and a profile, what the server will show: the
//! fields of each node type under each grant (through [`crate::guard::Guard`], the code
//! the server enforces profiles with), masked fields as strings, variant fields as
//! optional, and the key of each level of a path. [`dsl`] turns it (or the whole schema)
//! into the model the writers [`dsl_rust`], [`dsl_ts`], [`dsl_python`] and [`dsl_java`]
//! write out on each SDK's runtime.

pub mod dsl;
pub mod dsl_java;
pub mod dsl_java_v2;
pub mod dsl_python;
pub mod dsl_python_v2;
pub mod dsl_rust;
pub mod dsl_rust_v2;
pub mod dsl_ts;
pub mod dsl_ts_v2;
pub mod multi;
mod names;
pub mod openapi;
pub mod v2;
pub mod v2_subtree;

use crate::guard::{Access, Decision, Guard};
use crate::ir::*;
use crate::path::{GrantPath, Step};
use std::collections::{BTreeMap, BTreeSet};

/// The languages clients are generated in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Rust,
    Ts,
    Python,
    Java,
    /// The OpenAPI document of a profile (not a client).
    OpenApi,
}

impl Lang {
    pub fn from_word(w: &str) -> Option<Lang> {
        match w {
            "rust" => Some(Lang::Rust),
            "ts" | "typescript" => Some(Lang::Ts),
            "python" | "py" => Some(Lang::Python),
            "java" => Some(Lang::Java),
            "openapi" | "oas" => Some(Lang::OpenApi),
            _ => None,
        }
    }
}

/// Where a generated Rust crate takes its runtime, the Rust SDK (crate `oliviadb`,
/// repository oliviadb-rust), from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sdk {
    /// A version requirement on the registry.
    Version(String),
    /// A directory holding the `oliviadb` crate.
    Path(String),
    /// A git repository (the workspace holding the crate), at a revision when given.
    Git { url: String, rev: Option<String> },
}

impl Default for Sdk {
    fn default() -> Sdk {
        Sdk::Version(SDK_VERSION.into())
    }
}

/// The SDK version generated crates require by default: this release's. The typed runtime
/// (`oliviadb::dsl`) first shipped in 0.1.2, and generated code needs the client of the release
/// that generated it or later (docs/typed-clients.md; spec COMPATIBILITY.md). A requirement of
/// "0.1" let Cargo resolve 0.1.0 or 0.1.1, which have no `oliviadb::dsl`.
pub const SDK_VERSION: &str = env!("CARGO_PKG_VERSION");

impl Sdk {
    /// `version:REQ`, `path:DIR` or `git:URL[#REV]`.
    pub fn parse(s: &str) -> Result<Sdk, String> {
        let bad = || format!("{s}: the SDK is version:REQ, path:DIR or git:URL[#REV]");
        let (k, v) = s.split_once(':').ok_or_else(bad)?;
        if v.is_empty() {
            return Err(bad());
        }
        Ok(match k {
            "version" => Sdk::Version(v.into()),
            "path" => Sdk::Path(v.into()),
            "git" => match v.rsplit_once('#') {
                Some((u, r)) if !r.is_empty() && !r.contains('/') => Sdk::Git { url: u.into(), rev: Some(r.into()) },
                _ => Sdk::Git { url: v.into(), rev: None },
            },
            _ => return Err(bad()),
        })
    }

    /// The members of the Cargo dependency `oliviadb = { ... }` (TOML inline table items).
    pub fn dependency(&self) -> String {
        let q = |x: &str| format!("{x:?}");
        match self {
            Sdk::Version(v) => format!("version = {}", q(v)),
            Sdk::Path(p) => format!("path = {}", q(p)),
            Sdk::Git { url, rev: None } => format!("git = {}", q(url)),
            Sdk::Git { url, rev: Some(r) } => format!("git = {}, rev = {}", q(url), q(r)),
        }
    }
}

/// A value as the native API shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scalar {
    /// Text: strings, text, decimals (at their scale), dates, timestamps, bytes in
    /// hexadecimal, references, and every masked value.
    Str,
    /// An integer of at most 32 bits (a JSON number).
    Small {
        bits: u8,
        signed: bool,
    },
    /// A 64-bit integer: a number, or a decimal string beyond 2^53 - 1.
    Big {
        signed: bool,
    },
    Bool,
    F64,
    /// A generated enum (index into [`Api::enums`]): members by name.
    Enum(usize),
}

#[derive(Debug, Clone)]
pub struct EnumDef {
    pub name: String,
    pub members: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct FieldDef {
    pub name: String,
    pub ty: Scalar,
    pub required: bool,
    /// The declared type, and why the value differs from it (masked).
    pub doc: String,
}

#[derive(Debug, Clone)]
pub struct KeyDef {
    pub name: String,
    pub ty: Scalar,
}

/// Where a read happens (v2 keeps one read shape per distinct grant, review 2 of the 0.6 design, 4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ReadSource {
    Get,
    Tree,
    List,
    Watch,
    /// Index hits and tree children of other grants.
    Other,
}

/// What one read shows of a type: the fields it shows (names, in schema order), with the
/// places that read it.
#[derive(Debug, Clone)]
pub struct RawShape {
    pub sources: Vec<ReadSource>,
    pub shown: Vec<String>,
    /// Of those, the ones this profile shows masked (display only, not a value).
    pub masked: Vec<String>,
}

/// A node type the profile reaches.
#[derive(Debug, Clone)]
pub struct NodeDef {
    /// The distinct read shapes of the type, one per different set of fields shown (v2).
    pub shapes: Vec<RawShape>,
    /// Type path (`Customer/Account`).
    pub tpath: String,
    /// Base of the generated names (`Account`; `Customer_Note` when two aggregates
    /// have a type of that name).
    pub base: String,
    pub key: Vec<KeyDef>,
    /// Duplicate keys or no key: a level names a twin by its ordinal (`~hex`).
    pub twin: bool,
    /// Fields shown by reads (`None`: never read).
    pub read: Option<Vec<FieldDef>>,
    /// Fields of an insert.
    pub new: Option<Vec<FieldDef>>,
    /// Fields an update may change.
    pub patch: Option<Vec<FieldDef>>,
    /// Child types listed in trees (`get .../**`): (type name, node).
    pub tree: Option<Vec<(String, usize)>>,
}

/// One level of a request path.
#[derive(Debug, Clone)]
pub enum Seg {
    /// The aggregate's or a child type's name.
    Lit(String),
    /// A node's key (and twin) from parameters.
    Key { node: usize, param: String },
    /// A new node's key parts (no twin: an insert adds one).
    New { node: usize, param: String },
    /// `*` (watch).
    Any,
}

#[derive(Debug, Clone)]
pub enum Kind {
    Get { node: usize, tree: bool, as_of: bool },
    List { node: usize, limit: Option<u64>, as_of: bool },
    Insert { node: usize },
    Update { node: usize },
    Delete { node: usize },
    Lookup { index: String, parts: Vec<KeyDef>, root: Option<usize> },
    Search { aggregate: String, budget: Option<u64>, hits: usize },
    Watch { changes: usize },
}

#[derive(Debug, Clone)]
pub struct Method {
    /// Name words (`["range", "customer", "account", "txn"]`).
    pub words: Vec<String>,
    /// The grant as declared.
    pub doc: String,
    pub segs: Vec<Seg>,
    pub kind: Kind,
}

/// A value of one of several node types, told apart by `"type"` (search hits, change
/// records).
#[derive(Debug, Clone)]
pub struct Union {
    pub name: String,
    pub nodes: Vec<usize>,
}

#[derive(Debug, Clone)]
pub struct Api {
    pub schema: String,
    pub version: i64,
    pub profile: String,
    /// `service "teller-ui"`.
    pub principal: String,
    pub enums: Vec<EnumDef>,
    pub nodes: Vec<NodeDef>,
    pub methods: Vec<Method>,
    pub unions: Vec<Union>,
    /// Grants without a method, and why.
    pub skipped: Vec<String>,
}

/// Grants as the language writes them (for doc comments).
fn grant_text(g: &Grant) -> String {
    let mut s = format!("{}{} {}", if g.propose { "propose " } else { "" }, g.verb.word(), g.path);
    if let Some(t) = &g.target {
        s += &format!(" -> {t}");
    }
    if let Some(b) = &g.by {
        s += &format!(" by {b}");
    }
    if let Some(l) = g.limit {
        s += &format!(" limit {l}");
    }
    if let Some(f) = &g.fields {
        s += &format!(" fields({})", f.join(", "));
    }
    if !g.except.is_empty() {
        s += &format!(" except {}", g.except.join(", "));
    }
    if let Some(b) = g.budget {
        s += &format!(" budget {b} tokens");
    }
    s
}

/// `s` as a string literal of Java. `\uXXXX` is read before the source is parsed, so a quote, a backslash and
/// the line breaks have their short escapes.
pub(super) fn java_lit(s: &str) -> String {
    literal(s, false)
}

/// `s` as a string literal of TypeScript.
pub(super) fn ts_lit(s: &str) -> String {
    literal(s, false)
}

/// `s` as a string literal of Python.
pub(super) fn python_lit(s: &str) -> String {
    literal(s, true)
}

/// A character that does not print (what Rust's `{:?}` escapes) is written by its code: UTF-16 units as
/// `\uXXXX` in Java and TypeScript, `\uXXXX` or `\UXXXXXXXX` in Python.
fn literal(s: &str, python: bool) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' | '"' => o.extend(['\\', c]),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            _ if !c.escape_debug().to_string().starts_with("\\u") => o.push(c),
            _ if python && c > '\u{ffff}' => o.push_str(&format!("\\U{:08x}", c as u32)),
            _ => c.encode_utf16(&mut [0; 2]).iter().for_each(|u| o.push_str(&format!("\\u{u:04x}"))),
        }
    }
    o.push('"');
    o
}

/// Text of a schema inside a Javadoc or line comment: it cannot end the comment, and no `\u` is left for the
/// compiler to read.
pub(super) fn java_doc(s: &str) -> String {
    s.replace('\\', "&#92;").replace("*/", "*&#47;").replace(['\r', '\n'], " ")
}

/// Text of a schema inside a comment of TypeScript, where U+2028 and U+2029 end a line.
pub(super) fn ts_doc(s: &str) -> String {
    s.replace("*/", "*\\/").replace(['\r', '\n', '\u{2028}', '\u{2029}'], " ")
}

/// Text of a schema inside a docstring of Python.
pub(super) fn python_doc(s: &str) -> String {
    s.replace('\\', "\\\\").replace("\"\"\"", "\\\"\\\"\\\"")
}

/// A character of a generated identifier. A name with no ASCII letter or digit keeps its letters: every
/// target language takes them, and without them the identifier would be empty.
fn keeps(name: &str) -> impl Fn(char) -> bool {
    let ascii = name.chars().any(|c| c.is_ascii_alphanumeric());
    move |c| c.is_ascii_alphanumeric() || !ascii && c.is_alphabetic()
}

pub(crate) fn snake(s: &str) -> String {
    let mut o = String::new();
    let cs: Vec<char> = s.chars().collect();
    let keeps = keeps(s);
    for (i, &c) in cs.iter().enumerate() {
        if c.is_ascii_uppercase() && i > 0 && (cs[i - 1].is_ascii_lowercase() || cs[i - 1].is_ascii_digit()) {
            o.push('_');
        }
        if keeps(c) { o.extend(c.to_lowercase()) } else { o.push('_') }
    }
    o
}

pub(crate) fn pascal(s: &str) -> String {
    snake(s)
        .split('_')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_ascii_uppercase().to_string() + c.as_str()).unwrap_or_default()
        })
        .collect()
}

struct Builder<'a> {
    sc: &'a Schema,
    profile: &'a Profile,
    guard: Guard,
    enums: Vec<EnumDef>,
    nodes: Vec<NodeDef>,
    by_tpath: BTreeMap<String, usize>,
    /// Shown field sets per node, one per place it is read.
    shown: BTreeMap<usize, Vec<BTreeSet<String>>>,
    /// The same, with the place that reads (v2 shapes).
    shown_by: BTreeMap<usize, Vec<(ReadSource, BTreeSet<String>)>>,
    unions: Vec<Union>,
}

impl<'a> Builder<'a> {
    fn agg(&self, name: &str) -> Result<&'a Aggregate, String> {
        let a = self.sc.aggregate(name).ok_or_else(|| format!("no aggregate {name}"))?;
        if let Some(why) = crate::codec::unservable(a) {
            return Err(format!("{name} is not served natively: {why}"));
        }
        Ok(a)
    }

    fn node_type(&self, tpath: &str) -> &'a NodeType {
        self.sc.node(tpath).expect("type path of the schema")
    }

    /// The node of a type path, created on first use.
    fn node(&mut self, tpath: &str) -> usize {
        if let Some(i) = self.by_tpath.get(tpath) {
            return *i;
        }
        let n = self.node_type(tpath);
        let key = n.key.iter().map(|k| KeyDef { name: k.name.clone(), ty: self.scalar(tpath, &k.name, &k.ty, false) }).collect();
        self.nodes.push(NodeDef {
            tpath: tpath.into(),
            base: n.name.clone(),
            key,
            twin: n.twins != Twins::Unique,
            shapes: vec![],
            read: None,
            new: None,
            patch: None,
            tree: None,
        });
        self.by_tpath.insert(tpath.into(), self.nodes.len() - 1);
        self.nodes.len() - 1
    }

    fn scalar(&mut self, tpath: &str, field: &str, t: &Type, masked: bool) -> Scalar {
        if masked {
            return Scalar::Str;
        }
        match t {
            Type::Int { bits, signed } if *bits <= 32 => Scalar::Small { bits: *bits, signed: *signed },
            Type::Int { bits: 64, signed } => Scalar::Big { signed: *signed },
            Type::Bool => Scalar::Bool,
            Type::Float64 => Scalar::F64,
            Type::Enum(vals) => {
                let base = tpath.rsplit('/').next().unwrap_or(tpath);
                let name = format!("{}{}", base, pascal(field));
                let members: Vec<String> = vals.iter().map(|v| v.name.clone()).collect();
                if let Some(i) = self.enums.iter().position(|e| e.name == name && e.members == members) {
                    return Scalar::Enum(i);
                }
                let mut name = name;
                while self.enums.iter().any(|e| e.name == name) {
                    name.push('_');
                }
                self.enums.push(EnumDef { name, members });
                Scalar::Enum(self.enums.len() - 1)
            }
            _ => Scalar::Str,
        }
    }

    fn masked(&self, agg: &str, tpath: &str, f: &Field) -> bool {
        let p = self.profile;
        p.masks.iter().any(|m| m.on == tpath && m.field == f.name) || (f.pii.is_some() && p.pii_masked.iter().any(|a| a == "*" || a == agg))
    }

    /// The fields a decision shows of a node type.
    fn record(&mut self, node: usize, d: &Decision) {
        self.record_as(node, d, ReadSource::Other)
    }

    fn record_as(&mut self, node: usize, d: &Decision, src: ReadSource) {
        let n = self.node_type(&self.nodes[node].tpath.clone());
        let set: BTreeSet<String> =
            n.all_fields().filter(|f| d.fields.as_ref().is_none_or(|x| x.contains(&f.name)) && !d.except.contains(&f.name)).map(|f| f.name.clone()).collect();
        self.shown_by.entry(node).or_default().push((src, set.clone()));
        self.shown.entry(node).or_default().push(set);
    }

    /// A data path as the server checks it (`Agg/Root=x/Child=x[/Type]`).
    fn data_path(agg: &Aggregate, types: &[&str], list: bool) -> String {
        let mut s = agg.name.clone();
        for (i, t) in types.iter().enumerate() {
            if list && i + 1 == types.len() {
                s += &format!("/{t}");
            } else {
                s += &format!("/{t}=x");
            }
        }
        s
    }

    /// Type names from the root to a type path.
    fn chain(&self, tpath: &str) -> Vec<String> {
        let mut out = vec![];
        let mut parts = tpath.split('/');
        let a = self.sc.aggregate(parts.next().unwrap()).unwrap();
        out.push(a.root.name.clone());
        out.extend(parts.map(String::from));
        out
    }

    fn check(&self, tpath: &str, list: bool, access: &Access) -> Decision {
        let a = self.sc.aggregate(tpath.split('/').next().unwrap()).unwrap();
        let chain = self.chain(tpath);
        let refs: Vec<&str> = chain.iter().map(|s| s.as_str()).collect();
        self.guard.check(&Self::data_path(a, &refs, list), access)
    }

    /// The node types of the subtree under `tpath` (itself first).
    fn subtree(&self, tpath: &str) -> Vec<String> {
        let mut out = vec![];
        self.node_type(tpath).walk(tpath, &mut out);
        out.into_iter().map(|(p, _)| p).collect()
    }

    /// Trees from `tpath` down: the children each level may list.
    fn tree(&mut self, tpath: &str) {
        let node = self.node(tpath);
        let n = self.node_type(tpath);
        let mut kids = vec![];
        for c in &n.children {
            let cp = format!("{tpath}/{}", c.name);
            let d = self.check(&cp, true, &Access::List { limit: None });
            if !d.allowed || d.observed {
                continue;
            }
            let cn = self.node(&cp);
            self.record_as(cn, &d, ReadSource::Tree);
            kids.push((c.name.clone(), cn));
            self.tree(&cp);
        }
        let t = self.nodes[node].tree.get_or_insert_with(Vec::new);
        for k in kids {
            if !t.contains(&k) {
                t.push(k);
            }
        }
    }

    fn union(&mut self, name: String, nodes: Vec<usize>) -> usize {
        self.unions.push(Union { name, nodes });
        self.unions.len() - 1
    }

    /// The fields of a node for inserts or updates (declared types, unmasked).
    fn write_fields(&mut self, node: usize, only: Option<&BTreeSet<String>>, all_optional: bool) -> Vec<FieldDef> {
        let tpath = self.nodes[node].tpath.clone();
        let n = self.node_type(&tpath);
        let base: BTreeSet<&str> = n.fields.iter().map(|f| f.name.as_str()).collect();
        let mut out = vec![];
        for f in n.all_fields() {
            if only.is_some_and(|o| !o.contains(&f.name)) {
                continue;
            }
            let ty = self.scalar(&tpath, &f.name, &f.ty, false);
            out.push(FieldDef { name: f.name.clone(), ty, required: !all_optional && !f.optional && base.contains(f.name.as_str()), doc: type_doc(&f.ty) });
        }
        out
    }
}

/// The schema as generated clients see it: a reference by index (spec/schema.md 4.16) holds the
/// value of an index, not a path, so a client takes it as text (a typed `Ref` of a node would
/// build and read paths). The schema itself is returned when it has none.
pub fn plain_index_refs(sc: &Schema) -> std::borrow::Cow<'_, Schema> {
    fn plain(n: &mut NodeType) -> bool {
        let mut any = false;
        let fields = n.fields.iter_mut().chain(n.variants.iter_mut().flat_map(|v| v.cases.iter_mut().flat_map(|c| c.fields.iter_mut())));
        for f in fields {
            if matches!(&f.ty, Type::Ref { by: Some(_), .. }) {
                f.ty = Type::Text;
                any = true;
            }
        }
        for c in &mut n.children {
            any |= plain(c);
        }
        any
    }
    let mut copy = sc.clone();
    let mut any = false;
    for a in &mut copy.aggregates {
        any |= plain(&mut a.root);
    }
    if any { std::borrow::Cow::Owned(copy) } else { std::borrow::Cow::Borrowed(sc) }
}

fn type_doc(t: &Type) -> String {
    match t {
        Type::Enum(v) => format!("enum: {}", v.iter().map(|x| x.name.as_str()).collect::<Vec<_>>().join(", ")),
        Type::Ref { target, .. } => format!("ref {target}: the target's key below where the reference starts, \"\" for none"),
        t => crate::canon::type_text(t).unwrap_or_else(|| crate::canon::type_json(t).canonical()),
    }
}

/// One line for each of `profiles` that masks a field: code of API 1 types a masked text as the
/// plain string (OliviaDB/oliviadb#357).
pub fn api1_mask_notes(sc: &Schema, profiles: &[String]) -> Result<Vec<String>, String> {
    let mut notes = vec![];
    for p in profiles {
        let api = model(sc, p)?;
        let fields: std::collections::BTreeSet<String> =
            api.nodes.iter().flat_map(|n| n.shapes.iter().flat_map(|s| s.masked.iter().map(|f| format!("{}.{f}", n.tpath)))).collect();
        if !fields.is_empty() {
            let list = fields.into_iter().collect::<Vec<_>>().join(", ");
            notes.push(format!("profile {p} masks {list}: API 1 reads a masked text as a plain string, --api 2 types it as Masked"));
        }
    }
    Ok(notes)
}

/// Work out the client of one profile.
pub fn model(sc: &Schema, profile: &str) -> Result<Api, String> {
    let p = sc
        .profile(profile)
        .ok_or_else(|| format!("no profile {profile} (the schema declares {})", sc.profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ")))?;
    let mut b = Builder {
        sc,
        profile: p,
        guard: Guard::new(sc, p.clone()),
        enums: vec![],
        nodes: vec![],
        by_tpath: BTreeMap::new(),
        shown: BTreeMap::new(),
        shown_by: BTreeMap::new(),
        unions: vec![],
    };
    let mut methods: Vec<Method> = vec![];
    let mut skipped = vec![];
    let as_of = p.consistency.as_of;
    for g in &p.grants {
        let doc = grant_text(g);
        if g.propose {
            skipped.push(format!("{doc}: a proposal is confirmed by a person, not called"));
            continue;
        }
        match g.verb {
            Verb::Lookup => {
                let ix = sc.index(&g.path).ok_or_else(|| format!("{doc}: no index {}", g.path))?;
                let a = b.agg(ix.on.split('/').next().unwrap())?;
                let on = b.node_type(&ix.on);
                let mut parts = vec![];
                for ip in &ix.parts {
                    let ty = match on.key.iter().find(|k| k.name == ip.field) {
                        Some(k) => k.ty.clone(),
                        None => on.field(&ip.field).ok_or_else(|| format!("{doc}: {} has no {}", ix.on, ip.field))?.ty.clone(),
                    };
                    // An expression part is asked for in the function's result type (`year(f)` is an int).
                    let ty = match &ip.func {
                        Some(f) => f.result_type(&ty).map_err(|e| format!("{doc}: index {}: {e}", ix.name))?,
                        None => ty,
                    };
                    let ty = b.scalar(&ix.on, &ip.field, &ty, false);
                    parts.push(KeyDef { name: ip.field.clone(), ty });
                }
                // The record's root, as the profile's get shows it.
                let d = b.check(&a.name, false, &Access::Get);
                let root = (d.allowed && !d.observed).then(|| {
                    let r = b.node(&a.name);
                    b.record(r, &d);
                    r
                });
                methods.push(Method {
                    words: vec!["lookup".into(), snake(&ix.name)],
                    doc,
                    segs: vec![],
                    kind: Kind::Lookup { index: ix.name.clone(), parts, root },
                });
                continue;
            }
            Verb::Search => {
                let a = b.agg(&g.path)?;
                let mut hits = vec![];
                for tp in b.subtree(&a.name) {
                    let d = b.check(&tp, false, &Access::Get);
                    if d.allowed && !d.observed {
                        let n = b.node(&tp);
                        b.record(n, &d);
                        hits.push(n);
                    }
                }
                if hits.is_empty() {
                    skipped.push(format!("{doc}: the profile can get no node of {}, so a search finds nothing", a.name));
                    continue;
                }
                let u = b.union(format!("{}Hit", pascal(&format!("search_{}", a.name))), hits);
                methods.push(Method {
                    words: vec!["search".into(), snake(&a.name)],
                    doc,
                    segs: vec![],
                    kind: Kind::Search { aggregate: a.name.clone(), budget: g.budget, hits: u },
                });
                continue;
            }
            _ => {}
        }
        let gp = GrantPath::parse(&g.path)?;
        let a = b.agg(&gp.aggregate)?;
        // Walk the path: levels of keys and types.
        let mut segs = vec![Seg::Lit(a.name.clone())];
        let mut words = vec![g.verb.word().to_string(), snake(&a.name)];
        let mut tpath = a.name.clone();
        let mut params: BTreeSet<String> = BTreeSet::new();
        let mut ends_key = false;
        let mut rest = false;
        let mut fresh = |base: &str| {
            let mut n = snake(base);
            while !params.insert(n.clone()) {
                n.push('2');
            }
            n
        };
        for st in &gp.steps {
            match st {
                Step::Key(name) => {
                    let node = b.node(&tpath);
                    segs.push(Seg::Key { node, param: fresh(name) });
                    ends_key = true;
                }
                Step::Any => {
                    let node = b.node(&tpath);
                    if g.verb == Verb::Watch {
                        segs.push(Seg::Any);
                    } else {
                        let base = b.nodes[node].base.clone();
                        segs.push(Seg::Key { node, param: fresh(&base) });
                    }
                    ends_key = true;
                }
                Step::Type(t) => {
                    tpath = format!("{tpath}/{t}");
                    segs.push(Seg::Lit(t.clone()));
                    words.push(snake(t));
                    ends_key = false;
                }
                Step::Rest => rest = true,
            }
        }
        let node = b.node(&tpath);
        let kind = match g.verb {
            Verb::Get if rest => {
                if !ends_key {
                    let base = b.nodes[node].base.clone();
                    segs.push(Seg::Key { node, param: fresh(&base) });
                }
                let d = b.check(&tpath, false, &Access::Get);
                b.record_as(node, &d, ReadSource::Tree);
                b.tree(&tpath);
                words.push("tree".into());
                Kind::Get { node, tree: true, as_of }
            }
            Verb::Get if ends_key => {
                let d = b.check(&tpath, false, &Access::Get);
                b.record_as(node, &d, ReadSource::Get);
                Kind::Get { node, tree: false, as_of }
            }
            Verb::List | Verb::Range if !ends_key && !rest => {
                let d = b.check(&tpath, true, &Access::List { limit: g.limit });
                b.record_as(node, &d, ReadSource::List);
                Kind::List { node, limit: g.limit, as_of }
            }
            Verb::Insert if !rest => {
                if ends_key {
                    let Some(Seg::Key { param, .. }) = segs.pop() else { unreachable!() };
                    segs.push(Seg::New { node, param });
                } else {
                    let base = b.nodes[node].base.clone();
                    segs.push(Seg::New { node, param: fresh(&base) });
                }
                if b.nodes[node].new.is_none() {
                    let mut f = b.write_fields(node, None, false);
                    // The server writes an `auto commit_time` field (spec/schema.md 4.11): a new node does not give it.
                    let ty = b.node_type(&tpath);
                    f.retain(|x| !ty.all_fields().any(|t| t.name == x.name && t.auto_time));
                    b.nodes[node].new = Some(f);
                }
                Kind::Insert { node }
            }
            Verb::Update if ends_key && !rest => {
                let d = b.check(&tpath, false, &Access::Update { fields: vec![] });
                let all: BTreeSet<String> = b.node_type(&tpath).all_fields().map(|f| f.name.clone()).collect();
                let only: BTreeSet<String> = all.into_iter().filter(|f| d.fields.as_ref().is_none_or(|x| x.contains(f)) && !d.except.contains(f)).collect();
                let f = b.write_fields(node, Some(&only), true);
                // Two update grants on one type: the fields of both.
                let merged = match b.nodes[node].patch.take() {
                    None => f,
                    Some(mut old) => {
                        for x in f {
                            if !old.iter().any(|o| o.name == x.name) {
                                old.push(x);
                            }
                        }
                        old
                    }
                };
                b.nodes[node].patch = Some(merged);
                Kind::Update { node }
            }
            Verb::Delete if ends_key && !rest => Kind::Delete { node },
            Verb::Watch => {
                let mut nodes = vec![];
                for tp in b.subtree(&tpath) {
                    let chain = b.chain(&tp);
                    let refs: Vec<&str> = chain.iter().map(|s| s.as_str()).collect();
                    let d = b.guard.check(&Builder::data_path(a, &refs, false), &Access::Watch);
                    if d.allowed && !d.observed {
                        let n = b.node(&tp);
                        b.record_as(n, &d, ReadSource::Watch);
                        nodes.push(n);
                    }
                }
                let name = format!("{}Change", pascal(&words.join("_")));
                let u = b.union(name, nodes);
                Kind::Watch { changes: u }
            }
            _ => {
                skipped.push(format!("{doc}: the server serves no call of this form"));
                continue;
            }
        };
        methods.push(Method { words, doc, segs, kind });
    }
    // Method names unique.
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for m in &mut methods {
        while !seen.insert(m.words.join("_")) {
            let n = m.words.len();
            m.words[n - 1].push('2');
        }
    }
    // Generated names unique across aggregates.
    let bases: Vec<String> = b.nodes.iter().map(|n| n.base.clone()).collect();
    for n in &mut b.nodes {
        if bases.iter().filter(|x| **x == n.base).count() > 1 {
            n.base = n.tpath.replace('/', "_");
        }
    }
    // v2: one shape per distinct set of fields shown; equal shapes share.
    for (node, reads) in std::mem::take(&mut b.shown_by) {
        let tpath = b.nodes[node].tpath.clone();
        let agg = tpath.split('/').next().unwrap().to_string();
        let order: Vec<String> = b.node_type(&tpath).all_fields().map(|f| f.name.clone()).collect();
        let masked: Vec<String> = b.node_type(&tpath).all_fields().filter(|f| b.masked(&agg, &tpath, f)).map(|f| f.name.clone()).collect();
        let mut shapes: Vec<RawShape> = vec![];
        for (src, set) in reads {
            let shown: Vec<String> = order.iter().filter(|f| set.contains(*f)).cloned().collect();
            match shapes.iter_mut().find(|x| x.shown == shown) {
                Some(x) => {
                    if !x.sources.contains(&src) {
                        x.sources.push(src)
                    }
                }
                None => {
                    let m = masked.iter().filter(|f| shown.contains(*f)).cloned().collect();
                    shapes.push(RawShape { sources: vec![src], shown, masked: m })
                }
            }
        }
        shapes.sort_by_key(|x| x.sources.iter().min().copied());
        b.nodes[node].shapes = shapes;
    }
    // Read structs: the union of the fields shown; a field every read shows (outside a
    // variant) is required.
    for (node, sets) in std::mem::take(&mut b.shown) {
        let tpath = b.nodes[node].tpath.clone();
        let agg = tpath.split('/').next().unwrap().to_string();
        let n = b.node_type(&tpath);
        let base: BTreeSet<&str> = n.fields.iter().map(|f| f.name.as_str()).collect();
        let mut fields = vec![];
        for f in n.all_fields() {
            if !sets.iter().any(|s| s.contains(&f.name)) {
                continue;
            }
            let masked = b.masked(&agg, &tpath, f);
            let ty = b.scalar(&tpath, &f.name, &f.ty, masked);
            let mut doc = type_doc(&f.ty);
            if masked {
                doc += ", masked for this profile";
            }
            fields.push(FieldDef { name: f.name.clone(), ty, required: base.contains(f.name.as_str()) && sets.iter().all(|s| s.contains(&f.name)), doc });
        }
        b.nodes[node].read = Some(fields);
    }
    Ok(Api {
        schema: sc.name.clone(),
        version: sc.version,
        profile: p.name.clone(),
        principal: format!("{} {:?}", p.kind.word(), p.id),
        enums: b.enums,
        nodes: b.nodes,
        methods,
        unions: b.unions,
        skipped,
    })
}

/// Percent-encoding of a path component, as the server reads it: everything but
/// letters, digits and `-._:` (the same rule in every generated client).
pub fn pct_encode(s: &str) -> String {
    let mut o = String::new();
    for &c in s.as_bytes() {
        if c.is_ascii_alphanumeric() || b"-._:".contains(&c) {
            o.push(c as char);
        } else {
            o.push_str(&format!("%{c:02X}"));
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(snake("TxnHistory"), "txn_history");
        assert_eq!(snake("CUSTOMER"), "customer");
        assert_eq!(pascal("birth_date"), "BirthDate");
        assert_eq!(pct_encode("C 4/x,y~z:1.-_"), "C%204%2Fx%2Cy%7Ez:1.-_");
    }
}
