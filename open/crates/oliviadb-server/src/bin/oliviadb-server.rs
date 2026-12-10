// SPDX-License-Identifier: Apache-2.0
//! `oliviadb-server --config FILE`: the network API (agent memory) over HTTPS.
//! `oliviadb-server --hash-key KEY`: the digest to put in `api_keys[].sha256`.

use oliviadb_memory::crypto::KeyStore;
use oliviadb_memory::{Config as MemConfig, Memory};
use oliviadb_server::config::Config;
use oliviadb_server::{App, MemoryOnly};
use std::backtrace::Backtrace;
use std::io::{self, Write};
use std::sync::Arc;

/// The server's allocator: mimalloc (MIT). With glibc's allocator, `malloc` and `free` took
/// 27-34 % of the CPU of a large read with 16 clients (docs/benchmarks.md, "Why reads are
/// slower"): many threads allocating and freeing small objects.
#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

// Standard error is the server's diagnostic log, including before config or audit
// setup. Write synchronously: process::exit does not unwind, and a panic hook must
// not panic again if its output destination is closed.
fn log_failure(message: std::fmt::Arguments<'_>) {
    let mut log = io::stderr().lock();
    let _ = writeln!(log, "oliviadb-server: {message}");
    let _ = log.flush();
}

fn install_panic_hook() {
    // The Rust std::panic::set_hook contract covers all threads, before either unwind
    // or abort. Backtrace::force_capture works even with RUST_BACKTRACE disabled.
    std::panic::set_hook(Box::new(|info| {
        let backtrace = Backtrace::force_capture();
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("<unnamed>");
        log_failure(format_args!("panic on thread {name}: {info}\nbacktrace:\n{backtrace}"));
    }));
}

/// Signals that end or could end a process silently. The handlers only call `write` and
/// `_exit`, which are async-signal-safe, with fixed messages:
///
/// - SIGPIPE is ignored, so a closed log pipe or a vanished client is an `EPIPE` error of one
///   write and never ends the process (Rust's start-up does this too; here it is stated).
/// - SIGHUP is ignored after a log line: a server started from a shell must not end when
///   the terminal or the session that started it closes.
/// - SIGTERM and SIGINT are logged before the process exits with 128 plus the signal
///   number, the shell's convention. SIGKILL cannot be caught: a supervisor has to record
///   that (docs/operations.md).
#[cfg(unix)]
fn install_signal_handlers() {
    extern "C" fn on_signal(sig: libc::c_int) {
        let msg: &[u8] = match sig {
            libc::SIGTERM => b"oliviadb-server: received SIGTERM, exiting\n",
            libc::SIGINT => b"oliviadb-server: received SIGINT, exiting\n",
            libc::SIGHUP => b"oliviadb-server: received SIGHUP, ignored (the server keeps running)\n",
            _ => b"oliviadb-server: received a signal\n",
        };
        // SAFETY: write and _exit are async-signal-safe; the buffer is a static slice. A
        // failed write (closed stderr) is ignored.
        unsafe {
            libc::write(2, msg.as_ptr().cast(), msg.len());
            if sig != libc::SIGHUP {
                libc::_exit(128 + sig);
            }
        }
    }
    // SAFETY: installing handlers with signal(2) at start-up, before any thread exists.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        for sig in [libc::SIGHUP, libc::SIGTERM, libc::SIGINT] {
            libc::signal(sig, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t);
        }
    }
}

fn die(m: String) -> ! {
    log_failure(format_args!("fatal: {m}"));
    std::process::exit(2)
}

