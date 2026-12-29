// SPDX-License-Identifier: Apache-2.0
//! `oliviadb-server --config FILE`: the network API (agent memory) over HTTPS.
//! `oliviadb-server --version` (or `-V`): the version, `oliviadb-server X.Y.Z`.
//! `oliviadb-server --hash-key -`: the digest to put in `api_keys[].sha256`, of the key on standard
//! input (`--hash-key KEY` takes it as an argument, which other accounts can see).
//! `oliviadb-server --config FILE --ephemeral`, with `"dir": ":memory:"` in the file: a server for
//! tests on a temporary store with no syncs, empty at every start (`oliviadb_server::config`).

use oliviadb_core::clock::{Clock, MonotonicClock, SystemClock};
use oliviadb_core::retention::Keeper;
use oliviadb_memory::crypto::KeyStore;
use oliviadb_memory::{Config as MemConfig, Memory};
use oliviadb_server::config::Config;
use oliviadb_server::history;
use oliviadb_server::start::{clean_marker_text, configure, memory_config, take_clean_marker};
use oliviadb_server::{App, MemoryOnly};
use std::backtrace::Backtrace;
use std::io::{self, Write};
use std::sync::Arc;

/// The server's allocator: mimalloc (MIT). With glibc's allocator, `malloc` and `free` took
/// 27-34 % of the CPU of a large read with 16 clients (docs/benchmarks.md, "Why reads are
/// slower"): many threads allocating and freeing small objects.
#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Give the free pages of the allocator back to the system. mimalloc keeps them otherwise: the
/// memory of a large SQL statement would stay resident after it (`mi_collect` of mimalloc's API).
fn release_memory() {
    unsafe extern "C" {
        safe fn mi_collect(force: bool);
    }
    mi_collect(true);
}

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

