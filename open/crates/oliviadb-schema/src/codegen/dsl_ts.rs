// SPDX-License-Identifier: Apache-2.0
//! Typed models and queries in TypeScript (`spec/sdk-dsl.md`): one module on the TypeScript
//! SDK, whose `@olivia-db/client/dsl` makes every request. Per node type: the model (an
//! interface) and a value of the same name holding its table (`.type`) and, for an aggregate
//! root, its key and collection steps; the path classes with the brand of each operation the
//! profile grants; the patch and new-node types. The generated code uses erasable syntax only
//! (no `enum`, no `namespace`), so that Node runs it with its type stripping.

use super::dsl::{DField, DNode, DVariant, Dsl};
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
const MEMBERS: &[&str] = &["type", "key", "all", "search", "path", "node", "toString", "constructor", "prototype", "isTree", "ordinal", "__proto__"];

pub(super) fn camel(s: &str) -> String {
    let p = pascal(s);
    let mut c = p.chars();
    c.next().map(|f| f.to_ascii_lowercase().to_string() + c.as_str()).unwrap_or_default()
}

/// A field's, a step's or a key part's name: camel case, with a trailing `_` when it is a
/// reserved word or a member name (`spec/sdk-dsl.md` 2).
pub(super) fn id(s: &str) -> String {
    let n = camel(s);
    if RESERVED.contains(&n.as_str()) || MEMBERS.contains(&n.as_str()) { format!("{n}_") } else { n }
}

fn q(s: &str) -> String {
    super::ts_lit(s)
}

