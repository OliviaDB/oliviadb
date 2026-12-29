// SPDX-License-Identifier: Apache-2.0
//! API 2 typed code in TypeScript (design `sdk-0.6`, 4.1, 12): per node type the key, one read type
//! per distinct read shape (a field is plain, `Masked`, or absent when the grant hides it; optional
//! is a separate fact), the draft of an insert and the patch of an update, with their wire codecs
//! from `@olivia-db/client/v2`. A `variant` is a discriminated union (the tag is `case`), so the
//! fields of one case are never read or written with those of another. What a write may set comes
//! from the write grant alone. Constructs the writer cannot make safe fail loudly and name the type.

use super::dsl::DslOptions;
use super::dsl_ts::{camel, id};
use super::pascal;
use super::v2::{FindTy, ListSource, Shown, V2Include, V2Listing, V2Model, V2Node, V2Variant, V2Watch, read_case_field, read_slots, v2_model, write_slots};
use super::v2_subtree::{V2Subtree, subtrees};
use crate::ir::{NodeType, Schema, Type};
use std::fmt::Write;

/// `AccountNote` as a parameter's name (`accountNote`).
fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_lowercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

fn q(s: &str) -> String {
    super::ts_lit(s)
}

struct W<'a> {
    sc: &'a Schema,
    m: &'a V2Model,
    out: String,
}

