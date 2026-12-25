// SPDX-License-Identifier: Apache-2.0
//! Every seed input (open/fuzz/seeds/<target>/) and every input that once crashed a target
//! (open/fuzz/regressions/<target>/) through the target's function, on the stable
//! toolchain: a crash fixed once stays fixed. `write_seeds` (ignored; run it by name)
//! writes the seed inputs from the crates' own encoders and examples.

use oliviadb_fuzzing::TARGETS;
use std::path::{Path, PathBuf};

fn fuzz_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz")
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    let mut v: Vec<PathBuf> = rd.map(|e| e.unwrap().path()).filter(|p| p.is_file()).collect();
    v.sort();
    v
}

/// The stack the inputs run on: the 2 MiB of the server's threads in a release build. A debug
/// build's frames are about eight times as large (as in `oliviadb-sql/tests/depth.rs`, whose
/// nesting limit the deepest of the regression inputs reach).
const STACK: usize = if cfg!(debug_assertions) { 16 << 20 } else { 2 << 20 };

#[test]
fn every_seed_and_regression_input_runs_through_its_target() {
    std::thread::Builder::new().stack_size(STACK).spawn(replay).unwrap().join().unwrap();
}

fn replay() {
    let mut seeds = 0;
    for (name, f) in TARGETS {
        let s = files(&fuzz_dir().join("seeds").join(name));
        assert!(!s.is_empty(), "no seed inputs for target {name}: run `cargo test -p oliviadb-fuzzing -- --ignored write_seeds`");
        for p in s.iter().chain(files(&fuzz_dir().join("regressions").join(name)).iter()) {
            let data = std::fs::read(p).unwrap();
            eprintln!("{name}: {}", p.display());
            f(&data);
            seeds += 1;
        }
    }
    assert!(seeds >= TARGETS.len());
}

#[test]
fn every_target_has_a_cargo_fuzz_binary() {
    let manifest = std::fs::read_to_string(fuzz_dir().join("Cargo.toml")).unwrap();
    for (name, _) in TARGETS {
        assert!(manifest.contains(&format!("name = \"{name}\"")), "open/fuzz/Cargo.toml has no [[bin]] {name}");
        let src = std::fs::read_to_string(fuzz_dir().join("fuzz_targets").join(format!("{name}.rs"))).unwrap();
        assert!(src.contains(&format!("oliviadb_fuzzing::{name}(")), "fuzz_targets/{name}.rs does not call oliviadb_fuzzing::{name}");
    }
}

// --- seed inputs -----------------------------------------------------------------------

fn lp(out: &mut Vec<u8>, b: &[u8]) {
    oliviadb_server::wire::put_lp(out, b);
}

fn pg_msg(t: u8, body: &[u8]) -> Vec<u8> {
    let mut m = vec![t];
    m.extend_from_slice(&((body.len() + 4) as i32).to_be_bytes());
    m.extend_from_slice(body);
    m
}

fn pg_startup(params: &[(&str, &str)]) -> Vec<u8> {
    let mut b = 196608i32.to_be_bytes().to_vec();
    for (k, v) in params {
        b.extend_from_slice(k.as_bytes());
        b.push(0);
        b.extend_from_slice(v.as_bytes());
        b.push(0);
    }
    b.push(0);
    let mut m = ((b.len() + 4) as i32).to_be_bytes().to_vec();
    m.extend_from_slice(&b);
    m
}

fn dli(sel: u8, body: &[u8]) -> Vec<u8> {
    let mut m = vec![sel];
    m.extend_from_slice(&(body.len() as u16).to_be_bytes());
    m.extend_from_slice(body);
    m
}

