// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Typed models and queries in Rust (`spec/sdk-dsl.md`): a crate on the Rust SDK, whose
//! module `oliviadb::dsl` makes every request. Per node type: the model, its key and paths,
//! its collection, its patch and its new-node type, and the grant traits on the paths the
//! profile grants.

use super::dsl::{DCase, DField, DNode, DVariant, Dsl};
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
    "decode",
    "to_fields",
    "new",
    "is_tree",
    "ordinal",
];

fn id(s: &str) -> String {
    let n = snake(s);
    if KEYWORDS.contains(&n.as_str()) { format!("{n}_") } else { n }
}

fn q(s: &str) -> String {
    format!("{s:?}")
}

struct W<'a> {
    m: &'a Dsl,
    out: String,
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
        } else {
            self.line(&format!("                if let Some(x) = {e} {{ {m}.insert({}.into(), Val::to_json(x)); }}", q(&f.name)));
        }
    }

    fn node(&mut self, i: usize) {
        let n = &self.m.nodes[i];
        let name = n.name.clone();
        self.line(&format!("// ---- {} ----", n.tpath));
        self.enums(n);
        for v in n.variants.clone() {
            self.variant_enum(n, &v, "");
        }
        let new_differs = n.new_variants.iter().any(|nv| !n.variants.iter().any(|v| v.field == nv.field && same_cases(&v.cases, &nv.cases)));
        if new_differs {
            for v in n.new_variants.clone() {
                self.variant_enum(n, &v, "New");
            }
        }
        // The model.
        let readable = n.get || n.list || self.m.searches.iter().any(|s| s.hits.contains(&i)) || self.m.indexes.iter().any(|x| x.root == i);
        self.line(&format!("/// A `{}` node{}.", n.tpath, if self.m.profile.is_some() { " as the profile shows it" } else { "" }));
        self.line("#[derive(Debug, Clone, PartialEq)]");
        self.line(&format!("pub struct {name} {{"));
        for (k, t) in &n.key {
            self.line(&format!("    pub {}: {},", id(k), self.decl_ty(n, k, t)));
        }
        if n.twin {
            self.line("    /// The twin's ordinal (`~` in paths).");
            self.line("    pub ordinal: Option<String>,");
        }
        let disc: Vec<String> = n.variants.iter().map(|v| v.field.clone()).collect();
        for f in &n.fields {
            if disc.contains(&f.name) {
                let t = self.enum_name(n, &f.name);
                self.line(&format!("    pub {}: {},", id(&f.name), if f.required { t } else { format!("Option<{t}>") }));
            } else {
                self.line(&format!("    pub {}: {},", id(&f.name), self.opt_ty(n, f)));
            }
        }
        for c in n.tree_children.clone() {
            let cn = &self.m.nodes[c];
            self.line(&format!("    pub {}: Vec<{}>,", id(&self.m.plural_of(cn)), cn.name));
        }
        if !n.tree_children.is_empty() {
            self.line("    /// Filled by a tree read: the child listings above are complete only then.");
            self.line("    pub is_tree: bool,");
        }
        self.line("}");
        let _ = readable;
        self.line(&format!("impl Model for {name} {{"));
        self.line(&format!("    const TYPE: &'static str = {};", q(&n.tpath)));
        self.line(&format!("    const LAYOUT: &'static str = {};", q(&n.layout)));
        let numbered: Vec<String> = n.numbered().iter().map(|(no, f, t)| format!("({no}, {}, {})", q(f), q(t))).collect();
        self.line(&format!("    const FIELDS: &'static [(u32, &'static str, &'static str)] = &[{}];", numbered.join(", ")));
        self.line("    fn decode(r: &Raw) -> Result<Self> {");
        self.line(&format!("        Ok({name} {{"));
        for (k, _) in &n.key {
            self.line(&format!("            {}: r.key({})?,", id(k), q(k)));
        }
        if n.twin {
            self.line("            ordinal: r.ordinal(),");
        }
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
        self.line("}");
        self.paths(i);
        self.patch_and_new(i, new_differs);
    }

    fn paths(&mut self, i: usize) {
        let n = self.m.nodes[i].clone();
        let name = &n.name;
        self.line(&format!("/// The path of one `{}` node.", n.tpath));
        self.line("#[derive(Debug, Clone, PartialEq, Eq)]");
        self.line(&format!("pub struct {name}Path(pub Path);"));
        self.line(&format!("impl NodePath for {name}Path {{ type Model = {name}; fn path(&self) -> Path {{ self.0.clone() }} }}"));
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
            self.line(&format!("impl CanList for {name}Coll {{}}"));
        }
        if n.insert {
            self.line(&format!("impl CanInsert for {name}Coll {{}}"));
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
        if n.parent.is_none() {
            self.line(&format!("impl {name} {{"));
            self.line(&format!("    /// The `{name}` node with this key."));
            self.line(&format!("    pub fn key({params}) -> {name}Path {{ {name}Path(Path::root({}).level(&{level})) }}", q(&n.tpath)));
            self.line(&format!("    /// Every `{name}` (listings, inserts)."));
            self.line(&format!("    pub fn all() -> {name}Coll {{ {name}Coll(Path::root({})) }}", q(&n.tpath)));
            self.line(&format!("    /// Every `{name}` node's path (`*` for its key): what a watch names."));
            self.line(&format!("    pub fn any() -> {name}Path {{ {name}Path(Path::root({}).level(\"*\")) }}", q(&n.tpath)));
            if let Some(s) = self.m.searches.iter().find(|s| s.root == i) {
                let _ = s;
                self.line(&format!("    /// Search the `{name}` aggregate (`db.search({name}::SEARCH, text)`)."));
                self.line(&format!("    pub const SEARCH: {name}Search = {name}Search;"));
            }
            self.line("}");
        }
        if n.children.is_empty() {
            return;
        }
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

    fn patch_and_new(&mut self, i: usize, new_differs: bool) {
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
            self.line(&format!(
                "impl Patch for {name}Patch {{ fn body(&self) -> (Map<String, Value>, Map<String, Value>) {{ (self.fields.clone(), self.add.clone()) }} }}"
            ));
        }
        // The new node: its key parts and every field of the type.
        self.line(&format!("/// A new `{}` node: its key and its fields.", n.tpath));
        self.line("#[derive(Debug, Clone, PartialEq)]");
        self.line(&format!("pub struct New{name} {{"));
        for (k, t) in &n.key {
            self.line(&format!("    pub {}: {},", id(k), self.decl_ty(&n, k, t)));
        }
        let disc: Vec<String> = n.new_variants.iter().map(|v| v.field.clone()).collect();
        for f in &n.new_fields {
            if disc.contains(&f.name) {
                self.line(&format!("    pub {}: {}{},", id(&f.name), self.enum_name(&n, &f.name), if new_differs { "New" } else { "" }));
            } else {
                self.line(&format!("    pub {}: {},", id(&f.name), self.decl_ty(&n, &f.name, &f.ty)));
            }
        }
        self.line("}");
        self.line(&format!("impl NewNode for New{name} {{"));
        if n.unkeyed {
            self.line("    fn level(&self) -> Option<String> { None }");
        } else {
            let parts: Vec<String> = n.key.iter().map(|(k, _)| format!("enc(&key_part(&self.{}))", id(k))).collect();
            self.line(&format!("    fn level(&self) -> Option<String> {{ Some([{}].join(\",\")) }}", parts.join(", ")));
        }
        self.line("    fn fields(&self) -> Map<String, Value> {");
        self.line("        #[allow(unused_mut)]");
        self.line("        let mut m = Map::new();");
        for f in &n.new_fields {
            if disc.contains(&f.name) {
                self.line(&format!("        self.{}.write(&mut m);", id(&f.name)));
            } else {
                self.line(&format!("        m.insert({}.into(), Val::to_json(&self.{}));", q(&f.name), id(&f.name)));
            }
        }
        self.line("        m");
        self.line("    }");
        self.line("}");
    }
}

