// SPDX-License-Identifier: Apache-2.0
//! The server's configuration file (JSON):
//!
//! ```json
//! {"listen": "0.0.0.0:8443", "dir": "/var/lib/oliviadb",
//!  "tls": {"cert": "server.pem", "key": "server.key"},
//!  "jwt": {"issuer": "https://login.bank", "audience": "https://oliviadb.bank/api",
//!          "jwks_file": "jwks.json", "tenant_claim": "oliviadb_tenant", "default_tenant": null,
//!          "teams_claim": "groups", "attr_claims": {"branch": "branch"}},
//!  "api_keys": [{"id": "dev-2026-q4", "sha256": "<hex>", "tenant": "acme", "principal": "dev-agent",
//!                "profiles": ["read", "memory"], "teams": [], "attrs": {},
//!                "expires": "2026-12-31T00:00:00Z"}],
//!  "audit_log": "audit.jsonl",
//!  "audit_fail": "open",
//!  "schema": "bank.olv", "environment": "production", "cache_mb": 512}
//! ```
//!
//! `jwt.memory_view_teams` (optional, a list of team names): the teams an operator with the
//! `memory_audit` profile may state when viewing the memory of a principal that has no API key
//! (`crate::memory_view`); without it no team can be stated for such a principal.
//! `jwt.jwks_file` is read again on use when a second has passed since it was last read
//! (`crate::auth::JwtConfig::jwks_file`): replace it to rotate or revoke keys.
//! `jwt.jwks_url` instead (not both) fetches the issuer's key set from `https://` (`http://`
//! only to a loopback address) in the background (`crate::auth::RemoteJwks`): `jwks_refresh_s`
//! (3600; used when the response states no freshness), `jwks_min_refresh_s` (30) and
//! `jwks_max_refresh_s` (86400) bound how often it is fetched again, `jwks_max_stale_s` (86400)
//! how long the last good set serves after the last good fetch, `jwks_ca_file` adds trusted CAs.
//! `api_keys` is read again by `SIGHUP` and `POST /v1/admin/reload` (`crate::App::reload_api_keys`).
//! `identities_file` names a second file for `api_keys` and `jwt`, opened anew at each reload.
//!
//! `ephemeral` and `"dir": ":memory:"` (a server for tests): with both, and only then, the data
//! lives in a directory the server makes under the system's temporary directory when it starts
//! and removes when it ends, and no file or directory is synced (`oliviadb_core::vfs::disable_sync`).
//! Each start is an empty store, whatever the previous run wrote. `"dir": ":memory:"` without
//! `"ephemeral": true` (or `--ephemeral` on the command line), and `ephemeral` with a real `dir`
//! or with `dli` databases, are refused at start-up, so that a production configuration cannot
//! end up without durability by a slip; the server logs a warning when it starts this way.
//!
//! `cache_mb` (optional): one block cache of that many MiB for the trees of agent memory,
//! agent state and native aggregates together; without it each tree has 64 MiB of its own.
//!
//! `memtable_mb` (optional): one memtable budget of that many MiB for every tree of the process
//! (the trees of agent memory, state, native aggregates and DL/I databases share one node with
//! `cache_mb`); a tree that holds at least an eighth of its own memtable size flushes early while
//! the trees together hold more. Without it each tree flushes at its own size.
//!
//! `schema` (optional): a schema in the `.olv` language or its JSON form whose access
//! profiles are enforced on data calls (`spec/schema.md` 6), each caller under the
//! profile declared for its principal. `environment`: `production` (default) refuses
//! profiles in observe mode and gives callers without a profile no data; `staging`
//! honours observe mode and lets callers without a profile through, recording each call
//! a profile would have refused in the audit log.
//!
//! `api_keys[].profile` (optional): the name of an access profile of `schema`. The key's
//! principal is the profile's (`principal` may be left out) and, without `scopes`, its scopes
//! are derived from the grants: `read` for a reading grant, `write` for a writing one; `admin`
//! only when `scopes` says it. See `with_key_profiles`.
//!
//! `resp_listen` (optional): the address of the Redis-protocol facade over native
//! aggregates (`crate::resp`, docs/facades.md), with the same TLS and credentials.
//!
//! `native_listen` (optional): the address of the native protocol (`crate::wire`,
//! spec/native-protocol.md; the default port is 7655), with the same TLS and credentials;
//! plain text only on a loopback address unless `native_plaintext_remote` is true (the
//! server then warns at start-up). `native_socket` (optional): a Unix socket path for it;
//! `native_socket_group` (optional): a group id the socket is given to (0660; else 0600).
//! `native_limits` (optional): `{"max_frame", "max_streams", "max_connections",
//! "max_connections_per_address", "max_descriptors", "handshake_timeout_ms", "idle_timeout_ms",
//! "credit_timeout_ms"}`,
//! each optional (spec section 3's defaults; `max_connections_per_address` 256, 0 for none).
//!
//! `http_limits` (optional): `{"max_connections", "max_connections_per_address",
//! "handshake_timeout_ms", "header_timeout_ms", "body_timeout_ms", "idle_timeout_ms",
//! "requests_per_second_per_address", "burst_per_address", "requests_per_second_per_caller",
//! "burst_per_caller", "max_blocking", "blocking_wait_ms"}` of the HTTP listener (the two
//! blocking settings also apply to native REQUEST frames), each
//! optional, defaults in spec/server-limits.md 8 (1024 connections, 256 from one address, 0 for
//! none; 10 s for the TLS handshake and for a request's head, 60 s for its body, 60 s without a
//! request in flight; 20000 requests a second from one address with bursts of 40000, 10000 of
//! one caller with bursts of 20000, 0 for none; 256 requests worked on at a time, a 5 s wait).
//!
//! `shutdown_grace_ms` (optional, default 30000): how long SIGTERM and SIGINT wait for the requests
//! in work before the process exits (`drain`: new requests get 503 `shutting-down`, retryable;
//! a request that may write is waited for without limit).
//!
//! `shutdown_linger_ms` (optional, default 2000): after the requests in work are done, the longest
//! the server goes on answering (503 `shutting-down`) requests that arrive on connections it still
//! holds, so that a client that sent one just before the exit gets an answer, not a dropped
//! connection; it exits earlier when every connection is closed or no request arrived for 0.3 s.
//!
//! `watch_limits` (optional): `{"max_per_principal", "max_total", "max_events", "max_targets",
//! "idle_ms"}` and `stream_limits` (optional): `{"max_total", "max_per_principal"}`, each
//! optional, defaults in spec/server-limits.md (watches 16 per principal, 1024 in all, the
//! latest 1000 events each, 64 entities or paths each, deleted after an hour unread; event
//! streams 8 per principal, 256 in all).
//!
//! `change_interval_ms` (optional, default 250): how often an open change stream (SSE, the
//! native protocol's `/v1/changes` stream) looks for new changes, 10 to 60000.
//!
//! `type_stats_interval_secs` (optional, default 300, 0 turns it off): how often the server
//! counts records and bytes per node type and index (a pass over the state tree) for
//! `/metrics`, the OpenTelemetry meter and `GET /v1/admin/stats/types`; 10 to 86400.
//!
//! `pitr_archive` (optional): `{"baseline": DIR, "out": DIR, "interval_secs": N, "s3": {"url":
//! "s3://BUCKET/PREFIX", "endpoint": URL, "region": R, "allow_http": BOOL}}` (`allow_http`: a
//! plain `http://` endpoint on another host is refused without it): the server seals a recovery cut, ships
//! the log of its three trees to `out` and (with `s3`) uploads it every `interval_secs` (10 to
//! 86400, default 60), as `oliviadb pitr ship` and `--s3` do (`crate::pitr::spawn_archive`).
//! `baseline` is the directory `POST /v1/admin/pitr/begin` made; `out` is new or an archive of
//! that baseline, outside the data directory. `s3` credentials are read from `AWS_ACCESS_KEY_ID`
//! and `AWS_SECRET_ACCESS_KEY` (`AWS_SESSION_TOKEN`). `/metrics` carries
//! `oliviadb_pitr_archive_lag_seconds` and the other `oliviadb_pitr_archive_*` series.
//!
//! `memory_query` (optional): `{"scan_rows", "timeout_ms"}`, the limits every `memory_query`
//! statement and `POST /v1/memory/query` run under: records a scan may read (default 100000,
//! 100 to 10000000) and milliseconds a statement may take (default 10000, 100 to 120000). A
//! statement over either ends with SQLSTATE 54000 or 57014. A statement of one thread
//! (`thread = '...'`) reads that thread's index, which the row limit still counts.
//!
//! `txn_limits` (optional): `{"default_records", "max_records", "max_bytes"}`, each optional
//! (spec/server-limits.md 7: 16 records for `txn scope cross` without `max`, at most 256
//! records and 4 MiB written by one transaction). `cross_txn` (optional, default true): false
//! keeps the server from starting with a service or agent profile that says `txn scope cross`.
//!
//! `mcp_data` (optional, default true): false keeps the server's data (native aggregates, DL/I
//! databases) out of MCP sessions: `POST /mcp` then offers memory and agent state only, while
//! the REST routes and the native protocol still serve the data (docs/mcp.md, "Data of the
//! server").
//!
//! `mcp_tools` (optional): a list of tool groups (`memory`, `memory-core`, `state`, `swarm`);
//! `POST /mcp` then offers only those of the memory, state and swarm tools. An unknown name is
//! an error at start. The REST routes and the native protocol are not concerned.
//!
//! `api_keys[].mcp_data` (optional, default true): false keeps the data tools out of the MCP
//! sessions of that key's principal while the server-wide `mcp_data` stays on (all keys of one
//! principal must agree). Independently, under access profiles a caller whose profile grants
//! nothing, or who has no profile, is not offered the aggregate tools.
//!
//! `proposals` (optional, default true): false switches the proposals routes off (404) and keeps
//! the proposal tools out of MCP; stored proposals stay (docs/proposals.md).
//!
//! `audit_proposal_text` (optional, `"full"` default or `"redacted"`): `redacted` keeps the free
//! text of proposals (reason, decision, error) out of the audit log and writes its length and
//! keyed digest (HMAC-SHA-256) instead, as SQL statement text is kept out (docs/proposals.md).
//!
//! `cdc_sinks` (optional): file sinks of the change stream (`crate::cdc`), each
//! `{"tenant": T, "principal": P, "paths": [...], "file": F, "from": "start"|"now",
//! "interval_ms": 500}`; the principal is one of `api_keys` (its profiles, attributes and
//! access profile apply), the position is kept in `F.position`.
//!
//! `sql` (optional): the SQL projection over the PostgreSQL protocol, `{"listen", "users", ...}`;
//! on while the section is there. The section is kept as it is written and read by the server
//! that serves the projection: `oliviadb-server` reads it as [`crate::sql::SqlConfig`] when it
//! starts (users with `tenant` and `principal` read data described by an OliviaDB schema, users
//! with `psb` data described by a DBD/PSB of the `dli` section; docs/sql.md), and refuses a
//! section it cannot read there.
//!
//! `dli` (optional): DL/I databases served read only over `GET /v1/dli/...` and native route
//! 0x07 (`crate::dli::DliConfig`): `{"store", "library", "databases", "runtime", "views"}`.
//! The server holds their stores exclusively while it runs.
//!
//! `public_url` (optional): the URL the HTTP API is reached at from outside (behind a
//! proxy, a load balancer or a DNS name); default the `listen` address (`http://`, or
//! `https://` with `tls`; `0.0.0.0` as `localhost`). Confirmation links (subject erasure)
//! are `<public_url>/v1/admin/confirmations/<nonce>`. MCP over HTTP also uses its origin
//! (scheme, host and port) to validate browser requests.
//!
//! `models` (optional): the built-in CPU models of the agent memory (embedder, reranker,
//! injection guard, personal-data masker), `crate::models`; without it the lexical embedder.
//!
//! API keys are stored as the hex SHA-256 of the key (`oliviadb-server --hash-key KEY`).

use crate::auth::{ApiKey, AuthConfig, JwtConfig};
use oliviadb_core::retention::{History, MIN_MS, Window};
use oliviadb_mcp::{Identity, Profile};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The bounds of `memory_query.scan_rows` and `memory_query.timeout_ms` (milliseconds).
pub const MEMORY_QUERY_ROWS: (u64, u64) = (100, 10_000_000);
pub const MEMORY_QUERY_TIMEOUT_MS: (u64, u64) = (100, 120_000);

/// The bounds of `change_interval_ms`, in milliseconds.
const CHANGE_INTERVAL_MS: (u64, u64) = (10, 60_000);

pub struct Config {
    pub listen: String,
    /// The URL clients and operators reach the HTTP API at (`public_url`); confirmation
    /// links are made from it.
    pub public_url: String,
    /// The Redis-protocol facade's address, when it is served.
    pub resp_listen: Option<String>,
    /// The native protocol's address and Unix socket, when served; plain text beyond
    /// loopback allowed; its limits.
    pub native_listen: Option<String>,
    pub native_socket: Option<PathBuf>,
    /// The group `native_socket` is given to (mode 0660); none: its owner's alone.
    pub native_socket_group: Option<u32>,
    pub native_plaintext_remote: bool,
    pub native_limits: crate::wire::Limits,
    /// The HTTP listener's connection limits and deadlines (spec `server-limits.md` 8).
    pub http_limits: crate::limits::HttpLimits,
    /// How long a shutdown (SIGTERM, SIGINT) waits for the requests in work before it ends the
    /// ones that only read (`shutdown_grace_ms`, default 30 000; `drain`).
    pub shutdown_grace: std::time::Duration,
    /// The longest a shutdown keeps answering (503 `shutting-down`) requests that arrive after
    /// the requests in work are done, so that none is dropped unanswered (`shutdown_linger_ms`,
    /// default 2 000; `drain::Drain::linger`).
    pub shutdown_linger: std::time::Duration,
    /// Watches and event streams of the HTTP API (spec `server-limits.md`).
    pub watch_limits: oliviadb_mcp::WatchLimits,
    pub stream_limits: crate::StreamLimits,
    /// Transactions (spec `server-limits.md` 7) and the kill switch of `txn scope cross`.
    pub txn_limits: crate::TxnLimits,
    pub cross_txn: bool,
    /// How often per-type statistics are sampled (`type_stats_interval_secs`); zero is off.
    pub type_stats_interval: std::time::Duration,
    /// Whether any `api_keys[]` entry used the deprecated `"profiles"` member instead of `"scopes"`.
    pub uses_deprecated_profiles: bool,
    /// Whether any `api_keys[]` entry used the deprecated `"memory"` scope instead of `"write"`.
    pub uses_deprecated_memory_scope: bool,
    /// `history.dli` names a window, which nothing applies (OliviaDB/oliviadb#1008).
    pub history_dli_ignored: bool,
    /// `pitr_archive` (optional): continuous WAL archiving on a timer.
    pub pitr_archive: Option<crate::pitr::ArchivePlan>,
    /// How often open change streams look for new changes (`change_interval_ms`).
    pub change_interval: std::time::Duration,
    /// The server's data offered to MCP sessions (`mcp_data`, default true).
    pub mcp_data: bool,
    /// The groups of memory, state and swarm tools MCP sessions are offered (`mcp_tools`; all
    /// without it).
    pub mcp_tools: Option<oliviadb_mcp::ToolGroups>,
    /// Principals whose API keys say `"mcp_data": false` (no data tools in their MCP sessions).
    pub mcp_data_off: Vec<(String, String)>,
    /// The proposals routes and tools (`proposals`, default true).
    pub proposals: bool,
    /// `audit_proposal_text: "redacted"`: proposal free text is kept out of the audit log.
    pub audit_proposal_redacted: bool,
    /// The limits of `memory_query` (`memory_query`).
    pub memory_query: oliviadb_sql::exec::Limits,
    pub dir: PathBuf,
    /// `"ephemeral": true`: see [`Config::check_ephemeral`].
    pub ephemeral: bool,
    pub tls: Option<(PathBuf, PathBuf)>,
    pub auth: AuthConfig,
    pub audit_log: Option<PathBuf>,
    /// `audit_fail`: `"open"` (default) or `"closed"`: refuse requests while the audit log cannot be written.
    pub audit_fail_closed: bool,
    /// The schema whose profiles are enforced, and whether this is a staging server.
    pub schema: Option<PathBuf>,
    pub staging: bool,
    /// File sinks of the change stream, with their poll interval.
    pub cdc_sinks: Vec<(crate::cdc::FileSink, std::time::Duration)>,
    /// One block cache for the trees, in bytes (`cache_mb`).
    pub cache_bytes: Option<usize>,
    /// `compression`: how data blocks of tables are stored (`none` or `lz4`); `None`: the
    /// environment variable `OLIVIADB_TABLE_COMPRESSION`, else `none` (see `table_compression`).
    pub compression: Option<oliviadb_core::table::Codec>,
    /// `memtable_mb`: one memtable budget for every tree of the process, in bytes; `None`:
    /// no shared budget (each tree flushes at its own size).
    pub memtable_bytes: Option<usize>,
    /// `recall_index_mb`: the agent memory's recall index budget (spec memory-index.md);
    /// `None`: the memory's default (256 MiB).
    pub recall_index_bytes: Option<usize>,
    /// Where the backup goes that is made before a directory of an earlier version is raised
    /// to this version's format (`upgrade_backup`; default beside `dir`, docs/upgrade-0.5.md).
    pub upgrade_backup: Option<PathBuf>,
    /// How long replaced versions are kept (`history`, spec `server-limits.md` 15).
    pub history: History,
    /// `upgrade_without_backup`: raise it without a backup (dangerous: no way back).
    pub upgrade_without_backup: bool,
    /// `upgrade_format` (or `--upgrade-format`): the operator asks for the memory directory's
    /// format mark to be raised on this start. Without it a directory of an earlier version is
    /// refused, untouched (issue 300).
    pub upgrade_format: bool,
    /// DL/I databases served read only.
    pub dli: Option<crate::dli::DliConfig>,
    /// The `sql` section as written (the SQL projection; read by the server that serves it,
    /// [`crate::sql::SqlConfig::from_json`] for `oliviadb-server`).
    pub sql: Option<Value>,
    /// The built-in models of the agent memory (`models`; `crate::models`).
    pub models: Option<crate::models::ModelsConfig>,
    /// `memory_matching`: write-time matching and recall packing of the agent memory.
    pub memory_matching: MemoryMatching,
}

