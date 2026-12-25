// SPDX-License-Identifier: Apache-2.0
//! API 2 typed code in Python (design `sdk-0.6`, 4.1, 12): per node type the key, one read type per
//! distinct read shape (a field is plain, `Masked`, or absent when the grant hides it; optional is a
//! separate fact), the draft of an insert and the patch of an update, as keyword-only frozen
//! dataclasses with their wire codecs from `oliviadb.v2`. A `variant` is a union of one frozen class
//! per case (each carries `case`), so the fields of one case are never read or written with those of
//! another. What a write may set comes from the write grant alone. Constructs the writer cannot make
//! safe fail loudly and name the type.

use super::dsl::DslOptions;
use super::pascal;
use super::snake;
use super::v2::{FindTy, ListSource, Shown, V2Include, V2Listing, V2Model, V2Node, V2Variant, V2Watch, read_case_field, read_slots, v2_model, write_slots};
use super::v2_subtree::{V2Subtree, subtrees};
use crate::ir::{NodeType, Schema, Type};

/// Names of the version 2 classes' own members and of the modules their annotations read: a field
/// of one of these names gets `_` (OliviaDB/oliviadb#922).
fn id(s: &str) -> String {
    let n = super::dsl_python::id(s);
    if ["from_wire", "to_fields", "to_add", "to_cond", "dict", "decimal", "dt", "v2"].contains(&n.as_str()) { format!("{n}_") } else { n }
}

fn q(s: &str) -> String {
    super::python_lit(s)
}

struct W<'a> {
    sc: &'a Schema,
    m: &'a V2Model,
    out: String,
}

