// SPDX-License-Identifier: Apache-2.0
//! The operator's read-only view of another principal's agent memory
//! (`POST /v1/admin/memory/view/{read|search|recall|query|list-facts|list-episodes}`).
//!
//! The caller needs the profile `memory_audit` (scope `oliviadb.memory_audit`); `admin` does not
//! imply it. The call runs the memory read tool of that name as the observed principal: the same
//! session the principal itself would get (its teams, its attributes, the policy the provider
//! attaches), so its masks, attribute grants and entity predicates apply and nothing is shown that
//! the principal cannot see. Only read tools are reachable. Every access, refused ones too, writes
//! one audit line (who, whom, what, how many rows); a server without an audit sink refuses the view.
//!
//! The observed principal's teams (they decide which team-visible items it reads) come from the
//! configured API keys of that principal and tenant. A principal with no such key (it comes with a
//! token) has its teams stated by the request's `teams`; the server holds no token of it to check
//! them against, so each stated team must be one the configuration lists for the purpose
//! (`jwt.memory_view_teams`; none listed: no team can be stated) and the audit line says they were
//! stated (`teams_from: "request"`). When keys do exist, a stated `teams` must be among their teams.

use crate::auth::Caller;
use crate::{App, Problem};
use oliviadb_mcp::{Identity, Profile};
use serde_json::{Value, json};

fn tool_of(action: &str) -> Option<&'static str> {
    Some(match action {
        "read" => "memory_read",
        "search" => "memory_search",
        "recall" => "memory_recall",
        "query" => "memory_query",
        "list-facts" => "memory_list_facts",
        "list-episodes" => "memory_list_episodes",
        _ => return None,
    })
}

/// The rows an answer holds: the length of its `rows` (the answer of a query also has `columns`,
/// which are not rows), else the lengths of its top-level lists, the unit of what the operator
/// got to see.
fn rows_of(v: &Value) -> usize {
    match v {
        Value::Object(o) if o.get("rows").is_some_and(Value::is_array) => o["rows"].as_array().map_or(0, Vec::len),
        Value::Object(o) => o.values().map(|x| if let Value::Array(a) = x { a.len() } else { 0 }).sum(),
        Value::Array(a) => a.len(),
        _ => 0,
    }
}

pub(crate) fn view(app: &App, caller: &Caller, action: &str, body: &Value) -> Result<(u16, Value), Problem> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    let tool = tool_of(action);
    let observed = body["principal"].as_str().unwrap_or("").to_string();
    let mut line = json!({
        "ts_ms": now, "event": "memory.view", "tenant": caller.identity.tenant, "principal": caller.identity.principal,
        "key": caller.key_id, "auth": caller.method, "observed": observed, "action": action, "tool": tool,
    });
    let done = |status: u16, p: Option<&Problem>, line: &mut Value, rows: Option<usize>| {
        line["status"] = json!(status);
        if let Some(p) = p {
            line["detail"] = json!(p.detail);
        }
        if let Some(r) = rows {
            line["rows"] = json!(r);
        }
        app.audit_txn(line.clone());
    };
    let out = run(app, caller, tool, &observed, body, &mut line);
    match out {
        Ok((v, rows)) => {
            done(200, None, &mut line, Some(rows));
            Ok((200, v))
        }
        Err(p) => {
            done(p.status, Some(&p), &mut line, None);
            Err(p)
        }
    }
}

fn run(app: &App, caller: &Caller, tool: Option<&'static str>, observed: &str, body: &Value, line: &mut Value) -> Result<(Value, usize), Problem> {
    if !caller.identity.profiles.contains(&Profile::MemoryAudit) {
        return Err(Problem::new(403, "forbidden", "the view of another principal's memory needs the memory_audit scope"));
    }
    if !app.has_audit() {
        return Err(Problem::new(503, "unavailable", "the view of another principal's memory is audited and this server has no audit log configured"));
    }
    let tool = tool.ok_or_else(|| Problem::new(404, "not-found", "view actions: read, search, recall, query, list-facts, list-episodes"))?;
    if observed.is_empty() {
        return Err(Problem::new(422, "invalid-request", "principal: the principal whose memory is viewed"));
    }
    let args = match body.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(a) if a.is_object() => a.clone(),
        Some(_) => return Err(Problem::new(422, "invalid-request", "arguments: an object (the tool's arguments)")),
    };
    let stated: Option<Vec<String>> = match body.get("teams") {
        None | Some(Value::Null) => None,
        Some(Value::Array(a)) => Some(
            a.iter()
                .map(|x| x.as_str().map(String::from).ok_or_else(|| Problem::new(422, "invalid-request", "teams: a list of names")))
                .collect::<Result<_, _>>()?,
        ),
        Some(_) => return Err(Problem::new(422, "invalid-request", "teams: a list of names")),
    };
    let tenant = &caller.identity.tenant;
    let api_keys = app.api_keys();
    let keys: Vec<_> = api_keys.iter().filter(|k| &k.identity.tenant == tenant && k.identity.principal == observed).collect();
    let (teams, from, attrs) = if keys.is_empty() {
        // The server holds no token of this principal to check stated teams against: only teams the
        // configuration lists may be stated (an operator cannot widen the view past them).
        let allowed: &[String] = app.auth.jwt.as_ref().map_or(&[], |j| &j.view_teams);
        if let Some(s) = &stated
            && let Some(x) = s.iter().find(|x| !allowed.contains(x))
        {
            return Err(Problem::new(
                422,
                "invalid-request",
                format!("teams: {x} is not among the teams the configuration allows for a principal without a key (jwt.memory_view_teams)"),
            ));
        }
        (stated.unwrap_or_default(), "request", Default::default())
    } else {
        let mut t: Vec<String> = keys.iter().flat_map(|k| k.identity.teams.iter().cloned()).collect();
        t.sort();
        t.dedup();
        if let Some(s) = &stated
            && let Some(x) = s.iter().find(|x| !t.contains(x))
        {
            return Err(Problem::new(422, "invalid-request", format!("teams: {x} is not a team of the keys of {observed}")));
        }
        // A stated list narrows the teams of the keys (what the operator wants to see): the
        // teams are then the request's, however short, and the line says so.
        let from = if stated.is_some() { "request" } else { "keys" };
        (stated.unwrap_or(t), from, keys[0].attrs.clone())
    };
    line["teams"] = json!(teams);
    line["teams_from"] = json!(from);
    // The principal's own session: its teams and attributes, the read and memory profiles its tools
    // need; only the six read tools above are ever called, so no write is reachable through this route.
    let seen = Caller {
        identity: Identity { tenant: tenant.clone(), principal: observed.to_string(), teams, profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs,
        method: "memory-view",
        key_id: None,
    };
    let srv = app.session(&seen).map_err(|e| Problem::new(403, "forbidden", e))?;
    let r = srv.call_tool(tool, &args).map_err(|e| match e {
        None => Problem::new(403, "forbidden", format!("{tool} is not granted to {observed}")),
        Some(m) => Problem::from_tool(m),
    })?;
    let rows = rows_of(&r);
    Ok((json!({"principal": observed, "teams": line["teams"], "result": r}), rows))
}
