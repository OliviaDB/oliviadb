// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! MCP over HTTP: the Streamable HTTP transport of protocol revision 2026-07-28
//! (`docs/specification/2026-07-28/basic/transports/streamable-http.mdx` of the
//! specification): one endpoint, `POST /mcp`, one JSON-RPC message per request, answered
//! with a single JSON object. The revision has no protocol-level sessions, so each request
//! is a session of the authenticated caller over the shared core, exactly as the REST
//! routes and as `oliviadb-mcp` on stdio (`oliviadb_mcp::Server::handle`).
//!
//! What the transport asks of a server and how it is met here:
//! * `Origin`, when present, must name this server (DNS rebinding): else 403;
//! * GET and DELETE on the endpoint: 405 (no standalone streams, no sessions);
//! * `MCP-Protocol-Version` and `Mcp-Method` on every request, `Mcp-Name` on `tools/call`,
//!   `resources/read`, `prompts/get`, each equal to the body (`Mcp-Name` may be given as
//!   `=?base64?...?=`): else 400 with `HeaderMismatch` (-32020);
//! * an unsupported protocol version: 400 (`UnsupportedProtocolVersionError`, -32022); an
//!   unknown method: 404 (-32601);
//! * a notification: 202 without a body.
//!
//! Not served over HTTP: `subscriptions/listen` (a long-lived stream; watches have their
//! server-sent events at `/v1/watches/{id}/events`), answered -32601 with that reason.
//! No tool of OliviaDB marks parameters with `x-mcp-header`, so no `Mcp-Param-*` header is
//! expected or checked.
//!
//! The server's data (native aggregates described by an OliviaDB schema, DL/I databases
//! described by a DBD/PSB) is offered as tools named after the routes' operations in
//! `spec/oliviadb-api.openapi.json` ("request bodies are the arguments of the MCP tools of
//! the same name"): `aggregate_read`, `aggregate_lookup`, `aggregate_search`,
//! `aggregate_txn`, `dli_read`. Each call runs the route's own handler for the caller
//! ([`DataTools`]), so rights, rows, masks, `pii masked`, consistency, as-of reads and quotas
//! are the network API's, and the result is its JSON answer.

use crate::{App, Body, Problem, auth::Caller, json_response};
use hyper::Response;
use oliviadb_mcp::{HostTools, Profile};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

/// The protocol revision served (the stdio server's).
pub const PROTOCOL: &str = oliviadb_mcp::PROTOCOL;

fn rpc_error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn reply(status: u16, v: &Value) -> Response<Body> {
    // A JSON-RPC message, also on errors (not a problem document).
    let mut r = json_response(200, v, &[]);
    *r.status_mut() = hyper::StatusCode::from_u16(status).unwrap();
    r.headers_mut().insert("content-type", hyper::header::HeaderValue::from_static("application/json"));
    r
}

/// Decode a header value that may use the Base64 sentinel `=?base64?...?=`.
fn decode_header(v: &str) -> Option<String> {
    match v.strip_prefix("=?base64?").and_then(|r| r.strip_suffix("?=")) {
        Some(b) => {
            let url: String = b
                .trim_end_matches('=')
                .chars()
                .map(|c| {
                    if c == '+' {
                        '-'
                    } else if c == '/' {
                        '_'
                    } else {
                        c
                    }
                })
                .collect();
            String::from_utf8(oliviadb_memory::crypto::unb64url(&url)?).ok()
        }
        None => Some(v.to_string()),
    }
}

/// The browser origin of a configured public URL, which may have a path prefix.
pub fn origin_from_public_url(url: &str) -> Option<String> {
    let uri: hyper::Uri = url.parse().ok()?;
    let scheme = uri.scheme_str()?;
    let default_port = match scheme {
        "http" => 80,
        "https" => 443,
        _ => return None,
    };
    let authority = uri.authority()?;
    if authority.as_str().contains('@') {
        return None;
    }
    let host = authority.host().to_ascii_lowercase();
    match authority.port_u16() {
        Some(p) if p != default_port => Some(format!("{scheme}://{host}:{p}")),
        _ => Some(format!("{scheme}://{host}")),
    }
}

/// A missing Origin is fine for non-browser clients. A present one must match trusted
/// configuration, never the request Host or forwarding headers.
pub(crate) fn origin_ok(headers: &hyper::HeaderMap, trusted: Option<&str>) -> bool {
    let mut origins = headers.get_all(hyper::header::ORIGIN).into_iter();
    let Some(origin) = origins.next() else { return true };
    origins.next().is_none() && origin.to_str().ok().zip(trusted).is_some_and(|(o, t)| o == t)
}

