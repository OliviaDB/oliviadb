// SPDX-License-Identifier: Apache-2.0
//! The DL/I server's protocol (docs/operations.md, "The DL/I server"): one JSON object per
//! line each way over TCP, a response for every request, in order. Binary areas (I/O
//! areas, SSAs, PCB masks) are hexadecimal text.

use oliviadb_core::json::Json;
use std::collections::BTreeMap;
use std::io::{BufRead, Read, Write};

/// The longest request line a server reads. The largest call the protocol is meant for is a
/// path call over DL/I's 15 levels of segments of 32 KiB each: an I/O area of 480 KiB, about
/// 1 MiB as hexadecimal text with its SSAs; the limit is four times that.
pub const MAX_REQUEST_LINE: usize = 4 * 1024 * 1024;

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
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

/// The next message; `Ok(None)` at the end of the stream (the peer closed it). For the
/// client, which reads what its own server answers; a server reads with [`recv_request`].
pub fn recv(r: &mut impl BufRead) -> std::io::Result<Option<Json>> {
    let mut line = String::new();
    if r.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    parse(&line)
}

/// [`recv`] for a server: a line of more than [`MAX_REQUEST_LINE`] bytes is an error, and no
/// more of it than that is held.
pub fn recv_request(r: &mut impl BufRead) -> std::io::Result<Option<Json>> {
    let mut line = Vec::new();
    if r.by_ref().take(MAX_REQUEST_LINE as u64 + 1).read_until(b'\n', &mut line)? == 0 {
        return Ok(None);
    }
    if line.len() > MAX_REQUEST_LINE {
        return Err(too_long());
    }
    let line = String::from_utf8(line).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
    parse(&line)
}

fn too_long() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::FileTooLarge, format!("a request line is longer than {MAX_REQUEST_LINE} bytes"))
}

fn parse(line: &str) -> std::io::Result<Option<Json>> {
    if !line.ends_with('\n') {
        // A message cut by the peer's death is no message.
        return Ok(None);
    }
    Json::parse_decimals(line.trim_end()).map(Some).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))
}
