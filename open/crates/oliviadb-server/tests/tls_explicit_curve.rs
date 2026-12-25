// SPDX-License-Identifier: Apache-2.0
//! An EC key with explicit curve parameters (what LibreSSL's `openssl req -newkey ec` writes
//! unless told otherwise, oliviadb#1162) is refused with the cause and the remedy; the same
//! command with `ec_param_enc:named_curve` gives a key the server takes.

use std::process::Command;

/// A certificate and key made by the `openssl` command, or `None` where there is none or it
/// cannot write this encoding.
fn made(encoding: &str) -> Option<(Vec<u8>, Vec<u8>)> {
    let d = tempfile::tempdir().unwrap();
    let out = Command::new("openssl")
        .args(["req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-pkeyopt"])
        .arg(format!("ec_param_enc:{encoding}"))
        .args(["-nodes", "-days", "1", "-subj", "/CN=localhost", "-keyout", "server.key", "-out", "server.pem"])
        .current_dir(d.path())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some((std::fs::read(d.path().join("server.pem")).unwrap(), std::fs::read(d.path().join("server.key")).unwrap()))
}

#[test]
fn a_key_with_explicit_curve_parameters_is_refused_with_the_remedy() {
    let (Some(explicit), Some(named)) = (made("explicit"), made("named_curve")) else {
        eprintln!("skipped: no openssl command that writes both encodings");
        return;
    };
    let e = oliviadb_server::tls_config(&explicit.0, &explicit.1).expect_err("refused");
    assert!(e.contains("explicit curve parameters") && e.contains("ec_param_enc:named_curve"), "{e}");
    oliviadb_server::tls_config(&named.0, &named.1).expect("a named curve is taken");
}
