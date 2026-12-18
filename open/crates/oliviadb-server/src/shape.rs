// SPDX-License-Identifier: Apache-2.0
//! The two shapes of a collection answer (OliviaDB/oliviadb#259).
//!
//! Before 0.6 each route named its collection differently: listings `nodes`, batchGet
//! `results[].node`, lookup and find `results[].root`, memory facts `facts`. The canonical shape
//! has one member, `items`, and `next` where a route pages. It is asked for with `?shape=v2` or
//! `Accept: application/vnd.oliviadb.v2+json`; the old shape stays the default and carries a
//! `Deprecation` header, so no client breaks.
//!
//! The canonical shape, route by route:
//! * `GET /v1/aggregates/<listing>`: `nodes` becomes `items`.
//! * `POST /v1/aggregates:batchGet`: `results` becomes `items`, each entry `{path, status, node | problem}`.
//! * `GET /v1/lookup/<index>`, `GET /v1/find/<type>`: `results` becomes `items`, each entry's `root` becomes `node`.
//! * `POST /v1/memory/facts/list`: `facts` becomes `items`; the `text` copy for MCP is dropped.

use crate::{Problem, native::Reply};
use serde_json::{Value, json};

/// The media type that asks for the canonical shape.
pub(crate) const MEDIA_V2: &str = "application/vnd.oliviadb.v2+json";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    Listing,
    BatchGet,
    Lookup,
    Facts,
}

/// Which collection answer a route gives.
pub(crate) fn kind(method: &str, path: &str) -> Option<Kind> {
    match (method, path) {
        ("GET", p) if p.starts_with("/v1/aggregates/") => Some(Kind::Listing),
        ("POST", "/v1/aggregates:batchGet") => Some(Kind::BatchGet),
        ("GET", p) if p.starts_with("/v1/lookup/") || p.starts_with("/v1/find/") => Some(Kind::Lookup),
        ("POST", "/v1/memory/facts/list") => Some(Kind::Facts),
        _ => None,
    }
}

/// The shape a request asks for: the `shape` parameter wins over `Accept`; `Err` for a value that is not `v1` or `v2`.
pub(crate) fn wanted(param: Option<&str>, accept: Option<&str>) -> Result<bool, Problem> {
    match param {
        Some("v2") => Ok(true),
        Some("v1") => Ok(false),
        Some(o) => Err(Problem::new(422, "invalid-request", format!("shape: v1 or v2, not {o:?}"))),
        None => Ok(accept.is_some_and(|a| a.split(',').any(|m| m.split(';').next().is_some_and(|m| m.trim().eq_ignore_ascii_case(MEDIA_V2))))),
    }
}

fn old_member(k: Kind) -> &'static str {
    match k {
        Kind::Listing => "nodes",
        Kind::BatchGet | Kind::Lookup => "results",
        Kind::Facts => "facts",
    }
}

/// Is this a raw listing answer in the old shape (`{"nodes":[` or `{"next":..,"nodes":[`)?
fn raw_old(b: &[u8]) -> bool {
    const MID: &[u8] = b",\"nodes\":[";
    b.starts_with(b"{\"nodes\":[") || (b.starts_with(b"{\"next\":") && b[..b.len().min(600)].windows(MID.len()).any(|w| w == MID))
}

/// Does the answer have the old shape?
pub(crate) fn is_old(k: Kind, r: &Reply) -> bool {
    match r {
        Reply::Json(v) => v.get(old_member(k)).is_some_and(Value::is_array),
        Reply::Raw(b) => k == Kind::Listing && raw_old(b),
    }
}

/// The canonical shape of an answer in the old shape; an answer of another form (a node, a tree, a count) is left alone.
pub(crate) fn to_v2(k: Kind, r: Reply) -> Reply {
    if !is_old(k, &r) {
        return r;
    }
    let mut v = r.into_value();
    let Some(o) = v.as_object_mut() else { return Reply::Json(v) };
    let old = o.remove(old_member(k)).unwrap_or(json!([]));
    match k {
        Kind::Lookup => {
            let items: Vec<Value> = old
                .as_array()
                .into_iter()
                .flatten()
                .cloned()
                .map(|mut e| {
                    if let Some(m) = e.as_object_mut()
                        && let Some(root) = m.remove("root")
                    {
                        m.insert("node".into(), root);
                    }
                    e
                })
                .collect();
            o.insert("items".into(), Value::Array(items));
        }
        Kind::Facts => {
            o.remove("text");
            o.insert("items".into(), old);
        }
        Kind::Listing | Kind::BatchGet => {
            o.insert("items".into(), old);
        }
    }
    Reply::Json(v)
}
