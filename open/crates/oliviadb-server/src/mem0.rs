// SPDX-License-Identifier: Apache-2.0
//! A Mem0-compatible API on the same listener, so applications using Mem0's clients
//! (`MemoryClient(api_key=..., host="https://oliviadb...")`) switch to OliviaDB without code changes.
//!
//! Routes and payloads follow Mem0's published API reference (docs.mem0.ai/api-reference:
//! "Add Memories" `POST /v3/memories/add/`, "Search Memories" `POST /v3/memories/search/`,
//! "Get Memories" `POST /v3/memories/`, "Get Memory" `GET /v1/memories/{id}/`, "Memory
//! History" `GET /v1/memories/{id}/history/`) and the requests of the `mem0ai` 2.2.1 Python
//! client (`mem0/client/main.py`: ping, update, delete, delete all, entities, batch,
//! feedback). Memories are OliviaDB agent-state documents of the caller (tenant and principal
//! from the API key or token), so access control, sealing and audit are OliviaDB's.
//!
//! Differences, stated in the responses' place where the API reference shows none:
//! * `infer` (Mem0's LLM extraction) is not run: each message of an add becomes one memory
//!   as written (role `user` and `assistant`, system messages skipped). The add returns the
//!   results at once with an `event_id` whose status is `SUCCEEDED`.
//! * Search ranks by the server's embedder (cosine, 0..1, `threshold` applies to it).
//! * Filters: `AND`, `OR`, `NOT`, `in`, `gte`, `lte`, `gt`, `lt`, `ne`, `contains`,
//!   `icontains`, `*`, on entity ids, `created_at`, `updated_at`, `categories` and
//!   `metadata`; anything else is refused (400), never ignored.
//! * Exports, summaries, profiles, projects and webhooks are not built (501).

use oliviadb_mcp::Server;
use oliviadb_memory::crypto::random;
use oliviadb_memory::state::{MEM0_EVENTS, MEM0_FEEDBACK, MEM0_HISTORY, MEM0_MEMORIES as MEM, OwnWrite, Put};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

const ENTITIES: [&str; 4] = ["user_id", "agent_id", "app_id", "run_id"];

/// An error in Mem0's style: `{"error": ..., "detail": ...}`.
pub struct Mem0Error(pub u16, pub String);

type R = Result<(u16, Value), Mem0Error>;

fn bad(m: impl Into<String>) -> Mem0Error {
    Mem0Error(400, m.into())
}

/// An optional whole number from 1: refused, never replaced by the default, when it is another
/// (OliviaDB/oliviadb#927).
fn count_member(v: &Value, name: &str) -> Result<Option<u64>, Mem0Error> {
    match v {
        Value::Null => Ok(None),
        x => x.as_u64().filter(|n| *n >= 1).map(Some).ok_or_else(|| bad(format!("{name}: a whole number, at least 1, not {x}"))),
    }
}

/// An optional list: refused, never ignored, when it is something else.
fn list_member<'a>(b: &'a Value, name: &str) -> Result<Option<&'a Vec<Value>>, Mem0Error> {
    match &b[name] {
        Value::Null => Ok(None),
        x => x.as_array().map(Some).ok_or_else(|| bad(format!("{name}: a list, not {x}"))),
    }
}

/// A `YYYY-MM-DD` member (Mem0's API reference): absent or null is `None`.
fn date_member<'a>(b: &'a Value, k: &str) -> Result<Option<&'a str>, Mem0Error> {
    match &b[k] {
        Value::Null => Ok(None),
        Value::String(s) if s.len() == 10 && instant(s).is_some() => Ok(Some(s)),
        other => Err(bad(format!("{k}: a date as YYYY-MM-DD, not {other}"))),
    }
}

/// The one parser of a time these routes take: `YYYY-MM-DD` (00:00 UTC) or an RFC 3339
/// date-time (no offset is UTC): microseconds since the epoch and the nanoseconds beyond them.
fn instant(s: &str) -> Option<(i64, u32)> {
    let full = match s.get(10..) {
        Some("") => format!("{s}T00:00:00Z"),
        Some(clock) if !clock.contains(['Z', 'z', '+', '-']) => format!("{s}Z"),
        _ => s.to_string(),
    };
    let t = oliviadb_schema::codec::parse_timestamp_cmp(&full).ok()?;
    // An offset may move the instant out of the four-digit years the stored text has.
    let text = oliviadb_schema::codec::timestamp_text(t.0);
    (text.len() == 27 && !text.starts_with('-')).then_some(t)
}

