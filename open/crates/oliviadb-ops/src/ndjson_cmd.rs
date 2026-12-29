// SPDX-License-Identifier: Apache-2.0
//! `oliviadb export` and `oliviadb import` (docs/operations.md): NDJSON export and import of
//! native aggregates over the HTTP(S) network API, governed by the caller's API key and access
//! profile.

use crate::cli::usage_err;
use oliviadb_backfill::http::HttpApi;
use oliviadb_backfill::ndjson::{self, ExportOptions, ImportMode, ImportOptions};
use serde_json::json;
use std::fs;
use std::io::{BufWriter, Read, Write};
use std::path::PathBuf;

pub const EXPORT_USAGE: &str =
    "  oliviadb export --server URL --aggregate TYPE [--tree] [--as-of VERSION] --out FILE [--force] [--key-file FILE] [--ca-file FILE] [--page N] [--concurrency N] [--json]
              (the API key: --key-file (`-`: standard input), or the variable OLIVIADB_KEY; the CA file: --ca-file, or OLIVIADB_CA_FILE; use --out - for standard output)";

pub const IMPORT_USAGE: &str =
    "  oliviadb import --server URL --in FILE [--mode insert|put] [--parallel N] [--resume FILE] [--key-file FILE] [--ca-file FILE] [--json]
              (the API key: --key-file (`-`: standard input), or the variable OLIVIADB_KEY; the CA file: --ca-file, or OLIVIADB_CA_FILE)";

/// The API key of a command that talks to a server: the file `--key-file FILE` names, standard input
/// for `--key-file -`, else the variable OLIVIADB_KEY (one convention for every command, issue 263).
pub(crate) fn read_key(key_file: Option<PathBuf>) -> Result<String, String> {
    match key_file {
        Some(p) if p.as_os_str() == "-" => {
            let mut s = String::new();
            std::io::stdin().read_to_string(&mut s).map_err(|e| format!("standard input: {e}"))?;
            Ok(s.trim().to_string())
        }
        Some(p) => Ok(fs::read_to_string(&p).map_err(|e| crate::cli::path_err(&p, e))?.trim().to_string()),
        None => {
            std::env::var("OLIVIADB_KEY").map_err(|_| usage_err("an API key is required: --key-file FILE (`-`: standard input) or the variable OLIVIADB_KEY"))
        }
    }
}

/// The CA file of the server's certificate: `--ca-file FILE` (`--ca` is the same), else OLIVIADB_CA_FILE
/// (the name the client libraries use).
pub(crate) fn ca_file(flag: Option<PathBuf>) -> Option<PathBuf> {
    flag.or_else(|| std::env::var_os("OLIVIADB_CA_FILE").filter(|v| !v.is_empty()).map(PathBuf::from))
}