/// The server's data as MCP tools for one caller: each tool is one route of the network API,
/// served by that route's handler under the caller's identity and access profile.
pub struct DataTools {
    app: Arc<App>,
    caller: Caller,
}

/// One tool: its name, the profile that offers it, the route's method and its path prefix,
/// the argument that completes the path (or none), whether the other arguments are the
/// request body (else query parameters), and whether it reads the DL/I databases (else the
/// native aggregates).
struct Tool {
    name: &'static str,
    profile: Profile,
    method: &'static str,
    route: &'static str,
    path_arg: Option<&'static str>,
    body: bool,
    dli: bool,
    definition: OnceLock<Value>,
}

impl Tool {
    fn definition(&self) -> &Value {
        // The same schema is advertised in tools/list and used to reject unknown arguments.
        self.definition.get_or_init(|| definition(self))
    }
}

static TOOLS: [Tool; 5] = [
    Tool {
        name: "aggregate_read",
        profile: Profile::Read,
        method: "GET",
        route: "/v1/aggregates/",
        path_arg: Some("path"),
        body: false,
        dli: false,
        definition: OnceLock::new(),
    },
    Tool {
        name: "aggregate_lookup",
        profile: Profile::Read,
        method: "GET",
        route: "/v1/lookup/",
        path_arg: Some("index"),
        body: false,
        dli: false,
        definition: OnceLock::new(),
    },
    Tool {
        name: "aggregate_search",
        profile: Profile::Read,
        method: "POST",
        route: "/v1/search/",
        path_arg: Some("aggregate"),
        body: true,
        dli: false,
        definition: OnceLock::new(),
    },
    Tool {
        name: "aggregate_txn",
        profile: Profile::Memory,
        method: "POST",
        route: "/v1/txn",
        path_arg: None,
        body: true,
        dli: false,
        definition: OnceLock::new(),
    },
    Tool {
        name: "dli_read",
        profile: Profile::Read,
        method: "GET",
        route: "/v1/dli/",
        path_arg: Some("path"),
        body: false,
        dli: true,
        definition: OnceLock::new(),
    },
];

fn definition(t: &Tool) -> Value {
    let s = |d: &str| json!({"type": "string", "description": d});
    let int = |d: &str| json!({"type": ["integer", "string"], "description": d});
    let flag = |d: &str| json!({"type": "boolean", "description": d});
    let (title, description, props, required): (&str, &str, Value, Vec<&str>) = match t.name {
        "aggregate_read" => (
            "Read aggregates",
            "Read a node of a native aggregate (a path ending with a key) or list the nodes of a type (a path ending with the aggregate or a type), as your access profile grants: GET /v1/aggregates/{path} of the network API.",
            json!({"path": s("Agg[/key[/Type/key...]][/Type], keys percent-encoded"), "as_of": int("read as of a version (the profile must allow it)"),
                   "limit": int("listing: at most this many nodes (1 to 1000, default 100; within the grant's limit)"), "after": s("listing: after this key"),
                   "prefix": s("listing: the first key parts equal to these"), "to": s("listing: through these first key parts"),
                   "tree": flag("the node with its subtree as the profile grants it"), "each": int("with tree: at most this many children in each listing")}),
            vec!["path"],
        ),
        "aggregate_lookup" => (
            "Look up through an index",
            "Enter a native aggregate through a declared index (lookup <index> -> <aggregate>): the nodes whose index parts start with key, each with its record's root as your profile's get shows it: GET /v1/lookup/{index}.",
            json!({"index": s("the index's name"), "key": s("the first index parts, separated by commas, each percent-encoded"), "limit": int("at most this many results")}),
            vec!["index"],
        ),
        "aggregate_search" => (
            "Search aggregates",
            "Rank the text of a native aggregate that you may read (search <aggregate> ... budget n tokens): POST /v1/search/{aggregate}.",
            json!({"aggregate": s("the aggregate's name"), "query": s("the text to rank by"), "budget": {"type": "integer"}, "limit": {"type": "integer", "minimum": 1, "maximum": 100}}),
            vec!["aggregate", "query"],
        ),
        "aggregate_txn" => (
            "Write aggregates",
            "Several writes to native aggregates as one serializable transaction (all or none), within what your profile may write and its txn scope: POST /v1/txn.",
            json!({"ops": {"type": "array", "items": {"type": "object", "properties": {"op": {"enum": ["insert", "update", "put", "delete", "unchanged"]}, "path": {"type": "string"},
                   "fields": {"type": "object"}, "add": {"type": "object"}, "if_exists": {"type": "boolean"}, "position": {}, "since": {"type": ["integer", "string"]}}, "required": ["op", "path"]}}}),
            vec!["ops"],
        ),
        _ => (
            "Read DL/I databases",
            "Read a segment of a DL/I database described by a DBD/PSB (DBD/SEG/key/...; tree: it and every segment under it in hierarchic sequence) or list a segment type under its parent, as your view PSB is sensitive to them: GET /v1/dli/{path}.",
            json!({"path": s("DBD/SEGMENT/key[/SEGMENT/key...][/SEGMENT]"), "tree": flag("the segment and every segment under it"), "limit": int("listing: at most this many segments"), "after": s("listing: after this key")}),
            vec!["path"],
        ),
    };
    let write = t.name == "aggregate_txn";
    json!({"name": t.name, "title": title, "description": description,
           "inputSchema": {"type": "object", "properties": props, "required": required, "additionalProperties": false},
           "annotations": {"readOnlyHint": !write, "destructiveHint": write, "idempotentHint": !write, "openWorldHint": false}})
}

