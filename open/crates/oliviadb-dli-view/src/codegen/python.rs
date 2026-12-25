// SPDX-License-Identifier: Apache-2.0
//! Python from a [`Mapping`]: per database a module of segment dataclasses, per PSB a class on
//! `oliviadb_dli` with, for each sensitive segment, only the methods its PROCOPT allows.

use super::{Access, accesses, constant, module, ordered, pascal, snake, unique, unique_key};
use crate::layout::Enc;
use crate::mapping::{FieldMap, Mapping, PsbMap, SegMap};
use std::collections::{BTreeMap, BTreeSet};

const RUNTIME: &str = include_str!("runtime.py");

const KEYWORDS: [&str; 39] = [
    "false",
    "none",
    "true",
    "and",
    "as",
    "assert",
    "async",
    "await",
    "break",
    "class",
    "continue",
    "def",
    "del",
    "elif",
    "else",
    "except",
    "finally",
    "for",
    "from",
    "global",
    "if",
    "import",
    "in",
    "is",
    "lambda",
    "nonlocal",
    "not",
    "or",
    "pass",
    "raise",
    "return",
    "try",
    "while",
    "with",
    "yield",
    "from_bytes",
    "to_bytes",
    "program",
    "commit",
];

fn ident(cobol: &str) -> String {
    let s = snake(cobol);
    if KEYWORDS.contains(&s.as_str()) { format!("{s}_") } else { s }
}

/// Text inside a docstring: no backslash escape and no end of the string.
fn docstring(s: &str) -> String {
    s.replace('\\', "/").replace("\"\"\"", "'''")
}

fn lit(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn integer(f: &FieldMap) -> bool {
    crate::javagen::java_type(f).eq_ignore_ascii_case("long")
}

fn py_type(f: &FieldMap) -> &'static str {
    match f.enc {
        Enc::Char => "str",
        Enc::Hex => "bytes",
        _ if integer(f) => "int",
        _ => "Decimal",
    }
}

/// The attribute names of a segment's record, in record order.
fn attrs(s: &SegMap) -> Vec<(&FieldMap, String)> {
    let mut used = BTreeSet::new();
    ordered(s).into_iter().map(|f| (f, unique(&mut used, ident(&f.name)))).collect()
}

fn descriptor(f: &FieldMap, attr: &str, attrs: &[(&FieldMap, String)]) -> String {
    let (kind, scale, signed) = match f.enc {
        Enc::Char => ("char", 0, true),
        Enc::Hex => ("hex", 0, true),
        Enc::Packed { scale, signed } => ("packed", scale, signed),
        Enc::Zoned { scale, signed, .. } => ("zoned", scale, signed),
        Enc::Binary { scale, signed, .. } => ("binary", scale, signed),
    };
    let mut d = format!("Field({}, {}, {}, {}, {}", lit(attr), lit(&f.name), f.offset, f.length, lit(kind));
    if scale != 0 {
        d += &format!(", scale={scale}");
    }
    if !signed {
        d += ", signed=False";
    }
    if let Enc::Zoned { leading: true, .. } = f.enc {
        d += ", leading=True";
    }
    if let Enc::Zoned { separate: true, .. } = f.enc {
        d += ", separate=True";
    }
    if let Enc::Binary { native: true, .. } = f.enc {
        d += ", native=True";
    }
    if matches!(py_type(f), "int") {
        d += ", integer=True";
    }
    if let Some(c) = &f.when {
        let by = attrs.iter().find(|(x, _)| x.name == c.field && x.when.is_none()).map_or_else(|| ident(&c.field), |(_, a)| a.clone());
        let values: Vec<String> = c.values.iter().map(|v| lit(v)).collect();
        d += &format!(", when=({}, ({},))", lit(&by), values.join(", "));
    }
    d + ")"
}

