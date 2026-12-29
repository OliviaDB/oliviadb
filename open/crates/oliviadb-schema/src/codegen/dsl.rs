// SPDX-License-Identifier: Apache-2.0
//! The model of typed models and queries (`spec/sdk-dsl.md`): per node type its key, its fields
//! (as a profile shows them, or all of them for the whole schema), its variant cases, its child
//! types, its layout id, and the operations allowed on its paths; the schema's indexes and
//! searches. [`super::dsl_rust`] and the other writers turn it into code on each SDK's runtime.

use super::{Api, Kind, Lang, Sdk, model, pascal};
use crate::ir::*;
use std::collections::{BTreeMap, BTreeSet};

/// A field of a model.
#[derive(Debug, Clone)]
pub struct DField {
    /// The field's number (0 for a key part, which is no field).
    pub number: u32,
    pub name: String,
    pub ty: Type,
    /// Shown as masked text (a string) under the profile.
    pub masked: bool,
    /// Every read shows it, and it has a value (an optional field is not `required`: its
    /// type is the language's maybe type, null reads as none).
    pub required: bool,
    /// The schema declares it `optional` (`spec/schema.md` 3): it may have no value, and a
    /// patch may clear it.
    pub optional: bool,
}

impl DField {
    /// `min` and `max` of the field over a listing exist (`spec/native-protocol.md` 4.7):
    /// integer, decimal, float, string, text, date and timestamp fields that the profile shows
    /// as they are stored. Booleans, enums, bytes and references have no order.
    pub fn orderable(&self) -> bool {
        !self.masked
            && matches!(self.ty, Type::Int { .. } | Type::Decimal { .. } | Type::Float64 | Type::String { .. } | Type::Text | Type::Date | Type::Timestamp)
    }

    /// `sum` exists only for integer and decimal fields (a float's sum depends on the order of
    /// the additions).
    pub fn summable(&self) -> bool {
        !self.masked && matches!(self.ty, Type::Int { .. } | Type::Decimal { .. })
    }
}

/// A variant case: the discriminator's member and the case's fields.
#[derive(Debug, Clone)]
pub struct DCase {
    pub member: String,
    pub fields: Vec<DField>,
}

/// A discriminator field and its cases (every member of its enum, with or without fields).
#[derive(Debug, Clone)]
pub struct DVariant {
    pub field: String,
    pub cases: Vec<DCase>,
}

#[derive(Debug, Clone)]
pub struct DNode {
    pub tpath: String,
    /// The type's name, unique in the generated code (`Customer_Note` when two aggregates have
    /// a `Note`).
    pub name: String,
    pub parent: Option<usize>,
    pub key: Vec<(String, Type)>,
    /// Twins (duplicate keys or none): a node is named by its key and its ordinal.
    pub twin: bool,
    /// No key at all (`ordered`): a new node is inserted at the type's path.
    pub unkeyed: bool,
    /// Fields outside variant cases (a discriminator among them).
    pub fields: Vec<DField>,
    pub variants: Vec<DVariant>,
    /// Child types a tree read lists.
    pub tree_children: Vec<usize>,
    /// Child types reached by paths.
    pub children: Vec<usize>,
    pub layout: String,
    pub get: bool,
    pub tree: bool,
    pub list: bool,
    /// The most nodes per call the profile's `list` grant gives (the smallest of several); `None`: no limit.
    pub list_limit: Option<u64>,
    pub insert: bool,
    pub delete: bool,
    /// Fields an update may change (`None`: no update).
    pub update: Option<Vec<DField>>,
    /// The types a watch of this type's paths reports (it and the types under it the profile
    /// lets watch); `None`: no watch.
    pub watch: Option<Vec<usize>>,
    /// The fields a new node takes (all of the type's, as declared).
    pub new_fields: Vec<DField>,
    pub new_variants: Vec<DVariant>,
    /// The last key part is `auto per_parent` (spec/schema.md 4.11): a new node does not give it,
    /// the insert goes to `.../+` and the server assigns it (OliviaDB/oliviadb#560). A new node
    /// does not give its `auto commit_time` fields either: they are not in `new_fields`.
    pub auto_key: bool,
    /// The declared conditions a write may ask for by name (`spec/schema.md` 4.21): for a type the
    /// profile may update or delete, those that name only fields it shows (`spec/sdk-dsl.md` 3.1).
    pub conditions: Vec<String>,
}

impl DNode {
    /// Whether `put` (an update of a node that exists, an insert of one that does not, in one
    /// transaction) is generated: the profile grants both, the type has a unique key (a `put`
    /// names the node), and the update grant may change every field a new node sets (a `put`
    /// that finds the node sends them all).
    pub fn can_put(&self) -> bool {
        if !self.insert || self.unkeyed || self.twin || self.auto_key {
            return false;
        }
        let Some(upd) = &self.update else { return false };
        let new = self.new_fields.iter().chain(self.new_variants.iter().flat_map(|v| v.cases.iter().flat_map(|c| c.fields.iter())));
        new.into_iter().all(|f| upd.iter().any(|u| u.name == f.name))
    }

    /// The fields the model has, variant cases' fields included, as (number, name, type): the
    /// table by which the runtime reads a node written under another layout of the type
    /// (`spec/sdk-dsl.md` 1). The type is written as type descriptors write it
    /// (`codec::type_name`: `string(80)`, `decimal(18,2)`, the canonical JSON of an enum or a
    /// reference).
    pub fn numbered(&self) -> Vec<(u32, String, String)> {
        let mut v: Vec<(u32, String, String)> = vec![];
        let all = self.fields.iter().chain(self.variants.iter().flat_map(|x| x.cases.iter().flat_map(|c| c.fields.iter())));
        for f in all {
            if !v.iter().any(|(n, _, _)| *n == f.number) {
                v.push((f.number, f.name.clone(), crate::codec::type_name(&f.ty)));
            }
        }
        v.sort_by_key(|x| x.0);
        v
    }

