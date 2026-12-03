// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! `oliviadb-mcp --dir DIR --tenant T --principal P [--teams a,b] [--profiles read,memory,admin]
//! [--models [--no-rerank]]`: MCP server on stdio. The key file is DIR/master.key (created on first use).
//! With `--models` (build feature `models`) the CPU embedder, the cross-encoder reranker and
//! the injection guard are loaded from $OLIVIADB_MODELS (embedder bge-small-en-v1.5; reranker
//! ms-marco-MiniLM-L6-v2 over the best 80 candidates, about 1.1 s of CPU per recall);
//! `--no-rerank` leaves the reranker out.

use oliviadb_mcp::{Profile, Server};
use oliviadb_memory::crypto::KeyStore;
use oliviadb_memory::{Config, Memory};
use std::sync::Arc;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let get = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let dir = std::path::PathBuf::from(get("--dir").expect("--dir"));
    std::fs::create_dir_all(&dir).expect("data directory");
    let master = KeyStore::master_from_file(&dir.join("master.key")).expect("master key");
    #[allow(unused_mut)]
    let mut cfg = Config::new(dir.join("memory"), master);
    if args.iter().any(|a| a == "--models") {
        #[cfg(feature = "models")]
        {
            let m = oliviadb_models::models_dir();
            cfg.embedder = Arc::new(oliviadb_models::default_embedder(&m).expect("embedder (run tools/fetch-models.sh)"));
            if !args.iter().any(|a| a == "--no-rerank") {
                cfg.reranker = Some(Arc::new(oliviadb_models::default_reranker(&m).expect("reranker (run tools/fetch-models.sh)")));
            }
            cfg.guard = Some(Arc::new(oliviadb_models::InjectionDetector::load(&m).expect("injection guard")));
        }
        #[cfg(not(feature = "models"))]
        {
            eprintln!("built without the `models` feature");
            std::process::exit(2);
        }
    }
    let mem = Arc::new(Memory::open(cfg).expect("memory"));
    let profiles: Vec<Profile> = get("--profiles")
        .unwrap_or_else(|| "read".into())
        .split(',')
        .filter_map(|p| match p.trim() {
            "read" => Some(Profile::Read),
            "memory" => Some(Profile::Memory),
            "admin" => Some(Profile::Admin),
            _ => None,
        })
        .collect();
    let teams = get("--teams").map(|t| t.split(',').map(String::from).collect()).unwrap_or_default();
    let srv = Server::new(mem, &get("--tenant").expect("--tenant"), &get("--principal").expect("--principal"), teams, profiles);
    let stdin = std::io::stdin();
    srv.serve(stdin.lock(), std::io::stdout().lock()).expect("stdio");
}
