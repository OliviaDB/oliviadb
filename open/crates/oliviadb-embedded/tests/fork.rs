// SPDX-License-Identifier: Apache-2.0
//! A forked child must not use the database its parent opened (docs/embedded-database.md):
//! it has the memory but none of the threads, and the files are its parent's.
#![cfg(unix)]

use oliviadb_embedded::{Embedded, Mode};
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema ledger version 1
aggregate Account {
  key id: string(8)
  1 balance: decimal(9,2)
}
profile teller for service "svc" {
  get Account/{id}
  insert Account
}
"#;

#[test]
fn a_forked_child_is_refused_and_leaves_the_parents_database_alone() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path().join("db");
    let disk = Embedded::open_at(&d, SCHEMA, Mode::Create).unwrap();
    let temporary = Embedded::open(SCHEMA).unwrap();
    for e in [&disk, &temporary] {
        e.session("t", "svc").post("/v1/aggregates/Account/A1", json!({"balance": "1.00"})).unwrap();
    }
    // SAFETY: the child calls only what is under test and ends with `_exit`.
    let child = unsafe { libc::fork() };
    assert!(child >= 0);
    if child == 0 {
        let code = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            for (n, e) in [&disk, &temporary].into_iter().enumerate() {
                let kind = e.session("t", "svc").request("GET", "/v1/aggregates/Account/A1", Value::Null).map_err(|p| p.kind);
                if kind != Err("embedded-forked") {
                    return 10 + n as i32;
                }
                if !e.close().is_err_and(|m| m.contains("fork")) {
                    return 20 + n as i32;
                }
            }
            if !Embedded::open_at(&d, SCHEMA, Mode::Open).err().is_some_and(|m| m.contains("in use")) {
                return 30;
            }
            0
        }))
        .unwrap_or(40);
        // Dropping in the child must neither remove nor unlock anything; then end as C does,
        // running the exit handlers.
        drop(disk);
        drop(temporary);
        oliviadb_embedded::remove_open_stores();
        // SAFETY: ends the child at once.
        unsafe { libc::_exit(code) };
    }
    let mut status = 0;
    // SAFETY: the child is ours.
    assert_eq!(unsafe { libc::waitpid(child, &mut status, 0) }, child);
    assert!(libc::WIFEXITED(status), "{status}");
    assert_eq!(libc::WEXITSTATUS(status), 0);
    // The parent's databases are as they were, still locked, and go on.
    for e in [&disk, &temporary] {
        let s = e.session("t", "svc");
        assert_eq!(s.get("/v1/aggregates/Account/A1").unwrap()["fields"]["balance"], "1.00");
        s.post("/v1/aggregates/Account/A2", json!({"balance": "2.00"})).unwrap();
    }
    assert!(Embedded::open_at(&d, SCHEMA, Mode::Open).err().unwrap().contains("in use"));
    disk.close().unwrap();
    let again = Embedded::open_at(&d, SCHEMA, Mode::Open).unwrap();
    assert_eq!(again.session("t", "svc").get("/v1/aggregates/Account/A2").unwrap()["fields"]["balance"], "2.00");
}
