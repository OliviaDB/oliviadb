// SPDX-License-Identifier: Apache-2.0
//! A C program that writes through the header and is killed with `kill -9`: every acknowledged
//! transaction is there and none is torn (docs/embedded-database.md). Unix: it builds the shared
//! library and compiles `tests/c/writer.c` against it with `cc`.
#![cfg(unix)]

use oliviadb_embedded::{Embedded, Mode};
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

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

/// The build directory of this test: cargo's directory for the tests' files is its `tmp`.
fn target_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR")).parent().expect("the build directory").to_path_buf()
}

fn run(c: &mut Command) {
    let out = c.output().unwrap();
    assert!(out.status.success(), "{c:?}: {}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn a_killed_c_program_loses_no_acknowledged_transaction() {
    let target = target_dir();
    run(Command::new(env!("CARGO")).args(["build", "-p", "oliviadb-embedded-ffi", "--lib", "--target-dir"]).arg(&target));
    let lib = target.join("debug");
    let t = tempfile::tempdir().unwrap();
    let (program, schema, db) = (t.path().join("writer"), t.path().join("schema.olv"), t.path().join("db"));
    std::fs::write(&schema, SCHEMA).unwrap();
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    run(Command::new(std::env::var("CC").unwrap_or_else(|_| "cc".into()))
        .args(["-Wall", "-Werror", "-o"])
        .arg(&program)
        .arg(here.join("tests/c/writer.c"))
        .arg("-I")
        .arg(here.join("include"))
        .arg("-L")
        .arg(&lib)
        .arg("-loliviadb_embedded_ffi"));

    let rounds: u64 = std::env::var("OLIVIADB_KILL_ROUNDS").ok().and_then(|s| s.parse().ok()).unwrap_or(10).max(2);
    let mut total = 0;
    for round in 0..rounds {
        let acked = t.path().join(format!("acked-{round}"));
        let mut child = Command::new(&program)
            .args([&db, &schema, &acked])
            .arg(round.to_string())
            .env("LD_LIBRARY_PATH", &lib)
            .env("DYLD_LIBRARY_PATH", &lib)
            .spawn()
            .unwrap();
        // The first kill comes while the database is being made. Each later one waits for the
        // writer's first acknowledged write, however long this machine takes for it, and then
        // for a different moment of the writing.
        if round > 0 {
            let until = Instant::now() + Duration::from_secs(120);
            while std::fs::metadata(&acked).map_or(0, |m| m.len()) == 0 {
                assert!(child.try_wait().unwrap().is_none(), "round {round}: the writer ended by itself");
                assert!(Instant::now() < until, "round {round}: no write acknowledged");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        std::thread::sleep(Duration::from_millis(30 + (round * 97) % 500));
        assert!(child.try_wait().unwrap().is_none(), "round {round}: the writer ended by itself");
        child.kill().unwrap();
        child.wait().unwrap();

        let e = Embedded::open_at(&db, SCHEMA, Mode::OpenOrCreate).unwrap_or_else(|m| panic!("round {round}: {m}"));
        let exists = |i: u64, half: char| match e.session("t", "svc").request("GET", &format!("/v1/aggregates/Account/r{round}-0-{i}{half}"), Value::Null) {
            Ok(_) => true,
            Err(p) if p.status == 404 => false,
            Err(p) => panic!("{} {}", p.status, p.detail),
        };
        let lines: Vec<u64> = std::fs::read_to_string(&acked).unwrap_or_default().lines().map(|l| l.parse().unwrap()).collect();
        for &i in &lines {
            assert!(exists(i, 'a') && exists(i, 'b'), "round {round}: acknowledged and lost: {i}");
        }
        let next = lines.len() as u64;
        assert_eq!(exists(next, 'a'), exists(next, 'b'), "round {round}: torn transaction {next}");
        total += next;
        e.close().unwrap();
        let c = oliviadb_ops::backup::check_server(&db, false).unwrap();
        assert!(c.problems.is_empty(), "round {round}: {:?}", c.problems);
    }
    println!("{rounds} kills, {total} acknowledged transactions checked");
    assert!(total > 0, "no write was acknowledged before any kill");
}
