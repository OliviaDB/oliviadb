// SPDX-License-Identifier: Apache-2.0
//! The JNI binding's `replaceRecords` and `exportRecords` (C ABI 20, `oliviadb_replace_records`
//! and `oliviadb_export_records`): tests/java/RecordsJ.java runs in a JVM against the JNI
//! library. javac and java come from JAVA_HOME or PATH; without them the test says so and is
//! skipped, unless OLIVIADB_REQUIRE_CLIENTS=1.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "../../oliviadb-dli-ffi/tests/fresh/mod.rs"]
mod fresh;

const JNI: &str = if cfg!(target_os = "macos") { "liboliviadb_dli_jni.dylib" } else { "liboliviadb_dli_jni.so" };

fn java_tool(name: &str) -> PathBuf {
    match std::env::var("JAVA_HOME") {
        Ok(h) if !h.is_empty() => Path::new(&h).join("bin").join(name),
        _ => PathBuf::from(name),
    }
}

/// The newest JNI library near the test executable (as tests/call_layout.rs finds it).
fn jni_lib() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for d in exe.ancestors() {
        let mut cands = vec![d.join(JNI)];
        if let Ok(rd) = std::fs::read_dir(d.join("build").join("oliviadb-dli-jni")) {
            cands.extend(rd.filter_map(|e| e.ok()).map(|e| e.path().join("out").join(JNI)));
        }
        for c in cands {
            if let Ok(m) = std::fs::metadata(&c).and_then(|m| m.modified())
                && best.as_ref().is_none_or(|b| m > b.0)
            {
                best = Some((m, c));
            }
        }
    }
    let lib = best.unwrap_or_else(|| panic!("{JNI} not found near {}", exe.display())).1;
    fresh::check(&lib, "oliviadb-dli-jni");
    lib
}

#[test]
fn replace_and_export_records_through_jni() {
    run_java("RecordsJ", "the JNI binding's replaceRecords");
}

#[test]
fn a_path_insert_through_jni_stores_every_level() {
    run_java("PathInsertJ", "a path insert through the JNI binding");
}

/// Compile tests/java/`class`.java and run it on a new store; it prints "ok".
fn run_java(class: &str, what: &str) {
    if !Command::new(java_tool("javac")).arg("-version").output().is_ok_and(|o| o.status.success()) {
        assert!(std::env::var("OLIVIADB_REQUIRE_CLIENTS").as_deref() != Ok("1"), "OLIVIADB_REQUIRE_CLIENTS=1 and no javac (JAVA_HOME or PATH)");
        eprintln!("not found: javac (JAVA_HOME or PATH): {what} is NOT tested");
        return;
    }
    let d = std::env::temp_dir().join(format!("oliviadb-jni-{class}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let classes = d.join("classes");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/java");
    let o = Command::new(java_tool("javac"))
        .args(["--release", "17", "-Xlint:none", "-d"])
        .arg(&classes)
        .arg(src.join(format!("{class}.java")))
        .arg(src.join("com/oliviadb/dli/jni/Native.java"))
        .output()
        .unwrap();
    assert!(o.status.success(), "javac: {}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let o = Command::new(java_tool("java"))
        .arg(format!("-Doliviadb.jni={}", jni_lib().display()))
        .arg("-cp")
        .arg(&classes)
        .arg(class)
        .arg(d.join("store"))
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success() && out.trim() == "ok", "{class}: {out}{}", String::from_utf8_lossy(&o.stderr));
    let _ = std::fs::remove_dir_all(&d);
}
