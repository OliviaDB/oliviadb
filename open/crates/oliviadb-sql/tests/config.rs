// SPDX-License-Identifier: Apache-2.0
//! The configuration's `"apply"` needs a change log reader and `"load"` an unload reader:
//! a build without them (the open build) refuses the configuration, naming what is
//! missing, instead of serving a replica that silently lacks the data.

use std::path::PathBuf;
use std::sync::Arc;

fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-sql-config-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("library")).unwrap();
    d
}

fn serving() -> oliviadb_sql::server::Serving {
    Arc::new(|| Ok(oliviadb_sql::exec::NodeInfo { role: "single".into() }))
}

#[test]
fn apply_without_a_log_reader_is_refused() {
    let d = dir("apply");
    std::fs::write(d.join("changes.log"), b"").unwrap();
    let cfg = serde_json::json!({"replica": "replica", "library": "library", "users": [], "apply": ["changes.log"]});
    std::fs::write(d.join("sql.json"), cfg.to_string()).unwrap();
    let e = oliviadb_sql::server::from_config(&d.join("sql.json"), serving()).err().expect("refused");
    assert!(e.contains("apply changes.log") && e.contains("no change log reader"), "{e}");
    let cfg = serde_json::json!({"replica": "replica2", "library": "library", "users": [], "apply": [{"log": "changes.log", "format": "x"}]});
    std::fs::write(d.join("sql.json"), cfg.to_string()).unwrap();
    let e = oliviadb_sql::server::from_config(&d.join("sql.json"), serving()).err().expect("refused");
    assert!(e.contains("no change log reader for format x"), "{e}");
    let cfg = serde_json::json!({"replica": "replica4", "library": "library", "users": [], "load": [{"dbd": "X", "unload": "changes.log"}]});
    std::fs::write(d.join("sql.json"), cfg.to_string()).unwrap();
    let e = oliviadb_sql::server::from_config(&d.join("sql.json"), serving()).err().expect("refused");
    assert!(e.contains("load X") && e.contains("no unload reader"), "{e}");
    // Without "apply" and "load" the same configuration serves.
    let cfg = serde_json::json!({"replica": "replica3", "library": "library", "users": []});
    std::fs::write(d.join("sql.json"), cfg.to_string()).unwrap();
    assert!(oliviadb_sql::server::from_config(&d.join("sql.json"), serving()).is_ok());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn unknown_keys_are_named_without_their_values() {
    // OliviaDB/oliviadb#1238: the keys the issue lists, misspelt, at the top level and in a user.
    let raw = serde_json::json!({
        "replica": "r", "library": "l", "require_tl": "SECRETVALUE", "scan_row": 5, "max_connections": 3,
        "users": [
            {"name": "ann", "password": "x", "psb": "p", "atrs": {"site": "X"}, "timeout_m": 1, "scan_rows": 4},
            {"password": "y", "psb": "p", "extra_u": "SECRET2"}
        ]
    });
    let got = oliviadb_sql::server::unknown_config_keys(&raw);
    assert_eq!(got.len(), 5, "{got:?}");
    for want in
        ["\"require_tl\" at the top level", "\"scan_row\" at the top level", "\"atrs\" of user ann", "\"timeout_m\" of user ann", "\"extra_u\" of users[1]"]
    {
        assert!(got.iter().any(|g| g == &format!("unknown key {want}")), "{want}: {got:?}");
    }
    assert!(!got.iter().any(|g| g.contains("SECRETVALUE") || g.contains("SECRET2")));
    // A correct file (every key the page names) has none.
    let ok = serde_json::json!({"listen": "x", "replica": "r", "library": "l", "tls": {}, "require_tls": true, "max_connections": 1,
        "users": [{"name": "a", "password": "p", "psb": "q", "attrs": {}, "scan_rows": 1, "timeout_ms": 1, "profile": true}]});
    assert!(oliviadb_sql::server::unknown_config_keys(&ok).is_empty());
}

struct ChildGuard(std::process::Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start_and_collect_stderr(cfg_path: &std::path::Path) -> String {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    let mut child = ChildGuard(
        Command::new(env!("CARGO_BIN_EXE_oliviadb-sql-server"))
            .args(["--config", cfg_path.to_str().unwrap()])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let stderr = child.0.stderr.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut out = String::new();
        for line in BufReader::new(stderr).lines() {
            let Ok(l) = line else { break };
            out.push_str(&l);
            out.push('\n');
            if l.contains("listening on") {
                break;
            }
        }
        let _ = tx.send(out);
    });
    let out = rx.recv_timeout(std::time::Duration::from_secs(15)).expect("oliviadb-sql-server did not start listening");
    drop(child);
    let _ = reader.join();
    out
}

#[test]
fn the_server_starts_with_an_unknown_key_and_warns() {
    let d = dir("unknown");
    std::fs::write(
        d.join("library/ADB.dbd"),
        "         DBD   NAME=ADB,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=ROOT,PARENT=0,BYTES=8\n         FIELD NAME=(K,SEQ,U),START=1,BYTES=8,TYPE=C\n         DBDGEN\n         FINISH\n         END\n",
    )
    .unwrap();
    std::fs::write(
        d.join("view.psb"),
        "         PCB   TYPE=DB,DBDNAME=ADB,PROCOPT=G,KEYLEN=8\n         SENSEG NAME=ROOT,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=VIEW\n         ROWS  DBDNAME=ADB,ALL=YES\n         END\n",
    )
    .unwrap();
    let bad = d.join("bad.json");
    let cfg = serde_json::json!({
        "listen": "127.0.0.1:0", "replica": "replica", "library": "library",
        "require_tl": "SECRET_TOP", "scan_row": 5,
        "users": [{"name": "ann", "password": "plain:pw", "psb": "view.psb", "atrs": {"site": "SECRET_USER"}, "timeout_m": 1}]
    });
    std::fs::write(&bad, cfg.to_string()).unwrap();
    // 0.7.1: still starts and listens; stderr warns of every unknown key without its value.
    let err = start_and_collect_stderr(&bad);
    assert!(err.contains("listening on"), "{err}");
    for key in ["\"require_tl\" at the top level", "\"scan_row\" at the top level", "\"atrs\" of user ann", "\"timeout_m\" of user ann"] {
        assert!(err.contains(key), "{key} missing in:\n{err}");
    }
    assert!(err.contains("refused from 0.7.2"), "{err}");
    assert!(!err.contains("SECRET_TOP") && !err.contains("SECRET_USER"), "{err}");
    // A clean configuration produces no warning.
    let clean = d.join("clean.json");
    let ok_cfg = serde_json::json!({
        "listen": "127.0.0.1:0", "replica": "replica2", "library": "library",
        "users": [{"name": "ann", "password": "plain:pw", "psb": "view.psb"}]
    });
    std::fs::write(&clean, ok_cfg.to_string()).unwrap();
    let ok_err = start_and_collect_stderr(&clean);
    assert!(ok_err.contains("listening on") && !ok_err.contains("warning:"), "{ok_err}");
    let _ = std::fs::remove_dir_all(&d);
}
