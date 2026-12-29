// SPDX-License-Identifier: Apache-2.0
//! Typed models and queries in Rust (`spec/sdk-dsl.md`): a crate on the Rust SDK, whose
//! module `oliviadb::dsl` makes every request. Per node type: the model, its key and paths,
//! its collection, its patch and its new-node type, and the grant traits on the paths the
//! profile grants.

use super::dsl::{DField, DNode, DVariant, Dsl};
use super::{Sdk, pascal, snake};
use crate::ir::Type;
use std::fmt::Write;

const KEYWORDS: &[&str] = &[
    "as",
    "break",
    "const",
    "continue",
    "crate",
    "else",
    "enum",
    "extern",
    "false",
    "fn",
    "for",
    "if",
    "impl",
    "in",
    "let",
    "loop",
    "match",
    "mod",
    "move",
    "mut",
    "pub",
    "ref",
    "return",
    "self",
    "Self",
    "static",
    "struct",
    "super",
    "trait",
    "true",
    "type",
    "unsafe",
    "use",
    "where",
    "while",
    "async",
    "await",
    "dyn",
    "abstract",
    "become",
    "box",
    "do",
    "final",
    "macro",
    "override",
    "priv",
    "typeof",
    "unsized",
    "virtual",
    "yield",
    "try",
    "gen",
    // Names of the generated code and of the runtime's traits.
    "key",
    "all",
    "path",
    "sdk_origin",
    "try_node",
    "decode",
    "to_fields",
    "new",
    "is_tree",
    "ordinal",
    "node",
];

pub(super) fn id(s: &str) -> String {
    let n = snake(s);
    if KEYWORDS.contains(&n.as_str()) { format!("{n}_") } else { n }
}

fn q(s: &str) -> String {
    format!("{s:?}")
}

struct W<'a> {
    m: &'a Dsl,
    out: String,
    /// Several profiles in one unit: constructors go on the path types (`spec/sdk-dsl.md` 1.1).
    unit: Option<&'a super::multi::Unit>,
}

