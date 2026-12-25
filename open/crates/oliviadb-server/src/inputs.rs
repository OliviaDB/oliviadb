// SPDX-License-Identifier: Apache-2.0
//! The query parameters a route takes, from the OpenAPI description of the server: one that is not
//! listed for the operation is refused by name (400), never ignored. A new route takes the
//! parameters its description names and no other. Probes (`/healthz`, `/readyz`) and `/metrics`
//! take whatever a load balancer or a scraper is configured to add; `/mcp` follows MCP.

use crate::Problem;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;

/// Taken by every route: the trace context, and the query plan (`explain` is carried as `profile`).
const EVERYWHERE: [&str; 2] = ["traceparent", "profile"];

/// Routes served but not in the description, with their parameters.
const UNDESCRIBED: [(&str, &str, &[&str]); 8] = [
    ("GET", "/v1/openapi.json", &[]),
    ("GET", "/v1/admin/hot", &["limit"]),
    ("POST", "/v1/admin/reload", &[]),
    ("POST", "/v1/admin/memory/view/{tool}", &[]),
    ("POST", "/v1/admin/pitr/seal", &[]),
    ("GET", "/v1/admin/pitr/seal", &[]),
    ("POST", "/v1/admin/pitr/begin", &[]),
    ("POST", "/v1/text-search/{index}", &[]),
];

/// Routes that check their parameters themselves, in the shape of the API they copy or with
/// a message of their own.
const OWN: [(&str, &str); 4] = [("DELETE", "/v1/memories"), ("GET", "/healthz"), ("GET", "/readyz"), ("GET", "/metrics")];

struct Route {
    method: String,
    template: String,
    query: Vec<String>,
}

/// The routes, those with fewer variable segments first: a literal path is not taken for a
/// variable one.
fn routes() -> &'static [Route] {
    static ROUTES: OnceLock<Vec<Route>> = OnceLock::new();
    ROUTES.get_or_init(|| {
        let mut out = vec![];
        let doc = crate::openapi::document();
        for (path, item) in doc["paths"].as_object().into_iter().flatten() {
            for (method, op) in item.as_object().into_iter().flatten() {
                let query = op["parameters"].as_array().into_iter().flatten().filter(|p| p["in"] == "query").filter_map(|p| p["name"].as_str());
                out.push(Route { method: method.to_uppercase(), template: path.clone(), query: query.map(String::from).collect() });
            }
        }
        out.extend(UNDESCRIBED.iter().map(|(m, t, q)| Route { method: (*m).into(), template: (*t).into(), query: q.iter().map(|x| (*x).into()).collect() }));
        out.sort_by_key(|r| r.template.matches('{').count());
        out
    })
}

/// Whether `path` is one of `template`: `{name}` is one segment, `{path}` all that follows.
fn matches(template: &str, path: &str) -> bool {
    let mut path = path.trim_matches('/').split('/');
    for t in template.trim_matches('/').split('/') {
        if t == "{path}" {
            return path.next().is_some();
        }
        match path.next() {
            Some(p) if t == p || (t.starts_with('{') && !p.is_empty()) => {}
            _ => return false,
        }
    }
    path.next().is_none()
}

/// Refuses a query parameter that the route `method path` does not take. A path that is no route
/// is left to answer for itself (404, 405).
pub(crate) fn check_query(method: &str, path: &str, q: &BTreeMap<String, String>) -> Result<(), Problem> {
    if q.is_empty() || OWN.iter().any(|(m, t)| *m == method && matches(t, path)) {
        return Ok(());
    }
    let Some(r) = routes().iter().find(|r| r.method == method && matches(&r.template, path)) else { return Ok(()) };
    let mut takes: Vec<&str> = r.query.iter().map(String::as_str).collect();
    takes.extend(EVERYWHERE);
    match q.keys().find(|k| !takes.contains(&k.as_str())) {
        None => Ok(()),
        Some(k) => Err(Problem::new(
            400,
            "invalid-request",
            format!("unknown query parameter {k:?} for {method} {} (it takes: {})", r.template.replace('{', "<").replace('}', ">"), takes.join(", ")),
        )
        .with("parameter", Value::from(k.as_str()))),
    }
}
