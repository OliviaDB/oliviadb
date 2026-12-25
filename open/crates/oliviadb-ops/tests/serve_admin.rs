// SPDX-License-Identifier: Apache-2.0
//! Who may make the operator's requests of `oliviadb serve` (docs/operations.md, "The DL/I
//! server"): `unfreeze`, `pitr_begin` and a reset of the statistics are taken from the
//! server's own user on the local socket, or over TCP only with `--tcp-admin`; a baseline is
//! made only below `--pitr-dir`.

#![cfg(unix)]

use oliviadb_dli::Runtime;
use oliviadb_ops::client::{Client, ClientError, LocalMode};
use oliviadb_ops::server::{self, Server};
use std::path::{Path, PathBuf};

const DBD: &str = "         DBD   NAME=SRVDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ROOT,PARENT=0,BYTES=20
         FIELD NAME=(RK,SEQ,U),BYTES=6,START=1
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=SRVDB,PROCOPT=A,KEYLEN=6
         SENSEG NAME=ROOT,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=SRVPSB,CMPAT=YES
";

/// A short directory: a Unix socket's path has about 100 bytes.
fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("oa-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("lib")).unwrap();
    std::fs::create_dir_all(d.join("bases")).unwrap();
    std::fs::write(d.join("lib/srvdb.dbd"), DBD).unwrap();
    std::fs::write(d.join("lib/srvpsb.psb"), PSB).unwrap();
    std::fs::canonicalize(d).unwrap()
}

fn start(root: &Path, tcp_admin: bool, pitr_dir: bool) -> Server {
    let mut cfg = server::Config::new(root.join("store"));
    cfg.libs = vec![root.join("lib")];
    cfg.runtime = Runtime::ASCII_BE;
    cfg.local = Some(root.join("s"));
    cfg.tcp_admin = tcp_admin;
    cfg.pitr_dir = pitr_dir.then(|| root.join("bases"));
    server::start(&cfg).unwrap()
}

fn refused(r: Result<oliviadb_core::json::Json, ClientError>, says: &str) {
    match r {
        Err(ClientError::Refused { error, retryable: false, .. }) => assert!(error.contains(says), "{error}"),
        x => panic!("{x:?}"),
    }
}

fn begin(c: &mut Client, out: &Path) -> Result<oliviadb_core::json::Json, ClientError> {
    c.admin("pitr_begin", vec![("out", oliviadb_core::json::Json::Str(out.display().to_string()))])
}

fn cli(args: &[&str]) -> i32 {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    oliviadb_ops::cli::run(&args, &mut Vec::new())
}

#[test]
fn over_tcp_the_operators_requests_are_refused_and_reading_is_not() {
    let root = tmp("tcp");
    let srv = start(&root, false, true);
    let addr = srv.addr.to_string();
    let mut c = Client::connect(&addr).unwrap();
    c.schedule("SRVPSB").unwrap();
    let base = root.join("bases/b0");
    refused(c.admin("unfreeze", vec![]), "--server unix:SOCKET");
    refused(begin(&mut c, &base), "--server unix:SOCKET");
    refused(c.admin("stats", vec![("reset", oliviadb_core::json::Json::Bool(true))]), "--tcp-admin");
    assert!(!base.exists());
    c.admin("status", vec![]).unwrap();
    c.admin("stats", vec![]).unwrap();
    assert_ne!(cli(&["unfreeze", "--server", &addr]), 0);
    assert_ne!(cli(&["pitr", "begin", "--server", &addr, "--out", base.to_str().unwrap()]), 0);
    assert_ne!(cli(&["stats", "--server", &addr, "--reset"]), 0);
    assert!(!base.exists());

    // The server's own user on the local socket, by the command line.
    let local = format!("unix:{}", root.join("s").display());
    assert_eq!(cli(&["status", "--server", &local]), 0);
    assert_eq!(cli(&["stats", "--server", &local, "--reset"]), 0);
    assert_eq!(cli(&["unfreeze", "--server", &local]), 0);
    assert_eq!(cli(&["pitr", "begin", "--server", &local, "--out", base.to_str().unwrap()]), 0);
    assert!(base.is_dir());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn tcp_admin_takes_them_over_tcp() {
    let root = tmp("adm");
    let srv = start(&root, true, true);
    let mut c = Client::connect(&srv.addr.to_string()).unwrap();
    c.admin("unfreeze", vec![]).unwrap();
    c.admin("stats", vec![("reset", oliviadb_core::json::Json::Bool(true))]).unwrap();
    begin(&mut c, &root.join("bases/b0")).unwrap();
    // Still only below --pitr-dir.
    refused(begin(&mut c, &root.join("outside")), "--pitr-dir");
    assert!(!root.join("outside").exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_baseline_is_made_only_below_the_pitr_directory() {
    let root = tmp("dir");
    let srv = start(&root, false, true);
    let mut c = Client::connect_local(&root.join("s"), LocalMode::Wake).unwrap();
    std::fs::create_dir(root.join("elsewhere")).unwrap();
    std::os::unix::fs::symlink(root.join("elsewhere"), root.join("bases/link")).unwrap();
    std::os::unix::fs::symlink(root.join("elsewhere/x"), root.join("bases/dangling")).unwrap();
    for out in [
        root.join("outside"),
        root.join("bases"),
        root.join("bases/../outside"),
        root.join("bases/link/outside"),
        root.join("bases/dangling"),
        root.join("bases/missing/b"),
        PathBuf::from("relative"),
    ] {
        match begin(&mut c, &out) {
            Err(ClientError::Refused { .. }) => {}
            x => panic!("{}: {x:?}", out.display()),
        }
    }
    assert_eq!(std::fs::read_dir(root.join("elsewhere")).unwrap().count(), 0);
    assert!(!root.join("outside").exists() && !Path::new("relative").exists());
    begin(&mut c, &root.join("bases/b1")).unwrap();
    drop(c);
    drop(srv);

    // Without --pitr-dir the server makes no baseline at all.
    let root2 = tmp("nodir");
    let _srv = start(&root2, false, false);
    let mut c = Client::connect_local(&root2.join("s"), LocalMode::Wake).unwrap();
    refused(begin(&mut c, &root2.join("bases/b0")), "--pitr-dir");
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&root2);
}
