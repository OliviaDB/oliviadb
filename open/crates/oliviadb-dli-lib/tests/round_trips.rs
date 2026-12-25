// SPDX-License-Identifier: Apache-2.0
//! Round trips of a hold walk through the client library the bench's Java binding uses
//! (spec/dli-programs.md 3.6, "A read-ahead across a REPL"): GHN then REPL of the segment the GHN
//! returned, again and again, takes one request to the server per update, not two. The server's
//! counters of the frames it answered (`srvcount::INLINE` on the receiving task, `QUEUED` on the
//! pool) are read around the walk. This file holds this one test so no other test's frames are
//! in the counters. Skipped (with a message) without a C compiler.

#![cfg(unix)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::Ordering;

#[path = "../../oliviadb-dli-ffi/tests/fresh/mod.rs"]
mod fresh;

const LIB: &str = if cfg!(target_os = "macos") { "liboliviadb_dli.dylib" } else { "liboliviadb_dli.so" };
const KEY: &str = "k-prog";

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
    let dir = best.unwrap_or_else(|| panic!("{LIB} not found near {}: build it first (cargo build --release -p oliviadb-dli-lib)", exe.display())).1;
    fresh::check(&dir.join(LIB), "oliviadb-dli-lib");
    dir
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

struct Server {
    rt: Option<tokio::runtime::Runtime>,
    dir: PathBuf,
    sources: Vec<String>,
    app: Option<Arc<oliviadb_server::App>>,
}

impl Server {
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
            tenant_views: vec![],
            views: vec![],
            randomizers: vec![],
            mapping: None,
            programs: Some(oliviadb_server::dli_programs::ProgramsConfig {
                unix: None,
                lock_timeout: None,
                grants,
                tenant_grants: Default::default(),
                record_prefetch_bytes: None,
                pattern_bytes: None,
                ..Default::default()
            }),
        };
        let dli = oliviadb_server::dli::Dli::open(&cfg).unwrap();
        let mem = Arc::new(oliviadb_memory::Memory::open(oliviadb_memory::Config::new(self.dir.join("mem"), oliviadb_testkit::key("master-4"))).unwrap());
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
        self.app = Some(app.clone());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _ = std::fs::remove_file(self.sock());
        let l = rt.block_on(async { tokio::net::UnixListener::bind(self.sock()) }).unwrap();
        rt.spawn(oliviadb_server::wire::serve_unix(app.clone(), l, oliviadb_server::wire::Limits::default()));
        self.rt = Some(rt);
    }

    fn stop(&mut self) {
        self.app = None;
        if let Some(rt) = self.rt.take() {
            rt.shutdown_timeout(std::time::Duration::from_secs(10));
        }
    }
}

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("olv-rt-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn frames() -> u64 {
    use oliviadb_core::srvcount::{INLINE, QUEUED};
    INLINE.load(Ordering::Relaxed) + QUEUED.load(Ordering::Relaxed)
}

fn run(exe: &Path, d: &Path, sock: &Path, mode: &str) -> String {
    let out = Command::new(exe)
        .arg(d.join("unused"))
        .arg(mode)
        .env("OLIVIADB_DLI_SERVER", format!("unix:{}", sock.display()))
        .env("OLIVIADB_DLI_KEY", KEY)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(out.status.success() && text.contains("ok"), "{mode}: {text}\n{}", String::from_utf8_lossy(&out.stderr));
    text
}

/// 1000 customers, each read with GHN and replaced: the walk's requests to the server are about
/// one per update (the REPLs; the GHNs are results the server ran ahead of the program, a
/// handful of requests of doubling size ask for more). Two requests per update was the cost of
/// a client or server that did not carry the read-ahead across the REPL.
#[test]
fn a_hold_walk_takes_one_request_per_update() {
    const N: u64 = 1000;
    let d = tmp("walk");
    let exe = d.join("prog");
    if !compile("round_trips.c", &exe) {
        return;
    }
    let mut srv = Server { rt: None, dir: d.clone(), sources: c_sources("round_trips.c"), app: None };
    srv.restart();
    run(&exe, &d, &srv.sock(), "load");
    let before = frames();
    let ahead0 = oliviadb_core::srvcount::AHEAD_RESULTS.load(Ordering::Relaxed);
    run(&exe, &d, &srv.sock(), "walk");
    let n = frames() - before;
    let ahead = oliviadb_core::srvcount::AHEAD_RESULTS.load(Ordering::Relaxed) - ahead0;
    eprintln!("hold walk: {N} updates, {n} requests answered, {ahead} results run ahead");
    assert!(n >= N, "every REPL is a request: {n}");
    assert!(n * 100 <= N * 115, "{n} requests for {N} updates: more than one round trip per update");
    // The read-ahead is bounded by the length of the cycle before (the 100 GHNs between two sync
    // points): results run ahead are not thrown away at every sync point. The first cycle has no
    // earlier one to learn from (its last batch may be up to 128 results long), each of the nine
    // others may waste a result or two.
    let unused = ahead.saturating_sub(N);
    assert!(unused <= 128 + 2 * 9, "{ahead} results run ahead for {N} given: {unused} unused");
    srv.stop();
    let _ = std::fs::remove_dir_all(&d);
}
