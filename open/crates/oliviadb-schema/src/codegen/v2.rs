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
    /// The profile may delete a node of the type, with what is under it.
    pub delete: bool,
}

impl V2Node {
    /// A `put` needs an insert and an update that may change every field a new node sets
    /// (`spec/sdk-dsl.md` 3).
    pub fn may_put(&self) -> bool {
        match (&self.draft, &self.patch) {
            (Some(d), Some(p)) => d.iter().all(|w| p.iter().any(|x| x.name == w.name)),
            _ => false,
        }
    }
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
                // The server writes an `auto commit_time` field: a draft does not give it.
                let draft: Vec<V2Write> = n.all_fields().filter(|f| !f.auto_time).map(|f| V2Write { name: f.name.clone(), required: !f.optional }).collect();
                nodes.push(V2Node {
                    variants: variants_of(n)?,
                    tpath: tp.clone(),
                    base: n.name.clone(),
                    reads: vec![V2Read { name: n.name.clone(), sources: vec![ReadSource::Get, ReadSource::Tree, ReadSource::List, ReadSource::Watch], fields }],
                    draft: Some(draft),
                    patch: Some(w.into_iter().map(|x| V2Write { required: false, ..x }).collect()),
                    delete: true,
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
            delete: api.methods.iter().any(|m| matches!(m.kind, super::Kind::Delete { node } if api.nodes[node].tpath == nd.tpath)),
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

/// One listing function of API 2 (`spec/sdk-dsl.md` 3.2, OliviaDB/oliviadb#353).
#[derive(Debug, Clone)]
pub struct V2Listing {
    /// The words of the name: `["list", "customer", "accounts"]`, `["list", "customers", "by", "branch"]`.
    pub words: Vec<String>,
    /// The read type a page holds (for an index listing, the root of its hits).
    pub read: String,
    /// The base name of the node type whose condition `where` takes (the listed type, or the
    /// indexed one), when it has a condition.
    pub cond: Option<String>,
    pub as_of: bool,
    /// The most nodes one request of the listing may examine: the least `limit` of its grants.
    pub limit: Option<u64>,
    pub source: ListSource,
}

#[derive(Debug, Clone)]
pub enum ListSource {
    /// The nodes of a type: the roots, or the children under the nodes `parents` name.
    Child {
        /// The base names of the levels above, root first (each takes its key).
        parents: Vec<String>,
        /// The last step of the collection's path.
        leaf: String,
        /// The base name of the listed type, and its key parts (a bound names the leading ones).
        base: String,
        key: Vec<(String, Type)>,
    },
    /// The entries of an index that is not unique, by its parts.
    Index {
        index: String,
        /// The indexed node type.
        on: String,
        /// The parts given as arguments, each equal.
        leading: Vec<(String, Type)>,
        /// The last part, which `from` and `to` bound.
        bound: (String, Type),
    },
}

impl V2Listing {
    /// `list_customer_accounts` (Rust, Python).
    pub fn snake_name(&self) -> String {
        self.words.iter().map(|w| super::snake(w)).collect::<Vec<_>>().join("_")
    }

    /// `listCustomerAccounts` (TypeScript, Java).
    pub fn camel_name(&self) -> String {
        let mut it = self.words.iter();
        let first = it.next().map(|w| w.to_lowercase()).unwrap_or_default();
        first + &it.map(|w| pascal(w)).collect::<String>()
    }
}

/// The read a listing shows, else the one `get` shows.
fn list_read(n: &V2Node) -> Option<&V2Read> {
    n.reads.iter().find(|r| r.sources.contains(&ReadSource::List)).or_else(|| get_read(n)).or_else(|| n.reads.first())
}

/// The base name of a node whose read types give a condition class.
fn cond_of(n: &V2Node) -> Option<String> {
    n.reads.first().is_some_and(|r| read_slots(n, r).plain.iter().any(|f| f.shown == Shown::Plain)).then(|| n.base.clone())
}

impl V2Model {
    /// The listings of the model: one for each type the profile lets be listed (`list` or
    /// `range`; for the whole schema, every type) and for each index that is not unique and may
    /// be looked up. Two listings that would get one name are an error.
    pub fn listings(&self, sc: &Schema, opts: &DslOptions) -> Result<Vec<V2Listing>, String> {
        let profile = self.profile.as_ref().and_then(|p| sc.profile(p));
        let as_of = profile.is_none_or(|p| p.consistency.as_of);
        let plural_of = |name: &str| opts.plurals.get(name).cloned().unwrap_or_else(|| super::dsl::plural(name));
        let mut out: Vec<V2Listing> = vec![];
        for n in &self.nodes {
            let listed = profile.is_none_or(|p| {
                p.grants.iter().any(|g| matches!(g.verb, Verb::List | Verb::Range) && !g.propose && grant_type(&g.path).as_deref() == Some(n.tpath.as_str()))
            });
            let (Some(def), Some(read), true) = (sc.node(&n.tpath), list_read(n), listed) else { continue };
            let steps: Vec<&str> = n.tpath.split('/').collect();
            let mut parents = vec![];
            let mut words = vec!["list".to_string()];
            for i in 1..steps.len() {
                let up = steps[..i].join("/");
                let Some(p) = self.nodes.iter().find(|x| x.tpath == up) else { break };
                parents.push(p.base.clone());
                words.push(steps[i - 1].to_string());
            }
            if parents.len() + 1 != steps.len() {
                continue;
            }
            let leaf = steps[steps.len() - 1];
            words.push(plural_of(leaf));
            let key = def.key.iter().map(|k| (k.name.clone(), k.ty.clone())).collect();
            let source = ListSource::Child { parents, leaf: leaf.to_string(), base: n.base.clone(), key };
            let limit = profile.and_then(|p| {
                p.grants
                    .iter()
                    .filter(|g| matches!(g.verb, Verb::List | Verb::Range) && !g.propose && grant_type(&g.path).as_deref() == Some(n.tpath.as_str()))
                    .filter_map(|g| g.limit)
                    .min()
            });
            out.push(V2Listing { words, read: read.name.clone(), cond: cond_of(n), as_of, limit, source });
        }
        let mut ixs: Vec<&Index> = sc.indexes.iter().collect();
        ixs.sort_by(|a, b| a.name.cmp(&b.name));
        for ix in ixs {
            if !ix.ordered() || ix.unique || ix.cond.is_some() || ix.parts.iter().any(|p| p.func.is_some()) {
                continue;
            }
            if profile.is_some_and(|p| !p.grants.iter().any(|g| g.verb == Verb::Lookup && g.path == ix.name && !g.propose)) {
                continue;
            }
            let Some(def) = sc.node(&ix.on) else { continue };
            let root_path = ix.on.split('/').next().unwrap_or("");
            let Some(root) = self.nodes.iter().find(|n| n.tpath == root_path) else { continue };
            let Some(read) = get_read(root) else { continue };
            let on = self.nodes.iter().find(|n| n.tpath == ix.on);
            let parts: Vec<(String, Type)> = ix
                .parts
                .iter()
                .filter_map(|ip| {
                    let ty = def.key.iter().find(|k| k.name == ip.field).map(|k| k.ty.clone());
                    let ty = ty.or_else(|| def.field(&ip.field).map(|f| f.ty.clone()))?;
                    Some((ip.field.clone(), ty))
                })
                .collect();
            // Every part is one the model reads, so that the listing never asks by a hidden value.
            let visible = |f: &str| {
                def.key.iter().any(|k| k.name == f) || on.and_then(get_read).is_some_and(|r| r.fields.iter().any(|x| x.name == f && x.shown == Shown::Plain))
            };
            if parts.len() != ix.parts.len() || !parts.iter().all(|p| visible(&p.0) && bound_type(&p.1)) {
                continue;
            }
            let Some((bound, leading)) = parts.split_last() else { continue };
            let mut words = vec!["list".to_string(), plural_of(root_path), "by".to_string()];
            words.extend(parts.iter().map(|p| p.0.clone()));
            let source = ListSource::Index { index: ix.name.clone(), on: ix.on.clone(), leading: leading.to_vec(), bound: bound.clone() };
            // An asynchronous index holds the newest state only (native-protocol.md 4.10).
            out.push(V2Listing { words, read: read.name.clone(), cond: on.and_then(cond_of), as_of: as_of && !ix.asynchronous, limit: None, source });
        }
        let mut seen = std::collections::BTreeMap::new();
        for l in &out {
            let what = match &l.source {
                ListSource::Child { parents, base, .. } => format!("the listing of {base} under {}", parents.join("/")),
                ListSource::Index { index, .. } => format!("the index {index}"),
            };
            if let Some(other) = seen.insert(l.camel_name(), what.clone()) {
                return Err(format!("--api 2: {other} and {what} would both be {}; rename the index or name a plural (--plural)", l.camel_name()));
            }
        }
        Ok(out)
    }
}

/// One watch function of API 2 (`spec/sdk-dsl.md` 3.8).
#[derive(Debug, Clone)]
pub struct V2Watch {
    /// The words of the name: `["watch", "Customer", "Orders"]`.
    pub words: Vec<String>,
    /// The base name of the watched node type, and its type path.
    pub base: String,
    pub tpath: String,
    /// The levels of the path, root first: the type's step and the base name of its key type.
    pub levels: Vec<(String, String)>,
    /// The types a change may be of: the step's name (the change's `type`), the base name and the read.
    pub types: Vec<V2Changed>,
}

#[derive(Debug, Clone)]
pub struct V2Changed {
    pub leaf: String,
    pub base: String,
    pub read: String,
}

impl V2Model {
    /// One watch for each node type a `watch` grant starts at (without a profile, every type).
    pub fn watches(&self, sc: &Schema, opts: &DslOptions) -> Result<Vec<V2Watch>, String> {
        let profile = self.profile.as_ref().and_then(|p| sc.profile(p));
        let plural_of = |name: &str| opts.plurals.get(name).cloned().unwrap_or_else(|| super::dsl::plural(name));
        let mut out: Vec<V2Watch> = vec![];
        for n in &self.nodes {
            let granted = profile
                .is_none_or(|p| p.grants.iter().any(|g| g.verb == Verb::Watch && !g.propose && watched_type(&g.path).as_deref() == Some(n.tpath.as_str())));
            if !granted {
                continue;
            }
            let under = format!("{}/", n.tpath);
            let mut types: Vec<V2Changed> = vec![];
            for t in self.nodes.iter().filter(|t| t.tpath == n.tpath || t.tpath.starts_with(&under)) {
                let by = |s: ReadSource| t.reads.iter().find(|r| r.sources.contains(&s));
                let read = match profile {
                    Some(_) => by(ReadSource::Watch),
                    None => by(ReadSource::Watch).or_else(|| t.reads.first()),
                };
                let Some(read) = read else { continue };
                let leaf = t.tpath.rsplit('/').next().unwrap_or("").to_string();
                if types.iter().any(|x| x.leaf == leaf) {
                    return Err(format!("--api 2: two types named {leaf} are watched under {}: their changes cannot be told apart", n.tpath));
                }
                types.push(V2Changed { leaf, base: t.base.clone(), read: read.name.clone() });
            }
            if types.is_empty() {
                continue;
            }
            let steps: Vec<&str> = n.tpath.split('/').collect();
            let mut levels = vec![];
            let mut words = vec!["watch".to_string()];
            for i in 1..=steps.len() {
                let at = steps[..i].join("/");
                let Some(p) = self.nodes.iter().find(|x| x.tpath == at) else { break };
                levels.push((steps[i - 1].to_string(), p.base.clone()));
                if i < steps.len() {
                    words.push(steps[i - 1].to_string());
                }
            }
            if levels.len() != steps.len() {
                continue;
            }
            words.push(plural_of(steps[steps.len() - 1]));
            let name = format!("{}Change", n.base);
            if self.nodes.iter().any(|x| x.base == name || x.reads.iter().any(|r| r.name == name)) {
                return Err(format!("--api 2: the changes of {} and a type of the schema would both be {name}", n.tpath));
            }
            out.push(V2Watch { words, base: n.base.clone(), tpath: n.tpath.clone(), levels, types });
        }
        Ok(out)
    }
}

/// The type path a `watch` grant starts at (`Customer/{id}/**` is `Customer`).
fn watched_type(path: &str) -> Option<String> {
    let gp = super::GrantPath::parse(path).ok()?;
    let mut t = gp.aggregate.clone();
    for st in &gp.steps {
        if let super::Step::Type(x) = st {
            t = format!("{t}/{x}");
        }
    }
    Some(t)
}

impl V2Watch {
    /// `watch_customer_orders` (Rust, Python).
    pub fn snake_name(&self) -> String {
        self.words.iter().map(|w| super::snake(w)).collect::<Vec<_>>().join("_")
    }

    /// `watchCustomerOrders` (TypeScript, Java).
    pub fn camel_name(&self) -> String {
        let mut it = self.words.iter();
        let first = it.next().map(|w| w.to_lowercase()).unwrap_or_default();
        first + &it.map(|w| pascal(w)).collect::<String>()
    }
}

/// One include of API 2 (`spec/sdk-dsl.md` 3.7): a `ref` field of a listed read whose target the
/// model may `get` by the field's value alone.
#[derive(Debug, Clone)]
pub struct V2Include {
    /// The base name of the listed node type, and the read type its listing gives.
    pub base: String,
    pub read: String,
    pub field: String,
    pub optional: bool,
    /// The type path of the target (`Account/Txn`), and its `get` read.
    pub target: String,
    pub target_read: String,
}

impl V2Model {
    /// The includes of the pages of `listings` (not of index listings). A type named like the
    /// generated `<Type>Include` is an error.
    pub fn includes(&self, sc: &Schema, listings: &[V2Listing]) -> Result<Vec<V2Include>, String> {
        let mut out = vec![];
        for l in listings {
            let ListSource::Child { base, .. } = &l.source else { continue };
            let Some(n) = self.nodes.iter().find(|n| n.base == *base) else { continue };
            let (Some(def), Some(read)) = (sc.node(&n.tpath), n.reads.iter().find(|r| r.name == l.read)) else { continue };
            for f in read_slots(n, read).plain.iter().filter(|f| f.shown == Shown::Plain) {
                let Some(Type::Ref { target, by: None, .. }) = def.field(&f.name).map(|x| &x.ty) else { continue };
                if target.starts_with("../") {
                    continue;
                }
                let tpath = target.trim_start_matches('/');
                let Some(t) = self.nodes.iter().find(|t| t.tpath == tpath) else { continue };
                let Some(got) = get_read(t) else { continue };
                let name = format!("{base}Include");
                if self.nodes.iter().any(|x| x.base == name || x.reads.iter().any(|r| r.name == name)) {
                    return Err(format!("--api 2: the includes of {} and a type of the schema would both be {name}", n.tpath));
                }
                out.push(V2Include {
                    base: base.clone(),
                    read: read.name.clone(),
                    field: f.name.clone(),
                    optional: f.optional,
                    target: tpath.to_string(),
                    target_read: got.name.clone(),
                });
            }
        }
        Ok(out)
    }
}

/// Whether a value of the type is a key part's text on the wire.
fn bound_type(t: &Type) -> bool {
    matches!(t, Type::String { .. } | Type::Text | Type::Int { .. } | Type::Date | Type::Timestamp | Type::Decimal { .. } | Type::Ref { .. })
}

/// The type path a `list` or `range` grant lists (`Customer/{id}/Account` is `Customer/Account`).
fn grant_type(path: &str) -> Option<String> {
    let gp = super::GrantPath::parse(path).ok()?;
    let mut t = gp.aggregate.clone();
    for st in &gp.steps {
        if let super::Step::Type(x) = st {
            t = format!("{t}/{x}");
        }
    }
    matches!(gp.steps.last(), None | Some(super::Step::Type(_))).then_some(t)
}