impl W<'_> {
    fn enum_name(&self, n: &DNode, field: &str) -> String {
        format!("{}{}", n.name, pascal(field))
    }

    /// The Rust type of a field as the model reads it.
    fn ty(&self, n: &DNode, f: &DField) -> String {
        if f.masked {
            return "String".into();
        }
        self.decl_ty(n, &f.name, &f.ty)
    }

    fn decl_ty(&self, n: &DNode, field: &str, t: &Type) -> String {
        match t {
            Type::String { .. } | Type::Text => "String".into(),
            Type::Bytes(_) => "Vec<u8>".into(),
            Type::Int { bits, signed } => format!("{}{}", if *signed { "i" } else { "u" }, (*bits).max(8)),
            Type::Decimal { .. } => "Decimal".into(),
            Type::Date => "Date".into(),
            Type::Timestamp => "Timestamp".into(),
            Type::Bool => "bool".into(),
            Type::Float64 => "f64".into(),
            Type::Enum(_) => self.enum_name(n, field),
            Type::Ref { target, .. } => format!("Ref<{}>", self.ref_target(n, target).unwrap_or_else(|| "()".into())),
        }
    }

    /// The model a reference names, when the generated code has it.
    fn ref_target(&self, n: &DNode, target: &str) -> Option<String> {
        let mut rest = target;
        let mut at: Option<usize> = None;
        let mut start = Some(self.m.nodes.iter().position(|x| x.tpath == n.tpath)?);
        while let Some(r) = rest.strip_prefix("../") {
            rest = r;
            start = start.and_then(|i| self.m.nodes[i].parent);
            at = start;
        }
        let mut parts = rest.split('/').filter(|s| !s.is_empty());
        let mut cur = match at {
            Some(i) => i,
            None => {
                let a = parts.next()?;
                self.m.nodes.iter().position(|x| x.tpath == a)?
            }
        };
        for p in parts {
            cur = *self.m.nodes[cur].children.iter().find(|c| self.m.nodes[**c].tpath.rsplit('/').next() == Some(p))?;
        }
        Some(self.m.nodes[cur].name.clone())
    }

    fn line(&mut self, s: &str) {
        self.out.push_str(s);
        self.out.push('\n');
    }

    fn enums(&mut self, n: &DNode) {
        let mut seen = vec![];
        let disc: Vec<&str> = n.variants.iter().map(|v| v.field.as_str()).collect();
        for f in n.fields.iter().chain(&n.new_fields).chain(n.variants.iter().chain(&n.new_variants).flat_map(|v| v.cases.iter().flat_map(|c| &c.fields))) {
            let Type::Enum(members) = &f.ty else { continue };
            if seen.contains(&f.name)
                || disc.contains(&f.name.as_str())
                || (n.variants.is_empty() && n.new_variants.iter().any(|v| v.field == f.name) && !n.fields.iter().any(|x| x.name == f.name))
            {
                continue;
            }
            seen.push(f.name.clone());
            let name = self.enum_name(n, &f.name);
            self.line(&format!("/// `{}.{}`: {}.", n.tpath, f.name, members.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", ")));
            self.line("#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]");
            self.line(&format!("pub enum {name} {{"));
            for m in members {
                self.line(&format!("    {},", pascal(&m.name)));
            }
            self.line("}");
            self.line(&format!("impl Val for {name} {{"));
            self.line(&format!("    fn from_json(v: &Value) -> Option<{name}> {{"));
            self.line("        Some(match v.as_str()? {");
            for m in members {
                self.line(&format!("            {} => {name}::{},", q(&m.name), pascal(&m.name)));
            }
            self.line("            _ => return None,");
            self.line("        })");
            self.line("    }");
            self.line("    fn to_json(&self) -> Value {");
            self.line("        json!(match self {");
            for m in members {
                self.line(&format!("            {name}::{} => {},", pascal(&m.name), q(&m.name)));
            }
            self.line("        })");
            self.line("    }");
            self.line("}");
        }
    }

    /// A discriminator's enum of cases (`suffix` "" for the read form, "New" for inserts).
    fn variant_enum(&mut self, n: &DNode, v: &DVariant, suffix: &str) {
        let name = format!("{}{suffix}", self.enum_name(n, &v.field));
        self.line(&format!("/// `{}.{}` and the fields of its case.", n.tpath, v.field));
        self.line("#[derive(Debug, Clone, PartialEq)]");
        self.line(&format!("pub enum {name} {{"));
        for c in &v.cases {
            if c.fields.is_empty() {
                self.line(&format!("    {},", pascal(&c.member)));
            } else {
                let fs: Vec<String> = c.fields.iter().map(|f| format!("{}: {}", id(&f.name), self.opt_ty(n, f))).collect();
                self.line(&format!("    {} {{ {} }},", pascal(&c.member), fs.join(", ")));
            }
        }
        self.line("}");
        // Decoding and the fields it writes.
        self.line(&format!("impl {name} {{"));
        self.line(&format!("    fn read(r: &Raw) -> Result<{name}> {{"));
        self.line(&format!("        Ok(match r.text({})?.as_str() {{", q(&v.field)));
        for c in &v.cases {
            let fs: Vec<String> = c.fields.iter().map(|f| format!("{}: {}", id(&f.name), getter(f))).collect();
            if fs.is_empty() {
                self.line(&format!("            {} => {name}::{},", q(&c.member), pascal(&c.member)));
            } else {
                self.line(&format!("            {} => {name}::{} {{ {} }},", q(&c.member), pascal(&c.member), fs.join(", ")));
            }
        }
        self.line(&format!("            x => return Err(Error::Decode(format!(\"{}.{}: {{x}} is no member\"))),", n.tpath, v.field));
        self.line("        })");
        self.line("    }");
        self.line("    fn write(&self, m: &mut Map<String, Value>) {");
        self.line("        match self {");
        for c in &v.cases {
            let names: Vec<String> = c.fields.iter().map(|f| id(&f.name)).collect();
            let pat = if names.is_empty() { String::new() } else { format!(" {{ {} }}", names.join(", ")) };
            self.line(&format!("            {name}::{}{pat} => {{", pascal(&c.member)));
            self.line(&format!("                m.insert({}.into(), json!({}));", q(&v.field), q(&c.member)));
            for f in &c.fields {
                self.put("m", f, &id(&f.name), true);
            }
            self.line("            }");
        }
        self.line("        }");
        self.line("    }");
        self.line("}");
    }

    fn opt_ty(&self, n: &DNode, f: &DField) -> String {
        let t = self.ty(n, f);
        if f.required { t } else { format!("Option<{t}>") }
    }

    /// `m.insert(name, value)` for a field held in `expr` (a reference when `by_ref`).
    fn put(&mut self, m: &str, f: &DField, expr: &str, by_ref: bool) {
        let e = if by_ref { expr.to_string() } else { format!("&{expr}") };
        if f.required {
            self.line(&format!("                {m}.insert({}.into(), Val::to_json({e}));", q(&f.name)));
        } else if f.optional {
            // No value is written as null: an insert leaves the field absent, an update clears it.
            self.line(&format!("                {m}.insert({}.into(), match {e} {{ Some(x) => Val::to_json(x), None => Value::Null }});", q(&f.name)));
        } else {
            self.line(&format!("                if let Some(x) = {e} {{ {m}.insert({}.into(), Val::to_json(x)); }}", q(&f.name)));
        }
    }

    fn node(&mut self, i: usize) {
        let n = &self.m.nodes[i];
        if !n.conditions.is_empty() {
            self.out.push_str(&condition_enum(&n.name, &n.tpath, &n.conditions));
        }
        let n = self.m.nodes[i].clone();
        if !self.unit.is_some_and(|u| u.takes_model(&n)) {
            self.model(i);
        }
        if self.unit.is_none() {
            self.line(&format!("impl {} {{", n.name));
            self.node_of(i);
            self.ref_ctors(&n);
            self.line("}");
        }
        self.paths(i);
        match self.unit {
            None => {
                self.patch(i, new_differs(&n));
                self.new_node(i, new_differs(&n));
            }
            Some(u) => {
                if !u.takes_patch(&n) {
                    self.patch(i, new_differs(&n));
                }
                if !u.takes_model(&n) {
                    self.new_node(i, new_differs(&n));
                }
            }
        }
    }

    /// The model of a node type: enums, struct and `Model`.
    fn model(&mut self, i: usize) {
        let n = &self.m.nodes[i];
        let name = n.name.clone();
        self.line(&format!("// ---- {} ----", n.tpath));
        self.enums(n);
        for v in n.variants.clone() {
            self.variant_enum(n, &v, "");
        }
        if new_differs(n) {
            for v in n.new_variants.clone() {
                self.variant_enum(n, &v, "New");
            }
        }
        // The model.
        let readable = n.get || n.list || self.m.searches.iter().any(|s| s.hits.contains(&i)) || self.m.indexes.iter().any(|x| x.root == i);
        self.line(&format!("/// A `{}` node{}.", n.tpath, if self.m.profile.is_some() { " as the profile shows it" } else { "" }));
        // ``Debug`` is written below: it leaves ``sdk_origin`` out.
        self.line("#[derive(Clone, PartialEq)]");
        self.line(&format!("pub struct {name} {{"));
        let mut shown: Vec<String> = vec![];
        for (k, t) in &n.key {
            shown.push(id(k));
            self.line(&format!("    pub {}: {},", id(k), self.decl_ty(n, k, t)));
        }
        if n.twin {
            shown.push("ordinal".into());
            self.line("    /// The twin's ordinal (`~` in paths).");
            self.line("    pub ordinal: Option<String>,");
        }
        shown.push("path".into());
        self.line("    /// The node's path as the server named it (`None` for a model a program built); see `node()`.");
        self.line("    pub path: Option<Path>,");
        self.line("    /// Filled by the SDK: the path this node was read with, which `node()` compares (kept by `..model`).");
        self.line("    #[doc(hidden)]");
        self.line("    pub sdk_origin: oliviadb::dsl::Origin,");
        let disc: Vec<String> = n.variants.iter().map(|v| v.field.clone()).collect();
        for f in &n.fields {
            shown.push(id(&f.name));
            if disc.contains(&f.name) {
                let t = self.enum_name(n, &f.name);
                self.line(&format!("    pub {}: {},", id(&f.name), if f.required { t } else { format!("Option<{t}>") }));
            } else {
                self.line(&format!("    pub {}: {},", id(&f.name), self.opt_ty(n, f)));
            }
        }
        for c in n.tree_children.clone() {
            let cn = &self.m.nodes[c];
            shown.push(id(&self.m.plural_of(cn)));
            self.line(&format!("    pub {}: Vec<{}>,", id(&self.m.plural_of(cn)), cn.name));
        }
        if !n.tree_children.is_empty() {
            self.line("    /// Filled by a tree read: the child listings above are complete only then.");
            shown.push("is_tree".into());
            self.line("    pub is_tree: bool,");
        }
        self.line("}");
        self.line(&format!("impl std::fmt::Debug for {name} {{"));
        self.line("    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {");
        let fields: String = shown.iter().map(|x| format!(".field({}, &self.{x})", q(x.trim_start_matches("r#")))).collect();
        self.line(&format!("        f.debug_struct({}){fields}.finish()", q(&name)));
        self.line("    }");
        self.line("}");
        let _ = readable;
        self.line(&format!("impl Model for {name} {{"));
        self.line(&format!("    const TYPE: &'static str = {};", q(&n.tpath)));
        self.line(&format!("    const LAYOUT: &'static str = {};", q(&n.layout)));
        let numbered: Vec<String> = n.numbered().iter().map(|(no, f, t)| format!("({no}, {}, {})", q(f), q(t))).collect();
        self.line(&format!("    const FIELDS: &'static [(u32, &'static str, &'static str)] = &[{}];", numbered.join(", ")));
        let keys: Vec<String> = n.key.iter().map(|(k, _)| q(k)).collect();
        if !keys.is_empty() {
            self.line(&format!("    const KEY: &'static [&'static str] = &[{}];", keys.join(", ")));
        }
        let opt: Vec<String> = n.optional_names().iter().map(|f| q(f)).collect();
        if !opt.is_empty() {
            self.line(&format!("    const OPTIONAL: &'static [&'static str] = &[{}];", opt.join(", ")));
        }
        self.line("    fn decode(r: &Raw) -> Result<Self> {");
        self.line(&format!("        Ok({name} {{"));
        for (k, _) in &n.key {
            self.line(&format!("            {}: r.key({})?,", id(k), q(k)));
        }
        if n.twin {
            self.line("            ordinal: r.ordinal(),");
        }
        self.line("            path: r.path(),");
        self.line("            sdk_origin: r.origin(),");
        for f in &n.fields {
            if disc.contains(&f.name) {
                let t = self.enum_name(n, &f.name);
                if f.required {
                    self.line(&format!("            {}: {t}::read(r)?,", id(&f.name)));
                } else {
                    self.line(&format!(
                        "            {}: if r.v[\"fields\"].get({}).is_some() {{ Some({t}::read(r)?) }} else {{ None }},",
                        id(&f.name),
                        q(&f.name)
                    ));
                }
            } else {
                self.line(&format!("            {}: {},", id(&f.name), getter(f)));
            }
        }
        for c in n.tree_children.clone() {
            let cn = &self.m.nodes[c];
            self.line(&format!("            {}: r.children({})?,", id(&self.m.plural_of(cn)), q(cn.tpath.rsplit('/').next().unwrap())));
        }
        if !n.tree_children.is_empty() {
            self.line("            is_tree: r.is_tree(),");
        }
        self.line("        })");
        self.line("    }");
        self.line("    fn to_fields(&self) -> Map<String, Value> {");
        self.line("        #[allow(unused_mut)]");
        self.line("        let mut m = Map::new();");
        for f in &n.fields {
            if f.masked {
                continue;
            }
            if disc.contains(&f.name) {
                if f.required {
                    self.line(&format!("        self.{}.write(&mut m);", id(&f.name)));
                } else {
                    self.line(&format!("        if let Some(x) = &self.{} {{ x.write(&mut m); }}", id(&f.name)));
                }
            } else {
                let fd = f.clone();
                self.put("m", &fd, &format!("self.{}", id(&f.name)), false);
            }
        }
        self.line("        m");
        self.line("    }");
        // What an update cannot write, for `update_checked` to refuse a change of it (the key, the
        // twin's ordinal, the path, the masked fields and the child listings): OliviaDB/oliviadb#339.
        let mut fixed: Vec<String> = n.key.iter().map(|(k, _)| format!("&self.{}", id(k))).collect();
        if n.twin {
            fixed.push("&self.ordinal".into());
        }
        fixed.push("&self.path".into());
        for f in &n.fields {
            if f.masked && !disc.contains(&f.name) {
                fixed.push(format!("&self.{}", id(&f.name)));
            }
        }
        for c in n.tree_children.clone() {
            let cn = &self.m.nodes[c];
            fixed.push(format!("&self.{}", id(&self.m.plural_of(cn))));
        }
        self.line("    fn fixed(&self) -> Option<String> {");
        // A tuple is `Debug` up to twelve members.
        let tuples: Vec<String> = fixed.chunks(12).map(|c| format!("({},)", c.join(", "))).collect();
        self.line(&format!("        Some(format!(\"{}\", {}))", "{:?}".repeat(tuples.len()), tuples.join(", ")));
        self.line("    }");
        self.line("}");
        if self.unit.is_some() && n.twin {
            self.line(&format!("impl {name} {{"));
            self.twin_id();
            self.line("}");
        }
    }

    /// `node` and `try_node`: methods of the model, or functions of its path type that take it.
    fn node_of(&mut self, i: usize) {
        let n = self.m.nodes[i].clone();
        let name = n.name.clone();
        let (arg, me, call) = match self.unit {
            None => ("&self".to_string(), "self", "self.node()"),
            Some(_) => (format!("m: &{name}"), "m", "Self::node(m)"),
        };
        self.line("    /// The typed path of this node, as the server named it: what `update`, `delete` and `get` take.");
        self.line("    /// `None` for a model without a path. A model whose `path` is not the one it was read with (built by the");
        self.line("    /// program, or its `path` or key changed) gives a handle that refuses every request with the reason:");
        self.line("    /// [`Self::try_node`] says it at once.");
        // The handle that names the node without a model: the key of the root and the parent's children.
        let mut chain = vec![];
        let mut at = Some(i);
        while let Some(j) = at {
            let x = &self.m.nodes[j];
            let step = match x.parent {
                Some(_) => format!("{}(..)", id(&snake(x.tpath.rsplit('/').next().unwrap_or(&x.tpath)))),
                None => format!("{}::key(..)", x.name),
            };
            chain.push(step);
            at = x.parent;
        }
        chain.reverse();
        let handle = chain.join(".");
        let keys: Vec<String> = n.key.iter().map(|(k, _)| format!("enc(&key_part(&{me}.{}))", id(k))).collect();
        let level = if keys.is_empty() { "None".to_string() } else { format!("Some(&[{}].join(\",\"))", keys.join(", ")) };
        self.line(&format!("    pub fn node({arg}) -> Option<{name}Path> {{"));
        self.line(&format!("        {me}.path.as_ref().map(|p| {name}Path({me}.sdk_origin.path(p, {level}, {}, {})))", q(&name), q(&handle)));
        self.line("    }");
        if self.unit.is_none() && n.twin {
            self.twin_id();
        }
        self.line("    /// [`Self::node`] that fails at once, with the reason and the handle to use instead.");
        self.line(&format!("    pub fn try_node({arg}) -> Result<{name}Path> {{"));
        self.line(&format!("        let node = {call}.ok_or_else(|| Path::never_read({}, {}))?;", q(&name), q(&handle)));
        self.line("        node.0.usable()?;");
        self.line("        Ok(node)");
        self.line("    }");
    }

    fn twin_id(&mut self) {
        self.line("    /// The stable identity of this node among its parent's children of the type: give it to the path step or to `Position::before_twin`. It stays the same whatever is inserted or deleted beside it.");
        self.line("    pub fn twin_id(&self) -> Option<Twin> {");
        self.line("        self.ordinal.clone().map(Twin::Ord)");
        self.line("    }");
    }

    fn paths(&mut self, i: usize) {
        let n = self.m.nodes[i].clone();
        let name = &n.name;
        self.line(&format!("/// The path of one `{}` node.", n.tpath));
        self.line("#[derive(Debug, Clone, PartialEq, Eq)]");
        self.line(&format!("pub struct {name}Path(pub Path);"));
        self.line(&format!("impl NodePath for {name}Path {{ type Model = {name}; fn path(&self) -> Path {{ self.0.clone() }} }}"));
        self.line(&format!("impl {name}Path {{"));
        self.line(&format!("    /// The typed path of the text the server gave (`existing`, a lookup hit): a `{}` node.", n.tpath));
        self.line("    pub fn from_text(text: &str) -> oliviadb::Result<Self> {");
        self.line("        let path = Path::from_text(text);");
        self.line(&format!("        path.require_type({}, true)?;", q(&n.tpath)));
        self.line("        Ok(Self(path))");
        self.line("    }");
        self.line("}");
        self.line(&format!("/// The `{}` nodes under one parent{}.", n.tpath, if n.parent.is_none() { " (the aggregate's roots)" } else { "" }));
        self.line("#[derive(Debug, Clone, PartialEq, Eq)]");
        self.line(&format!("pub struct {name}Coll(pub Path);"));
        self.line(&format!("impl CollPath for {name}Coll {{ type Model = {name}; type New = New{name}; fn path(&self) -> Path {{ self.0.clone() }} }}"));
        if n.get {
            self.line(&format!("impl CanGet for {name}Path {{}}"));
        }
        if n.tree {
            self.line(&format!("impl CanTree for {name}Path {{}}"));
        }
        if n.delete {
            self.line(&format!("impl CanDelete for {name}Path {{}}"));
        }
        if n.update.is_some() {
            self.line(&format!("impl CanUpdate for {name}Path {{ type Patch = {name}Patch; }}"));
        }
        if n.list {
            match n.list_limit {
                Some(l) => self.line(&format!("impl CanList for {name}Coll {{ const LIMIT: Option<u32> = Some({}); }}", l.min(u32::MAX as u64))),
                None => self.line(&format!("impl CanList for {name}Coll {{}}")),
            }
        }
        if (n.get || n.list) && n.fields.iter().any(|f| !f.masked) {
            let wn = format!("{name}Where");
            self.line(&format!("/// Conditions on a `{}` node (the fields the profile shows): a transaction's `check`, a listing's `where_`.", n.tpath));
            self.line("#[derive(Debug, Clone, Default, PartialEq)]");
            self.line(&format!("pub struct {wn}(Where);"));
            self.line(&format!("impl From<Where> for {wn} {{ fn from(w: Where) -> Self {{ {wn}(w) }} }}"));
            self.line(&format!("impl From<{wn}> for Where {{ fn from(w: {wn}) -> Self {{ w.0 }} }}"));
            self.line(&format!("impl {wn} {{"));
            let disc: Vec<String> = n.variants.iter().map(|v| v.field.clone()).collect();
            for f in n.fields.iter().filter(|f| !f.masked && !disc.contains(&f.name)) {
                let t = self.ty(&n, f);
                self.line(&format!("    pub fn {0}(self, v: {t}) -> Self {{ {wn}(self.0.with({1}, Cmp::Eq, &v)) }}", id(&f.name), q(&f.name)));
                // `snake`, not `id`: the suffix follows the bare name (`ref_cmp`), where `id` would
                // have made `ref__cmp` of the keyword's `ref_` (a `non_snake_case` warning).
                let mut method = format!("{}_cmp", snake(&f.name));
                // A field of the node may have the name (OliviaDB/oliviadb#922).
                while n.fields.iter().any(|g| id(&g.name) == method) {
                    method.push('_');
                }
                self.line(&format!("    pub fn {method}(self, c: Cmp, v: {t}) -> Self {{ {wn}(self.0.with({}, c, &v)) }}", q(&f.name)));
                if f.optional {
                    // A field of the node may already have one of these names.
                    for (suffix, cmp, what) in [("is_none", "Eq", "has no value"), ("is_some", "Ne", "has a value")] {
                        let mut method = format!("{}_{suffix}", snake(&f.name));
                        while n.fields.iter().any(|g| id(&g.name) == method) {
                            method.push('_');
                        }
                        self.line(&format!("    /// `{}` {what}.", f.name));
                        self.line(&format!("    pub fn {method}(self) -> Self {{ {wn}(self.0.null({}, Cmp::{cmp})) }}", q(&f.name)));
                    }
                }
            }
            self.line("}");
            if n.get {
                self.line(&format!("impl CanCheck for {name}Path {{ type Where = {wn}; }}"));
            }
            if n.list {
                self.line(&format!("impl CanFilter for {name}Coll {{ type Where = {wn}; }}"));
            }
        }
        if n.list {
            // Handles of the fields `sum`, `min` and `max` take (`spec/sdk-dsl.md` 3): only a
            // field the profile shows as stored has one; `sum` needs `Summable`, which only
            // integers and decimals implement, so a float has `min` and `max` only.
            let disc: Vec<String> = n.variants.iter().map(|v| v.field.clone()).collect();
            let fs: Vec<&DField> = n.fields.iter().filter(|f| f.orderable() && !disc.contains(&f.name)).collect();
            if !fs.is_empty() {
                self.line(&format!(
                    "/// Handles of the fields of a `{}` node that a listing's `min` and `max` take, and `sum` when the field is an integer or a decimal.",
                    n.tpath
                ));
                self.line(&format!("pub struct {name}Fields;"));
                self.line(&format!("impl {name}Fields {{"));
                for f in fs {
                    let t = self.ty(&n, f);
                    self.line(&format!("    pub fn {0}() -> Field<{name}, {t}> {{ Field::new({1}) }}", id(&f.name), q(&f.name)));
                }
                self.line("}");
            }
        }
        if n.insert {
            self.line(&format!("impl CanInsert for {name}Coll {{}}"));
        }
        if n.can_put() {
            self.line(&format!("impl CanPut for {name}Coll {{}}"));
        }
        if let Some(ws) = n.watch.clone() {
            let ch = format!("{name}Change");
            self.line(&format!("/// A change under a watched `{}` path: a node of one of these types.", n.tpath));
            self.line("#[derive(Debug, Clone, PartialEq)]");
            self.line(&format!("pub enum {ch} {{"));
            for w in &ws {
                let wn = &self.m.nodes[*w];
                self.line(&format!("    {}({}),", wn.name, wn.name));
            }
            self.line("}");
            self.line(&format!("impl AnyModel for {ch} {{"));
            self.line("    fn from_any(r: &Raw) -> Result<Self> {");
            self.line("        match r.v[\"type\"].as_str().unwrap_or(\"\") {");
            for w in &ws {
                let wn = &self.m.nodes[*w];
                self.line(&format!("            {} => Ok({ch}::{}({}::from_raw(r)?)),", q(wn.tpath.rsplit('/').next().unwrap()), wn.name, wn.name));
            }
            self.line("            t => Err(Error::Decode(format!(\"a change of type {t}, which the generated code does not know\"))),");
            self.line("        }");
            self.line("    }");
            self.line("}");
            self.line(&format!("impl CanWatch for {name}Path {{ type Change = {ch}; fn watch_path(&self) -> Path {{ self.0.clone() }} }}"));
            self.line(&format!("impl CanWatch for {name}Coll {{ type Change = {ch}; fn watch_path(&self) -> Path {{ self.0.clone() }} }}"));
        }
        // Path steps: the node's level from its key parts (and twin), the children's.
        let (params, level) = self.level_params(&n);
        if self.unit.is_some() {
            self.line(&format!("impl {name}Path {{"));
            self.node_of(i);
            self.ref_ctors(&n);
            self.line("}");
        }
        if n.parent.is_none() {
            // In a unit a model has no functions of a module: they are its path type's.
            let owner = if self.unit.is_some() { format!("{name}Path") } else { name.to_string() };
            self.line(&format!("impl {owner} {{"));
            self.line(&format!("    /// The `{name}` node with this key."));
            self.line(&format!("    pub fn key({params}) -> {name}Path {{ {name}Path(Path::root({}).level(&{level})) }}", q(&n.tpath)));
            let var = snake(name);
            self.line(&format!("    /// The `{name}` node a reference names: `{name}::of(&{var}_ref)`, for `get`; `include` reads it with a listing."));
            self.line(&format!("    pub fn of(r: &Ref<{name}>) -> {name}Path {{ {name}Path(Path::root({}).level(&r.text)) }}", q(&n.tpath)));
            self.line(&format!("    /// Every `{name}` (listings, inserts)."));
            self.line(&format!("    pub fn all() -> {name}Coll {{ {name}Coll(Path::root({})) }}", q(&n.tpath)));
            self.line(&format!("    /// Every `{name}` node (`*` for its key): a pattern, which only a watch takes (not a `get`, an `update` or a `delete`)."));
            self.line(&format!("    pub fn any() -> {name}Pattern {{ {name}Pattern(Path::root({}).level(\"*\")) }}", q(&n.tpath)));
            if let Some(s) = self.m.searches.iter().find(|s| s.root == i) {
                let _ = s;
                self.line(&format!("    /// Search the `{name}` aggregate (`db.search({name}::SEARCH, \"text\")`)."));
                self.line(&format!("    pub const SEARCH: {name}Search = {name}Search;"));
            }
            self.line("}");
        }
        if self.unit.is_none() && n.parent.is_none() && !n.twin && !n.key.is_empty() {
            // The key as a typed value (OliviaDB/oliviadb#344): what `Ref::key()` gives, and a path `get`
            // takes. Parts are not encoded here; the path does that.
            let kn = format!("{name}Key");
            self.line(&format!("/// The key of a `{}` node, typed: what `get` takes, and what `ref.key()` of a `Ref<{name}>` gives.", n.tpath));
            self.line("#[derive(Debug, Clone, PartialEq)]");
            self.line(&format!("pub struct {kn} {{"));
            for (k, t) in &n.key {
                self.line(&format!("    pub {}: {},", id(k), self.decl_ty(&n, k, t)));
            }
            self.line("}");
            self.line(&format!("impl {kn} {{"));
            self.line(&format!("    pub fn new({}) -> Self {{", params_owned(self, &n)));
            self.line(&format!("        {kn} {{ {} }}", n.key.iter().map(|(k, _)| format!("{0}: {0}.into()", id(k))).collect::<Vec<_>>().join(", ")));
            self.line("    }");
            self.line("}");
            self.line(&format!(
                "impl From<{kn}> for {name}Path {{ fn from(k: {kn}) -> Self {{ {name}::key({}) }} }}",
                n.key.iter().map(|(k, t)| key_arg(k, t)).collect::<Vec<_>>().join(", ")
            ));
            self.line(&format!("impl NodePath for {kn} {{ type Model = {name}; fn path(&self) -> Path {{ {name}Path::from(self.clone()).0 }} }}"));
            if n.get {
                self.line(&format!("impl CanGet for {kn} {{}}"));
            }
            self.line(&format!("impl Keyed for {name} {{"));
            self.line(&format!("    type Key = {kn};"));
            self.line(&format!("    fn key_from_parts(parts: &[String]) -> Result<{kn}> {{"));
            self.line(&format!(
                "        if parts.len() != {} {{ return Err(Error::Decode(format!(\"a reference to {}: {{}} key parts, not {}\", parts.len()))); }}",
                n.key.len(),
                n.tpath,
                n.key.len()
            ));
            let fs: Vec<String> = n.key.iter().enumerate().map(|(i, (k, _))| format!("{}: key_part_of(parts, {i}, {})?", id(k), q(&n.tpath))).collect();
            self.line(&format!("        Ok({kn} {{ {} }})", fs.join(", ")));
            self.line("    }");
            self.line("}");
        }
        // Patterns: a path with `*` for the key of any level, which only a watch takes (the
        // wildcard is never a key, so `delete`, `update` and `get` cannot be given one).
        self.line(&format!("/// The `{}` nodes whose key at this level is any (`*`): a watch's path, nothing else takes it.", n.tpath));
        self.line("#[derive(Debug, Clone, PartialEq)]");
        self.line(&format!("pub struct {name}Pattern(Path);"));
        self.line(&format!("/// The `{}` nodes under any parent at the levels above that are `*`: a watch's path.", n.tpath));
        self.line("#[derive(Debug, Clone, PartialEq)]");
        self.line(&format!("pub struct {name}PatternColl(Path);"));
        self.line(&format!("impl {name}PatternColl {{"));
        self.line("    /// Any node of the type (`*` for its key).");
        self.line(&format!("    pub fn any(&self) -> {name}Pattern {{ {name}Pattern(self.0.clone().level(\"*\")) }}"));
        self.line("}");
        self.line(&format!("impl {name}Coll {{"));
        self.line("    /// Any node of the type under this parent (`*` for its key): a pattern, which only a watch takes.");
        self.line(&format!("    pub fn any(&self) -> {name}Pattern {{ {name}Pattern(self.0.clone().level(\"*\")) }}"));
        self.line("}");
        if let Some(ws) = &n.watch {
            let _ = ws;
            let ch = format!("{name}Change");
            self.line(&format!("impl CanWatch for {name}Pattern {{ type Change = {ch}; fn watch_path(&self) -> Path {{ self.0.clone() }} }}"));
            self.line(&format!("impl CanWatch for {name}PatternColl {{ type Change = {ch}; fn watch_path(&self) -> Path {{ self.0.clone() }} }}"));
        }
        if n.children.is_empty() {
            return;
        }
        self.line(&format!("impl {name}Pattern {{"));
        for c in n.children.clone() {
            let cn = self.m.nodes[c].clone();
            let ty = cn.tpath.rsplit('/').next().unwrap().to_string();
            self.line(&format!(
                "    pub fn {}(&self) -> {}PatternColl {{ {}PatternColl(self.0.clone().child({})) }}",
                id(&self.m.plural_of(&cn)),
                cn.name,
                cn.name,
                q(&ty)
            ));
        }
        self.line("}");
        self.line(&format!("impl {name}Path {{"));
        for c in n.children.clone() {
            let cn = self.m.nodes[c].clone();
            let ty = cn.tpath.rsplit('/').next().unwrap().to_string();
            let (params, level) = self.level_params(&cn);
            let step = id(&ty);
            self.line(&format!(
                "    pub fn {step}(&self, {params}) -> {}Path {{ {}Path(self.0.clone().child({}).level(&{level})) }}",
                cn.name,
                cn.name,
                q(&ty)
            ));
            self.line(&format!("    pub fn {}(&self) -> {}Coll {{ {}Coll(self.0.clone().child({})) }}", id(&self.m.plural_of(&cn)), cn.name, cn.name, q(&ty)));
        }
        self.line("}");
    }

    /// A constructor per reference field (OliviaDB/oliviadb#567): the key parts the field stores,
    /// written as the server shows the reference (`Ref::to`-style full paths are right only for a
    /// reference that starts at the root).
    fn ref_ctors(&mut self, n: &DNode) {
        for c in self.m.ref_ctors(n) {
            let tn = self.m.nodes[c.target].name.clone();
            let mut ps = vec![];
            let mut exprs = vec![];
            for p in &c.params {
                let nm = id(&p.name);
                match &p.ty {
                    Type::String { .. } | Type::Text => {
                        ps.push(format!("{nm}: impl AsRef<str>"));
                        exprs.push(format!("enc({nm}.as_ref())"));
                    }
                    t => {
                        ps.push(format!("{nm}: {}", self.decl_ty(&self.m.nodes[p.node].clone(), &p.part, t)));
                        exprs.push(format!("enc(&key_part(&{nm}))"));
                    }
                }
            }
            let levels: Vec<String> =
                c.levels.iter().map(|l| format!("[{}].join(\",\")", l.iter().map(|&i| exprs[i].clone()).collect::<Vec<_>>().join(", "))).collect();
            self.line(&format!(
                "    /// The value of `{}` (`ref {}`) for the `{}` with these key parts: the levels the reference stores, as the server shows it.",
                c.field, c.decl, c.target_tpath
            ));
            self.line(&format!("    pub fn {}_ref({}) -> Ref<{tn}> {{ Ref::new([{}].join(\"/\")) }}", snake(&c.field), ps.join(", "), levels.join(", ")));
        }
    }

    /// A node step's parameters and the expression of its level text.
    fn level_params(&self, n: &DNode) -> (String, String) {
        let mut ps = vec![];
        let mut parts = vec![];
        for (k, t) in &n.key {
            match t {
                Type::String { .. } | Type::Text => {
                    ps.push(format!("{}: impl AsRef<str>", id(k)));
                    parts.push(format!("enc({}.as_ref())", id(k)));
                }
                t => {
                    ps.push(format!("{}: {}", id(k), self.decl_ty(n, k, t)));
                    parts.push(format!("enc(&key_part(&{}))", id(k)));
                }
            }
        }
        let mut level = if parts.is_empty() { "String::new()".to_string() } else { format!("[{}].join(\",\")", parts.join(", ")) };
        if n.twin {
            ps.push("twin: &Twin".into());
            level = format!("format!(\"{{}}{{}}\", {level}, twin.suffix())");
        }
        (ps.join(", "), level)
    }

    fn patch(&mut self, i: usize, new_differs: bool) {
        let n = self.m.nodes[i].clone();
        let name = &n.name;
        if let Some(fields) = &n.update {
            self.line(&format!("/// What an update of a `{}` changes: fields set, numbers added.", n.tpath));
            self.line("#[derive(Debug, Clone, Default, PartialEq)]");
            self.line(&format!("pub struct {name}Patch {{ fields: Map<String, Value>, add: Map<String, Value> }}"));
            self.line(&format!("impl {name}Patch {{"));
            self.line("    pub fn new() -> Self { Self::default() }");
            let disc: Vec<&DVariant> = n.new_variants.iter().collect();
            for f in fields {
                if disc.iter().any(|v| v.field == f.name) {
                    let t = format!("{}{}", self.enum_name(&n, &f.name), if new_differs { "New" } else { "" });
                    self.line(&format!("    /// Sets `{}` and the fields of its case.", f.name));
                    self.line(&format!("    pub fn set_{}(mut self, v: {t}) -> Self {{ v.write(&mut self.fields); self }}", snake(&f.name)));
                    continue;
                }
                let t = self.decl_ty(&n, &f.name, &f.ty);
                self.line(&format!(
                    "    pub fn set_{}(mut self, v: {t}) -> Self {{ self.fields.insert({}.into(), Val::to_json(&v)); self }}",
                    snake(&f.name),
                    q(&f.name)
                ));
                if f.optional {
                    self.line("    /// Clears the field: it has no value afterwards.");
                    self.line(&format!(
                        "    pub fn clear_{}(mut self) -> Self {{ self.fields.insert({}.into(), Value::Null); self }}",
                        snake(&f.name),
                        q(&f.name)
                    ));
                }
                if matches!(f.ty, Type::Int { .. } | Type::Decimal { .. } | Type::Float64) {
                    self.line("    /// Adds `v` to the stored value, in the update's transaction.");
                    self.line(&format!(
                        "    pub fn add_{}(mut self, v: {t}) -> Self {{ self.add.insert({}.into(), Val::to_json(&v)); self }}",
                        snake(&f.name),
                        q(&f.name)
                    ));
                }
            }
            self.line("}");
            // The fields the patch can set or add to, by schema name, with the fields of the cases of a
            // variant it can set: `update_checked` refuses a change outside them (OliviaDB/oliviadb#339).
            let mut granted: Vec<String> = fields.iter().map(|f| f.name.clone()).collect();
            for v in &n.new_variants {
                if fields.iter().any(|f| f.name == v.field) {
                    for c in &v.cases {
                        granted.extend(c.fields.iter().map(|f| f.name.clone()));
                    }
                }
            }
            granted.sort();
            granted.dedup();
            let granted: Vec<String> = granted.iter().map(|g| q(g)).collect();
            self.line(&format!(
                "impl Patch for {name}Patch {{ fn body(&self) -> (Map<String, Value>, Map<String, Value>) {{ (self.fields.clone(), self.add.clone()) }} fn limits(&self) -> &'static [(&'static str, &'static str)] {{ {lim} }} fn granted() -> Option<&'static [&'static str]> {{ Some(&[{}]) }} fn field_limits() -> &'static [(&'static str, &'static str)] {{ {lim} }} }}",
                granted.join(", "),
                lim = limits_expr(fields.iter())
            ));
        }
    }

    /// The new node: its key parts and every field of the type.
    fn new_node(&mut self, i: usize, new_differs: bool) {
        let n = self.m.nodes[i].clone();
        let name = &n.name;
        self.line(&format!("/// A new `{}` node: its key and its fields.", n.tpath));
        self.line("#[derive(Debug, Clone, PartialEq)]");
        self.line(&format!("pub struct New{name} {{"));
        // The server assigns an `auto per_parent` last key part (OliviaDB/oliviadb#560): not in a new node.
        let given = n.key.len() - usize::from(n.auto_key);
        for (k, t) in n.key.iter().take(given) {
            self.line(&format!("    pub {}: {},", id(k), self.decl_ty(&n, k, t)));
        }
        let disc: Vec<String> = n.new_variants.iter().map(|v| v.field.clone()).collect();
        for f in &n.new_fields {
            if disc.contains(&f.name) {
                self.line(&format!("    pub {}: {}{},", id(&f.name), self.enum_name(&n, &f.name), if new_differs { "New" } else { "" }));
            } else {
                let t = self.decl_ty(&n, &f.name, &f.ty);
                self.line(&format!("    pub {}: {},", id(&f.name), if f.optional { format!("Option<{t}>") } else { t }));
            }
        }
        self.line("}");
        self.line(&format!("impl NewNode for New{name} {{"));
        if n.unkeyed {
            self.line("    fn level(&self) -> Option<String> { None }");
        } else {
            let mut parts: Vec<String> = n.key.iter().take(given).map(|(k, _)| format!("enc(&key_part(&self.{}))", id(k))).collect();
            if n.auto_key {
                parts.push("\"+\".to_string()".into());
            }
            self.line(&format!("    fn level(&self) -> Option<String> {{ Some([{}].join(\",\")) }}", parts.join(", ")));
        }
        let lim = limits_expr(n.new_fields.iter().chain(n.new_variants.iter().flat_map(|v| v.cases.iter().flat_map(|c| c.fields.iter()))));
        self.line(&format!("    fn limits(&self) -> &'static [(&'static str, &'static str)] {{ {lim} }}"));
        self.line("    fn fields(&self) -> Map<String, Value> {");
        self.line("        #[allow(unused_mut)]");
        self.line("        let mut m = Map::new();");
        for f in &n.new_fields {
            if disc.contains(&f.name) {
                self.line(&format!("        self.{}.write(&mut m);", id(&f.name)));
            } else if f.optional {
                // `None` is `null`: it leaves the field absent on an insert and clears it on a put
                // (a put of a node that exists; OliviaDB/oliviadb#256), as the Python client sends it.
                self.line(&format!("        m.insert({}.into(), self.{}.as_ref().map_or(Value::Null, Val::to_json));", q(&f.name), id(&f.name)));
            } else {
                self.line(&format!("        m.insert({}.into(), Val::to_json(&self.{}));", q(&f.name), id(&f.name)));
            }
        }
        self.line("        m");
        self.line("    }");
        self.line("}");
    }
}

