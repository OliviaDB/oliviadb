// SPDX-License-Identifier: Apache-2.0
//! A small S3-compatible object store client, for shipping the continuous PITR archive
//! (issue 293). Requests are signed with AWS Signature Version 4 (header form, payload hash
//! sent as `x-amz-content-sha256`); the API used is PutObject (with `If-None-Match: *`, so a
//! store that supports conditional writes refuses to replace an object), HeadObject, GetObject
//! and ListObjectsV2. One connection per request; objects are held in memory (one PutObject
//! is at most 5 GiB, a limit this client does not lift).
//!
//! Sources: Amazon S3 API Reference (PutObject, HeadObject, GetObject, ListObjectsV2) and the
//! AWS General Reference, "Signature Version 4 signing process". The signer is checked against
//! signatures made by botocore (see the tests).

// rustls 0.23 deprecates the ring provider constructor; the ring provider is chosen on purpose.
#![allow(deprecated)]

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::sync::Arc;
use std::time::Duration;

type Result<T> = std::result::Result<T, String>;

/// An object store the archive can be shipped to. Objects are write-once: `put_new` fails
/// when the key exists (its callers compare first, with `head`).
pub trait Sink {
    /// Length and SHA-256 (hex) of an object, `None` when it does not exist.
    fn head(&self, key: &str) -> Result<Option<(u64, String)>>;
    fn put_new(&self, key: &str, body: &[u8], sha256: &str) -> Result<()>;
    fn get(&self, key: &str) -> Result<Vec<u8>>;
    /// [`Sink::get`] of an object that holds at most `max` bytes.
    fn get_limited(&self, key: &str, max: u64) -> Result<Vec<u8>> {
        let body = self.get(key)?;
        if body.len() as u64 > max {
            return Err(format!("{key}: longer than the {max} bytes expected"));
        }
        Ok(body)
    }
    /// Every key that starts with `prefix`.
    fn list(&self, prefix: &str) -> Result<Vec<String>>;
}

#[derive(Clone, Debug)]
pub struct S3Config {
    /// `https://host[:port]` of the store; empty: Amazon S3 of `region` (virtual-hosted names).
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    /// Key prefix without a trailing slash (may be empty).
    pub prefix: String,
    pub access_key: String,
    pub secret_key: String,
    pub session_token: Option<String>,
    /// A PEM file of the authority to trust instead of the system's roots.
    pub ca: Option<std::path::PathBuf>,
}

impl S3Config {
    /// `s3://bucket/prefix`, the endpoint (`--s3-endpoint`, may be empty), the region (empty:
    /// `AWS_REGION`, `AWS_DEFAULT_REGION`, else us-east-1) and the credentials from
    /// `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` and `AWS_SESSION_TOKEN`.
    pub fn from_url(url: &str, endpoint: &str, region: &str) -> Result<S3Config> {
        let rest = url.strip_prefix("s3://").ok_or("--s3 takes s3://BUCKET[/PREFIX]")?;
        let (bucket, prefix) = rest.split_once('/').unwrap_or((rest, ""));
        if bucket.is_empty() {
            return Err("--s3 takes s3://BUCKET[/PREFIX]".into());
        }
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let region =
            if region.is_empty() { env("AWS_REGION").or_else(|| env("AWS_DEFAULT_REGION")).unwrap_or_else(|| "us-east-1".into()) } else { region.into() };
        Ok(S3Config {
            endpoint: endpoint.trim_end_matches('/').into(),
            region,
            bucket: bucket.into(),
            prefix: prefix.trim_matches('/').into(),
            access_key: env("AWS_ACCESS_KEY_ID").ok_or("AWS_ACCESS_KEY_ID is not set")?,
            secret_key: env("AWS_SECRET_ACCESS_KEY").ok_or("AWS_SECRET_ACCESS_KEY is not set")?,
            session_token: env("AWS_SESSION_TOKEN"),
            ca: env("OLIVIADB_S3_CA").map(Into::into),
        })
    }
}

