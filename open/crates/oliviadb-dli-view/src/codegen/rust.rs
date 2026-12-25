// SPDX-License-Identifier: Apache-2.0
//! Rust from a [`Mapping`]: per database a module of segment structs, per PSB a type on
//! `oliviadb-dli` with, for each sensitive segment, only the methods its PROCOPT allows.

use super::{Access, accesses, constant, module, ordered, pascal, snake, unique, unique_key};
use crate::layout::Enc;
use crate::mapping::{FieldMap, Mapping, PsbMap, SegMap};
use std::collections::{BTreeMap, BTreeSet};

const RUNTIME: &str = include_str!("runtime.rs.txt");

const KEYWORDS: [&str; 54] = [
    "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "crate", "do", "dyn", "else", "enum", "extern", "false", "final", "fn",
    "for", "gen", "if", "impl", "in", "let", "loop", "macro", "match", "mod", "move", "mut", "override", "priv", "pub", "ref", "return", "self", "static",
    "struct", "super", "trait", "true", "try", "type", "typeof", "unsafe", "unsized", "use", "virtual", "where", "while", "yield", "union", "data", "cp",
];

fn ident(cobol: &str) -> String {
    let s = snake(cobol);
    if KEYWORDS.contains(&s.as_str()) { format!("{s}_") } else { s }
}

/// The struct of a segment; names the generated code uses itself get a suffix.
fn type_name(segment: &str) -> String {
    let s = pascal(segment);
    if ["Box", "Decimal", "Err", "None", "Ok", "Option", "Result", "Self", "Some", "String", "Vec"].contains(&s.as_str()) { format!("{s}Segment") } else { s }
}

fn lit(s: &str) -> String {
    format!("{s:?}")
}

#[derive(Clone, Copy, PartialEq)]
enum Ty {
    Text,
    Bytes,
    Int,
    Decimal,
}

fn ty(f: &FieldMap) -> Ty {
    match f.enc {
        Enc::Char => Ty::Text,
        Enc::Hex => Ty::Bytes,
        _ if crate::javagen::java_type(f).eq_ignore_ascii_case("long") => Ty::Int,
        _ => Ty::Decimal,
    }
}

fn owned(t: Ty) -> &'static str {
    match t {
        Ty::Text => "String",
        Ty::Bytes => "Vec<u8>",
        Ty::Int => "i64",
        Ty::Decimal => "Decimal",
    }
}

/// The key type as `Keyed::Key` names it.
fn key_of(t: Ty) -> &'static str {
    match t {
        Ty::Text => "str",
        Ty::Bytes => "[u8]",
        Ty::Int => "i64",
        Ty::Decimal => "Decimal",
    }
}

fn param(t: Ty) -> &'static str {
    match t {
        Ty::Text => "&str",
        Ty::Bytes => "&[u8]",
        Ty::Int => "i64",
        Ty::Decimal => "&Decimal",
    }
}

/// `(kind, signed, scale)` of a numeric encoding.
fn number(enc: &Enc) -> (&'static str, bool, usize) {
    match *enc {
        Enc::Packed { scale, signed } => ("rt::Number::Packed", signed, scale as usize),
        Enc::Zoned { scale, signed, leading: false, separate: false } => ("rt::Number::Zoned(cp)", signed, scale as usize),
        Enc::Zoned { scale, signed, leading: true, separate: false } => ("rt::Number::ZonedLeading(cp)", signed, scale as usize),
        Enc::Zoned { scale, signed, leading: false, separate: true } => ("rt::Number::ZonedSeparate(cp)", signed, scale as usize),
        Enc::Zoned { scale, signed, leading: true, separate: true } => ("rt::Number::ZonedSeparateLeading(cp)", signed, scale as usize),
        Enc::Binary { scale, signed, native: false } => ("rt::Number::Binary", signed, scale as usize),
        Enc::Binary { scale, signed, native: true } => ("rt::Number::Native(cp)", signed, scale as usize),
        Enc::Char | Enc::Hex => ("", true, 0),
    }
}