/// The limits of fields as a Rust expression: `&[("name", "string(20)"), ...]` (OliviaDB/oliviadb#120).
/// A name that two variant cases give different limits is left out: the runtime checks by name.
fn limits_expr<'a>(fields: impl Iterator<Item = &'a DField>) -> String {
    let mut seen: Vec<(String, Option<String>)> = vec![];
    for f in fields {
        let l = super::dsl::limit_text(&f.ty);
        match seen.iter_mut().find(|(n, _)| *n == f.name) {
            Some((_, old)) => {
                if *old != l {
                    *old = None;
                }
            }
            None => seen.push((f.name.clone(), l)),
        }
    }
    let items: Vec<String> = seen.iter().filter_map(|(n, l)| l.as_ref().map(|l| format!("({}, {})", q(n), q(l)))).collect();
    format!("&[{}]", items.join(", "))
}

fn new_differs(n: &DNode) -> bool {
    super::dsl::case_difference(n).is_some()
}

fn getter(f: &DField) -> String {
    if f.required { format!("r.field({})?", q(&f.name)) } else { format!("r.opt({})?", q(&f.name)) }
}

/// The crate: (path, content) per file.
pub fn render(m: &Dsl, sdk: &Sdk, package: Option<&str>) -> Vec<(String, String)> {
    let crate_name = match (package, &m.profile) {
        (Some(p), _) => p.to_string(),
        (None, p) => match p {
            Some(p) => format!("{}-{}", m.schema, p.replace('_', "-")),
            None => m.schema.clone(),
        },
    };
    let crate_name = if package.is_some() { crate_name } else { cargo_name(&crate_name) };
    vec![("Cargo.toml".into(), manifest(&crate_name, &m.schema, sdk)), ("src/lib.rs".into(), module(m, None))]
}

