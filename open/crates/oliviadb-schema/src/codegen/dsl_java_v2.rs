// SPDX-License-Identifier: Apache-2.0
//! API 2 typed code in Java (design `sdk-0.6`, 4.1, 12): one final class holds, per node type, the
//! key, one read record per distinct read shape (a field is plain, `Masked`, or absent when the grant
//! hides it; optional is a separate fact, `Optional`), the draft of an insert and the patch of an
//! update, with their wire codecs from `com.oliviadb.client.v2`. A `variant` is a sealed interface
//! with one record per case, so the fields of one case are never read or written with those of
//! another. What a write may set comes from the write grant alone. Constructs the writer cannot make
//! safe fail loudly and name the type.

use super::dsl::DslOptions;
use super::pascal;
use super::snake;
use super::v2::{FindTy, ListSource, Shown, V2Include, V2Listing, V2Model, V2Node, V2Variant, V2Watch, read_case_field, read_slots, v2_model, write_slots};
use super::v2_subtree::{V2Subtree, subtrees};
use crate::ir::{NodeType, Schema, Type};

/// `AccountNote` as a parameter's name (`accountNote`).
fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_lowercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// Names of the methods of the version 2 records that take no argument: a record component of one
/// of them would have to be its accessor, so the field gets `_` (OliviaDB/oliviadb#922).
fn id(s: &str) -> String {
    let n = super::dsl_java::id(s);
    if ["toFields", "toAdd", "toCond", "keepAll"].contains(&n.as_str()) { format!("{n}_") } else { n }
}

fn q(s: &str) -> String {
    super::java_lit(s)
}

fn member(s: &str) -> String {
    let n = snake(s).to_ascii_uppercase();
    if n.chars().next().is_some_and(|c| c.is_ascii_digit()) { format!("_{n}") } else { n }
}

