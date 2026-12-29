// SPDX-License-Identifier: Apache-2.0
//! The SQL projection of the network server (docs/sql.md): the aggregates of the server's
//! schema (data described by an OliviaDB schema, "Native aggregates") and the databases of its
//! `dli` section (data described by a DBD/PSB, "Beside DL/I programs") as read-only SQL tables
//! over the PostgreSQL protocol, served by the projection's engine (`oliviadb_sql`: statements,
//! plans, limits, catalogs, the protocol, SCRAM) on a listener of the network server. A user
//! with a `psb` reads data described by a DBD/PSB through that agent PSB, exactly as a user of
//! `oliviadb-sql-server` does, from the DL/I system the server holds for its programs; a user
//! with a `tenant` and a `principal` reads the native aggregates as below.
//!
//! * Tables: a schema per aggregate, a table per node type (the root and each child type);
//!   a child's table carries the key parts of its ancestors (`<type>_<part>`), then its own,
//!   then its fields. A type whose twins share a key (`duplicate`, `ordered`) has an
//!   occurrence number `seq` (`<type>_seq` for an ancestor), as the DL/I projection has.
//!   Variant fields are columns of the type's table, NULL in a row of another case.
//! * Types: from the schema (`string(n)` varchar(n), `decimal(p,s)` numeric(p,s), `int16`
//!   smallint, `int32` integer, `int64` bigint, `uint8`/`uint16` smallint/integer, `uint32`
//!   bigint, `uint64` numeric(20,0), `date` date, `timestamp` timestamp with time zone,
//!   `bool` boolean, `float64` double precision, `bytes(n)` bytea, `enum`, `text` and `ref`
//!   text). Masked fields are text.
//! * Rights, as on the native API (`crate::native`): the user is a principal of a tenant and
//!   reads under the profile the schema declares for it. A type is a table when the profile
//!   grants reading it: `list`/`range` (or `get` of a subtree `**`) of the type's collection,
//!   or `get` of its nodes; with `get` only, a statement must give the whole key (a scan is
//!   refused with 42501, as the native API refuses a listing). Columns are the fields the
//!   grant shows (`fields`, `except`); masks (`mask`, `pii masked`) give text; `rows` rules
//!   hide rows, on the type and on its ancestors; erased data subjects have no rows. The
//!   profile's quota counts each statement as one call, its consistency rules decide `AS OF`.
//! * Versions: a statement reads the newest version the node serves; `AS OF VERSION n` reads
//!   version n, `AS OF TIMESTAMP 'UTC time'` the newest version at or before that time
//!   (versions are hybrid logical clock timestamps, upper 48 bits milliseconds:
//!   `oliviadb_core::clock`); `AS OF SOURCE` is the DL/I replica's and is refused here.

use crate::App;
use crate::auth::Caller;
use crate::native::keys::{Src, Step, internal};
use crate::native::{Agg, IdxSrc, Native, Opened, TypeInfo, View};
use oliviadb_core::Txn;
use oliviadb_core::json::Json;
use oliviadb_core::meta::Meta;
use oliviadb_core::sync::{MutexExt, RwLockExt};
use oliviadb_core::typedkey::{Collation, KeyValue, PartType};
use oliviadb_mcp::Identity;
use oliviadb_memory::text::TextMasker;
use oliviadb_schema::codec::{Codec, FieldAt};
use oliviadb_schema::guard::{Access, Decision};
use oliviadb_schema::ir::Type;
use oliviadb_sql::data::{Data, Provider};
use oliviadb_sql::exec::Limits;
use oliviadb_sql::model::{ColSrc, Column, ForeignKey, Table, TableKind, sql_name};
use oliviadb_sql::scan::{Budget, Fixed, Hint};
use oliviadb_sql::sql::AsOf;
use oliviadb_sql::value::{Dec, SqlType, Val};
use oliviadb_sql::wire::Verifier;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

static DIRECT_ROW_DECODES: AtomicU64 = AtomicU64::new(0);

/// Test hook: rows are decoded by the general path (through the `Json` tree) even where a
/// [`SqlRowPlan`] could decode them directly (a test compares the two answers).
#[doc(hidden)]
pub static DIRECT_DECODE_OFF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Rows decoded directly from stored node bytes into SQL values via `SqlRowPlan`
/// without building intermediate [`Json`] trees, since process start.
pub fn direct_row_decodes() -> u64 {
    DIRECT_ROW_DECODES.load(Ordering::Relaxed)
}

/// A user of the projection: a principal of a tenant, with its attributes and limits.
#[derive(Clone)]
pub struct SqlUser {
    pub verifier: Verifier,
    pub tenant: String,
    pub principal: String,
    pub attrs: HashMap<String, String>,
    pub limits: Limits,
    pub profile: bool,
}

/// The `sql` section of the server's configuration:
///
/// ```json
/// "sql": {"listen": "127.0.0.1:5433",
///         "users": [{"name": "analyst", "password": "SCRAM-SHA-256$...", "tenant": "acme",
///                    "principal": "teller-ui", "attrs": {"branch": "B1"},
///                    "scan_rows": 100000, "timeout_ms": 30000, "profile": false},
///                   {"name": "auditor", "password": "SCRAM-SHA-256$...", "psb": "psb/audit.psb"}],
///         "key_file": "keys/token.key",
///         "max_connections": 100, "max_connections_per_address": 0,
///         "auth_timeout_ms": 60000, "idle_timeout_ms": 0}
/// ```
///
/// A user with `psb` (an agent PSB's file, relative to the configuration) reads data described
/// by a DBD/PSB, as `oliviadb_sql::server::users_from_json` reads it; `key_file` (optional, 32
/// bytes) is the key of its TOKEN masks (default: a random key per start). The server's TLS
/// certificate serves the projection too (clients that ask for TLS).
#[derive(Clone)]
pub struct SqlConfig {
    pub listen: String,
    /// Users of the native aggregates.
    pub users: HashMap<String, SqlUser>,
    /// Users of data described by a DBD/PSB (each under an agent PSB).
    pub dli_users: HashMap<String, oliviadb_sql::server::User>,
    /// The key of TOKEN masks for `dli_users`.
    pub key: Option<[u8; 32]>,
    /// `"writes": true`: `dli_users` whose profile PSB allows it write as DL/I calls
    /// (docs/sql.md, "Writes as DL/I calls"); off by default (SQLSTATE 25006, update
    /// PROCOPTs refused).
    pub writes: bool,
    pub conn: oliviadb_sql::server::ConnLimits,
    /// `"require_tls"`: refuse plaintext connections. Unset: required when the server has
    /// a TLS certificate, and not otherwise; `true` without a certificate is refused at
    /// start, `false` admits plaintext beside TLS.
    pub require_tls: Option<bool>,
    /// `"require_tls13"`: the listener takes TLS 1.3 only (default: 1.2 and 1.3).
    pub require_tls13: bool,
}

impl SqlConfig {
    /// The section with paths relative to the working directory.
    pub fn from_json(v: &serde_json::Value) -> Result<SqlConfig, String> {
        Self::from_json_at(v, std::path::Path::new("."))
    }

    /// The section of a configuration in `base` (its `psb` and `key_file` paths are relative to it).
    pub fn from_json_at(v: &serde_json::Value, base: &std::path::Path) -> Result<SqlConfig, String> {
        // The connection limits and a PSB user's keys are those of `oliviadb-sql-server`.
        let section: Vec<&str> =
            ["listen", "users", "key_file", "require_tls", "require_tls13", "writes"].into_iter().chain(oliviadb_sql::server::CONNECTION_KEYS).collect();
        let user: Vec<&str> = oliviadb_sql::server::PSB_USER_KEYS.into_iter().chain(["tenant", "principal"]).collect();
        for (name, o, valid) in [("sql", v, &section)].into_iter().chain(v["users"].as_array().into_iter().flatten().map(|u| ("sql.users[]", u, &user))) {
            if let Some(k) = o.as_object().and_then(|m| m.keys().find(|k| !valid.contains(&k.as_str()))) {
                return Err(format!("{name}.{k}: unknown configuration key (valid: {})", valid.join(", ")));
            }
        }
        let listen = v["listen"].as_str().ok_or("sql.listen: an address is required")?.to_string();
        let mut users = HashMap::new();
        let mut dli = vec![];
        let mut names = std::collections::HashSet::new();
        for u in v["users"].as_array().ok_or("sql.users: an array is required")? {
            let name = u["name"].as_str().ok_or("sql.users[].name missing")?.to_string();
            if !names.insert(name.clone()) {
                return Err(format!("sql user {name}: named twice"));
            }
            if !u["psb"].is_null() {
                if !u["tenant"].is_null() || !u["principal"].is_null() {
                    return Err(format!("sql user {name}: psb (data described by a DBD/PSB) or tenant and principal (native aggregates), not both"));
                }
                dli.push(u.clone());
                continue;
            }
            let pw = u["password"].as_str().ok_or_else(|| format!("sql user {name}: password missing"))?;
            let verifier = match pw.strip_prefix("plain:") {
                Some(p) => Verifier::from_password(p, &salt(), 4096),
                None => Verifier::parse(pw).ok_or_else(|| format!("sql user {name}: password is neither a SCRAM-SHA-256 verifier nor plain:..."))?,
            };
            let s = |k: &str| u[k].as_str().map(String::from).ok_or_else(|| format!("sql user {name}: {k} missing"));
            let attrs = u["attrs"]
                .as_object()
                .map(|m| m.iter().map(|(k, v)| (k.to_ascii_lowercase(), v.as_str().map_or_else(|| v.to_string(), String::from))).collect())
                .unwrap_or_default();
            let lim = |k: &str, d: u64| match &u[k] {
                serde_json::Value::Null => Ok(Some(d)),
                serde_json::Value::String(s) if s == "unlimited" => Ok(None),
                x => x.as_u64().map(Some).ok_or_else(|| format!("sql user {name}: {k} must be a number or \"unlimited\"")),
            };
            let limits = Limits {
                scan_rows: lim("scan_rows", oliviadb_sql::server::DEFAULT_SCAN_ROWS)?,
                timeout_ms: lim("timeout_ms", oliviadb_sql::server::DEFAULT_TIMEOUT_MS)?,
            };
            let profile = oliviadb_sql::server::profile_grant(u)?;
            users.insert(name.clone(), SqlUser { verifier, tenant: s("tenant")?, principal: s("principal")?, attrs, limits, profile });
        }
        let conn = oliviadb_sql::server::ConnLimits::from_json(v).map_err(|e| format!("sql.{e}"))?;
        let dli_users = oliviadb_sql::server::users_from_json(&serde_json::Value::Array(dli), base)?;
        let key = match v["key_file"].as_str() {
            Some(f) => {
                let k = std::fs::read(base.join(f)).map_err(|e| format!("sql.key_file: {e}"))?;
                let k: [u8; 32] = k.try_into().map_err(|_| "sql.key_file: 32 bytes expected")?;
                Some(oliviadb_memory::crypto::hmac(&k, b"oliviadb-agent opaque names"))
            }
            None => None,
        };
        let writes = match &v["writes"] {
            serde_json::Value::Null => false,
            serde_json::Value::Bool(b) => *b,
            _ => return Err("sql.writes: true or false".into()),
        };
        if writes && dli_users.is_empty() {
            return Err("sql.writes: writes are DL/I calls of users with a psb, and there is none".into());
        }
        let require_tls = match &v["require_tls"] {
            serde_json::Value::Null => None,
            serde_json::Value::Bool(b) => Some(*b),
            _ => return Err("sql.require_tls: true or false".into()),
        };
        let require_tls13 = oliviadb_sql::server::require_tls13(v).map_err(|e| format!("sql.{e}"))?;
        Ok(SqlConfig { listen, users, dli_users, key, writes, conn, require_tls, require_tls13 })
    }
}

