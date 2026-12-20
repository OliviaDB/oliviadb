// SPDX-License-Identifier: Apache-2.0
//! `oliviadb codegen --lang openapi` (issue 313): the OpenAPI 3.1 document of what one profile may
//! do through the native API, typed per node type, as a file for a generator of any language.
//! The schemas and the operations are those of `GET /v1/openapi/schema.json` (which the server
//! builds with the same functions, for the profile of the caller): `<Type>Fields` with each field
//! as the API carries it, `<Type>Node`, and `get`, `post` (insert) and `patch` (update) of the
//! type's path `/v1/aggregates/Shelf/{id}/Book/{isbn}` for the grants the profile has. A `.`
//! stands for the `/` of a type path in a schema name. The document stands alone: it holds
//! only the typed part, not the generic operations of `/v1/openapi.json`.

use super::dsl::DslOptions;
use super::model;
use crate::ir::{Schema, Type};
use serde_json::{Map, Value, json};

/// The JSON Schema (OpenAPI 3.1) of a field's value as the API carries it.
pub fn type_schema(t: &Type) -> Value {
    match t {
        Type::String { len, .. } => json!({"type": "string", "maxLength": len}),
        Type::Text => json!({"type": "string"}),
        Type::Bytes(n) => json!({"type": "string", "pattern": format!("^([0-9a-fA-F]{{2}}){{{n}}}$"), "description": "hexadecimal"}),
        Type::Int { bits, signed } => {
            let (lo, hi) = if *signed { (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1) } else { (0, (1i128 << bits) - 1) };
            let small = if *signed { *bits <= 32 } else { *bits <= 16 };
            if small {
                json!({"type": "integer", "minimum": lo as i64, "maximum": hi as i64})
            } else {
                let safe = (1i128 << 53) - 1;
                json!({"oneOf": [{"type": "integer", "minimum": lo.max(-safe) as i64, "maximum": hi.min(safe) as i64}, {"type": "string", "pattern": "^-?[0-9]+$"}],
                    "description": "a number, or a decimal string for a value a JavaScript number cannot hold"})
            }
        }
        Type::Decimal { precision, scale } => {
            json!({"type": "string", "pattern": "^[+-]?[0-9]*\\.?[0-9]*$", "description": format!("decimal({precision},{scale}) as text")})
        }
        Type::Date => json!({"type": "string", "format": "date"}),
        Type::Timestamp => json!({"type": "string", "format": "date-time"}),
        Type::Bool => json!({"type": "boolean"}),
        Type::Float64 => json!({"type": "number"}),
        Type::Enum(members) => json!({"type": "string", "enum": members.iter().map(|m| m.name.clone()).collect::<Vec<_>>()}),
        Type::Ref { target, .. } => {
            json!({"type": "string", "description": format!("a reference to a node of {target}: the target's levels below where it starts, separated by /")})
        }
    }
}

/// The schema name of a type path (`Shelf/Book` is `Shelf.Book`).
pub fn component(tpath: &str) -> String {
    tpath.replace('/', ".")
}

/// One level of a type's path: the type's name, its key part names and its type path.
pub type Level<'a> = (&'a str, Vec<&'a str>, &'a str);

/// `/v1/aggregates/Shelf/{id}/Book/{isbn}` and its path parameters, from the levels of the type's
/// path, root first. A type with several key parts takes one parameter named by them (`a_b`),
/// their values separated by commas.
pub fn path_template(levels: &[Level]) -> (String, Value) {
    let mut s = String::from("/v1/aggregates");
    let mut params = vec![];
    for (name, key, tpath) in levels {
        s.push('/');
        s.push_str(name);
        if !key.is_empty() {
            let p = key.join("_");
            s.push_str(&format!("/{{{p}}}"));
            params.push(json!({"name": p, "in": "path", "required": true, "schema": {"type": "string"},
                "description": format!("the key of {tpath}{}", if key.len() > 1 { " (parts separated by commas, each percent-encoded)" } else { "" })}));
        }
    }
    (s, Value::Array(params))
}

/// What one profile shows and may do with a node type: the fields shown (name, schema, optional),
/// whether it may insert, and the fields it may change (`None`: no update).
pub struct TypeDoc<'a> {
    pub tpath: &'a str,
    pub levels: Vec<Level<'a>>,
    pub shown: Vec<(&'a str, Value, bool)>,
    pub insert: bool,
    pub update: Option<Vec<&'a str>>,
}