/// A schema's name as a package name of Cargo, which takes letters, digits, `-` and `_`.
pub(super) fn cargo_name(name: &str) -> String {
    name.chars().map(|c| if c.is_alphanumeric() || c == '-' { c } else { '_' }).collect()
}

/// Text inside a basic string of TOML.
pub(super) fn toml_text(s: &str) -> String {
    let s: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn manifest(crate_name: &str, schema: &str, sdk: &Sdk) -> String {
    let schema = toml_text(schema);
    format!(
        "[package]\nname = {}\nversion = \"0.0.0\"\nedition = \"2021\"\npublish = false\ndescription = \"Typed models and queries of schema {} (generated by oliviadb codegen)\"\n\n[dependencies]\noliviadb = {{ {} }}\nserde_json = \"1\"\n",
        q(crate_name),
        schema,
        sdk.dependency()
    )
}

/// Several profiles (`spec/sdk-dsl.md` 1.1): the shared types in `src/lib.rs`, a module per profile.
pub fn render_unit(u: &super::multi::Unit, sdk: &Sdk, package: Option<&str>) -> Vec<(String, String)> {
    let first = &u.modules[0].2;
    let crate_name = package.map_or_else(|| cargo_name(&first.schema), str::to_string);
    let sections = shared_sections(u);
    let mut lib = format!(
        "// Generated by `oliviadb codegen --lang rust`: do not edit (spec/sdk-dsl.md).\n//! Typed models and queries of schema `{}` version {}, a module for each profile; the types here are the ones\n//! the profiles share.\n#![allow(clippy::all, dead_code, non_camel_case_types, non_snake_case, non_upper_case_globals, unused_imports)]\nuse oliviadb::dsl::*;\nuse oliviadb::typed::{{Twin, Position, enc}};\nuse oliviadb::{{Error, Result, Version}};\nuse serde_json::{{json, Map, Value}};\n",
        first.schema, first.version
    );
    for (_, name, _) in &u.modules {
        let _ = writeln!(lib, "pub mod {name};");
    }
    for (_, text) in &sections {
        lib.push_str(text);
    }
    let mut files = vec![("Cargo.toml".to_string(), manifest(&crate_name, &first.schema, sdk))];
    files.push(("src/lib.rs".into(), lib));
    for (_, name, m) in &u.modules {
        files.push((format!("src/{name}.rs"), module(m, Some(u))));
    }
    files
}

/// The name a line declares for others.
fn public_item(l: &str) -> Option<&str> {
    let rest = l.strip_prefix("pub struct ").or_else(|| l.strip_prefix("pub enum ")).or_else(|| l.strip_prefix("pub type "))?;
    rest.split(|c: char| !(c.is_alphanumeric() || c == '_')).next()
}

/// The text of each shared model and patch type, by type path.
fn shared_sections(u: &super::multi::Unit) -> Vec<(String, String)> {
    let mut out = vec![];
    for (m, i) in u.shared_models() {
        let mut w = W { m, out: String::new(), unit: Some(u) };
        w.model(i);
        w.new_node(i, new_differs(&m.nodes[i]));
        out.push((m.nodes[i].tpath.clone(), w.out));
    }
    for (m, i) in u.shared_patches() {
        let mut w = W { m, out: String::new(), unit: Some(u) };
        w.patch(i, new_differs(&m.nodes[i]));
        out.push((format!("patch {}", m.nodes[i].tpath), w.out));
    }
    out
}

/// The names of the shared types a module takes.
fn taken_names(m: &Dsl, u: &super::multi::Unit) -> Vec<String> {
    let taken: Vec<String> =
        m.nodes.iter().flat_map(|n| [u.takes_model(n).then(|| n.tpath.clone()), u.takes_patch(n).then(|| format!("patch {}", n.tpath))]).flatten().collect();
    let text: String = shared_sections(u).into_iter().filter(|(t, _)| taken.contains(t)).map(|x| x.1).collect();
    text.lines().filter_map(public_item).map(String::from).collect()
}

impl W<'_> {
    fn shared_imports(&mut self, u: &super::multi::Unit) {
        let names = taken_names(self.m, u);
        if !names.is_empty() {
            self.line(&format!("pub use super::{{{}}};", names.join(", ")));
        }
    }
}