/// A random salt for a `plain:` password (tests).
fn salt() -> [u8; 16] {
    ring::rand::generate::<[u8; 16]>(&ring::rand::SystemRandom::new()).expect("system random").expose()
}

/// The native aggregates of a server, for the projection's users.
pub struct NativeProvider {
    pub app: Arc<App>,
    pub users: HashMap<String, SqlUser>,
}

impl NativeProvider {
    fn caller(u: &SqlUser) -> Caller {
        Caller {
            identity: Identity { tenant: u.tenant.clone(), principal: u.principal.clone(), teams: vec![], profiles: vec![oliviadb_mcp::Profile::Read] },
            user: None,
            attrs: u.attrs.clone(),
            method: "sql",
            key_id: None,
        }
    }
}

impl Provider for NativeProvider {
    fn can_profile(&self, name: &str) -> bool {
        self.users.get(name).is_some_and(|u| u.profile)
    }

    fn user(&self, name: &str) -> Option<(Verifier, Limits)> {
        self.users.get(name).map(|u| (u.verifier.clone(), u.limits.clone()))
    }

    fn open(&self, name: &str, _key: [u8; 32], _masker: Option<Arc<dyn TextMasker>>) -> Result<(Vec<Table>, Box<dyn Data>), String> {
        let u = self.users.get(name).ok_or_else(|| format!("no user {name}"))?;
        let n = self.app.native.clone().ok_or("this server serves no native aggregates (configure a schema that declares some)")?;
        if n.external() {
            return Err("SQL over alternate native storage is not supported".into());
        }
        let caller = Self::caller(u);
        let (tables, reads, guard, tkey) = {
            let v = n.view(&self.app, &caller).map_err(|p| p.detail)?;
            let (tables, reads) = tables(&n, &v)?;
            (tables, reads, v.guard, v.tkey)
        };
        let reads = tables.iter().map(|t| t.oid).zip(reads).collect();
        Ok((tables, Box::new(NativeData { app: self.app.clone(), native: n, caller, guard, tkey, reads, plans: RefCell::new(HashMap::new()) })))
    }
}

/// The server's users: those of the native aggregates and those of data described by a DBD/PSB.
pub struct SqlProvider {
    pub native: Option<NativeProvider>,
    pub dli: Option<oliviadb_sql::data::DliProvider>,
}

impl Provider for SqlProvider {
    fn can_profile(&self, name: &str) -> bool {
        self.native.as_ref().is_some_and(|p| p.can_profile(name)) || self.dli.as_ref().is_some_and(|p| p.can_profile(name))
    }

    fn user(&self, name: &str) -> Option<(Verifier, Limits)> {
        self.native.as_ref().and_then(|p| p.user(name)).or_else(|| self.dli.as_ref().and_then(|p| p.user(name)))
    }

    fn open(&self, name: &str, key: [u8; 32], masker: Option<Arc<dyn TextMasker>>) -> Result<(Vec<Table>, Box<dyn Data>), String> {
        match &self.native {
            Some(p) if p.users.contains_key(name) => p.open(name, key, masker),
            _ => self.dli.as_ref().ok_or_else(|| format!("no user {name}"))?.open(name, key, masker),
        }
    }
}

/// How a session reads a table: the grant's decision, and whether it may scan.
#[derive(Clone)]
struct Read {
    decision: Decision,
    listable: bool,
    has_row_rule: bool,
    ancestors_have_row_rule: bool,
}

/// The type path of type `ty` as profiles check it, every level keyed but the last when
/// `list` (the collection).
fn guard_path(agg: &Agg, path: &[usize], list: bool) -> String {
    let mut s = agg.name.clone();
    for (i, &t) in path.iter().enumerate() {
        let name = crate::native::pct_encode(&agg.types[t].name);
        if list && i + 1 == path.len() {
            s.push_str(&format!("/{name}"));
        } else {
            s.push_str(&format!("/{name}=_"));
        }
    }
    s
}

fn type_path(agg: &Agg, ty: usize) -> Vec<usize> {
    let mut p = vec![ty];
    while let Some(up) = agg.types[*p.last().unwrap()].parent {
        p.push(up);
    }
    p.reverse();
    p
}

/// The SQL type of a schema type (module comment).
fn sql_type(t: &Type) -> SqlType {
    match t {
        Type::String { len, .. } => SqlType::Varchar(*len as usize),
        Type::Bytes(_) => SqlType::Bytea,
        Type::Int { bits, signed: true } if *bits <= 16 => SqlType::Int2,
        Type::Int { bits, signed: false } if *bits <= 8 => SqlType::Int2,
        Type::Int { bits: 32, signed: true } => SqlType::Int4,
        Type::Int { bits: 16, signed: false } => SqlType::Int4,
        Type::Int { bits: 32, signed: false } | Type::Int { bits: 64, signed: true } => SqlType::Int8,
        Type::Int { .. } => SqlType::Numeric(20, 0),
        Type::Decimal { precision, scale } => SqlType::Numeric(*precision as u32, *scale as u32),
        Type::Date => SqlType::Date,
        Type::Timestamp => SqlType::Timestamptz,
        Type::Bool => SqlType::Bool,
        Type::Float64 => SqlType::Float8,
        Type::Enum(_) | Type::Text | Type::Ref { .. } => SqlType::Text,
    }
}

/// The (name, code) pairs of an enum type; none for any other.
fn members_of(t: &Type) -> Vec<(String, String)> {
    match t {
        Type::Enum(vals) => vals.iter().map(|v| (v.name.clone(), v.value.clone())).collect(),
        _ => vec![],
    }
}

/// An enum value of the codec (the member's name) as the code the schema stores for it
/// (`enum { open = "O" }`: `O`): what a database migrated from a relational one holds, and
/// what its reports compare with (docs/sql.md, "Types"). Other types are unchanged.
fn stored_code(ty: &Type, j: Json) -> Json {
    match (ty, &j) {
        (Type::Enum(vals), Json::Str(name)) => vals.iter().find(|v| v.name == *name).map_or(j.clone(), |v| Json::Str(v.value.clone())),
        _ => j,
    }
}

/// The member's name of a stored code of an enum type, for the key codec that takes names; a
/// text that is no code stays as it is (and then matches nothing).
fn member_name(ty: &Type, text: &str) -> String {
    match ty {
        Type::Enum(vals) => vals.iter().find(|v| v.value == text).map_or_else(|| text.to_string(), |v| v.name.clone()),
        _ => text.to_string(),
    }
}

/// A value of the codec (or a key part's JSON) as a value of the column's type.
fn value(ty: SqlType, j: &Json) -> Val {
    let text = crate::native::text_of(j);
    match (ty, j) {
        (_, Json::Null) => Val::Null,
        (SqlType::Bool, Json::Bool(b)) => Val::Bool(*b),
        (SqlType::Int2 | SqlType::Int4 | SqlType::Int8, _) => text.parse::<i64>().map_or(Val::Null, Val::Int),
        (SqlType::Numeric(..), _) => Dec::parse(&text).map_or(Val::Null, Val::Num),
        (SqlType::Float8, _) => text.parse::<f64>().map_or(Val::Null, Val::Float),
        (SqlType::Bytea, _) => Val::Bytes((0..text.len() / 2).filter_map(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok()).collect()),
        // `YYYY-MM-DDTHH:MM:SS.ffffffZ` as PostgreSQL writes a timestamp with time zone in UTC
        // (`2026-01-02 03:04:05.25+00`: trailing zeros of the fraction dropped, as a PostgreSQL
        // 16 server answered `SELECT '2026-01-02 03:04:05.25Z'::timestamptz` under TimeZone
        // UTC).
        (SqlType::Timestamptz, _) => {
            let t = text.trim_end_matches('Z').replacen('T', " ", 1);
            let t = match t.split_once('.') {
                Some((a, f)) => {
                    let f = f.trim_end_matches('0');
                    if f.is_empty() { a.to_string() } else { format!("{a}.{f}") }
                }
                None => t,
            };
            Val::Text(format!("{t}+00"))
        }
        _ => Val::Text(text),
    }
}

/// The occurrence column of a node type's twins: `seq` (with the prefix of an ancestor's
/// level), or `<type>_seq` when a key part of the type is itself called `seq`, which would
/// otherwise be two columns of one name and a primary key that repeats a column (issue 141).
fn twin_name(prefix: &str, ty: &TypeInfo) -> String {
    if ty.key.iter().any(|k| sql_name(&k.name) == "seq") { format!("{prefix}{}_seq", sql_name(&ty.name)) } else { format!("{prefix}seq") }
}

/// The schema's views over the tables the session sees (spec/schema.md 4.19): the columns of the
/// base table under the view's names, so that the session's grants, masks, row rules and hidden
/// fields are those of the base data. A column the session does not see is not in the view, and a
/// view of a table it does not see is not there.
fn views(n: &Native, out: &mut Vec<(Table, Read)>) {
    let mut add = vec![];
    for (name, view) in &n.views {
        let Some(agg) = n.aggs.get(&view.aggregate) else { continue };
        let Some(ty) = view.path.last().and_then(|t| agg.types.iter().position(|x| &x.name == t)) else { continue };
        let Some((base, read)) = out.iter().find(|(t, _)| t.dbd == agg.name && t.seg == ty) else { continue };
        let mut table = base.clone();
        table.columns = view
            .columns
            .iter()
            .filter_map(|(column, source, _)| {
                let src = match source {
                    oliviadb_schema::view::Source::Key { level, part } => ColSrc::KeyPart(*level, *part),
                    oliviadb_schema::view::Source::Field(f) => ColSrc::Field(f.clone()),
                };
                let mut c = base.columns.iter().find(|c| c.src == src)?.clone();
                c.name = sql_name(column);
                Some(c)
            })
            .collect();
        if table.columns.is_empty() {
            continue;
        }
        // The key is the view's when the view has all of it.
        let key: Option<Vec<usize>> = base.pk.iter().map(|&k| table.columns.iter().position(|c| c.src == base.columns[k].src)).collect();
        table.pk = key.unwrap_or_default();
        table.fk = None;
        table.kind = TableKind::View;
        table.name = sql_name(name);
        table.view_of = Some(base.qualified());
        table.schema = "public".into();
        add.push((table, read.clone()));
    }
    out.extend(add);
}