fn at(s: &SegMap, f: &FieldMap) -> String {
    format!("rt::at({}, {}, {})", lit(&format!("{}.{}", s.name, f.name)), f.offset, f.length)
}

fn read(s: &SegMap, f: &FieldMap, data: &str) -> String {
    let at = at(s, f);
    let (kind, signed, scale) = number(&f.enc);
    match ty(f) {
        Ty::Text => format!("rt::text({data}, {at}, cp)?"),
        Ty::Bytes => format!("rt::bytes({data}, {at})?"),
        Ty::Int => format!("rt::int({data}, {at}, {kind}, {signed})?"),
        Ty::Decimal => format!("rt::decimal({data}, {at}, {kind}, {signed}, {scale})?"),
    }
}

/// The statement that writes `value` (a place of the field's type) into `out`.
fn put(s: &SegMap, f: &FieldMap, value: &str, borrowed: bool) -> String {
    let at = at(s, f);
    let (kind, signed, scale) = number(&f.enc);
    let by_ref = if borrowed { value.to_string() } else { format!("&{value}") };
    let by_value = if borrowed { format!("*{value}") } else { value.to_string() };
    match ty(f) {
        Ty::Text => format!("rt::put_text(&mut out, {at}, cp, {by_ref})?;"),
        Ty::Bytes => format!("rt::put_bytes(&mut out, {at}, {by_ref})?;"),
        Ty::Int => format!("rt::put_int(&mut out, {at}, {kind}, {signed}, {by_value})?;"),
        Ty::Decimal => format!("rt::put_decimal(&mut out, {at}, {kind}, {signed}, {scale}, {by_ref})?;"),
    }
}

fn attrs(s: &SegMap) -> Vec<(&FieldMap, String)> {
    let mut used = BTreeSet::new();
    ordered(s).into_iter().map(|f| (f, unique(&mut used, ident(&f.name)))).collect()
}

/// `matches!(<selector as text>, "A" | "B")`, and the selector's field.
fn selects<'a>(s: &SegMap, f: &FieldMap, attrs: &'a [(&FieldMap, String)]) -> Result<(&'a (&'a FieldMap, String), String), String> {
    let c = f.when.as_ref().expect("a variant");
    let by = attrs
        .iter()
        .find(|(x, _)| x.name == c.field && x.when.is_none())
        .ok_or_else(|| format!("{}: {} is selected by {}, which is not a field", s.name, f.name, c.field))?;
    if ty(by.0) == Ty::Bytes {
        return Err(format!("{}: {} is selected by the bytes of {}; select by characters or a number", s.name, f.name, c.field));
    }
    let values: Vec<String> = c.values.iter().map(|v| lit(v)).collect();
    Ok((by, values.join(" | ")))
}

