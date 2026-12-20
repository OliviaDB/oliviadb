// SPDX-License-Identifier: Apache-2.0
//! API 2 typed code in Rust (design `sdk-0.6`, 4.1, 12): per node type the key, one read type
//! per distinct read shape (a field is plain, masked display text, or absent when the grant
//! hides it; optional is a separate fact), the draft of an insert and the patch of an update,
//! with their wire codecs from `oliviadb::v2`. What a write may set comes from the write grant
//! alone. Constructs the writer cannot yet make safe fail loudly and name the type.

use super::dsl::DslOptions;
use super::pascal;
use super::v2::{FindTy, Shown, V2Model, V2Node, V2Variant, v2_model};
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
            self.line(&format!("            _ => Err(WireError(format!(\"{}.{}: {{v}} is no member\"))),", n.tpath, f.0));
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
            self.line("}");
            self.line(&format!("impl {name} {{"));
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
    w.line("#![allow(clippy::all, dead_code, unused_imports, unused_variables)]");
    w.line("pub use oliviadb::dsl::{Date, Timestamp};");
    w.line("pub use oliviadb::v2::{self, Change, Decimal, Find, Masked, Ref, Wire, WireError};");
    w.line("use serde_json::{json, Map, Value};");
    for n in &m.nodes {
        w.node(n)?;
    }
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
        q(&crate_name),
        m.schema,
        opts.sdk.dependency()
    );
    Ok(vec![("Cargo.toml".into(), toml), ("src/lib.rs".into(), lib)])
}