/// `oliviadb-server memory-index build|drop|purge|reindex (--config FILE | --dir DIR [--master-key FILE])`:
/// the recall index of the agent memory. With `--config` the memory is the server's (`<dir>/memory`,
/// its master key) and the index is built with the configuration's `models` block, as the server
/// would; with `--dir` the memory in DIR (the server's `<dir>/memory`; the master key defaults to
/// `DIR/../master.key`) with the lexical embedder and no masker. `reindex` is `drop` and then
/// `build`: it moves a store to the configuration's embedder and masker (docs/models.md, "Switching
/// the embedder"). Spec memory-index.md, "Upgrade" and "Erasure". The server must not be running
/// on the memory: the trees are opened for writing.
fn memory_index(args: &[String]) {
    let get = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let usage = "usage: oliviadb-server memory-index build|drop|purge|reindex (--config FILE | --dir DIR [--master-key FILE])";
    let op = args.first().cloned().unwrap_or_else(|| die(usage.into()));
    let mc = || -> MemConfig {
        if let Some(c) = get("--config") {
            let cfg = Config::load(std::path::Path::new(&c)).unwrap_or_else(|e| die(e));
            memory_config(&cfg).unwrap_or_else(|e| die(e))
        } else {
            let dir = std::path::PathBuf::from(get("--dir").unwrap_or_else(|| die(usage.into())));
            let key = get("--master-key").map(std::path::PathBuf::from).unwrap_or_else(|| dir.join("..").join("master.key"));
            let master = KeyStore::master_from_file(&key).unwrap_or_else(|e| die(format!("master key {}: {e}", key.display())));
            MemConfig::new(&dir, master)
        }
    };
    let build = |mc: MemConfig| {
        let n = Memory::build_index(mc, |tree, n| oliviadb_server::elog!("memory-index build: {tree} tree, {n} records"))
            .unwrap_or_else(|e| die(format!("memory-index build: {e}")));
        println!("memory-index build: {n} records indexed; the index is complete");
    };
    match op.as_str() {
        "build" => build(mc()),
        "drop" => {
            let n = Memory::drop_index(mc()).unwrap_or_else(|e| die(format!("memory-index drop: {e}")));
            println!("memory-index drop: {n} entries removed; run memory-index build");
        }
        "reindex" => {
            let n = Memory::drop_index(mc()).unwrap_or_else(|e| die(format!("memory-index reindex: {e}")));
            oliviadb_server::elog!("memory-index reindex: {n} entries of the old index removed");
            build(mc());
        }
        "purge" => {
            let m = Memory::open(mc()).unwrap_or_else(|e| die(format!("memory: {e}")));
            m.purge_index().unwrap_or_else(|e| die(format!("memory-index purge: {e}")));
            println!("memory-index purge: done");
        }
        _ => die(usage.into()),
    }
}

/// The agent memory's configuration of a server configuration: its directory, master key,
/// caches and the `models` block's models.
fn memory_config(cfg: &Config) -> Result<MemConfig, String> {
    // The data directory holds the master key: created 0700 whatever the umask.
    oliviadb_memory::crypto::private_dir(&cfg.dir).map_err(|e| e.to_string())?;
    let master = KeyStore::master_from_file(&cfg.dir.join("master.key")).map_err(|e| format!("master key: {e}"))?;
    let mut mc = MemConfig::new(cfg.dir.join("memory"), master);
    mc.cache_bytes = cfg.cache_bytes;
    if let Some(b) = cfg.recall_index_bytes {
        mc.index_budget_bytes = b;
    }
    oliviadb_server::models::apply(cfg.models.as_ref(), &mut mc)?;
    Ok(mc)
}

