// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The Rust client: a crate (`Cargo.toml`, `src/lib.rs`) on the Rust SDK, crate `oliviadb`
//! (repository oliviadb-rust, Apache-2.0), with `serde` and `serde_json`. The SDK is its runtime:
//! the `Transport` trait requests go through, errors, pages, nodes, change records, path
//! encoding (`oliviadb::typed`), and with the feature `http` (default) its client with
//! node failover and the API's retry contract. Where the crate takes the SDK from is
//! [`Sdk`].

use super::*;
use std::fmt::Write;

const KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "dyn", "else", "enum", "extern", "false", "fn", "for", "gen", "if", "impl", "in", "let", "loop",
    "match", "mod", "move", "mut", "pub", "ref", "return", "static", "struct", "trait", "true", "type", "unsafe", "use", "where", "while", "abstract",
    "become", "box", "do", "final", "macro", "override", "priv", "try", "typeof", "unsized", "virtual", "yield",
];

/// An identifier for a name, and whether serde must rename it.
fn ident(name: &str) -> (String, bool) {
    let valid = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !valid {
        let mut s: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        if !s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
            s.insert(0, '_');
        }
        return (s, true);
    }
    if ["self", "Self", "super", "crate", "_"].contains(&name) {
        return (format!("{name}_"), true);
    }
    if KEYWORDS.contains(&name) {
        return (format!("r#{name}"), false);
    }
    (name.to_string(), false)
}

/// A parameter or local name (snake case, never a keyword).
fn var(name: &str) -> String {
    let s = snake(name);
    if KEYWORDS.contains(&s.as_str()) || ["self", "super", "crate"].contains(&s.as_str()) { format!("{s}_") } else { s }
}

fn small(bits: u8, signed: bool) -> &'static str {
    match (bits, signed) {
        (0..=8, true) => "i8",
        (0..=8, false) => "u8",
        (9..=16, true) => "i16",
        (9..=16, false) => "u16",
        (_, true) => "i32",
        (_, false) => "u32",
    }
}

fn field_ty(api: &Api, s: &Scalar) -> String {
    match s {
        Scalar::Str => "String".into(),
        Scalar::Small { bits, signed } => small(*bits, *signed).into(),
        Scalar::Big { signed: true } => "Int64".into(),
        Scalar::Big { signed: false } => "Uint64".into(),
        Scalar::Bool => "bool".into(),
        Scalar::F64 => "f64".into(),
        Scalar::Enum(i) => api.enums[*i].name.clone(),
    }
}

fn param_ty(api: &Api, s: &Scalar) -> String {
    match s {
        Scalar::Str => "&str".into(),
        Scalar::Big { signed: true } => "i64".into(),
        Scalar::Big { signed: false } => "u64".into(),
        s => field_ty(api, s),
    }
}

/// The path text of a parameter's value.
fn text_of(s: &Scalar, v: &str) -> String {
    match s {
        Scalar::Str => format!("enc({v})"),
        Scalar::Enum(_) => format!("enc({v}.name())"),
        _ => format!("enc(&{v}.to_string())"),
    }
}

fn fields_struct(api: &Api, out: &mut String, name: &str, doc: &str, fields: &[FieldDef], ser: bool) {
    let _ = writeln!(out, "/// {doc}");
    let derive = if ser { "Debug, Clone, PartialEq, Default, Serialize, Deserialize" } else { "Debug, Clone, PartialEq, Deserialize" };
    let _ = writeln!(out, "#[derive({derive})]\npub struct {name} {{");
    for f in fields {
        let (id, rename) = ident(&f.name);
        let _ = writeln!(out, "    /// {}", f.doc);
        let mut attrs = vec![];
        if rename {
            attrs.push(format!("rename = {:?}", f.name));
        }
        let ty = field_ty(api, &f.ty);
        let ty = if f.required {
            ty
        } else {
            attrs.push("default".into());
            if ser {
                attrs.push("skip_serializing_if = \"Option::is_none\"".into());
            }
            format!("Option<{ty}>")
        };
        if !attrs.is_empty() {
            let _ = writeln!(out, "    #[serde({})]", attrs.join(", "));
        }
        let _ = writeln!(out, "    pub {id}: {ty},");
    }
    out.push_str("}\n\n");
}

