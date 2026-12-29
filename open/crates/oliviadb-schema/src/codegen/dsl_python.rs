// SPDX-License-Identifier: Apache-2.0
//! Typed models and queries in Python (`spec/sdk-dsl.md`): a package on the Python SDK, whose
//! module `oliviadb.dsl` makes every request. Per node type: the model (a frozen dataclass) with
//! its `key`/`all` steps (aggregate roots), its `Patch` and `New` classes; the path classes,
//! deriving from the grant classes of the operations the profile grants (so that mypy rejects an
//! operation it does not grant); the tables the runtime decodes by. The package is typed
//! (`py.typed`) and checked with `mypy --strict` in the tests.

use super::dsl::{DField, DNode, DVariant, Dsl};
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
const MEMBERS: &[&str] = &["key", "all", "search", "is_tree", "ordinal", "path", "node", "type", "self", "cls", "MEMBER"];

/// Names the generated class bodies read from the module or from Python: a field of that name would
/// take its place in them (`str: str`, `field(default_factory=list)`), so it gets the trailing `_`
/// (OliviaDB/oliviadb#922).
const SHADOWS: &[&str] = &["str", "int", "float", "bool", "bytes", "list", "field", "datetime", "staticmethod", "classmethod", "property", "of", "any"];

/// A field's, a step's or a key part's name: snake case, with a trailing `_` when it is a
/// keyword or a member name (`spec/sdk-dsl.md` 2).
pub(super) fn id(s: &str) -> String {
    let n = snake(s);
    if KEYWORDS.contains(&n.as_str()) || MEMBERS.contains(&n.as_str()) || SHADOWS.contains(&n.as_str()) { format!("{n}_") } else { n }
}

fn q(s: &str) -> String {
    super::python_lit(s)
}