    /// The names of the declared optional fields: the ones a node written by an older layout
    /// reads as absent, not as their type's default (OliviaDB/oliviadb#316).
    pub fn optional_names(&self) -> Vec<String> {
        let all = self.fields.iter().chain(self.variants.iter().flat_map(|x| x.cases.iter().flat_map(|c| c.fields.iter())));
        let mut v: Vec<String> = all.filter(|f| f.optional).map(|f| f.name.clone()).collect();
        v.dedup();
        v
    }
}

#[derive(Debug, Clone)]
pub struct DIndex {
    pub name: String,
    pub unique: bool,
    pub parts: Vec<(String, Type)>,
    /// The aggregate's root node.
    pub root: usize,
    /// True when the index is declared on the aggregate root itself (not a child type).
    pub on_root: bool,
}

#[derive(Debug, Clone)]
pub struct DSearch {
    pub aggregate: String,
    pub root: usize,
    pub hits: Vec<usize>,
}

#[derive(Debug, Clone)]
pub struct Dsl {
    pub schema: String,
    pub version: i64,
    pub profile: Option<String>,
    pub nodes: Vec<DNode>,
    pub indexes: Vec<DIndex>,
    /// The names of the unique indexes over the generated types (`IndexName`, `spec/sdk-dsl.md` 3.1).
    pub unique_indexes: Vec<String>,
    pub searches: Vec<DSearch>,
    /// Aggregates not generated, and why.
    pub skipped: Vec<String>,
    /// Plural overrides of collection steps (`Txn` -> `transactions`).
    pub plurals: BTreeMap<String, String>,
    /// Java: Jakarta Bean Validation annotations on the components of the new-node records.
    pub validation: bool,
    /// Java: emit Spring Data AggregateRepository interfaces and AggregateMapping configuration.
    pub spring: bool,
}

/// The constraint of a field's type that the server checks on a write, as the type descriptor
/// writes it (`string(40)`: UTF-8 bytes; `decimal(18,2)`: digits and fraction digits; `int32`,
/// `uint8`: the range; `bytes(4)`: hexadecimal of exactly that many bytes). Generated code gives it
/// to the runtime, which refuses a value before it is sent (the same 422 the server answers).
/// None for the types that have no limit of this kind (text, dates, enums, floats, booleans).
pub fn limit_text(t: &Type) -> Option<String> {
    match t {
        Type::String { len, chars: false, .. } => Some(format!("string({len})")),
        Type::String { len, chars: true, .. } => Some(format!("string({len} chars)")),
        Type::Decimal { precision, scale } => Some(format!("decimal({precision},{scale})")),
        Type::Int { bits, signed } => Some(format!("{}int{bits}", if *signed { "" } else { "u" })),
        Type::Bytes(n) => Some(format!("bytes({n})")),
        _ => None,
    }
}

/// How typed code is generated.
#[derive(Debug, Clone, Default)]
pub struct DslOptions {
    pub profile: Option<String>,
    /// Two or more profiles in one unit (`spec/sdk-dsl.md` 1.1); `profile` is then `None`.
    pub profiles: Vec<String>,
    pub sdk: Sdk,
    /// The name of the generated unit: Java package (default `com.oliviadb.gen.<schema>`), Rust
    /// crate name, Python package directory (API 2: the module file), TypeScript file stem.
    pub package: Option<String>,
    /// `Type=plural` overrides.
    pub plurals: BTreeMap<String, String>,
    /// Java: Jakarta Bean Validation annotations (`--validation`) on the components of the
    /// new-node records: `@Size(max = n)` (a UTF-8 byte count is at least the character count, so a
    /// string it refuses, the server refuses too, not the other way round), `@Digits`, `@Min`/`@Max`,
    /// `@NotNull` on required fields. They need `jakarta.validation:jakarta.validation-api`.
    pub validation: bool,
    /// Java: emit Spring Data AggregateRepository interfaces and AggregateMapping beans (`--spring`).
    pub spring: bool,
    /// API generation: `1` (default, the 0.5 typed facade) or `2` (the 0.6 facade, design `sdk-0.6`).
    pub api: u8,
    /// API 2: generate the whole schema with all grants (`AdminDb`) instead of one profile.
    pub admin: bool,
}

/// The layout id of a node type (`spec/schema.md` 4.1, "Layouts of the schema language").
pub fn layout_id(n: &NodeType) -> Result<String, String> {
    let (l, _) = oliviadb_core::layout::Layout::from_json(&crate::codec::layout_json(n)?).map_err(|e| e.to_string())?;
    Ok(l.id())
}

/// The plural of a type name's collection step: `s`, `es` after s/x/z/ch/sh, `ies` after a
/// consonant and `y` (`spec/sdk-dsl.md` 2).
pub fn plural(word: &str) -> String {
    let w = word;
    let lower = w.to_ascii_lowercase();
    if lower.ends_with('y') && w.len() > 1 && !"aeiou".contains(lower.as_bytes()[lower.len() - 2] as char) {
        return format!("{}ies", &w[..w.len() - 1]);
    }
    if ["s", "x", "z", "ch", "sh"].iter().any(|e| lower.ends_with(e)) {
        return format!("{w}es");
    }
    format!("{w}s")
}

fn dfield(f: &Field, masked: bool, required: bool) -> DField {
    DField { number: f.number, name: f.name.clone(), ty: f.ty.clone(), masked, required: required && !f.optional, optional: f.optional }
}