fn segment_struct(dbd: &str, s: &SegMap, cls: &str, what: &str) -> Result<String, String> {
    let attrs = attrs(s);
    let layout = match &s.copybook {
        Some((m, r)) if r.is_empty() => format!("copybook {m}"),
        Some((m, r)) => format!("{r} of copybook {m}"),
        None => "the DBD's FIELD statements".into(),
    };
    let mut o =
        format!("\n/// Segment {} of {dbd} ({what}: {}).\n#[derive(Debug, Clone, PartialEq, Eq)]\npub struct {cls} {{\n", s.name, layout.replace('\n', " "));
    for (f, a) in &attrs {
        if let Some(d) = f.dbd_name.as_ref().filter(|d| **d != f.name) {
            o += &format!("    /// DBD field {d}.\n");
        }
        let t = owned(ty(f));
        if f.when.is_some() {
            o += &format!("    pub {a}: Option<{t}>,\n");
        } else {
            o += &format!("    pub {a}: {t},\n");
        }
    }
    o += "}\n";
    let mut constants = BTreeSet::new();
    let mut body = String::new();
    for (f, _) in &attrs {
        for (v, label) in &f.labels {
            let t = ty(f);
            if t == Ty::Bytes {
                continue;
            }
            let c = unique(&mut constants, constant(label));
            body += &format!("    /// {} value of condition {label}.\n", f.name);
            match v.trim().parse::<i64>() {
                Ok(n) if t == Ty::Int => body += &format!("    pub const {c}: i64 = {n};\n"),
                _ => body += &format!("    pub const {c}: &'static str = {};\n", lit(v)),
            }
        }
    }
    if !body.is_empty() {
        o += &format!("\nimpl {cls} {{\n{body}}}\n");
    }
    o += &format!(
        "\nimpl rt::Segment for {cls} {{\n    const NAME: &'static str = {};\n    const DBD: &'static str = {};\n    const LENGTH: usize = {};\n\n",
        lit(&s.name),
        lit(dbd),
        s.bytes
    );
    let from_bytes = o.len();
    for (f, a) in attrs.iter().filter(|(f, _)| f.when.is_none()) {
        o += &format!("        let {a} = {};\n", read(s, f, "data"));
    }
    for (f, a) in attrs.iter().filter(|(f, _)| f.when.is_some()) {
        let (by, values) = selects(s, f, &attrs)?;
        let selector = match ty(by.0) {
            Ty::Text => format!("{}.as_str()", by.1),
            _ => format!("{}.to_string().as_str()", by.1),
        };
        o += &format!("        let {a} = if matches!({selector}, {values}) {{ Some({}) }} else {{ None }};\n", read(s, f, "data"));
    }
    let names: Vec<&str> = attrs.iter().map(|(_, a)| a.as_str()).collect();
    o += &format!("        Ok({cls} {{ {} }})\n    }}\n\n", names.join(", "));
    // A segment of packed and binary fields alone decodes without the code page.
    let cp = if o[from_bytes..].contains("cp)") { "cp" } else { "_cp" };
    o.insert_str(from_bytes, &format!("    fn from_bytes(data: &[u8], {cp}: rt::CodePage) -> rt::Result<Self> {{\n"));
    o += "    fn to_bytes(&self, cp: rt::CodePage, base: Option<&[u8]>) -> rt::Result<Vec<u8>> {\n        let mut out = Self::blank_bytes(cp, base);\n";
    for (f, a) in attrs.iter().filter(|(f, _)| f.when.is_none()) {
        o += &format!("        {}\n", put(s, f, &format!("self.{a}"), false));
    }
    for (f, a) in attrs.iter().filter(|(f, _)| f.when.is_some()) {
        let (by, values) = selects(s, f, &attrs)?;
        let selector = match ty(by.0) {
            Ty::Text => format!("{}.as_str()", read(s, by.0, "&out")),
            _ => format!("{}.to_string().as_str()", read(s, by.0, "&out")),
        };
        let message = format!("{}.{} is set, but {} selects another variant", s.name, f.name, by.0.name);
        o += &format!(
            "        if let Some(v) = &self.{a} {{\n            if !matches!({selector}, {values}) {{\n                return Err(rt::Error::Codec({}.into()));\n            }}\n            {}\n        }}\n",
            lit(&message),
            put(s, f, "v", true)
        );
    }
    o += "        Ok(out)\n    }\n}\n";
    if let Some((k, name)) = unique_key(s) {
        let a = &attrs.iter().find(|(f, _)| f.name == k.name && f.when.is_none()).expect("the key field").1;
        let t = ty(k);
        o += &format!("\nimpl rt::Keyed for {cls} {{\n    type Key = {};\n    const KEY_FIELD: &'static str = {};\n\n", key_of(t), lit(name));
        o += &format!("    fn key(&self) -> &Self::Key {{\n        &self.{a}\n    }}\n\n");
        // The key's bytes are the field's, encoded in place and cut out.
        o += &format!(
            "    fn key_bytes(key: &Self::Key, cp: rt::CodePage) -> rt::Result<Vec<u8>> {{\n        let mut out = vec![cp.blank(); {}];\n",
            k.offset + k.length
        );
        o += &format!("        {}\n        Ok(out.split_off({}))\n    }}\n}}\n", put(s, k, "key", true).replace(", cp, *key", ", cp, key"), k.offset);
    }
    Ok(o)
}

