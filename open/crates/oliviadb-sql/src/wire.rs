// SPDX-License-Identifier: Apache-2.0
//! The PostgreSQL frontend/backend protocol, version 3.0, as the PostgreSQL documentation
//! describes it ("Frontend/Backend Protocol": "Message Flow" and "Message Formats"), and
//! SCRAM-SHA-256 authentication (RFC 5802 and RFC 7677, as "SASL Authentication" in the
//! same chapter uses them; no channel binding).

use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};

pub const SSL_REQUEST: i32 = 80877103;
pub const GSSENC_REQUEST: i32 = 80877104;
pub const CANCEL_REQUEST: i32 = 80877102;
pub const PROTOCOL_3: i32 = 196608;

/// A byte stream (plain TCP or TLS).
pub trait Stream: Read + Write + Send {}
impl<T: Read + Write + Send> Stream for T {}

/// Messages to a client, buffered until flushed.
pub struct Out {
    pub buf: Vec<u8>,
}

impl Default for Out {
    fn default() -> Self {
        Self::new()
    }
}

impl Out {
    pub fn new() -> Out {
        Out { buf: Vec::with_capacity(8192) }
    }

    pub fn msg(&mut self, tag: u8, body: &[u8]) {
        self.buf.push(tag);
        self.buf.extend_from_slice(&((body.len() + 4) as i32).to_be_bytes());
        self.buf.extend_from_slice(body);
    }

    pub fn flush(&mut self, s: &mut dyn Stream) -> std::io::Result<()> {
        s.write_all(&self.buf)?;
        s.flush()?;
        self.buf.clear();
        Ok(())
    }

    pub fn auth(&mut self, code: i32, data: &[u8]) {
        let mut b = code.to_be_bytes().to_vec();
        b.extend_from_slice(data);
        self.msg(b'R', &b);
    }

    pub fn param_status(&mut self, k: &str, v: &str) {
        let mut b = cstr(k);
        b.extend(cstr(v));
        self.msg(b'S', &b);
    }

    pub fn ready(&mut self, status: u8) {
        self.msg(b'Z', &[status]);
    }

    pub fn complete(&mut self, tag: &str) {
        self.buf.push(b'C');
        self.buf.extend_from_slice(&((tag.len() + 5) as i32).to_be_bytes());
        self.buf.extend_from_slice(tag.as_bytes());
        self.buf.push(0);
    }

    /// ErrorResponse (or NoticeResponse with `notice`): severity, SQLSTATE, message.
    pub fn error(&mut self, code: &str, message: &str, fatal: bool) {
        // Internal, data and system errors (classes XX, 58, F0) name no file to the client.
        let message = if ["XX", "58", "F0"].iter().any(|c| code.starts_with(c)) { oliviadb_core::error::for_caller(message.into()) } else { message.into() };
        let message = message.as_str();
        let mut b = vec![];
        let sev = if fatal { "FATAL" } else { "ERROR" };
        for (k, v) in [(b'S', sev), (b'V', sev), (b'C', code), (b'M', message)] {
            b.push(k);
            b.extend(cstr(v));
        }
        b.push(0);
        self.msg(b'E', &b);
    }

    pub fn warning(&mut self, code: &str, message: &str) {
        let mut b = vec![];
        for (k, v) in [(b'S', "WARNING"), (b'V', "WARNING"), (b'C', code), (b'M', message)] {
            b.push(k);
            b.extend(cstr(v));
        }
        b.push(0);
        self.msg(b'N', &b);
    }

    pub fn notice(&mut self, message: &str) {
        let mut b = vec![];
        for (k, v) in [(b'S', "NOTICE"), (b'V', "NOTICE"), (b'C', "00000"), (b'M', message)] {
            b.push(k);
            b.extend(cstr(v));
        }
        b.push(0);
        self.msg(b'N', &b);
    }
}

pub fn cstr(s: &str) -> Vec<u8> {
    let mut b = s.as_bytes().to_vec();
    b.push(0);
    b
}

/// `n` bytes. The buffer grows with the bytes that arrive, so a length a client declares and
/// does not send costs no memory.
pub fn read_exact(s: &mut dyn Stream, n: usize) -> std::io::Result<Vec<u8>> {
    let mut b = Vec::with_capacity(n.min(64 << 10));
    s.take(n as u64).read_to_end(&mut b)?;
    if b.len() != n {
        return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, format!("{} of {n} bytes", b.len())));
    }
    Ok(b)
}

/// Messages larger than this are refused (a protocol violation).
pub const MAX_MESSAGE: usize = 64 << 20;

/// Messages before authentication completes (the SASL responses) larger than this are
/// refused: the same bound as the startup message.
pub const PRE_AUTH_MESSAGE: usize = 10_000;

/// One message after startup: its type byte and body.
pub fn read_msg(s: &mut dyn Stream) -> std::io::Result<(u8, Vec<u8>)> {
    read_msg_max(s, MAX_MESSAGE)
}