/// The parameters of a level and the code that appends it to `p`.
fn level(api: &Api, node: usize, param: &str, twin: bool, params: &mut Vec<String>, body: &mut String, keytext: Option<&str>) {
    let n = &api.nodes[node];
    let mut parts = vec![];
    for k in &n.key {
        let v = if n.key.len() == 1 { var(param) } else { var(&format!("{param}_{}", k.name)) };
        params.push(format!("{v}: {}", param_ty(api, &k.ty)));
        parts.push(text_of(&k.ty, &v));
    }
    let joined = match parts.len() {
        0 => "String::new()".to_string(),
        1 => parts[0].clone(),
        _ => format!("[{}].join(\",\")", parts.join(", ")),
    };
    if let Some(kt) = keytext {
        let _ = writeln!(body, "        let {kt} = {joined};");
    }
    // A new twin of an unkeyed type: the path ends with the type.
    if n.key.is_empty() && !twin {
        return;
    }
    let _ = writeln!(body, "        p.push('/');");
    if !n.key.is_empty() {
        match keytext {
            Some(kt) => {
                let _ = writeln!(body, "        p.push_str(&{kt});");
            }
            None => {
                let _ = writeln!(body, "        p.push_str(&{joined});");
            }
        }
    }
    if twin && n.twin {
        let t = if n.key.is_empty() { var(param) } else { var(&format!("{param}_twin")) };
        params.push(format!("{t}: &Twin"));
        let _ = writeln!(body, "        p.push_str(&{t}.suffix());");
    }
}