fn database(dbd: &str, segments: &[SegMap]) -> Result<String, String> {
    let mut seen = BTreeSet::new();
    let mut body = String::new();
    for s in segments {
        if !seen.insert(type_name(&s.name)) {
            return Err(format!("{dbd}: segments {} and another are both the Rust type {}", s.name, type_name(&s.name)));
        }
        body += &segment_struct(dbd, s, &type_name(&s.name), "layout")?;
    }
    let mut o = format!("// Generated by oliviadb codegen rust from the DBD and copybooks; do not edit.\n//! The segments of {dbd}.\n");
    // A database without segments (GSAM) has nothing to import.
    if !segments.is_empty() {
        o += "\nuse super::runtime as rt;\n";
    }
    if body.contains("Decimal,") || body.contains("Decimal>") || body.contains("= Decimal;") {
        o += "use oliviadb::v2::Decimal;\n";
    }
    o += &body;
    Ok(o)
}

fn class_ref(a: &Access, s: &SegMap) -> String {
    format!("{}::{}", module(a.dbd), type_name(&s.name))
}

fn accessor(a: &Access, cls: &str, record: &str) -> String {
    let seg = a.segment();
    let above = &a.path[..a.path.len() - 1];
    let key_type = |s: &SegMap| unique_key(s).map(|(f, _)| ty(f));
    // A level is addressed by its unique sequence field, else by its position.
    let address = |s: &SegMap, name: &str| match key_type(s) {
        Some(t) => (format!("{name}key"), param(t)),
        None => (format!("{name}position"), "usize"),
    };
    let mut used = BTreeSet::from(["key".to_string(), "position".to_string(), "record".to_string(), "limit".to_string()]);
    let parents: Vec<(String, &str, &SegMap)> = above
        .iter()
        .map(|s| {
            let (n, t) = address(s, &format!("{}_", snake(&s.name)));
            (unique(&mut used, n), t, *s)
        })
        .collect();
    let params: String = parents.iter().map(|(n, t, _)| format!(", {n}: {t}")).collect();
    let step = |n: &str, s: &SegMap| match key_type(s) {
        Some(t) => {
            let by_ref = if t == Ty::Int { format!("&{n}") } else { n.to_string() };
            format!("self.0.key_step::<{}>({by_ref})?", class_ref(a, s))
        }
        None => format!("rt::Step::nth::<{}>({n})", class_ref(a, s)),
    };
    let above_steps: Vec<String> = parents.iter().map(|(n, _, s)| step(n, s)).collect();
    let full = |own: String| {
        let mut v = above_steps.clone();
        v.push(own);
        v.join(", ")
    };
    let place = format!("{}, {}", lit(a.dbd), a.pcb);
    let ops = ["get", "replace", "insert", "delete"].iter().filter(|o| a.operations.contains(**o)).copied().collect::<Vec<_>>();
    let mut o = format!(
        "\n/// Segment {} of {} under PROCOPT={}: {}.\npub struct {cls}<'a, 's>(&'a mut rt::Session<'s>);\n\nimpl {cls}<'_, '_> {{",
        seg.name,
        a.dbd,
        a.procopt,
        if ops.is_empty() { "no operation".to_string() } else { ops.join(", ") }
    );
    let (own, own_type) = address(seg, "");
    if a.operations.contains("get") {
        o += &format!("\n    pub fn get(&mut self{params}, {own}: {own_type}) -> rt::Result<Option<{record}>> {{\n");
        o += &format!("        let path = [{}];\n        self.0.get({place}, &path)\n    }}\n", full(step(&own, seg)));
        o += &format!("\n    pub fn list(&mut self{params}, limit: Option<usize>) -> rt::Result<Vec<{record}>> {{\n");
        o += &format!("        let above = [{}];\n        self.0.list({place}, &above, limit)\n    }}\n", above_steps.join(", "));
    }
    if a.operations.contains("insert") && a.writable() {
        o += &format!("\n    pub fn insert(&mut self{params}, record: &{record}) -> rt::Result<()> {{\n");
        o += &format!("        let above = [{}];\n        self.0.insert({place}, &above, record)\n    }}\n", above_steps.join(", "));
    }
    if a.operations.contains("replace") && a.writable() {
        let (extra, last) = match unique_key(a.record()) {
            Some(_) => {
                let base = class_ref(a, seg);
                let key = if a.view.is_some() { format!("<{record} as rt::Keyed>::key(record)") } else { "rt::Keyed::key(record)".to_string() };
                (String::new(), format!("self.0.key_step::<{base}>({key})?"))
            }
            None => (", position: usize".to_string(), format!("rt::Step::nth::<{record}>(position)")),
        };
        o += &format!("\n    pub fn replace(&mut self{params}{extra}, record: &{record}) -> rt::Result<()> {{\n");
        o += &format!("        let path = [{}];\n        self.0.replace({place}, &path, record)\n    }}\n", full(last));
    }
    if a.operations.contains("delete") {
        o += &format!("\n    pub fn delete(&mut self{params}, {own}: {own_type}) -> rt::Result<()> {{\n");
        o += &format!("        let path = [{}];\n        self.0.delete::<{record}>({place}, &path)\n    }}\n", full(step(&own, seg)));
    }
    o += "}\n";
    o
}