struct W<'a> {
    sc: &'a Schema,
    m: &'a V2Model,
    class: &'a str,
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
            self.line(&format!("    /** {{@code {}.{}}}. */", n.tpath, super::java_doc(f.0)));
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
        self.line(&format!(
            "    /** The {{@code {}}} variant of {{@code {}}}: the fields of the case its discriminator selects. */",
            super::java_doc(&v.disc),
            n.tpath
        ));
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

    /// The field handles of a listed read type: what `sum`, `min`, `max` and `groupBy` take.
    fn fields(&mut self, n: &V2Node, read: &str) -> Result<(), String> {
        let node = self.sc.node(&n.tpath).ok_or_else(|| format!("no type {}", n.tpath))?;
        let r = n.reads.iter().find(|r| r.name == read).ok_or_else(|| format!("no read {read}"))?;
        let shown: Vec<_> = r.fields.iter().filter(|f| f.shown == Shown::Plain).filter_map(|f| node.field(&f.name)).collect();
        if shown.is_empty() {
            return Ok(());
        }
        self.line(&format!("    /** The fields of {{@code {}}} that the totals of a listing take ({{@code V2Db.sum}}, {{@code V2Db.groupBy}}). */", n.tpath));
        self.line(&format!("    public static final class {read}Fields {{"));
        self.line(&format!("        private {read}Fields() {{}}"));
        for f in shown {
            let (name, t) = (q(&f.name), self.ty(n, &f.name, &f.ty));
            let (ty, make) = match f.ty {
                Type::Int { .. } => (format!("SumField<{read}, {t}, BigInteger>"), format!("SumField.integer({name}, {})", self.codec(n, &f.name, &f.ty))),
                Type::Decimal { .. } => (format!("SumField<{read}, BigDecimal, BigDecimal>"), format!("SumField.decimal({name})")),
                Type::Float64 | Type::String { .. } | Type::Text | Type::Date | Type::Timestamp => {
                    (format!("OrderField<{read}, {t}>"), format!("new OrderField<>({name}, {})", self.codec(n, &f.name, &f.ty)))
                }
                _ => (format!("GroupField<{read}, {t}>"), format!("new GroupField<>({name}, {})", self.codec(n, &f.name, &f.ty))),
            };
            self.line(&format!("        public static {ty} {}() {{", id(&f.name)));
            self.line(&format!("            return {make};"));
            self.line("        }");
        }
        self.line("    }");
        Ok(())
    }

    /// The listing methods (`spec/sdk-dsl.md` 3.2), and the `...Bound` of each listed key of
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
            let mut comps = vec![];
            let mut body = vec![];
            for (i, (k, t)) in key.iter().enumerate() {
                let (ty, cd) = (self.ty(n, k, t), self.codec(n, k, t));
                if i == 0 {
                    comps.push(format!("{ty} {}", id(k)));
                    body.push(format!("            m.set({}, {cd}.encode({}));", q(k), id(k)));
                } else {
                    comps.push(format!("Optional<{ty}> {}", id(k)));
                    body.push(format!("            {}.ifPresent(x -> m.set({}, {cd}.encode(x)));", id(k), q(k)));
                }
            }
            self.line(&format!("    /** The leading key parts of a {{@code {}}} node, a {{@code from}} or {{@code to}} of its listings. */", n.tpath));
            self.line(&format!("    public record {base}Bound({}) {{", comps.join(", ")));
            self.line("        ObjectNode toWire() {");
            self.line("            var m = JsonNodeFactory.instance.objectNode();");
            for b in &body {
                self.line(b);
            }
            self.line("            return m;");
            self.line("        }");
            self.line("    }");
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
            let cond = l.cond.as_ref().map_or("NoCond".to_string(), |b| format!("{b}Cond"));
            let name = l.camel_name();
            match &l.source {
                ListSource::Child { parents, leaf, base, key } => {
                    let params: Vec<(String, String)> = parents.iter().map(|p| (id(&lower_first(p)), p.clone())).collect();
                    let args = params.iter().map(|(n, t)| format!("{t}Key {n}")).collect::<Vec<_>>().join(", ");
                    let names = key.iter().map(|k| q(&k.0)).collect::<Vec<_>>().join(", ");
                    let (bound, to_text) = match key.len() {
                        0 => ("NoBound".to_string(), "null".to_string()),
                        1 => (format!("{base}Key"), format!("b -> Bounds.key(b.toWire(), {names})")),
                        _ => (format!("{base}Bound"), format!("b -> Bounds.key(b.toWire(), {names})")),
                    };
                    let path = if params.is_empty() {
                        q(leaf)
                    } else {
                        let keys = params.iter().map(|p| p.0.as_str()).collect::<Vec<_>>().join(", ");
                        format!("NodeKey.path(List.of({keys})) + {}", q(&format!("/{leaf}")))
                    };
                    self.line(&format!("    /** Lists {{@code {leaf}}}, in key order. */"));
                    self.line(&format!("    public static Listing<{}, {bound}, {cond}> {name}({args}) {{", l.read));
                    let limit = l.limit.map_or(String::new(), |n| format!(".grantLimit({})", n.min(1000)));
                    let call = format!("nodes({path}, {}::fromWire, {to_text}, {})", l.read, l.as_of);
                    let call = if limit.is_empty() { format!("Listing.{call}") } else { format!("Listing.<{}, {bound}, {cond}>{call}{limit}", l.read) };
                    self.line(&format!("        return {call};"));
                    self.line("    }");
                }
                ListSource::Index { index, on, leading, bound } => {
                    let n = self.m.nodes.iter().find(|n| n.tpath == *on).map_or_else(|| node_of(&l.read), Ok)?;
                    let args = leading.iter().map(|(k, t)| format!("{} {}", self.ty(n, k, t), id(k))).collect::<Vec<_>>().join(", ");
                    let key = leading.iter().map(|(k, t)| format!("Bounds.value({}.encode({}))", self.codec(n, k, t), id(k))).collect::<Vec<_>>().join(", ");
                    let bt = self.ty(n, &bound.0, &bound.1);
                    let cd = self.codec(n, &bound.0, &bound.1);
                    self.line(&format!(
                        "    /** The entries of the index {{@code {index}}}, in its order; {{@code from}} and {{@code to}} bound {{@code {}}}. */",
                        bound.0
                    ));
                    self.line(&format!("    public static Listing<Find.Hit<{}>, {bt}, {cond}> {name}({args}) {{", l.read));
                    self.line(&format!(
                        "        return Listing.hits({}, List.of({key}), {}::fromWire, b -> Bounds.value({cd}.encode(b)), {});",
                        q(index),
                        l.read,
                        l.as_of
                    ));
                    self.line("    }");
                }
            }
        }
        Ok(())
    }

    /// The watches (`spec/sdk-dsl.md` 3.8): a sealed interface of the changed reads and the method of each.
    fn watches(&mut self, all: &[V2Watch]) {
        for w in all {
            let name = format!("{}Change", w.base);
            let arms = w.types.iter().map(|t| format!("{name}.Of{}", t.base)).collect::<Vec<_>>().join(", ");
            self.line("");
            self.line(&format!("    /** The node of a change under a watched {{@code {}}} ({{@code before}} and {{@code after}}). */", w.tpath));
            self.line(&format!("    public sealed interface {name} permits {arms} {{"));
            for t in &w.types {
                self.line(&format!("        /** A node of the type {{@code {}}}. */", t.leaf));
                self.line(&format!("        record Of{}({} node) implements {name} {{}}", t.base, t.read));
            }
            self.line("    }");
            let params: Vec<(String, &String)> = w.levels.iter().map(|(_, base)| (id(&lower_first(base)), base)).collect();
            let args = params.iter().map(|(n, base)| format!("{base}Key {n}")).collect::<Vec<_>>().join(", ");
            let doc =
                format!("    /** Watches {{@code {}}} and what is under it; a null key is any node of that level. For {{@code V2Db.changes}}. */", w.tpath);
            self.line(&doc);
            self.line(&format!("    public static CanWatch<{name}> {}({args}) {{", w.camel_name()));
            let levels = w.levels.iter().zip(&params).map(|((leaf, _), (n, _))| format!("new Watches.Level({}, {n})", q(leaf))).collect::<Vec<_>>().join(", ");
            self.line(&format!("        return Watches.<{name}>of({levels})"));
            for (i, t) in w.types.iter().enumerate() {
                let end = if i + 1 == w.types.len() { ";" } else { "" };
                self.line(&format!("                .reading({}, n -> new {name}.Of{}({}.fromWire(n))){end}", q(&t.leaf), t.base, t.read));
            }
            self.line("    }");
            self.line(&doc);
            self.line(&format!("    public static CanWatch<{name}> {}() {{", w.camel_name()));
            let nulls = vec!["null"; w.levels.len()].join(", ");
            self.line(&format!("        return {}({nulls});", w.camel_name()));
            self.line("    }");
        }
    }

    /// The includes (`spec/sdk-dsl.md` 3.7), one class of them per listed type.
    fn includes(&mut self, all: &[V2Include]) {
        for (n, i) in all.iter().enumerate() {
            if n == 0 || all[n - 1].base != i.base {
                self.line(&format!("    /** The references a page of {{@code {}}} can be read with ({{@code V2Db.include}}). */", i.base));
                self.line(&format!("    public static final class {}Include {{", i.base));
                self.line(&format!("        private {}Include() {{}}", i.base));
            }
            let f = id(&lower_first(&i.field));
            let text = if i.optional { format!("m.{f}().map(Ref::text).orElse(null)") } else { format!("m.{f}().text()") };
            let name = super::snake(&i.field).to_uppercase();
            self.line(&format!("        /** The reference of {{@code {}}}. */", i.field));
            self.line(&format!("        public static final Include<{}, {}> {name} =", i.read, i.target_read));
            self.line(&format!("                new Include<>({}, m -> {text}, {}::fromWire);", q(&i.target), i.target_read));
            if all.get(n + 1).is_none_or(|x| x.base != i.base) {
                self.line("    }");
            }
        }
    }

    /// The subtree records (`spec/sdk-dsl.md` 3.6), what `V2Db.getTree` reads.
    fn subtrees(&mut self, all: &[V2Subtree]) {
        for t in all {
            let mut comps = vec![format!("{} node", t.read)];
            let mut args = vec![format!("{}.fromWire(node)", t.read)];
            for c in &t.children {
                comps.push(format!("List<{}> {}", c.ty, id(&lower_first(&c.member))));
                args.push(format!("com.oliviadb.client.v2.Tree.under(node, {}, {}::fromWire)", q(&c.leaf), c.ty));
            }
            self.line(&format!("    /** A {{@code {}}} node with what the profile may see under it ({{@code V2Db.getTree}}). */", t.tpath));
            self.line(&format!("    public record {}({}) {{", t.name, comps.join(", ")));
            self.line(&format!("        private static final int RUNTIME_ABI = {}.RUNTIME_ABI;", self.class));
            self.line("        /** Reads one node of a tree answer ({@code key}, {@code fields} and {@code children}). */");
            self.line(&format!("        public static {} fromWire(JsonNode node) {{", t.name));
            self.line(&format!("            return new {}({});", t.name, args.join(", ")));
            self.line("        }");
            self.line("    }");
        }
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
        // What the profile grants on the type: the write calls ask for these (`spec/sdk-dsl.md` 3).
        let grants: Vec<&str> = [(n.draft.is_some(), "CanInsert"), (n.patch.is_some(), "CanUpdate"), (n.delete, "CanDelete"), (n.may_put(), "CanPut")]
            .into_iter()
            .filter(|(granted, _)| *granted)
            .map(|(_, marker)| marker)
            .collect();
        let implements = if grants.is_empty() { "NodeKey".to_string() } else { grants.join(", ") };
        self.line(&format!("    public record {kname}({}) implements {implements} {{", comps.join(", ")));
        self.line(&format!("        private static final int RUNTIME_ABI = {}.RUNTIME_ABI;", self.class));
        let names: Vec<String> = node.key.iter().map(|k| q(&k.name)).collect();
        self.line("        /** The key's type: its path and the wire names of its parts (for `insertAuto`). */");
        self.line(&format!("        public static final KeyType<{kname}> TYPE = new KeyType<>({}, List.of({}));", q(&n.tpath), names.join(", ")));
        self.line("        /** The node type's path; the last segment names the level. */");
        self.line("        @Override");
        self.line("        public String tpath() {");
        self.line(&format!("            return {};", q(&n.tpath)));
        self.line("        }");
        self.line("        /** Reads the {@code key} object of a node. */");
        self.line(&format!("        public static {kname} fromWire(JsonNode key) {{"));
        let mut args: Vec<String> = node.key.iter().map(|k| format!("Codecs.required(key, {}, {})", q(&k.name), self.codec(n, &k.name, &k.ty))).collect();
        if twins {
            args.push("Codecs.field(key, \"~\", Codecs.STRING)".into());
        }
        self.line(&format!("            return new {kname}({});", args.join(", ")));
        self.line("        }");
        self.line("        /** The {@code key} object. */");
        self.line("        @Override");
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
            self.line(&format!("        private static final int RUNTIME_ABI = {}.RUNTIME_ABI;", self.class));
            self.line("        /** Reads one node of an answer ({@code key} and {@code fields}). */");
            self.line(&format!("        public static {} fromWire(JsonNode node) {{", r.name));
            self.line("            var fields = node.get(\"fields\");");
            self.line(&format!("            return new {}({});", r.name, args.join(", ")));
            self.line("        }");
            self.line("    }");
        }
        // Conditions (`where` / `after` of a write): the fields the profile shows plain, each a `Cmp` or null.
        if let Some(r) = n.reads.first() {
            let slots = read_slots(n, r);
            let cond: Vec<_> = slots.plain.iter().filter(|f| f.shown == Shown::Plain).collect();
            if !cond.is_empty() {
                let mut comps = vec![];
                let mut body = vec![];
                for f in &cond {
                    let fd = node.field(&f.name).ok_or_else(|| format!("{}.{}", n.tpath, f.name))?;
                    let t = self.field_ty(n, node, &f.name)?;
                    let cd = self.codec(n, &f.name, &fd.ty);
                    comps.push(format!("Cmp<{t}> {}", id(&f.name)));
                    body.push(format!(
                        "            if ({} != null) {{\n                m.set({}, {}.encode({cd}));\n            }}",
                        id(&f.name),
                        q(&f.name),
                        id(&f.name)
                    ));
                }
                self.line(&format!("    /** A condition on a {{@code {}}} node ({{@code where}} or {{@code after}} of a write): the fields it shows, each a {{@code Cmp}} or null. */", n.tpath));
                self.line(&format!("    public record {}Cond({}) implements Cond {{", n.base, comps.join(", ")));
                self.line(&format!("        private static final int RUNTIME_ABI = {}.RUNTIME_ABI;", self.class));
                self.line("        @Override");
                self.line("        public ObjectNode toCond() {");
                self.line("            var m = JsonNodeFactory.instance.objectNode();");
                for b in &body {
                    self.line(b);
                }
                self.line("            return m;");
                self.line("        }");
                self.line("    }");
            }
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
            let mut add_body: Vec<String> = vec![];
            if is_patch {
                for w in &slots.plain {
                    let fd = node.field(&w.name).ok_or_else(|| format!("{}.{}", n.tpath, w.name))?;
                    if matches!(fd.ty, Type::Int { .. } | Type::Decimal { .. }) {
                        let t = self.field_ty(n, node, &w.name)?;
                        let cd = self.codec(n, &w.name, &fd.ty);
                        // A field of the patch may have the name (OliviaDB/oliviadb#922).
                        let idn = super::names::distinct(format!("add{}", pascal(&w.name)), |m| d.iter().any(|x| id(&x.name) == m));
                        comps.push(format!("Optional<{t}> {idn}"));
                        keeps.push("Optional.empty()".to_string());
                        add_body.push(format!("            {idn}.ifPresent(x -> m.set({}, {cd}.encode(x)));", q(&w.name)));
                    }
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
            self.line(&format!("    public record {name}({}) implements Fields {{", comps.join(", ")));
            self.line(&format!("        private static final int RUNTIME_ABI = {}.RUNTIME_ABI;", self.class));
            if is_patch {
                self.line("        /** A patch that changes nothing; set a member with its {@code with} method. */");
                self.line(&format!("        public static {name} keepAll() {{"));
                self.line(&format!("            return new {name}({});", keeps.join(", ")));
                self.line("        }");
                let names: Vec<String> = comps.iter().map(|c| c.rsplit(' ').next().unwrap_or("").to_string()).collect();
                for (i, c) in comps.iter().enumerate() {
                    let (ty, nm) = c.rsplit_once(' ').unwrap_or(("", ""));
                    // A component may be named `value`: the parameter must not hide it
                    // (OliviaDB/oliviadb#922).
                    let value = super::names::distinct("value".into(), |m| names.iter().any(|x| x == m));
                    let args: Vec<String> = names.iter().enumerate().map(|(j, x)| if i == j { value.clone() } else { x.clone() }).collect();
                    self.line(&format!("        public {name} with{}({ty} {value}) {{", pascal(nm)));
                    self.line(&format!("            return new {name}({});", args.join(", ")));
                    self.line("        }");
                }
            }
            self.line(&if is_patch {
                "        /** The {@code fields} object of the update; clearing a required field is refused here, before any send. */".to_string()
            } else {
                "        /** The {@code fields} object of the insert. */".to_string()
            });
            if !add_body.is_empty() {
                self.line("        /** The {@code add} object of the update: the amounts to add to numeric fields. */");
                self.line("        @Override");
                self.line("        public ObjectNode toAdd() {");
                self.line("            var m = JsonNodeFactory.instance.objectNode();");
                for b in &add_body {
                    self.line(b);
                }
                self.line("            return m;");
                self.line("        }");
            }
            self.line("        @Override");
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
    let mut w = W { sc, m: &m, class: &class, out: String::new() };
    w.line("// Generated by `oliviadb codegen --lang java --api 2`: do not edit (design sdk-0.6).");
    w.line(&format!("package {package};"));
    w.line("");
    for i in [
        "com.fasterxml.jackson.databind.JsonNode",
        "com.fasterxml.jackson.databind.node.JsonNodeFactory",
        "com.fasterxml.jackson.databind.node.ObjectNode",
        "com.oliviadb.client.dsl.CanWatch",
        "com.oliviadb.client.dsl.ModelType",
        "com.oliviadb.client.v2.Bounds",
        "com.oliviadb.client.v2.CanDelete",
        "com.oliviadb.client.v2.CanInsert",
        "com.oliviadb.client.v2.CanPut",
        "com.oliviadb.client.v2.CanUpdate",
        "com.oliviadb.client.v2.Change",
        "com.oliviadb.client.v2.Cmp",
        "com.oliviadb.client.v2.Codec",
        "com.oliviadb.client.v2.Cond",
        "com.oliviadb.client.v2.Codecs",
        "com.oliviadb.client.v2.Fields",
        "com.oliviadb.client.v2.Find",
        "com.oliviadb.client.v2.GroupField",
        "com.oliviadb.client.v2.Include",
        "com.oliviadb.client.v2.KeyType",
        "com.oliviadb.client.v2.Listing",
        "com.oliviadb.client.v2.Masked",
        "com.oliviadb.client.v2.NoBound",
        "com.oliviadb.client.v2.NoCond",
        "com.oliviadb.client.v2.NodeKey",
        "com.oliviadb.client.v2.Watches",
        "com.oliviadb.client.v2.OrderField",
        "com.oliviadb.client.v2.Ref",
        "com.oliviadb.client.v2.SumField",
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
        super::java_doc(&m.schema),
        m.profile.as_ref().map(|p| format!(", profile {{@code {}}}", super::java_doc(p))).unwrap_or_else(|| ", the whole schema with every grant".into())
    ));
    w.line("@SuppressWarnings({\"unused\", \"rawtypes\"})");
    w.line(&format!("public final class {class} {{"));
    w.line(&format!("    private {class}() {{}}"));
    w.line("    /** The release of `oliviadb codegen` that generated this class. */");
    w.line(&format!("    public static final java.lang.String GENERATOR = {};", q(super::dsl_java::GENERATOR)));
    w.line("    /** The generator and runtime interface this code was written for: checked when the class loads (OliviaDB/oliviadb#1140). */");
    w.line("    private static final int RUNTIME_ABI = requireRuntime();");
    w.line("    private static java.lang.String installedClientVersion() {");
    w.line("        try {");
    w.line("            var pkg = com.oliviadb.client.dsl.ModelType.class.getPackage();");
    w.line("            java.lang.String v = pkg != null ? pkg.getImplementationVersion() : null;");
    w.line("            if (v != null && !v.isBlank()) {");
    w.line("                return v;");
    w.line("            }");
    w.line("            try (var in = com.oliviadb.client.dsl.ModelType.class.getResourceAsStream(\"/META-INF/maven/com.olivia-db/oliviadb-client/pom.properties\")) {");
    w.line("                if (in != null) {");
    w.line("                    var p = new java.util.Properties();");
    w.line("                    p.load(in);");
    w.line("                    java.lang.String mv = p.getProperty(\"version\");");
    w.line("                    if (mv != null && !mv.isBlank()) {");
    w.line("                        return mv;");
    w.line("                    }");
    w.line("                }");
    w.line("            } catch (java.io.IOException ignored) {");
    w.line("            }");
    w.line("        } catch (java.lang.LinkageError ignored) {");
    w.line("        }");
    w.line("        return \"(unknown version)\";");
    w.line("    }");
    w.line("    private static java.lang.IllegalStateException missingRuntimeClass(java.lang.String cls, java.lang.Throwable cause) {");
    w.line("        return new java.lang.IllegalStateException(\"code generated by oliviadb \" + GENERATOR + \" needs \" + cls");
    w.line("                + \", which oliviadb-client \" + installedClientVersion() + \" does not have: \"");
    w.line("                + \"update com.olivia-db:oliviadb-client to \" + GENERATOR");
    w.line("                + \", or run `oliviadb codegen --lang java --api 2` with the oliviadb of the installed client\", cause);");
    w.line("    }");
    w.line("    private static int requireRuntime() {");
    w.line("        try {");
    w.line(&format!("            com.oliviadb.client.dsl.ModelType.requireRuntime(GENERATOR, {});", super::dsl_java::RUNTIME_ABI));
    w.line("        } catch (java.lang.IllegalStateException e) {");
    w.line("            java.lang.String ver = installedClientVersion();");
    w.line("            java.lang.String msg = e.getMessage();");
    w.line("            if (msg != null && msg.contains(\"(unknown version)\") && !\"(unknown version)\".equals(ver)) {");
    w.line("                msg = msg.replace(\"(unknown version)\", ver);");
    w.line("            }");
    w.line("            throw new java.lang.IllegalStateException(msg + \" (update com.olivia-db:oliviadb-client to \" + GENERATOR");
    w.line("                    + \", or run `oliviadb codegen --lang java --api 2` with the oliviadb of the installed client)\", e);");
    w.line("        } catch (java.lang.LinkageError e) {");
    w.line(&format!(
        "            throw new java.lang.IllegalStateException(\"code generated by oliviadb \" + GENERATOR + \" needs com.olivia-db:oliviadb-client \" + GENERATOR + \" (runtime interface {}), which oliviadb-client \" + installedClientVersion() + \" does not provide: update com.olivia-db:oliviadb-client to \" + GENERATOR + \", or run `oliviadb codegen --lang java --api 2` with the oliviadb of the installed client\", e);",
        super::dsl_java::RUNTIME_ABI
    ));
    w.line("        }");
    // Direct class literals inside `try / catch (NoClassDefFoundError)` verify each required runtime
    // class on a JVM without reflection (`Class.forName` would fail under GraalVM native image
    // because `META-INF/native-image/.../reflect-config.json` does not list `com.oliviadb.client.v2.*`).
    for cls in [
        "com.oliviadb.client.dsl.CanWatch",
        "com.oliviadb.client.v2.Bounds",
        "com.oliviadb.client.v2.CanDelete",
        "com.oliviadb.client.v2.CanInsert",
        "com.oliviadb.client.v2.CanPut",
        "com.oliviadb.client.v2.CanUpdate",
        "com.oliviadb.client.v2.Change",
        "com.oliviadb.client.v2.Cmp",
        "com.oliviadb.client.v2.Codec",
        "com.oliviadb.client.v2.Codecs",
        "com.oliviadb.client.v2.Cond",
        "com.oliviadb.client.v2.Fields",
        "com.oliviadb.client.v2.Find",
        "com.oliviadb.client.v2.GroupField",
        "com.oliviadb.client.v2.Include",
        "com.oliviadb.client.v2.KeyType",
        "com.oliviadb.client.v2.Listing",
        "com.oliviadb.client.v2.Masked",
        "com.oliviadb.client.v2.NoBound",
        "com.oliviadb.client.v2.NoCond",
        "com.oliviadb.client.v2.NodeKey",
        "com.oliviadb.client.v2.OrderField",
        "com.oliviadb.client.v2.Ref",
        "com.oliviadb.client.v2.SumField",
        "com.oliviadb.client.v2.Tree",
        "com.oliviadb.client.v2.Watches",
        "com.oliviadb.client.v2.WireException",
    ] {
        w.line(&format!(
            "        try {{ java.util.Objects.requireNonNull({cls}.class); }} catch (java.lang.NoClassDefFoundError e) {{ throw missingRuntimeClass({}, e); }}",
            q(cls)
        ));
    }
    w.line(&format!("        return {};", super::dsl_java::RUNTIME_ABI));
    w.line("    }");
    // Declared conditions and index names are those of the same profile's model.
    let d = super::dsl::dsl_model(sc, opts)?;
    for n in &m.nodes {
        w.node(n)?;
        if let Some(x) = d.nodes.iter().find(|x| x.tpath == n.tpath && !x.conditions.is_empty()) {
            w.out.push_str(&super::dsl_java::condition_enum(&n.tpath, &x.conditions, &format!("{}Condition", n.base)));
        }
    }
    if !d.unique_indexes.is_empty() {
        w.out.push_str(&super::dsl_java::index_names(&d.unique_indexes).replace("public final class", "public static final class"));
    }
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
            f.parts.iter().map(|p| format!("{{@code {}}}", super::java_doc(&p.0))).collect::<Vec<_>>().join(", "),
            super::java_doc(&f.index)
        ));
        w.line(&format!("    public static Find<{}> {}({}) {{", f.root, f.camel_name(), args.join(", ")));
        w.line(&format!("        return new Find<>({}, List.of({}), List.of({}), {}::fromWire);", q(&f.type_path), by.join(", "), keys.join(", "), f.root));
        w.line("    }");
    }
    w.line("}");
    Ok(vec![(format!("{}/{class}.java", package.replace('.', "/")), w.out)])
}
