// SPDX-License-Identifier: Apache-2.0
//! TypeScript from a [`Mapping`]: per database a module of segment interfaces and their layouts,
//! per PSB a class on `@olivia-db/dli` with, for each sensitive segment, only the methods its
//! PROCOPT allows. Exact decimals are `Decimal` of `@olivia-db/client/dsl`.

use super::{Access, accesses, constant, module, ordered, pascal, snake, unique, unique_key, words};
use crate::layout::Enc;
use crate::mapping::{FieldMap, Mapping, PsbMap, SegMap};
use std::collections::{BTreeMap, BTreeSet};

const RUNTIME: &str = include_str!("runtime.ts.txt");

/// Words that cannot name a parameter.
const RESERVED: [&str; 46] = [
    "arguments",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "eval",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "implements",
    "import",
    "in",
    "instanceof",
    "interface",
    "let",
    "new",
    "null",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
];

/// `SUM-ACCT-ID` is `sumAcctId`.
fn camel(cobol: &str) -> String {
    let mut s = String::new();
    for (i, w) in words(cobol).iter().enumerate() {
        let mut c = w.chars();
        match c.next() {
            Some(f) if i > 0 => s.extend(f.to_uppercase().chain(c)),
            _ => s.push_str(w),
        }
    }
    if s.chars().next().is_none_or(|c| c.is_ascii_digit()) { format!("f{s}") } else { s }
}

/// The type of a segment; a name the generated code or JavaScript already has gets a suffix.
fn type_name(segment: &str) -> String {
    let s = pascal(segment);
    let taken = [
        "Array", "Boolean", "Buffer", "Calls", "Date", "Decimal", "Error", "Field", "Function", "Level", "Map", "Number", "Object", "Program", "Promise",
        "Record", "Runtime", "Session", "Set", "String", "Symbol", "System",
    ];
    if taken.contains(&s.as_str()) { format!("{s}Segment") } else { s }
}

fn lit(s: &str) -> String {
    serde_json::Value::from(s).to_string()
}

/// `number` while every value of the field is exact in one, else `bigint`; `decimal` with a scale
/// or beyond 64 bits.
fn value_type(f: &FieldMap) -> &'static str {
    match f.enc {
        Enc::Char => "string",
        Enc::Hex => "bytes",
        _ if !crate::javagen::java_type(f).eq_ignore_ascii_case("long") => "decimal",
        _ => {
            let digits = match f.enc {
                Enc::Packed { .. } => 2 * f.length - 1,
                Enc::Zoned { separate, .. } => f.length - usize::from(separate),
                _ => match f.length {
                    0..=2 => 5,
                    3..=4 => 10,
                    _ => 19,
                },
            };
            if digits <= 15 { "number" } else { "bigint" }
        }
    }
}

fn ts_type(t: &str) -> &'static str {
    match t {
        "string" => "string",
        "bytes" => "Uint8Array",
        "number" => "number",
        "bigint" => "bigint",
        _ => "Decimal",
    }
}

/// The property names of a segment's record, in record order.
fn attrs(s: &SegMap) -> Vec<(&FieldMap, String)> {
    let mut used = BTreeSet::new();
    ordered(s).into_iter().map(|f| (f, unique(&mut used, camel(&f.name)))).collect()
}

fn descriptor(f: &FieldMap, attr: &str, attrs: &[(&FieldMap, String)]) -> String {
    let (kind, scale, signed) = match f.enc {
        Enc::Char => ("char", 0, true),
        Enc::Hex => ("hex", 0, true),
        Enc::Packed { scale, signed } => ("packed", scale, signed),
        Enc::Zoned { scale, signed, .. } => ("zoned", scale, signed),
        Enc::Binary { scale, signed, .. } => ("binary", scale, signed),
    };
    let mut d = format!(
        "{{ attr: {}, name: {}, offset: {}, length: {}, kind: {}, type: {}",
        lit(attr),
        lit(&f.name),
        f.offset,
        f.length,
        lit(kind),
        lit(value_type(f))
    );
    if scale != 0 {
        d += &format!(", scale: {scale}");
    }
    if !signed {
        d += ", unsigned: true";
    }
    if let Enc::Zoned { leading: true, .. } = f.enc {
        d += ", leading: true";
    }
    if let Enc::Zoned { separate: true, .. } = f.enc {
        d += ", separate: true";
    }
    if let Enc::Binary { native: true, .. } = f.enc {
        d += ", native: true";
    }
    if let Some(c) = &f.when {
        let by = attrs.iter().find(|(x, _)| x.name == c.field && x.when.is_none()).map_or_else(|| camel(&c.field), |(_, a)| a.clone());
        let values: Vec<String> = c.values.iter().map(|v| lit(v)).collect();
        d += &format!(", when: [{}, [{}]]", lit(&by), values.join(", "));
    }
    d + " }"
}

