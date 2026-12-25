// SPDX-License-Identifier: Apache-2.0
//! The JNI binding's `callLayout` (C ABI 16, `oliviadb_call_layout`; spec/dli-programs.md 3.5):
//! tests/java/LayoutJ.java, the program of oliviadb-dli-ffi's tests/c/layout.c through the
//! JNI binding, runs in a JVM in process and in client mode against an oliviadb-server, and
//! leaves the same store either way: the first two inserts record layout 1 in their version
//! headers (spec/schema.md 4.3), the third none, and the registry holds the layout with the
//! copybook's text (4.2). javac and java come from JAVA_HOME or PATH; without them the test
//! says so and is skipped, unless OLIVIADB_REQUIRE_CLIENTS=1.

// Client mode here listens on a Unix socket and loads the .so/.dylib: Unix only (on Windows
// the JNI library is not built or tested yet; docs/platforms.md).
#![cfg(unix)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;

#[path = "../../oliviadb-dli-ffi/tests/fresh/mod.rs"]
mod fresh;

const JNI: &str = if cfg!(target_os = "macos") { "liboliviadb_dli_jni.dylib" } else { "liboliviadb_dli_jni.so" };
const KEY: &str = "k-prog";

fn java_tool(name: &str) -> PathBuf {
    match std::env::var("JAVA_HOME") {
        Ok(h) if !h.is_empty() => Path::new(&h).join("bin").join(name),
        _ => PathBuf::from(name),
    }
}

/// The newest JNI library near the test executable (cargo builds the package's cdylib with
/// its tests; in the target directory or in its build directory).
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

