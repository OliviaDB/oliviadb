// SPDX-License-Identifier: Apache-2.0
//! `oliviadb-sql-server --config FILE`: the SQL projection of a replica on one node (a single
//! node or a standby that applies the change stream itself), over the PostgreSQL wire
//! protocol. `oliviadb-sql-server --scram` reads a password from standard input (its first line)
//! and prints its verifier for the configuration; a password on the command line is refused, since
//! other users of the machine see the command lines of its processes.
//!
//! Configuration (JSON): `"listen"` (address, default 127.0.0.1:5432), `"replica"` and
//! `"library"` (directories, relative to the file), `"databases"` (optional: the DBDs
//! served; default those the users' PSBs name), `"tls": {"cert", "key"}` (PEM files),
//! `"require_tls"` (default true when `tls` is set: a connection that has not negotiated TLS is refused
//! with SQLSTATE 28000; `false` admits plaintext beside TLS), `"require_tls13"` (default false:
//! TLS 1.2 and 1.3; true: 1.3 only),
//! `"key_file"` (32 bytes: the key of TOKEN masks; the agent API's key file gives the
//! same tokens), `"users"` (see `oliviadb_sql::server::users_from_json`).
//!
//! Connections: `"max_connections"` (default 100; one more is refused with SQLSTATE 53300),
//! `"max_connections_per_address"` (default 0: no limit per client address),
//! `"auth_timeout_ms"` (default 60000: a client that has not authenticated by then is
//! disconnected) and `"idle_timeout_ms"` (default 0: an authenticated session may stay idle).
//! Messages before authentication are at most 10,000 bytes.
//!
//! Initial load and change stream: `"load": [{"dbd": D, "unload": FILE, "format": F}]`
//! loads an unloaded database into a replica directory that did not exist yet; `"apply":
//! [FILE, ...]` applies change logs (units already applied are skipped, so a restart
//! applies nothing twice). Both need the build's readers of source system formats: this
//! binary has none and refuses them; the enterprise build (`oliviadb-ha-node --sql`) reads IMS
//! HD unloads (format `hd`, the default, and the other `oliviadb-dli-migrate` formats) and IMS
//! logs with data capture records.

use oliviadb_sql::server::{from_config, single};
use std::sync::Arc;

fn die(m: String) -> ! {
    eprintln!("oliviadb-sql-server: {m}");
    std::process::exit(2)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().skip(1).any(|a| a == "--version" || a == "-V") {
        println!("oliviadb-sql-server {}", oliviadb_core::build_info::LINE);
        return;
    }
    let get = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    if args.iter().filter(|a| *a == "--config").count() > 1 {
        die("--config was given twice".into());
    }
    if let Some(i) = args.iter().position(|a| a == "--scram") {
        if args.get(i + 1).is_some_and(|a| !a.starts_with("--")) {
            die("--scram takes the password on standard input, not on the command line".into());
        }
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).unwrap_or_else(|e| die(format!("standard input: {e}")));
        let pw = line.strip_suffix('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).unwrap_or(&line);
        if pw.is_empty() {
            die("--scram: no password on standard input".into());
        }
        println!("{}", oliviadb_sql::server::scram_verifier(pw));
        return;
    }
    let path = get("--config").unwrap_or_else(|| die("--config FILE is required".into()));
    let (mut server, listen) = from_config(std::path::Path::new(&path), single()).unwrap_or_else(|e| die(e));
    let telemetry = oliviadb_observe::otlp::Config::from_env()
        .and_then(|cfg| oliviadb_observe::otlp::Otlp::start(&cfg, "oliviadb-sql-server"))
        .unwrap_or_else(|e| die(format!("observability: {e}")));
    server.observe = telemetry.observe.clone();
    let l = std::net::TcpListener::bind(&listen).unwrap_or_else(|e| die(format!("{listen}: {e}")));
    eprintln!("oliviadb-sql-server {}", oliviadb_core::build_info::LINE);
    eprintln!("oliviadb-sql-server listening on {}", l.local_addr().unwrap());
    Arc::new(server).serve(l);
}
