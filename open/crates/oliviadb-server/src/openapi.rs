// SPDX-License-Identifier: Apache-2.0
//! The OpenAPI 3.1 document of the network API, generated from the MCP tool catalogue
//! (request bodies are the tools' input schemas) so the two transports cannot drift.
//! `spec/oliviadb-api.openapi.json` is this output; a test checks it is current
//! (`OLIVIADB_WRITE_OPENAPI=1 cargo test -p oliviadb-server --test openapi` rewrites it).

use oliviadb_mcp::{Profile, Server};
use serde_json::{Value, json};

/// (path, tool) of the routes that call one tool with the body as its arguments.
pub const TOOL_ROUTES: &[(&str, &str)] = &[
    ("/v1/memory/remember", "memory_remember"),
    ("/v1/memory/recall", "memory_recall"),
    ("/v1/memory/search", "memory_search"),
    ("/v1/memory/read", "memory_read"),
    ("/v1/memory/query", "memory_query"),
    ("/v1/memory/expand", "memory_expand"),
    ("/v1/memory/feedback", "memory_feedback"),
    ("/v1/memory/facts", "memory_assert"),
    ("/v1/memory/facts/retract", "memory_retract"),
    ("/v1/memory/attributes", "memory_attribute"),
    ("/v1/memory/episodes/retract", "memory_episode_retract"),
    ("/v1/memory/facts/list", "memory_list_facts"),
    ("/v1/memory/episodes/list", "memory_list_episodes"),
    ("/v1/memory/export", "memory_export"),
    ("/v1/memory/consolidate", "memory_consolidate"),
    ("/v1/admin/subjects/export", "memory_export_subject"),
    ("/v1/admin/subjects/erase", "memory_erase_subject"),
    ("/v1/admin/memory/index/purge", "memory_index_purge"),
    ("/v1/data/recall", "data_recall"),
    ("/v1/state/put", "state_put"),
    ("/v1/state/update", "state_update"),
    ("/v1/state/append", "state_append"),
    ("/v1/state/delete", "state_delete"),
    ("/v1/state/get", "state_get"),
    ("/v1/state/list", "state_list"),
    ("/v1/state/namespaces", "state_namespaces"),
    ("/v1/state/search", "state_search"),
];

fn scope(p: Profile) -> &'static str {
    match p {
        Profile::Read => "oliviadb.read",
        Profile::Memory => "oliviadb.memory",
        Profile::Admin => "oliviadb.admin",
    }
}

fn errors() -> Value {
    let p = json!({"description": "problem", "content": {"application/problem+json": {"schema": {"$ref": "#/components/schemas/Problem"}}}});
    json!({"400": p, "401": p, "403": p, "404": p, "409": p, "412": p, "413": p, "422": p, "429": p, "503": p, "504": p})
}