impl W<'_> {
    fn line(&mut self, s: &str) {
        self.out.push_str(s);
        self.out.push('\n');
    }

    fn enum_name(&self, n: &V2Node, field: &str) -> String {
        format!("{}{}", n.base, pascal(field))
    }

    fn ty(&self, n: &V2Node, field: &str, t: &Type) -> String {
        match t {
            Type::String { .. } | Type::Text => "str".into(),
            Type::Bytes(_) => "bytes".into(),
            Type::Int { .. } => "int".into(),
            Type::Decimal { .. } => "decimal.Decimal".into(),
            Type::Date => "dt.date".into(),
            Type::Timestamp => "dt.datetime".into(),
            Type::Bool => "bool".into(),
            Type::Float64 => "float".into(),
            Type::Enum(_) => self.enum_name(n, field),
            Type::Ref { target, .. } => match self.m.ref_base(&n.tpath, target) {
                Some(b) => format!("Ref[{b}]"),
                None => "Ref[Any]".into(),
            },
        }
    }

    fn codec(&self, n: &V2Node, field: &str, t: &Type) -> String {
        match t {
            Type::String { .. } | Type::Text => "v2.STRING".into(),
            Type::Bytes(_) => "v2.BYTES".into(),
            Type::Int { bits, signed } => format!("v2.int_codec({}, {})", (*bits).max(8), if *signed { "True" } else { "False" }),
            Type::Decimal { .. } => "v2.DECIMAL".into(),
            Type::Date => "v2.DATE".into(),
            Type::Timestamp => "v2.TIMESTAMP".into(),
            Type::Bool => "v2.BOOL".into(),
            Type::Float64 => "v2.F64".into(),
            Type::Enum(_) => format!("{}_CODEC", snake(&self.enum_name(n, field)).to_uppercase()),
            Type::Ref { .. } => "v2.REF".into(),
        }
    }

    fn enums(&mut self, n: &V2Node, node: &NodeType) {
        let mut seen: Vec<&str> = vec![];
        for f in node.all_fields().map(|f| (f.name.as_str(), &f.ty)).chain(node.key.iter().map(|k| (k.name.as_str(), &k.ty))) {
            let Type::Enum(members) = f.1 else { continue };
            if seen.contains(&f.0) {
                continue;
            }
            seen.push(f.0);
            let name = self.enum_name(n, f.0);
            let list = members.iter().map(|m| q(&m.name)).collect::<Vec<_>>();
            self.line("");
            self.line(&format!("{name} = Literal[{}]", list.join(", ")));
            self.line(&format!(
                "\"\"\"`{}.{}`: {}.\"\"\"",
                n.tpath,
                super::python_doc(f.0),
                super::python_doc(&members.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", "))
            ));
            self.line(&format!("{}_CODEC: v2.Codec[{name}] = v2.one_of(({},))", snake(&name).to_uppercase(), list.join(", ")));
        }
    }

    /// The union of a variant: one frozen class per case; `fields_of` says which case fields this
    /// read, draft or patch carries (`Some(masked)`).
    fn sum(&mut self, n: &V2Node, node: &NodeType, name: &str, v: &V2Variant, fields_of: &dyn Fn(&str) -> Option<bool>, read: bool) -> Result<(), String> {
        let disc = format!("{}_CODEC", snake(&self.enum_name(n, &v.disc)).to_uppercase());
        let mut classes = vec![];
        for c in &v.cases {
            if c.fields.iter().any(|f| id(f) == "case") {
                return Err(format!("--api 2 --lang python: {}: a case field named `case` collides with the tag of the union", n.tpath));
            }
            let cls = format!("{name}{}", c.name);
            classes.push(cls.clone());
            let tag = c.values.iter().map(|x| q(x)).collect::<Vec<_>>().join(", ");
            self.line("");
            self.line("");
            self.line("@dataclass(frozen=True, kw_only=True)");
            self.line(&format!("class {cls}:"));
            self.line(&format!(
                "    \"\"\"The `{}` of `{}` when `{}` is {}.\"\"\"",
                super::python_doc(&v.disc),
                n.tpath,
                super::python_doc(&v.disc),
                super::python_doc(&c.values.join(" or "))
            ));
            self.line("");
            if c.values.len() == 1 {
                self.line(&format!("    case: Literal[{tag}] = {tag}"));
            } else {
                self.line(&format!("    case: Literal[{tag}]"));
            }
            for f in c.fields.iter().filter(|f| fields_of(f).is_some()) {
                let fd = node.field(f).ok_or_else(|| format!("{}.{f}", n.tpath))?;
                let t = if fields_of(f) == Some(true) { "Masked".to_string() } else { self.ty(n, f, &fd.ty) };
                self.line(&format!("    {}: {}", id(f), if fd.optional { format!("{t} | None") } else { t }));
            }
        }
        self.line("");
        self.line("");
        self.line(&format!("{name} = {}", classes.join(" | ")));
        let fname = snake(name);
        self.line("");
        self.line("");
        if read {
            self.line(&format!("def {fname}_from_wire(fields: Mapping[str, Any] | None) -> {name}:"));
            self.line("    \"\"\"Reads the case the discriminator selects, and only its fields.\"\"\"");
            self.line(&format!("    d = v2.required(fields, {}, {disc})", q(&v.disc)));
            for c in &v.cases {
                let cls = format!("{name}{}", c.name);
                let cond = c.values.iter().map(|x| format!("d == {}", q(x))).collect::<Vec<_>>().join(" or ");
                self.line(&format!("    if {cond}:"));
                let mut parts = if c.values.len() == 1 { vec![] } else { vec!["case=d".to_string()] };
                for f in c.fields.iter().filter(|f| fields_of(f).is_some()) {
                    let fd = node.field(f).ok_or_else(|| format!("{}.{f}", n.tpath))?;
                    let cd = if fields_of(f) == Some(true) { "v2.MASKED".to_string() } else { self.codec(n, f, &fd.ty) };
                    let call = if fd.optional { "field_of" } else { "required" };
                    parts.push(format!("{}=v2.{call}(fields, {}, {cd})", id(f), q(f)));
                }
                self.line(&format!("        return {cls}({})", parts.join(", ")));
            }
            self.line("    raise v2.V2Error(\"unreachable: the discriminator is an enum\")");
        } else {
            self.line(&format!("def {fname}_put(v: {name}, m: dict[str, Any]) -> None:"));
            self.line("    \"\"\"Puts the discriminator and the fields of the case into a `fields` object.\"\"\"");
            for c in &v.cases {
                let cls = format!("{name}{}", c.name);
                self.line(&format!("    if isinstance(v, {cls}):"));
                self.line(&format!("        m[{}] = v.case", q(&v.disc)));
                for f in c.fields.iter().filter(|f| fields_of(f).is_some()) {
                    let fd = node.field(f).ok_or_else(|| format!("{}.{f}", n.tpath))?;
                    let cd = self.codec(n, f, &fd.ty);
                    if fd.optional {
                        self.line(&format!("        if v.{0} is not None:\n            m[{1}] = {cd}.encode(v.{0})", id(f), q(f)));
                    } else {
                        self.line(&format!("        m[{}] = {cd}.encode(v.{})", q(f), id(f)));
                    }
                }
                self.line("        return");
            }
            self.line("    raise v2.V2Error(\"not a case of the variant\")");
        }
        Ok(())
    }

    /// The listing functions (`spec/sdk-dsl.md` 3.2), and the `...Bound` of each listed key of
    /// several parts.
    fn listings(&mut self, listings: &[V2Listing]) -> Result<(), String> {
        let node_of = |base: &str| self.m.nodes.iter().find(|n| n.base == base).ok_or_else(|| format!("no read of {base}"));
        let mut bounded: Vec<&str> = vec![];
        for l in listings {
            let ListSource::Child { base, key, .. } = &l.source else { continue };
            if key.len() < 2 || bounded.contains(&base.as_str()) {
                continue;
            }
            bounded.push(base);
            let n = node_of(base)?;
            self.line("");
            self.line("");
            self.line("@dataclass(frozen=True, kw_only=True)");
            self.line(&format!("class {base}Bound:"));
            self.line(&format!("    \"\"\"The leading key parts of a `{}` node, a `from_` or `to` of its listings.\"\"\"", n.tpath));
            self.line("");
            for (i, (k, t)) in key.iter().enumerate() {
                let t = self.ty(n, k, t);
                self.line(&if i == 0 { format!("    {}: {t}", id(k)) } else { format!("    {}: {t} | None = None", id(k)) });
            }
            self.line("");
            self.line("    def to_wire(self) -> dict[str, Any]:");
            self.line("        m: dict[str, Any] = {}");
            for (i, (k, t)) in key.iter().enumerate() {
                let set = format!("m[{}] = {}.encode(self.{})", q(k), self.codec(n, k, t), id(k));
                self.line(&if i == 0 { format!("        {set}") } else { format!("        if self.{} is not None:\n            {set}", id(k)) });
            }
            self.line("        return m");
        }
        let mut handled: Vec<&str> = vec![];
        for l in listings {
            let ListSource::Child { base, .. } = &l.source else { continue };
            if !handled.contains(&l.read.as_str()) {
                handled.push(&l.read);
                self.fields(node_of(base)?, &l.read)?;
            }
        }
        for l in listings {
            let cond = l.cond.as_ref().map_or("NoReturn".to_string(), |b| format!("{b}Cond"));
            let state = if l.as_of { "True" } else { "False" };
            let name = l.snake_name();
            self.line("");
            self.line("");
            match &l.source {
                ListSource::Child { parents, leaf, base, key } => {
                    let params: Vec<(String, String)> = parents.iter().map(|p| (id(&snake(p)), format!("{p}Key"))).collect();
                    let args = params.iter().map(|(n, t)| format!("{n}: {t}")).collect::<Vec<_>>().join(", ");
                    let bound = match key.len() {
                        0 => "NoReturn".to_string(),
                        1 => format!("{base}Key"),
                        _ => format!("{base}Bound"),
                    };
                    self.line(&format!("def {name}({args}) -> v2.Listing[{}, {bound}, {cond}]:", l.read));
                    self.line(&format!("    \"\"\"Lists `{leaf}`, in key order.\"\"\""));
                    let names: Vec<String> = key.iter().map(|k| q(&k.0)).collect();
                    let tuple = if names.len() == 1 { format!("({},)", names[0]) } else { format!("({})", names.join(", ")) };
                    let to_text = if key.is_empty() { "None".to_string() } else { format!("lambda b: v2.key_bound(b.to_wire(), {tuple})") };
                    let path = if params.is_empty() {
                        q(leaf)
                    } else {
                        format!("v2.node_path({}) + {}", params.iter().map(|p| p.0.as_str()).collect::<Vec<_>>().join(", "), q(&format!("/{leaf}")))
                    };
                    let limit = l.limit.map_or(String::new(), |n| format!(", grant_limit={}", n.min(1000)));
                    self.line(&format!("    return v2.Listing({path}, {}.from_wire, {to_text}, {state}{limit})", l.read));
                }
                ListSource::Index { index, on, leading, bound } => {
                    let n = self.m.nodes.iter().find(|n| n.tpath == *on).map_or_else(|| node_of(&l.read), Ok)?;
                    let args = leading.iter().map(|(k, t)| format!("{}: {}", id(k), self.ty(n, k, t))).collect::<Vec<_>>().join(", ");
                    let key = leading.iter().map(|(k, t)| format!("v2.value_bound({}.encode({}))", self.codec(n, k, t), id(k))).collect::<Vec<_>>();
                    let key = match key.len() {
                        0 => "\"\"".to_string(),
                        1 => key[0].clone(),
                        _ => format!("\",\".join(({}))", key.join(", ")),
                    };
                    let bt = self.ty(n, &bound.0, &bound.1);
                    self.line(&format!("def {name}({args}) -> v2.Listing[v2.FindHit[{}], {bt}, {cond}]:", l.read));
                    self.line(&format!("    \"\"\"The entries of the index `{index}`, in its order; `from_` and `to` bound `{}`.\"\"\"", bound.0));
                    self.line(&format!(
                        "    return v2.Listing(\"\", {}.from_wire, lambda b: v2.value_bound({}.encode(b)), {state}, index={}, index_key={key})",
                        l.read,
                        self.codec(n, &bound.0, &bound.1),
                        q(index)
                    ));
                }
            }
        }
        Ok(())
    }

    /// The watches (`spec/sdk-dsl.md` 3.8): the sum of the changed reads and the function of each.
    fn watches(&mut self, all: &[V2Watch]) {
        for w in all {
            let name = format!("{}Change", w.base);
            self.line("");
            self.line("");
            self.line(&format!("#: The node of a change under a watched ``{}`` (``before`` and ``after``).", w.tpath));
            self.line(&format!("{name} = {}", w.types.iter().map(|t| t.read.as_str()).collect::<Vec<_>>().join(" | ")));
            self.line("");
            self.line("");
            let params: Vec<(String, &String)> = w.levels.iter().map(|(_, base)| (id(&snake(base)), base)).collect();
            let args = params.iter().map(|(n, base)| format!("{n}: {base}Key | None = None")).collect::<Vec<_>>().join(", ");
            self.line(&format!("def {}({args}) -> v2.Watching[{name}]:", w.snake_name()));
            self.line(&format!("    \"\"\"Watches ``{}`` and what is under it; a key left out is any node of that level. For ``Db.changes``.\"\"\"", w.tpath));
            let levels = w.levels.iter().zip(&params).map(|((leaf, _), (n, _))| format!("({}, {n})", q(leaf))).collect::<Vec<_>>().join(", ");
            let reads = w.types.iter().map(|t| format!("{}: {}.from_wire", q(&t.leaf), t.read)).collect::<Vec<_>>().join(", ");
            self.line(&format!("    return v2.watching([{levels}], {{{reads}}})  # type: ignore[no-any-return]"));
        }
    }

    /// The includes (`spec/sdk-dsl.md` 3.7), one class of them per listed type.
    fn includes(&mut self, all: &[V2Include]) {
        let mut at = None;
        for i in all {
            if at != Some(&i.base) {
                at = Some(&i.base);
                self.line("");
                self.line("");
                self.line(&format!("class {}Include:", i.base));
                self.line(&format!("    \"\"\"The references a page of `{}` can be read with (`Db.include`).\"\"\"", i.base));
                self.line("");
            }
            let f = id(&i.field);
            let text = if i.optional { format!("None if m.{f} is None else m.{f}.text") } else { format!("m.{f}.text") };
            self.line(&format!(
                "    {f}: v2.Include[{}, {}] = v2.Include({}, lambda m: {text}, {}.from_wire)",
                i.read,
                i.target_read,
                q(&i.target),
                i.target_read
            ));
        }
    }

    /// The subtree types (`spec/sdk-dsl.md` 3.6), what `Db.get_tree` reads.
    fn subtrees(&mut self, all: &[V2Subtree]) {
        for t in all {
            self.line("");
            self.line("");
            self.line("@dataclass(frozen=True, kw_only=True)");
            self.line(&format!("class {}:", t.name));
            self.line(&format!("    \"\"\"A `{}` node with what the profile may see under it (`Db.get_tree`).\"\"\"", t.tpath));
            self.line("");
            self.line(&format!("    node: {}", t.read));
            for c in &t.children {
                self.line(&format!("    {}: list[{}]", id(&snake(&c.member)), c.ty));
            }
            self.line("");
            self.line("    @staticmethod");
            self.line(&format!("    def from_wire(node: Mapping[str, Any]) -> {}:", t.name));
            self.line("        \"\"\"Reads one node of a tree answer (``key``, ``fields`` and ``children``).\"\"\"");
            self.line("        under = node.get(\"children\") or {}");
            self.line(&format!("        return {}(", t.name));
            self.line(&format!("            node={}.from_wire(node),", t.read));
            for c in &t.children {
                self.line(&format!("            {}=[{}.from_wire(n) for n in under.get({}, [])],", id(&snake(&c.member)), c.ty, q(&c.leaf)));
            }
            self.line("        )");
        }
    }

    /// The field handles of a listed read type: what `sum`, `min`, `max` and `group_by` take.
    fn fields(&mut self, n: &V2Node, read: &str) -> Result<(), String> {
        let node = self.sc.node(&n.tpath).ok_or_else(|| format!("no type {}", n.tpath))?;
        let r = n.reads.iter().find(|r| r.name == read).ok_or_else(|| format!("no read {read}"))?;
        let shown: Vec<_> = r.fields.iter().filter(|f| f.shown == Shown::Plain).filter_map(|f| node.field(&f.name)).collect();
        if shown.is_empty() {
            return Ok(());
        }
        self.line("");
        self.line("");
        self.line(&format!("class {read}Fields:"));
        self.line(&format!("    \"\"\"The fields of `{}` that the totals of a listing take (`Db.sum`, `Db.group_by`).\"\"\"", n.tpath));
        self.line("");
        for f in shown {
            let class = match f.ty {
                Type::Int { .. } | Type::Decimal { .. } => "SumField",
                Type::Float64 | Type::String { .. } | Type::Text | Type::Date | Type::Timestamp => "OrderField",
                _ => "GroupField",
            };
            let (t, codec) = (self.ty(n, &f.name, &f.ty), self.codec(n, &f.name, &f.ty));
            self.line(&format!("    {}: v2.{class}[{read}, {t}] = v2.{class}({}, {codec})", id(&f.name), q(&f.name)));
        }
        Ok(())
    }

    fn node(&mut self, n: &V2Node) -> Result<(), String> {
        let node = self.sc.node(&n.tpath).ok_or_else(|| format!("no type {}", n.tpath))?;
        if node.key.iter().any(|k| matches!(k.ty, Type::Float64)) {
            return Err(format!("--api 2 --lang python: {} has a floating-point key part", n.tpath));
        }
        self.line("");
        self.line("");
        self.line(&format!("# ---- {} ----", n.tpath));
        self.enums(n, node);
        let kname = format!("{}Key", n.base);
        let twins = !matches!(node.twins, crate::ir::Twins::Unique);
        self.line("");
        self.line("");
        self.line("@dataclass(frozen=True, kw_only=True)");
        // What the profile grants on the type: the write calls ask for these (`spec/sdk-dsl.md` 3).
        let grants: Vec<String> = [(n.draft.is_some(), "CanInsert"), (n.patch.is_some(), "CanUpdate"), (n.delete, "CanDelete"), (n.may_put(), "CanPut")]
            .into_iter()
            .filter(|(granted, _)| *granted)
            .map(|(_, marker)| format!("v2.{marker}"))
            .collect();
        let bases = if grants.is_empty() { String::new() } else { format!("({})", grants.join(", ")) };
        self.line(&format!("class {kname}{bases}:"));
        self.line(&format!("    \"\"\"The key of a `{}` node.\"\"\"", n.tpath));
        self.line("");
        self.line(&format!("    TPATH: ClassVar[str] = {}", q(&n.tpath)));
        let names: Vec<String> = node.key.iter().map(|k| q(&k.name)).collect();
        self.line(&format!("    NAMES: ClassVar[tuple[str, ...]] = ({})", if names.len() == 1 { format!("{},", names[0]) } else { names.join(", ") }));
        self.line("");
        for k in &node.key {
            self.line(&format!("    {}: {}", id(&k.name), self.ty(n, &k.name, &k.ty)));
        }
        if twins {
            self.line("    ordinal: str | None = None");
            self.line("    \"\"\"The ordinal of a twin (`~` in paths), when the server named one.\"\"\"");
        }
        self.line("");
        self.line("    @staticmethod");
        self.line(&format!("    def from_wire(key: Mapping[str, Any] | None) -> {kname}:"));
        self.line("        \"\"\"Reads the `key` object of a node.\"\"\"");
        self.line(&format!("        return {kname}("));
        for k in &node.key {
            self.line(&format!("            {}=v2.required(key, {}, {}),", id(&k.name), q(&k.name), self.codec(n, &k.name, &k.ty)));
        }
        if twins {
            self.line("            ordinal=v2.field_of(key, \"~\", v2.STRING),");
        }
        self.line("        )");
        self.line("");
        self.line("    def to_wire(self) -> dict[str, Any]:");
        self.line("        \"\"\"The `key` object.\"\"\"");
        self.line("        m: dict[str, Any] = {}");
        for k in &node.key {
            self.line(&format!("        m[{}] = {}.encode(self.{})", q(&k.name), self.codec(n, &k.name, &k.ty), id(&k.name)));
        }
        if twins {
            self.line("        if self.ordinal is not None:\n            m[\"~\"] = self.ordinal");
        }
        self.line("        return m");
        for r in &n.reads {
            let slots = read_slots(n, r);
            let hidden: Vec<&str> = r.fields.iter().filter(|f| f.shown == Shown::Hidden).map(|f| f.name.as_str()).collect();
            for v in &slots.sums {
                let shown_of = |f: &str| read_case_field(r, f);
                self.sum(n, node, &format!("{}{}Case", r.name, pascal(&v.disc)), v, &shown_of, true)?;
            }
            self.line("");
            self.line("");
            self.line("@dataclass(frozen=True, kw_only=True)");
            self.line(&format!("class {}:", r.name));
            self.line(&format!(
                "    \"\"\"`{}` as the read of {} shows it{}.\"\"\"",
                n.tpath,
                r.sources.iter().map(|s| format!("{s:?}").to_lowercase()).collect::<Vec<_>>().join(", "),
                if hidden.is_empty() { String::new() } else { format!("; hidden by the grant: {}", hidden.join(", ")) }
            ));
            self.line("");
            self.line(&format!("    key: {kname}"));
            for f in &slots.plain {
                let fd = node.field(&f.name).ok_or_else(|| format!("{}.{}", n.tpath, f.name))?;
                let t = if f.shown == Shown::Masked { "Masked".to_string() } else { self.ty(n, &f.name, &fd.ty) };
                self.line(&format!("    {}: {}", id(&f.name), if f.optional { format!("{t} | None") } else { t }));
            }
            for v in &slots.sums {
                self.line(&format!("    {}: {}{}Case", id(&v.disc), r.name, pascal(&v.disc)));
            }
            self.line("");
            self.line("    @staticmethod");
            self.line(&format!("    def from_wire(node: Mapping[str, Any]) -> {}:", r.name));
            self.line("        \"\"\"Reads one node of an answer (`key` and `fields`).\"\"\"");
            self.line("        f = node.get(\"fields\")");
            self.line(&format!("        return {}(", r.name));
            self.line(&format!("            key={kname}.from_wire(node.get(\"key\")),"));
            for f in &slots.plain {
                let fd = node.field(&f.name).ok_or_else(|| format!("{}.{}", n.tpath, f.name))?;
                let cd = if f.shown == Shown::Masked { "v2.MASKED".to_string() } else { self.codec(n, &f.name, &fd.ty) };
                let call = if f.optional { "field_of" } else { "required" };
                self.line(&format!("            {}=v2.{call}(f, {}, {cd}),", id(&f.name), q(&f.name)));
            }
            for v in &slots.sums {
                self.line(&format!("            {}={}_from_wire(f),", id(&v.disc), snake(&format!("{}{}Case", r.name, pascal(&v.disc)))));
            }
            self.line("        )");
        }
        // Conditions (`where` / `after` of a write): the fields the profile shows plain, each a value or a `Cmp`.
        if let Some(r) = n.reads.first() {
            let slots = read_slots(n, r);
            let cond: Vec<_> = slots.plain.iter().filter(|f| f.shown == Shown::Plain).collect();
            if !cond.is_empty() {
                self.line("");
                self.line("");
                self.line("@dataclass(frozen=True, kw_only=True)");
                self.line(&format!("class {}Cond:", n.base));
                self.line(&format!(
                    "    \"\"\"A condition on a `{}` node (`where` or `after` of a write): the fields it shows, each a value or a `Cmp`.\"\"\"",
                    n.tpath
                ));
                self.line("");
                for f in &cond {
                    let fd = node.field(&f.name).ok_or_else(|| format!("{}.{}", n.tpath, f.name))?;
                    let t = self.ty(n, &f.name, &fd.ty);
                    self.line(&format!("    {}: {t} | v2.Cmp[{t}] | None = None", id(&f.name)));
                }
                self.line("");
                self.line("    def to_cond(self) -> dict[str, Any]:");
                self.line("        \"\"\"The condition object: a value means equal.\"\"\"");
                self.line("        m: dict[str, Any] = {}");
                for f in &cond {
                    let fd = node.field(&f.name).ok_or_else(|| format!("{}.{}", n.tpath, f.name))?;
                    let cd = self.codec(n, &f.name, &fd.ty);
                    self.line(&format!(
                        "        if self.{} is not None:\n            m[{}] = v2.cond_value(self.{}, {cd})",
                        id(&f.name),
                        q(&f.name),
                        id(&f.name)
                    ));
                }
                self.line("        return m");
            }
        }
        for (what, list, is_patch) in [("Draft", &n.draft, false), ("Patch", &n.patch, true)] {
            let Some(d) = list else { continue };
            let slots = write_slots(n, d, &what.to_lowercase()).map_err(|e| format!("--api 2 --lang python: {e}"))?;
            let name = format!("{}{what}", n.base);
            for (v, _) in &slots.sums {
                let granted = |f: &str| d.iter().any(|w| w.name == f).then_some(false);
                self.sum(n, node, &format!("{name}{}Case", pascal(&v.disc)), v, &granted, false)?;
            }
            self.line("");
            self.line("");
            self.line("@dataclass(frozen=True, kw_only=True)");
            self.line(&format!("class {name}:"));
            self.line(&if is_patch {
                format!("    \"\"\"The fields an update of `{}` may change (the profile's update grant); a member left out stays.\"\"\"", n.tpath)
            } else {
                format!("    \"\"\"The fields an insert of `{}` sets (the profile's insert grant).\"\"\"", n.tpath)
            });
            self.line("");
            if slots.plain.is_empty() && slots.sums.is_empty() {
                self.line("    pass");
            }
            for w in &slots.plain {
                let t = self.ty(n, &w.name, &node.field(&w.name).ok_or_else(|| format!("{}.{}", n.tpath, w.name))?.ty);
                if is_patch {
                    self.line(&format!("    {}: Change[{t}] = KEEP", id(&w.name)));
                } else if w.required {
                    self.line(&format!("    {}: {t}", id(&w.name)));
                } else {
                    self.line(&format!("    {}: {t} | None = None", id(&w.name)));
                }
            }
            for (v, req) in &slots.sums {
                let t = format!("{name}{}Case", pascal(&v.disc));
                if is_patch {
                    self.line(&format!("    {}: Change[{t}] = KEEP", id(&v.disc)));
                } else if *req {
                    self.line(&format!("    {}: {t}", id(&v.disc)));
                } else {
                    self.line(&format!("    {}: {t} | None = None", id(&v.disc)));
                }
            }
            let adds: Vec<&crate::codegen::v2::V2Write> = if is_patch {
                slots.plain.iter().filter(|w| node.field(&w.name).is_some_and(|f| matches!(f.ty, Type::Int { .. } | Type::Decimal { .. }))).copied().collect()
            } else {
                vec![]
            };
            // A field of the patch may have the name (OliviaDB/oliviadb#922).
            let patched: Vec<String> = d.iter().map(|w| id(&w.name)).collect();
            let add = |w: &str| super::names::distinct(format!("add_{}", id(w)), |m| patched.iter().any(|x| x == m));
            for w in &adds {
                let t = self.ty(n, &w.name, &node.field(&w.name).ok_or_else(|| format!("{}.{}", n.tpath, w.name))?.ty);
                self.line(&format!("    {}: {t} | None = None", add(&w.name)));
            }
            self.line("");
            if !adds.is_empty() {
                self.line("    def to_add(self) -> dict[str, Any]:");
                self.line(
                    "        \"\"\"The `add` object of the update: the amounts to add to numeric fields (the server adds them to the stored value).\"\"\"",
                );
                self.line("        m: dict[str, Any] = {}");
                for w in &adds {
                    let fd = node.field(&w.name).ok_or_else(|| format!("{}.{}", n.tpath, w.name))?;
                    let cd = self.codec(n, &w.name, &fd.ty);
                    self.line(&format!("        if self.{a} is not None:\n            m[{}] = {cd}.encode(self.{a})", q(&w.name), a = add(&w.name)));
                }
                self.line("        return m");
                self.line("");
            }
            self.line("    def to_fields(self) -> dict[str, Any]:");
            self.line(&if is_patch {
                "        \"\"\"The `fields` object of the update; clearing a required field is refused here, before any send.\"\"\"".to_string()
            } else {
                "        \"\"\"The `fields` object of the insert.\"\"\"".to_string()
            });
            self.line("        m: dict[str, Any] = {}");
            for w in &slots.plain {
                let fd = node.field(&w.name).ok_or_else(|| format!("{}.{}", n.tpath, w.name))?;
                let cd = self.codec(n, &w.name, &fd.ty);
                let (idn, qn) = (id(&w.name), q(&w.name));
                if is_patch {
                    self.line(&format!("        if isinstance(self.{idn}, Set):\n            m[{qn}] = {cd}.encode(self.{idn}.value)"));
                    if fd.optional {
                        self.line(&format!("        elif isinstance(self.{idn}, Clear):\n            m[{qn}] = None"));
                    } else {
                        self.line(&format!(
                            "        elif isinstance(self.{idn}, Clear):\n            raise v2.V2Error({})",
                            q(&format!("{}.{} is required and cannot be cleared", n.tpath, w.name))
                        ));
                    }
                } else if w.required {
                    self.line(&format!("        m[{qn}] = {cd}.encode(self.{idn})"));
                } else {
                    self.line(&format!("        if self.{idn} is not None:\n            m[{qn}] = {cd}.encode(self.{idn})"));
                }
            }
            for (v, req) in &slots.sums {
                let (idn, put) = (id(&v.disc), format!("{}_put", snake(&format!("{name}{}Case", pascal(&v.disc)))));
                if is_patch {
                    self.line(&format!("        if isinstance(self.{idn}, Set):\n            {put}(self.{idn}.value, m)"));
                    self.line(&format!(
                        "        elif isinstance(self.{idn}, Clear):\n            raise v2.V2Error({})",
                        q(&format!("{}.{} selects the case of a variant and cannot be cleared", n.tpath, v.disc))
                    ));
                } else if *req {
                    self.line(&format!("        {put}(self.{idn}, m)"));
                } else {
                    self.line(&format!("        if self.{idn} is not None:\n            {put}(self.{idn}, m)"));
                }
            }
            self.line("        return m");
        }
        Ok(())
    }
}

