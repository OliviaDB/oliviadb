// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Typed models and queries in Python (`spec/sdk-dsl.md`, `oliviadb_schema::codegen::dsl`)
//! against a live server: `spec/schema/examples/bank.olv` generated whole and for its `teller`
//! profile, on the Python SDK's `oliviadb.dsl` runtime, checked with `mypy --strict`, and the
//! programs in tests/dsl/*.py run against this crate's server (HTTP and the native protocol)
//! loaded with the data of tests/dsl_server. Their expected values are worked out by hand from
//! that data (the same as the Rust programs'). What a profile does not grant, and a key of the
//! wrong type, must not type-check (tests/dsl/bad_*.py). Code generated from the next version of
//! the schema reads nodes the older one wrote, by field number, on a server restarted with the
//! next version (evolve.py); code generated from a conflicting version reads with
//! SchemaMismatchError naming the field (mismatch.py).
//!
//! The SDK is the directory of the `oliviadb` distribution (its `src/` is put on PYTHONPATH):
//! OLIVIADB_PY_SDK, or `$OLIVIADB_REPOS/oliviadb-python/oliviadb-client`; mypy is OLIVIADB_MYPY,
//! or the SDK repository's lint environment (`.venvs/lint/bin/mypy`, made by its check.sh).
//! Without them the test says so and is skipped, unless OLIVIADB_REQUIRE_CLIENTS=1.

mod dsl_server;

use dsl_server::{bank, bank_conflict, bank_next, root, start, start_evolved, start_profiles};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn py_sdk() -> Option<(PathBuf, PathBuf)> {
    let d = match std::env::var("OLIVIADB_PY_SDK") {
        Ok(d) if !d.is_empty() => PathBuf::from(d),
        _ => std::env::var("OLIVIADB_REPOS").map(PathBuf::from).unwrap_or_else(|_| root().join("..")).join("oliviadb-python/oliviadb-client"),
    };
    let mypy = match std::env::var("OLIVIADB_MYPY") {
        Ok(m) if !m.is_empty() => PathBuf::from(m),
        _ => d.join("../.venvs/lint/bin/mypy"),
    };
    let python = Command::new("python3").arg("--version").output().is_ok_and(|o| o.status.success());
    if python && d.join("src/oliviadb/dsl.py").is_file() && mypy.is_file() {
        return Some((d.join("src").canonicalize().unwrap(), mypy));
    }
    let why = format!(
        "python3, the Python SDK with oliviadb.dsl at {} (OLIVIADB_PY_SDK, OLIVIADB_REPOS) and mypy at {} (OLIVIADB_MYPY)",
        d.display(),
        mypy.display()
    );
    assert!(std::env::var("OLIVIADB_REQUIRE_CLIENTS").as_deref() != Ok("1"), "OLIVIADB_REQUIRE_CLIENTS=1 and not found: {why}");
    eprintln!("not found: {why}: the typed Python code is NOT tested");
    None
}

fn generate(schema: &str, profile: Option<&str>, out: &Path, package: &str) {
    let sc = oliviadb_schema::load(schema).unwrap();
    let opts = oliviadb_schema::codegen::dsl::DslOptions { profile: profile.map(String::from), ..Default::default() };
    for (rel, text) in oliviadb_schema::codegen::dsl::generate(&sc, oliviadb_schema::codegen::Lang::Python, &opts).unwrap() {
        // The package under the name the programs import.
        let rel = rel.split_once('/').map(|(_, f)| format!("{package}/{f}")).unwrap();
        let p = out.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
    }
}