fn segment_type(dbd: &str, s: &SegMap, cls: &str, what: &str) -> String {
    let attrs = attrs(s);
    let layout = match &s.copybook {
        Some((m, r)) if r.is_empty() => format!("copybook {m}"),
        Some((m, r)) => format!("{r} of copybook {m}"),
        None => "the DBD's FIELD statements".into(),
    };
    let mut o = format!(
        "\n/** Segment {} of {dbd} ({what}: {}). */\nexport interface {cls} {{\n",
        s.name.replace("*/", "* /"),
        layout.replace('\n', " ").replace("*/", "* /")
    );
    for (f, a) in &attrs {
        if let Some(d) = f.dbd_name.as_ref().filter(|d| **d != f.name) {
            o += &format!("  /** DBD field {d}. */\n");
        }
        let optional = if f.when.is_some() { "?" } else { "" };
        o += &format!("  {a}{optional}: {};\n", ts_type(value_type(f)));
    }
    o += "}\n";
    let mut constants = BTreeSet::new();
    let mut labels = vec![];
    for (f, _) in &attrs {
        for (v, label) in &f.labels {
            let value = match value_type(f) {
                "string" => lit(v),
                "number" => v.trim().parse::<i64>().map_or_else(|_| lit(v), |n| n.to_string()),
                "bigint" => v.trim().parse::<i128>().map_or_else(|_| lit(v), |n| format!("{n}n")),
                "decimal" => format!("Decimal.parse({})", lit(v)),
                _ => continue,
            };
            let mut c = constant(label);
            // The layout's own members are lower case.
            while !constants.insert(c.clone()) {
                c.push('_');
            }
            labels.push(format!("    /** {} value of condition {label}. */\n    {c}: {value},\n", f.name));
        }
    }
    let new = format!(
        "new SegmentType<{cls}>({{\n  segment: {},\n  dbd: {},\n  length: {},\n{}  fields: [\n{}  ],\n}})",
        lit(&s.name),
        lit(dbd),
        s.bytes,
        match unique_key(s) {
            Some((k, name)) => {
                let a = &attrs.iter().find(|(f, _)| f.name == k.name && f.when.is_none()).expect("the key field").1;
                format!("  key: {},\n  keyField: {},\n", lit(a), lit(name))
            }
            None => String::new(),
        },
        attrs.iter().map(|(f, a)| format!("    {},\n", descriptor(f, a, &attrs))).collect::<String>()
    );
    if labels.is_empty() {
        o += &format!("export const {cls} = {new};\n");
    } else {
        o += &format!("export const {cls} = Object.assign(\n  {},\n  {{\n{}  }} as const,\n);\n", new.replace('\n', "\n  "), labels.concat());
    }
    o
}

fn database(dbd: &str, segments: &[SegMap]) -> Result<String, String> {
    let mut seen = BTreeSet::new();
    let mut body = String::new();
    for s in segments {
        if !seen.insert(type_name(&s.name)) {
            return Err(format!("{dbd}: segments {} and another are both the TypeScript type {}", s.name, type_name(&s.name)));
        }
        body += &segment_type(dbd, s, &type_name(&s.name), "layout");
    }
    // A database without segments (GSAM) is an empty module.
    if segments.is_empty() {
        return Ok(format!(
            "// Generated by oliviadb codegen typescript from the DBD and copybooks; do not edit.\n/** The segments of {dbd}: none. */\nexport {{}};\n"
        ));
    }
    let imports = if body.contains("Decimal") { "Decimal, SegmentType" } else { "SegmentType" };
    Ok(format!(
        "// Generated by oliviadb codegen typescript from the DBD and copybooks; do not edit.\n/** The segments of {dbd}. */\nimport {{ {imports} }} from \"./runtime.js\";\n{body}"
    ))
}

fn file(dbd_or_psb: &str) -> String {
    let m = module(dbd_or_psb);
    if m == "index" { "index_db".into() } else { m }
}

fn class_ref(a: &Access, s: &SegMap) -> String {
    format!("{}.{}", file(a.dbd), type_name(&s.name))
}