/// The tables a session sees, and how it reads each (by table index).
fn tables(n: &Native, v: &View) -> Result<(Vec<Table>, Vec<Read>), String> {
    let mut out: Vec<(Table, Read)> = vec![];
    for agg in n.aggs.values() {
        let schema = sql_name(&agg.name);
        let names: Vec<String> = agg.types.iter().map(|t| t.name.clone()).collect();
        for ty in 0..agg.types.len() {
            let path = type_path(agg, ty);
            let list = v.guard.check(&guard_path(agg, &path, true), &Access::List { limit: Some(1) });
            let get = v.guard.check(&guard_path(agg, &path, false), &Access::Get);
            let has_row_rule = path.iter().any(|&s| v.guard.profile.rows.iter().any(|r| r.on == agg.types[s].tpath));
            let ancestors_have_row_rule = path[..path.len().saturating_sub(1)]
                .iter()
                .any(|&s| agg.types[s].expiry.is_some() || v.guard.profile.rows.iter().any(|r| r.on == agg.types[s].tpath));
            let read = match (list.allowed, get.allowed) {
                (true, _) => Read { decision: list, listable: true, has_row_rule, ancestors_have_row_rule },
                (false, true) => Read { decision: get, listable: false, has_row_rule, ancestors_have_row_rule },
                _ => continue,
            };
            let t = &agg.types[ty];
            let mut cols: Vec<Column> = vec![];
            let mut pk = vec![];
            let mut fk_cols = vec![];
            let mut fk_parent_cols = vec![];
            let mut unique = vec![];
            let mut keyed = vec![];
            let mut key_parts = vec![];
            for (lvl, &s) in path.iter().enumerate() {
                let anc = &agg.types[s];
                let own = lvl + 1 == path.len();
                let prefix = if own { String::new() } else { format!("{}_", sql_name(&anc.name)) };
                let parent_prefix = |lvl: usize| if lvl + 2 == path.len() { String::new() } else { format!("{}_", sql_name(&anc.name)) };
                for (pi, kp) in anc.key.iter().enumerate() {
                    if !own {
                        fk_cols.push(cols.len());
                        fk_parent_cols.push(format!("{}{}", parent_prefix(lvl), sql_name(&kp.name)));
                    }
                    pk.push(cols.len());
                    cols.push(Column {
                        name: format!("{prefix}{}", sql_name(&kp.name)),
                        ty: sql_type(&kp.ty),
                        src: ColSrc::KeyPart(lvl, pi),
                        attr: None,
                        mask: None,
                        pdata: false,
                        not_null: true,
                        enum_members: members_of(&kp.ty),
                    });
                }
                let twin = agg.twin(s);
                unique.push(!twin);
                keyed.push(!anc.key.is_empty());
                key_parts.push(anc.key.len());
                if twin {
                    if !own {
                        fk_cols.push(cols.len());
                        fk_parent_cols.push(twin_name(&parent_prefix(lvl), anc));
                    }
                    pk.push(cols.len());
                    cols.push(Column {
                        name: twin_name(&prefix, anc),
                        ty: SqlType::Int4,
                        src: ColSrc::Seq(lvl),
                        attr: None,
                        mask: None,
                        pdata: false,
                        not_null: true,
                        enum_members: vec![],
                    });
                }
            }
            for f in t.node.all_fields() {
                let d = &read.decision;
                if d.fields.as_ref().is_some_and(|fs| !fs.contains(&f.name)) || d.except.contains(&f.name) {
                    continue;
                }
                let mask = Native::mask_of(v, agg, t, &f.name);
                let mut name = sql_name(&f.name);
                while cols.iter().any(|c| c.name == name) {
                    name.push('_');
                }
                let ty = if mask.is_some() { SqlType::Text } else { sql_type(&f.ty) };
                let enum_members = if mask.is_some() { vec![] } else { members_of(&f.ty) };
                cols.push(Column {
                    name,
                    enum_members,
                    ty,
                    src: ColSrc::Field(f.name.clone()),
                    attr: Some(format!("{}.{}", t.tpath, f.name)),
                    mask,
                    pdata: false,
                    // A required field of the type itself always has a value; an optional one
                    // may be absent, and a field of a variant case is absent in the other cases.
                    not_null: !f.optional && t.node.fields.iter().any(|x| x.number == f.number),
                });
            }
            let tname = if names.iter().filter(|x| **x == t.name).count() > 1 { sql_name(&t.tpath) } else { sql_name(&t.name) };
            let fk = (path.len() > 1).then(|| {
                let p = &agg.types[path[path.len() - 2]];
                let pname = if names.iter().filter(|x| **x == p.name).count() > 1 { sql_name(&p.tpath) } else { sql_name(&p.name) };
                ForeignKey { parent: pname, cols: fk_cols, parent_cols: fk_parent_cols }
            });
            out.push((
                Table {
                    oid: 0,
                    schema: schema.clone(),
                    name: tname,
                    dbd: agg.name.clone(),
                    seg: ty,
                    segname: t.name.clone(),
                    path,
                    kind: TableKind::Base,
                    variant: None,
                    view_of: None,
                    columns: cols,
                    pk,
                    fk,
                    unique,
                    keyed,
                    key_parts,
                    variants: vec![],
                    key_aliases: vec![],
                },
                read,
            ));
        }
    }
    views(n, &mut out);
    out.sort_by(|(a, _), (b, _)| (&a.schema, a.path.len(), &a.name).cmp(&(&b.schema, b.path.len(), &b.name)));
    let mut order: Vec<usize> = (0..out.len()).collect();
    order.sort_by(|&a, &b| (&out[a].0.schema, &out[a].0.name).cmp(&(&out[b].0.schema, &out[b].0.name)));
    for (i, ix) in order.into_iter().enumerate() {
        out[ix].0.oid = 16384 + 2 * i as u32;
    }
    Ok(out.into_iter().unzip())
}

/// How one SQL column is decoded straight from a stored node's bytes and key.
enum ColPlan {
    /// Single ascending binary-collation string key of a root table without twins or subject encryption.
    RootStrKey,
    KeyPart {
        lvl: usize,
        part: usize,
        sql_ty: SqlType,
        schema_ty: Type,
    },
    Seq(usize),
    Field {
        at: FieldAt,
        sql_ty: SqlType,
        mask: Option<oliviadb_memory::policy::MaskHow>,
    },
    Const(Val),
    Null,
}

/// Precomputed per-(table, writer layout) direct byte-to-[`Val`] row decoder.
struct SqlRowPlan {
    codec: Arc<Codec>,
    has_tail: bool,
    root_str_key: bool,
    cols: Vec<ColPlan>,
}

fn pg_timestamptz_from_micros(micros: i64) -> Val {
    let text = oliviadb_schema::codec::timestamp_text(micros);
    let t = text.trim_end_matches('Z').replacen('T', " ", 1);
    let t = match t.split_once('.') {
        Some((a, f)) => {
            let f = f.trim_end_matches('0');
            if f.is_empty() { a.to_string() } else { format!("{a}.{f}") }
        }
        None => t,
    };
    Val::Text(format!("{t}+00"))
}

fn key_val_to_sql(sql_ty: SqlType, schema_ty: &Type, kv: &KeyValue) -> Val {
    match (schema_ty, sql_ty, kv) {
        (Type::String { .. } | Type::Text | Type::Ref { .. } | Type::Enum(_), _, KeyValue::Str(s)) => Val::Text(s.clone()),
        (Type::Bool, SqlType::Bool, KeyValue::Bool(b)) => Val::Bool(*b),
        (Type::Float64, SqlType::Float8, KeyValue::Float(f)) => Val::Float(*f),
        (Type::Bytes(_), SqlType::Bytea, KeyValue::Bytes(b)) => Val::Bytes(b.clone()),
        (Type::Date, SqlType::Date, KeyValue::Int(d)) => Val::Text(oliviadb_schema::codec::date_text(*d as i64)),
        (Type::Timestamp, SqlType::Timestamptz, KeyValue::Int(us)) => pg_timestamptz_from_micros(*us as i64),
        (Type::Decimal { scale, .. }, SqlType::Numeric(..), KeyValue::Int(i)) => Val::Num(Dec { m: *i, s: *scale as u32 }),
        (Type::Int { .. }, SqlType::Int2 | SqlType::Int4 | SqlType::Int8, KeyValue::Int(i)) => Val::Int(*i as i64),
        (Type::Int { .. }, SqlType::Int2 | SqlType::Int4 | SqlType::Int8, KeyValue::Uint(u)) => Val::Int(*u as i64),
        (Type::Int { .. }, SqlType::Numeric(..), KeyValue::Int(i)) => Val::Num(Dec { m: *i, s: 0 }),
        (Type::Int { .. }, SqlType::Numeric(..), KeyValue::Uint(u)) => Val::Num(Dec { m: *u as i128, s: 0 }),
        _ => value(sql_ty, &stored_code(schema_ty, oliviadb_schema::codec::key_json(schema_ty, kv))),
    }
}

