// SPDX-License-Identifier: Apache-2.0
//! The checked-in samples (`samples/`), run by their own scripts: `samples/gnucobol-dli` (a COBOL
//! program that is its own region controller; the library preloaded by `runtime.cfg`, or linked)
//! and `samples/ims-quickstart` (two programs run by `oliviadb-dlirun`; the expected report is
//! derived by hand from DL/I semantics, see the sample's README). They need `cobc` and the
//! library `liboliviadb_dli` next to the runner (`cargo build -p oliviadb-dli-lib`, or
//! `cargo build --workspace`); without them each test says so and returns.

use std::path::PathBuf;
use std::process::Command;

#[path = "../../oliviadb-dli-ffi/tests/fresh/mod.rs"]
mod fresh;

fn home() -> Option<PathBuf> {
    if Command::new("cobc").arg("--version").output().is_err() {
        eprintln!("skipped: cobc is not installed");
        return None;
    }
    let d = std::path::Path::new(env!("CARGO_BIN_EXE_oliviadb-dlirun")).parent()?.to_path_buf();
    if !["liboliviadb_dli.so", "liboliviadb_dli.dylib"].iter().any(|n| d.join(n).exists()) {
        eprintln!("skipped: liboliviadb_dli is not built (cargo build -p oliviadb-dli-lib)");
        return None;
    }
    for n in ["liboliviadb_dli.so", "liboliviadb_dli.dylib"] {
        fresh::check(&d.join(n), "oliviadb-dli-lib");
    }
    Some(d)
}

fn sample(name: &str) {
    let Some(home) = home() else { return };
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../samples").join(name).join("run.sh");
    let o = Command::new("sh").arg(&script).env("OLIVIADB_HOME", &home).output().unwrap();
    assert!(o.status.success(), "{name}: {}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}

#[test]
fn gnucobol_dli_sample() {
    sample("gnucobol-dli");
}

#[test]
fn ims_quickstart_sample() {
    sample("ims-quickstart");
}

/// COBOL Check 0.2.19 (`cobol-check-0.2.19.jar`, named by `COBOL_CHECK_JAR`; it is not part of this
/// repository) and a JDK are needed too; without the jar the test says so and returns.
#[test]
fn cobol_check_sample() {
    let Some(jar) = std::env::var_os("COBOL_CHECK_JAR") else {
        eprintln!("skipped: COBOL_CHECK_JAR is not set");
        return;
    };
    if Command::new("java").arg("-version").output().is_err() {
        eprintln!("skipped: java is not installed");
        return;
    }
    let Some(home) = home() else { return };
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../samples/cobol-check/run.sh");
    let o = Command::new("sh").arg(&script).env("OLIVIADB_HOME", &home).env("COBOL_CHECK_JAR", jar).output().unwrap();
    assert!(o.status.success(), "{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}

/// Cobrix 2.11.3 on Apache Spark 3.5 (`SPARK_HOME`, a JDK 17; Cobrix comes from Maven Central when
/// the script runs, so it needs the network), `python3`, and the programs `oliviadb` and
/// `oliviadb-server` next to the runner (`cargo build --workspace`); `OLIVIADB_BIN` names another
/// directory. Without Spark the test says so and returns. The expected counts come from
/// the data file the script makes (`parts.expected`), not from a run.
#[test]
fn cobrix_dli_sample() {
    let Some(spark) = std::env::var_os("SPARK_HOME") else {
        eprintln!("skipped: SPARK_HOME is not set (Apache Spark 3.5)");
        return;
    };
    let dir = std::env::var_os("OLIVIADB_BIN")
        .map(PathBuf::from)
        .or_else(|| std::path::Path::new(env!("CARGO_BIN_EXE_oliviadb-dlirun")).parent().map(PathBuf::from))
        .unwrap();
    if !dir.join("oliviadb").exists() || !dir.join("oliviadb-server").exists() {
        eprintln!("skipped: oliviadb and oliviadb-server are not in {} (cargo build --workspace, or OLIVIADB_BIN)", dir.display());
        return;
    }
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../samples/cobrix-dli/run.sh");
    let o = Command::new("sh").arg(&script).env("SPARK_HOME", spark).env("OLIVIADB_BIN", &dir).output().unwrap();
    assert!(o.status.success(), "{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}
