// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The C ABI from C: compile the C programs in tests/c against the shared library and
//! run them. Skipped (with a message) when no C compiler is available.

use std::path::{Path, PathBuf};
use std::process::Command;

const LIB: &str = if cfg!(target_os = "macos") { "liboliviadb_dli.dylib" } else { "liboliviadb_dli.so" };

/// The directory of the shared library cargo built for this test run: in the build
/// directory of this package (the most recent one), or uplifted into the profile
/// directory.
fn lib_dir() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for d in exe.ancestors() {
        let mut cands = vec![d.join(LIB)];
        if let Ok(rd) = std::fs::read_dir(d.join("build").join("oliviadb-dli-lib")) {
            cands.extend(rd.filter_map(|e| e.ok()).map(|e| e.path().join("out").join(LIB)));
        }
        for c in cands {
            if let Ok(m) = std::fs::metadata(&c).and_then(|m| m.modified())
                && best.as_ref().is_none_or(|b| m > b.0)
            {
                best = Some((m, c.parent().unwrap().to_path_buf()));
            }
        }
    }
    best.unwrap_or_else(|| {
        // cargo test does not build a library that has no rlib to link into the test.
        panic!("{LIB} not found near {}: build it first (cargo build --release -p oliviadb-dli-lib)", exe.display())
    })
    .1
}

