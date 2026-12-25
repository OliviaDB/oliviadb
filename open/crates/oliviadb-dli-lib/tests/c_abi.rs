// SPDX-License-Identifier: Apache-2.0
//! The C ABI from C: compile the C programs in tests/c against the shared library and
//! run them. Skipped (with a message) when no C compiler is available.

use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "../../oliviadb-dli-ffi/tests/fresh/mod.rs"]
mod fresh;

const LIB: &str = if cfg!(windows) {
    "oliviadb_dli.dll"
} else if cfg!(target_os = "macos") {
    "liboliviadb_dli.dylib"
} else {
    "liboliviadb_dli.so"
};
const IMPORT_LIB: &str = "oliviadb_dli.dll.lib";

/// The directory of the shared library cargo built for this test run: in the build
/// directory of this package (the most recent one), or uplifted into the profile
/// directory.
fn lib_dir() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for d in exe.ancestors() {
        let mut cands = vec![d.join(LIB), d.join("deps").join(LIB)];
        if let Ok(rd) = std::fs::read_dir(d.join("build").join("oliviadb-dli-lib")) {
            cands.extend(rd.filter_map(|e| e.ok()).map(|e| e.path().join("out").join(LIB)));
        }
        for c in cands {
            if (!cfg!(all(windows, target_env = "msvc")) || c.with_file_name(IMPORT_LIB).is_file())
                && let Ok(m) = std::fs::metadata(&c).and_then(|m| m.modified())
                && best.as_ref().is_none_or(|b| m > b.0)
            {
                best = Some((m, c.parent().unwrap().to_path_buf()));
            }
        }
    }
    let dir = best
        .unwrap_or_else(|| {
            // cargo test does not build a library that has no rlib to link into the test.
            panic!("{LIB} not found near {}: build it first (cargo build --release -p oliviadb-dli-lib)", exe.display())
        })
        .1;
    fresh::check(&dir.join(LIB), "oliviadb-dli-lib");
    dir
}

fn compile(src: &str, out: &Path) -> bool {
    compile_with(src, out, &lib_dir())
}

fn compile_with(src: &str, out: &Path, lib: &Path) -> bool {
    let crate_dir = Path::new(oliviadb_dli_ffi::SOURCE_DIR);
    let msvc = cfg!(all(windows, target_env = "msvc"));
    let cc = std::env::var("CC").unwrap_or_else(|_| if msvc { "cl" } else { "cc" }.into());
    let mut command = Command::new(&cc);
    command.current_dir(out.parent().unwrap());
    if msvc {
        command
            .args(["/nologo", "/std:c11", "/I"])
            .arg(crate_dir.join("include"))
            .arg(crate_dir.join("tests/c").join(src))
            .arg(format!("/Fe{}", out.display()))
            .arg("/link")
            .arg(lib.join(IMPORT_LIB));
    } else {
        command.arg(crate_dir.join("tests/c").join(src)).arg("-I").arg(crate_dir.join("include"));
        if cfg!(windows) {
            command.arg(lib.join(LIB));
        } else {
            command.arg("-L").arg(lib).arg("-loliviadb_dli").arg(format!("-Wl,-rpath,{}", lib.display()));
        }
        command.arg("-o").arg(out);
    }
    match command.status() {
        Ok(s) if s.success() => {
            if cfg!(windows) {
                // The Windows loader searches the application's directory for the DLL.
                let beside_exe = out.with_file_name(LIB);
                if lib.join(LIB) != beside_exe {
                    std::fs::copy(lib.join(LIB), beside_exe).unwrap();
                }
            }
            true
        }
        Ok(s) => panic!("{cc} failed for {src}: {s}"),
        Err(e) if cfg!(windows) && std::env::var_os("CI").is_some() => panic!("{cc}: {e}"),
        Err(e) => {
            eprintln!("no C compiler ({cc}: {e}): C ABI test skipped");
            false
        }
    }
}

