// SPDX-License-Identifier: Apache-2.0
//! What the server makes is its own user's alone, whatever the umask (docs/runbooks/hardening.md,
//! step 5): the files and directories of the data directory, also of one that existed and was
//! open, the audit log and the Unix socket. A data directory that others can open is said at
//! start, and a file at the socket's path is not removed.

#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn mode(p: &Path) -> u32 {
    std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o777
}

fn open_below(dir: &Path, out: &mut Vec<(PathBuf, u32)>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if mode(&p) & 0o077 != 0 {
            out.push((p.clone(), mode(&p)));
        }
        if p.is_dir() {
            open_below(&p, out);
        }
    }
}

/// A server started with `umask 000` in `d`, run up to its listening line and stopped in order
/// (SIGTERM, which writes the marker of an orderly stop); what it said.
fn run(d: &Path, sock: &str) -> (bool, String) {
    let sha: String = oliviadb_server::auth::sha256(b"k").iter().map(|b| format!("{b:02x}")).collect();
    let cfg = format!(
        r#"{{"listen": "127.0.0.1:0", "dir": "data", "native_socket": "{sock}", "audit_log": "audit.log",
 "api_keys": [{{"sha256": "{sha}", "tenant": "acme", "principal": "agent-a", "profiles": ["read", "memory"]}}]}}"#
    );
    std::fs::write(d.join("config.json"), cfg).unwrap();
    let mut c = Command::new("sh")
        .args(["-c", "umask 000; exec \"$0\" --config config.json", env!("CARGO_BIN_EXE_oliviadb-server")])
        .current_dir(d)
        .env("TMPDIR", d)
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = String::new();
    let mut r = BufReader::new(c.stderr.take().unwrap());
    let mut up = false;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).unwrap() == 0 {
            break;
        }
        said.push_str(&line);
        if line.contains("oliviadb-server listening on") {
            up = true;
            break;
        }
    }
    if up {
        // SAFETY: a signal to the child this test started.
        assert_eq!(unsafe { libc::kill(c.id() as libc::pid_t, libc::SIGTERM) }, 0);
        // Read to the end, so that the server never writes into a closed pipe.
        std::io::Read::read_to_string(&mut r, &mut said).unwrap();
    }
    let _ = c.wait();
    (up, said)
}

fn dir(tag: &str) -> PathBuf {
    // Short: a Unix socket's path has a length limit.
    let d = std::env::temp_dir().join(format!("olv-md-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn an_open_data_directory_is_warned_about_and_what_is_made_in_it_is_owner_only() {
    let d = dir("o");
    std::fs::create_dir(d.join("data")).unwrap();
    std::fs::set_permissions(d.join("data"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let (up, said) = run(&d, "n.sock");
    assert!(up, "{said}");
    assert!(said.contains("WARNING") && said.contains("chmod 700"), "{said}");
    // Not changed.
    assert_eq!(mode(&d.join("data")), 0o755);
    assert!(d.join("data/clean-shutdown").is_file(), "{said}");
    // Every file and directory there, whatever its name.
    let mut open = vec![];
    open_below(&d.join("data"), &mut open);
    assert_eq!(open, vec![]);
    assert_eq!(mode(&d.join("audit.log")), 0o600);
    assert_eq!(mode(&d.join("n.sock")), 0o600);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_file_at_the_socket_path_stays() {
    let d = dir("f");
    std::fs::write(d.join("precious"), "keep me").unwrap();
    let (up, said) = run(&d, "precious");
    assert!(!up, "{said}");
    assert!(said.contains("not a socket"), "{said}");
    assert_eq!(std::fs::read_to_string(d.join("precious")).unwrap(), "keep me");
    let _ = std::fs::remove_dir_all(&d);
}