/// Set by SIGHUP; the reload thread of `main` clears it.
#[cfg(unix)]
static RELOAD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Signals that end or could end a process silently. The handlers only call `write` and
/// `_exit`, which are async-signal-safe, with fixed messages:
///
/// - SIGPIPE is ignored, so a closed log pipe or a vanished client is an `EPIPE` error of one
///   write and never ends the process (Rust's start-up does this too; here it is stated).
/// - SIGHUP does not end the process (a server started from a shell must not end when the
///   terminal or the session that started it closes): it asks for a reload of the API keys
///   (and a fresh fetch of a JWKS URL), which a thread started in `main` does (`RELOAD`).
/// - SIGTERM and SIGINT are logged before the process exits with 128 plus the signal
///   number, the shell's convention. SIGKILL cannot be caught: a supervisor has to record
///   that (docs/operations.md).
#[cfg(unix)]
fn install_signal_handlers() {
    extern "C" fn on_signal(sig: libc::c_int) {
        let msg: &[u8] = match sig {
            libc::SIGTERM => b"oliviadb-server: received SIGTERM, exiting\n",
            libc::SIGINT => b"oliviadb-server: received SIGINT, exiting\n",
            libc::SIGHUP => {
                b"oliviadb-server: received SIGHUP, reloading the API keys and the TLS certificate and reopening the audit log (the server keeps running)\n"
            }
            _ => b"oliviadb-server: received a signal\n",
        };
        // SAFETY: write and _exit are async-signal-safe; the buffer is a static slice. A
        // failed write (closed stderr) is ignored.
        unsafe {
            libc::write(2, msg.as_ptr().cast(), msg.len());
            if sig == libc::SIGHUP {
                RELOAD.store(true, std::sync::atomic::Ordering::SeqCst);
            } else {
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

/// Graceful shutdown (`oliviadb_server::drain`, docs/operations.md): the first SIGTERM or SIGINT
/// stops new requests (503 `shutting-down`, retryable) and waits for the requests in work, up to
/// `grace` for those that only read and as long as it takes for those that may write; then the
/// process exits with 128 plus the signal. A second signal ends it at once. Replaces the start-up
/// handlers, which only log and exit, once the runtime runs.
#[cfg(unix)]
fn shutdown_on_signal(app: Arc<App>, grace: std::time::Duration, linger: std::time::Duration, dir: std::path::PathBuf) {
    use tokio::signal::unix::{SignalKind, signal};
    // The start-up handlers log and exit; the runtime's registration chains the handler it finds,
    // so they go first.
    // SAFETY: signal(2) with SIG_DFL, before the runtime's handlers are registered.
    unsafe {
        libc::signal(libc::SIGTERM, libc::SIG_DFL);
        libc::signal(libc::SIGINT, libc::SIG_DFL);
    }
    let (Ok(mut term), Ok(mut int)) = (signal(SignalKind::terminate()), signal(SignalKind::interrupt())) else {
        log_failure(format_args!("cannot install the shutdown handlers: SIGTERM ends the process at once"));
        return;
    };
    tokio::spawn(async move {
        let (name, code) = tokio::select! {
            _ = term.recv() => ("SIGTERM", 128 + libc::SIGTERM),
            _ = int.recv() => ("SIGINT", 128 + libc::SIGINT),
        };
        let (active, writers) = app.drain.counts();
        log_failure(format_args!(
            "received {name}: no new requests; waiting for {active} in work ({writers} that may write), {} s for the others",
            grace.as_secs_f64()
        ));
        app.drain.begin();
        let a = app.clone();
        let waited = tokio::task::spawn_blocking(move || {
            a.drain.wait(grace, |n, w| log_failure(format_args!("past the deadline: waiting for {w} request(s) that may write ({n} in work)")))
        });
        let finished = tokio::select! {
            r = waited => {
                let cut = r.unwrap_or(0);
                if cut > 0 {
                    log_failure(format_args!("exiting: {cut} request(s) that only read were cut at the deadline"));
                } else {
                    log_failure(format_args!("exiting: every request finished"));
                }
                // An orderly stop: the next start does not report a recovery (the marker is
                // removed at the start, so a later kill -9 is not mistaken for this stop).
                // (no record of the trees after a failed write: what it left may be a torn tail)
                let trees = oliviadb_ops::backup::stop_records(&dir);
                let trees = if app.core.memory().frozen().is_none() { trees } else { serde_json::Value::Null };
                if let Err(e) = oliviadb_ops::backup::write_stop_marker(&dir, &clean_marker_text(&trees)) {
                    log_failure(format_args!("cannot write the clean-shutdown marker: {e}"));
                }
                if let Err(e) = app.record_dli_close() {
                    log_failure(format_args!("cannot write the CLOSED record of the DL/I stores: {e}"));
                }
                true
            }
            _ = term.recv() => { log_failure(format_args!("second signal: exiting at once")); false }
            _ = int.recv() => { log_failure(format_args!("second signal: exiting at once")); false }
        };
        if finished {
            // The requests in work are done. A request already sent on a connection is answered
            // (503 `shutting-down`, not done) while the connections close, instead of being dropped
            // with the process: the client then knows it was not done (issue 292).
            let a = app.clone();
            let lingering = tokio::task::spawn_blocking(move || a.drain.linger(std::time::Duration::from_millis(300), linger));
            tokio::select! {
                how = lingering => log_failure(format_args!("exiting: connections {}", match how {
                    Ok(oliviadb_server::drain::Linger::Closed) => "closed",
                    Ok(oliviadb_server::drain::Linger::Quiet) => "quiet (no request refused for 0.3 s)",
                    Ok(oliviadb_server::drain::Linger::Cap) => "still sending at the end of shutdown_linger_ms",
                    Err(_) => "not waited for",
                })),
                _ = term.recv() => log_failure(format_args!("second signal: exiting at once")),
                _ = int.recv() => log_failure(format_args!("second signal: exiting at once")),
            }
        }
        remove_ephemeral_dir();
        std::process::exit(code);
    });
}

/// The file an orderly stop leaves in the data directory (`oliviadb_server::start`).
fn clean_marker(dir: &std::path::Path) -> std::path::PathBuf {
    dir.join("clean-shutdown")
}

/// The newest modification time of a file under `dir`, the marker itself left out.
fn newest_mtime(dir: &std::path::Path, skip: &std::path::Path) -> Option<std::time::SystemTime> {
    let mut best = None;
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if p == skip {
            continue;
        }
        let t = if p.is_dir() { newest_mtime(&p, skip) } else { e.metadata().and_then(|m| m.modified()).ok() };
        best = best.max(t);
    }
    best
}

/// Before the directory is opened: what the marker of the last orderly stop says. A version
/// older than 0.5 cannot refuse a directory of a newer format and does not touch the marker, so
/// files newer than the marker mean that something ran on the directory after that stop (an
/// older server, or a tool such as `reorg` or `restore`); a marker of another version says which
/// version stopped last. Silent when there is no marker (new directory, unclean stop).
fn last_stop_notes(dir: &std::path::Path) -> Vec<String> {
    let marker = clean_marker(dir);
    let Ok(text) = std::fs::read_to_string(&marker) else { return Vec::new() };
    let j: serde_json::Value = serde_json::from_str(text.trim()).unwrap_or(serde_json::Value::Null);
    let mut notes = Vec::new();
    let by = j.get("version").and_then(|v| v.as_str());
    match by {
        Some(v) if v != env!("CARGO_PKG_VERSION") => notes.push(format!("the last orderly stop was by version {v}; this is {}", env!("CARGO_PKG_VERSION"))),
        None => notes.push("the last orderly stop was by a version that did not record its number (it predates this marker)".into()),
        _ => {}
    }
    if let Some(ms) = j.get("stopped_unix_ms").and_then(|v| v.as_u64()) {
        let stopped = std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms);
        // Two seconds of slack: files closed at the stop carry the clock of the filesystem.
        if newest_mtime(dir, &marker).is_some_and(|t| t > stopped + std::time::Duration::from_secs(2)) {
            notes.push(
                "files of the data directory changed after the last orderly stop: another server version (0.4.0 and earlier cannot refuse a newer format) or a tool such as reorg or restore ran on it; check with `oliviadb check`"
                    .into(),
            );
        }
    }
    notes
}

/// A start that has opened the data directory and serves nothing yet: what `die` needs to end it
/// as an orderly stop, so that the next start does not report a recovery (OliviaDB/oliviadb#1044).
struct Starting {
    dir: std::path::PathBuf,
    mem: Arc<Memory>,
    app: Option<Arc<App>>,
}

static STARTING: std::sync::Mutex<Option<Starting>> = std::sync::Mutex::new(None);

fn starting() -> std::sync::MutexGuard<'static, Option<Starting>> {
    STARTING.lock().unwrap_or_else(|e| e.into_inner())
}

/// The marker of an orderly stop for a start that is refused (a configuration, schema, TLS or
/// port error). Not when a request of a listener already open may still write, nor after a failed
/// write: the next start then looks at the logs as after any unclean stop.
fn end_refused_start() {
    let Some(s) = starting().take() else { return };
    if let Some(app) = &s.app {
        app.drain.begin();
        if app.drain.counts().1 > 0 {
            return;
        }
    }
    if s.mem.frozen().is_some() {
        return;
    }
    let trees = oliviadb_ops::backup::stop_records(&s.dir);
    if let Err(e) = oliviadb_ops::backup::write_stop_marker(&s.dir, &clean_marker_text(&trees)) {
        log_failure(format_args!("cannot write the clean-shutdown marker: {e}"));
    }
    if let Some(app) = &s.app
        && let Err(e) = app.record_dli_close()
    {
        log_failure(format_args!("cannot write the CLOSED record of the DL/I stores: {e}"));
    }
}

fn die(m: String) -> ! {
    log_failure(format_args!("fatal: {m}"));
    end_refused_start();
    remove_ephemeral_dir();
    std::process::exit(2)
}

/// The temporary directory of an ephemeral run (`"dir": ":memory:"`), removed when the process
/// ends by `die`, by SIGTERM or SIGINT after the shutdown, or by returning from `main`. A
/// SIGKILL or a power cut leaves it in the system's temporary directory under its
/// `oliviadb-ephemeral-<pid>-` name; the system cleans that directory.
static EPHEMERAL_DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

fn remove_ephemeral_dir() {
    if let Some(d) = EPHEMERAL_DIR.get() {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// A Unix socket of the server: for the server's own user only, whatever the umask, and for the
/// group the operator named. A socket
/// left at `path` is replaced; anything else there stays, and the server does not start.
#[cfg(unix)]
fn owner_socket(path: &std::path::Path, group: Option<u32>) -> std::io::Result<tokio::net::UnixListener> {
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    match path.symlink_metadata() {
        Ok(m) if m.file_type().is_socket() => std::fs::remove_file(path)?,
        Ok(_) => return Err(std::io::Error::other("not a socket; name a new one (nothing was changed)")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    // Never reachable by others, not even between bind and chmod. The mask is the process's:
    // what else is made meanwhile is only more closed.
    // SAFETY: umask has no preconditions.
    let was = unsafe { libc::umask(0o077) };
    let l = tokio::net::UnixListener::bind(path);
    // SAFETY: as above.
    unsafe { libc::umask(was) };
    let l = l?;
    // The group first, then its bits: never open to another group between the two.
    if let Some(g) = group {
        std::os::unix::fs::chown(path, None, Some(g))
            .map_err(|e| std::io::Error::other(format!("the socket cannot be given to group {g} (the server's user must be a member of it): {e}")))?;
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(if group.is_some() { 0o660 } else { 0o600 }))?;
    Ok(l)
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
    // The same check as a start makes, before a tree is opened.
    let server_dir = match get("--config") {
        Some(c) => Config::load(std::path::Path::new(&c)).unwrap_or_else(|e| die(e)).dir,
        None => std::path::PathBuf::from(get("--dir").unwrap_or_else(|| die(usage.into()))),
    };
    oliviadb_memory::stopped::refuse_loss_of_tree(&server_dir).unwrap_or_else(|e| die(e));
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

fn main() {
    oliviadb_sql::meter::set_release_hook(release_memory);
    install_panic_hook();
    #[cfg(unix)]
    install_signal_handlers();
    let args: Vec<String> = std::env::args().collect();
    let get = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    // One of two values would be dropped without a word.
    for k in ["--config", "--dir", "--master-key", "--tcp", "--hash-key"] {
        if args.iter().filter(|a| *a == k).count() > 1 {
            die(format!("{k} was given twice"));
        }
    }
    if matches!(args.get(1).map(String::as_str), Some("--version" | "-V")) {
        println!("oliviadb-server {}", oliviadb_core::build_info::LINE);
        return;
    }
    if args.get(1).map(String::as_str) == Some("memory-index") {
        memory_index(&args[2..]);
        return;
    }
    if let Some(mut k) = get("--hash-key") {
        // `-`: the key from standard input, so that it is not in the process list or a history.
        if k == "-" {
            k = String::new();
            if let Err(e) = std::io::stdin().read_line(&mut k) {
                die(format!("--hash-key -: {e}"));
            }
            k = k.trim_end_matches(['\r', '\n']).to_string();
            if k.is_empty() {
                die("--hash-key -: no key on standard input".into());
            }
        }
        println!("{}", oliviadb_server::auth::sha256(k.as_bytes()).iter().map(|b| format!("{b:02x}")).collect::<String>());
        return;
    }
    if args.iter().any(|a| a == "--health") {
        // The container's health check (src/health.rs): no curl in the image.
        let after = args.iter().position(|a| a == "--health").map_or(0, |i| i + 1);
        let addr = args[after..].iter().find(|a| !a.starts_with("--") && Some(a.as_str()) != get("--tcp").as_deref()).cloned();
        let plain = args.iter().any(|a| a == "--plain");
        if let Err(e) =
            oliviadb_server::health::probe(addr.as_deref().unwrap_or("127.0.0.1:8443"), plain, get("--tcp").as_deref(), args.iter().any(|a| a == "--remote"))
        {
            eprintln!("oliviadb-server: unhealthy: {e}");
            std::process::exit(1);
        }
        return;
    }
    let cfg_path = get("--config").unwrap_or_else(|| die("--config FILE is required".into()));
    let mut cfg = Config::load(std::path::Path::new(&cfg_path)).unwrap_or_else(|e| die(e));
    if let Some(msg) = cfg.deprecated_profiles_warning(std::path::Path::new(&cfg_path)) {
        oliviadb_server::elog!("oliviadb-server: deprecation: {msg}");
    }
    if let Some(msg) = cfg.deprecated_memory_scope_warning(std::path::Path::new(&cfg_path)) {
        oliviadb_server::elog!("oliviadb-server: deprecation: {msg}");
    }
    if let Some(msg) = cfg.history_dli_warning(std::path::Path::new(&cfg_path)) {
        oliviadb_server::elog!("oliviadb-server: warning: {msg}");
    }
    if args.iter().any(|a| a == "--upgrade-format") {
        cfg.upgrade_format = true;
    }
    let ephemeral = cfg.check_ephemeral(args.iter().any(|a| a == "--ephemeral")).unwrap_or_else(|e| die(e));
    let test_hooks = cfg.check_test_hooks(args.iter().any(|a| a == "--test-hooks"), ephemeral).unwrap_or_else(|e| die(e));
    if test_hooks {
        oliviadb_server::elog!(
            "oliviadb-server WARNING: TEST HOOKS are on (--test-hooks): /v1/admin/test/* can make commits answer \"outcome unknown\", refuse requests and pause the change stream. For tests only"
        );
    }
    if ephemeral {
        // A fresh private directory per start: nothing of an earlier run is there, and nothing of
        // this one stays. No file is synced from here on.
        let dir = std::env::temp_dir().join(format!(
            "oliviadb-ephemeral-{}-{:x}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
        ));
        oliviadb_memory::crypto::private_dir(&dir).unwrap_or_else(|e| die(format!("{}: {e}", dir.display())));
        let _ = EPHEMERAL_DIR.set(dir.clone());
        oliviadb_core::vfs::disable_sync();
        oliviadb_server::elog!(
            "oliviadb-server WARNING: EPHEMERAL mode for tests: the data is kept in {} and removed when the server ends, no file is synced, \
             and every start begins empty. Never use it for data you need to keep",
            dir.display()
        );
        cfg.dir = dir;
    }
    let telemetry = oliviadb_observe::otlp::Config::from_env()
        .and_then(|cfg| oliviadb_observe::otlp::Otlp::start(&cfg, "oliviadb-server"))
        .unwrap_or_else(|e| die(format!("observability: {e}")));
    if let Some(m) = &cfg.models {
        oliviadb_server::elog!("oliviadb-server: {}", m.summary());
    }
    let comp_line = cfg.table_compression_line().unwrap_or_else(|e| die(e));
    oliviadb_server::elog!("oliviadb-server: {comp_line}");
    let had_data = history::had_data(&cfg.dir);
    if let Some(bad) = oliviadb_ops::backup::bad_stop_marker(&cfg.dir) {
        die(bad.message(&cfg.dir));
    }
    for n in last_stop_notes(&cfg.dir) {
        oliviadb_server::elog!("oliviadb-server WARNING: {n}");
    }
    // Before the trees are opened: an open cuts a damaged tail and the damage is gone from sight.
    if let Some((tree, e)) = oliviadb_ops::backup::lost_since_stop(&cfg.dir).first() {
        die(format!("{tree}: {e} (`oliviadb check --server-dir` lists every tree)"));
    }
    let mc = memory_config(&cfg).unwrap_or_else(|e| die(e));
    // The DL/I store too, before memory is opened for writing (OliviaDB/oliviadb#1044).
    if let Some(d) = &cfg.dli
        && let Some(store) = d.store.to_str()
    {
        let system = Arc::new(oliviadb_core::clock::SystemClock);
        oliviadb_core::Db::check_opens(store, oliviadb_core::Options::default(), system).unwrap_or_else(|e| die(format!("DL/I databases: {e}")));
    }
    let process_node = cfg.process_node();
    // Seen before the open creates it.
    let new_state = !cfg.dir.join("memory").join("state").join("CURRENT").exists();
    let mem = Arc::new(Memory::open(mc).unwrap_or_else(|e| {
        // A store indexed with another embedder or masker than this configuration's: the
        // command that moves it (docs/models.md).
        let hint = if e.to_string().contains("was written with embedder") {
            format!("\nto move the store to this configuration's models, stop the server and run: oliviadb-server memory-index reindex --config {cfg_path}")
        } else {
            String::new()
        };
        // Nothing is retried or written by a start: say what cannot be opened, not what a
        // refused write says (OliviaDB/oliviadb#881).
        match &e {
            oliviadb_memory::MemError::Unavailable(s) => {
                die(format!("memory: the store cannot be opened: {}{hint}", s.strip_prefix("storage error, the write was not applied: ").unwrap_or(s)))
            }
            _ => die(format!("memory: {e}{hint}")),
        }
    }));
    // Before anyone is served, nothing of a subject whose erasure a stop had interrupted can be
    // read any more; the rest is removed beside the callers (OliviaDB/oliviadb#1234).
    let erasures_left =
        mem.prepare_interrupted_erasures(&|line| oliviadb_server::elog!("oliviadb-server: {line}")).unwrap_or_else(|e| die(format!("memory: {e}")));
    // What cannot be decrypted for want of a key is said now, not at the first caller's read.
    match mem.key_problems() {
        Ok(problems) => {
            for p in problems.iter().take(20) {
                oliviadb_server::elog!("{}", key_problem_line(p));
            }
            if problems.len() > 20 {
                oliviadb_server::elog!("oliviadb-server: data key problem: {} more; run oliviadb check", problems.len() - 20);
            }
        }
        Err(e) => die(format!("memory: {e}")),
    }
    // The logs an unclean stop (kill -9, a power cut) leaves are replayed by the open above:
    // the operator sees that and what an incomplete last record cost.
    let trees = [
        ("memory/durable", mem.with_tree(true, |db| db.recovery())),
        ("memory/session", mem.with_tree(false, |db| db.recovery())),
        ("memory/state", mem.state.with_tree(|db| db.recovery())),
    ];
    let commits: u64 = trees.iter().map(|(_, r)| r.commits).sum();
    // The marker of an orderly stop is taken away now, before anything is served: from here on a
    // stop without the next marker is an unclean one. After an orderly stop the replay is routine
    // and is not reported; an incomplete last record is reported whatever the marker says.
    let clean_stop = take_clean_marker(&cfg.dir);
    for (tree, r) in trees.iter().filter(|(_, r)| r.retired_logs > 0) {
        oliviadb_server::elog!(
            "oliviadb-server: {tree} holds {} write-ahead log(s) a flush had retired and no RETAIN-WAL: they are kept. A stop just after a flush leaves one; if point-in-time recovery was on here, they are its history and the marker is lost (`oliviadb pitr end` removes them).",
            r.retired_logs
        );
    }
    let cut: String = trees
        .iter()
        .filter(|(_, r)| r.bytes_cut > 0)
        .map(|(tree, r)| {
            format!(
                "; {} bytes at the end of {tree}/wal-{:08}.log were not a complete record and were cut. After a crash or power cut this is normally an unfinished write; if the medium or a copy damaged the file, acknowledged writes may be among them",
                r.bytes_cut, r.cut_log
            )
        })
        .collect();
    if (commits > 0 && !clean_stop) || !cut.is_empty() {
        oliviadb_server::elog!(
            "oliviadb-server: recovered {commits} commits from the write-ahead log after a stop that did not flush{cut}{}",
            // No marker is also what a start of an older version leaves: it takes the marker away,
            // even when it then fails (OliviaDB/oliviadb#598).
            if clean_stop {
                ""
            } else {
                " (the directory has no marker of an orderly stop: the last stop was not orderly, or an older server version started on this directory after it and removed the marker)"
            }
        );
    }
    // A state tree this start created holds no history older than itself: a read as of an
    // earlier version is refused from the first request on (spec server-limits.md 15), not
    // only once a round of history release has run.
    if new_state {
        let now = oliviadb_core::clock::Clock::now_millis(&oliviadb_core::clock::SystemClock);
        mem.state.with_tree(|db| db.set_gc_watermark(now << oliviadb_core::clock::LOGICAL_BITS)).unwrap_or_else(|e| die(format!("memory: {e}")));
    }
    // From here the logs are replayed and reported: a refusal ends the start as an orderly stop.
    *starting() = Some(Starting { dir: cfg.dir.clone(), mem: mem.clone(), app: None });
    let access = cfg.access_profiles().unwrap_or_else(|e| die(e));
    let sinks = std::mem::take(&mut cfg.cdc_sinks);
    let core = oliviadb_mcp::Core::new(mem);
    let config_path = std::fs::canonicalize(&cfg_path).unwrap_or_else(|_| std::path::PathBuf::from(&cfg_path));
    oliviadb_server::warn_expiring(&cfg.auth.api_keys);
    let auth = std::mem::take(&mut cfg.auth);
    let mut app = App::new(core, auth, Arc::new(MemoryOnly)).with_config_path(config_path).with_observability(&telemetry);
    #[cfg(feature = "test-hooks")]
    if test_hooks {
        app = app.with_test_hooks();
    }
    match std::env::var("OLIVIADB_HOT_PROFILE").as_deref() {
        Ok("1") => app = app.with_hot_profiling(),
        Ok("0") | Err(std::env::VarError::NotPresent) => {}
        _ => die("OLIVIADB_HOT_PROFILE must be 0 or 1".into()),
    }
    let master = if cfg.audit_proposal_redacted {
        Some(KeyStore::master_from_file(&cfg.dir.join("master.key")).unwrap_or_else(|e| die(format!("master key: {e}"))))
    } else {
        None
    };
    let app = configure(app, &cfg, access, master.as_ref()).unwrap_or_else(|e| die(e));
    let mut app = app.with_native_data().unwrap_or_else(|e| die(format!("native aggregates: {e}")));
    // Records of subject aggregates whose keys are gone: known only with the schema, so after the
    // memory's own list above (OliviaDB/oliviadb#1045).
    if let Some(n) = &app.native {
        match n.missing_keys() {
            Ok(problems) => {
                for p in problems.iter().take(20) {
                    oliviadb_server::elog!(
                        "oliviadb-server: data key problem: {p}; reads of the records it protects fail, put the file back from a backup of the keys"
                    );
                }
                if problems.len() > 20 {
                    oliviadb_server::elog!("oliviadb-server: data key problem: {} more records without their key", problems.len() - 20);
                }
            }
            Err(e) => die(format!("native aggregates: {e}")),
        }
    }
    if let Some(n) = &app.native {
        oliviadb_server::elog!("{}", n.summary());
    }
    if let Some(d) = &cfg.dli {
        // Holds the databases' stores until the server ends; refused when a DL/I program
        // (or another server) holds one.
        let dli = oliviadb_server::dli::Dli::open_on(d, cfg.cache_bytes, process_node).unwrap_or_else(|e| die(format!("DL/I databases: {e}")));
        oliviadb_server::elog!("oliviadb-server DL/I databases, read only, held exclusively: {}", dli.databases().join(", "));
        if let Some(p) = &dli.programs {
            let mut g: Vec<String> = p.grants.iter().map(|(k, v)| format!("{k}: {}", v.join(" "))).collect();
            g.extend(p.tenant_grants.iter().map(|((t, k), v)| format!("{k} of tenant {t}: {}", v.join(" "))));
            g.sort();
            oliviadb_server::elog!("oliviadb-server DL/I programs through the native protocol; grants {}", g.join("; "));
        }
        for (_, line) in dli.notices(&app) {
            oliviadb_server::elog!("oliviadb-server: {line}");
        }
        app = app.with_dli(Arc::new(dli));
    }
    let history_before = oliviadb_core::retention::recorded_history(&cfg.dir.join(history::STATE_FILE));
    let keeper = Arc::new(Keeper::open(cfg.dir.join(history::STATE_FILE), cfg.history, had_data, Arc::new(SystemClock), Arc::new(MonotonicClock::default())));
    let aggregates = app.native.as_ref().and_then(|n| n.schema_history());
    oliviadb_server::elog!("oliviadb-server {}", history::effective(cfg.history, aggregates));
    for line in history::changes(&keeper, history_before, aggregates, SystemClock.now_millis()) {
        oliviadb_server::elog!("oliviadb-server {line}");
    }
    app.set_history(keeper);
    let app = Arc::new(app);
    if let Some(s) = starting().as_mut() {
        s.app = Some(app.clone());
    }
    #[cfg(unix)]
    {
        // SIGHUP: App::reload_api_keys, as POST /v1/admin/reload; the handler only sets a flag.
        let app = app.clone();
        std::thread::Builder::new()
            .name("reload".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    if RELOAD.swap(false, std::sync::atomic::Ordering::SeqCst) {
                        // Whatever a reload does, this thread stays for the next one.
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| app.reload_api_keys("SIGHUP", None)));
                    }
                }
            })
            .unwrap_or_else(|e| die(format!("reload thread: {e}")));
    }
    if let Err(e) = app.finish_interrupted_erasures(&|line| oliviadb_server::elog!("oliviadb-server: {line}")) {
        die(format!("native data: {e}"));
    }
    let _maint = app.spawn_native_maintenance(std::time::Duration::from_secs(1));
    let _history = app.spawn_history_release(std::time::Duration::from_secs(600));
    if let Some(plan) = cfg.pitr_archive.take() {
        oliviadb_server::pitr::spawn_archive(&app, cfg.dir.clone(), plan)
            .unwrap_or_else(|e| die(if e.starts_with("pitr_archive") { e } else { format!("pitr_archive: {e}") }));
        oliviadb_server::elog!("oliviadb-server PITR archive schedule on");
    }
    if app.native.is_some() && !cfg.type_stats_interval.is_zero() {
        oliviadb_server::typestats::spawn_sampler(&app, cfg.type_stats_interval);
    }
    for (sink, every) in sinks {
        sink.spawn(app.clone(), every);
    }
    let pem = cfg.tls.as_ref().map(|(c, k)| {
        let rd = |p: &std::path::Path| std::fs::read(p).unwrap_or_else(|e| die(format!("{}: {e}", p.display())));
        (rd(c), rd(k))
    });
    let reloadable = pem.as_ref().map(|(c, k)| oliviadb_server::tls_config_reloadable(c, k).unwrap_or_else(|e| die(e)));
    if let Some((_, r)) = &reloadable {
        app.set_tls(r);
    }
    let tls = reloadable.as_ref().map(|r| r.0.clone());
    if let Some((c, k)) = &cfg.tls {
        app.set_tls_files(c.clone(), k.clone());
    }
    if let Some(q) = &cfg.sql {
        let base = std::path::Path::new(&cfg_path).parent().unwrap_or(std::path::Path::new("."));
        let q = oliviadb_server::sql::SqlConfig::from_json_at(q, base).unwrap_or_else(|e| die(format!("sql: {e}")));
        if !cfg.staging {
            let users = cfg.sql.iter().flat_map(|s| s["users"].as_array().into_iter().flatten());
            for u in users.filter(|u| u["password"].as_str().is_some_and(|p| p.starts_with("plain:"))) {
                oliviadb_server::elog!(
                    "oliviadb-server: warning: sql user {}: the password is in clear text in the configuration (plain:, for tests); write a SCRAM-SHA-256 verifier (oliviadb-sql-server --scram)",
                    u["name"].as_str().unwrap_or("?")
                );
            }
        }
        let at = oliviadb_server::sql::start(app.clone(), &q, pem.as_ref().map(|(c, k)| (&c[..], &k[..]))).unwrap_or_else(|e| die(e));
        let what = match (q.users.is_empty(), q.dli_users.is_empty()) {
            (false, false) => "the native aggregates and the DL/I databases",
            (false, true) => "the native aggregates",
            _ => "the DL/I databases",
        };
        let mode = if q.writes { "writes on the DL/I databases as DL/I calls" } else { "read only" };
        oliviadb_server::elog!("oliviadb-server SQL projection of {what} on {at} (PostgreSQL protocol, {mode})");
    }
    // Workers: twice the CPUs, at least 16 (OLIVIADB_WORKER_THREADS overrides). A table read that
    // misses the block cache blocks the worker that makes it; with more workers than CPUs the
    // other connections keep running, and up to three quarters of the workers read in place
    // (`wire::set_inline_reads`) instead of paying `block_in_place`'s thread hand-offs.
    let cpus = std::thread::available_parallelism().map_or(4, |n| n.get());
    let workers = match std::env::var("OLIVIADB_WORKER_THREADS") {
        Ok(v) => v.parse::<usize>().ok().filter(|n| (1..=1024).contains(n)).unwrap_or_else(|| die("OLIVIADB_WORKER_THREADS: a number from 1 to 1024".into())),
        Err(_) => (cpus * 2).max(16),
    };
    oliviadb_server::wire::configure_reads(workers);
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(workers).enable_all().build().unwrap_or_else(|e| die(format!("server runtime: {e}")));
    rt.block_on(async {
        #[cfg(unix)]
        shutdown_on_signal(app.clone(), cfg.shutdown_grace, cfg.shutdown_linger, cfg.dir.clone());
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
            let l = owner_socket(path, cfg.native_socket_group).unwrap_or_else(|e| die(format!("{}: {e}", path.display())));
            oliviadb_server::elog!("oliviadb-server native protocol on {}", path.display());
            let (app, limits) = (app.clone(), cfg.native_limits.clone());
            tokio::spawn(async move { oliviadb_server::wire::serve_unix(app, l, limits).await.unwrap_or_else(|e| die(format!("native Unix listener: {e}"))) });
        }
        // The Unix socket of DL/I programs on this host (the native protocol without TLS; the
        // socket's permissions guard it).
        #[cfg(unix)]
        if let Some((path, group)) = cfg.dli.as_ref().and_then(|d| d.programs.as_ref()).and_then(|p| Some((p.unix.clone()?, p.unix_group))) {
            let l = owner_socket(&path, group).unwrap_or_else(|e| die(format!("{}: {e}", path.display())));
            oliviadb_server::elog!("oliviadb-server DL/I programs on {}", path.display());
            let (app, limits) = (app.clone(), cfg.native_limits.clone());
            tokio::spawn(async move { oliviadb_server::wire::serve_unix(app, l, limits).await.unwrap_or_else(|e| die(format!("DL/I Unix listener: {e}"))) });
        }
        let l = tokio::net::TcpListener::bind(&cfg.listen).await.unwrap_or_else(|e| die(format!("{}: {e}", cfg.listen)));
        // Refused here, before "listening" is said: `serve` refuses it too, but only after the line.
        if tls.is_none() && !l.local_addr().unwrap().ip().is_loopback() {
            die(format!("{}: plain HTTP is only served on a loopback address; configure TLS", l.local_addr().unwrap()));
        }
        // Every listener is bound: a later failure is that of a running server.
        starting().take();
        oliviadb_server::elog!("oliviadb-server {}", oliviadb_core::build_info::LINE);
        oliviadb_server::elog!(
            "oliviadb-server listening on {} ({})",
            l.local_addr().unwrap(),
            if tls.is_some() { "TLS 1.3" } else { "plain HTTP, loopback only" }
        );
        oliviadb_server::elog!("oliviadb-server {}", cfg.http_limits.rates_line());
        if erasures_left > 0 {
            app.finish_erasures_in_background(|line| oliviadb_server::elog!("oliviadb-server: {line}")).unwrap_or_else(|e| die(e));
        }
        oliviadb_server::serve(app, l, tls).await.unwrap_or_else(|e| die(format!("HTTP listener: {e}")));
    });
    remove_ephemeral_dir();
}

/// The start's line about one data key problem. The advice is said once: some problems carry
/// it in their own text (OliviaDB/oliviadb#995).
fn key_problem_line(p: &str) -> String {
    let advice = if p.contains("from a backup of the keys") { "" } else { ", put the file back from a backup of the keys" };
    format!("oliviadb-server: data key problem: {p}; reads of the records it protects fail{advice}")
}

#[cfg(test)]
mod key_problem_tests {
    #[test]
    fn the_advice_is_said_once() {
        let lost = oliviadb_memory::crypto::CryptoError::Lost("keys/6b".into()).to_string();
        for p in [lost.as_str(), "/d/keys/6b: the key file does not open under the master key"] {
            let line = super::key_problem_line(p);
            assert_eq!(line.matches("from a backup of the keys").count(), 1, "{line}");
            assert!(line.contains("reads of the records it protects fail"), "{line}");
        }
    }
}