pub fn render(api: &Api, sdk: &Sdk) -> Vec<(String, String)> {
    let crate_name = format!("{}-{}-client", snake(&api.schema).replace('_', "-"), snake(&api.profile).replace('_', "-"));
    let cargo = format!(
        r#"# Generated by `oliviadb schema client --lang rust --profile {p}` from schema {s} version {v}.
[package]
name = "{crate_name}"
version = "{v}.0.0"
edition = "2021"
publish = false
description = "Typed OliviaDB client of access profile {p} (schema {s} version {v})"

[features]
default = ["http"]
# The SDK's HTTP(S) client (`oliviadb::Client`: node failover, the retry contract).
http = ["oliviadb/http"]

[dependencies]
oliviadb = {{ {dep}, default-features = false }}
serde = {{ version = "1", features = ["derive"] }}
serde_json = "1"
"#,
        p = api.profile,
        s = api.schema,
        v = api.version,
        dep = sdk.dependency()
    );
    let mut o = String::new();
    let _ = writeln!(o, "// Generated by `oliviadb schema client --lang rust --profile {}` from schema {} version {}.", api.profile, api.schema, api.version);
    o.push_str("// Do not edit: generate it again when the schema changes.\n");
    let _ = writeln!(o, "//! Typed client of access profile `{}` ({}) of schema `{}` version {}.", api.profile, api.principal, api.schema, api.version);
    o.push_str("//!\n//! One method per grant of the profile; each returns the fields the profile shows, typed\n");
    o.push_str("//! (`docs/network-api.md`, \"Native aggregates\"). The server enforces the profile; the types\n");
    o.push_str("//! only say what it will answer.\n");
    if !api.skipped.is_empty() {
        o.push_str("//!\n//! Grants without a method:\n");
        for s in &api.skipped {
            let _ = writeln!(o, "//! * `{s}`");
        }
    }
    o.push_str("#![allow(non_snake_case, non_camel_case_types, clippy::too_many_arguments, clippy::needless_borrow, clippy::vec_init_then_push)]\n\n");
    o.push_str("use serde::{Deserialize, Serialize};\n\n/// The SDK's runtime: transport, errors, pages, nodes, path encoding (crate `oliviadb`).\npub use oliviadb::typed::*;\n\n");
    let _ = writeln!(
        o,
        "pub const SCHEMA: &str = {:?};\npub const SCHEMA_VERSION: i64 = {};\npub const PROFILE: &str = {:?};\n",
        api.schema, api.version, api.profile
    );
    // Enums.
    for e in &api.enums {
        let _ = writeln!(o, "#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]\npub enum {} {{", e.name);
        let mut seen = vec![];
        let mut vars = vec![];
        for m in &e.members {
            let mut v = pascal(m);
            if v.is_empty() || !v.starts_with(|c: char| c.is_ascii_alphabetic()) {
                v = format!("V{v}");
            }
            while seen.contains(&v) {
                v.push('_');
            }
            seen.push(v.clone());
            let _ = writeln!(o, "    #[serde(rename = {m:?})]\n    {v},");
            vars.push((v, m));
        }
        let _ = writeln!(
            o,
            "}}\n\nimpl {} {{\n    /// The member's name, as paths and values carry it.\n    pub fn name(self) -> &'static str {{\n        match self {{",
            e.name
        );
        for (v, m) in vars {
            let _ = writeln!(o, "            {}::{v} => {m:?},", e.name);
        }
        o.push_str("        }\n    }\n}\n\n");
    }
    // Node types.
    for n in &api.nodes {
        if let Some(read) = &n.read {
            let _ = writeln!(o, "/// The key of a `{}` node.\n#[derive(Debug, Clone, PartialEq, Deserialize)]\npub struct {}Key {{", n.tpath, n.base);
            for k in &n.key {
                let (id, rename) = ident(&k.name);
                if rename {
                    let _ = writeln!(o, "    #[serde(rename = {:?})]", k.name);
                }
                let _ = writeln!(o, "    pub {id}: {},", field_ty(api, &k.ty));
            }
            if n.twin {
                o.push_str("    /// The twin's ordinal (its identity among nodes with the same key).\n    #[serde(rename = \"~\")]\n    pub ord: String,\n");
            }
            o.push_str("}\n\n");
            if n.twin {
                let _ = writeln!(
                    o,
                    "impl {}Key {{\n    /// This twin, to name it in a path.\n    pub fn twin(&self) -> Twin {{\n        Twin::Ord(self.ord.clone())\n    }}\n}}\n",
                    n.base
                );
            }
            fields_struct(api, &mut o, &format!("{}Fields", n.base), &format!("The fields of a `{}` node this profile shows.", n.tpath), read, false);
        }
        if let Some(f) = &n.new {
            fields_struct(api, &mut o, &format!("{}New", n.base), &format!("A new `{}` node: every field (a variant's only for its case).", n.tpath), f, true);
        }
        if let Some(f) = &n.patch {
            fields_struct(api, &mut o, &format!("{}Patch", n.base), &format!("A change of a `{}` node: the fields this profile may change.", n.tpath), f, true);
        }
        if let Some(kids) = &n.tree {
            let _ = writeln!(o, "/// A `{}` node with its subtree (the child types this profile may list).", n.tpath);
            let _ = writeln!(
                o,
                "#[derive(Debug, Clone, PartialEq, Deserialize)]\npub struct {b}Tree {{\n    pub path: String,\n    pub key: {b}Key,\n    pub fields: {b}Fields,\n    pub layout: String,\n    #[serde(default)]\n    pub version: Option<Version>,",
                b = n.base
            );
            if !kids.is_empty() {
                let _ = writeln!(o, "    #[serde(default)]\n    pub children: {}Children,", n.base);
            }
            o.push_str("}\n\n");
            if !kids.is_empty() {
                let _ = writeln!(o, "#[derive(Debug, Clone, PartialEq, Default, Deserialize)]\npub struct {}Children {{", n.base);
                for (name, c) in kids {
                    let (id, rename) = ident(name);
                    let r = if rename { format!("rename = {name:?}, ") } else { String::new() };
                    let _ = writeln!(o, "    #[serde({r}default)]\n    pub {id}: Vec<{}Tree>,", api.nodes[*c].base);
                }
                o.push_str("}\n\n");
            }
        }
    }
    // Unions.
    for u in &api.unions {
        let hit = api.methods.iter().any(|m| matches!(&m.kind, Kind::Search { hits, .. } if api.unions[*hits].name == u.name));
        let env = if hit { "Hit" } else { "Change" };
        let _ = writeln!(
            o,
            "/// One of several node types, by `\"type\"`.\n#[derive(Debug, Clone, PartialEq, Deserialize)]\n#[serde(tag = \"type\")]\npub enum {} {{",
            u.name
        );
        for &n in &u.nodes {
            let nd = &api.nodes[n];
            let tname = nd.tpath.rsplit('/').next().unwrap();
            let _ = writeln!(o, "    #[serde(rename = {tname:?})]\n    {b}({env}<{b}Fields, {b}Key>),", b = nd.base);
        }
        o.push_str("}\n\n");
    }
    // The client.
    o.push_str("/// The client: one method per grant of the profile. `T` is what it sends through: by\n/// default the SDK's client (`oliviadb::Client`: a list of nodes, failover to the primary,\n/// retries only of answers the server marks retryable).\npub struct Client<T = oliviadb::Client> {\n    transport: T,\n}\n\n");
    o.push_str("#[cfg(feature = \"http\")]\nimpl Client<oliviadb::Client> {\n    /// A client of one server: `base_url` such as `https://oliviadb.example:8443`, `token` an\n    /// OAuth access token or an API key. For the nodes of an HA pair, a CA file and the\n    /// other settings build an `oliviadb::Client` and give it to [`Client::new`].\n    pub fn connect(base_url: &str, token: &str) -> Result<Self> {\n        oliviadb::Client::connect(base_url, token).map(Client::new)\n    }\n}\n\n");
    o.push_str("impl<T: Transport> Client<T> {\n    pub fn new(transport: T) -> Self {\n        Client { transport }\n    }\n\n    pub fn transport(&self) -> &T {\n        &self.transport\n    }\n\n");
    o.push_str(CALL);
    for m in &api.methods {
        method(api, m, &mut o);
    }
    o.push_str("}\n");
    vec![("Cargo.toml".into(), cargo), ("src/lib.rs".into(), o)]
}