fn psb_module(m: &Mapping, psb: &PsbMap) -> Result<String, String> {
    let cls = pascal(&psb.name);
    let mut classes = String::new();
    let mut methods = String::new();
    let mut modules = BTreeSet::new();
    let mut names = BTreeSet::from(["schedule", "session", "commit", "rollback", "terminate", "run"].map(String::from));
    let mut class_names = BTreeSet::from([cls.clone()]);
    let mut ops: BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)> = BTreeMap::new();
    for a in accesses(m, psb)? {
        let seg = a.segment();
        let full = format!("{}.{}", a.dbd, seg.name);
        let e = ops.entry(full.clone()).or_default();
        e.0.extend(a.operations.iter().cloned());
        e.1.insert(a.procopt.clone());
        modules.insert(module(a.dbd));
        let mut name = ident(&seg.name);
        if names.contains(&name) {
            name = format!("{}_{name}", module(a.dbd));
        }
        let name = unique(&mut names, name);
        let class = unique(&mut class_names, format!("{cls}{}", pascal(&seg.name)));
        let record = match &a.view {
            Some(v) => {
                let record = unique(&mut class_names, format!("{class}View"));
                classes += &segment_struct(a.dbd, v, &record, "the fields the PCB names")?;
                record
            }
            None => class_ref(&a, seg),
        };
        classes += &accessor(&a, &class, &record);
        methods += &format!("\n    pub fn {name}(&mut self) -> {class}<'_, 's> {{\n        {class}(&mut self.session)\n    }}\n");
    }
    let mut o = format!("// Generated by oliviadb codegen rust from the PSB; do not edit.\n//! PSB {}: what its PCBs allow.\n\n", psb.name);
    if classes.contains("Decimal") {
        o += "use oliviadb::v2::Decimal;\n";
    }
    for d in &modules {
        o += &format!("use super::super::{d};\n");
    }
    o += "use super::super::runtime as rt;\nuse oliviadb_dli::{Runtime, System};\n";
    o += &classes;
    o += &format!(
        "\n/// A program scheduled with PSB {}. Dropping it backs its updates out; [`Self::terminate`] or\n/// [`Self::run`] commits them.\npub struct {cls}<'s> {{\n    session: rt::Session<'s>,\n}}\n",
        psb.name
    );
    o += &format!("\nimpl<'s> {cls}<'s> {{\n    pub const NAME: &'static str = {};\n", lit(&psb.name));
    o += "    /// The operations allowed on each sensitive segment (\"DBD.SEGMENT\").\n    pub const OPERATIONS: &'static [(&'static str, &'static [&'static str])] = &[\n";
    for (k, (v, _)) in &ops {
        let v: Vec<String> = ["get", "replace", "insert", "delete"].iter().filter(|x| v.contains(**x)).map(|x| lit(x)).collect();
        o += &format!("        ({}, &[{}]),\n", lit(k), v.join(", "));
    }
    o += "    ];\n    /// The PROCOPT of each sensitive segment as the PSB gives it.\n    pub const PROCOPT: &'static [(&'static str, &'static str)] = &[\n";
    for (k, (_, p)) in &ops {
        o += &format!("        ({}, {}),\n", lit(k), lit(&p.iter().cloned().collect::<Vec<_>>().join(",")));
    }
    o += "    ];\n";
    o += "
    pub fn schedule(system: &'s System, runtime: Runtime) -> rt::Result<Self> {
        Ok(Self { session: rt::Session::schedule(system, Self::NAME, runtime)? })
    }

    /// Schedule, run `work`, and commit when it returns `Ok`; its error backs the updates out.
    pub fn run<T>(system: &'s System, runtime: Runtime, work: impl FnOnce(&mut Self) -> rt::Result<T>) -> rt::Result<T> {
        let mut db = Self::schedule(system, runtime)?;
        let out = work(&mut db)?;
        db.terminate()?;
        Ok(out)
    }

    /// The program's calls and sync points.
    pub fn session(&mut self) -> &mut rt::Session<'s> {
        &mut self.session
    }

    pub fn commit(&mut self) -> rt::Result<()> {
        self.session.commit()
    }

    pub fn rollback(&mut self) -> rt::Result<()> {
        self.session.rollback()
    }

    pub fn terminate(self) -> rt::Result<()> {
        self.session.terminate()
    }
