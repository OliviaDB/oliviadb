// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! `oliviadb-server --config FILE`: the network API (agent memory) over HTTPS.
//! `oliviadb-server --hash-key KEY`: the digest to put in `api_keys[].sha256`.

use oliviadb_memory::crypto::KeyStore;
use oliviadb_memory::{Config as MemConfig, Memory};
use oliviadb_server::config::Config;
use oliviadb_server::{App, MemoryOnly};
use std::sync::Arc;

/// The server's allocator: mimalloc (MIT). With glibc's allocator, `malloc` and `free` took
/// 27-34 % of the CPU of a large read with 16 clients (docs/benchmarks.md, "Why reads are
/// slower"): many threads allocating and freeing small objects.
#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn die(m: String) -> ! {
    eprintln!("{m}");
    std::process::exit(2)
}

/// `oliviadb-server memory-index build|drop|purge --dir DIR [--master-key FILE]`: the recall
/// index of the agent memory in DIR (the server's `<dir>/memory`; the master key defaults
/// to `DIR/../master.key`, where the server keeps it). Spec memory-index.md, "Upgrade" and
/// "Erasure". The server must not be running on DIR.
fn memory_index(args: &[String]) {
    let get = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let usage = "usage: oliviadb-server memory-index build|drop|purge --dir DIR [--master-key FILE]";
    let op = args.first().cloned().unwrap_or_else(|| die(usage.into()));
    let dir = std::path::PathBuf::from(get("--dir").unwrap_or_else(|| die(usage.into())));
    let key = get("--master-key").map(std::path::PathBuf::from).unwrap_or_else(|| dir.join("..").join("master.key"));
    let master = KeyStore::master_from_file(&key).unwrap_or_else(|e| die(format!("master key {}: {e}", key.display())));
    let mc = MemConfig::new(&dir, master);
    match op.as_str() {
        "build" => {
            let n = Memory::build_index(mc, |tree, n| eprintln!("memory-index build: {tree} tree, {n} records"))
                .unwrap_or_else(|e| die(format!("memory-index build: {e}")));
            println!("memory-index build: {n} records indexed; the index is complete");
        }
        "drop" => {
            let n = Memory::drop_index(mc).unwrap_or_else(|e| die(format!("memory-index drop: {e}")));
            println!("memory-index drop: {n} entries removed; run memory-index build");
        }
        "purge" => {
            let m = Memory::open(mc).unwrap_or_else(|e| die(format!("memory: {e}")));
            m.purge_index().unwrap_or_else(|e| die(format!("memory-index purge: {e}")));
            println!("memory-index purge: done");
        }
        _ => die(usage.into()),
    }
}

