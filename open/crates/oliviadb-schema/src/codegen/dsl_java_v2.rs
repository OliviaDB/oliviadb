// SPDX-License-Identifier: Apache-2.0
//! API 2 typed code in Java (design `sdk-0.6`, 4.1, 12): one final class holds, per node type, the
//! key, one read record per distinct read shape (a field is plain, `Masked`, or absent when the grant
//! hides it; optional is a separate fact, `Optional`), the draft of an insert and the patch of an
//! update, with their wire codecs from `com.oliviadb.client.v2`. A `variant` is a sealed interface
//! with one record per case, so the fields of one case are never read or written with those of
//! another. What a write may set comes from the write grant alone. Constructs the writer cannot make
//! safe fail loudly and name the type.

use super::dsl::DslOptions;
use super::dsl_java::id;
use super::pascal;
use super::snake;
use super::v2::{FindTy, Shown, V2Model, V2Node, V2Variant, read_case_field, read_slots, v2_model, write_slots};
use crate::ir::{NodeType, Schema, Type};

fn q(s: &str) -> String {
    format!("{s:?}")
}

fn member(s: &str) -> String {
    let n = snake(s).to_ascii_uppercase();
    if n.chars().next().is_some_and(|c| c.is_ascii_digit()) { format!("_{n}") } else { n }
}

struct W<'a> {
    sc: &'a Schema,
    m: &'a V2Model,
    out: String,
}