fn method(api: &Api, m: &Method, o: &mut String) {
    let name = m.words.join("_");
    let mut params: Vec<String> = vec![];
    let mut body = String::new();
    let mut new_key: Option<(usize, String)> = None;
    if !m.segs.is_empty() {
        let base = if matches!(m.kind, Kind::Watch { .. }) { "" } else { "/v1/aggregates" };
        let _ = writeln!(body, "        let mut p = String::from({base:?});");
        for (i, s) in m.segs.iter().enumerate() {
            match s {
                Seg::Lit(t) => {
                    if i > 0 || !base.is_empty() {
                        let _ = writeln!(body, "        p.push('/');");
                    }
                    let _ = writeln!(body, "        p.push_str({:?});", pct_encode(t));
                }
                Seg::Any => {
                    let _ = writeln!(body, "        p.push_str(\"/*\");");
                }
                Seg::Key { node, param } => level(api, *node, param, true, &mut params, &mut body, None),
                Seg::New { node, param } => {
                    level(api, *node, param, false, &mut params, &mut body, Some("keytext"));
                    new_key = Some((*node, param.clone()));
                }
            }
        }
    }
    let ret;
    match &m.kind {
        Kind::Get { node, tree, as_of } => {
            let b = &api.nodes[*node].base;
            ret = if *tree { format!("{b}Tree") } else { format!("Node<{b}Fields, {b}Key>") };
            if !*tree && !*as_of {
                body.push_str("        self.call(\"GET\", &p, None)\n");
                let _ = writeln!(o, "    /// `{}`", m.doc);
                let _ = writeln!(o, "    pub fn {name}(&self, {}) -> Result<{ret}> {{\n{body}    }}\n", params.join(", "));
                return;
            }
            body.push_str("        let mut q = Query::default();\n");
            if *tree {
                body.push_str("        q.add(\"tree\", \"true\");\n");
            }
            if *as_of {
                params.push("as_of: Option<Version>".into());
                body.push_str("        if let Some(v) = as_of {\n            q.add(\"as_of\", &v.to_string());\n        }\n");
            }
            body.push_str("        p.push_str(q.as_str());\n        self.call(\"GET\", &p, None)\n");
        }
        Kind::List { node, limit, as_of } => {
            let b = &api.nodes[*node].base;
            ret = format!("Page<Node<{b}Fields, {b}Key>>");
            params.push("opts: &PageOpts".into());
            body.push_str("        let mut q = Query::default();\n");
            match limit {
                Some(l) => {
                    let _ = writeln!(body, "        q.add(\"limit\", &opts.limit.unwrap_or({l}).to_string());");
                }
                None => body.push_str("        if let Some(l) = opts.limit {\n            q.add(\"limit\", &l.to_string());\n        }\n"),
            }
            body.push_str("        if let Some(a) = &opts.after {\n            q.add(\"after\", a);\n        }\n");
            body.push_str("        if !opts.prefix.is_empty() {\n            q.add(\"prefix\", &opts.prefix.iter().map(|x| enc(x)).collect::<Vec<_>>().join(\",\"));\n        }\n");
            if *as_of {
                params.push("as_of: Option<Version>".into());
                body.push_str("        if let Some(v) = as_of {\n            q.add(\"as_of\", &v.to_string());\n        }\n");
            }
            body.push_str("        p.push_str(q.as_str());\n        self.call(\"GET\", &p, None)\n");
        }
        Kind::Insert { node } => {
            let n = &api.nodes[*node];
            ret = "Written".into();
            params.push(format!("fields: &{}New", n.base));
            body.push_str("        let mut b = serde_json::json!({\"fields\": fields});\n");
            if n.twin {
                params.push("position: &Position".into());
                body.push_str("        if let Some(x) = position.json(&keytext) {\n            b[\"position\"] = x;\n        }\n");
            } else if new_key.is_some() {
                body.push_str("        let _ = keytext;\n");
            }
            body.push_str("        self.call(\"POST\", &p, Some(b))\n");
        }
        Kind::Update { node } => {
            ret = "Written".into();
            params.push(format!("fields: &{}Patch", api.nodes[*node].base));
            body.push_str("        self.call(\"PATCH\", &p, Some(serde_json::json!({\"fields\": fields})))\n");
        }
        Kind::Delete { .. } => {
            ret = "Deleted".into();
            body.push_str("        self.call(\"DELETE\", &p, None)\n");
        }
        Kind::Lookup { index, parts, root } => {
            ret = match root {
                Some(r) => format!("Lookup<Node<{b}Fields, {b}Key>>", b = api.nodes[*r].base),
                None => "Lookup<serde::de::IgnoredAny>".into(),
            };
            let _ = writeln!(body, "        let mut p = String::from({:?});", format!("/v1/lookup/{}", pct_encode(index)));
            body.push_str("        let mut parts: Vec<String> = vec![];\n");
            for (i, k) in parts.iter().enumerate() {
                let v = var(&k.name);
                if i == 0 {
                    params.push(format!("{v}: {}", param_ty(api, &k.ty)));
                    let _ = writeln!(body, "        parts.push({});", text_of(&k.ty, &v));
                } else {
                    params.push(format!("{v}: Option<{}>", param_ty(api, &k.ty)));
                    let _ = writeln!(body, "        if let Some({v}) = {v} {{\n            parts.push({});\n        }}", text_of(&k.ty, &v));
                }
            }
            params.push("limit: Option<u32>".into());
            body.push_str("        let mut q = Query::default();\n        q.add(\"key\", &parts.join(\",\"));\n");
            body.push_str("        if let Some(l) = limit {\n            q.add(\"limit\", &l.to_string());\n        }\n        p.push_str(q.as_str());\n        self.call(\"GET\", &p, None)\n");
        }
        Kind::Search { aggregate, budget, hits } => {
            ret = format!("Search<{}>", api.unions[*hits].name);
            params.push("query: &str".into());
            params.push("limit: Option<u32>".into());
            params.push("budget: Option<u64>".into());
            let bdef = budget.map(|b| format!("Some({b})")).unwrap_or_else(|| "None".into());
            let _ = writeln!(
                body,
                "        let mut b = serde_json::json!({{\"query\": query}});\n        if let Some(x) = budget.or({bdef}) {{\n            b[\"budget\"] = x.into();\n        }}\n        if let Some(l) = limit {{\n            b[\"limit\"] = l.into();\n        }}"
            );
            let _ = writeln!(body, "        self.call(\"POST\", {:?}, Some(b))", format!("/v1/search/{}", pct_encode(aggregate)));
        }
        Kind::Watch { changes } => {
            ret = format!("Changes<{}>", api.unions[*changes].name);
            params.push("from: &str".into());
            params.push("limit: Option<u32>".into());
            body.push_str("        let mut q = Query::default();\n        q.add(\"path\", &p);\n        q.add(\"from\", from);\n");
            body.push_str("        if let Some(l) = limit {\n            q.add(\"limit\", &l.to_string());\n        }\n        self.call(\"GET\", &format!(\"/v1/changes{}\", q.as_str()), None)\n");
        }
    }
    let _ = writeln!(o, "    /// `{}`", m.doc);
    let ps = if params.is_empty() { String::new() } else { format!(", {}", params.join(", ")) };
    let _ = writeln!(o, "    pub fn {name}(&self{ps}) -> Result<{ret}> {{\n{body}    }}\n");
}

/// The fixed part of every Rust client.
const CALL: &str = r#"    fn call<R: serde::de::DeserializeOwned>(&self, method: &str, path: &str, body: Option<serde_json::Value>) -> Result<R> {
        oliviadb::typed::call(&self.transport, method, path, body)
    }

"#;
