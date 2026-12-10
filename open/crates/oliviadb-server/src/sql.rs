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
use oliviadb_mcp::Identity;
use oliviadb_memory::text::TextMasker;
use oliviadb_schema::guard::{Access, Decision};
use oliviadb_schema::ir::Type;
use oliviadb_sql::data::{Data, Provider};
use oliviadb_sql::exec::Limits;
use oliviadb_sql::model::{ColSrc, Column, ForeignKey, Table, TableKind, sql_name};
use oliviadb_sql::scan::{Budget, Fixed, Hint};
use oliviadb_sql::sql::AsOf;
use oliviadb_sql::value::{Dec, SqlType, Val};
use oliviadb_sql::wire::Verifier;
use std::collections::HashMap;
use std::sync::Arc;

/// A user of the projection: a principal of a tenant, with its attributes and limits.
#[derive(Clone)]
pub struct SqlUser {
    pub verifier: Verifier,
    pub tenant: String,
    pub principal: String,
    pub attrs: HashMap<String, String>,
    pub limits: Limits,
}

/// The `sql` section of the server's configuration:
///
/// ```json
/// "sql": {"listen": "127.0.0.1:5433",
///         "users": [{"name": "analyst", "password": "SCRAM-SHA-256$...", "tenant": "acme",
///                    "principal": "teller-ui", "attrs": {"branch": "B1"},
///                    "scan_rows": 100000, "timeout_ms": 30000},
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
}

impl SqlConfig {
    /// The section with paths relative to the working directory.
    pub fn from_json(v: &serde_json::Value) -> Result<SqlConfig, String> {
        Self::from_json_at(v, std::path::Path::new("."))
    }

    /// The section of a configuration in `base` (its `psb` and `key_file` paths are relative to it).
    pub fn from_json_at(v: &serde_json::Value, base: &std::path::Path) -> Result<SqlConfig, String> {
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
            users.insert(name.clone(), SqlUser { verifier, tenant: s("tenant")?, principal: s("principal")?, attrs, limits });
        }
        let mut conn = oliviadb_sql::server::ConnLimits::default();
        let n = |k: &str| v[k].as_u64();
        if let Some(x) = n("max_connections") {
            conn.max_connections = x as usize;
        }
        if let Some(x) = n("max_connections_per_address") {
            conn.max_per_address = x as usize;
        }
        if let Some(x) = n("auth_timeout_ms") {
            conn.auth_timeout = std::time::Duration::from_millis(x);
        }
        if let Some(x) = n("idle_timeout_ms") {
            conn.idle_timeout = (x > 0).then(|| std::time::Duration::from_millis(x));
        }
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
        Ok(SqlConfig { listen, users, dli_users, key, writes, conn })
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
        let (tables, reads) = {
            let v = n.view(&self.app, &caller).map_err(|p| p.detail)?;
            tables(&n, &v)?
        };
        let reads = tables.iter().map(|t| t.oid).zip(reads).collect();
        Ok((tables, Box::new(NativeData { app: self.app.clone(), native: n, caller, reads })))
    }
}

/// The server's users: those of the native aggregates and those of data described by a DBD/PSB.
pub struct SqlProvider {
    pub native: Option<NativeProvider>,
    pub dli: Option<oliviadb_sql::data::DliProvider>,
}

impl Provider for SqlProvider {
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
            let read = match (list.allowed, get.allowed) {
                (true, _) => Read { decision: list, listable: true },
                (false, true) => Read { decision: get, listable: false },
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
                    });
                }
                let twin = agg.twin(s);
                unique.push(!twin);
                keyed.push(!anc.key.is_empty());
                key_parts.push(anc.key.len());
                if twin {
                    if !own {
                        fk_cols.push(cols.len());
                        fk_parent_cols.push(format!("{}seq", parent_prefix(lvl)));
                    }
                    pk.push(cols.len());
                    cols.push(Column {
                        name: format!("{prefix}seq"),
                        ty: SqlType::Int4,
                        src: ColSrc::Seq(lvl),
                        attr: None,
                        mask: None,
                        pdata: false,
                        not_null: true,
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
                cols.push(Column {
                    name,
                    ty,
                    src: ColSrc::Field(f.name.clone()),
                    attr: Some(format!("{}.{}", t.tpath, f.name)),
                    mask,
                    pdata: false,
                    not_null: false,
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
                    columns: cols,
                    pk,
                    fk,
                    unique,
                    keyed,
                    key_parts,
                    variants: vec![],
                },
                read,
            ));
        }
    }
    out.sort_by(|(a, _), (b, _)| (&a.schema, a.path.len(), &a.name).cmp(&(&b.schema, b.path.len(), &b.name)));
    let mut order: Vec<usize> = (0..out.len()).collect();
    order.sort_by(|&a, &b| (&out[a].0.schema, &out[a].0.name).cmp(&(&out[b].0.schema, &out[b].0.name)));
    for (i, ix) in order.into_iter().enumerate() {
        out[ix].0.oid = 16384 + 2 * i as u32;
    }
    Ok(out.into_iter().unzip())
}

