// SPDX-License-Identifier: Apache-2.0
//! The DL/I server: statistics, the write freeze, and what clients get when the server
//! process dies (kill -9 under load, and deaths placed before and after a sync point's
//! commit). Expected results come from the faults injected: which calls were made, which
//! sync points were acknowledged, where the process was killed.

use oliviadb_core::json::Json;
use oliviadb_core::sim::{Faults, SimVfs};
use oliviadb_dli::Runtime;
use oliviadb_ops::client::{Client, ClientError, Lost};
use oliviadb_ops::server;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

const DBD: &str = "         DBD   NAME=SRVDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ROOT,PARENT=0,BYTES=20
         FIELD NAME=(RK,SEQ,U),BYTES=6,START=1
         SEGM  NAME=KID,PARENT=ROOT,BYTES=10
         FIELD NAME=(KK,SEQ,U),BYTES=2,START=1
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=SRVDB,PROCOPT=A,KEYLEN=8
         SENSEG NAME=ROOT,PARENT=0
         SENSEG NAME=KID,PARENT=ROOT
         PSBGEN LANG=COBOL,PSBNAME=SRVPSB,CMPAT=YES
";

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "oliviadb-ops-srv-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn lib(root: &Path) -> PathBuf {
    let l = root.join("lib");
    std::fs::create_dir_all(&l).unwrap();
    std::fs::write(l.join("srvdb.dbd"), DBD).unwrap();
    std::fs::write(l.join("srvpsb.psb"), PSB).unwrap();
    l
}

fn root_data(key: &str) -> Vec<u8> {
    let mut d = format!("{key:<6}").into_bytes();
    d.resize(20, b'.');
    d
}

fn ssa(key: &str) -> Vec<u8> {
    format!("ROOT    (RK      = {key:<6})").into_bytes()
}

fn isrt(c: &mut Client, key: &str) -> Result<String, ClientError> {
    c.call("ISRT", 1, &root_data(key), &[b"ROOT     "]).map(|r| r.status)
}

fn gu(c: &mut Client, key: &str) -> Result<String, ClientError> {
    c.call("GU", 1, &[0u8; 20], &[&ssa(key)]).map(|r| r.status)
}

/// The operator's way in: the local socket, and on Windows, which has none, TCP from a server
/// started with --tcp-admin (docs/operations.md).
fn operator_path(cfg: &mut server::Config, socket: &Path) {
    if cfg!(windows) {
        cfg.tcp_admin = true;
    } else {
        cfg.local = Some(socket.to_path_buf());
    }
}

/// The `--server` argument of an operator's request.
fn operator(socket: &Path, addr: &str) -> String {
    if cfg!(windows) { addr.to_string() } else { format!("unix:{}", socket.display()) }
}

fn stat_row<'a>(j: &'a Json, func: &str) -> &'a Json {
    let p = j.get("programs").and_then(|v| v.as_arr()).unwrap().iter().find(|p| p.get("program").and_then(|v| v.as_str()) == Some("SRVPSB")).unwrap();
    p.get("rows")
        .and_then(|v| v.as_arr())
        .unwrap()
        .iter()
        .find(|r| r.get("func").and_then(|v| v.as_str()) == Some(func) && r.get("pcb").and_then(|v| v.as_str()) == Some("1 SRVDB"))
        .unwrap()
}

fn status_count(row: &Json, st: &str) -> i64 {
    row.get("status").and_then(|s| s.get(st)).and_then(|v| v.as_int()).unwrap_or(0)
}

