// SPDX-License-Identifier: Apache-2.0
//! An adapter that serves clients of the revisions 2025-06-18 and 2025-11-25 over
//! [`Server::handle`], which speaks revision 2026-07-28.
//!
//! Sources (`modelcontextprotocol.io/specification/<revision>/`):
//! * `basic/lifecycle`, "Initialization" and "Version Negotiation": the client sends
//!   `initialize` with a protocol version it supports; "If the server supports the requested
//!   protocol version, it MUST respond with the same version. Otherwise, the server MUST respond
//!   with another protocol version it supports. This SHOULD be the latest version supported by
//!   the server." The result carries `protocolVersion`, `capabilities`, `serverInfo` and
//!   `instructions`; the client then sends `notifications/initialized` (both revisions).
//! * `basic/transports`, "Session Management": a server "MAY assign a session ID"
//!   (`Mcp-Session-Id`, written `MCP-Session-Id` in 2025-11-25; header names are case
//!   insensitive). This server assigns none: every request is a session of the authenticated
//!   caller over the shared core, so there is nothing to terminate, and a client that was given no
//!   session id sends none.
//! * `basic/transports`, "Protocol Version Header": `MCP-Protocol-Version` on every request after
//!   initialization.
//!
//! What differs from 2026-07-28 and how the adapter closes it: those requests carry no
//! `_meta["io.modelcontextprotocol/protocolVersion"]` (the adapter adds it before the call);
//! results carry no `resultType`, `ttlMs` or `cacheScope` (removed from the result); there is no
//! `server/discover` (answered "Method not found" here) and no `subscriptions/listen`;
//! `input_required` results (multi round-trip requests, a 2026-07-28 feature) do not exist, so a
//! tool that needs one answers a tool error that says which revision serves it, except
//! `memory_erase_subject`: its first call answers a result with `structuredContent`
//! `{status: "confirmation_required", request_state, confirm_with}` (nothing erased, no elicitation,
//! which these revisions' clients may lack), and the same call with the arguments `request_state`
//! and `confirm: true` erases once another admin principal confirmed at `confirm_with`. Nothing is
//! returned that the revision's client could not read: each field kept is part of both revisions.

use super::*;

/// The tool whose confirmation the adapter carries as tool arguments (`request_state`, `confirm`).
const CONFIRMED_TOOL: &str = "memory_erase_subject";

/// The revisions served through the adapter, oldest first.
pub const LEGACY_PROTOCOLS: [&str; 2] = ["2025-06-18", "2025-11-25"];

/// Whether `v` is a revision served through the adapter.
pub fn is_legacy(v: &str) -> bool {
    LEGACY_PROTOCOLS.contains(&v)
}

/// The version an `initialize` for `requested` is answered with: the same one when it is
/// served, else the latest the adapter serves (lifecycle, "Version Negotiation"). A client that
/// asks for an older or unknown version (or for 2026-07-28, which has no `initialize`) and does
/// not support the answer disconnects, as the specification says.
pub fn negotiate(requested: &str) -> &'static str {
    LEGACY_PROTOCOLS.iter().find(|v| **v == requested).copied().unwrap_or(LEGACY_PROTOCOLS[LEGACY_PROTOCOLS.len() - 1])
}

impl Server {
    /// [`Server::handle_legacy`] returning pre-encoded JSON-RPC bytes, serializing host tool
    /// payloads once.
    pub fn handle_legacy_bytes(&self, msg: &Value, version: &str) -> Vec<EncodedMessage> {
        if let Some(params) = msg.get("params")
            && params.is_object()
            && params.get("_meta").is_none_or(|m| m.is_object())
            && s(params, "name") != Some(CONFIRMED_TOOL)
            && let Some(m) = self.try_handle_host_call_bytes(msg, true)
        {
            return vec![m];
        }
        self.handle_legacy(msg, version).iter().map(encode_message).collect()
    }