fn main() {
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
    let mut cfg = Config::load(std::path::Path::new(&get("--config").unwrap_or_else(|| die("--config FILE is required".into())))).unwrap_or_else(|e| die(e));
    std::fs::create_dir_all(&cfg.dir).unwrap_or_else(|e| die(format!("{}: {e}", cfg.dir.display())));
    let master = KeyStore::master_from_file(&cfg.dir.join("master.key")).unwrap_or_else(|e| die(format!("master key: {e}")));
    let mut mc = MemConfig::new(cfg.dir.join("memory"), master);
    mc.cache_bytes = cfg.cache_bytes;
    if let Some(b) = cfg.recall_index_bytes {
        mc.index_budget_bytes = b;
    }
    let mem = Arc::new(Memory::open(mc).unwrap_or_else(|e| die(format!("memory: {e}"))));
    let access = cfg.access_profiles().unwrap_or_else(|e| die(e));
    let sinks = std::mem::take(&mut cfg.cdc_sinks);
    let core = oliviadb_mcp::Core::new(mem);
    core.set_watch_limits(cfg.watch_limits.clone());
    core.set_confirm_base(&format!("{}/v1/admin/confirmations/", cfg.public_url));
    let mut app = App::new(core, cfg.auth, Arc::new(MemoryOnly));
    app.streams = cfg.stream_limits.clone();
    if let Some(p) = &cfg.audit_log {
        let f = std::fs::OpenOptions::new().create(true).append(true).open(p).unwrap_or_else(|e| die(format!("{}: {e}", p.display())));
        app = app.with_audit(Box::new(f));
    }
    if let Some(ap) = access {
        app = app.with_profiles(ap);
    }
    let mut app = app.with_native_data().unwrap_or_else(|e| die(format!("native aggregates: {e}")));
    if let Some(n) = &app.native {
        eprintln!("{}", n.summary());
    }
    if let Some(d) = &cfg.dli {
        // Holds the databases' stores until the server ends; refused when a DL/I program
        // (or another server) holds one.
        let dli = oliviadb_server::dli::Dli::open(d).unwrap_or_else(|e| die(format!("DL/I databases: {e}")));
        eprintln!("oliviadb-server DL/I databases, read only, held exclusively: {}", dli.databases().join(", "));
        if let Some(p) = &dli.programs {
            let mut g: Vec<String> = p.grants.iter().map(|(k, v)| format!("{k}: {}", v.join(" "))).collect();
            g.sort();
            eprintln!("oliviadb-server DL/I programs through the native protocol; grants {}", g.join("; "));
        }
        app.dli = Some(Arc::new(dli));
    }
    let app = Arc::new(app);
    app.spawn_native_maintenance(std::time::Duration::from_secs(1));
    for (sink, every) in sinks {
        sink.spawn(app.clone(), every);
    }
    let tls = cfg.tls.as_ref().map(|(c, k)| {
        let rd = |p: &std::path::Path| std::fs::read(p).unwrap_or_else(|e| die(format!("{}: {e}", p.display())));
        oliviadb_server::tls_config(&rd(c), &rd(k)).unwrap_or_else(|e| die(e))
    });
    let rt = tokio::runtime::Runtime::new().unwrap_or_else(|e| die(e.to_string()));
    rt.block_on(async {
        if let Some(addr) = &cfg.resp_listen {
            let l = tokio::net::TcpListener::bind(addr).await.unwrap_or_else(|e| die(format!("{addr}: {e}")));
            eprintln!(
                "oliviadb-server Redis-protocol facade on {} ({})",
                l.local_addr().unwrap(),
                if tls.is_some() { "TLS 1.3" } else { "plain, loopback only" }
            );
            let (app, tls) = (app.clone(), tls.clone());
            tokio::spawn(async move { oliviadb_server::resp::serve(app, l, tls).await.unwrap_or_else(|e| die(e.to_string())) });
        }
        if let Some(addr) = &cfg.native_listen {
            let l = tokio::net::TcpListener::bind(addr).await.unwrap_or_else(|e| die(format!("{addr}: {e}")));
            let local = l.local_addr().unwrap();
            if tls.is_none() && !local.ip().is_loopback() && cfg.native_plaintext_remote {
                eprintln!("oliviadb-server WARNING: the native protocol on {local} is served in plain text to other hosts (native_plaintext_remote)");
            }
            eprintln!("oliviadb-server native protocol on {local} ({})", if tls.is_some() { "TLS 1.3" } else { "plain" });
            let (app, tls, limits, remote) = (app.clone(), tls.clone(), cfg.native_limits.clone(), cfg.native_plaintext_remote);
            tokio::spawn(async move { oliviadb_server::wire::serve(app, l, tls, limits, remote).await.unwrap_or_else(|e| die(e.to_string())) });
        }
        #[cfg(unix)]
        if let Some(path) = &cfg.native_socket {
            let _ = std::fs::remove_file(path);
            let l = tokio::net::UnixListener::bind(path).unwrap_or_else(|e| die(format!("{}: {e}", path.display())));
            eprintln!("oliviadb-server native protocol on {}", path.display());
            let (app, limits) = (app.clone(), cfg.native_limits.clone());
            tokio::spawn(async move { oliviadb_server::wire::serve_unix(app, l, limits).await.unwrap_or_else(|e| die(e.to_string())) });
        }
        // The Unix socket of DL/I programs on this host (the native protocol without TLS; the
        // socket's permissions guard it).
        #[cfg(unix)]
        if let Some(path) = cfg.dli.as_ref().and_then(|d| d.programs.as_ref()).and_then(|p| p.unix.clone()) {
            let _ = std::fs::remove_file(&path);
            let l = tokio::net::UnixListener::bind(&path).unwrap_or_else(|e| die(format!("{}: {e}", path.display())));
            eprintln!("oliviadb-server DL/I programs on {}", path.display());
            let (app, limits) = (app.clone(), cfg.native_limits.clone());
            tokio::spawn(async move { oliviadb_server::wire::serve_unix(app, l, limits).await.unwrap_or_else(|e| die(e.to_string())) });
        }
        let l = tokio::net::TcpListener::bind(&cfg.listen).await.unwrap_or_else(|e| die(format!("{}: {e}", cfg.listen)));
        eprintln!("oliviadb-server listening on {} ({})", l.local_addr().unwrap(), if tls.is_some() { "TLS 1.3" } else { "plain HTTP, loopback only" });
        oliviadb_server::serve(app, l, tls).await.unwrap_or_else(|e| die(e.to_string()));
    });
}