pub fn document() -> Value {
    let cat = Server::tool_catalogue();
    let mut paths = serde_json::Map::new();
    let mut schemas = serde_json::Map::new();
    schemas.insert(
        "Problem".into(),
        json!({"type": "object", "description": "RFC 9457 problem details", "properties": {"type": {"type": "string"}, "title": {"type": "string"}, "status": {"type": "integer"}, "detail": {"type": "string"}, "retryable": {"type": "boolean", "description": "the request was not done: the same request may succeed later (Retry-After)"}, "version": {"description": "outcome-unknown (504): the version the write is in on the node that answered (read it before sending the write again)"}, "index": {"type": "string", "description": "409 conflict on a unique index: its name"}, "existing": {"type": "string", "description": "409 conflict on a unique index: the path of the node that has the key"}, "grant": {"type": "string", "description": "403 over a grant's limit: the grant (verb and path)"}, "limit": {"type": "integer", "description": "403 over a grant's limit: the most nodes the grant gives per call"}, "field": {"type": "string", "description": "422 on a reference (the field that refers), 412 on a check (the field that differs)"}, "target": {"type": "string", "description": "422 on a reference: the path of the node the field names, which does not exist"}, "path": {"type": "string", "description": "412 on a check: the node"}, "op": {"type": "string", "description": "412 on a check: the comparison that failed (eq, ne, gt, ge, lt, le)"}, "expected": {"description": "412 on a check: the value the field was compared with"}}, "required": ["type", "status", "retryable"], "additionalProperties": true}),
    );
    for (path, tool) in TOOL_ROUTES {
        let (prof, t) = cat.iter().find(|(_, t)| t["name"] == *tool).expect("tool in the catalogue");
        let mut input = t["inputSchema"].clone();
        if *tool == "memory_erase_subject"
            && let Some(o) = input["properties"].as_object_mut()
        {
            o.insert("request_state".into(), json!({"type": "string", "description": "sealed state of the first call, after the confirmation"}));
        }
        let name = format!("{tool}_request");
        schemas.insert(name.clone(), input);
        let mut ok = json!({"description": "the tool's result", "content": {"application/json": {"schema": t.get("outputSchema").cloned().unwrap_or(json!({"type": "object"}))}}});
        if *tool == "memory_erase_subject" {
            ok = json!({"description": "erased (report)", "content": {"application/json": {"schema": {"type": "object"}}}});
        }
        let mut responses = errors();
        responses["200"] = ok;
        if *tool == "memory_erase_subject" {
            responses["202"] = json!({"description": "confirmation required: another principal with the admin profile confirms it at input_required.confirm.params.url (POST /v1/admin/confirmations/{nonce}), then the request is repeated with request_state", "content": {"application/json": {"schema": {"type": "object", "properties": {"input_required": {"type": "object"}, "request_state": {"type": "string"}}}}}});
        }
        let mut op = json!({
            "operationId": tool,
            "summary": t["title"],
            "description": t["description"],
            "security": [{"oauth2": [scope(*prof)]}, {"apiKey": []}],
            "requestBody": {"required": true, "content": {"application/json": {"schema": {"$ref": format!("#/components/schemas/{name}")}}}},
            "responses": responses,
        });
        if *tool == "memory_remember" {
            op["parameters"] = json!([{"name": "Idempotency-Key", "in": "header", "required": false, "schema": {"type": "string"}, "description": "the step id when the body has none"}]);
        }
        paths.insert(path.to_string(), json!({"post": op}));
    }
    let read = json!([{"oauth2": ["oliviadb.read"]}, {"apiKey": []}]);
    let problem = json!({"description": "problem", "content": {"application/problem+json": {"schema": {"$ref": "#/components/schemas/Problem"}}}});
    let with = |desc: &str| {
        let mut p = problem.clone();
        p["description"] = json!(desc);
        p
    };
    // Limits of spec server-limits.md: watches (section 1) and event streams (section 2).
    let too_many_watches = with("too-many-requests: the principal or the server holds as many watches as allowed (server-limits.md 1); unused watches expire");
    let too_many_streams = with("too-many-requests: the principal or the server has as many event streams open as allowed (server-limits.md 2)");
    paths.insert("/v1/path".into(), json!({"get": {"operationId": "memory_browse", "summary": "Read a path of the path language (memory: ENTITY=..., PRINCIPAL=.../THREAD=...; operational data: <collection>/<type>=<key>/..., ?as_of=, ?page=)", "security": read,
        "parameters": [{"name": "p", "in": "query", "required": true, "schema": {"type": "string"}}], "responses": {"200": {"description": "the node", "content": {"application/json": {"schema": {"type": "object"}}}}}}}));
    let admin = json!([{"oauth2": ["oliviadb.admin"]}, {"apiKey": []}]);
    let pending = json!({"type": "object", "properties": {"tenant": {"type": "string"}, "requested_by": {"type": "string"}, "action": {"type": "string"}, "entity": {"type": "string"}, "purge": {"type": "boolean"}, "expires_ms": {"type": "integer"}, "confirmed": {"type": "boolean"}, "confirmed_by": {"type": "string"}}});
    let nonce = json!([{"name": "nonce", "in": "path", "required": true, "schema": {"type": "string"}}]);
    paths.insert("/v1/admin/confirmations/{nonce}".into(), json!({
        "get": {"operationId": "confirmation_read", "summary": "A request waiting for its confirmation (subject erasure): what it does, who asked, until when it can be confirmed", "security": admin, "parameters": nonce,
            "responses": {"200": {"description": "the pending request", "content": {"application/json": {"schema": pending}}}, "403": with("forbidden: not the admin profile"), "404": with("not-found: no such request of the caller's tenant, or it expired or was used")}},
        "post": {"operationId": "confirmation_confirm", "summary": "Confirm a request (the step-up outside the channel that made it): by a principal with the admin profile other than the one that asked; the request is then repeated with its request_state", "security": admin, "parameters": nonce,
            "responses": {"200": {"description": "confirmed", "content": {"application/json": {"schema": pending}}}, "403": with("forbidden: not the admin profile, or the principal that made the request"), "404": with("not-found: no such request of the caller's tenant, or it expired or was used")}}}));
    paths.insert("/v1/data/catalog".into(), json!({"get": {"operationId": "data_catalog", "summary": "Operational data: collections, types, fields", "security": read, "responses": {"200": {"description": "the catalog", "content": {"application/json": {"schema": {"type": "object"}}}}}}}));
    paths.insert("/v1/watches".into(), json!({"post": {"operationId": "memory_watch", "summary": "Watch memory entities or operational data paths", "security": [{"oauth2": ["oliviadb.memory"]}, {"oauth2": ["oliviadb.read"]}, {"apiKey": []}],
        "requestBody": {"required": true, "content": {"application/json": {"schema": {"type": "object", "properties": {"entities": {"type": "array", "items": {"type": "string"}}, "paths": {"type": "array", "items": {"type": "string"}}}}}}},
        "responses": {"201": {"description": "created", "content": {"application/json": {"schema": {"type": "object", "properties": {"id": {"type": "string"}, "uri": {"type": "string"}}, "required": ["id", "uri"]}}}},
            "422": with("invalid-request: no entities or paths, or more than a watch may name (server-limits.md 1)"), "429": too_many_watches}}}));
    paths.insert("/v1/watches/{id}".into(), json!({"get": {"operationId": "watch_read", "summary": "Changes a watch saw (events and cursor)", "security": read, "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}],
        "responses": {"200": {"description": "the watch", "content": {"application/json": {"schema": {"type": "object", "properties": {
            "entities": {"type": "array", "items": {"type": "string"}}, "paths": {"type": "array", "items": {"type": "string"}},
            "cursor": {"type": "integer"},
            "first": {"type": "integer", "description": "the position of events[0] among every event the watch saw; older events were dropped (a watch keeps its latest ones, server-limits.md 1)"},
            "events": {"type": "array", "description": "the events kept, oldest first"}}, "required": ["cursor", "first", "events"]}}}},
            "404": with("not-found: no such watch, or it expired unread (server-limits.md 1)")}}}));
    paths.insert("/v1/watches/{id}/events".into(), json!({"get": {"operationId": "watch_events", "summary": "Server-sent events: one `change` event per change (id = position; resume with Last-Event-ID; events the watch dropped show as a gap in the ids)", "security": read,
        "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}, {"name": "Last-Event-ID", "in": "header", "required": false, "schema": {"type": "string"}}],
        "responses": {"200": {"description": "event stream", "content": {"text/event-stream": {"schema": {"type": "string"}}}}, "429": too_many_streams.clone()}}}));
    let record = json!({"type": "object", "required": ["key", "position", "collection", "path", "type", "op", "version", "source_time"], "properties": {
        "key": {"type": "string", "description": "idempotency key: the same for the same change on every copy of the source"},
        "position": {"type": "string", "description": "resume after this record from here (from=, Last-Event-ID)"},
        "collection": {"type": "string"}, "path": {"type": "string"}, "type": {"type": "string"},
        "op": {"type": "string", "enum": ["insert", "replace", "delete"]}, "version": {"type": "integer"}, "source_time": {"type": "integer"},
        "before": {"type": "object", "description": "the fields before the change, decoded by the writer's layout (layer 1: text values; native aggregates: values as the data plane shows them)"},
        "after": {"type": "object", "description": "the fields after the change, decoded by the writer's layout"},
        "layout": {"type": "string", "description": "the layout registry id the version was decoded with"},
        "node_key": {"type": "object", "description": "native aggregates: the node's key parts"},
        "occurrence_unknown": {"type": "boolean"}}});
    let mem_record = json!({"type": "object", "required": ["key", "position", "kind", "op", "id"], "properties": {
        "key": {"type": "string"}, "position": {"type": "string", "description": "mem_<version>"}, "kind": {"type": "string", "enum": ["claim", "episode"]},
        "op": {"type": "string", "enum": ["insert", "replace", "delete"]}, "id": {"type": ["integer", "string"]}, "version": {"type": ["integer", "string"]},
        "attr": {"type": "string"}, "text": {"type": "string"}, "status": {"type": "string"}, "valid_from": {}, "valid_to": {}}});
    paths.insert("/v1/changes".into(), json!({"get": {"operationId": "changes", "summary": "Change stream (CDC) under the paths, as the caller sees it: operational data (layer 1, paths of the path language), native aggregates (paths of /v1/aggregates, `*` for any key; positions agg_<version>[_<ordinal>]), or agent memory (path=MEMORY alone: claims and episodes; positions mem_<version>). A JSON batch, or server-sent `change` events with Accept: text/event-stream (id = position; resume with Last-Event-ID). At least once: records carry an idempotency key", "security": read,
        "parameters": [{"name": "path", "in": "query", "required": true, "schema": {"type": "array", "items": {"type": "string"}}, "style": "form", "explode": true},
            {"name": "from", "in": "query", "required": false, "schema": {"type": "string", "description": "start, now (default) or a record's position"}},
            {"name": "limit", "in": "query", "required": false, "schema": {"type": "integer", "minimum": 1, "maximum": 1000}},
            {"name": "Last-Event-ID", "in": "header", "required": false, "schema": {"type": "string"}}],
        "responses": {"200": {"description": "records and the position reached, or an event stream", "content": {
            "application/json": {"schema": {"type": "object", "required": ["changes", "position"], "properties": {"changes": {"type": "array", "items": {"oneOf": [record, mem_record]}}, "position": {"type": "string"}}}},
            "text/event-stream": {"schema": {"type": "string"}}}}, "429": too_many_streams}}}));
    native(&mut paths, &mut schemas);
    for (p, d) in [("/healthz", "alive"), ("/readyz", "ready")] {
        paths.insert(
            p.into(),
            json!({"get": {"operationId": p.trim_start_matches('/'), "summary": d, "security": [], "responses": {"200": {"description": d}}}}),
        );
    }
    json!({
        "openapi": "3.1.0",
        "info": {"title": "OliviaDB network API", "version": "1", "description": "Agent memory and layer-1 reads of OliviaDB over HTTPS. Request bodies are the arguments of the MCP tools of the same name; results are their structured results.", "license": {"name": "Apache-2.0", "identifier": "Apache-2.0"}},
        "paths": paths,
        "components": {
            "schemas": schemas,
            "securitySchemes": {
                "oauth2": {"type": "oauth2", "description": "OAuth 2.1 access token for this server (aud = its resource indicator, RFC 8707); token exchange (RFC 8693): act.sub = the agent, sub = the user", "flows": {"clientCredentials": {"tokenUrl": "https://issuer.invalid/token", "scopes": {"oliviadb.read": "read memory and data", "oliviadb.memory": "write memory", "oliviadb.admin": "export, erase, consolidate"}}}},
                "apiKey": {"type": "http", "scheme": "bearer", "description": "a static API key (Authorization: Bearer <key> or Token <key>), development and Mem0 clients"}
            }
        }
    })
}