impl DataTools {
    /// The tools of the data `app` serves for `caller`; `None` when it serves none or its
    /// configuration keeps the data out of MCP (`mcp_data` false).
    pub fn new(app: &Arc<App>, caller: &Caller) -> Option<DataTools> {
        (app.mcp_data && (app.native.is_some() || app.dli.is_some())).then(|| DataTools { app: app.clone(), caller: caller.clone() })
    }

    fn served(&self, t: &Tool) -> bool {
        if t.dli { self.app.dli.is_some() } else { self.app.native.is_some() }
    }

    fn tool(&self, name: &str) -> Option<&'static Tool> {
        TOOLS.iter().find(|t| t.name == name && self.served(t))
    }

    fn run(&self, t: &Tool, args: &Value) -> Result<Value, Problem> {
        let bad = |m: String| Problem::new(400, "invalid-request", m);
        let Some(a) = args.as_object() else { return Err(bad(format!("{}: the arguments must be an object", t.name))) };
        let props = &t.definition()["inputSchema"]["properties"];
        if let Some(k) = a.keys().find(|k| props.get(k.as_str()).is_none()) {
            return Err(bad(format!("{}: unknown argument {k}", t.name)));
        }
        let mut path = t.route.to_string();
        if let Some(p) = t.path_arg {
            match a.get(p).and_then(|v| v.as_str()) {
                Some(v) if !v.is_empty() => path.push_str(v.trim_start_matches('/')),
                _ => return Err(bad(format!("{}: argument {p} (a string) is required", t.name))),
            }
        }
        let rest = a.iter().filter(|(k, _)| Some(k.as_str()) != t.path_arg);
        let mut q = BTreeMap::new();
        let mut body = vec![];
        if t.body {
            body = serde_json::to_vec(&Value::Object(rest.map(|(k, v)| (k.clone(), v.clone())).collect())).map_err(|e| bad(e.to_string()))?;
        } else {
            for (k, v) in rest {
                let text = match v {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    Value::Bool(b) => b.to_string(),
                    _ => return Err(bad(format!("{}: argument {k}: a string, number or boolean", t.name))),
                };
                q.insert(k.clone(), text);
            }
        }
        let r = if t.dli {
            crate::dli::handle(&self.app, &self.caller, t.method, &path, &q)
        } else {
            crate::native::handle(&self.app, &self.caller, t.method, &path, &q, &body)
        };
        r.unwrap_or_else(|| Err(Problem::new(404, "not-found", format!("{} is not served", t.name)))).map(|(_, v)| v)
    }
}

impl HostTools for DataTools {
    fn catalogue(&self) -> Vec<(Profile, Value)> {
        TOOLS.iter().filter(|t| self.served(t)).map(|t| (t.profile, t.definition().clone())).collect()
    }

    fn offers(&self, name: &str, profiles: &[Profile]) -> bool {
        self.tool(name).is_some_and(|t| profiles.contains(&t.profile))
    }

    fn call(&self, name: &str, args: &Value) -> Option<Result<Value, (String, Value)>> {
        let t = self.tool(name)?;
        Some(self.run(t, args).map_err(|p| (format!("{} {}: {}", p.status, p.kind, p.detail), p.json())))
    }
}