fn decode_field_direct(
    codec: &Codec,
    at: &FieldAt,
    sql_ty: SqlType,
    mask: Option<&oliviadb_memory::policy::MaskHow>,
    data: &[u8],
    tails: &[&[u8]],
    tkey: &[u8; 32],
) -> Result<Val, String> {
    if let Some(h) = mask {
        // An absent value is masked as the empty text, as on the general path
        // (`native::text_of`; spec/schema.md 3): a mask must not tell whether the field has one.
        let j = codec.decode_at(at, data, tails).map_err(|e| sqlstate(internal(e)))?;
        return Ok(Val::Text(oliviadb_memory::policy::mask_value(h, &crate::native::text_of(&j), tkey)));
    }
    if !at.is_present(data) {
        return Ok(Val::Null);
    }
    match at {
        FieldAt::Tail(i, _) => {
            let s = std::str::from_utf8(tails[*i]).map_err(|_| sqlstate(internal("a text field that is not UTF-8")))?;
            Ok(Val::Text(s.to_owned()))
        }
        FieldAt::Fixed { offset, length, scale, ty, .. } => {
            let b = data.get(*offset..*offset + *length).ok_or_else(|| sqlstate(internal("truncated fixed field")))?;
            Ok(match ty {
                Type::String { .. } => {
                    let s = std::str::from_utf8(b).map_err(|_| sqlstate(internal("not UTF-8")))?.trim_end_matches(' ');
                    Val::Text(s.to_owned())
                }
                Type::Enum(vals) => {
                    let stored = std::str::from_utf8(b).map_err(|_| sqlstate(internal("not UTF-8")))?.trim_end_matches(' ');
                    if !vals.iter().any(|v| v.value == stored) {
                        return Err(sqlstate(internal(format!("stored value {stored:?} is no member of the enum"))));
                    }
                    Val::Text(stored.to_owned())
                }
                Type::Int { signed, .. } => {
                    let v = oliviadb_schema::codec::be_int(b, *signed);
                    if matches!(sql_ty, SqlType::Numeric(..)) { Val::Num(Dec { m: v, s: 0 }) } else { Val::Int(v as i64) }
                }
                Type::Decimal { .. } => {
                    let m = oliviadb_schema::codec::packed_decode(b).map_err(|e| sqlstate(internal(e)))?;
                    Val::Num(Dec { m, s: *scale })
                }
                Type::Bool => match b {
                    [0] => Val::Bool(false),
                    [1] => Val::Bool(true),
                    _ => return Err(sqlstate(internal(format!("bool byte {:02X}", b[0])))),
                },
                Type::Float64 => {
                    let arr: [u8; 8] = b.try_into().map_err(|_| sqlstate(internal("float64 length")))?;
                    let f = f64::from_be_bytes(arr);
                    if !f.is_finite() {
                        return Err(sqlstate(internal("a float64 that is not finite")));
                    }
                    Val::Float(f)
                }
                Type::Bytes(_) => Val::Bytes(b.to_vec()),
                Type::Date => Val::Text(oliviadb_schema::codec::date_text(oliviadb_schema::codec::be_int(b, true) as i64)),
                Type::Timestamp => pg_timestamptz_from_micros(oliviadb_schema::codec::be_int(b, true) as i64),
                Type::Text | Type::Ref { .. } => return Err(sqlstate(internal("not a fixed field"))),
            })
        }
    }
}

/// Fast single-component root string key decode without allocating `Vec<Comp>` or `Vec<Step>`.
fn decode_root_str_key(agg: &Agg, seg: usize, body: &[u8]) -> Result<String, String> {
    let code = agg.core.types[seg].code.to_be_bytes();
    if body.len() >= 4 && body[0] == code[0] && body[1] == code[1] && body[body.len() - 2] == 0 && body[body.len() - 1] == 1 {
        let raw = &body[2..body.len() - 2];
        if !raw.contains(&0) {
            return std::str::from_utf8(raw).map(str::to_owned).map_err(|_| sqlstate(internal("root key is not UTF-8")));
        }
    }
    let st = agg.steps_of(body).map_err(sqlstate)?;
    match st.first().and_then(|s| s.key.first()) {
        Some(KeyValue::Str(s)) => Ok(s.clone()),
        _ => Err(sqlstate(internal("unexpected root key component"))),
    }
}

/// One session's reads of native aggregates.
pub struct NativeData {
    app: Arc<App>,
    native: Arc<Native>,
    caller: Caller,
    guard: Arc<oliviadb_schema::guard::Guard>,
    tkey: [u8; 32],
    /// Per table (by object id), how it is read.
    reads: HashMap<u32, Read>,
    /// Per-(table oid, writer layout) fast byte-to-Val decoders (`None`: use general path).
    plans: RefCell<HashMap<(u32, u32), Option<SqlRowPlan>>>,
}

fn sqlstate(p: crate::Problem) -> String {
    let code = match p.status {
        403 => "42501",
        429 => "53400",
        503 => "57P03",
        _ => "XX000",
    };
    format!("{code}:{}", p.detail)
}

impl NativeData {
    fn read_of(&self, t: &Table) -> Result<&Read, String> {
        self.reads.get(&t.oid).ok_or_else(|| format!("XX000:table {} has no read plan", t.qualified()))
    }

    fn view(&self) -> View<'_> {
        View { guard: self.guard.clone(), caller: &self.caller, tkey: self.tkey, via: None }
    }

    fn mem(&self) -> &Arc<oliviadb_memory::Memory> {
        self.app.core.memory()
    }

    fn build_plan(&self, src: &mut dyn Src, agg: &Agg, t: &Table, v: &View<'_>, layout: u32) -> Result<Option<SqlRowPlan>, String> {
        let ti = &agg.types[t.seg];
        let codec = self.native.read_codec(src, layout, &ti.codec).map_err(sqlstate)?;
        if Native::has_rows(v, ti) || ti.expiry.is_some() || (ti.codec.id != codec.id && ti.codec.backfills_over(&codec)) {
            return Ok(None);
        }
        let Some(at_list) = codec.fields_at() else {
            return Ok(None);
        };
        let mut by_name: HashMap<String, FieldAt> = at_list.into_iter().collect();
        let mut defaults: HashMap<String, Json> = HashMap::new();
        if ti.codec.id != codec.id {
            for (k, x) in ti.codec.defaults_since(&codec) {
                defaults.insert(k, x);
            }
        }
        let field_types: HashMap<&str, &Type> = ti.node.all_fields().map(|f| (f.name.as_str(), &f.ty)).collect();
        let root_str_key = t.path.len() == 1
            && !agg.twin(t.seg)
            && !agg.subject
            && agg.core.types[t.seg].bucket_len == 0
            && matches!(
                agg.core.types[t.seg].parts.as_slice(),
                [p] if !p.desc && matches!(p.ty, PartType::String(Collation::Binary))
            )
            && matches!(ti.key.as_slice(), [kp] if matches!(kp.ty, Type::String { .. } | Type::Text));
        let mut has_tail = false;
        let mut cols = Vec::with_capacity(t.columns.len());
        for c in &t.columns {
            match &c.src {
                ColSrc::KeyPart(l, p) => {
                    if root_str_key && *l == 0 && *p == 0 {
                        cols.push(ColPlan::RootStrKey);
                    } else {
                        let kti = &agg.types[t.path[*l]];
                        cols.push(ColPlan::KeyPart { lvl: *l, part: *p, sql_ty: c.ty, schema_ty: kti.key[*p].ty.clone() });
                    }
                }
                ColSrc::Seq(l) => cols.push(ColPlan::Seq(*l)),
                ColSrc::Field(name) => {
                    if let Some(at) = by_name.remove(name) {
                        if matches!(at, FieldAt::Tail(..)) {
                            has_tail = true;
                        }
                        cols.push(ColPlan::Field { at, sql_ty: c.ty, mask: c.mask.clone() });
                    } else if let Some(def) = defaults.get(name) {
                        let val = match &c.mask {
                            Some(h) => Val::Text(oliviadb_memory::policy::mask_value(h, &crate::native::text_of(def), &v.tkey)),
                            None => match field_types.get(name.as_str()) {
                                Some(ft) => value(c.ty, &stored_code(ft, def.clone())),
                                None => value(c.ty, def),
                            },
                        };
                        cols.push(ColPlan::Const(val));
                    } else {
                        cols.push(ColPlan::Null);
                    }
                }
                ColSrc::Key(_) => cols.push(ColPlan::Null),
            }
        }
        Ok(Some(SqlRowPlan { codec, has_tail, root_str_key, cols }))
    }

    #[allow(clippy::too_many_arguments)]
    fn decode_row(
        &self,
        src: &mut crate::native::keys::Snap<'_>,
        agg: &Agg,
        t: &Table,
        v: &View<'_>,
        read: &Read,
        tenant: &str,
        key: &[u8],
        body: &[u8],
        st: Option<&[Step]>,
        stored: &[u8],
        counters: &[Option<(Vec<u8>, u32)>],
    ) -> Result<Option<Vec<Val>>, String> {
        let (m, n) = Meta::decode(stored).ok_or_else(|| sqlstate(internal("a native node without a version header")))?;
        if m.layout == 0 {
            return Err(sqlstate(internal("a native node without a writer layout")));
        }
        let plan_key = (t.oid, m.layout);
        if !self.plans.borrow().contains_key(&plan_key) {
            let p = self.build_plan(src, agg, t, v, m.layout)?;
            self.plans.borrow_mut().insert(plan_key, p);
        }
        let plans = self.plans.borrow();
        if let Some(Some(plan)) = plans.get(&plan_key).filter(|_| !DIRECT_DECODE_OFF.load(Ordering::Relaxed)) {
            let depth = t.path.len();
            let decoded_st;
            let st_ref: Option<&[Step]> = if plan.root_str_key && !read.ancestors_have_row_rule {
                None
            } else {
                match st {
                    Some(s) => Some(s),
                    None => {
                        decoded_st = agg.steps_of(body).map_err(sqlstate)?;
                        Some(&decoded_st)
                    }
                }
            };
            if read.ancestors_have_row_rule
                && let Some(s) = st_ref
                && !self.native.ancestors_visible(v, src, agg, s, depth - 1).map_err(sqlstate)?
            {
                return Ok(None);
            }
            let plain;
            let data = if agg.subject {
                let s = st_ref.ok_or_else(|| sqlstate(internal("missing steps for sealed subject")))?;
                let id = Native::subject_kek(agg, tenant, &s[0]);
                let Some(k) = self.native.record_key(&id).map_err(sqlstate)? else { return Ok(None) };
                plain = oliviadb_memory::crypto::open_raw(&k, &stored[n..], key).map_err(|e| sqlstate(internal(format!("sealed node: {e}"))))?;
                &plain[..]
            } else {
                &stored[n..]
            };
            let mut tails = vec![];
            if plan.has_tail {
                plan.codec.tail_of(data, &mut tails).map_err(|e| sqlstate(internal(e)))?;
            }
            let mut row = Vec::with_capacity(plan.cols.len());
            for cp in &plan.cols {
                let val = match cp {
                    ColPlan::RootStrKey => Val::Text(decode_root_str_key(agg, t.seg, body)?),
                    ColPlan::KeyPart { lvl, part, sql_ty, schema_ty } => {
                        let s = st_ref.ok_or_else(|| sqlstate(internal("missing steps")))?;
                        key_val_to_sql(*sql_ty, schema_ty, &s[*lvl].key[*part])
                    }
                    ColPlan::Seq(l) => Val::Int(counters[*l].as_ref().map_or(1, |(_, c)| *c) as i64),
                    ColPlan::Field { at, sql_ty, mask } => decode_field_direct(&plan.codec, at, *sql_ty, mask.as_ref(), data, &tails, &v.tkey)?,
                    ColPlan::Const(val) => val.clone(),
                    ColPlan::Null => Val::Null,
                };
                row.push(val);
            }
            DIRECT_ROW_DECODES.fetch_add(1, Ordering::Relaxed);
            return Ok(Some(row));
        }
        drop(plans);
        // General fallback (variants, conditional tail fields, row rules on this type, backfills).
        let decoded_st;
        let st_ref: &[Step] = match st {
            Some(s) => s,
            None => {
                decoded_st = agg.steps_of(body).map_err(sqlstate)?;
                &decoded_st
            }
        };
        let depth = t.path.len();
        let ty: &TypeInfo = &agg.types[t.seg];
        let fields = match self.native.open_value_steps(src, agg, tenant, key, st_ref, stored, true, false).map_err(sqlstate)? {
            Opened::Fields(f, _) => f,
            Opened::Erased | Opened::Expired => return Ok(None),
        };
        if !self.native.admits(v, src, ty, &fields).map_err(sqlstate)? || !self.native.ancestors_visible(v, src, agg, st_ref, depth - 1).map_err(sqlstate)? {
            return Ok(None);
        }
        let field_types: HashMap<&str, &Type> = ty.node.all_fields().map(|f| (f.name.as_str(), &f.ty)).collect();
        Ok(Some(
            t.columns
                .iter()
                .map(|c| match &c.src {
                    ColSrc::KeyPart(l, p) => {
                        let ti = &agg.types[t.path[*l]];
                        let kty = &ti.key[*p].ty;
                        key_val_to_sql(c.ty, kty, &st_ref[*l].key[*p])
                    }
                    ColSrc::Seq(l) => Val::Int(counters[*l].as_ref().map_or(1, |(_, c)| *c) as i64),
                    ColSrc::Field(name) => match fields.iter().find(|(k, _)| k == name) {
                        None => Val::Null,
                        Some((_, x)) => match &c.mask {
                            Some(h) => Val::Text(oliviadb_memory::policy::mask_value(h, &crate::native::text_of(x), &v.tkey)),
                            None => match field_types.get(name.as_str()) {
                                Some(ft) => value(c.ty, &stored_code(ft, x.clone())),
                                None => value(c.ty, x),
                            },
                        },
                    },
                    ColSrc::Key(_) => Val::Null,
                })
                .collect(),
        ))
    }
}

