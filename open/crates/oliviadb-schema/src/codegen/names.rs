// SPDX-License-Identifier: Apache-2.0
//! Members of one generated type must have different names (OliviaDB/oliviadb#922). A field and
//! the listing of a child type are both members of a model, under the field's name and the type's
//! plural; two schema names may also differ only in what an identifier of the language does not
//! keep (`key` and `key_`, `ab_c` and `abC`). The code would not compile, or (Python) one member
//! would replace the other: such a schema is refused, naming both and the way out.

use super::dsl::{DField, DNode, Dsl};
use super::{Lang, dsl_java, dsl_python, dsl_rust, dsl_ts};
use crate::ir::{NodeType, Schema, Type};
use std::collections::BTreeMap;

/// The identifier the language gives a field, a key part or a collection step.
fn ident(lang: Lang, name: &str) -> String {
    match lang {
        Lang::Rust => dsl_rust::id(name),
        Lang::Ts => dsl_ts::id(name),
        Lang::Python => dsl_python::id(&super::snake(name)),
        Lang::Java => dsl_java::id(name),
        Lang::OpenApi => name.to_string(),
    }
}

fn language(lang: Lang) -> &'static str {
    match lang {
        Lang::Rust => "Rust",
        Lang::Ts => "TypeScript",
        Lang::Python => "Python",
        Lang::Java => "Java",
        Lang::OpenApi => "OpenAPI",
    }
}

/// `base`, with `_` appended while a member the schema names has it: what a generated member
/// (`add_<field>` of a patch) takes so that the field keeps its name.
pub(super) fn distinct(base: String, taken: impl Fn(&str) -> bool) -> String {
    let mut name = base;
    while taken(&name) {
        name.push('_');
    }
    name
}

/// The type's own name, not the one made unique over the aggregates: what `--plural` takes.
fn type_name(n: &DNode) -> &str {
    n.tpath.rsplit('/').next().unwrap_or(&n.tpath)
}

/// A name that has no form in generated code of the language asked for: the name and the refusal. Literals
/// and comments take any text (`java_lit`, `java_doc` and their like), so what is left is a name that must
/// become an identifier or a file name and cannot.
pub(super) fn unwritable(sc: &Schema, lang: Lang, api: u8, profiles: &[&str]) -> Option<(String, String)> {
    if lang == Lang::OpenApi {
        return None;
    }
    // TypeScript's files are named after the schema and the profile.
    if lang == Lang::Ts {
        let files = std::iter::once(("schema", sc.name.as_str())).chain(profiles.iter().map(|p| ("profile", *p)));
        if let Some((what, name)) = files.into_iter().find(|(_, n)| n.contains('\\')) {
            return refuse(lang, what, name, "cannot name a file", "rename it in the schema");
        }
    }
    sc.aggregates.iter().find_map(|a| type_form(lang, api, "aggregate", &a.name).or_else(|| node(lang, api, &a.root)))
}

fn refuse(lang: Lang, what: &str, name: &str, why: &str, way: &str) -> Option<(String, String)> {
    let lang = language(lang);
    Some((name.to_string(), format!("codegen: the {what} name {name:?} {why} in generated {lang} code; {way}")))
}

fn type_form(lang: Lang, api: u8, what: &str, name: &str) -> Option<(String, String)> {
    // What compiles besides letters, digits and `_`: `$` in TypeScript and Java, and in Java's API 2 the control
    // characters its identifiers ignore.
    let taken = |c: char| {
        c.is_alphanumeric()
            || c == '_'
            || c == '$' && matches!(lang, Lang::Ts | Lang::Java)
            || lang == Lang::Java && api == 2 && matches!(c, '\0'..='\u{8}' | '\u{e}'..='\u{1b}' | '\u{7f}'..='\u{9f}')
    };
    if name.chars().all(taken) {
        return None;
    }
    refuse(lang, what, name, "cannot name a type", "rename it in the schema to letters, digits and `_`")
}

fn node(lang: Lang, api: u8, n: &NodeType) -> Option<(String, String)> {
    // Python takes `_` for a name; the other languages need a letter or a digit.
    let empty = |what: &str, name: &str| {
        if lang == Lang::Python || name.chars().any(|c| c.is_ascii_alphanumeric() || c.is_alphabetic()) {
            return None;
        }
        refuse(lang, what, name, "has no letter or digit to make an identifier of", "rename it in the schema")
    };
    type_form(lang, api, "node type", &n.name)
        .or_else(|| n.key.iter().find_map(|k| empty("key part", &k.name)))
        .or_else(|| n.all_fields().find_map(|f| empty("field", &f.name)))
        .or_else(|| n.children.iter().find_map(|c| node(lang, api, c)))
}

