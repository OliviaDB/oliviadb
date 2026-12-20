// SPDX-License-Identifier: Apache-2.0
//! `GET /v1/openapi/schema.json` (issue 313): the OpenAPI document of the deployed schema as
//! the caller's profile sees it. It is the generic document of `/v1/openapi.json` plus, for each
//! native node type the profile may `get`, the schemas `<Type>Fields` (the fields the profile
//! shows, typed as the API carries them: decimals, dates and bytes as strings, enum members by
//! name, 64-bit integers as numbers or strings) and `<Type>Node`, and the operations of the
//! type's path (`/v1/aggregates/Shelf/{id}/Book/{isbn}`) with those schemas: a generated client
//! gets typed `fields` and not a free-form object. A type, field or operation the profile does
//! not grant is not in it. A `.` stands for the `/` of a type path in a schema name.

use super::keys::PStep;
use super::{Agg, Native, TypeInfo};
use crate::auth::Caller;
use crate::{App, Problem};
use oliviadb_schema::guard::Access;
use oliviadb_schema::ir::Field;
use serde_json::{Value, json};

use oliviadb_schema::codegen::openapi::TypeDoc;
pub(crate) use oliviadb_schema::codegen::openapi::type_schema;

impl Native {
    pub(crate) fn openapi_for(&self, app: &App, caller: &Caller) -> Result<Value, Problem> {
        let v = self.view(app, caller)?;
        let mut doc = crate::openapi::document();
        let mut schemas = serde_json::Map::new();
        let mut paths = serde_json::Map::new();
        let mut names: Vec<&String> = self.aggs.keys().collect();
        names.sort();
        let errors = doc["paths"]["/v1/aggregates/{path}"]["get"]["responses"].clone();
        for name in names {
            let agg: &Agg = &self.aggs[name];
            for (i, ty) in agg.types.iter().enumerate() {
                let mut chain = vec![];
                let mut t = Some(i);
                while let Some(x) = t {
                    chain.push(PStep { ty: x, key: None, ord: None });
                    t = agg.types[x].parent;
                }
                chain.reverse();
                let gp = agg.guard_path(&chain, None);
                let d = v.guard.check(&gp, &Access::Get);
                if !d.allowed {
                    continue;
                }
                // A masked field is in the answer (its value masked, so a string), and the schema forbids other members.
                let shown = |f: &Field| {
                    Self::field_shown(&v, agg, ty, &d, &f.name) || (Self::granted_field(&d, &f.name) && Self::mask_of(&v, agg, ty, &f.name).is_some())
                };
                let schema_of = |f: &Field| {
                    if Self::mask_of(&v, agg, ty, &f.name).is_some() {
                        json!({"type": "string", "description": "masked for this profile"})
                    } else {
                        type_schema(&f.ty)
                    }
                };
                let mut fields: Vec<(&str, Value, bool)> =
                    ty.node.fields.iter().filter(|f| shown(f)).map(|f| (f.name.as_str(), schema_of(f), f.optional)).collect();
                // The fields of a variant's cases are present when the discriminator selects the case.
                for f in ty.node.variants.iter().flat_map(|vr| vr.cases.iter().flat_map(|c| c.fields.iter())).filter(|f| shown(f)) {
                    if !fields.iter().any(|x| x.0 == f.name) {
                        fields.push((f.name.as_str(), type_schema(&f.ty), true));
                    }
                }
                // The fields the profile may change: each one the update grant names (a masked field is not written).
                let updatable: Vec<&str> = ty
                    .node
                    .fields
                    .iter()
                    .filter(|f| Self::field_shown(&v, agg, ty, &d, &f.name) && v.guard.check(&gp, &Access::Update { fields: vec![f.name.clone()] }).allowed)
                    .map(|f| f.name.as_str())
                    .collect();
                let doc = TypeDoc {
                    tpath: &ty.tpath,
                    levels: levels(agg, ty),
                    shown: fields,
                    insert: v.guard.check(&gp, &Access::Insert).allowed,
                    update: (!updatable.is_empty()).then_some(updatable),
                };
                let (template, item, defs) = doc.render(&errors);
                schemas.extend(defs);
                paths.insert(template, item);
            }
        }
        for (k, s) in schemas {
            doc["components"]["schemas"][k] = s;
        }
        for (k, p) in paths {
            doc["paths"][k] = p;
        }
        doc["info"]["title"] = json!(format!("{} (schema of the caller's profile)", doc["info"]["title"].as_str().unwrap_or("OliviaDB API")));
        Ok(doc)
    }
}

/// The levels of a type's path, root first (name, key part names, type path).
fn levels<'a>(agg: &'a Agg, ty: &'a TypeInfo) -> Vec<(&'a str, Vec<&'a str>, &'a str)> {
    let mut chain = vec![];
    let mut t = agg.types.iter().position(|x| x.tpath == ty.tpath);
    while let Some(i) = t {
        chain.push(i);
        t = agg.types[i].parent;
    }
    chain.reverse();
    chain.into_iter().map(|i| (agg.types[i].name.as_str(), agg.types[i].key.iter().map(|k| k.name.as_str()).collect(), agg.types[i].tpath.as_str())).collect()
}
