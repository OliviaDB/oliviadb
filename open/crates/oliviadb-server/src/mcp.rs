// SPDX-License-Identifier: Apache-2.0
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
//! `aggregate_vector_search`, `aggregate_txn`, `dli_read`. Each call runs the route's own handler for the caller
//! ([`DataTools`]), so rights, rows, masks, `pii masked`, consistency, as-of reads and quotas
//! are the network API's, and the result is its JSON answer.

use crate::{App, Body, Problem, auth::Caller, json_response};
use hyper::Response;
use oliviadb_mcp::{HostReply, HostTools, Profile};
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

fn raw_reply(status: u16, bytes: Vec<u8>) -> Response<Body> {
    Response::builder().status(status).header("content-type", "application/json").header("cache-control", "private, no-store").body(crate::full(bytes)).unwrap()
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
    /// What follows the path argument in the route (`/approve`).
    suffix: &'static str,
    /// A proposal tool: for whom it is offered.
    who: Option<Who>,
    definition: OnceLock<Value>,
}

/// Who a proposal tool is offered to (`spec/schema.md` 6.3): an author (a profile with a
/// `propose` grant), anyone who authors or approves, or an approver only (`approve
/// proposals of`, never an agent: approval is not a tool of agents).
#[derive(Clone, Copy)]
enum Who {
    Author,
    Either,
    Approver,
}

impl Tool {
    fn definition(&self) -> &Value {
        // The same schema is advertised in tools/list and used to reject unknown arguments.
        self.definition.get_or_init(|| definition(self))
    }
}

static TOOLS: [Tool; 22] = [
    Tool {
        name: "aggregate_read",
        profile: Profile::Read,
        method: "GET",
        route: "/v1/aggregates/",
        path_arg: Some("path"),
        body: false,
        dli: false,
        suffix: "",
        who: None,
        definition: OnceLock::new(),
    },
    Tool {
        name: "aggregate_batch_get",
        profile: Profile::Read,
        method: "POST",
        route: "/v1/aggregates:batchGet",
        path_arg: None,
        body: true,
        dli: false,
        suffix: "",
        who: None,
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
        suffix: "",
        who: None,
        definition: OnceLock::new(),
    },
    Tool {
        name: "aggregate_find",
        profile: Profile::Read,
        method: "GET",
        route: "/v1/find/",
        path_arg: Some("type"),
        body: false,
        dli: false,
        suffix: "",
        who: None,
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
        suffix: "",
        who: None,
        definition: OnceLock::new(),
    },
    Tool {
        name: "aggregate_vector_search",
        profile: Profile::Read,
        method: "POST",
        route: "/v1/vector-search/",
        path_arg: Some("index"),
        body: true,
        dli: false,
        suffix: "",
        who: None,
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
        suffix: "",
        who: None,
        definition: OnceLock::new(),
    },
    Tool {
        name: "proposal_submit",
        profile: Profile::Memory,
        method: "POST",
        route: "/v1/proposals",
        path_arg: None,
        body: true,
        dli: false,
        suffix: "",
        who: Some(Who::Author),
        definition: OnceLock::new(),
    },
    Tool {
        name: "proposal_list",
        profile: Profile::Read,
        method: "GET",
        route: "/v1/proposals",
        path_arg: None,
        body: false,
        dli: false,
        suffix: "",
        who: Some(Who::Either),
        definition: OnceLock::new(),
    },
    Tool {
        name: "proposal_get",
        profile: Profile::Read,
        method: "GET",
        route: "/v1/proposals/",
        path_arg: Some("id"),
        body: false,
        dli: false,
        suffix: "",
        who: Some(Who::Either),
        definition: OnceLock::new(),
    },
    Tool {
        name: "proposal_withdraw",
        profile: Profile::Memory,
        method: "POST",
        route: "/v1/proposals/",
        path_arg: Some("id"),
        body: true,
        dli: false,
        suffix: "/withdraw",
        who: Some(Who::Author),
        definition: OnceLock::new(),
    },
    Tool {
        name: "proposal_approve",
        profile: Profile::Memory,
        method: "POST",
        route: "/v1/proposals/",
        path_arg: Some("id"),
        body: true,
        dli: false,
        suffix: "/approve",
        who: Some(Who::Approver),
        definition: OnceLock::new(),
    },
    Tool {
        name: "proposal_reject",
        profile: Profile::Memory,
        method: "POST",
        route: "/v1/proposals/",
        path_arg: Some("id"),
        body: true,
        dli: false,
        suffix: "/reject",
        who: Some(Who::Approver),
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
        suffix: "",
        who: None,
        definition: OnceLock::new(),
    },
    Tool {
        name: "admin_reorg_start",
        profile: Profile::Admin,
        method: "POST",
        route: crate::reorg::PATH,
        path_arg: None,
        body: false,
        dli: false,
        suffix: "",
        who: None,
        definition: OnceLock::new(),
    },
    Tool {
        name: "admin_reorg_status",
        profile: Profile::Admin,
        method: "GET",
        route: crate::reorg::PATH,
        path_arg: None,
        body: false,
        dli: false,
        suffix: "",
        who: None,
        definition: OnceLock::new(),
    },
    Tool {
        name: "admin_type_stats",
        profile: Profile::Admin,
        method: "GET",
        route: crate::typestats::PATH,
        path_arg: None,
        body: false,
        dli: false,
        suffix: "",
        who: None,
        definition: OnceLock::new(),
    },
    Tool {
        name: "admin_index_advice",
        profile: Profile::Admin,
        method: "GET",
        route: crate::indexadvice::PATH,
        path_arg: None,
        body: false,
        dli: false,
        suffix: "",
        who: None,
        definition: OnceLock::new(),
    },
    Tool {
        name: "admin_bulk_export",
        profile: Profile::Admin,
        method: "GET",
        route: crate::bulk::EXPORT,
        path_arg: None,
        body: false,
        dli: false,
        suffix: "",
        who: None,
        definition: OnceLock::new(),
    },
    Tool {
        name: "admin_bulk_load_status",
        profile: Profile::Admin,
        method: "GET",
        route: crate::bulk::LOAD,
        path_arg: None,
        body: false,
        dli: false,
        suffix: "",
        who: None,
        definition: OnceLock::new(),
    },
    Tool {
        name: "admin_bulk_load_batch",
        profile: Profile::Admin,
        method: "POST",
        route: crate::bulk::LOAD,
        path_arg: None,
        body: true,
        dli: false,
        suffix: "",
        who: None,
        definition: OnceLock::new(),
    },
    Tool {
        name: "profile_hot",
        profile: Profile::Admin,
        method: "GET",
        route: "/v1/admin/hot",
        path_arg: None,
        body: false,
        dli: false,
        suffix: "",
        who: None,
        definition: OnceLock::new(),
    },
];