#[test]
fn statistics_and_the_write_freeze() {
    let root = tmp("freeze");
    let vfs = SimVfs::new(5);
    let mut cfg = server::Config::new("store".into());
    cfg.libs = vec![lib(&root)];
    cfg.runtime = Runtime::ASCII_BE;
    cfg.vfs = Some(vfs.clone());
    // The operator's way in: the local socket (short: a socket's path has about 100 bytes).
    let socket = std::env::temp_dir().join(format!("osrv{}", std::process::id()));
    operator_path(&mut cfg, &socket);
    let srv = server::start(&cfg).unwrap();
    let addr = srv.addr.to_string();
    let mut c = Client::connect(&addr).unwrap();
    c.schedule("SRVPSB").unwrap();
    for k in ["A1", "A2", "A3"] {
        assert_eq!(isrt(&mut c, k).unwrap(), "  ");
    }
    assert_eq!(isrt(&mut c, "A2").unwrap(), "II");
    c.sync().unwrap();
    for k in ["A1", "A2", "A3", "B1", "B2"] {
        let _ = gu(&mut c, k).unwrap();
    }
    let j = c.admin("stats", vec![]).unwrap();
    let r = stat_row(&j, "ISRT");
    assert_eq!(r.get("calls").and_then(|v| v.as_int()), Some(4));
    assert_eq!((status_count(r, "  "), status_count(r, "II")), (3, 1));
    let r = stat_row(&j, "GU");
    assert_eq!(r.get("calls").and_then(|v| v.as_int()), Some(5));
    assert_eq!((status_count(r, "  "), status_count(r, "GE")), (3, 2));
    let lat = |k: &str| match r.get("latency_us").and_then(|l| l.get(k)) {
        Some(Json::Num(n)) => n.parse::<f64>().unwrap(),
        x => panic!("{x:?}"),
    };
    assert!(lat("p50") <= lat("p95") && lat("p95") <= lat("p99") && lat("p99") <= lat("max") && lat("max") > 0.0);
    // The CLI renders the same rows.
    let mut out = vec![];
    assert_eq!(oliviadb_ops::cli::run(&["stats".into(), "--server".into(), addr.clone()], &mut out), 0);
    let t = String::from_utf8(out).unwrap();
    assert!(t.lines().any(|l| l.starts_with("SRVPSB") && l.contains("GU") && l.contains("'GE'=2")), "{t}");

    // Every write fails from now on: the sync point is refused, retryably, and the node
    // is frozen; reads go on.
    vfs.set_faults(Faults { write_error: (1, 1), ..Faults::NONE });
    assert_eq!(isrt(&mut c, "F1").unwrap(), "  ");
    match c.sync() {
        Err(ClientError::Refused { retryable: true, frozen: true, .. }) => {}
        x => panic!("{x:?}"),
    }
    let st = c.admin("status", vec![]).unwrap();
    assert_eq!(st.get("frozen").and_then(|f| f.get("kind")).and_then(|v| v.as_str()), Some("write"), "{}", st.canonical());
    let mut out = vec![];
    assert_eq!(oliviadb_ops::cli::run(&["status".into(), "--server".into(), addr.clone()], &mut out), 1, "status exits 1 while frozen");
    assert_eq!(gu(&mut c, "A1").unwrap(), "  ");
    assert_eq!(isrt(&mut c, "F2").unwrap(), "  ");
    match c.sync() {
        Err(ClientError::Refused { retryable: true, frozen: true, .. }) => {}
        x => panic!("{x:?}"),
    }
    // The disk is replaced; the operator clears the freeze.
    vfs.set_faults(Faults::NONE);
    let mut out = vec![];
    assert_eq!(oliviadb_ops::cli::run(&["unfreeze".into(), "--server".into(), operator(&socket, &addr)], &mut out), 0);
    assert!(String::from_utf8_lossy(&out).contains("\"kind\":\"write\""));
    assert_eq!(c.admin("status", vec![]).unwrap().get("frozen"), Some(&Json::Null));
    assert_eq!(isrt(&mut c, "G1").unwrap(), "  ");
    c.sync().unwrap();
    // What failed to commit is not there; what was committed before and after is.
    for (k, want) in [("A1", "  "), ("F1", "GE"), ("F2", "GE"), ("G1", "  ")] {
        assert_eq!(gu(&mut c, k).unwrap(), want, "{k}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// A server process killed when the test ends, even by a panic (a server left behind
/// would hold the test's output open).
struct Proc(Child);

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn oliviadb() -> &'static str {
    env!("CARGO_BIN_EXE_oliviadb")
}

/// Start `oliviadb serve`; returns the child, its address and the milliseconds from the spawn
/// to its listening line (the restart time a client sees), and the open time it reports.
fn spawn(store: &Path, lib: &Path, listen: &str, abort: Option<&str>) -> (Proc, String, u128, u64) {
    let t0 = Instant::now();
    let mut cmd = Command::new(oliviadb());
    cmd.args(["serve", "--store", store.to_str().unwrap(), "--lib", lib.to_str().unwrap(), "--ascii", "--listen", listen])
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(a) = abort {
        cmd.env("OLIVIADB_SERVE_ABORT", a);
    }
    let mut child = cmd.spawn().unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let ms = t0.elapsed().as_millis();
    let addr = line.split("listening on ").nth(1).unwrap().split_whitespace().next().unwrap().to_string();
    let open: u64 = line.split("opened in ").nth(1).unwrap().split_whitespace().next().unwrap().parse().unwrap();
    (Proc(child), addr, ms, open)
}

#[test]
fn kill_9_under_load_loses_only_unacknowledged_units_of_work() {
    let root = tmp("kill");
    let lib = lib(&root);
    let store = root.join("store");
    let (mut child, addr, start_ms, _) = spawn(&store, &lib, "127.0.0.1:0", None);
    eprintln!("first start: {start_ms} ms");
    // An idle program with an open unit of work.
    let mut a = Client::connect(&addr).unwrap();
    a.schedule("SRVPSB").unwrap();
    for n in 0..10 {
        assert_eq!(isrt(&mut a, &format!("A{n:03}")).unwrap(), "  ");
    }
    a.sync().unwrap();
    for n in 10..15 {
        assert_eq!(isrt(&mut a, &format!("A{n:03}")).unwrap(), "  ");
    }
    // Programs inserting and syncing every 5 inserts, until the server dies.
    let mut load = vec![];
    for t in 0..4 {
        let addr = addr.clone();
        load.push(std::thread::spawn(move || {
            let mut c = Client::connect(&addr).unwrap();
            c.schedule("SRVPSB").unwrap();
            let (mut committed, mut pending) = (vec![], vec![]);
            let mut n = 0;
            loop {
                let k = format!("{}{n:04}", (b'P' + t) as char);
                match isrt(&mut c, &k) {
                    Ok(s) => assert_eq!(s, "  "),
                    Err(e) => return (c, committed, pending, e),
                }
                pending.push(k);
                n += 1;
                if n % 5 == 0 {
                    match c.sync() {
                        Ok(_) => committed.append(&mut pending),
                        Err(e) => return (c, committed, pending, e),
                    }
                }
            }
        }));
    }
    std::thread::sleep(Duration::from_millis(400));
    child.0.kill().unwrap(); // SIGKILL
    child.0.wait().unwrap();
    let t_kill = Instant::now();
    let (_child, addr2, restart_ms, open_ms) = spawn(&store, &lib, &addr, None);
    assert_eq!(addr2, addr);
    eprintln!("restart: listening {restart_ms} ms after the spawn (system open {open_ms} ms), {} ms after the kill", t_kill.elapsed().as_millis());
    // The idle program: its next call reports the lost unit of work (it had updates).
    match gu(&mut a, "A011") {
        Err(ClientError::ServerLost { lost: Lost::UnitOfWork { updates: true }, .. }) => {}
        x => panic!("{x:?}"),
    }
    a.reconnect().unwrap();
    for n in 0..15 {
        assert_eq!(gu(&mut a, &format!("A{n:03}")).unwrap(), if n < 10 { "  " } else { "GE" }, "A{n:03}");
    }
    let mut syncs_unknown = 0;
    let mut total = 0;
    for h in load {
        let (mut c, committed, pending, e) = h.join().unwrap();
        assert!(e.is_retryable(), "{e}");
        let pending_there = match &e {
            ClientError::ServerLost { lost: Lost::UnitOfWork { .. }, during } => {
                syncs_unknown += during.contains("sync") as usize;
                false
            }
            ClientError::ServerLost { lost: Lost::SyncCommitted, .. } => {
                syncs_unknown += 1;
                true
            }
            x => panic!("{x}"),
        };
        c.reconnect().unwrap();
        for k in &committed {
            assert_eq!(gu(&mut c, k).unwrap(), "  ", "acknowledged {k}");
        }
        for k in &pending {
            assert_eq!(gu(&mut c, k).unwrap(), if pending_there { "  " } else { "GE" }, "pending {k} after {e}");
        }
        total += committed.len();
    }
    eprintln!("{total} acknowledged inserts kept; {syncs_unknown} sync points in flight resolved by their outcome");
    assert!(total > 0);
    // The store checks clean online, beside the running server.
    let mut out = vec![];
    let code = oliviadb_ops::cli::run(
        &["check", "--store", store.to_str().unwrap(), "--lib", lib.to_str().unwrap(), "--online", "--ascii"].map(String::from),
        &mut out,
    );
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&out));
    let _ = std::fs::remove_dir_all(&root);
}