/// Split a node type's fields into plain fields and variant cases.
fn split(n: &NodeType, keep: impl Fn(&Field) -> Option<DField>) -> (Vec<DField>, Vec<DVariant>) {
    let mut fields: Vec<DField> = n.fields.iter().filter_map(&keep).collect();
    let mut variants = vec![];
    for v in &n.variants {
        let disc = n.fields.iter().find(|f| f.number == v.discriminator);
        let shown = disc.and_then(|d| fields.iter().find(|x| x.name == d.name)).filter(|x| !x.masked);
        let (Some(d), Some(_)) = (disc, shown) else {
            // The discriminator is not shown: the cases' fields are plain optional fields.
            for c in &v.cases {
                fields.extend(c.fields.iter().filter_map(&keep).map(|mut f| {
                    f.required = false;
                    f
                }));
            }
            continue;
        };
        let Type::Enum(members) = &d.ty else { continue };
        let cases = members
            .iter()
            .map(|m| {
                let fs =
                    v.cases.iter().filter(|c| c.values.iter().any(|x| x == &m.name || x == &m.value)).flat_map(|c| c.fields.iter().filter_map(&keep)).collect();
                DCase { member: m.name.clone(), fields: fs }
            })
            .collect();
        variants.push(DVariant { field: d.name.clone(), cases });
    }
    (fields, variants)
}

struct B<'a> {
    sc: &'a Schema,
    nodes: Vec<DNode>,
    by: BTreeMap<String, usize>,
}

impl<'a> B<'a> {
    fn node(&mut self, tpath: &str) -> Result<usize, String> {
        if let Some(i) = self.by.get(tpath) {
            return Ok(*i);
        }
        let n = self.sc.node(tpath).ok_or_else(|| format!("no type {tpath}"))?;
        let parent = match tpath.rsplit_once('/') {
            Some((p, _)) => Some(self.node(p)?),
            None => None,
        };
        let (new_fields, new_variants) = split(n, |f| (!f.auto_time).then(|| dfield(f, false, true)));
        let i = self.nodes.len();
        self.nodes.push(DNode {
            tpath: tpath.into(),
            name: n.name.clone(),
            parent,
            key: n.key.iter().map(|k| (k.name.clone(), k.ty.clone())).collect(),
            twin: n.twins != Twins::Unique,
            unkeyed: n.key.is_empty(),
            fields: vec![],
            variants: vec![],
            tree_children: vec![],
            children: vec![],
            layout: layout_id(n)?,
            get: false,
            tree: false,
            list: false,
            list_limit: None,
            insert: false,
            delete: false,
            update: None,
            watch: None,
            new_fields,
            new_variants,
            auto_key: n.key.last().is_some_and(|k| k.auto),
            conditions: vec![],
        });
        self.by.insert(tpath.into(), i);
        if let Some(p) = parent {
            self.nodes[p].children.push(i);
        }
        Ok(i)
    }
}

/// The declared conditions of `n` a generated client may ask for: those whose expression names no
/// field the profile hides or masks (asking for one of those is 403, `spec/schema.md` 4.21).
pub(super) fn conditions_shown(n: &NodeType, shown: &BTreeSet<&str>) -> Vec<String> {
    let hidden = |name: &str| !shown.contains(name) && n.all_fields().any(|f| f.name == name);
    let ok = |c: &&crate::ir::Condition| crate::rule::parse_text(&c.expr).is_ok_and(|e| !e.names().into_iter().any(hidden));
    n.conditions.iter().filter(ok).map(|c| c.name.clone()).collect()
}

/// The unique indexes over the written node types at `tpaths` (`spec/sdk-dsl.md` 3.1, `IndexName`).
pub(super) fn unique_index_names<'a>(sc: &Schema, tpaths: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let types: BTreeSet<&str> = tpaths.into_iter().collect();
    sc.indexes.iter().filter(|i| i.unique && types.contains(i.on.as_str())).map(|i| i.name.clone()).collect()
}