/// A condition on `created_at` / `updated_at`: every time in it is read as a time and written
/// as the stored text is (`YYYY-MM-DDTHH:MM:SS.fffZ`, which orders as the times do), so the
/// comparison is one of times (OliviaDB/oliviadb#1000).
fn time_cond(field: &str, v: &Value) -> Result<Value, Mem0Error> {
    let time = |v: &Value| v.as_str().and_then(instant).ok_or_else(|| bad(format!("filter {field}: a date as YYYY-MM-DD or an RFC 3339 date-time, not {v}")));
    // The stored form of a time, and whether the time is finer than it (the millisecond).
    let stored = |v: &Value| -> Result<(String, bool), Mem0Error> {
        let (us, ns) = time(v)?;
        Ok((iso(us.div_euclid(1000)), us.rem_euclid(1000) != 0 || ns != 0))
    };
    // A time finer than a millisecond equals no stored time.
    let equal = |v: &Value| -> Result<Value, Mem0Error> {
        let (s, finer) = stored(v)?;
        Ok(json!(if finer { format!("{s} and more") } else { s }))
    };
    let mut x = Map::new();
    match cond(v)? {
        Value::Object(ops) => {
            for (op, val) in ops {
                let (op, val) = match op.as_str() {
                    "$exists" | "$contains" | "$icontains" => (op, val),
                    "$in" => {
                        let list = val.as_array().ok_or_else(|| bad(format!("filter {field}: in takes a list")))?;
                        let list = list.iter().map(equal).collect::<Result<Vec<_>, _>>()?;
                        (op, Value::Array(list))
                    }
                    "$eq" | "$ne" => {
                        let val = equal(&val)?;
                        (op, val)
                    }
                    _ => {
                        let (s, finer) = stored(&val)?;
                        // Between two milliseconds: at or after it is after the earlier one.
                        let op = match op.as_str() {
                            "$gte" if finer => "$gt".to_string(),
                            "$lt" if finer => "$lte".to_string(),
                            _ => op,
                        };
                        (op, json!(s))
                    }
                };
                // Two bounds may become one operator: both hold, so keep the narrower.
                match x.get(&op).and_then(Value::as_str).zip(val.as_str()) {
                    Some((old, new)) if (op.starts_with("$g") && new < old) || (op.starts_with("$l") && new > old) => {}
                    _ => {
                        x.insert(op, val);
                    }
                }
            }
        }
        other => return Ok(other),
    }
    Ok(Value::Object(x))
}

/// The `timestamp` member: Unix seconds, an integer (Mem0's API reference).
fn timestamp_member(b: &Value) -> Result<Option<i64>, Mem0Error> {
    match &b["timestamp"] {
        Value::Null => Ok(None),
        // 0001-01-01 to 9999-12-31: the years the answer's text writes with four digits.
        x => x
            .as_i64()
            .filter(|t| (-62_135_596_800..=253_402_300_799).contains(t))
            .map(Some)
            .ok_or_else(|| bad(format!("timestamp: Unix seconds as an integer, years 1 to 9999, not {x}"))),
    }
}

fn now_iso() -> String {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
    iso(ms)
}