fn segment_class(dbd: &str, s: &SegMap, cls: &str, what: &str) -> String {
    let attrs = attrs(s);
    let layout = match &s.copybook {
        Some((m, r)) if r.is_empty() => format!("copybook {m}"),
        Some((m, r)) => format!("{r} of copybook {m}"),
        None => "the DBD's FIELD statements".into(),
    };
    let mut o = format!("\n\n@dataclasses.dataclass(kw_only=True)\nclass {cls}(Segment):\n");
    o += &format!("    \"\"\"Segment {} of {dbd} ({what}: {}).\"\"\"\n\n", docstring(&s.name), docstring(&layout));
    o += &format!("    SEGMENT: ClassVar[str] = {}\n    DBD: ClassVar[str] = {}\n    LENGTH: ClassVar[int] = {}\n", lit(&s.name), lit(dbd), s.bytes);
    o += "    FIELDS: ClassVar[tuple[Field, ...]] = (\n";
    for (f, a) in &attrs {
        o += &format!("        {},\n", descriptor(f, a, &attrs));
    }
    o += "    )\n";
    if let Some((k, name)) = unique_key(s) {
        let a = &attrs.iter().find(|(f, _)| f.name == k.name && f.when.is_none()).expect("the key field").1;
        o += &format!("    KEY: ClassVar[str | None] = {}\n    KEY_FIELD: ClassVar[str | None] = {}\n", lit(a), lit(name));
    }
    let mut constants = BTreeSet::new();
    for (f, _) in &attrs {
        for (v, label) in &f.labels {
            let value = match py_type(f) {
                "str" => ("str", lit(v)),
                "int" => ("int", v.trim().parse::<i128>().map_or_else(|_| format!("int({})", lit(v)), |n| n.to_string())),
                "Decimal" => ("Decimal", format!("Decimal({})", lit(v))),
                _ => continue,
            };
            let mut c = constant(label);
            while ["SEGMENT", "DBD", "LENGTH", "FIELDS", "KEY", "KEY_FIELD"].contains(&c.as_str()) || !constants.insert(c.clone()) {
                c.push('_');
            }
            o += &format!("    #: {} value of condition {label}.\n    {c}: ClassVar[{}] = {}\n", f.name, value.0, value.1);
        }
    }
    o += "\n";
    for (f, a) in &attrs {
        if let Some(d) = f.dbd_name.as_ref().filter(|d| **d != f.name) {
            o += &format!("    #: DBD field {d}.\n");
        }
        if f.when.is_some() {
            o += &format!("    {a}: {} | None = None\n", py_type(f));
        } else {
            o += &format!("    {a}: {}\n", py_type(f));
        }
    }
    o
}

fn database(dbd: &str, segments: &[SegMap]) -> Result<String, String> {
    let mut seen = BTreeSet::new();
    let mut body = String::new();
    for s in segments {
        if !seen.insert(pascal(&s.name)) {
            return Err(format!("{dbd}: segments {} and another are both the Python class {}", s.name, pascal(&s.name)));
        }
        body += &segment_class(dbd, s, &pascal(&s.name), "layout");
    }
    let mut o = format!("# Generated by oliviadb codegen python from the DBD and copybooks; do not edit.\n\"\"\"The segments of {dbd}.\"\"\"\n\n");
    // A database without segments (GSAM) has nothing to import.
    if segments.is_empty() {
        return Ok(o);
    }
    o += "from __future__ import annotations\n\nimport dataclasses\n";
    if body.contains("Decimal") {
        o += "from decimal import Decimal\n";
    }
    o += "from typing import ClassVar\n\nfrom ._runtime import Field, Segment\n";
    o += &body;
    Ok(o)
}

fn class_ref(a: &Access, s: &SegMap) -> String {
    format!("{}.{}", module(a.dbd), pascal(&s.name))
}

fn accessor(a: &Access, cls: &str, record: &str) -> String {
    let seg = a.segment();
    let above = &a.path[..a.path.len() - 1];
    let path: String = a.path.iter().map(|s| format!("{}, ", class_ref(a, s))).collect();
    // A level is addressed by its unique sequence field, else by its position.
    let key_type = |s: &SegMap| unique_key(s).map(|(f, _)| py_type(f));
    let address = |s: &SegMap, name: &str| match key_type(s) {
        Some(t) => (format!("{name}key"), t),
        None => (format!("{name}position"), "int"),
    };
    let mut used = BTreeSet::from(["self".to_string(), "key".to_string(), "position".to_string(), "record".to_string(), "limit".to_string()]);
    let parents: Vec<(String, &str)> = above
        .iter()
        .map(|s| {
            let (n, t) = address(s, &format!("{}_", snake(&s.name)));
            (unique(&mut used, n), t)
        })
        .collect();
    let params: String = parents.iter().map(|(n, t)| format!(", {n}: {t}")).collect();
    let keys: String = parents.iter().map(|(n, _)| format!("{n}, ")).collect();
    let at = format!("{}, {}, ({})", lit(a.dbd), a.pcb, path.trim_end_matches(' '));
    let ops = ["get", "replace", "insert", "delete"].iter().filter(|o| a.operations.contains(**o)).copied().collect::<Vec<_>>();
    let mut o = format!("\n\nclass {cls}:\n");
    o += &format!(
        "    \"\"\"Segment {} of {} under PROCOPT={}: {}.\"\"\"\n\n",
        docstring(&seg.name),
        docstring(a.dbd),
        a.procopt,
        if ops.is_empty() { "no operation".to_string() } else { ops.join(", ") }
    );
    o += "    def __init__(self, session: Session) -> None:\n        self._s = session\n";
    let (own, own_type) = address(seg, "");
    if a.operations.contains("get") {
        o += &format!("\n    def get(self{params}, {own}: {own_type}) -> {record} | None:\n");
        o += &format!("        return self._s._get({at}, {record}, ({keys}{own},))\n");
        o += &format!("\n    def list(self{params}, limit: int | None = None) -> builtins.list[{record}]:\n");
        o += &format!("        return self._s._list({at}, {record}, ({keys}), limit)\n");
    }
    if a.operations.contains("insert") && a.writable() {
        o += &format!("\n    def insert(self{params}, record: {record}) -> None:\n");
        o += &format!("        self._s._insert({at}, {record}, ({keys}), record)\n");
    }
    if a.operations.contains("replace") && a.writable() {
        match unique_key(a.record()) {
            Some((k, _)) => {
                let attr = &attrs(a.record()).into_iter().find(|(f, _)| f.name == k.name && f.when.is_none()).expect("the key field").1;
                o += &format!("\n    def replace(self{params}, record: {record}) -> None:\n");
                o += &format!("        self._s._replace({at}, {record}, ({keys}record.{attr},), record)\n");
            }
            None => {
                o += &format!("\n    def replace(self{params}, position: int, record: {record}) -> None:\n");
                o += &format!("        self._s._replace({at}, {record}, ({keys}position,), record)\n");
            }
        }
    }
    if a.operations.contains("delete") {
        o += &format!("\n    def delete(self{params}, {own}: {own_type}) -> None:\n");
        o += &format!("        self._s._delete({at}, ({keys}{own},))\n");
    }
    o
}