fn definition(t: &Tool) -> Value {
    let s = |d: &str| json!({"type": "string", "description": d});
    let int = |d: &str| json!({"type": ["integer", "string"], "description": d});
    let flag = |d: &str| json!({"type": "boolean", "description": d});
    let (title, description, mut props, required): (&str, &str, Value, Vec<&str>) = match t.name {
        "aggregate_read" => (
            "Read aggregates",
            "Read a node of a native aggregate (a path ending with a key) or list the nodes of a type (a path ending with the aggregate or a type), as your access profile grants: GET /v1/aggregates/{path} of the network API.",
            json!({"path": s("Agg[/key[/Type/key...]][/Type], keys percent-encoded"), "as_of": int("read as of a version, or an RFC 3339 time (the profile must allow it)"),
                   "limit": int("listing: at most this many nodes (1 to 1000, default 100; within the grant's limit)"), "after": s("listing: after this key"),
                   "prefix": s("listing: the first key parts equal to these"), "to": s("listing: through these first key parts"),
                   "from": s("listing: from these first key parts (inclusive; the lower end of a descending listing)"),
                   "fetch": s("a node: read it and the children named, at one version: Type, Type.Child, Type(desc,limit=N), Type[key].Child, separated by commas"),
                   "tree": flag("the node with its subtree as the profile grants it"), "each": int("with tree: at most this many children in each listing"),
                   "where": json!({"type": ["object", "string"], "description": "listing: a filter on fields the profile shows, {field: value}, {field: {eq|ne|gt|ge|lt|le: value, ...}}, {and|or: [filters]} or {not: filter}; the members of an object all hold; with it `limit` is how many nodes are examined and `next` continues after the last"}),
                   "count": flag("listing: answer {count, next, scanned, version} for the nodes examined (at most limit) instead of the nodes; add the counts of the pages until next is null"),
                   "order": s("listing: asc (key order, the default) or desc (reverse key order)"),
                   "group_by": s("listing: with count or aggregate, FIELD[,FIELD] (at most four; also year(F), month(F), day(F) of a date or timestamp field: the first day of the year, month or day): the counts and aggregates per distinct value of the fields, as groups [{key, count, aggregate}] in the answer"),
                   "aggregate": s("listing: sum:FIELD, min:FIELD or max:FIELD of a field the profile shows, over the nodes examined (at most limit, matching where) that have a value; answer {count, next, scanned, version, aggregate: {op, field, value, values}}, value null for no value; combine the pages until next is null")}),
            vec!["path"],
        ),
        "aggregate_batch_get" => (
            "Read several aggregate nodes",
            "Read several nodes of native aggregates in one snapshot, each as your access profile grants it (rights, rows and masks apply per path; a refused or missing path fails alone, with its status and problem): POST /v1/aggregates:batchGet.",
            json!({"paths": {"type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": 100, "description": "node paths, Agg/key[/Type/key...]; at most 10 with tree"},
                   "tree": flag("each node with its subtree as the profile grants it"), "each": int("with tree: at most this many children in each listing"),
                   "as_of": int("read as of a version, or an RFC 3339 time (the profile must allow it)")}),
            vec!["paths"],
        ),
        "aggregate_lookup" => (
            "Look up through an index",
            "Enter a native aggregate through a declared index (lookup <index> -> <aggregate>): the nodes whose index parts start with key, each with its record's root as your profile's get shows it: GET /v1/lookup/{index}.",
            json!({"index": s("the index's name"), "key": s("the first index parts, separated by commas, each percent-encoded"), "limit": int("at most this many results"),
                   "from": s("the index parts after key's, from these (inclusive), comma-separated"), "to": s("the index parts after key's, through these (inclusive)"),
                   "prefix": s("instead of from/to: the next part is a string that starts with this"), "after": s("continue behind the next of an earlier answer"),
                   "as_of": int("read as of a version, or an RFC 3339 time (the profile must allow it)"),
                   "count": flag("answer {count, next, scanned, version} for at most limit hits (entries the caller may see; scanned equals count) instead of the results")}),
            vec!["index"],
        ),
        "aggregate_find" => (
            "Find nodes by a field",
            "Ask a native node type by the value of its fields and let the server choose the index (a synchronous index of the type whose leading parts are those fields; 422 no-index when there is none, never a scan). The answer is the lookup's, `index` names the index used: GET /v1/find/{type}.",
            json!({"type": s("the node type's path, as the schema writes it (Customer, Customer/Account)"), "by": s("the field(s) the type is asked by, separated by commas (or a list of names)"),
                   "key": s("the value(s) of the fields in by, separated by commas, each percent-encoded (or a list of values, which the server encodes)"), "limit": int("at most this many results"),
                   "from": s("the index parts after those of key, from these (inclusive), comma-separated"), "to": s("the index parts after those of key, through these (inclusive)"),
                   "prefix": s("instead of from/to: the next part is a string that starts with this"), "after": s("continue behind the next of an earlier answer"),
                   "as_of": int("read as of a version, or an RFC 3339 time (the profile must allow it)"),
                   "count": flag("answer {count, next, scanned, version} for at most limit hits instead of the results")}),
            vec!["type", "by", "key"],
        ),
        "aggregate_search" => (
            "Search aggregates",
            "Rank the text of a native aggregate that you may read (search <aggregate> ... budget n tokens): POST /v1/search/{aggregate}.",
            json!({"aggregate": s("the aggregate's name"), "query": s("the text to rank by"), "budget": {"type": "integer"}, "limit": {"type": "integer", "minimum": 1, "maximum": 100}}),
            vec!["aggregate", "query"],
        ),
        "aggregate_vector_search" => (
            "Find nearest aggregate records",
            "Find nearest records of a vector index by text or vector (cosine), subject to search and get grants. Filters match ordinary visible fields; where takes conditions (eq, ne, gt, ge, lt, le, and, or, not) applied inside the search.",
            json!({"index": s("the vector index name"), "query": s("text to embed, instead of vector"), "vector": {"type": "array", "items": {"type": "number"}},
                   "filter": {"type": "object"}, "where": {"type": "object"}, "limit": {"type": "integer", "minimum": 1, "maximum": 100}, "budget": {"type": "integer", "minimum": 1},
                   "min_version": int("wait for this native write's version"), "wait_ms": {"type": "integer", "minimum": 0, "maximum": 5000},
                   "rerank": flag("use the configured reranker for a text query"), "exact": flag("scan for exact neighbors"),
                   "ef_search": {"type": "integer", "minimum": 1, "maximum": 4096}}),
            vec!["index"],
        ),
        "aggregate_txn" => (
            "Write aggregates",
            "Several writes to native aggregates as one serializable transaction (all or none), within what your profile may write and its txn scope: POST /v1/txn.",
            json!({"ops": {"type": "array", "items": {"type": "object", "properties": {"op": {"enum": ["insert", "update", "put", "delete", "move", "copy", "unchanged", "check"]}, "path": {"type": "string"}, "to": {"type": "string"}, "rewrite_refs": {"type": "boolean"},
                   "fields": {"type": "object"}, "add": {"type": "object"}, "if_exists": {"type": "boolean"}, "position": {}, "since": {"type": ["integer", "string"]},
                   "as": {"type": ["string", "object"]}, "where": {"type": ["object", "array"]}, "after": {"type": ["object", "array"]}, "require": {"type": "array", "items": {"type": "string"}, "description": "update, put, delete: names of conditions the schema declares on the node type"},
                   "if_version": {"type": ["integer", "string"]}, "scope": {"enum": ["node", "aggregate"]}, "returning": {"type": ["boolean", "array"]}}, "required": ["op", "path"]}}, "idempotency_key": s("a key of 1 to 255 characters: a repeat of the same call within the profile's keep time answers the stored results with replayed true and writes nothing")}),
            vec!["ops"],
        ),
        "proposal_submit" => (
            "Propose changes",
            "Propose a change set (inserts, updates, deletes, possibly across aggregates) that your profile may propose (propose grants): it is stored with the versions you read and applied only if a person or service that may approve it does so: POST /v1/proposals. The answer names the proposal; the change is not made.",
            json!({"reason": s("why the change is proposed (required)"), "expires_in": int("seconds, or a duration such as 2d; default 7d, at most 30d"),
                   "ops": {"type": "array", "items": {"type": "object", "properties": {"op": {"enum": ["insert", "update", "delete"]}, "path": {"type": "string"},
                   "fields": {"type": "object"}, "add": {"type": "object"}, "position": {}}, "required": ["op", "path"]}}}),
            vec!["reason", "ops"],
        ),
        "proposal_list" => (
            "List proposals",
            "List proposals you made (or, for an approver, those waiting for you), oldest first: GET /v1/proposals.",
            json!({"status": s("pending (default), approved, rejected, stale, expired, withdrawn, erased or all"), "limit": int("at most this many (1 to 1000, default 100)"), "after": s("after this proposal id")}),
            vec![],
        ),
        "proposal_get" => (
            "Inspect a proposal",
            "A proposal with its operations as differences against the records now, shown as your own profile shows them, and whether it would apply now: GET /v1/proposals/{id}.",
            json!({"id": s("the proposal's id")}),
            vec!["id"],
        ),
        "proposal_withdraw" => (
            "Withdraw a proposal",
            "Take back a pending proposal you made: POST /v1/proposals/{id}/withdraw.",
            json!({"id": s("the proposal's id"), "reason": s("why")}),
            vec!["id"],
        ),
        "proposal_approve" => (
            "Approve a proposal",
            "Apply a pending proposal as one transaction, if the records are as the proposal saw them (else it is marked stale and nothing is written): POST /v1/proposals/{id}/approve. Offered only to profiles that approve proposals.",
            json!({"id": s("the proposal's id"), "reason": s("a note for the audit log")}),
            vec!["id"],
        ),
        "proposal_reject" => (
            "Reject a proposal",
            "Reject a pending proposal, saying why: POST /v1/proposals/{id}/reject. Offered only to profiles that approve proposals.",
            json!({"id": s("the proposal's id"), "reason": s("why it is rejected (required)")}),
            vec!["id", "reason"],
        ),
        "admin_reorg_start" => (
            "Start an online reorganization",
            "Rewrite this server's installed data tables one tree at a time without advancing history watermarks. Admin only.",
            json!({}),
            vec![],
        ),
        "admin_bulk_export" => (
            "Export a bulk page",
            "List one page at a fixed version, under the operator's ordinary row and field grants and masks.",
            json!({"kind":{"enum":["aggregate","dli"]}, "path":s("type listing path"), "as_of":int("version from the first page"),
                   "after":s("next from the previous page"), "limit":int("records per page (1 to 256)")}),
            vec!["kind", "path"],
        ),
        "admin_bulk_load_status" => (
            "Read bulk load progress",
            "Get the next record offset of a job; the same input hash must be used each time.",
            json!({"kind":{"enum":["aggregate","dli"]}, "job":s("job name"), "source":s("SHA-256 of the input")}),
            vec!["kind", "job", "source"],
        ),
        "admin_bulk_load_batch" => (
            "Load a bulk batch",
            "Insert one batch and its checkpoint atomically, through the ordinary insert grants.",
            json!({"kind":{"enum":["aggregate","dli"]}, "job":s("job name"), "source":s("SHA-256 of the input"), "offset":s("first row offset as decimal"),
                   "sync":{"type":"boolean","description":"kind=dli: false commits without the log sync (durable: false in the reply); a later batch with sync makes it durable. Default true."},
                   "records":{"type":"array","minItems":1,"maxItems":256,"items":{"type":"object","required":["path","fields"],
                   "additionalProperties":false,"properties":{"path":s("exact path"),"fields":{"type":"object"}}}}}),
            vec!["kind", "job", "source", "offset", "records"],
        ),
        "admin_type_stats" => (
            "Per-type counts, sizes and growth",
            "Records and bytes of every native node type, entries and bytes of every index, and growth between samples. Admin only. refresh=1 takes a new sample with a pass over the state tree.",
            json!({"refresh": int("1 takes a new sample now; the latest sample is returned otherwise")}),
            vec![],
        ),
        "admin_reorg_status" => (
            "Check an online reorganization",
            "Read the latest reorganization's progress and its before/after table sizes. Admin only.",
            json!({"id": int("optional job id from admin_reorg_start")}),
            vec![],
        ),
        "profile_hot" => (
            "Hot aggregates and keys",
            "Top-N aggregate names and opaque key fingerprints for your tenant, when enabled (admin only). Counts are lower bounds.",
            json!({"limit": int("number of entries per list, 1 to 100")}),
            vec![],
        ),
        _ => (
            "Read DL/I databases",
            "Read a segment of a DL/I database described by a DBD/PSB (DBD/SEG/key/...; tree: it and every segment under it in hierarchic sequence) or list a segment type under its parent, as your view PSB is sensitive to them: GET /v1/dli/{path}.",
            json!({"path": s("DBD/SEGMENT/key[/SEGMENT/key...][/SEGMENT]"), "tree": flag("the segment and every segment under it"), "limit": int("listing: at most this many segments"), "after": s("listing: after this key")}),
            vec!["path"],
        ),
    };
    if returns_nodes(t.name) {
        props["include"] = json!({"type": "array", "items": {"enum": ["layout"]},
            "description": "members of a node left out of the answer unless named here: layout (the id of the stored layout, which only a program that decodes stored bytes needs)"});
    }
    describe_props(t.name, &mut props);
    if t.profile != Profile::Admin && t.who.is_none() {
        let diag = if matches!(t.name, "aggregate_read" | "dli_read") {
            json!({"enum": ["stats", "explain"], "deprecated": true, "description": "Deprecated alias of explain (use explain: plan or stats)"})
        } else {
            json!({"enum": ["stats"], "deprecated": true, "description": "Deprecated alias of explain (use explain: stats)"})
        };
        // `explain` is the name (issue 257); `profile` is the deprecated alias.
        props["explain"] = if matches!(t.name, "aggregate_read" | "dli_read") {
            json!({"enum": ["plan", "stats"], "description": "Admin-only query plan (plan) or request statistics (stats)"})
        } else {
            json!({"enum": ["stats"], "description": "Admin-only request statistics"})
        };
        props["profile"] = diag;
    }
    let write = matches!(
        t.name,
        "admin_reorg_start" | "admin_bulk_load_batch" | "aggregate_txn" | "proposal_submit" | "proposal_withdraw" | "proposal_approve" | "proposal_reject"
    );
    // A proposal changes nothing until it is approved and a reorganization keeps the data: neither
    // is destructive (issue 417), but both write, so they are not read-only.
    let destructive = write && !matches!(t.name, "proposal_submit" | "admin_reorg_start");
    json!({"name": t.name, "title": title, "description": description,
           "inputSchema": {"type": "object", "properties": props, "required": required, "additionalProperties": false},
           "annotations": {"readOnlyHint": !write, "destructiveHint": destructive, "idempotentHint": !write, "openWorldHint": false}})
}