struct W<'a> {
    m: &'a Dsl,
    out: String,
    /// Several profiles in one unit: constructors go on the path classes (`spec/sdk-dsl.md` 1.1).
    unit: Option<&'a super::multi::Unit>,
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
            Type::Ref { target, .. } => match self.ref_keyed(n, target) {
                Some(t) => format!("Ref<{t}, {t}Key>"),
                None => format!("Ref<{}>", self.ref_target(n, target).unwrap_or_else(|| "unknown".into())),
            },
        }
    }

    /// A constructor per reference field (OliviaDB/oliviadb#567): the key parts the field stores,
    /// written as the server shows the reference (`Ref.to(path)` writes every level of a path, which
    /// is right only for a reference that starts at the root).
    fn ref_ctors(&mut self, n: &DNode) {
        for c in self.m.ref_ctors(n) {
            let tn = self.m.nodes[c.target].name.clone();
            let ps: Vec<String> =
                c.params.iter().map(|p| format!("{}: {}", id(&p.name), self.decl_ty(&self.m.nodes[p.node].clone(), &p.part, &p.ty))).collect();
            let levels: Vec<String> = c
                .levels
                .iter()
                .map(|l| format!("[{}].join(\",\")", l.iter().map(|&i| format!("enc(keyText({}))", id(&c.params[i].name))).collect::<Vec<_>>().join(", ")))
                .collect();
            let keyed = self.ref_keyed(n, &c.decl).is_some();
            let (ret, body) = if keyed {
                let args: Vec<String> = c.params.iter().map(|p| id(&p.name)).collect();
                (format!("Ref<{tn}, {tn}Key>"), format!("Ref.to({tn}.key({}))", args.join(", ")))
            } else {
                (format!("Ref<{tn}>"), format!("new Ref<{tn}>([{}].join(\"/\"))", levels.join(", ")))
            };
            self.line(&format!(
                "  /** The value of `{}` (`ref {}`) for the `{}` with these key parts: the levels the reference stores, as the server shows it (`Ref.to` writes every level of a path, which is right for a reference that starts at the root). */",
                c.field, c.decl, c.target_tpath
            ));
            self.line(&format!("  {}Ref({}): {ret} {{", id(&c.field), ps.join(", ")));
            self.line(&format!("    return {body};"));
            self.line("  },");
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
            Type::Ref { target, .. } => match self.ref_keyed(n, target) {
                // The return type is named: without it a type that references itself (or one that
                // references it back) has no type TypeScript can infer (OliviaDB/oliviadb#922).
                Some(t) => format!("V.ref<{t}, {t}Key>((r): {t}Path => {t}.of(r))"),
                None => format!("V.ref<{}>()", self.ref_target(n, target).unwrap_or_else(|| "unknown".into())),
            },
        }
    }

    /// The model a reference names when it has a typed key (`<Type>Key`): a type with no parent
    /// and no twins, whose key is what the reference holds (OliviaDB/oliviadb#344).
    fn ref_keyed(&self, n: &DNode, target: &str) -> Option<String> {
        // In a unit of several profiles a model names no path class: those belong to the modules.
        if self.unit.is_some() {
            return None;
        }
        let name = self.ref_target(n, target)?;
        let t = self.m.nodes.iter().find(|x| x.name == name)?;
        (t.parent.is_none() && !t.twin && !t.key.is_empty()).then_some(name)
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
        let all =
            n.key.iter().map(|(k, t)| DField { number: 0, name: k.clone(), ty: t.clone(), masked: false, required: true, optional: false }).collect::<Vec<_>>();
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
            self.line(&format!("/** `{}.{}`. */", n.tpath, super::ts_doc(&f.name)));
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
                None => {
                    let limit = if f.masked { None } else { super::dsl::limit_text(&f.ty) };
                    let limit = limit.map(|l| format!(", limit: {}", q(&l))).unwrap_or_default();
                    let optional = if f.optional { ", optional: true" } else { "" };
                    parts.push(format!("{}: {{ name: {}, conv: {}, required: {req}{optional}{limit} }}", id(&f.name), q(&f.name), self.conv(n, f)))
                }
            }
        }
        format!("{{ {} }}", parts.join(", "))
    }

    fn node(&mut self, i: usize) {
        let n = self.m.nodes[i].clone();
        let name = n.name.clone();
        self.line("");
        self.line(&format!("// ---- {} ----", n.tpath));
        if !n.conditions.is_empty() {
            self.out.push_str(&condition_const(&name, &n.tpath, &n.conditions));
        }
        let shared = self.unit.is_some_and(|u| u.takes_model(&n));
        if !shared {
            self.model(i);
        }
        if self.unit.is_some_and(|u| n.update.is_some() && !u.takes_patch(&n)) {
            self.patch(&n, new_differs(&n));
        }
        self.paths(&n, i);
    }

    /// The model of a node type: enums, interface, new node and the table.
    fn model(&mut self, i: usize) {
        let n = self.m.nodes[i].clone();
        let name = n.name.clone();
        self.enums(&n);
        for v in &n.variants {
            self.variant_union(&n, v, "");
        }
        let new_differs = new_differs(&n);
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
        self.line("  /** The node's path as the server named it (absent in a model a program built); `node(model)` makes the typed path of it. */");
        self.line("  path?: string;");
        let disc: Vec<String> = n.variants.iter().map(|v| v.field.clone()).collect();
        for f in &n.fields {
            let t = if disc.contains(&f.name) { self.enum_name(&n, &f.name) } else { self.ty(&n, f) };
            // An optional field has no value as `null` (spec/sdk-dsl.md 2).
            let t = if f.optional { format!("{t} | null") } else { t };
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
        if self.unit.is_none() {
            self.patch(&n, new_differs);
        }
        self.new_node(&n, new_differs);
        // The table and the steps.
        let key_table = self.table(
            &n,
            &n.key
                .iter()
                .map(|(k, t)| DField { number: 0, name: k.clone(), ty: t.clone(), masked: false, required: true, optional: false })
                .collect::<Vec<_>>(),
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
        if self.unit.is_none() {
            self.node_of(&n);
        }
        if n.twin {
            self.line(&format!(
                "  /** The stable identity of a `{name}` read, or of the one an insert's answer names: what the path step and `position` take. */"
            ));
            self.line("  twinId: twinIdOf,");
        }
        self.ref_ctors(&n);
        self.line("  type: {");
        self.line(&format!("    type: {},", q(&n.tpath)));
        self.line(&format!("    layout: {},", q(&n.layout)));
        let numbered: Vec<String> = n.numbered().iter().map(|(no, f, t)| format!("[{no}, {}, {}]", q(f), q(t))).collect();
        self.line(&format!("    numbered: [{}],", numbered.join(", ")));
        self.line(&format!("    key: {key_table},"));
        self.line(&format!("    twin: {},", n.twin));
        if n.auto_key {
            self.line("    autoKey: true,");
        }
        self.line(&format!("    fields: {},", self.table(&n, &n.fields, &n.variants, false)));
        self.line(&format!("    children: {{ {} }},", children.join(", ")));
        self.line(&format!("    decl: {decl},"));
        self.line(&format!("    writable: [{}],", writable.join(", ")));
        self.line(&format!("  }} as ModelType<{name}>,"));
        if self.unit.is_none() {
            self.roots(&n, i, false);
        }
        self.line("};");
    }

    /// `node(model)`: a member of the model's value, or a static of the path class.
    fn node_of(&mut self, n: &DNode) {
        let name = n.name.clone();
        let st = if self.unit.is_some() { "static " } else { "" };
        self.line(&format!(
            "  /** The typed path of a node read from the server: what `update`, `delete` and `get` take. */\n  {st}node(m: {name}): {name}Path {{"
        ));
        self.line(&format!("    if (m.path === undefined) throw new Error(\"{name} was not read from the server: it has no path\");"));
        // The path is the one the server gave when it read the node, at every level (OliviaDB/oliviadb#557);
        // a model built or copied with another path is refused, also for an ordered type, which has no key.
        self.line(&format!("    requireServerPath(m, {});", q(&name)));
        self.line("    const p = Path.fromText(m.path);");
        if !n.key.is_empty() {
            // A path of the same type with another key would send a write to another node
            // (OliviaDB/oliviadb#343): the key the path names is the model's own.
            let parts: Vec<String> = n.key.iter().map(|(k, _)| format!("enc(keyText(m.{}))", id(k))).collect();
            self.line(&format!("    const want = [{}].join(\",\");", parts.join(", ")));
            self.line("    const last = p.text.slice(p.text.lastIndexOf(\"/\") + 1);");
            self.line("    if (last !== want && !last.startsWith(`${want}~`))");
            self.line(&format!(
                "      throw new RequestRefusedError(`${{p.text}}: not the path of the {name} the model holds (its key is ${{want}}); read the node again instead of building the model`);"
            ));
        }
        self.line(&format!("    return new {name}Path(p, {name}.type);"));
        self.line(if st.is_empty() { "  }," } else { "  }" });
    }

    /// The constructors of a root type (`key`, `of`, `all`, `any`, `search`), likewise.
    fn roots(&mut self, n: &DNode, i: usize, statics: bool) {
        if n.parent.is_some() {
            return;
        }
        let name = n.name.clone();
        let st = if statics { "static " } else { "" };
        let (params, level) = self.level_params(n);
        self.line(&format!("  /** The `{name}` node with this key. */"));
        self.line(&format!("  {st}key({params}): {name}Path {{"));
        self.line(&format!("    return new {name}Path(Path.root({}).level({level}), {name}.type);", q(&n.tpath)));
        self.line(if st.is_empty() { "  }," } else { "  }" });
        self.line(&format!("  /** The `{name}` node a reference names: `{name}.of({}Ref)`, for `get`; `include` reads it with a listing. */", camel(&name)));
        self.line(&format!("  {st}of(ref: Ref<{name}>): {name}Path {{"));
        self.line(&format!("    return new {name}Path(Path.root({}).level(ref.text), {name}.type);", q(&n.tpath)));
        self.line(if st.is_empty() { "  }," } else { "  }" });
        self.line(&format!("  /** Every `{name}` (listings, inserts). */"));
        self.line(&format!("  {st}all(): {name}Coll {{"));
        self.line(&format!("    return new {name}Coll(Path.root({}), {name}.type);", q(&n.tpath)));
        self.line(if st.is_empty() { "  }," } else { "  }" });
        self.line(&format!(
            "  /** Every `{name}` node (`*` for its key): a pattern, which only `db.changes` takes (not a `get`, an `update` or a `delete`). */"
        ));
        self.line(&format!("  {st}any(): {name}Pattern {{"));
        self.line(&format!("    return new {name}Pattern(Path.root({}).level(\"*\"));", q(&n.tpath)));
        self.line(if st.is_empty() { "  }," } else { "  }" });
        if let Some(s) = self.m.searches.iter().find(|s| s.root == i) {
            let hits: Vec<String> = s
                .hits
                .iter()
                .map(|h| {
                    let hn = &self.m.nodes[*h];
                    format!("{}: [{}, {}.type]", q(hn.tpath.rsplit('/').next().unwrap()), q(&hn.name), hn.name)
                })
                .collect();
            self.line(&format!("  /** Search the `{}` aggregate: `db.search({name}.search, \"text\")`. */", s.aggregate));
            self.line(&format!("  {st}get search(): Searchable<{name}Hit> {{"));
            self.line(&format!("    return new Searchable<{name}Hit>({}, {{ {} }});", q(&s.aggregate), hits.join(", ")));
            self.line(if st.is_empty() { "  }," } else { "  }" });
        }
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

    fn paths(&mut self, n: &DNode, i: usize) {
        let name = &n.name;
        let watch = self.watch_members(n);
        self.line(&format!("/** The path of one `{}` node. */", n.tpath));
        let shown = n.fields.iter().any(|f| !f.masked);
        let can_check = n.get && shown;
        let can_filter = n.list && shown;
        if can_check || can_filter {
            let disc: Vec<String> = n.variants.iter().map(|v| v.field.clone()).collect();
            self.line(&format!("/** Conditions on a `{}` node (a transaction's `check`, a listing's `where`): a field's value, or a comparison. */", n.tpath));
            self.line(&format!("export interface {name}Where {{"));
            for f in n.fields.iter().filter(|f| !f.masked && !disc.contains(&f.name)) {
                let t = self.ty(n, f);
                // `null`: an optional field with no value; `{ ne: null }`: one with a value.
                let null = if f.optional { " | null | { ne: null }" } else { "" };
                self.line(&format!("  {}?: {t} | Cmp<{t}>{null};", id(&f.name)));
            }
            self.line("}");
        }
        if n.parent.is_none() && !n.twin && !n.key.is_empty() {
            self.line(&format!("/** The typed key of a `{}` node: the path `{name}.key(..)` gives, what `db.get` takes and `ref.key()` of a `Ref<{name}, {name}Key>` returns. */", n.tpath));
            self.line(&format!("export type {name}Key = {name}Path;"));
        }
        self.line(&format!("export class {name}Path extends NodePath<{name}> {{"));
        if can_check {
            self.line(&format!("  declare readonly [CHECK]: {name}Where;"));
        }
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
        self.line(&format!("  /** The typed path of the text the server gave (`existing`, a lookup hit): a `{}` node. */", n.tpath));
        self.line(&format!("  static fromText(text: string): {name}Path {{"));
        self.line(&format!("    return new {name}Path(Path.fromText(text).requireType({}, true), {name}.type);", q(&n.tpath)));
        self.line("  }");
        if self.unit.is_some() {
            self.node_of(n);
            self.roots(n, i, true);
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
        if let (true, Some(l)) = (n.list, n.list_limit) {
            self.line("  /** The profile's limit for a listing. */");
            self.line(&format!("  override get grantLimit(): number | undefined {{\n    return {};\n  }}", l.min(u32::MAX as u64)));
        }
        if n.list {
            self.line("  declare readonly [LIST]: true;");
        }
        if can_filter {
            self.line(&format!("  declare readonly [FILTER]: {name}Where;"));
        }
        if n.insert {
            self.line("  declare readonly [INSERT]: true;");
        }
        if n.can_put() {
            self.line("  declare readonly [PUT]: true;");
        }
        for l in &watch {
            self.line(l);
        }
        self.line("  /** Any node of the type under this parent (`*` for its key): a pattern, which only `db.changes` takes. */");
        self.line(&format!("  any(): {name}Pattern {{"));
        self.line(&format!("    return new {name}Pattern(this.path.level(\"*\"));"));
        self.line("  }");
        self.line("}");
        // Patterns: a path with `*` for the key of any level. Only `db.changes` takes one: a
        // pattern has none of the operation brands, so `get`, `update` and `delete` refuse it.
        self.line(&format!("/** The `{}` nodes whose key at this level is any (`*`): a watch's path, nothing else takes it. */", n.tpath));
        self.line(&format!("export class {name}Pattern {{"));
        self.line("  readonly path: Path;");
        self.line("  constructor(path: Path) {");
        self.line("    this.path = path;");
        self.line("  }");
        for l in &watch {
            self.line(l);
        }
        for c in n.children.clone() {
            let cn = self.m.nodes[c].clone();
            let ty = cn.tpath.rsplit('/').next().unwrap().to_string();
            self.line(&format!("  {}(): {}PatternColl {{", id(&self.m.plural_of(&cn)), cn.name));
            self.line(&format!("    return new {}PatternColl(this.path.child({}));", cn.name, q(&ty)));
            self.line("  }");
        }
        self.line("}");
        self.line(&format!("/** The `{}` nodes under any parent at the levels above that are `*`: a watch's path. */", n.tpath));
        self.line(&format!("export class {name}PatternColl {{"));
        self.line("  readonly path: Path;");
        self.line("  constructor(path: Path) {");
        self.line("    this.path = path;");
        self.line("  }");
        for l in &watch {
            self.line(l);
        }
        self.line("  /** Any node of the type (`*` for its key). */");
        self.line(&format!("  any(): {name}Pattern {{"));
        self.line(&format!("    return new {name}Pattern(this.path.level(\"*\"));"));
        self.line("  }");
        self.line("}");
        if n.list {
            let disc: Vec<String> = n.variants.iter().map(|v| v.field.clone()).collect();
            let fs: Vec<&DField> = n.fields.iter().filter(|f| f.orderable() && !disc.contains(&f.name)).collect();
            if !fs.is_empty() {
                let coll = match n.parent {
                    None => format!("{name}.all()"),
                    Some(p) => format!("{}Path.{}()", camel(&self.m.nodes[p].name), id(&self.m.plural_of(n))),
                };
                self.line(&format!(
                    "/** The fields of a `{}` node that a listing's `min` and `max` take, and `sum` for numbers (`db.min({coll}, {name}Fields.{})`). */",
                    n.tpath,
                    id(&fs[0].name)
                ));
                self.line(&format!("export const {name}Fields = {{"));
                for f in fs {
                    let t = self.ty(n, f);
                    let conv = self.conv(n, f);
                    let field = match f.ty {
                        Type::Int { .. } => format!("new SumField<{name}, {t}, bigint>({}, {conv}, \"int\")", q(&f.name)),
                        Type::Decimal { .. } => format!("new SumField<{name}, {t}, Decimal>({}, {conv}, \"dec\")", q(&f.name)),
                        _ => format!("new OrdField<{name}, {t}>({}, {conv})", q(&f.name)),
                    };
                    self.line(&format!("  {}: {field},", id(&f.name)));
                }
                self.line("} as const;");
            }
        }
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

    fn patch(&mut self, n: &DNode, new_differs: bool) {
        let name = &n.name;
        let disc: Vec<String> = n.new_variants.iter().map(|v| v.field.clone()).collect();
        let disc_ty = |w: &W, f: &str| format!("{}{}", w.enum_name(n, f), if new_differs { "New" } else { "" });
        if let Some(fields) = &n.update {
            let mut set = vec![];
            let mut add = vec![];
            for f in fields {
                let t = if disc.contains(&f.name) { disc_ty(self, &f.name) } else { self.decl_ty(n, &f.name, &f.ty) };
                // `null` clears an optional field; a field not named is left alone.
                set.push(format!("{}?: {t}{}", id(&f.name), if f.optional { " | null" } else { "" }));
                if matches!(f.ty, Type::Int { .. } | Type::Decimal { .. } | Type::Float64) {
                    add.push(format!("{}?: {t}", id(&f.name)));
                }
            }
            let obj = |v: &[String]| if v.is_empty() { "Record<string, never>".to_string() } else { format!("{{ {} }}", v.join("; ")) };
            self.line(&format!("/** What an update of a `{}` changes: fields `set`, numbers `add`ed. */", n.tpath));
            self.line(&format!("export type {name}Patch = PatchOf<{}, {}>;", obj(&set), obj(&add)));
        }
    }

    fn new_node(&mut self, n: &DNode, new_differs: bool) {
        let name = &n.name;
        let disc: Vec<String> = n.new_variants.iter().map(|v| v.field.clone()).collect();
        let disc_ty = |w: &W, f: &str| format!("{}{}", w.enum_name(n, f), if new_differs { "New" } else { "" });
        self.line(&format!("/** A new `{}` node: its key and its fields. */", n.tpath));
        self.line(&format!("export interface New{name} {{"));
        // The server assigns an `auto per_parent` last key part (OliviaDB/oliviadb#560): not in a new node.
        let given = n.key.len() - usize::from(n.auto_key);
        for (k, t) in n.key.iter().take(given) {
            self.line(&format!("  {}: {};", id(k), self.decl_ty(n, k, t)));
        }
        for f in &n.new_fields {
            let t = if disc.contains(&f.name) { disc_ty(self, &f.name) } else { self.decl_ty(n, &f.name, &f.ty) };
            if f.optional {
                self.line(&format!("  {}?: {t} | null;", id(&f.name)));
            } else {
                self.line(&format!("  {}: {t};", id(&f.name)));
            }
        }
        self.line("}");
        // The same fields as a JSON Schema (draft 2020-12) of the node's JSON form, for form and API
        // validators and for tools that read schemas (OliviaDB/oliviadb#120). `maxLength` counts
        // characters, never more than the UTF-8 bytes `string(n)` counts, so what it refuses the server
        // refuses too; `x-oliviadb-limit` names the exact limit.
        let mut props = vec![];
        let mut required = vec![];
        for (k, t) in n.key.iter().take(given) {
            props.push(format!("{}: {}", q(k), with_wire(&json_schema_of(t), k)));
            required.push(q(k));
        }
        for f in &n.new_fields {
            // A variant's discriminator is one of the members of its enum (the cases' fields are
            // constrained below).
            let sch = match n.new_variants.iter().find(|v| v.field == f.name) {
                Some(v) => format!("{{ enum: [{}] }}", v.cases.iter().map(|c| q(&c.member)).collect::<Vec<_>>().join(", ")),
                None => json_schema_of(&f.ty),
            };
            // An optional field has no value as `null` (the TypeScript type is `T | null`).
            let sch = if f.optional { format!("{{ anyOf: [{sch}, {{ type: \"null\" }}] }}") } else { sch };
            props.push(format!("{}: {}", q(&f.name), with_wire(&sch, &f.name)));
            if f.required && !f.optional {
                required.push(q(&f.name));
            }
        }
        // The fields of a variant's cases are properties of the same object (the TypeScript
        // interface is a union of the cases, `variant_union`). Each is listed at the top level, so
        // that `additionalProperties: false` lets it through, and constrained by the case that has
        // it: `oneOf` the cases, each case naming its discriminator value, its required fields and
        // the property names it allows.
        let mut all_of = vec![];
        let top: Vec<String> = props.iter().map(|p| p.split(':').next().unwrap_or("").to_string()).collect();
        let mut case_props: Vec<(String, String)> = vec![];
        for v in &n.new_variants {
            for c in &v.cases {
                for f in &c.fields {
                    let sch = with_wire(&json_schema_of(&f.ty), &f.name);
                    match case_props.iter_mut().find(|(k, _)| *k == q(&f.name)) {
                        // The same name with another type in another case: any value here, the
                        // case's own schema below decides.
                        Some((_, old)) if *old != sch => *old = "{}".to_string(),
                        Some(_) => {}
                        None => case_props.push((q(&f.name), sch)),
                    }
                }
            }
        }
        for v in &n.new_variants {
            let branches: Vec<String> = v
                .cases
                .iter()
                .map(|c| {
                    let mut names: Vec<String> = top.clone();
                    let mut ps = vec![format!("{}: {{ const: {} }}", q(&v.field), q(&c.member))];
                    let mut req = vec![q(&v.field)];
                    for f in &c.fields {
                        names.push(q(&f.name));
                        ps.push(format!("{}: {}", q(&f.name), with_wire(&json_schema_of(&f.ty), &f.name)));
                        if f.required {
                            req.push(q(&f.name));
                        }
                    }
                    format!("{{ properties: {{ {} }}, required: [{}], propertyNames: {{ enum: [{}] }} }}", ps.join(", "), req.join(", "), names.join(", "))
                })
                .collect();
            if !branches.is_empty() {
                all_of.push(format!("{{ oneOf: [{}] }}", branches.join(", ")));
            }
        }
        for (k, sch) in case_props {
            if !top.contains(&k) {
                props.push(format!("{k}: {sch}"));
            }
        }
        let all_of = if all_of.is_empty() { String::new() } else { format!(", allOf: [{}]", all_of.join(", ")) };
        self.line(&format!("/** The JSON Schema of `New{name}`'s JSON form (decimals as strings, 64-bit integers as strings or, within 2^53, numbers, an optional field also `null`; a variant's cases as `oneOf`). Property names are the wire names of the fields, as the network API takes them (snake case), and the value is what `new{name}Json` returns, not what `stringify` makes of the TypeScript interface (which nests a variant's case and uses camel case). */"));
        self.line(&format!(
            "export const New{name}Schema = {{ $schema: \"https://json-schema.org/draft/2020-12/schema\", type: \"object\", properties: {{ {} }}, required: [{}], additionalProperties: false{all_of} }} as const;",
            props.join(", "),
            required.join(", ")
        ));
        self.line(&format!("/** A new `{}` node in the form `New{name}Schema` describes: wire names, a variant's case fields beside the others, values as the network API writes them. */", n.tpath));
        self.line(&format!("export function new{name}Json(n: New{name}): Record<string, unknown> {{"));
        self.line("  const o = n as unknown as Record<string, unknown>;");
        if n.auto_key {
            self.line(&format!("  const keys = Object.keys({name}.type.key).slice(0, -1);"));
        } else {
            self.line(&format!("  const keys = Object.keys({name}.type.key);"));
        }
        self.line("  const key = Object.fromEntries(keys.map((k) => [k, o[k]]));");
        self.line("  const rest = Object.fromEntries(Object.entries(o).filter(([k]) => !keys.includes(k)));");
        if n.auto_key {
            self.line(&format!("  const given = Object.fromEntries(Object.entries({name}.type.key).slice(0, -1));"));
            self.line(&format!("  return {{ ...encodeFields(given, key), ...encodeFields({name}.type.decl, rest) }};"));
        } else {
            self.line(&format!("  return {{ ...encodeFields({name}.type.key, key), ...encodeFields({name}.type.decl, rest) }};"));
        }
        self.line("}");
    }
}

/// A property's schema with the wire name of the field (`x-oliviadb-field`), for a validator of
/// the request body that names fields as the server does (snake case).
fn with_wire(schema: &str, wire: &str) -> String {
    match schema.strip_prefix("{ ") {
        Some(rest) => format!("{{ \"x-oliviadb-field\": {}, {rest}", q(wire)),
        None => format!("{{ \"x-oliviadb-field\": {} }}", q(wire)),
    }
}

/// The JSON Schema of one field type (a TypeScript object literal).
fn json_schema_of(t: &Type) -> String {
    let limit = super::dsl::limit_text(t).map(|l| format!(", \"x-oliviadb-limit\": {}", q(&l))).unwrap_or_default();
    match t {
        Type::String { len, .. } => format!("{{ type: \"string\", maxLength: {len}{limit} }}"),
        Type::Text => "{ type: \"string\" }".into(),
        Type::Bytes(n) => format!("{{ type: \"string\", pattern: \"^([0-9a-fA-F]{{2}}){{{n}}}$\"{limit} }}"),
        Type::Int { bits, signed } => {
            let (lo, hi) = if *signed { (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1) } else { (0, (1i128 << bits) - 1) };
            if small(*bits, *signed) {
                format!("{{ type: \"integer\", minimum: {lo}, maximum: {hi}{limit} }}")
            } else {
                // A 64-bit (or uint32) value is a string on the wire (`"9007199254740993"`), a number
                // only where a JavaScript number holds it exactly: the bounds of the number form are
                // the safe integers (a larger bound written as a number would be rounded), and the
                // range of the string form is the server's to check.
                let safe = (1i128 << 53) - 1;
                let (nlo, nhi) = (lo.max(-safe), hi.min(safe));
                format!(
                    "{{ anyOf: [{{ type: \"integer\", minimum: {nlo}, maximum: {nhi} }}, {{ type: \"string\", pattern: \"{}\" }}]{limit} }}",
                    int_string_pattern(lo, hi)
                )
            }
        }
        Type::Decimal { precision, scale } => {
            // At most `precision - scale` integer digits (leading zeros do not count) and at most
            // `scale` fraction digits: what the server's codec accepts (`parse_decimal`).
            let ints = (*precision as u32).saturating_sub(*scale as u32);
            // The server also takes `.5` and `5.`: the integer or the fraction part may be empty.
            let (frac, frac_only) =
                if *scale == 0 { ("\\\\.?".to_string(), String::new()) } else { (format!("(\\\\.\\\\d{{0,{scale}}})?"), format!("|\\\\.\\\\d{{1,{scale}}}")) };
            let int = if ints == 0 { "0+".to_string() } else { format!("0*\\\\d{{1,{ints}}}") };
            let pattern = format!("^[+-]?({int}{frac}{frac_only})$");
            format!("{{ type: \"string\", pattern: \"{pattern}\"{limit} }}")
        }
        Type::Date => "{ type: \"string\", format: \"date\" }".into(),
        Type::Timestamp => "{ type: \"string\", format: \"date-time\" }".into(),
        Type::Bool => "{ type: \"boolean\" }".into(),
        Type::Float64 => "{ type: \"number\" }".into(),
        Type::Enum(members) => format!("{{ enum: [{}] }}", members.iter().map(|m| q(&m.name)).collect::<Vec<_>>().join(", ")),
        Type::Ref { .. } => "{ type: \"string\" }".into(),
    }
}

/// A regular expression for the decimal strings of the integers `lo..=hi` (no sign for a positive
/// number, no leading zeros): the string form of a 64-bit integer has its bounds, not only digits.
fn int_string_pattern(lo: i128, hi: i128) -> String {
    // The digit strings of at most `max`, written without a leading zero (and `0`).
    fn up_to(max: u128) -> String {
        let d: Vec<u8> = max.to_string().bytes().map(|b| b - b'0').collect();
        let n = d.len();
        let mut alts = vec![];
        if n > 1 {
            alts.push(format!("(?:0|[1-9]\\\\d{{0,{}}})", n - 2));
        }
        for i in 0..n {
            let lower = if i == 0 && n > 1 { 1 } else { 0 };
            if d[i] > lower {
                let prefix: String = d[..i].iter().map(|x| x.to_string()).collect();
                let class = if d[i] - 1 == lower { format!("{lower}") } else { format!("[{lower}-{}]", d[i] - 1) };
                let rest = if n - i - 1 == 0 { String::new() } else { format!("\\\\d{{{}}}", n - i - 1) };
                alts.push(format!("{prefix}{class}{rest}"));
            }
        }
        alts.push(max.to_string());
        format!("(?:{})", alts.join("|"))
    }
    let pos = up_to(hi.max(0) as u128);
    if lo < 0 { format!("^(?:{pos}|-{})$", up_to(lo.unsigned_abs())) } else { format!("^{pos}$") }
}

/// Integers a JavaScript number holds exactly (`spec/sdk-dsl.md` 2: int8..int32, uint8..uint16).
fn small(bits: u8, signed: bool) -> bool {
    if signed { bits <= 32 } else { bits <= 16 }
}

fn new_differs(n: &DNode) -> bool {
    super::dsl::case_difference(n).is_some()
}

/// The file of a module that has its name from the schema and the profile: the names as they are
/// written. Backquoted names that together are no path below the output directory are turned into
/// letters, digits and `_`, as the other languages do with every name.
pub(super) fn file_of(names: &[&str], end: &str) -> String {
    let file = names.join("_") + end;
    let below = std::path::Path::new(&file).components().all(|c| matches!(c, std::path::Component::Normal(_)));
    if below { file } else { names.iter().map(|n| super::snake(n)).collect::<Vec<_>>().join("_") + end }
}

/// The module: (path, content).
pub fn render(m: &Dsl, package: Option<&str>) -> Vec<(String, String)> {
    let file = match (package, &m.profile) {
        (Some(p), _) => format!("{p}.ts"),
        (None, Some(p)) => file_of(&[&m.schema, p], ".ts"),
        (None, None) => file_of(&[&m.schema], ".ts"),
    };
    vec![(file, module(m, None))]
}

/// The import of the runtime.
fn dsl_imports(twins: bool) -> String {
    let mut s = String::from(
        "import {\n  CollPath, Decimal, Instant, Many, NodePath, OrdField, Path, PlainDate, Ref, RequestRefusedError, Searchable, SumField, Unique, V,\n  CHECK, DELETE, FILTER, GET, INSERT, LIST, PUT, TREE, UPDATE, WATCH, enc, encodeFields, keyText, requireServerPath, twinSuffix,\n  type Cmp, type ModelType, type PatchOf, type Twin,\n",
    );
    if twins {
        s.push_str("  twinIdOf,\n");
    }
    s.push_str("} from \"@olivia-db/client/dsl\";\n");
    s
}

/// One module: the whole schema, one profile, or one profile of a unit.
fn module(m: &Dsl, unit: Option<&super::multi::Unit>) -> String {
    let mut w = W { m, out: String::new(), unit };
    w.line("// Generated by `oliviadb codegen --lang ts`: do not edit (spec/sdk-dsl.md).");
    let _ = writeln!(
        w.out,
        "// Typed models and queries of schema `{}` version {}{}.\n// API 1 is deprecated since 0.7.1 (keeps working through 0.7): use your classes as the model (`@olivia-db/client/model`) or `oliviadb codegen --api 2` (`Db2`).",
        super::ts_doc(&m.schema),
        m.version,
        m.profile.as_ref().map(|p| format!(", profile `{}`", super::ts_doc(p))).unwrap_or_else(|| ", the whole schema".into())
    );
    for s in &m.skipped {
        let _ = writeln!(w.out, "// Not generated: {s}.");
    }
    w.line("/* eslint-disable */");
    w.out.push_str(&dsl_imports(m.nodes.iter().any(|n| n.twin)));
    // Kept in 0.7.x so code that imported runtime types from the generated module keeps compiling
    // (OliviaDB/oliviadb#358); marked deprecated and internal so callers move to `@olivia-db/client/dsl`.
    w.line("/**");
    w.line(" * @deprecated since 0.7.1: internal compatibility re-export; import runtime types");
    w.line(" * (`Db`, `Decimal`, `Instant`, `PlainDate`, `Ref`, errors) from `\"@olivia-db/client/dsl\"` instead.");
    w.line(" * @internal");
    w.line(" */");
    w.line("export * from \"@olivia-db/client/dsl\";");
    w.line("");
    if let Some(u) = unit {
        w.shared_imports(u);
    }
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
    w.out.push_str(&index_names(&m.unique_indexes));
    // Indexes.
    w.line("");
    w.line("/** The schema's indexes: one function for each, whose value `lookup` takes. */");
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
        if !ix.unique {
            // The range form: the leading parts but the last, equal; `db.lookupPage` bounds the rest.
            let k = ps.len().saturating_sub(1);
            let _ = writeln!(
                w.out,
                "  {}Range({}): Many<{}> {{\n    return new Many({}, [{}], {}.type);\n  }},",
                id(&ix.name),
                ps[..k].join(", "),
                root.name,
                q(&ix.name),
                parts[..k].join(", "),
                root.name
            );
        }
    }
    w.line("};");
    w.out
}

/// Several profiles (`spec/sdk-dsl.md` 1.1): `shared.ts` and one module per profile.
pub fn render_unit(u: &super::multi::Unit) -> Vec<(String, String)> {
    let shared = shared_sections(u);
    let first = &u.modules[0].2;
    let mut out = format!(
        "// Generated by `oliviadb codegen --lang ts`: do not edit (spec/sdk-dsl.md).\n// The types the profiles of schema `{}` version {} share.\n/* eslint-disable */\n",
        super::ts_doc(&first.schema),
        first.version
    );
    out.push_str(&dsl_imports(u.modules.iter().any(|x| x.2.nodes.iter().any(|n| n.twin))));
    for (_, text) in &shared {
        out.push_str(text);
    }
    let mut files = vec![("shared.ts".to_string(), out)];
    for (_, name, m) in &u.modules {
        files.push((format!("{name}.ts"), module(m, Some(u))));
    }
    files
}

/// The text of each shared model and patch type, by type path.
fn shared_sections(u: &super::multi::Unit) -> Vec<(String, String)> {
    let mut out = vec![];
    for (m, i) in u.shared_models() {
        let mut w = W { m, out: String::new(), unit: Some(u) };
        w.line("");
        w.line(&format!("// ---- {} ----", m.nodes[i].tpath));
        w.model(i);
        out.push((m.nodes[i].tpath.clone(), w.out));
    }
    for (m, i) in u.shared_patches() {
        let mut w = W { m, out: String::new(), unit: Some(u) };
        let n = m.nodes[i].clone();
        w.patch(&n, new_differs(&n));
        out.push((format!("patch {}", n.tpath), w.out));
    }
    out
}

/// What a text exports: (name, whether it is a value).
fn exports(text: &str) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = vec![];
    for l in text.lines() {
        let Some(rest) = l.strip_prefix("export ") else { continue };
        let Some((kind, rest)) = rest.split_once(' ') else { continue };
        let value = matches!(kind, "const" | "function" | "class");
        let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        match out.iter_mut().find(|x| x.0 == name) {
            Some(x) => x.1 |= value,
            None => out.push((name, value)),
        }
    }
    out
}

impl W<'_> {
    /// Import, and export again, the shared types this module takes.
    fn shared_imports(&mut self, u: &super::multi::Unit) {
        let taken: Vec<&str> = self.m.nodes.iter().filter(|n| u.takes_model(n)).map(|n| n.tpath.as_str()).collect();
        let patches: Vec<String> = self.m.nodes.iter().filter(|n| u.takes_patch(n)).map(|n| format!("patch {}", n.tpath)).collect();
        let text: String = shared_sections(u).into_iter().filter(|(t, _)| taken.contains(&t.as_str()) || patches.contains(t)).map(|x| x.1).collect();
        let names: Vec<String> = exports(&text).into_iter().map(|(n, value)| if value { n } else { format!("type {n}") }).collect();
        if names.is_empty() {
            return;
        }
        let names = names.join(", ");
        self.line(&format!("import {{ {names} }} from \"./shared.ts\";"));
        self.line(&format!("export {{ {names} }};"));
    }
}

/// The declared conditions of a node type (`spec/sdk-dsl.md` 3.1): each the type path and the name.
pub(super) fn condition_const(name: &str, tpath: &str, conditions: &[String]) -> String {
    let members: String = conditions.iter().map(|c| format!("  {}: {},\n", id(c), q(&format!("{tpath}:{c}")))).collect();
    format!(
        "/** The conditions the schema declares on `{tpath}`: `require` them, match a refusal with\n *  `declaredCondition(e, {name}Condition)`. */\n\
         export const {name}Condition = {{\n{members}}} as const;\n\
         export type {name}Condition = (typeof {name}Condition)[keyof typeof {name}Condition];\n"
    )
}

/// `IndexName`: a constant for each unique index (`spec/sdk-dsl.md` 3.1); nothing when there is none.
pub(super) fn index_names(indexes: &[String]) -> String {
    if indexes.is_empty() {
        return String::new();
    }
    let members: String = indexes.iter().map(|i| format!("  {}: {},\n", id(i), q(i))).collect();
    format!("\n/** The unique indexes, as `ConflictError.index` names them. */\nexport const IndexName = {{\n{members}}} as const;\n")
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
