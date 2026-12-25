// SPDX-License-Identifier: Apache-2.0
//! The formatter: the IR as `.olv` text in one layout (two-space indentation, one
//! statement per line). Parsing the text gives the same IR back.

use crate::canon::type_text;
use crate::ir::*;
use crate::lex::plain_name;
use oliviadb_core::json::Json;

fn n(s: &str) -> String {
    if plain_name(s) { s.to_string() } else { format!("`{s}`") }
}

fn q(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\t' => o.push_str("\\t"),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn path(p: &str) -> String {
    p.split('/')
        .map(|c| match c {
            "*" | "**" | ".." => c.to_string(),
            c if c.starts_with('{') && c.ends_with('}') => format!("{{{}}}", n(&c[1..c.len() - 1])),
            c => n(c),
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn json(j: &Json) -> String {
    j.canonical()
}

pub(crate) fn ty(t: &Type) -> String {
    if let Some(x) = type_text(t) {
        return x;
    }
    match t {
        Type::Enum(v) => format!(
            "enum {{ {} }}",
            v.iter()
                .map(|e| format!("{} = {}{}", n(&e.name), q(&e.value), e.label.as_ref().map(|l| format!(" {}", q(l))).unwrap_or_default()))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Type::Ref { target, on_delete, on_erase, by } => {
            let mut s = format!("ref {}{} on delete {}", path(target), by.as_ref().map(|b| format!(" by {}", n(b))).unwrap_or_default(), on_delete.word());
            if *on_erase != OnErase::Keep {
                s.push_str(&format!(" on erase {}", on_erase.word()));
            }
            s
        }
        _ => unreachable!(),
    }
}

fn key_part(k: &KeyPart) -> String {
    format!("{}: {}{}{}", n(&k.name), ty(&k.ty), if k.desc { " desc" } else { "" }, if k.auto { " auto per_parent" } else { "" })
}

fn field(f: &Field) -> String {
    let mut s = format!("{}: {}", n(&f.name), ty(&f.ty));
    if f.pin == Pin::Written {
        s = format!("{} {s}", f.number);
    }
    for old in &f.renamed_from {
        s.push_str(&format!(" renamed from {}", n(old)));
    }
    if f.optional {
        s.push_str(" optional");
    }
    if f.auto_time {
        s.push_str(" auto commit_time");
    }
    if f.acyclic {
        s.push_str(" acyclic");
    }
    if let Some(b) = &f.backfill {
        s.push_str(&format!(" backfill {}", q(b)));
    }
    match f.pii.as_deref() {
        None => {}
        Some("personal") => s.push_str(" pii"),
        Some(c) => s.push_str(&format!(" pii({})", n(c))),
    }
    if let Some(l) = &f.label {
        s.push_str(&format!(" {}", q(l)));
    }
    if let Some(d) = &f.description {
        s.push_str(&format!(" description {}", q(d)));
    }
    if let Some(i) = &f.ims {
        s.push_str(&format!(" ims {}", json(i)));
    }
    s
}

fn line(out: &mut String, depth: usize, s: &str) {
    for _ in 0..depth {
        out.push_str("  ");
    }
    out.push_str(s);
    out.push('\n');
}

fn node_body(out: &mut String, d: usize, t: &NodeType) {
    for r in &t.removed {
        line(out, d, &format!("removed {}", n(r)));
    }
    if let Some(i) = &t.ims {
        line(out, d, &format!("ims {}", json(i)));
    }
    if let Some(c) = t.code {
        line(out, d, &format!("code {c}"));
    }
    if let Some(g) = &t.group {
        line(out, d, &format!("group {g}"));
    }
    for f in &t.fields {
        line(out, d, &field(f));
    }
    for v in &t.variants {
        let df = t.fields.iter().find(|f| f.number == v.discriminator);
        let members = match df.map(|f| &f.ty) {
            Some(Type::Enum(m)) => m.clone(),
            _ => vec![],
        };
        line(out, d, &format!("variant on {} {{", df.map(|f| n(&f.name)).unwrap_or_else(|| format!("`#{}`", v.discriminator))));
        for c in &v.cases {
            let head: Vec<String> = c.values.iter().map(|x| members.iter().find(|m| &m.value == x).map(|m| n(&m.name)).unwrap_or_else(|| q(x))).collect();
            if c.fields.is_empty() {
                line(out, d + 1, &format!("{} {{}}", head.join(", ")));
            } else {
                line(out, d + 1, &format!("{} {{", head.join(", ")));
                for f in &c.fields {
                    line(out, d + 2, &field(f));
                }
                line(out, d + 1, "}");
            }
        }
        line(out, d, "}");
    }
    for r in &t.refs {
        let mut s = format!("ref {} -> {} on delete {}", n(&r.name), path(&r.target), r.on_delete.word());
        if let Some(i) = &r.ims {
            s.push_str(&format!(" ims {}", json(i)));
        }
        line(out, d, &s);
    }
    if let Some(ti) = &t.tier {
        line(out, d, &format!("tier {} after {}", n(&ti.level), ti.after));
    }
    for c in &t.checks {
        line(out, d, &format!("check {}: {}", n(&c.name), c.expr));
    }
    for c in &t.conditions {
        let after = if c.after { "after " } else { "" };
        line(out, d, &format!("condition {}: {after}{}", n(&c.name), c.expr));
    }
    if let Some(r) = &t.owned {
        line(out, d, &format!("owned {}", q(r)));
    }
    if let Some(e) = &t.expires {
        match &e.after {
            None => line(out, d, &format!("expires at {}", n(&e.field))),
            Some(a) => line(out, d, &format!("expires {a} after {}", n(&e.field))),
        }
    }
    if let Some(inc) = &t.listing_index {
        if inc.is_empty() {
            line(out, d, "listing index");
        } else {
            line(out, d, &format!("listing index include ({})", inc.iter().map(|x| n(x)).collect::<Vec<_>>().join(", ")));
        }
    }
    for c in &t.children {
        let mut h = format!("child {}", n(&c.name));
        if !c.key.is_empty() {
            h.push_str(&format!(" [{}]", c.key.iter().map(key_part).collect::<Vec<_>>().join(", ")));
        }
        h.push(' ');
        h.push_str(c.twins.word());
        if !c.key.is_empty() && c.key_format == 1 {
            h.push_str(" format 1");
        }
        line(out, d, &format!("{h} {{"));
        node_body(out, d + 1, c);
        line(out, d, "}");
    }
}

fn aggregate(out: &mut String, a: &Aggregate) {
    let head = if a.root.name == a.name { format!("aggregate {} {{", n(&a.name)) } else { format!("aggregate {} root {} {{", n(&a.name), n(&a.root.name)) };
    line(out, 0, &head);
    let r = &a.root;
    if let Some(i) = &a.ims {
        line(out, 1, &format!("ims aggregate {}", json(i)));
    }
    if r.key.is_empty() {
        line(out, 1, "ordered");
    } else {
        let mut s = format!("key {}", r.key.iter().map(key_part).collect::<Vec<_>>().join(", "));
        if r.twins == Twins::Duplicate {
            s.push_str(" duplicate");
        }
        if r.key_format == 1 {
            s.push_str(" format 1");
        }
        line(out, 1, &s);
    }
    if let Some(p) = &a.placement {
        line(out, 1, &format!("placement hash({}) buckets {}", p.on.iter().map(|x| n(x)).collect::<Vec<_>>().join(", "), p.buckets));
    }
    if let Some(p) = &a.partition {
        line(out, 1, &format!("partition by range({})", p.on.iter().map(|x| n(x)).collect::<Vec<_>>().join(", ")));
    }
    if let Some(x) = &a.residency {
        line(out, 1, &format!("residency {}", n(x)));
    }
    if let Some(x) = &a.history {
        line(out, 1, &format!("history {x}"));
    }
    if let Some(x) = &a.subject {
        line(out, 1, &format!("subject {}", n(x)));
    }
    node_body(out, 1, r);
    line(out, 0, "}");
}

fn grant(g: &Grant) -> String {
    let mut s = String::new();
    if g.propose {
        s.push_str("propose ");
    }
    s.push_str(g.verb.word());
    s.push(' ');
    match g.verb {
        Verb::Lookup => s.push_str(&format!("{} -> {}", n(&g.path), n(g.target.as_deref().unwrap_or("")))),
        _ => s.push_str(&path(g.declared.as_deref().unwrap_or(&g.path))),
    }
    if let Some(b) = &g.by {
        s.push_str(&format!(" by {}", n(b)));
    }
    if let Some(f) = &g.fields {
        s.push_str(&format!(" fields({})", f.iter().map(|x| n(x)).collect::<Vec<_>>().join(", ")));
    }
    if !g.except.is_empty() {
        let refs: Vec<String> = g
            .except
            .iter()
            .map(|e| match e.rsplit_once('.') {
                Some((p, f)) => format!("{}.{}", path(p), n(f)),
                None => n(e),
            })
            .collect();
        s.push_str(&format!(" except {}", refs.join(", ")));
    }
    if let Some(l) = g.limit {
        s.push_str(&format!(" limit {l}"));
    }
    if let Some(b) = g.budget {
        s.push_str(&format!(" budget {b} tokens"));
    }
    if g.scan {
        s.push_str(" scan");
    }
    s
}

fn profile(out: &mut String, p: &Profile) {
    line(out, 0, &format!("profile {} for {} {} {{", n(&p.name), p.kind.word(), q(&p.id)));
    for i in &p.identities {
        line(out, 1, &format!("identity {} {} {}", n(&i.kind), n(&i.attr), q(&i.value)));
    }
    if p.observe {
        line(out, 1, "mode observe");
    }
    let c = &p.consistency;
    let mut cs = match c.level {
        Level::Strong => "consistency strong".to_string(),
        Level::Follower { max_lag_ms: None } => "consistency follower".to_string(),
        Level::Follower { max_lag_ms: Some(m) } => format!("consistency follower max_lag {}", duration_text(m)),
    };
    if c.as_of {
        cs.push_str(", as_of allowed");
    }
    line(out, 1, &cs);
    let mut ts = format!("txn scope {}", if p.cross_aggregate { "cross" } else { "aggregate" });
    if let Some(m) = p.txn_max_records {
        ts.push_str(&format!(" max {m} records"));
    }
    if !p.txn_on.is_empty() {
        ts.push_str(&format!(" on ({})", p.txn_on.iter().map(|a| n(a)).collect::<Vec<_>>().join(", ")));
    }
    line(out, 1, &ts);
    if let Some(d) = &p.idempotency {
        line(out, 1, &format!("idempotency keep {d}"));
    }
    if let Some(x) = &p.purpose {
        line(out, 1, &format!("purpose {}", q(x)));
    }
    if let Some(i) = &p.ims {
        line(out, 1, &format!("ims {}", json(i)));
    }
    for r in &p.rows {
        match &r.cond {
            None if r.via.is_some() => line(out, 1, &format!("rows {} via {}", path(&r.on), n(r.via.as_deref().unwrap_or("")))),
            None => line(out, 1, &format!("rows {} all", path(&r.on))),
            Some(c) => {
                let v = |x: &String| if x.starts_with("$user.") { x.clone() } else { q(x) };
                let (op, vals) = match c.op {
                    RowOp::Eq => ("=", v(&c.values[0])),
                    RowOp::Ne if c.values.len() == 1 => ("!=", v(&c.values[0])),
                    RowOp::Ne => ("!=", format!("({})", c.values.iter().map(v).collect::<Vec<_>>().join(", "))),
                    RowOp::In => ("in", format!("({})", c.values.iter().map(v).collect::<Vec<_>>().join(", "))),
                };
                line(out, 1, &format!("rows {} where {} {op} {vals}", path(&r.on), n(&c.field)));
            }
        }
    }
    for m in &p.masks {
        let how = match m.how {
            MaskHow::Redact => "redact".to_string(),
            MaskHow::Token => "token".to_string(),
            MaskHow::Partial(k) => format!("partial({k})"),
            MaskHow::PartialFixed(k) => format!("partial({k}, fixed)"),
        };
        line(out, 1, &format!("mask {}.{} {how}", path(&m.on), n(&m.field)));
    }
    if p.pii_masked == ["*"] {
        line(out, 1, "pii masked");
    } else if !p.pii_masked.is_empty() {
        line(out, 1, &format!("pii masked on {}", p.pii_masked.iter().map(|x| n(x)).collect::<Vec<_>>().join(", ")));
    }
    if !p.approves.is_empty() {
        line(out, 1, &format!("approve proposals of {}", p.approves.iter().map(|x| n(x)).collect::<Vec<_>>().join(", ")));
    }
    for g in &p.grants {
        line(out, 1, &grant(g));
    }
    if let Some(qu) = &p.quota {
        line(out, 1, &format!("quota {} calls/{}", qu.calls, qu.per));
    }
    line(out, 0, "}");
}

/// The line (from 1) of the first `//` comment of the text, outside strings and backquoted
/// names. [`format()`] writes the parsed schema, which holds no comments, so whoever replaces a
/// text with its formatted form refuses one that has them (OliviaDB/oliviadb#918).
pub fn comment_line(text: &str) -> Option<usize> {
    let mut line = 1;
    let mut chars = text.chars().peekable();
    let mut quote = None;
    while let Some(c) = chars.next() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) if c == '\\' => {
                chars.next();
            }
            Some(_) => {}
            None if c == '/' && chars.peek() == Some(&'/') => return Some(line),
            None if c == '"' || c == '`' => quote = Some(c),
            None => {}
        }
        if c == '\n' {
            line += 1;
        }
    }
    None
}

/// The schema as `.olv` text.
pub fn format(sc: &Schema) -> String {
    let mut out = String::new();
    if !sc.name.is_empty() {
        out.push_str(&format!("schema {} version {}\n", n(&sc.name), sc.version));
    }
    for a in &sc.aggregates {
        out.push('\n');
        aggregate(&mut out, a);
    }
    for v in &sc.views {
        out.push_str(&format!("\nview {} {{\n  from {}\n", n(&v.name), path(&v.from)));
        for (i, (c, src)) in v.columns.iter().enumerate() {
            let name = src.trim_start_matches("../");
            let up = &src[..src.len() - name.len()];
            let comma = if i + 1 < v.columns.len() { "," } else { "" };
            out.push_str(&format!("  {} = {up}{}{comma}\n", n(c), n(name)));
        }
        out.push_str("}\n");
    }
    if !sc.indexes.is_empty() {
        out.push('\n');
    }
    for i in &sc.indexes {
        if let Some(t) = &i.text {
            let fields =
                i.parts.iter().map(|p| format!("{}{}", n(&p.field), if t.pii.contains(&p.field) { " pii" } else { "" })).collect::<Vec<_>>().join(", ");
            line(&mut out, 0, &format!("index {} text on {}({fields}) language {}", n(&i.name), path(&i.on), t.language));
            continue;
        }
        if let Some(v) = &i.vector {
            let fields =
                i.parts.iter().map(|p| format!("{}{}", n(&p.field), if v.pii.contains(&p.field) { " pii" } else { "" })).collect::<Vec<_>>().join(", ");
            let using = v.embedder.as_ref().map(|e| format!(" using {}", if plain_name(e) { e.clone() } else { q(e) })).unwrap_or_default();
            line(&mut out, 0, &format!("index {} vector on {}({fields}){using}", n(&i.name), path(&i.on)));
            continue;
        }
        let mut s = format!(
            "index {} on {}({})",
            n(&i.name),
            path(&i.on),
            i.parts
                .iter()
                .map(|p| {
                    let f = match &p.func {
                        None => n(&p.field).to_string(),
                        Some(g) => crate::expr::part_text(&n(&p.field), g),
                    };
                    format!("{f}{}", if p.desc { " desc" } else { "" })
                })
                .collect::<Vec<_>>()
                .join(", ")
        );
        if let Some(c) = &i.cond {
            let lit = |x: &String| if x == "true" || x == "false" || x.parse::<i64>().is_ok() { x.clone() } else { q(x) };
            s.push_str(&match c.op {
                IndexOp::Present => format!(" where {} is present", n(&c.field)),
                IndexOp::Eq => format!(" where {} = {}", n(&c.field), lit(&c.values[0])),
                IndexOp::Ne => format!(" where {} != {}", n(&c.field), lit(&c.values[0])),
                IndexOp::In => format!(" where {} in ({})", n(&c.field), c.values.iter().map(lit).collect::<Vec<_>>().join(", ")),
            });
        }
        if i.unique {
            s.push_str(" unique");
        }
        if i.asynchronous {
            s.push_str(" async");
        }
        if let Some(x) = &i.ims {
            s.push_str(&format!(" ims {}", json(x)));
        }
        line(&mut out, 0, &s);
    }
    for p in &sc.profiles {
        out.push('\n');
        profile(&mut out, p);
    }
    if out.starts_with('\n') {
        out.remove(0);
    }
    out
}

/// [`fn@format`] for a schema that is new (an import): without field numbers, when the text so
/// written gives the same numbers on its own; else with them (spec/schema.md 4.22).
pub fn format_unnumbered(sc: &Schema) -> String {
    fn node(n: &mut NodeType) {
        let cases = n.variants.iter_mut().flat_map(|v| v.cases.iter_mut().flat_map(|c| c.fields.iter_mut()));
        n.fields.iter_mut().chain(cases).for_each(|f| f.pin = Pin::Free);
        n.children.iter_mut().for_each(node);
    }
    let mut free = sc.clone();
    free.aggregates.iter_mut().for_each(|a| node(&mut a.root));
    let text = format(&free);
    match crate::load(&text) {
        Ok(back) if crate::canon::canonical(&back) == crate::canon::canonical(sc) => text,
        _ => format(sc),
    }
}
