// SPDX-License-Identifier: Apache-2.0
//! Transaction handles (spec/native-protocol.md 4.15): the one string a write's receipt is
//! kept and asked under, its form, and what a receipt says.

use super::keys::{internal, inv};
use crate::Problem;
use serde_json::{Value, json};

const VERSION: u8 = 0x01;
const RANDOM: usize = 16;
/// The longest route, in bytes.
const MAX_ROUTE: usize = 2048;
/// The shortest and longest handle, in characters.
const MIN_CHARS: usize = 23;
const MAX_CHARS: usize = 2754;
/// The most of its results a receipt holds; larger ones are left out of it.
const MAX_RESULTS: usize = 16 << 10;

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// The handle of one write.
pub(crate) struct Handle {
    pub text: String,
    /// The writer sent it: its final refusals are recorded too.
    pub client: bool,
}

fn refuse(why: &str) -> Problem {
    inv(format!("txn_id: {why}"))
}

fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..=chunk.len() {
            out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

/// The bytes of a text that [`encode`] writes, and no other text.
fn decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3 + 2);
    let (mut n, mut bits) = (0u32, 0);
    for c in text.bytes() {
        n = (n << 6 | ALPHABET.iter().position(|a| *a == c)? as u32) & 0xFF_FFFF;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((n >> bits) as u8);
        }
    }
    (encode(&out) == text).then_some(out)
}

/// The route of a handle, after the checks of its form (spec 4.15, "Refused"); whether the
/// route names a root of the schema is the caller's to check.
pub(crate) fn route(text: &str) -> Result<String, Problem> {
    if !(MIN_CHARS..=MAX_CHARS).contains(&text.len()) {
        return Err(refuse("23 to 2754 characters"));
    }
    let bytes = decode(text).ok_or_else(|| refuse("base64 with the URL-safe alphabet and without padding"))?;
    if bytes.first() != Some(&VERSION) {
        return Err(refuse("a version of the format that this server does not know"));
    }
    let route = bytes.get(1 + RANDOM..).ok_or_else(|| refuse("too short"))?;
    let route = std::str::from_utf8(route).map_err(|_| refuse("the route is not UTF-8"))?;
    let two_segments = || {
        let mut s = route.strip_prefix('/')?.split('/');
        let (a, b) = (s.next()?, s.next()?);
        (!a.is_empty() && !b.is_empty() && s.next().is_none() && !route.chars().any(char::is_control)).then_some(())
    };
    if !route.is_empty() && two_segments().is_none() {
        return Err(refuse("the route is the path of a root node, /TYPE/KEY, or empty"));
    }
    Ok(route.to_string())
}

/// The random bytes of a handle that passed [`route`].
pub(crate) fn random(text: &str) -> Vec<u8> {
    decode(text).and_then(|b| b.get(1..1 + RANDOM).map(<[u8]>::to_vec)).unwrap_or_default()
}

/// The route a write's operation paths give: the root of the first that begins with two
/// segments written literally.
pub(crate) fn route_of<'a>(paths: impl Iterator<Item = &'a str>) -> String {
    let literal = |s: &str| !s.is_empty() && !s.contains(['+', '$', '*']);
    paths
        .filter_map(|p| {
            let mut s = p.trim_start_matches('/').split('/');
            let (a, b) = (s.next()?, s.next()?);
            (literal(a) && literal(b)).then(|| format!("/{a}/{b}"))
        })
        .find(|r| r.len() <= MAX_ROUTE)
        .unwrap_or_default()
}

/// A new handle with this route.
pub(crate) fn make(route: &str) -> Result<String, Problem> {
    let random = ring::rand::generate::<[u8; RANDOM]>(&ring::rand::SystemRandom::new()).map_err(|_| internal("system random"))?.expose();
    let mut bytes = vec![VERSION];
    bytes.extend_from_slice(&random);
    bytes.extend_from_slice(route.as_bytes());
    Ok(encode(&bytes))
}

/// The data of a commit's receipt.
pub(crate) fn committed(results: &[Value]) -> Vec<u8> {
    let data = json!({"results": results}).to_string().into_bytes();
    if data.len() > MAX_RESULTS { json!({"results": [], "results_omitted": true}).to_string().into_bytes() } else { data }
}

/// The data of a refusal's receipt, when the refusal is final: decided on the data, and not
/// one a repeat could change by waiting.
pub(crate) fn refused(p: &Problem) -> Option<Vec<u8>> {
    (matches!(p.status, 404 | 409 | 412 | 413 | 422) && !p.retryable).then(|| json!({"problem": p.json()}).to_string().into_bytes())
}