/// RFC 3339 UTC time from milliseconds since the epoch.
fn iso(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from days since 1970-01-01 (H. Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z", rem / 3600, rem % 3600 / 60, rem % 60, ms.rem_euclid(1000))
}

/// A time-ordered UUID (version 7): keys sort by creation.
fn uuid7() -> String {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    let r: [u8; 10] = random();
    let rnd = r.iter().fold(0u128, |a, b| (a << 8) | *b as u128);
    format!(
        "{:08x}-{:04x}-7{:03x}-{:04x}-{:012x}",
        (ms >> 16) as u32,
        (ms & 0xFFFF) as u16,
        (rnd >> 68) as u16 & 0xFFF,
        0x8000 | ((rnd >> 52) as u16 & 0x3FFF),
        rnd as u64 & 0xFFFF_FFFF_FFFF
    )
}

fn call(srv: &Server, tool: &str, args: Value) -> Result<Value, Mem0Error> {
    srv.call_private_state_tool(tool, &args).map_err(|e| state_error(srv, tool, e))
}

fn state_error(srv: &Server, tool: &str, e: Option<String>) -> Mem0Error {
    match e {
        None => Mem0Error(403, srv.refusal(tool)),
        Some(m) if m == "not found" => Mem0Error(404, "Memory not found".into()),
        Some(m) if m == oliviadb_memory::WAITED_ACROSS_AN_ERASURE => Mem0Error(409, m),
        Some(m) => Mem0Error(400, m),
    }
}

fn get_doc_for_write(srv: &Server, id: &str, tool: &str) -> Result<oliviadb_memory::state::Item, Mem0Error> {
    srv.private_state_for_write(&MEM.map(str::to_owned), id, tool).map_err(|e| state_error(srv, if srv.may_call(tool) { "state_get" } else { tool }, e))
}

fn names(extra: &[&str]) -> Vec<String> {
    MEM.iter().chain(extra).map(|s| s.to_string()).collect()
}

fn ns(extra: &[&str]) -> Value {
    let mut v: Vec<Value> = MEM.iter().map(|s| json!(s)).collect();
    v.extend(extra.iter().map(|s| json!(s)));
    Value::Array(v)
}

/// A stored memory as Mem0 returns it (`run_key` is "run_id" in search results and
/// "session_id" elsewhere, as the API reference says).
fn out(id: &str, v: &Value, run_key: &str, score: Option<f64>) -> Value {
    let mut o = json!({
        "id": id, "memory": v["memory"], "user_id": v["user_id"], "agent_id": v["agent_id"], "app_id": v["app_id"],
        "metadata": v["metadata"], "categories": v["categories"], "created_at": v["created_at"], "updated_at": v["updated_at"],
        "expiration_date": v["expiration_date"], "structured_attributes": v["structured_attributes"], "replaced_by": Value::Null,
        "synthesized": false,
    });
    o[run_key] = v["run_id"].clone();
    if let Some(s) = score {
        o["score"] = json!(s);
    }
    o
}

/// Mem0's filter language to OliviaDB's.
fn filter(f: &Value) -> Result<Value, Mem0Error> {
    let Some(o) = f.as_object() else { return Err(bad("filters must be an object")) };
    let mut all = vec![];
    for (k, v) in o {
        let one = match k.as_str() {
            "AND" | "OR" => {
                let parts = v.as_array().ok_or_else(|| bad(format!("{k} takes a list")))?.iter().map(filter).collect::<Result<Vec<_>, _>>()?;
                json!({ if k == "AND" { "$and" } else { "$or" }: parts })
            }
            "NOT" => {
                let inner = match v {
                    Value::Array(a) => json!({"$and": a.iter().map(filter).collect::<Result<Vec<_>, _>>()?}),
                    o => filter(o)?,
                };
                json!({"$not": inner})
            }
            "metadata" => {
                let m = v.as_object().ok_or_else(|| bad("metadata filter must be an object"))?;
                let mut x = Map::new();
                for (mk, mv) in m {
                    x.insert(format!("metadata.{mk}"), cond(mv)?);
                }
                Value::Object(x)
            }
            "categories" => match v {
                Value::Object(c) if c.contains_key("in") => {
                    let any = c["in"].as_array().ok_or_else(|| bad("categories.in takes a list"))?;
                    json!({"$or": any.iter().map(|c| json!({"categories": {"$has": c}})).collect::<Vec<_>>()})
                }
                Value::Object(c) if c.contains_key("contains") => json!({"categories": {"$has": c["contains"]}}),
                Value::String(_) => json!({"categories": {"$has": v}}),
                _ => return Err(bad("categories filter: a name, {\"in\": [...]} or {\"contains\": name}")),
            },
            "created_at" | "updated_at" => json!({ k.as_str(): time_cond(k, v)? }),
            "user_id" | "agent_id" | "app_id" | "run_id" | "session_id" | "memory" => {
                let field = if k == "session_id" { "run_id" } else { k.as_str() };
                json!({ field: cond(v)? })
            }
            other => return Err(bad(format!("filter field {other} is not supported"))),
        };
        all.push(one);
    }
    Ok(if all.len() == 1 { all.pop().unwrap() } else { json!({"$and": all}) })
}

fn cond(v: &Value) -> Result<Value, Mem0Error> {
    Ok(match v {
        Value::String(s) if s == "*" => json!({"$exists": true}),
        Value::Object(ops) => {
            let mut x = Map::new();
            for (op, val) in ops {
                let o = match op.as_str() {
                    "in" => "$in",
                    "gte" => "$gte",
                    "lte" => "$lte",
                    "gt" => "$gt",
                    "lt" => "$lt",
                    "ne" => "$ne",
                    "contains" => "$contains",
                    "icontains" => "$icontains",
                    other => return Err(bad(format!("filter operator {other} is not supported"))),
                };
                x.insert(o.into(), val.clone());
            }
            Value::Object(x)
        }
        other => json!({"$eq": other}),
    })
}

/// Whether a filter names an entity id positively somewhere (Mem0 requires one).
fn scoped(f: &Value) -> bool {
    match f {
        Value::Object(o) => o.iter().any(|(k, v)| match k.as_str() {
            "AND" | "OR" => v.as_array().is_some_and(|a| a.iter().any(scoped)),
            "NOT" => false,
            k => ENTITIES.contains(&k) || k == "session_id",
        }),
        _ => false,
    }
}

fn not_expired(show_expired: bool, f: Value) -> Value {
    if show_expired {
        return f;
    }
    let today = &now_iso()[..10];
    json!({"$and": [f, {"$or": [{"expiration_date": {"$exists": false}}, {"expiration_date": {"$gte": today}}]}]})
}

/// Every item of a namespace of the caller, in key order, read in pages of the largest size
/// a page may have, each page's cursor `next` passed as `after` (spec server-limits.md 9).
fn all_items(srv: &Server, namespace: Value) -> Result<Vec<Value>, Mem0Error> {
    let mut all = vec![];
    let mut a = json!({"namespace": namespace, "limit": oliviadb_memory::state::MAX_PAGE});
    loop {
        let page = call(srv, "state_list", a.clone())?;
        all.extend(page["items"].as_array().cloned().unwrap_or_default());
        match page["next"].as_str() {
            Some(c) => a["after"] = json!(c),
            None => return Ok(all),
        }
    }
}

/// The caller's memories whose documents pass the filter `f`, in key order (time order).
fn all_matching(srv: &Server, f: Value) -> Result<Vec<Value>, Mem0Error> {
    let filter: BTreeMap<String, Value> = f.as_object().map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();
    Ok(all_items(srv, ns(&[]))?.into_iter().filter(|i| oliviadb_memory::state::filter_matches(&i["value"], &filter)).collect())
}

fn get_doc(srv: &Server, id: &str) -> Result<Value, Mem0Error> {
    call(srv, "state_get", json!({"namespace": ns(&[]), "key": id}))
}

/// The most messages one add takes.
const MAX_MESSAGES: usize = 1000;

/// An add of several messages keeps them once, beside the histories, as
/// `~history/in-<event id>`; each history record names them here. (A copy in every record made
/// what one add stores grow with the square of its messages.) Records written before hold
/// `input` themselves.
const INPUT_REF: &str = "input_ref";
const INPUT_PREFIX: &str = "in-";

#[allow(clippy::too_many_arguments)]
/// The entry of a memory's history; it is stored with the change it records.
fn history_of(id: &str, event: &str, old: Value, new: Value, doc: &Value, input: Value, input_ref: Option<&str>) -> OwnWrite {
    let t = now_iso();
    let mut value = json!({
        "id": uuid7(), "memory_id": id, "input": input, "old_memory": old, "new_memory": new, "user_id": doc["user_id"],
        "agent_id": doc["agent_id"], "app_id": doc["app_id"], "session_id": doc["run_id"], "categories": doc["categories"],
        "metadata": doc["metadata"], "event": event, "created_at": t, "updated_at": t});
    if let Some(r) = input_ref {
        value[INPUT_REF] = json!(r);
    }
    OwnWrite::Append { ns: names(&[MEM0_HISTORY, id]), value, opt: Put { index: Some(vec![]), ..Put::default() } }
}

/// What one call writes, in one commit: an erasure since `mark` leaves none of it.
fn write(srv: &Server, mark: u64, writes: &[OwnWrite]) -> Result<(), Mem0Error> {
    srv.private_state_writes(mark, writes).map_err(|(tool, e)| state_error(srv, tool, e))
}

fn structured(created: &str) -> Value {
    let y: i64 = created[..4].parse().unwrap_or(0);
    let m: i64 = created[5..7].parse().unwrap_or(0);
    let d: i64 = created[8..10].parse().unwrap_or(0);
    // Day of the week (Sakamoto).
    let t = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let yy = if m < 3 { y - 1 } else { y };
    let w = (yy + yy / 4 - yy / 100 + yy / 400 + t[(m - 1) as usize] + d) % 7;
    let names = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    json!({"year": y, "month": m, "day": d, "day_of_week": names[w as usize]})
}

fn add(srv: &Server, b: &Value) -> R {
    if !ENTITIES.iter().any(|k| b[*k].is_string()) {
        return Err(bad("Invalid input data: at least one of user_id, agent_id, app_id, run_id is required"));
    }
    let messages: Vec<Value> = match &b["messages"] {
        Value::Array(a) => a.clone(),
        Value::String(s) => vec![json!({"role": "user", "content": s})],
        Value::Object(_) => vec![b["messages"].clone()],
        _ => return Err(bad("Invalid input data: messages are required")),
    };
    if messages.len() > MAX_MESSAGES {
        return Err(Mem0Error(422, format!("messages: at most {MAX_MESSAGES} in one add, not {}; send the rest in further calls", messages.len())));
    }
    date_member(b, "expiration_date")?;
    let created = match timestamp_member(b)? {
        Some(t) => iso(t * 1000),
        None => now_iso(),
    };
    let mark = srv.erasure_mark();
    let mut writes = vec![];
    // Categories come from Mem0's extraction model, which is not run here.
    let categories = Value::Array(vec![]);
    let event_id = uuid7();
    // One message is its own input; more are kept once for all the memories they make.
    let shared = (messages.len() > 1).then_some(event_id.as_str());
    let input = if shared.is_some() { Value::Array(vec![]) } else { Value::Array(messages.clone()) };
    // The memories to be made, and their ids before any is written.
    let mut made = vec![];
    for m in &messages {
        if m["role"] == "system" {
            continue;
        }
        let text = match &m["content"] {
            Value::String(s) => s.clone(),
            Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join(" "),
            _ => continue,
        };
        if !text.trim().is_empty() {
            made.push((String::new(), m, text));
        }
    }
    // Keys sort by creation, and the lists go by them: ids made within one millisecond are put
    // in the order of their messages.
    let mut ids: Vec<String> = made.iter().map(|_| uuid7()).collect();
    ids.sort();
    for (one, id) in made.iter_mut().zip(ids) {
        one.0 = id;
    }
    // Kept before the memories: a request that ends part way leaves no history without its input.
    if let (Some(r), false) = (shared, made.is_empty()) {
        // It names the memories and whom they are of, so that export and erasure find it.
        let value = json!({"input": messages, "results": made.iter().map(|(id, _, _)| json!({"id": id})).collect::<Vec<_>>(),
            "user_id": b["user_id"], "agent_id": b["agent_id"], "app_id": b["app_id"]});
        let key = format!("{INPUT_PREFIX}{r}");
        writes.push(OwnWrite::Put { ns: names(&[MEM0_HISTORY, &key]), key: "input".into(), value, opt: Put { index: Some(vec![]), ..Put::default() } });
    }
    let mut results = vec![];
    for (id, m, text) in made {
        let doc = json!({
            "memory": text, "role": m["role"], "user_id": b["user_id"], "agent_id": b["agent_id"], "app_id": b["app_id"], "run_id": b["run_id"],
            "metadata": if b["metadata"].is_object() { b["metadata"].clone() } else { Value::Null },
            "categories": categories, "created_at": created, "updated_at": created, "expiration_date": b["expiration_date"],
            "structured_attributes": structured(&created), "immutable": b["immutable"] == json!(true),
        });
        let opt = Put { expected_version: Some(0), index: Some(vec!["memory".into()]), ..Put::default() };
        writes.push(history_of(&id, "ADD", Value::Null, json!(text), &doc, input.clone(), shared));
        writes.push(OwnWrite::Put { ns: names(&[]), key: id.clone(), value: doc, opt });
        results.push(json!({"id": id, "data": {"memory": text}, "event": "ADD"}));
    }
    let mut res = json!({"message": "Memories added successfully", "event_id": event_id, "status": "SUCCEEDED", "results": results});
    writes.push(OwnWrite::Put { ns: names(&[MEM0_EVENTS]), key: event_id.clone(), value: res.clone(), opt: Put { index: Some(vec![]), ..Put::default() } });
    write(srv, mark, &writes)?;
    srv.render_state_value(&[MEM[0].into(), MEM[1].into(), MEM0_EVENTS.into()], &mut res).map_err(bad)?;
    Ok((200, res))
}

fn search(srv: &Server, b: &Value) -> R {
    let q = b["query"].as_str().map(str::trim).filter(|q| !q.is_empty()).ok_or_else(|| bad("query is required"))?;
    if ENTITIES.iter().any(|k| b.get(*k).is_some()) {
        return Err(bad("entity ids must be given inside filters"));
    }
    let f = b.get("filters").filter(|f| scoped(f)).ok_or_else(|| bad("filters must include at least one of user_id, agent_id, app_id, run_id"))?;
    let mut hf = filter(f)?;
    if let Some(c) = list_member(b, "categories")? {
        hf = json!({"$and": [hf, {"$or": c.iter().map(|c| json!({"categories": {"$has": c}})).collect::<Vec<_>>()}]});
    }
    if !b["metadata"].is_null() {
        let m = b["metadata"].as_object().ok_or_else(|| bad("metadata: an object"))?;
        hf = json!({"$and": [hf, filter(&json!({"metadata": m}))?]});
    }
    let hf = not_expired(b["show_expired"] == json!(true), hf);
    let top_k = count_member(&b["top_k"], "top_k")?.unwrap_or(10).min(1000);
    let threshold = match &b["threshold"] {
        Value::Null => 0.1,
        x => x.as_f64().ok_or_else(|| bad(format!("threshold: a number, not {x}")))?,
    };
    let r = call(srv, "state_search", json!({"namespace_prefix": ns(&[]), "query": q, "semantic": true, "filter": hf, "limit": top_k}))?;
    let mut results = vec![];
    for i in r["items"].as_array().cloned().unwrap_or_default() {
        if i["namespace"].as_array().is_none_or(|n| n.len() != MEM.len()) {
            continue;
        }
        let s = i["score"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0);
        if s < threshold {
            continue;
        }
        let mut o = out(i["key"].as_str().unwrap_or(""), &i["value"], "run_id", Some(s));
        if let Some(fields) = list_member(b, "fields")? {
            let keep: Vec<&str> = fields.iter().filter_map(|f| f.as_str()).collect();
            o.as_object_mut().unwrap().retain(|k, _| keep.contains(&k.as_str()) || k == "id");
        }
        results.push(o);
    }
    Ok((200, json!({"results": results})))
}

fn get_all(srv: &Server, b: &Value, q: &BTreeMap<String, String>) -> R {
    if ENTITIES.iter().any(|k| b.get(*k).is_some()) {
        return Err(bad("entity ids must be given inside filters"));
    }
    let f = b.get("filters").filter(|f| scoped(f)).ok_or_else(|| bad("filters must include at least one of user_id, agent_id, app_id, run_id"))?;
    let mut hf = filter(f)?;
    if let Some(c) = list_member(b, "categories")? {
        hf = json!({"$and": [hf, {"$or": c.iter().map(|c| json!({"categories": {"$has": c}})).collect::<Vec<_>>()}]});
    }
    if let Some(s) = date_member(b, "start_date")? {
        hf = json!({"$and": [hf, {"created_at": {"$gte": s}}]});
    }
    if let Some(e) = date_member(b, "end_date")? {
        hf = json!({"$and": [hf, {"created_at": {"$lte": format!("{e}T23:59:59.999Z")}}]});
    }
    if !b["keywords"].is_null() {
        let k = b["keywords"].as_str().ok_or_else(|| bad("keywords: a string"))?;
        hf = json!({"$and": [hf, {"memory": {"$icontains": k}}]});
    }
    let hf = not_expired(b["show_expired"] == json!(true), hf);
    let number = |name: &str| match q.get(name) {
        Some(p) => count_member(&p.parse::<u64>().map_or_else(|_| Value::String(p.clone()), Value::from), name),
        None => count_member(&b[name], name),
    };
    let page = number("page")?.unwrap_or(1) as usize;
    let size = number("page_size")?.unwrap_or(100).min(200) as usize;
    let mut items = all_matching(srv, hf)?;
    items.reverse(); // newest first (keys are time-ordered)
    let count = items.len();
    let results: Vec<Value> =
        items.iter().skip((page - 1) * size).take(size).map(|i| out(i["key"].as_str().unwrap_or(""), &i["value"], "session_id", None)).collect();
    let next = (page * size < count).then(|| format!("/v3/memories/?page={}&page_size={size}", page + 1));
    let previous = (page > 1).then(|| format!("/v3/memories/?page={}&page_size={size}", page - 1));
    Ok((200, json!({"count": count, "next": next, "previous": previous, "results": results})))
}

fn update(srv: &Server, id: &str, b: &Value) -> R {
    let mark = srv.erasure_mark();
    let cur = get_doc_for_write(srv, id, "state_put")?;
    let mut doc = cur.value;
    if doc["immutable"] == json!(true) {
        return Err(bad("this memory is immutable"));
    }
    let old = doc["memory"].clone();
    if let Some(t) = b["text"].as_str() {
        doc["memory"] = json!(t);
    }
    if b["metadata"].is_object() {
        doc["metadata"] = b["metadata"].clone();
    }
    if b.get("expiration_date").is_some() {
        date_member(b, "expiration_date")?;
        doc["expiration_date"] = b["expiration_date"].clone();
    }
    if let Some(t) = timestamp_member(b)? {
        doc["created_at"] = json!(iso(t * 1000));
    }
    doc["updated_at"] = json!(now_iso());
    let opt = Put { expected_version: Some(cur.version), index: Some(vec!["memory".into()]), ..Put::default() };
    let history = history_of(id, "UPDATE", old, doc["memory"].clone(), &doc, Value::Array(vec![]), None);
    write(srv, mark, &[OwnWrite::Put { ns: names(&[]), key: id.into(), value: doc.clone(), opt }, history])?;
    srv.render_state_value(&MEM.map(str::to_owned), &mut doc).map_err(bad)?;
    let mut o = out(id, &doc, "session_id", None);
    o["message"] = json!("Memory updated successfully!");
    Ok((200, o))
}

fn delete(srv: &Server, id: &str) -> R {
    let mark = srv.erasure_mark();
    let cur = get_doc_for_write(srv, id, "state_delete")?;
    let history = history_of(id, "DELETE", cur.value["memory"].clone(), Value::Null, &cur.value, Value::Array(vec![]), None);
    write(srv, mark, &[OwnWrite::Delete { ns: names(&[]), key: id.into() }, history])?;
    Ok((200, json!({"message": "Memory deleted successfully!"})))
}

/// A delete of many answers 403 to a caller who may not delete, also when nothing matches.
fn may_delete(srv: &Server) -> Result<(), Mem0Error> {
    if srv.may_call("state_delete") { Ok(()) } else { Err(state_error(srv, "state_delete", None)) }
}

fn delete_where(srv: &Server, q: &BTreeMap<String, String>) -> R {
    // A filter that is not applied widens the delete: `run_idx` for `run_id` deleted all of the
    // user's memories. `org_id` and `project_id` are what Mem0's clients send along.
    if let Some(k) = q.keys().find(|k| !ENTITIES.contains(&k.as_str()) && !matches!(k.as_str(), "org_id" | "project_id")) {
        return Err(bad(format!("unknown filter {k}; a delete takes user_id, agent_id, app_id, run_id (and org_id, project_id, which have no effect)")));
    }
    let mut f = Map::new();
    for k in ENTITIES {
        if let Some(v) = q.get(k) {
            f.insert(k.into(), json!(v));
        }
    }
    if f.is_empty() {
        return Err(bad("at least one of user_id, agent_id, app_id, run_id is required"));
    }
    may_delete(srv)?;
    let items = all_matching(srv, filter(&Value::Object(f))?)?;
    for i in &items {
        delete(srv, i["key"].as_str().unwrap_or(""))?;
    }
    Ok((200, json!({"message": "Memories deleted successfully!"})))
}

fn entities(srv: &Server) -> R {
    let items = all_matching(srv, json!({"$or": ENTITIES.iter().map(|k| json!({*k: {"$exists": true}})).collect::<Vec<_>>()}))?;
    let mut agg: BTreeMap<(String, String), (u64, String, String)> = BTreeMap::new();
    for i in &items {
        let v = &i["value"];
        for (k, ty) in [("user_id", "user"), ("agent_id", "agent"), ("app_id", "app"), ("run_id", "run")] {
            if let Some(name) = v[k].as_str() {
                let c = v["created_at"].as_str().unwrap_or("").to_string();
                let e = agg.entry((ty.into(), name.into())).or_insert((0, c.clone(), c.clone()));
                e.0 += 1;
                if c < e.1 {
                    e.1 = c.clone();
                }
                if c > e.2 {
                    e.2 = c;
                }
            }
        }
    }
    let results: Vec<Value> = agg
        .into_iter()
        .map(|((ty, name), (n, first, last))| json!({"id": name, "name": name, "type": ty, "total_memories": n, "created_at": first, "updated_at": last, "metadata": Value::Null}))
        .collect();
    Ok((200, json!({"count": results.len(), "next": Value::Null, "previous": Value::Null, "results": results})))
}

/// The history of a memory as Mem0 answers it, with the messages of its add put back.
fn history(srv: &Server, id: &str) -> R {
    let not_found = || Mem0Error(404, "Memory not found".into());
    if id.starts_with(INPUT_PREFIX) {
        return Err(not_found());
    }
    let items = all_items(srv, ns(&[MEM0_HISTORY, id]))?;
    if items.is_empty() {
        return Err(not_found());
    }
    let mut records = vec![];
    for i in items {
        let mut v = i["value"].clone();
        if let Some(r) = v.as_object_mut().and_then(|o| o.remove(INPUT_REF))
            && let Some(r) = r.as_str()
            && let Some(kept) = all_items(srv, ns(&[MEM0_HISTORY, &format!("{INPUT_PREFIX}{r}")]))?.first()
        {
            v["input"] = kept["value"]["input"].clone();
        }
        records.push(v);
    }
    Ok((200, Value::Array(records)))
}

/// Serve a Mem0 route; `None` when the path is not one of Mem0's.
pub fn handle(srv: &Server, method: &str, path: &str, q: &BTreeMap<String, String>, body: &[u8]) -> Option<R> {
    let b: Value = if body.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice(body) {
            Err(e) if oliviadb_memory::state::over_reader_depth(&e) => return Some(Err(bad(oliviadb_memory::state::nesting_refusal()))),
            r => r.unwrap_or(Value::Null),
        }
    };
    if b.is_null() {
        return Some(Err(bad("the body must be a JSON object")));
    }
    let p = path.trim_end_matches('/');
    let seg: Vec<&str> = p.split('/').filter(|s| !s.is_empty()).collect();
    Some(match (method, seg.as_slice()) {
        ("GET", ["v1", "ping"]) => Ok((
            200,
            json!({"status": "ok", "message": "OliviaDB Mem0-compatible API", "org_id": "oliviadb", "project_id": "oliviadb", "user_email": Value::Null}),
        )),
        ("POST", ["v3", "memories", "add"]) | ("POST", ["v1", "memories"]) => add(srv, &b),
        ("POST", ["v3", "memories", "search"]) | ("POST", ["v2", "memories", "search"]) => search(srv, &b),
        ("POST", ["v3", "memories"]) | ("POST", ["v2", "memories"]) => get_all(srv, &b, q),
        ("GET", ["v1", "event", id]) => call(srv, "state_get", json!({"namespace": ns(&[MEM0_EVENTS]), "key": id})).map(|r| (200, r["value"].clone())),
        ("GET", ["v1", "memories", id]) => get_doc(srv, id).map(|r| (200, out(id, &r["value"], "session_id", None))),
        ("PUT", ["v1", "memories", id]) => update(srv, id, &b),
        ("DELETE", ["v1", "memories", id]) => delete(srv, id),
        ("DELETE", ["v1", "memories"]) => delete_where(srv, q),
        // A memory the caller has no history of (never added, or another principal's: the
        // two are not told apart) is 404 Memory not found, as Get Memory answers; one that was
        // added has its history, also after it was deleted (security review SEC-17).
        ("GET", ["v1", "memories", id, "history"]) => history(srv, id),
        ("GET", ["v1", "entities"]) => entities(srv),
        ("DELETE", ["v2", "entities", ty, name]) => {
            let field = match *ty {
                "user" => "user_id",
                "agent" => "agent_id",
                "app" => "app_id",
                "run" => "run_id",
                _ => return Some(Err(bad(format!("unknown entity type {ty}")))),
            };
            let mut qq = BTreeMap::new();
            qq.insert(field.to_string(), name.to_string());
            delete_where(srv, &qq).map(|_| (200, json!({"message": "Entity deleted successfully."})))
        }
        ("PUT", ["v1", "batch"]) => (|| {
            let ms = b["memories"].as_array().ok_or_else(|| bad("memories is required"))?;
            for m in ms {
                let id = m["memory_id"].as_str().ok_or_else(|| bad("memory_id is required"))?;
                update(srv, id, m)?;
            }
            Ok((200, json!({"message": format!("Successfully updated {} memories", ms.len())})))
        })(),
        ("DELETE", ["v1", "batch"]) => (|| {
            let ms = b["memories"].as_array().ok_or_else(|| bad("memories is required"))?;
            may_delete(srv)?;
            for m in ms {
                delete(srv, m["memory_id"].as_str().ok_or_else(|| bad("memory_id is required"))?)?;
            }
            Ok((200, json!({"message": format!("Successfully deleted {} memories", ms.len())})))
        })(),
        ("POST", ["v1", "feedback"]) => (|| {
            let id = b["memory_id"].as_str().ok_or_else(|| bad("memory_id is required"))?;
            let mark = srv.erasure_mark();
            get_doc(srv, id)?;
            let value = json!({"feedback": b["feedback"], "feedback_reason": b["feedback_reason"], "at": now_iso()});
            let opt = Put { index: Some(vec![]), ..Put::default() };
            write(srv, mark, &[OwnWrite::Put { ns: names(&[MEM0_FEEDBACK]), key: id.into(), value, opt }])?;
            Ok((200, json!({"id": id, "feedback": b["feedback"], "feedback_reason": b["feedback_reason"]})))
        })(),
        (_, ["v1", "exports", ..]) | (_, ["v1", "summary"]) | (_, ["v2", "profiles", ..]) | (_, ["api", ..]) | (_, ["v2", "entities", _, _, "profile"]) => {
            Err(Mem0Error(501, format!("{method} {path} is not provided by OliviaDB's Mem0-compatible API")))
        }
        _ => return None,
    })
}
