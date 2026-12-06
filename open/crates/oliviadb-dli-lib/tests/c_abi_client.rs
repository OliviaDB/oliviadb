// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! C ABI 14, client mode: the C programs of tests/c run unchanged against an oliviadb-server
//! that holds the store (spec/dli-programs.md, sections 2 and 5), with OLIVIADB_DLI_SERVER and
//! OLIVIADB_DLI_KEY in their environment; the server's library holds the definitions each
//! program defines (taken from the program's own source text, so the source hashes agree).
//! Programs that use local engine functions (exits, randomizers, data sets, mapping) are
//! not run here: in client mode those functions fail by design. client.c tests what client
//! mode adds. Skipped (with a message) without a C compiler.

// The server listens on a Unix socket: Unix only.
#![cfg(unix)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

const LIB: &str = if cfg!(target_os = "macos") { "liboliviadb_dli.dylib" } else { "liboliviadb_dli.so" };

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
    best.unwrap_or_else(|| panic!("{LIB} not found near {}: build it first (cargo build --release -p oliviadb-dli-lib)", exe.display())).1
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

/// The definitions a C program defines: its `static const char *NAME = "..." "...";`
/// string constants that are DBDGEN or PSBGEN source, as the C compiler joins them.
fn c_sources(file: &str) -> Vec<String> {
    let text = std::fs::read_to_string(Path::new(oliviadb_dli_ffi::SOURCE_DIR).join("tests/c").join(file)).unwrap();
    let mut out = vec![];
    for part in text.split("static const char *").skip(1) {
        let Some(eq) = part.find('=') else { continue };
        let body = &part[eq + 1..part.find(';').unwrap()];
        let mut s = String::new();
        let mut chars = body.chars();
        let mut inside = false;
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
    out
}

/// A server for one program: its library holds `sources` (one file each), the principal
/// `prog` may schedule every PSB of it, programs on the Unix socket `sock`.
struct Server {
    rt: Option<tokio::runtime::Runtime>,
    dir: PathBuf,
    sources: Vec<String>,
    /// Also the native protocol over TLS on TCP, with this certificate and key (PEM).
    tls: Option<(String, String)>,
    tcp: Option<std::net::SocketAddr>,
    app: Option<Arc<oliviadb_server::App>>,
    /// The server's `dli.randomizers`.
    randomizers: Vec<(String, PathBuf)>,
}

const KEY: &str = "k-prog";

impl Server {
    fn start(dir: &Path, sources: &[String]) -> Server {
        Server::start_with(dir, sources, None)
    }

    fn start_with(dir: &Path, sources: &[String], tls: Option<(String, String)>) -> Server {
        let mut s = Server { rt: None, dir: dir.to_path_buf(), sources: sources.to_vec(), tls, tcp: None, app: None, randomizers: vec![] };
        s.restart();
        s
    }

    fn sock(&self) -> PathBuf {
        self.dir.join("s")
    }

    fn restart(&mut self) {
        let lib = self.dir.join("library");
        std::fs::create_dir_all(&lib).unwrap();
        let mut psbs = vec![];
        for (i, src) in self.sources.iter().enumerate() {
            let psb = src.lines().any(|l| l.split_whitespace().any(|w| w == "PSBGEN"));
            if psb {
                psbs.push(oliviadb_dli::psb::Psb::parse(src).unwrap().name);
            }
            std::fs::write(lib.join(format!("m{i}.{}", if psb { "psb" } else { "dbd" })), src).unwrap();
        }
        let mut grants = HashMap::new();
        grants.insert("prog".to_string(), psbs);
        let cfg = oliviadb_server::dli::DliConfig {
            store: self.dir.join("store"),
            store_name: "store".into(),
            library: lib,
            databases: vec![],
            runtime: oliviadb_dli::Runtime::ASCII_BE,
            views: vec![],
            randomizers: self.randomizers.clone(),
            programs: Some(oliviadb_server::dli_programs::ProgramsConfig { unix: None, lock_timeout: None, grants }),
        };
        let dli = oliviadb_server::dli::Dli::open(&cfg).unwrap();
        let mem = Arc::new(oliviadb_memory::Memory::open(oliviadb_memory::Config::new(self.dir.join("mem"), oliviadb_testkit::key("master-4"))).unwrap());
        let id = oliviadb_mcp::Identity { tenant: "t".into(), principal: "prog".into(), teams: vec![], profiles: vec![oliviadb_mcp::Profile::Read] };
        let keys = vec![oliviadb_server::auth::ApiKey {
            id: None,
            expires_ms: None,
            sha256: oliviadb_server::auth::sha256(KEY.as_bytes()),
            identity: id,
            attrs: HashMap::new(),
        }];
        let mut app = oliviadb_server::App::new(
            oliviadb_mcp::Core::new(mem),
            oliviadb_server::auth::AuthConfig { jwt: None, api_keys: keys },
            Arc::new(oliviadb_server::MemoryOnly),
        );
        app.dli = Some(Arc::new(dli));
        let app = Arc::new(app);
        self.app = Some(app.clone());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _ = std::fs::remove_file(self.sock());
        let l = rt.block_on(async { tokio::net::UnixListener::bind(self.sock()) }).unwrap();
        rt.spawn(oliviadb_server::wire::serve_unix(app.clone(), l, oliviadb_server::wire::Limits::default()));
        if let Some((cert, key)) = &self.tls {
            let cfg = oliviadb_server::tls_config(cert.as_bytes(), key.as_bytes()).unwrap();
            let l = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
            self.tcp = Some(l.local_addr().unwrap());
            rt.spawn(oliviadb_server::wire::serve(app, l, Some(cfg), oliviadb_server::wire::Limits::default(), false));
        }
        self.rt = Some(rt);
    }

    /// The server goes away: its connections end, the store is closed.
    fn stop(&mut self) {
        self.app = None;
        if let Some(rt) = self.rt.take() {
            rt.shutdown_timeout(std::time::Duration::from_secs(10));
        }
    }
}

fn tmp(tag: &str) -> PathBuf {
    // Short: Unix socket paths are limited to about 100 bytes.
    let d = std::env::temp_dir().join(format!("olv-cc-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Run a C program of tests/c unchanged in client mode.
fn unchanged(file: &str, tag: &str) {
    unchanged_with(file, tag, vec![]);
}

fn unchanged_with(file: &str, tag: &str, randomizers: Vec<(String, PathBuf)>) {
    let d = tmp(tag);
    let exe = d.join("prog");
    if !compile(file, &exe) {
        return;
    }
    let mut srv = Server { rt: None, dir: d.clone(), sources: c_sources(file), tls: None, tcp: None, app: None, randomizers };
    srv.restart();
    let out = Command::new(&exe)
        .arg(d.join("unused"))
        .env("OLIVIADB_DLI_SERVER", format!("unix:{}", srv.sock().display()))
        .env("OLIVIADB_DLI_KEY", KEY)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("ok"), "{file}: {text}\n{}", String::from_utf8_lossy(&out.stderr));
    // Nothing was stored where the program named its store.
    assert!(!d.join("unused").exists());
    drop(srv);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn basic_c_in_client_mode() {
    unchanged("basic.c", "basic");
}

/// An HDAM database whose randomizing module only the server registers (its
/// `dli.randomizers`): the client schedules and calls without it. Before, scheduling failed
/// in the client's copy of the library, naming the module.
#[test]
fn hdam_c_in_client_mode() {
    unchanged_with("hdam.c", "hdam", vec![("DFSHDC40".into(), PathBuf::from("OLVHASH1"))]);
}

#[test]
fn fixed_c_in_client_mode() {
    unchanged("fixed.c", "fixed");
}

/// GN calls the server runs ahead of the program (spec/dli-programs.md 3.6): a sweep, the
/// program's own updates between its GNs, another program's update read only once
/// committed (read_ahead.c says where each expectation comes from).
#[test]
fn read_ahead_c_in_client_mode() {
    unchanged("read_ahead.c", "read_ahead");
}

/// What client mode adds: oliviadb_connect, the library check, refused local functions,
/// OLIVIADB_LOST when the server goes away, oliviadb_outcome after it is back.
#[test]
fn client_mode() {
    let d = tmp("client");
    let exe = d.join("client");
    if !compile("client.c", &exe) {
        return;
    }
    let mut srv = Server::start(&d, &c_sources("client.c")[..2]);
    let mut child = Command::new(&exe)
        .arg(format!("unix:{}", srv.sock().display()))
        .arg(KEY)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut stdin = child.stdin.take().unwrap();
    let mut seen = String::new();
    let mut line = String::new();
    loop {
        line.clear();
        if out.read_line(&mut line).unwrap() == 0 {
            break;
        }
        seen.push_str(&line);
        match line.trim() {
            "STOP?" => {
                srv.stop();
                stdin.write_all(b"go\n").unwrap();
            }
            "STARTED?" => {
                srv.restart();
                stdin.write_all(b"go\n").unwrap();
            }
            _ => {}
        }
    }
    let st = child.wait().unwrap();
    let mut err = String::new();
    let _ = std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut err);
    assert!(st.success() && seen.contains("ok"), "{seen}\n{err}");
    srv.stop();
    let _ = std::fs::remove_dir_all(&d);
}

/// basic.c over TLS on TCP (`host:port`): the CA file and the server name; a CA that did not
/// sign the server's certificate fails the open.
#[test]
fn basic_c_over_tls() {
    let d = tmp("tls");
    let exe = d.join("prog");
    if !compile("basic.c", &exe) {
        return;
    }
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let srv = Server::start_with(&d, &c_sources("basic.c"), Some((cert.cert.pem(), cert.signing_key.serialize_pem())));
    std::fs::write(d.join("ca.pem"), cert.cert.pem()).unwrap();
    let other = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    std::fs::write(d.join("wrong.pem"), other.cert.pem()).unwrap();
    let out = Command::new(&exe)
        .arg(d.join("unused"))
        .env("OLIVIADB_DLI_SERVER", srv.tcp.unwrap().to_string())
        .env("OLIVIADB_DLI_SERVER_NAME", "localhost")
        .env("OLIVIADB_DLI_CA_FILE", d.join("ca.pem"))
        .env("OLIVIADB_DLI_KEY", KEY)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("ok"), "{text}\n{}", String::from_utf8_lossy(&out.stderr));
    // A CA that did not sign it: the open fails, naming TLS; nothing is opened locally.
    let probe = d.join("connect");
    assert!(compile("connect.c", &probe));
    let out = Command::new(&probe)
        .arg(d.join("unused"))
        .env("OLIVIADB_DLI_SERVER", srv.tcp.unwrap().to_string())
        .env("OLIVIADB_DLI_SERVER_NAME", "localhost")
        .env("OLIVIADB_DLI_CA_FILE", d.join("wrong.pem"))
        .env("OLIVIADB_DLI_KEY", KEY)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(!out.status.success() && text.starts_with("refused: ") && text.contains("TLS"), "{text}");
    assert!(!d.join("unused").exists());
    drop(srv);
    let _ = std::fs::remove_dir_all(&d);
}

/// A client killed in the middle of a unit of work (spec/dli-programs.md, section 5): its
/// connection ends, the server backs it out and releases its lock; a program waiting for the
/// record gets it, with its committed data.
#[test]
fn a_killed_client_is_backed_out() {
    let d = tmp("kill");
    let exe = d.join("hold");
    if !compile("hold.c", &exe) {
        return;
    }
    let srv = Server::start(&d, &c_sources("client.c")[..2]);
    let env = |c: &mut Command| {
        c.env("OLIVIADB_DLI_SERVER", format!("unix:{}", srv.sock().display())).env("OLIVIADB_DLI_KEY", KEY);
    };
    let waits = || srv.app.as_ref().unwrap().dli.as_ref().unwrap().engine().read_system(|s| s.locks().waits_seen());
    // K001 committed as AAAAAAAA.
    load_k001(&d, &srv);
    // A holder changes K001 and is killed before its commit point.
    let mut c = Command::new(&exe);
    env(&mut c);
    let mut holder = c.args(["hold", "K001", "ZZZZZZZZ"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut out = BufReader::new(holder.stdout.take().unwrap());
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "HELD", "{line}");
    // A reader waits for the record...
    let before = waits();
    let mut c = Command::new(&exe);
    env(&mut c);
    let reader = c.args(["read", "K001"]).stdout(Stdio::piped()).spawn().unwrap();
    let t0 = std::time::Instant::now();
    while waits() == before {
        assert!(t0.elapsed() < std::time::Duration::from_secs(30), "the reader did not wait");
        std::thread::yield_now();
    }
    // ... until the holder is killed: then it reads the committed data.
    holder.kill().unwrap();
    holder.wait().unwrap();
    // The reader's answer within 30 seconds (a reader never answered fails the test).
    let mut reader = reader;
    let t0 = std::time::Instant::now();
    while reader.try_wait().unwrap().is_none() {
        if t0.elapsed() > std::time::Duration::from_secs(30) {
            let _ = reader.kill();
            panic!("the reader was not answered after the holder was killed");
        }
        std::thread::yield_now();
    }
    let r = reader.wait_with_output().unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stdout));
    assert_eq!(String::from_utf8_lossy(&r.stdout).trim(), "K001AAAAAAAA");
    drop(srv);
    let _ = std::fs::remove_dir_all(&d);
}

/// Insert K001 (data AAAAAAAA) into client.c's database through the server, and commit.
fn load_k001(d: &Path, srv: &Server) {
    let exe = d.join("load");
    std::fs::write(
        d.join("load.c"),
        "#include \"oliviadb_dli.h\"\n#include <stdio.h>\nint main(void) {\n\
         oliviadb_system *s = oliviadb_open(\"unused\", 1);\n\
         oliviadb_program *p = s ? oliviadb_schedule(s, \"CLIPSB\", OLIVIADB_RUNTIME_ASCII_BE) : 0;\n\
         if (!p) { printf(\"FAIL %s\\n\", oliviadb_last_error()); return 1; }\n\
         oliviadb_set_current(p);\n\
         char isrt[] = \"ISRT\", root[] = \"ROOT     \", io[] = \"K001AAAAAAAA\";\n\
         if (CBLTDLI(isrt, oliviadb_pcb_address(p, 1), io, root, NULL) != 0) { printf(\"FAIL ISRT\\n\"); return 1; }\n\
         return oliviadb_terminate(p) == 0 ? 0 : 1;\n}\n",
    )
    .unwrap();
    let crate_dir = Path::new(oliviadb_dli_ffi::SOURCE_DIR);
    let lib = lib_dir();
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let st = Command::new(&cc)
        .arg(d.join("load.c"))
        .arg("-I")
        .arg(crate_dir.join("include"))
        .arg("-L")
        .arg(&lib)
        .arg("-loliviadb_dli")
        .arg(format!("-Wl,-rpath,{}", lib.display()))
        .arg("-o")
        .arg(&exe)
        .status()
        .unwrap();
    assert!(st.success());
    let out = Command::new(&exe).env("OLIVIADB_DLI_SERVER", format!("unix:{}", srv.sock().display())).env("OLIVIADB_DLI_KEY", KEY).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
}

/// What layout.c leaves in database LAYDB: the first two inserts record layout 1 in their
/// version headers (spec/schema.md 4.3: flags 1, then the number), the third none (flags 0,
/// the node type having no default); the registry holds the one layout, its source the
/// copybook ACCTREC, the text under its SHA-256 (4.2).
fn layout_c_store(sys: &mut oliviadb_dli::System) {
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

/// ABI 16, oliviadb_call_layout: layout.c in process and in client mode, with the same
/// outcome in the store (the server registers the layout and records it on the writes).
#[test]
fn call_layout_in_process_and_in_client_mode() {
    let d = tmp("calllayout");
    let exe = d.join("layout");
    if !compile("layout.c", &exe) {
        return;
    }
    let local = d.join("local");
    let out = Command::new(&exe).arg(&local).env_remove("OLIVIADB_DLI_SERVER").output().unwrap();
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let mut sys = oliviadb_dli::System::open(oliviadb_core::vfs::OsVfs::arc(), local.to_str().unwrap(), oliviadb_core::Options::default()).unwrap();
    sys.define_dbd(&c_sources("layout.c")[0]).unwrap();
    layout_c_store(&mut sys);
    drop(sys);
    let mut srv = Server::start(&d, &c_sources("layout.c"));
    let out = Command::new(&exe)
        .arg(d.join("unused"))
        .env("OLIVIADB_DLI_SERVER", format!("unix:{}", srv.sock().display()))
        .env("OLIVIADB_DLI_KEY", KEY)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    srv.app.as_ref().unwrap().dli.as_ref().unwrap().engine().with_system(layout_c_store);
    srv.stop();
    let _ = std::fs::remove_dir_all(&d);
}
