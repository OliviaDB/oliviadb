// SPDX-License-Identifier: Apache-2.0
//! API 2 typed Python code (`codegen --api 2 --lang python`, design `sdk-0.6`) of
//! `spec/schema/examples/bank.olv` for the whole schema and two profiles passes `mypy --strict`
//! against the Python SDK's `oliviadb.v2`, and a program (tests/dsl/v2_run.py) decodes answers
//! written by hand (the network API's node form, `spec/api.md`) and encodes a draft and a patch.
//! What a profile hides, a masked value used as plain text and the field of another case of a
//! variant must not type-check (tests/dsl/bad_v2_*.py).
//!
//! The SDK is OLIVIADB_PY_SDK, or `$OLIVIADB_REPOS/oliviadb-python/oliviadb-client`; mypy is
//! OLIVIADB_MYPY or the SDK repository's lint environment. Without them the test says so and is
//! skipped, unless OLIVIADB_REQUIRE_CLIENTS=1.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn py_sdk() -> Option<(PathBuf, PathBuf)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let d = match std::env::var("OLIVIADB_PY_SDK") {
        Ok(d) if !d.is_empty() => PathBuf::from(d),
        _ => std::env::var("OLIVIADB_REPOS").map(PathBuf::from).unwrap_or_else(|_| root.join("..")).join("oliviadb-python/oliviadb-client"),
    };
    let mypy = match std::env::var("OLIVIADB_MYPY") {
        Ok(m) if !m.is_empty() => PathBuf::from(m),
        _ => d.join("../.venvs/lint/bin/mypy"),
    };
    let python = Command::new("python3").arg("--version").output().is_ok_and(|o| o.status.success());
    if python && d.join("src/oliviadb/v2.py").is_file() && mypy.is_file() {
        return Some((d.join("src").canonicalize().unwrap(), mypy));
    }
    let why = format!("python3, the Python SDK with oliviadb.v2 at {} and mypy at {} (OLIVIADB_PY_SDK, OLIVIADB_MYPY)", d.display(), mypy.display());
    assert!(std::env::var("OLIVIADB_REQUIRE_CLIENTS").as_deref() != Ok("1"), "OLIVIADB_REQUIRE_CLIENTS=1 and not found: {why}");
    eprintln!("not found: {why}: the API 2 Python code is NOT tested");
    None
}

fn mypy(mypy: &Path, sdk: &Path, dir: &Path, files: &[&str]) -> Output {
    Command::new(mypy)
        .args(["--strict", "--no-incremental", "--cache-dir", "/dev/null"])
        .args(files)
        .current_dir(dir)
        .env("MYPYPATH", sdk)
        .env("KMP_DUPLICATE_LIB_OK", "TRUE")
        .output()
        .unwrap()
}

#[test]
fn api2_python_types_check_and_round_trip() {
    let Some((sdk, mypy_bin)) = py_sdk() else { return };
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("codegen-py-v2");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let sc = oliviadb_schema::load(include_str!("../../../../spec/schema/examples/bank.olv")).unwrap();
    for (profile, name) in [(None, "bank_admin_v2.py"), (Some("teller"), "bank_teller_v2.py"), (Some("kyc_agent"), "bank_kyc_agent_v2.py")] {
        let opts = oliviadb_schema::codegen::dsl::DslOptions { profile: profile.map(String::from), admin: profile.is_none(), api: 2, ..Default::default() };
        let files = oliviadb_schema::codegen::dsl::generate(&sc, oliviadb_schema::codegen::Lang::Python, &opts).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].0, name);
        std::fs::write(dir.join(name), &files[0].1).unwrap();
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl");
    for f in ["v2_run", "bad_v2_masked", "bad_v2_hidden", "bad_v2_case"] {
        std::fs::copy(src.join(format!("{f}.py")), dir.join(format!("{f}.py"))).unwrap();
    }
    let gen_ = ["bank_admin_v2.py", "bank_teller_v2.py", "bank_kyc_agent_v2.py", "v2_run.py"];
    let o = mypy(&mypy_bin, &sdk, &dir, &gen_);
    assert!(o.status.success(), "mypy:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let path = format!("{}:{}", dir.display(), sdk.display());
    let o = Command::new("python3").arg("v2_run.py").current_dir(&dir).env("PYTHONPATH", &path).output().unwrap();
    assert!(o.status.success(), "python3 v2_run.py:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    for (prog, why) in [
        ("bad_v2_masked.py", "Incompatible return value type"),
        ("bad_v2_hidden.py", "has no attribute \"tax_id\""),
        ("bad_v2_case.py", "has no attribute \"reg_no\""),
    ] {
        let mut files = gen_[..3].to_vec();
        files.push(prog);
        let o = mypy(&mypy_bin, &sdk, &dir, &files);
        let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        assert!(!o.status.success() && text.contains(why), "{prog} must fail with `{why}`:\n{text}");
    }
}
