// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! `oliviadb-sql-server --config FILE`: the SQL projection of a replica on one node (a single
//! node or a standby that applies the change stream itself), over the PostgreSQL wire
//! protocol. `oliviadb-sql-server --scram PASSWORD` prints a password verifier for the
//! configuration.
//!
//! Configuration (JSON): `"listen"` (address, default 127.0.0.1:5432), `"replica"` and
//! `"library"` (directories, relative to the file), `"databases"` (optional: the DBDs
//! served; default those the users' PSBs name), `"tls": {"cert", "key"}` (PEM files),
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
    let get = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    if let Some(p) = get("--scram") {
        println!("{}", oliviadb_sql::server::scram_verifier(&p));
        return;
    }
    let path = get("--config").unwrap_or_else(|| die("--config FILE is required".into()));
    let (server, listen) = from_config(std::path::Path::new(&path), single()).unwrap_or_else(|e| die(e));
    let l = std::net::TcpListener::bind(&listen).unwrap_or_else(|e| die(format!("{listen}: {e}")));
    eprintln!("oliviadb-sql-server listening on {}", l.local_addr().unwrap());
    Arc::new(server).serve(l);
}