/// A death placed right before or right after a sync point's commit: the client, which
/// got no answer, learns the outcome from the restarted server.
#[test]
fn an_unanswered_sync_point_is_resolved_by_its_outcome() {
    for (hook, committed) in [("after-commit", true), ("before-commit", false)] {
        let root = tmp(hook);
        let lib = lib(&root);
        let store = root.join("store");
        let (child, addr, _, _) = spawn(&store, &lib, "127.0.0.1:0", Some(hook));
        let mut c = Client::connect(&addr).unwrap();
        c.schedule("SRVPSB").unwrap();
        assert_eq!(isrt(&mut c, "X1").unwrap(), "  ");
        // Restart the server (without the hook) once it has died.
        let (s2, l2, a2) = (store.clone(), lib.clone(), addr.clone());
        let restarter = std::thread::spawn(move || {
            let mut child = child;
            child.0.wait().unwrap();
            spawn(&s2, &l2, &a2, None).0
        });
        let r = c.sync();
        let want = if committed { Lost::SyncCommitted } else { Lost::UnitOfWork { updates: true } };
        match r {
            Err(ClientError::ServerLost { lost, .. }) => assert_eq!(lost, want, "{hook}"),
            x => panic!("{hook}: {x:?}"),
        }
        let _child = restarter.join().unwrap();
        c.reconnect().unwrap();
        assert_eq!(gu(&mut c, "X1").unwrap(), if committed { "  " } else { "GE" }, "{hook}");
        assert_eq!(c.committed, committed as u64);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn a_client_that_dies_releases_its_unit_of_work() {
    let root = tmp("client");
    let mut cfg = server::Config::new(root.join("store"));
    cfg.libs = vec![lib(&root)];
    cfg.runtime = Runtime::ASCII_BE;
    let srv = server::start(&cfg).unwrap();
    let addr = srv.addr.to_string();
    {
        let mut c = Client::connect(&addr).unwrap();
        c.schedule("SRVPSB").unwrap();
        assert_eq!(isrt(&mut c, "D1").unwrap(), "  ");
        // Dropped with the update uncommitted: the connection closes.
    }
    let mut b = Client::connect(&addr).unwrap();
    b.schedule("SRVPSB").unwrap();
    let t0 = Instant::now();
    loop {
        // The server notices the closed connection and backs the unit of work out.
        let s = gu(&mut b, "D1").unwrap();
        assert_eq!(s, "GE");
        if srv.with_system(|s| s.stats.snapshot().scheduled.get("SRVPSB").copied()) == Some(2) {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(5));
    }
    assert_eq!(isrt(&mut b, "D1").unwrap(), "  ", "no lock left behind");
    b.sync().unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

/// Restart time with a store of 64 MiB of tables and a log tail of about 7.5 MiB (just
/// under the default memtable size, so the whole tail is replayed): the server is killed
/// idle and started again. Printed for docs/operations.md; bounded loosely.
#[test]
fn restart_time_with_a_full_log_tail() {
    let root = tmp("restart");
    let lib = lib(&root);
    let store = root.join("store");
    {
        let mut db = oliviadb_core::Db::open(
            oliviadb_core::vfs::OsVfs::arc(),
            store.to_str().unwrap(),
            oliviadb_core::Options { sync: false, ..oliviadb_core::Options::default() },
            Arc::new(oliviadb_core::clock::SystemClock),
        )
        .unwrap();
        // Data outside the catalog's namespaces would be reported by a check; this test only
        // times the open (manifest, table indexes, log replay).
        let val = vec![0x5Au8; 1000];
        let mut n = 0u64;
        let batch = |n: &mut u64| -> Vec<(Vec<u8>, Option<Vec<u8>>)> {
            (0..100)
                .map(|_| {
                    *n += 1;
                    ([&[0x7Fu8, 0x7F][..], &n.to_be_bytes()].concat(), Some(val.clone()))
                })
                .collect()
        };
        while db.level_counts().iter().sum::<usize>() < 8 {
            db.commit(&batch(&mut n)).unwrap();
        }
        db.flush().unwrap();
        for _ in 0..75 {
            db.commit(&batch(&mut n)).unwrap();
        }
        db.sync_log().unwrap();
    }
    let wal: u64 = std::fs::read_dir(&store)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with("wal-"))
        .map(|e| e.metadata().unwrap().len())
        .sum();
    let tables: u64 = std::fs::read_dir(&store)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with("t-"))
        .map(|e| e.metadata().unwrap().len())
        .sum();
    let (mut child, addr, first_ms, first_open) = spawn(&store, &lib, "127.0.0.1:0", None);
    let mut c = Client::connect(&addr).unwrap();
    c.schedule("SRVPSB").unwrap();
    child.0.kill().unwrap();
    child.0.wait().unwrap();
    let t = Instant::now();
    let (_child, _, ms, open) = spawn(&store, &lib, &addr, None);
    let back = t.elapsed().as_millis();
    let mut c = Client::connect(&addr).unwrap();
    c.schedule("SRVPSB").unwrap();
    let served = t.elapsed().as_millis();
    eprintln!(
        "restart with {:.1} MiB of tables and a {:.1} MiB log tail: open {open} ms, listening {ms} ms after the spawn, first program scheduled {served} ms after the kill (first start: open {first_open} ms, {first_ms} ms)",
        tables as f64 / 1048576.0,
        wal as f64 / 1048576.0
    );
    assert!(back < 10_000, "restart took {back} ms");
    let _ = std::fs::remove_dir_all(&root);
}

/// An online baseline of a running DL/I server (issue 293): taken while a client is connected
/// and committing, restorable at the baseline and at a later cut shipped from the live store.
/// Expected values come from what the test committed and from which sync point each key was
/// committed at.
#[test]
fn a_running_dli_server_takes_its_pitr_baseline_and_restores() {
    use oliviadb_ops::pitr::{self, Inventory};
    let root = tmp("online-base");
    let store = root.join("store");
    let mut cfg = server::Config::new(store.clone());
    cfg.libs = vec![lib(&root)];
    cfg.runtime = Runtime::ASCII_BE;
    // The operator's way in: the local socket, and new baselines only below `--pitr-dir`.
    let socket = std::env::temp_dir().join(format!("opit{}", std::process::id()));
    operator_path(&mut cfg, &socket);
    cfg.pitr_dir = Some(root.clone());
    let srv = server::start(&cfg).unwrap();
    let addr = srv.addr.to_string();
    let mut c = Client::connect(&addr).unwrap();
    c.schedule("SRVPSB").unwrap();
    for k in ["A1", "A2"] {
        assert_eq!(isrt(&mut c, k).unwrap(), "  ");
    }
    c.sync().unwrap();
    let base = root.join("base");
    let mut out = vec![];
    let code = oliviadb_ops::cli::run(
        &["pitr".into(), "begin".into(), "--server".into(), operator(&socket, &addr), "--out".into(), base.to_string_lossy().into_owned()],
        &mut out,
    );
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&out));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&base).unwrap().permissions().mode() & 0o777, 0o700, "the baseline holds values in clear");
    }
    let base_v: u64 = c.admin("status", vec![]).unwrap().get("version").and_then(|v| v.as_str()).unwrap().parse().unwrap();
    // Refused for an existing directory: nothing is overwritten. The program, for its message.
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_oliviadb"))
        .args(["pitr", "begin", "--server", &operator(&socket, &addr), "--out", &base.to_string_lossy()])
        .output()
        .unwrap();
    let e = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success() && e.contains("the baseline directory exists"), "{e}");
    for k in ["A3", "A4"] {
        assert_eq!(isrt(&mut c, k).unwrap(), "  ");
    }
    c.sync().unwrap();
    let cut: u64 = c.admin("status", vec![]).unwrap().get("version").and_then(|v| v.as_str()).unwrap().parse().unwrap();
    assert!(cut > base_v);
    let log = root.join("log");
    let inv = Inventory { store: Some(store.clone()), ..Inventory::default() };
    pitr::ship(&inv, &base, &log, cut).unwrap();
    // The restored tree holds the segment (its data starts with the key padded to six).
    let present = |dir: &Path, key: &str| -> bool {
        let db = oliviadb_core::Db::open(
            oliviadb_core::vfs::OsVfs::arc(),
            dir.to_str().unwrap(),
            oliviadb_core::Options::default(),
            Arc::new(oliviadb_core::clock::SystemClock),
        )
        .unwrap();
        let needle = root_data(key);
        let mut it = db.iter(u64::MAX);
        it.seek(b"").unwrap();
        while it.valid() {
            if it.value().windows(needle.len()).any(|w| w == needle.as_slice()) {
                return true;
            }
            it.next().unwrap();
        }
        false
    };
    for (at, has) in [(base_v, ["A1", "A2"].as_slice()), (cut, ["A1", "A2", "A3", "A4"].as_slice())] {
        let dir = root.join(format!("restored-{at}"));
        pitr::restore(&base, &log, &dir, at, None).unwrap();
        let tree = dir.join("dli/0");
        for k in ["A1", "A2", "A3", "A4"] {
            assert_eq!(present(&tree, k), has.contains(&k), "key {k} restored at {at}");
        }
    }
}