/// The tools whose answers hold nodes.
fn returns_nodes(name: &str) -> bool {
    matches!(
        name,
        "aggregate_read" | "aggregate_batch_get" | "aggregate_lookup" | "aggregate_find" | "aggregate_search" | "aggregate_vector_search" | "dli_read"
    )
}

/// Take `layout` out of every node of an answer (a node: an object with `fields` and `layout`);
/// what a node's `fields` and `key` hold is the data and stays (OliviaDB/oliviadb#932).
fn drop_layouts(v: &mut Value) {
    match v {
        Value::Object(o) => {
            if o.contains_key("fields") {
                o.remove("layout");
            }
            o.iter_mut().filter(|(k, _)| !matches!(k.as_str(), "fields" | "key")).for_each(|(_, x)| drop_layouts(x));
        }
        Value::Array(a) => a.iter_mut().for_each(drop_layouts),
        _ => {}
    }
}

/// Descriptions of the parameters the table in `definition` gives only a type (an agent reads
/// nothing but this schema, issue 416), including the properties of the items of `ops`.
fn describe_props(tool: &str, props: &mut Value) {
    let ops_items: &[(&str, &str)] = &[
        (
            "op",
            "the operation: insert, update, put, delete, move, copy (the last two and put, unchanged and check where the route accepts them), unchanged (the record must still be at `since`) or check (a precondition on field values)",
        ),
        ("path", "the record or node, Agg/key[/Type/key...]"),
        ("to", "move and copy: the target path"),
        ("rewrite_refs", "move: rename the node (same parent) and rewrite the refs that lead to it"),
        ("fields", "the field values: {field: value}; a field the profile does not grant is refused"),
        ("add", "update: {field: number}, added to the stored number in the same transaction"),
        ("if_exists", "delete: true to succeed when the node is already gone"),
        ("position", "insert and move: where among the twins, as a key (before this key) or an index; the default is key order"),
        ("since", "unchanged and update: the version the caller read; the write is refused when the record changed after it"),
        ("as", "put, copy and move: the new key (a string) or a map of key parts to their new values"),
        ("where", "check: a condition on field values, {field: value} or {field: {eq|ne|gt|ge|lt|le: value}}"),
        ("after", "update and put: conditions on the node as the operation leaves it, in the form of `where`; the transaction fails when one does not hold"),
        ("if_version", "the version the node must still have (a decimal string); the write is refused when it changed"),
        ("returning", "update and put: true, or an array of field names, to get their values after the operation"),
        ("scope", "with if_version: aggregate guards the node and everything below it"),
    ];
    let named: &[(&str, &str)] = match tool {
        "aggregate_search" => &[("budget", "answer within about this many tokens"), ("limit", "at most this many results (1 to 100)")],
        "aggregate_vector_search" => &[
            ("vector", "the query vector, instead of query: numbers, as many as the index's dimensions"),
            ("filter", "match only records whose visible fields equal these values: {field: value}"),
            ("where", "conditions applied inside the nearest-neighbour search (eq, ne, gt, ge, lt, le, and, or, not)"),
            ("limit", "at most this many neighbours (1 to 100)"),
            ("budget", "answer within about this many tokens"),
            ("wait_ms", "wait up to this long (at most 5000) for min_version to be applied"),
            ("ef_search", "the HNSW search breadth (1 to 4096); larger is slower and more exact"),
        ],
        "admin_bulk_export" => &[("kind", "aggregate (native data) or dli (a DBD/PSB database)")],
        "admin_bulk_load_status" | "admin_bulk_load_batch" => &[("kind", "aggregate (native data) or dli (a DBD/PSB database)")],
        _ => &[],
    };
    let Some(map) = props.as_object_mut() else { return };
    for (n, d) in named {
        if let Some(p) = map.get_mut(*n).and_then(Value::as_object_mut) {
            p.entry("description").or_insert_with(|| json!(d));
        }
    }
    let item_props = match tool {
        "aggregate_txn" | "proposal_submit" => map.get_mut("ops").and_then(|o| o.pointer_mut("/items/properties")),
        "admin_bulk_load_batch" => {
            if let Some(r) = map.get_mut("records").and_then(Value::as_object_mut) {
                r.entry("description").or_insert_with(|| json!("the records to insert: path (exact path) and fields, 1 to 256 of them"));
            }
            map.get_mut("records").and_then(|o| o.pointer_mut("/items/properties"))
        }
        _ => None,
    };
    if let Some(ip) = item_props.and_then(Value::as_object_mut) {
        for (n, d) in ops_items.iter().chain([("fields", "the field values: {field: value}")].iter().filter(|_| tool == "admin_bulk_load_batch")) {
            if let Some(p) = ip.get_mut(*n).and_then(Value::as_object_mut) {
                p.entry("description").or_insert_with(|| json!(d));
            }
        }
    }
    if tool == "aggregate_txn" || tool == "proposal_submit" {
        if let Some(o) = map.get_mut("ops").and_then(Value::as_object_mut) {
            o.entry("description").or_insert_with(|| json!("the writes, applied together or not at all"));
        }
        // `position` has no fixed type: a key or an index.
        if let Some(p) = map.get_mut("ops").and_then(|o| o.pointer_mut("/items/properties/position")).and_then(Value::as_object_mut) {
            p.entry("type").or_insert_with(|| json!(["string", "integer"]));
        }
    }
}