/// Section label for an entry of `api_keys`, naming both index and `id` when set (#916).
fn key_sect(i: usize, k: &Value) -> String {
    match k["id"].as_str().filter(|s| !s.is_empty()) {
        Some(id) => format!("api_keys[{i}] (id {id:?})"),
        None => format!("api_keys[{i}]"),
    }
}

/// The `api_keys` of a configuration: each key's SHA-256, identity and optional `id` and
/// `expires`; ids are unique (they name keys in the audit log and the metrics).
pub fn parse_api_keys(v: &Value) -> Result<Vec<ApiKey>, String> {
    let mut api_keys = vec![];
    for (i, k) in v.as_array().cloned().unwrap_or_default().into_iter().enumerate() {
        let sect = key_sect(i, &k);
        if let (Some(t), Some(p)) = (k["tenant"].as_str(), k["principal"].as_str()) {
            crate::auth::check_identity(t, p).map_err(|e| format!("{sect}: {e}"))?;
        }
        api_keys.push(ApiKey {
            id: k["id"].as_str().map(String::from),
            expires_ms: match &k["expires"] {
                Value::Null => None,
                e => Some(
                    oliviadb_schema::codec::parse_timestamp(e.as_str().ok_or_else(|| format!("{sect}.expires: an RFC 3339 timestamp"))?)
                        .map_err(|m| format!("{sect}.expires: {m}"))?
                        / 1000,
                ),
            },
            sha256: hex32(k["sha256"].as_str().ok_or_else(|| format!("{sect}.sha256 missing"))?).map_err(|e| format!("{sect}: {e}"))?,
            identity: Identity {
                tenant: k["tenant"].as_str().ok_or_else(|| format!("{sect}.tenant missing"))?.into(),
                principal: k["principal"].as_str().ok_or_else(|| format!("{sect}.principal missing"))?.into(),
                teams: strs(&k["teams"]),
                // `scopes` is the name (issue 257); `profiles` stays as the deprecated alias.
                profiles: {
                    if !k["scopes"].is_null() && !k["profiles"].is_null() {
                        return Err(format!("{sect}: give `scopes` or its deprecated alias `profiles`, not both"));
                    }
                    let list = if k["scopes"].is_null() { &k["profiles"] } else { &k["scopes"] };
                    strs(list).iter().map(|p| profile(p).map_err(|e| format!("{sect}: {e}"))).collect::<Result<_, _>>()?
                },
            },
            attrs: map(&k["attrs"]).into_iter().map(|(a, b)| (a.to_ascii_lowercase(), b)).collect(),
            act_for: strs(&k["act_for"]),
        });
        if let Some(k) = api_keys.last()
            && !k.act_for.is_empty()
            && k.id.is_none()
        {
            return Err(format!("{sect}.act_for needs an id: the audit log names the service"));
        }
    }
    // Key ids name keys in the audit log: one id, one key.
    let mut ids = std::collections::HashSet::new();
    for k in &api_keys {
        if let Some(i) = &k.id
            && !ids.insert(i.clone())
        {
            return Err(format!("api_keys: id {i:?} is given to two keys"));
        }
    }
    Ok(api_keys)
}

fn read_json(path: &Path) -> Result<Value, String> {
    serde_json::from_str(&std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?).map_err(|e| format!("{}: {e}", path.display()))
}

/// `identities_file` (docs/docker.md, "Credentials by reference"): a second file whose members,
/// `api_keys` and/or `jwt` and no others, count as members of the configuration. The path is opened
/// anew at every call, so that a file replaced or a symbolic link repointed (a mounted
/// Kubernetes Secret) is what a reload reads. A member given in both files is refused.
fn with_identities(base: &Path, mut v: Value) -> Result<Value, String> {
    let path = match &v["identities_file"] {
        Value::Null => return Ok(v),
        Value::String(p) => base.join(p),
        _ => return Err("identities_file: a path is required".into()),
    };
    let at = |e: &str| format!("identities_file {}: {e}", path.display());
    let Value::Object(members) = read_json(&path)? else {
        return Err(at("a JSON object is required"));
    };
    if !members.contains_key("api_keys") && !members.contains_key("jwt") {
        return Err(at("neither api_keys nor jwt is in it"));
    }
    let Some(config) = v.as_object_mut() else {
        return Err("the configuration is not a JSON object".into());
    };
    if let Some(name) = members.keys().find(|k| !matches!(k.as_str(), "api_keys" | "jwt")) {
        return Err(at(&format!("unknown member {name:?} (it takes api_keys, jwt)")));
    }
    for (name, value) in members {
        if config.contains_key(&name) {
            return Err(at(&format!("{name} is also in the configuration file")));
        }
        config.insert(name, value);
    }
    Ok(v)
}

/// The API keys and the `jwt` block of the configuration file at `path` and its
/// `identities_file`, for a reload without a restart ([`crate::App::reload_api_keys`]);
/// nothing else is taken from them.
pub fn load_identities(path: &Path) -> Result<(Vec<ApiKey>, Value), String> {
    let base = path.parent().unwrap_or(Path::new("."));
    let v = with_identities(base, read_json(path)?)?;
    // A file whose callers all bring tokens names no keys: that is the empty list, not a
    // file that cannot be read (OliviaDB/oliviadb#1151).
    let listed = match &v["api_keys"] {
        Value::Null if v["jwt"].is_object() => serde_json::json!([]),
        k => k.clone(),
    };
    let keys = serde_json::json!({"api_keys": listed});
    refuse_unknown_keys(&keys)?;
    check_config_types(&keys)?;
    let schema = v["schema"].as_str().map(|p| if Path::new(p).is_absolute() { PathBuf::from(p) } else { base.join(p) });
    Ok((parse_api_keys(&with_key_profiles(&listed, schema.as_deref())?)?, v["jwt"].clone()))
}

/// What a process found in its configuration file when it started, for a reload to say which
/// parts have changed since and wait for a restart. A process that builds its [`crate::App`]
/// later than it starts (the standby of a pair) reads this at its start and hands it to
/// [`crate::App::with_config_read`].
#[derive(Debug, Clone)]
pub struct FileAsRead {
    pub(crate) jwt: Option<Value>,
    pub(crate) sections: Option<serde_json::Map<String, Value>>,
}

impl FileAsRead {
    pub fn read(path: &Path) -> FileAsRead {
        FileAsRead { jwt: load_identities(path).map(|x| x.1).ok(), sections: start_only(path).ok() }
    }
}

/// A `pitr_archive.s3.endpoint` in plain http to another host is refused unless
/// `pitr_archive.s3.allow_http` says the clear text is wanted (`pitr ship --s3-allow-http`).
fn s3_transport(v: &Value) -> Result<(), String> {
    let s3 = &v["pitr_archive"]["s3"];
    let allowed = match &s3["allow_http"] {
        Value::Null => false,
        Value::Bool(b) => *b,
        _ => return Err("pitr_archive.s3.allow_http: true or false".into()),
    };
    if !allowed && s3["endpoint"].as_str().is_some_and(oliviadb_ops::s3::plain_http_elsewhere) {
        return Err(
            "pitr_archive.s3.endpoint: plain http to another host sends the WAL archive in clear text; use https, or set pitr_archive.s3.allow_http to true"
                .into(),
        );
    }
    Ok(())
}

/// The check a reload makes of the file before it takes anything from it.
pub(crate) fn check_transport(path: &Path) -> Result<(), String> {
    s3_transport(&read_json(path)?)
}

/// The members of the configuration that are read at start only, as the file has them now:
/// everything but the keys and `jwt` (which [`load_identities`] gives, merged).
pub(crate) fn start_only(path: &Path) -> Result<serde_json::Map<String, Value>, String> {
    let base = path.parent().unwrap_or(Path::new("."));
    let mut members = match with_identities(base, read_json(path)?)? {
        Value::Object(m) => m,
        _ => Default::default(),
    };
    for k in ["api_keys", "identities_file", "jwt"] {
        members.remove(k);
    }
    Ok(members)
}

/// `api_keys[].profile` (issue 264): the key names its access profile of the schema. The key's
/// `principal` is the profile's (it may be left out; one that disagrees is refused), and a key
/// that gives no `scopes` gets the key scopes the profile's grants need: `read` for a grant
/// that reads, `write` for one that writes or proposes. `admin` is never derived: it stays an
/// explicit scope. A key that gives `scopes` keeps them. A profile the schema does not have,
/// or a key that names one with no `schema` configured, is refused. Keys that name no profile
/// are returned as they are.
pub fn with_key_profiles(keys: &Value, schema: Option<&Path>) -> Result<Value, String> {
    let Some(arr) = keys.as_array() else { return Ok(keys.clone()) };
    if arr.iter().all(|k| k["profile"].is_null()) {
        return Ok(keys.clone());
    }
    let Some(path) = schema else {
        return Err("api_keys[].profile names an access profile, but the configuration has no \"schema\"".into());
    };
    let sc = oliviadb_schema::load_file(path).map_err(|e| format!("schema: {e}"))?;
    let mut out = arr.clone();
    for (i, k) in out.iter_mut().enumerate() {
        let sect = key_sect(i, k);
        let Some(name) = k["profile"].as_str().map(String::from) else {
            if k["profile"].is_null() {
                continue;
            }
            return Err(format!("{sect}.profile: the name of an access profile (a string)"));
        };
        let p = sc.profiles.iter().find(|p| p.name == name).ok_or_else(|| format!("{sect}.profile: the schema has no access profile {name:?}"))?;
        match k["principal"].as_str() {
            Some(x) if x != p.id => {
                return Err(format!("{sect}.profile {name:?} is for {:?}, but the key's principal is {x:?}", p.id));
            }
            _ => k["principal"] = Value::String(p.id.clone()),
        }
        if k["scopes"].is_null() && k["profiles"].is_null() {
            let mut scopes = vec![];
            if p.grants.iter().any(|g| !g.verb.writes()) {
                scopes.push(Value::String("read".into()));
            }
            if p.grants.iter().any(|g| g.verb.writes() || g.propose) {
                scopes.push(Value::String("write".into()));
            }
            k["scopes"] = Value::Array(scopes);
        }
    }
    Ok(Value::Array(out))
}

/// A path made absolute for a comparison: the deepest existing ancestor with symbolic links resolved, then the
/// rest as written (`.` and `..` folded), so that a directory that does not exist yet is placed where it will be.
fn resolve_path(p: &Path) -> PathBuf {
    use std::path::Component;
    let p = std::env::current_dir().map_or_else(|_| p.to_path_buf(), |c| c.join(p));
    let mut head = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                head.pop();
            }
            // A Windows drive alone is that drive's current directory: resolve it with its root.
            Component::Prefix(_) => head.push(c),
            _ => {
                head.push(c);
                if let Ok(x) = std::fs::canonicalize(&head) {
                    head = x;
                }
            }
        }
    }
    head
}

impl Config {
    /// The codec of the tables this process writes and where it came from: `compression` of the
    /// configuration, else `OLIVIADB_TABLE_COMPRESSION` (a value that is no codec is refused,
    /// not taken as `none`), else the default `none`. Sets the process default; the start log
    /// names the result.
    pub fn table_compression(&self) -> Result<(oliviadb_core::table::Codec, &'static str), String> {
        use oliviadb_core::table::Codec;
        let (c, from) = match (self.compression, Codec::from_env()?) {
            (Some(c), _) => (c, "the configuration"),
            (None, Some(c)) => (c, "OLIVIADB_TABLE_COMPRESSION"),
            (None, None) => (Codec::None, "the default"),
        };
        Codec::set_process_default(c);
        Ok((c, from))
    }

    /// The start-up line describing the active table compression codec and its source, plus the
    /// 0.6.0 downgrade warning when lz4 is enabled. Shared by `oliviadb-server`,
    /// `oliviadb-agent-server` and `oliviadb-ha-node` (OliviaDB/oliviadb-enterprise#51).
    pub fn table_compression_line(&self) -> Result<String, String> {
        let (codec, from) = self.table_compression()?;
        Ok(format!(
            "table compression: {} (from {from}){}",
            codec.name(),
            if codec == oliviadb_core::table::Codec::Lz4 {
                "; a tree that holds a format 4 table cannot be opened by 0.6.0 or earlier (docs/upgrade-0.6.md)"
            } else {
                ""
            }
        ))
    }

    /// The node every tree of the process shares: one block cache of `cache_mb` (built once,
    /// not once per store) and one memtable budget of `memtable_mb`, so that a tree flushes
    /// early when the trees together hold more than the budget (`Db` flushes a tree that holds at
    /// least an eighth of its own size while the node is over budget). `None` when neither is
    /// set: each tree then has a cache and a memtable limit of its own. The same node is
    /// returned at every call.
    pub fn process_node(&self) -> Option<std::sync::Arc<oliviadb_core::Node>> {
        static NODE: std::sync::OnceLock<Option<std::sync::Arc<oliviadb_core::Node>>> = std::sync::OnceLock::new();
        NODE.get_or_init(|| {
            if self.cache_bytes.is_none() && self.memtable_bytes.is_none() {
                return None;
            }
            let cache = self.cache_bytes.unwrap_or(oliviadb_core::Options::default().cache_bytes);
            Some(oliviadb_core::Node::new(cache, 1024, self.memtable_bytes.unwrap_or(usize::MAX)))
        })
        .clone()
    }

