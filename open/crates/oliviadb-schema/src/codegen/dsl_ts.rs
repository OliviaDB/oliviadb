// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Typed models and queries in TypeScript (`spec/sdk-dsl.md`): one module on the TypeScript
//! SDK, whose `@olivia-db/client/dsl` makes every request. Per node type: the model (an
//! interface) and a value of the same name holding its table (`.type`) and, for an aggregate
//! root, its key and collection steps; the path classes with the brand of each operation the
//! profile grants; the patch and new-node types. The generated code uses erasable syntax only
//! (no `enum`, no `namespace`), so that Node runs it with its type stripping.

use super::dsl::{DCase, DField, DNode, DVariant, Dsl};
use super::pascal;
use crate::ir::Type;
use std::fmt::Write;

/// Reserved words of the language: a parameter does not take them.
const RESERVED: &[&str] = &[
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "new",
    "null",
    "return",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "implements",
    "interface",
    "let",
    "package",
    "private",
    "protected",
    "public",
    "static",
    "yield",
    "await",
    "arguments",
    "eval",
];

/// Names of the runtime's and the generated objects' own members: a field or a path step does
/// not take them.
const MEMBERS: &[&str] = &["type", "key", "all", "search", "path", "toString", "constructor", "prototype", "isTree", "ordinal", "__proto__"];

fn camel(s: &str) -> String {
    let p = pascal(s);
    let mut c = p.chars();
    c.next().map(|f| f.to_ascii_lowercase().to_string() + c.as_str()).unwrap_or_default()
}

/// A field's, a step's or a key part's name: camel case, with a trailing `_` when it is a
/// reserved word or a member name (`spec/sdk-dsl.md` 2).
fn id(s: &str) -> String {
    let n = camel(s);
    if RESERVED.contains(&n.as_str()) || MEMBERS.contains(&n.as_str()) { format!("{n}_") } else { n }
}

fn q(s: &str) -> String {
    format!("{s:?}")
}

struct W<'a> {
    m: &'a Dsl,
    out: String,
}

