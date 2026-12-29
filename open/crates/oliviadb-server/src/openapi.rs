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
    ("/v1/admin/memory/aliases", "memory_add_alias"),
    ("/v1/admin/memory/aliases/remove", "memory_remove_alias"),
    ("/v1/admin/memory/index/purge", "memory_index_purge"),
    ("/v1/data/recall", "data_recall"),
    ("/v1/state/put", "state_put"),
    ("/v1/state/update", "state_update"),
    ("/v1/state/append", "state_append"),
    ("/v1/state/delete", "state_delete"),
    ("/v1/state/get", "state_get"),
    ("/v1/state/get_many", "state_get_many"),
    ("/v1/state/list", "state_list"),
    ("/v1/state/namespaces", "state_namespaces"),
    ("/v1/state/search", "state_search"),
    ("/v1/swarm/claim", "swarm_claim"),
    ("/v1/swarm/heartbeat", "swarm_heartbeat"),
    ("/v1/swarm/release", "swarm_release"),
];

fn scope(p: Profile) -> &'static str {
    match p {
        Profile::Read => "oliviadb.read",
        Profile::Memory => "oliviadb.write",
        Profile::Admin => "oliviadb.admin",
        Profile::MemoryAudit => "oliviadb.memory_audit",
    }
}

fn errors() -> Value {
    let p = json!({"description": "problem", "content": {"application/problem+json": {"schema": {"$ref": "#/components/schemas/Problem"}}}});
    json!({"400": p, "401": p, "403": p, "404": p, "409": p, "412": p, "413": p, "422": p, "429": p, "503": p, "504": p})
}

pub fn document() -> Value {
    let mut doc = build();
    single_types(&mut doc);
    doc
}