/// Whether the caller's session may call tool `name`, the server's data tools included.
pub(crate) fn may_call(app: &Arc<App>, caller: &Caller, name: &str) -> bool {
    session(app, caller).is_ok_and(|s| s.may_call(name))
}

/// The caller's session of `POST /mcp`: with the server's data tools and the tool groups of
/// the configuration. The other transports take [`App::session`], which the groups do not touch.
fn session(app: &Arc<App>, caller: &Caller) -> Result<oliviadb_mcp::Server, String> {
    let s = app.session(caller)?.with_tool_groups(app.mcp_tools.clone());
    Ok(match DataTools::new(app, caller) {
        Some(d) => s.with_host_tools(Arc::new(d)),
        None => s,
    })
}

impl DataTools {
    /// The tools of the data `app` serves for `caller`; `None` when it serves none or its
    /// configuration keeps the data out of MCP (`mcp_data` false).
    pub fn new(app: &Arc<App>, caller: &Caller) -> Option<DataTools> {
        let off = !app.mcp_data_off.is_empty() && app.mcp_data_off.contains(&(caller.identity.tenant.clone(), caller.identity.principal.clone()));
        (app.mcp_data && !off && (app.native.is_some() || app.dli.is_some() || caller.identity.profiles.contains(&Profile::Admin)))
            .then(|| DataTools { app: app.clone(), caller: caller.clone() })
    }

