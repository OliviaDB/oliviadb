// SPDX-License-Identifier: Apache-2.0
//! API 2 typed code in TypeScript (design `sdk-0.6`, 4.1, 12): per node type the key, one read type
//! per distinct read shape (a field is plain, `Masked`, or absent when the grant hides it; optional
//! is a separate fact), the draft of an insert and the patch of an update, with their wire codecs
//! from `@olivia-db/client/v2`. A `variant` is a discriminated union (the tag is `case`), so the
//! fields of one case are never read or written with those of another. What a write may set comes
//! from the write grant alone. Constructs the writer cannot make safe fail loudly and name the type.

use super::dsl::DslOptions;
use super::dsl_ts::id;
use super::pascal;
use super::v2::{FindTy, Shown, V2Model, V2Node, V2Variant, read_case_field, read_slots, v2_model, write_slots};
use crate::ir::{NodeType, Schema, Type};

fn q(s: &str) -> String {
    format!("{s:?}")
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
            self.line(&format!("/** `{}.{}`: {}. */", n.tpath, f.0, members.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", ")));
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
        self.line(&format!("/** The `{}` variant of `{}`: the fields of the case its `{}` selects. */", v.disc, n.tpath, v.disc));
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
        self.line(&format!("export const {kname} = {{"));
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
        self.line("};");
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
            self.line("}");
            self.line(&format!("export const {name} = {{"));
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
    let mut w = W { sc, m: &m, out: String::new() };
    w.line("// Generated by `oliviadb codegen --lang ts --api 2`: do not edit (design sdk-0.6).");
    w.line(&format!(
        "// API 2 types of schema `{}`{}.",
        m.schema,
        m.profile.as_ref().map(|p| format!(", profile `{p}`")).unwrap_or_else(|| ", the whole schema with every grant".into())
    ));
    w.line("/* eslint-disable */");
    w.line("import { Change, Decimal, Find, Instant, Masked, PlainDate, Ref, W, field, refuseClear, required } from \"@olivia-db/client/v2\";");
    w.line("import type { Codec } from \"@olivia-db/client/v2\";");
    w.line("export { Change, Decimal, Find, Instant, Masked, PlainDate, Ref };");
    for n in &m.nodes {
        w.node(n)?;
    }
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
            f.parts.iter().map(|p| format!("`{}`", p.0)).collect::<Vec<_>>().join(", "),
            f.index
        ));
        w.line(&format!("export function {}({}): Find<{}> {{", f.camel_name(), args.join(", "), f.root));
        w.line(&format!("  return new Find({}, [{}], [{}], (n) => {}.fromWire(n));", q(&f.type_path), by.join(", "), keys.join(", "), f.root));
        w.line("}");
    }
    let file = match (opts.package.as_deref(), &m.profile) {
        (Some(p), _) => format!("{p}.ts"),
        (None, Some(p)) => format!("{}_{}_v2.ts", m.schema, p),
        (None, None) => format!("{}_admin_v2.ts", m.schema),
    };
    Ok(vec![(file, w.out)])
}