fn int_bits(bits: u8) -> u8 {
    match bits {
        0..=8 => 8,
        9..=16 => 16,
        17..=32 => 32,
        _ => 64,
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
            Type::String { .. } | Type::Text => "string".into(),
            Type::Bytes(_) => "Uint8Array".into(),
            Type::Int { bits, .. } => if int_bits(*bits) == 64 { "bigint" } else { "number" }.into(),
            Type::Decimal { .. } => "Decimal".into(),
            Type::Date => "PlainDate".into(),
            Type::Timestamp => "Instant".into(),
            Type::Bool => "boolean".into(),
            Type::Float64 => "number".into(),
            Type::Enum(_) => self.enum_name(n, field),
            Type::Ref { target, .. } => match self.m.ref_base(&n.tpath, target) {
                Some(b) => format!("Ref<{b}>"),
                None => "Ref".into(),
            },
        }
    }

    fn codec(&self, n: &V2Node, field: &str, t: &Type) -> String {
        match t {
            Type::String { .. } | Type::Text => "W.string".into(),
            Type::Bytes(_) => "W.bytes".into(),
            Type::Int { bits, signed } => match int_bits(*bits) {
                64 => format!("W.big({signed})"),
                b => format!("W.int({b}, {signed})"),
            },
            Type::Decimal { .. } => "W.decimal".into(),
            Type::Date => "W.date".into(),
            Type::Timestamp => "W.timestamp".into(),
            Type::Bool => "W.bool".into(),
            Type::Float64 => "W.f64".into(),
            Type::Enum(_) => self.enum_name(n, field),
            Type::Ref { target, .. } => match self.m.ref_base(&n.tpath, target) {
                Some(b) => format!("Ref.codecOf<{b}>()"),
                None => "Ref.codecOf()".into(),
            },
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
            self.line(&format!(
                "/** `{}.{}`: {}. */",
                n.tpath,
                super::ts_doc(f.0),
                super::ts_doc(&members.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", "))
            ));
            self.line(&format!("export type {name} = {};", list.join(" | ")));
            self.line(&format!("export const {name}: Codec<{name}> = W.oneOf([{}] as const);", list.join(", ")));
        }
    }

    /// The union of a variant: `fields_of` says which case fields this read, draft or patch carries
    /// (`Some(masked)`).
    fn sum(&mut self, n: &V2Node, node: &NodeType, name: &str, v: &V2Variant, fields_of: &dyn Fn(&str) -> Option<bool>, read: bool) -> Result<(), String> {
        let disc = self.enum_name(n, &v.disc);
        let mut arms = vec![];
        for c in &v.cases {
            if c.fields.iter().any(|f| id(f) == "case") {
                return Err(format!("--api 2 --lang ts: {}: a case field named `case` collides with the tag of the union", n.tpath));
            }
            let tag = c.values.iter().map(|x| q(x)).collect::<Vec<_>>().join(" | ");
            let mut members = vec![format!("readonly case: {tag}")];
            for f in c.fields.iter().filter(|f| fields_of(f).is_some()) {
                let fd = node.field(f).ok_or_else(|| format!("{}.{f}", n.tpath))?;
                let t = if fields_of(f) == Some(true) { "Masked".to_string() } else { self.ty(n, f, &fd.ty) };
                members.push(if fd.optional { format!("readonly {}: {t} | undefined", id(f)) } else { format!("readonly {}: {t}", id(f)) });
            }
            arms.push(format!("{{ {} }}", members.join("; ")));
        }
        self.line(&format!(
            "/** The `{}` variant of `{}`: the fields of the case its `{}` selects. */",
            super::ts_doc(&v.disc),
            n.tpath,
            super::ts_doc(&v.disc)
        ));
        self.line(&format!("export type {name} =\n  | {};", arms.join("\n  | ")));
        self.line(&format!("export const {name} = {{"));
        if read {
            self.line("  /** Reads the case the discriminator selects, and only its fields. */");
            self.line(&format!("  fromWire(fields: unknown): {name} {{"));
            self.line(&format!("    const d = required(fields, {}, {disc});", q(&v.disc)));
            self.line("    switch (d) {");
            for c in &v.cases {
                for val in &c.values {
                    self.line(&format!("      case {}:", q(val)));
                }
                let mut parts = vec!["case: d".to_string()];
                for f in c.fields.iter().filter(|f| fields_of(f).is_some()) {
                    let fd = node.field(f).ok_or_else(|| format!("{}.{f}", n.tpath))?;
                    let cd = if fields_of(f) == Some(true) { "Masked.codec".to_string() } else { self.codec(n, f, &fd.ty) };
                    let call = if fd.optional { "field" } else { "required" };
                    parts.push(format!("{}: {call}(fields, {}, {cd})", id(f), q(f)));
                }
                self.line(&format!("        return {{ {} }};", parts.join(", ")));
            }
            self.line("    }");
            self.line("  },");
        } else {
            self.line("  /** Puts the discriminator and the fields of the case into a `fields` object. */");
            self.line(&format!("  put(v: {name}, m: Record<string, unknown>): void {{"));
            self.line("    switch (v.case) {");
            for c in &v.cases {
                for val in &c.values {
                    self.line(&format!("      case {}:", q(val)));
                }
                self.line(&format!("        m[{}] = v.case;", q(&v.disc)));
                for f in c.fields.iter().filter(|f| fields_of(f).is_some()) {
                    let fd = node.field(f).ok_or_else(|| format!("{}.{f}", n.tpath))?;
                    let cd = self.codec(n, f, &fd.ty);
                    if fd.optional {
                        self.line(&format!("        if (v.{0} !== undefined) m[{1}] = {cd}.encode(v.{0});", id(f), q(f)));
                    } else {
                        self.line(&format!("        m[{}] = {cd}.encode(v.{});", q(f), id(f)));
                    }
                }
                self.line("        break;");
            }
            self.line("    }");
            self.line("  },");
        }
        self.line("};");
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
        self.line(&format!("/** The fields of `{}` that the totals of a listing take (`Db2.sum`, `Db2.groupBy`). */", n.tpath));
        self.line(&format!("export const {read}Fields = {{"));
        for f in shown {
            let class = match f.ty {
                Type::Int { .. } | Type::Decimal { .. } => "SumField",
                Type::Float64 | Type::String { .. } | Type::Text | Type::Date | Type::Timestamp => "OrderField",
                _ => "GroupField",
            };
            let (t, codec) = (self.ty(n, &f.name, &f.ty), self.codec(n, &f.name, &f.ty));
            self.line(&format!("  {}: new {class}<{read}, {t}>({}, {codec}),", id(&f.name), q(&f.name)));
        }
        self.line("};");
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
            self.line(&format!("/** The leading key parts of a `{}` node, a `from` or `to` of its listings. */", n.tpath));
            self.line(&format!("export interface {base}Bound {{"));
            for (i, (k, t)) in key.iter().enumerate() {
                let t = self.ty(n, k, t);
                self.line(&format!("  readonly {}{}: {t};", id(k), if i == 0 { "" } else { "?" }));
            }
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
            let cond = l.cond.as_ref().map_or("never".to_string(), |b| format!("{b}Cond"));
            let to_cond = l.cond.as_ref().map_or("undefined".to_string(), |b| format!("{b}Cond.toCond"));
            let name = l.camel_name();
            match &l.source {
                ListSource::Child { parents, leaf, base, key } => {
                    let params: Vec<(String, String)> = parents.iter().map(|p| (id(&lower_first(p)), p.clone())).collect();
                    let args = params.iter().map(|(n, t)| format!("{n}: {t}Key")).collect::<Vec<_>>().join(", ");
                    let names: Vec<String> = key.iter().map(|k| q(&k.0)).collect();
                    let (bound, to_text) = match key.len() {
                        0 => ("never".to_string(), "undefined".to_string()),
                        1 => (format!("{base}Key"), format!("(b: {base}Key) => keyBound({base}Key.toWire(b), [{}])", names.join(", "))),
                        _ => {
                            let n = node_of(base)?;
                            let mut f = format!("(b: {base}Bound) => {{\n    const m: Record<string, unknown> = {{}};\n");
                            for (i, (k, t)) in key.iter().enumerate() {
                                let cd = self.codec(n, k, t);
                                let set = format!("m[{}] = {cd}.encode(b.{});", q(k), id(k));
                                let _ = match i {
                                    0 => writeln!(f, "    {set}"),
                                    _ => writeln!(f, "    if (b.{} !== undefined) {set}", id(k)),
                                };
                            }
                            let _ = write!(f, "    return keyBound(m, [{}]);\n  }}", names.join(", "));
                            (format!("{base}Bound"), f)
                        }
                    };
                    let path = if params.is_empty() {
                        q(leaf)
                    } else {
                        let keys = params.iter().map(|(n, t)| format!("{t}Key.at({n})")).collect::<Vec<_>>().join(", ");
                        format!("nodePath({keys}) + {}", q(&format!("/{leaf}")))
                    };
                    self.line(&format!("/** Lists `{leaf}`, in key order. */"));
                    self.line(&format!("export function {name}({args}): Listing<{}, {bound}, {cond}> {{", l.read));
                    let limit = l.limit.map_or(String::new(), |n| format!(", {}", n.min(1000)));
                    self.line(&format!("  return Listing.nodes({path}, {}, {to_text}, {to_cond}, {}{limit});", l.read, l.as_of));
                    self.line("}");
                }
                ListSource::Index { index, on, leading, bound } => {
                    let n = self.m.nodes.iter().find(|n| n.tpath == *on).map_or_else(|| node_of(&l.read), Ok)?;
                    let args = leading.iter().map(|(k, t)| format!("{}: {}", id(k), self.ty(n, k, t))).collect::<Vec<_>>().join(", ");
                    let key = leading.iter().map(|(k, t)| format!("valueBound({}.encode({}))", self.codec(n, k, t), id(k))).collect::<Vec<_>>().join(", ");
                    let bt = self.ty(n, &bound.0, &bound.1);
                    let cd = self.codec(n, &bound.0, &bound.1);
                    self.line(&format!("/** The entries of the index `{index}`, in its order; `from` and `to` bound `{}`. */", bound.0));
                    self.line(&format!("export function {name}({args}): Listing<FindHit<{}>, {bt}, {cond}> {{", l.read));
                    self.line(&format!(
                        "  return Listing.hits({}, [{key}], {}, (b: {bt}) => valueBound({cd}.encode(b)), {to_cond}, {});",
                        q(index),
                        l.read,
                        l.as_of
                    ));
                    self.line("}");
                }
            }
        }
        Ok(())
    }

    /// The watches (`spec/sdk-dsl.md` 3.8): the union of the changed reads and the function of each.
    fn watches(&mut self, all: &[V2Watch]) {
        for w in all {
            let name = format!("{}Change", w.base);
            let union = w.types.iter().map(|t| format!("{{ type: {}; node: {} }}", q(&t.leaf), t.read)).collect::<Vec<_>>().join(" | ");
            self.line(&format!("/** The node of a change under a watched `{}` (`before` and `after`). */", w.tpath));
            self.line(&format!("export type {name} = {union};"));
            let params: Vec<(String, &String)> = w.levels.iter().map(|(_, base)| (id(&lower_first(base)), base)).collect();
            let args = params.iter().map(|(n, base)| format!("{n}?: {base}Key")).collect::<Vec<_>>().join(", ");
            let levels = w
                .levels
                .iter()
                .zip(&params)
                .map(|((leaf, _), (n, base))| format!("[{}, {n} === undefined ? undefined : {base}Key.at({n})]", q(leaf)))
                .collect::<Vec<_>>()
                .join(", ");
            let reads = w.types.iter().map(|t| format!("{}: {}", q(&t.leaf), t.read)).collect::<Vec<_>>().join(", ");
            self.line(&format!("/** Watches `{}` and what is under it; a key left out is any node of that level. For `Db2.changes`. */", w.tpath));
            self.line(&format!("export function {}({args}): CanWatch<{name}> {{", w.camel_name()));
            self.line(&format!("  return watching([{levels}], {{ {reads} }});"));
            self.line("}");
        }
    }

    /// The includes (`spec/sdk-dsl.md` 3.7), one object of them per listed type.
    fn includes(&mut self, all: &[V2Include]) {
        for (n, i) in all.iter().enumerate() {
            if n == 0 || all[n - 1].base != i.base {
                self.line(&format!("/** The references a page of `{}` can be read with (`Db2.include`). */", i.base));
                self.line(&format!("export const {}Include = {{", i.base));
            }
            let f = id(&camel(&i.field));
            let q_mark = if i.optional { "?." } else { "." };
            self.line(&format!("  {f}: new Include({}, (m: {}) => m.{f}{q_mark}text(), {}),", q(&i.target), i.read, i.target_read));
            if all.get(n + 1).is_none_or(|x| x.base != i.base) {
                self.line("};");
            }
        }
    }

    /// The subtree types (`spec/sdk-dsl.md` 3.6), what `Db2.getTree` reads.
    fn subtrees(&mut self, all: &[V2Subtree]) {
        for t in all {
            self.line(&format!("/** A `{}` node with what the profile may see under it (`Db2.getTree`). */", t.tpath));
            self.line(&format!("export interface {} {{", t.name));
            self.line(&format!("  readonly node: {};", t.read));
            for c in &t.children {
                self.line(&format!("  readonly {}: readonly {}[];", id(&camel(&c.member)), c.ty));
            }
            self.line("}");
            self.line(&format!("export const {} = {{", t.name));
            self.line("  /** Reads one node of a tree answer (`key`, `fields` and `children`). */");
            self.line(&format!("  fromWire(node: unknown): {} {{", t.name));
            self.line("    const under = (node as { children?: Record<string, readonly unknown[]> }).children ?? {};");
            self.line("    return {");
            self.line(&format!("      node: {}.fromWire(node),", t.read));
            for c in &t.children {
                self.line(&format!("      {}: (under[{}] ?? []).map((n) => {}.fromWire(n)),", id(&camel(&c.member)), q(&c.leaf), c.ty));
            }
            self.line("    };");
            self.line("  },");
            self.line("};");
        }
    }

    fn node(&mut self, n: &V2Node) -> Result<(), String> {
        let node = self.sc.node(&n.tpath).ok_or_else(|| format!("no type {}", n.tpath))?;
        if node.key.iter().any(|k| matches!(k.ty, Type::Float64)) {
            return Err(format!("--api 2 --lang ts: {} has a floating-point key part", n.tpath));
        }
        self.line(&format!("// ---- {} ----", n.tpath));
        self.enums(n, node);
        let kname = format!("{}Key", n.base);
        let twins = !matches!(node.twins, crate::ir::Twins::Unique);
        self.line(&format!("/** The key of a `{}` node. */", n.tpath));
        self.line(&format!("export interface {kname} {{"));
        for k in &node.key {
            self.line(&format!("  readonly {}: {};", id(&k.name), self.ty(n, &k.name, &k.ty)));
        }
        if twins {
            self.line("  /** The ordinal of a twin (`~` in paths), when the server named one. */");
            self.line("  readonly ordinal?: string | undefined;");
        }
        self.line("}");
        // What the profile grants on the type: the write calls ask for these (`spec/sdk-dsl.md` 3).
        let grants: Vec<&str> = [(n.draft.is_some(), "CanInsert"), (n.patch.is_some(), "CanUpdate"), (n.delete, "CanDelete"), (n.may_put(), "CanPut")]
            .into_iter()
            .filter_map(|(granted, brand)| granted.then_some(brand))
            .collect();
        // A name of its own even without a grant: the compiler's refusal then names the node type.
        let at = format!("{kname}At");
        let extends = if grants.is_empty() { "NodeKey".to_string() } else { format!("NodeKey, {}", grants.join(", ")) };
        self.line(&format!("/** A level of a path that ends at a `{}` node, with what the profile grants on it. */", n.tpath));
        self.line(&format!("export interface {at} extends {extends} {{}}"));
        // `Db2.insertAuto` takes the object itself, so it carries the insert grant.
        let inserts = n.draft.is_some();
        self.line(&if inserts { format!("const {kname}Codec = {{") } else { format!("export const {kname} = {{") });
        self.line(&format!("  /** The type's path, and the wire names of its key parts (`Db2.insertAuto` takes this object). */\n  tpath: {},", q(&n.tpath)));
        let names: Vec<String> = node.key.iter().map(|k| q(&k.name)).collect();
        self.line(&format!("  names: [{}] as readonly string[],", names.join(", ")));
        self.line("  /** Reads the `key` object of a node. */");
        self.line(&format!("  fromWire(key: unknown): {kname} {{"));
        self.line("    return {");
        for k in &node.key {
            self.line(&format!("      {}: required(key, {}, {}),", id(&k.name), q(&k.name), self.codec(n, &k.name, &k.ty)));
        }
        if twins {
            self.line("      ordinal: field(key, \"~\", W.string),");
        }
        self.line("    };");
        self.line("  },");
        self.line("  /** The `key` object. */");
        self.line(&format!("  toWire(k: {kname}): Record<string, unknown> {{"));
        self.line("    const m: Record<string, unknown> = {};");
        for k in &node.key {
            self.line(&format!("    m[{}] = {}.encode(k.{});", q(&k.name), self.codec(n, &k.name, &k.ty), id(&k.name)));
        }
        if twins {
            self.line("    if (k.ordinal !== undefined) m[\"~\"] = k.ordinal;");
        }
        self.line("    return m;");
        self.line("  },");
        self.line("  /** This level of a node's path, for `Db2`: `db.get(Read, ParentKey.at(..), ThisKey.at(..))`. */");
        self.line(&format!("  at(k: {kname}): {at} {{"));
        let cast = if grants.is_empty() { String::new() } else { format!(" as {at}") };
        self.line(&format!("    return {{ tpath: {}, wire: {kname}.toWire(k), names: {kname}.names }}{cast};", q(&n.tpath)));
        self.line("  },");
        self.line("};");
        if inserts {
            self.line(&format!("export const {kname} = {kname}Codec as typeof {kname}Codec & CanInsert;"));
        }
        for r in &n.reads {
            let slots = read_slots(n, r);
            let hidden: Vec<&str> = r.fields.iter().filter(|f| f.shown == Shown::Hidden).map(|f| f.name.as_str()).collect();
            self.line(&format!(
                "/** `{}` as the read of {} shows it{}. */",
                n.tpath,
                r.sources.iter().map(|s| format!("{s:?}").to_lowercase()).collect::<Vec<_>>().join(", "),
                if hidden.is_empty() { String::new() } else { format!("; hidden by the grant: {}", hidden.join(", ")) }
            ));
            for v in &slots.sums {
                let shown_of = |f: &str| read_case_field(r, f);
                self.sum(n, node, &format!("{}{}Case", r.name, pascal(&v.disc)), v, &shown_of, true)?;
            }
            self.line(&format!("export interface {} {{", r.name));
            self.line(&format!("  readonly key: {kname};"));
            for f in &slots.plain {
                let fd = node.field(&f.name).ok_or_else(|| format!("{}.{}", n.tpath, f.name))?;
                let t = if f.shown == Shown::Masked { "Masked".to_string() } else { self.ty(n, &f.name, &fd.ty) };
                if f.shown == Shown::Masked {
                    self.line("  /** Display text only: never a value of the plain type. */");
                }
                self.line(&format!("  readonly {}: {t}{};", id(&f.name), if f.optional { " | undefined" } else { "" }));
            }
            for v in &slots.sums {
                self.line(&format!("  readonly {}: {}{}Case;", id(&v.disc), r.name, pascal(&v.disc)));
            }
            self.line("}");
            self.line(&format!("export const {} = {{", r.name));
            self.line("  /** Reads one node of an answer (`key` and `fields`). */");
            self.line(&format!("  fromWire(node: unknown): {} {{", r.name));
            self.line("    const n = node as { key?: unknown; fields?: unknown };");
            self.line("    const f = n.fields;");
            self.line("    return {");
            self.line(&format!("      key: {kname}.fromWire(n.key),"));
            for f in &slots.plain {
                let fd = node.field(&f.name).ok_or_else(|| format!("{}.{}", n.tpath, f.name))?;
                let cd = if f.shown == Shown::Masked { "Masked.codec".to_string() } else { self.codec(n, &f.name, &fd.ty) };
                let call = if f.optional { "field" } else { "required" };
                self.line(&format!("      {}: {call}(f, {}, {cd}),", id(&f.name), q(&f.name)));
            }
            for v in &slots.sums {
                self.line(&format!("      {}: {}{}Case.fromWire(f),", id(&v.disc), r.name, pascal(&v.disc)));
            }
            self.line("    };");
            self.line("  },");
            self.line("};");
        }
        // Conditions (`where` / `after` of a write): the fields the profile shows plain, each a value or a `Cmp`.
        if let Some(r) = n.reads.first() {
            let slots = read_slots(n, r);
            let cond: Vec<_> = slots.plain.iter().filter(|f| f.shown == Shown::Plain).collect();
            if !cond.is_empty() {
                self.line(&format!(
                    "/** A condition on a `{}` node (`where` or `after` of a write): the fields it shows, each a value or a `Cmp`. */",
                    n.tpath
                ));
                self.line(&format!("export interface {}Cond {{", n.base));
                for f in &cond {
                    let fd = node.field(&f.name).ok_or_else(|| format!("{}.{}", n.tpath, f.name))?;
                    let t = self.ty(n, &f.name, &fd.ty);
                    self.line(&format!("  readonly {}?: {t} | Cmp<{t}>;", id(&f.name)));
                }
                self.line("}");
                self.line(&format!("export const {}Cond = {{", n.base));
                self.line("  /** The condition object: a value means equal. */");
                self.line(&format!("  toCond(c: {}Cond): Record<string, unknown> {{", n.base));
                self.line("    const m: Record<string, unknown> = {};");
                for f in &cond {
                    let fd = node.field(&f.name).ok_or_else(|| format!("{}.{}", n.tpath, f.name))?;
                    let cd = self.codec(n, &f.name, &fd.ty);
                    self.line(&format!("    if (c.{} !== undefined) m[{}] = condValue(c.{}, {cd});", id(&f.name), q(&f.name), id(&f.name)));
                }
                self.line("    return m;");
                self.line("  },");
                self.line("};");
            }
        }
        for (what, list, is_patch) in [("Draft", &n.draft, false), ("Patch", &n.patch, true)] {
            let Some(d) = list else { continue };
            let slots = write_slots(n, d, &what.to_lowercase()).map_err(|e| format!("--api 2 --lang ts: {e}"))?;
            let name = format!("{}{what}", n.base);
            for (v, _) in &slots.sums {
                let granted = |f: &str| d.iter().any(|w| w.name == f).then_some(false);
                self.sum(n, node, &format!("{name}{}Case", pascal(&v.disc)), v, &granted, false)?;
            }
            self.line(&if is_patch {
                format!("/** The fields an update of `{}` may change (the profile's update grant); a member left out stays. */", n.tpath)
            } else {
                format!("/** The fields an insert of `{}` sets (the profile's insert grant). */", n.tpath)
            });
            self.line(&format!("export interface {name} {{"));
            for w in &slots.plain {
                let t = self.ty(n, &w.name, &node.field(&w.name).ok_or_else(|| format!("{}.{}", n.tpath, w.name))?.ty);
                if is_patch {
                    self.line(&format!("  readonly {}?: Change<{t}>;", id(&w.name)));
                } else if w.required {
                    self.line(&format!("  readonly {}: {t};", id(&w.name)));
                } else {
                    self.line(&format!("  readonly {}?: {t};", id(&w.name)));
                }
            }
            for (v, req) in &slots.sums {
                let t = format!("{name}{}Case", pascal(&v.disc));
                if is_patch {
                    self.line(&format!("  readonly {}?: Change<{t}>;", id(&v.disc)));
                } else if *req {
                    self.line(&format!("  readonly {}: {t};", id(&v.disc)));
                } else {
                    self.line(&format!("  readonly {}?: {t};", id(&v.disc)));
                }
            }
            let adds: Vec<&crate::codegen::v2::V2Write> = if is_patch {
                slots.plain.iter().filter(|w| node.field(&w.name).is_some_and(|f| matches!(f.ty, Type::Int { .. } | Type::Decimal { .. }))).copied().collect()
            } else {
                vec![]
            };
            // A field of the patch may have the name (OliviaDB/oliviadb#922).
            let add = |w: &str| {
                super::names::distinct(format!("add{}", pascal(w)), |m| {
                    slots.plain.iter().any(|x| id(&x.name) == m) || slots.sums.iter().any(|(v, _)| id(&v.disc) == m)
                })
            };
            for w in &adds {
                let t = self.ty(n, &w.name, &node.field(&w.name).ok_or_else(|| format!("{}.{}", n.tpath, w.name))?.ty);
                self.line(&format!("  /** Add this amount to `{}` (the server adds it to the stored value). */", w.name));
                self.line(&format!("  readonly {}?: {t};", add(&w.name)));
            }
            self.line("}");
            self.line(&format!("export const {name} = {{"));
            if !adds.is_empty() {
                self.line("  /** The `add` object of the update: the amounts to add to numeric fields. */");
                self.line(&format!("  toAdd(d: {name}): Record<string, unknown> {{"));
                self.line("    const m: Record<string, unknown> = {};");
                for w in &adds {
                    let fd = node.field(&w.name).ok_or_else(|| format!("{}.{}", n.tpath, w.name))?;
                    let cd = self.codec(n, &w.name, &fd.ty);
                    let a = add(&w.name);
                    self.line(&format!("    if (d.{a} !== undefined) m[{}] = {cd}.encode(d.{a});", q(&w.name)));
                }
                self.line("    return m;");
                self.line("  },");
            }
            if is_patch {
                self.line("  /** The `fields` object of the update; clearing a required field is refused here, before any send. */");
            } else {
                self.line("  /** The `fields` object of the insert. */");
            }
            self.line(&format!("  toFields(d: {name}): Record<string, unknown> {{"));
            self.line("    const m: Record<string, unknown> = {};");
            for w in &slots.plain {
                let fd = node.field(&w.name).ok_or_else(|| format!("{}.{}", n.tpath, w.name))?;
                let cd = self.codec(n, &w.name, &fd.ty);
                let (idn, qn) = (id(&w.name), q(&w.name));
                if is_patch {
                    self.line(&format!("    if (d.{idn} !== undefined) {{"));
                    self.line(&format!("      const c = d.{idn};"));
                    self.line(&format!("      if (c.kind === \"set\") m[{qn}] = {cd}.encode(c.value);"));
                    if fd.optional {
                        self.line(&format!("      else if (c.kind === \"clear\") m[{qn}] = null;"));
                    } else {
                        self.line(&format!("      else if (c.kind === \"clear\") refuseClear({});", q(&format!("{}.{}", n.tpath, w.name))));
                    }
                    self.line("    }");
                } else if w.required {
                    self.line(&format!("    m[{qn}] = {cd}.encode(d.{idn});"));
                } else {
                    self.line(&format!("    if (d.{idn} !== undefined) m[{qn}] = {cd}.encode(d.{idn});"));
                }
            }
            for (v, req) in &slots.sums {
                let (idn, t) = (id(&v.disc), format!("{name}{}Case", pascal(&v.disc)));
                if is_patch {
                    self.line(&format!("    if (d.{idn} !== undefined) {{"));
                    self.line(&format!("      if (d.{idn}.kind === \"set\") {t}.put(d.{idn}.value, m);"));
                    self.line(&format!(
                        "      else if (d.{idn}.kind === \"clear\") refuseClear({});",
                        q(&format!("{}.{} selects the case of a variant", n.tpath, v.disc))
                    ));
                    self.line("    }");
                } else if *req {
                    self.line(&format!("    {t}.put(d.{idn}, m);"));
                } else {
                    self.line(&format!("    if (d.{idn} !== undefined) {t}.put(d.{idn}, m);"));
                }
            }
            self.line("    return m;");
            self.line("  },");
            self.line("};");
        }
        Ok(())
    }
}