/// Serve one POST to the MCP endpoint (blocking: the tools run here).
pub fn post(app: &Arc<App>, caller: &Caller, headers: &hyper::HeaderMap, body: &[u8]) -> Response<Body> {
    let msg: Value = match serde_json::from_slice(body) {
        Ok(v @ Value::Object(_)) => v,
        _ => return reply(400, &json!({"jsonrpc": "2.0", "error": {"code": -32700, "message": "Parse error: one JSON-RPC object expected"}})),
    };
    let id = msg.get("id").cloned();
    let rid = id.clone().unwrap_or(Value::Null);
    let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok());
    let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
    if id.is_some() {
        let params = msg.get("params").cloned().unwrap_or(json!({}));
        let body_version = params.get("_meta").and_then(|m| m.get("io.modelcontextprotocol/protocolVersion")).and_then(|v| v.as_str());
        let mismatch = |what: String| reply(400, &rpc_error(&rid, -32020, &format!("Header mismatch: {what}")));
        let Some(hv) = h("mcp-protocol-version") else { return mismatch("MCP-Protocol-Version header missing".into()) };
        if body_version.is_some_and(|b| b != hv) {
            return mismatch(format!("MCP-Protocol-Version header value '{hv}' does not match body value '{}'", body_version.unwrap_or("")));
        }
        if hv != PROTOCOL {
            return reply(
                400,
                &json!({"jsonrpc": "2.0", "id": rid, "error": {"code": -32022, "message": "Unsupported protocol version", "data": {"supported": [PROTOCOL], "requested": hv}}}),
            );
        }
        match h("mcp-method") {
            None => return mismatch("Mcp-Method header missing".into()),
            Some(m) if m != method => return mismatch(format!("Mcp-Method header value '{m}' does not match body value '{method}'")),
            _ => {}
        }
        let named = match method {
            "tools/call" | "prompts/get" => params.get("name").and_then(|v| v.as_str()),
            "resources/read" => params.get("uri").and_then(|v| v.as_str()),
            _ => None,
        };
        if let Some(n) = named {
            match h("mcp-name").map(decode_header) {
                None => return mismatch("Mcp-Name header missing".into()),
                Some(None) => return mismatch("Mcp-Name header is not valid Base64".into()),
                Some(Some(v)) if v != n => return mismatch(format!("Mcp-Name header value '{v}' does not match body value '{n}'")),
                _ => {}
            }
        }
        if method == "subscriptions/listen" {
            return reply(
                404,
                &rpc_error(&rid, -32601, "Method not found: subscriptions/listen is not served over HTTP; watches stream at /v1/watches/{id}/events"),
            );
        }
    }
    let srv = match app.session(caller) {
        Ok(s) => match DataTools::new(app, caller) {
            Some(d) => s.with_host_tools(Arc::new(d)),
            None => s,
        },
        Err(e) => return reply(403, &rpc_error(&rid, -32603, &format!("forbidden: {e}"))),
    };
    let out = srv.handle(&msg);
    let Some(id) = id else {
        return Response::builder().status(202).body(crate::full(String::new())).unwrap();
    };
    match out.into_iter().find(|m| m.get("id") == Some(&id) && (m.get("result").is_some() || m.get("error").is_some())) {
        Some(m) => {
            let status = match m.pointer("/error/code").and_then(|c| c.as_i64()) {
                Some(-32601) => 404,
                Some(-32022) | Some(-32600) | Some(-32602) => 400,
                _ => 200,
            };
            reply(status, &m)
        }
        None => reply(500, &rpc_error(&id, -32603, "no response")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_values() {
        // The specification's own encoding examples (Value Encoding table).
        assert_eq!(decode_header("=?base64?SGVsbG8sIOS4lueVjA==?=").as_deref(), Some("Hello, 世界"));
        assert_eq!(decode_header("=?base64?IHBhZGRlZCA=?=").as_deref(), Some(" padded "));
        assert_eq!(decode_header("=?base64?PT9iYXNlNjQ/bGl0ZXJhbD89?=").as_deref(), Some("=?base64?literal?="));
        assert_eq!(decode_header("us-west1").as_deref(), Some("us-west1"));
        let mut headers = hyper::HeaderMap::new();
        assert!(origin_ok(&headers, None));
        let trusted = origin_from_public_url("https://DB.Example:443/proxy");
        assert_eq!(trusted.as_deref(), Some("https://db.example"));
        let origin = hyper::header::HeaderValue::from_static("https://db.example");
        headers.insert(hyper::header::ORIGIN, origin.clone());
        assert!(!origin_ok(&headers, None));
        assert!(origin_ok(&headers, trusted.as_deref()));
        assert!(!origin_ok(&headers, Some("http://db.example")));
        headers.append(hyper::header::ORIGIN, origin);
        assert!(!origin_ok(&headers, trusted.as_deref()));
    }
}