/// 0: `Integer`, 1: `Long`, 2: `BigInteger`.
fn int_kind(bits: u8, signed: bool) -> u8 {
    if (signed && bits <= 32) || (!signed && bits <= 16) {
        0
    } else if (signed && bits <= 64) || (!signed && bits <= 32) {
        1
    } else {
        2
    }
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
            Type::String { .. } | Type::Text => "String".into(),
            Type::Bytes(_) => "byte[]".into(),
            Type::Int { bits, signed } => match int_kind(*bits, *signed) {
                0 => "Integer",
                1 => "Long",
                _ => "BigInteger",
            }
            .into(),
            Type::Decimal { .. } => "BigDecimal".into(),
            Type::Date => "LocalDate".into(),
            Type::Timestamp => "Instant".into(),
            Type::Bool => "Boolean".into(),
            Type::Float64 => "Double".into(),
            Type::Enum(_) => self.enum_name(n, field),
            Type::Ref { target, .. } => match self.m.ref_base(&n.tpath, target) {
                Some(b) => format!("Ref<{b}>"),
                None => "Ref<Object>".into(),
            },
        }
    }

    fn codec(&self, n: &V2Node, field: &str, t: &Type) -> String {
        match t {
            Type::String { .. } | Type::Text => "Codecs.STRING".into(),
            Type::Bytes(_) => "Codecs.BYTES".into(),
            Type::Int { bits, signed } => match (int_kind(*bits, *signed), *bits, *signed) {
                (0, b, s) => format!("Codecs.smallInt({b}, {s})"),
                (1, 64, true) => "Codecs.i64()".into(),
                (1, b, s) => format!("Codecs.intRange({b}, {s})"),
                _ => "Codecs.u64()".into(),
            },
            Type::Decimal { .. } => "Codecs.DECIMAL".into(),
            Type::Date => "Codecs.DATE".into(),
            Type::Timestamp => "Codecs.TIMESTAMP".into(),
            Type::Bool => "Codecs.BOOL".into(),
            Type::Float64 => "Codecs.F64".into(),
            Type::Enum(_) => format!("{}.CODEC", self.enum_name(n, field)),
            Type::Ref { target, .. } => format!("Codecs.<{}>ref()", self.m.ref_base(&n.tpath, target).unwrap_or_else(|| "Object".into())),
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
            self.line(&format!("    /** {{@code {}.{}}}. */", n.tpath, f.0));
            self.line(&format!("    public enum {name} {{"));
            let list: Vec<String> = members.iter().map(|m| format!("{}({})", member(&m.name), q(&m.name))).collect();
            self.line(&format!("        {};", list.join(", ")));
            self.line("        private final String wire;");
            self.line(&format!("        {name}(String wire) {{"));
            self.line("            this.wire = wire;");
            self.line("        }");
            self.line("        public String wire() {");
            self.line("            return wire;");
            self.line("        }");
            self.line(&format!("        public static final Codec<{name}> CODEC = Codecs.enumOf({name}.class, {name}::wire);"));
            self.line("    }");
        }
    }

    fn field_ty(&self, n: &V2Node, node: &NodeType, f: &str) -> Result<String, String> {
        Ok(self.ty(n, f, &node.field(f).ok_or_else(|| format!("{}.{f}", n.tpath))?.ty))
    }

    /// The sealed interface of a variant: one record per case; `fields_of` says which case fields this
    /// read, draft or patch carries (`Some(masked)`).
    fn sum(&mut self, n: &V2Node, node: &NodeType, name: &str, v: &V2Variant, fields_of: &dyn Fn(&str) -> Option<bool>, read: bool) -> Result<(), String> {
        let disc = self.enum_name(n, &v.disc);
        self.line(&format!("    /** The {{@code {}}} variant of {{@code {}}}: the fields of the case its discriminator selects. */", v.disc, n.tpath));
        let permits: Vec<String> = v.cases.iter().map(|c| c.name.clone()).collect();
        self.line(&format!("    public sealed interface {name} permits {} {{", permits.iter().map(|p| format!("{name}.{p}")).collect::<Vec<_>>().join(", ")));
        if read {
            self.line(&format!("        static {name} fromWire(JsonNode fields) {{"));
            self.line(&format!("            var d = Codecs.required(fields, {}, {disc}.CODEC);", q(&v.disc)));
            self.line("            switch (d) {");
            for c in &v.cases {
                for val in &c.values {
                    self.line(&format!("                case {}:", member(val)));
                }
                let mut args = vec![];
                if c.values.len() > 1 {
                    args.push("d".to_string());
                }
                for f in c.fields.iter().filter(|f| fields_of(f).is_some()) {
                    let fd = node.field(f).ok_or_else(|| format!("{}.{f}", n.tpath))?;
                    let cd = if fields_of(f) == Some(true) { "Codecs.MASKED".to_string() } else { self.codec(n, f, &fd.ty) };
                    args.push(if fd.optional { format!("Codecs.field(fields, {}, {cd})", q(f)) } else { format!("Codecs.required(fields, {}, {cd})", q(f)) });
                }
                self.line(&format!("                    return new {}({});", c.name, args.join(", ")));
            }
            self.line("                default:");
            self.line("                    throw new WireException(\"unreachable: the discriminator is an enum\");");
            self.line("            }");
            self.line("        }");
        } else {
            self.line("        /** Puts the discriminator and the fields of the case into a {@code fields} object. */");
            self.line("        void put(ObjectNode m);");
        }
        for c in &v.cases {
            let mut comps = vec![];
            if c.values.len() > 1 {
                comps.push(format!("{disc} {}", id(&v.disc)));
            }
            let mut puts = vec![];
            for f in c.fields.iter().filter(|f| fields_of(f).is_some()) {
                let fd = node.field(f).ok_or_else(|| format!("{}.{f}", n.tpath))?;
                let t = if fields_of(f) == Some(true) { "Masked".to_string() } else { self.ty(n, f, &fd.ty) };
                comps.push(format!("{} {}", if fd.optional { format!("Optional<{t}>") } else { t }, id(f)));
                let cd = self.codec(n, f, &fd.ty);
                puts.push(if fd.optional {
                    format!("            {}.ifPresent(x -> m.set({}, {cd}.encode(x)));", id(f), q(f))
                } else {
                    format!("            m.set({}, {cd}.encode({}));", q(f), id(f))
                });
            }
            if !read && c.values.len() == 1 {
                // the tag is fixed
            }
            self.line(&format!("        record {}({}) implements {name} {{", c.name, comps.join(", ")));
            if !read {
                self.line("            @Override");
                self.line("            public void put(ObjectNode m) {");
                if c.values.len() > 1 {
                    self.line(&format!("                m.put({}, {}.wire());", q(&v.disc), id(&v.disc)));
                } else {
                    self.line(&format!("                m.put({}, {});", q(&v.disc), q(&c.values[0])));
                }
                for p in &puts {
                    self.line(&p.replacen("            ", "                ", 1));
                }
                self.line("            }");
            }
            self.line("        }");
        }
        self.line("    }");
        Ok(())
    }

    fn node(&mut self, n: &V2Node) -> Result<(), String> {
        let node = self.sc.node(&n.tpath).ok_or_else(|| format!("no type {}", n.tpath))?;
        if node.key.iter().any(|k| matches!(k.ty, Type::Float64)) {
            return Err(format!("--api 2 --lang java: {} has a floating-point key part", n.tpath));
        }
        self.line(&format!("    // ---- {} ----", n.tpath));
        self.enums(n, node);
        let kname = format!("{}Key", n.base);
        let twins = !matches!(node.twins, crate::ir::Twins::Unique);
        self.line(&format!("    /** The key of a {{@code {}}} node. */", n.tpath));
        let mut comps: Vec<String> = node.key.iter().map(|k| format!("{} {}", self.ty(n, &k.name, &k.ty), id(&k.name))).collect();
        if twins {
            comps.push("Optional<String> ordinal".into());
        }
        self.line(&format!("    public record {kname}({}) {{", comps.join(", ")));
        self.line("        /** Reads the {@code key} object of a node. */");
        self.line(&format!("        public static {kname} fromWire(JsonNode key) {{"));
        let mut args: Vec<String> = node.key.iter().map(|k| format!("Codecs.required(key, {}, {})", q(&k.name), self.codec(n, &k.name, &k.ty))).collect();
        if twins {
            args.push("Codecs.field(key, \"~\", Codecs.STRING)".into());
        }
        self.line(&format!("            return new {kname}({});", args.join(", ")));
        self.line("        }");
        self.line("        /** The {@code key} object. */");
        self.line("        public ObjectNode toWire() {");
        self.line("            var m = JsonNodeFactory.instance.objectNode();");
        for k in &node.key {
            self.line(&format!("            m.set({}, {}.encode({}));", q(&k.name), self.codec(n, &k.name, &k.ty), id(&k.name)));
        }
        if twins {
            self.line("            ordinal.ifPresent(o -> m.put(\"~\", o));");
        }
        self.line("            return m;");
        self.line("        }");
        self.line("    }");
        for r in &n.reads {
            let slots = read_slots(n, r);
            let hidden: Vec<&str> = r.fields.iter().filter(|f| f.shown == Shown::Hidden).map(|f| f.name.as_str()).collect();
            for v in &slots.sums {
                let shown_of = |f: &str| read_case_field(r, f);
                self.sum(n, node, &format!("{}{}Case", r.name, pascal(&v.disc)), v, &shown_of, true)?;
            }
            self.line(&format!(
                "    /** {{@code {}}} as the read of {} shows it{}. */",
                n.tpath,
                r.sources.iter().map(|s| format!("{s:?}").to_lowercase()).collect::<Vec<_>>().join(", "),
                if hidden.is_empty() { String::new() } else { format!("; hidden by the grant: {}", hidden.join(", ")) }
            ));
            let mut comps = vec![format!("{kname} key")];
            let mut args = vec![format!("{kname}.fromWire(node.get(\"key\"))")];
            for f in &slots.plain {
                let fd = node.field(&f.name).ok_or_else(|| format!("{}.{}", n.tpath, f.name))?;
                let t = if f.shown == Shown::Masked { "Masked".to_string() } else { self.ty(n, &f.name, &fd.ty) };
                let cd = if f.shown == Shown::Masked { "Codecs.MASKED".to_string() } else { self.codec(n, &f.name, &fd.ty) };
                comps.push(format!("{} {}", if f.optional { format!("Optional<{t}>") } else { t }, id(&f.name)));
                args.push(if f.optional {
                    format!("Codecs.field(fields, {}, {cd})", q(&f.name))
                } else {
                    format!("Codecs.required(fields, {}, {cd})", q(&f.name))
                });
            }
            for v in &slots.sums {
                let sn = format!("{}{}Case", r.name, pascal(&v.disc));
                comps.push(format!("{sn} {}", id(&v.disc)));
                args.push(format!("{sn}.fromWire(fields)"));
            }
            self.line(&format!("    public record {}({}) {{", r.name, comps.join(", ")));
            self.line("        /** Reads one node of an answer ({@code key} and {@code fields}). */");
            self.line(&format!("        public static {} fromWire(JsonNode node) {{", r.name));
            self.line("            var fields = node.get(\"fields\");");
            self.line(&format!("            return new {}({});", r.name, args.join(", ")));
            self.line("        }");
            self.line("    }");
        }
        for (what, list, is_patch) in [("Draft", &n.draft, false), ("Patch", &n.patch, true)] {
            let Some(d) = list else { continue };
            let slots = write_slots(n, d, &what.to_lowercase()).map_err(|e| format!("--api 2 --lang java: {e}"))?;
            let name = format!("{}{what}", n.base);
            for (v, _) in &slots.sums {
                let granted = |f: &str| d.iter().any(|w| w.name == f).then_some(false);
                self.sum(n, node, &format!("{name}{}Case", pascal(&v.disc)), v, &granted, false)?;
            }
            self.line(&if is_patch {
                format!("    /** The fields an update of {{@code {}}} may change (the profile's update grant); a {{@code Change.keep()}} stays. */", n.tpath)
            } else {
                format!("    /** The fields an insert of {{@code {}}} sets (the profile's insert grant). */", n.tpath)
            });
            let mut comps = vec![];
            let mut body = vec![];
            let mut keeps = vec![];
            for w in &slots.plain {
                let t = self.field_ty(n, node, &w.name)?;
                let fd = node.field(&w.name).ok_or_else(|| format!("{}.{}", n.tpath, w.name))?;
                let cd = self.codec(n, &w.name, &fd.ty);
                let (idn, qn) = (id(&w.name), q(&w.name));
                if is_patch {
                    comps.push(format!("Change<{t}> {idn}"));
                    keeps.push("Change.keep()".to_string());
                    body.push(format!(
                        "            if ({idn} instanceof Change.Set<{t}> s) {{\n                m.set({qn}, {cd}.encode(s.value()));\n            }}"
                    ));
                    if fd.optional {
                        body.push(format!("            if ({idn} instanceof Change.Clear<{t}>) {{\n                m.putNull({qn});\n            }}"));
                    } else {
                        body.push(format!(
                            "            if ({idn} instanceof Change.Clear<{t}>) {{\n                throw new WireException({});\n            }}",
                            q(&format!("{}.{} is required and cannot be cleared", n.tpath, w.name))
                        ));
                    }
                } else if w.required {
                    comps.push(format!("{t} {idn}"));
                    body.push(format!("            m.set({qn}, {cd}.encode({idn}));"));
                } else {
                    comps.push(format!("Optional<{t}> {idn}"));
                    body.push(format!("            {idn}.ifPresent(x -> m.set({qn}, {cd}.encode(x)));"));
                }
            }
            for (v, req) in &slots.sums {
                let (idn, t) = (id(&v.disc), format!("{name}{}Case", pascal(&v.disc)));
                if is_patch {
                    comps.push(format!("Change<{t}> {idn}"));
                    keeps.push("Change.keep()".to_string());
                    body.push(format!("            if ({idn} instanceof Change.Set<{t}> s) {{\n                s.value().put(m);\n            }}"));
                    body.push(format!(
                        "            if ({idn} instanceof Change.Clear<{t}>) {{\n                throw new WireException({});\n            }}",
                        q(&format!("{}.{} selects the case of a variant and cannot be cleared", n.tpath, v.disc))
                    ));
                } else if *req {
                    comps.push(format!("{t} {idn}"));
                    body.push(format!("            {idn}.put(m);"));
                } else {
                    comps.push(format!("Optional<{t}> {idn}"));
                    body.push(format!("            {idn}.ifPresent(x -> x.put(m));"));
                }
            }
            self.line(&format!("    public record {name}({}) {{", comps.join(", ")));
            if is_patch {
                self.line("        /** A patch that changes nothing; set a member with its {@code with} method. */");
                self.line(&format!("        public static {name} keepAll() {{"));
                self.line(&format!("            return new {name}({});", keeps.join(", ")));
                self.line("        }");
                let names: Vec<String> = comps.iter().map(|c| c.rsplit(' ').next().unwrap_or("").to_string()).collect();
                for (i, c) in comps.iter().enumerate() {
                    let (ty, nm) = c.rsplit_once(' ').unwrap_or(("", ""));
                    let args: Vec<String> = names.iter().enumerate().map(|(j, x)| if i == j { "value".to_string() } else { x.clone() }).collect();
                    self.line(&format!("        public {name} with{}({ty} value) {{", pascal(nm)));
                    self.line(&format!("            return new {name}({});", args.join(", ")));
                    self.line("        }");
                }
            }
            self.line(&if is_patch {
                "        /** The {@code fields} object of the update; clearing a required field is refused here, before any send. */".to_string()
            } else {
                "        /** The {@code fields} object of the insert. */".to_string()
            });
            self.line("        public ObjectNode toFields() {");
            self.line("            var m = JsonNodeFactory.instance.objectNode();");
            for b in &body {
                self.line(b);
            }
            self.line("            return m;");
            self.line("        }");
            self.line("    }");
        }
        Ok(())
    }
}

