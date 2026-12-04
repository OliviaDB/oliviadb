// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Typed models and queries in Python (`spec/sdk-dsl.md`): a package on the Python SDK, whose
//! module `oliviadb.dsl` makes every request. Per node type: the model (a frozen dataclass) with
//! its `key`/`all` steps (aggregate roots), its `Patch` and `New` classes; the path classes,
//! deriving from the grant classes of the operations the profile grants (so that mypy rejects an
//! operation it does not grant); the tables the runtime decodes by. The package is typed
//! (`py.typed`) and checked with `mypy --strict` in the tests.

use super::dsl::{DCase, DField, DNode, DVariant, Dsl};
use super::{pascal, snake};
use crate::ir::Type;
use std::fmt::Write;

/// Keywords of the language: a name does not take them.
const KEYWORDS: &[&str] = &[
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif", "else", "except", "finally", "for",
    "from", "global", "if", "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while", "with", "yield",
];

/// Names of the generated classes' and the runtime's own members: a field or a path step does
/// not take them.
const MEMBERS: &[&str] = &["key", "all", "search", "is_tree", "ordinal", "path", "type", "self", "cls", "MEMBER"];

/// A field's, a step's or a key part's name: snake case, with a trailing `_` when it is a
/// keyword or a member name (`spec/sdk-dsl.md` 2).
fn id(s: &str) -> String {
    let n = snake(s);
    if KEYWORDS.contains(&n.as_str()) || MEMBERS.contains(&n.as_str()) { format!("{n}_") } else { n }
}

fn q(s: &str) -> String {
    format!("{s:?}")
}

