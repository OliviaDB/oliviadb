// SPDX-License-Identifier: Apache-2.0
//! The `oliviadb` command (docs/operations.md). Exit codes: 0 done (check: clean), 1 check found
//! warnings, 2 check found errors, 3 the command failed (usage, I/O, a refused request).

use crate::backup;
use crate::client::Client;
use crate::server;
use oliviadb_core::clock::{Clock, ManualClock, SystemClock};
use oliviadb_core::vfs::OsVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_core::view::ReadView;
use oliviadb_dli::ebcdic::Charset;
use oliviadb_dli::{Runtime, System};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const USAGE: &str = "usage:
  oliviadb dev     [SCHEMA.olv] [--dir DIR] [--port N] [--no-start]      (a local development server: no TLS, one key, every grant)
  oliviadb check   --store DIR [--map DBD=DIR]... --lib DIR... [--at VERSION] [--online] [--json] [--ascii]
  oliviadb check   --store DIR [--map DBD=DIR]... --lib DIR... --remove-bad-paths (--dry-run | --out FILE)
  oliviadb check   --server-dir DIR [--online] [--json]
  oliviadb backup  --store DIR [--map DBD=DIR]... --out DIR [--link] [--json]
  oliviadb backup  --server-dir DIR --out DIR [--link] [--json]
  oliviadb restore --backup DIR --store DIR [--map DBD=DIR]... [--at VERSION] [--lib DIR... [--ascii]]
  oliviadb restore --backup DIR --server-dir NEWDIR [--at VERSION] [--accept-incomplete]
  oliviadb restore --backup DIR --verify-only
  oliviadb upgrade --server-dir DIR (--backup DIR | --no-backup)
  oliviadb pitr begin   [--server-dir DIR] [--store DIR [--map DBD=DIR]...] --out BASE
  oliviadb pitr begin   --server ADDR --out BASE        (a running DL/I server takes it itself)
  oliviadb pitr archive [--server-dir DIR] [--store DIR [--map DBD=DIR]...] --backup BASE --out LOG
  oliviadb pitr ship    [--server-dir DIR] [--store DIR [--map DBD=DIR]...] --backup BASE --out LOG --at VERSION
                        [--s3 s3://BUCKET[/PREFIX] [--s3-endpoint URL] [--s3-region R]]
  oliviadb pitr fetch   --backup BASE --out LOG --s3 s3://BUCKET[/PREFIX] [--s3-endpoint URL] [--s3-region R]
  oliviadb pitr restore --backup BASE --log LOG (--at VERSION | --timestamp-ms MS) --out NEW [--keys-from DIR]
  oliviadb pitr verify  [--server-dir REFERENCE] [--store DIR [--map DBD=DIR]...] --restored NEW
  oliviadb pitr check-archive --backup BASE --log LOG      (read every shipped piece against its manifest)
  oliviadb pitr end     [--server-dir DIR] [--store DIR [--map DBD=DIR]...] --backup BASE
  oliviadb reorg   --native-socket FILE [--status [--id ID]]   (API key on standard input)
  oliviadb bulk export  --native-socket FILE --kind aggregate|dli --path LISTING|DBD --format ndjson|csv|csv-table|parquet|ims-unload --out DIR [--tree] [--dbd FILE] [--runtime ebcdic|ascii-be|ascii-le] [--as-of VERSION] [--part-records N]   (API key on standard input)
  oliviadb bulk load    --native-socket FILE [--kind aggregate|dli] --job NAME --format ndjson|csv|parquet|ims-unload --in FILE|EXPORTDIR [--dbd FILE] [--runtime ebcdic|ascii-be|ascii-le]   (API key on standard input)
  oliviadb bulk convert --dbd FILE --from ims-unload|ndjson --to ndjson|ims-unload --in FILE --out FILE [--runtime ebcdic|ascii-be|ascii-le]
  oliviadb export       --server URL --aggregate TYPE [--tree] [--as-of VERSION] --out FILE [--key-file FILE] [--ca-file FILE] [--page N] [--concurrency N] [--json]
  oliviadb import       --server URL --in FILE [--mode insert|put] [--parallel N] [--resume FILE] [--key-file FILE] [--ca-file FILE] [--json]
  oliviadb extract --store DIR [--map DBD=DIR]... --lib DIR... --dbd NAME [--at VERSION] [--online] [--out FILE|-]
  oliviadb load    --store DIR [--map DBD=DIR]... --lib DIR... [--in FILE] [--ascii]
              [--format text|F --dbd NAME [--lrecl N] [--overflow FILE --overflow-lrecl N]]
              [--chunk N] [--sorted|--unsorted] [--replace [--allow-empty]]
              (F: a format of the build's readers; oliviadb-migrate: hd, hisam, shisam, dedb)
  oliviadb apply   --store DIR [--map DBD=DIR]... --lib DIR... --in FILE [--format ims-changes] [--after SOURCE_TIME] [--ascii]
              (committed changes from a source system, one unit of work per commit; applying a file again skips what it already applied)
  oliviadb serve   --store DIR [--map DBD=DIR]... --lib DIR... [--listen ADDR] [--local SOCKET [--local-allow-uid UID]... [--local-group GID]] [--randomizer NAME=LIB]... [--ascii] [--lock-wait MS]
              [--allow-remote-unauthenticated] [--max-connections N]
              [--schema FILE [--environment production|staging] [--audit FILE]]
  oliviadb stats   --server ADDR [--json] [--reset]
  oliviadb stats   --native-socket FILE [--refresh] [--json]   (per-type counts, sizes, growth; API key on standard input)
  oliviadb indexes advise --native-socket FILE [--min-examined N] [--json]   (missing, unused and redundant indexes from real reads; API key on standard input)
  oliviadb status  --server ADDR
  oliviadb unfreeze --server ADDR
  oliviadb demo    --out DIR [--customers N] [--days N] [--seed N]
  oliviadb schema  check FILE...
  oliviadb schema  fmt FILE [--write]
  oliviadb schema  json FILE
  oliviadb schema  export --lib DIR... [--name NAME] [--json]
  oliviadb schema  plan FILE --against STORE|FILE [--lib DIR...] [--json]
  oliviadb schema  apply FILE --store DIR [--lib DIR...]
  oliviadb codegen FILE --lang rust|ts|python|java|openapi --out DIR [--profile NAME] [--sdk version:REQ|path:DIR|git:URL[#REV]] [--plural Type=word]... [--package NAME] [--validation] [--spring] [--api 1|2] [--admin]
  oliviadb codegen java --dbd DIR... --psb DIR... [--copybooks DIR]... [--copybook-map FILE] [--target spring-boot-4|spring-boot-3|plain] [--package NAME] [--out DIR] [--emit-json FILE]
  oliviadb schema  client FILE --lang rust|ts|python|java|openapi --profile NAME --out DIR [the options of codegen]
  oliviadb profile check FILE [--profile NAME]
  oliviadb migrate --dir DIR [--store DIR] [--server URL] [--key-file FILE] [--ca-file FILE] [--dry-run] [--allow-breaking] [--page N] [--concurrency N] [--json]
  oliviadb layouts list     --store DIR [--map DBD=DIR]... --lib DIR... [--online] [--at VERSION] [--json]
  oliviadb layouts show     ID --store DIR [--map DBD=DIR]... --lib DIR... [--online] [--at VERSION] [--out FILE]
  oliviadb layouts copybook ID --store DIR [--map DBD=DIR]... --lib DIR... [--online] [--at VERSION] [--out FILE]
  oliviadb layouts copybook --from FILE|- [--out FILE]
  oliviadb --help | -h               this text; `oliviadb COMMAND [SUBCOMMAND] --help` prints the lines of that command
  (oliviadb database ... and oliviadb psb ... are synonyms of oliviadb schema ... and oliviadb profile ...)
exit codes: 0 done; 1 `status` found the server write-frozen; 2 a refusal: a schema or plan that is invalid or breaking, an unknown --profile name, a load the data refuses (a key already stored), a check or verify that found a difference; 3 a usage or I/O error (an unknown command or flag, a missing argument, a file that cannot be read, a server that cannot be reached)";

/// The usage lines of `argv`'s command (and subcommand, when the usage has lines for it); the
/// whole usage when it has none.
fn usage_for(argv: &[String]) -> String {
    let words: Vec<&str> = argv.iter().map(String::as_str).take_while(|a| !a.starts_with('-')).collect();
    let mut blocks: Vec<Vec<&str>> = vec![];
    for l in USAGE.lines().skip(1) {
        if l.starts_with("  oliviadb ") {
            blocks.push(vec![l]);
        } else if let Some(b) = blocks.last_mut() {
            b.push(l);
        }
    }
    fn alias(w: &str) -> &str {
        match w {
            "database" => "schema",
            "psb" => "profile",
            w => w,
        }
    }
    for n in (1..=words.len().min(2)).rev() {
        let want: Vec<&str> = words[..n].iter().map(|w| alias(w)).collect();
        let hit: Vec<&str> =
            blocks.iter().filter(|b| b[0].split_whitespace().skip(1).take(n).eq(want.iter().copied())).flat_map(|b| b.iter().copied()).collect();
        if !hit.is_empty() {
            let mut text = format!("usage:\n{}", hit.join("\n"));
            let flags = flag_help(&hit);
            if !flags.is_empty() {
                text.push_str("\nflags:\n");
                text.push_str(&flags);
            }
            text.push_str("\nexit codes: ");
            text.push_str(USAGE.rsplit("exit codes: ").next().unwrap_or(""));
            return text;
        }
    }
    USAGE.to_string()
}

/// What each flag of the usage means, one line each (`oliviadb COMMAND --help`, issue 263).
const FLAGS: &[(&str, &str)] = &[
    ("--store", "DL/I system store directory (the stores of mapped databases are given with --map)"),
    ("--map", "DBD=DIR: the store directory of one database, when it is not under --store"),
    ("--lib", "directory of the DBD and PSB sources (repeat for several)"),
    ("--server-dir", "the data directory of oliviadb-server: all three of its trees (durable memory, session memory, state)"),
    ("--at", "restore or read as of this version (as the tool prints it)"),
    ("--online", "work on a copy taken beside the running server instead of the files themselves"),
    ("--json", "print the result as JSON (refused by commands that print none)"),
    ("--ascii", "the data is ASCII (the default is EBCDIC)"),
    ("--out", "the file or directory to write; a directory that exists is refused where the command says so"),
    ("--accept-incomplete", "restore: restore a backup that differs from what was written, and say what is missing"),
    ("--verify-only", "restore: check the backup's files and restore nothing"),
    ("--link", "hard-link the table files instead of copying them (a fast local snapshot on one disk)"),
    ("--backup", "the backup directory (restore, upgrade) or the baseline (pitr)"),
    ("--no-backup", "upgrade without taking a backup first"),
    ("--log", "the archived log written by pitr archive"),
    ("--timestamp-ms", "restore up to this Unix time in milliseconds (UTC); give this or --at, not both"),
    ("--keys-from", "the data directory whose keys open the restored copy"),
    ("--restored", "the restored copy to compare with the reference"),
    ("--native-socket", "the local native socket of oliviadb-server; the API key is read from standard input"),
    (
        "--server",
        "export, import, migrate: the base URL of oliviadb-server; serve-side commands (stats, status, unfreeze): the address of the DL/I server (`oliviadb serve`)",
    ),
    ("--key-file", "file with the API key (default: the environment variable OLIVIADB_KEY; `-` reads standard input)"),
    ("--ca-file", "PEM file of the certificate authority that signed the server's certificate (also OLIVIADB_CA_FILE)"),
    ("--page", "nodes per request, 1 to 1000; not given: 100, lowered to what the profile's list grant allows"),
    ("--concurrency", "requests in flight at once"),
    ("--aggregate", "the root type to export"),
    ("--tree", "export each record with all its descendants"),
    ("--as-of", "read as of this version"),
    ("--mode", "import: `insert` (refuse existing nodes) or `put` (replace them)"),
    ("--parallel", "import: records written at once"),
    ("--resume", "import: file that keeps the position, so a repeated run continues"),
    ("--in", "the input file or directory"),
    ("--format", "the data format"),
    ("--kind", "`aggregate` (a native listing) or `dli` (a DL/I database)"),
    ("--path", "the listing path or the DBD to export"),
    ("--job", "the name of the load job"),
    ("--dbd", "the DBD source or name"),
    ("--runtime", "the character set and byte order of the unload"),
    ("--listen", "the address the DL/I server listens on"),
    ("--lock-wait", "milliseconds a call waits for a lock"),
    ("--allow-remote-unauthenticated", "serve: listen on an address other hosts can reach (the protocol has no authentication)"),
    ("--max-connections", "serve: TCP connections open at once at most (default 1024)"),
    ("--schema", "the schema file the DL/I server serves with"),
    ("--environment", "production or staging (with --schema)"),
    ("--audit", "the audit file (with --schema)"),
    ("--reset", "stats: set the counters to zero after reading them"),
    ("--refresh", "stats: recount the types before printing"),
    ("--lang", "rust, ts, python, java or openapi"),
    ("--profile", "the profile whose client is generated, or the one to check"),
    ("--sdk", "where the generated code finds the SDK (version:REQ, path:DIR or git:URL[#REV])"),
    ("--plural", "Type=word: the plural of a type name"),
    ("--package", "the name of the generated unit: Java package, Rust crate, Python package (API 2: module), TypeScript file"),
    ("--validation", "generate validation annotations"),
    ("--spring", "generate Spring Data mappings (java)"),
    ("--api", "1 (the default) or 2: the typed facade of 0.6 (2 needs --profile or --admin)"),
    ("--admin", "with --api 2: the whole schema with every grant, in place of --profile"),
    ("--replace", "load, text format: put the input in place of the store's contents, all or nothing in one commit (not with --chunk, --sorted or --unsorted)"),
    ("--allow-empty", "load --replace: allow an extract with no segment, which empties the database"),
    ("--sorted", "load: the input is in key order (the default; an input that is not is refused and the database is left unchanged)"),
    ("--unsorted", "load: the input is in any order (needed to load an unloaded extract under a reordered DBD or schema)"),
    ("--against", "the store or schema file to compare with"),
    ("--write", "write the formatted text back to the file"),
    (
        "--name",
        "schema export, import-ddl: the name of the schema written (default imported); it does not choose a database: every DBD and PSB of --lib is exported",
    ),
    ("--dir", "the directory of migration files (dev: the server's working directory: schema, key, config, data)"),
    ("--dry-run", "plan and print, change nothing"),
    (
        "--remove-bad-paths",
        "check: remove the segments a path insert of a release up to 0.6.10 stored under the wrong parent (offline; --out keeps what is removed)",
    ),
    ("--allow-breaking", "apply a breaking change too"),
    ("--help", "print this text"),
];

/// The lines of [`FLAGS`] for the flags that occur in `lines`.
fn flag_help(lines: &[&str]) -> String {
    let text = lines.join("\n");
    let mut out = String::new();
    for (flag, what) in FLAGS {
        let found = text.match_indices(flag).any(|(i, _)| {
            let next = text[i + flag.len()..].chars().next();
            !next.is_some_and(|c| c.is_ascii_alphanumeric() || c == '-')
        });
        if found {
            out.push_str(&format!("  {flag:<16} {what}\n"));
        }
    }
    out.trim_end().to_string()
}

#[derive(Default)]
struct Args {
    store: Option<PathBuf>,
    from: Option<PathBuf>,
    maps: Vec<(String, PathBuf)>,
    libs: Vec<PathBuf>,
    at: Option<u64>,
    online: bool,
    link: bool,
    json: bool,
    ascii: bool,
    reset: bool,
    allow_remote_unauthenticated: bool,
    max_connections: Option<usize>,
    remove_bad_paths: bool,
    dry_run: bool,
    out: Option<PathBuf>,
    input: Option<PathBuf>,
    backup: Option<PathBuf>,
    dbd: Option<String>,
    listen: Option<String>,
    local: Option<PathBuf>,
    local_allow: Vec<u32>,
    local_group: Option<u32>,
    randomizers: Vec<(String, PathBuf)>,
    server: Option<String>,
    lock_wait: Option<u64>,
    cache_mb: Option<usize>,
    customers: Option<u32>,
    days: Option<u32>,
    seed: Option<u64>,
    schema: Option<PathBuf>,
    environment: Option<String>,
    audit: Option<PathBuf>,
    format: Option<String>,
    lrecl: Option<usize>,
    chunk: Option<usize>,
    sorted: Option<bool>,
    replace: bool,
    allow_empty: bool,
    accept_incomplete: bool,
    verify_only: bool,
    overflow: Option<PathBuf>,
    overflow_lrecl: Option<usize>,
    server_dir: Option<PathBuf>,
    no_backup: bool,
    after: Option<u64>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut a = Args::default();
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let mut val = || -> Result<String, String> {
            i += 1;
            args.get(i).cloned().ok_or_else(|| format!("{flag} needs a value"))
        };
        match flag {
            "--store" => a.store = Some(val()?.into()),
            "--server-dir" => a.server_dir = Some(val()?.into()),
            "--map" => {
                let v = val()?;
                let (d, p) = v.split_once('=').ok_or("--map takes DBD=DIR")?;
                a.maps.push((d.to_string(), p.into()));
            }
            "--lib" => a.libs.push(val()?.into()),
            "--at" => a.at = Some(val()?.parse().map_err(|_| "--at takes a version number")?),
            "--online" => a.online = true,
            "--link" => a.link = true,
            "--no-backup" => a.no_backup = true,
            "--json" => a.json = true,
            "--ascii" => a.ascii = true,
            "--reset" => a.reset = true,
            "--allow-remote-unauthenticated" => a.allow_remote_unauthenticated = true,
            "--max-connections" => a.max_connections = Some(val()?.parse().ok().filter(|n| *n >= 1).ok_or("--max-connections takes a number, 1 or more")?),
            "--remove-bad-paths" => a.remove_bad_paths = true,
            "--dry-run" => a.dry_run = true,
            "--out" => a.out = Some(val()?.into()),
            "--in" => a.input = Some(val()?.into()),
            "--backup" => a.backup = Some(val()?.into()),
            "--dbd" => a.dbd = Some(val()?),
            "--listen" => a.listen = Some(val()?),
            "--local" => a.local = Some(PathBuf::from(val()?)),
            "--local-allow-uid" => {
                let v = val()?;
                a.local_allow.push(v.parse().map_err(|_| format!("--local-allow-uid {v}: a user id"))?);
            }
            "--local-group" => {
                let v = val()?;
                a.local_group = Some(v.parse().map_err(|_| format!("--local-group {v}: a group id"))?);
            }
            "--randomizer" => {
                let v = val()?;
                let (n, l) = v.split_once('=').ok_or_else(|| format!("--randomizer {v}: NAME=LIBRARY"))?;
                a.randomizers.push((n.to_string(), PathBuf::from(l)));
            }
            "--server" => a.server = Some(val()?),
            "--schema" => a.schema = Some(val()?.into()),
            "--environment" => a.environment = Some(val()?),
            "--audit" => a.audit = Some(val()?.into()),
            "--from" => a.from = Some(val()?.into()),
            "--format" => a.format = Some(val()?),
            "--chunk" => a.chunk = Some(val()?.parse().ok().filter(|n| *n >= 1).ok_or("--chunk takes a number of segments, 1 or more")?),
            "--sorted" => a.sorted = Some(true),
            "--unsorted" => a.sorted = Some(false),
            "--replace" => a.replace = true,
            "--allow-empty" => a.allow_empty = true,
            "--accept-incomplete" => a.accept_incomplete = true,
            "--verify-only" => a.verify_only = true,
            "--after" => a.after = Some(val()?.parse().map_err(|_| "--after takes a source time (a non-negative integer)")?),
            "--lrecl" => a.lrecl = Some(val()?.parse().map_err(|_| "--lrecl takes a number")?),
            "--overflow" => a.overflow = Some(val()?.into()),
            "--overflow-lrecl" => a.overflow_lrecl = Some(val()?.parse().map_err(|_| "--overflow-lrecl takes a number")?),
            "--cache-mb" => a.cache_mb = Some(val()?.parse().ok().filter(|m| (1..=1 << 20).contains(m)).ok_or("--cache-mb takes a number of MiB from 1")?),
            "--lock-wait" => a.lock_wait = Some(val()?.parse().map_err(|_| "--lock-wait takes milliseconds")?),
            "--customers" => a.customers = Some(val()?.parse().map_err(|_| "--customers takes a number")?),
            "--days" => a.days = Some(val()?.parse().map_err(|_| "--days takes a number")?),
            "--seed" => a.seed = Some(val()?.parse().map_err(|_| "--seed takes a number")?),
            _ => return Err(format!("unknown argument {flag}")),
        }
        i += 1;
    }
    Ok(a)
}

#[cfg(unix)]
fn type_stats(args: &[String], out: &mut dyn Write) -> Result<i32, String> {
    crate::stats_cmd::run(args, out)
}

#[cfg(not(unix))]
fn type_stats(_: &[String], _: &mut dyn Write) -> Result<i32, String> {
    Err("stats --native-socket needs a native Unix socket; use the admin API on this platform".into())
}

#[cfg(unix)]
fn bulk(args: &[String], out: &mut dyn Write) -> Result<i32, String> {
    crate::bulk_cmd::run(args, out)
}

#[cfg(not(unix))]
fn bulk(_: &[String], _: &mut dyn Write) -> Result<i32, String> {
    Err("bulk needs a native Unix socket; use the admin API on this platform".into())
}

#[cfg(unix)]
fn indexes(args: &[String], out: &mut dyn Write) -> Result<i32, String> {
    crate::stats_cmd::advise(args, out)
}

#[cfg(not(unix))]
fn indexes(_: &[String], _: &mut dyn Write) -> Result<i32, String> {
    Err("indexes needs a native Unix socket; use GET /v1/admin/index-advice on this platform".into())
}

#[cfg(unix)]
fn reorg(args: &[String], out: &mut dyn Write) -> Result<i32, String> {
    let (mut socket, mut status, mut id) = (None, false, None);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--native-socket" if socket.is_none() => socket = Some(args.next().ok_or("--native-socket needs a path")?),
            "--status" if !status => status = true,
            "--id" if id.is_none() => {
                let v = args.next().ok_or("--id needs a job id")?;
                if !v.parse::<u64>().is_ok_and(|n| n > 0) {
                    return Err("--id needs a positive decimal integer".into());
                }
                id = Some(v.as_str());
            }
            _ => return Err(format!("unexpected argument {arg}")),
        }
    }
    if id.is_some() && !status {
        return Err("--id requires --status".into());
    }
    let path = Path::new(socket.ok_or("--native-socket is required")?);
    let mut client = crate::admin::Client::connect(path)?;
    let method = [("method", if status { "GET" } else { "POST" })];
    let with_id = [method[0], ("id", id.unwrap_or_default())];
    let report = client.call(crate::admin::REORG, "", if id.is_some() { &with_id } else { &method }, &[])?;
    writeln!(out, "{report}").map_err(|e| e.to_string())?;
    Ok(if report["state"] == "failed" { 3 } else { 0 })
}

#[cfg(not(unix))]
fn reorg(_: &[String], _: &mut dyn Write) -> Result<i32, String> {
    Err("reorg needs a native Unix socket; use the admin API on this platform".into())
}

fn need<T: Clone>(v: &Option<T>, what: &str) -> Result<T, String> {
    v.clone().ok_or_else(|| format!("{what} is required"))
}

/// The stores of a system: its directory, then those of mapped databases (one per distinct
/// directory, in the order given).
fn store_dirs(a: &Args) -> Result<Vec<PathBuf>, String> {
    let mut v = vec![need(&a.store, "--store")?];
    for (_, p) in &a.maps {
        if !v.contains(p) {
            v.push(p.clone());
        }
    }
    Ok(v)
}

/// For the commands that only read (check, extract, backup, layouts): every store must exist.
/// Opening a directory that holds none creates an empty store, which then passes a check or
/// extracts nothing (OliviaDB/oliviadb#912).
fn existing_stores(a: &Args) -> Result<(), String> {
    for d in store_dirs(a)? {
        if !d.join("CURRENT").is_file() {
            let what = if d.exists() { "holds no store" } else { "does not exist" };
            return Err(format!("{}: not a store (the directory {what}); nothing was created", d.display()));
        }
    }
    Ok(())
}

/// A store that could not be opened; a directory that could not be made says so.
pub(crate) fn open_failed(store: &Path, e: impl std::fmt::Display) -> String {
    if store.exists() {
        format!("{}: {e}", store.display())
    } else {
        format!("{}: the directory does not exist and could not be created: {e}", store.display())
    }
}

fn open_system(store: &Path, maps: &[(String, PathBuf)], libs: &[PathBuf]) -> Result<System, String> {
    open_system_on(OsVfs::arc(), std::sync::Arc::new(SystemClock), store, maps, libs)
}

/// The system of a command that only looks: opened through a file system that cannot write.
fn look_system(store: &Path, maps: &[(String, PathBuf)], libs: &[PathBuf]) -> Result<System, String> {
    open_system_on(ReadView::arc(OsVfs::arc()), look_clock(), store, maps, libs)
}

/// A clock that stands still: what an open commits in memory while looking (registering a
/// layout) takes the version after the newest stored one, the same every time.
pub(crate) fn look_clock() -> std::sync::Arc<dyn Clock> {
    std::sync::Arc::new(ManualClock::new(0))
}

fn open_system_on(
    vfs: std::sync::Arc<dyn Vfs>,
    clock: std::sync::Arc<dyn Clock>,
    store: &Path,
    maps: &[(String, PathBuf)],
    libs: &[PathBuf],
) -> Result<System, String> {
    let mut sys =
        System::open_with_clock(vfs, store.to_str().ok_or("path not UTF-8")?, oliviadb_dli::store_options(None), clock).map_err(|e| open_failed(store, e))?;
    for l in libs {
        sys.load_library(l).map_err(|e| e.to_string())?;
    }
    for (d, p) in maps {
        sys.map_database(d, p.to_str().ok_or("path not UTF-8")?).map_err(|e| e.to_string())?;
    }
    // Open every mapped database's store, so its tree is checked too.
    for (d, _) in maps {
        sys.store(d).map_err(|e| e.to_string())?;
    }
    Ok(sys)
}

/// A snapshot of live stores in a temporary directory (`--online`): (system, the
/// directory to remove afterwards).
fn snapshot(a: &Args) -> Result<(System, PathBuf), String> {
    let dirs = store_dirs(a)?;
    let tmp = std::env::temp_dir().join(format!(
        "oliviadb-snapshot-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
    ));
    let info = backup::backup_with(&dirs, &tmp, true)?;
    let copies: Vec<PathBuf> = info.stores.iter().map(|s| tmp.join(&s.name)).collect();
    let maps: Vec<(String, PathBuf)> = a.maps.iter().map(|(d, p)| (d.clone(), copies[dirs.iter().position(|x| x == p).unwrap()].clone())).collect();
    let sys = look_system(&copies[0], &maps, &a.libs)?;
    Ok((sys, tmp))
}

fn charset(a: &Args) -> Charset {
    if a.ascii { Charset::Ascii } else { Charset::Ebcdic }
}

/// Run `oliviadb` with its arguments (without the program name), writing to `out`; returns the
/// exit code.
pub fn run(argv: &[String], out: &mut dyn Write) -> i32 {
    run_with(argv, out, &oliviadb_dli::ingest::Ingest::open_build())
}

/// [`run`] with the build's readers of source system formats (`load --format`, `apply`): the open
/// build has the portable unload and change file formats only; the enterprise command `oliviadb-migrate` passes the IMS readers.
pub fn run_with(argv: &[String], out: &mut dyn Write, ingest: &oliviadb_dli::ingest::Ingest) -> i32 {
    run_with_err(argv, out, &mut std::io::stderr(), ingest)
}

/// [`run`] that also takes the writer of the failure message (standard error for the program): exit code 3 is
/// always a refusal with a message, `oliviadb COMMAND: WHY`, and a caller that runs commands in process (a test)
/// can read it.
pub fn run_capturing(argv: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    run_with_err(argv, out, err, &oliviadb_dli::ingest::Ingest::open_build())
}

fn run_with_err(argv: &[String], out: &mut dyn Write, err: &mut dyn Write, ingest: &oliviadb_dli::ingest::Ingest) -> i32 {
    let Some(cmd) = argv.first() else {
        let _ = writeln!(out, "{USAGE}");
        return 3;
    };
    // `oliviadb --version` and `-V` (the first argument only: a later `-V` belongs to its command).
    if matches!(cmd.as_str(), "--version" | "-V") {
        let _ = writeln!(out, "oliviadb {}", env!("CARGO_PKG_VERSION"));
        return 0;
    }
    // `oliviadb dli COMMAND ...` is `oliviadb COMMAND ...` for the commands of the DL/I system and
    // its server (serve, status, stats, unfreeze, check, load, extract, apply, backup, restore):
    // the name says which server `--server ADDR` means (issue 263).
    if cmd == "dli" {
        let rest: Vec<String> = argv[1..].to_vec();
        return match rest.first().map(String::as_str) {
            Some("serve" | "status" | "stats" | "unfreeze" | "check" | "load" | "extract" | "apply" | "backup" | "restore") => {
                run_with_err(&rest, out, err, ingest)
            }
            _ => {
                let _ = writeln!(out, "oliviadb dli: serve, status, stats, unfreeze, check, load, extract, apply, backup or restore\n{USAGE}");
                3
            }
        };
    }
    if matches!(cmd.as_str(), "--help" | "-h" | "help") || argv[1..].iter().any(|a| a == "--help" || a == "-h") {
        let _ = writeln!(out, "{}", if matches!(cmd.as_str(), "--help" | "-h" | "help") { USAGE.to_string() } else { usage_for(argv) });
        return 0;
    }
    let kind = match cmd.as_str() {
        "schema" | "database" => Some("schema"),
        "profile" | "psb" => Some("profile"),
        _ => None,
    };
    let r = if cmd == "pitr" {
        pitr(&argv[1..], out)
    } else if cmd == "stats" && argv[1..].iter().any(|a| a == "--native-socket") {
        type_stats(&argv[1..], out)
    } else if cmd == "indexes" {
        indexes(&argv[1..], out)
    } else if cmd == "bulk" {
        bulk(&argv[1..], out)
    } else if cmd == "export" {
        crate::ndjson_cmd::run_export(&argv[1..], out)
    } else if cmd == "import" {
        crate::ndjson_cmd::run_import(&argv[1..], out)
    } else if cmd == "reorg" {
        reorg(&argv[1..], out)
    } else if cmd == "layouts" {
        layouts(&argv[1..], out)
    } else if cmd == "dev" {
        crate::dev::run(&argv[1..], out)
    } else if cmd == "migrate" {
        crate::migrate_cmd::run(&argv[1..], out)
    } else if cmd == "codegen" && argv.get(1).map(String::as_str) == Some("java") {
        crate::codegen_dli::run(&argv[2..], out)
    } else if cmd == "codegen" {
        crate::schema_cmd::run("schema", argv, out)
    } else if let Some(k) = kind {
        crate::schema_cmd::run(k, &argv[1..], out)
    } else {
        parse(&argv[1..]).and_then(|a| match cmd.as_str() {
            "check" => check(&a, out),
            "backup" => backup_cmd(&a, out),
            "restore" => restore_cmd(&a, out),
            "upgrade" => upgrade_cmd(&a, out),
            "extract" => extract(&a, out),
            "load" => load(&a, out, ingest),
            "apply" => apply(&a, out, ingest),
            "serve" => serve(&a, out),
            "demo" => demo(&a, out),
            "stats" | "status" | "unfreeze" => admin(cmd, &a, out),
            _ => Err(format!("unknown command {cmd}\n{USAGE}")),
        })
    };
    match r {
        Ok(code) => code,
        Err(e) => {
            let _ = writeln!(err, "oliviadb {cmd}: {e}");
            3
        }
    }
}

/// Separate flags from the ordinary backup commands: refuse unused arguments.
fn pitr(argv: &[String], out: &mut dyn Write) -> Result<i32, String> {
    use crate::pitr;
    use std::collections::BTreeMap;
    let (sub, args) = argv.split_first().ok_or("pitr needs begin, archive, ship, restore, verify or end")?;
    let needed: &[&str] = match sub.as_str() {
        "begin" => &["--out"],
        "archive" => &["--backup", "--out"],
        "ship" => &["--backup", "--out", "--at"],
        "fetch" => &["--backup", "--out", "--s3"],
        "restore" => &["--backup", "--log", "--out"],
        "check-archive" => &["--backup", "--log"],
        "verify" => &["--restored"],
        "end" => &["--backup"],
        _ => return Err(format!("unknown pitr command {sub}")),
    };
    let mut inv = pitr::Inventory::default();
    let mut values = BTreeMap::new();
    for arg in args.chunks(2) {
        let flag = arg[0].as_str();
        let v = arg.get(1).filter(|v| !v.starts_with("--")).ok_or_else(|| format!("{flag} needs a value"))?;
        let allowed = needed.contains(&flag)
            || if sub == "check-archive" {
                false
            } else if sub == "restore" {
                matches!(flag, "--at" | "--timestamp-ms" | "--keys-from")
            } else {
                matches!(flag, "--server-dir" | "--store" | "--map") && sub != "fetch"
                    || (sub == "begin" && flag == "--server")
                    || (matches!(sub.as_str(), "ship" | "fetch") && matches!(flag, "--s3" | "--s3-endpoint" | "--s3-region"))
            };
        if !allowed {
            return Err(format!("{flag} is not a switch for pitr {sub}"));
        }
        if flag == "--map" {
            let (n, p) = v.split_once('=').filter(|(n, p)| !n.is_empty() && !p.is_empty()).ok_or("--map takes DBD=DIR")?;
            inv.maps.push((n.to_string(), p.into()));
        } else if values.insert(flag, v.as_str()).is_some() {
            return Err(format!("{flag} was given twice"));
        }
    }
    for flag in needed {
        if !values.contains_key(flag) {
            return Err(format!("{flag} is required"));
        }
    }
    if let Some(addr) = values.get("--server") {
        // The running DL/I server takes the baseline itself (it holds the stores).
        if values.contains_key("--server-dir") || values.contains_key("--store") || !inv.maps.is_empty() {
            return Err("--server names a running `oliviadb serve`; it is not combined with --server-dir, --store or --map".into());
        }
        let out_dir = std::path::absolute(values["--out"]).map_err(|e| e.to_string())?;
        let mut c = Client::connect(addr).map_err(|e| e.to_string())?;
        let j = c.admin("pitr_begin", vec![("out", oliviadb_core::json::Json::Str(out_dir.to_string_lossy().into_owned()))]).map_err(|e| e.to_string())?;
        let v = j.get("version").and_then(|v| v.as_str()).unwrap_or("");
        let n = j.get("trees").and_then(|v| v.as_int()).unwrap_or(0);
        writeln!(out, "baseline version {v} of {n} stores of the running server; WAL retention enabled").map_err(|e| e.to_string())?;
        return Ok(0);
    }
    inv.server = values.get("--server-dir").map(Into::into);
    inv.store = values.get("--store").map(Into::into);
    let path = |flag| Path::new(values[flag]);
    let t0 = std::time::Instant::now();
    match sub.as_str() {
        "begin" => {
            let v = pitr::begin(&inv, path("--out"))?;
            writeln!(out, "baseline version {v}; WAL retention enabled")
        }
        "archive" => {
            let (v, bytes) = pitr::archive(&inv, path("--backup"), path("--out"))?;
            writeln!(out, "archived through version {v}: {bytes} WAL bytes in {} ms", t0.elapsed().as_millis())
        }
        "fetch" => {
            let sink = crate::s3::S3::new(crate::s3::S3Config::from_url(
                values["--s3"],
                values.get("--s3-endpoint").copied().unwrap_or(""),
                values.get("--s3-region").copied().unwrap_or(""),
            )?)?;
            let ships = pitr::download(path("--backup"), &sink, path("--out"))?;
            writeln!(out, "fetched {ships} ships; the archive checks out against the baseline")
        }
        "ship" => {
            if !values.contains_key("--s3") && (values.contains_key("--s3-endpoint") || values.contains_key("--s3-region")) {
                return Err("--s3-endpoint and --s3-region need --s3".into());
            }
            let at = values["--at"].parse().map_err(|_| "--at takes the unsigned version `POST /v1/admin/pitr/seal` answered")?;
            let (n, bytes, removed) = pitr::ship_counting(&inv, path("--backup"), path("--out"), at)?;
            if removed > 0 {
                writeln!(out, "removed {removed} pieces an interrupted ship had left").map_err(|e| e.to_string())?;
            }
            if let Some(url) = values.get("--s3") {
                let sink = crate::s3::S3::new(crate::s3::S3Config::from_url(
                    url,
                    values.get("--s3-endpoint").copied().unwrap_or(""),
                    values.get("--s3-region").copied().unwrap_or(""),
                )?)?;
                let up = pitr::upload(path("--backup"), path("--out"), &sink)?;
                writeln!(out, "uploaded {} objects, {} bytes; the object store holds {} ships", up.objects, up.bytes, up.ships).map_err(|e| e.to_string())?;
            }
            if n == 0 {
                writeln!(out, "nothing new to ship through version {at}")
            } else {
                writeln!(out, "shipped #{n} through version {at}: {bytes} WAL bytes in {} ms", t0.elapsed().as_millis())
            }
        }
        "restore" => {
            let version = match (values.get("--at"), values.get("--timestamp-ms")) {
                (Some(v), None) => v.parse().map_err(|_| "--at takes an unsigned version")?,
                (None, Some(t)) => pitr::timestamp_version(t.parse().map_err(|_| "--timestamp-ms takes Unix milliseconds")?)?,
                _ => return Err("give exactly one of --at and --timestamp-ms".into()),
            };
            if !pitr::baseline_is_listed(path("--backup"))? {
                eprintln!("oliviadb pitr restore: warning: this baseline was taken by 0.6.7 or earlier and lists no files: it cannot be verified fully");
            }
            let applied = match pitr::restore(path("--backup"), path("--log"), path("--out"), version, values.get("--keys-from").map(Path::new)) {
                Err(e) if e.starts_with(backup::REFUSED) => return Ok(refusal(&e)),
                r => r?,
            };
            writeln!(out, "restored version {version}: {applied} WAL batches in {} ms", t0.elapsed().as_millis())
        }
        "check-archive" => {
            let (ships, pieces, bytes) = pitr::check_archive(path("--backup"), path("--log"))?;
            writeln!(out, "archive ok: {ships} ships, {pieces} pieces, {bytes} bytes read")
        }
        "verify" => {
            let (v, rows) = pitr::verify(path("--restored"), &inv)?;
            writeln!(out, "verified version {v}: {rows} records match the reference")
        }
        "end" => {
            pitr::end(&inv, path("--backup"))?;
            writeln!(out, "WAL retention disabled")
        }
        _ => unreachable!(),
    }
    .map_err(|e| e.to_string())?;
    Ok(0)
}

/// `oliviadb layouts SUB [ID] FLAGS...` (`crate::layouts_cmd`).
fn layouts(argv: &[String], out: &mut dyn Write) -> Result<i32, String> {
    let sub = argv.first().ok_or_else(|| format!("oliviadb layouts: list, show or copybook\n{USAGE}"))?.clone();
    let id = argv.get(1).filter(|s| !s.starts_with("--")).cloned();
    let a = parse(&argv[1 + id.is_some() as usize..])?;
    let opts = crate::layouts_cmd::Opts { from: a.from.as_deref(), out: a.out.as_deref().filter(|p| p.as_os_str() != "-"), json: a.json, at: a.at };
    let open = || -> Result<(System, Option<PathBuf>), String> {
        existing_stores(&a)?;
        if a.online { snapshot(&a).map(|(s, t)| (s, Some(t))) } else { Ok((look_system(&need(&a.store, "--store")?, &a.maps, &a.libs)?, None)) }
    };
    crate::layouts_cmd::run(&sub, id.as_deref(), &opts, open, out)
}

/// The data directory of the server whose tree `store` is, when it is one (`DIR/memory/durable`,
/// `session` or `state` beside `DIR/master.key`).
fn server_dir_of_tree(store: &Path) -> Option<PathBuf> {
    let real = std::fs::canonicalize(store).ok()?;
    let name = real.file_name()?.to_str()?;
    let memory = real.parent()?;
    let dir = memory.parent()?;
    (matches!(name, "durable" | "session" | "state") && memory.file_name()? == "memory" && dir.join("master.key").is_file()).then(|| dir.to_path_buf())
}

/// `oliviadb check --server-dir DIR`: the trees, keys and format mark of a server's data directory.
fn check_server(a: &Args, dir: &Path, out: &mut dyn Write) -> Result<i32, String> {
    let rep = backup::check_server(dir, a.online)?;
    let text = if a.json { rep.to_json().canonical() + "\n" } else { rep.to_text() };
    out.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    Ok(rep.exit_code())
}

/// `oliviadb check --remove-bad-paths`: the one repair `check` makes. Without it, and with
/// `--dry-run`, nothing is written.
fn remove_bad_paths(a: &Args, out: &mut dyn Write) -> Result<i32, String> {
    if a.server_dir.is_some() || a.online || a.at.is_some() {
        return Err(
            "--remove-bad-paths works on stopped DL/I stores: give --store DIR [--map DBD=DIR]... --lib DIR..., without --server-dir, --online or --at".into(),
        );
    }
    let store = need(&a.store, "--store")?;
    existing_stores(a)?;
    for d in store_dirs(a)? {
        if server_dir_of_tree(&d).is_some() {
            return Err(format!("{}: a tree of a server's data directory, which holds no DL/I database", d.display()));
        }
        if of_ha_node(&d) {
            return Err(format!(
                "{}: a store of a node of a high-availability pair: a change made beside replication would make the nodes differ, so nothing is removed here. Restore a backup on a single server, repair that, and set the pair up again from it",
                d.display()
            ));
        }
    }
    let to = match (&a.out, a.dry_run) {
        (Some(p), false) => Some(p),
        (None, false) => return Err("--remove-bad-paths needs --out FILE, which keeps what is removed (or --dry-run)".into()),
        _ => None,
    };
    let mut sys = if a.dry_run { look_system(&store, &a.maps, &a.libs)? } else { open_system(&store, &a.maps, &a.libs)? };
    let found = sys.misplaced_segments().map_err(|e| e.to_string())?;
    let say = |out: &mut dyn Write, t: String| writeln!(out, "{t}").map_err(|e| e.to_string());
    for m in &found {
        let what = if m.removable { "misplaced" } else { "left (a logical child or logical parent)" };
        say(out, format!("{what}: database {} root {} segment {} ({} bytes) key {}", m.database, m.root, m.segment, m.data.len(), wire_hex(&m.key)))?;
    }
    let removable = found.iter().filter(|m| m.removable).count();
    if let Some(p) = to
        && removable > 0
    {
        save_removed(p, &found).map_err(|e| format!("{}: {e}; nothing was removed", p.display()))?;
        let n = sys.remove_misplaced(&found).map_err(|e| e.to_string())?;
        say(out, format!("removed {n} segments; their keys and bytes are in {}", p.display()))?;
    } else {
        say(out, format!("{removable} segments can be removed; nothing was changed"))?;
    }
    if to.is_none() || removable == 0 {
        return Ok(if found.is_empty() { 0 } else { 2 });
    }
    let rep = sys.check(u64::MAX, charset(a)).map_err(|e| e.to_string())?;
    out.write_all(rep.to_text().as_bytes()).map_err(|e| e.to_string())?;
    Ok(rep.exit_code())
}

fn wire_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

/// Whether the store lies in the data directory of a node of a high-availability pair: a tree
/// of a node is named for its class and generation, and the epoch and generation files lie
/// beside the trees.
fn of_ha_node(store: &Path) -> bool {
    let Ok(real) = std::fs::canonicalize(store) else { return false };
    let tree = real
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.rsplit_once('-'))
        .is_some_and(|(class, generation)| ["durable", "session", "keys", "state", "layouts"].contains(&class) && generation.parse::<u64>().is_ok());
    tree || [Some(real.as_path()), real.parent()].into_iter().flatten().any(|d| d.join("epoch").is_file() || d.join("durable.gen").is_file())
}