/// One message after startup read into `buf` (reusing its capacity): returns the message type byte.
pub fn read_msg_into(s: &mut dyn Stream, buf: &mut Vec<u8>) -> std::io::Result<u8> {
    let mut h = [0u8; 5];
    s.read_exact(&mut h)?;
    let len = i32::from_be_bytes([h[1], h[2], h[3], h[4]]);
    if len < 4 || len as usize > MAX_MESSAGE {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("message length {len} (at most {MAX_MESSAGE} here)")));
    }
    let n = len as usize - 4;
    buf.clear();
    if n <= 64 << 10 {
        buf.resize(n, 0);
        s.read_exact(buf)?;
    } else {
        s.take(n as u64).read_to_end(buf)?;
        if buf.len() != n {
            return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, format!("{} of {n} bytes", buf.len())));
        }
    }
    Ok(h[0])
}

/// One message of at most `max` bytes (its length field included).
pub fn read_msg_max(s: &mut dyn Stream, max: usize) -> std::io::Result<(u8, Vec<u8>)> {
    let h = read_exact(s, 5)?;
    let len = i32::from_be_bytes([h[1], h[2], h[3], h[4]]);
    if len < 4 || len as usize > max {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("message length {len} (at most {max} here)")));
    }
    Ok((h[0], read_exact(s, len as usize - 4)?))
}

/// The first message of a connection: its code and body.
pub fn read_startup(s: &mut dyn Stream) -> std::io::Result<(i32, Vec<u8>)> {
    let h = read_exact(s, 4)?;
    let len = i32::from_be_bytes([h[0], h[1], h[2], h[3]]);
    if !(8..=10_000).contains(&len) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("startup length {len}")));
    }
    let b = read_exact(s, len as usize - 4)?;
    Ok((i32::from_be_bytes([b[0], b[1], b[2], b[3]]), b[4..].to_vec()))
}

/// A reader of message bodies.
pub struct Body<'a> {
    pub b: &'a [u8],
    pub i: usize,
}

impl<'a> Body<'a> {
    pub fn new(b: &'a [u8]) -> Body<'a> {
        Body { b, i: 0 }
    }

    pub fn cstr(&mut self) -> Result<String, String> {
        let end = self.b[self.i..].iter().position(|&c| c == 0).ok_or("08P01:missing string terminator")?;
        let s = String::from_utf8(self.b[self.i..self.i + end].to_vec()).map_err(|_| "22021:invalid UTF-8 in message")?;
        self.i += end + 1;
        Ok(s)
    }

    pub fn i16(&mut self) -> Result<i16, String> {
        let v = self.b.get(self.i..self.i + 2).ok_or("08P01:message too short")?;
        self.i += 2;
        Ok(i16::from_be_bytes([v[0], v[1]]))
    }

    /// A count of the frontend's messages: 16 bits, read without a sign, as a statement may
    /// have up to 65,535 parameters (PostgreSQL 16 documentation, "Message Formats").
    pub fn count(&mut self) -> Result<usize, String> {
        Ok(usize::from(self.i16()? as u16))
    }

    pub fn i32(&mut self) -> Result<i32, String> {
        let v = self.b.get(self.i..self.i + 4).ok_or("08P01:message too short")?;
        self.i += 4;
        Ok(i32::from_be_bytes([v[0], v[1], v[2], v[3]]))
    }

    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.i.checked_add(n).ok_or("08P01:message too short")?;
        let v = self.b.get(self.i..end).ok_or("08P01:message too short")?;
        self.i = end;
        Ok(v)
    }

    pub fn rest(&mut self) -> &'a [u8] {
        let v = &self.b[self.i..];
        self.i = self.b.len();
        v
    }
}

/// The startup parameters (user, database, options, ...).
pub fn startup_params(b: &[u8]) -> Vec<(String, String)> {
    let mut out = vec![];
    let parts: Vec<&[u8]> = b.split(|&c| c == 0).collect();
    let mut i = 0;
    while i + 1 < parts.len() && !parts[i].is_empty() {
        out.push((String::from_utf8_lossy(parts[i]).into_owned(), String::from_utf8_lossy(parts[i + 1]).into_owned()));
        i += 2;
    }
    out
}

// --- SCRAM-SHA-256 -------------------------------------------------------------------

type HmacSha256 = Hmac<Sha256>;

fn hmac(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut m = HmacSha256::new_from_slice(key).expect("any key length");
    m.update(data);
    m.finalize().into_bytes().into()
}

fn sha256(b: &[u8]) -> [u8; 32] {
    Sha256::digest(b).into()
}