fn accessor(a: &Access, cls: &str, record: &str) -> String {
    let seg = a.segment();
    let above = &a.path[..a.path.len() - 1];
    let path: Vec<String> = a.path.iter().map(|s| class_ref(a, s)).collect();
    // A level is addressed by its unique sequence field, else by its position.
    let address = |s: &SegMap, name: &str| {
        let (n, t) = match unique_key(s) {
            Some((f, _)) => (camel(&format!("{name}-key")), ts_type(value_type(f))),
            None => (camel(&format!("{name}-position")), "number"),
        };
        (if RESERVED.contains(&n.as_str()) { format!("{n}_") } else { n }, t)
    };
    let mut used = BTreeSet::from(["key", "position", "record", "limit"].map(String::from));
    let parents: Vec<(String, &str)> = above
        .iter()
        .map(|s| {
            let (n, t) = address(s, &snake(&s.name));
            (unique(&mut used, n), t)
        })
        .collect();
    let (own, own_type) = address(seg, "");
    let params = |extra: &[String]| parents.iter().map(|(n, t)| format!("{n}: {t}")).chain(extra.iter().cloned()).collect::<Vec<_>>().join(", ");
    let keys = |extra: Option<&str>| parents.iter().map(|(n, _)| n.as_str()).chain(extra).collect::<Vec<_>>().join(", ");
    let at = format!("{}, {}, [{}]", lit(a.dbd), a.pcb, path.join(", "));
    let ops = ["get", "replace", "insert", "delete"].iter().filter(|o| a.operations.contains(**o)).copied().collect::<Vec<_>>();
    let mut o = format!(
        "\n/** Segment {} of {} under PROCOPT={}: {}. */\nexport class {cls} {{\n  readonly #calls: Calls;\n\n  constructor(calls: Calls) {{\n    this.#calls = calls;\n  }}\n",
        seg.name.replace("*/", "* /"),
        a.dbd.replace("*/", "* /"),
        a.procopt,
        if ops.is_empty() { "no operation".to_string() } else { ops.join(", ") }
    );
    if a.operations.contains("get") {
        o += &format!("\n  get({}): Promise<{record} | undefined> {{\n", params(&[format!("{own}: {own_type}")]));
        o += &format!("    return this.#calls.get({at}, {record}, [{}]);\n  }}\n", keys(Some(&own)));
        o += &format!("\n  list({}): Promise<{record}[]> {{\n", params(&["limit?: number".to_string()]));
        o += &format!("    return this.#calls.list({at}, {record}, [{}], limit);\n  }}\n", keys(None));
    }
    if a.operations.contains("insert") && a.writable() {
        o += &format!("\n  insert({}): Promise<void> {{\n", params(&[format!("record: {record}")]));
        o += &format!("    return this.#calls.insert({at}, {record}, [{}], record);\n  }}\n", keys(None));
    }
    if a.operations.contains("replace") && a.writable() {
        match unique_key(a.record()) {
            Some((k, _)) => {
                let attr = &attrs(a.record()).into_iter().find(|(f, _)| f.name == k.name && f.when.is_none()).expect("the key field").1;
                o += &format!("\n  replace({}): Promise<void> {{\n", params(&[format!("record: {record}")]));
                o += &format!("    return this.#calls.replace({at}, {record}, [{}], record);\n  }}\n", keys(Some(&format!("record.{attr}"))));
            }
            None => {
                o += &format!("\n  replace({}): Promise<void> {{\n", params(&["position: number".to_string(), format!("record: {record}")]));
                o += &format!("    return this.#calls.replace({at}, {record}, [{}], record);\n  }}\n", keys(Some("position")));
            }
        }
    }
    if a.operations.contains("delete") {
        o += &format!("\n  delete({}): Promise<void> {{\n", params(&[format!("{own}: {own_type}")]));
        o += &format!("    return this.#calls.delete({at}, [{}]);\n  }}\n", keys(Some(&own)));
    }
    o += "}\n";
    o
}

