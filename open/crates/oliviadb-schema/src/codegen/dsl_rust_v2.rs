// SPDX-License-Identifier: Apache-2.0
//! API 2 typed code in Rust (design `sdk-0.6`, 4.1, 12): per node type the key, one read type
//! per distinct read shape (a field is plain, masked display text, or absent when the grant
//! hides it; optional is a separate fact), the draft of an insert and the patch of an update,
//! with their wire codecs from `oliviadb::v2`. What a write may set comes from the write grant
//! alone. Constructs the writer cannot yet make safe fail loudly and name the type.

use super::dsl::DslOptions;
use super::pascal;
use super::snake;
use super::v2::{FindTy, ListSource, Shown, V2Include, V2Listing, V2Model, V2Node, V2Variant, V2Watch, v2_model};
use super::v2_subtree::{V2Subtree, subtrees};
use crate::ir::{Schema, Type};
use std::fmt::Write;

fn q(s: &str) -> String {
    format!("{s:?}")
}

fn rid(s: &str) -> String {
    super::dsl_rust::id(s)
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

    fn base_of(&self, tpath: &str) -> Option<String> {
        self.m.nodes.iter().find(|n| n.tpath == tpath).map(|n| n.reads.first().map(|r| r.name.clone()).unwrap_or_else(|| n.base.clone()))
    }

    /// The model a reference names, or `()` when the generated code has none (a type the profile
    /// does not read).
    fn ref_target(&self, tpath: &str, target: &str) -> String {
        let mut cur = tpath.to_string();
        let mut rest = target;
        let mut up = false;
        while let Some(r) = rest.strip_prefix("../") {
            rest = r;
            cur = cur.rsplit_once('/').map(|x| x.0.to_string()).unwrap_or_default();
            up = true;
        }
        let full = if up { if cur.is_empty() { rest.to_string() } else { format!("{cur}/{rest}") } } else { rest.trim_start_matches('/').to_string() };
        self.base_of(&full).unwrap_or_else(|| "()".into())
    }

    fn ty(&self, n: &V2Node, field: &str, t: &Type) -> String {
        match t {
            Type::String { .. } | Type::Text => "String".into(),
            Type::Bytes(_) => "Vec<u8>".into(),
            Type::Int { bits, signed } => format!("{}{}", if *signed { "i" } else { "u" }, (*bits).max(8)),
            Type::Decimal { .. } => "Decimal".into(),
            Type::Date => "Date".into(),
            Type::Timestamp => "Timestamp".into(),
            Type::Bool => "bool".into(),
            Type::Float64 => "f64".into(),
            Type::Enum(_) => format!("{}{}", n.base, pascal(field)),
            Type::Ref { target, .. } => format!("Ref<{}>", self.ref_target(&n.tpath, target)),
        }
    }

    fn fty(&self, n: &V2Node, node: &crate::ir::NodeType, w: &str) -> Result<String, String> {
        Ok(self.ty(n, w, &node.field(w).ok_or_else(|| format!("{}.{w}", n.tpath))?.ty))
    }

    fn enums(&mut self, n: &V2Node) {
        let node = self.sc.node(&n.tpath).expect("node of the model");
        let mut seen: Vec<&str> = vec![];
        for f in node.all_fields().map(|f| (f.name.as_str(), &f.ty)).chain(node.key.iter().map(|k| (k.name.as_str(), &k.ty))) {
            let Type::Enum(members) = f.1 else { continue };
            if seen.contains(&f.0) {
                continue;
            }
            seen.push(f.0);
            let name = format!("{}{}", n.base, pascal(f.0));
            self.line(&format!("/// `{}.{}`: {}.", n.tpath, f.0, members.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", ")));
            self.line("#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]");
            self.line(&format!("pub enum {name} {{"));
            for m in members {
                self.line(&format!("    {},", pascal(&m.name)));
            }
            self.line("}");
            self.line(&format!("impl Wire for {name} {{"));
            self.line(&format!("    fn from_wire(v: &Value) -> Result<{name}, WireError> {{"));
            self.line("        match v.as_str() {");
            for m in members {
                self.line(&format!("            Some({}) => Ok({name}::{}),", q(&m.name), pascal(&m.name)));
            }
            // The names are literal text of the format string: a brace in one is doubled.
            let said = format!("{}.{}: ", n.tpath, f.0).replace('{', "{{").replace('}', "}}") + "{v} is no member";
            self.line(&format!("            _ => Err(WireError(format!({}))),", q(&said)));
            self.line("        }");
            self.line("    }");
            self.line("    fn to_wire(&self) -> Value {");
            self.line("        json!(match self {");
            for m in members {
                self.line(&format!("            {name}::{} => {},", pascal(&m.name), q(&m.name)));
            }
            self.line("        })");
            self.line("    }");
            self.line("}");
        }
    }

    /// The sum type of a variant: one case per group of discriminator values, each with the fields
    /// only that case has (`fields_of` says which of them this read, draft or patch carries and
    /// whether each is shown masked). Fields of different cases can never be set together.
    fn sum(
        &mut self,
        n: &V2Node,
        node: &crate::ir::NodeType,
        name: &str,
        v: &V2Variant,
        fields_of: &dyn Fn(&str) -> Option<bool>,
        read: bool,
    ) -> Result<(), String> {
        let disc = format!("{}{}", n.base, pascal(&v.disc));
        self.line(&format!("/// The `{}` variant of `{}`: the fields of the case its `{}` selects.", v.disc, n.tpath, v.disc));
        self.line("#[derive(Debug, Clone, PartialEq)]");
        self.line(&format!("pub enum {name} {{"));
        for c in &v.cases {
            self.line(&format!("    {} {{", c.name));
            if c.values.len() > 1 {
                self.line(&format!("        kind: {disc},"));
            }
            for f in c.fields.iter().filter(|f| fields_of(f).is_some()) {
                let masked = fields_of(f) == Some(true);
                let fd = node.field(f).ok_or_else(|| format!("{}.{f}", n.tpath))?;
                let t = if masked { "Masked".to_string() } else { self.ty(n, f, &fd.ty) };
                self.line(&format!("        {}: {},", rid(f), if fd.optional { format!("Option<{t}>") } else { t }));
            }
            self.line("    },");
        }
        self.line("}");
        self.line(&format!("impl {name} {{"));
        if read {
            self.line("    /// Reads the case the discriminator selects, and only its fields.");
            self.line("    pub fn from_wire(fields: &Value) -> Result<Self, WireError> {");
            self.line(&format!("        let d: {disc} = v2::wire::required(fields, {})?;", q(&v.disc)));
            self.line("        match d {");
            for c in &v.cases {
                let pat = c.values.iter().map(|x| format!("{disc}::{}", pascal(x))).collect::<Vec<_>>().join(" | ");
                let bind = if c.values.len() > 1 { "d @ (" } else { "" };
                let end = if c.values.len() > 1 { ")" } else { "" };
                self.line(&format!("            {bind}{pat}{end} => Ok({name}::{} {{", c.name));
                if c.values.len() > 1 {
                    self.line("                kind: d,");
                }
                for f in c.fields.iter().filter(|f| fields_of(f).is_some()) {
                    let fd = node.field(f).ok_or_else(|| format!("{}.{f}", n.tpath))?;
                    let call = if fd.optional { "field" } else { "required" };
                    self.line(&format!("                {}: v2::wire::{call}(fields, {})?,", rid(f), q(f)));
                }
                self.line("            }),");
            }
            self.line("        }");
            self.line("    }");
        }
        if read {
            self.line("}");
            return Ok(());
        }
        self.line("    /// Puts the discriminator and the fields of the case into a `fields` object.");
        self.line("    pub fn put(&self, m: &mut Map<String, Value>) {");
        self.line("        match self {");
        for c in &v.cases {
            let names: Vec<String> = c.fields.iter().filter(|f| fields_of(f).is_some()).map(|f| rid(f)).collect();
            let pat = if c.values.len() > 1 { "kind, ".to_string() } else { String::new() };
            self.line(&format!("            {name}::{} {{ {pat}{} }} => {{", c.name, if names.is_empty() { "..".to_string() } else { names.join(", ") }));
            if c.values.len() > 1 {
                self.line(&format!("                m.insert({}.into(), kind.to_wire());", q(&v.disc)));
            } else {
                self.line(&format!("                m.insert({}.into(), json!({}));", q(&v.disc), q(&c.values[0])));
            }
            for f in c.fields.iter().filter(|f| fields_of(f) == Some(false)) {
                let fd = node.field(f).ok_or_else(|| format!("{}.{f}", n.tpath))?;
                if fd.optional {
                    self.line(&format!("                if let Some(x) = {} {{ m.insert({}.into(), x.to_wire()); }}", rid(f), q(f)));
                } else {
                    self.line(&format!("                m.insert({}.into(), {}.to_wire());", q(f), rid(f)));
                }
            }
            self.line("            }");
        }
        self.line("        }");
        self.line("    }");
        self.line("}");
        Ok(())
    }

    /// The field handles of a listed read type: what `sum`, `min`, `max` and `group_by` take.
    fn fields(&mut self, n: &V2Node, read: &str) -> Result<(), String> {
        let node = self.sc.node(&n.tpath).ok_or_else(|| format!("no type {}", n.tpath))?;
        let r = n.reads.iter().find(|r| r.name == read).ok_or_else(|| format!("no read {read}"))?;
        let shown: Vec<_> = r.fields.iter().filter(|f| f.shown == Shown::Plain).filter_map(|f| node.field(&f.name)).collect();
        if shown.is_empty() {
            return Ok(());
        }
        self.line(&format!("/// The fields of `{}` that the totals of a listing take (`Db::sum`, `Db::group_by`).", n.tpath));
        self.line(&format!("pub struct {read}Fields;"));
        self.line(&format!("impl {read}Fields {{"));
        for f in shown {
            let kind = match f.ty {
                Type::Int { .. } | Type::Decimal { .. } => "SumField",
                Type::Float64 | Type::String { .. } | Type::Text | Type::Date | Type::Timestamp => "OrderField",
                _ => "GroupField",
            };
            let t = self.ty(n, &f.name, &f.ty);
            self.line(&format!("    pub fn {}() -> v2::{kind}<{read}, {t}> {{\n        v2::Field::new({})\n    }}", rid(&f.name), q(&f.name)));
        }
        self.line("}");
        Ok(())
    }

    /// The listing functions (`spec/sdk-dsl.md` 3.2), what their `from` and `to` take.
    fn listings(&mut self, listings: &[V2Listing]) -> Result<(), String> {
        let node_of = |base: &str| self.m.nodes.iter().find(|n| n.base == base).ok_or_else(|| format!("no read of {base}"));
        let mut bounded: Vec<&str> = vec![];
        for l in listings {
            let ListSource::Child { base, key, .. } = &l.source else { continue };
            if key.is_empty() || bounded.contains(&base.as_str()) {
                continue;
            }
            bounded.push(base);
            let n = node_of(base)?;
            let names: Vec<String> = key.iter().map(|k| q(&k.0)).collect();
            let target = if key.len() == 1 {
                format!("{base}Key")
            } else {
                self.line(&format!("/// The leading key parts of a `{}` node, a `from` or `to` of its listings.", n.tpath));
                self.line("#[derive(Debug, Clone, PartialEq)]");
                self.line(&format!("pub struct {base}Bound {{"));
                for (i, (k, t)) in key.iter().enumerate() {
                    let t = self.ty(n, k, t);
                    self.line(&if i == 0 { format!("    pub {}: {t},", rid(k)) } else { format!("    pub {}: Option<{t}>,", rid(k)) });
                }
                self.line("}");
                format!("{base}Bound")
            };
            self.line(&format!("impl v2::listing::Bound for {target} {{"));
            self.line("    fn text(&self) -> oliviadb::Result<String> {");
            if key.len() == 1 {
                self.line(&format!("        v2::listing::key_bound(&self.to_wire(), &[{}])", names.join(", ")));
            } else {
                self.line("        let mut m = Map::new();");
                for (i, (k, _)) in key.iter().enumerate() {
                    self.line(&if i == 0 {
                        format!("        m.insert({}.into(), self.{}.to_wire());", q(k), rid(k))
                    } else {
                        format!("        if let Some(x) = &self.{} {{\n            m.insert({}.into(), x.to_wire());\n        }}", rid(k), q(k))
                    });
                }
                self.line(&format!("        v2::listing::key_bound(&Value::Object(m), &[{}])", names.join(", ")));
            }
            self.line("    }");
            self.line("}");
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
            let cond = l.cond.as_ref().map_or("std::convert::Infallible".to_string(), |b| format!("{b}Cond"));
            let name = l.snake_name();
            match &l.source {
                ListSource::Child { parents, leaf, base, key } => {
                    let params: Vec<(String, String)> = parents.iter().map(|p| (rid(&snake(p)), format!("{p}Key"))).collect();
                    let args = params.iter().map(|(n, t)| format!("{n}: &{t}")).collect::<Vec<_>>().join(", ");
                    let bound = match key.len() {
                        0 => "std::convert::Infallible".to_string(),
                        1 => format!("{base}Key"),
                        _ => format!("{base}Bound"),
                    };
                    let parents = params.iter().map(|p| p.0.as_str()).collect::<Vec<_>>().join(", ");
                    self.line(&format!("/// Lists `{leaf}`, in key order."));
                    self.line(&format!("pub fn {name}({args}) -> v2::Listing<{}, {bound}, {cond}> {{", l.read));
                    let limit = l.limit.map_or(String::new(), |n| format!(".grant_limit({})", n.min(1000)));
                    self.line(&format!(
                        "    v2::Listing::nodes(v2::listing::child_path(&[{parents}], {}), {}::from_wire, {}){limit}",
                        q(leaf),
                        l.read,
                        l.as_of
                    ));
                    self.line("}");
                }
                ListSource::Index { index, on, leading, bound } => {
                    let n = self.m.nodes.iter().find(|n| n.tpath == *on).map_or_else(|| node_of(&l.read), Ok)?;
                    let args = leading.iter().map(|(k, t)| format!("{}: &{}", rid(k), self.ty(n, k, t))).collect::<Vec<_>>().join(", ");
                    let key = leading.iter().map(|(k, _)| format!("v2::listing::Bound::text({}).unwrap_or_default()", rid(k))).collect::<Vec<_>>().join(", ");
                    let bt = self.ty(n, &bound.0, &bound.1);
                    self.line(&format!("/// The entries of the index `{index}`, in its order; `from` and `to` bound `{}`.", bound.0));
                    self.line(&format!("pub fn {name}({args}) -> v2::Listing<v2::FindHit<{}>, {bt}, {cond}> {{", l.read));
                    self.line(&format!("    v2::Listing::hits({}, &[{key}], {}::from_wire, {})", q(index), l.read, l.as_of));
                    self.line("}");
                }
            }
        }
        Ok(())
    }

    /// The watches (`spec/sdk-dsl.md` 3.8): the enum of the changed reads and the function of each.
    fn watches(&mut self, all: &[V2Watch]) {
        for w in all {
            let name = format!("{}Change", w.base);
            self.line("");
            self.line(&format!("/// The node of a change under a watched `{}` (`before` and `after`).", w.tpath));
            self.line("#[derive(Debug, Clone, PartialEq)]");
            self.line(&format!("pub enum {name} {{"));
            for t in &w.types {
                self.line(&format!("    {}({}),", t.base, t.read));
            }
            self.line("}");
            self.line(&format!("impl oliviadb::dsl::AnyModel for {name} {{"));
            self.line("    fn from_any(r: &oliviadb::dsl::Raw) -> oliviadb::Result<Self> {");
            self.line("        let decode = |e: WireError| oliviadb::Error::Decode(e.0);");
            self.line("        match r.v[\"type\"].as_str() {");
            for t in &w.types {
                self.line(&format!("            Some({}) => {}::from_wire(r.v).map(Self::{}).map_err(decode),", q(&t.leaf), t.read, t.base));
            }
            self.line(&format!("            t => Err(oliviadb::Error::Decode(format!(\"a change of type {{t:?}} under {}\"))),", w.tpath));
            self.line("        }");
            self.line("    }");
            self.line("}");
            let params: Vec<(String, &String)> = w.levels.iter().map(|(_, base)| (rid(&snake(base)), base)).collect();
            let args = params.iter().map(|(n, base)| format!("{n}: Option<&{base}Key>")).collect::<Vec<_>>().join(", ");
            let levels = w
                .levels
                .iter()
                .zip(&params)
                .map(|((leaf, _), (n, _))| format!("({}, {n}.map(|k| k as &dyn v2::db::NodeKey))", q(leaf)))
                .collect::<Vec<_>>()
                .join(", ");
            self.line(&format!("/// Watches `{}` and what is under it; `None` is any node of that level. For `Db::changes`.", w.tpath));
            self.line(&format!("pub fn {}({args}) -> v2::Watching<{name}> {{", w.snake_name()));
            self.line(&format!("    v2::watching(&[{levels}])"));
            self.line("}");
        }
    }

    /// The includes (`spec/sdk-dsl.md` 3.7), a unit struct of them per listed type.
    fn includes(&mut self, all: &[V2Include]) {
        for (n, i) in all.iter().enumerate() {
            if n == 0 || all[n - 1].base != i.base {
                self.line("");
                self.line(&format!("/// The references a page of `{}` can be read with (`Db::include`, spec `sdk-dsl.md` 3.7).", i.base));
                self.line(&format!("pub struct {}Include;", i.base));
                self.line(&format!("impl {}Include {{", i.base));
            }
            let f = rid(&snake(&i.field));
            let text = if i.optional { format!("m.{f}.as_ref().map(|r| r.text())") } else { format!("Some(m.{f}.text())") };
            self.line(&format!("    pub fn {f}() -> v2::Include<{}, {}> {{", i.read, i.target_read));
            self.line(&format!("        v2::Include::new({}, |m| {text}, {}::from_wire)", q(&i.target), i.target_read));
            self.line("    }");
            if all.get(n + 1).is_none_or(|x| x.base != i.base) {
                self.line("}");
            }
        }
    }

    /// The subtree types (`spec/sdk-dsl.md` 3.6), what `Db::get_tree` reads.
    fn subtrees(&mut self, all: &[V2Subtree]) {
        for t in all {
            self.line("");
            self.line(&format!("/// A `{}` node with what the profile may see under it (`Db::get_tree`).", t.tpath));
            self.line("#[derive(Debug, Clone, PartialEq)]");
            self.line(&format!("pub struct {} {{", t.name));
            self.line(&format!("    pub node: {},", t.read));
            for c in &t.children {
                self.line(&format!("    pub {}: Vec<{}>,", rid(&snake(&c.member)), c.ty));
            }
            self.line("}");
            self.line(&format!("impl {} {{", t.name));
            self.line("    /// Reads one node of a tree answer (`key`, `fields` and `children`).");
            self.line("    pub fn from_wire(node: &Value) -> Result<Self, WireError> {");
            self.line(&format!("        Ok({} {{", t.name));
            self.line(&format!("            node: {}::from_wire(node)?,", t.read));
            for c in &t.children {
                self.line(&format!("            {}: v2::db::under(node, {}, {}::from_wire)?,", rid(&snake(&c.member)), q(&c.leaf), c.ty));
            }
            self.line("        })");
            self.line("    }");
            self.line("}");
        }
    }

    fn node(&mut self, n: &V2Node) -> Result<(), String> {
        let node = self.sc.node(&n.tpath).ok_or_else(|| format!("no type {}", n.tpath))?;
        // A field of a variant's case exists only in that case: it is optional in every read, draft and
        // patch (the server checks the case, `spec/schema.md` 4.4); the discriminator is an ordinary enum.
        let in_case = |f: &str| n.variants.iter().any(|v| v.is_case_field(f));
        let disc_of = |f: &str| n.variants.iter().find(|v| v.disc == f);
        if node.key.iter().any(|k| matches!(k.ty, Type::Float64)) {
            return Err(format!("--api 2 --lang rust: {} has a floating-point key part", n.tpath));
        }
        self.line(&format!("// ---- {} ----", n.tpath));
        self.enums(n);
        // Key.
        let kname = format!("{}Key", n.base);
        let twins = !matches!(node.twins, crate::ir::Twins::Unique);
        self.line(&format!("/// The key of a `{}` node.", n.tpath));
        self.line("#[derive(Debug, Clone, PartialEq)]");
        self.line(&format!("pub struct {kname} {{"));
        for k in &node.key {
            self.line(&format!("    pub {}: {},", rid(&k.name), self.ty(n, &k.name, &k.ty)));
        }
        if twins {
            self.line("    /// The ordinal of a twin (`~` in paths), when the server named one.");
            self.line("    pub ordinal: Option<String>,");
        }
        self.line("}");
        self.line(&format!("impl {kname} {{"));
        self.line("    /// Reads the `key` object of a node.");
        self.line("    pub fn from_wire(key: &Value) -> Result<Self, WireError> {");
        self.line(&format!("        Ok({kname} {{"));
        for k in &node.key {
            self.line(&format!("            {}: v2::wire::required(key, {})?,", rid(&k.name), q(&k.name)));
        }
        if twins {
            self.line("            ordinal: key.get(\"~\").and_then(|o| o.as_str()).map(String::from),");
        }
        self.line("        })");
        self.line("    }");
        self.line("    /// The `key` object.");
        self.line("    pub fn to_wire(&self) -> Value {");
        self.line("        let mut m = Map::new();");
        for k in &node.key {
            self.line(&format!("        m.insert({}.into(), self.{}.to_wire());", q(&k.name), rid(&k.name)));
        }
        if twins {
            self.line("        if let Some(o) = &self.ordinal { m.insert(\"~\".into(), json!(o)); }");
        }
        self.line("        Value::Object(m)");
        self.line("    }");
        self.line("}");
        self.line(&format!("impl v2::db::NodeKey for {kname} {{"));
        self.line("    fn tpath(&self) -> &'static str {");
        self.line(&format!("        {}", q(&n.tpath)));
        self.line("    }");
        self.line("    fn to_wire(&self) -> Value {");
        self.line(&format!("        {kname}::to_wire(self)"));
        self.line("    }");
        if node.key.len() > 1 {
            // The order the schema declares; a JSON object is sorted by name.
            let list: Vec<String> = node.key.iter().map(|k| format!("{}.into()", q(&k.name))).collect();
            self.line("    fn names(&self) -> Vec<String> {");
            self.line(&format!("        vec![{}]", list.join(", ")));
            self.line("    }");
        }
        self.line("}");
        let names: Vec<String> = node.key.iter().map(|k| q(&k.name)).collect();
        self.line(&format!("impl {kname} {{"));
        self.line("    /// The key's type (path and part names): `Db::insert_auto` takes it for a type whose last key part the server assigns.");
        self.line(&format!("    pub const TYPE: v2::db::KeyType<{kname}> = v2::db::KeyType::new({}, &[{}]);", q(&n.tpath), names.join(", ")));
        self.line("}");
        // What the profile grants on the type: the write calls ask for these (`spec/sdk-dsl.md` 3).
        for (granted, marker) in [(n.draft.is_some(), "CanInsert"), (n.patch.is_some(), "CanUpdate"), (n.delete, "CanDelete"), (n.may_put(), "CanPut")] {
            if granted {
                self.line(&format!("impl v2::db::{marker} for {kname} {{}}"));
            }
        }
        // `Ref::to` takes this key for a `ref` field whose type is this node's read.
        if n.reads.iter().any(|r| r.name == n.base) {
            self.line(&format!("impl v2::db::RefTo<{}> for {kname} {{}}", n.base));
        }
        // Reads.
        for r in &n.reads {
            let shown: Vec<_> = r.fields.iter().filter(|f| f.shown != Shown::Hidden).collect();
            let hidden: Vec<&str> = r.fields.iter().filter(|f| f.shown == Shown::Hidden).map(|f| f.name.as_str()).collect();
            self.line(&format!(
                "/// `{}` as the read of {} shows it{}.",
                n.tpath,
                r.sources.iter().map(|s| format!("{s:?}").to_lowercase()).collect::<Vec<_>>().join(", "),
                if hidden.is_empty() { String::new() } else { format!("; hidden by the grant: {}", hidden.join(", ")) }
            ));
            self.line("#[derive(Debug, Clone, PartialEq)]");
            self.line(&format!("pub struct {} {{", r.name));
            self.line(&format!("    pub key: {kname},"));
            let plain: Vec<_> = shown.iter().filter(|f| !in_case(&f.name) && !(f.shown == Shown::Plain && disc_of(&f.name).is_some())).collect();
            let sums: Vec<&V2Variant> = n.variants.iter().filter(|v| shown.iter().any(|f| f.name == v.disc && f.shown == Shown::Plain)).collect();
            for f in &plain {
                let t = if f.shown == Shown::Masked {
                    "Masked".to_string()
                } else {
                    let fd = node.field(&f.name).ok_or_else(|| format!("{}.{}", n.tpath, f.name))?;
                    self.ty(n, &f.name, &fd.ty)
                };
                if f.shown == Shown::Masked {
                    self.line("    /// Display text only: never a value of the plain type.");
                }
                self.line(&format!("    pub {}: {},", rid(&f.name), if f.optional { format!("Option<{t}>") } else { t }));
            }
            for v in &sums {
                self.line(&format!("    pub {}: {}{}Case,", rid(&v.disc), r.name, pascal(&v.disc)));
            }
            self.line("}");
            for v in &sums {
                let shown_of = |f: &str| {
                    r.fields.iter().find(|x| x.name == f).and_then(|x| match x.shown {
                        Shown::Plain => Some(false),
                        Shown::Masked => Some(true),
                        Shown::Hidden => None,
                    })
                };
                self.sum(n, node, &format!("{}{}Case", r.name, pascal(&v.disc)), v, &shown_of, true)?;
            }
            self.line(&format!("impl {} {{", r.name));
            self.line("    /// Reads one node of an answer (`key` and `fields`).");
            self.line("    pub fn from_wire(node: &Value) -> Result<Self, WireError> {");
            self.line("        let fields = &node[\"fields\"];");
            self.line(&format!("        Ok({} {{", r.name));
            self.line(&format!("            key: {kname}::from_wire(&node[\"key\"])?,"));
            for f in &plain {
                let call = if f.optional { "field" } else { "required" };
                self.line(&format!("            {}: v2::wire::{call}(fields, {})?,", rid(&f.name), q(&f.name)));
            }
            for v in &sums {
                self.line(&format!("            {}: {}{}Case::from_wire(fields)?,", rid(&v.disc), r.name, pascal(&v.disc)));
            }
            self.line("        })");
            self.line("    }");
            self.line("}");
        }
        // Conditions (`where` / `after` of a write): the fields the profile shows plain, each a `Cmp`.
        if let Some(r) = n.reads.first() {
            let shown: Vec<_> =
                r.fields.iter().filter(|f| f.shown == Shown::Plain && !n.variants.iter().any(|v| v.is_case_field(&f.name) || v.disc == f.name)).collect();
            if !shown.is_empty() {
                self.line(&format!("/// A condition on a `{}` node (`where` or `after` of a write): the fields it shows, each a `Cmp` or none.", n.tpath));
                self.line("#[derive(Debug, Clone, PartialEq, Default)]");
                self.line(&format!("pub struct {}Cond {{", n.base));
                for f in &shown {
                    let t = self.ty(n, &f.name, &node.field(&f.name).ok_or_else(|| format!("{}.{}", n.tpath, f.name))?.ty);
                    self.line(&format!("    pub {}: Option<v2::db::Cmp<{t}>>,", rid(&f.name)));
                }
                self.line("}");
                self.line(&format!("impl v2::db::Cond for {}Cond {{", n.base));
                self.line("    fn to_cond(&self) -> Map<String, Value> {");
                self.line("        let mut m = Map::new();");
                for f in &shown {
                    self.line(&format!("        if let Some(c) = &self.{} {{ m.insert({}.into(), c.to_wire()); }}", rid(&f.name), q(&f.name)));
                }
                self.line("        m");
                self.line("    }");
                self.line("}");
            }
        }
        // Draft and patch.
        for (what, list, is_patch) in [("Draft", &n.draft, false), ("Patch", &n.patch, true)] {
            let Some(d) = list else { continue };
            for v in &n.variants {
                if v.cases.iter().any(|c| c.fields.iter().any(|f| d.iter().any(|w| &w.name == f))) && !d.iter().any(|w| w.name == v.disc) {
                    return Err(format!(
                        "--api 2 --lang rust: {}: the {} grant covers fields of variant `{}` but not the discriminator",
                        n.tpath,
                        what.to_lowercase(),
                        v.disc
                    ));
                }
            }
            let name = format!("{}{what}", n.base);
            let plain: Vec<_> = d.iter().filter(|w| !in_case(&w.name) && disc_of(&w.name).is_none()).collect();
            let sums: Vec<(&V2Variant, bool)> = n.variants.iter().filter_map(|v| d.iter().find(|w| w.name == v.disc).map(|w| (v, w.required))).collect();
            for (v, _) in &sums {
                let granted = |f: &str| d.iter().any(|w| w.name == f).then_some(false);
                self.sum(n, node, &format!("{name}{}Case", pascal(&v.disc)), v, &granted, false)?;
            }
            if is_patch {
                self.line(&format!("/// The fields an update of `{}` may change (the profile's update grant); the rest stay.", n.tpath));
                self.line("#[derive(Debug, Clone, PartialEq, Default)]");
            } else {
                self.line(&format!("/// The fields an insert of `{}` sets (the profile's insert grant).", n.tpath));
                self.line("#[derive(Debug, Clone, PartialEq)]");
            }
            self.line(&format!("pub struct {name} {{"));
            for w in &plain {
                let t = self.fty(n, node, &w.name)?;
                let t = if is_patch {
                    format!("Change<{t}>")
                } else if w.required {
                    t
                } else {
                    format!("Option<{t}>")
                };
                self.line(&format!("    pub {}: {t},", rid(&w.name)));
            }
            for (v, req) in &sums {
                let t = format!("{name}{}Case", pascal(&v.disc));
                let t = if is_patch {
                    format!("Change<{t}>")
                } else if *req {
                    t
                } else {
                    format!("Option<{t}>")
                };
                self.line(&format!("    pub {}: {t},", rid(&v.disc)));
            }
            let adds: Vec<&crate::codegen::v2::V2Write> = if is_patch {
                plain.iter().filter(|w| node.field(&w.name).is_some_and(|f| matches!(f.ty, Type::Int { .. } | Type::Decimal { .. }))).copied().collect()
            } else {
                vec![]
            };
            // A field of the patch may have the name (OliviaDB/oliviadb#922).
            let patched: Vec<String> = d.iter().map(|w| rid(&w.name)).collect();
            let add = |w: &str| super::names::distinct(format!("add_{}", rid(w)), |m| patched.iter().any(|x| x == m));
            for w in &adds {
                let t = self.ty(n, &w.name, &node.field(&w.name).ok_or_else(|| format!("{}.{}", n.tpath, w.name))?.ty);
                self.line(&format!("    /// Add this amount to `{}` (the server adds it to the stored value).", w.name));
                self.line(&format!("    pub {}: Option<{t}>,", add(&w.name)));
            }
            self.line("}");
            self.line(&format!("impl {name} {{"));
            if !adds.is_empty() {
                self.line("    /// The `add` object of the update: the amounts to add to numeric fields.");
                self.line("    pub fn to_add(&self) -> Map<String, Value> {");
                self.line("        let mut m = Map::new();");
                for w in &adds {
                    self.line(&format!("        if let Some(x) = &self.{} {{ m.insert({}.into(), x.to_wire()); }}", add(&w.name), q(&w.name)));
                }
                self.line("        m");
                self.line("    }");
            }
            if is_patch {
                self.line("    /// The `fields` object of the update; clearing a required field is refused here, before any send.");
                self.line("    pub fn to_fields(&self) -> Result<Map<String, Value>, WireError> {");
                self.line("        let mut m = Map::new();");
                for w in &plain {
                    let id = rid(&w.name);
                    let optional = node.field(&w.name).is_some_and(|x| x.optional);
                    self.line(&format!("        match &self.{id} {{"));
                    self.line(&format!("            Change::Set(x) => {{ m.insert({}.into(), x.to_wire()); }}", q(&w.name)));
                    if optional {
                        self.line(&format!("            Change::Clear => {{ m.insert({}.into(), Value::Null); }}", q(&w.name)));
                    } else {
                        self.line(&format!(
                            "            Change::Clear => return Err(WireError({}.into())),",
                            q(&format!("{}.{} is required and cannot be cleared", n.tpath, w.name))
                        ));
                    }
                    self.line("            Change::Keep => {}");
                    self.line("        }");
                }
                for (v, _) in &sums {
                    let id = rid(&v.disc);
                    self.line(&format!("        match &self.{id} {{"));
                    self.line("            Change::Set(x) => x.put(&mut m),");
                    self.line(&format!(
                        "            Change::Clear => return Err(WireError({}.into())),",
                        q(&format!("{}.{} selects the case of a variant and cannot be cleared", n.tpath, v.disc))
                    ));
                    self.line("            Change::Keep => {}");
                    self.line("        }");
                }
                self.line("        Ok(m)");
            } else {
                self.line("    /// The `fields` object of the insert.");
                self.line("    pub fn to_fields(&self) -> Map<String, Value> {");
                self.line("        let mut m = Map::new();");
                for w in &plain {
                    let id = rid(&w.name);
                    if w.required {
                        self.line(&format!("        m.insert({}.into(), self.{id}.to_wire());", q(&w.name)));
                    } else {
                        self.line(&format!("        if let Some(x) = &self.{id} {{ m.insert({}.into(), x.to_wire()); }}", q(&w.name)));
                    }
                }
                for (v, req) in &sums {
                    let id = rid(&v.disc);
                    if *req {
                        self.line(&format!("        self.{id}.put(&mut m);"));
                    } else {
                        self.line(&format!("        if let Some(x) = &self.{id} {{ x.put(&mut m); }}"));
                    }
                }
                self.line("        m");
            }
            self.line("    }");
            self.line("}");
            let role = if is_patch { "Patch" } else { "Draft" };
            self.line(&format!("impl v2::db::{role} for {name} {{"));
            self.line(&format!("    type Key = {kname};"));
            self.line("}");
            self.line(&format!("impl v2::db::Fields for {name} {{"));
            self.line("    fn to_fields(&self) -> Result<Map<String, Value>, WireError> {");
            self.line(&if is_patch { format!("        {name}::to_fields(self)") } else { format!("        Ok({name}::to_fields(self))") });
            self.line("    }");
            if !adds.is_empty() {
                self.line("    fn to_add(&self) -> Map<String, Value> {");
                self.line(&format!("        {name}::to_add(self)"));
                self.line("    }");
            }
            self.line("}");
        }
        Ok(())
    }
}

