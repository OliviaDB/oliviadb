// SPDX-License-Identifier: Apache-2.0
//! `kill -9` at random moments under load, then every acknowledged write is there and no
//! transaction is torn (docs/embedded-database.md, the guarantees of `Durability::Synced`).
//! `OLIVIADB_KILL_ROUNDS` sets the number of kills (default 20).

use oliviadb_embedded::{Embedded, Mode};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const SCHEMA: &str = r#"schema ledger version 1
aggregate Account {
  key id: string(24)
  1 balance: decimal(9,2)
}
profile teller for service "svc" {
  txn scope cross
  get Account/{id}
  insert Account
}
"#;

const WRITERS: u64 = 4;

fn account(round: u64, writer: u64, i: u64, half: char) -> String {
    format!("Account/r{round}-{writer}-{i}{half}")
}

/// The process that is killed: not a test when run with the others.
#[test]
fn kill_child() {
    let Ok(dir) = std::env::var("OLIVIADB_KILL_DIR") else { return };
    let round: u64 = std::env::var("OLIVIADB_KILL_ROUND").unwrap().parse().unwrap();
    let acked = std::env::var("OLIVIADB_KILL_ACKED").unwrap();
    let e = Embedded::open_at(dir, SCHEMA, Mode::OpenOrCreate).unwrap();
    std::thread::scope(|s| {
        for writer in 0..WRITERS {
            let (e, acked) = (&e, &acked);
            s.spawn(move || {
                let mut log = std::fs::OpenOptions::new().create(true).append(true).open(acked).unwrap();
                let session = e.session("t", "svc");
                for i in 0..u64::MAX {
                    let ops = ['a', 'b'].map(|h| json!({"op": "insert", "path": account(round, writer, i, h), "fields": {"balance": "1.00"}}));
                    session.txn(ops.to_vec()).unwrap();
                    // One write of one line: there or not after a kill.
                    log.write_all(format!("{round} {writer} {i}\n").as_bytes()).unwrap();
                }
            });
        }
    });
}

fn exists(e: &Embedded, path: &str) -> bool {
    match e.session("t", "svc").request("GET", &format!("/v1/aggregates/{path}"), Value::Null) {
        Ok(_) => true,
        Err(p) if p.status == 404 => false,
        Err(p) => panic!("{path}: {} {}", p.status, p.detail),
    }
}

/// One round: a child writes into `dir`, is killed after `delay`, and what it was told is there.
/// With `writing`, the delay starts at the child's first acknowledged write, so that the kill
/// comes while it writes however slow the machine is.
fn round(dir: &Path, work: &Path, round: u64, writing: bool, delay: Duration) -> u64 {
    let acked = work.join(format!("acked-{round}"));
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["kill_child", "--exact", "--nocapture"])
        .env("OLIVIADB_KILL_DIR", dir)
        .env("OLIVIADB_KILL_ROUND", round.to_string())
        .env("OLIVIADB_KILL_ACKED", &acked)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    if writing {
        let until = Instant::now() + Duration::from_secs(120);
        while std::fs::metadata(&acked).map_or(0, |m| m.len()) == 0 {
            assert!(child.try_wait().unwrap().is_none(), "round {round}: the writer ended by itself");
            assert!(Instant::now() < until, "round {round}: no write acknowledged");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    std::thread::sleep(delay);
    assert!(child.try_wait().unwrap().is_none(), "round {round}: the writer ended by itself");
    child.kill().unwrap();
    child.wait().unwrap();

    let mut last: BTreeMap<u64, u64> = BTreeMap::new();
    let text = std::fs::read_to_string(&acked).unwrap_or_default();
    let e = Embedded::open_at(dir, SCHEMA, Mode::OpenOrCreate).unwrap_or_else(|m| panic!("round {round}: {m}"));
    for line in text.lines() {
        let n: Vec<u64> = line.split(' ').map(|x| x.parse().unwrap()).collect();
        for h in ['a', 'b'] {
            let p = account(round, n[1], n[2], h);
            assert!(exists(&e, &p), "acknowledged and lost: {p}");
        }
        let l = last.entry(n[1]).or_default();
        *l = (*l).max(n[2] + 1);
    }
    // What was in flight: all of it or nothing.
    for writer in 0..WRITERS {
        let i = last.get(&writer).copied().unwrap_or(0);
        let [a, b] = ['a', 'b'].map(|h| exists(&e, &account(round, writer, i, h)));
        assert_eq!(a, b, "round {round}: torn transaction of writer {writer} at {i}");
    }
    e.close().unwrap();
    let c = oliviadb_ops::backup::check_server(dir, false).unwrap();
    assert!(c.problems.is_empty(), "round {round}: {:?}", c.problems);
    text.lines().count() as u64
}

#[test]
fn acknowledged_writes_survive_kill_and_no_transaction_is_torn() {
    let rounds: u64 = std::env::var("OLIVIADB_KILL_ROUNDS").ok().and_then(|s| s.parse().ok()).unwrap_or(20);
    let mut seed = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos() as u64 | 1;
    println!("seed {seed}");
    let mut random = |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % below
    };
    let t = tempfile::tempdir().unwrap();
    let mut acked = 0;
    for n in 0..rounds {
        // Every fifth round kills while a new database is being made.
        let (dir, writing, delay) = if n % 5 == 4 { (format!("new-{n}"), false, random(150)) } else { ("db".to_string(), true, random(700)) };
        acked += round(&t.path().join(dir), t.path(), n, writing, Duration::from_millis(delay));
    }
    println!("{rounds} kills, {acked} acknowledged transactions checked");
    assert!(acked > 0, "no write was acknowledged before any kill");
}