/// Work out the typed model of the whole schema (`profile` `None`) or of one profile.
pub fn dsl_model(sc: &Schema, opts: &DslOptions) -> Result<Dsl, String> {
    let mut b = B { sc, nodes: vec![], by: BTreeMap::new() };
    let mut skipped = vec![];
    let mut indexes = vec![];
    let mut searches = vec![];
    match &opts.profile {
        None => {
            for a in &sc.aggregates {
                if let Some(why) = crate::codec::unservable(a) {
                    skipped.push(format!("{}: {why}", a.name));
                    continue;
                }
                let mut all = vec![];
                a.root.walk(&a.name, &mut all);
                for (tp, n) in &all {
                    let i = b.node(tp)?;
                    let (fields, variants) = split(n, |f| Some(dfield(f, false, true)));
                    let nd = &mut b.nodes[i];
                    nd.fields = fields;
                    nd.variants = variants;
                    (nd.get, nd.tree, nd.list, nd.insert, nd.delete) = (true, true, true, true, true);
                    nd.update = Some(n.all_fields().map(|f| dfield(f, false, false)).collect());
                }
                for i in 0..b.nodes.len() {
                    b.nodes[i].tree_children = b.nodes[i].children.clone();
                }
                // Every type may be watched; its changes are its own and those under it.
                for (tp, _) in &all {
                    let i = b.by[tp];
                    let under: Vec<usize> = all.iter().filter(|(x, _)| x == tp || x.starts_with(&format!("{tp}/"))).map(|(x, _)| b.by[x]).collect();
                    b.nodes[i].watch = Some(under);
                }
                let root = b.by[&a.name];
                let hits = all.iter().map(|(tp, _)| b.by[tp]).collect();
                searches.push(DSearch { aggregate: a.name.clone(), root, hits });
            }
            for ix in sc.indexes.iter().filter(|i| i.ordered()) {
                let agg = ix.on.split('/').next().unwrap_or("");
                let Some(&root) = b.by.get(agg) else { continue };
                indexes.push(DIndex { name: ix.name.clone(), unique: ix.unique, parts: index_parts(sc, ix)?, root, on_root: !ix.on.contains('/') });
            }
        }
        Some(p) => {
            let api: Api = model(sc, p)?;
            // Types along every granted path, with the fields the profile shows.
            for nd in &api.nodes {
                let i = b.node(&nd.tpath)?;
                let n = sc.node(&nd.tpath).unwrap();
                if let Some(read) = &nd.read {
                    let shown: BTreeMap<&str, &super::FieldDef> = read.iter().map(|f| (f.name.as_str(), f)).collect();
                    // A case field is required of the nodes of its case when every read shows it
                    // (the flat `required` of the read is about fields every node has), so that a
                    // profile that shows every case field has one set of case types with the
                    // insert (OliviaDB/oliviadb#925).
                    let in_case = |name: &str| n.variants.iter().any(|v| v.cases.iter().any(|c| c.fields.iter().any(|x| x.name == name)));
                    let every_read = |name: &str| !nd.shapes.is_empty() && nd.shapes.iter().all(|s| s.shown.iter().any(|x| x == name));
                    let (fields, variants) = split(n, |f| {
                        shown.get(f.name.as_str()).map(|d| {
                            let masked = d.doc.ends_with("masked for this profile");
                            let required = d.required || (!masked && in_case(&f.name) && every_read(&f.name));
                            dfield(f, masked, required)
                        })
                    });
                    b.nodes[i].fields = fields;
                    b.nodes[i].variants = variants;
                }
                if let Some(patch) = &nd.patch {
                    let names: BTreeSet<&str> = patch.iter().map(|f| f.name.as_str()).collect();
                    b.nodes[i].update = Some(n.all_fields().filter(|f| names.contains(f.name.as_str())).map(|f| dfield(f, false, false)).collect());
                }
            }
            let mut tree_listings = BTreeSet::new();
            for m in &api.methods {
                match &m.kind {
                    Kind::Get { node, tree, .. } => {
                        let i = b.by[&api.nodes[*node].tpath];
                        b.nodes[i].get = true;
                        if *tree {
                            b.nodes[i].tree = true;
                            // The tree's child types, level by level. `get A/{id}/**` also grants
                            // reading every node of the subtree by its own path, with its own
                            // subtree (the guard's `covers` with the rest step): each type in it is
                            // gettable and treeable.
                            let mut stack = vec![*node];
                            while let Some(x) = stack.pop() {
                                let xi = b.by[&api.nodes[x].tpath];
                                b.nodes[xi].get = true;
                                b.nodes[xi].tree = true;
                                for (_, c) in api.nodes[x].tree.iter().flatten() {
                                    let ci = b.by[&api.nodes[*c].tpath];
                                    tree_listings.insert(ci);
                                    if !b.nodes[xi].tree_children.contains(&ci) {
                                        b.nodes[xi].tree_children.push(ci);
                                    }
                                    stack.push(*c);
                                }
                            }
                        }
                    }
                    Kind::List { node, limit, .. } => {
                        let nd = &mut b.nodes[b.by[&api.nodes[*node].tpath]];
                        nd.list_limit = match (nd.list, nd.list_limit, limit) {
                            (false, _, l) => *l,
                            (true, Some(a), Some(l)) => Some(a.min(*l)),
                            (true, _, _) => None,
                        };
                        nd.list = true;
                    }
                    Kind::Insert { node } => b.nodes[b.by[&api.nodes[*node].tpath]].insert = true,
                    Kind::Delete { node } => b.nodes[b.by[&api.nodes[*node].tpath]].delete = true,
                    Kind::Update { .. } => {}
                    Kind::Lookup { index, root: Some(r), .. } => {
                        let ix = sc.index(index).unwrap();
                        indexes.push(DIndex {
                            name: ix.name.clone(),
                            unique: ix.unique,
                            parts: index_parts(sc, ix)?,
                            root: b.by[&api.nodes[*r].tpath],
                            on_root: !ix.on.contains('/'),
                        });
                    }
                    Kind::Lookup { index, root: None, .. } => {
                        skipped.push(format!("lookup {index}: the profile does not show the record's root, which the typed lookup answers"))
                    }
                    Kind::Search { aggregate, hits, .. } => {
                        let hs = api.unions[*hits].nodes.iter().map(|n| b.by[&api.nodes[*n].tpath]).collect();
                        let root = b.node(aggregate)?;
                        searches.push(DSearch { aggregate: aggregate.clone(), root, hits: hs });
                    }
                    Kind::Watch { changes } => {
                        // The watched type is the shallowest of the types the grant reports.
                        let ns: Vec<usize> = api.unions[*changes].nodes.iter().map(|n| b.by[&api.nodes[*n].tpath]).collect();
                        if let Some(&top) = ns.iter().min_by_key(|i| b.nodes[**i].tpath.matches('/').count()) {
                            b.nodes[top].watch = Some(ns.clone());
                        }
                    }
                }
            }
            // The profile guard already allows these child listings without a grant limit
            // (the API includes them in a tree only when Access::List { limit: None } succeeds).
            // Apply this after explicit list/range grants so their order cannot hide the grant.
            for i in tree_listings {
                b.nodes[i].list = true;
                b.nodes[i].list_limit = None;
            }
            skipped.extend(api.skipped.iter().cloned());
        }
    }
    // Generated names unique across aggregates.
    let names: Vec<String> = b.nodes.iter().map(|n| n.name.clone()).collect();
    for n in &mut b.nodes {
        if names.iter().filter(|x| **x == n.name).count() > 1 {
            n.name = pascal(&n.tpath.replace('/', "_"));
        }
    }
    for n in &mut b.nodes {
        if !n.get || (n.update.is_none() && !n.delete) {
            continue;
        }
        let Some(ty) = sc.node(&n.tpath) else { continue };
        let fields = n.fields.iter().chain(n.variants.iter().flat_map(|v| v.cases.iter().flat_map(|c| c.fields.iter())));
        let shown: BTreeSet<&str> = fields.filter(|f| !f.masked).map(|f| f.name.as_str()).chain(n.key.iter().map(|(k, _)| k.as_str())).collect();
        n.conditions = conditions_shown(ty, &shown);
    }
    // A 409 `unique-index` answers a write, so only the types the code writes.
    let unique_indexes = unique_index_names(sc, b.nodes.iter().filter(|n| n.insert || n.update.is_some()).map(|n| n.tpath.as_str()));
    Ok(Dsl {
        schema: sc.name.clone(),
        version: sc.version,
        profile: opts.profile.clone(),
        nodes: b.nodes,
        indexes,
        unique_indexes,
        searches,
        skipped,
        plurals: opts.plurals.clone(),
        validation: opts.validation,
        spring: opts.spring,
    })
}

