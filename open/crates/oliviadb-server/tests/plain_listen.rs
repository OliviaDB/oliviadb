// SPDX-License-Identifier: Apache-2.0
//! Issue 598: a plain-HTTP listener on an address that is not loopback is refused before the server says it is
//! listening (it printed "listening on 0.0.0.0 (plain HTTP, loopback only)" and then the refusal).

#![cfg(unix)]

use std::process::{Command, Stdio};

#[test]
fn a_plain_listener_off_loopback_is_refused_without_a_listening_line() {
    let d = std::env::temp_dir().join(format!("olv-plain-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let sha: String = oliviadb_server::auth::sha256(b"k").iter().map(|b| format!("{b:02x}")).collect();
    let cfg = format!(
        r#"{{"listen": "0.0.0.0:0", "dir": "data",
 "api_keys": [{{"sha256": "{sha}", "tenant": "acme", "principal": "agent-a", "profiles": ["read", "memory"]}}]}}"#
    );
    std::fs::write(d.join("config.json"), cfg).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_oliviadb-server"))
        .args(["--config", "config.json"])
        .current_dir(&d)
        .env("TMPDIR", &d)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success(), "{err}");
    assert!(err.contains("plain HTTP is only served on a loopback address"), "{err}");
    assert!(!err.contains("listening on"), "{err}");
    let _ = std::fs::remove_dir_all(&d);
}