/// The store files of a small store: its log before a flush, then its manifest and a table.
fn store_files() -> Vec<(String, Vec<u8>)> {
    use oliviadb_core::clock::ManualClock;
    use oliviadb_core::vfs::OsVfs;
    use oliviadb_core::{Db, Options};
    let dir = std::env::temp_dir().join(format!("oliviadb-fuzz-seeds-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let d = dir.to_str().unwrap();
    let mut db = Db::open(OsVfs::arc(), d, Options::tiny(), std::sync::Arc::new(ManualClock::new(1000))).unwrap();
    for i in 0..40u32 {
        db.commit(&[(format!("key-{i:04}").into_bytes(), Some(format!("value {i}").into_bytes()))]).unwrap();
    }
    db.commit(&[(b"key-0003".to_vec(), None)]).unwrap();
    let mut out = vec![];
    for e in std::fs::read_dir(&dir).unwrap() {
        let p = e.unwrap().path();
        out.push((format!("before-flush-{}", p.file_name().unwrap().to_string_lossy()), std::fs::read(&p).unwrap()));
    }
    db.flush().unwrap();
    drop(db);
    for e in std::fs::read_dir(&dir).unwrap() {
        let p = e.unwrap().path();
        out.push((format!("after-flush-{}", p.file_name().unwrap().to_string_lossy()), std::fs::read(&p).unwrap()));
    }
    let _ = std::fs::remove_dir_all(&dir);
    out
}

#[test]
#[ignore = "writes open/fuzz/seeds; run by name when a format changes"]
fn write_seeds() {
    use oliviadb_server::wire::{frame, op};
    let mut seeds: Vec<(&str, String, Vec<u8>)> = vec![];
    let mut add = |t: &'static str, n: &str, d: Vec<u8>| seeds.push((t, n.to_string(), d));

    // Native protocol: handshake, authentication, a request, cancel and ping.
    let mut auth = vec![];
    lp(&mut auth, b"token good");
    let hello = frame(op::HELLO, 0, &[1]);
    add("native_frames", "hello", hello.clone());
    add("native_frames", "hello-auth-ping", [hello.clone(), frame(op::AUTH, 0, &auth), frame(op::PING, 0, b"x")].concat());
    add(
        "native_frames",
        "hello-auth-request-cancel",
        [hello, frame(op::AUTH, 0, b"token good"), frame(op::REQUEST, 1, b"\x01\x0eGET /v1/nodes/D"), frame(op::CANCEL, 3, &[0, 0, 0, 1])].concat(),
    );

    // DL/I program frames: library, schedule ACCTPSB, a call, end.
    let mut lib = vec![];
    lp(&mut lib, b"");
    let mut sched = vec![];
    lp(&mut sched, b"");
    lp(&mut sched, b"ACCTPSB");
    sched.push(1);
    oliviadb_server::wire::put_map(&mut sched, &Default::default());
    let mut call = 1u32.to_be_bytes().to_vec();
    call.push(1);
    lp(&mut call, b"GU  ");
    lp(&mut call, &[0u8; 16]);
    lp(&mut call, b"ACCT    (ACCTNO  =A00001)");
    add("dli_frames", "library", dli(4, &lib));
    add("dli_frames", "schedule-call-end", [dli(0, &sched), dli(1, &call), dli(2, &1u32.to_be_bytes())].concat());

    // PostgreSQL: startup, then the simple and the extended protocol.
    let st = pg_startup(&[("user", "app"), ("database", "dli"), ("application_name", "psql")]);
    add("pg_wire", "startup-query", [st.clone(), pg_msg(b'Q', b"SELECT * FROM acct WHERE acctno = 'A00001'\0"), pg_msg(b'X', b"")].concat());
    let parse = [&b"s1\0SELECT bal FROM acct WHERE acctno = $1\0"[..], &1i16.to_be_bytes(), &25i32.to_be_bytes()].concat();
    let bind = [&b"\0s1\0"[..], &0i16.to_be_bytes(), &1i16.to_be_bytes(), &6i32.to_be_bytes(), b"A00001", &0i16.to_be_bytes()].concat();
    add(
        "pg_wire",
        "startup-extended",
        [st, pg_msg(b'P', &parse), pg_msg(b'B', &bind), pg_msg(b'D', b"P\0"), pg_msg(b'E', b"\0\0\0\0\0"), pg_msg(b'S', b"")].concat(),
    );
    add("pg_wire", "ssl-request", [8i32.to_be_bytes(), 80877103i32.to_be_bytes()].concat());

    for (n, q) in [
        ("select", "SELECT acctno, bal FROM acct WHERE acctno >= 'A' ORDER BY acctno LIMIT 10"),
        ("join", "SELECT a.acctno, h.amt FROM acct a JOIN hist h ON h.acctno = a.acctno WHERE h.amt > 10"),
        ("catalog", "SELECT n.nspname, c.relname FROM pg_catalog.pg_class c LEFT JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace"),
        ("params", "SELECT count(*) FROM acct WHERE bal BETWEEN $1 AND $2 OR acctno IN ('A', 'B')"),
    ] {
        add("sql_text", n, q.as_bytes().to_vec());
    }

    // SCRAM: a stored verifier, then the RFC 7677 section 3 exchange's messages.
    let v = oliviadb_sql::wire::Verifier::from_password("fuzz-seed", b"fuzz-seed-salt", 4096).text();
    add(
        "scram",
        "rfc7677-shape",
        [v.as_bytes(), b"\0user-password\0salt\0n,,n=user,r=rOprNGfwEbeRWgbNEkqO\0c=biws,r=rOprNGfwEbeRWgbNEkqOfuzz-server-nonce,p=dHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ="].concat(),
    );

    for (name, bytes) in store_files() {
        let target = if name.contains(".log") || name.ends_with("log") {
            "wal_read"
        } else if name.to_ascii_uppercase().contains("MANIFEST") {
            "manifest_read"
        } else if name.contains(".sst") || name.contains("table") {
            "table_read"
        } else {
            eprintln!("store file {name}: not a seed");
            continue;
        };
        add(target, &name, bytes);
    }

    let olv = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../spec/schema/examples/bank.olv")).unwrap();
    add("olv_schema", "bank", olv.into_bytes());

    for (t, n, d) in &seeds {
        let dir = fuzz_dir().join("seeds").join(t);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(n), d).unwrap();
        eprintln!("seeds/{t}/{n}: {} bytes", d.len());
    }
}