impl Data for NativeData {
    fn vector_search(&self, name: &str, body: &str, budget: &Budget) -> Result<String, String> {
        if body.len() > 128 << 10 {
            return Err("54000:vector search request exceeds 128 KiB".into());
        }
        let b = crate::native::body_obj(body.as_bytes()).map_err(|p| format!("22023:{}", p.detail))?;
        self.native.vector_search_budget(&self.app, &self.caller, name, &b, Some(budget)).map(|v| v.to_string()).map_err(|p| match p.status {
            400 | 422 => format!("22023:{}", p.detail),
            404 => format!("42704:{}", p.detail),
            413 => format!("54000:{}", p.detail),
            499 => format!("57014:{}", p.detail),
            _ => sqlstate(p),
        })
    }

    fn now_version(&self) -> u64 {
        self.mem().state.native_read(|_, visible| visible)
    }

    fn version_of(&self, a: &AsOf, _agg: Option<&str>) -> Result<u64, String> {
        let (visible, kept) = self.mem().state.native_read(|db, visible| (visible, db.gc_watermark()));
        let v = match a {
            AsOf::Version(v) => *v,
            AsOf::Timestamp(ts) => {
                // `timestamp_micros` counts from 2000-01-01, 946 684 800 000 ms after 1970-01-01.
                // UTC `YYYY-MM-DD HH:MM:SS[.ffffff]`, or an RFC 3339 date-time as HTTP's `as_of` takes.
                oliviadb_sql::datetime::check_fields(ts)?;
                let ms = match oliviadb_sql::value::timestamp_micros(ts.trim()) {
                    Some(us) => us.div_euclid(1000) + 946_684_800_000,
                    None => {
                        let (us, _) = oliviadb_schema::codec::parse_timestamp_cmp(ts.trim())
                            .map_err(|_| format!("22007:invalid timestamp '{ts}' (YYYY-MM-DD HH:MM:SS[.ffffff] in UTC, or RFC 3339)"))?;
                        us.div_euclid(1000)
                    }
                };
                if ms < 0 {
                    return Err(format!("22023:{ts} is before 1970"));
                }
                // The newest version at or before the time: its milliseconds, any counter.
                let v = ((ms as u64) << 16) | 0xFFFF;
                if v > visible {
                    // The moment has passed and nothing was committed since: the newest state.
                    if !crate::native::version_is_past(v) {
                        return Err(format!("22023:{ts} UTC is not reached yet (this node holds up to version {visible})"));
                    }
                    return Ok(visible);
                }
                v
            }
            AsOf::TimestampParam(n) => return Err(format!("08P01:AS OF TIMESTAMP ${n} was not bound")),
            AsOf::Source(_) => return Err("0A000:AS OF SOURCE reads a replicated DL/I database as of its source system's time; native aggregates have none (AS OF VERSION or AS OF TIMESTAMP)".into()),
        };
        // A version whose moment has passed with no commit since is the newest state.
        let v = if v > visible && crate::native::version_is_past(v) { visible } else { v };
        if v > visible {
            return Err(format!("22023:version {v} is not reached yet (this node holds up to {visible})"));
        }
        if v < kept {
            return Err(format!("22023:version {v} is older than the versions kept ({kept})"));
        }
        Ok(v)
    }

    fn begin(&self, as_of: bool) -> Result<(), String> {
        for d in [self.guard.consistency(self.app.provider.freshness(), as_of), self.guard.quota(crate::native::now_ms())] {
            if !d.allowed {
                return Err(sqlstate(crate::native::problem_of(&d)));
            }
        }
        Ok(())
    }

    fn row_rule(&self, t: &Table) -> bool {
        self.reads.get(&t.oid).is_some_and(|r| r.has_row_rule)
    }

    fn explain_index(&self, t: &Table, hint: &Hint) -> Option<String> {
        if !self.read_of(t).ok()?.listable {
            return None;
        }
        let agg = self.native.agg(&t.dbd).ok()?;
        let view = self.view();
        self.index_prefix(t, agg, &view, hint, false).map(|(name, _)| name)
    }

    fn key_ordered(&self) -> bool {
        true
    }

    fn key_ordered_table(&self, t: &Table) -> bool {
        self.native.agg(&t.dbd).is_ok_and(|agg| {
            t.path.iter().all(|&s| {
                let ct = &agg.core.types[s];
                ct.bucket_len == 0 && ct.parts.iter().all(|p| !p.desc && matches!(p.ty, PartType::String(Collation::Binary) | PartType::Int | PartType::Uint))
            })
        })
    }

    /// Read backwards unless a level of the path holds twins (their occurrence numbers
    /// count forward from the first).
    fn key_reverse(&self, t: &Table) -> bool {
        self.native.agg(&t.dbd).is_ok_and(|agg| !t.path.iter().any(|&s| agg.twin(s)))
    }

    fn rows(&self, t: &Table, at: u64, fixed: &[Fixed], budget: &Budget, f: &mut dyn FnMut(&[Val]) -> Result<bool, String>) -> Result<(), String> {
        self.rows_hinted(t, at, fixed, &Hint::default(), budget, f)
    }

    fn rows_hinted(
        &self,
        t: &Table,
        at: u64,
        fixed: &[Fixed],
        hint: &Hint,
        budget: &Budget,
        f: &mut dyn FnMut(&[Val]) -> Result<bool, String>,
    ) -> Result<(), String> {
        self.rows_hinted_owned(t, at, fixed, hint, budget, &mut |r| f(&r))
    }