";
    o += &methods;
    o += "}\n";
    Ok(o)
}

/// The Rust files of a mapping: path under the source root to text, in path order. `dir` is the
/// name of the module directory.
pub fn generate(m: &Mapping, dir: &str) -> Result<BTreeMap<String, String>, String> {
    if dir.is_empty() || !dir.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') || dir.starts_with(|c: char| c.is_ascii_digit()) {
        return Err(format!("--package {dir}: a Rust module name"));
    }
    let head = "// Generated by oliviadb codegen rust; do not edit.\n";
    let mut files = BTreeMap::new();
    let mut root = format!(
        "{head}//! Generated from DBDs, PSBs and copybooks. Needs the crates `oliviadb-dli` and `oliviadb`\n//! (`default-features = false`, for its `Decimal`).\n#![allow(dead_code)]\n\npub mod runtime;\n"
    );
    files.insert(format!("{dir}/runtime.rs"), RUNTIME.to_string());
    for db in &m.databases {
        let name = module(&db.dbd);
        root += &format!("pub mod {name};\n");
        files.insert(format!("{dir}/{name}.rs"), database(&db.dbd, &db.segments)?);
    }
    if !m.psbs.is_empty() {
        root += "pub mod psb;\n";
        let mut psbs = head.to_string();
        for psb in &m.psbs {
            let name = module(&psb.name);
            psbs += &format!("pub mod {name};\n");
            files.insert(format!("{dir}/psb/{name}.rs"), psb_module(m, psb)?);
        }
        files.insert(format!("{dir}/psb/mod.rs"), psbs);
    }
    files.insert(format!("{dir}/mod.rs"), root);
    Ok(files)
}