impl TypeDoc<'_> {
    /// (path template, path item, schemas by name). `errors` is the response map every operation
    /// starts from.
    pub fn render(&self, errors: &Value) -> (String, Value, Vec<(String, Value)>) {
        let c = component(self.tpath);
        let mut props = Map::new();
        let mut required = vec![];
        for (n, s, optional) in &self.shown {
            props.insert((*n).to_string(), if *optional { json!({"oneOf": [s, {"type": "null"}]}) } else { s.clone() });
            if !optional {
                required.push((*n).to_string());
            }
        }
        let fields = json!({"type": "object", "required": required, "properties": props, "additionalProperties": false});
        let node = json!({"allOf": [{"$ref": "#/components/schemas/NativeNode"}, {"type": "object", "properties": {"fields": {"$ref": format!("#/components/schemas/{c}Fields")}}}]});
        let (template, params) = path_template(&self.levels);
        let mut item = Map::new();
        let mut get_r = errors.clone();
        get_r["200"] = json!({"description": "the node", "content": {"application/json": {"schema": {"$ref": format!("#/components/schemas/{c}Node")}}}});
        item.insert(
            "get".into(),
            json!({"operationId": format!("get_{c}"), "summary": format!("read a {}", self.tpath), "parameters": params, "responses": get_r}),
        );
        let body = |schema: Value| json!({"required": true, "content": {"application/json": {"schema": {"type": "object", "properties": {"fields": schema}, "required": ["fields"]}}}});
        let written = json!({"description": "written", "content": {"application/json": {"schema": {"type": "object", "properties": {"path": {"type": "string"}, "version": {"type": "string"}}}}}});
        if self.insert {
            let mut r = errors.clone();
            r["201"] = written.clone();
            item.insert(
                "post".into(),
                json!({"operationId": format!("insert_{c}"), "summary": format!("insert a {}", self.tpath), "parameters": params,
                    "requestBody": body(json!({"$ref": format!("#/components/schemas/{c}Fields")})), "responses": r}),
            );
        }
        if let Some(names) = &self.update {
            let mut r = errors.clone();
            r["200"] = written;
            // Every member of the fields is optional in a change, and only the granted fields are members.
            let granted: Map<String, Value> = props.iter().filter(|(k, _)| names.iter().any(|n| n == k)).map(|(k, v)| (k.clone(), v.clone())).collect();
            item.insert(
                "patch".into(),
                json!({"operationId": format!("update_{c}"), "summary": format!("change fields of a {}", self.tpath), "parameters": params,
                    "requestBody": body(json!({"type": "object", "properties": granted, "additionalProperties": false})), "responses": r}),
            );
        }
        (template, Value::Object(item), vec![(format!("{c}Fields"), fields), (format!("{c}Node"), node)])
    }
}

/// The `NativeNode` schema of a standalone document (the server's generic one has more).
fn native_node() -> Value {
    json!({"type": "object", "description": "a node as the profile shows it", "required": ["path", "type", "key", "fields"], "properties": {
        "path": {"type": "string", "description": "Agg/key/Type/key..., key parts separated by commas, each percent-encoded"},
        "type": {"type": "string"}, "key": {"type": "object"}, "fields": {"type": "object"},
        "layout": {"type": "string"}, "version": {"type": "string"}}})
}

/// `openapi.json` of one profile.
pub fn render(sc: &Schema, opts: &DslOptions) -> Result<Vec<(String, String)>, String> {
    let profile = opts.profile.as_deref().ok_or("--profile NAME is required for --lang openapi (the document is what one profile may do)")?;
    if opts.api > 1 || opts.admin || opts.spring {
        return Err("--lang openapi takes only --profile".into());
    }
    let api = model(sc, profile)?;
    let errors = json!({"default": {"description": "a problem (RFC 9457)", "content": {"application/problem+json": {"schema": {"type": "object"}}}}});
    let mut schemas = Map::new();
    schemas.insert("NativeNode".into(), native_node());
    let mut paths = Map::new();
    for n in &api.nodes {
        let Some(read) = &n.read else { continue };
        let masked = |f: &str| n.shapes.iter().any(|s| s.masked.iter().any(|m| m == f));
        let ty = sc.node(&n.tpath).ok_or_else(|| format!("no type {}", n.tpath))?;
        let shown = read
            .iter()
            .map(|f| {
                let s = match ty.field(&f.name) {
                    Some(fd) if !masked(&f.name) => type_schema(&fd.ty),
                    _ => json!({"type": "string"}),
                };
                // A field the type declares optional may be absent or null in an answer, whatever the read says.
                (f.name.as_str(), s, !f.required || ty.field(&f.name).is_some_and(|fd| fd.optional))
            })
            .collect();
        let mut levels = vec![];
        let mut end = 0;
        for part in n.tpath.split('/') {
            end += part.len();
            let prefix = &n.tpath[..end];
            let t = sc.node(prefix).ok_or_else(|| format!("no type {prefix}"))?;
            levels.push((part, t.key.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(), prefix));
            end += 1;
        }
        let doc =
            TypeDoc { tpath: &n.tpath, levels, shown, insert: n.new.is_some(), update: n.patch.as_ref().map(|p| p.iter().map(|f| f.name.as_str()).collect()) };
        let (template, item, defs) = doc.render(&errors);
        paths.insert(template, item);
        schemas.extend(defs);
    }
    let doc = json!({
        "openapi": "3.1.0",
        "info": {"title": format!("{} {} (profile {profile})", api.schema, api.version), "version": api.version.to_string()},
        "paths": paths,
        "components": {"schemas": schemas},
    });
    Ok(vec![("openapi.json".into(), serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())? + "\n")])
}