    fn rows_hinted_owned(
        &self,
        t: &Table,
        at: u64,
        fixed: &[Fixed],
        hint: &Hint,
        budget: &Budget,
        f: &mut dyn FnMut(Vec<Val>) -> Result<bool, String>,
    ) -> Result<(), String> {
        let read = self.read_of(t)?;
        let whole_key =
            fixed.len() == t.path.len() && fixed.iter().enumerate().all(|(l, x)| (t.key_parts[l] == 0 || x.key.is_some()) && (t.unique[l] || x.nth.is_some()));
        if !read.listable && !whole_key {
            return Err(format!(
                "42501:the profile grants reading {} by its key only (get), not listing it: give every key column ({})",
                t.qualified(),
                t.pk.iter().map(|&c| t.columns[c].name.clone()).collect::<Vec<_>>().join(", ")
            ));
        }
        let n = &self.native;
        let agg = n.agg(&t.dbd).map_err(sqlstate)?;
        let v = self.view();
        let tenant = self.caller.identity.tenant.as_str();
        let depth = t.path.len();
        let ns_bytes = agg.ns(tenant);
        let ns_len = ns_bytes.len();
        let observe = || {
            if read.decision.observed {
                Native::observe(&self.app, &v, &guard_path(agg, &t.path, read.listable), &read.decision);
            }
        };
        let has_twins = t.path.iter().any(|&s| agg.twin(s));
        // Direct point lookup when the whole key is fixed and no level holds twins.
        if whole_key && !has_twins {
            let mut steps = Vec::with_capacity(depth);
            for (lvl, fx) in fixed.iter().enumerate().take(depth) {
                let s = t.path[lvl];
                let ti = &agg.types[s];
                let mut key = Vec::with_capacity(ti.key.len());
                if let Some(texts) = &fx.key {
                    for (kp, x) in ti.key.iter().zip(texts) {
                        match oliviadb_schema::codec::key_from_text(&kp.ty, &member_name(&kp.ty, x)) {
                            Ok(k) => key.push(k),
                            Err(_) => return Ok(()),
                        }
                    }
                }
                steps.push(Step { ty: s, key, ord: None });
            }
            let key = agg.key(tenant, &steps).map_err(sqlstate)?;
            let empty_counters: Vec<Option<(Vec<u8>, u32)>> = vec![None; depth];
            let row = self.mem().state.native_read(|db, _| -> Result<Option<Vec<Val>>, String> {
                budget.charge(true)?;
                let mut src = crate::native::keys::Snap { db, txn: Txn::new(at) };
                let Some(stored) = src.get(&key).map_err(sqlstate)? else { return Ok(None) };
                self.decode_row(&mut src, agg, t, &v, read, tenant, &key, &key[ns_len..], Some(&steps), &stored, &empty_counters)
            })?;
            observe();
            if let Some(r) = row {
                budget.check()?;
                let _ = f(r)?;
            }
            return Ok(());
        }
        // Through a lookup index, when equalities give every part of one that is synchronous.
        let mut through = if fixed.is_empty() && !hint.reverse { self.index_prefix(t, agg, &v, hint, true) } else { None };
        // At this statement's snapshot an incomplete index is not a plan:
        // use the ordinary node scan, including for historical statements.
        if let Some((name, _)) = &through
            && !self.native.external()
        {
            let ix = self.native.indexes.iter().find(|i| i.name == *name).unwrap();
            let ready = self
                .mem()
                .state
                .native_read(|db, _| {
                    let ready = crate::native::build::ready(&mut crate::native::keys::Snap { db, txn: Txn::new(at) }, ix)?;
                    Ok::<_, crate::Problem>(ready || crate::native::build::whole(db, ix)?)
                })
                .map_err(sqlstate)?;
            if !ready {
                through = None;
            }
        }
        if fixed.is_empty() && !hint.reverse {
            // For the index advisor: the equalities were read through an index, or went over the whole type.
            match &through {
                Some((name, _)) => self.app.metrics.usage.read(name),
                None => {
                    let fields: Vec<(String, bool)> = hint
                        .eq
                        .iter()
                        .filter_map(|(c, _)| match &t.columns[*c].src {
                            ColSrc::Field(f) => Some((f.clone(), true)),
                            _ => None,
                        })
                        .collect();
                    self.app.metrics.usage.scan(&agg.name, t.seg, &fields, true, 0, 0);
                }
            }
        }
        if let Some((name, prefix)) = through {
            let empty_counters: Vec<Option<(Vec<u8>, u32)>> = vec![None; depth];
            let rows: Vec<Vec<Val>> = self.mem().state.native_read(|db, _| -> Result<Vec<Vec<Val>>, String> {
                let mut src = crate::native::keys::Snap { db, txn: Txn::new(at) };
                let end = oliviadb_core::pathkey::prefix_successor(&prefix);
                let mut out = vec![];
                for (_, node) in src.scan(&prefix, end.as_deref()).map_err(sqlstate)? {
                    budget.charge(true)?;
                    let Some(stored) = src.get(&node).map_err(sqlstate)? else { continue };
                    let Some(body) = node.get(ns_len..) else { continue };
                    let Ok(st) = agg.steps_of(body) else { continue };
                    if st.len() != depth || st.iter().zip(&t.path).any(|(a, &b)| a.ty != b) {
                        continue;
                    }
                    if let Some(row) = self.decode_row(&mut src, agg, t, &v, read, tenant, &node, body, Some(&st), &stored, &empty_counters)? {
                        out.push(row);
                    }
                }
                Ok(out)
            })?;
            let _ = name;
            observe();
            for r in rows {
                budget.check()?;
                if !f(r)? {
                    break;
                }
            }
            return Ok(());
        }
        type KeySpan = (Vec<u8>, Option<Vec<u8>>);
        type RowBatch = (Vec<Vec<Val>>, Option<Vec<u8>>);
        // Where the walk starts and ends: the fixed levels, then a bound on the next key.
        // Only needs a store read if a fixed level holds twins.
        let needs_db_for_span = fixed.iter().enumerate().take(depth).any(|(lvl, fx)| fx.key.is_some() && fx.nth.is_some() && agg.twin(t.path[lvl]));
        let build_span = |src: Option<&mut crate::native::keys::Snap<'_>>| -> Result<Option<KeySpan>, String> {
            let mut src = src;
            let mut steps: Vec<Step> = vec![];
            let mut start = ns_bytes.clone();
            let mut open = false;
            for (lvl, fx) in fixed.iter().enumerate().take(depth) {
                let s = t.path[lvl];
                let ti = &agg.types[s];
                let Some(texts) = &fx.key else {
                    open = true;
                    break;
                };
                let mut key = vec![];
                for (kp, x) in ti.key.iter().zip(texts) {
                    match oliviadb_schema::codec::key_from_text(&kp.ty, &member_name(&kp.ty, x)) {
                        Ok(k) => key.push(k),
                        // A value the key part cannot hold matches no row.
                        Err(_) => return Ok(None),
                    }
                }
                if agg.twin(s) {
                    let Some(nth) = fx.nth else {
                        start = agg.level_prefix(tenant, &steps, s, &key).map_err(sqlstate)?;
                        open = true;
                        break;
                    };
                    let src = src.as_deref_mut().ok_or_else(|| sqlstate(internal("twin resolution requires snapshot")))?;
                    let tw = agg.twins(src, tenant, &steps, s, &key).map_err(sqlstate)?;
                    let Some((k, _)) = tw.get(nth as usize - 1) else { return Ok(None) };
                    let st = agg.steps_of(&k[ns_len..]).map_err(sqlstate)?.pop().ok_or_else(|| internal("a twin without a level")).map_err(sqlstate)?;
                    steps.push(st);
                } else {
                    steps.push(Step { ty: s, key, ord: None });
                }
                start = agg.key(tenant, &steps).map_err(sqlstate)?;
            }
            let mut end = oliviadb_core::pathkey::prefix_successor(&start);
            // The next level's first key part from the bound: its entries (and their
            // subtrees) from there on. Only a level whose key is one ascending text or integer.
            if !open
                && steps.len() == fixed.len()
                && fixed.len() < depth
                && let Some(lo) = &hint.lower
            {
                let s = t.path[fixed.len()];
                let ti = &agg.types[s];
                if let [kp] = &ti.key[..]
                    && !kp.desc
                    && matches!(kp.ty, Type::String { .. } | Type::Text | Type::Int { .. })
                    && t.columns[lo.col].src == ColSrc::KeyPart(fixed.len(), 0)
                    && let Ok(kv) = oliviadb_schema::codec::key_from_text(&kp.ty, &member_name(&kp.ty, &lo.text))
                    && let Ok(p) = agg.level_prefix(tenant, &steps, s, &[kv])
                {
                    let from = if lo.inclusive { Some(p) } else { oliviadb_core::pathkey::prefix_successor(&p) };
                    match from {
                        Some(from) if from > start => start = from,
                        Some(_) => {}
                        None => return Ok(None),
                    }
                }
            }
            // And an upper bound the same way: the entries below the key above it (or below
            // it, when exclusive).
            if !open
                && steps.len() == fixed.len()
                && fixed.len() < depth
                && let Some(hi) = &hint.upper
            {
                let s = t.path[fixed.len()];
                let ti = &agg.types[s];
                if let [kp] = &ti.key[..]
                    && !kp.desc
                    && matches!(kp.ty, Type::String { .. } | Type::Text | Type::Int { .. })
                    && t.columns[hi.col].src == ColSrc::KeyPart(fixed.len(), 0)
                    && let Ok(kv) = oliviadb_schema::codec::key_from_text(&kp.ty, &member_name(&kp.ty, &hi.text))
                    && let Ok(p) = agg.level_prefix(tenant, &steps, s, &[kv])
                {
                    let to = if hi.inclusive { oliviadb_core::pathkey::prefix_successor(&p) } else { Some(p) };
                    match (to, &end) {
                        (Some(to), Some(e)) if to < *e => end = Some(to),
                        (Some(to), None) => end = Some(to),
                        _ => {}
                    }
                }
            }
            Ok(Some((start, end)))
        };
        let span = if needs_db_for_span {
            self.mem().state.native_read(|db, _| {
                let mut src = crate::native::keys::Snap { db, txn: Txn::new(at) };
                build_span(Some(&mut src))
            })?
        } else {
            build_span(None)?
        };
        let Some((mut resume, end)) = span else { return Ok(()) };
        let keyed = fixed.first().is_some_and(|x| x.key.is_some());
        let batch = hint.want.unwrap_or(256).clamp(1, 256);
        let tinfo = &agg.types[t.seg];
        // Use the type's listing index when it covers every field this table shows (and any
        // row rules) and no level holds twins: entries of this type are contiguous in key order,
        // avoiding subtree-skip seeks across child nodes.
        let listing_candidate = !has_twins
            && !crate::native::LISTING_INDEX_OFF.load(Ordering::Relaxed)
            && tinfo.listing.as_ref().is_some_and(|l| !l.include.is_empty() && crate::native::listing_covers(&v, &read.decision, tinfo, l));
        let empty_counters: Vec<Option<(Vec<u8>, u32)>> = vec![None; depth];
        if listing_candidate {
            if !resume.starts_with(&ns_bytes) {
                return Ok(());
            }
            let lp = crate::native::index::listing_prefix(tenant, &agg.name, agg.core.types[t.seg].code);
            let lp_start = [&lp[..], &resume[ns_len..]].concat();
            let lp_end = match &end {
                Some(e) if e.starts_with(&ns_bytes) => Some([&lp[..], &e[ns_len..]].concat()),
                _ => oliviadb_core::pathkey::prefix_successor(&lp),
            };
            let mut used_listing = false;
            if hint.reverse {
                let mut bound = lp_end;
                let mut first = true;
                loop {
                    let result: Option<RowBatch> = self.mem().state.native_read(|db, _| -> Result<_, String> {
                        let mut src = crate::native::keys::Snap { db, txn: Txn::new(at) };
                        if first {
                            let l = tinfo.listing.as_ref().unwrap();
                            if !n.listing_built(&mut src, agg, t.seg, l) {
                                return Ok(None);
                            }
                            crate::native::record_listing_index_read();
                        }
                        let mut it = db.iter_rev(at);
                        it.seek_before(bound.as_deref()).map_err(|e| e.to_string())?;
                        let mut out = Vec::with_capacity(batch.min(64));
                        let mut full_key = Vec::new();
                        while it.valid() && it.key() >= lp_start.as_slice() && out.len() < batch {
                            budget.charge(keyed)?;
                            let body = &it.key()[lp.len()..];
                            let stored = it.value();
                            let key_slice: &[u8] = if agg.subject {
                                full_key.clear();
                                full_key.extend_from_slice(&ns_bytes);
                                full_key.extend_from_slice(body);
                                &full_key
                            } else {
                                &[]
                            };
                            if let Some(row) = self.decode_row(&mut src, agg, t, &v, read, tenant, key_slice, body, None, stored, &empty_counters)? {
                                out.push(row);
                            }
                            it.next().map_err(|e| e.to_string())?;
                        }
                        let next = (it.valid() && it.key() >= lp_start.as_slice()).then(|| {
                            let mut k = it.key().to_vec();
                            k.push(0);
                            k
                        });
                        Ok(Some((out, next)))
                    })?;
                    let Some((rows, next)) = result else { break };
                    used_listing = true;
                    if first {
                        observe();
                        first = false;
                    }
                    for r in rows {
                        budget.check()?;
                        if !f(r)? {
                            return Ok(());
                        }
                    }
                    match next {
                        Some(k) => bound = Some(k),
                        None => return Ok(()),
                    }
                }
            } else {
                let mut lresume = lp_start;
                let mut first = true;
                loop {
                    let result: Option<RowBatch> = self.mem().state.native_read(|db, _| -> Result<_, String> {
                        let mut src = crate::native::keys::Snap { db, txn: Txn::new(at) };
                        if first {
                            let l = tinfo.listing.as_ref().unwrap();
                            if !n.listing_built(&mut src, agg, t.seg, l) {
                                return Ok(None);
                            }
                            crate::native::record_listing_index_read();
                        }
                        let mut it = db.iter(at);
                        it.set_upper_bound(lp_end.clone());
                        it.seek(&lresume).map_err(|e| e.to_string())?;
                        let mut out = Vec::with_capacity(batch.min(64));
                        let mut full_key = Vec::new();
                        while it.valid() && lp_end.as_deref().is_none_or(|e| it.key() < e) && out.len() < batch {
                            budget.charge(keyed)?;
                            let body = &it.key()[lp.len()..];
                            let stored = it.value();
                            let key_slice: &[u8] = if agg.subject {
                                full_key.clear();
                                full_key.extend_from_slice(&ns_bytes);
                                full_key.extend_from_slice(body);
                                &full_key
                            } else {
                                &[]
                            };
                            if let Some(row) = self.decode_row(&mut src, agg, t, &v, read, tenant, key_slice, body, None, stored, &empty_counters)? {
                                out.push(row);
                            }
                            it.next().map_err(|e| e.to_string())?;
                        }
                        let next = (it.valid() && lp_end.as_deref().is_none_or(|e| it.key() < e)).then(|| it.key().to_vec());
                        Ok(Some((out, next)))
                    })?;
                    let Some((rows, next)) = result else { break };
                    used_listing = true;
                    if first {
                        observe();
                        first = false;
                    }
                    for r in rows {
                        budget.check()?;
                        if !f(r)? {
                            return Ok(());
                        }
                    }
                    match next {
                        Some(k) => lresume = k,
                        None => return Ok(()),
                    }
                }
            }
            if used_listing {
                return Ok(());
            }
        }
        if hint.reverse {
            // From the last key of the span backwards (`ORDER BY` the key `DESC` with a LIMIT):
            // a row's subtree comes after the row in key order, so a deeper entry met first
            // sends the walk to its ancestor at the table's depth. No level holds twins
            // ([`Data::key_reverse`]).
            let mut bound = end;
            let mut first = true;
            loop {
                let (rows, next): (Vec<Vec<Val>>, Option<Vec<u8>>) = self.mem().state.native_read(|db, _| -> Result<_, String> {
                    let mut src = crate::native::keys::Snap { db, txn: Txn::new(at) };
                    let mut it = db.iter_rev(at);
                    it.seek_before(bound.as_deref()).map_err(|e| e.to_string())?;
                    let mut out = Vec::with_capacity(batch.min(64));
                    while it.valid() && it.key() >= resume.as_slice() && out.len() < batch {
                        budget.charge(keyed)?;
                        let key = it.key();
                        let Ok(st) = agg.steps_of(&key[ns_len..]) else {
                            it.next().map_err(|e| e.to_string())?;
                            continue;
                        };
                        if st.len() < depth || st.iter().zip(&t.path).any(|(a, &b)| a.ty != b) {
                            it.next().map_err(|e| e.to_string())?;
                            continue;
                        }
                        if st.len() > depth {
                            // Below a row of the table: to that row (or what lies before it).
                            let mut row_key = agg.key(tenant, &st[..depth]).map_err(sqlstate)?;
                            it.next().map_err(|e| e.to_string())?;
                            if it.valid() && it.key() >= row_key.as_slice() {
                                row_key.push(0);
                                it.seek_before(Some(&row_key)).map_err(|e| e.to_string())?;
                            }
                            continue;
                        }
                        if let Some(row) = self.decode_row(&mut src, agg, t, &v, read, tenant, key, &key[ns_len..], Some(&st), it.value(), &empty_counters)? {
                            out.push(row);
                        }
                        it.next().map_err(|e| e.to_string())?;
                    }
                    let next = (it.valid() && it.key() >= resume.as_slice()).then(|| {
                        let mut k = it.key().to_vec();
                        k.push(0);
                        k
                    });
                    Ok((out, next))
                })?;
                if first {
                    observe();
                    first = false;
                }
                for r in rows {
                    budget.check()?;
                    if !f(r)? {
                        return Ok(());
                    }
                }
                match next {
                    Some(k) => bound = Some(k),
                    None => return Ok(()),
                }
            }
        }
        // The rows come in batches, each read in one hold of the store's read lock and handed
        // out after it: a statement that wants a few rows reads about that many entries.
        // Occurrence numbers of twins per level: (the level's key without its ordinal, n).
        let mut counters: Vec<Option<(Vec<u8>, u32)>> = vec![None; depth];
        let mut first = true;
        loop {
            let (rows, next): (Vec<Vec<Val>>, Option<Vec<u8>>) = self.mem().state.native_read(|db, _| -> Result<_, String> {
                let mut src = crate::native::keys::Snap { db, txn: Txn::new(at) };
                let mut it = db.iter(at);
                it.set_upper_bound(end.clone());
                it.seek(&resume).map_err(|e| e.to_string())?;
                let mut out = Vec::with_capacity(batch.min(64));
                let mut scratch_key = Vec::new();
                while it.valid() && end.as_deref().is_none_or(|e| it.key() < e) && out.len() < batch {
                    budget.charge(keyed)?;
                    let key = it.key();
                    let body = &key[ns_len..];
                    let Ok(st) = agg.steps_of(body) else {
                        it.next().map_err(|e| e.to_string())?;
                        continue;
                    };
                    if st.len() > depth || st.iter().zip(&t.path).any(|(a, &b)| a.ty != b) {
                        it.next().map_err(|e| e.to_string())?;
                        continue;
                    }
                    let lvl = st.len() - 1;
                    if agg.twin(st[lvl].ty) {
                        let id = agg.level_prefix(tenant, &st[..lvl], st[lvl].ty, &st[lvl].key).map_err(sqlstate)?;
                        let nth = match &counters[lvl] {
                            Some((prev, n)) if *prev == id => n + 1,
                            _ => 1,
                        };
                        counters[lvl] = Some((id, nth));
                        for c in counters.iter_mut().skip(lvl + 1) {
                            *c = None;
                        }
                    }
                    if st.len() != depth {
                        it.next().map_err(|e| e.to_string())?;
                        continue;
                    }
                    if let Some(row) = self.decode_row(&mut src, agg, t, &v, read, tenant, key, body, Some(&st), it.value(), &counters)? {
                        out.push(row);
                    }
                    scratch_key.clear();
                    scratch_key.extend_from_slice(key);
                    it.next().map_err(|e| e.to_string())?;
                    // This entry's subtree (its children's nodes) holds no row of the table.
                    if it.valid()
                        && it.key().starts_with(&scratch_key)
                        && let Some(s) = oliviadb_core::pathkey::prefix_successor(&scratch_key)
                    {
                        it.seek(&s).map_err(|e| e.to_string())?;
                    }
                }
                let next = (it.valid() && end.as_deref().is_none_or(|e| it.key() < e)).then(|| it.key().to_vec());
                Ok((out, next))
            })?;
            if first {
                observe();
                first = false;
            }
            for r in rows {
                budget.check()?;
                if !f(r)? {
                    return Ok(());
                }
            }
            match next {
                Some(k) => resume = k,
                None => return Ok(()),
            }
        }
    }
}