/// An enum member's name in Python: upper case (`open` -> `OPEN`).
fn member(s: &str) -> String {
    let n = snake(s).to_ascii_uppercase();
    if n.chars().next().is_some_and(|c| c.is_ascii_digit()) { format!("_{n}") } else { n }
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

    fn case_class(&self, n: &DNode, field: &str, c: &str, suffix: &str) -> String {
        format!("{}{}{suffix}", self.enum_name(n, field), pascal(c))
    }

    fn ty(&self, n: &DNode, f: &DField) -> String {
        if f.masked { "str".into() } else { self.decl_ty(n, &f.name, &f.ty) }
    }

    /// The type of a new node's field with its schema limits as `typing.Annotated` metadata
    /// (`oliviadb.constraints`): what pydantic, `annotated-types` readers and the clients' own check
    /// of a write read (OliviaDB/oliviadb#120).
    fn new_ty(&self, n: &DNode, field: &str, t: &Type) -> String {
        let base = self.decl_ty(n, field, t);
        let meta: Vec<String> = match t {
            Type::String { len, .. } => vec![format!("_c.MaxLen({len})")],
            Type::Bytes(len) => vec![format!("_c.MinLen({len})"), format!("_c.MaxLen({len})")],
            Type::Decimal { precision, scale } => vec![format!("_c.Digits({precision}, {scale})")],
            Type::Int { bits, signed } => {
                let (lo, hi) = if *signed { (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1) } else { (0, (1i128 << bits) - 1) };
                vec![format!("_c.Ge({lo})"), format!("_c.Le({hi})")]
            }
            _ => vec![],
        };
        if meta.is_empty() { base } else { format!("Annotated[{base}, {}]", meta.join(", ")) }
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

    /// The model a reference names when it has a typed key (`<Type>Key`): a type with no parent
    /// and no twins (OliviaDB/oliviadb#344).
    fn ref_keyed(&self, n: &DNode, target: &str) -> Option<String> {
        // In a unit of several profiles a model names no path class: those belong to the modules.
        if self.unit.is_some() {
            return None;
        }
        let name = self.ref_target(n, target)?;
        let t = self.m.nodes.iter().find(|x| x.name == name)?;
        (t.parent.is_none() && !t.twin && !t.key.is_empty()).then_some(name)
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
            Type::Ref { target, .. } => match self.ref_keyed(n, target) {
                Some(t) => format!("_d.c_ref_keyed(lambda r: {t}.of(r))"),
                None => "_d.c_ref".into(),
            },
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
        n.key.iter().map(|(k, t)| DField { number: 0, name: k.clone(), ty: t.clone(), masked: false, required: true, optional: false }).collect()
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
            self.line(&format!("    \"\"\"``{}.{}``.\"\"\"", n.tpath, super::python_doc(&f.name)));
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
            self.line(&format!(
                "    \"\"\"``{}.{}`` = ``{}`` and the fields of its case.\"\"\"",
                n.tpath,
                super::python_doc(&v.field),
                super::python_doc(&c.member)
            ));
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
                None => {
                    let limit = if f.masked { None } else { super::dsl::limit_text(&f.ty) };
                    let limit = limit.map(|l| format!(", limit={}", q(&l))).unwrap_or_default();
                    let optional = if f.optional { ", optional=True" } else { "" };
                    parts.push(format!("{}: _d.F({}, {}, {}{optional}{limit})", q(&id(&f.name)), q(&f.name), self.conv(n, f), py_bool(f.required)))
                }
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
        if self.unit.is_none() && n.parent.is_none() && !n.twin && !n.key.is_empty() {
            self.line(&format!("    #: The class of the typed key (``{name}Key``): ``ref.key()`` of a ``Ref[{name}]`` is one."));
            self.line(&format!("    Key: ClassVar[type[{name}Path]]"));
        }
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
        self.line("    #: The node's path as the server named it (None for a model a program built); see ``node()``.");
        self.line("    path: str | None = None");
        // The path the server named when this node was read, kept by ``dataclasses.replace`` and left out of
        // ``repr``, ``==`` and ``asdict`` (an ``InitVar`` with a default): ``node()`` compares ``path`` with it
        // (OliviaDB/oliviadb#557).
        self.line("    _origin: InitVar[str | None] = None");
        for c in &n.tree_children {
            let cn = &self.m.nodes[*c];
            self.line(&format!("    {}: list[{}] = field(default_factory=list)", id(&snake(&self.m.plural_of(cn))), cn.name));
        }
        if !n.tree_children.is_empty() {
            self.line("    #: Filled by a tree read: the child listings above are complete only then.");
            self.line("    is_tree: bool = False");
        }
        self.line("");
        self.line("    def __post_init__(self, _origin: str | None) -> None:");
        self.line("        object.__setattr__(self, \"_origin\", _origin)");
        self.line("");
        if n.twin {
            // A field may have the name.
            let twin_id = if n.fields.iter().any(|f| id(&f.name) == "twin_id") { "twin_id_" } else { "twin_id" };
            self.line(&format!("    def {twin_id}(self) -> Twin | None:"));
            self.line("        \"\"\"The stable identity of this node among its parent's children of the type: what the path step and ``position`` take. It stays the same whatever is inserted or deleted beside it.\"\"\"");
            self.line("        return None if self.ordinal is None else Twin(ord=self.ordinal)");
            self.line("");
        }
        if self.unit.is_none() {
            self.node_of(&n, i);
            self.ref_ctors(&n);
        }
        // A shared class has the conditions of every profile that lists or reads it.
        let shared = self.unit.is_some_and(|u| u.takes_model(&n));
        if (n.get || n.list || shared) && n.fields.iter().any(|f| !f.masked) {
            self.line("");
            self.line("    class Where(TypedDict, total=False):");
            self.line(&format!(
                "        \"\"\"Conditions on a ``{}`` node (a transaction's ``check``, a listing's ``where``): a field's value, or a ``Cmp``.\"\"\"",
                n.tpath
            ));
            self.line("");
            for f in n.fields.iter().filter(|f| !f.masked && !disc.contains(&f.name)) {
                let t = self.ty(&n, f);
                // `None`: an optional field with no value; `_d.PRESENT`: one with a value.
                let null = if f.optional { " | _d.Present | None" } else { "" };
                self.line(&format!("        {}: {t} | _d.Cmp[{t}]{null}", id(&f.name)));
            }
            if n.fields.iter().all(|f| f.masked || disc.contains(&f.name)) {
                self.line("        pass");
            }
        }
        if n.list || shared {
            let fs: Vec<&DField> = n.fields.iter().filter(|f| f.orderable() && !disc.contains(&f.name)).collect();
            if !fs.is_empty() {
                self.line("");
                self.line("    class Fields:");
                let coll = match n.parent {
                    None => format!("{name}.all()"),
                    Some(p) => format!("{}_path.{}()", snake(&self.m.nodes[p].name), id(&snake(&self.m.plural_of(&n)))),
                };
                self.line(&format!(
                    "        \"\"\"The fields of a ``{}`` node that a listing's ``min`` and ``max`` take, and ``sum`` for numbers (``db.max({coll}, {name}.Fields.{})``).\"\"\"",
                    n.tpath,
                    id(&fs[0].name)
                ));
                self.line("");
                for f in fs {
                    let t = self.ty(&n, f);
                    let conv = self.conv(&n, f);
                    let cls = if matches!(f.ty, Type::Int { .. } | Type::Decimal { .. }) { "SumField" } else { "Field" };
                    self.line(&format!("        {}: _d.{cls}[\"{name}\", {t}] = _d.{cls}({}, {conv})", id(&f.name), q(&f.name)));
                }
            }
        }
        if self.unit.is_none() {
            self.roots(&n, i);
        }
        self.patch_and_new(&n);
    }

    /// `node()`: a method of the model, or a static of the path class.
    fn node_of(&mut self, n: &DNode, i: usize) {
        let name = n.name.clone();
        let me = if self.unit.is_some() { "model" } else { "self" };
        if self.unit.is_none() {
            self.line(&format!("    def node(self) -> {name}Path:"));
        } else {
            self.line("    @staticmethod");
            self.line(&format!("    def node(model: {name}) -> {name}Path:"));
        }
        self.line("        \"\"\"The typed path of this node, as the server named it: what ``update``, ``delete`` and ``get`` take.\"\"\"");
        self.line(&format!("        if {me}.path is None:"));
        self.line(&format!("            raise ValueError(\"{name} was not read from the server: it has no path\")"));
        // The path is the one the server gave when it read the node, at every level (OliviaDB/oliviadb#557);
        // a model built or copied with another path is refused, also for an ordered type, which has no key.
        // The handle that names the node without a model: the key of the root and the parent's children.
        let mut chain = vec![];
        let mut at = Some(i);
        while let Some(j) = at {
            let x = &self.m.nodes[j];
            let step = if x.parent.is_none() { format!("{}.key(..)", x.name) } else { format!("{}(..)", id(x.tpath.rsplit('/').next().unwrap_or(&x.tpath))) };
            chain.push(step);
            at = x.parent;
        }
        chain.reverse();
        self.line(&format!("        _d.require_server_path({me}.path, {}, getattr({me}, \"_origin\"), {})", q(&name), q(&chain.join("."))));
        self.line(&format!("        p = _d.Path.from_text({me}.path)"));
        let keys: Vec<String> = Self::key_fields(n).iter().map(|k| format!("{me}.{}", id(&k.name))).collect();
        if !keys.is_empty() {
            // A path of the same type with another key would send a write to another node (OliviaDB/oliviadb#343).
            self.line(&format!("        want = _d.Path.root(\"_\").key({}).text.split(\"/\", 1)[1]", keys.join(", ")));
            self.line("        last = p.text.rsplit(\"/\", 1)[-1]");
            self.line("        if last != want and not last.startswith(want + \"~\"):");
            self.line(&format!(
                "            raise _d.RequestRefusedError(f\"{{p.text}}: not the path of the {name} the model holds (its key is {{want}}); read the node again instead of building the model\")"
            ));
        }
        self.line(&format!("        return {name}Path(p, _T_{name})"));
    }

    /// The constructors of a root type (`key`, `of`, `all`, `any`, `search`), likewise.
    fn roots(&mut self, n: &DNode, i: usize) {
        if n.parent.is_some() {
            return;
        }
        let name = n.name.clone();
        let (params, level) = self.level_params(n);
        self.line("");
        self.line("    @staticmethod");
        self.line(&format!("    def key({params}) -> {name}Path:"));
        self.line(&format!("        \"\"\"The ``{name}`` node with this key.\"\"\""));
        self.line(&format!("        return {name}Path(_d.Path.root({}).level({level}), _T_{name})", q(&n.tpath)));
        self.line("");
        self.line("    @staticmethod");
        self.line(&format!("    def of(ref: _d.Ref[{name}]) -> {name}Path:"));
        self.line(&format!(
            "        \"\"\"The ``{name}`` node a reference names: ``{name}.of({}_ref)``, for ``get``; ``include`` reads it with a listing.\"\"\"",
            snake(&name)
        ));
        self.line(&format!("        return {name}Path(_d.Path.root({}).level(ref.text), _T_{name})", q(&n.tpath)));
        self.line("");
        self.line("    @staticmethod");
        self.line(&format!("    def all() -> {name}Coll:"));
        self.line(&format!("        \"\"\"Every ``{name}`` (listings, inserts).\"\"\""));
        self.line(&format!("        return {name}Coll(_d.Path.root({}), _T_{name})", q(&n.tpath)));
        self.line("");
        self.line("    @staticmethod");
        self.line(&format!("    def any() -> {name}Pattern:"));
        self.line(&format!(
            "        \"\"\"Every ``{name}`` node (``*`` for its key): a pattern, which only a watch takes (not a ``get``, an ``update`` or a ``delete``).\"\"\""
        ));
        self.line(&format!("        return {name}Pattern(_d.Path.root({}).level(\"*\"))", q(&n.tpath)));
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
            self.line(&format!("        \"\"\"Search the ``{}`` aggregate: ``db.search({name}.search(), \"text\")``.\"\"\"", s.aggregate));
            self.line(&format!("        return _d.Searchable({}, {{{}}})", q(&s.aggregate), hits.join(", ")));
        }
    }

    /// Import the shared models this module takes, with their enums and variant classes.
    fn shared_imports(&mut self, u: &super::multi::Unit) {
        let taken: Vec<&str> = self.m.nodes.iter().filter(|n| u.takes_model(n)).map(|n| n.tpath.as_str()).collect();
        let text: String = shared_sections(u).into_iter().filter(|(t, _)| taken.contains(&t.as_str())).map(|x| x.1).collect();
        // A variant's union is an alias, not a class.
        let aliases = text.lines().filter_map(|l| l.split_once(": TypeAlias = ").map(|x| x.0.to_string())).filter(|a| !a.starts_with([' ', '#']));
        let names: Vec<String> = classes(&text).into_iter().chain(aliases).map(|n| format!("{n} as {n}")).collect();
        if !names.is_empty() {
            self.line(&format!("from .shared import {}", names.join(", ")));
        }
    }

    /// The patch class, indented as a member of the model.
    fn patch(&mut self, n: &DNode, class: &str) {
        let suffix = if new_differs(n) { "New" } else { "" };
        let disc: Vec<String> = n.new_variants.iter().map(|v| v.field.clone()).collect();
        let ty = |w: &W, f: &DField| if disc.contains(&f.name) { format!("{}{suffix}", w.enum_name(n, &f.name)) } else { w.decl_ty(n, &f.name, &f.ty) };
        let Some(fields) = &n.update else { return };
        let mut ps = vec![];
        let mut set = vec![];
        let mut add = vec![];
        let mut clear: Vec<String> = vec![];
        for f in fields {
            let t = ty(self, f);
            if f.optional {
                // None clears the field; UNSET (the default) leaves it alone.
                ps.push(format!("{}: {t} | None = _d.UNSET", id(&f.name)));
                clear.push(q(&id(&f.name)));
            } else {
                ps.push(format!("{}: {t} = _d.UNSET", id(&f.name)));
            }
            set.push(format!("{}: {}", q(&id(&f.name)), id(&f.name)));
            if matches!(f.ty, Type::Int { .. } | Type::Decimal { .. } | Type::Float64) {
                let mut param = format!("add_{}", snake(&f.name));
                // A field the patch sets may have the name (OliviaDB/oliviadb#922).
                while fields.iter().any(|g| id(&g.name) == param) {
                    param.push('_');
                }
                ps.push(format!("{param}: {t} = _d.UNSET"));
                add.push(format!("{}: {param}", q(&id(&f.name))));
            }
        }
        self.line("");
        self.line(&format!("    class {class}(_d.Patch):"));
        self.line(&format!("        \"\"\"What an update of a ``{}`` changes: fields set, numbers added (``add_``).\"\"\"", n.tpath));
        self.line("");
        if ps.is_empty() {
            self.line("        def __init__(self) -> None:");
        } else {
            self.line(&format!("        def __init__(self, *, {}) -> None:", ps.join(", ")));
        }
        let clearable = if clear.is_empty() { String::new() } else { format!(", frozenset({{{}}})", clear.join(", ")) };
        self.line(&format!("            super().__init__({{{}}}, {{{}}}{clearable})", set.join(", "), add.join(", ")));
    }

    /// What a module of a unit declares for a type beside its model: `XPatch`, `XCondition`.
    fn module_types(&mut self, n: &DNode) {
        let name = &n.name;
        if n.update.is_some() {
            if self.unit.is_some_and(|u| u.takes_model(n) && !u.takes_patch(n)) {
                let mut own = W { m: self.m, out: String::new(), unit: self.unit };
                own.patch(n, &format!("{name}Patch"));
                self.line("");
                for l in own.out.lines().skip(1) {
                    self.line(l.strip_prefix("    ").unwrap_or(l));
                }
            } else {
                self.line("");
                self.line(&format!("{name}Patch = {name}.Patch"));
            }
        }
        if !n.conditions.is_empty() {
            self.line("");
            self.line("");
            self.condition(n, &format!("{name}Condition"), "");
        }
    }

    fn condition(&mut self, n: &DNode, class: &str, ind: &str) {
        self.line(&format!("{ind}class {class}(_d.DeclaredCondition):"));
        self.line(&format!("{ind}    \"\"\"The conditions the schema declares on ``{}`` (``require=``, ``{class}.of``).\"\"\"", n.tpath));
        self.line("");
        for c in &n.conditions {
            self.line(&format!("{ind}    {} = {}", member(c), q(c)));
        }
        self.line("");
        self.line(&format!("{ind}    @classmethod"));
        self.line(&format!("{ind}    def node_type(cls) -> str:"));
        self.line(&format!("{ind}        return {}", q(&n.tpath)));
    }

    fn patch_and_new(&mut self, n: &DNode) {
        let suffix = if new_differs(n) { "New" } else { "" };
        let disc: Vec<String> = n.new_variants.iter().map(|v| v.field.clone()).collect();
        let ty = |w: &W, f: &DField| if disc.contains(&f.name) { format!("{}{suffix}", w.enum_name(n, &f.name)) } else { w.decl_ty(n, &f.name, &f.ty) };
        // In a unit a patch the profiles do not share belongs to the module, not to a shared model.
        if self.unit.is_none_or(|u| !u.takes_model(n) || u.takes_patch(n)) {
            self.patch(n, "Patch");
        }
        if self.unit.is_none() && !n.conditions.is_empty() {
            self.line("");
            self.condition(n, "Condition", "    ");
        }
        self.line("");
        self.line("    @dataclass(frozen=True, kw_only=True)");
        self.line("    class New:");
        self.line(&format!("        \"\"\"A new ``{}`` node: its key and its fields.\"\"\"", n.tpath));
        self.line("");
        let mut any = false;
        // The server assigns an `auto per_parent` last key part: a new node does not give it.
        let given = n.key.len() - usize::from(n.auto_key);
        for (k, t) in n.key.iter().take(given) {
            self.line(&format!("        {}: {}", id(k), self.new_ty(n, k, t)));
            any = true;
        }
        for f in &n.new_fields {
            let t = if disc.contains(&f.name) { ty(self, f) } else { self.new_ty(n, &f.name, &f.ty) };
            if f.optional {
                self.line(&format!("        {}: {} | None = None", id(&f.name), t));
            } else {
                self.line(&format!("        {}: {}", id(&f.name), t));
            }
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
        if n.auto_key {
            self.line("    auto_key=True,");
        }
        self.line(&format!("    fields={},", self.table(&n, &n.fields, &n.variants, "")));
        self.line(&format!("    children={{{}}},", children.join(", ")));
        self.line(&format!("    decl={},", self.table(&n, &n.new_fields, &n.new_variants, suffix)));
        self.line(&format!("    writable=({}),", writable.concat().trim_end()));
        // What the update grant lets change (`writable` also lists the fields the profile may only read back).
        let granted: Vec<String> = n.update.iter().flatten().filter(|f| !f.masked).map(|f| format!("{}, ", q(&id(&f.name)))).collect();
        self.line(&format!("    granted=({}),", granted.concat().trim_end()));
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
            let patch = if self.unit.is_some() { format!("{name}Patch") } else { format!("{name}.Patch") };
            bases.push(format!("_d.Updatable[{name}, {patch}]"));
        }
        if n.delete {
            bases.push(format!("_d.Deletable[{name}]"));
        }
        if n.get && n.fields.iter().any(|f| !f.masked) {
            bases.push(format!("_d.Checkable[{name}, {name}.Where]"));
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
        self.line("");
        self.line("    @staticmethod");
        self.line(&format!("    def from_text(text: str) -> {name}Path:"));
        self.line(&format!("        \"\"\"The typed path of the text the server gave (``existing``, a lookup hit): a ``{}`` node.\"\"\"", n.tpath));
        self.line(&format!("        return {name}Path(_d.Path.from_text(text).require_type({}, True), _T_{name})", q(&n.tpath)));
        if self.unit.is_some() {
            self.line("");
            self.node_of(&n, i);
            self.ref_ctors(&n);
            self.roots(&n, i);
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
        if n.list && n.fields.iter().any(|f| !f.masked) {
            cb.push(format!("_d.Filterable[{name}, {name}.New, {name}.Where]"));
        } else if n.list {
            cb.push(format!("_d.Listable[{name}, {name}.New]"));
        }
        if n.insert {
            cb.push(format!("_d.Insertable[{name}, {name}.New]"));
        }
        if n.can_put() {
            cb.push(format!("_d.Puttable[{name}, {name}.New]"));
        }
        if cb.is_empty() {
            cb.push(format!("_d.CollPath[{name}, {name}.New]"));
        }
        if watch.is_some() {
            cb.push(format!("_d.Watchable[{name}Change]"));
        }
        if n.parent.is_none() && !n.twin && !n.key.is_empty() {
            self.line("");
            self.line("");
            self.line(&format!("#: The typed key of a ``{}`` node: ``{name}.key(..)``, what ``get`` takes.", n.tpath));
            self.line(&format!("{name}Key: TypeAlias = {name}Path"));
        }
        self.line("");
        self.line("");
        self.line(&format!("class {name}Coll({}):", cb.join(", ")));
        self.line(&format!("    \"\"\"The ``{}`` nodes under one parent{}.\"\"\"", n.tpath, if n.parent.is_none() { " (the aggregate's roots)" } else { "" }));
        if let (true, Some(l)) = (n.list, n.list_limit) {
            self.line("");
            self.line("    #: The profile's limit for a listing: what a listing without ``limit`` asks for.");
            self.line(&format!("    grant_limit: ClassVar[int | None] = {}", l.min(u32::MAX as u64)));
        }
        if let Some(wt) = &watch {
            self.out.push_str(wt);
        }
        self.line("");
        self.line(&format!("    def any(self) -> {name}Pattern:"));
        self.line("        \"\"\"Any node of the type under this parent (``*`` for its key): a pattern, which only a watch takes.\"\"\"");
        self.line(&format!("        return {name}Pattern(self.path.level(\"*\"))"));
        // Patterns: a path with ``*`` for the key of any level; only a watch takes one (the
        // wildcard is never a key, and no pattern is a Gettable, Updatable or Deletable).
        let wbase = if watch.is_some() { format!(", _d.Watchable[{name}Change]") } else { String::new() };
        self.line("");
        self.line("");
        self.line(&format!("class {name}PatternColl(_d.Pattern{wbase}):"));
        self.line(&format!("    \"\"\"The ``{}`` nodes under any parent at the levels above that are ``*``: a watch's path.\"\"\"", n.tpath));
        if let Some(wt) = &watch {
            self.out.push_str(wt);
        }
        self.line("");
        self.line(&format!("    def any(self) -> {name}Pattern:"));
        self.line(&format!("        return {name}Pattern(self.path.level(\"*\"))"));
        self.line("");
        self.line("");
        self.line(&format!("class {name}Pattern(_d.Pattern{wbase}):"));
        self.line(&format!("    \"\"\"The ``{}`` nodes whose key at this level is any (``*``): a watch's path, nothing else takes it.\"\"\"", n.tpath));
        if let Some(wt) = &watch {
            self.out.push_str(wt);
        }
        for c in n.children.clone() {
            let cn = self.m.nodes[c].clone();
            let ty = cn.tpath.rsplit('/').next().unwrap().to_string();
            self.line("");
            self.line(&format!("    def {}(self) -> {}PatternColl:", id(&snake(&self.m.plural_of(&cn))), cn.name));
            self.line(&format!("        return {}PatternColl(self.path.child({}))", cn.name, q(&ty)));
        }
    }

    /// A constructor per reference field (OliviaDB/oliviadb#567): the key parts the field stores,
    /// written as the server shows the reference. `Ref.to(path)` writes every level of a path, which is
    /// right only for a reference that starts at the root.
    fn ref_ctors(&mut self, n: &DNode) {
        for c in self.m.ref_ctors(n) {
            let tn = self.m.nodes[c.target].name.clone();
            let ps: Vec<String> =
                c.params.iter().map(|p| format!("{}: {}", id(&p.name), self.decl_ty(&self.m.nodes[p.node].clone(), &p.part, &p.ty))).collect();
            let levels: Vec<String> = c
                .levels
                .iter()
                .map(|l| {
                    format!("\",\".join([{}])", l.iter().map(|&i| format!("_d.enc(_d.key_text({}))", id(&c.params[i].name))).collect::<Vec<_>>().join(", "))
                })
                .collect();
            self.line("");
            self.line("    @staticmethod");
            let mut name = format!("{}_ref", snake(&c.field));
            // A field of the node may have the name (OliviaDB/oliviadb#922).
            while n.fields.iter().chain(&n.new_fields).any(|g| id(&g.name) == name) {
                name.push('_');
            }
            self.line(&format!("    def {name}({}) -> Ref[{tn}]:", ps.join(", ")));
            self.line(&format!(
                "        \"\"\"The value of ``{}`` (``ref {}``) for the ``{}`` with these key parts: the levels the reference stores, as the server shows it (``Ref.to`` writes every level of a path, which is right for a reference that starts at the root).\"\"\"",
                c.field, c.decl, c.target_tpath
            ));
            self.line(&format!("        return Ref(\"/\".join([{}]))", levels.join(", ")));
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
    super::dsl::case_difference(n).is_some()
}

/// The package: (path, content) per file.
pub fn render(m: &Dsl, package: Option<&str>) -> Vec<(String, String)> {
    let pkg = match (package, &m.profile) {
        (Some(p), _) => p.to_string(),
        (None, Some(p)) => format!("{}_{}", snake(&m.schema), snake(p)),
        (None, None) => snake(&m.schema),
    };
    vec![(format!("{pkg}/__init__.py"), module(m, None)), (format!("{pkg}/py.typed"), String::new())]
}

/// Several profiles (`spec/sdk-dsl.md` 1.1): a package with `shared` and one module per profile.
pub fn render_unit(u: &super::multi::Unit, package: Option<&str>) -> Vec<(String, String)> {
    let first = &u.modules[0].2;
    let pkg = package.map_or_else(|| snake(&first.schema), str::to_string);
    let what = format!("The types the profiles of schema ``{}`` version {} share", super::python_doc(&first.schema), first.version);
    let mut shared = format!("\"\"\"{what}.\n\nGenerated by ``oliviadb codegen --lang python``: do not edit.\n\"\"\"\n");
    shared.push_str(IMPORTS);
    for (_, text) in shared_sections(u) {
        shared.push_str(&text);
    }
    let init =
        format!("\"\"\"Typed models and queries of schema ``{}``, a module for each profile (spec/sdk-dsl.md 1.1).\"\"\"\n", super::python_doc(&first.schema));
    let mut files = vec![(format!("{pkg}/__init__.py"), init), (format!("{pkg}/shared.py"), shared)];
    for (_, name, m) in &u.modules {
        files.push((format!("{pkg}/{name}.py"), module(m, Some(u))));
    }
    files.push((format!("{pkg}/py.typed"), String::new()));
    files
}

/// The text of each shared model, by type path.
fn shared_sections(u: &super::multi::Unit) -> Vec<(String, String)> {
    let mut out = vec![];
    for (m, i) in u.shared_models() {
        let mut w = W { m, out: String::new(), unit: Some(u) };
        w.model(i);
        out.push((m.nodes[i].tpath.clone(), w.out));
    }
    out
}

/// The classes a text declares at the top level.
fn classes(text: &str) -> Vec<String> {
    let name = |l: &str| l.strip_prefix("class ").map(|r| r.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<String>());
    text.lines().filter_map(name).collect()
}

const IMPORTS: &str = "\n# ruff: noqa\nfrom __future__ import annotations\n\nimport datetime\nimport enum\nfrom dataclasses import InitVar, dataclass, field\nfrom decimal import Decimal\nfrom typing import Annotated, Any, ClassVar, TypeAlias, TypedDict\n\nfrom oliviadb import constraints as _c\nfrom oliviadb import dsl as _d\nfrom oliviadb.dsl import Ref as Ref, Twin as Twin\n";

/// One module: the whole schema, one profile, or one profile of a unit.
fn module(m: &Dsl, unit: Option<&super::multi::Unit>) -> String {
    let mut w = W { m, out: String::new(), unit };
    let _ = writeln!(
        w.out,
        "\"\"\"Typed models and queries of schema ``{}`` version {}{} (spec/sdk-dsl.md).\n\nGenerated by ``oliviadb codegen --lang python``: do not edit.\nAPI 1 is deprecated since 0.7.1 (keeps working through 0.7): use your classes as the model (``oliviadb.model``) or ``oliviadb codegen --api 2`` (``oliviadb.v2.Db`` / ``AsyncDb``).",
        super::python_doc(&m.schema),
        m.version,
        m.profile.as_ref().map(|p| format!(", profile ``{}``", super::python_doc(p))).unwrap_or_else(|| ", the whole schema".into())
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
    w.line("from dataclasses import InitVar, dataclass, field");
    w.line("from decimal import Decimal");
    w.line("from typing import Annotated, Any, ClassVar, TypeAlias, TypedDict");
    w.line("");
    w.line("from oliviadb import constraints as _c");
    w.line("from oliviadb import dsl as _d");
    // Re-exported (`X as X`): the runtime's names a program uses with the generated ones, but
    // for a name a type of the schema takes (`Txn`: import it from `oliviadb.dsl`).
    w.line("from oliviadb.dsl import (");
    let taken = |x: &str| {
        x == "Index" || m.nodes.iter().any(|n| n.name == x || format!("{}Key", n.name) == x || format!("{}Path", n.name) == x || format!("{}Coll", n.name) == x)
    };
    for n in [
        "Bound",
        "Cmp",
        "Db",
        "DecodeError",
        "LookupHit",
        "Named",
        "Node",
        "Page",
        "Path",
        "Ref",
        "RequestRefusedError",
        "SchemaMismatchError",
        "Scored",
        "Twin",
        "Txn",
        "Written",
        "coalesce",
        "fld",
        "minus",
        "neg",
        "plus",
    ] {
        if taken(n) {
            continue;
        }
        w.line(&format!("    {n} as {n},"));
    }
    w.line(")");
    w.line("");
    w.line("#: The schema's name and version the code was generated from.");
    let _ = writeln!(w.out, "SCHEMA = ({}, {})", q(&m.schema), m.version);
    if let Some(u) = unit {
        w.shared_imports(u);
    }
    for (i, n) in m.nodes.iter().enumerate() {
        if !unit.is_some_and(|u| u.takes_model(n)) {
            w.model(i);
        }
    }
    if unit.is_some() {
        for n in &m.nodes {
            w.module_types(n);
        }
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
    if !m.unique_indexes.is_empty() {
        for l in index_names(&m.unique_indexes) {
            w.line(&l);
        }
        w.line("");
        w.line("");
    }
    w.line("class Index:");
    w.line("    \"\"\"The schema's indexes: one function for each, whose value ``lookup`` takes.\"\"\"");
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
        if !ix.unique {
            // The range form: the leading parts but the last, equal; `lookup_page` bounds the rest.
            let k = ps.len().saturating_sub(1);
            w.line("");
            w.line("    @staticmethod");
            w.line(&format!("    def {}_range({}) -> _d.Many[{}]:", id(&ix.name), ps[..k].join(", "), root.name));
            w.line(&format!("        return _d.Many({}, [{}], _T_{})", q(&ix.name), parts[..k].join(", "), root.name));
        }
    }
    w.out
}

/// `IndexName`: a constant for each unique index (`spec/sdk-dsl.md` 3.1), as lines of the module.
pub(super) fn index_names(indexes: &[String]) -> Vec<String> {
    let mut out = vec!["class IndexName:".to_string(), "    \"\"\"The unique indexes, as ``ConflictError.index`` names them.\"\"\"".into(), String::new()];
    out.extend(indexes.iter().map(|i| format!("    {} = {}", member(i), q(i))));
    out
}

/// The name of a declared condition's enum member.
pub(super) fn condition_member(c: &str) -> String {
    member(c)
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