fn executable(dir: &Path, name: &str) -> PathBuf {
    dir.join(name).with_extension(std::env::consts::EXE_EXTENSION)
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
    let exe = executable(&d, "basic");
    if !compile("basic.c", &exe) {
        return;
    }
    let out = Command::new(&exe).arg(d.join("db")).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("ok"), "{text}\n{}", String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_path_insert_stores_every_level() {
    let d = tmp("path");
    let exe = executable(&d, "path_insert");
    if !compile("path_insert.c", &exe) {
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
    let exe = executable(&d, "v2");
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
    let original = lib_dir();
    std::fs::copy(original.join(LIB), copy.join(LIB)).unwrap();
    if cfg!(all(windows, target_env = "msvc")) {
        std::fs::copy(original.join(IMPORT_LIB), copy.join(IMPORT_LIB)).unwrap();
    }
    let exe = executable(if cfg!(windows) { &copy } else { &d }, "basic");
    if !compile_with("basic.c", &exe, &copy) {
        return;
    }
    check_library_reference(&exe);
    let out = Command::new(&exe).arg(d.join("db")).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("ok"), "{text}\n{}", String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::remove_dir_all(&d);
}

fn check_library_reference(exe: &Path) {
    if cfg!(all(windows, target_env = "msvc")) {
        let out = Command::new("dumpbin").arg("/dependents").arg(exe).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        let deps = String::from_utf8_lossy(&out.stdout);
        assert!(deps.lines().any(|l| l.trim().eq_ignore_ascii_case(LIB)), "{deps}");
        return;
    }
    // What the program records for the library (otool on macOS, objdump on Linux).
    let (tool, args): (&str, &[&str]) = if cfg!(target_os = "macos") { ("otool", &["-L"]) } else { ("objdump", &["-p"]) };
    let Ok(out) = Command::new(tool).args(args).arg(exe).output() else {
        eprintln!("no {tool}: relocation test skipped");
        return;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let refs: Vec<&str> = text.lines().filter(|l| l.contains(LIB)).map(str::trim).collect();
    let relocatable = refs.len() == 1
        && if cfg!(target_os = "macos") {
            refs[0].starts_with("@rpath/liboliviadb_dli.dylib ")
        } else if cfg!(windows) {
            refs[0].strip_prefix("DLL Name:").is_some_and(|name| name.trim().eq_ignore_ascii_case(LIB))
        } else {
            refs[0].starts_with("NEEDED") && !refs[0].contains('/')
        };
    assert!(relocatable, "the program refers to the library as {refs:?}, not by a name its loader resolves");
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
    let missing = missing_exports(&lib, &declared);
    assert!(declared.len() > 20, "{declared:?}");
    assert!(missing.is_empty(), "declared in oliviadb_dli.h but not exported: {missing:?}");
}

#[cfg(unix)]
fn missing_exports<'a>(lib: &Path, declared: &'a [String]) -> Vec<&'a String> {
    let out = Command::new("nm").arg(if cfg!(target_os = "macos") { "-gU" } else { "-D" }).arg(lib).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let syms = String::from_utf8_lossy(&out.stdout);
    declared.iter().filter(|d| !syms.lines().any(|l| l.ends_with(&format!(" {d}")) || l.ends_with(&format!(" _{d}")))).collect()
}

#[cfg(windows)]
fn missing_exports<'a>(lib: &Path, declared: &'a [String]) -> Vec<&'a String> {
    use std::ffi::{CString, c_char, c_void};
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryW(path: *const u16) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
        fn FreeLibrary(module: *mut c_void) -> i32;
    }
    let path: Vec<u16> = lib.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: path is a NUL-terminated UTF-16 string for the library just built.
    let module = unsafe { LoadLibraryW(path.as_ptr()) };
    assert!(!module.is_null(), "{}: {}", lib.display(), std::io::Error::last_os_error());
    let missing = declared
        .iter()
        .filter(|name| {
            let name = CString::new(name.as_str()).unwrap();
            // SAFETY: module is live and name is NUL-terminated.
            unsafe { GetProcAddress(module, name.as_ptr()).is_null() }
        })
        .collect();
    // SAFETY: release the one reference returned by LoadLibraryW.
    unsafe { FreeLibrary(module) };
    missing
}

#[test]
fn extensions_are_not_in_this_library() {
    let d = tmp("ext");
    let exe = executable(&d, "ext");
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
    let exe = executable(&d, "exits");
    if !compile("exits.c", &exe) {
        return;
    }
    let out = Command::new(&exe).arg(&d).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("ok"), "{text}\n{}", String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::remove_dir_all(&d);
}

#[cfg(unix)]
const SRV_DBD: &str = "         DBD   NAME=SRVDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ROOT,PARENT=0,BYTES=20
         FIELD NAME=(RK,SEQ,U),BYTES=6,START=1
";
#[cfg(unix)]
const SRV_PSB: &str = "         PCB   TYPE=DB,DBDNAME=SRVDB,PROCOPT=A,KEYLEN=8
         SENSEG NAME=ROOT,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=SRVPSB,CMPAT=YES
";

/// ABI version 10: a C program's calls through the DL/I server's local call path, in
/// both modes, against a server with EBCDIC program storage.
// The local call path requires shared memory and a Unix socket.
#[cfg(unix)]
#[test]
fn local_call_path() {
    let exe_dir = tmp("local");
    let exe = executable(&exe_dir, "local");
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
    let exe = executable(&d, "fixed");
    if !compile("fixed.c", &exe) {
        return;
    }
    let out = Command::new(&exe).arg(d.join("db")).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("ok"), "{text}\n{}", String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::remove_dir_all(&d);
}

/// The arguments a call only reads may be in read-only storage, as a COBOL literal is, and are
/// not read past their documented lengths (literals.c says which they are and where it says so).
#[cfg(unix)]
#[test]
fn arguments_that_are_only_read_may_be_literals() {
    let d = tmp("literals");
    let exe = executable(&d, "literals");
    if !compile("literals.c", &exe) {
        return;
    }
    let out = Command::new(&exe).arg(d.join("db")).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("ok"), "{}: {text}\n{}", out.status, String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::remove_dir_all(&d);
}