/// The problem a receipt holds, as it was first answered and marked `replayed`.
pub(crate) fn replayed_problem(body: &Value) -> Result<Problem, Problem> {
    // The words a refusal of a transaction uses: a problem's names are `&'static`.
    const KINDS: &[&str] = &[
        "not-found",
        "conflict",
        "precondition-failed",
        "condition-failed",
        "invalid-request",
        "txn-too-large",
        "already-exists",
        "parent-not-found",
        "counter-exhausted",
        "too-large",
        "vector-index-limit",
        "no-index",
    ];
    const MEMBERS: &[&str] = &[
        "index",
        "existing",
        "conflicts",
        "grant",
        "limit",
        "field",
        "target",
        "path",
        "op",
        "expected",
        "op_index",
        "reason",
        "phase",
        "condition",
        "condition_name",
        "declared",
        "alias_of",
        "scope",
        "cycle",
        "rule",
        "since",
        "where",
        "etag",
        "candidates",
        "member",
        super::write::REF_FIELD,
        super::write::QUOTE,
        super::write::REQUEST,
    ];
    let bad = || internal("receipt: a problem this server does not write");
    let kind = body["type"].as_str().and_then(|t| t.rsplit('/').next()).ok_or_else(bad)?;
    let kind = KINDS.iter().find(|k| **k == kind).ok_or_else(bad)?;
    let status = body["status"].as_u64().and_then(|s| u16::try_from(s).ok()).ok_or_else(bad)?;
    let mut p = Problem::new(status, kind, body["detail"].as_str().unwrap_or_default());
    for (name, value) in body.as_object().ok_or_else(bad)? {
        if let Some(n) = MEMBERS.iter().find(|m| **m == name) {
            p = p.with(n, value.clone());
        }
    }
    Ok(p.with("replayed", true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form() {
        // RFC 4648 section 10's vectors, without the padding.
        for (plain, text) in [("", ""), ("f", "Zg"), ("foo", "Zm9v"), ("foob", "Zm9vYg"), ("fooba", "Zm9vYmE"), ("foobar", "Zm9vYmFy")] {
            assert_eq!(encode(plain.as_bytes()), text);
            assert_eq!(decode(text).as_deref(), Some(plain.as_bytes()));
        }
        // RFC 4648 section 5: the two characters that differ from the basic alphabet.
        assert_eq!(encode(&[0xfb, 0xff]), "-_8");
        // Padding, the basic alphabet, unused bits that are not zero.
        for bad in ["Zg==", "+/8", "Zh", "Zm9 ", "A"] {
            assert_eq!(decode(bad), None, "{bad}");
        }
        // The spec's bounds: 17 bytes make 23 characters, 17 + 2048 make 2754.
        let shortest = make("").unwrap();
        assert_eq!((shortest.len(), route(&shortest).unwrap()), (23, String::new()));
        let long = format!("/a/{}", "k".repeat(MAX_ROUTE - 3));
        assert_eq!(make(&long).unwrap().len(), 2754);
        assert_eq!(route(&make(&long).unwrap()).unwrap(), long);
        assert!(route(&make(&format!("{long}k")).unwrap()).is_err());
        assert_ne!(make("/a/1").unwrap(), make("/a/1").unwrap());
        for bad in ["a/1", "/a", "/a/", "//1", "/a/1/B", "/a/1/B/2", "/a/\n"] {
            assert!(route(&make(bad).unwrap()).is_err(), "{bad:?}");
        }
        assert!(route(&shortest[..22]).is_err());
        let mut other = decode(&shortest).unwrap();
        other[0] = 2;
        assert!(route(&encode(&other)).is_err());
    }

    #[test]
    fn route_of_operations() {
        let of = |p: &[&str]| route_of(p.iter().copied());
        assert_eq!(of(&["/shop/c1/Account/7", "/shop/c2"]), "/shop/c1");
        assert_eq!(of(&["/shop", "/shop/+/Account", "/shop/$id", "/shop/c%202/Account/+"]), "/shop/c%202");
        assert_eq!(of(&["/shop"]), "");
    }

    #[test]
    fn only_final_refusals_are_recorded() {
        let p = Problem::new(409, "conflict", "exists").with("reason", "exists").with("op_index", 0);
        let back = replayed_problem(&serde_json::from_slice::<Value>(&refused(&p).unwrap()).unwrap()["problem"]).unwrap();
        assert_eq!((back.status, back.kind, back.detail.as_str()), (409, "conflict", "exists"));
        assert_eq!(back.json()["reason"], "exists");
        assert_eq!(back.json()["op_index"], 0);
        assert_eq!(back.json()["replayed"], true);
        let mut busy = Problem::new(409, "conflict", "lost a race");
        busy.retryable = true;
        for other in [busy, Problem::new(503, "unavailable", ""), Problem::new(403, "forbidden", ""), Problem::outcome_unknown(None, "")] {
            assert!(refused(&other).is_none(), "{}", other.status);
        }
    }
}
