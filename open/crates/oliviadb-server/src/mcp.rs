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

use crate::{App, Body, auth::Caller, json_response};
use hyper::Response;
use serde_json::{Value, json};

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

/// Whether an `Origin` header names this server (scheme and the `Host` it was reached by).
pub fn origin_ok(origin: Option<&str>, host: Option<&str>) -> bool {
    let Some(o) = origin else { return true };
    let Some(h) = host else { return false };
    o == format!("https://{h}") || o == format!("http://{h}")
}

/// Serve one POST to the MCP endpoint (blocking: the tools run here).
pub fn post(app: &App, caller: &Caller, headers: &hyper::HeaderMap, body: &[u8]) -> Response<Body> {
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
        Ok(s) => s,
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
        assert!(origin_ok(None, Some("h:1")));
        assert!(origin_ok(Some("https://h:1"), Some("h:1")));
        assert!(!origin_ok(Some("https://evil.example"), Some("h:1")));
    }
}