/// PBKDF2 with HMAC-SHA-256, one block (RFC 8018 section 5.2; RFC 5802 `Hi`).
pub fn hi(password: &[u8], salt: &[u8], iter: u32) -> [u8; 32] {
    let mut s = salt.to_vec();
    s.extend_from_slice(&1u32.to_be_bytes());
    let mut u = hmac(password, &s);
    let mut out = u;
    for _ in 1..iter {
        u = hmac(password, &u);
        for (o, x) in out.iter_mut().zip(u.iter()) {
            *o ^= x;
        }
    }
    out
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn b64(b: &[u8]) -> String {
    let mut o = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            if k <= c.len() {
                o.push(B64[(n >> (18 - 6 * k) & 63) as usize] as char);
            } else {
                o.push('=');
            }
        }
    }
    o
}

pub fn unb64(s: &str) -> Option<Vec<u8>> {
    let mut out = vec![];
    let mut acc = 0u32;
    let mut bits = 0;
    for c in s.bytes() {
        if c == b'=' {
            break;
        }
        let v = B64.iter().position(|&x| x == c)? as u32;
        acc = acc << 6 | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

/// A stored SCRAM-SHA-256 secret, in PostgreSQL's `pg_authid` form
/// `SCRAM-SHA-256$<iterations>:<salt>$<StoredKey>:<ServerKey>`.
#[derive(Debug, Clone, PartialEq)]
pub struct Verifier {
    pub iter: u32,
    pub salt: Vec<u8>,
    pub stored_key: [u8; 32],
    pub server_key: [u8; 32],
}

impl Verifier {
    pub fn from_password(password: &str, salt: &[u8], iter: u32) -> Verifier {
        let salted = hi(password.as_bytes(), salt, iter);
        let client_key = hmac(&salted, b"Client Key");
        Verifier { iter, salt: salt.to_vec(), stored_key: sha256(&client_key), server_key: hmac(&salted, b"Server Key") }
    }

    pub fn parse(s: &str) -> Option<Verifier> {
        let r = s.strip_prefix("SCRAM-SHA-256$")?;
        let (a, b) = r.split_once('$')?;
        let (iter, salt) = a.split_once(':')?;
        let (sk, svk) = b.split_once(':')?;
        Some(Verifier { iter: iter.parse().ok()?, salt: unb64(salt)?, stored_key: unb64(sk)?.try_into().ok()?, server_key: unb64(svk)?.try_into().ok()? })
    }

    pub fn text(&self) -> String {
        format!("SCRAM-SHA-256${}:{}${}:{}", self.iter, b64(&self.salt), b64(&self.stored_key), b64(&self.server_key))
    }
}

/// A server's side of one SCRAM exchange.
pub struct Scram {
    pub v: Verifier,
    client_first_bare: String,
    server_first: String,
    nonce: String,
    gs2: String,
}

impl Scram {
    /// The client's first message; returns the server's first message.
    pub fn start(v: Verifier, client_first: &str, server_nonce: &str) -> Result<Scram, String> {
        // gs2-header: "n,," or "y,," (no channel binding); "p=" asks for binding, which
        // this server does not offer.
        let (gs2, bare) = if let Some(r) = client_first.strip_prefix("n,,") {
            ("n,,", r)
        } else if let Some(r) = client_first.strip_prefix("y,,") {
            ("y,,", r)
        } else {
            return Err("28000:SCRAM channel binding is not supported".into());
        };
        let cnonce = bare.split(',').find_map(|p| p.strip_prefix("r=")).ok_or("08P01:SCRAM: no client nonce")?;
        let nonce = format!("{cnonce}{server_nonce}");
        let server_first = format!("r={nonce},s={},i={}", b64(&v.salt), v.iter);
        Ok(Scram { v, client_first_bare: bare.to_string(), server_first, nonce, gs2: gs2.to_string() })
    }

    pub fn server_first(&self) -> &str {
        &self.server_first
    }

    /// The client's final message; returns the server's final message when the proof
    /// holds.
    pub fn finish(&self, client_final: &str) -> Result<String, String> {
        let bad = || "28P01:password authentication failed".to_string();
        let (without, proof) = client_final.rsplit_once(",p=").ok_or("08P01:SCRAM: no proof")?;
        let mut channel = None;
        let mut nonce = None;
        for p in without.split(',') {
            if let Some(c) = p.strip_prefix("c=") {
                channel = Some(c);
            } else if let Some(r) = p.strip_prefix("r=") {
                nonce = Some(r);
            }
        }
        if channel != Some(&b64(self.gs2.as_bytes())) || nonce != Some(&self.nonce) {
            return Err(bad());
        }
        let auth = format!("{},{},{without}", self.client_first_bare, self.server_first);
        let sig = hmac(&self.v.stored_key, auth.as_bytes());
        let proof = unb64(proof).filter(|p| p.len() == 32).ok_or_else(bad)?;
        let client_key: Vec<u8> = proof.iter().zip(sig.iter()).map(|(a, b)| a ^ b).collect();
        // Constant-time comparison of the stored key.
        let got = sha256(&client_key);
        if got.iter().zip(self.v.stored_key.iter()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) != 0 {
            return Err(bad());
        }
        Ok(format!("v={}", b64(&hmac(&self.v.server_key, auth.as_bytes()))))
    }
}