pub fn render(sc: &Schema, opts: &DslOptions) -> Result<Vec<(String, String)>, String> {
    let m = v2_model(sc, opts)?;
    let crate_name = match (opts.package.as_deref(), &m.profile) {
        (Some(p), _) => p.to_string(),
        (None, Some(p)) => format!("{}-{}-v2", m.schema, p.replace('_', "-")),
        (None, None) => format!("{}-admin-v2", m.schema),
    };
    let mut w = W { sc, m: &m, out: String::new() };
    w.line("// Generated by `oliviadb codegen --lang rust --api 2`: do not edit (design sdk-0.6).");
    let _ = writeln!(
        w.out,
        "//! API 2 types of schema `{}`{}.",
        m.schema,
        m.profile.as_ref().map(|p| format!(", profile `{p}`")).unwrap_or_else(|| ", the whole schema with every grant".into())
    );
    w.line("#![allow(clippy::all, dead_code, non_camel_case_types, non_snake_case, non_upper_case_globals, unused_imports, unused_variables)]");
    w.line("pub use oliviadb::dsl::{Date, Timestamp};");
    w.line("pub use oliviadb::v2::{self, Change, Decimal, Find, Masked, Ref, Wire, WireError};");
    w.line("use serde_json::{json, Map, Value};");
    // Declared conditions and index names are those of the same profile's model.
    let d = super::dsl::dsl_model(sc, opts)?;
    for n in &m.nodes {
        w.node(n)?;
        if let Some(x) = d.nodes.iter().find(|x| x.tpath == n.tpath && !x.conditions.is_empty()) {
            w.out.push_str(&super::dsl_rust::condition_enum(&n.base, &n.tpath, &x.conditions));
        }
    }
    w.out.push_str(&super::dsl_rust::index_names(&d.unique_indexes));
    w.subtrees(&subtrees(sc, opts, &m)?);
    let listings = m.listings(sc, opts)?;
    w.listings(&listings)?;
    w.includes(&m.includes(sc, &listings)?);
    w.watches(&m.watches(sc, opts)?);
    for f in m.finds(sc) {
        let args: Vec<String> = f
            .parts
            .iter()
            .map(|(n, t)| {
                let ty = match t {
                    FindTy::Str => "&str".to_string(),
                    FindTy::Int { bits, signed } => format!("{}{}", if *signed { "i" } else { "u" }, (*bits).max(8)),
                };
                format!("{}: {ty}", rid(n))
            })
            .collect();
        let keys: Vec<String> = f.parts.iter().map(|(n, _)| format!("{}.to_string()", rid(n))).collect();
        let by: Vec<String> = f.parts.iter().map(|(n, _)| q(n)).collect();
        w.line(&format!(
            "/// Asks `{}` by {} (the server chooses the index; `{}` serves it); the hits carry the record's root.",
            f.type_path,
            f.parts.iter().map(|p| format!("`{}`", p.0)).collect::<Vec<_>>().join(", "),
            f.index
        ));
        w.line(&format!("pub fn {}({}) -> v2::Find<{}> {{", f.snake_name(), args.join(", "), f.root));
        w.line(&format!("    v2::Find::new({}, &[{}], vec![{}], {}::from_wire)", q(&f.type_path), by.join(", "), keys.join(", "), f.root));
        w.line("}");
    }
    let lib = w.out;
    let toml = format!(
        "[package]\nname = {}\nversion = \"0.0.0\"\nedition = \"2021\"\npublish = false\ndescription = \"API 2 types of schema {} (generated by oliviadb codegen)\"\n\n[dependencies]\noliviadb = {{ {} }}\nserde_json = \"1\"\n",
        q(&if opts.package.is_some() { crate_name.clone() } else { super::dsl_rust::cargo_name(&crate_name) }),
        super::dsl_rust::toml_text(&m.schema),
        opts.sdk.dependency()
    );
    Ok(vec![("Cargo.toml".into(), toml), ("src/lib.rs".into(), lib)])
}