    /// Handle one message of a client that negotiated (or sends the header of) the earlier
    /// revision `version`: the messages to send, as [`Server::handle`].
    pub fn handle_legacy(&self, msg: &Value, version: &str) -> Vec<Value> {
        let id = msg.get("id").cloned();
        let method = s(msg, "method").unwrap_or("");
        let Some(id) = id else { return self.handle(msg) };
        if msg.get("jsonrpc") != Some(&json!("2.0")) || method.is_empty() {
            return vec![rpc_error(&id, -32600, "Invalid Request", None)];
        }
        let mut inner = msg.clone();
        let params = inner.as_object_mut().unwrap().entry("params").or_insert_with(|| json!({}));
        if !params.is_object() {
            return vec![rpc_error(&id, -32602, "Invalid params: an object is expected", None)];
        }
        let requested = s(params, "protocolVersion").unwrap_or("").to_string();
        let meta = params.as_object_mut().unwrap().entry("_meta").or_insert_with(|| json!({}));
        if !meta.is_object() {
            return vec![rpc_error(&id, -32602, "Invalid params: _meta must be an object", None)];
        }
        meta[META_VERSION] = json!(PROTOCOL);
        match method {
            "ping" => return vec![ok(&id, json!({}))],
            "initialize" => {
                let negotiated = negotiate(&requested);
                let mut d = self.handle(&json!({"jsonrpc": "2.0", "id": id, "method": "server/discover", "params": {"_meta": {META_VERSION: PROTOCOL}}}));
                let Some(d) = d.pop().and_then(|m| m.get("result").cloned()) else { return vec![rpc_error(&id, -32603, "initialize failed", None)] };
                let info = d["_meta"]["io.modelcontextprotocol/serverInfo"].clone();
                let caps = d["capabilities"].clone();
                return vec![ok(
                    &id,
                    json!({"protocolVersion": negotiated, "capabilities": caps, "serverInfo": info,
                       "instructions": d["instructions"], "_meta": {"io.oliviadb/models": d["_meta"]["io.oliviadb/models"]}}),
                )];
            }
            "server/discover" | "subscriptions/listen" => {
                return vec![rpc_error(&id, -32601, &format!("Method not found: {method} is not part of revision {version}"), None)];
            }
            _ => {}
        }
        // The erasure's confirmation without a round trip: the first call answers
        // `confirmation_required` with a `request_state`, and the same call repeated with that
        // `request_state` and `confirm: true` erases once another admin confirmed it.
        if method == "tools/call" && s(&inner["params"], "name") == Some(CONFIRMED_TOOL) {
            let args = inner["params"].get_mut("arguments").and_then(|a| a.as_object_mut());
            if let Some(args) = args {
                let state = args.remove("request_state");
                let confirm = args.remove("confirm");
                if let Some(state) = state {
                    if confirm != Some(json!(true)) {
                        let mut r = json!({"content": [{"type": "text", "text": "confirm: true is needed with request_state: it says you are repeating the request once the confirmation was completed"}], "isError": true});
                        crate::problem_form(&mut r, false);
                        return vec![ok(&id, r)];
                    }
                    inner["params"]["requestState"] = state;
                    // These revisions have no elicitation: `confirm: true` is the acceptance.
                    inner["params"]["inputResponses"] = json!({"confirm": {"action": "accept"}});
                }
            }
        }
        let mut out = self.handle(&inner);
        for m in out.iter_mut() {
            let Some(r) = m.get_mut("result").and_then(|r| r.as_object_mut()) else { continue };
            if r.get("resultType").and_then(|t| t.as_str()) == Some("input_required") && s(&inner["params"], "name") == Some(CONFIRMED_TOOL) {
                let url = r["inputRequests"]["confirm"]["params"]["url"].clone();
                let state = r["requestState"].clone();
                let message = format!(
                    "Nothing is erased yet. Another operator with the admin scope confirms the erasure at confirm_with; then call {CONFIRMED_TOOL} again with the same arguments, request_state and confirm: true."
                );
                m["result"] = json!({"content": [{"type": "text", "text": message}], "isError": false,
                    "structuredContent": {"status": "confirmation_required", "request_state": state, "confirm_with": url, "message": message}});
                continue;
            }
            if r.get("resultType").and_then(|t| t.as_str()) == Some("input_required") {
                let name = s(&inner["params"], "name").unwrap_or("this tool");
                m["result"] = json!({"content": [{"type": "text", "text": format!(
                    "{name} needs a confirmation round trip (resultType input_required), which only revision {PROTOCOL} has; connect with a client of that revision to use it")}],
                    "isError": true});
                crate::problem_form(&mut m["result"], false);
                continue;
            }
            for k in ["resultType", "ttlMs", "cacheScope"] {
                r.remove(k);
            }
        }
        out
    }
}
