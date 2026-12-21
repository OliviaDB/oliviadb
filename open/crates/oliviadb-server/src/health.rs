// SPDX-License-Identifier: Apache-2.0
//! `oliviadb-server --health [--plain] [--tcp HOST:PORT] [HOST:PORT]`: the container's health
//! check, so the image needs no `curl`. It asks `GET /readyz` of a listener on this host
//! (default `127.0.0.1:8443`) over TLS and exits 0 when the answer is 200, else 1 with the
//! reason on standard error; `--tcp` also opens a connection to a second address (the SQL
//! projection; `--remote` lets both be another host). The certificate is not verified: the server's certificate is self-signed at the
//! first start, and the probe only talks to the loopback interface of its own container, so
//! nothing that can be intercepted crosses a network; any other address is refused.
//! Docker's HEALTHCHECK documentation: https://docs.docker.com/reference/dockerfile/#healthcheck

// rustls 0.23.48 deprecates the ring provider constructor (no post-quantum key exchange); the
// ring provider is chosen on purpose, so the warning is allowed in this file.
#![allow(deprecated)]

use std::io::{Read, Write};
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug)]
struct AnyCert(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AnyCert {
    fn verify_server_cert(
        &self,
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &[rustls::pki_types::CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &rustls::pki_types::CertificateDer<'_>,
        d: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &rustls::pki_types::CertificateDer<'_>,
        d: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// Every loopback address `a` resolves to (`localhost` is `::1` and `127.0.0.1`: the server
/// may listen on either); an address that is not a loopback one is refused unless `remote`
/// (`--remote`: a probe of another host, such as a Kubernetes Service from a `helm test` pod; the
/// probe asks `/readyz`, which holds no data, and sends nothing else).
fn loopback(a: &str, remote: bool) -> Result<Vec<SocketAddr>, String> {
    let all: Vec<SocketAddr> = a.to_socket_addrs().map_err(|e| format!("{a}: {e}"))?.collect();
    if all.is_empty() {
        return Err(format!("{a}: no address"));
    }
    if !remote && all.iter().any(|s| !s.ip().is_loopback()) {
        return Err(format!("{a}: the health check only asks a loopback address"));
    }
    Ok(all)
}

/// Probe `addr` (`GET /readyz`, TLS unless `plain`) and, when given, open `tcp`.
pub fn probe(addr: &str, plain: bool, tcp: Option<&str>, remote: bool) -> Result<(), String> {
    let t = Duration::from_secs(2);
    let sa = loopback(addr, remote)?;
    let s = oliviadb_core::net::connect_first(&sa, t).map_err(|e| format!("{addr}: {e}"))?;
    s.set_read_timeout(Some(t)).and_then(|_| s.set_write_timeout(Some(t))).map_err(|e| e.to_string())?;
    let req = "GET /readyz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
    let mut out = vec![];
    let end = |e: std::io::Error| format!("{addr}: {e}");
    if plain {
        let mut s = s;
        s.write_all(req.as_bytes()).map_err(end)?;
        let _ = s.read_to_end(&mut out);
    } else {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let cfg = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AnyCert(provider)))
            .with_no_client_auth();
        let name = rustls::pki_types::ServerName::try_from("localhost").map_err(|e| e.to_string())?;
        let conn = rustls::ClientConnection::new(Arc::new(cfg), name).map_err(|e| e.to_string())?;
        let mut s = rustls::StreamOwned::new(conn, s);
        s.write_all(req.as_bytes()).map_err(end)?;
        // A server that closes without a TLS close_notify ends the read with an error after the
        // answer: what was read is what counts.
        let _ = s.read_to_end(&mut out);
    }
    let head = String::from_utf8_lossy(&out);
    let status = head.lines().next().unwrap_or("");
    if status.split(' ').nth(1) != Some("200") {
        return Err(format!("{addr}/readyz: {}", if status.is_empty() { "no answer" } else { status }));
    }
    if let Some(a) = tcp {
        oliviadb_core::net::connect_first(&loopback(a, remote)?, t).map_err(|e| format!("{a}: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::loopback;

    #[test]
    fn another_host_is_refused_unless_remote() {
        assert!(loopback("192.0.2.1:8443", false).unwrap_err().contains("loopback"));
        assert_eq!(loopback("192.0.2.1:8443", true).unwrap().len(), 1);
        assert!(loopback("127.0.0.1:8443", false).is_ok());
    }
}