/// Whether `endpoint` is plain HTTP to another host: what is sent and read, the backup and the
/// log among it, crosses the network in clear text.
pub fn plain_http_elsewhere(endpoint: &str) -> bool {
    let Some(rest) = endpoint.trim_end_matches('/').strip_prefix("http://") else { return false };
    let host = match rest.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => rest.split([':', '/']).next().unwrap_or(""),
    };
    !(host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|a| a.is_loopback()))
}

/// The longest answer read where no length is known beforehand (manifests, lists, errors).
const MAX_REPLY: u64 = 16 << 20;
/// The most pages of one list (1,000 keys each).
const MAX_PAGES: usize = 100_000;

pub struct S3 {
    cfg: S3Config,
    host: String,
    port: u16,
    /// What goes in the Host header.
    host_header: String,
    /// The path before the key: `/bucket` (path style) or empty (virtual-hosted).
    base: String,
    tls_cfg: Option<Arc<rustls::ClientConfig>>,
}

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut m = <Hmac<Sha256> as hmac::digest::KeyInit>::new_from_slice(key).expect("hmac takes any key length");
    m.update(data);
    m.finalize().into_bytes().to_vec()
}

/// Percent-encoding of SigV4: everything but unreserved characters, and `/` kept in a path.
fn encode(s: &str, keep_slash: bool) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') || (keep_slash && b == b'/') {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