fn index_parts(sc: &Schema, ix: &Index) -> Result<Vec<(String, Type)>, String> {
    let on = sc.node(&ix.on).ok_or_else(|| format!("index {}: no type {}", ix.name, ix.on))?;
    ix.parts
        .iter()
        .map(|p| {
            let ty = match on.key.iter().find(|k| k.name == p.field) {
                Some(k) => k.ty.clone(),
                None => on.field(&p.field).ok_or_else(|| format!("index {}: no field {}", ix.name, p.field))?.ty.clone(),
            };
            Ok((p.field.clone(), ty))
        })
        .collect()
}

/// One parameter of a [`RefCtor`].
#[derive(Debug, Clone)]
pub struct RefParam {
    pub name: String,
    pub ty: Type,
    /// The node (index into [`Dsl::nodes`]) and the key part of it.
    pub node: usize,
    pub part: String,
}

/// A typed constructor of one reference field (OliviaDB/oliviadb#567): it takes the key parts of
/// the levels the field stores, which are the levels below where the reference starts (`ref ../Account`
/// stores the account's own key, an absolute `ref Merchant` the merchant's), and writes them as the
/// server shows the reference.
#[derive(Debug, Clone)]
pub struct RefCtor {
    pub field: String,
    /// The type path of the target node.
    pub target_tpath: String,
    /// Index of the target in [`Dsl::nodes`].
    pub target: usize,
    /// The parameters: (name, type) in level order; a name two levels share gets the level's type
    /// name in front.
    /// Each also names the node type and key part it is.
    pub params: Vec<RefParam>,
    /// For each level the stored text holds, the indexes of its parameters.
    pub levels: Vec<Vec<usize>>,
    /// The reference text of the field's declaration (`../Account`).
    pub decl: String,
}

impl Dsl {
    /// The typed constructors of the reference fields of `n` (read or new-node fields) whose target
    /// the generated code has, and whose levels have each a key that names one node (a type with
    /// twins or no key gets none: a reference to it names an ordinal).
    pub fn ref_ctors(&self, n: &DNode) -> Vec<RefCtor> {
        let Some(me) = self.nodes.iter().position(|x| x.tpath == n.tpath) else { return vec![] };
        let chain = |mut i: usize| {
            let mut c = vec![i];
            while let Some(p) = self.nodes[i].parent {
                c.push(p);
                i = p;
            }
            c.reverse();
            c
        };
        let mut seen: Vec<&str> = vec![];
        let mut out = vec![];
        for f in n
            .new_fields
            .iter()
            .chain(n.fields.iter())
            .chain(n.new_variants.iter().chain(n.variants.iter()).flat_map(|v| v.cases.iter().flat_map(|c| c.fields.iter())))
        {
            let Type::Ref { target, .. } = &f.ty else { continue };
            if f.masked || seen.contains(&f.name.as_str()) {
                continue;
            }
            seen.push(&f.name);
            let mut rest = target.as_str();
            let mut up = 0;
            while let Some(r) = rest.strip_prefix("../") {
                rest = r;
                up += 1;
            }
            let (mut cur, base_len) = if up > 0 {
                let mut a = Some(me);
                for _ in 0..up {
                    a = a.and_then(|i| self.nodes[i].parent);
                }
                let Some(a) = a else { continue };
                (a, chain(a).len())
            } else {
                let mut it = rest.trim_start_matches('/').split('/').filter(|s| !s.is_empty());
                let Some(r) = it.next().and_then(|a| self.nodes.iter().position(|x| x.tpath == a)) else { continue };
                // The first segment is the root, and the rest are its descendants below.
                let mut cur = r;
                let mut ok = true;
                for p in it {
                    match self.nodes[cur].children.iter().find(|c| self.nodes[**c].tpath.rsplit('/').next() == Some(p)) {
                        Some(c) => cur = *c,
                        None => ok = false,
                    }
                }
                if !ok {
                    continue;
                }
                out.extend(self.ref_ctor_of(f, target, cur, 0, &chain(cur)));
                continue;
            };
            let mut ok = true;
            for p in rest.split('/').filter(|s| !s.is_empty()) {
                match self.nodes[cur].children.iter().find(|c| self.nodes[**c].tpath.rsplit('/').next() == Some(p)) {
                    Some(c) => cur = *c,
                    None => ok = false,
                }
            }
            if !ok {
                continue;
            }
            out.extend(self.ref_ctor_of(f, target, cur, base_len, &chain(cur)));
        }
        out
    }