impl W<'_> {
    fn line(&mut self, s: &str) {
        self.out.push_str(s);
        self.out.push('\n');
    }

    fn enum_name(&self, n: &DNode, field: &str) -> String {
        format!("{}{}", n.name, pascal(field))
    }

    fn ty(&self, n: &DNode, f: &DField) -> String {
        if f.masked { "string".into() } else { self.decl_ty(n, &f.name, &f.ty) }
    }

    fn decl_ty(&self, n: &DNode, field: &str, t: &Type) -> String {
        match t {
            Type::String { .. } | Type::Text => "string".into(),
            Type::Bytes(_) => "Uint8Array".into(),
            Type::Int { bits, signed } if small(*bits, *signed) => "number".into(),
            Type::Int { .. } => "bigint".into(),
            Type::Decimal { .. } => "Decimal".into(),
            Type::Date => "PlainDate".into(),
            Type::Timestamp => "Instant".into(),
            Type::Bool => "boolean".into(),
            Type::Float64 => "number".into(),
            Type::Enum(_) => self.enum_name(n, field),
            Type::Ref { target, .. } => format!("Ref<{}>", self.ref_target(n, target).unwrap_or_else(|| "unknown".into())),
        }
    }

    fn conv(&self, n: &DNode, f: &DField) -> String {
        if f.masked {
            return "V.str".into();
        }
        match &f.ty {
            Type::String { .. } | Type::Text => "V.str".into(),
            Type::Bytes(_) => "V.bytes".into(),
            Type::Int { bits, signed } if small(*bits, *signed) => "V.int".into(),
            Type::Int { .. } => "V.big".into(),
            Type::Decimal { .. } => "V.dec".into(),
            Type::Date => "V.date".into(),
            Type::Timestamp => "V.ts".into(),
            Type::Bool => "V.bool".into(),
            Type::Float64 => "V.float".into(),
            Type::Enum(members) => format!("V.oneOf([{}] as const)", members.iter().map(|m| q(&m.name)).collect::<Vec<_>>().join(", ")),
            Type::Ref { target, .. } => format!("V.ref<{}>()", self.ref_target(n, target).unwrap_or_else(|| "unknown".into())),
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

    /// Enum types of plain enum fields (discriminators get their cases' union instead).
    fn enums(&mut self, n: &DNode) {
        let mut seen = vec![];
        let disc: Vec<&str> = n.variants.iter().chain(&n.new_variants).map(|v| v.field.as_str()).collect();
        let all = n.key.iter().map(|(k, t)| DField { number: 0, name: k.clone(), ty: t.clone(), masked: false, required: true }).collect::<Vec<_>>();
        for f in all
            .iter()
            .chain(&n.fields)
            .chain(&n.new_fields)
            .chain(n.variants.iter().chain(&n.new_variants).flat_map(|v| v.cases.iter().flat_map(|c| &c.fields)))
        {
            let Type::Enum(members) = &f.ty else { continue };
            if f.masked || seen.contains(&f.name) || disc.contains(&f.name.as_str()) {
                continue;
            }
            seen.push(f.name.clone());
            self.line(&format!("/** `{}.{}`. */", n.tpath, f.name));
            self.line(&format!("export type {} = {};", self.enum_name(n, &f.name), members.iter().map(|m| q(&m.name)).collect::<Vec<_>>().join(" | ")));
        }
    }

    /// A discriminator's union of cases (`suffix` "" for reads, "New" for writes).
    fn variant_union(&mut self, n: &DNode, v: &DVariant, suffix: &str) {
        let name = format!("{}{suffix}", self.enum_name(n, &v.field));
        self.line(&format!("/** `{}.{}` and the fields of its case. */", n.tpath, v.field));
        let arms: Vec<String> = v
            .cases
            .iter()
            .map(|c| {
                let mut fs = vec![format!("{}: {}", id(&v.field), q(&c.member))];
                fs.extend(c.fields.iter().map(|f| format!("{}{}: {}", id(&f.name), if f.required { "" } else { "?" }, self.ty(n, f))));
                format!("{{ {} }}", fs.join("; "))
            })
            .collect();
        self.line(&format!("export type {name} = {};", arms.join(" | ")));
    }

    /// A table of fields: `prop: { name, conv, required[, cases] }`.
    fn table(&self, n: &DNode, fields: &[DField], variants: &[DVariant], all_required: bool) -> String {
        let mut parts = vec![];
        for f in fields {
            let req = all_required || f.required;
            match variants.iter().find(|v| v.field == f.name).filter(|_| !f.masked) {
                Some(v) => {
                    let cases: Vec<String> = v.cases.iter().map(|c| format!("{}: {}", q(&c.member), self.table(n, &c.fields, &[], all_required))).collect();
                    parts.push(format!(
                        "{}: {{ name: {}, conv: {}, required: {req}, cases: {{ {} }} }}",
                        id(&f.name),
                        q(&f.name),
                        self.conv(n, f),
                        cases.join(", ")
                    ));
                }
                None => parts.push(format!("{}: {{ name: {}, conv: {}, required: {req} }}", id(&f.name), q(&f.name), self.conv(n, f))),
            }
        }
        format!("{{ {} }}", parts.join(", "))
    }

    fn node(&mut self, i: usize) {
        let n = self.m.nodes[i].clone();
        let name = n.name.clone();
        self.line("");
        self.line(&format!("// ---- {} ----", n.tpath));
        self.enums(&n);
        for v in &n.variants {
            self.variant_union(&n, v, "");
        }
        let new_differs = n.new_variants.iter().any(|nv| !n.variants.iter().any(|v| v.field == nv.field && same_cases(&v.cases, &nv.cases)));
        if new_differs {
            for v in &n.new_variants {
                self.variant_union(&n, v, "New");
            }
        }
        // The model.
        self.line(&format!("/** A `{}` node{}. */", n.tpath, if self.m.profile.is_some() { " as the profile shows it" } else { "" }));
        self.line(&format!("export interface {name} {{"));
        for (k, t) in &n.key {
            self.line(&format!("  {}: {};", id(k), self.decl_ty(&n, k, t)));
        }
        if n.twin {
            self.line("  /** The twin's ordinal (`~` in paths). */");
            self.line("  ordinal?: string;");
        }
        let disc: Vec<String> = n.variants.iter().map(|v| v.field.clone()).collect();
        for f in &n.fields {
            let t = if disc.contains(&f.name) { self.enum_name(&n, &f.name) } else { self.ty(&n, f) };
            self.line(&format!("  {}{}: {t};", id(&f.name), if f.required { "" } else { "?" }));
        }
        for c in &n.tree_children {
            let cn = &self.m.nodes[*c];
            self.line(&format!("  /** Filled by a tree read only. */\n  {}?: {}[];", id(&self.m.plural_of(cn)), cn.name));
        }
        if !n.tree_children.is_empty() {
            self.line("  /** Whether the node came from a tree read (its child listings are complete then). */");
            self.line("  isTree: boolean;");
        }
        self.line("}");
        self.patch_and_new(&n, new_differs);
        // The table and the steps.
        let key_table = self.table(
            &n,
            &n.key.iter().map(|(k, t)| DField { number: 0, name: k.clone(), ty: t.clone(), masked: false, required: true }).collect::<Vec<_>>(),
            &[],
            true,
        );
        let children: Vec<String> = n
            .tree_children
            .iter()
            .map(|c| {
                let cn = &self.m.nodes[*c];
                format!("{}: [{}, () => {}.type]", id(&self.m.plural_of(cn)), q(cn.tpath.rsplit('/').next().unwrap()), cn.name)
            })
            .collect();
        let writable: Vec<String> = n.fields.iter().filter(|f| !f.masked).map(|f| q(&id(&f.name))).collect();
        let decl = self.table(&n, &n.new_fields, &n.new_variants, false);
        self.line(&format!("export const {name} = {{"));
        self.line("  type: {");
        self.line(&format!("    type: {},", q(&n.tpath)));
        self.line(&format!("    layout: {},", q(&n.layout)));
        let numbered: Vec<String> = n.numbered().iter().map(|(no, f, t)| format!("[{no}, {}, {}]", q(f), q(t))).collect();
        self.line(&format!("    numbered: [{}],", numbered.join(", ")));
        self.line(&format!("    key: {key_table},"));
        self.line(&format!("    twin: {},", n.twin));
        self.line(&format!("    fields: {},", self.table(&n, &n.fields, &n.variants, false)));
        self.line(&format!("    children: {{ {} }},", children.join(", ")));
        self.line(&format!("    decl: {decl},"));
        self.line(&format!("    writable: [{}],", writable.join(", ")));
        self.line(&format!("  }} as ModelType<{name}>,"));
        if n.parent.is_none() {
            let (params, level) = self.level_params(&n);
            self.line(&format!("  /** The `{name}` node with this key. */"));
            self.line(&format!("  key({params}): {name}Path {{"));
            self.line(&format!("    return new {name}Path(Path.root({}).level({level}), {name}.type);", q(&n.tpath)));
            self.line("  },");
            self.line(&format!("  /** Every `{name}` (listings, inserts). */"));
            self.line(&format!("  all(): {name}Coll {{"));
            self.line(&format!("    return new {name}Coll(Path.root({}), {name}.type);", q(&n.tpath)));
            self.line("  },");
            self.line(&format!("  /** Every `{name}` node's path (`*` for its key): what a watch names. */"));
            self.line(&format!("  any(): {name}Path {{"));
            self.line(&format!("    return new {name}Path(Path.root({}).level(\"*\"), {name}.type);", q(&n.tpath)));
            self.line("  },");
            if let Some(s) = self.m.searches.iter().find(|s| s.root == i) {
                let hits: Vec<String> = s
                    .hits
                    .iter()
                    .map(|h| {
                        let hn = &self.m.nodes[*h];
                        format!("{}: [{}, {}.type]", q(hn.tpath.rsplit('/').next().unwrap()), q(&hn.name), hn.name)
                    })
                    .collect();
                self.line(&format!("  /** Search the `{}` aggregate: `db.search({name}.search, text)`. */", s.aggregate));
                self.line(&format!("  get search(): Searchable<{name}Hit> {{"));
                self.line(&format!("    return new Searchable<{name}Hit>({}, {{ {} }});", q(&s.aggregate), hits.join(", ")));
                self.line("  },");
            }
        }
        self.line("};");
        self.paths(&n);
    }

    /// The change union of a watched type, and its members for the path classes.
    fn watch_members(&mut self, n: &DNode) -> Vec<String> {
        let Some(ws) = &n.watch else { return vec![] };
        let arms: Vec<String> = ws.iter().map(|w| format!("{{ type: {}; node: {} }}", q(&self.m.nodes[*w].name), self.m.nodes[*w].name)).collect();
        let types: Vec<String> = ws
            .iter()
            .map(|w| {
                let wn = &self.m.nodes[*w];
                format!("{}: [{}, {}.type]", q(wn.tpath.rsplit('/').next().unwrap()), q(&wn.name), wn.name)
            })
            .collect();
        self.line(&format!("/** A change under a watched `{}` path: a node of one of these types. */", n.tpath));
        self.line(&format!("export type {}Change = {};", n.name, arms.join(" | ")));
        vec![
            format!("  declare readonly [WATCH]: {}Change;", n.name),
            "  watchTypes(): Readonly<Record<string, readonly [string, ModelType<unknown>]>> {".into(),
            format!("    return {{ {} }} as Readonly<Record<string, readonly [string, ModelType<unknown>]>>;", types.join(", ")),
            "  }".into(),
        ]
    }

    fn paths(&mut self, n: &DNode) {
        let name = &n.name;
        let watch = self.watch_members(n);
        self.line(&format!("/** The path of one `{}` node. */", n.tpath));
        self.line(&format!("export class {name}Path extends NodePath<{name}> {{"));
        if n.get {
            self.line("  declare readonly [GET]: true;");
        }
        if n.tree {
            self.line("  declare readonly [TREE]: true;");
        }
        if n.update.is_some() {
            self.line(&format!("  declare readonly [UPDATE]: {name}Patch;"));
        }
        if n.delete {
            self.line("  declare readonly [DELETE]: true;");
        }
        for l in &watch {
            self.line(l);
        }
        for c in n.children.clone() {
            let cn = self.m.nodes[c].clone();
            let ty = cn.tpath.rsplit('/').next().unwrap().to_string();
            let (params, level) = self.level_params(&cn);
            self.line(&format!("  {}({params}): {}Path {{", id(&ty), cn.name));
            self.line(&format!("    return new {}Path(this.path.child({}).level({level}), {}.type);", cn.name, q(&ty), cn.name));
            self.line("  }");
            self.line(&format!("  {}(): {}Coll {{", id(&self.m.plural_of(&cn)), cn.name));
            self.line(&format!("    return new {}Coll(this.path.child({}), {}.type);", cn.name, q(&ty), cn.name));
            self.line("  }");
        }
        self.line("}");
        self.line(&format!("/** The `{}` nodes under one parent{}. */", n.tpath, if n.parent.is_none() { " (the aggregate's roots)" } else { "" }));
        self.line(&format!("export class {name}Coll extends CollPath<{name}, New{name}> {{"));
        if n.list {
            self.line("  declare readonly [LIST]: true;");
        }
        if n.insert {
            self.line("  declare readonly [INSERT]: true;");
        }
        for l in &watch {
            self.line(l);
        }
        self.line("}");
    }

    /// A node step's parameters and the expression of its level text.
    fn level_params(&self, n: &DNode) -> (String, String) {
        let mut ps = vec![];
        let mut parts = vec![];
        for (k, t) in &n.key {
            ps.push(format!("{}: {}", id(k), self.decl_ty(n, k, t)));
            parts.push(format!("enc(keyText({}))", id(k)));
        }
        let mut level = if parts.is_empty() { "\"\"".to_string() } else { format!("[{}].join(\",\")", parts.join(", ")) };
        if n.twin {
            ps.push("twin: Twin".into());
            level = format!("{level} + twinSuffix(twin)");
        }
        (ps.join(", "), level)
    }

    fn patch_and_new(&mut self, n: &DNode, new_differs: bool) {
        let name = &n.name;
        let disc: Vec<String> = n.new_variants.iter().map(|v| v.field.clone()).collect();
        let disc_ty = |w: &W, f: &str| format!("{}{}", w.enum_name(n, f), if new_differs { "New" } else { "" });
        if let Some(fields) = &n.update {
            let mut set = vec![];
            let mut add = vec![];
            for f in fields {
                let t = if disc.contains(&f.name) { disc_ty(self, &f.name) } else { self.decl_ty(n, &f.name, &f.ty) };
                set.push(format!("{}?: {t}", id(&f.name)));
                if matches!(f.ty, Type::Int { .. } | Type::Decimal { .. } | Type::Float64) {
                    add.push(format!("{}?: {t}", id(&f.name)));
                }
            }
            let obj = |v: &[String]| if v.is_empty() { "Record<string, never>".to_string() } else { format!("{{ {} }}", v.join("; ")) };
            self.line(&format!("/** What an update of a `{}` changes: fields `set`, numbers `add`ed. */", n.tpath));
            self.line(&format!("export type {name}Patch = PatchOf<{}, {}>;", obj(&set), obj(&add)));
        }
        self.line(&format!("/** A new `{}` node: its key and its fields. */", n.tpath));
        self.line(&format!("export interface New{name} {{"));
        for (k, t) in &n.key {
            self.line(&format!("  {}: {};", id(k), self.decl_ty(n, k, t)));
        }
        for f in &n.new_fields {
            let t = if disc.contains(&f.name) { disc_ty(self, &f.name) } else { self.decl_ty(n, &f.name, &f.ty) };
            self.line(&format!("  {}: {t};", id(&f.name)));
        }
        self.line("}");
    }
}

/// Integers a JavaScript number holds exactly (`spec/sdk-dsl.md` 2: int8..int32, uint8..uint16).
fn small(bits: u8, signed: bool) -> bool {
    if signed { bits <= 32 } else { bits <= 16 }
}

fn same_cases(a: &[DCase], b: &[DCase]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.member == y.member
                && x.fields.len() == y.fields.len()
                && x.fields.iter().zip(&y.fields).all(|(p, q)| p.name == q.name && p.required == q.required && p.masked == q.masked)
        })
}