/// The routes of the native data plane (`crate::native`): aggregates declared in the
/// schema language, under access profiles.
fn native(paths: &mut serde_json::Map<String, Value>, schemas: &mut serde_json::Map<String, Value>) {
    let read = json!([{"oauth2": ["oliviadb.read"]}, {"apiKey": []}]);
    let write = json!([{"oauth2": ["oliviadb.memory"]}, {"apiKey": []}]);
    schemas.insert("NativeNode".into(), json!({"type": "object", "description": "a node as the caller's profile shows it: fields decoded by the layout its writer recorded (strings for decimals, dates, timestamps, bytes in hexadecimal, enum members by name; integers above 2^53 - 1 as strings), granted fields only, masked as the profile says",
        "required": ["path", "type", "key", "fields", "layout"], "properties": {
        "path": {"type": "string", "description": "Agg/key/Type/key..., key parts separated by commas, each percent-encoded"},
        "type": {"type": "string"}, "key": {"type": "object"}, "fields": {"type": "object"},
        "layout": {"type": "string", "description": "the writer's layout id (sha256:...)"},
        "version": {"type": ["integer", "string"], "description": "the version read"},
        "children": {"type": "object", "description": "?tree=true: the child nodes by type", "additionalProperties": {"type": "array", "items": {"$ref": "#/components/schemas/NativeNode"}}}}}));
    schemas.insert("NativeWrite".into(), json!({"type": "object", "properties": {"fields": {"type": "object", "description": "insert: the fields of the type (and of the variant case the discriminator selects; a ref is the target's levels below where it starts, separated by /); update: the fields to change"}, "add": {"type": "object", "description": "update: numbers added to the current values of these integer, decimal or float64 fields in the same transaction (a relative update); an update gives fields, add or both, each field in one of them"}, "position": {"description": "inserting a twin (a path without ~ordinal, or ending with an unkeyed type): first, last (the default), {before: level} or {after: level}", "oneOf": [{"type": "string", "enum": ["first", "last"]}, {"type": "object", "properties": {"before": {"type": "string"}, "after": {"type": "string"}}}]}}}));
    let written =
        json!({"type": "object", "properties": {"path": {"type": "string"}, "version": {"type": ["integer", "string"]}, "deleted": {"type": "integer"}}});
    let ok = |d: &str, s: Value| json!({"description": d, "content": {"application/json": {"schema": s}}});
    let mut e = errors();
    e["501"] = json!({"description": "the aggregate is not served natively (the detail says why)", "content": {"application/problem+json": {"schema": {"$ref": "#/components/schemas/Problem"}}}});
    let param = json!([{"name": "path", "in": "path", "required": true, "schema": {"type": "string"}, "description": "Agg[/key[/Type/key...]][/Type]: ends with a key (one node) or with the aggregate or a type (a listing)"}]);
    let mut get_r = e.clone();
    get_r["200"] = ok(
        "a node, or a listing",
        json!({"oneOf": [{"$ref": "#/components/schemas/NativeNode"}, {"type": "object", "required": ["nodes"], "properties": {"nodes": {"type": "array", "items": {"$ref": "#/components/schemas/NativeNode"}}, "next": {"type": ["string", "null"], "description": "the key to pass as after= for the next page"}, "version": {"type": ["integer", "string"]}}}]}),
    );
    let mut ins = e.clone();
    ins["201"] = ok("inserted", written.clone());
    let mut upd = e.clone();
    upd["200"] = ok("written", written.clone());
    let body = json!({"required": true, "content": {"application/json": {"schema": {"$ref": "#/components/schemas/NativeWrite"}}}});
    let mut gp = param.as_array().unwrap().clone();
    for (n, d) in [
        ("as_of", "read as of a version (the profile must allow it)"),
        ("limit", "listing: at most this many nodes (1 to 1000, default 100; within the grant's limit)"),
        ("after", "listing: after this key"),
        ("prefix", "listing: the first key parts equal to these"),
        ("to", "listing: through these first key parts (the listing ends before the first node whose first key parts sort after them)"),
        ("tree", "true: the node with its subtree as the profile grants it"),
        ("each", "with tree=true: at most this many children (1 to 1000) in each listing of the subtree, the first in key order"),
    ] {
        gp.push(json!({"name": n, "in": "query", "required": false, "schema": {"type": "string"}, "description": d}));
    }
    paths.insert("/v1/aggregates/{path}".into(), json!({
        "get": {"operationId": "aggregate_read", "summary": "Native aggregates: read a node or list the nodes of a type, as the caller's access profile grants", "security": read, "parameters": gp, "responses": get_r},
        "post": {"operationId": "aggregate_insert", "summary": "Native aggregates: insert the node the path names (its parent must exist; 409 when it exists)", "security": write, "parameters": param, "requestBody": body, "responses": ins},
        "patch": {"operationId": "aggregate_update", "summary": "Native aggregates: change fields of the node (the fields the grant allows)", "security": write, "parameters": param, "requestBody": body, "responses": upd},
        "delete": {"operationId": "aggregate_delete", "summary": "Native aggregates: delete the node and its subtree", "security": write, "parameters": param, "responses": upd},
    }));
    let mut tx = e.clone();
    tx["200"] = ok(
        "committed",
        json!({"type": "object", "properties": {"results": {"type": "array", "items": written}, "version": {"type": ["integer", "string"]}, "attempts": {"type": "integer"}}}),
    );
    paths.insert("/v1/txn".into(), json!({"post": {"operationId": "aggregate_txn", "summary": "Native aggregates: several writes as one serializable transaction (all or none) over any records the caller's profile may write: one aggregate record under txn scope aggregate (403 for a second), several under txn scope cross within its bound (413 txn-too-large over it, or over the server's byte limit). put inserts or updates; delete with if_exists ignores a missing node; unchanged (with since) is a precondition: 412 when the node changed since that version; update with add adds numbers to the current values (integer, decimal and float64 fields) in the transaction and answers the new values (values), which as names for a later operation's path ($name as a key); check is a precondition on field values (where: a value, or one comparison eq, ne, gt, ge, lt, le per field): 412 when one does not hold", "security": write,
        "requestBody": {"required": true, "content": {"application/json": {"schema": {"type": "object", "required": ["ops"], "properties": {"ops": {"type": "array", "items": {"type": "object", "required": ["op", "path"], "properties": {"op": {"type": "string", "enum": ["insert", "update", "put", "delete", "unchanged", "check"]}, "path": {"type": "string"}, "fields": {"type": "object"}, "position": {}, "since": {"type": ["integer", "string"]}, "if_exists": {"type": "boolean"}, "add": {"type": "object"}, "as": {"type": ["string", "object"]}, "where": {"type": "object"}}}}}}}}},
        "responses": tx}}));
    // Proposals (`spec/schema.md` 6.3).
    let pid = json!([{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}, "description": "the proposal's id"}]);
    let proposal = json!({"type": "object", "properties": {"id": {"type": "string"}, "status": {"enum": ["pending", "approved", "rejected", "stale", "expired", "withdrawn", "erased"]},
        "profile": {"type": "string"}, "author": {"type": "string"}, "reason": {"type": "string"}, "created_ms": {"type": "integer"}, "expires_ms": {"type": "integer"},
        "base_version": {"type": ["integer", "string"]}, "operations": {"type": "integer"}, "records": {"type": "array", "items": {"type": "array"}}}});
    let mut pr = e.clone();
    pr["201"] = ok("the proposal, pending: the change is not made", proposal.clone());
    let mut pl = e.clone();
    pl["200"] = ok(
        "the proposals, oldest first",
        json!({"type": "object", "properties": {"proposals": {"type": "array", "items": proposal.clone()}, "next": {"type": ["string", "null"]}}}),
    );
    let mut pg = e.clone();
    pg["200"] = ok("the proposal with its operations as differences, as the caller's profile shows them, and whether it applies now", proposal.clone());
    let mut pd = e.clone();
    pd["200"] = ok("the decision's outcome", json!({"type": "object"}));
    let decision = |name: &str, summary: &str, required: bool| {
        json!({"post": {"operationId": name, "summary": summary, "security": write, "parameters": pid,
            "requestBody": {"required": required, "content": {"application/json": {"schema": {"type": "object", "properties": {"reason": {"type": "string"}}}}}}, "responses": pd}})
    };
    paths.insert("/v1/proposals".into(), json!({
        "post": {"operationId": "proposal_submit", "summary": "Proposals: submit a change set (insert, update, delete across records within the profile's scope) under the profile's propose grants; stored with the version read, applied only on approval", "security": write,
            "requestBody": {"required": true, "content": {"application/json": {"schema": {"type": "object", "required": ["reason", "ops"], "properties": {"reason": {"type": "string"}, "expires_in": {"type": ["integer", "string"]},
                "ops": {"type": "array", "items": {"type": "object", "required": ["op", "path"], "properties": {"op": {"enum": ["insert", "update", "delete"]}, "path": {"type": "string"}, "fields": {"type": "object"}, "add": {"type": "object"}, "position": {}}}}}}}}},
            "responses": pr},
        "get": {"operationId": "proposal_list", "summary": "Proposals: those of the caller and of the profiles it approves; status, limit, after", "security": read, "responses": pl},
    }));
    paths.insert("/v1/proposals/{id}".into(), json!({"get": {"operationId": "proposal_get", "summary": "Proposals: one proposal with its operations as differences against the records now, under the caller's profile (masked, hidden), and whether it applies now", "security": read, "parameters": pid, "responses": pg}}));
    paths.insert("/v1/proposals/{id}/approve".into(), decision("proposal_approve", "Proposals: apply a pending proposal as one transaction, against the versions it read (a changed record makes it stale: 409 proposal-stale, nothing written); for a profile that approves proposals of the author's profile", false));
    paths.insert("/v1/proposals/{id}/reject".into(), decision("proposal_reject", "Proposals: reject a pending proposal, with the reason (required)", true));
    paths.insert("/v1/proposals/{id}/withdraw".into(), decision("proposal_withdraw", "Proposals: the author takes a pending proposal back", false));
    let mut lk = errors();
    lk["200"] = ok(
        "the records the index leads to",
        json!({"type": "object", "required": ["index", "results"], "properties": {
        "index": {"type": "string"}, "results": {"type": "array", "items": {"type": "object", "properties": {"path": {"type": "string"}, "record": {"type": "string"}, "root": {"$ref": "#/components/schemas/NativeNode"}}}},
        "version": {"type": ["integer", "string"]}, "async": {"type": "boolean"}, "applied_through": {"type": ["integer", "string"], "description": "asynchronous index: the version applied through"}, "pending": {"type": "boolean", "description": "asynchronous index: newer changes not applied yet"}}}),
    );
    paths.insert("/v1/lookup/{index}".into(), json!({"get": {"operationId": "aggregate_lookup", "summary": "Native aggregates: enter through a declared index (lookup <index> -> <aggregate>): the nodes whose index parts start with key=, each with its record's root as the profile's get shows it", "security": read,
        "parameters": [{"name": "index", "in": "path", "required": true, "schema": {"type": "string"}}, {"name": "key", "in": "query", "required": false, "schema": {"type": "string"}, "description": "the first index parts, separated by commas, each percent-encoded"}, {"name": "limit", "in": "query", "required": false, "schema": {"type": "integer"}}],
        "responses": lk}}));
    let mut ly = errors();
    ly["200"] = ok(
        "the layout's fields",
        json!({"type": "object", "required": ["id", "node_type", "fields"], "properties": {
        "id": {"type": "string"}, "node_type": {"type": "string"}, "fields": {"type": "array", "items": {"type": "object", "required": ["number", "name", "type"], "properties": {
        "number": {"type": "integer"}, "name": {"type": "string"}, "type": {"type": "string", "description": "the logical type as type descriptors write it: string(80), decimal(18,2), timestamp, or the canonical JSON of an enum or a reference"}}}}}}),
    );
    paths.insert("/v1/layouts/{id}".into(), json!({"get": {"operationId": "layout_get", "summary": "Native aggregates: a layout of the registry by its id (the layout a node answer names), as the numbered fields a reader needs to read nodes written with it under another layout of the type (typed clients)", "security": read,
        "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}, "description": "sha256:<64 hex digits>"}],
        "responses": ly}}));
    let mut se = errors();
    se["200"] = ok(
        "the best nodes within the budget",
        json!({"type": "object", "properties": {"results": {"type": "array", "items": {"$ref": "#/components/schemas/NativeNode"}}, "tokens": {"type": "integer"}, "version": {"type": ["integer", "string"]}}}),
    );
    paths.insert("/v1/search/{aggregate}".into(), json!({"post": {"operationId": "aggregate_search", "summary": "Native aggregates: rank the text the caller may read (search <aggregate> ... budget n tokens)", "security": read,
        "parameters": [{"name": "aggregate", "in": "path", "required": true, "schema": {"type": "string"}}],
        "requestBody": {"required": true, "content": {"application/json": {"schema": {"type": "object", "required": ["query"], "properties": {"query": {"type": "string"}, "budget": {"type": "integer"}, "limit": {"type": "integer", "minimum": 1, "maximum": 100}}}}}},
        "responses": se}}));
    let mut vs = errors();
    let version = json!({"type": ["integer", "string"]});
    vs["200"] = ok(
        "nearest visible records and the vector index watermark",
        json!({
            "type": "object", "required": ["results", "tokens", "version", "applied_through", "search_method"], "properties": {
                "results": {"type": "array", "items": {"allOf": [{"$ref": "#/components/schemas/NativeNode"}, {"type": "object", "required": ["distance"],
                    "properties": {"distance": {"type": "number", "minimum": 0, "maximum": 2}, "rerank_score": {"type": "number"}}}]}},
                "tokens": {"type": "integer"}, "version": version, "applied_through": version,
                "search_method": {"type": "string", "enum": ["hnsw", "exact"]}
            }
        }),
    );
    paths.insert(
        "/v1/vector-search/{index}".into(),
        json!({"post": {
            "operationId": "aggregate_vector_search", "summary": "Find nearest native aggregate nodes through a declared vector index", "security": read,
            "parameters": [{"name": "index", "in": "path", "required": true, "schema": {"type": "string"}}],
            "requestBody": {"required": true, "content": {"application/json": {"schema": {
                "type": "object", "additionalProperties": false, "oneOf": [{"required": ["query"]}, {"required": ["vector"]}],
                "properties": {"query": {"type": "string", "minLength": 1, "maxLength": 8192},
                    "vector": {"type": "array", "minItems": 1, "maxItems": 2048, "items": {"type": "number"}},
                    "filter": {"type": "object", "maxProperties": 8}, "limit": {"type": "integer", "minimum": 1, "maximum": 100},
                    "budget": {"type": "integer", "minimum": 1, "maximum": 100000}, "min_version": version,
                    "wait_ms": {"type": "integer", "minimum": 0, "maximum": 5000}, "rerank": {"type": "boolean"},
                    "exact": {"type": "boolean"}, "ef_search": {"type": "integer", "minimum": 1, "maximum": 4096}}
            }}}}, "responses": vs
        }}),
    );
    let mut dl = errors();
    dl["200"] = ok(
        "a segment (with tree=true its children by type, in hierarchic sequence), or a listing page; native-protocol.md 6.4",
        json!({"type": "object", "properties": {
        "path": {"type": "string"}, "type": {"type": "string"}, "key": {"type": "object"}, "fields": {"type": "object"}, "layout": {"type": "string"},
        "children": {"type": "object", "additionalProperties": {"type": "array", "items": {"type": "object"}}},
        "nodes": {"type": "array", "items": {"type": "object"}}, "next": {"type": ["string", "null"]}, "version": {"type": ["integer", "string"]}}}),
    );
    paths.insert("/v1/dli/{path}".into(), json!({"get": {"operationId": "dli_read", "summary": "DL/I databases, read only: a segment (DBD/SEG/key/...; tree=true: it and every segment under it in hierarchic sequence) or a listing of a segment type under its parent (limit, after). Fields by the DBD's FIELD statements typed by TYPE= (C text, P decimal, H and F binary integers, X and others bytes; a value that is not of its type as x: and hexadecimal), as the caller's view PSB is sensitive to them (SENSEG, SENFLD, ROWS, MASK). The server holds the databases' stores exclusively while it runs", "security": read,
        "parameters": [{"name": "path", "in": "path", "required": true, "schema": {"type": "string"}}, {"name": "tree", "in": "query", "required": false, "schema": {"type": "boolean"}}, {"name": "limit", "in": "query", "required": false, "schema": {"type": "integer", "minimum": 1, "maximum": 1000}}, {"name": "after", "in": "query", "required": false, "schema": {"type": "string"}}],
        "responses": dl}}));
    let mut er = errors();
    er["200"] = ok(
        "erased",
        json!({"type": "object", "properties": {"aggregate": {"type": "string"}, "subject": {"type": "string"}, "nodes_deleted": {"type": "integer"}, "key_destroyed": {"type": "boolean"}, "version": {"type": ["integer", "string"]}}}),
    );
    er["202"] = json!({"description": "confirmation required: another principal with the admin profile confirms it at input_required.confirm.params.url (POST /v1/admin/confirmations/{nonce}), then the request is repeated with request_state", "content": {"application/json": {"schema": {"type": "object", "properties": {"input_required": {"type": "object"}, "request_state": {"type": "string"}}}}}});
    paths.insert("/v1/admin/aggregates/erase".into(), json!({"post": {"operationId": "aggregate_erase", "summary": "Native aggregates: erase a data subject (the aggregate's subject = the root key): the record is deleted and its key destroyed, so every copy of its data becomes unreadable. Needs the confirmation of another principal with the admin profile (202, then repeat with request_state)", "security": [{"oauth2": ["oliviadb.admin"]}, {"apiKey": []}],
        "requestBody": {"required": true, "content": {"application/json": {"schema": {"type": "object", "required": ["aggregate", "subject"], "properties": {"aggregate": {"type": "string"}, "subject": {"type": "string"}, "request_state": {"type": "string", "description": "the request_state of the first call, after another principal with the admin profile confirmed it"}}}}}},
        "responses": er}}));
    let admin = json!([{"oauth2": ["oliviadb.admin"]}, {"apiKey": []}]);
    let src = |text: bool| {
        let mut p = json!({"kind": {"type": "string"}, "name": {"type": "string"}, "digest": {"type": "string", "description": "sha256:<hex> of the source text, when one was registered"}});
        if text {
            p["text"] = json!({"type": ["string", "null"], "description": "the source text (copybook, class, schema), when one was registered"});
        }
        json!({"type": "object", "required": ["kind", "name"], "properties": p})
    };
    let reg =
        json!({"type": "object", "required": ["kind"], "properties": {"kind": {"type": "string", "enum": ["native", "dli"]}, "store": {"type": "integer"}}});
    let mut ll = errors();
    ll["200"] = ok(
        "every registered layout",
        json!({"type": "object", "required": ["layouts"], "properties": {"layouts": {"type": "array", "items": {"type": "object", "required": ["registry", "number", "id", "node_type", "length", "sources"], "properties": {
            "registry": reg, "number": {"type": "integer"}, "id": {"type": "string"}, "node_type": {"type": "string"}, "dbd": {"type": ["string", "null"]},
            "length": {"type": "integer"}, "sources": {"type": "array", "items": src(false)}}}}}}),
    );
    paths.insert("/v1/admin/layouts".into(), json!({"get": {"operationId": "layouts_list", "summary": "The layout registries, read only: every layout of the native aggregates and of the served DL/I databases, with its sources (layouts are registered by their writers, not here)", "security": admin, "responses": ll}}));
    let mut lg = errors();
    lg["200"] = ok(
        "the layout, where it is registered, and its sources with their texts",
        json!({"type": "object", "required": ["id", "node_type", "length", "layout", "registries", "sources"], "properties": {
            "id": {"type": "string"}, "node_type": {"type": "string"}, "dbd": {"type": ["string", "null"]}, "length": {"type": "integer"},
            "layout": {"type": "object", "description": "the layout's canonical JSON (spec/schema.md 4.1)"},
            "registries": {"type": "array", "items": {"type": "object", "properties": {"registry": reg, "number": {"type": "integer"}}}},
            "sources": {"type": "array", "items": src(true)}}}),
    );
    paths.insert("/v1/admin/layouts/{id}".into(), json!({"get": {"operationId": "layouts_get", "summary": "One registered layout by id, with the source texts it was registered with (read only)", "security": admin,
        "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}, "description": "sha256:<64 hex digits>"}],
        "responses": lg}}));
}
