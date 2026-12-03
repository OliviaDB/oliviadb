// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The DL/I server's protocol (docs/operations.md, "The DL/I server"): one JSON object per
//! line each way over TCP, a response for every request, in order. Binary areas (I/O
//! areas, SSAs, PCB masks) are hexadecimal text.

use oliviadb_core::json::Json;
use std::collections::BTreeMap;
use std::io::{BufRead, Write};

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

/// An object from (key, value) pairs.
pub fn obj<const N: usize>(kv: [(&str, Json); N]) -> Json {
    Json::Obj(kv.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<BTreeMap<_, _>>())
}

pub fn s(v: impl Into<String>) -> Json {
    Json::Str(v.into())
}

pub fn send(w: &mut impl Write, j: &Json) -> std::io::Result<()> {
    let mut t = j.canonical();
    t.push('\n');
    w.write_all(t.as_bytes())?;
    w.flush()
}

/// The next message; `Ok(None)` at the end of the stream (the peer closed it).
pub fn recv(r: &mut impl BufRead) -> std::io::Result<Option<Json>> {
    let mut line = String::new();
    if r.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    if !line.ends_with('\n') {
        // A message cut by the peer's death is no message.
        return Ok(None);
    }
    Json::parse_decimals(line.trim_end()).map(Some).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))
}
