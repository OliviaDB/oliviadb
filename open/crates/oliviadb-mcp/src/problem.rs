// SPDX-License-Identifier: Apache-2.0
//! The status and problem document (RFC 9457) of a failed tool call, from its message. The
//! HTTP routes of agent memory and state and every tool error over MCP answer from this one
//! place (OliviaDB/oliviadb#417).

use serde_json::{Value, json};

/// What a failed call is, as the problem document says it.
#[derive(Debug, Clone)]
pub struct ToolProblem {
    pub status: u16,
    pub kind: &'static str,
    pub detail: String,
    pub retryable: bool,
    /// The version a write of unknown outcome is in (`outcome-unknown`, 504).
    pub version: Option<u64>,
    /// Extension members of the problem document.
    pub members: Vec<(&'static str, Value)>,
}

impl ToolProblem {
    /// `<status> <kind>: <detail>`, the text of a tool error.
    pub fn text(&self) -> String {
        format!("{} {}: {}", self.status, self.kind, self.detail)
    }

    /// The problem document, as the HTTP routes send it.
    pub fn json(&self) -> Value {
        let mut v = json!({
            "type": format!("https://olivia-db.com/problems/{}", self.kind),
            "title": self.kind.replace('-', " "),
            "status": self.status,
            "detail": self.detail,
            "retryable": self.retryable,
        });
        if let Some(n) = self.version {
            v["version"] = json!(n.to_string());
        }
        // The standard members above win over an extension member of the same name.
        for (k, x) in &self.members {
            if v.get(*k).is_none() {
                v[*k] = x.clone();
            }
        }
        v
    }
}

/// A model service's lasting refusal (a configuration error or a request it rejects): 502, not
/// retryable, the text for the operator without "unavailable, retry".
pub fn model_refused(msg: &str) -> Option<ToolProblem> {
    let i = msg.find(oliviadb_memory::text::MODEL_REFUSED)?;
    let detail = format!(
        "the model service refused the request, retrying will not help (operator: check models in the server configuration): {}",
        msg[i + oliviadb_memory::text::MODEL_REFUSED.len()..].trim_start_matches(':').trim()
    );
    Some(ToolProblem { status: 502, kind: "model-refused", detail, retryable: false, version: None, members: vec![] })
}

/// A failed tool call to a status: the messages are those of the tools.
pub fn of_message(msg: String) -> ToolProblem {
    let m = msg.to_ascii_lowercase();
    if let Some(p) = model_refused(&msg) {
        return p;
    }
    if let Some(i) = m.find(oliviadb_memory::OUTCOME_UNKNOWN) {
        // "outcome unknown: committed on this node (in version N) ..."
        let version = m[i..].split("in version ").nth(1).and_then(|r| r.split(')').next()).and_then(|n| n.trim().parse().ok());
        return ToolProblem { status: 504, kind: "outcome-unknown", detail: msg, retryable: false, version, members: vec![] };
    }
    // One data key is lost or damaged: the server's fault, and repeating the request does
    // not help until a person puts the file back.
    let key_file = m.contains(oliviadb_memory::crypto::DATA_KEY_FILE);
    // A refused argument is a malformed request whatever words the message lists after it
    // (the tool's argument names include `expected_version`, `min_ts`: issue 259).
    let (status, kind) = if m.starts_with("invalid: too large: ") {
        (413, "body-too-large")
    } else if m.contains("invalid argument ")
        || m.contains(": unknown argument `")
        || m.contains(": unknown field ")
        || (m.starts_with("give ") && m.contains("deprecated alias") && m.ends_with(", not both"))
    {
        // The second kind: both names of one setting, a malformed request, not a version conflict (issue 609).
        (422, "invalid-request")
    } else if m.starts_with("engine: corruption: ") {
        // A stored block fails its checksum: the server's storage, not the request (issue 1050).
        (500, "data-damaged")
    } else if m.starts_with(crate::REFUSED_BY_PROFILE)
        || m.starts_with("forbidden: ")
        || m.contains("the caller is not a member of team")
        || m.starts_with("team: you are not a member")
        || m.starts_with("a watch needs the read scope")
    {
        (403, "forbidden")
    } else if m.starts_with("quota exceeded") {
        (429, "too-many-requests")
    } else if key_file
        || m.contains("writes frozen")
        || m.contains("retryable")
        || m.contains("standby")
        || m.contains("blocked")
        || m.contains("unavailable")
        || m.contains("not primary")
        || m.starts_with("key store:")
    {
        (503, "unavailable")
    } else if m.contains("expected_version") || m.contains("version conflict") || m.contains("conflict") {
        (409, "conflict")
    } else if m.contains("min_ts") || m.contains("not yet applied") || m.contains("newer than") {
        (412, "not-yet-visible")
    } else if m.contains("not found") || m.contains("not visible") || m.contains("no such") || m.contains("not in this pack") || m.contains("unknown path") {
        (404, "not-found")
    } else if m.contains("not confirmed") || m.contains("confirmation") {
        (403, "confirmation-required")
    } else {
        (422, "invalid-request")
    };
    // A server fault names no file to the caller (the log and the admin check do).
    let msg = if status >= 500 { oliviadb_core::error::for_caller(msg) } else { msg };
    // A write freeze only clears when an operator fixes storage and restarts, so clients
    // must not spin retrying against a frozen server (Refs OliviaDB/oliviadb#950).
    let frozen = m.contains(oliviadb_core::error::FROZEN);
    let mut p =
        ToolProblem { status, kind, detail: msg, retryable: ((status == 503 && !frozen) || status == 429) && !key_file, version: None, members: vec![] };
    // "version conflict: expected_revision 99, actual revision 1": the two numbers as members,
    // so a client does not parse the text (a state write's compare-and-set).
    if status == 409
        && let Some((expected, actual)) = conflict_revisions(&p.detail)
    {
        p.members.extend([("expected_revision", json!(expected.to_string())), ("actual_revision", json!(actual.to_string()))]);
    }
    // "version conflict: expected 0, found 1": a fact's compare-and-set.
    if status == 409
        && let Some((expected, found)) = conflict_versions(&p.detail)
    {
        p.members.extend([("expected_version", json!(expected.to_string())), ("actual_version", json!(found.to_string()))]);
    }
    // A refusal over a size carries the size.
    if p.detail.contains(&oliviadb_memory::state::nesting_refusal()) {
        p.members.push(("limit", json!(oliviadb_memory::state::MAX_VALUE_DEPTH as u64)));
    }
    p
}

/// The revisions of a state write's `version conflict: expected_revision E, actual revision A`.
fn conflict_revisions(detail: &str) -> Option<(u64, u64)> {
    two_numbers(detail, "version conflict: expected_revision ", ", actual revision ")
}

/// The versions of a fact write's `version conflict: expected E, found F`.
fn conflict_versions(detail: &str) -> Option<(u64, u64)> {
    two_numbers(detail, "version conflict: expected ", ", found ")
}

fn two_numbers(detail: &str, before: &str, between: &str) -> Option<(u64, u64)> {
    let rest = &detail[detail.find(before)? + before.len()..];
    let (first, rest) = rest.split_once(between)?;
    let second: String = rest.chars().take_while(char::is_ascii_digit).collect();
    Some((first.parse().ok()?, second.parse().ok()?))
}