pub fn render(sc: &Schema, opts: &DslOptions) -> Result<Vec<(String, String)>, String> {
    let m = v2_model(sc, opts)?;
    let package = opts.package.clone().unwrap_or_else(|| {
        let mut p = format!("com.oliviadb.gen.{}", snake(&m.schema).replace('_', ""));
        if let Some(pr) = &m.profile {
            p.push('.');
            p.push_str(&snake(pr).replace('_', ""));
        }
        p.push_str(".v2");
        p
    });
    let class = format!("{}{}V2", pascal(&m.schema), pascal(m.profile.as_deref().unwrap_or("admin")));
    let mut w = W { sc, m: &m, out: String::new() };
    w.line("// Generated by `oliviadb codegen --lang java --api 2`: do not edit (design sdk-0.6).");
    w.line(&format!("package {package};"));
    w.line("");
    for i in [
        "com.fasterxml.jackson.databind.JsonNode",
        "com.fasterxml.jackson.databind.node.JsonNodeFactory",
        "com.fasterxml.jackson.databind.node.ObjectNode",
        "com.oliviadb.client.v2.Change",
        "com.oliviadb.client.v2.Codec",
        "com.oliviadb.client.v2.Codecs",
        "com.oliviadb.client.v2.Find",
        "com.oliviadb.client.v2.Masked",
        "com.oliviadb.client.v2.Ref",
        "com.oliviadb.client.v2.WireException",
        "java.math.BigDecimal",
        "java.math.BigInteger",
        "java.time.Instant",
        "java.time.LocalDate",
        "java.util.List",
        "java.util.Optional",
    ] {
        w.line(&format!("import {i};"));
    }
    w.line("");
    w.line(&format!(
        "/** API 2 types of schema {{@code {}}}{}. */",
        m.schema,
        m.profile.as_ref().map(|p| format!(", profile {{@code {p}}}")).unwrap_or_else(|| ", the whole schema with every grant".into())
    ));
    w.line("@SuppressWarnings({\"unused\", \"rawtypes\"})");
    w.line(&format!("public final class {class} {{"));
    w.line(&format!("    private {class}() {{}}"));
    for n in &m.nodes {
        w.node(n)?;
    }
    for f in m.finds(sc) {
        let args: Vec<String> = f
            .parts
            .iter()
            .map(|(n, t)| {
                let ty = match t {
                    FindTy::Str => "String",
                    FindTy::Int { bits, signed } => match int_kind(*bits, *signed) {
                        0 => "int",
                        1 => "long",
                        _ => "java.math.BigInteger",
                    },
                };
                format!("{ty} {}", id(n))
            })
            .collect();
        let keys: Vec<String> = f.parts.iter().map(|(n, _)| format!("String.valueOf({})", id(n))).collect();
        let by: Vec<String> = f.parts.iter().map(|(n, _)| q(n)).collect();
        w.line(&format!(
            "    /** Asks {{@code {}}} by {} (the server chooses the index; {{@code {}}} serves it); the hits carry the record's root. */",
            f.type_path,
            f.parts.iter().map(|p| format!("{{@code {}}}", p.0)).collect::<Vec<_>>().join(", "),
            f.index
        ));
        w.line(&format!("    public static Find<{}> {}({}) {{", f.root, f.camel_name(), args.join(", ")));
        w.line(&format!("        return new Find<>({}, List.of({}), List.of({}), {}::fromWire);", q(&f.type_path), by.join(", "), keys.join(", "), f.root));
        w.line("    }");
    }
    w.line("}");
    Ok(vec![(format!("{}/{class}.java", package.replace('.', "/")), w.out)])
}