/// A schema with two types (`"type": ["integer", "string"]`) becomes a `oneOf` of one type each,
/// as client generators read it (openapi-generator 7 refuses the array form of OpenAPI 3.1 for
/// two types besides `null`). `[T, "null"]` stays as it is.
fn single_types(v: &mut Value) {
    match v {
        Value::Object(m) => {
            if let Some(Value::Array(t)) = m.get("type") {
                let names: Vec<Value> = t.iter().filter(|x| x.as_str() != Some("null")).cloned().collect();
                if names.len() > 1 {
                    let one_of: Vec<Value> = t.iter().map(|x| json!({"type": x})).collect();
                    m.remove("type");
                    m.insert("oneOf".into(), Value::Array(one_of));
                }
            }
            for x in m.values_mut() {
                single_types(x);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(single_types),
        _ => {}
    }
}

fn build() -> Value {
    let cat = Server::tool_catalogue();
    let mut paths = serde_json::Map::new();
    let mut schemas = serde_json::Map::new();
    schemas.insert(
        "Problem".into(),
        json!({"type": "object", "description": "RFC 9457 problem details", "properties": {"type": {"type": "string"}, "title": {"type": "string"}, "status": {"type": "integer"}, "detail": {"type": "string"}, "retryable": {"type": "boolean", "description": "the request was not done: the same request may succeed later (Retry-After)"}, "expected_revision": {"type": "string", "description": "409 version conflict of a state write: the expected_revision the write named, a decimal string like every 64-bit member of a problem"}, "actual_revision": {"type": "string", "description": "409 version conflict of a state write: the revision the document has, a decimal string like every 64-bit member of a problem"}, "version": {"description": "outcome-unknown (504): the version the write is in on the node that answered (read it before sending the write again)"}, "index": {"type": "string", "description": "409 conflict on a unique index: its name"}, "existing": {"type": "string", "description": "409 conflict on a unique index: the path of the node that has the key"}, "conflicts": {"type": "array", "items": {"type": "object"}, "description": "409 exists or unique-index: every such conflict of the transaction (op_index, reason, path, existing, index), at most 32; the first is also the problem's own members"}, "grant": {"type": "string", "description": "403 over a grant's limit: the grant (verb and path)"}, "limit": {"type": "integer", "description": "403 over a grant's limit: the most nodes the grant gives per call"}, "field": {"type": "string", "description": "422 on a reference (the field that refers), 412 on a check (the field that differs)"}, "target": {"type": "string", "description": "422 on a reference: the path of the node the field names, which does not exist"}, "path": {"type": "string", "description": "412 on a check: the node"}, "op": {"type": "string", "description": "412 on a check: the comparison that failed (eq, ne, gt, ge, lt, le)"}, "expected": {"description": "412 on a check: the value the field was compared with"}, "op_index": {"type": "integer", "description": "a refusal of one operation of a transaction (or of a single write, index 0): its place in the request"}, "reason": {"type": "string", "description": "why, in one stable word: 404 node-missing, parent-missing; 409 exists, unique-index, referenced; 412 precondition-failed changed; 422 alias (with alias_of)"}, "phase": {"type": "string", "enum": ["where", "after"], "description": "412 condition-failed: the list the condition is in"}, "condition": {"type": "integer", "description": "412 condition-failed: the place of the condition in its list"}, "condition_name": {"type": "string", "description": "412 condition-failed: the name of the condition (the request's, or the schema's for require)"}, "declared": {"type": "boolean", "description": "412 condition-failed: the condition is one the schema declares, asked for with require"}, "alias_of": {"type": "integer", "description": "422 alias: the earlier operation that names the same key once $name is replaced"}, "txn_id": {"type": "string", "description": "outcome-unknown (504) on a server with the capability txn.id: the handle to ask with"}, "replayed": {"type": "boolean", "description": "true: this refusal is the stored one of an earlier request with the handle"}, "scope": {"type": "string", "description": "412 precondition-failed: aggregate when the version guard covered the node's subtree"}}, "required": ["type", "status", "retryable"], "additionalProperties": true}),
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
            responses["202"] = json!({"description": "confirmation required: another principal with the admin scope confirms it at input_required.confirm.params.url (POST /v1/admin/confirmations/{nonce}), then the request is repeated with request_state", "content": {"application/json": {"schema": {"type": "object", "properties": {"input_required": {"type": "object"}, "request_state": {"type": "string"}}}}}});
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
    let reorg = json!({"type": "object", "required": ["id", "state", "trees", "before_bytes", "after_bytes"],
        "properties": {"id": {"type": "string"}, "state": {"enum": ["running", "complete", "failed"]},
            "before_bytes": {"type": "integer", "minimum": 0}, "after_bytes": {"type": "integer", "minimum": 0},
            "elapsed_ms": {"type": "integer", "minimum": 0},
            "trees": {"type": "array", "items": {"type": "object", "required": ["tree"],
                "properties": {"tree": {"type": "string"}, "before_bytes": {"type": "integer", "minimum": 0},
                    "after_bytes": {"type": "integer", "minimum": 0}, "error": {"type": "string"}}}}}});
    paths.insert(
        crate::reorg::PATH.into(),
        json!({
            "get": {"operationId": "admin_reorg_status", "summary": "Progress of the latest online reorg", "security": admin,
                "parameters": [{"name": "id", "in": "query", "schema": {"type": "string", "pattern": "^[1-9][0-9]*$"}}],
                "responses": {"200": {"description": "Reorg report", "content": {"application/json": {"schema": reorg}}},
                    "400": with("invalid parameters"), "401": problem, "403": problem, "404": with("no such latest job")}},
            "post": {"operationId": "admin_reorg_start", "summary": "Queue one server-wide online reorg", "security": admin,
                "responses": {"202": {"description": "Reorg queued", "content": {"application/json": {"schema": reorg}}},
                    "400": with("invalid parameters or body"), "401": problem, "403": problem,
                    "409": with("a reorg is already running"), "503": with("could not start a reorg worker")}}
        }),
    );
    paths.insert(
        crate::typestats::PATH.into(),
        json!({"get": {"operationId": "admin_type_stats", "summary": "Records, bytes and growth per node type and index, from the latest sample (refresh=1 takes a new one)", "security": admin,
            "parameters": [{"name": "refresh", "in": "query", "schema": {"enum": ["0", "1", "true", "false"]}}],
            "responses": {"200": {"description": "The sample", "content": {"application/json": {"schema": {"type": "object", "required": ["sampled_at_ms", "version", "scan_ms", "samples", "types", "indexes", "system", "totals"],
                "properties": {"sampled_at_ms": {"type": "integer"}, "version": {"type": "string"}, "scan_ms": {"type": "integer"}, "samples": {"type": "integer"}, "window_hours": {"type": "number"},
                    "types": {"type": "array", "items": {"type": "object"}}, "indexes": {"type": "array", "items": {"type": "object"}},
                    "system": {"type": "array", "items": {"type": "object"}}, "totals": {"type": "object"}}}}}},
                "400": with("invalid parameters"), "401": problem, "403": problem, "404": with("this server serves no native aggregates")}}}),
    );
    paths.insert(
        crate::indexadvice::PATH.into(),
        json!({"get": {"operationId": "admin_index_advice", "summary": "Indexes the workload is missing, unused indexes and redundant ones, from the reads since the server started", "security": admin,
            "parameters": [{"name": "min_examined", "in": "query", "schema": {"type": "string", "pattern": "^[0-9]+$"}}],
            "responses": {"200": {"description": "The advice", "content": {"application/json": {"schema": {"type": "object", "required": ["observed_since_ms", "observed_ms", "shapes_tracked", "shapes_dropped", "min_examined", "missing", "unused", "redundant"],
                "properties": {"observed_since_ms": {"type": "integer"}, "observed_ms": {"type": "integer"}, "shapes_tracked": {"type": "integer"}, "shapes_dropped": {"type": "integer"}, "min_examined": {"type": "integer"},
                    "missing": {"type": "array", "items": {"type": "object"}}, "unused": {"type": "array", "items": {"type": "object"}}, "redundant": {"type": "array", "items": {"type": "object"}}}}}}},
                "400": with("invalid parameters"), "401": problem, "403": problem, "404": with("this server serves no native aggregates")}}}),
    );
    let rec = json!({"type": "object", "required": ["path", "fields"], "additionalProperties": false,
        "properties": {"path": {"type": "string"}, "fields": {"type": "object"}}});
    let kind = json!({"name": "kind", "in": "query", "required": true, "schema": {"enum": ["aggregate", "dli"]}});
    paths.insert(
        crate::bulk::EXPORT.into(),
        json!({"get": {"operationId": "admin_bulk_export", "summary": "One page of a type listing at a fixed version, as the operator's own grants and masks show it", "security": admin,
            "parameters": [kind, {"name": "path", "in": "query", "required": true, "schema": {"type": "string"}},
                {"name": "as_of", "in": "query", "schema": {"type": "string", "pattern": "^[0-9]+$"}},
                {"name": "after", "in": "query", "schema": {"type": "string"}},
                {"name": "tree", "in": "query", "description": "kind=aggregate: also every descendant of each record of the listing, in key order (a node, then its children by type); the path may have * in the place of a key (Customer/*/Account); next is then the path of the last record", "schema": {"type": "boolean"}},
                {"name": "limit", "in": "query", "schema": {"type": "integer", "minimum": 1, "maximum": 256}}],
            "responses": {"200": {"description": "Records, the cursor of the next page (null at the end) and the version", "content": {"application/json": {"schema":
                {"type": "object", "required": ["records", "next", "version"], "properties": {"records": {"type": "array", "items": rec}, "next": {"type": ["string", "null"]}, "version": {"type": "string"}}}}}},
                "400": with("invalid parameters"), "401": problem, "403": problem, "410": with("the version is older than the history kept"), "413": with("the page is over 512 KiB")}}}),
    );
    let load_status = json!({"type": "object", "required": ["next"], "properties": {"next": {"type": "string"}, "replayed": {"type": "boolean"}}});
    paths.insert(
        crate::bulk::LOAD.into(),
        json!({
            "get": {"operationId": "admin_bulk_load_status", "summary": "The next record offset of a load job", "security": admin,
                "parameters": [{"name": "kind", "in": "query", "required": true, "schema": {"enum": ["aggregate", "dli"]}},
                    {"name": "job", "in": "query", "required": true, "schema": {"type": "string"}},
                    {"name": "source", "in": "query", "required": true, "schema": {"type": "string", "pattern": "^[0-9a-f]{64}$"}}],
                "responses": {"200": {"description": "Offset", "content": {"application/json": {"schema": load_status}}},
                    "400": with("invalid parameters"), "401": problem, "403": problem, "409": with("the job belongs to another input")}},
            "post": {"operationId": "admin_bulk_load_batch", "summary": "Insert one batch and advance the job's checkpoint in the same transaction", "security": admin,
                "requestBody": {"required": true, "content": {"application/json": {"schema": {"type": "object", "required": ["kind", "job", "source", "offset", "records"],
                    "additionalProperties": false, "properties": {"kind": {"enum": ["aggregate", "dli"]}, "job": {"type": "string"}, "source": {"type": "string"},
                    "offset": {"type": "string", "pattern": "^[0-9]+$"}, "records": {"type": "array", "minItems": 1, "maxItems": 256, "items": rec},
                    "sync": {"type": "boolean", "description": "kind=dli: false commits without the log sync (the reply has durable: false); a later batch with sync, or the same last batch again, makes it durable. Default true."}}}}}},
                "responses": {"200": {"description": "Committed (replayed: this exact batch had already committed)", "content": {"application/json": {"schema": load_status}}},
                    "400": with("invalid body"), "401": problem, "403": problem, "404": with("unknown type"), "409": with("offset or input mismatch, or a record that exists"),
                    "413": with("body over 512 KiB or transaction over the server's limits")}}
        }),
    );
    let pending = json!({"type": "object", "properties": {"tenant": {"type": "string"}, "requested_by": {"type": "string"}, "action": {"type": "string"}, "entity": {"type": "string"}, "purge": {"type": "boolean"}, "expires_ms": {"type": "integer"}, "confirmed": {"type": "boolean"}, "confirmed_by": {"type": "string"}}});
    let nonce = json!([{"name": "nonce", "in": "path", "required": true, "schema": {"type": "string"}}]);
    paths.insert("/v1/admin/confirmations/{nonce}".into(), json!({
        "get": {"operationId": "confirmation_read", "summary": "A request waiting for its confirmation (subject erasure): what it does, who asked, until when it can be confirmed", "security": admin, "parameters": nonce,
            "responses": {"200": {"description": "the pending request", "content": {"application/json": {"schema": pending}}}, "403": with("forbidden: not the admin scope"), "404": with("not-found: no such request of the caller's tenant, or it expired or was used")}},
        "post": {"operationId": "confirmation_confirm", "summary": "Confirm a request (the step-up outside the channel that made it): by a principal with the admin scope other than the one that asked; the request is then repeated with its request_state", "security": admin, "parameters": nonce,
            "responses": {"200": {"description": "confirmed", "content": {"application/json": {"schema": pending}}}, "403": with("forbidden: not the admin scope, or the principal that made the request"), "404": with("not-found: no such request of the caller's tenant, or it expired or was used")}}}));
    paths.insert("/v1/data/catalog".into(), json!({"get": {"operationId": "data_catalog", "summary": "Operational data: collections, types, fields", "security": read, "responses": {"200": {"description": "the catalog", "content": {"application/json": {"schema": {"type": "object"}}}}}}}));
    paths.insert("/v1/capabilities".into(), json!({"get": {"operationId": "capabilities", "summary": "What this server can do: the names of its features (txn.conditions, txn.idempotency, txn.returning, txn.aggregate-version, errors.provenance, keys.auto, versions.string, watch.start-ack, list.from, list.desc, asof.time, limits; txn.id on a store that keeps receipts) and its transaction limits. A client reads it before it sends an option an older server would refuse or ignore", "security": read, "responses": {"200": {"description": "the capabilities", "content": {"application/json": {"schema": {"type": "object", "required": ["features", "limits"], "properties": {"features": {"type": "array", "items": {"type": "string"}}, "limits": {"type": "object", "properties": {"txn_max_records": {"type": "integer"}, "txn_max_bytes": {"type": "integer"}, "txn_default_records": {"type": "integer"}, "history_ms": {"type": "integer", "description": "how long old versions are kept at least, for reads as of a version or time"}}}, "server": {"type": "object", "description": "the build that answers (since 0.7.0)", "properties": {"version": {"type": "string"}, "commit": {"type": "string", "description": "twelve characters of the commit, with -dirty for a changed checkout, or unknown"}, "profile": {"type": "string", "description": "release or debug"}}}}}}}}}}}));
    paths.insert("/v1/watches".into(), json!({"post": {"operationId": "memory_watch", "summary": "Watch memory entities or operational data paths", "security": [{"oauth2": ["oliviadb.write"]}, {"oauth2": ["oliviadb.read"]}, {"apiKey": []}],
        "requestBody": {"required": true, "content": {"application/json": {"schema": {"type": "object", "properties": {"entities": {"type": "array", "items": {"type": "string"}}, "paths": {"type": "array", "items": {"type": "string"}}}}}}},
        "responses": {"201": {"description": "created", "content": {"application/json": {"schema": {"type": "object", "properties": {"id": {"type": "string"}, "uri": {"type": "string"}}, "required": ["id", "uri"]}}}},
            "422": with("invalid-request: no entities or paths, or more than a watch may name (server-limits.md 1)"), "429": too_many_watches}}}));
    paths.insert("/v1/watches/{id}".into(), json!({"get": {"operationId": "watch_read", "summary": "Changes a watch saw (events and cursor)", "security": read, "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}],
        "responses": {"200": {"description": "the watch", "content": {"application/json": {"schema": {"type": "object", "properties": {
            "entities": {"type": "array", "items": {"type": "string"}}, "paths": {"type": "array", "items": {"type": "string"}},
            "cursor": {"type": "integer"},
            "first": {"type": "integer", "description": "the position of events[0] among every event the watch saw; older events were dropped (a watch keeps its latest ones, server-limits.md 1)"},
            "events": {"type": "array", "items": {"type": "object", "description": "a change of a path (path, op, version, source_time) or of a memory record (node, ts and the node's description)", "properties": {
                "path": {"type": "string"}, "op": {"enum": ["insert", "replace", "delete"]}, "version": {"type": "integer"}, "source_time": {"type": "integer"}, "node": {"type": "integer"}, "ts": {"type": "integer"}}}, "description": "the events kept, oldest first"}}, "required": ["cursor", "first", "events"]}}}},
            "404": with("not-found: no such watch, or it expired unread (server-limits.md 1)")}}}));
    paths.insert("/v1/watches/{id}/events".into(), json!({"get": {"operationId": "watch_events", "summary": "Server-sent events: one `change` event per change (id = position; resume with Last-Event-ID; events the watch dropped show as a gap in the ids)", "security": read,
        "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}, {"name": "Last-Event-ID", "in": "header", "required": false, "schema": {"type": "string"}}],
        "responses": {"200": {"description": "event stream", "content": {"text/event-stream": {"schema": {"type": "string"}}}}, "429": too_many_streams.clone()}}}));
    let record = json!({"type": "object", "required": ["key", "position", "collection", "path", "type", "op", "version", "source_time"], "properties": {
        "key": {"type": "string", "description": "idempotency key: the same for the same change on every copy of the source"},
        "position": {"type": "string", "description": "resume after this record from here (from=, Last-Event-ID)"},
        "collection": {"type": "string"}, "path": {"type": "string"}, "type": {"type": "string"},
        "op": {"type": "string", "enum": ["insert", "replace", "delete"]}, "version": {"type": "string", "description": "a version: a decimal string"}, "source_time": {"type": "integer"},
        "before": {"type": "object", "description": "the fields before the change, decoded by the writer's layout (layer 1: text values; native aggregates: values as the data plane shows them)"},
        "after": {"type": "object", "description": "the fields after the change, decoded by the writer's layout"},
        "layout": {"type": "string", "description": "the layout registry id the version was decoded with"},
        "node_key": {"type": "object", "description": "native aggregates: the node's key parts"},
        "occurrence_unknown": {"type": "boolean"}}});
    let mem_record = json!({"type": "object", "required": ["key", "position", "kind", "op", "id"], "properties": {
        "key": {"type": "string"}, "position": {"type": "string", "description": "opaque: pass it back as it is, for example mem_111411200000000003 (after a commit) or mem_111411200000000003_0 (after one record of a commit that has more)"}, "kind": {"type": "string", "enum": ["claim", "episode"]},
        "op": {"type": "string", "enum": ["insert", "replace", "delete"]}, "id": {"oneOf": [{"type": "integer"}, {"type": "string"}]}, "version": {"type": "string"},
        "attr": {"type": "string"}, "text": {"type": "string"}, "status": {"type": "string"}, "valid_from": {}, "valid_to": {}}});
    paths.insert("/v1/changes".into(), json!({"get": {"operationId": "changes", "summary": "Change stream (CDC) under the paths, as the caller sees it: operational data (layer 1, paths of the path language), native aggregates (paths of /v1/aggregates, `*` for any key; positions agg_<version>[_<ordinal>]), or agent memory (path=MEMORY alone: claims and episodes; positions are opaque, such as mem_<version> or mem_<version>_<ordinal>). A JSON batch, or server-sent `change` events with Accept: text/event-stream (id = position; resume with Last-Event-ID). At least once: records carry an idempotency key", "security": read,
        "parameters": [{"name": "path", "in": "query", "required": true, "schema": {"type": "array", "items": {"type": "string"}}, "style": "form", "explode": true},
            {"name": "from", "in": "query", "required": false, "schema": {"type": "string", "description": "start, now (default) or a record's position"}},
            {"name": "limit", "in": "query", "required": false, "schema": {"type": "integer", "minimum": 1, "maximum": 1000}},
            {"name": "Last-Event-ID", "in": "header", "required": false, "schema": {"type": "string"}}],
        "responses": {"200": {"description": "records and the position reached, or an event stream", "content": {
            "application/json": {"schema": {"type": "object", "required": ["changes", "position"], "properties": {"changes": {"type": "array", "items": {"oneOf": [record, mem_record]}}, "position": {"type": "string"}}}},
            "text/event-stream": {"schema": {"type": "string"}}}},
            "410": {"description": "gone: from is older than the changes kept; members reason (position-expired), position, oldest_position", "content": {"application/problem+json": {"schema": {"$ref": "#/components/schemas/Problem"}}}},
            "429": too_many_streams}}}));
    native(&mut paths, &mut schemas);
    name_node_read_alternatives(&mut paths, &mut schemas);
    operator_routes(&mut paths);
    collection_shape(&mut paths);
    mem0_routes(&mut paths);
    for (p, d) in [("/healthz", "alive"), ("/readyz", "ready")] {
        paths.insert(
            p.into(),
            json!({"get": {"operationId": p.trim_start_matches('/'), "summary": d, "security": [], "responses": {"200": {"description": d}}}}),
        );
    }
    let query = |paths: &mut serde_json::Map<String, Value>, path: &str, method: &str, names: &[&str]| {
        let Some(op) = paths.get_mut(path).and_then(|p| p.get_mut(method)).and_then(Value::as_object_mut) else { unreachable!("no operation {method} {path}") };
        let list = op.entry("parameters").or_insert_with(|| json!([]));
        if let Some(list) = list.as_array_mut() {
            for n in names {
                if !list.iter().any(|p| p["in"] == "query" && p["name"] == *n) {
                    list.push(json!({"name": n, "in": "query", "required": false, "schema": {"type": "string"}}));
                }
            }
        }
    };
    // The native protocol sends the headers Idempotency-Key and OliviaDB-Txn-Id as parameters.
    for method in ["post", "put", "patch", "delete"] {
        query(&mut paths, "/v1/aggregates/{path}", method, &["idempotency-key", "txn-id"]);
    }
    query(&mut paths, "/v1/txn", "post", &["idempotency-key", "txn-id"]);
    query(&mut paths, "/v1/proposals", "get", &["status", "limit", "after"]);
    query(&mut paths, "/v1/lookup/{index}", "get", &["where"]);
    query(&mut paths, "/v1/find/{type}", "get", &["from", "to", "prefix", "where"]);
    // Mem0's clients send `org_id` and `project_id` with their calls; they have no effect.
    for (path, item) in paths.clone() {
        for (method, op) in item.as_object().into_iter().flatten() {
            if op["operationId"].as_str().is_some_and(|id| id.starts_with("mem0_")) {
                query(&mut paths, &path, method, &["org_id", "project_id"]);
            }
        }
    }
    for path in ["/v3/memories/", "/v2/memories/"] {
        query(&mut paths, path, "post", &["page", "page_size"]);
    }
    query(&mut paths, "/v1/memories/", "delete", &["user_id", "agent_id", "app_id", "run_id"]);
    json!({
        "openapi": "3.1.0",
        "info": {"title": "OliviaDB network API", "version": "1", "description": "Agent memory and layer-1 reads of OliviaDB over HTTPS. Request bodies are the arguments of the MCP tools of the same name; results are their structured results.", "license": {"name": "Apache-2.0", "identifier": "Apache-2.0"}},
        "paths": paths,
        "components": {
            "schemas": schemas,
            "securitySchemes": {
                "oauth2": {"type": "oauth2", "description": "OAuth 2.1 access token for this server (aud = its resource indicator, RFC 8707); token exchange (RFC 8693): act.sub = the agent, sub = the user", "flows": {"clientCredentials": {"tokenUrl": "https://issuer.invalid/token", "scopes": {"oliviadb.read": "read memory and data", "oliviadb.write": "write aggregates and memory (the name oliviadb.memory is a deprecated alias)", "oliviadb.admin": "export, erase, consolidate"}}}},
                "apiKey": {"type": "http", "scheme": "bearer", "description": "a static API key (Authorization: Bearer <key> or Token <key>), development and Mem0 clients"}
            }
        }
    })
}

/// The canonical collection shape and the custom-method spellings (OliviaDB/oliviadb#259, `crate::shape`).
/// The answers of `GET /v1/aggregates/{path}` other than a node are named components, so that a
/// generator does not turn the untagged `oneOf` into `any` (OliviaDB/oliviadb#259; OpenAPI 3.1.0, 4.8.24).
fn name_node_read_alternatives(paths: &mut serde_json::Map<String, Value>, schemas: &mut serde_json::Map<String, Value>) {
    let Some(one) = paths
        .get_mut("/v1/aggregates/{path}")
        .and_then(|p| p.pointer_mut("/get/responses/200/content/application~1json/schema/oneOf"))
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    // In the order the alternatives are built: node, ancestors, descendants, page, count.
    let names = ["NativeNode", "NativeAncestors", "NativeDescendants", "NativePage", "NativeCount"];
    for (alt, name) in one.iter_mut().zip(names) {
        if alt.get("$ref").is_none() {
            schemas.insert(name.into(), std::mem::take(alt));
            *alt = json!({"$ref": format!("#/components/schemas/{name}")});
        }
    }
}

/// The operator and protocol routes (docs/network-api.md, "Operator routes"): the storage reports, the metrics and the MCP
/// endpoint. Their answers are documented there; the document says that they exist and who may call them.
fn operator_routes(paths: &mut serde_json::Map<String, Value>) {
    let problem = json!({"description": "problem", "content": {"application/problem+json": {"schema": {"$ref": "#/components/schemas/Problem"}}}});
    let json_ok = |d: &str| json!({"description": d, "content": {"application/json": {"schema": {"type": "object"}}}});
    paths.insert(
        "/v1/admin/stats".into(),
        json!({"get": {"operationId": "admin_stats", "summary": "storage statistics of every tree (admin)", "responses": {"200": json_ok("counters, last version and write freeze per tree"), "401": problem, "403": problem}}}),
    );
    paths.insert(
        "/v1/admin/check".into(),
        json!({"get": {"operationId": "admin_check", "summary": "the storage check of `oliviadb check` (admin)", "responses": {"200": json_ok("the check's report"), "401": problem, "403": problem}}}),
    );
    paths.insert(
        "/metrics".into(),
        json!({"get": {"operationId": "metrics", "summary": "Prometheus metrics (text exposition format)", "responses": {"200": {"description": "metrics", "content": {"text/plain": {"schema": {"type": "string"}}}}, "401": problem, "403": problem}}}),
    );
    paths.insert(
        "/mcp".into(),
        json!({"post": {"operationId": "mcp", "summary": "the Model Context Protocol endpoint (JSON-RPC 2.0 over HTTP)", "requestBody": {"required": true, "content": {"application/json": {"schema": {"type": "object"}}}}, "responses": {"200": json_ok("a JSON-RPC response"), "202": {"description": "a notification was accepted"}, "401": problem}}}),
    );
}

/// The Mem0-compatible routes (the Mem0 section of docs/network-api.md): their bodies and
/// answers are Mem0's. Listed so that a client can tell the routes that read from those that
/// write (OliviaDB/oliviadb#1011).
fn mem0_routes(paths: &mut serde_json::Map<String, Value>) {
    let problem = json!({"description": "problem", "content": {"application/problem+json": {"schema": {"$ref": "#/components/schemas/Problem"}}}});
    for (path, method, id, summary) in [
        ("/v1/ping/", "get", "mem0_ping", "check the key"),
        ("/v3/memories/add/", "post", "mem0_add", "add memories"),
        ("/v1/memories/", "post", "mem0_add_v1", "add memories"),
        ("/v3/memories/search/", "post", "mem0_search", "search memories (reads)"),
        ("/v2/memories/search/", "post", "mem0_search_v2", "search memories (reads)"),
        ("/v3/memories/", "post", "mem0_get_all", "list memories by filters (reads)"),
        ("/v2/memories/", "post", "mem0_get_all_v2", "list memories by filters (reads)"),
        ("/v1/memories/", "delete", "mem0_delete_all", "delete the memories of an entity"),
        ("/v1/memories/{id}/", "get", "mem0_get", "one memory"),
        ("/v1/memories/{id}/", "put", "mem0_update", "change a memory"),
        ("/v1/memories/{id}/", "delete", "mem0_delete", "delete a memory"),
        ("/v1/memories/{id}/history/", "get", "mem0_history", "the history of a memory"),
        ("/v1/entities/", "get", "mem0_entities", "the entities that have memories"),
        ("/v2/entities/{type}/{name}/", "delete", "mem0_delete_entity", "delete the memories of an entity"),
        ("/v1/batch/", "put", "mem0_batch_update", "change memories"),
        ("/v1/batch/", "delete", "mem0_batch_delete", "delete memories"),
        ("/v1/feedback/", "post", "mem0_feedback", "feedback on a memory"),
        ("/v1/event/{id}/", "get", "mem0_event", "the status of an add"),
    ] {
        let mut op = json!({"operationId": id, "summary": format!("Mem0: {summary}"), "security": [{"apiKey": []}], "responses": {"200": {"description": "as Mem0's API answers", "content": {"application/json": {"schema": {}}}}, "400": problem, "401": problem, "403": problem}});
        let params: Vec<Value> = path
            .split('/')
            .filter_map(|s| s.strip_prefix('{')?.strip_suffix('}'))
            .map(|n| json!({"name": n, "in": "path", "required": true, "schema": {"type": "string"}}))
            .collect();
        if !params.is_empty() {
            op["parameters"] = Value::Array(params);
        }
        paths.entry(path).or_insert_with(|| json!({}))[method] = op;
    }
}

fn collection_shape(paths: &mut serde_json::Map<String, Value>) {
    let shape = json!({"name": "shape", "in": "query", "required": false, "schema": {"enum": ["v1", "v2"]},
        "description": "v2 (or Accept: application/vnd.oliviadb.v2+json): the collection is `items` (with `next` where the route pages) on every route: listing `nodes`, batchGet `results` and lookup/find `results` (each `root` as `node`), memory `facts` all become `items`. v1, the default, is the old shape and the response carries `Deprecation: true`"});
    for (p, m) in [
        ("/v1/aggregates/{path}", "get"),
        ("/v1/aggregates:batchGet", "post"),
        ("/v1/lookup/{index}", "get"),
        ("/v1/find/{type}", "get"),
        ("/v1/memory/facts/list", "post"),
    ] {
        if let Some(op) = paths.get_mut(p).and_then(|o| o.get_mut(m)) {
            if let Some(ps) = op.get_mut("parameters").and_then(Value::as_array_mut) {
                ps.push(shape.clone());
            } else {
                op["parameters"] = json!([shape.clone()]);
            }
        }
    }
    for (alias, of, id, deprecated) in [
        ("/v1/aggregates:batch-get", "/v1/aggregates:batchGet", "aggregate_batch_get_alias", true),
        ("/v1/admin/aggregates:erase", "/v1/admin/aggregates/erase", "aggregate_erase_alias", false),
        ("/v1/admin/subjects:erase", "/v1/admin/subjects/erase", "memory_erase_subject_alias", false),
    ] {
        if let Some(mut o) = paths.get(of).cloned() {
            if let Some(op) = o.get_mut("post") {
                op["operationId"] = json!(id);
                if deprecated {
                    op["deprecated"] = json!(true);
                    op["summary"] = json!(format!("Deprecated alias of POST {of}"));
                } else {
                    op["summary"] = json!(format!("Same as POST {of}"));
                }
            }
            paths.insert(alias.into(), o);
        }
    }
}

/// The routes of the native data plane (`crate::native`): aggregates declared in the
/// schema language, under access profiles.
fn native(paths: &mut serde_json::Map<String, Value>, schemas: &mut serde_json::Map<String, Value>) {
    let read = json!([{"oauth2": ["oliviadb.read"]}, {"apiKey": []}]);
    let write = json!([{"oauth2": ["oliviadb.write"]}, {"apiKey": []}]);
    schemas.insert("NativeNode".into(), json!({"type": "object", "description": "a node as the caller's profile shows it: fields decoded by the layout its writer recorded (strings for decimals, dates, timestamps, bytes in hexadecimal, enum members by name; integers above 2^53 - 1 as strings; null for an optional field that has no value), granted fields only, masked as the profile says",
        "required": ["path", "type", "key", "fields", "layout"], "properties": {
        "path": {"type": "string", "description": "Agg/key/Type/key..., key parts separated by commas, each percent-encoded"},
        "type": {"type": "string"}, "key": {"type": "object"}, "fields": {"type": "object"},
        "layout": {"type": "string", "description": "the writer's layout id (sha256:...)"},
        "version": {"type": "string", "description": "the version read"},
        "children": {"type": "object", "description": "?tree=true: the child nodes by type", "additionalProperties": {"type": "array", "items": {"$ref": "#/components/schemas/NativeNode"}}},
        "next": {"type": "object", "description": "?tree=true, only when a listing was cut (by each, or by the 1000 nodes below the requested node): the canonical path of every cut listing and the key to pass as after= to continue it (empty text: list it from its start)", "additionalProperties": {"type": "string"}}}}));
    schemas.insert("NativeWrite".into(), json!({"type": "object", "properties": {"fields": {"type": "object", "description": "insert: the fields of the type (and of the variant case the discriminator selects; a ref is the target's levels below where it starts, separated by /); update: the fields to change; null for an optional field leaves it absent (insert) or clears it (update), and is refused for a required one"}, "add": {"type": "object", "description": "update: numbers added to the current values of these integer, decimal or float64 fields in the same transaction (a relative update); an update gives fields, add or both, each field in one of them"}, "position": {"description": "inserting a twin (a path without ~ordinal, or ending with an unkeyed type): first, last (the default), {before: level} or {after: level}", "oneOf": [{"type": "string", "enum": ["first", "last"]}, {"type": "object", "properties": {"before": {"type": "string"}, "after": {"type": "string"}}}]}}}));
    let written = json!({"type": "object", "properties": {"path": {"type": "string"}, "version": {"type": "string"}, "deleted": {"type": "integer"}}});
    // POST /v1/txn: the operations as a union on `op`, and the result of each.
    let pathp = json!({"type": "string", "description": "Agg/key/Type/key...; a key part may be $name, a value bound by `as` in an earlier operation"});
    let ver = json!({"type": "string", "description": "a version: a decimal string (the server answers one; a request may also send it as a number)"});
    schemas.insert("TxnOpWrite".into(), json!({"type": "object", "required": ["op", "path"], "description": "insert, update or put the node the path names", "properties": {
        "op": {"type": "string", "enum": ["insert", "update", "put"]}, "path": pathp,
        "fields": {"type": "object", "description": "the fields to write (update: to change; null clears an optional field)"},
        "add": {"type": "object", "description": "update: numbers added to the current values of integer, decimal and float64 fields, in the transaction"},
        "as": {"oneOf": [{"type": "string"}, {"type": "object"}], "description": "with add: a name for the new value of a field, usable as `$name` in the path of a later operation"},
        "where": {"description": "update, put: conditions on the node before the operation: a condition object as for check (a comparison's value may be {field}, {neg}, {plus}, {minus} or {coalesce}), or an array of condition objects or of {name, cond}; 412 condition-failed names the one that does not hold"},
        "after": {"description": "update, put: conditions on the node as the operation leaves it (same form as where)"},
        "require": {"type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": 16, "description": "names of conditions the schema declares for the node type: 412 condition-failed (declared true) names the one that does not hold"},
        "if_version": ver.clone(), "scope": {"type": "string", "enum": ["node", "aggregate"], "description": "with if_version: aggregate guards the node and everything below it"},
        "returning": {"description": "insert, update, put: true, or an array of field names: their values after the operation, in values"},
        "position": {"description": "insert: where the node goes among its siblings, when the type orders them by position"}}}));
    schemas.insert("TxnOpDelete".into(), json!({"type": "object", "required": ["op", "path"], "properties": {"op": {"type": "string", "enum": ["delete"]}, "path": pathp, "if_exists": {"type": "boolean", "description": "a missing node is not an error"}, "where": {"description": "conditions on the node before it goes (as for update)"}, "require": {"type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": 16, "description": "names of conditions the schema declares for the node type: 412 condition-failed (declared true) names the one that does not hold"}, "if_version": ver.clone(), "scope": {"type": "string", "enum": ["node", "aggregate"], "description": "with if_version: aggregate guards the node and everything below it"}}}));
    schemas.insert("TxnOpRelocate".into(), json!({"type": "object", "required": ["op", "path", "to"], "description": "move or copy the node the path names, with everything below it, to the path `to` (a node of the same type; `to` ending with a twin type, with position, places the node among its siblings). One transaction: a reader sees the subtree at the old place or at the new one", "properties": {
        "op": {"type": "string", "enum": ["move", "copy"]}, "path": pathp, "to": {"type": "string", "description": "the new path of the node: Agg/key/Type/key..., or ending with a twin type to place it by `position`"},
        "position": {"description": "when `to` names a twin by its type: first, last (the default), {before: key~ordinal} or {after: key~ordinal}"},
        "rewrite_refs": {"type": "boolean", "description": "move only: `to` has the parent of `path` (a rename), and the ref values that lead to the node or below it are rewritten in the same transaction"}}}));
    schemas.insert("TxnOpUnchanged".into(), json!({"type": "object", "required": ["op", "path", "since"], "description": "precondition: 412 when the node changed since the version", "properties": {"op": {"type": "string", "enum": ["unchanged"]}, "path": pathp, "since": ver.clone(), "scope": {"type": "string", "enum": ["node", "aggregate"], "description": "aggregate: the node and everything below it, a node added or removed since included"}}}));
    schemas.insert("TxnOpCheck".into(), json!({"type": "object", "required": ["op", "path", "where"], "description": "precondition on field values: 412 when one does not hold (422 for a value that is not valid for the field's type)", "properties": {"op": {"type": "string", "enum": ["check"]}, "path": pathp, "where": {"type": "object", "description": "field: value, field: {eq|ne|gt|ge|lt|le: value, ...}, and: [objects], or: [objects], not: object"}}}));
    schemas.insert("TxnOpRead".into(), json!({"type": "object", "required": ["op", "path"], "description": "read a node inside the transaction", "properties": {"op": {"type": "string", "enum": ["read"]}, "path": pathp}}));
    schemas.insert("TxnOp".into(), json!({"description": "one operation of a transaction, by `op`", "oneOf": [
        {"$ref": "#/components/schemas/TxnOpWrite"}, {"$ref": "#/components/schemas/TxnOpDelete"}, {"$ref": "#/components/schemas/TxnOpUnchanged"},
        {"$ref": "#/components/schemas/TxnOpCheck"}, {"$ref": "#/components/schemas/TxnOpRead"}, {"$ref": "#/components/schemas/TxnOpRelocate"}],
        "discriminator": {"propertyName": "op", "mapping": {"insert": "#/components/schemas/TxnOpWrite", "update": "#/components/schemas/TxnOpWrite", "put": "#/components/schemas/TxnOpWrite",
            "delete": "#/components/schemas/TxnOpDelete", "unchanged": "#/components/schemas/TxnOpUnchanged", "check": "#/components/schemas/TxnOpCheck", "read": "#/components/schemas/TxnOpRead", "move": "#/components/schemas/TxnOpRelocate", "copy": "#/components/schemas/TxnOpRelocate"}}}));
    schemas.insert(
        "TxnResult".into(),
        json!({"type": "object", "required": ["op", "path"], "properties": {
        "op": {"type": "string", "enum": ["insert", "update", "put", "delete", "move", "copy", "unchanged", "check", "read"]}, "path": {"type": "string"},
        "to": {"type": "string", "description": "move, copy: the new path of the node"}, "nodes": {"type": "integer", "description": "move, copy: how many nodes the subtree has (each written under its new key)"},
        "deleted": {"type": "integer", "description": "delete: how many nodes went (0 when it was missing)"},
        "values": {"type": "object", "description": "update with add or returning: the new values of the fields added to and of the fields asked for (those the caller may read), by field name"},
        "value": {"type": ["object", "null"], "description": "read: the node as GET shows it, null when it does not exist"}}}),
    );
    let ok = |d: &str, s: Value| json!({"description": d, "content": {"application/json": {"schema": s}}});
    let mut e = errors();
    e["501"] = json!({"description": "the aggregate is not served natively (the detail says why)", "content": {"application/problem+json": {"schema": {"$ref": "#/components/schemas/Problem"}}}});
    let param = json!([{"name": "path", "in": "path", "required": true, "schema": {"type": "string"}, "description": "Agg[/key[/Type/key...]][/Type]: ends with a key (one node) or with the aggregate or a type (a listing). The value has slashes: a client that percent-encodes the whole value (Customer%2FB0001, as generated clients do) is accepted, and so is one that writes the slashes; a key part with a slash of its own is encoded in the value first (a%2Fb), and then with the whole"}]);
    let mut get_r = e.clone();
    get_r["200"] = ok(
        "a node, or a listing",
        json!({"oneOf": [{"$ref": "#/components/schemas/NativeNode"},
            {"type": "object", "description": "ancestors=true on a node", "required": ["ancestors", "path", "version"], "properties": {"ancestors": {"type": "array", "items": {"type": "object", "required": ["path", "type", "key"], "properties": {"path": {"type": "string"}, "type": {"type": "string"}, "key": {"type": "object"}, "fields": {"type": "object"}, "layout": {}}}}, "path": {"type": "string"}, "version": {"type": "string"}}},
            {"type": "object", "description": "descendants=true on a node", "required": ["count", "by_type", "complete", "path", "version"], "properties": {"count": {"type": "integer"}, "by_type": {"type": "object", "additionalProperties": {"type": "integer"}}, "complete": {"type": "boolean"}, "path": {"type": "string"}, "version": {"type": "string"}}},
            {"type": "object", "required": ["nodes"], "properties": {"nodes": {"type": "array", "items": {"$ref": "#/components/schemas/NativeNode"}}, "next": {"type": ["string", "null"], "description": "the key to pass as after= for the next page"}, "version": {"type": "string"}}},
            {"type": "object", "description": "count=true or aggregate=OP:FIELD on a listing", "required": ["count", "scanned", "next", "version"], "properties": {"count": {"type": "integer"}, "scanned": {"type": "integer"}, "next": {"type": ["string", "null"], "description": "the key to pass as after= for the next page"}, "version": {"type": "string"},
                "aggregate": {"type": "object", "required": ["op", "field", "value", "values"], "properties": {"op": {"type": "string", "enum": ["sum", "min", "max"]}, "field": {"type": "string"}, "value": {"description": "the aggregate as the field is shown (decimals, dates and big integers as strings); null when no node had a value"}, "values": {"type": "integer", "description": "how many of the examined nodes have a value of the field"}}}}}]}),
    );
    let mut ins = e.clone();
    ins["201"] = ok("inserted", written.clone());
    let mut upd = e.clone();
    upd["200"] = ok("written", written.clone());
    let mut put_r = e.clone();
    let put_written = json!({"type": "object", "properties": {"path": {"type": "string"}, "op": {"type": "string", "enum": ["insert", "update"]}, "version": {"type": "string"}}});
    put_r["200"] = ok("the node existed and was written", put_written.clone());
    put_r["201"] = ok("the node did not exist and was inserted", put_written);
    let body = json!({"required": true, "content": {"application/json": {"schema": {"$ref": "#/components/schemas/NativeWrite"}}}});
    let mut gp = param.as_array().unwrap().clone();
    for (n, d) in [
        ("as_of", "read as of a version (the profile must allow it)"),
        ("limit", "listing: at most this many nodes (1 to 1000, default 100; within the grant's limit)"),
        ("after", "listing: after this key"),
        ("prefix", "listing: the first key parts equal to these"),
        ("from", "listing: from these first key parts (inclusive; the lower end of a descending listing)"),
        ("to", "listing: through these first key parts (the listing ends before the first node whose first key parts sort after them)"),
        ("tree", "true: the node with its subtree as the profile grants it"),
        ("each", "with tree=true: at most this many children (1 to 1000) in each listing of the subtree, the first in key order"),
        ("depth", "with tree=true: at most this many levels below the node (0 to 1000); a node at the limit shows no `children`, whether it has some or not"),
        (
            "ancestors",
            "true on a node: answer {ancestors, path, version}, the node's ancestors root first (the node itself not included), each as a read shows it; one the profile may not read is given by path, type and key only",
        ),
        (
            "descendants",
            "true on a node: answer {count, by_type, complete, path, version}, the nodes below it the profile may see, in all and by node type name; at most 1000000 are examined, complete is false when the subtree has more",
        ),
        (
            "fetch",
            "node: a fetch plan, read it and the children named in one snapshot: items separated by commas, each child type names separated by dots, a segment may be Type(desc,limit=N) or Type[key]; children not named are absent from `children`; takes only as_of besides",
        ),
        (
            "include",
            "node or listing: the name of a `ref` field that starts at its target aggregate; each node gets `included: {field: the referenced node as the caller's own read of it, or {error: problem}}`; not with tree, ancestors, descendants, count or aggregate",
        ),
        (
            "where",
            "listing and index lookup: a JSON object of conditions on fields the profile shows: field: value, field: {eq|ne|gt|ge|lt|le: value, ...}, and: [objects], or: [objects], not: object; the members of an object all hold, at most 8 levels and 64 conditions; `limit` is then the most matches of a page (at most 1000 nodes are examined), and a page may hold fewer, even none, and have a `next`: only a null `next` is the end",
        ),
        ("order", "listing: asc (key order, the default) or desc (reverse key order)"),
        (
            "group_by",
            "listing: FIELD[,FIELD] (at most four; a name is a field the profile shows, or year(F), month(F) or day(F) of a date or timestamp field, the value cut to the first day of its year, month or day as a date) with count or aggregate: the counts and aggregates per distinct value of the fields, as groups [{key, count, aggregate}] in the answer, in the order of the values",
        ),
        ("count", "true on a listing: answer {count, next, scanned, version} for the nodes examined (at most limit, matching where) instead of the nodes"),
        (
            "aggregate",
            "listing: sum:FIELD, min:FIELD or max:FIELD over the nodes examined (at most limit, matching where) that have a value of the field, a field the profile shows; answer {count, next, scanned, version, aggregate: {op, field, value, values}} instead of the nodes, value null when no node had a value; add the sums, or take the minimum or maximum, of the pages until next is null",
        ),
    ] {
        gp.push(json!({"name": n, "in": "query", "required": false, "schema": {"type": "string"}, "description": d}));
    }
    // A write to a node may be conditional (RFC 9110 13.1): checked inside its transaction.
    let mut wparam = param.clone();
    if let Some(a) = wparam.as_array_mut() {
        a.push(json!({"name": "If-Match", "in": "header", "required": false, "schema": {"type": "string"}, "description": "strong entity tags (the ETag of a read of the node, quoted) or *: the write is done only when the node exists and is still that representation, else 412 precondition-failed (nothing is written)"}));
        a.push(json!({"name": "If-None-Match", "in": "header", "required": false, "schema": {"type": "string", "enum": ["*"]}, "description": "*: the write is done only when the node does not exist, else 412 (an idempotent create)"}));
    }
    if let Some(r) = get_r.get_mut("200") {
        r["headers"] = json!({"ETag": {"description": "validator of the node as this caller reads it, without its read version: it changes when the node (or what the caller sees of it) changes, not when other nodes are written. Sent on a node read without parameters. Quote it back as If-Match", "schema": {"type": "string"}}});
    }
    paths.insert("/v1/aggregates/{path}".into(), json!({
        "get": {"operationId": "aggregate_read", "summary": "Native aggregates: read a node or list the nodes of a type, as the caller's access profile grants", "security": read, "parameters": gp, "responses": get_r},
        "post": {"operationId": "aggregate_insert", "summary": "Native aggregates: insert the node the path names (its parent must exist; 409 when it exists)", "security": write, "parameters": wparam, "requestBody": body, "responses": ins},
        "put": {"operationId": "aggregate_put", "summary": "Native aggregates: write the whole node the path names: an update when it exists, an insert when not (its parent must exist), each under its own grant (the put of POST /v1/txn)", "security": write, "parameters": wparam, "requestBody": body, "responses": put_r},
        "patch": {"operationId": "aggregate_update", "summary": "Native aggregates: change fields of the node (the fields the grant allows)", "security": write, "parameters": wparam, "requestBody": body, "responses": upd},
        "delete": {"operationId": "aggregate_delete", "summary": "Native aggregates: delete the node and its subtree", "security": write, "parameters": wparam, "responses": upd},
    }));
    // Every write takes an idempotency key (spec/schema.md 6.4); a transaction's is described below.
    if let Some(node) = paths.get_mut("/v1/aggregates/{path}") {
        for method in ["post", "put", "patch", "delete"] {
            let op = &mut node[method];
            if let Some(a) = op["parameters"].as_array_mut() {
                a.push(json!({"name": "Idempotency-Key", "in": "header", "required": false, "schema": {"type": "string"}, "description": "a repeat of the same write under the key within the profile's `idempotency keep` time answers the first answer with replayed true and writes nothing (spec/schema.md 6.4)"}));
                a.push(json!({"name": "OliviaDB-Txn-Id", "in": "header", "required": false, "schema": {"type": "string", "minLength": 23, "maxLength": 2754}, "description": "the write's transaction handle (spec/native-protocol.md 4.15; a server with the capability txn.id): its receipt is kept and can be asked for; a repeat with the same request answers from it and writes nothing"}));
            }
            for status in ["200", "201"] {
                if let Some(p) = op["responses"].get_mut(status).and_then(|r| r.pointer_mut("/content/application~1json/schema/properties")) {
                    p["replayed"] = json!({"type": "boolean", "description": "with an idempotency key: true when the answer is the stored result of an earlier request under the key"});
                    p["txn_id"] = json!({"type": "string", "description": "a server with the capability txn.id: the write's transaction handle (spec/native-protocol.md 4.15)"});
                }
            }
        }
    }
    let mut tx = e.clone();
    tx["410"] = json!({"description": "an `unchanged` operation names a version older than the history kept (the node cannot be compared with it)", "content": e["412"]["content"].clone()});
    tx["200"] = ok(
        "committed",
        json!({"type": "object", "anyOf": [{"required": ["results", "version"]}, {"required": ["txn_id", "state"]}], "properties": {"txn_id": {"type": "string", "description": "a server with the capability txn.id: the write's transaction handle (spec/native-protocol.md 4.15)"}, "state": {"type": "string", "enum": ["committed", "refused", "never"], "description": "a lookup of a txn_id: what became of the write"}, "problem": {"type": "object", "description": "state refused: the problem the write got"}, "results": {"type": "array", "description": "one result per operation, in the order sent", "items": {"$ref": "#/components/schemas/TxnResult"}}, "version": {"type": "string", "description": "the commit version (an integer up to 2^53 - 1, above that a decimal string)"}, "attempts": {"type": "integer"}, "replayed": {"type": "boolean", "description": "with an idempotency key: true when the answer is the stored result of an earlier request under the key (version is then the version the first request committed at)"}}}),
    );
    paths.insert("/v1/txn".into(), json!({"post": {"operationId": "aggregate_txn", "summary": "Native aggregates: several writes as one serializable transaction (all or none) over any records the caller's profile may write: one aggregate record under txn scope aggregate (403 for a second), several under txn scope cross within its bound (413 txn-too-large over it, or over the server's byte limit). put inserts or updates; delete with if_exists ignores a missing node; unchanged (with since) is a precondition: 412 when the node changed since that version; update with add adds numbers to the current values (integer, decimal and float64 fields) in the transaction and answers the new values (values), which as names for a later operation's path ($name as a key); check is a precondition on field values (where: a condition object as for a listing: field values and comparisons, and, or, not): 412 when one does not hold", "security": write,
        "requestBody": {"required": true, "content": {"application/json": {"schema": {"type": "object", "properties": {"lookup": {"type": "boolean", "description": "true: ask for the stored result without writing (no ops). With idempotency_key: the replay, 409 in-progress while a request with the key runs, or 404 not-found. With txn_id: state committed, refused or never, the last closing the handle"}, "txn_id": {"type": "string", "minLength": 23, "maxLength": 2754, "description": "a server with the capability txn.id: the write's transaction handle, one opaque string (spec/native-protocol.md 4.15); not together with idempotency_key. The header OliviaDB-Txn-Id is the same handle"}, "ops": {"type": "array", "items": {"$ref": "#/components/schemas/TxnOp"}}, "idempotency_key": {"type": "string", "minLength": 1, "maxLength": 255, "description": "needs `idempotency keep <duration>` in the profile: a repeat of the same request under the key within that time answers the stored results with replayed true and writes nothing; the same key with another request is 409 idempotency-conflict. The header Idempotency-Key is the same key"}}}}}},
        "responses": tx}}));
    let mut bg = e.clone();
    bg["200"] = ok(
        "one answer per path, in the order asked, all read in one snapshot (`version`)",
        json!({"type": "object", "required": ["results", "version"], "properties": {
            "version": {"type": "string"},
            "results": {"type": "array", "items": {"type": "object", "required": ["path", "status"], "properties": {
                "path": {"type": "string"}, "status": {"type": "integer", "description": "200, or the status the single read of that path would answer (403, 404, 429, ...)"},
                "node": {"type": "object", "description": "with status 200: the node as GET /v1/aggregates/{path} answers it"},
                "error": {"type": "object", "description": "otherwise: the problem document of that read"}}}}}}),
    );
    paths.insert("/v1/aggregates:batchGet".into(), json!({"post": {"operationId": "aggregate_batch_get",
        "summary": "Native aggregates: read up to 100 nodes (10 with tree) in one snapshot, each as GET /v1/aggregates/{path} shows it to the caller (rights, rows and masks per path); a refused or missing path fails alone, with its status and problem",
        "security": read,
        "requestBody": {"required": true, "content": {"application/json": {"schema": {"type": "object", "required": ["paths"], "additionalProperties": false, "properties": {
            "paths": {"type": "array", "minItems": 1, "maxItems": 100, "items": {"type": "string"}},
            "tree": {"type": "boolean"}, "each": {"type": "integer", "minimum": 1, "maximum": 1000}, "depth": {"type": "integer", "minimum": 0, "maximum": 1000},
            "as_of": {"type": "string"}}}}}},
        "responses": bg}}));
    // Proposals (`spec/schema.md` 6.3).
    let pid = json!([{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}, "description": "the proposal's id"}]);
    let proposal = json!({"type": "object", "properties": {"id": {"type": "string"}, "status": {"enum": ["pending", "approved", "rejected", "stale", "expired", "withdrawn", "erased"]},
        "profile": {"type": "string"}, "author": {"type": "string"}, "reason": {"type": "string"}, "created_ms": {"type": "integer"}, "expires_ms": {"type": "integer"},
        "base_version": {"type": "string"}, "operations": {"type": "integer"}, "records": {"type": "array", "items": {"type": "array", "items": {"type": "string"}, "minItems": 2, "maxItems": 2, "description": "[aggregate, key]"}}}});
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
            "requestBody": {"required": true, "content": {"application/json": {"schema": {"type": "object", "required": ["reason", "ops"], "properties": {"reason": {"type": "string"}, "expires_in": {"oneOf": [{"type": "integer"}, {"type": "string"}]},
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
        "version": {"type": "string"}, "async": {"type": "boolean"}, "applied_through": {"type": "string", "description": "asynchronous index: the version applied through, a decimal string"}, "pending": {"type": "boolean", "description": "asynchronous index: newer changes not applied yet"}}}),
    );
    paths.insert("/v1/lookup/{index}".into(), json!({"get": {"operationId": "aggregate_lookup", "summary": "Native aggregates: enter through a declared index (lookup <index> -> <aggregate>): the nodes whose index parts start with key=, each with its record's root as the profile's get shows it", "security": read,
        "parameters": [{"name": "index", "in": "path", "required": true, "schema": {"type": "string"}}, {"name": "key", "in": "query", "required": false, "schema": {"type": "string"}, "description": "the first index parts, separated by commas, each percent-encoded"}, {"name": "limit", "in": "query", "required": false, "schema": {"type": "integer"}, "description": "at most this many results (with count: hits, entries the caller may see)"},
            {"name": "from", "in": "query", "required": false, "schema": {"type": "string"}, "description": "the index parts after those of key, from these (inclusive), separated by commas"},
            {"name": "to", "in": "query", "required": false, "schema": {"type": "string"}, "description": "the index parts after those of key, through these (inclusive)"},
            {"name": "prefix", "in": "query", "required": false, "schema": {"type": "string"}, "description": "instead of from and to: the first part after key's is an ascending string that starts with this"},
            {"name": "after", "in": "query", "required": false, "schema": {"type": "string"}, "description": "continue behind the next of an earlier answer"},
            {"name": "count", "in": "query", "required": false, "schema": {"type": "string"}, "description": "true: answer {count, next, scanned, version} for at most limit hits (entries the caller may see; scanned equals count) instead of the results"},
            {"name": "as_of", "in": "query", "required": false, "schema": {"type": "string"}, "description": "read the index and the nodes as of a version or an RFC 3339 time (not for an asynchronous index: 422; 410 gone below the versions kept)"}],
        "responses": lk}}));
    let mut fd = errors();
    fd["200"] = lk["200"].clone();
    paths.insert("/v1/find/{type}".into(), json!({"get": {"operationId": "aggregate_find", "summary": "Native aggregates: ask a node type by the value of its fields and let the server choose the index (a synchronous index of the type whose leading parts are those fields; 422 no-index when there is none, never a scan). The answer is the lookup's, `index` names the index used", "security": read,
        "parameters": [{"name": "type", "in": "path", "required": true, "schema": {"type": "string"}, "description": "the node type, as its path in the schema (Customer, or Customer/Order)"},
            {"name": "by", "in": "query", "required": true, "schema": {"type": "string"}, "description": "the field(s) asked by, separated by commas"},
            {"name": "key", "in": "query", "required": true, "schema": {"type": "string"}, "description": "their values in the order of by, separated by commas, each percent-encoded"},
            {"name": "limit", "in": "query", "required": false, "schema": {"type": "integer"}}, {"name": "after", "in": "query", "required": false, "schema": {"type": "string"}},
            {"name": "count", "in": "query", "required": false, "schema": {"type": "string"}},
            {"name": "as_of", "in": "query", "required": false, "schema": {"type": "string"}, "description": "read the index and the nodes as of a version or an RFC 3339 time (not for an asynchronous index: 422; 410 gone below the versions kept)"}],
        "responses": fd}}));
    let mut sc = errors();
    sc["200"] = ok(
        "the OpenAPI document with typed `fields` for the caller's profile",
        json!({"type": "object", "description": "an OpenAPI 3.1 document: this document plus, per node type the profile may get, the schemas `<Type>Fields` and `<Type>Node` and the operations of the type's path"}),
    );
    paths.insert("/v1/openapi/schema.json".into(), json!({"get": {"operationId": "openapi_schema", "summary": "the OpenAPI document of the deployed schema as the caller's profile sees it: typed `fields` for the node types, fields and operations the profile grants, for client generators", "security": read, "responses": sc}}));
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
        json!({"type": "object", "properties": {"results": {"type": "array", "items": {"$ref": "#/components/schemas/NativeNode"}}, "tokens": {"type": "integer"}, "version": {"type": "string"}}}),
    );
    paths.insert("/v1/search/{aggregate}".into(), json!({"post": {"operationId": "aggregate_search", "summary": "Native aggregates: rank the text the caller may read (search <aggregate> ... budget n tokens)", "security": read,
        "parameters": [{"name": "aggregate", "in": "path", "required": true, "schema": {"type": "string"}}],
        "requestBody": {"required": true, "content": {"application/json": {"schema": {"type": "object", "required": ["query"], "properties": {"query": {"type": "string"}, "budget": {"type": "integer"}, "limit": {"type": "integer", "minimum": 1, "maximum": 100}}}}}},
        "responses": se}}));
    let mut vs = errors();
    let version = json!({"type": "string", "description": "a version: a decimal string (a request may also send it as a number)"});
    vs["200"] = ok(
        "nearest visible records and the vector index watermark",
        json!({
            "type": "object", "required": ["results", "tokens", "version", "applied_through", "search_method"], "properties": {
                "results": {"type": "array", "items": {"allOf": [{"$ref": "#/components/schemas/NativeNode"}, {"type": "object", "required": ["distance"],
                    "properties": {"distance": {"type": "number", "minimum": 0, "maximum": 2}, "rerank_score": {"type": "number"}}}]}},
                "tokens": {"type": "integer"}, "version": version, "applied_through": version,
                "search_method": {"type": "string", "enum": ["hnsw", "exact"]},
                "complete": {"type": "boolean", "enum": [false], "description": "Present and false when fewer than `limit` records are returned only because a filter kept too few graph candidates and the tenant is too large for the exact fallback scan; `exact: true` scans."}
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
                    "filter": {"type": "object", "maxProperties": 8}, "where": {"type": "object", "description": "conditions applied inside the search (eq, ne, gt, ge, lt, le, and, or, not)"}, "limit": {"type": "integer", "minimum": 1, "maximum": 100},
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
        "nodes": {"type": "array", "items": {"type": "object"}}, "next": {"type": ["string", "null"]}, "version": {"type": "string"}}}),
    );
    paths.insert("/v1/dli/{path}".into(), json!({"get": {"operationId": "dli_read", "summary": "DL/I databases, read only: a segment (DBD/SEG/key/...; tree=true: it and every segment under it in hierarchic sequence) or a listing of a segment type under its parent (limit, after). The current data only: as_of, and a parameter this read does not use, is refused (422). Fields by the DBD's FIELD statements typed by TYPE= (C text, P decimal, H and F binary integers, X and others bytes; a value that is not of its type as x: and hexadecimal), as the caller's view PSB is sensitive to them (SENSEG, SENFLD, ROWS, MASK). The server holds the databases' stores exclusively while it runs", "security": read,
        "parameters": [{"name": "path", "in": "path", "required": true, "schema": {"type": "string"}}, {"name": "tree", "in": "query", "required": false, "schema": {"type": "boolean"}}, {"name": "limit", "in": "query", "required": false, "schema": {"type": "integer", "minimum": 1, "maximum": 1000}}, {"name": "after", "in": "query", "required": false, "schema": {"type": "string"}}],
        "responses": dl}}));
    let mut er = errors();
    er["200"] = ok(
        "erased",
        json!({"type": "object", "properties": {"aggregate": {"type": "string"}, "subject": {"type": "string"}, "nodes_deleted": {"type": "integer"}, "key_destroyed": {"type": "boolean"}, "version": {"type": "string"}}}),
    );
    er["202"] = json!({"description": "confirmation required: another principal with the admin scope confirms it at input_required.confirm.params.url (POST /v1/admin/confirmations/{nonce}), then the request is repeated with request_state", "content": {"application/json": {"schema": {"type": "object", "properties": {"input_required": {"type": "object"}, "request_state": {"type": "string"}}}}}});
    paths.insert("/v1/admin/aggregates/erase".into(), json!({"post": {"operationId": "aggregate_erase", "summary": "Native aggregates: erase a data subject (the aggregate's subject = the root key): the record is deleted and its key destroyed, so its data in the store and in backups made after the erasure can no longer be decrypted (a backup of the keys taken earlier still holds the key until it is destroyed). Needs the confirmation of another principal with the admin scope (202, then repeat with request_state)", "security": [{"oauth2": ["oliviadb.admin"]}, {"apiKey": []}],
        "requestBody": {"required": true, "content": {"application/json": {"schema": {"type": "object", "required": ["aggregate", "subject"], "properties": {"aggregate": {"type": "string"}, "subject": {"type": "string"}, "request_state": {"type": "string", "description": "the request_state of the first call, after another principal with the admin scope confirmed it"}}}}}},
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