/// One module: the whole schema, one profile, or one profile of a unit.
fn module(m: &Dsl, unit: Option<&super::multi::Unit>) -> String {
    let mut w = W { m, out: String::new(), unit };
    w.line("// Generated by `oliviadb codegen --lang rust`: do not edit (spec/sdk-dsl.md).");
    let _ = writeln!(
        w.out,
        "//! Typed models and queries of schema `{}` version {}{}.\n//! API 1 is deprecated since 0.7.1 (keeps working through 0.7): use your structs as the model (`oliviadb::model::EntityDb`) or `oliviadb codegen --api 2` (`oliviadb::v2::Db` / `oliviadb::v2::AsyncDb`).",
        m.schema,
        m.version,
        m.profile.as_ref().map(|p| format!(", profile `{p}`")).unwrap_or_else(|| ", the whole schema".into())
    );
    for s in &m.skipped {
        let _ = writeln!(w.out, "//! Not generated: {s}.");
    }
    w.line("#![allow(clippy::all, dead_code, non_camel_case_types, non_snake_case, non_upper_case_globals, unused_imports)]");
    w.line("// The whole runtime, as earlier versions re-exported it; hidden from docs and completion.");
    w.line("#[allow(deprecated)]");
    w.line("#[doc(hidden)]");
    w.line("pub use oliviadb::dsl::*;");
    w.line("pub use oliviadb::typed::{Twin, Position};");
    w.line("pub use oliviadb::{Error, Result, Version};");
    w.line("use oliviadb::typed::enc;");
    w.line("use serde_json::{json, Map, Value};");
    if let Some(u) = unit {
        w.shared_imports(u);
    }
    let _ = writeln!(w.out, "/// The schema's name and version the code was generated from.");
    let _ = writeln!(w.out, "pub const SCHEMA: (&str, i64) = ({}, {});", q(&m.schema), m.version);
    for i in 0..m.nodes.len() {
        w.node(i);
    }
    // Indexes.
    w.out.push_str(&index_names(&m.unique_indexes));
    w.line("/// The schema's indexes: one function for each, whose value `lookup` takes.");
    w.line("pub struct Index;");
    w.line("impl Index {");
    for ix in &m.indexes {
        let root = &m.nodes[ix.root];
        let mut ps = vec![];
        let mut parts = vec![];
        for (k, t) in &ix.parts {
            match t {
                Type::String { .. } | Type::Text | Type::Ref { .. } => {
                    ps.push(format!("{}: impl AsRef<str>", id(k)));
                    parts.push(format!("{}.as_ref().to_string()", id(k)));
                }
                t => {
                    ps.push(format!("{}: {}", id(k), w.decl_ty(root, k, t)));
                    parts.push(format!("key_part(&{})", id(k)));
                }
            }
        }
        let kind = if ix.unique { "Unique" } else { "Many" };
        let _ = writeln!(
            w.out,
            "    pub fn {}({}) -> {kind}<{}> {{ {kind}::new({}, vec![{}]) }}",
            id(&ix.name),
            ps.join(", "),
            root.name,
            q(&ix.name),
            parts.join(", ")
        );
        if !ix.unique {
            // The range form: the leading parts but the last, equal; `.from`, `.to` or `.prefix`
            // bound the rest (`db.lookup(Index::name_range(..)).from(Cursor::parts(&[..])).page()`).
            let k = ps.len().saturating_sub(1);
            let _ = writeln!(
                w.out,
                "    pub fn {}_range({}) -> Many<{}> {{ Many::new({}, vec![{}]) }}",
                snake(&ix.name),
                ps[..k].join(", "),
                root.name,
                q(&ix.name),
                parts[..k].join(", ")
            );
        }
    }
    w.line("}");
    // Searches.
    for s in &m.searches {
        let root = &m.nodes[s.root];
        let hit = format!("{}Hit", root.name);
        w.line(&format!("/// A search result of `{}`: a node of one of its types.", s.aggregate));
        w.line("#[derive(Debug, Clone, PartialEq)]");
        w.line(&format!("pub enum {hit} {{"));
        for h in &s.hits {
            let n = &m.nodes[*h];
            w.line(&format!("    {}({}),", n.name, n.name));
        }
        w.line("}");
        w.line(&format!("impl AnyModel for {hit} {{"));
        w.line("    fn from_any(r: &Raw) -> Result<Self> {");
        w.line("        match r.v[\"type\"].as_str().unwrap_or(\"\") {");
        for h in &s.hits {
            let n = &m.nodes[*h];
            w.line(&format!("            {} => Ok({hit}::{}({}::from_raw(r)?)),", q(n.tpath.rsplit('/').next().unwrap()), n.name, n.name));
        }
        w.line("            t => Err(Error::Decode(format!(\"a search hit of type {t}, which the generated code does not know\"))),");
        w.line("        }");
        w.line("    }");
        w.line("}");
        w.line(&format!("pub struct {}Search;", root.name));
        w.line(&format!("impl Searchable for {}Search {{ type Hit = {hit}; fn aggregate(&self) -> &str {{ {} }} }}", root.name, q(&s.aggregate)));
    }
    // What an application names, without the SDK's internal items that `pub use` of the runtime
    // above brings in (OliviaDB/oliviadb#358).
    let mut own: Vec<&str> = w.out.lines().filter_map(public_item).collect();
    let taken = unit.map(|u| taken_names(m, u)).unwrap_or_default();
    own.extend(taken.iter().map(String::as_str));
    let prelude = format!(
        "/// The generated types and what a program names with them: `use <this crate>::prelude::*;`.\npub mod prelude {{\n    pub use super::{{{}}};\n    #[allow(deprecated)]\n    pub use oliviadb::dsl::{{Cmp, Date, Db, Decimal, Ref, Timestamp}};\n    pub use oliviadb::typed::{{Position, Twin}};\n    pub use oliviadb::{{Error, Result, Version}};\n}}",
        own.join(", ")
    );
    w.line(&prelude);
    w.out
}