    /// The access profiles of the configured schema, if any.
    pub fn access_profiles(&self) -> Result<Option<crate::AccessProfiles>, String> {
        let Some(p) = &self.schema else { return Ok(None) };
        load_profiles(p, self.staging)?.with_txn(self.txn_limits.clone(), self.cross_txn).map(Some)
    }
}

/// The access profiles of a schema file (`.olv` text or its JSON form).
pub fn load_profiles(p: &Path, staging: bool) -> Result<crate::AccessProfiles, String> {
    let sc = oliviadb_schema::load_file(p).map_err(|e| format!("schema: {e}"))?;
    crate::AccessProfiles::new(sc, staging)
}

fn profile(s: &str) -> Result<Profile, String> {
    match s {
        "read" => Ok(Profile::Read),
        // `write` is the name of the scope that permits writes (issue 257); `memory` is the
        // deprecated alias.
        "write" | "memory" => Ok(Profile::Memory),
        "admin" => Ok(Profile::Admin),
        "memory_audit" => Ok(Profile::MemoryAudit),
        o => Err(format!("unknown key scope {o} (read, write, memory, admin, memory_audit)")),
    }
}

fn hex32(s: &str) -> Result<[u8; 32], String> {
    if s.len() != 64 {
        return Err("sha256 must be 64 hexadecimal digits".into());
    }
    oliviadb_core::sha256::unhex(s).and_then(|b| b.try_into().ok()).ok_or_else(|| "sha256 is not hexadecimal".to_string())
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
}

fn map(v: &Value) -> std::collections::HashMap<String, String> {
    v.as_object().map(|o| o.iter().filter_map(|(k, x)| x.as_str().map(|s| (k.clone(), s.to_string()))).collect()).unwrap_or_default()
}

/// Refuse a key of an object that no setting reads: a misspelt limit would otherwise look applied
/// while the server runs on its defaults (#377). `section` names the object (empty for the file's top
/// level); a value that is not an object is left to the setting's own check.
/// The `memory_matching` block (OliviaDB/oliviadb#424, #425; docs/agent-memory.md "Settings"):
/// every member is optional and overrides the memory's default (`oliviadb_memory::Config`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MemoryMatching {
    /// `match_threshold`: 0 and up; 1 matches names as 0.5 did (case, spacing and punctuation only), above 1 only the exact alias.
    pub match_threshold: Option<f32>,
    /// `dedupe_cos`: 0 to 1; a candidate of a recall pack more similar than this to a better one is dropped.
    pub dedupe_cos: Option<f32>,
    /// `identity_attrs`: attributes that tell two entities of one name apart.
    pub identity_attrs: Option<Vec<String>>,
    /// `attribute_aliases`: `{"employed_by": "employer"}`, added to the built-in table.
    pub attribute_aliases: Vec<(String, String)>,
    /// `split_large`: show an episode larger than the budget by its best-matching parts.
    pub split_large: Option<bool>,
}

impl MemoryMatching {
    fn parse(v: &Value) -> Result<MemoryMatching, String> {
        if v.is_null() {
            return Ok(MemoryMatching::default());
        }
        if !v.is_object() {
            return Err("memory_matching: an object".into());
        }
        refuse_unknown(v, "memory_matching", &["match_threshold", "dedupe_cos", "identity_attrs", "attribute_aliases", "split_large"])?;
        let unit = |k: &str| -> Result<Option<f32>, String> {
            match &v[k] {
                Value::Null => Ok(None),
                x => x.as_f64().filter(|f| (0.0..=1.0).contains(f)).map(|f| Some(f as f32)).ok_or(format!("memory_matching.{k}: a number from 0 to 1")),
            }
        };
        let identity_attrs = match &v["identity_attrs"] {
            Value::Null => None,
            Value::Array(a) => Some(
                a.iter()
                    .map(|x| x.as_str().filter(|s| !s.trim().is_empty()).map(String::from).ok_or("memory_matching.identity_attrs: a list of attribute names"))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            _ => return Err("memory_matching.identity_attrs: a list of attribute names".into()),
        };
        let attribute_aliases = match &v["attribute_aliases"] {
            Value::Null => vec![],
            Value::Object(o) => o
                .iter()
                .map(|(k, x)| {
                    x.as_str()
                        .filter(|s| !s.trim().is_empty())
                        .map(|t| (k.clone(), t.to_string()))
                        .ok_or(format!("memory_matching.attribute_aliases.{k}: the attribute it means, a string"))
                })
                .collect::<Result<Vec<_>, _>>()?,
            _ => return Err("memory_matching.attribute_aliases: an object {alias: attribute}".into()),
        };
        // An alias is applied once (docs/guide-agent-memory.md): a chain, a cycle or a remap of a built-in
        // canonical name would move or swap facts silently, so they are refused here (issue 609).
        let canon: Vec<(String, String, &str)> =
            attribute_aliases.iter().map(|(k, t)| (oliviadb_memory::canonical_attr(k), oliviadb_memory::canonical_attr(t), k.as_str())).collect();
        for (from, to, k) in &canon {
            if matches!(from.as_str(), "employer" | "location") {
                return Err(format!(
                    "memory_matching.attribute_aliases.{k}: a built-in name of the attribute {from}; its facts cannot be moved to another attribute"
                ));
            }
            if canon.iter().any(|(f2, _, _)| f2 == to && f2 != from) {
                return Err(format!(
                    "memory_matching.attribute_aliases.{k}: its target {to} is itself an alias (a chain or a cycle); map each alias straight to the name to keep"
                ));
            }
        }
        let split_large = match &v["split_large"] {
            Value::Null => None,
            Value::Bool(b) => Some(*b),
            _ => return Err("memory_matching.split_large: true or false".into()),
        };
        // `match_threshold` above 1.0 is allowed: only the exact alias joins (docs/agent-memory.md).
        let match_threshold = match &v["match_threshold"] {
            Value::Null => None,
            x => Some(
                x.as_f64()
                    .filter(|f| f.is_finite() && *f > 0.0)
                    .ok_or("memory_matching.match_threshold: a number above 0 (1 matches case, spacing and punctuation only, above 1 only the exact alias; 0 would join any two names)")?
                    as f32,
            ),
        };
        Ok(MemoryMatching { match_threshold, dedupe_cos: unit("dedupe_cos")?, identity_attrs, attribute_aliases, split_large })
    }

    /// Apply the members that are set.
    pub fn apply(&self, mc: &mut oliviadb_memory::Config) {
        if let Some(t) = self.match_threshold {
            mc.match_threshold = t;
        }
        if let Some(t) = self.dedupe_cos {
            mc.dedupe_cos = t;
        }
        if let Some(a) = &self.identity_attrs {
            mc.identity_attrs = a.clone();
        }
        mc.attribute_aliases = self.attribute_aliases.clone();
        if let Some(b) = self.split_large {
            mc.split_large = b;
        }
    }
}

/// The names the high availability pages use: say where the feature is, not only that the key is
/// unknown (OliviaDB/oliviadb#1108).
fn refuse_ha(v: &Value) -> Result<(), String> {
    match ["ha", "peer_url", "witness"].into_iter().find(|k| v.get(*k).is_some()) {
        Some(k) => Err(format!(
            "{k:?}: high availability is part of OliviaDB Enterprise (https://docs.olivia-db.com/latest/enterprise/); this server does not take this key"
        )),
        None => Ok(()),
    }
}

fn refuse_unknown(v: &Value, section: &str, valid: &[&str]) -> Result<(), String> {
    if let Value::Object(o) = v
        && let Some(k) = o.keys().find(|k| !valid.contains(&k.as_str()))
    {
        let name = if section.is_empty() { format!("{k:?}") } else { format!("{section}.{k}") };
        return Err(format!("{name}: unknown configuration key (valid: {})", valid.join(", ")));
    }
    Ok(())
}

/// `history`: a duration or `all`, or an object with one of these per kind.
fn history(v: Option<&Value>) -> Result<History, String> {
    let window = |name: &str, v: &Value| -> Result<Window, String> {
        let bad = || format!("{name}: a duration of at least 1d (\"30d\", \"12w\") or \"all\"");
        match v.as_str() {
            Some("all") => Ok(Window::All),
            Some(d) => oliviadb_schema::ir::duration_ms(d).filter(|ms| *ms >= MIN_MS).map(Window::Keep).ok_or_else(bad),
            None => Err(bad()),
        }
    };
    let mut h = History::default();
    let Some(v) = v else { return Ok(h) };
    match v {
        Value::Object(o) => {
            for (kind, v) in o {
                let slot = match kind.as_str() {
                    "memory" => &mut h.memory,
                    "state" => &mut h.state,
                    "aggregates" => &mut h.aggregates,
                    "dli" => &mut h.dli,
                    _ => return Err(format!("history.{kind}: unknown; the kinds are memory, state, aggregates and dli")),
                };
                *slot = window(&format!("history.{kind}"), v)?;
            }
        }
        v => h = History::all_kinds(window("history", v)?),
    }
    Ok(h)
}

/// The JSON type a member must have.
#[derive(Clone, Copy)]
enum Ty {
    /// A string that names something (`what`).
    Str(&'static str),
    Bool,
    Obj,
    Arr,
    /// An array of strings.
    Strs,
    /// An object whose values are strings.
    StrMap,
}

/// Refuse a member that is present with a value of the wrong JSON type, `null` included: the setting
/// would otherwise run on its default (`"audit_log": true` started a server with no audit log, #588).
/// The members that read their own value with a bounded range (`cache_mb`, the limits) keep their own messages.
fn check_types(v: &Value, section: &str, table: &[(&str, Ty)]) -> Result<(), String> {
    let Value::Object(o) = v else { return Ok(()) };
    for (k, ty) in table {
        let Some(x) = o.get(*k) else { continue };
        let name = if section.is_empty() { (*k).to_string() } else { format!("{section}.{k}") };
        let (ok, want) = match ty {
            Ty::Str(what) => (x.is_string(), format!("{what} (a string)")),
            Ty::Bool => (x.is_boolean(), "true or false".to_string()),
            Ty::Obj => (x.is_object(), "an object".to_string()),
            Ty::Arr => (x.is_array(), "an array".to_string()),
            Ty::Strs => (x.as_array().is_some_and(|a| a.iter().all(Value::is_string)), "an array of strings".to_string()),
            Ty::StrMap => (x.as_object().is_some_and(|m| m.values().all(Value::is_string)), "an object whose values are strings".to_string()),
        };
        if !ok {
            let got = match x {
                Value::Null => "null".to_string(),
                x => x.to_string().chars().take(40).collect(),
            };
            return Err(format!("{name}: {want} is required, not {got}"));
        }
    }
    Ok(())
}

fn check_config_types(v: &Value) -> Result<(), String> {
    use Ty::*;
    check_types(
        v,
        "",
        &[
            ("listen", Str("an address")),
            ("dir", Str("a directory")),
            ("tls", Obj),
            ("jwt", Obj),
            ("api_keys", Arr),
            ("identities_file", Str("a path")),
            ("audit_log", Str("a path")),
            ("audit_fail", Str("open or closed")),
            ("schema", Str("a path")),
            ("environment", Str("production or staging")),
            ("upgrade_backup", Str("a directory")),
            ("resp_listen", Str("an address")),
            ("native_listen", Str("an address")),
            ("native_socket", Str("a path")),
            ("native_plaintext_remote", Bool),
            ("native_limits", Obj),
            ("http_limits", Obj),
            ("watch_limits", Obj),
            ("stream_limits", Obj),
            ("txn_limits", Obj),
            ("pitr_archive", Obj),
            ("audit_proposal_text", Str("full or redacted")),
            ("cdc_sinks", Arr),
            ("dli", Obj),
            ("public_url", Str("a URL")),
            ("models", Obj),
            ("memory_matching", Obj),
        ],
    )?;
    check_types(&v["tls"], "tls", &[("cert", Str("a path")), ("key", Str("a path"))])?;
    check_types(
        &v["jwt"],
        "jwt",
        &[
            ("issuer", Str("the issuer")),
            ("audience", Str("the audience")),
            ("jwks_file", Str("a path")),
            ("jwks_url", Str("a URL")),
            ("jwks_ca_file", Str("a path")),
            ("tenant_claim", Str("a claim name")),
            ("default_tenant", Str("a tenant")),
            ("teams_claim", Str("a claim name")),
            ("attr_claims", StrMap),
            ("memory_view_teams", Strs),
        ],
    )?;
    for (i, k) in v["api_keys"].as_array().into_iter().flatten().enumerate() {
        let sect = format!("api_keys[{i}]");
        if !k.is_object() {
            return Err(format!("{sect}: an object is required, not {}", k.to_string().chars().take(40).collect::<String>()));
        }
        check_types(
            k,
            &sect,
            &[
                ("id", Str("a key id")),
                ("sha256", Str("a SHA-256 in hex")),
                ("tenant", Str("a tenant")),
                ("principal", Str("a principal")),
                ("profile", Str("a profile name")),
                ("scopes", Strs),
                ("profiles", Strs),
                ("teams", Strs),
                ("attrs", StrMap),
                ("act_for", Strs),
                ("expires", Str("an RFC 3339 timestamp")),
            ],
        )?;
    }
    for (i, k) in v["cdc_sinks"].as_array().into_iter().flatten().enumerate() {
        check_types(
            k,
            &format!("cdc_sinks[{i}]"),
            &[("tenant", Str("a tenant")), ("principal", Str("a principal")), ("paths", Strs), ("file", Str("a path")), ("from", Str("start or now"))],
        )?;
    }
    check_types(
        &v["dli"],
        "dli",
        &[
            ("store", Str("a path")),
            ("library", Str("a path")),
            ("databases", Obj),
            ("runtime", Str("the runtime")),
            ("views", Obj),
            ("randomizers", Obj),
            ("programs", Obj),
            ("mapping", Str("a path")),
        ],
    )?;
    check_types(&v["dli"]["programs"], "dli.programs", &[("unix", Str("a path")), ("grants", Obj)])?;
    Ok(())
}

/// Every key of the configuration file and of each section that is an object (docs above).
/// Every top-level key of a configuration file. A server binary that serves a [`Config`] says
/// for each what it does with it, and tests that over this list.
pub const KEYS: [&str; 46] = [
    "listen",
    "dir",
    "tls",
    "jwt",
    "api_keys",
    "identities_file",
    "audit_log",
    "audit_fail",
    "schema",
    "environment",
    "cache_mb",
    "compression",
    "memtable_mb",
    "recall_index_mb",
    "upgrade_backup",
    "history",
    "upgrade_without_backup",
    "upgrade_format",
    "ephemeral",
    "resp_listen",
    "native_listen",
    "native_socket",
    "native_socket_group",
    "native_plaintext_remote",
    "native_limits",
    "http_limits",
    "shutdown_grace_ms",
    "shutdown_linger_ms",
    "watch_limits",
    "stream_limits",
    "change_interval_ms",
    "type_stats_interval_secs",
    "pitr_archive",
    "memory_query",
    "txn_limits",
    "cross_txn",
    "mcp_data",
    "mcp_tools",
    "proposals",
    "audit_proposal_text",
    "cdc_sinks",
    "sql",
    "dli",
    "public_url",
    "models",
    "memory_matching",
];

fn refuse_unknown_keys(v: &Value) -> Result<(), String> {
    refuse_ha(v)?;
    refuse_unknown(v, "", &KEYS)?;
    refuse_unknown(&v["tls"], "tls", &["cert", "key"])?;
    refuse_unknown(
        &v["jwt"],
        "jwt",
        &[
            "issuer",
            "audience",
            "jwks_file",
            "jwks_url",
            "jwks_refresh_s",
            "jwks_min_refresh_s",
            "jwks_max_refresh_s",
            "jwks_max_stale_s",
            "jwks_ca_file",
            "tenant_claim",
            "default_tenant",
            "teams_claim",
            "attr_claims",
            "memory_view_teams",
        ],
    )?;
    for (i, k) in v["api_keys"].as_array().into_iter().flatten().enumerate() {
        refuse_unknown(
            k,
            &key_sect(i, k),
            &["id", "sha256", "tenant", "principal", "profile", "scopes", "profiles", "teams", "attrs", "expires", "mcp_data", "act_for"],
        )?;
    }
    for k in v["cdc_sinks"].as_array().into_iter().flatten() {
        refuse_unknown(k, "cdc_sinks[]", &["tenant", "principal", "paths", "file", "from", "interval_ms"])?;
    }
    refuse_unknown(
        &v["native_limits"],
        "native_limits",
        &[
            "max_frame",
            "max_streams",
            "max_connections",
            "max_connections_per_address",
            "max_unauthenticated_per_address",
            "max_descriptors",
            "handshake_timeout_ms",
            "idle_timeout_ms",
            "credit_timeout_ms",
        ],
    )?;
    refuse_unknown(
        &v["http_limits"],
        "http_limits",
        &[
            "max_connections",
            "max_connections_per_address",
            "max_unauthenticated_per_address",
            "handshake_timeout_ms",
            "header_timeout_ms",
            "body_timeout_ms",
            "idle_timeout_ms",
            "requests_per_second_per_address",
            "burst_per_address",
            "requests_per_second_per_caller",
            "burst_per_caller",
            "max_blocking",
            "blocking_wait_ms",
        ],
    )?;
    refuse_unknown(&v["watch_limits"], "watch_limits", &["max_per_principal", "max_total", "max_events", "max_targets", "idle_ms"])?;
    refuse_unknown(&v["stream_limits"], "stream_limits", &["max_total", "max_per_principal"])?;
    refuse_unknown(&v["txn_limits"], "txn_limits", &["default_records", "max_records", "max_bytes"])?;
    refuse_unknown(&v["dli"], "dli", &["store", "library", "databases", "runtime", "views", "randomizers", "programs", "mapping"])?;
    refuse_unknown(&v["dli"]["programs"], "dli.programs", &["unix", "unix_group", "lock_timeout_s", "record_prefetch_bytes", "pattern_bytes", "grants"])?;
    Ok(())
}

impl Config {
    /// One deprecation line at server start when any `api_keys[]` entry used the deprecated
    /// `"profiles"` member instead of `"scopes"` (Refs OliviaDB/oliviadb#935).
    pub fn deprecated_profiles_warning(&self, config_path: &Path) -> Option<String> {
        if !self.uses_deprecated_profiles {
            return None;
        }
        let file = if std::env::var("OLIVIADB_AUTH").ok().as_deref() == Some("external") {
            std::env::var("OLIVIADB_AUTH_FILE").unwrap_or_else(|_| "/etc/oliviadb/auth/auth.json".into())
        } else {
            config_path.display().to_string()
        };
        Some(format!("{file}: api_keys uses deprecated member \"profiles\"; rename it to \"scopes\" (docs/upgrade-0.6.md)"))
    }