/// One session's reads of native aggregates.
pub struct NativeData {
    app: Arc<App>,
    native: Arc<Native>,
    caller: Caller,
    /// Per table (by object id), how it is read.
    reads: HashMap<u32, Read>,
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

    fn mem(&self) -> &Arc<oliviadb_memory::Memory> {
        self.app.core.memory()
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
                // UTC; microseconds from 2000-01-01, 946 684 800 000 ms after 1970-01-01.
                let us = oliviadb_sql::value::timestamp_micros(ts.trim()).ok_or_else(|| format!("22007:invalid timestamp '{ts}' (YYYY-MM-DD HH:MM:SS[.ffffff], UTC)"))?;
                let ms = us.div_euclid(1000) + 946_684_800_000;
                if ms < 0 {
                    return Err(format!("22023:{ts} is before 1970"));
                }
                // The newest version at or before the time: its milliseconds, any counter.
                let v = ((ms as u64) << 16) | 0xFFFF;
                if v > visible {
                    return Err(format!("22023:{ts} UTC is not reached yet (this node holds up to version {visible})"));
                }
                v
            }
            AsOf::Source(_) => return Err("0A000:AS OF SOURCE reads a replicated DL/I database as of its source system's time; native aggregates have none (AS OF VERSION or AS OF TIMESTAMP)".into()),
        };
        if v > visible {
            return Err(format!("22023:version {v} is not reached yet (this node holds up to {visible})"));
        }
        if v < kept {
            return Err(format!("22023:version {v} is older than the versions kept ({kept})"));
        }
        Ok(v)
    }

    fn begin(&self, as_of: bool) -> Result<(), String> {
        let v = self.native.view(&self.app, &self.caller).map_err(sqlstate)?;
        for d in [v.guard.consistency(self.app.provider.freshness(), as_of), v.guard.quota(crate::native::now_ms())] {
            if !d.allowed {
                return Err(sqlstate(crate::native::problem_of(&d)));
            }
        }
        Ok(())
    }

    fn row_rule(&self, t: &Table) -> bool {
        let Ok(v) = self.native.view(&self.app, &self.caller) else { return false };
        let Ok(agg) = self.native.agg(&t.dbd) else { return false };
        t.path.iter().any(|&s| v.guard.profile.rows.iter().any(|r| r.on == agg.types[s].tpath))
    }

    fn key_ordered(&self) -> bool {
        true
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
        let read = self.read_of(t)?.clone();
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
        let v = n.view(&self.app, &self.caller).map_err(sqlstate)?;
        let tenant = self.caller.identity.tenant.clone();
        let depth = t.path.len();
        let ns_len = agg.ns(&tenant).len();
        // One entry of the walk (or one hit of an index) as a row of the table: None when
        // the entry is not a row of it or the profile does not show it.
        let make = |src: &mut crate::native::keys::Snap,
                    st: &[Step],
                    key: &[u8],
                    stored: &[u8],
                    counters: &[Option<(Vec<u8>, u32)>]|
         -> Result<Option<Vec<Val>>, String> {
            let ty: &TypeInfo = &agg.types[t.seg];
            let fields = match n.open_value(src, agg, &tenant, key, stored, true).map_err(sqlstate)? {
                Opened::Fields(f, _) => f,
                Opened::Erased => return Ok(None),
            };
            if !n.admits(&v, ty, &fields) || !n.ancestors_visible(&v, src, agg, st, depth - 1).map_err(sqlstate)? {
                return Ok(None);
            }
            Ok(Some(
                t.columns
                    .iter()
                    .map(|c| match &c.src {
                        ColSrc::KeyPart(l, p) => {
                            let ti = &agg.types[t.path[*l]];
                            value(c.ty, &oliviadb_schema::codec::key_json(&ti.key[*p].ty, &st[*l].key[*p]))
                        }
                        ColSrc::Seq(l) => Val::Int(counters[*l].as_ref().map_or(1, |(_, n)| *n) as i64),
                        ColSrc::Field(name) => match fields.iter().find(|(k, _)| k == name) {
                            None => Val::Null,
                            Some((_, x)) => match &c.mask {
                                Some(h) => Val::Text(oliviadb_memory::policy::mask_value(h, &crate::native::text_of(x), &v.tkey)),
                                None => value(c.ty, x),
                            },
                        },
                        ColSrc::Key(_) => Val::Null,
                    })
                    .collect(),
            ))
        };
        let observe = || {
            if read.decision.observed {
                Native::observe(&self.app, &v, &guard_path(agg, &t.path, read.listable), &read.decision);
            }
        };
        // Through a lookup index, when equalities give every part of one that is synchronous.
        if fixed.is_empty()
            && let Some((name, prefix)) = self.index_prefix(t, agg, &v, hint)
        {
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
                    if let Some(row) = make(&mut src, &st, &node, &stored, &vec![None; depth])? {
                        out.push(row);
                    }
                }
                Ok(out)
            })?;
            let _ = name;
            observe();
            for r in &rows {
                budget.check()?;
                if !f(r)? {
                    break;
                }
            }
            return Ok(());
        }
        // Where the walk starts and ends: the fixed levels, then a bound on the next key.
        let span: Option<(Vec<u8>, Option<Vec<u8>>)> = self.mem().state.native_read(|db, _| -> Result<_, String> {
            let mut src = crate::native::keys::Snap { db, txn: Txn::new(at) };
            let mut steps: Vec<Step> = vec![];
            let mut start = agg.ns(&tenant);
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
                    match oliviadb_schema::codec::key_from_text(&kp.ty, x) {
                        Ok(k) => key.push(k),
                        // A value the key part cannot hold matches no row.
                        Err(_) => return Ok(None),
                    }
                }
                if agg.twin(s) {
                    let Some(nth) = fx.nth else {
                        start = agg.level_prefix(&tenant, &steps, s, &key).map_err(sqlstate)?;
                        open = true;
                        break;
                    };
                    let tw = agg.twins(&mut src, &tenant, &steps, s, &key).map_err(sqlstate)?;
                    let Some((k, _)) = tw.get(nth as usize - 1) else { return Ok(None) };
                    let st = agg.steps_of(&k[ns_len..]).map_err(sqlstate)?.pop().ok_or_else(|| internal("a twin without a level")).map_err(sqlstate)?;
                    steps.push(st);
                } else {
                    steps.push(Step { ty: s, key, ord: None });
                }
                start = agg.key(&tenant, &steps).map_err(sqlstate)?;
            }
            let end = oliviadb_core::pathkey::prefix_successor(&start);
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
                    && let Ok(kv) = oliviadb_schema::codec::key_from_text(&kp.ty, &lo.text)
                    && let Ok(p) = agg.level_prefix(&tenant, &steps, s, &[kv])
                {
                    let from = if lo.inclusive { Some(p) } else { oliviadb_core::pathkey::prefix_successor(&p) };
                    match from {
                        Some(from) if from > start => start = from,
                        Some(_) => {}
                        None => return Ok(None),
                    }
                }
            }
            Ok(Some((start, end)))
        })?;
        let Some((mut resume, end)) = span else { return Ok(()) };
        let keyed = fixed.first().is_some_and(|x| x.key.is_some());
        // The rows come in batches, each read in one hold of the store's read lock and handed
        // out after it: a statement that wants a few rows reads about that many entries.
        let batch = hint.want.unwrap_or(256).clamp(1, 256);
        // Occurrence numbers of twins per level: (the level's key without its ordinal, n).
        let mut counters: Vec<Option<(Vec<u8>, u32)>> = vec![None; depth];
        let mut first = true;
        loop {
            let (rows, next): (Vec<Vec<Val>>, Option<Vec<u8>>) = self.mem().state.native_read(|db, _| -> Result<_, String> {
                let mut src = crate::native::keys::Snap { db, txn: Txn::new(at) };
                let walk = Txn::new(at);
                let mut it = walk.iter(db);
                it.set_upper_bound(end.clone());
                it.seek(&resume).map_err(|e| e.to_string())?;
                let mut out = vec![];
                while it.valid() && end.as_deref().is_none_or(|e| it.key() < e) && out.len() < batch {
                    budget.charge(keyed)?;
                    let key = it.key().to_vec();
                    let stored = it.value().to_vec();
                    it.next().map_err(|e| e.to_string())?;
                    let body = &key[ns_len..];
                    let Ok(st) = agg.steps_of(body) else { continue };
                    if st.len() > depth || st.iter().zip(&t.path).any(|(a, &b)| a.ty != b) {
                        continue;
                    }
                    let lvl = st.len() - 1;
                    if agg.twin(st[lvl].ty) {
                        let id = agg.level_prefix(&tenant, &st[..lvl], st[lvl].ty, &st[lvl].key).map_err(sqlstate)?;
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
                        continue;
                    }
                    // This entry's subtree (its children's nodes) holds no row of the table.
                    if it.valid()
                        && it.key().starts_with(&key)
                        && let Some(s) = oliviadb_core::pathkey::prefix_successor(&key)
                    {
                        it.seek(&s).map_err(|e| e.to_string())?;
                    }
                    if let Some(row) = make(&mut src, &st, &key, &stored, &counters)? {
                        out.push(row);
                    }
                }
                let next = (it.valid() && end.as_deref().is_none_or(|e| it.key() < e)).then(|| it.key().to_vec());
                Ok((out, next))
            })?;
            if first {
                observe();
                first = false;
            }
            for r in &rows {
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
    fn index_prefix(&self, t: &Table, agg: &Agg, v: &View, hint: &Hint) -> Option<(String, Vec<u8>)> {
        let depth = t.path.len();
        if hint.eq.is_empty() || t.path.iter().any(|&s| agg.twin(s)) {
            return None;
        }
        'ix: for ix in self.native.indexes.iter().filter(|i| i.agg == agg.name && i.ty == t.seg && !i.asynchronous) {
            let mut prefix = crate::native::index::ix_prefix(self.caller.identity.tenant.as_str(), &ix.name);
            for (src, part) in &ix.parts {
                let col = t.columns.iter().position(|c| match (&c.src, src) {
                    (ColSrc::KeyPart(l, p), IdxSrc::Key(i)) => *l == depth - 1 && p == i,
                    (ColSrc::Field(a), IdxSrc::Field(b, _)) => a == b,
                    _ => false,
                });
                let Some(text) = col.and_then(|c| hint.eq.iter().find(|(x, _)| *x == c)).map(|(_, x)| x) else { continue 'ix };
                let ty = match src {
                    IdxSrc::Key(i) => agg.types[ix.ty].key[*i].ty.clone(),
                    IdxSrc::Field(_, t) => t.clone(),
                };
                let kv = match ty {
                    Type::Ref { .. } => oliviadb_core::typedkey::KeyValue::Str(text.clone()),
                    ty => match oliviadb_schema::codec::key_from_text(&ty, text) {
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
            if d.observed {
                Native::observe(&self.app, v, &ix.name, &d);
            }
            return Some((ix.name.clone(), prefix));
        }
        None
    }
}

/// Start the projection on its own threads (one per connection, as the DL/I projection's
/// server runs): the listener's address. `tls`: the server's certificate and key (PEM).
pub fn start(app: Arc<App>, cfg: &SqlConfig, tls: Option<(&[u8], &[u8])>) -> Result<std::net::SocketAddr, String> {
    let provider = Arc::new(provider(&app, cfg)?);
    let key = cfg.key.unwrap_or_else(oliviadb_memory::crypto::random);
    let mut srv = oliviadb_sql::server::Server::with_provider(provider, oliviadb_sql::server::single(), key);
    srv.conn = cfg.conn.clone();
    srv.log = std::env::var_os("OLIVIADB_SQL_LOG").is_some();
    if let Some((c, k)) = tls {
        srv.tls = Some(oliviadb_sql::server::tls_config(c, k)?);
    }
    let l = std::net::TcpListener::bind(&cfg.listen).map_err(|e| format!("sql.listen {}: {e}", cfg.listen))?;
    let at = l.local_addr().map_err(|e| e.to_string())?;
    let srv = Arc::new(srv);
    std::thread::Builder::new().name("oliviadb-sql".into()).spawn(move || srv.serve(l)).map_err(|e| e.to_string())?;
    Ok(at)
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
