// SPDX-License-Identifier: Apache-2.0
//! Java source from a [`Mapping`]: per segment a record annotated for the Java DL/I mapping
//! (`com.oliviadb.dli.mapping`: `@Segment`, `@Field`, `@Key`, `@When`), per root segment an
//! `OliviaDbRepository` (Spring Data, `com.oliviadb.data`), per PSB a class with the operations
//! its PCBs allow on each sensitive segment.
//!
//! Types: character fields are `String`; packed and zoned decimal and binary fields without
//! decimal places are `long` up to 18 zoned or 17 packed digits or 4 binary bytes, else `BigDecimal`;
//! bytes are `byte[]`; a field of a REDEFINES variant is boxed (it is null when the variant does
//! not apply).

use crate::layout::Enc;
use crate::mapping::{FieldMap, Mapping, SegMap};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// Records with `parent` set, no Spring types.
    Plain,
    /// Aggregates with `@Child` lists and `OliviaDbRepository` for Spring Boot 4 (the Java SDK's
    /// `spring-data-oliviadb`).
    SpringBoot4,
    /// The same source for Spring Boot 3.5 (the Java SDK's `spring-data-oliviadb-boot3`): the
    /// generated code uses only `com.oliviadb.data` and `com.oliviadb.dli.mapping`, whose
    /// packages and signatures are the same in both builds, so the text is the Boot 4 text; the
    /// target decides which artifact the project depends on (docs/dli-codegen-java.md).
    SpringBoot3,
}

impl Target {
    /// Aggregates with `@Child` lists and repositories (every target but `plain`).
    pub fn aggregates(self) -> bool {
        self != Target::Plain
    }
}

impl Target {
    pub fn parse(s: &str) -> Result<Target, String> {
        match s {
            "plain" => Ok(Target::Plain),
            "spring-boot-4" => Ok(Target::SpringBoot4),
            "spring-boot-3" => Ok(Target::SpringBoot3),
            o => Err(format!("--target {o}: spring-boot-3, spring-boot-4 or plain")),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Target::Plain => "plain",
            Target::SpringBoot4 => "spring-boot-4",
            Target::SpringBoot3 => "spring-boot-3",
        }
    }
}

const KEYWORDS: [&str; 17] =
    ["class", "int", "long", "new", "package", "public", "private", "return", "static", "short", "this", "void", "default", "enum", "record", "final", "byte"];

/// A COBOL name as a Java identifier: `PA-ACCT-ID` is `paAcctId` (`PaAcctId` for a type).
pub fn camel(cobol: &str, upper: bool) -> String {
    let mut s = String::new();
    let mut up = upper;
    for c in cobol.to_lowercase().chars() {
        if matches!(c, '-' | '_' | ' ' | '#' | '@' | '$') {
            up = true;
        } else if c.is_alphanumeric() {
            s.extend(if up { c.to_uppercase().collect::<Vec<_>>() } else { vec![c] });
            up = false;
        }
    }
    if s.is_empty() || s.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        s.insert(0, if upper { 'S' } else { 'f' });
    }
    if KEYWORDS.contains(&s.as_str()) {
        s.push('_');
    }
    s
}

fn constant(cobol: &str) -> String {
    let mut s: String = cobol.to_uppercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    if s.chars().next().is_none_or(|c| c.is_ascii_digit()) {
        s.insert_str(0, "V_");
    }
    s
}