impl NativeData {
    /// The prefix of the entries of a synchronous lookup index the statement's equalities
    /// give in full (every part of the index on this table's type, no twin level on the
    /// path), when the profile grants the lookup.
    fn index_prefix(&self, t: &Table, agg: &Agg, v: &View, hint: &Hint, audit: bool) -> Option<(String, Vec<u8>)> {
        let depth = t.path.len();
        if hint.eq.is_empty() || t.path.iter().any(|&s| agg.twin(s)) {
            return None;
        }
        'ix: for ix in self.native.indexes.iter().filter(|i| i.agg == agg.name && i.ty == t.seg && !i.asynchronous && i.cond.is_none()) {
            let mut prefix = crate::native::index::ix_prefix(self.caller.identity.tenant.as_str(), &ix.name);
            for (src, part) in &ix.parts {
                let col = t.columns.iter().position(|c| match (&c.src, src) {
                    (ColSrc::KeyPart(l, p), IdxSrc::Key(i)) => *l == depth - 1 && p == i,
                    (ColSrc::Field(a), IdxSrc::Field(b, _)) => a == b,
                    _ => false,
                });
                let Some(text) = col.and_then(|c| hint.eq.iter().find(|(x, _)| *x == c)).map(|(_, x)| x) else { continue 'ix };
                if matches!(src, IdxSrc::Expr(..)) {
                    // A statement's equality is on the column, not on the function of it.
                    continue 'ix;
                }
                let ty = src.value_type(&agg.types[ix.ty].node);
                let kv = match ty {
                    Type::Ref { .. } => oliviadb_core::typedkey::KeyValue::Str(text.clone()),
                    ty => match oliviadb_schema::codec::key_from_text(&ty, &member_name(&ty, text)) {
                        Ok(k) => k,
                        Err(_) => continue 'ix,
                    },
                };
                if oliviadb_core::typedkey::encode(&mut prefix, part, &kv).is_err() {
                    continue 'ix;
                }
            }
            let d = v.guard.lookup(&ix.name);
            if !d.allowed {
                continue;
            }
            if audit && d.observed {
                Native::observe(&self.app, v, &ix.name, &d);
            }
            return Some((ix.name.clone(), prefix));
        }
        None
    }
}

/// The server's statements in work, for the shutdown's drain: a statement is in work until it ends
/// (a write is waited for however long it takes), and once the server drains a new one is refused,
/// not run (SQLSTATE 57P03, `docs/operations.md`, "Shutdown").
pub fn drain_guard(app: &Arc<App>) -> oliviadb_sql::server::Guard {
    let drain = app.drain.clone();
    Arc::new(move |writes| {
        drain
            .enter_owned(writes)
            .map(|h| Box::new(h) as Box<dyn std::any::Any + Send>)
            .ok_or_else(|| "the server is shutting down: the statement was not run, try again".to_string())
    })
}