/// `new`'s parameters of a key: strings by `impl Into<String>`, the rest as declared.
fn params_owned(g: &W, n: &DNode) -> String {
    n.key
        .iter()
        .map(|(k, t)| match t {
            Type::String { .. } | Type::Text => format!("{}: impl Into<String>", id(k)),
            t => format!("{}: {}", id(k), g.decl_ty(n, k, t)),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The argument of `Name::key(..)` for a part held in `self` (a `From<NameKey>` takes `k`).
fn key_arg(k: &str, t: &Type) -> String {
    match t {
        Type::String { .. } | Type::Text => format!("&k.{}", id(k)),
        _ => format!("k.{}", id(k)),
    }
}
/// The declared conditions of a node type as an enum (`spec/sdk-dsl.md` 3.1).
pub(super) fn condition_enum(name: &str, tpath: &str, conditions: &[String]) -> String {
    let ty = format!("{name}Condition");
    let variants: String = conditions.iter().map(|c| format!("    {},\n", pascal(c))).collect();
    let names: String = conditions.iter().map(|c| format!("            {ty}::{} => {},\n", pascal(c), q(c))).collect();
    let back: String = conditions.iter().map(|c| format!("            {} => Some({ty}::{}),\n", q(c), pascal(c))).collect();
    format!(
        "/// The conditions the schema declares on `{tpath}`: ask with `Guards::require`, match a refusal\n\
         /// with `{ty}::of(&error)` (`oliviadb::dsl::DeclaredCondition`).\n\
         #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]\npub enum {ty} {{\n{variants}}}\n\
         impl oliviadb::dsl::DeclaredCondition for {ty} {{\n    const TPATH: &'static str = {t};\n\
         \x20   fn name(self) -> &'static str {{\n        match self {{\n{names}        }}\n    }}\n\
         \x20   fn from_name(name: &str) -> Option<Self> {{\n        match name {{\n{back}            _ => None,\n        }}\n    }}\n}}\n",
        t = q(tpath)
    )
}

/// `IndexName`: a constant for each unique index (`spec/sdk-dsl.md` 3.1); nothing when there is none.
pub(super) fn index_names(indexes: &[String]) -> String {
    if indexes.is_empty() {
        return String::new();
    }
    let consts: String = indexes.iter().map(|i| format!("    pub const {}: &'static str = {};\n", super::snake(i).to_ascii_uppercase(), q(i))).collect();
    format!("/// The unique indexes, as `Problem::index` names them.\npub struct IndexName;\nimpl IndexName {{\n{consts}}}\n")
}