/// One JSON object per removed segment, in a new file only its owner can read, synced with its
/// directory before the store is changed.
fn save_removed(path: &Path, found: &[oliviadb_dli::check::Misplaced]) -> std::io::Result<()> {
    use oliviadb_core::json::Json;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(path)?;
    for m in found.iter().filter(|m| m.removable) {
        let j = crate::wire::obj([
            ("database", crate::wire::s(m.database.clone())),
            ("store", Json::Int(m.store as i64)),
            ("root", Json::Int(m.root as i64)),
            ("stored_as", crate::wire::s(m.segment.clone())),
            ("key", crate::wire::s(wire_hex(&m.key))),
            ("value", crate::wire::s(wire_hex(&m.value))),
            ("data", crate::wire::s(wire_hex(&m.data))),
        ]);
        writeln!(f, "{}", j.canonical())?;
    }
    f.sync_all()?;
    #[cfg(unix)]
    {
        let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        std::fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

fn check(a: &Args, out: &mut dyn Write) -> Result<i32, String> {
    if a.remove_bad_paths {
        return remove_bad_paths(a, out);
    }
    if a.dry_run || a.out.is_some() {
        return Err("--dry-run and --out go with --remove-bad-paths".into());
    }
    if let Some(dir) = server_dir(a)? {
        return check_server(a, &dir, out);
    }
    if let Some(dir) = a.store.as_deref().and_then(server_dir_of_tree) {
        return Err(format!(
            "{} is a tree of the server's data directory {}: the DL/I check does not read it (it would report its data as unknown namespaces); use: oliviadb check --server-dir {} [--online]",
            a.store.as_ref().unwrap().display(),
            dir.display(),
            dir.display()
        ));
    }
    existing_stores(a)?;
    let (mut sys, tmp) = if a.online { snapshot(a).map(|(s, t)| (s, Some(t)))? } else { (look_system(&need(&a.store, "--store")?, &a.maps, &a.libs)?, None) };
    let rep = sys.check(a.at.unwrap_or(u64::MAX), charset(a)).map_err(|e| e.to_string());
    drop(sys);
    if let Some(t) = tmp {
        let _ = std::fs::remove_dir_all(t);
    }
    let rep = rep?;
    let text = if a.json { rep.to_json().canonical() + "\n" } else { rep.to_text() };
    out.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    Ok(rep.exit_code())
}

/// `--server-dir` names a whole server's data directory: no `--store`, `--map` or `--lib` with it.
fn server_dir(a: &Args) -> Result<Option<PathBuf>, String> {
    match &a.server_dir {
        Some(_) if a.store.is_some() || !a.maps.is_empty() || !a.libs.is_empty() => {
            Err("--server-dir names a server's whole data directory: give it without --store, --map or --lib".into())
        }
        d => Ok(d.clone()),
    }
}

/// What a tree of a server's data directory holds, for the report of `backup --server-dir`:
/// the native aggregates (the business data) live in `memory/state` with the agent state.
fn tree_label(source: &str) -> &'static str {
    match source.rsplit('/').next() {
        Some("durable") if source.ends_with("memory/durable") => " (agent memory, durable)",
        Some("session") if source.ends_with("memory/session") => " (agent memory, session)",
        Some("state") if source.ends_with("memory/state") => " (native aggregates and agent state)",
        _ => "",
    }
}

fn backup_cmd(a: &Args, out: &mut dyn Write) -> Result<i32, String> {
    if a.link {
        eprintln!(
            "warning: --link: the backup's tables are hard links to the live store's files; damage to a live table file reaches the backup, and it is not a backup against disk loss. Keep a copy made without --link elsewhere."
        );
    }
    if let Some(dir) = server_dir(a)? {
        let o = need(&a.out, "--out")?;
        let t0 = std::time::Instant::now();
        let b = backup::backup_server_with(&dir, &o, a.link)?;
        if a.json {
            let t = std::fs::read_to_string(o.join("BACKUP.json")).map_err(|e| e.to_string())?;
            out.write_all(t.as_bytes()).map_err(|e| e.to_string())?;
        } else {
            for s in &b.info.stores {
                writeln!(
                    out,
                    "tree {}{} -> {}/{}: {} tables, {} entries, last version {}",
                    s.source,
                    tree_label(&s.source),
                    o.display(),
                    s.name,
                    s.tables,
                    s.entries,
                    s.last_version
                )
                .map_err(|e| e.to_string())?;
            }
            writeln!(out, "keys -> {}/keys: {} files ({} destroyed); master key -> {}/{}", o.display(), b.keys, b.destroyed, o.display(), backup::MASTER_KEY)
                .map_err(|e| e.to_string())?;
            writeln!(out, "backup of {} at version {} in {} ms", dir.display(), b.info.version, t0.elapsed().as_millis()).map_err(|e| e.to_string())?;
        }
        if !b.info.problems.is_empty() {
            return Err(format!("the copy failed its check: {}", b.info.problems.join("; ")));
        }
        return Ok(0);
    }
    existing_stores(a)?;
    let dirs = store_dirs(a)?;
    let o = need(&a.out, "--out")?;
    let t0 = std::time::Instant::now();
    let info = backup::backup_with(&dirs, &o, a.link)?;
    if a.json {
        let t = std::fs::read_to_string(o.join("BACKUP.json")).map_err(|e| e.to_string())?;
        out.write_all(t.as_bytes()).map_err(|e| e.to_string())?;
    } else {
        for s in &info.stores {
            writeln!(out, "store {} -> {}/{}: {} tables, {} entries, last version {}", s.source, o.display(), s.name, s.tables, s.entries, s.last_version)
                .map_err(|e| e.to_string())?;
        }
        writeln!(out, "backup at version {} in {} ms", info.version, t0.elapsed().as_millis()).map_err(|e| e.to_string())?;
    }
    if !info.problems.is_empty() {
        return Err(format!("the copy failed its check: {}", info.problems.join("; ")));
    }
    Ok(0)
}

/// `oliviadb upgrade`: back up a server directory of an earlier version, then raise its format
/// mark (docs/upgrade-0.5.md). `--no-backup` is the operator's opt-out; one of the two is required.
fn upgrade_cmd(a: &Args, out: &mut dyn Write) -> Result<i32, String> {
    let dir = a.server_dir.clone().ok_or("--server-dir is required")?;
    if !dir.try_exists().map_err(|e| format!("{}: {e}", dir.display()))? {
        return Err(format!("{}: the directory does not exist", dir.display()));
    }
    match (&a.backup, a.no_backup) {
        (Some(_), true) => Err("--backup and --no-backup exclude each other".into()),
        (None, false) => Err("give --backup DIR (where the backup of the old directory goes), or --no-backup if you back up yourself (dangerous: the earlier version cannot read the upgraded directory)".into()),
        (b, skip) => crate::upgrade::run(&dir, b.as_deref(), skip, out),
    }
}

fn refusal(why: &str) -> i32 {
    eprintln!("oliviadb restore: {why}");
    3
}

fn warn_restore(r: &backup::RestoreInfo) {
    for w in &r.warnings {
        eprintln!("oliviadb restore: warning: {w}");
    }
}

/// `oliviadb restore --verify-only`: exit 0 when every file is as the backup wrote it, 3 when
/// not, or when the backup is too old to tell without restoring it.
fn verify_backup(dir: &std::path::Path, out: &mut dyn Write) -> Result<i32, String> {
    let m = backup::read_manifest(dir)?;
    let problems = backup::verify_files(dir, &m)?;
    if !m.problems.is_empty() {
        return Ok(refusal(&format!("{}: the backup's own check found problems: {}", backup::REFUSED, m.problems.join("; "))));
    }
    match (&m.files, problems) {
        (Some(files), Some(p)) if p.is_empty() => {
            writeln!(out, "verified: {} files as the backup wrote them", files.len()).map_err(|e| e.to_string())?;
            Ok(0)
        }
        (_, Some(p)) => Ok(refusal(&format!("{}: {}", backup::REFUSED, p.join("; ")))),
        (_, None) => Ok(refusal("this backup was made by 0.6.7 or earlier and lists no files: it can only be verified by restoring it")),
    }
}

fn restore_cmd(a: &Args, out: &mut dyn Write) -> Result<i32, String> {
    if let Some(dir) = server_dir(a)? {
        let b = need(&a.backup, "--backup")?;
        if a.verify_only {
            return verify_backup(&b, out);
        }
        let (r, keys) = match backup::restore_server_with(&b, &dir, a.at, a.accept_incomplete) {
            Err(e) if e.starts_with(backup::REFUSED) => return Ok(refusal(&e)),
            r => r?,
        };
        warn_restore(&r);
        for (d, dropped) in &r.stores {
            writeln!(out, "restored {} at version {} ({dropped} newer versions left out)", d.display(), r.version).map_err(|e| e.to_string())?;
        }
        writeln!(out, "restored {} key files and the master key into {}", keys, dir.display()).map_err(|e| e.to_string())?;
        return Ok(0);
    }
    let b = need(&a.backup, "--backup")?;
    if a.verify_only {
        return verify_backup(&b, out);
    }
    let dirs = store_dirs(a)?;
    let r = match backup::restore_with(&b, &dirs, a.at, a.accept_incomplete) {
        Err(e) if e.starts_with(backup::REFUSED) => return Ok(refusal(&e)),
        r => r?,
    };
    warn_restore(&r);
    for (d, dropped) in &r.stores {
        writeln!(out, "restored {} at version {} ({dropped} newer versions left out)", d.display(), r.version).map_err(|e| e.to_string())?;
    }
    if a.libs.is_empty() {
        return Ok(0);
    }
    // Verify: the integrity check, then every database's JSON export equal to the backup's
    // at the restored version.
    let mut sys = look_system(&dirs[0], &a.maps, &a.libs)?;
    let rep = sys.check(u64::MAX, charset(a)).map_err(|e| e.to_string())?;
    out.write_all(rep.to_text().as_bytes()).map_err(|e| e.to_string())?;
    if rep.exit_code() != 0 {
        return Ok(rep.exit_code());
    }
    let m = backup::read_manifest(&b)?;
    let copies: Vec<PathBuf> = m.stores.iter().map(|s| b.join(&s.0)).collect();
    let maps: Vec<(String, PathBuf)> = a.maps.iter().map(|(d, p)| (d.clone(), copies[dirs.iter().position(|x| x == p).unwrap()].clone())).collect();
    let mut orig = look_system(&copies[0], &maps, &a.libs)?;
    let names: Vec<String> = rep.databases.iter().map(|d| d.name.clone()).collect();
    for n in names {
        let (mut x, mut y) = (vec![], vec![]);
        orig.export_json(&n, r.version, &mut x).map_err(|e| e.to_string())?;
        sys.export_json(&n, u64::MAX, &mut y).map_err(|e| e.to_string())?;
        if x != y {
            writeln!(out, "database {n}: the restored export differs from the backup's at version {}", r.version).map_err(|e| e.to_string())?;
            return Ok(2);
        }
        writeln!(out, "database {n}: export equal to the backup's ({} bytes)", x.len()).map_err(|e| e.to_string())?;
    }
    Ok(0)
}

fn extract(a: &Args, out: &mut dyn Write) -> Result<i32, String> {
    let dbd = need(&a.dbd, "--dbd")?;
    existing_stores(a)?;
    let (mut sys, tmp) = if a.online { snapshot(a).map(|(s, t)| (s, Some(t)))? } else { (look_system(&need(&a.store, "--store")?, &a.maps, &a.libs)?, None) };
    // `--out -` is standard output, as without --out.
    let r = match a.out.as_ref().filter(|p| p.as_os_str() != "-") {
        Some(p) => {
            let f = std::fs::File::create(p).map_err(|e| format!("{}: {e}", p.display()))?;
            let mut w = std::io::BufWriter::new(f);
            let n = sys.extract_text(&dbd, a.at.unwrap_or(u64::MAX), &mut w).map_err(|e| e.to_string());
            w.flush().map_err(|e| e.to_string())?;
            n
        }
        None => sys.extract_text(&dbd, a.at.unwrap_or(u64::MAX), out).map_err(|e| e.to_string()),
    };
    drop(sys);
    if let Some(t) = tmp {
        let _ = std::fs::remove_dir_all(t);
    }
    let n = r?;
    eprintln!("oliviadb extract: {n} segments of {dbd}");
    Ok(0)
}

/// `oliviadb load`: a load the data refuses (a key already stored, bad JSON or hierarchy, a duplicate key: an invalid
/// input) exits 2, "a refusal"; a failure of the store or the files stays 3, "a usage or I/O error".
fn load(a: &Args, out: &mut dyn Write, ingest: &oliviadb_dli::ingest::Ingest) -> Result<i32, String> {
    match load_run(a, out, ingest) {
        Err(LoadErr::Refused(m)) => {
            eprintln!("oliviadb load: {m}");
            Ok(2)
        }
        Err(LoadErr::Other(m)) => Err(m),
        Ok(c) => Ok(c),
    }
}

/// Why a load ended: the data was refused, or something else failed.
enum LoadErr {
    Refused(String),
    Other(String),
}

impl From<String> for LoadErr {
    fn from(m: String) -> LoadErr {
        LoadErr::Other(m)
    }
}

impl From<oliviadb_dli::Error> for LoadErr {
    fn from(e: oliviadb_dli::Error) -> LoadErr {
        match e {
            oliviadb_dli::Error::Invalid(m) | oliviadb_dli::Error::Engine(oliviadb_core::Error::Invalid(m)) => LoadErr::Refused(m),
            e => LoadErr::Other(e.to_string()),
        }
    }
}

fn load_run(a: &Args, out: &mut dyn Write, ingest: &oliviadb_dli::ingest::Ingest) -> Result<i32, LoadErr> {
    check_chunk(a)?;
    // The input files are looked at before the store is opened: opening creates the store
    // directory, and a load that cannot read its input must leave nothing behind
    // (OliviaDB/oliviadb#290).
    for p in [a.input.as_ref(), a.overflow.as_ref()].into_iter().flatten() {
        std::fs::metadata(p).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    let mut sys = open_system(&need(&a.store, "--store")?, &a.maps, &a.libs)?;
    let rt = if a.ascii { Runtime::ASCII_BE } else { Runtime::EBCDIC };
    match a.format.as_deref() {
        None | Some("text") => {}
        Some(f) => return Ok(load_format(a, f, &mut sys, rt, out, ingest)?),
    }
    if a.replace {
        // The whole input replaces what the store holds, all or nothing (docs/operations.md).
        if a.chunk.is_some() || a.sorted.is_some() {
            return Err(LoadErr::Other("--replace reads the whole input as one commit: it takes no --chunk, --sorted or --unsorted".into()));
        }
        let started = std::time::Instant::now();
        let (dbd, n) = match &a.input {
            Some(p) => sys.replace_text(
                std::io::BufReader::with_capacity(1 << 20, std::fs::File::open(p).map_err(|e| format!("{}: {e}", p.display()))?),
                rt,
                a.allow_empty,
            ),
            None => sys.replace_text(std::io::stdin().lock(), rt, a.allow_empty),
        }?;
        writeln!(out, "replaced the contents of {dbd} with {n} segments").map_err(|e| e.to_string())?;
        eprintln!("oliviadb load --replace: {n} segments in {:.1} s (one commit)", started.elapsed().as_secs_f64());
        return Ok(0);
    }
    let mut opts = oliviadb_dli::unload::LoadOptions { sorted: a.sorted, ..Default::default() };
    if let Some(c) = a.chunk {
        opts.chunk = c;
    }
    let started = std::time::Instant::now();
    let (dbd, n, stats) = match &a.input {
        Some(p) => {
            sys.load_text_with(std::io::BufReader::with_capacity(1 << 20, std::fs::File::open(p).map_err(|e| format!("{}: {e}", p.display()))?), rt, &opts)
        }
        None => sys.load_text_with(std::io::stdin().lock(), rt, &opts),
    }?;
    writeln!(out, "loaded {n} segments into {dbd}").map_err(|e| e.to_string())?;
    eprintln!(
        "oliviadb load: {n} segments in {:.1} s ({} chunks, at most {} segments and {} table bytes held)",
        started.elapsed().as_secs_f64(),
        stats.chunks,
        stats.peak_segments,
        stats.peak_bytes
    );
    Ok(0)
}

/// `--chunk` bounds the memory of the text format's reader. The readers of source system
/// formats (`--format F`) take the whole file as one buffer (`LoadInput::data`), so they cannot
/// honour it: refuse it rather than accept it and hold the whole file (docs/operations.md,
/// "Loading").
fn check_chunk(a: &Args) -> Result<(), String> {
    match (a.format.as_deref(), a.chunk) {
        (Some(f), Some(_)) if f != "text" => Err(format!(
            "--chunk applies to --format text only: --format {f} reads the whole input file into memory (and takes no --chunk); \
             split the input, or load a database that fits in memory"
        )),
        _ => Ok(()),
    }
}

/// `oliviadb load --format F`: a source system's unload or data set, read by the build's reader
/// of format F (`oliviadb_dli::ingest`; the open build has none, `oliviadb-migrate` the IMS ones).
fn load_format(a: &Args, format: &str, sys: &mut System, rt: Runtime, out: &mut dyn Write, ingest: &oliviadb_dli::ingest::Ingest) -> Result<i32, String> {
    let reader = ingest.unload(Some(format)).map_err(|e| format!("--format {format}: {e} (text is always read)"))?;
    let dbd = need(&a.dbd, "--dbd")?;
    let read = |p: &Path| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let input = read(&need(&a.input, "--in")?)?;
    let overflow = match &a.overflow {
        Some(p) => Some(read(p)?),
        None => None,
    };
    let li = oliviadb_dli::ingest::LoadInput { data: &input, lrecl: a.lrecl, overflow: overflow.as_deref(), overflow_lrecl: a.overflow_lrecl };
    let got = reader.load(sys, &dbd, &li, rt).map_err(|e| e.to_string())?;
    writeln!(
        out,
        "loaded {} segments into {dbd} ({} roots, {} deleted segments dropped, {} control records)",
        got.segments, got.roots, got.deleted, got.control
    )
    .map_err(|e| e.to_string())?;
    Ok(0)
}

/// `oliviadb apply`: committed changes of a source system, read by the build's change reader of
/// `--format` (`ims-changes` when absent), applied one unit of work per commit.
fn apply(a: &Args, out: &mut dyn Write, ingest: &oliviadb_dli::ingest::Ingest) -> Result<i32, String> {
    let format = a.format.as_deref();
    let input = need(&a.input, "--in")?;
    let data = std::fs::read(&input).map_err(|e| format!("{}: {e}", input.display()))?;
    let reader = ingest.log(format).map_err(|e| e.to_string())?;
    if a.after.is_some() && reader.name() != "ims-changes" {
        return Err(format!("--after is read by the ims-changes format only, not {}", reader.name()));
    }
    let mut sys = open_system(&need(&a.store, "--store")?, &a.maps, &a.libs)?;
    let rt = if a.ascii { Runtime::ASCII_BE } else { Runtime::EBCDIC };
    let r = match a.after {
        Some(after) => {
            sys.apply_changes(&mut *oliviadb_dli::ingest::LogReader::source(&oliviadb_dli::capture_file::ChangeFile { after: Some(after) }, &data), rt)
        }
        None => sys.apply_changes(&mut *reader.source(&data), rt),
    }
    .map_err(|e| e.to_string())?;
    writeln!(
        out,
        "applied {} units ({} changes), {} units already applied skipped, {} changes found the copy different",
        r.units, r.changes, r.skipped, r.mismatches
    )
    .map_err(|e| e.to_string())?;
    Ok(if r.mismatches > 0 { 4 } else { 0 })
}

fn serve(a: &Args, out: &mut dyn Write) -> Result<i32, String> {
    let mut cfg = server::Config::new(need(&a.store, "--store")?);
    cfg.libs = a.libs.clone();
    cfg.maps = a.maps.clone();
    if let Some(l) = &a.listen {
        cfg.listen = l.clone();
    }
    cfg.allow_remote_unauthenticated = a.allow_remote_unauthenticated;
    if let Some(n) = a.max_connections {
        cfg.max_connections = n;
    }
    // With --local, TCP only where it is asked for: the TCP protocol has no authentication.
    cfg.tcp = a.local.is_none() || a.listen.is_some();
    cfg.local = a.local.clone();
    cfg.local_allow = a.local_allow.clone();
    cfg.local_group = a.local_group;
    if a.local.is_none() && (!a.local_allow.is_empty() || a.local_group.is_some()) {
        return Err("--local-allow-uid and --local-group go with --local".into());
    }
    cfg.randomizers = a.randomizers.clone();
    if a.ascii {
        cfg.runtime = Runtime::ASCII_BE;
    }
    cfg.cache_bytes = a.cache_mb.map(|m| m << 20);
    if let Some(w) = a.lock_wait {
        cfg.lock_wait = std::time::Duration::from_millis(w);
    }
    if let Some(f) = &a.schema {
        let t = std::fs::read_to_string(f).map_err(|e| format!("{}: {e}", f.display()))?;
        cfg.schema = Some(oliviadb_schema::load(&t).map_err(|d| oliviadb_schema::report(&f.display().to_string(), &d))?);
    }
    cfg.staging = match a.environment.as_deref() {
        None | Some("production") => false,
        Some("staging") => true,
        Some(o) => return Err(format!("--environment {o}: production or staging")),
    };
    if a.schema.is_none() && (a.environment.is_some() || a.audit.is_some()) {
        return Err("--environment and --audit go with --schema".into());
    }
    cfg.audit = a.audit.clone();
    for d in std::iter::once(&cfg.store).chain(cfg.maps.iter().map(|m| &m.1)) {
        if let Some(w) = oliviadb_core::vfs::open_to_others(d) {
            eprintln!("oliviadb serve: WARNING: {w}");
        }
    }
    let s = server::start(&cfg)?;
    let tcp = if cfg.tcp { format!("listening on {}", s.addr) } else { "no TCP listener".into() };
    let local = a.local.as_ref().map_or(String::new(), |p| format!("; local calls on {}", p.display()));
    writeln!(out, "oliviadb serve: opened in {} ms; {tcp} (instance {}){local}", s.open_millis, s.instance).map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())?;
    loop {
        std::thread::park();
    }
}

fn admin(cmd: &str, a: &Args, out: &mut dyn Write) -> Result<i32, String> {
    let addr = need(&a.server, "--server")?;
    // `stats`, `status` and `unfreeze` speak the DL/I server's protocol (`oliviadb serve`). An
    // `oliviadb-server` (HTTP) answers none of them: its report is `GET /v1/admin/stats` and
    // `GET /v1/admin/check`, and a freeze is cleared by restarting it (docs/operations.md,
    // "Write freeze: what to do").
    let hint = |e: String| {
        format!(
            "{e}\n(`oliviadb {cmd}` talks to the DL/I server `oliviadb serve`; if {addr} is `oliviadb-server`, use GET /v1/admin/stats and GET /v1/admin/check, and clear a write freeze by restarting it after fixing the cause)"
        )
    };
    // A URL is not an address of the DL/I server: say so at once, not after a failed lookup of
    // "https://host" as a host name (issue 265).
    if addr.starts_with("http://") || addr.starts_with("https://") {
        return Err(hint(format!("oliviadb {cmd}: --server takes the address HOST:PORT of `oliviadb serve`, not a URL ({addr})")));
    }
    let mut c = Client::connect(&addr).map_err(|e| hint(e.to_string()))?;
    let extra = if a.reset { vec![("reset", oliviadb_core::json::Json::Bool(true))] } else { vec![] };
    let j = c.admin(cmd, extra).map_err(|e| hint(e.to_string()))?;
    if cmd == "stats" && !a.json {
        // The table from the JSON rows.
        let mut t = format!(
            "{:<8} {:<14} {:<4} {:>10} {:>10} {:>10} {:>10} {:>10}  status\n",
            "program", "pcb", "func", "calls", "p50 us", "p95 us", "p99 us", "max us"
        );
        for p in j.get("programs").and_then(|v| v.as_arr()).unwrap_or(&[]) {
            let prog = p.get("program").and_then(|v| v.as_str()).unwrap_or("");
            for r in p.get("rows").and_then(|v| v.as_arr()).unwrap_or(&[]) {
                let g = |k: &str| r.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
                let l = |k: &str| match r.get("latency_us").and_then(|x| x.get(k)) {
                    Some(oliviadb_core::json::Json::Num(n)) => n.clone(),
                    _ => String::new(),
                };
                let st: Vec<String> = match r.get("status") {
                    Some(oliviadb_core::json::Json::Obj(m)) => m.iter().map(|(k, v)| format!("'{k}'={}", v.as_int().unwrap_or(0))).collect(),
                    _ => vec![],
                };
                t += &format!(
                    "{:<8} {:<14} {:<4} {:>10} {:>10} {:>10} {:>10} {:>10}  {}\n",
                    prog,
                    g("pcb"),
                    g("func"),
                    r.get("calls").and_then(|v| v.as_int()).unwrap_or(0),
                    l("p50"),
                    l("p95"),
                    l("p99"),
                    l("max"),
                    st.join(" ")
                );
            }
        }
        out.write_all(t.as_bytes()).map_err(|e| e.to_string())?;
    } else {
        writeln!(out, "{}", j.canonical()).map_err(|e| e.to_string())?;
    }
    if cmd == "status" && j.get("frozen").is_some_and(|f| *f != oliviadb_core::json::Json::Null) {
        return Ok(1);
    }
    Ok(0)
}

/// `oliviadb demo`: the synthetic demo bank (`crate::demo`).
fn demo(a: &Args, out: &mut dyn Write) -> Result<i32, String> {
    let d = crate::demo::DemoSpec::default();
    let spec = crate::demo::DemoSpec { customers: a.customers.unwrap_or(d.customers), days: a.days.unwrap_or(d.days), seed: a.seed.unwrap_or(d.seed) };
    if spec.customers == 0 || spec.days > 364 {
        return Err("--customers must be at least 1 and --days at most 364".into());
    }
    let dir = need(&a.out, "--out")?;
    let (units, changes) = crate::demo::generate(&dir, spec)?;
    let _ =
        writeln!(out, "demo bank in {}: {} customers, {units} units of work, {changes} segment changes (seed {})", dir.display(), spec.customers, spec.seed);
    Ok(0)
}

#[cfg(test)]
mod chunk_tests {
    use super::*;

    fn args(v: &[&str]) -> Args {
        parse(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap()
    }

    #[test]
    fn chunk_is_refused_with_the_whole_file_formats_and_kept_for_text() {
        for f in ["dedb", "hisam", "shisam", "hd"] {
            let e = check_chunk(&args(&["--format", f, "--chunk", "10"])).unwrap_err();
            assert!(e.contains("--chunk applies to --format text only") && e.contains(f), "{e}");
        }
        assert!(check_chunk(&args(&["--format", "text", "--chunk", "10"])).is_ok());
        assert!(check_chunk(&args(&["--chunk", "10"])).is_ok());
        assert!(check_chunk(&args(&["--format", "dedb"])).is_ok());
    }

    #[test]
    fn load_refuses_chunk_before_it_opens_anything() {
        let a = args(&["--store", "/nonexistent-store", "--format", "dedb", "--chunk", "10", "--dbd", "X", "--in", "/nonexistent"]);
        let e = load(&a, &mut Vec::new(), &oliviadb_dli::ingest::Ingest::default()).unwrap_err();
        assert!(e.starts_with("--chunk applies to --format text only"), "{e}");
    }
}