/// An enum member's name in Python: upper case (`open` -> `OPEN`).
fn member(s: &str) -> String {
    let n = snake(s).to_ascii_uppercase();
    if n.chars().next().is_some_and(|c| c.is_ascii_digit()) { format!("_{n}") } else { n }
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

    fn case_class(&self, n: &DNode, field: &str, c: &str, suffix: &str) -> String {
        format!("{}{}{suffix}", self.enum_name(n, field), pascal(c))
    }

    fn ty(&self, n: &DNode, f: &DField) -> String {
        if f.masked { "str".into() } else { self.decl_ty(n, &f.name, &f.ty) }
    }

    fn decl_ty(&self, n: &DNode, field: &str, t: &Type) -> String {
        match t {
            Type::String { .. } | Type::Text => "str".into(),
            Type::Bytes(_) => "bytes".into(),
            Type::Int { .. } => "int".into(),
            Type::Decimal { .. } => "Decimal".into(),
            Type::Date => "datetime.date".into(),
            Type::Timestamp => "datetime.datetime".into(),
            Type::Bool => "bool".into(),
            Type::Float64 => "float".into(),
            Type::Enum(_) => self.enum_name(n, field),
            Type::Ref { target, .. } => format!("Ref[{}]", self.ref_target(n, target).unwrap_or_else(|| "Any".into())),
        }
    }

    fn conv(&self, n: &DNode, f: &DField) -> String {
        if f.masked {
            return "_d.c_str".into();
        }
        match &f.ty {
            Type::String { .. } | Type::Text => "_d.c_str".into(),
            Type::Bytes(_) => "_d.c_bytes".into(),
            Type::Int { .. } => "_d.c_int".into(),
            Type::Decimal { .. } => "_d.c_dec".into(),
            Type::Date => "_d.c_date".into(),
            Type::Timestamp => "_d.c_ts".into(),
            Type::Bool => "_d.c_bool".into(),
            Type::Float64 => "_d.c_float".into(),
            Type::Enum(_) => format!("_d.c_enum({})", self.enum_name(n, &f.name)),
            Type::Ref { .. } => "_d.c_ref".into(),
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

    fn key_fields(n: &DNode) -> Vec<DField> {
        n.key.iter().map(|(k, t)| DField { number: 0, name: k.clone(), ty: t.clone(), masked: false, required: true }).collect()
    }

    fn enums(&mut self, n: &DNode) {
        let mut seen = vec![];
        let disc: Vec<&str> = n.variants.iter().chain(&n.new_variants).map(|v| v.field.as_str()).collect();
        let keys = Self::key_fields(n);
        for f in keys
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
            self.line("");
            self.line(&format!("class {}(enum.Enum):", self.enum_name(n, &f.name)));
            self.line(&format!("    \"\"\"``{}.{}``.\"\"\"", n.tpath, f.name));
            self.line("");
            for m in members {
                self.line(&format!("    {} = {}", member(&m.name), q(&m.name)));
            }
        }
    }

    /// A discriminator's case classes and their union (`suffix` "" for reads, "New" for writes).
    fn variant(&mut self, n: &DNode, v: &DVariant, suffix: &str) {
        let mut names = vec![];
        for c in &v.cases {
            let cls = self.case_class(n, &v.field, &c.member, suffix);
            self.line("");
            self.line("");
            self.line("@dataclass(frozen=True, kw_only=True)");
            self.line(&format!("class {cls}:"));
            self.line(&format!("    \"\"\"``{}.{}`` = ``{}`` and the fields of its case.\"\"\"", n.tpath, v.field, c.member));
            self.line("");
            self.line(&format!("    MEMBER: ClassVar[str] = {}", q(&c.member)));
            for f in &c.fields {
                if f.required {
                    self.line(&format!("    {}: {}", id(&f.name), self.ty(n, f)));
                } else {
                    self.line(&format!("    {}: {} | None = None", id(&f.name), self.ty(n, f)));
                }
            }
            names.push(cls);
        }
        self.line("");
        self.line("");
        self.line(&format!("{}{suffix}: TypeAlias = {}", self.enum_name(n, &v.field), names.join(" | ")));
    }

    /// A table of fields: `{"prop": _d.F("name", conv, required[, cases])}`.
    fn table(&self, n: &DNode, fields: &[DField], variants: &[DVariant], suffix: &str) -> String {
        let mut parts = vec![];
        for f in fields {
            match variants.iter().find(|v| v.field == f.name).filter(|_| !f.masked) {
                Some(v) => {
                    let cases: Vec<String> = v
                        .cases
                        .iter()
                        .map(|c| format!("{}: ({}, {})", q(&c.member), self.case_class(n, &v.field, &c.member, suffix), self.table(n, &c.fields, &[], suffix)))
                        .collect();
                    // The discriminator's member, read as text: its case's class is the value.
                    parts.push(format!("{}: _d.F({}, _d.c_str, {}, {{{}}})", q(&id(&f.name)), q(&f.name), py_bool(f.required), cases.join(", ")));
                }
                None => parts.push(format!("{}: _d.F({}, {}, {})", q(&id(&f.name)), q(&f.name), self.conv(n, f), py_bool(f.required))),
            }
        }
        format!("{{{}}}", parts.join(", "))
    }

    fn model(&mut self, i: usize) {
        let n = self.m.nodes[i].clone();
        let name = n.name.clone();
        self.line("");
        self.line(&format!("# ---- {} ----", n.tpath));
        self.enums(&n);
        for v in &n.variants {
            self.variant(&n, v, "");
        }
        if new_differs(&n) {
            for v in &n.new_variants {
                self.variant(&n, v, "New");
            }
        }
        let disc: Vec<String> = n.variants.iter().map(|v| v.field.clone()).collect();
        self.line("");
        self.line("");
        self.line("@dataclass(frozen=True, kw_only=True)");
        self.line(&format!("class {name}:"));
        self.line(&format!("    \"\"\"A ``{}`` node{}.\"\"\"", n.tpath, if self.m.profile.is_some() { " as the profile shows it" } else { "" }));
        self.line("");
        for (k, t) in &n.key {
            self.line(&format!("    {}: {}", id(k), self.decl_ty(&n, k, t)));
        }
        for f in n.fields.iter().filter(|f| f.required) {
            let t = if disc.contains(&f.name) { self.enum_name(&n, &f.name) } else { self.ty(&n, f) };
            self.line(&format!("    {}: {t}", id(&f.name)));
        }
        for f in n.fields.iter().filter(|f| !f.required) {
            let t = if disc.contains(&f.name) { self.enum_name(&n, &f.name) } else { self.ty(&n, f) };
            self.line(&format!("    {}: {t} | None = None", id(&f.name)));
        }
        if n.twin {
            self.line("    #: The twin's ordinal (``~`` in paths).");
            self.line("    ordinal: str | None = None");
        }
        for c in &n.tree_children {
            let cn = &self.m.nodes[*c];
            self.line(&format!("    {}: list[{}] = field(default_factory=list)", id(&snake(&self.m.plural_of(cn))), cn.name));
        }
        if !n.tree_children.is_empty() {
            self.line("    #: Filled by a tree read: the child listings above are complete only then.");
            self.line("    is_tree: bool = False");
        }
        if n.parent.is_none() {
            let (params, level) = self.level_params(&n);
            self.line("");
            self.line("    @staticmethod");
            self.line(&format!("    def key({params}) -> {name}Path:"));
            self.line(&format!("        \"\"\"The ``{name}`` node with this key.\"\"\""));
            self.line(&format!("        return {name}Path(_d.Path.root({}).level({level}), _T_{name})", q(&n.tpath)));
            self.line("");
            self.line("    @staticmethod");
            self.line(&format!("    def all() -> {name}Coll:"));
            self.line(&format!("        \"\"\"Every ``{name}`` (listings, inserts).\"\"\""));
            self.line(&format!("        return {name}Coll(_d.Path.root({}), _T_{name})", q(&n.tpath)));
            self.line("");
            self.line("    @staticmethod");
            self.line(&format!("    def any() -> {name}Path:"));
            self.line(&format!("        \"\"\"Every ``{name}`` node's path (``*`` for its key): what a watch names.\"\"\""));
            self.line(&format!("        return {name}Path(_d.Path.root({}).level(\"*\"), _T_{name})", q(&n.tpath)));
            if let Some(s) = self.m.searches.iter().find(|s| s.root == i) {
                let hits: Vec<String> = s
                    .hits
                    .iter()
                    .map(|h| {
                        let hn = &self.m.nodes[*h];
                        format!("{}: _T_{}", q(hn.tpath.rsplit('/').next().unwrap()), hn.name)
                    })
                    .collect();
                self.line("");
                self.line("    @staticmethod");
                self.line(&format!("    def search() -> _d.Searchable[{name}Hit]:"));
                self.line(&format!("        \"\"\"Search the ``{}`` aggregate: ``db.search({name}.search(), text)``.\"\"\"", s.aggregate));
                self.line(&format!("        return _d.Searchable({}, {{{}}})", q(&s.aggregate), hits.join(", ")));
            }
        }
        self.patch_and_new(&n);
    }

    fn patch_and_new(&mut self, n: &DNode) {
        let suffix = if new_differs(n) { "New" } else { "" };
        let disc: Vec<String> = n.new_variants.iter().map(|v| v.field.clone()).collect();
        let ty = |w: &W, f: &DField| if disc.contains(&f.name) { format!("{}{suffix}", w.enum_name(n, &f.name)) } else { w.decl_ty(n, &f.name, &f.ty) };
        if let Some(fields) = &n.update {
            let mut ps = vec![];
            let mut set = vec![];
            let mut add = vec![];
            for f in fields {
                let t = ty(self, f);
                ps.push(format!("{}: {t} | None = None", id(&f.name)));
                set.push(format!("{}: {}", q(&id(&f.name)), id(&f.name)));
                if matches!(f.ty, Type::Int { .. } | Type::Decimal { .. } | Type::Float64) {
                    ps.push(format!("add_{}: {t} | None = None", snake(&f.name)));
                    add.push(format!("{}: add_{}", q(&id(&f.name)), snake(&f.name)));
                }
            }
            self.line("");
            self.line("    class Patch(_d.Patch):");
            self.line(&format!("        \"\"\"What an update of a ``{}`` changes: fields set, numbers added (``add_``).\"\"\"", n.tpath));
            self.line("");
            if ps.is_empty() {
                self.line("        def __init__(self) -> None:");
            } else {
                self.line(&format!("        def __init__(self, *, {}) -> None:", ps.join(", ")));
            }
            self.line(&format!("            super().__init__({{{}}}, {{{}}})", set.join(", "), add.join(", ")));
        }
        self.line("");
        self.line("    @dataclass(frozen=True, kw_only=True)");
        self.line("    class New:");
        self.line(&format!("        \"\"\"A new ``{}`` node: its key and its fields.\"\"\"", n.tpath));
        self.line("");
        let mut any = false;
        for (k, t) in &n.key {
            self.line(&format!("        {}: {}", id(k), self.decl_ty(n, k, t)));
            any = true;
        }
        for f in &n.new_fields {
            self.line(&format!("        {}: {}", id(&f.name), ty(self, f)));
            any = true;
        }
        if !any {
            self.line("        pass");
        }
    }

    fn table_of(&mut self, i: usize) {
        let n = self.m.nodes[i].clone();
        let name = &n.name;
        let suffix = if new_differs(&n) { "New" } else { "" };
        let children: Vec<String> = n
            .tree_children
            .iter()
            .map(|c| {
                let cn = &self.m.nodes[*c];
                format!("{}: ({}, lambda: _T_{})", q(&id(&snake(&self.m.plural_of(cn)))), q(cn.tpath.rsplit('/').next().unwrap()), cn.name)
            })
            .collect();
        let writable: Vec<String> = n.fields.iter().filter(|f| !f.masked).map(|f| format!("{}, ", q(&id(&f.name)))).collect();
        self.line(&format!("_T_{name}: _d.ModelType[{name}] = _d.ModelType("));
        self.line(&format!("    tpath={},", q(&n.tpath)));
        self.line(&format!("    layout={},", q(&n.layout)));
        let numbered: Vec<String> = n.numbered().iter().map(|(no, f, t)| format!("({no}, {}, {}), ", q(f), q(t))).collect();
        self.line(&format!("    numbered=({}),", numbered.concat().trim_end()));
        self.line(&format!("    cls={name},"));
        self.line(&format!("    key={},", self.table(&n, &Self::key_fields(&n), &[], "")));
        self.line(&format!("    twin={},", py_bool(n.twin)));
        self.line(&format!("    fields={},", self.table(&n, &n.fields, &n.variants, "")));
        self.line(&format!("    children={{{}}},", children.join(", ")));
        self.line(&format!("    decl={},", self.table(&n, &n.new_fields, &n.new_variants, suffix)));
        self.line(&format!("    writable=({}),", writable.concat().trim_end()));
        self.line(")");
    }

    fn paths(&mut self, i: usize) {
        let n = self.m.nodes[i].clone();
        let name = &n.name;
        let mut bases = vec![];
        if n.tree {
            bases.push(format!("_d.Treeable[{name}]"));
        } else if n.get {
            bases.push(format!("_d.Gettable[{name}]"));
        }
        if n.update.is_some() {
            bases.push(format!("_d.Updatable[{name}, {name}.Patch]"));
        }
        if n.delete {
            bases.push(format!("_d.Deletable[{name}]"));
        }
        if bases.is_empty() {
            bases.push(format!("_d.NodePath[{name}]"));
        }
        let watch = n.watch.clone().map(|ws| {
            let types: Vec<String> =
                ws.iter().map(|x| format!("{}: _T_{}", q(self.m.nodes[*x].tpath.rsplit('/').next().unwrap()), self.m.nodes[*x].name)).collect();
            format!("\n    def watch_types(self) -> dict[str, _d.ModelType[Any]]:\n        return {{{}}}\n", types.join(", "))
        });
        if watch.is_some() {
            bases.push(format!("_d.Watchable[{name}Change]"));
        }
        self.line("");
        self.line("");
        self.line(&format!("class {name}Path({}):", bases.join(", ")));
        self.line(&format!("    \"\"\"The path of one ``{}`` node.\"\"\"", n.tpath));
        if let Some(wt) = &watch {
            self.out.push_str(wt);
        }
        for c in n.children.clone() {
            let cn = self.m.nodes[c].clone();
            let ty = cn.tpath.rsplit('/').next().unwrap().to_string();
            let (params, level) = self.level_params(&cn);
            let params = if params.is_empty() { "self".to_string() } else { format!("self, {params}") };
            self.line("");
            self.line(&format!("    def {}({params}) -> {}Path:", id(&ty), cn.name));
            self.line(&format!("        return {}Path(self.path.child({}).level({level}), _T_{})", cn.name, q(&ty), cn.name));
            self.line("");
            self.line(&format!("    def {}(self) -> {}Coll:", id(&snake(&self.m.plural_of(&cn))), cn.name));
            self.line(&format!("        return {}Coll(self.path.child({}), _T_{})", cn.name, q(&ty), cn.name));
        }
        let mut cb = vec![];
        if n.list {
            cb.push(format!("_d.Listable[{name}, {name}.New]"));
        }
        if n.insert {
            cb.push(format!("_d.Insertable[{name}, {name}.New]"));
        }
        if cb.is_empty() {
            cb.push(format!("_d.CollPath[{name}, {name}.New]"));
        }
        if watch.is_some() {
            cb.push(format!("_d.Watchable[{name}Change]"));
        }
        self.line("");
        self.line("");
        self.line(&format!("class {name}Coll({}):", cb.join(", ")));
        self.line(&format!("    \"\"\"The ``{}`` nodes under one parent{}.\"\"\"", n.tpath, if n.parent.is_none() { " (the aggregate's roots)" } else { "" }));
        if let Some(wt) = &watch {
            self.out.push_str(wt);
        }
    }

    /// A node step's parameters and the expression of its level text.
    fn level_params(&self, n: &DNode) -> (String, String) {
        let mut ps = vec![];
        let mut parts = vec![];
        for (k, t) in &n.key {
            ps.push(format!("{}: {}", id(k), self.decl_ty(n, k, t)));
            parts.push(format!("_d.enc(_d.key_text({}))", id(k)));
        }
        let mut level = if parts.is_empty() { "\"\"".to_string() } else { format!("\",\".join([{}])", parts.join(", ")) };
        if n.twin {
            ps.push("twin: Twin".into());
            level = format!("{level} + twin.suffix()");
        }
        (ps.join(", "), level)
    }
}

fn py_bool(b: bool) -> &'static str {
    if b { "True" } else { "False" }
}