    fn ref_ctor_of(&self, f: &DField, decl: &str, target: usize, from: usize, chain: &[usize]) -> Option<RefCtor> {
        let levels_nodes = &chain[from.min(chain.len())..];
        if levels_nodes.is_empty() || levels_nodes.iter().any(|&i| self.nodes[i].twin || self.nodes[i].unkeyed || self.nodes[i].key.is_empty()) {
            return None;
        }
        let single = levels_nodes.len() == 1;
        let mut params: Vec<RefParam> = vec![];
        let mut levels = vec![];
        for &i in levels_nodes {
            let nd = &self.nodes[i];
            let ty = nd.tpath.rsplit('/').next().unwrap_or("");
            let mut idx = vec![];
            for (k, t) in &nd.key {
                let clash = !single && levels_nodes.iter().flat_map(|&j| self.nodes[j].key.iter()).filter(|(n2, _)| n2 == k).count() > 1;
                let name = if clash { format!("{}_{k}", super::snake(ty)) } else { k.clone() };
                idx.push(params.len());
                params.push(RefParam { name, ty: t.clone(), node: i, part: k.clone() });
            }
            levels.push(idx);
        }
        Some(RefCtor { field: f.name.clone(), target_tpath: self.nodes[target].tpath.clone(), target, params, levels, decl: decl.to_string() })
    }

    /// The collection step's name of a type (its plural, or the override).
    pub fn plural_of(&self, n: &DNode) -> String {
        self.plurals.get(&n.name).cloned().unwrap_or_else(|| plural(&n.name))
    }
}

/// The first name of `sc` that [`generate`] refuses for this language, and the refusal: for a caller that
/// has the schema's text and can say the line.
pub fn unwritable_name(sc: &Schema, lang: Lang, opts: &DslOptions) -> Option<(String, String)> {
    let profiles: Vec<&str> = opts.profile.iter().chain(&opts.profiles).map(String::as_str).collect();
    super::names::unwritable(sc, lang, opts.api, &profiles)
}

/// Generate typed code: (relative path, content) per file.
pub fn generate(sc: &Schema, lang: Lang, opts: &DslOptions) -> Result<Vec<(String, String)>, String> {
    let files = render(sc, lang, opts)?;
    if lang != Lang::OpenApi {
        let plain = super::plain_index_refs(sc);
        if opts.profiles.is_empty() {
            super::names::hidden_names(&dsl_model(&plain, opts)?, lang, &files)?;
        } else {
            for (_, _, m) in &super::multi::unit(&plain, lang, opts)?.modules {
                super::names::hidden_names(m, lang, &files)?;
            }
        }
    }
    Ok(files)
}

fn render(sc: &Schema, lang: Lang, opts: &DslOptions) -> Result<Vec<(String, String)>, String> {
    let plain = super::plain_index_refs(sc);
    let sc = &*plain;
    if lang == Lang::OpenApi {
        return super::openapi::render(sc, opts);
    }
    if let Some((_, refused)) = unwritable_name(sc, lang, opts) {
        return Err(refused);
    }
    if let Some(p) = opts.package.as_deref() {
        check_package(lang, p)?;
    }
    if !opts.profiles.is_empty() {
        if opts.api == 2 || opts.spring {
            return Err("several --profile are for the version 1 facade: leave out --api 2 and --spring".into());
        }
        let unit = super::multi::unit(sc, lang, opts)?;
        for (_, _, m) in &unit.modules {
            super::names::check(m, lang, true)?;
        }
        return match lang {
            Lang::Ts if opts.package.is_some() => Err("--package is not for several --profile with --lang ts: the files are named by the profiles".into()),
            Lang::Ts => Ok(super::dsl_ts::render_unit(&unit)),
            Lang::Rust => Ok(super::dsl_rust::render_unit(&unit, &opts.sdk, opts.package.as_deref())),
            Lang::Python => Ok(super::dsl_python::render_unit(&unit, opts.package.as_deref())),
            Lang::Java => {
                for (_, _, m) in &unit.modules {
                    if let Some((tpath, class, origin)) = super::dsl_java::runtime_clash(m) {
                        return Err(format!(
                            "java: the node type {tpath} would generate the class {class}, which is the name of {origin}; rename the type (or its aggregate) in the schema"
                        ));
                    }
                }
                Ok(super::dsl_java::render_unit(&unit, opts.package.as_deref()))
            }
            Lang::OpenApi => Err("several --profile are not for --lang openapi".into()),
        };
    }
    match opts.api {
        0 | 1 => {
            if opts.admin {
                return Err("--admin is for --api 2 (API 1 without --profile already generates the whole schema)".into());
            }
        }
        2 => {
            if opts.spring {
                return Err(
                    "--spring is for --api 1: version 2 code has no Spring repositories yet (OliviaDB/oliviadb#565); leave --spring out, or use --api 1".into(),
                );
            }
            super::names::check(&dsl_model(sc, opts)?, lang, false)?;
            return match lang {
                Lang::Rust => super::dsl_rust_v2::render(sc, opts),
                Lang::Ts => super::dsl_ts_v2::render(sc, opts),
                Lang::Python => super::dsl_python_v2::render(sc, opts),
                Lang::Java => super::dsl_java_v2::render(sc, opts),
                Lang::OpenApi => unreachable!("handled above"),
            };
        }
        n => return Err(format!("--api {n}: 1 or 2")),
    }
    let m = dsl_model(sc, opts)?;
    super::names::check(&m, lang, true)?;
    match lang {
        Lang::Rust => Ok(super::dsl_rust::render(&m, &opts.sdk, opts.package.as_deref())),
        Lang::Ts => Ok(super::dsl_ts::render(&m, opts.package.as_deref())),
        Lang::Python => Ok(super::dsl_python::render(&m, opts.package.as_deref())),
        Lang::Java => {
            // A node type whose generated class has the name of a class the code imports would not compile
            // (`Node` -> `NodePath`): refused, naming both (OliviaDB/oliviadb#623).
            if let Some((tpath, class, origin)) = super::dsl_java::runtime_clash(&m) {
                return Err(format!(
                    "java: the node type {tpath} would generate the class {class}, which is the name of {origin}; rename the type (or its aggregate) in the schema"
                ));
            }
            Ok(super::dsl_java::render(&m, opts.package.as_deref()))
        }
        Lang::OpenApi => unreachable!("handled above"),
    }
}