    fn served(&self, t: &Tool) -> bool {
        if t.route == crate::typestats::PATH || t.route == crate::indexadvice::PATH {
            return self.caller.identity.profiles.contains(&Profile::Admin) && self.app.native.is_some();
        }
        if t.route == crate::reorg::PATH {
            return self.caller.identity.profiles.contains(&Profile::Admin);
        }
        if matches!(t.route, crate::bulk::EXPORT | crate::bulk::LOAD) {
            let roles = &self.caller.identity.profiles;
            return roles.contains(&Profile::Admin)
                && if t.route == crate::bulk::EXPORT {
                    roles.contains(&Profile::Read) && (self.app.native.is_some() || self.app.dli.is_some())
                } else {
                    roles.contains(&Profile::Memory) && (self.app.native.is_some() || self.app.dli.is_some())
                };
        }
        if t.name == "profile_hot" {
            return self.app.hot.is_some() && self.caller.identity.profiles.contains(&Profile::Admin);
        }
        if t.dli {
            return self.app.dli.is_some();
        }
        if self.app.native.is_none() {
            return false;
        }
        if t.name == "aggregate_vector_search" && !self.app.native.as_ref().is_some_and(|n| n.has_vector_indexes()) {
            return false;
        }
        let Some(who) = t.who else {
            // Under access profiles a caller whose profile grants nothing (or who has none)
            // is not offered tools every call of which would be refused.
            return self.app.access.as_ref().is_none_or(|ap| {
                let grants = &ap.guard(&self.caller.identity.principal).profile.grants;
                // aggregate_txn writes: a profile with only get, list or propose grants (propose
                // grants are not writes) can never succeed with it (issue 417).
                if t.name == "aggregate_txn" {
                    use oliviadb_schema::ir::Verb;
                    return grants.iter().any(|g| !g.propose && matches!(g.verb, Verb::Insert | Verb::Update | Verb::Delete));
                }
                !grants.is_empty()
            });
        };
        if !self.app.proposals {
            return false;
        }
        let Some(ap) = self.app.access.as_ref() else { return false };
        let g = ap.guard(&self.caller.identity.principal);
        let p = &g.profile;
        let author = p.grants.iter().any(|x| x.propose);
        let approver = p.kind != oliviadb_schema::ir::PrincipalKind::Agent && !p.approves.is_empty();
        match who {
            Who::Author => author,
            Who::Either => author || approver,
            Who::Approver => approver,
        }
    }

    fn tool(&self, name: &str) -> Option<&'static Tool> {
        TOOLS.iter().find(|t| t.name == name && self.served(t))
    }

    /// The tool's answer as MCP gives it: nodes without `layout` unless `include` asks for it.
    fn reply_for(&self, t: &Tool, args: &Value) -> Result<HostReply, Problem> {
        let mut args = args.clone();
        let include = args.as_object_mut().filter(|_| returns_nodes(t.name)).and_then(|a| a.remove("include"));
        let with_layout = match &include {
            None | Some(Value::Null) => false,
            Some(Value::Array(a)) if a.iter().all(|x| x == "layout") => !a.is_empty(),
            Some(_) => return Err(Problem::new(400, "invalid-request", format!("{}: argument include: a list of \"layout\"", t.name))),
        };
        let reply = self.run_reply(t, &args)?;
        if with_layout || !returns_nodes(t.name) {
            return Ok(reply);
        }
        Ok(match reply {
            HostReply::Json(mut v) => {
                drop_layouts(&mut v);
                HostReply::Json(v)
            }
            HostReply::Raw(b) => {
                let mut v: Value = serde_json::from_slice(&b).expect("the server writes valid JSON");
                drop_layouts(&mut v);
                HostReply::Raw(serde_json::to_vec(&v).expect("writing to a vector"))
            }
        })
    }

    fn run_reply(&self, t: &Tool, args: &Value) -> Result<HostReply, Problem> {
        let bad = |m: String| Problem::new(400, "invalid-request", m);
        let Some(a) = args.as_object() else { return Err(bad(format!("{}: the arguments must be an object", t.name))) };
        let props = &t.definition()["inputSchema"]["properties"];
        if let Some(k) = a.keys().find(|k| props.get(k.as_str()).is_none()) {
            return Err(bad(format!("{}: unknown argument {k}", t.name)));
        }
        let mut path = t.route.to_string();
        if let Some(p) = t.path_arg {
            match a.get(p).and_then(|v| v.as_str()) {
                Some(v) if !v.is_empty() && t.name == "aggregate_vector_search" => path.push_str(&crate::native::pct_encode(v)),
                // An aggregate path goes as given: the route applies the one rule for its slashes.
                Some(v) if !v.is_empty() && t.route == "/v1/aggregates/" => path.push_str(v),
                Some(v) if !v.is_empty() => path.push_str(v.trim_start_matches('/')),
                _ => return Err(bad(format!("{}: argument {p} (a string) is required", t.name))),
            }
            path.push_str(t.suffix);
        }
        let rest = a.iter().filter(|(k, _)| Some(k.as_str()) != t.path_arg && k.as_str() != "profile" && k.as_str() != "explain");
        let mut q = BTreeMap::new();
        if a.contains_key("profile") && a.contains_key("explain") {
            return Err(bad("give `explain` or its deprecated alias `profile`, not both".into()));
        }
        if let Some((name, mode)) = a.get("explain").map(|m| ("explain", m)).or_else(|| a.get("profile").map(|m| ("profile", m))) {
            let m = mode.as_str().ok_or_else(|| Problem::new(422, "invalid-request", format!("{name}: a string")))?;
            let mapped = match (name, m) {
                ("explain", "plan") | ("profile", "explain") => "explain",
                (_, "stats") => "stats",
                ("explain", _) => return Err(Problem::new(422, "invalid-request", "explain: plan or stats")),
                _ => return Err(Problem::new(422, "invalid-request", "profile: explain or stats")),
            };
            if mapped == "explain" && !matches!(t.name, "aggregate_read" | "dli_read") {
                return Err(Problem::new(422, "invalid-request", "`explain: plan` works on `aggregate_read` and `dli_read`"));
            }
            q.insert("profile".into(), mapped.into());
        }
        let mut body = vec![];
        if t.body {
            body = serde_json::to_vec(&Value::Object(rest.map(|(k, v)| (k.clone(), v.clone())).collect())).map_err(|e| bad(e.to_string()))?;
        } else {
            for (k, v) in rest {
                let text = match v {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    Value::Bool(b) => b.to_string(),
                    // `by` and `key` of a find or a lookup also take a list, as the clients' do (issue 597): the parts are
                    // joined with commas, each key part percent-encoded.
                    Value::Array(items)
                        if matches!(k.as_str(), "by" | "key") && matches!(t.name, "aggregate_find" | "aggregate_lookup") && !items.is_empty() =>
                    {
                        let part = |x: &Value| match x {
                            Value::String(s) => Ok(s.clone()),
                            Value::Number(n) => Ok(n.to_string()),
                            Value::Bool(b) => Ok(b.to_string()),
                            _ => Err(bad(format!("{}: argument {k}: a list of strings, numbers or booleans", t.name))),
                        };
                        let parts = items.iter().map(part).collect::<Result<Vec<_>, _>>()?;
                        if k == "key" { parts.iter().map(|p| crate::native::pct_encode(p)).collect::<Vec<_>>().join(",") } else { parts.join(",") }
                    }
                    Value::Object(_) if k == "where" => v.to_string(),
                    _ => return Err(bad(format!("{}: argument {k}: a string, number or boolean", t.name))),
                };
                q.insert(k.clone(), text);
            }
        }
        if matches!(t.route, crate::bulk::EXPORT | crate::bulk::LOAD) {
            let result = crate::bulk::handle(&self.app, &self.caller, t.method, t.route, &q, &body);
            let status = result.as_ref().map_or_else(|p| p.status, |(status, _)| *status);
            crate::audit(&self.app, Some(&self.caller), t.method, t.route, status, None);
            return result.map(|(_, v)| HostReply::Json(v));
        }
        if t.route == crate::typestats::PATH {
            let result = crate::typestats::handle(&self.app, &self.caller, t.method, &q);
            let status = result.as_ref().map_or_else(|p| p.status, |(status, _)| *status);
            crate::audit(&self.app, Some(&self.caller), t.method, t.route, status, None);
            return result.map(|(_, v)| HostReply::Json(v));
        }
        if t.route == crate::indexadvice::PATH {
            let result = crate::indexadvice::handle(&self.app, &self.caller, t.method, &q);
            let status = result.as_ref().map_or_else(|p| p.status, |(status, _)| *status);
            crate::audit(&self.app, Some(&self.caller), t.method, t.route, status, None);
            return result.map(|(_, v)| HostReply::Json(v));
        }
        if t.route == crate::reorg::PATH {
            let result = crate::reorg::handle(&self.app, &self.caller, t.method, &q, &body);
            let status = result.as_ref().map_or_else(|p| p.status, |(status, _)| *status);
            crate::audit(&self.app, Some(&self.caller), t.method, t.route, status, None);
            return result.map(|(_, v)| HostReply::Json(v));
        }
        if t.name == "profile_hot" {
            // Hot keys are data about data: an MCP call is audited under the route the
            // other transports use, not only as `POST /mcp`.
            let hot = crate::observability::hot(&self.app, &self.caller, &q);
            let status = hot.as_ref().map_or_else(|p| p.status, |_| 200);
            crate::audit(&self.app, Some(&self.caller), "GET", "/v1/admin/hot", status, None);
            return hot.map(HostReply::Json);
        }
        if t.dli {
            let r = crate::dli::handle(&self.app, &self.caller, t.method, &path, &q);
            return r.unwrap_or_else(|| Err(Problem::new(404, "not-found", format!("{} is not served", t.name)))).map(|(_, v)| HostReply::Json(v));
        }
        let r = crate::native::handle_reply(&self.app, &self.caller, t.method, &path, &q, &body);
        r.unwrap_or_else(|| Err(Problem::new(404, "not-found", format!("{} is not served", t.name)))).map(|(_, rep)| match rep {
            crate::native::Reply::Raw(b) => HostReply::Raw(b),
            crate::native::Reply::Json(v) => HostReply::Json(v),
        })
    }
}