fn new_differs(n: &DNode) -> bool {
    n.new_variants.iter().any(|nv| !n.variants.iter().any(|v| v.field == nv.field && same_cases(&v.cases, &nv.cases)))
}

fn same_cases(a: &[DCase], b: &[DCase]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.member == y.member
                && x.fields.len() == y.fields.len()
                && x.fields.iter().zip(&y.fields).all(|(p, q)| p.name == q.name && p.required == q.required && p.masked == q.masked)
        })
}

/// The package: (path, content) per file.
pub fn render(m: &Dsl) -> Vec<(String, String)> {
    let pkg = match &m.profile {
        Some(p) => format!("{}_{}", snake(&m.schema), snake(p)),
        None => snake(&m.schema),
    };
    let mut w = W { m, out: String::new() };
    let _ = writeln!(
        w.out,
        "\"\"\"Typed models and queries of schema ``{}`` version {}{} (spec/sdk-dsl.md).\n\nGenerated by ``oliviadb codegen --lang python``: do not edit.",
        m.schema,
        m.version,
        m.profile.as_ref().map(|p| format!(", profile ``{p}``")).unwrap_or_else(|| ", the whole schema".into())
    );
    for s in &m.skipped {
        let _ = writeln!(w.out, "Not generated: {s}.");
    }
    w.line("\"\"\"");
    w.line("");
    w.line("# ruff: noqa");
    w.line("from __future__ import annotations");
    w.line("");
    w.line("import datetime");
    w.line("import enum");
    w.line("from dataclasses import dataclass, field");
    w.line("from decimal import Decimal");
    w.line("from typing import Any, ClassVar, TypeAlias");
    w.line("");
    w.line("from oliviadb import dsl as _d");
    // Re-exported (`X as X`): the runtime's names a program uses with the generated ones, but
    // for a name a type of the schema takes (`Txn`: import it from `oliviadb.dsl`).
    w.line("from oliviadb.dsl import (");
    let taken = |x: &str| x == "Index" || m.nodes.iter().any(|n| n.name == x || format!("{}Path", n.name) == x || format!("{}Coll", n.name) == x);
    for n in ["Db", "DecodeError", "LookupHit", "Node", "Page", "Path", "Ref", "SchemaMismatchError", "Scored", "Twin", "Txn", "Written"] {
        if taken(n) {
            continue;
        }
        w.line(&format!("    {n} as {n},"));
    }
    w.line(")");
    w.line("");
    w.line("#: The schema's name and version the code was generated from.");
    let _ = writeln!(w.out, "SCHEMA = ({}, {})", q(&m.schema), m.version);
    for i in 0..m.nodes.len() {
        w.model(i);
    }
    for s in &m.searches {
        let root = &m.nodes[s.root];
        let hits: Vec<String> = s.hits.iter().map(|h| m.nodes[*h].name.clone()).collect();
        w.line("");
        w.line("");
        w.line(&format!("#: A search result of ``{}``: a node of one of its types.", s.aggregate));
        w.line(&format!("{}Hit: TypeAlias = {}", root.name, hits.join(" | ")));
    }
    for n in &m.nodes {
        if let Some(ws) = &n.watch {
            let names: Vec<String> = ws.iter().map(|x| m.nodes[*x].name.clone()).collect();
            w.line("");
            w.line("");
            w.line(&format!("#: A change under a watched ``{}`` path: a node of one of these types.", n.tpath));
            w.line(&format!("{}Change: TypeAlias = {}", n.name, names.join(" | ")));
        }
    }
    w.line("");
    w.line("");
    w.line("# ---- the tables the runtime decodes and writes by ----");
    for i in 0..m.nodes.len() {
        w.table_of(i);
    }
    w.line("");
    w.line("# ---- paths ----");
    for i in 0..m.nodes.len() {
        w.paths(i);
    }
    w.line("");
    w.line("");
    w.line("class Index:");
    w.line("    \"\"\"The schema's indexes: ``db.lookup(Index.name(parts))``.\"\"\"");
    if m.indexes.is_empty() {
        w.line("");
        w.line("    pass");
    }
    for ix in &m.indexes {
        let root = &m.nodes[ix.root];
        let mut ps = vec![];
        let mut parts = vec![];
        for (k, t) in &ix.parts {
            let ty = match t {
                Type::Ref { .. } => "str".to_string(),
                t => w.decl_ty(root, k, t),
            };
            ps.push(format!("{}: {ty}", id(k)));
            parts.push(id(k));
        }
        let kind = if ix.unique { "Unique" } else { "Many" };
        w.line("");
        w.line("    @staticmethod");
        w.line(&format!("    def {}({}) -> _d.{kind}[{}]:", id(&ix.name), ps.join(", "), root.name));
        w.line(&format!("        return _d.{kind}({}, [{}], _T_{})", q(&ix.name), parts.join(", "), root.name));
    }
    vec![(format!("{pkg}/__init__.py"), w.out), (format!("{pkg}/py.typed"), String::new())]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_as_the_spec_forms_them() {
        // spec/sdk-dsl.md 2: a field keeps its name in the language's case (`tax_id`); a word of
        // the language or of the runtime gets a trailing `_`.
        assert_eq!(id("tax_id"), "tax_id");
        assert_eq!(id("taxId"), "tax_id");
        assert_eq!(id("class"), "class_");
        assert_eq!(id("key"), "key_");
        assert_eq!(member("open"), "OPEN");
    }
}