/// Refuse the first clash of member names. `listed`: the models have a member for the children a
/// tree read lists (version 1 code).
pub(super) fn check(m: &Dsl, lang: Lang, listed: bool) -> Result<(), String> {
    type_names(m)?;
    for n in &m.nodes {
        for f in n.fields.iter().chain(&n.new_fields) {
            enum_members(n, f, lang)?;
        }
        let fields = n.key.iter().map(|k| k.0.as_str()).chain(
            n.fields
                .iter()
                .chain(&n.new_fields)
                .chain(n.update.iter().flatten())
                .chain(n.variants.iter().chain(&n.new_variants).flat_map(|v| v.cases.iter().flat_map(|c| c.fields.iter())))
                .map(|f| f.name.as_str()),
        );
        let mut seen: BTreeMap<String, &str> = BTreeMap::new();
        for f in fields {
            let id = ident(lang, f);
            match seen.insert(id.clone(), f) {
                Some(other) if other != f => {
                    return Err(format!(
                        "codegen: {}: the fields {other} and {f} would both be `{id}` in the {} code; rename one of them in the schema (`renamed from`)",
                        n.tpath,
                        language(lang)
                    ));
                }
                _ => {}
            }
        }
        let mut steps: BTreeMap<String, &DNode> = BTreeMap::new();
        for &c in &n.children {
            let cn = &m.nodes[c];
            let plural = m.plural_of(cn);
            let id = ident(lang, &plural);
            if let Some(other) = steps.insert(id.clone(), cn) {
                return Err(format!(
                    "codegen: {}: the child types {} and {} have the same plural `{plural}`; give one another with --plural {}=WORD",
                    n.tpath,
                    type_name(other),
                    type_name(cn),
                    type_name(cn)
                ));
            }
        }
        if listed {
            steps_and_lists(m, n, lang)?;
            for &c in &n.tree_children {
                let cn = &m.nodes[c];
                let plural = m.plural_of(cn);
                let id = ident(lang, &plural);
                if let Some(f) = seen.get(&id) {
                    return Err(format!(
                        "codegen: {}: the field {f} and the list of the child type {} (plural `{plural}`) would both be `{id}` in the {} code; \
                         give the list another name with --plural {}=WORD, or rename the field (`renamed from`)",
                        n.tpath,
                        type_name(cn),
                        language(lang),
                        type_name(cn)
                    ));
                }
            }
        }
    }
    Ok(())
}

/// The identifier of an enum member: Java and Python write it in upper case, Rust in Pascal case;
/// TypeScript takes the name itself.
fn member(lang: Lang, name: &str) -> String {
    match lang {
        Lang::Rust => super::pascal(name),
        Lang::Java | Lang::Python => super::snake(name).to_ascii_uppercase(),
        Lang::Ts | Lang::OpenApi => name.to_string(),
    }
}

fn enum_members(n: &DNode, f: &DField, lang: Lang) -> Result<(), String> {
    let Type::Enum(members) = &f.ty else { return Ok(()) };
    let mut seen: BTreeMap<String, &str> = BTreeMap::new();
    for m in members {
        let id = member(lang, &m.name);
        if let Some(other) = seen.insert(id.clone(), &m.name) {
            return Err(format!(
                "codegen: {}.{}: the enum members {other} and {} would both be `{id}` in the {} code; rename one of them in the schema",
                n.tpath,
                f.name,
                m.name,
                language(lang)
            ));
        }
    }
    Ok(())
}

/// A node type has a class under its name, `<Name>Path` and `<Name>Coll`, and an enum type per
/// enum field (`<Name><Field>`): a type named like one of them would be declared twice.
fn type_names(m: &Dsl) -> Result<(), String> {
    let mut taken: BTreeMap<String, String> = BTreeMap::new();
    for n in &m.nodes {
        taken.insert(format!("{}Path", n.name), format!("the path class of {}", n.tpath));
        taken.insert(format!("{}Coll", n.name), format!("the collection class of {}", n.tpath));
        for f in n.fields.iter().chain(&n.new_fields) {
            if matches!(f.ty, Type::Enum(_)) {
                taken.insert(format!("{}{}", n.name, super::pascal(&f.name)), format!("the enum of the field {}.{}", n.tpath, f.name));
            }
        }
    }
    for n in &m.nodes {
        if let Some(what) = taken.get(&n.name) {
            return Err(format!(
                "codegen: the type {} would generate the class {}, which is also {what}; rename the type or the field in the schema",
                n.tpath, n.name
            ));
        }
    }
    Ok(())
}

