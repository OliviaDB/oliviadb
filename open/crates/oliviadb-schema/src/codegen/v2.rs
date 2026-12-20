// SPDX-License-Identifier: Apache-2.0
//! The model of typed code of API 2 (design `sdk-0.6`, 4.1 and 12): what each read shows of a
//! type, per grant and per field, and what a write may set, as separate facts.
//!
//! API 1 merges the read shapes of one type (a field is required only if every read shows
//! it) and takes masking from the text of a doc comment. API 2 keeps, per field and per
//! distinct read shape, whether it is shown plain, shown masked or hidden, and whether the
//! schema declares it optional: absence from one read can never look like `null`, and a masked
//! value is never a value of the plain type. Equal shapes share one generated read type.

use super::dsl::DslOptions;
use super::{ReadSource, model, pascal};
use crate::ir::*;

/// How a read shows a field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    Plain,
    Masked,
    Hidden,
}

#[derive(Debug, Clone)]
pub struct V2Field {
    pub name: String,
    pub shown: Shown,
    /// The schema declares the field `optional`: null is a value.
    pub optional: bool,
}

/// One generated read type of a node type.
#[derive(Debug, Clone)]
pub struct V2Read {
    /// `Customer` for the shape of `get` (or the first shape), else suffixed by the place
    /// (`CustomerListed`, `CustomerChanged`, `CustomerTree`).
    pub name: String,
    pub sources: Vec<ReadSource>,
    pub fields: Vec<V2Field>,
}

/// A field a write may set, derived from the write grant alone (never from what reads show).
#[derive(Debug, Clone)]
pub struct V2Write {
    pub name: String,
    pub required: bool,
}

/// One case of a variant: the discriminator values that select it and the fields only it has.
#[derive(Debug, Clone)]
pub struct V2Case {
    /// Pascal-case name of the case (its values joined).
    pub name: String,
    /// The names of the discriminator's enum members that select this case.
    pub values: Vec<String>,
    pub fields: Vec<String>,
}

/// A `variant on <field>` of a node type (design 4.1, 10.1): generated as a sum type (Rust enum,
/// TypeScript discriminated union, Python union of frozen classes, Java sealed interface), so the
/// fields of one case can never be read or written together with those of another.
#[derive(Debug, Clone)]
pub struct V2Variant {
    /// The discriminator field (an enum).
    pub disc: String,
    pub cases: Vec<V2Case>,
}

impl V2Variant {
    pub fn is_case_field(&self, f: &str) -> bool {
        self.cases.iter().any(|c| c.fields.iter().any(|x| x == f))
    }
}

#[derive(Debug, Clone)]
pub struct V2Node {
    pub variants: Vec<V2Variant>,
    pub tpath: String,
    pub base: String,
    pub reads: Vec<V2Read>,
    /// `Some` where the profile may insert: the fields of a draft.
    pub draft: Option<Vec<V2Write>>,
    /// `Some` where the profile may update: the fields a patch may change.
    pub patch: Option<Vec<V2Write>>,
}

#[derive(Debug, Clone)]
pub struct V2Model {
    pub schema: String,
    /// `None`: the whole schema (`--admin`).
    pub profile: Option<String>,
    pub nodes: Vec<V2Node>,
}

fn variants_of(n: &NodeType) -> Result<Vec<V2Variant>, String> {
    let mut out = vec![];
    for v in &n.variants {
        let d = n.fields.iter().find(|f| f.number == v.discriminator).ok_or_else(|| format!("{}: the discriminator of a variant is not a field", n.name))?;
        let Type::Enum(members) = &d.ty else {
            return Err(format!("{}.{}: a variant discriminator must be an enum", n.name, d.name));
        };
        // The API names an enum member by its name, the case lists stored values.
        let member =
            |v: &str| members.iter().find(|m| m.value == v).map(|m| m.name.clone()).ok_or_else(|| format!("{}.{}: no member stores {v:?}", n.name, d.name));
        let mut cases = vec![];
        for c in &v.cases {
            let values = c.values.iter().map(|x| member(x)).collect::<Result<Vec<_>, _>>()?;
            cases.push(V2Case { name: pascal(&values.join("_")), values, fields: c.fields.iter().map(|f| f.name.clone()).collect() });
        }
        out.push(V2Variant { disc: d.name.clone(), cases });
    }
    Ok(out)
}