impl HostTools for DataTools {
    fn catalogue(&self) -> Vec<(Profile, Value)> {
        TOOLS.iter().filter(|t| self.served(t)).map(|t| (t.profile, t.definition().clone())).collect()
    }

    fn offers(&self, name: &str, profiles: &[Profile]) -> bool {
        self.tool(name).is_some_and(|t| profiles.contains(&t.profile))
    }

    fn has_tool(&self, name: &str) -> bool {
        self.tool(name).is_some()
    }

    fn call(&self, name: &str, args: &Value) -> Option<Result<Value, (String, Value)>> {
        let t = self.tool(name)?;
        Some(self.reply_for(t, args).map_err(|p| (format!("{} {}: {}", p.status, p.kind, p.detail), p.json())).map(|r| match r {
            HostReply::Json(v) => v,
            HostReply::Raw(b) => serde_json::from_slice(&b).expect("the server writes valid JSON"),
        }))
    }

    fn call_raw(&self, name: &str, args: &Value) -> Option<Result<HostReply, (String, Value)>> {
        let t = self.tool(name)?;
        Some(self.reply_for(t, args).map_err(|p| (format!("{} {}: {}", p.status, p.kind, p.detail), p.json())))
    }
}

/// Map an MCP tool name to its bounded static label, collapsing unknown client-supplied
/// names to `"unknown"` so metric cardinality stays fixed.
fn known_tool_label(name: &str) -> &'static str {
    static KNOWN: std::sync::OnceLock<std::collections::HashMap<String, &'static str>> = std::sync::OnceLock::new();
    let map = KNOWN.get_or_init(|| {
        let mut m = std::collections::HashMap::new();
        for t in TOOLS.iter() {
            m.insert(t.name.to_string(), t.name);
        }
        for (_, t) in oliviadb_mcp::Server::tool_catalogue() {
            if let Some(n) = t["name"].as_str() {
                let leaked: &'static str = Box::leak(n.to_owned().into_boxed_str());
                m.insert(n.to_string(), leaked);
            }
        }
        m
    });
    map.get(name).copied().unwrap_or("unknown")
}

fn mcp_response_is_error(error_code: Option<i64>, json: &[u8]) -> bool {
    error_code.is_some()
        || serde_json::from_slice::<Value>(json).ok().is_some_and(|v| v.pointer("/result/isError") == Some(&Value::Bool(true)) || v.get("error").is_some())
}

fn tool_call_label(msg: &Value) -> Option<&'static str> {
    if msg.get("method").and_then(Value::as_str) != Some("tools/call") {
        return None;
    }
    let name = msg.pointer("/params/name").and_then(Value::as_str).unwrap_or("");
    Some(known_tool_label(name))
}

/// The answer to a message without `id`: 202 for a notification; a body that is none (no
/// `jsonrpc` of "2.0" or no `method`) is not accepted, which is an HTTP error status (MCP
/// 2025-11-25, basic/transports, "Sending Messages to the Server"; JSON-RPC 2.0 section 5.1).
fn notified(msg: &Value) -> Response<Body> {
    let version_named = msg.get("jsonrpc").and_then(Value::as_str) == Some("2.0");
    if !version_named || msg.get("method").and_then(Value::as_str).is_none_or(str::is_empty) {
        return reply(400, &rpc_error(&Value::Null, -32600, "Invalid Request"));
    }
    Response::builder().status(202).body(crate::full(String::new())).unwrap()
}

/// One POST of a client of an earlier revision: a request is answered with one JSON object
/// (status 200, also for JSON-RPC errors, as those revisions' transports do), a notification or
/// response with 202 and no body (transports, "Sending Messages to the Server").
fn post_earlier(app: &Arc<App>, caller: &Caller, msg: &Value, version: &str) -> Response<Body> {
    let id = msg.get("id");
    let rid = id.unwrap_or(&Value::Null);
    let tool = tool_call_label(msg);
    let srv = match session(app, caller) {
        Ok(s) => s.without_listen(),
        Err(e) => {
            if let Some(t) = tool {
                app.metrics.record_mcp_tool(t, true);
            }
            return reply(403, &rpc_error(rid, -32603, &format!("forbidden: {e}")));
        }
    };
    let out = srv.handle_legacy_bytes(msg, version);
    let Some(id) = id else {
        return notified(msg);
    };
    match out.into_iter().find(|m| m.is_response) {
        Some(m) => {
            if let Some(t) = tool {
                app.metrics.record_mcp_tool(t, mcp_response_is_error(m.error_code, &m.json));
            }
            raw_reply(200, m.json)
        }
        None => {
            if let Some(t) = tool {
                app.metrics.record_mcp_tool(t, true);
            }
            reply(500, &rpc_error(id, -32603, "no response"))
        }
    }
}

/// Whether a POST is one `tools/call` of a read that finishes in microseconds: the same reads
/// [`crate::native::small_read`] lets HTTP run on the receiving task (a node, a full-key lookup
/// of a unique index, a listing of at most a few dozen nodes), asked through `aggregate_read` or
/// `aggregate_lookup`, or `state_get`.
pub fn small_read(app: &App, body: &[u8]) -> bool {
    let Ok(msg) = serde_json::from_slice::<Value>(body) else { return false };
    small_read_parsed(app, &msg)
}