/// The path class of a node has a method per child type, under the child's name, and one for the
/// collection, under its plural. Java overloads two methods of one name whose parameters differ, so
/// only what cannot be told apart is refused there; [`crate::lint::warnings`] names the rest.
fn steps_and_lists(m: &Dsl, n: &DNode, lang: Lang) -> Result<(), String> {
    if lang == Lang::OpenApi {
        return Ok(());
    }
    let step = |cn: &DNode| {
        let name = type_name(cn);
        match lang {
            Lang::Rust => dsl_rust::id(name),
            Lang::Ts => dsl_ts::id(name),
            Lang::Python => dsl_python::id(name),
            _ => dsl_java::id(name),
        }
    };
    // `from_text` of the path class is a static method: TypeScript keeps those apart, Java takes a
    // second one of a `String` for the same.
    let from_text = match lang {
        Lang::Rust | Lang::Python => Some("from_text"),
        Lang::Java => Some("fromText"),
        _ => None,
    };
    for &a in &n.children {
        let a = &m.nodes[a];
        let method = step(a);
        if from_text == Some(method.as_str()) && (lang != Lang::Java || a.key.len() == 1) {
            return Err(format!(
                "codegen: {}: the child type {} and the path class's own `{method}` would be one method in the {} code; rename the type in the schema",
                n.tpath,
                type_name(a),
                language(lang)
            ));
        }
        if lang == Lang::Java {
            continue;
        }
        for &b in &n.children {
            let b = &m.nodes[b];
            let plural = m.plural_of(b);
            if ident(lang, &plural) == method {
                return Err(format!(
                    "codegen: {}: the step to the child type {} and the list of the child type {} (plural `{plural}`) would both be `{method}` in the {} code; \
                     give the list another name with --plural {}=WORD, or rename a type",
                    n.tpath,
                    type_name(a),
                    type_name(b),
                    language(lang),
                    type_name(b)
                ));
            }
        }
    }
    Ok(())
}

/// Whether `text` holds `word` as a name of its own: no letter, digit, `_` or `.` before it.
fn mentions(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(i, _)| !text[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '.'))
}

/// The words between `open` and `close` of a list of imported names.
fn listed_names(list: &str) -> impl Iterator<Item = &str> {
    list.split(',').filter_map(|x| x.split_whitespace().last())
}

/// The names the file imports from the runtime and the language's libraries.
fn imported(lang: Lang, text: &str) -> Vec<&str> {
    let mut out = vec![];
    let mut rest = text;
    while !rest.is_empty() {
        let (line, after) = rest.split_once('\n').unwrap_or((rest, ""));
        let line = line.trim_start();
        match lang {
            Lang::Rust => {
                if let Some(l) = line.strip_prefix("pub ").unwrap_or(line).strip_prefix("use ")
                    && ["oliviadb::", "serde_json::", "std::"].iter().any(|c| l.starts_with(c))
                {
                    let l = l.trim_end_matches(';');
                    match l.split_once('{') {
                        Some((_, names)) => out.extend(listed_names(names.trim_end_matches('}'))),
                        None => out.extend(l.rsplit("::").next()),
                    }
                }
            }
            Lang::Ts => {
                if line.starts_with("import ") {
                    // The list may go on over several lines.
                    let all = &rest[rest.find(line).unwrap_or(0)..];
                    let statement = all.split_once(';').map_or(all, |x| x.0);
                    if statement.contains("@olivia-db/")
                        && let Some((_, names)) = statement.split_once('{')
                    {
                        out.extend(listed_names(names.split_once('}').map_or(names, |x| x.0)));
                    }
                }
            }
            Lang::Java => {
                if let Some(l) = line.strip_prefix("import ") {
                    out.extend(l.trim_end_matches(';').rsplit('.').next());
                }
            }
            _ => {}
        }
        rest = after;
    }
    out
}

