// SPDX-License-Identifier: Apache-2.0
//! `oliviadb-mcp --dir DIR --tenant T --principal P [--teams a,b] [--scopes read,memory,admin]
//! [--models [--no-rerank]]`: MCP server on stdio. The key file is DIR/master.key (created on first use).
//! With `--models` (build feature `models`) the CPU embedder, the cross-encoder reranker and
//! the injection guard are loaded from $OLIVIADB_MODELS (embedder bge-small-en-v1.5; reranker
//! ms-marco-MiniLM-L6-v2 over the best 80 candidates, about 1.1 s of CPU per recall);
//! `--no-rerank` leaves the reranker out.

use oliviadb_mcp::{Profile, Server, ToolGroups};
use oliviadb_memory::crypto::KeyStore;
use oliviadb_memory::{Config, Memory};
use std::sync::Arc;

const USAGE: &str = "usage: oliviadb-mcp --dir DIR --tenant TENANT --principal PRINCIPAL [--teams a,b] [--scopes read,write,admin] [--tools memory,memory-core,state,swarm] [--models [--no-rerank]]\n       oliviadb-mcp --help | --version\n       deprecated aliases: --profiles (use --scopes), scope memory (use write)";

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
            "memory_audit" => {
                Err(format!("{flag}: memory_audit is only served by oliviadb-server (the operator audit view routes over HTTP, not stdio oliviadb-mcp)"))
            }
            other => Err(format!("{flag}: unknown key scope {other:?} (read, write, admin)")),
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

/// The data directory cannot be opened: one line that names it and the cause, exit 1, never a
/// panic. When the cause is that the process may not write there, the line says as which user it
/// runs.
fn cannot_open(dir: &std::path::Path, cause: &str) -> ! {
    // EPERM, EACCES, EROFS.
    let denied = ["(os error 1)", "(os error 13)", "(os error 30)"].iter().any(|e| cause.contains(e));
    let who = run_uid().map(|u| format!("the process runs as uid {u}; ")).unwrap_or_default();
    let advice = if denied { format!("; {who}give it a directory it can write (in the image: mount a volume that user owns)") } else { String::new() };
    eprintln!("oliviadb-mcp: cannot open {}: {}{advice}", dir.display(), cause.replace('\n', " "));
    std::process::exit(1);
}

/// Any other failure of the start or of the session: one line, exit 1.
fn fail(msg: &str) -> ! {
    eprintln!("oliviadb-mcp: {}", msg.replace('\n', " "));
    std::process::exit(1);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().skip(1).any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return;
    }
    if args.iter().skip(1).any(|a| a == "--version" || a == "-V") {
        println!("oliviadb-mcp {}", oliviadb_core::build_info::LINE);
        return;
    }
    // A flag this command does not have, or text that is not a flag's value, is refused by name: a mistyped
    // `--scope`, or one quoted argument `"--scopes read,write"`, must not start a server that ignores it (issue 598).
    {
        const WITH_VALUE: [&str; 7] = ["--dir", "--tenant", "--principal", "--teams", "--scopes", "--profiles", "--tools"];
        const SWITCHES: [&str; 2] = ["--models", "--no-rerank"];
        let mut i = 1;
        while i < args.len() {
            let a = args[i].as_str();
            if WITH_VALUE.contains(&a) {
                if args[1..i].iter().any(|b| b == a) {
                    usage_error(&format!("{a} was given twice"));
                }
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
        (None, Some(l)) => {
            eprintln!("oliviadb-mcp: deprecation: --profiles is deprecated; use --scopes");
            ("--profiles", l)
        }
        (None, None) => ("--scopes", "read".into()),
    };
    if list.split(',').any(|p| p.trim() == "memory") {
        eprintln!("oliviadb-mcp: deprecation: scope \"memory\" is deprecated; use \"write\"");
    }
    let profiles = parse_profiles(flag, &list).unwrap_or_else(|e| usage_error(&e));
    let groups = get("--tools").map(|l| ToolGroups::parse(l.split(',')).unwrap_or_else(|e| usage_error(&format!("--tools: {e}"))));
    let (tenant, principal) = (need("--tenant"), need("--principal"));
    let dir = std::path::PathBuf::from(need("--dir"));
    // A directory the process cannot write, or one that does not open, is for the operator: one
    // line, exit 1, no panic (#553, #1051). A new one is its user's alone (#1159).
    oliviadb_core::vfs::private_dirs(&dir).unwrap_or_else(|e| cannot_open(&dir, &e.to_string()));
    let key_file = dir.join("master.key");
    let master = KeyStore::master_from_file(&key_file).unwrap_or_else(|e| {
        let e = e.to_string();
        let named = e.contains(&key_file.display().to_string());
        cannot_open(&dir, &if named { e } else { format!("{}: {e}", key_file.display()) })
    });
    #[allow(unused_mut)]
    let mut cfg = Config::new(dir.join("memory"), master);
    if args.iter().any(|a| a == "--models") {
        #[cfg(feature = "models")]
        {
            let m = oliviadb_models::models_dir();
            let missing = |what: &str, e: String| -> ! { fail(&format!("{what} (run tools/fetch-models.sh): {e}")) };
            cfg.embedder = Arc::new(oliviadb_models::default_embedder(&m).unwrap_or_else(|e| missing("embedder", e.to_string())));
            if !args.iter().any(|a| a == "--no-rerank") {
                cfg.reranker = Some(Arc::new(oliviadb_models::default_reranker(&m).unwrap_or_else(|e| missing("reranker", e.to_string()))));
            }
            cfg.guard = Some(Arc::new(oliviadb_models::InjectionDetector::load(&m).unwrap_or_else(|e| missing("injection guard", e.to_string()))));
        }
        #[cfg(not(feature = "models"))]
        {
            eprintln!("built without the `models` feature");
            std::process::exit(2);
        }
    }
    // A server's data directory is refused as the server refuses it: the open would cut the damage.
    oliviadb_memory::stopped::refuse_loss(&dir).unwrap_or_else(|e| cannot_open(&dir, &e));
    let mem = Arc::new(Memory::open(cfg).unwrap_or_else(|e| cannot_open(&dir, &e.to_string())));
    mem.finish_interrupted_erasures(&|line| eprintln!("oliviadb-mcp: {line}")).unwrap_or_else(|e| cannot_open(&dir, &e.to_string()));
    let teams = get("--teams").map(|t| t.split(',').map(String::from).collect()).unwrap_or_default();
    let srv = Server::new(mem, &tenant, &principal, teams, profiles).with_tool_groups(groups);
    let otlp = oliviadb_observe::otlp::Config::from_env()
        .and_then(|cfg| oliviadb_observe::otlp::Otlp::start(&cfg, "oliviadb-mcp"))
        .unwrap_or_else(|e| fail(&format!("observability: {e}")));
    let stdin = std::io::stdin();
    srv.serve_observed(stdin.lock(), std::io::stdout().lock(), &otlp.observe).unwrap_or_else(|e| fail(&format!("stdio: {e}")));
}