/// The module: (path, content).
pub fn render(m: &Dsl) -> Vec<(String, String)> {
    let mut w = W { m, out: String::new() };
    w.line("// Generated by `oliviadb codegen --lang ts`: do not edit (spec/sdk-dsl.md).");
    let _ = writeln!(
        w.out,
        "// Typed models and queries of schema `{}` version {}{}.",
        m.schema,
        m.version,
        m.profile.as_ref().map(|p| format!(", profile `{p}`")).unwrap_or_else(|| ", the whole schema".into())
    );
    for s in &m.skipped {
        let _ = writeln!(w.out, "// Not generated: {s}.");
    }
    w.line("/* eslint-disable */");
    w.line("import {");
    w.line("  CollPath, Decimal, Instant, Many, NodePath, Path, PlainDate, Ref, Searchable, Unique, V,");
    w.line("  DELETE, GET, INSERT, LIST, TREE, UPDATE, WATCH, enc, keyText, twinSuffix,");
    w.line("  type ModelType, type PatchOf, type Twin,");
    w.line("} from \"@olivia-db/client/dsl\";");
    w.line("export * from \"@olivia-db/client/dsl\";");
    w.line("");
    w.line("/** The schema's name and version the code was generated from. */");
    let _ = writeln!(w.out, "export const SCHEMA = {{ name: {}, version: {} }} as const;", q(&m.schema), m.version);
    for i in 0..m.nodes.len() {
        w.node(i);
    }
    // Search hits.
    for s in &m.searches {
        let root = &m.nodes[s.root];
        let arms: Vec<String> = s
            .hits
            .iter()
            .map(|h| {
                let n = &m.nodes[*h];
                format!("{{ type: {}; node: {} }}", q(&n.name), n.name)
            })
            .collect();
        w.line(&format!("/** A search result of `{}`: a node of one of its types. */", s.aggregate));
        w.line(&format!("export type {}Hit = {};", root.name, arms.join(" | ")));
    }
    // Indexes.
    w.line("");
    w.line("/** The schema's indexes: `db.lookup(Index.name(parts))`. */");
    w.line("export const Index = {");
    for ix in &m.indexes {
        let root = &m.nodes[ix.root];
        let mut ps = vec![];
        let mut parts = vec![];
        for (k, t) in &ix.parts {
            let ty = match t {
                Type::Ref { .. } => "string".to_string(),
                t => w.decl_ty(root, k, t),
            };
            ps.push(format!("{}: {ty}", id(k)));
            parts.push(id(k));
        }
        let kind = if ix.unique { "Unique" } else { "Many" };
        let _ = writeln!(
            w.out,
            "  {}({}): {kind}<{}> {{\n    return new {kind}({}, [{}], {}.type);\n  }},",
            id(&ix.name),
            ps.join(", "),
            root.name,
            q(&ix.name),
            parts.join(", "),
            root.name
        );
    }
    w.line("};");
    let file = match &m.profile {
        Some(p) => format!("{}_{}.ts", m.schema, p),
        None => format!("{}.ts", m.schema),
    };
    vec![(file, w.out)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_as_the_spec_forms_them() {
        // spec/sdk-dsl.md 2: a field keeps its name in the language's case (`tax_id`: TypeScript
        // `taxId`); a word of the language or of the runtime gets a trailing `_`.
        assert_eq!(id("tax_id"), "taxId");
        assert_eq!(id("birth_date"), "birthDate");
        assert_eq!(id("number"), "number");
        assert_eq!(id("class"), "class_");
        assert_eq!(id("type"), "type_");
        assert_eq!(id("ordinal"), "ordinal_");
    }
}