/// Start the projection on its own threads (one per connection, as the DL/I projection's
/// server runs): the listener's address. `tls`: the server's certificate and key (PEM).
pub fn start(app: Arc<App>, cfg: &SqlConfig, tls: Option<(&[u8], &[u8])>) -> Result<std::net::SocketAddr, String> {
    let provider = Arc::new(Users(RwLock::new(Arc::new(provider(&app, cfg)?))));
    check_profiles(&app, cfg)?;
    let key = cfg.key.unwrap_or_else(oliviadb_memory::crypto::random);
    let mut srv = oliviadb_sql::server::Server::with_provider(provider.clone(), oliviadb_sql::server::single(), key);
    let names = Arc::new(RwLock::new(cfg.users.clone()));
    secure_shared(&app, &mut srv, names.clone(), cfg.conn.clone(), tls, cfg.require_tls, cfg.require_tls13)?;
    let verifiers = cfg.users.values().map(|u| &u.verifier).chain(cfg.dli_users.values().map(|u| &u.verifier));
    srv.salt_secret = oliviadb_sql::server::salt_secret(cfg.key, verifiers);
    let l = std::net::TcpListener::bind(&cfg.listen).map_err(|e| format!("sql.listen {}: {e}", cfg.listen))?;
    let at = l.local_addr().map_err(|e| e.to_string())?;
    let srv = Arc::new(srv);
    std::thread::Builder::new().name("oliviadb-sql".into()).spawn(move || srv.serve(l)).map_err(|e| e.to_string())?;
    let reload = Reload { app: Arc::downgrade(&app), start: cfg.clone(), provider, names };
    app.sql_reloads.lock_ok().push(crate::SqlReload::BuiltIn(Box::new(reload)));
    Ok(at)
}

/// The users a listener authenticates, replaced by a reload.
struct Users(RwLock<Arc<SqlProvider>>);

impl Users {
    fn now(&self) -> Arc<SqlProvider> {
        self.0.read_ok().clone()
    }
}

impl Provider for Users {
    fn user(&self, name: &str) -> Option<(Verifier, Limits)> {
        self.now().user(name)
    }

    fn can_profile(&self, name: &str) -> bool {
        self.now().can_profile(name)
    }

    fn open(&self, name: &str, key: [u8; 32], masker: Option<Arc<dyn TextMasker>>) -> Result<(Vec<Table>, Box<dyn Data>), String> {
        self.now().open(name, key, masker)
    }
}

/// The `sql.users` of one listener: read and checked first, put in force afterwards.
pub(crate) struct Reload {
    app: std::sync::Weak<App>,
    /// The section the listener started with: everything but the users stays as it was.
    start: SqlConfig,
    provider: Arc<Users>,
    names: Arc<RwLock<HashMap<String, SqlUser>>>,
}

impl Reload {
    /// The users of the `sql` section `section` (of a configuration in `base`), as a function
    /// that puts them in force. A section that is gone, or lists nobody, has no users.
    pub(crate) fn prepare(&self, section: &serde_json::Value, base: &std::path::Path) -> Result<Box<dyn FnOnce()>, String> {
        let app = self.app.upgrade().ok_or("the server is shutting down")?;
        let none = section.is_null() || section["users"].as_array().is_some_and(|u| u.is_empty());
        let mut cfg = self.start.clone();
        (cfg.users, cfg.dli_users) = if none {
            Default::default()
        } else {
            let new = SqlConfig::from_json_at(section, base)?;
            (new.users, new.dli_users)
        };
        let next = if none {
            SqlProvider { native: None, dli: None }
        } else {
            check_profiles(&app, &cfg)?;
            provider(&app, &cfg)?
        };
        let (users, names) = (self.provider.clone(), self.names.clone());
        Ok(Box::new(move || {
            *users.0.write_ok() = Arc::new(next);
            // A session already open keeps its identity, also for the audit log.
            names.write_ok().extend(cfg.users);
        }))
    }
}

/// What every SQL listener of a server has, before it accepts: the connection limits, the
/// drain gate of a statement, the audit line of every login and
/// statement, TLS from the PEM certificate and key, and `require_tls` (unset: required when
/// there is a certificate). `users`: the users of native aggregates, to name the caller in the
/// audit log. For `oliviadb-server` ([`start`]) and the Enterprise servers' own projections.
pub fn secure(
    app: &Arc<App>,
    srv: &mut oliviadb_sql::server::Server,
    users: HashMap<String, SqlUser>,
    conn: oliviadb_sql::server::ConnLimits,
    tls: Option<(&[u8], &[u8])>,
    require_tls: Option<bool>,
) -> Result<(), String> {
    secure_shared(app, srv, Arc::new(RwLock::new(users)), conn, tls, require_tls, false)
}

fn secure_shared(
    app: &Arc<App>,
    srv: &mut oliviadb_sql::server::Server,
    users: Arc<RwLock<HashMap<String, SqlUser>>>,
    conn: oliviadb_sql::server::ConnLimits,
    tls: Option<(&[u8], &[u8])>,
    require_tls: Option<bool>,
    require_tls13: bool,
) -> Result<(), String> {
    conn.apply_memory();
    srv.conn = conn;
    srv.backoff = app.backoff.clone();
    srv.salt_secret = oliviadb_sql::server::salt_secret(None, users.read_ok().values().map(|u| &u.verifier));
    srv.observe = app.observe.clone();
    {
        let m = app.metrics.clone();
        srv.on_query = Some(Arc::new(move |ok, elapsed| m.record_sql(ok, elapsed)));
    }
    srv.log = oliviadb_sql::server::log_setting()?;
    // Under audit_fail: "closed" a statement is refused while the audit log cannot be written.
    let (gate, drain) = (app.clone(), drain_guard(app));
    srv.guard = Some(Arc::new(move |writes| {
        gate.audit_gate().map_err(|p| p.detail)?;
        drain(writes)
    }));
    // Every login (a refused one too) and every statement is a line of the audit log.
    if app.audit.is_some() {
        let a = app.clone();
        srv.audit = Some(Arc::new(move |e: &oliviadb_sql::server::AuditEvent| {
            // A login that failed did not authenticate: the identity is null in the line, not the
            // configured user's principal and tenant (docs/operations.md; #275).
            let caller = if e.kind == "login" && e.status != "ok" { None } else { users.read_ok().get(&e.user).map(NativeProvider::caller) };
            let (method, path) =
                if e.kind == "login" { ("SQL LOGIN".to_string(), e.user.clone()) } else { (format!("SQL {}", e.statement), e.tables.join(",")) };
            let status = if e.status == "ok" {
                200
            } else if e.status == "28P01" {
                401
            } else {
                400
            };
            crate::audit_line(
                &a,
                "sql",
                caller.as_ref(),
                &method,
                &path,
                status,
                None,
                serde_json::json!({"sql_user": e.user, "sqlstate": e.status, "tables": e.tables, "peer": e.peer}),
            );
        }));
    }
    if let Some((c, k)) = tls {
        // The server's reloader where it has one, so that SIGHUP reaches this listener too.
        srv.tls = Some(match app.metrics.tls.read_ok().clone() {
            Some(r) => r.sql_config(require_tls13)?,
            None => oliviadb_sql::server::tls_config(c, k, require_tls13)?,
        });
    }
    srv.require_tls = require_tls.unwrap_or(srv.tls.is_some());
    if srv.require_tls && srv.tls.is_none() {
        return Err("sql.require_tls: true, and the server has no TLS certificate (configure tls, or set require_tls to false)".into());
    }
    if require_tls13 && srv.tls.is_none() {
        return Err("sql.require_tls13: true, and the server has no TLS certificate (configure tls)".into());
    }
    Ok(())
}

/// A user of native aggregates whose principal matches no profile of the schema reads
/// nothing and most likely is a typo in the configuration: refused at start (on a staging
/// server, where such a caller is let through and recorded, it is only reported on standard
/// error).
pub fn check_profiles(app: &App, cfg: &SqlConfig) -> Result<(), String> {
    let Some(ap) = app.access.as_ref() else { return Ok(()) };
    let mut names: Vec<&String> = cfg.users.keys().collect();
    names.sort();
    for name in names {
        let u = &cfg.users[name];
        if ap.profiles.for_principal(&u.principal).is_none() {
            let m = format!("sql user {name}: principal {:?} matches no profile of the schema", u.principal);
            if ap.staging {
                eprintln!("oliviadb-server: warning: {m}");
            } else {
                return Err(m);
            }
        }
    }
    Ok(())
}

/// The users of `cfg` over the server's data: users of native aggregates need a schema that
/// declares some, users with a PSB the `dli` section (the system its programs run on).
pub fn provider(app: &Arc<App>, cfg: &SqlConfig) -> Result<SqlProvider, String> {
    let native = if cfg.users.is_empty() {
        None
    } else if app.native.is_none() {
        return Err(
            "sql: users with a tenant and a principal read native aggregates, and the server serves none (configure a schema that declares some)".into()
        );
    } else {
        Some(NativeProvider { app: app.clone(), users: cfg.users.clone() })
    };
    let dli = if cfg.dli_users.is_empty() {
        None
    } else {
        let d = app.dli.as_ref().ok_or("sql: users with a psb read data described by a DBD/PSB, and the server has no dli section")?;
        let mut dbds: Vec<&str> = cfg.dli_users.values().flat_map(|u| u.psb.psb.pcbs.iter().map(|p| p.dbd.as_str())).collect();
        dbds.sort();
        dbds.dedup();
        let src = d.sql_source(&dbds).map_err(|e| format!("sql: {e}"))?;
        // Each profile PSB is checked now: one with update PROCOPTs only when writes are on.
        for (name, u) in &cfg.dli_users {
            oliviadb_sql::model::build_for(&src, &u.psb, u.attrs.clone(), [0; 32], None, cfg.writes).map_err(|e| {
                if cfg.writes || !e.contains("agents only read") {
                    format!("sql user {name}: {e}")
                } else {
                    format!("sql user {name}: {e}; writes need \"writes\": true in the sql section")
                }
            })?;
        }
        Some(oliviadb_sql::data::DliProvider { src: Arc::new(src), users: cfg.dli_users.clone(), writes: cfg.writes.then(|| d.engine().clone()) })
    };
    if native.is_none() && dli.is_none() {
        return Err("sql.users: at least one user".into());
    }
    Ok(SqlProvider { native, dli })
}

#[cfg(test)]
mod tests {
    /// The salt of a `plain:` password comes from the system's generator: two salts differ
    /// (a constant would make every verifier of one password the same).
    #[test]
    fn salts_are_random() {
        assert_ne!(super::salt(), super::salt());
    }
}