/// `--package NAME` must be a name the language accepts for the unit it names.
pub(super) fn check_package(lang: Lang, p: &str) -> Result<(), String> {
    let ident = |s: &str| !s.is_empty() && !s.starts_with(|c: char| c.is_ascii_digit()) && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    let ok = match lang {
        // Cargo: letters, digits, `-` and `_`, not starting with a digit.
        Lang::Rust => {
            !p.is_empty() && !p.starts_with(|c: char| c.is_ascii_digit() || c == '-') && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        }
        Lang::Python | Lang::Ts => ident(p),
        Lang::Java => p.split('.').all(ident),
        Lang::OpenApi => true,
    };
    if ok {
        Ok(())
    } else {
        Err(format!(
            "--package {p}: not a valid name for the generated {} (letters, digits, `_`{})",
            match lang {
                Lang::Rust => "crate",
                Lang::Java => "package",
                Lang::Ts => "module",
                _ => "package",
            },
            match lang {
                Lang::Rust => ", `-`",
                Lang::Java => ", `.` between parts",
                _ => "",
            }
        ))
    }
}

/// Why the inserts of a type need case types of their own, apart from the ones reads give: the
/// first difference, and what to change in the profile (OliviaDB/oliviadb#925). `None` when one
/// set of case types serves both.
pub fn case_difference(n: &DNode) -> Option<String> {
    for new in &n.new_variants {
        let disc = &new.field;
        let Some(read) = n.variants.iter().find(|v| &v.field == disc) else {
            return Some(format!("the reads do not show the discriminator `{disc}` as stored: show it in the profile's get and list, unmasked"));
        };
        for c in &new.cases {
            let Some(r) = read.cases.iter().find(|x| x.member == c.member) else { continue };
            for f in &c.fields {
                let what = match r.fields.iter().find(|x| x.name == f.name) {
                    None => "the reads do not show it: show it in the profile's get and list (`fields`, `except`)",
                    Some(x) if x.masked => "the reads show it masked: remove its mask",
                    Some(x) if x.required != f.required => "not every read shows it: show it in every get and list of the type",
                    Some(_) => continue,
                };
                return Some(format!("the field `{}` of the case `{}` of `{disc}` differs: {what}", f.name, c.member));
            }
            if let Some(f) = r.fields.iter().find(|x| !c.fields.iter().any(|y| y.name == x.name)) {
                return Some(format!(
                    "the field `{}` of the case `{}` of `{disc}` is read but not given by an insert (the server assigns it)",
                    f.name, c.member
                ));
            }
        }
    }
    None
}

/// One line per type whose reads and inserts have different case types under `--profile`.
pub fn case_notes(sc: &Schema, opts: &DslOptions) -> Result<Vec<String>, String> {
    if opts.profile.is_none() {
        return Ok(vec![]);
    }
    let plain = super::plain_index_refs(sc);
    let m = dsl_model(&plain, opts)?;
    Ok(m.nodes
        .iter()
        .filter(|n| n.insert && (n.get || n.list))
        .filter_map(|n| case_difference(n).map(|why| format!("{}: reads and inserts have different case types: {why}", n.tpath)))
        .collect())
}