fn ok(o: &Output, what: &str) {
    assert!(o.status.success(), "{what} failed:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}

fn mypy(mypy: &Path, sdk: &Path, dir: &Path, files: &[&str]) -> Output {
    Command::new(mypy).args(["--strict", "--no-incremental", "--cache-dir", "/dev/null"]).args(files).current_dir(dir).env("MYPYPATH", sdk).output().unwrap()
}

#[test]
fn typed_python_code_of_the_bank_example() {
    let Some((sdk, mypy_bin)) = py_sdk() else { return };
    let b = start("python");
    let dir = b.dir.join("python");
    std::fs::create_dir_all(&dir).unwrap();
    generate(&bank(), None, &dir, "bank");
    generate(&bank(), Some("teller"), &dir, "bank_teller");
    generate(&bank(), Some("kyc_agent"), &dir, "bank_kyc_agent");
    generate(&bank_next(), None, &dir, "bank_next");
    generate(&bank_conflict(), None, &dir, "bank_conflict");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl");
    for f in ["bank", "mismatch", "evolve", "teller", "kyc", "bad_update", "bad_delete", "bad_tree", "bad_key"] {
        std::fs::copy(src.join(format!("{f}.py")), dir.join(format!("prog_{f}.py"))).unwrap();
    }
    // The generated packages and the programs type-check.
    ok(
        &mypy(
            &mypy_bin,
            &sdk,
            &dir,
            &[
                "bank",
                "bank_teller",
                "bank_kyc_agent",
                "bank_next",
                "bank_conflict",
                "prog_bank.py",
                "prog_mismatch.py",
                "prog_evolve.py",
                "prog_teller.py",
                "prog_kyc.py",
            ],
        ),
        "mypy",
    );
    let path = format!("{}:{}", sdk.display(), dir.display());
    for prog in ["prog_bank.py", "prog_mismatch.py"] {
        let o = Command::new("python3")
            .arg(prog)
            .current_dir(&dir)
            .env("PYTHONPATH", &path)
            .env("OLIVIADB_URL", &b.url)
            .env("OLIVIADB_NATIVE_ADDR", &b.native)
            .env("OLIVIADB_KEY", "k-ops")
            .output()
            .unwrap();
        ok(&o, &format!("python3 {prog}"));
        eprint!("{}", String::from_utf8_lossy(&o.stdout));
    }
    // The next version's code on the server restarted with the next version.
    let eb = start_evolved("python-evolved");
    let o = Command::new("python3")
        .arg("prog_evolve.py")
        .current_dir(&dir)
        .env("PYTHONPATH", &path)
        .env("OLIVIADB_URL", &eb.url)
        .env("OLIVIADB_NATIVE_ADDR", &eb.native)
        .env("OLIVIADB_KEY", "k-ops")
        .output()
        .unwrap();
    ok(&o, "python3 prog_evolve.py");
    eprint!("{}", String::from_utf8_lossy(&o.stdout));
    // The profiles' programs, on a server of their own: teller first, then kyc_agent.
    let pb = start_profiles("python-profiles");
    for (prog, k) in [("prog_teller.py", "k-teller"), ("prog_kyc.py", "k-kyc")] {
        let o = Command::new("python3")
            .arg(prog)
            .current_dir(&dir)
            .env("PYTHONPATH", &path)
            .env("OLIVIADB_URL", &pb.url)
            .env("OLIVIADB_NATIVE_ADDR", &pb.native)
            .env("OLIVIADB_KEY", k)
            .env("OLIVIADB_BEFORE", &pb.before)
            .output()
            .unwrap();
        ok(&o, &format!("python3 {prog}"));
        eprint!("{}", String::from_utf8_lossy(&o.stdout));
    }
    // What the profile does not grant, and a key of the wrong type, do not type-check.
    for (prog, why) in [
        ("prog_bad_update.py", "Unexpected keyword argument \"add_balance\""),
        ("prog_bad_delete.py", "\"Deletable[Never]\""),
        ("prog_bad_tree.py", "No overload variant of \"get\""),
        ("prog_bad_key.py", "incompatible type \"int\"; expected \"str\""),
    ] {
        let o = mypy(&mypy_bin, &sdk, &dir, &[prog]);
        let err = String::from_utf8_lossy(&o.stdout);
        assert!(!o.status.success() && err.contains(why), "{prog} must not type-check ({why}):\n{err}");
    }
}