fn main() {
    install_panic_hook();
    #[cfg(unix)]
    install_signal_handlers();
    let args: Vec<String> = std::env::args().collect();
    let get = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    if args.get(1).map(String::as_str) == Some("memory-index") {
        memory_index(&args[2..]);
        return;
    }
    if let Some(k) = get("--hash-key") {
        println!("{}", oliviadb_server::auth::sha256(k.as_bytes()).iter().map(|b| format!("{b:02x}")).collect::<String>());
        return;
    }
    let cfg_path = get("--config").unwrap_or_else(|| die("--config FILE is required".into()));
    let mut cfg = Config::load(std::path::Path::new(&cfg_path)).unwrap_or_else(|e| die(e));
    if let Some(m) = &cfg.models {
        oliviadb_server::elog!("oliviadb-server: {}", m.summary());
    }
    let mc = memory_config(&cfg).unwrap_or_else(|e| die(e));
    let mem = Arc::new(Memory::open(mc).unwrap_or_else(|e| {
        // A store indexed with another embedder or masker than this configuration's: the
        // command that moves it (docs/models.md).
        let hint = if e.to_string().contains("was written with embedder") {
            format!("\nto move the store to this configuration's models, stop the server and run: oliviadb-server memory-index reindex --config {cfg_path}")
        } else {
            String::new()
        };
        die(format!("memory: {e}{hint}"))
    }));
    let access = cfg.access_profiles().unwrap_or_else(|e| die(e));
    let sinks = std::mem::take(&mut cfg.cdc_sinks);
    let core = oliviadb_mcp::Core::new(mem);
    core.set_watch_limits(cfg.watch_limits.clone());
    core.set_confirm_base(&format!("{}/v1/admin/confirmations/", cfg.public_url));
    let mut app = App::new(core, cfg.auth, Arc::new(MemoryOnly));
    app.streams = cfg.stream_limits.clone();
    app.watch_interval = cfg.change_interval;
    app.http = cfg.http_limits.clone();
    app.mcp_data = cfg.mcp_data;
    app.mcp_data_off = cfg.mcp_data_off.iter().cloned().collect();
    app.proposals = cfg.proposals;
    app.mcp_origin = oliviadb_server::mcp::origin_from_public_url(&cfg.public_url);
    if let Some(p) = &cfg.audit_log {
        let f = std::fs::OpenOptions::new().create(true).append(true).open(p).unwrap_or_else(|e| die(format!("{}: {e}", p.display())));
        app = app.with_audit(Box::new(f));
    }
    if let Some(ap) = access {
        app = app.with_profiles(ap);
    }
    let mut app = app.with_native_data().unwrap_or_else(|e| die(format!("native aggregates: {e}")));
    if let Some(n) = &app.native {
        oliviadb_server::elog!("{}", n.summary());
    }
    if let Some(d) = &cfg.dli {
        // Holds the databases' stores until the server ends; refused when a DL/I program
        // (or another server) holds one.
        let dli = oliviadb_server::dli::Dli::open(d).unwrap_or_else(|e| die(format!("DL/I databases: {e}")));
        oliviadb_server::elog!("oliviadb-server DL/I databases, read only, held exclusively: {}", dli.databases().join(", "));
        if let Some(p) = &dli.programs {
            let mut g: Vec<String> = p.grants.iter().map(|(k, v)| format!("{k}: {}", v.join(" "))).collect();
            g.sort();
            oliviadb_server::elog!("oliviadb-server DL/I programs through the native protocol; grants {}", g.join("; "));
        }
        app.dli = Some(Arc::new(dli));
    }
    let app = Arc::new(app);
    app.spawn_native_maintenance(std::time::Duration::from_secs(1));
    for (sink, every) in sinks {
        sink.spawn(app.clone(), every);
    }
    let pem = cfg.tls.as_ref().map(|(c, k)| {
        let rd = |p: &std::path::Path| std::fs::read(p).unwrap_or_else(|e| die(format!("{}: {e}", p.display())));
        (rd(c), rd(k))
    });
    let tls = pem.as_ref().map(|(c, k)| oliviadb_server::tls_config(c, k).unwrap_or_else(|e| die(e)));
    if let Some(q) = &cfg.sql {
        let base = std::path::Path::new(&cfg_path).parent().unwrap_or(std::path::Path::new("."));
        let q = oliviadb_server::sql::SqlConfig::from_json_at(q, base).unwrap_or_else(|e| die(format!("sql: {e}")));
        let at = oliviadb_server::sql::start(app.clone(), &q, pem.as_ref().map(|(c, k)| (&c[..], &k[..]))).unwrap_or_else(|e| die(e));
        let what = match (q.users.is_empty(), q.dli_users.is_empty()) {
            (false, false) => "the native aggregates and the DL/I databases",
            (false, true) => "the native aggregates",
            _ => "the DL/I databases",
        };
        let mode = if q.writes { "writes on the DL/I databases as DL/I calls" } else { "read only" };
        oliviadb_server::elog!("oliviadb-server SQL projection of {what} on {at} (PostgreSQL protocol, {mode})");
    }
    let rt = tokio::runtime::Runtime::new().unwrap_or_else(|e| die(format!("server runtime: {e}")));
    rt.block_on(async {
        if let Some(addr) = &cfg.resp_listen {
            let l = tokio::net::TcpListener::bind(addr).await.unwrap_or_else(|e| die(format!("{addr}: {e}")));
            oliviadb_server::elog!(
                "oliviadb-server Redis-protocol facade on {} ({})",
                l.local_addr().unwrap(),
                if tls.is_some() { "TLS 1.3" } else { "plain, loopback only" }
            );
            let (app, tls) = (app.clone(), tls.clone());
            tokio::spawn(async move { oliviadb_server::resp::serve(app, l, tls).await.unwrap_or_else(|e| die(format!("Redis listener: {e}"))) });
        }
        if let Some(addr) = &cfg.native_listen {
            let l = tokio::net::TcpListener::bind(addr).await.unwrap_or_else(|e| die(format!("{addr}: {e}")));
            let local = l.local_addr().unwrap();
            if tls.is_none() && !local.ip().is_loopback() && cfg.native_plaintext_remote {
                oliviadb_server::elog!(
                    "oliviadb-server WARNING: the native protocol on {local} is served in plain text to other hosts (native_plaintext_remote)"
                );
            }
            oliviadb_server::elog!("oliviadb-server native protocol on {local} ({})", if tls.is_some() { "TLS 1.3" } else { "plain" });
            let (app, tls, limits, remote) = (app.clone(), tls.clone(), cfg.native_limits.clone(), cfg.native_plaintext_remote);
            tokio::spawn(async move {
                oliviadb_server::wire::serve(app, l, tls, limits, remote).await.unwrap_or_else(|e| die(format!("native TCP listener {local}: {e}")))
            });
        }
        #[cfg(unix)]
        if let Some(path) = &cfg.native_socket {
            let _ = std::fs::remove_file(path);
            let l = tokio::net::UnixListener::bind(path).unwrap_or_else(|e| die(format!("{}: {e}", path.display())));
            oliviadb_server::elog!("oliviadb-server native protocol on {}", path.display());
            let (app, limits) = (app.clone(), cfg.native_limits.clone());
            tokio::spawn(async move { oliviadb_server::wire::serve_unix(app, l, limits).await.unwrap_or_else(|e| die(format!("native Unix listener: {e}"))) });
        }
        // The Unix socket of DL/I programs on this host (the native protocol without TLS; the
        // socket's permissions guard it).
        #[cfg(unix)]
        if let Some(path) = cfg.dli.as_ref().and_then(|d| d.programs.as_ref()).and_then(|p| p.unix.clone()) {
            let _ = std::fs::remove_file(&path);
            let l = tokio::net::UnixListener::bind(&path).unwrap_or_else(|e| die(format!("{}: {e}", path.display())));
            oliviadb_server::elog!("oliviadb-server DL/I programs on {}", path.display());
            let (app, limits) = (app.clone(), cfg.native_limits.clone());
            tokio::spawn(async move { oliviadb_server::wire::serve_unix(app, l, limits).await.unwrap_or_else(|e| die(format!("DL/I Unix listener: {e}"))) });
        }
        let l = tokio::net::TcpListener::bind(&cfg.listen).await.unwrap_or_else(|e| die(format!("{}: {e}", cfg.listen)));
        oliviadb_server::elog!(
            "oliviadb-server listening on {} ({})",
            l.local_addr().unwrap(),
            if tls.is_some() { "TLS 1.3" } else { "plain HTTP, loopback only" }
        );
        oliviadb_server::serve(app, l, tls).await.unwrap_or_else(|e| die(format!("HTTP listener: {e}")));
    });
}