fn suffix(s: ReadSource) -> &'static str {
    match s {
        ReadSource::Get => "",
        ReadSource::Tree => "Tree",
        ReadSource::List => "Listed",
        ReadSource::Watch => "Changed",
        ReadSource::Other => "Hit",
    }
}

/// Work out the v2 model of one profile (`opts.profile`) or of the whole schema (`opts.admin`).
pub fn v2_model(sc: &Schema, opts: &DslOptions) -> Result<V2Model, String> {
    match (&opts.profile, opts.admin) {
        (Some(_), true) => return Err("--profile and --admin are exclusive".into()),
        (None, false) => return Err("API 2 needs --profile NAME or --admin (the whole schema, all grants)".into()),
        _ => {}
    }
    let Some(pname) = &opts.profile else {
        let mut nodes = vec![];
        for a in &sc.aggregates {
            if crate::codec::unservable(a).is_some() {
                continue;
            }
            let mut all = vec![];
            a.root.walk(&a.name, &mut all);
            for (tp, n) in &all {
                let fields: Vec<V2Field> = n.all_fields().map(|f| V2Field { name: f.name.clone(), shown: Shown::Plain, optional: f.optional }).collect();
                let w: Vec<V2Write> = n.all_fields().map(|f| V2Write { name: f.name.clone(), required: !f.optional }).collect();
                nodes.push(V2Node {
                    variants: variants_of(n)?,
                    tpath: tp.clone(),
                    base: n.name.clone(),
                    reads: vec![V2Read { name: n.name.clone(), sources: vec![ReadSource::Get, ReadSource::Tree, ReadSource::List, ReadSource::Watch], fields }],
                    draft: Some(w.clone()),
                    patch: Some(w.into_iter().map(|x| V2Write { required: false, ..x }).collect()),
                });
            }
        }
        return Ok(V2Model { schema: sc.name.clone(), profile: None, nodes });
    };
    let api = model(sc, pname)?;
    let mut nodes = vec![];
    for nd in &api.nodes {
        let n = sc.node(&nd.tpath).ok_or_else(|| format!("no type {}", nd.tpath))?;
        let optional = |f: &str| n.all_fields().any(|x| x.name == f && x.optional);
        let mut reads: Vec<V2Read> = vec![];
        for (i, sh) in nd.shapes.iter().enumerate() {
            let fields = n
                .all_fields()
                .map(|f| {
                    let shown = if !sh.shown.contains(&f.name) {
                        Shown::Hidden
                    } else if sh.masked.contains(&f.name) {
                        Shown::Masked
                    } else {
                        Shown::Plain
                    };
                    V2Field { name: f.name.clone(), shown, optional: optional(&f.name) }
                })
                .collect();
            let first = sh.sources.iter().min().copied().unwrap_or(ReadSource::Other);
            let mut name = format!("{}{}", nd.base, suffix(first));
            if i == 0 && reads.is_empty() {
                name = nd.base.clone();
            }
            if reads.iter().any(|r| r.name == name) {
                name = format!("{name}{}", i + 1);
            }
            reads.push(V2Read { name, sources: sh.sources.clone(), fields });
        }
        let w = |l: &Vec<super::FieldDef>, all_optional: bool| {
            l.iter().map(|f| V2Write { name: f.name.clone(), required: f.required && !all_optional }).collect::<Vec<_>>()
        };
        nodes.push(V2Node {
            variants: variants_of(n)?,
            tpath: nd.tpath.clone(),
            base: nd.base.clone(),
            reads,
            draft: nd.new.as_ref().map(|l| w(l, false)),
            patch: nd.patch.as_ref().map(|l| w(l, true)),
        });
    }
    let _ = pascal;
    Ok(V2Model { schema: sc.name.clone(), profile: Some(pname.clone()), nodes })
}