fn same_cases(a: &[DCase], b: &[DCase]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.member == y.member
                && x.fields.len() == y.fields.len()
                && x.fields.iter().zip(&y.fields).all(|(p, q)| p.name == q.name && p.required == q.required && p.masked == q.masked)
        })
}

fn getter(f: &DField) -> String {
    if f.required { format!("r.field({})?", q(&f.name)) } else { format!("r.opt({})?", q(&f.name)) }
}

/// The crate: (path, content) per file.
pub fn render(m: &Dsl, sdk: &Sdk) -> Vec<(String, String)> {
    let crate_name = match &m.profile {
        Some(p) => format!("{}-{}", m.schema, p.replace('_', "-")),
        None => m.schema.clone(),
    };
    let mut w = W { m, out: String::new() };
    w.line("// Generated by `oliviadb codegen --lang rust`: do not edit (spec/sdk-dsl.md).");
    let _ = writeln!(
        w.out,
        "//! Typed models and queries of schema `{}` version {}{}.",
        m.schema,
        m.version,
        m.profile.as_ref().map(|p| format!(", profile `{p}`")).unwrap_or_else(|| ", the whole schema".into())
    );
    for s in &m.skipped {
        let _ = writeln!(w.out, "//! Not generated: {s}.");
    }
    w.line("#![allow(clippy::all, dead_code, unused_imports)]");
    w.line("pub use oliviadb::dsl::*;");
    w.line("pub use oliviadb::typed::{Twin, Position};");
    w.line("pub use oliviadb::{Error, Result, Version};");
    w.line("use oliviadb::typed::enc;");
    w.line("use serde_json::{json, Map, Value};");
    let _ = writeln!(w.out, "/// The schema's name and version the code was generated from.");
    let _ = writeln!(w.out, "pub const SCHEMA: (&str, i64) = ({}, {});", q(&m.schema), m.version);
    for i in 0..m.nodes.len() {
        w.node(i);
    }
    // Indexes.
    w.line("/// The schema's indexes: `db.lookup(Index::name(parts))`.");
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
    let lib = w.out;
    let toml = format!(
        "[package]\nname = {}\nversion = \"0.0.0\"\nedition = \"2021\"\npublish = false\ndescription = \"Typed models and queries of schema {} (generated by oliviadb codegen)\"\n\n[dependencies]\noliviadb = {{ {} }}\nserde_json = \"1\"\n",
        q(&crate_name),
        m.schema,
        sdk.dependency()
    );
    vec![("Cargo.toml".into(), toml), ("src/lib.rs".into(), lib)]
}