/// gcobol's calls: lowercase entry names and the argument count in libgcobol's
/// `__gg__call_parameter_count`, stood in for by a C program that exports the variable.
#[cfg(target_os = "linux")]
#[test]
fn gcobol_calls_need_no_argument_count() {
    let d = tmp("gcobol");
    let exe = executable(&d, "gcobol");
    let crate_dir = Path::new(oliviadb_dli_ffi::SOURCE_DIR);
    let lib = lib_dir();
    let st = Command::new(std::env::var("CC").unwrap_or_else(|_| "cc".into()))
        .arg("-rdynamic")
        .arg(crate_dir.join("tests/c/gcobol_calls.c"))
        .arg("-I")
        .arg(crate_dir.join("include"))
        .arg("-L")
        .arg(&lib)
        .arg("-loliviadb_dli")
        .arg(format!("-Wl,-rpath,{}", lib.display()))
        .arg("-o")
        .arg(&exe)
        .status();
    let Ok(st) = st else {
        eprintln!("no C compiler: test skipped");
        return;
    };
    assert!(st.success(), "cc failed for gcobol_calls.c");
    let out = Command::new(&exe).arg(d.join("db")).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("ok"), "{:?}: {text}\n{}", out.status, String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::remove_dir_all(&d);
}

/// A GnuCOBOL program calls CBLTDLI and CEETDLI with no argument count first: the library takes
/// the count of each `CALL` from the COBOL run time (`cob_get_num_params`, found with dlsym), and
/// the program gets the statuses it gets with the count first (IMS's optional parmcount). Before
/// the library asked the COBOL run time, a call with no count was read to the first NULL
/// pointer, which a COBOL `CALL` does not pass: the arguments were wrong and every call failed.
/// Expected statuses are IMS's (Messages and Codes, Volume 4, "DL/I status codes": blank for a
/// successful call, GE segment not found, GB end of the database). Skipped without `cobc`
/// (docs-snippets, CI's quickstart job, runs a GnuCOBOL program on every platform).
#[test]
fn gnucobol_calls_need_no_argument_count() {
    let Ok(v) = Command::new("cobc").arg("--version").output() else {
        eprintln!("no GnuCOBOL (cobc): test skipped");
        return;
    };
    if !v.status.success() {
        return;
    }
    let crate_dir = Path::new(oliviadb_dli_ffi::SOURCE_DIR);
    let lib = lib_dir();
    let want = "ISRT   \nISRT   \nISRT   \nGU      K002second          \nGU   GE\nGU      K002second          \nGN      K003third           \nGN   GB\nDLET   \nGU   GE\n";
    // Units of work backed out and gone on from in one process (OliviaDB/oliviadb#663): an ISRT
    // that is backed out is not found by the GU after it (GE), a later unit's ISRT is accepted
    // (blank status), and what it inserted is read back.
    let backout = "ISRT   \nGU   GE\nISRT   \nISRT   \nGU      K003third           \n";
    // RETURN-CODE after calls that end in GE (OliviaDB/oliviadb#665): IMS's COBOL interface
    // routine does not return the status as its result (Application Programming, IMS 15.1,
    // chapter 11, C language example note 8), so a GnuCOBOL program's RETURN-CODE stays 0.
    let retcode = "GU GE RC +000000000\nGU GE RC +000000000\n";
    for (variant, want) in [("nocount", want), ("withcount", want), ("backout", backout), ("retcode", retcode), ("reschedule", "ISRT   \nISRT   \nISRT   \n")] {
        let d = tmp(variant);
        let exe = executable(&d, "prog");
        let st = Command::new("cobc")
            .current_dir(&d)
            .arg("-x")
            .arg("-o")
            .arg(&exe)
            .arg(crate_dir.join("tests/c/cobol_host.c"))
            .arg(crate_dir.join(format!("tests/cobol/{variant}.cbl")))
            .arg("-I")
            .arg(crate_dir.join("include"))
            .arg("-L")
            .arg(&lib)
            .arg("-loliviadb_dli")
            .arg("-Q")
            .arg(format!("-Wl,-rpath,{}", lib.display()))
            .status()
            .unwrap();
        assert!(st.success(), "cobc failed for {variant}");
        let out = Command::new(&exe).arg(d.join("db")).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{variant}: {text}\n{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(text, want, "{variant}");
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// IMS operational scenarios (OliviaDB/oliviadb#370) through the C ABI: the same scenarios as
/// the engine's `ops_scenarios` tests and the Python and Java bindings, with the times printed
/// (`cargo test --release -p oliviadb-dli-lib --test c_abi ops_scenarios -- --nocapture`).
#[test]
fn ops_scenarios() {
    let d = tmp("ops");
    let exe = executable(&d, "ops_scenarios");
    if !compile("ops_scenarios.c", &exe) {
        return;
    }
    let out = Command::new(&exe).arg(d.join("db")).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    println!("{text}");
    assert!(out.status.success() && text.contains("ok") && !text.contains("FAIL"), "{text}\n{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(text.matches("scenario ").count(), 6, "{text}");
    let _ = std::fs::remove_dir_all(&d);
}