fn psb_module(m: &Mapping, psb: &PsbMap) -> Result<String, String> {
    let cls = pascal(&psb.name);
    let mut classes = String::new();
    let mut members = String::new();
    let mut modules = BTreeSet::new();
    let mut names = BTreeSet::from(["program".to_string(), "commit".to_string(), "rollback".to_string(), "schedule".to_string()]);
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
                classes += &segment_class(a.dbd, v, &record, "the fields the PCB names");
                record
            }
            None => class_ref(&a, seg),
        };
        classes += &accessor(&a, &class, &record);
        members += &format!("        self.{name} = {class}(self)\n");
    }
    let mut o = format!("# Generated by oliviadb codegen python from the PSB; do not edit.\n\"\"\"PSB {}: what its PCBs allow.\"\"\"\n\n", psb.name);
    o += "from __future__ import annotations\n\n";
    if classes.contains("builtins.list") {
        o += "import builtins\n";
    }
    let views = classes.contains("@dataclasses.dataclass");
    if views {
        o += "import dataclasses\n";
    }
    if classes.contains("Decimal") {
        o += "from decimal import Decimal\n";
    }
    o += "from typing import ClassVar\n\nfrom oliviadb_dli import Program\n\n";
    if !modules.is_empty() {
        o += &format!("from .. import {}\n", modules.into_iter().collect::<Vec<_>>().join(", "));
    }
    o += if views { "from .._runtime import Field, Segment, Session\n" } else { "from .._runtime import Session\n" };
    o += &classes;
    o += &format!("\n\nclass {cls}(Session):\n    \"\"\"A program scheduled with PSB {}.\"\"\"\n\n    NAME = {}\n\n", psb.name, lit(&psb.name));
    o += "    #: The operations allowed on each sensitive segment (\"DBD.SEGMENT\").\n";
    o += "    OPERATIONS: ClassVar[dict[str, frozenset[str]]] = {\n";
    for (k, (v, _)) in &ops {
        let v: Vec<String> = ["get", "replace", "insert", "delete"].iter().filter(|x| v.contains(**x)).map(|x| lit(x)).collect();
        let set = if v.is_empty() { "frozenset()".to_string() } else { format!("frozenset({{{}}})", v.join(", ")) };
        o += &format!("        {}: {set},\n", lit(k));
    }
    o += "    }\n    #: The PROCOPT of each sensitive segment as the PSB gives it.\n    PROCOPT: ClassVar[dict[str, str]] = {\n";
    for (k, (_, p)) in &ops {
        o += &format!("        {}: {},\n", lit(k), lit(&p.iter().cloned().collect::<Vec<_>>().join(",")));
    }
    o += "    }\n\n    def __init__(self, program: Program) -> None:\n        super().__init__(program)\n";
    o += &members;
    Ok(o)
}

/// The Python files of a mapping: path under the source root to text, in path order. `pkg` is
/// the dotted package the files are imported as.
pub fn generate(m: &Mapping, pkg: &str) -> Result<BTreeMap<String, String>, String> {
    if !pkg.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !p.starts_with(|c: char| c.is_ascii_digit())) {
        return Err(format!("--package {pkg}: a dotted Python package name"));
    }
    let dir = pkg.replace('.', "/");
    let head = "# Generated by oliviadb codegen python; do not edit.\n";
    let mut files = BTreeMap::new();
    files.insert(format!("{dir}/__init__.py"), head.to_string());
    files.insert(format!("{dir}/py.typed"), String::new());
    files.insert(format!("{dir}/_runtime.py"), RUNTIME.to_string());
    for db in &m.databases {
        files.insert(format!("{dir}/{}.py", module(&db.dbd)), database(&db.dbd, &db.segments)?);
    }
    if !m.psbs.is_empty() {
        files.insert(format!("{dir}/psb/__init__.py"), head.to_string());
    }
    for psb in &m.psbs {
        files.insert(format!("{dir}/psb/{}.py", module(&psb.name)), psb_module(m, psb)?);
    }
    Ok(files)
}