/// [`small_read`] for an already-parsed JSON-RPC message.
pub fn small_read_parsed(app: &App, msg: &Value) -> bool {
    let Some(m) = msg.as_object() else { return false };
    if m.get("method").and_then(|v| v.as_str()) != Some("tools/call") || m.get("id").is_none() {
        return false;
    }
    let Some(name) = m.get("params").and_then(|p| p.get("name")).and_then(|v| v.as_str()) else { return false };
    let Some(args) = m.get("params").and_then(|p| p.get("arguments")).and_then(|v| v.as_object()) else { return false };
    let text = |k: &str| match args.get(k) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    };
    let mut q = BTreeMap::new();
    let path = match name {
        "aggregate_read" => {
            if args.contains_key("tree") || args.contains_key("fetch") || args.contains_key("where") || args.contains_key("count") {
                return false;
            }
            let Some(p) = text("path") else { return false };
            if let Some(l) = text("limit") {
                q.insert("limit".to_string(), l);
            }
            format!("/v1/aggregates/{p}")
        }
        "aggregate_lookup" => {
            let (Some(i), Some(k)) = (text("index"), text("key")) else { return false };
            if args.contains_key("count") || args.contains_key("prefix") || args.contains_key("from") || args.contains_key("to") {
                return false;
            }
            q.insert("key".to_string(), k);
            format!("/v1/lookup/{i}")
        }
        // One key of agent state: the same read as `POST /v1/state/get`.
        "state_get" => return crate::native::small_read(app, "POST", "/v1/state/get", &q),
        _ => return false,
    };
    crate::native::small_read(app, "GET", &path, &q)
}

/// Serve one POST to the MCP endpoint (blocking: the tools run here).
pub fn post(app: &Arc<App>, caller: &Caller, headers: &hyper::HeaderMap, body: &[u8]) -> Response<Body> {
    let msg: Value = match serde_json::from_slice(body) {
        Ok(v @ Value::Object(_)) => v,
        Ok(_) => return reply(400, &rpc_error(&Value::Null, -32600, "Invalid Request: MCP over HTTP takes one JSON-RPC object, not a batch")),
        Err(e) => {
            let answer = oliviadb_mcp::too_deep_request(body, &e).unwrap_or_else(|| rpc_error(&Value::Null, -32700, "Parse error: invalid JSON"));
            return reply(400, &answer);
        }
    };
    post_parsed(app, caller, headers, &msg)
}