fn declares(lang: Lang, text: &str, name: &str) -> usize {
    let words: &[&str] = match lang {
        Lang::Rust => &["struct", "enum", "type"],
        Lang::Ts => &["class", "interface", "type", "const", "enum"],
        Lang::Python => &["class"],
        _ => &["record", "class", "interface", "enum"],
    };
    words
        .iter()
        .map(|w| {
            let w = format!("{w} {name}");
            text.match_indices(&w)
                .filter(|(i, _)| {
                    !text[..*i].ends_with(|c: char| c.is_alphanumeric() || c == '_')
                        && !text[i + w.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
                })
                .count()
        })
        .sum()
}

/// Why the file does not compile with a type of its own called `name`, when it does not: it imports
/// the name, or uses it for something of the language or the runtime.
fn hides(lang: Lang, path: &str, text: &str, name: &str) -> bool {
    let declared = declares(lang, text, name);
    if declared == 0 {
        return false;
    }
    let own_file = path.ends_with(&format!("/{name}.java")) || path == format!("{name}.java");
    // A Java class nested in another may take an imported name: it fails only where the imported one
    // is also meant (below).
    if imported(lang, text).contains(&name) && (lang != Lang::Java || own_file) {
        return true;
    }
    let generic = format!("{name}<");
    match lang {
        Lang::Rust => {
            name == "Self"
                || mentions(text, &generic)
                || text.contains(&format!("impl {name} for "))
                || match name {
                    "String" => text.contains(": String"),
                    "Path" => text.contains("Option<Path>"),
                    "Where" => text.contains("From<Where>"),
                    _ => false,
                }
        }
        Lang::Ts => {
            mentions(text, &generic)
                || match name {
                    "Error" => text.contains("new Error("),
                    "Object" => ["Object.keys(", "Object.entries(", "Object.fromEntries("].iter().any(|u| text.contains(u)),
                    _ => false,
                }
        }
        // What Python only finds in a type check loads and is left as it was.
        Lang::Python => matches!(name, "None" | "True" | "False"),
        Lang::Java => {
            // A class nested in the class of its name, or hiding the node's class from a use of it.
            declared > 1
                || !own_file && mentions(text, &format!("{name}.TYPE"))
                || mentions(text, &generic)
                || text.contains(&format!("implements {name} "))
                || match name {
                    // Version 2's nested key record takes the place of the runtime's `NodeKey`.
                    "NodeKey" => text.contains("NodeKey.path("),
                    "Override" => text.contains("@Override"),
                    "Object" => text.contains("(Object "),
                    "String" => text.contains("(String "),
                    _ => false,
                }
        }
        Lang::OpenApi => false,
    }
}

/// The types a file declares twice in one scope: the names derived from two node types are one
/// (`New` and `Fields` both give `NewFields`). One of the two would not compile or would replace
/// the other.
fn declared_twice(lang: Lang, text: &str) -> Vec<String> {
    let mut seen: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for line in text.lines() {
        // The scope that holds the generated types: the module, or in Java the file's class.
        let line = match lang {
            Lang::Java => match line.strip_prefix("    ").filter(|l| !l.starts_with(' ')) {
                Some(l) => l,
                None => continue,
            },
            _ => line,
        };
        let line = line.strip_prefix("pub ").or_else(|| line.strip_prefix("export ")).or_else(|| line.strip_prefix("public ")).unwrap_or(line);
        let line = line.strip_prefix("static ").or_else(|| line.strip_prefix("final ")).unwrap_or(line);
        let Some((keyword, rest)) = line.split_once(' ') else { continue };
        let kind = match (lang, keyword) {
            (Lang::Rust, "struct" | "enum" | "type") => "type",
            (Lang::Ts, "interface") => "interface",
            (Lang::Ts, "class" | "const" | "type") => keyword,
            (Lang::Python, "class") => "class",
            (Lang::Java, "record" | "class" | "interface" | "enum") => "type",
            _ => continue,
        };
        let name = rest.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')).next().unwrap_or("");
        *seen.entry((kind, name)).or_default() += 1;
    }
    // An interface and a `const` of one name are how TypeScript code is written; a type alias or
    // a class beside an interface, or a class beside a `const`, is a second declaration.
    let count = |k: &'static str, name: &str| seen.get(&(k, name)).copied().unwrap_or(0);
    let mixed = |name: &str| {
        let (i, t, c, v) = (count("interface", name), count("type", name), count("class", name), count("const", name));
        t + i.min(1) + c > 1 || c + v > 1
    };
    seen.keys().filter(|(k, name)| seen[&(*k, *name)] > 1 || lang == Lang::Ts && mixed(name)).map(|(_, name)| name.to_string()).collect()
}

/// Refuse a node type whose generated type would hide a name the generated `files` need.
pub(super) fn hidden_names(m: &Dsl, lang: Lang, files: &[(String, String)]) -> Result<(), String> {
    let mut paths = std::collections::BTreeSet::new();
    let twice = files
        .iter()
        .filter(|(path, _)| !paths.insert(path.to_lowercase()))
        .map(|(path, _)| path.rsplit('/').next().unwrap_or(path).trim_end_matches(".java").to_string());
    let twice: Vec<String> = twice.chain(files.iter().flat_map(|(_, text)| declared_twice(lang, text))).collect();
    if let Some(name) = twice.first() {
        let from: Vec<&str> = m.nodes.iter().filter(|n| name.contains(&n.name)).map(|n| n.tpath.as_str()).collect();
        return Err(format!(
            "codegen: the {} code would declare `{name}` twice: the names generated for the node types {} are one; rename a type in the schema",
            language(lang),
            from.join(" and ")
        ));
    }
    for n in &m.nodes {
        for suffix in ["", "Path", "Coll", "Key"] {
            let name = format!("{}{suffix}", n.name);
            if files.iter().any(|(path, text)| hides(lang, path, text, &name)) {
                return Err(format!(
                    "codegen: the node type {} would generate the type `{name}`, which hides a name of the {} language or of the runtime that the code uses; \
                     rename the type in the schema",
                    n.tpath,
                    language(lang)
                ));
            }
        }
    }
    Ok(())
}