fn psb_module(m: &Mapping, psb: &PsbMap) -> Result<String, String> {
    let cls = pascal(&psb.name);
    let mut classes = String::new();
    let mut members = String::new();
    let mut assigns = String::new();
    let mut modules = BTreeSet::new();
    let mut names = BTreeSet::from(["calls", "program", "commit", "rollback", "constructor"].map(String::from));
    let mut class_names = BTreeSet::from([cls.clone()]);
    let mut ops: BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)> = BTreeMap::new();
    for a in accesses(m, psb)? {
        let seg = a.segment();
        let full = format!("{}.{}", a.dbd, seg.name);
        let e = ops.entry(full.clone()).or_default();
        e.0.extend(a.operations.iter().cloned());
        e.1.insert(a.procopt.clone());
        modules.insert(file(a.dbd));
        let mut name = camel(&seg.name);
        if names.contains(&name) {
            name = camel(&format!("{}-{}", seg.name, a.dbd));
        }
        let name = unique(&mut names, name);
        let class = unique(&mut class_names, format!("{cls}{}", pascal(&seg.name)));
        let record = match &a.view {
            Some(v) => {
                let record = unique(&mut class_names, format!("{class}View"));
                classes += &segment_type(a.dbd, v, &record, "the fields the PCB names");
                record
            }
            None => class_ref(&a, seg),
        };
        classes += &accessor(&a, &class, &record);
        members += &format!("  readonly {name}: {class};\n");
        assigns += &format!("    this.{name} = new {class}(this.calls);\n");
    }
    let mut o = format!("// Generated by oliviadb codegen typescript from the PSB; do not edit.\n/** PSB {}: what its PCBs allow. */\n", psb.name);
    o += "import type { Program, System } from \"@olivia-db/dli\";\n";
    for name in &modules {
        o += &format!("import * as {name} from \"../{name}.js\";\n");
    }
    let mut imports = vec![];
    if classes.contains("Decimal") {
        imports.push("Decimal");
    }
    if classes.contains("new SegmentType") {
        imports.push("SegmentType");
    }
    imports.extend(["Session", "scheduled"]);
    if !classes.is_empty() {
        imports.push("type Calls");
    }
    imports.push("type ScheduleOptions");
    o += &format!("import {{ {} }} from \"../runtime.js\";\n", imports.join(", "));
    o += &classes;
    o += &format!(
        "\n/** A program scheduled with PSB {}. */\nexport class {cls} extends Session {{\n  static readonly psbName = {};\n",
        psb.name,
        lit(&psb.name)
    );
    o += "  /** The operations allowed on each sensitive segment (\"DBD.SEGMENT\"). */\n  static readonly operations: Readonly<Record<string, readonly string[]>> = {\n";
    for (k, (v, _)) in &ops {
        let v: Vec<String> = ["get", "replace", "insert", "delete"].iter().filter(|x| v.contains(**x)).map(|x| lit(x)).collect();
        o += &format!("    {}: [{}],\n", lit(k), v.join(", "));
    }
    o += "  };\n  /** The PROCOPT of each sensitive segment as the PSB gives it. */\n  static readonly procopt: Readonly<Record<string, string>> = {\n";
    for (k, (_, p)) in &ops {
        o += &format!("    {}: {},\n", lit(k), lit(&p.iter().cloned().collect::<Vec<_>>().join(",")));
    }
    o += "  };\n\n";
    o += &members;
    o += &format!("\n  constructor(program: Program) {{\n    super(program);\n{assigns}  }}\n\n");
    o += &format!(
        "  /** Schedule the PSB: the updates are committed when `body` returns, and backed out when it\n   *  throws. */\n  static schedule<R>(system: System, body: (db: {cls}) => R | Promise<R>, options?: ScheduleOptions): Promise<R> {{\n    return scheduled(system, {cls}.psbName, {cls}, body, options);\n  }}\n}}\n"
    );
    Ok(o)
}

/// The TypeScript files of a mapping: path under the source root to text, in path order. `dir` is
/// the directory they are written to.
pub fn generate(m: &Mapping, dir: &str) -> Result<BTreeMap<String, String>, String> {
    if !dir.split('/').all(|p| !p.is_empty() && p != "." && p != ".." && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')) {
        return Err(format!("--package {dir}: a relative directory name"));
    }
    let head = "// Generated by oliviadb codegen typescript; do not edit.\n";
    let mut files = BTreeMap::new();
    let mut index = format!(
        "{head}/** Generated from DBDs, PSBs and copybooks. Needs `@olivia-db/dli` and `@olivia-db/client` (for its `Decimal`). */\nexport * from \"./runtime.js\";\n"
    );
    files.insert(format!("{dir}/runtime.ts"), RUNTIME.to_string());
    for db in &m.databases {
        let name = file(&db.dbd);
        files.insert(format!("{dir}/{name}.ts"), database(&db.dbd, &db.segments)?);
        index += &format!("export * as {name} from \"./{name}.js\";\n");
    }
    for psb in &m.psbs {
        let name = file(&psb.name);
        files.insert(format!("{dir}/psb/{name}.ts"), psb_module(m, psb)?);
        index += &format!("export {{ {} }} from \"./psb/{name}.js\";\n", pascal(&psb.name));
    }
    files.insert(format!("{dir}/index.ts"), index);
    Ok(files)
}