fn ok(o: &Output, what: &str) {
    assert!(o.status.success(), "{what}: {}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}

/// LayoutJ compiled into `out`; None (skipped) without javac.
fn compile(out: &Path) -> Option<()> {
    if !Command::new(java_tool("javac")).arg("-version").output().is_ok_and(|o| o.status.success()) {
        assert!(std::env::var("OLIVIADB_REQUIRE_CLIENTS").as_deref() != Ok("1"), "OLIVIADB_REQUIRE_CLIENTS=1 and no javac (JAVA_HOME or PATH)");
        eprintln!("not found: javac (JAVA_HOME or PATH): the JNI binding's callLayout is NOT tested");
        return None;
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/java");
    let o = Command::new(java_tool("javac"))
        .args(["--release", "17", "-Xlint:none", "-d"])
        .arg(out)
        .arg(src.join("LayoutJ.java"))
        .arg(src.join("com/oliviadb/dli/jni/Native.java"))
        .output()
        .unwrap();
    ok(&o, "javac");
    Some(())
}

fn java(classes: &Path, store: &Path, server: Option<&Path>) -> Output {
    let mut c = Command::new(java_tool("java"));
    c.arg(format!("-Doliviadb.jni={}", jni_lib().display())).arg("-cp").arg(classes).arg("LayoutJ").arg(store);
    match server {
        Some(sock) => c.env("OLIVIADB_DLI_SERVER", format!("unix:{}", sock.display())).env("OLIVIADB_DLI_KEY", KEY),
        None => c.env_remove("OLIVIADB_DLI_SERVER"),
    };
    c.output().unwrap()
}

/// The DBD and PSB sources of LayoutJ.java (its string constants that hold a DBD or PSBGEN).
fn sources() -> Vec<String> {
    let text = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/java/LayoutJ.java")).unwrap();
    let mut out = vec![];
    for decl in text.split("static final String ").skip(1) {
        let body = &decl[..decl.find(';').unwrap()];
        let mut s = String::new();
        let mut inside = false;
        let mut chars = body.chars();
        while let Some(c) = chars.next() {
            match (inside, c) {
                (false, '"') => inside = true,
                (true, '"') => inside = false,
                (true, '\\') => match chars.next() {
                    Some('n') => s.push('\n'),
                    Some(o) => s.push(o),
                    None => {}
                },
                (true, c) => s.push(c),
                _ => {}
            }
        }
        if s.lines().any(|l| l.split_whitespace().any(|w| w == "DBD" || w == "PSBGEN")) {
            out.push(s);
        }
    }
    assert_eq!(out.len(), 2);
    out
}

/// An oliviadb-server with the DL/I programs interface on a Unix socket, its library the
/// program's DBD and PSB, its store under `dir`.
fn server(dir: &Path) -> (tokio::runtime::Runtime, Arc<oliviadb_server::App>, PathBuf) {
    let lib = dir.join("library");
    std::fs::create_dir_all(&lib).unwrap();
    let mut psbs = vec![];
    for (i, src) in sources().iter().enumerate() {
        let psb = src.contains("PSBGEN");
        if psb {
            psbs.push(oliviadb_dli::psb::Psb::parse(src).unwrap().name);
        }
        std::fs::write(lib.join(format!("m{i}.{}", if psb { "psb" } else { "dbd" })), src).unwrap();
    }
    let mut grants = HashMap::new();
    grants.insert("prog".to_string(), psbs);
    let cfg = oliviadb_server::dli::DliConfig {
        store: dir.join("store"),
        store_name: "store".into(),
        library: lib,
        databases: vec![],
        runtime: oliviadb_dli::Runtime::ASCII_BE,
        tenant_views: vec![],
        views: vec![],
        randomizers: vec![],
        mapping: None,
        programs: Some(oliviadb_server::dli_programs::ProgramsConfig { unix: None, lock_timeout: None, grants, ..Default::default() }),
    };
    let dli = oliviadb_server::dli::Dli::open(&cfg).unwrap();
    let mem = Arc::new(oliviadb_memory::Memory::open(oliviadb_memory::Config::new(dir.join("mem"), oliviadb_testkit::key("master-4"))).unwrap());
    let id = oliviadb_mcp::Identity {
        tenant: "t".into(),
        principal: "prog".into(),
        teams: vec![],
        profiles: vec![oliviadb_mcp::Profile::Read, oliviadb_mcp::Profile::Memory],
    };
    let keys = vec![oliviadb_server::auth::ApiKey {
        id: None,
        expires_ms: None,
        sha256: oliviadb_server::auth::sha256(KEY.as_bytes()),
        identity: id,
        attrs: HashMap::new(),
        act_for: vec![],
    }];
    let mut app = oliviadb_server::App::new(
        oliviadb_mcp::Core::new(mem),
        oliviadb_server::auth::AuthConfig { jwt: None, api_keys: keys },
        Arc::new(oliviadb_server::MemoryOnly),
    );
    app.dli = Some(Arc::new(dli));
    let app = Arc::new(app);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let sock = dir.join("s");
    let _ = std::fs::remove_file(&sock);
    let l = rt.block_on(async { tokio::net::UnixListener::bind(&sock) }).unwrap();
    rt.spawn(oliviadb_server::wire::serve_unix(app.clone(), l, oliviadb_server::wire::Limits::default()));
    (rt, app, sock)
}

/// What LayoutJ leaves in database LAYDB (spec/schema.md 4.3: version header flags 1 and the
/// layout's number, or flags 0 without one; 4.2: the registry's layout and its source text).
fn layout_store(sys: &mut oliviadb_dli::System) {
    let st = sys.store("LAYDB").unwrap();
    let mut it = sys.db_at(st.db_ix).iter(u64::MAX);
    it.seek(&st.prefix()).unwrap();
    let mut got = vec![];
    while it.valid() && it.key().starts_with(&st.prefix()) {
        got.push(it.value().to_vec());
        it.next().unwrap();
    }
    let want: Vec<Vec<u8>> = [(&[1u8, 1][..], "A00001100       "), (&[1, 1], "A00002200       "), (&[0], "A00003300       ")]
        .iter()
        .map(|(h, d)| [*h, d.as_bytes()].concat())
        .collect();
    assert_eq!(got, want);
    let copybook = "       01 ACCT-REC.\n          05 ACCTNO PIC X(6).\n          05 BAL    PIC X(10).\n";
    let all = sys.layouts(u64::MAX).unwrap();
    assert_eq!(all.len(), 1);
    let s = &all[0].1.sources[0];
    assert_eq!((s.kind.as_str(), s.name.as_str(), s.digest.clone()), ("copybook", "ACCTREC", Some(oliviadb_core::layout::text_digest(copybook))));
    assert_eq!(sys.layout_source_text(all[0].0, s.digest.as_deref().unwrap(), u64::MAX).unwrap().as_deref(), Some(copybook));
}

#[test]
fn call_layout_through_jni_in_process_and_in_client_mode() {
    let d = std::env::temp_dir().join(format!("oliviadb-jni-calllayout-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let classes = d.join("classes");
    if compile(&classes).is_none() {
        return;
    }
    let local = d.join("local");
    ok(&java(&classes, &local, None), "LayoutJ in process");
    let mut sys = oliviadb_dli::System::open(oliviadb_core::vfs::OsVfs::arc(), local.to_str().unwrap(), oliviadb_core::Options::default()).unwrap();
    sys.define_dbd(&sources()[0]).unwrap();
    layout_store(&mut sys);
    drop(sys);
    let (rt, app, sock) = server(&d.join("srv"));
    ok(&java(&classes, &d.join("unused"), Some(&sock)), "LayoutJ in client mode");
    app.dli.as_ref().unwrap().engine().with_system(layout_store);
    drop(app);
    rt.shutdown_timeout(std::time::Duration::from_secs(10));
    let _ = std::fs::remove_dir_all(&d);
}