pub fn render(sc: &Schema, opts: &DslOptions) -> Result<Vec<(String, String)>, String> {
    let m = v2_model(sc, opts)?;
    let mut w = W { sc, m: &m, out: String::new() };
    w.line(&format!(
        "\"\"\"API 2 types of schema `{}`{}.\n\nGenerated by ``oliviadb codegen --lang python --api 2``: do not edit (design sdk-0.6).\n\"\"\"",
        super::python_doc(&m.schema),
        m.profile.as_ref().map(|p| format!(", profile `{}`", super::python_doc(p))).unwrap_or_else(|| ", the whole schema with every grant".into())
    ));
    w.line("");
    w.line("# ruff: noqa");
    w.line("from __future__ import annotations");
    w.line("");
    w.line("import datetime as dt");
    w.line("import decimal");
    w.line("from collections.abc import Mapping");
    w.line("from dataclasses import dataclass");
    w.line("from typing import Any, ClassVar, Literal, NoReturn");
    w.line("");
    w.line("from oliviadb import v2");
    w.line("from oliviadb.v2 import CLEAR, KEEP, Change, Clear, Keep, Masked, Ref, Set");
    // Declared conditions and index names are those of the same profile's model.
    let d = super::dsl::dsl_model(sc, opts)?;
    if d.nodes.iter().any(|x| !x.conditions.is_empty()) {
        w.line("from oliviadb.dsl import DeclaredCondition");
    }
    for n in &m.nodes {
        w.node(n)?;
        if let Some(x) = d.nodes.iter().find(|x| x.tpath == n.tpath && !x.conditions.is_empty()) {
            w.line("");
            w.line("");
            w.line(&format!("class {}Condition(DeclaredCondition):", n.base));
            w.line(&format!("    \"\"\"The conditions the schema declares on ``{}`` (``require=``, ``{}Condition.of``).\"\"\"", n.tpath, n.base));
            w.line("");
            for c in &x.conditions {
                w.line(&format!("    {} = {}", super::dsl_python::condition_member(c), q(c)));
            }
            w.line("");
            w.line("    @classmethod");
            w.line("    def node_type(cls) -> str:");
            w.line(&format!("        return {}", q(&n.tpath)));
        }
    }
    if !d.unique_indexes.is_empty() {
        w.line("");
        w.line("");
        for l in super::dsl_python::index_names(&d.unique_indexes) {
            w.line(&l);
        }
    }
    for f in m.finds(sc) {
        let args: Vec<String> = f.parts.iter().map(|(n, t)| format!("{}: {}", id(n), if *t == FindTy::Str { "str" } else { "int" })).collect();
        let keys: Vec<String> = f.parts.iter().map(|(n, _)| format!("str({})", id(n))).collect();
        let by: Vec<String> = f.parts.iter().map(|(n, _)| q(n)).collect();
        let tup = |l: &[String]| if l.len() == 1 { format!("({},)", l[0]) } else { format!("({})", l.join(", ")) };
        w.line("");
        w.line("");
        w.line(&format!("def {}({}) -> v2.Find[{}]:", f.snake_name(), args.join(", "), f.root));
        w.line(&format!(
            "    \"\"\"Asks `{}` by {} (the server chooses the index; `{}` serves it); the hits carry the record's root.\"\"\"",
            f.type_path,
            f.parts.iter().map(|p| format!("`{}`", super::python_doc(&p.0))).collect::<Vec<_>>().join(", "),
            super::python_doc(&f.index)
        ));
        w.line(&format!("    return v2.Find({}, {}, {}, {}.from_wire)", q(&f.type_path), tup(&by), tup(&keys), f.root));
    }
    w.subtrees(&subtrees(sc, opts, &m)?);
    let listings = m.listings(sc, opts)?;
    w.listings(&listings)?;
    w.includes(&m.includes(sc, &listings)?);
    w.watches(&m.watches(sc, opts)?);
    let file = match (opts.package.as_deref(), &m.profile) {
        (Some(p), _) => format!("{p}.py"),
        (None, Some(p)) => format!("{}_{}_v2.py", snake(&m.schema), snake(p)),
        (None, None) => format!("{}_admin_v2.py", snake(&m.schema)),
    };
    Ok(vec![(file, w.out)])
}