pub fn run_export(argv: &[String], out: &mut dyn Write) -> Result<i32, String> {
    let (mut server, mut aggregate, mut out_file, mut key_file, mut ca) = (None, None, None, None, None);
    let (mut tree, mut as_of, mut page, mut as_json, mut concurrency) = (false, None, None, false, None);
    let mut force = false;
    let mut i = 0;
    while i < argv.len() {
        let flag = argv[i].as_str();
        let mut val = || -> Result<String, String> {
            i += 1;
            argv.get(i).cloned().ok_or_else(|| usage_err(format!("{flag} needs a value")))
        };
        match flag {
            "--server" => server = Some(val()?),
            "--aggregate" => aggregate = Some(val()?),
            "--tree" => tree = true,
            "--as-of" => as_of = Some(val()?.parse::<u64>().map_err(|_| usage_err("--as-of takes an unsigned version"))?),
            "--out" => out_file = Some(PathBuf::from(val()?)),
            "--force" => force = true,
            "--key-file" => key_file = Some(PathBuf::from(val()?)),
            "--ca" | "--ca-file" => ca = Some(PathBuf::from(val()?)),
            "--page" => page = Some(val()?.parse::<usize>().map_err(|_| usage_err("--page takes a number (1 to 1000)"))?),
            "--concurrency" => {
                concurrency =
                    Some(val()?.parse::<usize>().ok().filter(|n| (1..=64).contains(n)).ok_or_else(|| usage_err("--concurrency takes a number (1 to 64)"))?)
            }
            "--json" => as_json = true,
            _ => return Err(usage_err(format!("unknown argument {flag}\nusage:\n{EXPORT_USAGE}"))),
        }
        i += 1;
    }
    let server = server.ok_or_else(|| usage_err("--server is required"))?;
    let aggregate = aggregate.ok_or_else(|| usage_err("--aggregate is required"))?;
    let out_file = out_file.ok_or_else(|| usage_err("--out is required"))?;
    let key = read_key(key_file)?;
    let ca = ca_file(ca);
    if let Some(p) = &ca {
        crate::cli::must_exist(p)?;
    }
    let mut api = HttpApi::new(&server, &key, ca.as_deref())?;
    // With --tree one request per aggregate is the cost: four at a time unless told otherwise (issue 295).
    let concurrency = concurrency.unwrap_or(if tree { 4 } else { 1 });
    let opts = ExportOptions { aggregate, tree, as_of, page: page.unwrap_or(100), page_explicit: page.is_some(), concurrency, ..ExportOptions::default() };
    let started = std::time::Instant::now();
    let to_stdout = out_file.as_os_str() == "-";
    let rep = if to_stdout {
        ndjson::export(&mut api, &opts, out)?
    } else {
        if let Some(parent) = out_file.parent()
            && !parent.as_os_str().is_empty()
        {
            oliviadb_core::vfs::private_dirs(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let replaced = crate::cli::will_replace(&out_file, force);
        let tmp = tmp_sibling(&out_file);
        let res = (|| -> Result<ndjson::ExportReport, String> {
            let f = oliviadb_core::vfs::create_new_private(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
            let mut w = BufWriter::new(f);
            let rep = ndjson::export(&mut api, &opts, &mut w)?;
            let f = w.into_inner().map_err(|e| e.to_string())?;
            f.sync_all().map_err(|e| format!("{}: {e}", tmp.display()))?;
            Ok(rep)
        })();
        match res {
            Ok(rep) => {
                fs::rename(&tmp, &out_file).map_err(|e| format!("{}: {e}", out_file.display()))?;
                if replaced {
                    crate::cli::warn_replaced(&out_file);
                }
                rep
            }
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                return Err(e);
            }
        }
    };
    let elapsed_ms = started.elapsed().as_millis() as u64;
    if to_stdout {
        eprintln!(
            "oliviadb export: {} records of {} (as_of {}, tree={}) in {} ms",
            rep.records,
            rep.aggregate,
            rep.as_of.as_deref().unwrap_or("-"),
            rep.tree,
            elapsed_ms
        );
    } else if as_json {
        let j = json!({
            "state": "complete",
            "aggregate": rep.aggregate,
            "records": rep.records,
            "as_of": rep.as_of,
            "tree": rep.tree,
            "elapsed_ms": elapsed_ms,
        });
        writeln!(out, "{j}").map_err(|e| e.to_string())?;
    } else {
        writeln!(
            out,
            "exported {} records of {} to {} (as_of {}, tree={}) in {} ms",
            rep.records,
            rep.aggregate,
            out_file.display(),
            rep.as_of.as_deref().unwrap_or("-"),
            rep.tree,
            elapsed_ms
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(0)
}

pub fn run_import(argv: &[String], out: &mut dyn Write) -> Result<i32, String> {
    let (mut server, mut input, mut resume, mut key_file, mut ca) = (None, None, None, None, None);
    let (mut mode, mut parallel, mut as_json) = (ImportMode::Insert, None, false);
    let mut i = 0;
    while i < argv.len() {
        let flag = argv[i].as_str();
        let mut val = || -> Result<String, String> {
            i += 1;
            argv.get(i).cloned().ok_or_else(|| usage_err(format!("{flag} needs a value")))
        };
        match flag {
            "--server" => server = Some(val()?),
            "--in" => input = Some(PathBuf::from(val()?)),
            "--mode" => mode = ImportMode::parse(&val()?).map_err(usage_err)?,
            "--parallel" => parallel = Some(val()?.parse::<usize>().map_err(|_| usage_err("--parallel takes a number (1 to 64)"))?),
            "--resume" => resume = Some(PathBuf::from(val()?)),
            "--key-file" => key_file = Some(PathBuf::from(val()?)),
            "--ca" | "--ca-file" => ca = Some(PathBuf::from(val()?)),
            "--json" => as_json = true,
            _ => return Err(usage_err(format!("unknown argument {flag}\nusage:\n{IMPORT_USAGE}"))),
        }
        i += 1;
    }
    let server = server.ok_or_else(|| usage_err("--server is required"))?;
    let input = input.ok_or_else(|| usage_err("--in is required"))?;
    let key = read_key(key_file)?;
    crate::cli::must_exist(&input)?;
    let ca = ca_file(ca);
    if let Some(p) = &ca {
        crate::cli::must_exist(p)?;
    }
    let mut api = HttpApi::new(&server, &key, ca.as_deref())?;
    let opts = ImportOptions { mode, parallel: parallel.unwrap_or(1), resume, ..ImportOptions::default() };
    let started = std::time::Instant::now();
    let mut on_refused = |msg: &str| eprintln!("oliviadb import: {msg}");
    let rep = ndjson::import_file(&mut api, &input, &opts, &mut on_refused)?;
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let refused_count = rep.refused.len();
    if as_json {
        let refused: Vec<_> = rep.refused.iter().map(|r| json!({"line": r.line, "path": r.path, "status": r.status, "error": r.error})).collect();
        let j = json!({
            "state": if refused_count == 0 { "complete" } else { "completed_with_refusals" },
            "mode": opts.mode.as_str(),
            "total": rep.total,
            "imported": rep.imported,
            "skipped": rep.skipped,
            "refused_count": refused_count,
            "refused": refused,
            "elapsed_ms": elapsed_ms,
        });
        writeln!(out, "{j}").map_err(|e| e.to_string())?;
    } else {
        writeln!(
            out,
            "imported {} of {} records (skipped {}, refused {}, mode {}) in {} ms",
            rep.imported,
            rep.total,
            rep.skipped,
            refused_count,
            opts.mode.as_str(),
            elapsed_ms
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(if refused_count == 0 { 0 } else { 3 })
}

fn tmp_sibling(path: &std::path::Path) -> PathBuf {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("export");
    path.with_file_name(format!(".{name}.{}.tmp", std::process::id()))
}