/// `YYYYMMDDTHHMMSSZ` of Unix seconds.
fn amz_date(secs: u64) -> String {
    let (days, rem) = (secs / 86400, secs % 86400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days as i64 + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// The `Authorization` header value for a request. `headers` are the lower-case names and
/// values to sign (including host, x-amz-content-sha256 and x-amz-date).
#[allow(clippy::too_many_arguments)]
pub fn authorization(
    access: &str,
    secret: &str,
    region: &str,
    method: &str,
    path: &str,
    query: &[(String, String)],
    headers: &[(String, String)],
    payload_sha: &str,
    date: &str,
) -> String {
    let mut hs: Vec<(String, String)> = headers.iter().map(|(k, v)| (k.to_ascii_lowercase(), v.trim().to_string())).collect();
    hs.sort();
    let mut q: Vec<(String, String)> = query.iter().map(|(k, v)| (encode(k, false), encode(v, false))).collect();
    q.sort();
    let canon_q = q.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&");
    let canon_h: String = hs.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
    let signed = hs.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(";");
    let canon = format!("{method}\n{}\n{canon_q}\n{canon_h}\n{signed}\n{payload_sha}", encode(path, true));
    let day = &date[..8];
    let scope = format!("{day}/{region}/s3/aws4_request");
    let to_sign = format!("AWS4-HMAC-SHA256\n{date}\n{scope}\n{}", hex(&Sha256::digest(canon.as_bytes())));
    let k = hmac(format!("AWS4{secret}").as_bytes(), day.as_bytes());
    let k = hmac(&k, region.as_bytes());
    let k = hmac(&k, b"s3");
    let k = hmac(&k, b"aws4_request");
    format!("AWS4-HMAC-SHA256 Credential={access}/{scope}, SignedHeaders={signed}, Signature={}", hex(&hmac(&k, to_sign.as_bytes())))
}

impl S3 {
    pub fn new(cfg: S3Config) -> Result<S3> {
        let (tls, host, port, host_header, base) = if cfg.endpoint.is_empty() {
            let h = format!("{}.s3.{}.amazonaws.com", cfg.bucket, cfg.region);
            (true, h.clone(), 443, h, String::new())
        } else {
            let (tls, rest) = match (cfg.endpoint.strip_prefix("https://"), cfg.endpoint.strip_prefix("http://")) {
                (Some(r), _) => (true, r),
                (_, Some(r)) => (false, r),
                _ => return Err(format!("{}: the endpoint is http:// or https://", cfg.endpoint)),
            };
            let (h, p) = match rest.rsplit_once(':') {
                Some((h, p)) => (h.to_string(), p.parse::<u16>().map_err(|_| format!("{rest}: bad port"))?),
                None => (rest.to_string(), if tls { 443 } else { 80 }),
            };
            (tls, h, p, rest.to_string(), format!("/{}", cfg.bucket))
        };
        let tls_cfg = if tls {
            let mut roots = rustls::RootCertStore::empty();
            match &cfg.ca {
                Some(p) => {
                    use rustls_pki_types::pem::PemObject;
                    let pem = std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
                    for c in rustls_pki_types::CertificateDer::pem_slice_iter(&pem) {
                        roots.add(c.map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
                    }
                }
                None => {
                    for c in rustls_native_certs::load_native_certs().certs {
                        let _ = roots.add(c);
                    }
                }
            }
            let c = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .map_err(|e| e.to_string())?
                .with_root_certificates(roots)
                .with_no_client_auth();
            Some(Arc::new(c))
        } else {
            None
        };
        Ok(S3 { cfg, host, port, host_header, base, tls_cfg })
    }

    fn key_path(&self, key: &str) -> String {
        let full = if self.cfg.prefix.is_empty() { key.to_string() } else { format!("{}/{key}", self.cfg.prefix) };
        format!("{}/{full}", self.base)
    }

    fn request(&self, method: &str, path: &str, query: &[(String, String)], extra: &[(String, String)], body: &[u8]) -> Result<Reply> {
        self.request_max(method, path, query, extra, body, MAX_REPLY)
    }

    fn request_max(&self, method: &str, path: &str, query: &[(String, String)], extra: &[(String, String)], body: &[u8], max: u64) -> Result<Reply> {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|e| e.to_string())?.as_secs();
        let date = amz_date(secs);
        let payload = hex(&Sha256::digest(body));
        let mut headers = vec![
            ("host".to_string(), self.host_header.clone()),
            ("x-amz-content-sha256".to_string(), payload.clone()),
            ("x-amz-date".to_string(), date.clone()),
        ];
        if let Some(t) = &self.cfg.session_token {
            headers.push(("x-amz-security-token".into(), t.clone()));
        }
        headers.extend(extra.iter().cloned());
        let auth = authorization(
            &self.cfg.access_key,
            &self.cfg.secret_key,
            &self.cfg.region,
            method,
            if path.is_empty() { "/" } else { path },
            query,
            &headers,
            &payload,
            &date,
        );
        let mut target = encode(if path.is_empty() { "/" } else { path }, true);
        if !query.is_empty() {
            target += &format!("?{}", query.iter().map(|(k, v)| format!("{}={}", encode(k, false), encode(v, false))).collect::<Vec<_>>().join("&"));
        }
        let mut req = format!("{method} {target} HTTP/1.1\r\n");
        for (k, v) in &headers {
            req += &format!("{k}: {v}\r\n");
        }
        req += &format!("Authorization: {auth}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
        let mut raw = req.into_bytes();
        raw.extend_from_slice(body);
        let out = self.exchange(&raw, max)?;
        parse_reply(&out, method == "HEAD")
    }

    fn exchange(&self, req: &[u8], max: u64) -> Result<Vec<u8>> {
        // Room for the head and a chunked body's framing.
        let cap = max.saturating_add(max / 8).saturating_add(64 << 10);
        let tcp = oliviadb_core::net::connect_any(&self.host, self.port, Duration::from_secs(10)).map_err(|e| e.to_string())?;
        tcp.set_read_timeout(Some(Duration::from_secs(120))).ok();
        tcp.set_write_timeout(Some(Duration::from_secs(120))).ok();
        let mut out = vec![];
        if let Some(cfg) = &self.tls_cfg {
            let name = rustls::pki_types::ServerName::try_from(self.host.clone()).map_err(|e| e.to_string())?;
            let conn = rustls::ClientConnection::new(cfg.clone(), name).map_err(|e| e.to_string())?;
            let mut s = rustls::StreamOwned::new(conn, tcp);
            s.write_all(req).map_err(|e| e.to_string())?;
            // The store closes after the answer; a close without close_notify ends it too.
            let _ = (&mut s).take(cap + 1).read_to_end(&mut out);
        } else {
            let mut s = tcp;
            s.write_all(req).map_err(|e| e.to_string())?;
            let _ = (&mut s).take(cap + 1).read_to_end(&mut out);
        }
        if out.len() as u64 > cap {
            return Err(format!("the object store's answer is longer than the {max} bytes expected"));
        }
        Ok(out)
    }
}

fn parse_reply(raw: &[u8], head_only: bool) -> Result<Reply> {
    let at = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or("no answer from the object store")?;
    let head = String::from_utf8_lossy(&raw[..at]).to_string();
    let mut lines = head.lines();
    let status: u16 = lines.next().and_then(|l| l.split_whitespace().nth(1)).and_then(|s| s.parse().ok()).ok_or("no status line from the object store")?;
    let headers: Vec<(String, String)> = lines.filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))).collect();
    let mut body = raw[at + 4..].to_vec();
    let find = |n: &str| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| v.to_ascii_lowercase());
    if !head_only {
        if find("transfer-encoding").is_some_and(|v| v.contains("chunked")) {
            body = dechunk(&body).ok_or("a broken chunked answer from the object store")?;
        } else if let Some(n) = find("content-length").and_then(|v| v.parse::<usize>().ok()) {
            if body.len() < n {
                return Err("the object store's answer was cut short".into());
            }
            body.truncate(n);
        }
    }
    Ok(Reply { status, headers, body })
}