/// What `--spring` leaves out: one line per root that gets no repository, with the reason
/// (empty for another language or without the option).
pub fn spring_notes(sc: &Schema, lang: Lang, opts: &DslOptions) -> Result<Vec<String>, String> {
    let plain = super::plain_index_refs(sc);
    let sc = &*plain;
    if lang != Lang::Java || !opts.spring {
        return Ok(vec![]);
    }
    Ok(super::dsl_java::spring_notes(&dsl_model(sc, opts)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plurals_as_the_spec_forms_them() {
        // spec/sdk-dsl.md 2: s; es after s, x, z, ch, sh; ies for a consonant and y.
        assert_eq!(plural("Account"), "Accounts");
        assert_eq!(plural("Address"), "Addresses");
        assert_eq!(plural("Box"), "Boxes");
        assert_eq!(plural("Batch"), "Batches");
        assert_eq!(plural("Policy"), "Policies");
        assert_eq!(plural("Day"), "Days");
    }

    // OliviaDB/oliviadb#120. The limits are the ones the server's codec enforces on a write
    // (`codec.rs`: `put_text`, `parse_decimal`, `put_be`), so each is a type descriptor.
    #[test]
    fn limits_are_the_types_descriptors() {
        let t = |s: &str| {
            limit_text(
                &crate::parse::parse(&format!("schema t version 1\naggregate A {{ key id: string(8)\n 1 f: {s} }}\n")).unwrap().aggregates[0].root.fields[0].ty,
            )
        };
        assert_eq!(t("string(40)").as_deref(), Some("string(40)"));
        assert_eq!(t("decimal(18,2)").as_deref(), Some("decimal(18,2)"));
        assert_eq!(t("int32").as_deref(), Some("int32"));
        assert_eq!(t("uint8").as_deref(), Some("uint8"));
        assert_eq!(t("text"), None);
        assert_eq!(t("bool"), None);
    }

    const SCHEMA: &str = "schema t version 1\naggregate A {\n key id: string(8)\n 1 name: string(20)\n 2 amount: decimal(18,2)\n 3 n: uint8\n}\n";

    #[test]
    fn generated_code_carries_the_limits() {
        let sc = crate::parse::parse(SCHEMA).unwrap();
        let text = |lang, validation| {
            let opts = DslOptions { validation, ..Default::default() };
            generate(&sc, lang, &opts).unwrap().into_iter().map(|(_, c)| c).collect::<Vec<_>>().join("\n")
        };
        let py = text(Lang::Python, false);
        assert!(py.contains("limit=\"string(20)\"") && py.contains("limit=\"decimal(18,2)\"") && py.contains("limit=\"uint8\""), "{py}");
        let rs = text(Lang::Rust, false);
        assert!(rs.contains("(\"name\", \"string(20)\")") && rs.contains("(\"amount\", \"decimal(18,2)\")") && rs.contains("(\"n\", \"uint8\")"), "{rs}");
        let ts = text(Lang::Ts, false);
        assert!(ts.contains("limit: \"string(20)\"") && ts.contains("limit: \"decimal(18,2)\""), "{ts}");
        // A JSON Schema of each new node, with the limits as standard keywords and `x-oliviadb-limit`.
        assert!(ts.contains("maxLength: 20, \"x-oliviadb-limit\": \"string(20)\"") && ts.contains("minimum: 0, maximum: 255"), "{ts}");
        // decimal(18,2): at most 16 integer digits and 2 fraction digits (OliviaDB/oliviadb#270).
        assert!(ts.contains("pattern: \"^[+-]?(0*\\\\d{1,16}(\\\\.\\\\d{0,2})?|\\\\.\\\\d{1,2})$\""), "{ts}");
        // The wire name of each property.
        assert!(ts.contains("\"name\": { \"x-oliviadb-field\": \"name\", type: \"string\""), "{ts}");
        // Python: the limits as `Annotated` metadata of the new classes.
        assert!(py.contains("Annotated[str, _c.MaxLen(20)]") && py.contains("_c.Digits(18, 2)") && py.contains("_c.Ge(0), _c.Le(255)"), "{py}");
        // Bean Validation annotations only with the option.
        assert!(!text(Lang::Java, false).contains("jakarta.validation"));
        let java = text(Lang::Java, true);
        for want in [
            "@jakarta.validation.constraints.Size(max = 20)",
            "@jakarta.validation.constraints.Digits(integer = 16, fraction = 2)",
            "@jakarta.validation.constraints.Max(255L)",
            "@jakarta.validation.constraints.NotNull",
        ] {
            assert!(java.contains(want), "{want} in {java}");
        }
    }

    // OliviaDB/oliviadb#270: the JSON Schema of a node with a variant lists the members of the
    // discriminator and constrains each case's fields; a decimal has its integer-digit bound.
    #[test]
    fn typescript_json_schema_of_a_variant_and_a_decimal() {
        let sc = crate::parse::parse(
            "schema t version 1\naggregate A {\n key id: string(8)\n 1 kind: enum { small = \"S\", large = \"LG\" }\n 2 total_due: decimal(5,2)\n 3 frac: decimal(4,4)\n 4 whole: decimal(3)\n variant on kind {\n  small { 5 size: uint8 }\n  large { 6 floors: int32 }\n }\n}\n",
        )
        .unwrap();
        let ts = generate(&sc, Lang::Ts, &DslOptions::default()).unwrap().into_iter().map(|(_, c)| c).collect::<Vec<_>>().join("\n");
        let schema = ts.lines().find(|l| l.starts_with("export const NewASchema")).unwrap();
        // The discriminator is its enum's members, not `{}`.
        assert!(schema.contains("\"kind\": { \"x-oliviadb-field\": \"kind\", enum: [\"small\", \"large\"] }"), "{schema}");
        // Each case: its value, its required field, and only its own property names.
        assert!(schema.contains("\"kind\": { const: \"small\" }") && schema.contains("\"kind\": { const: \"large\" }"), "{schema}");
        assert!(schema.contains("required: [\"kind\", \"size\"]") && schema.contains("required: [\"kind\", \"floors\"]"), "{schema}");
        assert!(schema.contains("propertyNames: { enum: [\"id\", \"kind\", \"total_due\", \"frac\", \"whole\", \"size\"] }"), "{schema}");
        // The case fields are properties of the object too, so `additionalProperties: false` passes them.
        assert!(schema.contains("minimum: 0, maximum: 255") && schema.contains("allOf: [{ oneOf:"), "{schema}");
        // Properties carry the wire names, not the interface's camel case (OliviaDB/oliviadb#270).
        assert!(schema.contains("\"total_due\": { \"x-oliviadb-field\": \"total_due\"") && !schema.contains("totalDue"), "{schema}");
        assert!(ts.contains("export function newANewJson") || ts.contains("export function newAJson"), "{ts}");
        // decimal(5,2): 3 integer digits; decimal(4,4): no integer digit but zeros; decimal(3): none after the point.
        assert!(schema.contains("^[+-]?(0*\\\\d{1,3}(\\\\.\\\\d{0,2})?|\\\\.\\\\d{1,2})$"), "{schema}");
        assert!(schema.contains("^[+-]?(0+(\\\\.\\\\d{0,4})?|\\\\.\\\\d{1,4})$"), "{schema}");
        assert!(schema.contains("^[+-]?(0*\\\\d{1,3}\\\\.?)$"), "{schema}");
    }
}