fn compile(src: &str, out: &Path) -> bool {
    let crate_dir = Path::new(oliviadb_dli_ffi::SOURCE_DIR);
    let lib = lib_dir();
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let st = Command::new(&cc)
        .arg(crate_dir.join("tests/c").join(src))
        .arg("-I")
        .arg(crate_dir.join("include"))
        .arg("-L")
        .arg(&lib)
        .arg("-loliviadb_dli")
        .arg(format!("-Wl,-rpath,{}", lib.display()))
        .arg("-o")
        .arg(out)
        .status();
    match st {
        Ok(s) if s.success() => true,
        Ok(s) => panic!("{cc} failed for {src}: {s}"),
        Err(e) => {
            eprintln!("no C compiler ({cc}: {e}): C ABI test skipped");
            false
        }
    }
}

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-cabi-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn basic_entry_points() {
    let d = tmp("basic");
    let exe = d.join("basic");
    if !compile("basic.c", &exe) {
        return;
    }
    let out = Command::new(&exe).arg(d.join("db")).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("ok"), "{text}\n{}", String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn abi_version_2() {
    let d = tmp("v2");
    let exe = d.join("v2");
    if !compile("v2.c", &exe) {
        return;
    }
    let out = Command::new(&exe).arg(&d).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("ok"), "{text}\n{}", String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::remove_dir_all(&d);
}

/// The library is relocatable, as the release archive ships it: a program linked against a copy
/// in another directory refers to the library by a name its run path resolves (macOS: the install
/// name `@rpath/liboliviadb_dli.dylib`; Linux: the bare file name), not by the directory the
/// library was built in, and runs with only the copy present. Before the fix the macOS library's
/// install name was cargo's build path, so a program linked against the archive's copy failed
/// on every other machine with dyld's "Library not loaded:" followed by the CI build directory.
#[test]
fn relocated_copy_is_what_programs_load() {
    let d = tmp("reloc");
    let copy = d.join("lib");
    std::fs::create_dir_all(&copy).unwrap();
    std::fs::copy(lib_dir().join(LIB), copy.join(LIB)).unwrap();
    let exe = d.join("basic");
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let crate_dir = Path::new(oliviadb_dli_ffi::SOURCE_DIR);
    let st = Command::new(&cc)
        .arg(crate_dir.join("tests/c/basic.c"))
        .arg("-I")
        .arg(crate_dir.join("include"))
        .arg("-L")
        .arg(&copy)
        .arg("-loliviadb_dli")
        .arg(format!("-Wl,-rpath,{}", copy.display()))
        .arg("-o")
        .arg(&exe)
        .status();
    match st {
        Ok(s) if s.success() => {}
        Ok(s) => panic!("{cc} failed: {s}"),
        Err(e) => {
            eprintln!("no C compiler ({cc}: {e}): relocation test skipped");
            return;
        }
    }
    // What the program records for the library (otool on macOS, objdump on Linux).
    let (tool, args): (&str, &[&str]) = if cfg!(target_os = "macos") { ("otool", &["-L"]) } else { ("objdump", &["-p"]) };
    let Ok(out) = Command::new(tool).args(args).arg(&exe).output() else {
        eprintln!("no {tool}: relocation test skipped");
        return;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let refs: Vec<&str> = text.lines().filter(|l| l.contains("liboliviadb_dli")).map(str::trim).collect();
    let relocatable = refs.len() == 1
        && if cfg!(target_os = "macos") {
            refs[0].starts_with("@rpath/liboliviadb_dli.dylib ")
        } else {
            refs[0].starts_with("NEEDED") && !refs[0].contains('/')
        };
    assert!(relocatable, "the program refers to the library as {refs:?}, not by a name its run path resolves");
    let out = Command::new(&exe).arg(d.join("db")).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("ok"), "{text}\n{}", String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::remove_dir_all(&d);
}

/// Every function the header declares is exported by the built library.
#[test]
fn header_functions_are_exported() {
    let header = std::fs::read_to_string(Path::new(oliviadb_dli_ffi::SOURCE_DIR).join("include/oliviadb_dli.h")).unwrap();
    let mut declared: Vec<String> = vec![];
    for line in header.lines() {
        let l = line.trim();
        if l.starts_with("/*") || l.starts_with('*') || l.starts_with("typedef") || l.starts_with('#') {
            continue;
        }
        if let Some(i) = l.find('(') {
            let name: String = l[..i].chars().rev().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<String>().chars().rev().collect();
            if name.starts_with("oliviadb_") || name.ends_with("TDLI") {
                declared.push(name);
            }
        }
    }
    let lib = lib_dir().join(LIB);
    let out = Command::new("nm").arg(if cfg!(target_os = "macos") { "-gU" } else { "-D" }).arg(&lib).output().unwrap();
    let syms = String::from_utf8_lossy(&out.stdout);
    let missing: Vec<&String> = declared.iter().filter(|d| !syms.lines().any(|l| l.ends_with(&format!(" {d}")) || l.ends_with(&format!(" _{d}")))).collect();
    assert!(declared.len() > 20, "{declared:?}");
    assert!(missing.is_empty(), "declared in oliviadb_dli.h but not exported: {missing:?}");
}

#[test]
fn extensions_are_not_in_this_library() {
    let d = tmp("ext");
    let exe = d.join("ext");
    if !compile("ext.c", &exe) {
        return;
    }
    let out = Command::new(&exe).arg(d.join("db")).arg("0").output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("ok"), "{text}\n{}", String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::remove_dir_all(&d);
}

/// ABI version 11: an index maintenance exit routine registered from C.
#[test]
fn index_exit_from_c() {
    let d = tmp("exits");
    let exe = d.join("exits");
    if !compile("exits.c", &exe) {
        return;
    }
    let out = Command::new(&exe).arg(&d).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("ok"), "{text}\n{}", String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::remove_dir_all(&d);
}

const SRV_DBD: &str = "         DBD   NAME=SRVDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ROOT,PARENT=0,BYTES=20
         FIELD NAME=(RK,SEQ,U),BYTES=6,START=1
";
const SRV_PSB: &str = "         PCB   TYPE=DB,DBDNAME=SRVDB,PROCOPT=A,KEYLEN=8
         SENSEG NAME=ROOT,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=SRVPSB,CMPAT=YES
";

/// ABI version 10: a C program's calls through the DL/I server's local call path, in
/// both modes, against a server with EBCDIC program storage.
#[test]
fn local_call_path() {
    let exe_dir = tmp("local");
    let exe = exe_dir.join("local");
    if !compile("local.c", &exe) {
        return;
    }
    for mode in ["0", "1"] {
        // A short directory: Unix socket paths are limited to about 100 bytes.
        let d = std::env::temp_dir().join(format!("olv-cl{mode}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("lib")).unwrap();
        std::fs::write(d.join("lib/srvdb.dbd"), SRV_DBD).unwrap();
        std::fs::write(d.join("lib/srvpsb.psb"), SRV_PSB).unwrap();
        let mut cfg = oliviadb_ops::server::Config::new(d.join("store"));
        cfg.libs = vec![d.join("lib")];
        cfg.runtime = oliviadb_dli::Runtime::EBCDIC;
        cfg.local = Some(d.join("s"));
        let _srv = oliviadb_ops::server::start(&cfg).unwrap();
        let out = Command::new(&exe).arg(d.join("s")).arg(mode).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && text.contains("ok"), "mode {mode}: {text}\n{}", String::from_utf8_lossy(&out.stderr));
        let _ = std::fs::remove_dir_all(&d);
    }
    let _ = std::fs::remove_dir_all(&exe_dir);
}

/// C ABI 13: the entry called through fixed-arity prototypes (a GnuCOBOL CALL's
/// convention), with arguments past the eight argument registers.
#[test]
fn fixed_arity_callers() {
    let d = tmp("fixed");
    let exe = d.join("fixed");
    if !compile("fixed.c", &exe) {
        return;
    }
    let out = Command::new(&exe).arg(d.join("db")).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("ok"), "{text}\n{}", String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::remove_dir_all(&d);
}
