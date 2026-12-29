// SPDX-License-Identifier: Apache-2.0
//! Transport-neutral bounded bulk pages. The operator role is additive to the ordinary
//! schema grants: it does not supply row, field or snapshot permissions.

use crate::dli::BulkHow;
use crate::{App, Problem, auth::Caller};
use oliviadb_mcp::Profile;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(crate) const EXPORT: &str = "/v1/admin/bulk/export";
pub(crate) const LOAD: &str = "/v1/admin/bulk/load";
const MAX_ROWS: usize = 256;
const MAX_BYTES: usize = 512 * 1024;

pub(crate) fn invalid(msg: impl Into<String>) -> Problem {
    Problem::new(400, "invalid-request", msg)
}

pub(crate) fn forbidden(msg: impl Into<String>) -> Problem {
    Problem::new(403, "forbidden", msg)
}

pub(crate) fn handle(app: &App, caller: &Caller, method: &str, path: &str, q: &BTreeMap<String, String>, body: &[u8]) -> Result<(u16, Value), Problem> {
    let _who = crate::dli_who::enter(app);
    let profiles = &caller.identity.profiles;
    if !profiles.contains(&Profile::Admin) {
        return Err(forbidden("bulk utilities need the admin scope"));
    }
    let native = || app.native.as_ref().ok_or_else(|| Problem::new(404, "not-found", "this server serves no native aggregates"));
    let dli = || app.dli.as_ref().ok_or_else(|| Problem::new(404, "not-found", "this server serves no DL/I databases"));
    match (method, path) {
        ("GET", EXPORT) => {
            if !profiles.contains(&Profile::Read) {
                return Err(forbidden("bulk export also needs the read scope"));
            }
            check_params(q, &["kind", "path", "as_of", "after", "limit", "tree"])?;
            let path = param(q, "path")?;
            let kind = param(q, "kind")?;
            // A `*` in the place of a key, or `tree=true`, walks several listings (issue 294); a `*`
            // in a type position names nothing and is refused rather than exported as empty.
            let tree = match q.get("tree").map(String::as_str) {
                None | Some("false") => false,
                Some("true") => true,
                Some(_) => return Err(invalid("tree: true or false")),
            };
            if tree && kind != "aggregate" {
                return Err(invalid("tree: only for kind=aggregate"));
            }
            if kind == "dli" && path.contains('*') {
                return Err(invalid("path: a wildcard (*) is only for kind=aggregate"));
            }
            let limit = q.get("limit").map_or(Some(64), |s| s.parse::<usize>().ok()).filter(|n| (1..=MAX_ROWS).contains(n));
            let limit = limit.ok_or_else(|| invalid(format!("limit: 1 to {MAX_ROWS}")))?;
            if q.contains_key("after") && !q.contains_key("as_of") {
                return Err(invalid("after requires as_of from the first page"));
            }
            if let Some(a) = q.get("as_of") {
                crate::native::parse_as_of(a)?;
            }
            let mut query = q.clone();
            query.remove("path");
            query.remove("kind");
            query.remove("tree");
            query.insert("limit".into(), limit.to_string());
            let page = match kind {
                "aggregate" => native()?.bulk_read(app, caller, path, &query, tree)?,
                "dli" => dli()?.bulk_read(caller, &crate::dli::token_key(app, caller)?, path, &query)?,
                _ => return Err(invalid("kind must be aggregate or dli")),
            };
            let records = page["nodes"]
                .as_array()
                .ok_or_else(|| Problem::new(500, "internal", "bulk listing returned no nodes"))?
                .iter()
                .map(|r| json!({"path":r["path"],"fields":r["fields"]}))
                .collect::<Vec<_>>();
            let response = json!({"records":records,"next":page["next"],"version":page["version"]});
            if response.to_string().len() > MAX_BYTES {
                return Err(Problem::new(413, "page-too-large", "bulk page is over 512 KiB; retry with a lower limit"));
            }
            Ok((200, response))
        }
        ("GET", LOAD) => {
            if !profiles.contains(&Profile::Memory) {
                return Err(forbidden("bulk load also needs the write scope"));
            }
            check_params(q, &["kind", "job", "source"])?;
            let kind = param(q, "kind")?;
            let (job, source) = checked_job(param(q, "job")?, param(q, "source")?)?;
            match kind {
                "aggregate" => native()?.bulk_status(app, caller, job, source).map(|v| (200, v)),
                "dli" => dli()?.bulk_status(caller, job, source).map(|v| (200, v)),
                _ => Err(invalid("kind must be aggregate or dli")),
            }
        }
        ("POST", LOAD) => {
            if !profiles.contains(&Profile::Memory) {
                return Err(forbidden("bulk load also needs the write scope"));
            }
            check_params(q, &[])?;
            if body.len() > MAX_BYTES {
                return Err(Problem::new(413, "batch-too-large", "bulk load body is over 512 KiB"));
            }
            crate::json_ints::check_integers(body).map_err(invalid)?;
            let input: Value = serde_json::from_slice(body).map_err(|e| invalid(e.to_string()))?;
            let obj = input.as_object().ok_or_else(|| invalid("bulk load body must be an object"))?;
            if obj.keys().any(|k| !["kind", "job", "source", "offset", "records", "sync", "key_order", "key_ranges"].contains(&k.as_str())) {
                return Err(invalid("unknown bulk load argument"));
            }
            let kind = input["kind"].as_str().unwrap_or("");
            if !matches!(kind, "aggregate" | "dli") {
                return Err(invalid("kind must be aggregate or dli"));
            }
            let (job, source) = checked_job(input["job"].as_str().unwrap_or(""), input["source"].as_str().unwrap_or(""))?;
            let offset = input["offset"].as_str().and_then(|v| v.parse::<u64>().ok()).ok_or_else(|| invalid("offset: an unsigned decimal string"))?;
            let records = input["records"].as_array().filter(|v| (1..=MAX_ROWS).contains(&v.len()));
            let records = records.ok_or_else(|| invalid(format!("records: 1 to {MAX_ROWS} records")))?;
            let sync = match &input["sync"] {
                Value::Null => true,
                Value::Bool(b) => *b,
                _ => return Err(invalid("sync: true or false")),
            };
            if !sync && kind != "dli" {
                return Err(invalid("sync false: only for kind=dli"));
            }
            let key_order = match &input["key_order"] {
                Value::Null => false,
                v if v == "ebcdic" => true,
                _ => return Err(invalid("key_order: \"ebcdic\"")),
            };
            let key_ranges = match &input["key_ranges"] {
                Value::Null => None,
                Value::String(s) => Some(s.as_str()),
                _ => return Err(invalid("key_ranges: a string")),
            };
            if (key_order || key_ranges.is_some()) && kind != "dli" {
                return Err(invalid("key_order and key_ranges: only for kind=dli"));
            }
            match kind {
                "aggregate" => native()?.bulk_load(app, caller, job, source, offset, records).map(|v| (200, v)),
                "dli" => dli()?.bulk_load(caller, job, source, offset, records, BulkHow { sync, set: key_order, ranges: key_ranges }).map(|v| (200, v)),
                _ => unreachable!(),
            }
        }
        (_, EXPORT) => Err(Problem::method_not_allowed("GET", "bulk export uses GET")),
        (_, LOAD) => Err(Problem::method_not_allowed("GET, POST", "bulk load uses GET or POST")),
        _ => Err(Problem::method_not_allowed("GET, POST", "bulk export uses GET; bulk load uses GET or POST")),
    }
}

fn param<'a>(q: &'a BTreeMap<String, String>, name: &str) -> Result<&'a str, Problem> {
    q.get(name).filter(|s| !s.is_empty()).map(String::as_str).ok_or_else(|| invalid(format!("{name} is required")))
}

fn check_params(q: &BTreeMap<String, String>, allowed: &[&str]) -> Result<(), Problem> {
    if let Some(k) = q.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(invalid(format!("unknown bulk parameter {k}")));
    }
    Ok(())
}

fn checked_job<'a>(job: &'a str, source: &'a str) -> Result<(&'a str, &'a str), Problem> {
    if job.is_empty() || job.len() > 64 || !job.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return Err(invalid("job: 1 to 64 ASCII letters, digits, hyphens or underscores"));
    }
    if source.len() != 64 || !source.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Err(invalid("source: SHA-256 as 64 lowercase hex characters"));
    }
    Ok((job, source))
}