    /// One deprecation line at server start when any `api_keys[]` entry used the deprecated
    /// `"memory"` scope instead of `"write"` (Refs OliviaDB/oliviadb#975).
    pub fn deprecated_memory_scope_warning(&self, config_path: &Path) -> Option<String> {
        if !self.uses_deprecated_memory_scope {
            return None;
        }
        let file = if std::env::var("OLIVIADB_AUTH").ok().as_deref() == Some("external") {
            std::env::var("OLIVIADB_AUTH_FILE").unwrap_or_else(|_| "/etc/oliviadb/auth/auth.json".into())
        } else {
            config_path.display().to_string()
        };
        Some(format!("{file}: api_keys uses deprecated scope \"memory\"; rename it to \"write\" (docs/upgrade-0.6.md)"))
    }

    /// One line at server start when `history.dli` asks for a release that is not done. It is a
    /// warning in 0.7, because such a configuration started on 0.7.0; 0.8.0 refuses it.
    pub fn history_dli_warning(&self, config_path: &Path) -> Option<String> {
        self.history_dli_ignored.then(|| {
            format!("{}: history.dli has no effect: DL/I databases keep every version; write \"all\" or remove it (0.8.0 refuses it)", config_path.display())
        })
    }

    /// Read a configuration file; relative paths in it are relative to its directory.
    pub fn load(path: &Path) -> Result<Config, String> {
        let base = path.parent().unwrap_or(Path::new("."));
        let v: Value = serde_json::from_str(&std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Self::from_value(base, v)
    }

    /// Parse the server part of an embedded configuration, resolving relative
    /// paths against its original directory. The caller must first consume
    /// its own settings; the server rejects unknown keys as in [Self::load].
    pub fn from_value(base: &Path, v: Value) -> Result<Config, String> {
        let rel = |p: &str| -> PathBuf { if Path::new(p).is_absolute() { PathBuf::from(p) } else { base.join(p) } };
        let mut v = with_identities(base, v)?;
        // `"default_tenant": null` says "no default", as leaving the member out does.
        if let Some(jwt) = v.get_mut("jwt").and_then(Value::as_object_mut)
            && jwt.get("default_tenant").is_some_and(Value::is_null)
        {
            jwt.remove("default_tenant");
        }
        refuse_unknown_keys(&v)?;
        check_config_types(&v)?;
        let s = |k: &str| v[k].as_str().map(String::from);
        let tls = match &v["tls"] {
            Value::Object(t) => Some((
                rel(t.get("cert").and_then(|x| x.as_str()).ok_or("tls.cert missing")?),
                rel(t.get("key").and_then(|x| x.as_str()).ok_or("tls.key missing")?),
            )),
            _ => None,
        };
        let jwt = match &v["jwt"] {
            Value::Object(_) => {
                let j = &v["jwt"];
                let attr_claims = match j.get("attr_claims") {
                    None => Default::default(),
                    Some(v) if v.as_object().is_some_and(|o| o.values().all(Value::is_string)) => map(v),
                    Some(_) => return Err("jwt.attr_claims: expected an object mapping claim names to attribute names (strings)".into()),
                };
                let secs = |k: &str, default: u64| -> Result<std::time::Duration, String> {
                    match &j[k] {
                        Value::Null => Ok(std::time::Duration::from_secs(default)),
                        n => n.as_u64().filter(|&n| n >= 1).map(std::time::Duration::from_secs).ok_or(format!("jwt.{k}: a number of seconds from 1")),
                    }
                };
                let (jwks_file, jwks, jwks_remote) = match (j["jwks_file"].as_str(), j["jwks_url"].as_str()) {
                    (Some(_), Some(_)) => return Err("jwt: give jwks_file or jwks_url, not both".into()),
                    (None, None) => return Err("jwt.jwks_file or jwt.jwks_url missing".into()),
                    (Some(f), None) => {
                        let jwks_file = rel(f);
                        let named = |e: String| format!("jwt.jwks_file {}: {e}", jwks_file.display());
                        let text = std::fs::read_to_string(&jwks_file).map_err(|e| named(e.to_string()))?;
                        let jwks: Value = serde_json::from_str(&text).map_err(|e| named(e.to_string()))?;
                        (Some(jwks_file), jwks, None)
                    }
                    (None, Some(u)) => {
                        crate::models_external::check_fetch_url(u).map_err(|e| format!("jwt.jwks_url {e}"))?;
                        let (refresh, min, max, stale) = (
                            secs("jwks_refresh_s", 3600)?,
                            secs("jwks_min_refresh_s", 30)?,
                            secs("jwks_max_refresh_s", 86400)?,
                            secs("jwks_max_stale_s", 86400)?,
                        );
                        if min > max {
                            return Err("jwt: jwks_min_refresh_s is more than jwks_max_refresh_s".into());
                        }
                        let ca = j["jwks_ca_file"].as_str().map(&rel);
                        (None, Value::Null, Some(Arc::new(crate::auth::RemoteJwks::new(u.to_string(), ca, refresh, min, max, stale))))
                    }
                };
                Some(JwtConfig {
                    issuer: j["issuer"].as_str().ok_or("jwt.issuer missing")?.into(),
                    audience: j["audience"].as_str().ok_or("jwt.audience missing")?.into(),
                    jwks,
                    tenant_claim: j["tenant_claim"].as_str().unwrap_or("oliviadb_tenant").into(),
                    default_tenant: j["default_tenant"].as_str().map(String::from),
                    teams_claim: j["teams_claim"].as_str().unwrap_or("groups").into(),
                    attr_claims,
                    jwks_file,
                    jwks_cache: Default::default(),
                    jwks_remote,
                    view_teams: j["memory_view_teams"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default(),
                })
            }
            _ => None,
        };
        let uses_deprecated_profiles = v["api_keys"].as_array().is_some_and(|a| a.iter().any(|k| !k["profiles"].is_null()));
        let uses_deprecated_memory_scope = v["api_keys"]
            .as_array()
            .is_some_and(|a| a.iter().any(|k| strs(&k["scopes"]).iter().any(|s| s == "memory") || strs(&k["profiles"]).iter().any(|s| s == "memory")));
        let api_keys = parse_api_keys(&with_key_profiles(&v["api_keys"], s("schema").map(|p| rel(&p)).as_deref())?)?;
        let mut cdc_sinks = vec![];
        for s in v["cdc_sinks"].as_array().cloned().unwrap_or_default() {
            let (t, p) = (s["tenant"].as_str().unwrap_or(""), s["principal"].as_str().unwrap_or(""));
            let k = api_keys
                .iter()
                .find(|k: &&ApiKey| k.identity.tenant == t && k.identity.principal == p)
                .ok_or_else(|| format!("cdc_sinks: no api key for tenant {t:?} principal {p:?}"))?;
            let caller = crate::auth::Caller { identity: k.identity.clone(), user: None, attrs: k.attrs.clone(), method: "sink", key_id: None };
            let file = rel(s["file"].as_str().ok_or("cdc_sinks[].file missing")?);
            let from = s["from"].as_str().unwrap_or("start");
            if from != "start" && from != "now" {
                return Err(format!("cdc_sinks[].from {from:?}: start or now"));
            }
            let interval = std::time::Duration::from_millis(s["interval_ms"].as_u64().unwrap_or(500).max(10));
            cdc_sinks.push((crate::cdc::FileSink::new(caller, strs(&s["paths"]), file, from), interval));
        }
        let cache_bytes = match &v["cache_mb"] {
            Value::Null => None,
            c => Some(c.as_u64().filter(|&m| (1..=1 << 20).contains(&m)).ok_or("cache_mb: a number of MiB from 1")? as usize * (1 << 20)),
        };
        let compression = match &v["compression"] {
            Value::Null => None,
            c => {
                Some(oliviadb_core::table::Codec::parse_named(c.as_str().ok_or("compression: \"none\" or \"lz4\"")?).map_err(|e| format!("compression: {e}"))?)
            }
        };
        let memtable_bytes = match &v["memtable_mb"] {
            Value::Null => None,
            c => Some(c.as_u64().filter(|&m| (1..=1 << 20).contains(&m)).ok_or("memtable_mb: a number of MiB from 1")? as usize * (1 << 20)),
        };
        let recall_index_bytes = match &v["recall_index_mb"] {
            Value::Null => None,
            c => Some(c.as_u64().filter(|&m| (1..=1 << 20).contains(&m)).ok_or("recall_index_mb: a number of MiB from 1")? as usize * (1 << 20)),
        };
        let upgrade_without_backup = match &v["upgrade_without_backup"] {
            Value::Null => false,
            Value::Bool(b) => *b,
            _ => return Err("upgrade_without_backup: true or false".into()),
        };
        let upgrade_format = match &v["upgrade_format"] {
            Value::Null => false,
            Value::Bool(b) => *b,
            _ => return Err("upgrade_format: true or false".into()),
        };
        if upgrade_without_backup && !v["upgrade_backup"].is_null() {
            return Err("upgrade_backup and upgrade_without_backup exclude each other".into());
        }
        let mut native_limits = crate::wire::Limits::default();
        if let Some(l) = v.get("native_limits").filter(|l| !l.is_null()) {
            let n = |k: &str| -> Result<Option<u64>, String> {
                match &l[k] {
                    Value::Null => Ok(None),
                    x => x.as_u64().filter(|&n| n > 0).map(Some).ok_or_else(|| format!("native_limits.{k}: a positive number")),
                }
            };
            if let Some(x) = n("max_frame")? {
                native_limits.max_frame = u32::try_from(x).ok().filter(|&f| f >= 4096).ok_or("native_limits.max_frame: 4096 to 4294967295")?;
            }
            if let Some(x) = n("max_streams")? {
                native_limits.max_streams = x as usize;
            }
            if let Some(x) = n("max_connections")? {
                native_limits.max_connections = x as usize;
            }
            match &l["max_connections_per_address"] {
                Value::Null => {}
                x => {
                    native_limits.max_connections_per_address =
                        x.as_u64().ok_or("native_limits.max_connections_per_address: a number, 0 for no limit")? as usize
                }
            }
            match &l["max_unauthenticated_per_address"] {
                Value::Null => {}
                x => {
                    native_limits.max_unauthenticated_per_address =
                        x.as_u64().ok_or("native_limits.max_unauthenticated_per_address: a number, 0 for no limit")? as usize
                }
            }
            if let Some(x) = n("max_descriptors")? {
                native_limits.max_descriptors = x as usize;
            }
            if let Some(x) = n("handshake_timeout_ms")? {
                native_limits.handshake_timeout = std::time::Duration::from_millis(x);
            }
            if let Some(x) = n("idle_timeout_ms")? {
                native_limits.idle_timeout = std::time::Duration::from_millis(x);
            }
            if let Some(x) = n("credit_timeout_ms")? {
                native_limits.credit_timeout = std::time::Duration::from_millis(x);
            }
        }
        let pos = |o: &Value, sect: &str, k: &str| -> Result<Option<u64>, String> {
            match &o[k] {
                Value::Null => Ok(None),
                x => x.as_u64().filter(|&n| n > 0).map(Some).ok_or_else(|| format!("{sect}.{k}: a positive number")),
            }
        };
        let mut http_limits = crate::limits::HttpLimits::default();
        if let Some(l) = v.get("http_limits").filter(|l| !l.is_null()) {
            let ms = |k: &str| -> Result<Option<std::time::Duration>, String> { Ok(pos(l, "http_limits", k)?.map(std::time::Duration::from_millis)) };
            if let Some(x) = pos(l, "http_limits", "max_connections")? {
                http_limits.max_connections = x as usize;
            }
            match &l["max_connections_per_address"] {
                Value::Null => {}
                x => http_limits.max_connections_per_address = x.as_u64().ok_or("http_limits.max_connections_per_address: a number, 0 for no limit")? as usize,
            }
            match &l["max_unauthenticated_per_address"] {
                Value::Null => {}
                x => {
                    http_limits.max_unauthenticated_per_address =
                        x.as_u64().ok_or("http_limits.max_unauthenticated_per_address: a number, 0 for no limit")? as usize
                }
            }
            if let Some(d) = ms("handshake_timeout_ms")? {
                http_limits.handshake_timeout = d;
            }
            if let Some(d) = ms("header_timeout_ms")? {
                http_limits.header_timeout = d;
            }
            if let Some(d) = ms("body_timeout_ms")? {
                http_limits.body_timeout = d;
            }
            if let Some(d) = ms("idle_timeout_ms")? {
                http_limits.idle_timeout = d;
            }
            // Rates: 0 switches a limit off.
            let num = |k: &str| -> Result<Option<u32>, String> {
                match &l[k] {
                    Value::Null => Ok(None),
                    x => x
                        .as_u64()
                        .filter(|n| *n <= u32::MAX as u64)
                        .map(|n| Some(n as u32))
                        .ok_or_else(|| format!("http_limits.{k}: a whole number, 0 for no limit")),
                }
            };
            if let Some(x) = num("requests_per_second_per_address")? {
                http_limits.rate_per_address.per_second = x;
            }
            if let Some(x) = num("burst_per_address")? {
                http_limits.rate_per_address.burst = x;
            }
            if let Some(x) = num("requests_per_second_per_caller")? {
                http_limits.rate_per_caller.per_second = x;
            }
            if let Some(x) = num("burst_per_caller")? {
                http_limits.rate_per_caller.burst = x;
            }
            if let Some(x) = pos(l, "http_limits", "max_blocking")? {
                http_limits.max_blocking = x as usize;
            }
            if let Some(d) = ms("blocking_wait_ms")? {
                http_limits.blocking_wait = d;
            }
        }
        let mut watch_limits = oliviadb_mcp::WatchLimits::default();
        if let Some(l) = v.get("watch_limits").filter(|l| !l.is_null()) {
            if let Some(x) = pos(l, "watch_limits", "max_per_principal")? {
                watch_limits.max_per_principal = x as usize;
            }
            if let Some(x) = pos(l, "watch_limits", "max_total")? {
                watch_limits.max_total = x as usize;
            }
            if let Some(x) = pos(l, "watch_limits", "max_events")? {
                watch_limits.max_events = x as usize;
            }
            if let Some(x) = pos(l, "watch_limits", "max_targets")? {
                watch_limits.max_targets = x as usize;
            }
            if let Some(x) = pos(l, "watch_limits", "idle_ms")? {
                watch_limits.idle = std::time::Duration::from_millis(x);
            }
        }
        let mut stream_limits = crate::StreamLimits::default();
        if let Some(l) = v.get("stream_limits").filter(|l| !l.is_null()) {
            if let Some(x) = pos(l, "stream_limits", "max_total")? {
                stream_limits.max_total = x as usize;
            }
            if let Some(x) = pos(l, "stream_limits", "max_per_principal")? {
                stream_limits.max_per_principal = x as usize;
            }
        }
        let mut txn_limits = crate::TxnLimits::default();
        if let Some(l) = v.get("txn_limits").filter(|l| !l.is_null()) {
            let default_records = pos(l, "txn_limits", "default_records")?;
            if let Some(x) = default_records {
                txn_limits.default_records = u32::try_from(x).map_err(|_| "txn_limits.default_records: too large".to_string())?;
            }
            if let Some(x) = pos(l, "txn_limits", "max_records")? {
                txn_limits.max_records = u32::try_from(x).map_err(|_| "txn_limits.max_records: too large".to_string())?;
            }
            if let Some(x) = pos(l, "txn_limits", "max_bytes")? {
                txn_limits.max_bytes = x as usize;
            }
            // A lower ceiling alone lowers the default with it; only a default that was
            // written can be over the ceiling.
            if default_records.is_none() {
                txn_limits.default_records = txn_limits.default_records.min(txn_limits.max_records);
            }
            if txn_limits.default_records > txn_limits.max_records {
                return Err(format!("txn_limits: default_records ({}) is over max_records ({})", txn_limits.default_records, txn_limits.max_records));
            }
        }
        let change_interval = match &v["change_interval_ms"] {
            Value::Null => std::time::Duration::from_millis(250),
            x => std::time::Duration::from_millis(
                x.as_u64()
                    .filter(|n| (CHANGE_INTERVAL_MS.0..=CHANGE_INTERVAL_MS.1).contains(n))
                    .ok_or_else(|| format!("change_interval_ms: a whole number of milliseconds, {} to {}", CHANGE_INTERVAL_MS.0, CHANGE_INTERVAL_MS.1))?,
            ),
        };
        let type_stats_interval = match &v["type_stats_interval_secs"] {
            Value::Null => std::time::Duration::from_secs(300),
            x => std::time::Duration::from_secs(
                x.as_u64()
                    .filter(|n| *n == 0 || (10..=86_400).contains(n))
                    .ok_or("type_stats_interval_secs: 0 (off) or a whole number of seconds, 10 to 86400")?,
            ),
        };
        let pitr_archive = match &v["pitr_archive"] {
            Value::Null => None,
            Value::Object(o) => {
                refuse_unknown(&v["pitr_archive"], "pitr_archive", &["baseline", "out", "interval_secs", "s3"])?;
                let dir = |k: &str| o.get(k).and_then(Value::as_str).filter(|p| !p.is_empty()).map(rel).ok_or_else(|| format!("pitr_archive.{k}: a directory"));
                let interval = match o.get("interval_secs") {
                    None => 60,
                    Some(x) => x.as_u64().filter(|n| (10..=86_400).contains(n)).ok_or("pitr_archive.interval_secs: a whole number of seconds, 10 to 86400")?,
                };
                let s3 = match o.get("s3") {
                    None | Some(Value::Null) => None,
                    Some(Value::Object(m)) => {
                        refuse_unknown(&v["pitr_archive"]["s3"], "pitr_archive.s3", &["url", "endpoint", "region", "allow_http"])?;
                        s3_transport(&v)?;
                        let t = |k: &str| m.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                        if !t("url").starts_with("s3://") {
                            return Err("pitr_archive.s3.url: s3://BUCKET[/PREFIX]".into());
                        }
                        Some((t("url"), t("endpoint"), t("region")))
                    }
                    Some(_) => return Err("pitr_archive.s3: an object".into()),
                };
                let plan = crate::pitr::ArchivePlan { baseline: dir("baseline")?, out: dir("out")?, interval: std::time::Duration::from_secs(interval), s3 };
                // runbooks/pitr.md: the archive and the baseline are on separate storage, outside the server directory
                // (issue 594, #950; `POST /v1/admin/pitr/begin` refuses the same). Refuse both paths inside `dir`
                // and paths that contain `dir`.
                if let Some(server_dir) = v["dir"].as_str().filter(|d| *d != MEMORY_DIR).map(rel) {
                    let server_dir = resolve_path(&server_dir);
                    for (k, p) in [("baseline", &plan.baseline), ("out", &plan.out)] {
                        let resolved = resolve_path(p);
                        if resolved.starts_with(&server_dir) || server_dir.starts_with(&resolved) {
                            return Err(format!("pitr_archive.{k}: must be outside the server directory (neither inside nor containing it)"));
                        }
                    }
                }
                Some(plan)
            }
            _ => return Err("pitr_archive: an object".into()),
        };
        let memory_query = {
            let m = &v["memory_query"];
            if let Value::Object(o) = m
                && let Some(k) = o.keys().find(|k| !matches!(k.as_str(), "scan_rows" | "timeout_ms"))
            {
                return Err(format!("memory_query.{k}: unknown (scan_rows, timeout_ms)"));
            } else if !matches!(m, Value::Object(_) | Value::Null) {
                return Err("memory_query: an object {scan_rows, timeout_ms}".into());
            }
            let bounded = |name: &str, default: u64, (lo, hi): (u64, u64)| match &m[name] {
                Value::Null => Ok(default),
                x => x.as_u64().filter(|n| (lo..=hi).contains(n)).ok_or_else(|| format!("memory_query.{name}: a whole number from {lo} to {hi}")),
            };
            oliviadb_sql::exec::Limits {
                scan_rows: Some(bounded("scan_rows", oliviadb_sql::memsql::DEFAULT_SCAN_ROWS, MEMORY_QUERY_ROWS)?),
                timeout_ms: Some(bounded("timeout_ms", oliviadb_sql::memsql::DEFAULT_TIMEOUT_MS, MEMORY_QUERY_TIMEOUT_MS)?),
            }
        };
        let cross_txn = match &v["cross_txn"] {
            Value::Null => true,
            Value::Bool(b) => *b,
            _ => return Err("cross_txn: true or false".into()),
        };
        let mcp_data = match &v["mcp_data"] {
            Value::Null => true,
            Value::Bool(b) => *b,
            _ => return Err("mcp_data: true or false".into()),
        };
        let mcp_tools = match &v["mcp_tools"] {
            Value::Null => None,
            list => {
                let names = list.as_array().and_then(|a| a.iter().map(Value::as_str).collect::<Option<Vec<_>>>());
                let names = names.ok_or("mcp_tools: a list of tool group names")?;
                Some(oliviadb_mcp::ToolGroups::parse(names).map_err(|e| format!("mcp_tools: {e}"))?)
            }
        };
        // A key's `mcp_data: false` keeps the data tools out of its MCP sessions. Keys of one
        // principal share its sessions' tool list, so they must agree.
        let mut mcp_data_off: Vec<(String, String)> = vec![];
        {
            let mut seen: std::collections::HashMap<(String, String), bool> = Default::default();
            for k in v["api_keys"].as_array().cloned().unwrap_or_default() {
                let on = match &k["mcp_data"] {
                    Value::Null => true,
                    Value::Bool(b) => *b,
                    _ => return Err("api_keys[].mcp_data: true or false".into()),
                };
                let who = (k["tenant"].as_str().unwrap_or("").to_string(), k["principal"].as_str().unwrap_or("").to_string());
                if seen.insert(who.clone(), on).is_some_and(|p| p != on) {
                    return Err(format!("api_keys: the keys of principal {:?} (tenant {:?}) disagree on mcp_data", who.1, who.0));
                }
                if !on && !mcp_data_off.contains(&who) {
                    mcp_data_off.push(who);
                }
            }
        }
        let proposals = match &v["proposals"] {
            Value::Null => true,
            Value::Bool(b) => *b,
            _ => return Err("proposals: true or false".into()),
        };
        let audit_proposal_redacted = match &v["audit_proposal_text"] {
            Value::Null => false,
            Value::String(t) if t == "full" => false,
            Value::String(t) if t == "redacted" => true,
            _ => return Err("audit_proposal_text: \"full\" or \"redacted\"".into()),
        };
        let dli = match &v["dli"] {
            Value::Null => None,
            d => Some(crate::dli::DliConfig::from_json(d, &|p| rel(p))?),
        };
        let sql = match &v["sql"] {
            Value::Null => None,
            q @ Value::Object(_) => Some(q.clone()),
            _ => return Err("sql: an object is required".into()),
        };
        let c = Config {
            models: crate::models::ModelsConfig::parse(&v["models"], base)?,
            memory_matching: MemoryMatching::parse(&v["memory_matching"])?,
            dli,
            sql,
            native_listen: s("native_listen"),
            native_socket: s("native_socket").map(|p| rel(&p)),
            native_socket_group: group_id(&v["native_socket_group"], "native_socket_group")?,
            native_plaintext_remote: v["native_plaintext_remote"].as_bool().unwrap_or(false),
            native_limits,
            http_limits,
            shutdown_grace: std::time::Duration::from_millis(match &v["shutdown_grace_ms"] {
                Value::Null => 30_000,
                x => x.as_u64().ok_or("shutdown_grace_ms: a number of milliseconds")?,
            }),
            shutdown_linger: std::time::Duration::from_millis(match &v["shutdown_linger_ms"] {
                Value::Null => 2_000,
                x => x.as_u64().ok_or("shutdown_linger_ms: a number of milliseconds")?,
            }),
            watch_limits,
            stream_limits,
            txn_limits,
            cross_txn,
            change_interval,
            type_stats_interval,
            pitr_archive,
            uses_deprecated_profiles,
            uses_deprecated_memory_scope,
            history_dli_ignored: v["history"]["dli"].as_str().is_some_and(|w| w != "all"),
            mcp_data,
            mcp_data_off,
            mcp_tools,
            proposals,
            audit_proposal_redacted,
            memory_query,
            cache_bytes,
            compression,
            memtable_bytes,
            recall_index_bytes,
            upgrade_backup: s("upgrade_backup").map(|p| rel(&p)),
            history: history(v.get("history"))?,
            upgrade_without_backup,
            upgrade_format,
            cdc_sinks,
            public_url: match s("public_url") {
                Some(u) if u.starts_with("https://") || u.starts_with("http://") => u.trim_end_matches('/').to_string(),
                Some(u) => return Err(format!("public_url {u:?}: an http:// or https:// URL")),
                None => default_public_url(&s("listen").unwrap_or_else(|| "127.0.0.1:8080".into()), tls.is_some()),
            },
            listen: s("listen").unwrap_or_else(|| "127.0.0.1:8080".into()),
            resp_listen: s("resp_listen"),
            dir: match s("dir").ok_or("dir missing")? {
                d if d == MEMORY_DIR => PathBuf::from(MEMORY_DIR),
                d => rel(&d),
            },
            ephemeral: match &v["ephemeral"] {
                Value::Null => false,
                Value::Bool(b) => *b,
                _ => return Err("ephemeral: true or false".into()),
            },
            tls,
            auth: AuthConfig { jwt, api_keys },
            // "stdout" is standard output, not a file of that name (which "./stdout" still is).
            audit_log: s("audit_log").map(|p| if p == "stdout" { PathBuf::from(p) } else { rel(&p) }),
            audit_fail_closed: match s("audit_fail").as_deref() {
                None | Some("open") => false,
                Some("closed") => true,
                Some(o) => return Err(format!("audit_fail {o:?}: open or closed")),
            },
            schema: s("schema").map(|p| rel(&p)),
            staging: match s("environment").as_deref() {
                None | Some("production") => false,
                Some("staging") => true,
                Some(o) => return Err(format!("environment {o:?}: production or staging")),
            },
        };
        let mut c = c;
        // Profiles `for program` hold for the DL/I programs of this server too.
        if let Some(path) = &c.schema
            && let Some(programs) = c.dli.as_mut().and_then(|d| d.programs.as_mut())
        {
            let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let sc = oliviadb_schema::load(&text).map_err(|d| oliviadb_schema::report(&path.display().to_string(), &d))?;
            if sc.profiles.iter().any(|p| p.kind == oliviadb_schema::ir::PrincipalKind::Program) {
                programs.profiles = Some(sc);
                programs.staging = c.staging;
            }
        }
        refuse_unix_only(&c, cfg!(unix))?;
        Ok(c)
    }
}

/// The `dir` that asks for an ephemeral store (see `ephemeral`).
pub const MEMORY_DIR: &str = ":memory:";

impl Config {
    /// The rules of the ephemeral mode, which the server applies before it opens anything:
    /// `flag` is `--ephemeral` of the command line. `Ok(true)`: run on a temporary store, no
    /// syncs. The mode needs both the explicit switch and `"dir": ":memory:"`, so neither a
    /// configuration copied from a test into production nor a real directory with the switch
    /// left on can lose data silently.
    pub fn check_ephemeral(&mut self, flag: bool) -> Result<bool, String> {
        let on = self.ephemeral || flag;
        let memory = self.dir == Path::new(MEMORY_DIR);
        if memory && !on {
            return Err("dir \":memory:\" is an ephemeral store, thrown away when the server ends, with no syncs: it needs \"ephemeral\": true in the configuration (or --ephemeral); production data needs a real dir".into());
        }
        if on && !memory {
            return Err(format!("ephemeral is for \"dir\": \":memory:\" only, not {}: it would turn syncs off for data meant to stay", self.dir.display()));
        }
        if on && self.dli.is_some() {
            return Err("ephemeral cannot be combined with dli: the DL/I databases are data sets that stay".into());
        }
        self.ephemeral = on;
        Ok(on)
    }
}

impl Config {
    /// The rules of the test-only fault hooks (docs/test-hooks.md), which the server applies
    /// before it opens anything. `flag` is `--test-hooks` of the command line; there is no
    /// setting for it in a configuration file. Without the flag: `Ok(false)`. With it: a build
    /// with the cargo feature `test-hooks` and an ephemeral store are both required, so a
    /// production build, a production configuration or a server with data that stays cannot have
    /// them, and the refusal says why.
    pub fn check_test_hooks(&self, flag: bool, ephemeral: bool) -> Result<bool, String> {
        if !flag {
            return Ok(false);
        }
        if !cfg!(feature = "test-hooks") {
            return Err("--test-hooks: this build has no test hooks (they are the cargo feature `test-hooks` of oliviadb-server, which images and release binaries are built without)".into());
        }
        if !ephemeral {
            return Err("--test-hooks needs an ephemeral store (\"dir\": \":memory:\" with --ephemeral): the hooks lose answers and refuse requests on purpose, which a server with data that stays must never do".into());
        }
        Ok(true)
    }
}

/// The HTTP API's URL when `public_url` is not configured: the listen address with the
/// scheme TLS gives, an unspecified host (`0.0.0.0`, `[::]`) as `localhost`.
fn default_public_url(listen: &str, tls: bool) -> String {
    let scheme = if tls { "https" } else { "http" };
    let (host, port) = listen.rsplit_once(':').unwrap_or((listen, ""));
    let host = if host == "0.0.0.0" || host == "[::]" || host.is_empty() { "localhost" } else { host };
    if port.is_empty() { format!("{scheme}://{host}") } else { format!("{scheme}://{host}:{port}") }
}

/// A numeric group id, or none. `u32::MAX` means "do not change" to `chown`, so it is refused.
pub(crate) fn group_id(v: &Value, name: &str) -> Result<Option<u32>, String> {
    if v.is_null() {
        return Ok(None);
    }
    v.as_u64().filter(|g| *g < u64::from(u32::MAX)).map(|g| Some(g as u32)).ok_or_else(|| format!("{name}: a numeric group id is required, not {v}"))
}

/// Settings that need Unix sockets (`native_socket`, `dli.programs.unix`): refused where
/// there are none (`unix` false: Windows), so a configuration never asks for a listener that
/// silently is not there.
fn refuse_unix_only(c: &Config, unix: bool) -> Result<(), String> {
    if unix {
        return Ok(());
    }
    let mut set = vec![];
    if c.native_socket.is_some() {
        set.push("native_socket");
    }
    if c.dli.as_ref().and_then(|d| d.programs.as_ref()).is_some_and(|p| p.unix.is_some()) {
        set.push("dli.programs.unix");
    }
    if set.is_empty() {
        return Ok(());
    }
    Err(format!("{}: Unix sockets, which this platform does not have; use native_listen (TCP) instead", set.join(", ")))
}

#[cfg(test)]
mod tests {
    /// A member the identities file does not take is named as that, also when the
    /// configuration file has a member of the same name (OliviaDB/oliviadb#916).
    #[test]
    fn identities_file_unknown_member() {
        let d = std::env::temp_dir().join(format!("oliviadb-identities-member-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("ids.json"), r#"{"api_keys": [], "tls": {}}"#).unwrap();
        for config in [serde_json::json!({"identities_file": "ids.json", "tls": {}}), serde_json::json!({"identities_file": "ids.json"})] {
            let e = with_identities(&d, config).unwrap_err();
            assert!(e.ends_with("unknown member \"tls\" (it takes api_keys, jwt)"), "{e}");
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn history_setting() {
        let h = |v: serde_json::Value| history(Some(&v));
        let days = |n: u64| Window::Keep(n * MIN_MS);
        assert_eq!(history(None), Ok(History::default()));
        assert_eq!(h(serde_json::json!("7d")), Ok(History::all_kinds(days(7))));
        assert_eq!(h(serde_json::json!("all")), Ok(History::all_kinds(Window::All)));
        assert_eq!(h(serde_json::json!({"dli": "1d", "state": "all"})), Ok(History { dli: days(1), state: Window::All, ..History::default() }));
        for bad in [serde_json::json!("23h"), serde_json::json!("30"), serde_json::json!(30), serde_json::Value::Null, serde_json::json!({"dli": null})] {
            assert!(h(bad.clone()).unwrap_err().contains("at least 1d"), "{bad}");
        }
        assert!(h(serde_json::json!({"DLI": "2d"})).unwrap_err().starts_with("history.DLI: unknown"));
    }

    #[test]
    fn a_sha256_outside_ascii_is_refused() {
        // 64 bytes, a two-byte character across the first pair of digits.
        let s = format!("0\u{e9}{}", "0".repeat(61));
        assert_eq!(s.len(), 64);
        assert_eq!(super::hex32(&s), Err("sha256 is not hexadecimal".to_string()));
        assert_eq!(super::hex32(&"+f".repeat(32)), Err("sha256 is not hexadecimal".to_string()));
    }

    use super::*;

    /// OliviaDB/oliviadb#424, #425: the `memory_matching` block reaches the memory's settings.
    #[test]
    fn memory_matching_block() {
        let d = std::env::temp_dir().join(format!("oliviadb-config-matching-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("c.json");
        let load = |text: &str| {
            std::fs::write(&p, text).unwrap();
            Config::load(&p)
        };
        let c = load(r#"{"dir": "x"}"#).unwrap();
        let mut mc = oliviadb_memory::Config::new("/tmp/x", [0; 32]);
        let defaults = (mc.match_threshold, mc.dedupe_cos, mc.split_large);
        c.memory_matching.apply(&mut mc);
        assert_eq!((mc.match_threshold, mc.dedupe_cos, mc.split_large), defaults);
        let c = load(
            r#"{"dir": "x", "memory_matching": {"match_threshold": 0.95, "dedupe_cos": 0.9, "identity_attrs": ["badge"],
                "attribute_aliases": {"employed_by": "employer"}, "split_large": false}}"#,
        )
        .unwrap();
        c.memory_matching.apply(&mut mc);
        assert_eq!((mc.match_threshold, mc.dedupe_cos, mc.split_large), (0.95, 0.9, false));
        // Above 1.0: exact-alias matching only (OliviaDB/oliviadb#601).
        let c = load(r#"{"dir": "x", "memory_matching": {"match_threshold": 1.5}}"#).unwrap();
        let mut m2 = oliviadb_memory::Config::new("/tmp/x", [0; 32]);
        c.memory_matching.apply(&mut m2);
        assert_eq!(m2.match_threshold, 1.5);
        assert_eq!(mc.identity_attrs, vec!["badge".to_string()]);
        assert_eq!(mc.attribute_aliases, vec![("employed_by".to_string(), "employer".to_string())]);
        for (bad, says) in [
            (r#"{"match_threshold": -1}"#, "memory_matching.match_threshold: a number above 0"),
            (r#"{"match_threshold": "high"}"#, "memory_matching.match_threshold: a number above 0"),
            (r#"{"dedupe_cos": "high"}"#, "memory_matching.dedupe_cos: a number from 0 to 1"),
            (r#"{"identity_attrs": "badge"}"#, "memory_matching.identity_attrs"),
            (r#"{"attribute_aliases": {"a": 1}}"#, "memory_matching.attribute_aliases.a"),
            (r#"{"split": true}"#, "split"),
        ] {
            let e = load(&format!(r#"{{"dir": "x", "memory_matching": {bad}}}"#)).err().expect("refused");
            assert!(e.contains(says), "{e}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Issue 293: the `pitr_archive` block.
    #[test]
    fn pitr_archive_block() {
        let d = std::env::temp_dir().join(format!("oliviadb-config-pitr-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("c.json");
        let load = |text: &str| {
            std::fs::write(&p, text).unwrap();
            Config::load(&p)
        };
        assert!(load(r#"{"dir": "x"}"#).unwrap().pitr_archive.is_none());
        // Issue 594: the archive and the baseline are outside the server directory.
        for (cfg, key) in [
            (r#"{"dir": "/cfgx/data", "pitr_archive": {"baseline": "/cfgx/base", "out": "/cfgx/data/arch"}}"#, "pitr_archive.out"),
            (r#"{"dir": "/cfgx/data", "pitr_archive": {"baseline": "/cfgx/data/../data/base", "out": "/cfgx/arch"}}"#, "pitr_archive.baseline"),
            // `..` after directories that do not exist yet leads back into the server directory.
            (r#"{"dir": "/cfgx/data", "pitr_archive": {"baseline": "/cfgx/base", "out": "/cfgx/no/such/../../data/arch"}}"#, "pitr_archive.out"),
        ] {
            let e = load(cfg).err().expect("refused");
            assert_eq!(e, format!("{key}: must be outside the server directory (neither inside nor containing it)"), "{cfg}");
        }
        assert!(load(r#"{"dir": "/cfgx/data", "pitr_archive": {"baseline": "/cfgx/base", "out": "/cfgx/database-arch"}}"#).is_ok());
        let c = load(
            r#"{"dir": "x", "pitr_archive": {"baseline": "/b", "out": "arch", "s3": {"url": "s3://bk/pre", "endpoint": "http://h:9000", "allow_http": true}}}"#,
        )
        .unwrap();
        let plan = c.pitr_archive.unwrap();
        // A path with a root and no drive is on the drive of the configuration file on Windows
        // (std::path::PathBuf::push); elsewhere this is `/b`.
        let b = std::path::PathBuf::from("/b");
        assert_eq!((plan.interval.as_secs(), plan.baseline), (60, d.join(b)));
        assert_eq!(plan.out, d.join("arch"));
        assert_eq!(plan.s3, Some(("s3://bk/pre".into(), "http://h:9000".into(), String::new())));
        // Plain http to another host only when it is asked for; loopback and https without.
        let with = |s3: &str| load(&format!(r#"{{"dir": "x", "pitr_archive": {{"baseline": "b", "out": "a", "s3": {{"url": "s3://bk", {s3}}}}}}}"#));
        for s3 in [r#""endpoint": "http://minio:9000""#, r#""endpoint": "http://10.0.0.7:9000", "allow_http": false"#] {
            let e = with(s3).err().expect("refused");
            assert!(e.starts_with("pitr_archive.s3.endpoint: plain http") && e.contains("pitr_archive.s3.allow_http"), "{e}");
        }
        for s3 in [
            r#""endpoint": "http://minio:9000", "allow_http": true"#,
            r#""endpoint": "http://127.0.0.1:9000""#,
            r#""endpoint": "http://localhost:9000""#,
            r#""endpoint": "https://minio.example:9000""#,
            r#""region": "eu-west-1""#,
        ] {
            assert!(with(s3).is_ok(), "{s3}: {:?}", with(s3).err());
        }
        let e = with(r#""allow_http": "yes""#).err().expect("refused");
        assert_eq!(e, "pitr_archive.s3.allow_http: true or false");
        for (bad, says) in [
            (r#"{"out": "a"}"#, "pitr_archive.baseline"),
            (r#"{"baseline": "b", "out": "a", "interval_secs": 1}"#, "interval_secs"),
            (r#"{"baseline": "b", "out": "a", "s3": {"url": "http://x"}}"#, "s3.url"),
            (r#"{"baseline": "b", "out": "a", "bucket": "x"}"#, "pitr_archive.bucket: unknown configuration key (valid: baseline, out, interval_secs, s3)"),
            // Issue 598: the same format as every other section, for the s3 block too.
            (r#"{"baseline": "b", "out": "a", "interval_sec": 30}"#, "pitr_archive.interval_sec: unknown configuration key"),
            (r#"{"baseline": "b", "out": "a", "s3": {"url": "s3://b", "bukcet": 1}}"#, "pitr_archive.s3.bukcet: unknown configuration key"),
        ] {
            let e = load(&format!(r#"{{"dir": "x", "pitr_archive": {bad}}}"#)).err().expect("refused");
            assert!(e.contains(says), "{e}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn dli_mapping_is_a_path() {
        // `dli.mapping` (oliviadb codegen java --emit-json) is read from the section.
        let base = Path::new("/cfgm");
        let ok = serde_json::json!({"dir": "x", "dli": {"store": "s", "library": "l", "views": {"p": "v.psb"}, "mapping": "m.json"}});
        assert!(Config::from_value(base, ok).is_ok());
        let bad = serde_json::json!({"dir": "x", "dli": {"store": "s", "library": "l", "views": {"p": "v.psb"}, "mapping": 5}});
        let e = Config::from_value(base, bad).err().expect("refused");
        assert!(e.contains("dli.mapping"), "{e}");
    }

    #[test]
    fn unix_only_settings_are_refused_without_unix() {
        let d = std::env::temp_dir().join(format!("oliviadb-config-unix-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("c.json");
        std::fs::write(&p, r#"{"dir": "x", "native_socket": "n.sock"}"#).unwrap();
        #[cfg(unix)]
        {
            let c = Config::load(&p).unwrap();
            assert_eq!(refuse_unix_only(&c, true), Ok(()));
            let e = refuse_unix_only(&c, false).unwrap_err();
            assert!(e.starts_with("native_socket: Unix sockets"), "{e}");
        }
        // Without Unix, loading the configuration is the refusal.
        #[cfg(not(unix))]
        {
            let Err(e) = Config::load(&p) else { panic!("loaded") };
            assert!(e.starts_with("native_socket: Unix sockets"), "{e}");
        }
        std::fs::write(&p, r#"{"dir": "x"}"#).unwrap();
        assert_eq!(refuse_unix_only(&Config::load(&p).unwrap(), false), Ok(()));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn ephemeral_needs_the_switch_and_the_memory_dir() {
        let d = std::env::temp_dir().join(format!("oliviadb-config-ephemeral-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("c.json");
        let load = |text: &str| {
            std::fs::write(&p, text).unwrap();
            Config::load(&p).unwrap()
        };
        // :memory: alone is refused, the flag or the setting allows it.
        let mut c = load(r#"{"dir": ":memory:"}"#);
        assert_eq!(c.dir, Path::new(":memory:"), "not made relative to the configuration");
        let e = c.check_ephemeral(false).unwrap_err();
        assert!(e.contains("needs \"ephemeral\": true"), "{e}");
        assert_eq!(c.check_ephemeral(true), Ok(true));
        assert_eq!(load(r#"{"dir": ":memory:", "ephemeral": true}"#).check_ephemeral(false), Ok(true));
        // The switch with a real directory is refused too.
        let e = load(r#"{"dir": "x", "ephemeral": true}"#).check_ephemeral(false).unwrap_err();
        assert!(e.contains("\":memory:\" only"), "{e}");
        assert!(load(r#"{"dir": "x"}"#).check_ephemeral(true).is_err());
        // An ordinary configuration is not ephemeral.
        assert_eq!(load(r#"{"dir": "x"}"#).check_ephemeral(false), Ok(false));
        std::fs::write(&p, r#"{"dir": ":memory:", "ephemeral": "yes"}"#).unwrap();
        assert!(Config::load(&p).err().unwrap().starts_with("ephemeral:"));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The test hooks (OliviaDB/oliviadb#651) are refused unless the build has the cargo feature and the
    /// store is ephemeral; without `--test-hooks` nothing changes, and the file cannot turn them on.
    #[test]
    fn test_hooks_need_the_feature_the_flag_and_an_ephemeral_store() {
        let d = std::env::temp_dir().join(format!("oliviadb-cfg-hooks-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("c.json");
        std::fs::write(&p, r#"{"dir": "x"}"#).unwrap();
        let c = Config::load(&p).unwrap();
        assert_eq!(c.check_test_hooks(false, false), Ok(false));
        assert_eq!(c.check_test_hooks(false, true), Ok(false));
        let e = c.check_test_hooks(true, false).unwrap_err();
        if cfg!(feature = "test-hooks") {
            assert!(e.contains("ephemeral store"), "{e}");
            assert_eq!(c.check_test_hooks(true, true), Ok(true));
        } else {
            assert!(e.contains("no test hooks"), "{e}");
            assert!(c.check_test_hooks(true, true).unwrap_err().contains("no test hooks"));
        }
        // No setting in a file: an unknown key is refused as any other.
        std::fs::write(&p, r#"{"dir": ":memory:", "ephemeral": true, "test_hooks": true}"#).unwrap();
        assert!(Config::load(&p).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn upgrade_backup_settings() {
        let d = std::env::temp_dir().join(format!("oliviadb-config-upgrade-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("c.json");
        let load = |extra: &str| {
            std::fs::write(&p, format!(r#"{{"dir": "x"{extra}}}"#)).unwrap();
            Config::load(&p).map(|c| (c.upgrade_backup, c.upgrade_without_backup))
        };
        assert_eq!(load("").unwrap(), (None, false));
        assert_eq!(load(r#", "upgrade_without_backup": true"#).unwrap(), (None, true));
        // On Windows `/b/pre` has no drive and takes the one of the configuration's directory.
        let rooted = std::path::Path::new("/b/pre");
        assert_eq!(load(r#", "upgrade_backup": "/b/pre""#).unwrap(), (Some(d.join(rooted)), false));
        assert!(load(r#", "upgrade_without_backup": "yes""#).unwrap_err().contains("true or false"));
        std::fs::write(&p, r#"{"dir": "x", "upgrade_format": true}"#).unwrap();
        assert!(Config::load(&p).unwrap().upgrade_format);
        std::fs::write(&p, r#"{"dir": "x"}"#).unwrap();
        assert!(!Config::load(&p).unwrap().upgrade_format, "off unless asked for");
        std::fs::write(&p, r#"{"dir": "x", "upgrade_format": "yes"}"#).unwrap();
        assert!(Config::load(&p).err().expect("refused").contains("upgrade_format: true or false"));
        assert!(load(r#", "upgrade_backup": "/b", "upgrade_without_backup": true"#).unwrap_err().contains("exclude each other"));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Issue 441: the engine option `compression` is a configuration key; a value that is no
    /// codec is refused (zstd is reserved), not taken as `none`.
    #[test]
    fn compression_key() {
        use oliviadb_core::table::Codec;
        let d = std::env::temp_dir().join(format!("oliviadb-config-compression-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("c.json");
        let load = |extra: &str| {
            std::fs::write(&p, format!(r#"{{"dir": "x"{extra}}}"#)).unwrap();
            Config::load(&p).map(|c| c.compression)
        };
        assert_eq!(load(""), Ok(None));
        assert_eq!(load(r#", "compression": "lz4""#), Ok(Some(Codec::Lz4)));
        assert_eq!(load(r#", "compression": "none""#), Ok(Some(Codec::None)));
        assert!(load(r#", "compression": "zstd""#).unwrap_err().contains("reserved"));
        assert!(load(r#", "compression": "lz5""#).unwrap_err().contains("not a codec"));
        assert!(load(r#", "compression": 4"#).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn cache_mb() {
        let d = std::env::temp_dir().join(format!("oliviadb-config-cache-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("c.json");
        let load = |extra: &str| {
            std::fs::write(&p, format!(r#"{{"dir": "x"{extra}}}"#)).unwrap();
            Config::load(&p).map(|c| c.cache_bytes)
        };
        assert_eq!(load(""), Ok(None));
        assert_eq!(load(r#", "cache_mb": 512"#), Ok(Some(512 << 20)));
        assert!(load(r#", "cache_mb": 0"#).is_err());
        assert!(load(r#", "cache_mb": "big""#).is_err());
        let lm = |extra: &str| {
            std::fs::write(&p, format!(r#"{{"dir": "x"{extra}}}"#)).unwrap();
            Config::load(&p).map(|c| c.memtable_bytes)
        };
        assert_eq!(lm(""), Ok(None));
        assert_eq!(lm(r#", "memtable_mb": 96"#), Ok(Some(96 << 20)));
        assert!(lm(r#", "memtable_mb": 0"#).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// One node for the process (issue #205): the block cache of `cache_mb` is made once, not
    /// once per store, and `memtable_mb` is the node's memtable budget. A static holds the
    /// node, so this is the only test that calls `process_node`.
    #[test]
    fn one_process_node() {
        let d = std::env::temp_dir().join(format!("oliviadb-config-node-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("c.json");
        std::fs::write(&p, r#"{"dir": "x", "cache_mb": 8, "memtable_mb": 24}"#).unwrap();
        let c = Config::load(&p).unwrap();
        let (a, b) = (c.process_node().expect("node"), c.process_node().expect("node"));
        assert!(std::sync::Arc::ptr_eq(&a, &b), "memory and DL/I get the same node");
        assert_eq!(a.mem_budget, 24 << 20);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// `txn_limits` and `cross_txn` (spec/server-limits.md 7): defaults 16, 256, 4 MiB and
    /// on; positive integers only; the default bound not over the maximum.
    #[test]
    fn txn_limits() {
        let d = std::env::temp_dir().join(format!("oliviadb-config-txn-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("c.json");
        let load = |extra: &str| {
            std::fs::write(&p, format!(r#"{{"dir": "x"{extra}}}"#)).unwrap();
            Config::load(&p).map(|c| (c.txn_limits, c.cross_txn))
        };
        let dflt = crate::TxnLimits { default_records: 100, max_records: 256, max_bytes: 4_194_304 };
        assert_eq!(load(""), Ok((dflt.clone(), true)));
        assert_eq!(
            load(r#", "txn_limits": {"default_records": 4, "max_records": 8, "max_bytes": 1024}, "cross_txn": false"#),
            Ok((crate::TxnLimits { default_records: 4, max_records: 8, max_bytes: 1024 }, false))
        );
        assert_eq!(load(r#", "txn_limits": {"max_bytes": 0}"#), Err("txn_limits.max_bytes: a positive number".into()));
        assert_eq!(load(r#", "txn_limits": {"max_records": 64}"#), Ok((crate::TxnLimits { default_records: 64, max_records: 64, max_bytes: 4_194_304 }, true)));
        assert_eq!(
            load(r#", "txn_limits": {"max_records": 512}"#),
            Ok((crate::TxnLimits { default_records: 100, max_records: 512, max_bytes: 4_194_304 }, true))
        );
        assert_eq!(load(r#", "txn_limits": {"default_records": 9, "max_records": 8}"#), Err("txn_limits: default_records (9) is over max_records (8)".into()));
        assert_eq!(load(r#", "cross_txn": "no""#), Err("cross_txn: true or false".into()));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// `memory_query`: the built-in limits unless set, each inside its documented bounds.
    #[test]
    fn memory_query_limits() {
        let d = std::env::temp_dir().join(format!("oliviadb-config-memq-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("c.json");
        let load = |extra: &str| {
            std::fs::write(&p, format!(r#"{{"dir": "x"{extra}}}"#)).unwrap();
            Config::load(&p).map(|c| (c.memory_query.scan_rows, c.memory_query.timeout_ms))
        };
        assert_eq!(load(""), Ok((Some(100_000), Some(10_000))));
        assert_eq!(load(r#", "memory_query": {"scan_rows": 5000000}"#), Ok((Some(5_000_000), Some(10_000))));
        assert_eq!(load(r#", "memory_query": {"scan_rows": 100, "timeout_ms": 120000}"#), Ok((Some(100), Some(120_000))));
        assert_eq!(load(r#", "memory_query": {"scan_rows": 99}"#), Err("memory_query.scan_rows: a whole number from 100 to 10000000".into()));
        assert_eq!(load(r#", "memory_query": {"scan_rows": 10000001}"#), Err("memory_query.scan_rows: a whole number from 100 to 10000000".into()));
        assert_eq!(load(r#", "memory_query": {"timeout_ms": 99}"#), Err("memory_query.timeout_ms: a whole number from 100 to 120000".into()));
        assert_eq!(load(r#", "memory_query": {"timeout_ms": "10s"}"#), Err("memory_query.timeout_ms: a whole number from 100 to 120000".into()));
        assert_eq!(load(r#", "memory_query": {"rows": 1}"#), Err("memory_query.rows: unknown (scan_rows, timeout_ms)".into()));
        assert_eq!(load(r#", "memory_query": 5"#), Err("memory_query: an object {scan_rows, timeout_ms}".into()));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// `change_interval_ms`: 250 ms unless set; whole milliseconds from 10 to 60000.
    #[test]
    fn change_interval() {
        let d = std::env::temp_dir().join(format!("oliviadb-config-interval-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("c.json");
        let load = |extra: &str| {
            std::fs::write(&p, format!(r#"{{"dir": "x"{extra}}}"#)).unwrap();
            Config::load(&p).map(|c| c.change_interval.as_millis())
        };
        assert_eq!(load(""), Ok(250));
        assert_eq!(load(r#", "change_interval_ms": 10"#), Ok(10));
        assert_eq!(load(r#", "change_interval_ms": 60000"#), Ok(60000));
        let bad = Err("change_interval_ms: a whole number of milliseconds, 10 to 60000".to_string());
        for v in ["9", "0", "60001", "-5", "2.5", "\"fast\"", "true"] {
            assert_eq!(load(&format!(r#", "change_interval_ms": {v}"#)), bad, "{v}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// `api_keys[].mcp_data`: false keeps the data tools out of that principal's MCP sessions;
    /// keys of one principal must agree.
    #[test]
    fn mcp_data_per_key() {
        let d = std::env::temp_dir().join(format!("oliviadb-config-mcp-key-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("c.json");
        let h = "00".repeat(32);
        let load = |keys: &str| {
            std::fs::write(&p, format!(r#"{{"dir": "x", "api_keys": [{keys}]}}"#)).unwrap();
            Config::load(&p).map(|c| c.mcp_data_off)
        };
        let key =
            |id: &str, p: &str, extra: &str| format!(r#"{{"id": "{id}", "sha256": "{h}", "tenant": "t", "principal": "{p}", "profiles": ["read"]{extra}}}"#);
        assert_eq!(load(&key("a", "agent", "")), Ok(vec![]));
        assert_eq!(load(&format!("{}, {}", key("a", "agent", r#", "mcp_data": false"#), key("b", "app", ""))), Ok(vec![("t".into(), "agent".into())]));
        assert_eq!(load(&key("a", "agent", r#", "mcp_data": "no""#)), Err("api_keys[].mcp_data: true or false".into()));
        assert!(load(&format!("{}, {}", key("a", "agent", r#", "mcp_data": false"#), key("b", "agent", ""))).unwrap_err().contains("disagree on mcp_data"));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// OliviaDB/oliviadb#1008: a `dli` window starts the server, with a line that it has no effect.
    #[test]
    fn a_dli_history_window_is_warned_about() {
        let d = std::env::temp_dir().join(format!("oliviadb-config-dli-history-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("c.json");
        let warned = |history: &str| {
            std::fs::write(&p, format!(r#"{{"dir": "x", "history": {history}}}"#)).unwrap();
            Config::load(&p).unwrap().history_dli_warning(&p)
        };
        let w = warned(r#"{"dli": "30d"}"#).expect("a warning");
        assert!(w.contains("c.json") && w.contains("history.dli") && w.contains("0.8.0"), "{w}");
        assert_eq!(warned(r#"{"dli": "all"}"#), None);
        assert_eq!(warned(r#"{"state": "1d"}"#), None);
        assert_eq!(warned(r#""1d""#), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Issue 257: `scopes` names the key scopes; `profiles` is the deprecated alias; both is an error.
    #[test]
    fn key_scopes_name_and_alias() {
        let d = std::env::temp_dir().join(format!("oliviadb-config-scopes-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("c.json");
        let h = "00".repeat(32);
        let load = |member: &str| {
            std::fs::write(&p, format!(r#"{{"dir": "x", "api_keys": [{{"sha256": "{h}", "tenant": "t", "principal": "p", {member}}}]}}"#)).unwrap();
            Config::load(&p).map(|c| c.auth.api_keys[0].identity.profiles.clone())
        };
        let want = Ok(vec![oliviadb_mcp::Profile::Read, oliviadb_mcp::Profile::Memory]);
        assert_eq!(load(r#""scopes": ["read", "memory"]"#), want);
        // Refs OliviaDB/oliviadb#935: reading `"profiles"` flags a deprecation line naming the file and `"scopes"`.
        let old_cfg = d.join("auth.json");
        std::fs::write(&old_cfg, format!(r#"{{"dir": "x", "api_keys": [{{"sha256": "{h}", "tenant": "t", "principal": "p", "profiles": ["read"]}}]}}"#))
            .unwrap();
        let warn = Config::load(&old_cfg).unwrap().deprecated_profiles_warning(&old_cfg).expect("expected deprecation warning");
        assert!(warn.contains("auth.json") && warn.contains("\"profiles\"") && warn.contains("\"scopes\""), "{warn}");
        let new_cfg = d.join("new.json");
        std::fs::write(&new_cfg, format!(r#"{{"dir": "x", "api_keys": [{{"sha256": "{h}", "tenant": "t", "principal": "p", "scopes": ["read"]}}]}}"#)).unwrap();
        assert!(Config::load(&new_cfg).unwrap().deprecated_profiles_warning(&new_cfg).is_none());
        assert!(Config::load(&new_cfg).unwrap().deprecated_memory_scope_warning(&new_cfg).is_none());
        // Refs OliviaDB/oliviadb#975: scope `"memory"` flags a deprecation line naming `"write"`.
        let mem_cfg = d.join("mem.json");
        std::fs::write(
            &mem_cfg,
            format!(r#"{{"dir": "x", "api_keys": [{{"sha256": "{h}", "tenant": "t", "principal": "p", "scopes": ["read", "memory"]}}]}}"#),
        )
        .unwrap();
        let mwarn = Config::load(&mem_cfg).unwrap().deprecated_memory_scope_warning(&mem_cfg).expect("expected memory scope deprecation warning");
        assert!(mwarn.contains("mem.json") && mwarn.contains("\"memory\"") && mwarn.contains("\"write\""), "{mwarn}");
        assert_eq!(load(r#""profiles": ["read", "memory"]"#), want);
        // Issue 257: `write` is the name of the scope that permits writes; `memory` is the deprecated alias.
        assert_eq!(load(r#""scopes": ["read", "write"]"#), want);
        assert!(load(r#""scopes": ["read", "nope"]"#).unwrap_err().contains("key scope"));
        assert!(load(r#""scopes": ["read"], "profiles": ["read"]"#).unwrap_err().contains("not both"));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Issue 264: a key names its access profile; principal and scopes follow from it.
    #[test]
    fn a_key_names_its_access_profile() {
        let d = std::env::temp_dir().join(format!("oliviadb-config-keyprofile-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("s.olv"),
            "schema s version 1\naggregate A {\n  key k: string(3)\n  1 f: string(2)\n}\nprofile rd for service \"reader\" {\n  get A/{k}\n}\nprofile rw for service \"worker\" {\n  get A/{k}\n  update A/{k} fields(f)\n}\n",
        )
        .unwrap();
        let p = d.join("c.json");
        let h = "00".repeat(32);
        let load = |schema: &str, member: &str| {
            std::fs::write(&p, format!(r#"{{"dir": "x"{schema}, "api_keys": [{{"sha256": "{h}", "tenant": "t", {member}}}]}}"#)).unwrap();
            Config::load(&p).map(|c| (c.auth.api_keys[0].identity.principal.clone(), c.auth.api_keys[0].identity.profiles.clone()))
        };
        use oliviadb_mcp::Profile::{Admin, Memory, Read};
        let s = r#", "schema": "s.olv""#;
        assert_eq!(load(s, r#""profile": "rd""#), Ok(("reader".into(), vec![Read])));
        assert_eq!(load(s, r#""profile": "rw""#), Ok(("worker".into(), vec![Read, Memory])));
        // Scopes given are kept, and admin only comes that way; the principal may be repeated.
        assert_eq!(load(s, r#""profile": "rd", "principal": "reader", "scopes": ["read", "admin"]"#), Ok(("reader".into(), vec![Read, Admin])));
        // Refused loudly: a disagreeing principal, an unknown profile, no schema.
        assert!(load(s, r#""profile": "rd", "principal": "other""#).unwrap_err().contains("is for \"reader\""));
        assert!(load(s, r#""profile": "nope""#).unwrap_err().contains("no access profile \"nope\""));
        assert!(load("", r#""profile": "rd""#).unwrap_err().contains("no \"schema\""));
        // Without `profile` nothing changes: a key still names its principal and scopes.
        assert_eq!(load(s, r#""principal": "reader""#), Ok(("reader".into(), vec![])));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// `mcp_data`: on unless false; nothing but a boolean.
    #[test]
    fn mcp_data() {
        let d = std::env::temp_dir().join(format!("oliviadb-config-mcp-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("c.json");
        let load = |extra: &str| {
            std::fs::write(&p, format!(r#"{{"dir": "x"{extra}}}"#)).unwrap();
            Config::load(&p).map(|c| c.mcp_data)
        };
        assert_eq!(load(""), Ok(true));
        assert_eq!(load(r#", "mcp_data": false"#), Ok(false));
        assert_eq!(load(r#", "mcp_data": "off""#), Err("mcp_data: true or false".into()));
        // Issue 1195: the tool groups of MCP; a name that is none stops the start.
        let tools = |extra: &str| {
            std::fs::write(&p, format!(r#"{{"dir": "x"{extra}}}"#)).unwrap();
            Config::load(&p).map(|c| c.mcp_tools)
        };
        assert_eq!(tools(""), Ok(None));
        let want = oliviadb_mcp::ToolGroups::parse(["memory-core", "state"]).unwrap();
        assert_eq!(tools(r#", "mcp_tools": ["memory-core", "state"]"#), Ok(Some(want)));
        assert!(tools(r#", "mcp_tools": ["memroy"]"#).unwrap_err().contains("unknown tool group \"memroy\""));
        assert!(tools(r#", "mcp_tools": []"#).unwrap_err().contains("at least one"));
        assert!(tools(r#", "mcp_tools": "memory""#).unwrap_err().contains("a list"));
        let load = |extra: &str| {
            std::fs::write(&p, format!(r#"{{"dir": "x"{extra}}}"#)).unwrap();
            Config::load(&p).map(|c| c.proposals)
        };
        assert_eq!((load(""), load(r#", "proposals": false"#)), (Ok(true), Ok(false)));
        assert_eq!(load(r#", "proposals": 0"#), Err("proposals: true or false".into()));
        let redacted = |extra: &str| {
            let p = std::env::temp_dir().join(format!("oliviadb-cfg-redact-{}-{}.json", std::process::id(), extra.len()));
            std::fs::write(&p, format!(r#"{{"listen": "127.0.0.1:1", "dir": "d"{extra}}}"#)).unwrap();
            Config::load(&p).map(|c| c.audit_proposal_redacted)
        };
        assert_eq!(redacted(""), Ok(false));
        assert_eq!(redacted(r#", "audit_proposal_text": "redacted""#), Ok(true));
        assert!(redacted(r#", "audit_proposal_text": "x""#).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn public_url() {
        let d = std::env::temp_dir().join(format!("oliviadb-config-url-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("c.json");
        let load = |extra: &str| {
            std::fs::write(&p, format!(r#"{{"dir": "x"{extra}}}"#)).unwrap();
            Config::load(&p).map(|c| c.public_url)
        };
        assert_eq!(load(""), Ok("http://127.0.0.1:8080".into()));
        assert_eq!(load(r#", "listen": "0.0.0.0:8443""#), Ok("http://localhost:8443".into()));
        assert_eq!(load(r#", "public_url": "https://db.example.com/""#), Ok("https://db.example.com".into()));
        assert!(load(r#", "public_url": "db.example.com""#).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The `sql` section is read by the server that serves the projection: a user naming a PSB
    /// (data described by a DBD/PSB) reads its agent PSB relative to the configuration; one
    /// naming both a PSB and a tenant is refused.
    #[test]
    fn sql_section_read_by_its_server() {
        let d = std::env::temp_dir().join(format!("oliviadb-config-sql-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("c.json");
        let load = |extra: &str| {
            std::fs::write(&p, format!(r#"{{"dir": "x"{extra}}}"#)).unwrap();
            Config::load(&p).map(|c| c.sql)
        };
        let psb = r#"{"listen": "127.0.0.1:5432", "users": [{"name": "teller", "password": "plain:demo", "psb": "psb/teller.psb"}]}"#;
        let got = load(&format!(r#", "sql": {psb}"#)).unwrap().unwrap();
        assert_eq!(got["users"][0]["psb"], "psb/teller.psb");
        let e = crate::sql::SqlConfig::from_json_at(&got, &d).err().unwrap();
        assert!(e.contains("teller.psb"), "{e}");
        std::fs::create_dir_all(d.join("psb")).unwrap();
        std::fs::write(
            d.join("psb/teller.psb"),
            "         PCB   TYPE=DB,DBDNAME=ACCTDB,PROCOPT=G,KEYLEN=6\n         SENSEG NAME=ACCT,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=TELLER\n         END\n",
        )
        .unwrap();
        let q = crate::sql::SqlConfig::from_json_at(&got, &d).unwrap();
        assert!(q.users.is_empty());
        assert_eq!(q.dli_users["teller"].psb.psb.pcbs[0].dbd, "ACCTDB");
        let both = serde_json::json!({"listen": "x", "users": [{"name": "t", "password": "plain:x", "psb": "psb/teller.psb", "tenant": "a"}]});
        assert!(crate::sql::SqlConfig::from_json_at(&both, &d).err().unwrap().contains("not both"));
        assert_eq!(load(""), Ok(None));
        assert_eq!(load(r#", "sql": "on""#), Err("sql: an object is required".into()));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn embedded_configuration_resolves_relative_paths_and_refuses_unknown_keys() {
        let base = Path::new("deployment");
        let v = serde_json::json!({"dir": "store"});
        assert_eq!(Config::from_value(base, v).unwrap().dir, base.join("store"));
        let bad = serde_json::json!({"dir": "store", "http_limits": {"rate_per_caller": 4}});
        assert!(Config::from_value(base, bad).err().unwrap().contains("http_limits.rate_per_caller"));
        let extra = serde_json::json!({"dir": "store", "listn": "127.0.0.1:1"});
        assert!(Config::from_value(base, extra).err().unwrap().contains("listn"));
    }

    /// A key no setting reads is refused at start, in the file and in every section, naming the key and
    /// the valid ones (#377). The valid keys are the ones the module's documentation lists.
    #[test]
    fn an_unknown_key_is_refused_in_every_section() {
        let d = std::env::temp_dir().join(format!("oliviadb-config-unknown-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("c.json");
        let load = |text: &str| {
            std::fs::write(&p, text).unwrap();
            Config::load(&p).map(|_| ())
        };
        for (text, key) in [
            (r#"{"dir": "x", "http_limits": {"rate_per_caller": 4}}"#, "http_limits.rate_per_caller"),
            (r#"{"dir": "x", "listn": "127.0.0.1:1"}"#, "\"listn\""),
            (r#"{"dir": "x", "native_limits": {"max_frames": 5000}}"#, "native_limits.max_frames"),
            (r#"{"dir": "x", "watch_limits": {"max_per_user": 5}}"#, "watch_limits.max_per_user"),
            (r#"{"dir": "x", "stream_limits": {"max": 5}}"#, "stream_limits.max"),
            (r#"{"dir": "x", "txn_limits": {"max_record": 5}}"#, "txn_limits.max_record"),
            (r#"{"dir": "x", "tls": {"cert": "a", "key": "b", "ca": "c"}}"#, "tls.ca"),
            (r#"{"dir": "x", "api_keys": [{"sha256": "00", "tenant": "t", "principal": "p", "team": []}]}"#, "api_keys[0].team"),
            (r#"{"dir": "x", "cdc_sinks": [{"tenant": "t", "principal": "p", "file": "f", "interval": 5}]}"#, "cdc_sinks[].interval"),
        ] {
            let e = load(text).unwrap_err();
            assert!(e.starts_with(&format!("{key}: unknown configuration key (valid: ")), "{text}: {e}");
        }
        // Issue 1108: a high availability key names the edition that has the feature.
        for key in ["ha", "peer_url", "witness"] {
            let e = load(&format!(r#"{{"dir": "x", "{key}": {{}}}}"#)).unwrap_err();
            assert!(e.starts_with(&format!("\"{key}\": high availability is part of OliviaDB Enterprise")), "{e}");
        }
        // The message names the valid keys, so the right one can be found.
        let e = load(r#"{"dir": "x", "http_limits": {"rate_per_caller": 4}}"#).unwrap_err();
        assert!(e.contains("requests_per_second_per_caller") && e.contains("burst_per_caller"), "{e}");
        // The keys the documentation lists load.
        load(r#"{"dir": "x", "http_limits": {"requests_per_second_per_caller": 4, "burst_per_caller": 8}, "txn_limits": {"max_records": 32}}"#).unwrap();
        // Issue 585: `native_limits.credit_timeout_ms` (spec/native-protocol.md 3, docs/limits.md) loads; 0 is refused.
        std::fs::write(&p, r#"{"dir": "x", "native_limits": {"credit_timeout_ms": 5000}}"#).unwrap();
        assert_eq!(Config::load(&p).unwrap().native_limits.credit_timeout, std::time::Duration::from_millis(5000));
        let e = load(r#"{"dir": "x", "native_limits": {"credit_timeout_ms": 0}}"#).unwrap_err();
        assert!(e.contains("credit_timeout_ms"), "{e}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A known member with a value of the wrong JSON type is refused at start, naming the member and the
    /// type it needs (#588): `"audit_log": true` started a server that wrote no audit file.
    /// The install runbook shows `"default_tenant": null` (OliviaDB/oliviadb#1181).
    #[test]
    fn a_null_default_tenant_is_no_default() {
        let d = std::env::temp_dir().join(format!("oliviadb-config-null-tenant-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("c.json");
        std::fs::write(
            &p,
            r#"{"dir": "x", "jwt": {"issuer": "i", "audience": "a", "jwks_url": "https://login.example.com/jwks.json", "default_tenant": null}}"#,
        )
        .unwrap();
        assert_eq!(Config::load(&p).unwrap().auth.jwt.map(|j| j.default_tenant), Some(None));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_value_of_the_wrong_type_is_refused() {
        let d = std::env::temp_dir().join(format!("oliviadb-config-types-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("c.json");
        let load = |text: &str| {
            std::fs::write(&p, text).unwrap();
            Config::load(&p).map(|_| ())
        };
        for (text, want) in [
            (r#"{"dir": "x", "audit_log": true}"#, "audit_log: a path (a string) is required, not true"),
            (r#"{"dir": "x", "http_limits": "x"}"#, "http_limits: an object is required, not \"x\""),
            (r#"{"dir": "x", "txn_limits": [1]}"#, "txn_limits: an object is required, not [1]"),
            (r#"{"dir": "x", "http_limits": null}"#, "http_limits: an object is required, not null"),
            (r#"{"dir": "x", "schema": null}"#, "schema: a path (a string) is required, not null"),
            (r#"{"dir": "x", "native_listen": 18565}"#, "native_listen: an address (a string) is required, not 18565"),
            (r#"{"dir": "x", "native_plaintext_remote": "yes"}"#, "native_plaintext_remote: true or false is required"),
            (r#"{"dir": "x", "dli": {"programs": "x"}}"#, "dli.programs: an object is required, not \"x\""),
            (r#"{"dir": "x", "dli": {"programs": [{"bogus": 1}]}}"#, "dli.programs: an object is required"),
            (r#"{"dir": "x", "dli": "x"}"#, "dli: an object is required"),
            (
                r#"{"dir": "x", "api_keys": [{"sha256": "00", "tenant": "t", "principal": "p", "attrs": ["a"]}]}"#,
                "api_keys[0].attrs: an object whose values are strings is required",
            ),
            (
                r#"{"dir": "x", "api_keys": [{"sha256": "00", "tenant": "t", "principal": "p", "teams": "ops"}]}"#,
                "api_keys[0].teams: an array of strings is required",
            ),
            (
                r#"{"dir": "x", "api_keys": [{"sha256": "00", "tenant": "t", "principal": "p", "id": 5}]}"#,
                "api_keys[0].id: a key id (a string) is required, not 5",
            ),
        ] {
            let e = load(text).unwrap_err();
            assert!(e.starts_with(want), "{text}: {e}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A server upgrade never refuses a schema it served before: what `schema check` refuses in a new
    /// schema since 0.7.0 (OliviaDB/oliviadb#258) is a warning of the start, naming the grant and what
    /// to write. The fixtures are the schemas of the 0.6.5 documentation, skills, specification and
    /// release smoke test that 0.6.5 accepts (tests/fixtures/schemas-0.6.5).
    #[test]
    fn every_schema_of_0_6_5_starts() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/schemas-0.6.5");
        let mut n = 0;
        for f in std::fs::read_dir(&dir).unwrap() {
            let f = f.unwrap().path();
            if f.extension().is_none_or(|x| x != "olv") {
                continue;
            }
            // Staging: some examples show a profile in observe mode, which production refused then too.
            let ap = super::load_profiles(&f, true).unwrap_or_else(|e| panic!("{}: {e}", f.display()));
            let mem = std::env::temp_dir().join(format!("oliviadb-065-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&mem);
            let mut c = oliviadb_memory::Config::new(&mem, oliviadb_testkit::key("master-8"));
            c.unsynced = true;
            let core = oliviadb_mcp::Core::new(std::sync::Arc::new(oliviadb_memory::Memory::open(c).unwrap()));
            let app = crate::App::new(core, crate::AuthConfig { jwt: None, api_keys: vec![] }, std::sync::Arc::new(crate::MemoryOnly));
            app.with_profiles(ap).with_native_data().unwrap_or_else(|e| panic!("{}: {e}", f.display()));
            let _ = std::fs::remove_dir_all(&mem);
            n += 1;
        }
        assert!(n >= 90, "{n} fixtures");
    }

    #[test]
    fn an_undeclared_scan_is_a_warning_at_start() {
        let d = std::env::temp_dir().join(format!("oliviadb-scan258-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let src = "schema s version 1\naggregate A {\n  key id: string(4)\n  child C [n: int32] unique {\n    1 v: string(4)\n  }\n}\nprofile p for service \"p\" {\n  range A/{id}/C by v limit 10\n}\n";
        let f = d.join("s.olv");
        std::fs::write(&f, src).unwrap();
        let w = super::load_profiles(&f, false).unwrap().warnings();
        assert!(w.len() == 1 && w[0].contains("profile p") && w[0].contains("range A/{id}/C by v") && w[0].contains("declare `scan`"), "{w:?}");
        // The same in `/v1/admin/check`: a warning with the code `schema`.
        let mut report = serde_json::json!({"result": "clean", "exit_code": 0, "findings": []});
        crate::reports::add_schema_warnings(&mut report, &w);
        assert_eq!((report["result"].as_str(), report["exit_code"].as_i64()), (Some("warning"), Some(1)));
        assert_eq!((report["findings"][0]["code"].as_str(), report["findings"][0]["message"].as_str()), (Some("schema"), Some(w[0].as_str())));
        std::fs::write(&f, src.replace("limit 10", "limit 10 scan")).unwrap();
        assert!(super::load_profiles(&f, false).unwrap().warnings().is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }
}