/// The members of a read type as the writers lay them out: the plain fields (a discriminator the
/// read shows plain moves into its variant, and the fields of a variant's cases are never plain),
/// and the variants whose discriminator the read shows plain.
pub struct ReadSlots<'a> {
    pub plain: Vec<&'a V2Field>,
    pub sums: Vec<&'a V2Variant>,
}

pub fn read_slots<'a>(n: &'a V2Node, r: &'a V2Read) -> ReadSlots<'a> {
    let shown: Vec<&V2Field> = r.fields.iter().filter(|f| f.shown != Shown::Hidden).collect();
    let in_case = |f: &str| n.variants.iter().any(|v| v.is_case_field(f));
    let is_disc = |f: &str| n.variants.iter().any(|v| v.disc == f);
    ReadSlots {
        plain: shown.iter().copied().filter(|f| !in_case(&f.name) && !(f.shown == Shown::Plain && is_disc(&f.name))).collect(),
        sums: n.variants.iter().filter(|v| shown.iter().any(|f| f.name == v.disc && f.shown == Shown::Plain)).collect(),
    }
}

/// How a read shows a case field: `Some(masked)`, or `None` when the read hides it.
pub fn read_case_field(r: &V2Read, f: &str) -> Option<bool> {
    r.fields.iter().find(|x| x.name == f).and_then(|x| match x.shown {
        Shown::Plain => Some(false),
        Shown::Masked => Some(true),
        Shown::Hidden => None,
    })
}

/// The members of a draft or patch: plain writable fields, and variants (with whether the
/// discriminator is required).
pub struct WriteSlots<'a> {
    pub plain: Vec<&'a V2Write>,
    pub sums: Vec<(&'a V2Variant, bool)>,
}

/// `what` names the grant in the refusal: a grant on a variant's case fields without its
/// discriminator cannot be written safely and is refused at generation.
pub fn write_slots<'a>(n: &'a V2Node, list: &'a [V2Write], what: &str) -> Result<WriteSlots<'a>, String> {
    for v in &n.variants {
        if v.cases.iter().any(|c| c.fields.iter().any(|f| list.iter().any(|w| &w.name == f))) && !list.iter().any(|w| w.name == v.disc) {
            return Err(format!("{}: the {what} grant covers fields of variant `{}` but not the discriminator", n.tpath, v.disc));
        }
    }
    let in_case = |f: &str| n.variants.iter().any(|v| v.is_case_field(f));
    let is_disc = |f: &str| n.variants.iter().any(|v| v.disc == f);
    Ok(WriteSlots {
        plain: list.iter().filter(|w| !in_case(&w.name) && !is_disc(&w.name)).collect(),
        sums: n.variants.iter().filter_map(|v| list.iter().find(|w| w.name == v.disc).map(|w| (v, w.required))).collect(),
    })
}

impl V2Model {
    /// The read type a reference names (the first read of that node type), if the profile has one.
    pub fn ref_base(&self, tpath: &str, target: &str) -> Option<String> {
        let mut cur = tpath.to_string();
        let mut rest = target;
        let mut up = false;
        while let Some(r) = rest.strip_prefix("../") {
            rest = r;
            cur = cur.rsplit_once('/').map(|x| x.0.to_string()).unwrap_or_default();
            up = true;
        }
        let full = if up { if cur.is_empty() { rest.to_string() } else { format!("{cur}/{rest}") } } else { rest.trim_start_matches('/').to_string() };
        self.nodes.iter().find(|n| n.tpath == full).map(|n| n.reads.first().map(|r| r.name.clone()).unwrap_or_else(|| n.base.clone()))
    }
}

/// The type of a field a typed `find` asks by: text or an integer (the text of a key part).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindTy {
    Str,
    Int { bits: u8, signed: bool },
}

/// One typed `find` (OliviaDB/oliviadb#114): the question `GET /v1/find/<type>?by=<parts>` asked
/// with the parts of one index, answered with the record's root as the profile's `get` shows it.
#[derive(Debug, Clone)]
pub struct V2Find {
    /// The words of the name: `["card", "by", "pan"]` (the type, `by`, the fields).
    pub words: Vec<String>,
    /// The node type the index is on.
    pub type_path: String,
    pub index: String,
    /// The read type of the root the answer carries.
    pub root: String,
    /// The fields asked by, in the order of the index.
    pub parts: Vec<(String, FindTy)>,
}