fn dechunk(b: &[u8]) -> Option<Vec<u8>> {
    let (mut out, mut i) = (vec![], 0);
    loop {
        let eol = b[i..].windows(2).position(|w| w == b"\r\n")? + i;
        let n = usize::from_str_radix(std::str::from_utf8(&b[i..eol]).ok()?.split(';').next()?.trim(), 16).ok()?;
        if n == 0 {
            return Some(out);
        }
        let start = eol + 2;
        let end = start.checked_add(n)?;
        out.extend_from_slice(b.get(start..end)?);
        // The data is followed by CR LF and the next chunk's size.
        if b.get(end..end + 2)? != b"\r\n" {
            return None;
        }
        i = end + 2;
    }
}

fn xml_all<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    let mut v = vec![];
    let mut rest = xml;
    while let Some(a) = rest.find(&open) {
        let after = &rest[a + open.len()..];
        let Some(b) = after.find(&close) else { break };
        v.push(&after[..b]);
        rest = &after[b + close.len()..];
    }
    v
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

fn failure(what: &str, r: &Reply) -> String {
    let body = String::from_utf8_lossy(&r.body);
    let code = xml_all(&body, "Code").first().copied().unwrap_or("");
    let msg = xml_all(&body, "Message").first().copied().unwrap_or("");
    format!("{what}: the object store answered {} {code} {msg}", r.status)
}

impl Sink for S3 {
    fn head(&self, key: &str) -> Result<Option<(u64, String)>> {
        let r = self.request("HEAD", &self.key_path(key), &[], &[], b"")?;
        match r.status {
            404 => Ok(None),
            200 => {
                let len = r.header("content-length").and_then(|v| v.parse().ok()).ok_or_else(|| format!("{key}: no length"))?;
                Ok(Some((len, r.header("x-amz-meta-sha256").unwrap_or("").to_string())))
            }
            _ => Err(failure(&format!("HEAD {key}"), &r)),
        }
    }

    fn put_new(&self, key: &str, body: &[u8], sha256: &str) -> Result<()> {
        let extra = vec![("if-none-match".to_string(), "*".to_string()), ("x-amz-meta-sha256".to_string(), sha256.to_string())];
        let r = self.request("PUT", &self.key_path(key), &[], &extra, body)?;
        match r.status {
            200 | 201 | 204 => Ok(()),
            409 | 412 => Err(format!("{key}: exists in the object store (archive files are write-once)")),
            _ => Err(failure(&format!("PUT {key}"), &r)),
        }
    }