/// [`post`] for an already-parsed JSON-RPC object.
pub fn post_parsed(app: &Arc<App>, caller: &Caller, headers: &hyper::HeaderMap, msg: &Value) -> Response<Body> {
    let id = msg.get("id");
    let rid = id.unwrap_or(&Value::Null);
    let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok());
    // A transport header sent more than once is ambiguous: an intermediary that routes or
    // authorises by it may read another occurrence than this server does. Refused whatever the
    // values (spec basic/transports/streamable-http.mdx, "Server Validation": header values
    // must match the body; RFC 9110 section 5.3: repeated field lines are one comma-separated
    // list, which names no method or tool).
    for name in headers.keys() {
        let n = name.as_str();
        if (n == "mcp-protocol-version" || n == "mcp-method" || n == "mcp-name" || n.starts_with("mcp-param-")) && headers.get_all(name).iter().count() > 1 {
            return reply(400, &rpc_error(rid, -32020, &format!("Header mismatch: {n} header appears more than once")));
        }
    }
    let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
    // A client of an earlier revision (2025-06-18, 2025-11-25): `initialize` without the header
    // of 2026-07-28 (the header is not yet known at the handshake: transports, "Protocol Version
    // Header"), then every message with its `MCP-Protocol-Version`. Served by the adapter
    // `oliviadb_mcp::Server::handle_legacy`; no `Mcp-Method`/`Mcp-Name` headers exist there.
    let version = h("mcp-protocol-version");
    let earlier = match version {
        Some(v) if oliviadb_mcp::is_legacy(v) => Some(v),
        None if method == "initialize" => Some(oliviadb_mcp::negotiate(msg.pointer("/params/protocolVersion").and_then(|v| v.as_str()).unwrap_or(""))),
        _ => None,
    };
    if let Some(v) = earlier {
        // Those revisions define no `Mcp-Method`/`Mcp-Name` headers, but a gateway that routes
        // or authorises by them would read what the client says, not what the body asks for:
        // when they are present they must agree with the body, as on the current path.
        let mismatch = |what: String| reply(400, &rpc_error(rid, -32020, &format!("Header mismatch: {what}")));
        if let Some(m) = h("mcp-method")
            && m != method
        {
            return mismatch(format!("Mcp-Method header value '{m}' does not match body value '{method}'"));
        }
        if let Some(raw) = h("mcp-name") {
            let params = msg.get("params");
            let named = match method {
                "tools/call" | "prompts/get" => params.and_then(|p| p.get("name")).and_then(|v| v.as_str()),
                "resources/read" => params.and_then(|p| p.get("uri")).and_then(|v| v.as_str()),
                _ => None,
            };
            match decode_header(raw) {
                None => return mismatch("Mcp-Name header is not valid Base64".into()),
                Some(v) if Some(v.as_str()) != named => {
                    return mismatch(format!("Mcp-Name header value '{v}' does not match body value '{}'", named.unwrap_or("")));
                }
                _ => {}
            }
        }
        return post_earlier(app, caller, msg, v);
    }
    if id.is_some() {
        let params = msg.get("params");
        let body_version = params.and_then(|p| p.get("_meta")).and_then(|m| m.get("io.modelcontextprotocol/protocolVersion")).and_then(|v| v.as_str());
        let mismatch = |what: String| reply(400, &rpc_error(rid, -32020, &format!("Header mismatch: {what}")));
        let Some(hv) = h("mcp-protocol-version") else { return mismatch("MCP-Protocol-Version header missing".into()) };
        if body_version.is_some_and(|b| b != hv) {
            return mismatch(format!("MCP-Protocol-Version header value '{hv}' does not match body value '{}'", body_version.unwrap_or("")));
        }
        if hv != PROTOCOL {
            return reply(
                400,
                &json!({"jsonrpc": "2.0", "id": rid, "error": {"code": -32022, "message": "Unsupported protocol version", "data": {"supported": [PROTOCOL, oliviadb_mcp::LEGACY_PROTOCOLS[0], oliviadb_mcp::LEGACY_PROTOCOLS[1]], "requested": hv}}}),
            );
        }
        match h("mcp-method") {
            None => return mismatch("Mcp-Method header missing".into()),
            Some(m) if m != method => return mismatch(format!("Mcp-Method header value '{m}' does not match body value '{method}'")),
            _ => {}
        }
        let named = match method {
            "tools/call" | "prompts/get" => params.and_then(|p| p.get("name")).and_then(|v| v.as_str()),
            "resources/read" => params.and_then(|p| p.get("uri")).and_then(|v| v.as_str()),
            _ => None,
        };
        if let Some(n) = named {
            match h("mcp-name").map(decode_header) {
                // Say what the header must hold: the body's value, which the caller already wrote.
                None => {
                    let what = if method == "resources/read" {
                        "resource uri"
                    } else if method == "prompts/get" {
                        "prompt name"
                    } else {
                        "tool name"
                    };
                    return mismatch(format!("Mcp-Name header missing: for {method} it must be the {what} of the body, '{n}'"));
                }
                Some(None) => return mismatch("Mcp-Name header is not valid Base64".into()),
                Some(Some(v)) if v != n => return mismatch(format!("Mcp-Name header value '{v}' does not match body value '{n}'")),
                _ => {}
            }
        }
        if method == "subscriptions/listen" {
            return reply(
                404,
                &rpc_error(rid, -32601, "Method not found: subscriptions/listen is not served over HTTP; watches stream at /v1/watches/{id}/events"),
            );
        }
    }
    let tool = tool_call_label(msg);
    let srv = match session(app, caller) {
        // One POST, one response: no `subscriptions/listen` stream on this transport.
        Ok(s) => s.without_listen(),
        Err(e) => {
            if let Some(t) = tool {
                app.metrics.record_mcp_tool(t, true);
            }
            return reply(403, &rpc_error(rid, -32603, &format!("forbidden: {e}")));
        }
    };
    let out = srv.handle_bytes(msg);
    let Some(id) = id else {
        return notified(msg);
    };
    match out.into_iter().find(|m| m.is_response) {
        Some(m) => {
            if let Some(t) = tool {
                app.metrics.record_mcp_tool(t, mcp_response_is_error(m.error_code, &m.json));
            }
            let status = match m.error_code {
                Some(-32601) => 404,
                Some(-32022) | Some(-32600) | Some(-32602) => 400,
                _ => 200,
            };
            raw_reply(status, m.json)
        }
        None => {
            if let Some(t) = tool {
                app.metrics.record_mcp_tool(t, true);
            }
            reply(500, &rpc_error(id, -32603, "no response"))
        }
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

    fn missing_descriptions(schema: &Value, at: &str, out: &mut Vec<String>) {
        if let Some(props) = schema["properties"].as_object() {
            for (k, v) in props {
                let here = format!("{at}.{k}");
                if v["description"].as_str().is_none_or(str::is_empty) {
                    out.push(here.clone());
                }
                missing_descriptions(&v["items"], &format!("{here}[]"), out);
            }
        }
    }

    #[test]
    fn every_parameter_of_every_tool_has_a_description() {
        let mut missing = Vec::new();
        for t in TOOLS.iter() {
            missing_descriptions(&t.definition()["inputSchema"], t.name, &mut missing);
        }
        for (_, t) in oliviadb_mcp::Server::tool_catalogue() {
            missing_descriptions(&t["inputSchema"], t["name"].as_str().unwrap(), &mut missing);
        }
        assert!(missing.is_empty(), "parameters without a description: {missing:?}");
        for name in ["aggregate_txn", "proposal_submit"] {
            let t = TOOLS.iter().find(|t| t.name == name).unwrap();
            assert!(t.definition().pointer("/inputSchema/properties/ops/items/properties/position/type").is_some(), "{name}: position has no type");
        }
    }

    // ---- the tool table of docs/mcp.md, generated from the code ----

    const TABLE_BEGIN: &str = "<!-- tool-table:begin (generated by the test mcp::tests::tool_table_in_docs; OLIVIADB_BLESS_DOCS=1 rewrites it) -->";
    const TABLE_END: &str = "<!-- tool-table:end -->";

    fn arg_names(schema: &Value) -> String {
        let required: Vec<&str> = schema["required"].as_array().map(|r| r.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        let Some(props) = schema["properties"].as_object() else { return String::new() };
        let mut out = Vec::new();
        for (k, v) in props {
            let star = if required.contains(&k.as_str()) { "*" } else { "" };
            let items = &v["items"];
            if v["type"] == "array" && items["properties"].is_object() {
                out.push(format!("`{k}{star}`[`{}`]", arg_names(items).replace('`', "")));
            } else {
                out.push(format!("`{k}{star}`"));
            }
        }
        out.join(", ")
    }

    fn hints(a: &Value) -> &'static str {
        match (a["readOnlyHint"].as_bool().unwrap_or(false), a["destructiveHint"].as_bool().unwrap_or(false), a["idempotentHint"].as_bool().unwrap_or(false)) {
            (true, _, true) => "read-only, idempotent",
            (true, _, false) => "read-only",
            (false, true, true) => "destructive, idempotent",
            (false, true, false) => "destructive",
            (false, false, true) => "not destructive, idempotent",
            (false, false, false) => "not destructive",
        }
    }

    pub(super) fn tool_table() -> String {
        let mut rows: Vec<(String, String, String, String)> = Vec::new();
        let mut add = |profile: Profile, t: &Value| {
            let p = match profile {
                Profile::Read => "read",
                Profile::Memory => "write",
                Profile::Admin => "admin",
                Profile::MemoryAudit => "memory_audit",
            };
            rows.push((t["name"].as_str().unwrap().to_string(), p.to_string(), arg_names(&t["inputSchema"]), hints(&t["annotations"]).to_string()));
        };
        for (p, t) in oliviadb_mcp::Server::tool_catalogue() {
            add(p, &t);
        }
        for t in TOOLS.iter() {
            add(t.profile, t.definition());
        }
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        rows.dedup_by(|a, b| a.0 == b.0);
        let mut out = format!(
            "{TABLE_BEGIN}\n\n{} tools in all (an asterisk marks a required argument):\n\n| tool | profile | arguments | annotations |\n|---|---|---|---|\n",
            rows.len()
        );
        for (n, p, a, h) in &rows {
            out.push_str(&format!("| `{n}` | {p} | {a} | {h} |\n"));
        }
        out.push_str(&format!("\n{TABLE_END}"));
        out
    }

    #[test]
    fn proposal_submit_and_reorg_are_not_destructive() {
        // Issue 417: with destructiveHint true, hosts ask for confirmation on every call.
        for name in ["proposal_submit", "admin_reorg_start"] {
            let t = TOOLS.iter().find(|t| t.name == name).unwrap();
            assert_eq!(t.definition()["annotations"]["destructiveHint"], false, "{name}");
            assert_eq!(t.definition()["annotations"]["readOnlyHint"], false, "{name}");
        }
        let txn = TOOLS.iter().find(|t| t.name == "aggregate_txn").unwrap();
        assert_eq!(txn.definition()["annotations"]["destructiveHint"], true);
    }

    #[test]
    fn tool_table_in_docs() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../docs/mcp.md");
        let doc = std::fs::read_to_string(path).unwrap();
        let (b, e) = (doc.find("<!-- tool-table:begin").expect("tool-table:begin marker in docs/mcp.md"), doc.find(TABLE_END).expect("tool-table:end marker"));
        let want = tool_table();
        let have = &doc[b..e + TABLE_END.len()];
        if have != want {
            if std::env::var("OLIVIADB_BLESS_DOCS").is_ok() {
                std::fs::write(path, format!("{}{}{}", &doc[..b], want, &doc[e + TABLE_END.len()..])).unwrap();
            } else {
                panic!("the tool table in docs/mcp.md differs from the tools in the code; run this test with OLIVIADB_BLESS_DOCS=1 to rewrite it");
            }
        }
    }
}
