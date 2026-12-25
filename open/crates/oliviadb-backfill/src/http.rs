// SPDX-License-Identifier: Apache-2.0
//! The network API over HTTP/1.1 with one connection per request (http:// or https://, the
//! server's certificate checked against the system's roots or the CA file given).

// rustls 0.23.48 deprecates the ring provider constructor (no post-quantum key exchange); the
// ring provider is chosen on purpose, so the warning is allowed in this file.
#![allow(deprecated)]

use crate::{Api, ApiError};
use serde_json::Value;
use std::io::{Read, Write};
use std::sync::Arc;
use std::time::Duration;

/// The longest answer read from a server.
const MAX_ANSWER: u64 = 256 << 20;

#[derive(Clone)]
pub struct HttpApi {
    tls: bool,
    host: String,
    port: u16,
    key: String,
    cfg: Option<Arc<rustls::ClientConfig>>,
}

impl HttpApi {
    /// `url`: `https://host:8443`; `key`: an API key, sent as `Authorization: Token`; `ca`: a PEM file
    /// of the certificate (authority) to trust instead of the system's.
    pub fn new(url: &str, key: &str, ca: Option<&std::path::Path>) -> Result<HttpApi, String> {
        let (tls, rest) = match (url.strip_prefix("https://"), url.strip_prefix("http://")) {
            (Some(r), _) => (true, r),
            (_, Some(r)) => (false, r),
            _ => return Err(format!("{url}: expected http:// or https://")),
        };
        let rest = rest.trim_end_matches('/');
        let (host, port) = match rest.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), p.parse::<u16>().map_err(|_| format!("{url}: bad port"))?),
            None => (rest.to_string(), if tls { 443 } else { 80 }),
        };
        let cfg = if tls {
            let mut roots = rustls::RootCertStore::empty();
            match ca {
                Some(p) => {
                    let pem = std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
                    for c in rustls_pemfile_certs(&pem)? {
                        roots.add(c).map_err(|e| format!("{}: {e}", p.display()))?;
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
        Ok(HttpApi { tls, host, port, key: key.to_string(), cfg })
    }

    fn exchange(&self, req: &[u8]) -> Result<Vec<u8>, String> {
        // Every address the name resolves to is tried: `localhost` is ::1 first on many hosts and
        // the server may listen on 127.0.0.1 only.
        let tcp = oliviadb_core::net::connect_any(&self.host, self.port, Duration::from_secs(10)).map_err(|e| e.to_string())?;
        tcp.set_read_timeout(Some(Duration::from_secs(60))).ok();
        tcp.set_write_timeout(Some(Duration::from_secs(60))).ok();
        let mut out = vec![];
        if self.tls {
            let name = rustls::pki_types::ServerName::try_from(self.host.clone()).map_err(|e| e.to_string())?;
            let conn = rustls::ClientConnection::new(self.cfg.clone().expect("tls config"), name).map_err(|e| e.to_string())?;
            let mut s = rustls::StreamOwned::new(conn, tcp);
            s.write_all(req).map_err(|e| e.to_string())?;
            // The server closes after the answer; a close without close_notify is the end too.
            let _ = (&mut s).take(MAX_ANSWER + 1).read_to_end(&mut out);
        } else {
            let mut s = tcp;
            s.write_all(req).map_err(|e| e.to_string())?;
            let _ = (&mut s).take(MAX_ANSWER + 1).read_to_end(&mut out);
        }
        if out.len() as u64 > MAX_ANSWER {
            return Err(format!("an answer of more than {} MiB", MAX_ANSWER >> 20));
        }
        Ok(out)
    }
}

/// The certificates of a PEM text.
fn rustls_pemfile_certs(pem: &[u8]) -> Result<Vec<rustls_pki_types::CertificateDer<'static>>, String> {
    use rustls_pki_types::pem::PemObject;
    rustls_pki_types::CertificateDer::pem_slice_iter(pem).collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

impl Api for HttpApi {
    fn fork(&self) -> Option<Box<dyn Api + Send>> {
        Some(Box::new(self.clone()))
    }

    fn call(&mut self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, ApiError> {
        let b = body.map(|b| b.to_string()).unwrap_or_default();
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nAuthorization: Token {}\r\nAccept: application/json\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{b}",
            self.host,
            self.key,
            b.len()
        );
        // A connection that fails is answered 503 so that the runner's back-off applies.
        let raw = self.exchange(req.as_bytes()).map_err(|e| ApiError::new(503, format!("{}: {e}", self.host)))?;
        let at = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| ApiError::new(503, "no answer"))?;
        let head = String::from_utf8_lossy(&raw[..at]).to_string();
        let status: u16 = head.split_whitespace().nth(1).and_then(|s| s.parse().ok()).ok_or_else(|| ApiError::new(503, "no status line"))?;
        let retry_after = parse_retry_after(&head);
        let mut body = raw[at + 4..].to_vec();
        if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
            body = dechunk(&body).ok_or_else(|| ApiError::new(503, "a broken chunked answer"))?;
        } else if content_length(&head).is_some_and(|n| n != body.len() as u64) {
            return Err(ApiError::new(503, "the answer was cut short"));
        }
        let v: Value =
            if body.is_empty() { Value::Null } else { serde_json::from_slice(&body).map_err(|e| ApiError::new(status.max(502), format!("not JSON: {e}")))? };
        if (200..300).contains(&status) { Ok(v) } else { Err(ApiError { status, body: v, retry_after }) }
    }
}

fn content_length(head: &str) -> Option<u64> {
    head.lines().skip(1).filter_map(|l| l.split_once(':')).find(|(n, _)| n.trim().eq_ignore_ascii_case("content-length"))?.1.trim().parse().ok()
}

fn parse_retry_after(head: &str) -> Option<Duration> {
    for line in head.lines().skip(1) {
        let Some((name, value)) = line.split_once(':') else { continue };
        if name.trim().eq_ignore_ascii_case("retry-after")
            && let Ok(secs) = value.trim().parse::<u64>()
        {
            return Some(Duration::from_secs(secs.min(60)));
        }
    }
    None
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Api;
    use std::io::{Read, Write};

    /// One answer to one request.
    fn answer(reply: &'static [u8]) -> Result<Value, ApiError> {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let _ = c.read(&mut [0; 4096]);
            let _ = c.write_all(reply);
        });
        HttpApi::new(&url, "k", None).unwrap().call("GET", "/v1/x", None)
    }

    #[test]
    fn a_broken_or_short_answer_is_an_error() {
        for reply in [
            &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffff\r\nabc"[..],
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabcXX0\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: 40\r\n\r\n{}",
        ] {
            assert_eq!(answer(reply).unwrap_err().status, 503, "{}", String::from_utf8_lossy(reply));
        }
        assert!(answer(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}").is_ok());
    }

    /// The server sends more than is read and then closes, so that a client without the bound
    /// ends too.
    #[test]
    fn an_answer_longer_than_the_bound_is_an_error() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let _ = c.read(&mut [0; 4096]);
            let _ = c.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
            let block = vec![b'x'; 1 << 20];
            for _ in 0..=(MAX_ANSWER >> 20) {
                if c.write_all(&block).is_err() {
                    break;
                }
            }
        });
        let e = HttpApi::new(&url, "k", None).unwrap().call("GET", "/v1/x", None).unwrap_err().to_string();
        assert!(e.contains("an answer of more than"), "{}", &e[..e.len().min(200)]);
    }
}