    fn get(&self, key: &str) -> Result<Vec<u8>> {
        self.get_limited(key, MAX_REPLY)
    }

    fn get_limited(&self, key: &str, max: u64) -> Result<Vec<u8>> {
        let r = self.request_max("GET", &self.key_path(key), &[], &[], b"", max)?;
        if r.status == 200 { Ok(r.body) } else { Err(failure(&format!("GET {key}"), &r)) }
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>> {
        let full = if self.cfg.prefix.is_empty() { prefix.to_string() } else { format!("{}/{prefix}", self.cfg.prefix) };
        let strip = if self.cfg.prefix.is_empty() { String::new() } else { format!("{}/", self.cfg.prefix) };
        let mut keys = vec![];
        let mut token: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        loop {
            let mut q = vec![("list-type".to_string(), "2".to_string()), ("prefix".to_string(), full.clone())];
            if let Some(t) = &token {
                q.push(("continuation-token".into(), t.clone()));
            }
            let path = if self.base.is_empty() { "/".to_string() } else { format!("{}/", self.base) };
            let r = self.request("GET", &path, &q, &[], b"")?;
            if r.status != 200 {
                return Err(failure("LIST", &r));
            }
            let xml = String::from_utf8_lossy(&r.body).to_string();
            keys.extend(xml_all(&xml, "Key").into_iter().map(unescape).map(|k| k.strip_prefix(&strip).unwrap_or(&k).to_string()));
            if xml_all(&xml, "IsTruncated").first() == Some(&"true") {
                token = xml_all(&xml, "NextContinuationToken").first().map(|t| unescape(t));
                let Some(next) = &token else { return Err("LIST: truncated without a continuation token".into()) };
                if !seen.insert(next.clone()) || seen.len() > MAX_PAGES {
                    return Err("LIST: the object store's list does not end".into());
                }
            } else {
                return Ok(keys);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// A store that answers request number n with `reply(n)`.
    fn store(reply: impl Fn(usize) -> Vec<u8> + Send + 'static) -> S3 {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for (n, c) in l.incoming().enumerate() {
                let mut c = c.unwrap();
                let _ = c.read(&mut [0; 4096]);
                let _ = c.write_all(&reply(n));
            }
        });
        let cfg = S3Config {
            endpoint,
            region: "r".into(),
            bucket: "b".into(),
            prefix: String::new(),
            access_key: "a".into(),
            secret_key: "s".into(),
            session_token: None,
            ca: None,
        };
        S3::new(cfg).unwrap()
    }

    /// Every faulty answer is finite, so that a client without the checks ends too and the
    /// test fails instead of hanging.
    #[test]
    fn a_faulty_store_ends_in_an_error() {
        let chunked = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
        for body in ["3\r\nabcXX0\r\n\r\n", "ffffffffffffffff\r\nabc"] {
            let e = store(move |_| format!("{chunked}{body}").into_bytes()).get("k").unwrap_err();
            assert!(e.contains("chunked"), "{body}: {e}");
        }
        let long = store(|_| [&b"HTTP/1.1 200 OK\r\n\r\n"[..], &[b'x'; 1 << 20]].concat());
        let e = long.get_limited("k", 1000).unwrap_err();
        assert!(e.contains("object store's answer is longer than"), "{e}");
        // The same token twenty times, then a last page.
        let list = store(|n| {
            let xml =
                if n < 20 { "<IsTruncated>true</IsTruncated><NextContinuationToken>t</NextContinuationToken>" } else { "<IsTruncated>false</IsTruncated>" };
            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{xml}", xml.len()).into_bytes()
        });
        let e = list.list("").unwrap_err();
        assert!(e.contains("does not end"), "{e}");
    }
}