fn lit(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// A name inside a Javadoc: it cannot end the comment, and no `\u` is left for the compiler to read.
fn jdoc(s: &str) -> String {
    s.replace("*/", "* /").replace("\\u", "/u")
}

/// A DBD's sub-package: a reserved word of Java (JLS 3.9) takes a `_`.
fn package_name(dbd: &str) -> String {
    const RESERVED: &str = " abstract assert boolean break byte case catch char class const continue default do double else enum extends final finally float for goto if implements import instanceof int interface long native new package private protected public return short static strictfp super switch synchronized this throw throws transient try void volatile while true false null ";
    let name = dbd.to_lowercase();
    if RESERVED.contains(&format!(" {name} ")) { format!("{name}_") } else { name }
}

/// The Java type of a field.
pub fn java_type(f: &FieldMap) -> String {
    let variant = f.when.is_some();
    match f.enc {
        Enc::Char => "String".into(),
        Enc::Hex => "byte[]".into(),
        Enc::Packed { scale, .. } | Enc::Zoned { scale, .. } | Enc::Binary { scale, .. } => {
            let digits = match f.enc {
                Enc::Packed { .. } => 2 * f.length - 1,
                Enc::Zoned { separate, .. } => f.length - usize::from(separate),
                _ if f.length >= 8 => 19,
                _ => f.length * 2 + 1,
            };
            let unsigned_wide = matches!(f.enc, Enc::Binary { signed: false, .. }) && f.length >= 8;
            if scale > 0 || digits > 18 || unsigned_wide {
                "BigDecimal".into()
            } else if variant {
                "Long".into()
            } else {
                "long".into()
            }
        }
    }
}

fn boxed(t: &str) -> &str {
    match t {
        "long" => "Long",
        o => o,
    }
}

fn field_annotation(f: &FieldMap) -> String {
    let mut a = format!("@Field(name = {}, offset = {}, length = {}", lit(&f.name), f.offset, f.length);
    let (ty, scale, signed) = match f.enc {
        Enc::Char => (None, 0, true),
        Enc::Hex => (Some("HEX"), 0, true),
        Enc::Packed { scale, signed } => (Some("PACKED"), scale, signed),
        Enc::Zoned { scale, signed, .. } => (Some("ZONED"), scale, signed),
        Enc::Binary { scale, signed, .. } => (Some("BINARY"), scale, signed),
    };
    if let Some(t) = ty {
        a += &format!(", type = FieldType.{t}");
    }
    if scale != 0 {
        a += &format!(", scale = {scale}");
    }
    if !matches!(f.enc, Enc::Char | Enc::Hex) && !signed {
        a += ", signed = false";
    }
    if let Enc::Zoned { leading: true, .. } = f.enc {
        a += ", signLeading = true";
    }
    if let Enc::Zoned { separate: true, .. } = f.enc {
        a += ", signSeparate = true";
    }
    if let Enc::Binary { native: true, .. } = f.enc {
        a += ", nativeOrder = true";
    }
    a + ")"
}

/// The Java files of a mapping: path under the source root to text, in path order.
pub fn generate(m: &Mapping, pkg: &str, target: Target) -> Result<BTreeMap<String, String>, String> {
    let mut files = BTreeMap::new();
    let dirp = pkg.replace('.', "/");
    for db in &m.databases {
        let sub = package_name(&db.dbd);
        let sub: String = sub.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        let sub = if sub.chars().next().is_none_or(|c| c.is_ascii_digit()) { format!("db{sub}") } else { sub };
        let p = format!("{pkg}.{sub}");
        let class_of: BTreeMap<&str, String> = db.segments.iter().map(|s| (s.name.as_str(), camel(&s.name, true))).collect();
        let mut seen: BTreeSet<&String> = BTreeSet::new();
        for s in &db.segments {
            let cls = &class_of[s.name.as_str()];
            if !seen.insert(cls) {
                return Err(format!("{}: segments {} and another are both the Java class {cls}", db.dbd, s.name));
            }
            let children: Vec<&SegMap> = db.segments.iter().filter(|c| c.parent.as_deref() == Some(s.name.as_str())).collect();
            files.insert(format!("{dirp}/{sub}/{cls}.java"), record(&p, &db.dbd, s, &class_of, &children, target)?);
            if s.parent.is_none()
                && target.aggregates()
                && let Some(key) = key_type(s)
            {
                let ops = psb_ops(m, &db.dbd, &s.name);
                files.insert(format!("{dirp}/{sub}/{cls}Repository.java"), repository(&p, &db.dbd, s, cls, &key, &ops));
            }
        }
    }
    for psb in &m.psbs {
        let cls = camel(&psb.name, true);
        files.insert(format!("{dirp}/psb/{cls}.java"), psb_class(&format!("{pkg}.psb"), psb, &cls));
    }
    Ok(files)
}

fn key_comp(s: &SegMap) -> Option<&FieldMap> {
    let k = s.key.as_ref()?;
    s.fields.iter().find(|f| f.when.is_none() && (f.dbd_name.as_ref() == Some(k) || &f.name == k))
}

fn key_type(s: &SegMap) -> Option<String> {
    let f = key_comp(s)?;
    Some(boxed(&java_type(f)).to_string())
}

/// PSB name to the operations its PCBs allow on `seg` of `dbd`.
fn psb_ops(m: &Mapping, dbd: &str, seg: &str) -> Vec<(String, Vec<String>)> {
    let mut out = vec![];
    for p in &m.psbs {
        let mut ops: BTreeSet<String> = BTreeSet::new();
        let mut sensitive = false;
        for c in p.pcbs.iter().filter(|c| c.dbd == dbd) {
            for s in c.segments.iter().filter(|s| s.name == seg) {
                sensitive = true;
                ops.extend(s.operations.iter().cloned());
            }
        }
        if sensitive {
            out.push((p.name.clone(), ["get", "replace", "insert", "delete"].iter().filter(|o| ops.contains(**o)).map(|o| o.to_string()).collect()));
        }
    }
    out
}

fn record(pkg: &str, dbd: &str, s: &SegMap, class_of: &BTreeMap<&str, String>, children: &[&SegMap], target: Target) -> Result<String, String> {
    let cls = &class_of[s.name.as_str()];
    let mut out = String::new();
    out += "// Generated by oliviadb codegen java from the DBD";
    out += if s.copybook.is_some() { " and a copybook; do not edit.\n" } else { "; do not edit.\n" };
    out += &format!("package {pkg};\n\n");
    // Imports are added once the body is known.
    let head_end = out.len();
    out += &format!("\n/** Segment {} of {}", jdoc(&s.name), jdoc(dbd));
    if let Some((m, r)) = &s.copybook {
        out += &if r.is_empty() { format!(" (layout: copybook {})", jdoc(m)) } else { format!(" (layout: {} of copybook {})", jdoc(r), jdoc(m)) };
    } else {
        out += " (layout: the DBD's FIELD statements)";
    }
    out += ". */\n";
    let root = s.parent.is_none();
    out += &format!("@Segment(name = {}", lit(&s.name));
    if target == Target::Plain || root {
        out += &format!(", database = {}", lit(dbd));
    }
    out += &format!(", length = {}", s.bytes);
    if target == Target::Plain
        && let Some(p) = &s.parent
    {
        out += &format!(", parent = {}.class", class_of[p.as_str()]);
    }
    out += ")\n";
    out += &format!("public record {cls}(\n");
    let key = key_comp(s).map(|f| f.name.clone());
    let mut used: BTreeSet<String> = BTreeSet::new();
    let mut params: Vec<String> = vec![];
    let mut consts: Vec<String> = vec![];
    let mut const_names: BTreeSet<String> = BTreeSet::new();
    let mut comps: Vec<&FieldMap> = s.fields.iter().collect();
    comps.sort_by_key(|f| (f.offset, f.when.is_some(), f.name.clone()));
    for f in comps {
        let mut n = camel(&f.name, false);
        let base = n.clone();
        let mut i = 2;
        while !used.insert(n.clone()) {
            n = format!("{base}{i}");
            i += 1;
        }
        let mut a = String::from("        ");
        if let Some(d) = f.dbd_name.as_ref().filter(|d| **d != f.name) {
            a += &format!("/** DBD field {}. */ ", jdoc(d));
        }
        if key.as_ref() == Some(&f.name) {
            match &s.key {
                Some(k) if *k == f.name => a += "@Key ",
                Some(k) => a += &format!("@Key({}) ", lit(k)),
                None => {}
            }
        }
        if let Some(c) = &f.when {
            let vs: Vec<String> = c.values.iter().map(|v| lit(v)).collect();
            a += &format!("@When(field = {}, values = {{{}}}) ", lit(&c.field), vs.join(", "));
        }
        let jt = java_type(f);
        a += &format!("{} {jt} {n}", field_annotation(f));
        params.push(a);
        for (v, label) in &f.labels {
            let mut c = constant(label);
            while !const_names.insert(c.clone()) {
                c.push('_');
            }
            let (ty, val) = match jt.as_str() {
                "String" => ("String".to_string(), lit(v)),
                "BigDecimal" => ("BigDecimal".to_string(), format!("new BigDecimal({})", lit(v))),
                "byte[]" => continue,
                _ => ("long".to_string(), format!("{v}L")),
            };
            consts.push(format!("    /** {} value of condition {}. */\n    public static final {ty} {c} = {val};\n", jdoc(&f.name), jdoc(label)));
        }
    }
    if target.aggregates() {
        for c in children {
            let cc = &class_of[c.name.as_str()];
            let mut n = camel(&format!("{}-list", c.name), false);
            while !used.insert(n.clone()) {
                n.push('_');
            }
            params.push(format!("        /** Dependent segments {}. */ @Child List<{cc}> {n}", jdoc(&c.name)));
        }
    }
    out += &params.join(",\n");
    out += ") {\n";
    for c in consts {
        out += &c;
    }
    out += "}\n";
    let mut imports: BTreeSet<&str> = BTreeSet::new();
    imports.insert("com.oliviadb.dli.mapping.Segment");
    for (needle, import) in [
        ("@Field(", "com.oliviadb.dli.mapping.Field"),
        ("FieldType.", "com.oliviadb.dli.mapping.FieldType"),
        ("@Key", "com.oliviadb.dli.mapping.Key"),
        ("@When(", "com.oliviadb.dli.mapping.When"),
        ("BigDecimal", "java.math.BigDecimal"),
        ("@Child", "com.oliviadb.data.Child"),
        ("List<", "java.util.List"),
    ] {
        if out[head_end..].contains(needle) {
            imports.insert(import);
        }
    }
    let list: String = imports.iter().map(|i| format!("import {i};\n")).collect();
    out.insert_str(head_end, &list);
    Ok(out)
}

fn repository(pkg: &str, dbd: &str, s: &SegMap, cls: &str, key: &str, ops: &[(String, Vec<String>)]) -> String {
    let mut o = String::from("// Generated by oliviadb codegen java from the DBD and PSB sources; do not edit.\n");
    o += &format!("package {pkg};\n\nimport com.oliviadb.data.repository.OliviaDbRepository;\n\n");
    o += &format!("/**\n * Aggregates of root segment {} of {dbd}, by the key of its sequence field.\n", jdoc(&s.name));
    if ops.is_empty() {
        o += " * No PSB of the library is sensitive to the segment.\n";
    }
    for (p, v) in ops {
        o += &format!(" * PSB {} allows: {}.\n", jdoc(p), if v.is_empty() { "no operation (see its PROCOPT)".to_string() } else { v.join(", ") });
    }
    o += " */\n";
    o += &format!("public interface {cls}Repository extends OliviaDbRepository<{cls}, {key}> {{}}\n");
    o
}

fn psb_class(pkg: &str, psb: &crate::mapping::PsbMap, cls: &str) -> String {
    // "DBD.SEGMENT" to its operations and PROCOPTs.
    let mut by: BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)> = BTreeMap::new();
    for c in &psb.pcbs {
        for s in &c.segments {
            let e = by.entry(format!("{}.{}", c.dbd, s.name)).or_default();
            e.0.extend(s.operations.iter().cloned());
            e.1.insert(s.procopt.clone());
        }
    }
    let mut o = String::from("// Generated by oliviadb codegen java from the PSB source; do not edit.\n");
    o += &format!("package {pkg};\n\nimport java.util.Map;\nimport java.util.Set;\n\n");
    o += &format!(
        "/**\n * PSB {}: the segments its PCBs are sensitive to and the operations their PROCOPT allows\n * (get, replace, insert, delete), keyed {}.\n */\n",
        jdoc(&psb.name),
        "\"DBD.SEGMENT\""
    );
    o += &format!("public final class {cls} {{\n    public static final String NAME = {};\n\n", lit(&psb.name));
    o += "    /** The operations allowed on each sensitive segment. */\n";
    o += "    public static final Map<String, Set<String>> OPERATIONS = Map.ofEntries(";
    let ents: Vec<String> = by
        .iter()
        .map(|(k, (ops, _))| {
            let ordered: Vec<String> = ["get", "replace", "insert", "delete"].iter().filter(|x| ops.contains(**x)).map(|x| lit(x)).collect();
            format!("\n            Map.entry({}, Set.of({}))", lit(k), ordered.join(", "))
        })
        .collect();
    o += &ents.join(",");
    o += ");\n\n    /** The PROCOPT of each sensitive segment as the PSB gives it. */\n    public static final Map<String, String> PROCOPT = Map.ofEntries(";
    let ents: Vec<String> =
        by.iter().map(|(k, (_, p))| format!("\n            Map.entry({}, {})", lit(k), lit(&p.iter().cloned().collect::<Vec<_>>().join(",")))).collect();
    o += &ents.join(",");
    o += ");\n\n";
    o += &format!("    private {cls}() {{}}\n}}\n");
    o
}
