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
    /// Every read shows it.
    pub required: bool,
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
}

impl DNode {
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
}

#[derive(Debug, Clone)]
pub struct DIndex {
    pub name: String,
    pub unique: bool,
    pub parts: Vec<(String, Type)>,
    /// The aggregate's root node.
    pub root: usize,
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
    pub searches: Vec<DSearch>,
    /// Aggregates not generated, and why.
    pub skipped: Vec<String>,
    /// Plural overrides of collection steps (`Txn` -> `transactions`).
    pub plurals: BTreeMap<String, String>,
}

/// How typed code is generated.
#[derive(Debug, Clone, Default)]
pub struct DslOptions {
    pub profile: Option<String>,
    pub sdk: Sdk,
    /// Java: the package (default `com.oliviadb.gen.<schema>`).
    pub package: Option<String>,
    /// `Type=plural` overrides.
    pub plurals: BTreeMap<String, String>,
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
    DField { number: f.number, name: f.name.clone(), ty: f.ty.clone(), masked, required }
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
        let (new_fields, new_variants) = split(n, |f| Some(dfield(f, false, true)));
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
        });
        self.by.insert(tpath.into(), i);
        if let Some(p) = parent {
            self.nodes[p].children.push(i);
        }
        Ok(i)
    }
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
            for ix in sc.indexes.iter().filter(|i| i.vector.is_none()) {
                let agg = ix.on.split('/').next().unwrap_or("");
                let Some(&root) = b.by.get(agg) else { continue };
                indexes.push(DIndex { name: ix.name.clone(), unique: ix.unique, parts: index_parts(sc, ix)?, root });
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
                    let (fields, variants) =
                        split(n, |f| shown.get(f.name.as_str()).map(|d| dfield(f, d.doc.ends_with("masked for this profile"), d.required)));
                    b.nodes[i].fields = fields;
                    b.nodes[i].variants = variants;
                }
                if let Some(patch) = &nd.patch {
                    let names: BTreeSet<&str> = patch.iter().map(|f| f.name.as_str()).collect();
                    b.nodes[i].update = Some(n.all_fields().filter(|f| names.contains(f.name.as_str())).map(|f| dfield(f, false, false)).collect());
                }
            }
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
                        indexes.push(DIndex { name: ix.name.clone(), unique: ix.unique, parts: index_parts(sc, ix)?, root: b.by[&api.nodes[*r].tpath] });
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
    Ok(Dsl {
        schema: sc.name.clone(),
        version: sc.version,
        profile: opts.profile.clone(),
        nodes: b.nodes,
        indexes,
        searches,
        skipped,
        plurals: opts.plurals.clone(),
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

impl Dsl {
    /// The collection step's name of a type (its plural, or the override).
    pub fn plural_of(&self, n: &DNode) -> String {
        self.plurals.get(&n.name).cloned().unwrap_or_else(|| plural(&n.name))
    }
}

/// Generate typed code: (relative path, content) per file.
pub fn generate(sc: &Schema, lang: Lang, opts: &DslOptions) -> Result<Vec<(String, String)>, String> {
    let m = dsl_model(sc, opts)?;
    match lang {
        Lang::Rust => Ok(super::dsl_rust::render(&m, &opts.sdk)),
        Lang::Ts => Ok(super::dsl_ts::render(&m)),
        Lang::Python => Ok(super::dsl_python::render(&m)),
        Lang::Java => Ok(super::dsl_java::render(&m, opts.package.as_deref())),
    }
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
}
