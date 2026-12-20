// SPDX-License-Identifier: Apache-2.0
//! `oliviadb-mcp --dir DIR --tenant T --principal P [--teams a,b] [--scopes read,memory,admin]
//! [--models [--no-rerank]]`: MCP server on stdio. The key file is DIR/master.key (created on first use).
//! With `--models` (build feature `models`) the CPU embedder, the cross-encoder reranker and
//! the injection guard are loaded from $OLIVIADB_MODELS (embedder bge-small-en-v1.5; reranker
//! ms-marco-MiniLM-L6-v2 over the best 80 candidates, about 1.1 s of CPU per recall);
//! `--no-rerank` leaves the reranker out.

use oliviadb_mcp::{Profile, Server};
use oliviadb_memory::crypto::KeyStore;
use oliviadb_memory::{Config, Memory};
use std::sync::Arc;

const USAGE: &str = "usage: oliviadb-mcp --dir DIR --tenant TENANT --principal PRINCIPAL [--teams a,b] [--scopes read,write,admin,memory_audit] [--models [--no-rerank]]\n       oliviadb-mcp --help | --version";

/// Usage error: the message and the usage on standard error, exit 2 (never a panic).
fn usage_error(msg: &str) -> ! {
    eprintln!("oliviadb-mcp: {msg}\n{USAGE}");
    std::process::exit(2);
}

/// The profiles of `--profiles`: a comma-separated list of the four names; any other name is
/// an error, not dropped (a typo in `memory` would silently remove the write tools; #261).
fn parse_profiles(flag: &str, list: &str) -> Result<Vec<Profile>, String> {
    list.split(',')
        .map(|p| match p.trim() {
            "read" => Ok(Profile::Read),
            "write" | "memory" => Ok(Profile::Memory),
            "admin" => Ok(Profile::Admin),
            "memory_audit" => Ok(Profile::MemoryAudit),
            other => Err(format!("{flag}: unknown key scope {other:?} (read, write, admin, memory_audit)")),
        })
        .collect()
}

/// The uid this process runs as (Linux), for the message that tells an operator which owner a mounted
/// volume needs.
#[cfg(unix)]
fn run_uid() -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/proc/self").ok().map(|m| m.uid())
}

/// No uid outside Unix: the message then leaves it out.
#[cfg(not(unix))]
fn run_uid() -> Option<u32> {
    None
}

/// The data directory or its key file cannot be used: name the path, the cause and the uid, exit 1.
fn cannot_write(path: &std::path::Path, cause: &str) -> ! {
    let who = run_uid().map(|u| format!("the process runs as uid {u}; ")).unwrap_or_default();
    let who = format!("; {who}give it a directory it can write (in the image: mount a volume that user owns)");
    eprintln!("oliviadb-mcp: cannot use {}: {cause}{who}", path.display());
    std::process::exit(1);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().skip(1).any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return;
    }
    if args.iter().skip(1).any(|a| a == "--version" || a == "-V") {
        println!("oliviadb-mcp {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    // A flag this command does not have, or text that is not a flag's value, is refused by name: a mistyped
    // `--scope`, or one quoted argument `"--scopes read,write"`, must not start a server that ignores it (issue 598).
    {
        const WITH_VALUE: [&str; 6] = ["--dir", "--tenant", "--principal", "--teams", "--scopes", "--profiles"];
        const SWITCHES: [&str; 2] = ["--models", "--no-rerank"];
        let mut i = 1;
        while i < args.len() {
            let a = args[i].as_str();
            if WITH_VALUE.contains(&a) {
                i += 2;
            } else if SWITCHES.contains(&a) {
                i += 1;
            } else {
                usage_error(&format!("unknown argument {a:?}"));
            }
        }
    }
    let get = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let need = |k: &str| get(k).unwrap_or_else(|| usage_error(&format!("{k} VALUE is required")));
    // `--scopes` is the name (issue 257); `--profiles` stays as the deprecated alias.
    if get("--scopes").is_some() && get("--profiles").is_some() {
        usage_error("give --scopes or its deprecated alias --profiles, not both");
    }
    let (flag, list) = match (get("--scopes"), get("--profiles")) {
        (Some(l), _) => ("--scopes", l),
        (None, Some(l)) => ("--profiles", l),
        (None, None) => ("--scopes", "read".into()),
    };
    let profiles = parse_profiles(flag, &list).unwrap_or_else(|e| usage_error(&e));
    let (tenant, principal) = (need("--tenant"), need("--principal"));
    let dir = std::path::PathBuf::from(need("--dir"));
    // A directory the process cannot write is an operator's mistake: one line, exit 1, no panic (#553).
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| cannot_write(&dir, &e.to_string()));
    let key_file = dir.join("master.key");
    let master = KeyStore::master_from_file(&key_file).unwrap_or_else(|e| cannot_write(&key_file, &e.to_string()));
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
    let teams = get("--teams").map(|t| t.split(',').map(String::from).collect()).unwrap_or_default();
    let srv = Server::new(mem, &tenant, &principal, teams, profiles);
    let otlp = oliviadb_observe::otlp::Config::from_env()
        .and_then(|cfg| oliviadb_observe::otlp::Otlp::start(&cfg, "oliviadb-mcp"))
        .unwrap_or_else(|e| panic!("observability: {e}"));
    let stdin = std::io::stdin();
    srv.serve_observed(stdin.lock(), std::io::stdout().lock(), &otlp.observe).expect("stdio");
}