pub fn render(sc: &Schema, opts: &DslOptions) -> Result<Vec<(String, String)>, String> {
    let m = v2_model(sc, opts)?;
    let d = super::dsl::dsl_model(sc, opts)?;
    let has_conditions = d.nodes.iter().any(|x| !x.conditions.is_empty());
    // Collect top-level schema-derived names so the runtime namespace import alias never collides
    // with a node or read type named `_v2` (OliviaDB/oliviadb#1140).
    let mut taken: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for n in &m.nodes {
        taken.insert(n.base.clone());
        taken.insert(format!("{}Key", n.base));
        taken.insert(format!("{}KeyAt", n.base));
        taken.insert(format!("{}Cond", n.base));
        taken.insert(format!("{}Draft", n.base));
        taken.insert(format!("{}Patch", n.base));
        taken.insert(format!("{}Bound", n.base));
        taken.insert(format!("{}Include", n.base));
        taken.insert(format!("{}Change", n.base));
        taken.insert(format!("{}Condition", n.base));
        for r in &n.reads {
            taken.insert(r.name.clone());
            taken.insert(format!("{}Fields", r.name));
        }
    }
    let ns = super::names::distinct("_v2".into(), |cand| taken.contains(cand));
    let mut w = W { sc, m: &m, out: String::new() };
    w.line("// Generated by `oliviadb codegen --lang ts --api 2`: do not edit (design sdk-0.6).");
    w.line(&format!(
        "// API 2 types of schema `{}`{}.",
        super::ts_doc(&m.schema),
        m.profile.as_ref().map(|p| format!(", profile `{}`", super::ts_doc(p))).unwrap_or_else(|| ", the whole schema with every grant".into())
    ));
    w.line("/* eslint-disable */");
    // Namespace import with static property checks (no `import.meta`, no filesystem reads, no
    // dynamic indexing or namespace destructuring): compiles as both CommonJS and ESM, lets
    // bundlers like esbuild tree-shake unused exports from `@olivia-db/client/v2`, and reports
    // both versions with the command to run instead of a raw ESM SyntaxError (OliviaDB/oliviadb#1140).
    w.line(&format!("import * as {ns} from \"@olivia-db/client/v2\";"));
    w.line("import type { CanDelete, CanInsert, CanPut, CanUpdate, CanWatch, Cmp, Codec, FindHit, NodeKey } from \"@olivia-db/client/v2\";");
    let mut req: Vec<&str> = vec![
        "Change",
        "Decimal",
        "Find",
        "GroupField",
        "Include",
        "Instant",
        "Listing",
        "Masked",
        "OrderField",
        "PlainDate",
        "Ref",
        "SumField",
        "W",
        "condValue",
        "field",
        "keyBound",
        "nodePath",
        "refuseClear",
        "required",
        "valueBound",
        "watching",
    ];
    if has_conditions {
        req.push("declaredCondition");
    }
    w.line("{");
    w.line(&format!("  const gen = {};", q(super::dsl_java::GENERATOR)));
    w.line("  const missing: string[] = [];");
    for name in &req {
        w.line(&format!("  if ({ns}.{name} === undefined) missing.push({});", q(name)));
    }
    w.line(&format!("  const abi = ({ns} as {{ RUNTIME_ABI?: unknown }}).RUNTIME_ABI;"));
    w.line(&format!("  if (missing.length > 0 || (typeof abi === \"number\" && abi !== {})) {{", super::dsl_java::RUNTIME_ABI));
    w.line(&format!("    const rawVer = ({ns} as {{ VERSION?: unknown }}).VERSION;"));
    w.line("    const ver = typeof rawVer === \"string\" && rawVer ? rawVer : \"0.7.0 or older\";");
    w.line(&format!(
        "    const why = missing.length > 0 ? `missing ${{missing.join(\", \")}} from \"@olivia-db/client/v2\"` : `runtime interface ${{abi}}, expected {}`;",
        super::dsl_java::RUNTIME_ABI
    ));
    w.line("    throw new globalThis.Error(");
    w.line("      `code generated by oliviadb ${gen} does not match installed @olivia-db/client ${ver} (${why}): ` +");
    w.line("      `update @olivia-db/client (npm install @olivia-db/client@${gen}), or regenerate with the oliviadb of the installed library (oliviadb codegen --lang ts --api 2)`");
    w.line("    );");
    w.line("  }");
    w.line("}");
    w.line(&format!("export type Change<T> = {ns}.Change<T>;"));
    w.line(&format!("export const Change = {ns}.Change;"));
    w.line(&format!("export type Decimal = {ns}.Decimal;"));
    w.line(&format!("export const Decimal = {ns}.Decimal;"));
    w.line(&format!("export type Find<T> = {ns}.Find<T>;"));
    w.line(&format!("export const Find = {ns}.Find;"));
    w.line(&format!("export type Instant = {ns}.Instant;"));
    w.line(&format!("export const Instant = {ns}.Instant;"));
    w.line(&format!("export type Masked = {ns}.Masked;"));
    w.line(&format!("export const Masked = {ns}.Masked;"));
    w.line(&format!("export type PlainDate = {ns}.PlainDate;"));
    w.line(&format!("export const PlainDate = {ns}.PlainDate;"));
    w.line(&format!("export type Ref<T = unknown> = {ns}.Ref<T>;"));
    w.line(&format!("export const Ref = {ns}.Ref;"));
    w.line(&format!("type Listing<T, B, C> = {ns}.Listing<T, B, C>;"));
    for helper in [
        "GroupField",
        "Include",
        "Listing",
        "OrderField",
        "SumField",
        "W",
        "condValue",
        "field",
        "keyBound",
        "nodePath",
        "refuseClear",
        "required",
        "valueBound",
        "watching",
    ] {
        w.line(&format!("const {helper} = {ns}.{helper};"));
    }
    // Declared conditions and index names are those of the same profile's model.
    for n in &m.nodes {
        w.node(n)?;
        if let Some(x) = d.nodes.iter().find(|x| x.tpath == n.tpath && !x.conditions.is_empty()) {
            w.out.push_str(&super::dsl_ts::condition_const(&n.base, &n.tpath, &x.conditions));
        }
    }
    w.out.push_str(&super::dsl_ts::index_names(&d.unique_indexes));
    if has_conditions {
        w.line(&format!("export const declaredCondition = {ns}.declaredCondition;"));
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
                    FindTy::Str => "string",
                    FindTy::Int { bits, .. } if int_bits(*bits) == 64 => "bigint",
                    FindTy::Int { .. } => "number",
                };
                format!("{}: {ty}", id(n))
            })
            .collect();
        let keys: Vec<String> = f.parts.iter().map(|(n, _)| format!("String({})", id(n))).collect();
        let by: Vec<String> = f.parts.iter().map(|(n, _)| q(n)).collect();
        w.line(&format!(
            "/** Asks `{}` by {} (the server chooses the index; `{}` serves it); the hits carry the record's root. */",
            f.type_path,
            f.parts.iter().map(|p| format!("`{}`", super::ts_doc(&p.0))).collect::<Vec<_>>().join(", "),
            super::ts_doc(&f.index)
        ));
        w.line(&format!("export function {}({}): Find<{}> {{", f.camel_name(), args.join(", "), f.root));
        w.line(&format!("  return new Find({}, [{}], [{}], (n) => {}.fromWire(n));", q(&f.type_path), by.join(", "), keys.join(", "), f.root));
        w.line("}");
    }
    let file = match (opts.package.as_deref(), &m.profile) {
        (Some(p), _) => format!("{p}.ts"),
        (None, Some(p)) => super::dsl_ts::file_of(&[&m.schema, p], "_v2.ts"),
        (None, None) => super::dsl_ts::file_of(&[&m.schema], "_admin_v2.ts"),
    };
    Ok(vec![(file, w.out)])
}