impl V2Model {
    /// The typed finds of the model, one for each index the profile (or, for the whole schema, the
    /// schema) lets be asked: an ordered, synchronous, unconditional index whose parts are plain
    /// fields or key parts of text or integer type, of a node type whose field parts the model reads
    /// plain (key parts are always shown), in a record whose root the model reads with `get`. Two indexes with the same parts
    /// give one find (the server chooses the index; the first name wins).
    pub fn finds(&self, sc: &Schema) -> Vec<V2Find> {
        let mut ixs: Vec<&Index> = sc.indexes.iter().collect();
        ixs.sort_by(|a, b| a.name.cmp(&b.name));
        let mut out: Vec<V2Find> = vec![];
        for ix in ixs {
            if !ix.ordered() || ix.cond.is_some() || ix.asynchronous || ix.parts.iter().any(|p| p.func.is_some()) {
                continue;
            }
            if let Some(p) = &self.profile {
                let granted = sc.profile(p).is_some_and(|pr| pr.grants.iter().any(|g| g.verb == Verb::Lookup && g.path == ix.name && !g.propose));
                if !granted {
                    continue;
                }
            }
            let Some(def) = sc.node(&ix.on) else { continue };
            let node = self.nodes.iter().find(|n| n.tpath == ix.on);
            let root_path = ix.on.split('/').next().unwrap_or("");
            // `get X/{id}/**` reads the root and every node below it: a tree read shows them as `get` does
            // (OliviaDB/oliviadb#562).
            let get = get_read;
            let Some(root) = self.nodes.iter().find(|n| n.tpath == root_path).and_then(get) else {
                continue;
            };
            let shown = node.and_then(get);
            let mut parts = vec![];
            for ip in &ix.parts {
                let ty = match def.key.iter().find(|k| k.name == ip.field) {
                    Some(k) => Some((k.ty.clone(), true)),
                    None => def.field(&ip.field).map(|f| (f.ty.clone(), false)),
                };
                let ft = match &ty {
                    Some((Type::String { .. } | Type::Text, _)) => FindTy::Str,
                    Some((Type::Int { bits, signed }, _)) => FindTy::Int { bits: *bits, signed: *signed },
                    _ => break,
                };
                let visible = ty.as_ref().is_some_and(|t| t.1) || shown.is_some_and(|r| r.fields.iter().any(|f| f.name == ip.field && f.shown == Shown::Plain));
                if !visible {
                    break;
                }
                parts.push((ip.field.clone(), ft));
            }
            if parts.len() != ix.parts.len() || parts.is_empty() {
                continue;
            }
            let mut words = vec![def.name.clone(), "by".to_string()];
            words.extend(parts.iter().map(|p| p.0.clone()));
            let name = words.join("_").to_lowercase();
            if out.iter().any(|o| o.words.join("_").to_lowercase() == name) {
                continue;
            }
            out.push(V2Find { words, type_path: ix.on.clone(), index: ix.name.clone(), root: root.name.clone(), parts });
        }
        out
    }
}

/// The read of a node that `get` shows, else the one a tree read shows.
fn get_read(n: &V2Node) -> Option<&V2Read> {
    n.reads.iter().find(|r| r.sources.contains(&ReadSource::Get)).or_else(|| n.reads.iter().find(|r| r.sources.contains(&ReadSource::Tree)))
}

impl V2Find {
    /// `find_card_by_pan` (Rust, Python).
    pub fn snake_name(&self) -> String {
        format!("find_{}", self.words.iter().map(|w| super::snake(w)).collect::<Vec<_>>().join("_"))
    }

    /// `findCardByPan` (TypeScript, Java), `Find` + Pascal-case words.
    pub fn camel_name(&self) -> String {
        format!("find{}", self.words.iter().map(|w| pascal(w)).collect::<String>())
    }
}
