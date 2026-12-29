// SPDX-License-Identifier: Apache-2.0
//! The `oliviadb` command (docs/operations.md). Exit codes: 0 done (check: clean), 1 failure
//! (I/O, unreachable server, runtime error, `check` found warnings, `status` found write-frozen),
//! 2 wrong usage or unknown name on the command line, 3 refused by a check (a --store that is missing or holds no store, invalid/breaking
//! schema or plan, check/verify error, data refusal), 4 `migrate` stopped at a schema/data step
//! boundary or `apply` found mismatches.

use crate::backup;
use crate::client::Client;
use crate::server;
use oliviadb_core::clock::{Clock, ManualClock, SystemClock};
use oliviadb_core::json::Json;
use oliviadb_core::vfs::OsVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_core::view::ReadView;
use oliviadb_dli::ebcdic::Charset;
use oliviadb_dli::{Runtime, System};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Prefix tagging a CLI usage error (bad flag, missing required option, unknown command or
/// unknown `--profile` name) so [`run_with_err`] strips it and returns exit code `2`.
pub(crate) const USAGE_ERR_PREFIX: &str = "\x1eusage:";

/// Mark `msg` as a command-line usage error (exit code `2`).
pub(crate) fn usage_err(msg: impl std::fmt::Display) -> String {
    format!("{USAGE_ERR_PREFIX}{msg}")
}

/// Prefix tagging a refusal (nothing was read or written), returned as exit code `3`.
pub(crate) const REFUSED_PREFIX: &str = "\x1erefused:";

/// Mark `msg` as a refusal (exit code `3`): a `--store` that is not there or holds no store.
pub(crate) fn refused_err(msg: impl std::fmt::Display) -> String {
    format!("{REFUSED_PREFIX}{msg}")
}

/// 0.7.0 replaced an `--out` file that was there and ended with exit 0, so 0.7 still does and
/// says so; 0.8.0 will ask for `--force` (OliviaDB/oliviadb#1114). Ask before the write, and
/// say it with [`warn_replaced`] after.
pub(crate) fn will_replace(p: &Path, force: bool) -> bool {
    !force && std::fs::metadata(p).is_ok_and(|m| m.is_file())
}

pub(crate) fn warn_replaced(p: &Path) {
    eprintln!("oliviadb: warning: {} was there and has been replaced; 0.8.0 will refuse an existing --out without --force", p.display());
}

/// A read of a path named on the command line failed: one that is not there is a refusal (exit
/// code `3`, the exit-code table), one that is there and cannot be read a failure (`1`).
pub(crate) fn path_err(p: &Path, e: std::io::Error) -> String {
    let msg = format!("{}: {e}", p.display());
    if e.kind() == std::io::ErrorKind::NotFound { refused_err(msg) } else { msg }
}

/// Refuse (exit code `3`) a path named on the command line that is not there, before a library
/// that reports every failure alike is given it.
pub(crate) fn must_exist(p: &Path) -> Result<(), String> {
    match std::fs::metadata(p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(path_err(p, e)),
        _ => Ok(()),
    }
}

pub const USAGE: &str = "usage:
  oliviadb dev     [SCHEMA.olv] [--dir DIR] [--port N] [--no-start]      (a local development server: no TLS, one key, every grant)
  oliviadb check   --store DIR [--map DBD=DIR]... --lib DIR... [--randomizer NAME=LIB]... [--at VERSION] [--online] [--json] [--ascii] [--show-keys]
  oliviadb check   --store DIR [--map DBD=DIR]... --lib DIR... [--randomizer NAME=LIB]... --remove-bad-paths (--dry-run | --out FILE) [--show-keys]
  oliviadb check   --server-dir DIR [--online] [--json] [--show-keys]
  oliviadb backup  --store DIR [--map DBD=DIR]... --out DIR [--link] [--json] [--show-keys]
  oliviadb backup  --server-dir DIR --out DIR [--link] [--json]
  oliviadb restore --backup DIR --store DIR [--map DBD=DIR]... [--at VERSION] [--lib DIR... [--randomizer NAME=LIB]... [--ascii]] [--show-keys]
  oliviadb restore --backup DIR --server-dir NEWDIR [--at VERSION] [--accept-incomplete]
  oliviadb restore --backup DIR --verify-only
  oliviadb upgrade --server-dir DIR (--backup DIR | --no-backup) [--show-keys]
  oliviadb pitr begin   [--server-dir DIR] [--store DIR [--map DBD=DIR]...] --out BASE
  oliviadb pitr begin   --server ADDR|unix:SOCKET --out BASE   (a running DL/I server takes it itself, below its --pitr-dir)
  oliviadb pitr archive [--server-dir DIR] [--store DIR [--map DBD=DIR]...] --backup BASE --out LOG
  oliviadb pitr ship    [--server-dir DIR] [--store DIR [--map DBD=DIR]...] --backup BASE --out LOG --at VERSION
                        [--s3 s3://BUCKET[/PREFIX] [--s3-endpoint URL] [--s3-region R] [--s3-allow-http]]
  oliviadb pitr fetch   --backup BASE --out LOG --s3 s3://BUCKET[/PREFIX] [--s3-endpoint URL] [--s3-region R] [--s3-allow-http]
  oliviadb pitr restore --backup BASE --log LOG (--at VERSION | --timestamp-ms MS) --out NEW [--keys-from DIR]
  oliviadb pitr verify  [--server-dir REFERENCE] [--store DIR [--map DBD=DIR]...] --restored NEW
  oliviadb pitr check-archive --backup BASE --log LOG      (read every shipped piece against its manifest)
  oliviadb pitr end     [--server-dir DIR] [--store DIR [--map DBD=DIR]...] --backup BASE
  oliviadb reorg   --native-socket FILE [--status [--id ID]]   (API key on standard input)
  oliviadb bulk export  --native-socket FILE --kind aggregate|dli --path LISTING|DBD --format ndjson|csv|csv-table|parquet|ims-unload --out DIR [--tree] [--dbd FILE] [--runtime ebcdic|ascii-be|ascii-le] [--as-of VERSION] [--part-records N]   (API key on standard input)
  oliviadb bulk load    --native-socket FILE [--kind aggregate|dli] --job NAME --format ndjson|csv|parquet|ims-unload --in FILE|EXPORTDIR [--dbd FILE] [--runtime ebcdic|ascii-be|ascii-le] [--high-values refuse|keep|keep:SEGMENT.FIELD,...] [--key-order ebcdic]   (API key on standard input)
  oliviadb bulk convert --dbd FILE --from ims-unload|ndjson --to ndjson|ims-unload --in FILE --out FILE [--force] [--runtime ebcdic|ascii-be|ascii-le] [--high-values refuse|keep|keep:SEGMENT.FIELD,...] [--show-keys]
  oliviadb export       --server URL --aggregate TYPE [--tree] [--as-of VERSION] --out FILE [--force] [--key-file FILE] [--ca-file FILE] [--page N] [--concurrency N] [--json]
  oliviadb import       --server URL --in FILE [--mode insert|put] [--parallel N] [--resume FILE] [--key-file FILE] [--ca-file FILE] [--json]
  oliviadb extract --store DIR [--map DBD=DIR]... --lib DIR... [--randomizer NAME=LIB]... --dbd NAME [--at VERSION] [--online] [--out FILE|-] [--show-keys]
  oliviadb load    --store DIR [--map DBD=DIR]... --lib DIR... [--randomizer NAME=LIB]... [--in FILE] [--ascii]
              [--format text|F --dbd NAME [--lrecl N] [--overflow FILE --overflow-lrecl N]]
              [--chunk N] [--sorted|--unsorted] [--replace [--allow-empty]] [--key-order ebcdic] [--show-keys]
              (F: a format of the build's readers; oliviadb-migrate: hd, hisam, shisam, dedb)
  oliviadb apply   --store DIR [--map DBD=DIR]... --lib DIR... [--randomizer NAME=LIB]... --in FILE [--format ims-changes] [--after SOURCE_TIME] [--ascii] [--show-keys]
              (committed changes from a source system, one unit of work per commit; applying a file again skips what it already applied)
  oliviadb serve   --store DIR [--map DBD=DIR]... --lib DIR... [--listen ADDR] [--local SOCKET [--local-allow-uid UID]... [--local-group GID]] [--randomizer NAME=LIB]... [--ascii] [--lock-wait MS]
              [--allow-remote-unauthenticated] [--max-connections N] [--tcp-admin] [--pitr-dir DIR] [--cache-mb N] [--show-keys]
              [--schema FILE [--environment production|staging] [--audit FILE]]
  oliviadb stats   --server ADDR|unix:SOCKET [--json] [--reset]
  oliviadb stats   --native-socket FILE [--refresh] [--json]   (per-type counts, sizes, growth; API key on standard input)
  oliviadb indexes advise --native-socket FILE [--min-examined N] [--json]   (missing, unused and redundant indexes from real reads; API key on standard input)
  oliviadb status  --server ADDR|unix:SOCKET
  oliviadb unfreeze --server unix:SOCKET
  oliviadb demo    --out DIR [--customers N] [--days N] [--seed N]
  oliviadb schema  check FILE... [--json]
  oliviadb schema  fmt FILE [--write]
  oliviadb schema  json FILE
  oliviadb schema  export --lib DIR... [--name NAME] [--json]
  oliviadb schema  import-ddl FILE.sql... [--name NAME] [--numeric P,S] [--json]
  oliviadb schema  lock FILE [--against STORE]
  oliviadb schema  plan FILE --against STORE|FILE [--lib DIR...] [--fail-on-lost-access] [--json]
  oliviadb schema  apply FILE --store DIR [--lib DIR...] [--json]
  oliviadb codegen FILE --lang rust|ts|python|java|openapi --out DIR [--profile NAME]... [--sdk version:REQ|path:DIR|git:URL[#REV]] [--plural Type=word]... [--package NAME] [--validation] [--spring] [--api 1|2] [--admin]
  oliviadb codegen java|python|rust|typescript --dbd DIR... --psb DIR... [--copybooks DIR]... [--copybook-map FILE] [--target spring-boot-4|spring-boot-3|plain (java)] [--package NAME] [--out DIR] [--emit-json FILE]
  oliviadb schema  client FILE --lang rust|ts|python|java|openapi --profile NAME --out DIR [the options of codegen]
  oliviadb profile check FILE [--profile NAME] [--json]
  oliviadb migrate --dir DIR [--store DIR] [--server URL] [--key-file FILE] [--ca-file FILE] [--dry-run] [--allow-breaking] [--materialize] [--rollback STEP]... [--page N] [--concurrency N] [--json]
  oliviadb layouts list     --store DIR [--map DBD=DIR]... --lib DIR... [--randomizer NAME=LIB]... [--online] [--at VERSION] [--json] [--show-keys]
  oliviadb layouts show     ID --store DIR [--map DBD=DIR]... --lib DIR... [--randomizer NAME=LIB]... [--online] [--at VERSION] [--out FILE|-] [--force]
  oliviadb layouts copybook ID --store DIR [--map DBD=DIR]... --lib DIR... [--randomizer NAME=LIB]... [--online] [--at VERSION] [--out FILE|-] [--force]
  oliviadb layouts copybook --from FILE|- [--out FILE|-] [--force]
  oliviadb --help | -h               this text; `oliviadb COMMAND [SUBCOMMAND] --help` prints the lines of that command
  (oliviadb database ... and oliviadb psb ... are synonyms of oliviadb schema ... and oliviadb profile ...)
exit codes: 0 done; 1 failure (I/O, server unreachable, runtime error, `check` warnings, `status` write-frozen); 2 wrong usage or unknown name on the command line (unknown command, flag or --profile, missing argument, an option that takes one value given twice); 3 refused by a check (a --store that is missing or holds no store, invalid or breaking schema or plan, --fail-on-lost-access, load or import data refusal, check or verify error); 4 `migrate` stopped at a schema/data step boundary, or `apply` found mismatches; 5 `restore` done, but something needs you: `--accept-incomplete` restored something that differs from what was backed up, or (with --lib) the restored data is damaged as the backup is";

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
    ("--show-keys", "check, load, bulk convert: show keys and values in messages (they can be names or account numbers)"),
    ("--out", "the file or directory to write; a directory that exists is refused where the command says so"),
    ("--force", "bulk convert, export, layouts: replace an --out file that is there, without the warning"),
    ("--accept-incomplete", "restore: restore a backup that differs from what was written, and say what is missing"),
    ("--verify-only", "restore: check the backup's files and restore nothing"),
    ("--link", "hard-link the table files instead of copying them (a fast local snapshot on one disk)"),
    ("--backup", "the backup directory (restore, upgrade) or the baseline (pitr)"),
    ("--no-backup", "upgrade without taking a backup first"),
    ("--log", "the archived log written by pitr archive"),
    ("--timestamp-ms", "restore up to this Unix time in milliseconds (UTC); give this or --at, not both"),
    ("--s3-allow-http", "pitr ship and fetch: allow a plain http --s3-endpoint on another host (the archive crosses the network in clear text)"),
    ("--keys-from", "the data directory whose keys open the restored copy"),
    ("--restored", "the restored copy to compare with the reference"),
    ("--native-socket", "the local native socket of oliviadb-server; the API key is read from standard input"),
    (
        "--server",
        "export, import, migrate: the base URL of oliviadb-server; serve-side commands (stats, status, unfreeze, pitr begin): the address of the DL/I server (`oliviadb serve`), HOST:PORT or unix:SOCKET (its --local socket; unfreeze, pitr begin and --reset need it or --tcp-admin)",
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
    ("--high-values", "bulk convert, bulk load: refuse (default), keep or keep:SEGMENT.FIELD,... for character fields that are X'FF' throughout"),
    ("--listen", "the address the DL/I server listens on"),
    ("--lock-wait", "milliseconds a call waits for a lock"),
    ("--tcp-admin", "serve: take unfreeze, pitr begin and a reset of the statistics over TCP too, without authentication (goes away in 0.8.0)"),
    ("--pitr-dir", "serve: the directory `pitr begin --server` may make baselines in (without it they are refused)"),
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
    (
        "--api",
        "1 (the default; deprecated except for --lang java: use your classes as the model or --api 2) or 2: the typed facade (2 needs --profile or --admin)",
    ),
    ("--admin", "with --api 2: the whole schema with every grant, in place of --profile"),
    ("--replace", "load, text format: put the input in place of the store's contents, all or nothing in one commit (not with --chunk, --sorted or --unsorted)"),
    ("--key-order", "load, bulk load: ebcdic - the empty database keeps its keys in EBCDIC order; its data is ASCII"),
    ("--allow-empty", "load --replace: allow an extract with no segment, which empties the database"),
    ("--sorted", "load: the input is in key order (the default; an input that is not is refused and the database is left unchanged)"),
    ("--unsorted", "load: the input is in any order (needed to load an unloaded extract under a reordered DBD or schema)"),
    ("--against", "the store or schema file to compare with"),
    ("--write", "write the formatted text back to the file"),
    (
        "--name",
        "schema export, import-ddl: the name of the schema written (default imported); it does not choose a database: every DBD and PSB of --lib is exported",
    ),
    ("--dir", "migrate: the directory of migration files; dev: the server's working directory (schema, key, config, data)"),
    ("--port", "dev: local TCP port on 127.0.0.1 (default 8080)"),
    ("--no-start", "dev: write the directory, config and key without starting oliviadb-server"),
    ("--fail-on-lost-access", "schema plan: refuse a change that removes or narrows a profile's access (exit 3)"),
    ("--dry-run", "plan and print, change nothing"),
    (
        "--remove-bad-paths",
        "check: remove the segments a path insert of a release up to 0.6.10 stored under the wrong parent (offline; --out keeps what is removed)",
    ),
    ("--allow-breaking", "apply a breaking change too"),
    ("--materialize", "migrate: require a finished fill step before making an optional field required with a backfill"),
    ("--rollback", "migrate: run the inverse of a finished data step against --server (repeat for several)"),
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
    show_keys: bool,
    reset: bool,
    allow_remote_unauthenticated: bool,
    tcp_admin: bool,
    pitr_dir: Option<PathBuf>,
    max_connections: Option<usize>,
    remove_bad_paths: bool,
    dry_run: bool,
    out: Option<PathBuf>,
    force: bool,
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
    key_order: bool,
    accept_incomplete: bool,
    verify_only: bool,
    overflow: Option<PathBuf>,
    overflow_lrecl: Option<usize>,
    server_dir: Option<PathBuf>,
    no_backup: bool,
    after: Option<u64>,
}

/// The options of each command that [`parse`] reads for. A command takes its own and no
/// other: an option that would be ignored is refused. `command_flags_tests` holds this table
/// and [`USAGE`] together. (The other commands parse their own arguments.)
const COMMAND_FLAGS: &[(&str, &str)] = &[
    ("check", "--store --map --lib --randomizer --server-dir --at --online --json --ascii --show-keys --remove-bad-paths --dry-run --out"),
    ("backup", "--store --map --server-dir --out --link --json --show-keys"),
    ("restore", "--backup --store --map --server-dir --at --lib --randomizer --ascii --accept-incomplete --verify-only --show-keys"),
    ("upgrade", "--server-dir --backup --no-backup --show-keys"),
    ("extract", "--store --map --lib --randomizer --dbd --at --online --out --show-keys"),
    (
        "load",
        "--store --map --lib --randomizer --in --ascii --format --dbd --lrecl --overflow --overflow-lrecl --chunk --sorted --unsorted --replace --allow-empty --key-order --show-keys",
    ),
    ("apply", "--store --map --lib --randomizer --in --format --after --ascii --show-keys"),
    (
        "serve",
        "--store --map --lib --listen --local --local-allow-uid --local-group --randomizer --ascii --lock-wait --allow-remote-unauthenticated --max-connections --tcp-admin --pitr-dir --schema --environment --audit --cache-mb --show-keys",
    ),
    ("demo", "--out --customers --days --seed"),
    ("stats", "--server --json --reset"),
    ("status", "--server"),
    ("unfreeze", "--server"),
    ("layouts", "--store --map --lib --randomizer --online --at --json --out --force --from --show-keys"),
];

/// Refuse `flag` when another command has it and `cmd` does not. A flag no command has is
/// left to [`parse`], which calls it unknown.
fn own_flag(cmd: &str, flag: &str) -> Result<(), String> {
    let has = |flags: &str| flags.split_whitespace().any(|f| f == flag);
    let Some((_, own)) = COMMAND_FLAGS.iter().find(|(c, _)| *c == cmd) else { return Ok(()) };
    let owners: Vec<&str> = COMMAND_FLAGS.iter().filter(|(_, f)| has(f)).map(|(c, _)| *c).collect();
    if has(own) || owners.is_empty() {
        return Ok(());
    }
    // The caller puts `oliviadb CMD:` before the message.
    Err(usage_err(format!("{flag} belongs to {}, not to {cmd}", owners.join(", "))))
}

fn parse(cmd: &str, args: &[String]) -> Result<Args, String> {
    let mut a = Args::default();
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        own_flag(cmd, flag)?;
        let mut val = || -> Result<String, String> {
            i += 1;
            args.get(i).cloned().ok_or_else(|| usage_err(format!("{flag} needs a value")))
        };
        match flag {
            "--store" => a.store = Some(val()?.into()),
            "--server-dir" => a.server_dir = Some(val()?.into()),
            "--map" => {
                let v = val()?;
                let (d, p) = v.split_once('=').ok_or_else(|| usage_err("--map takes DBD=DIR"))?;
                a.maps.push((d.to_string(), p.into()));
            }
            "--lib" => a.libs.push(val()?.into()),
            "--at" => a.at = Some(val()?.parse().map_err(|_| usage_err("--at takes a version number"))?),
            "--online" => a.online = true,
            "--link" => a.link = true,
            "--no-backup" => a.no_backup = true,
            "--json" => a.json = true,
            "--ascii" => a.ascii = true,
            "--show-keys" => a.show_keys = true,
            "--reset" => a.reset = true,
            "--allow-remote-unauthenticated" => a.allow_remote_unauthenticated = true,
            "--tcp-admin" => a.tcp_admin = true,
            "--pitr-dir" => a.pitr_dir = Some(val()?.into()),
            "--max-connections" => a.max_connections = Some(val()?.parse().ok().filter(|n| *n >= 1).ok_or("--max-connections takes a number, 1 or more")?),
            "--remove-bad-paths" => a.remove_bad_paths = true,
            "--dry-run" => a.dry_run = true,
            "--out" => a.out = Some(val()?.into()),
            "--force" => a.force = true,
            "--in" => a.input = Some(val()?.into()),
            "--backup" => a.backup = Some(val()?.into()),
            "--dbd" => a.dbd = Some(val()?),
            "--listen" => a.listen = Some(val()?),
            "--local" => a.local = Some(PathBuf::from(val()?)),
            "--local-allow-uid" => {
                let v = val()?;
                a.local_allow.push(v.parse().map_err(|_| usage_err(format!("--local-allow-uid {v}: a user id")))?);
            }
            "--local-group" => {
                let v = val()?;
                a.local_group = Some(v.parse().map_err(|_| usage_err(format!("--local-group {v}: a group id")))?);
            }
            "--randomizer" => {
                let v = val()?;
                let (n, l) = v.split_once('=').ok_or_else(|| usage_err(format!("--randomizer {v}: NAME=LIBRARY")))?;
                a.randomizers.push((n.to_string(), PathBuf::from(l)));
            }
            "--server" => a.server = Some(val()?),
            "--schema" => a.schema = Some(val()?.into()),
            "--environment" => a.environment = Some(val()?),
            "--audit" => a.audit = Some(val()?.into()),
            "--from" => a.from = Some(val()?.into()),
            "--format" => a.format = Some(val()?),
            "--chunk" => a.chunk = Some(val()?.parse().ok().filter(|n| *n >= 1).ok_or_else(|| usage_err("--chunk takes a number of segments, 1 or more"))?),
            "--sorted" => a.sorted = Some(true),
            "--unsorted" => a.sorted = Some(false),
            "--replace" => a.replace = true,
            "--allow-empty" => a.allow_empty = true,
            "--key-order" => match val()?.as_str() {
                "ebcdic" => a.key_order = true,
                other => return Err(usage_err(format!("--key-order {other:?}: the one value is ebcdic"))),
            },
            "--accept-incomplete" => a.accept_incomplete = true,
            "--verify-only" => a.verify_only = true,
            "--after" => a.after = Some(val()?.parse().map_err(|_| usage_err("--after takes a source time (a non-negative integer)"))?),
            "--lrecl" => a.lrecl = Some(val()?.parse().map_err(|_| usage_err("--lrecl takes a number"))?),
            "--overflow" => a.overflow = Some(val()?.into()),
            "--overflow-lrecl" => a.overflow_lrecl = Some(val()?.parse().map_err(|_| usage_err("--overflow-lrecl takes a number"))?),
            "--cache-mb" => {
                a.cache_mb =
                    Some(val()?.parse().ok().filter(|m| (1..=1 << 20).contains(m)).ok_or_else(|| usage_err("--cache-mb takes a number of MiB from 1"))?)
            }
            "--lock-wait" => a.lock_wait = Some(val()?.parse().map_err(|_| usage_err("--lock-wait takes milliseconds"))?),
            "--customers" => a.customers = Some(val()?.parse().map_err(|_| usage_err("--customers takes a number"))?),
            "--days" => a.days = Some(val()?.parse().map_err(|_| usage_err("--days takes a number"))?),
            "--seed" => a.seed = Some(val()?.parse().map_err(|_| usage_err("--seed takes a number"))?),
            _ => return Err(usage_err(format!("unknown argument {flag}"))),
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
            "--native-socket" if socket.is_none() => socket = Some(args.next().ok_or_else(|| usage_err("--native-socket needs a path"))?),
            "--status" if !status => status = true,
            "--id" if id.is_none() => {
                let v = args.next().ok_or_else(|| usage_err("--id needs a job id"))?;
                if !v.parse::<u64>().is_ok_and(|n| n > 0) {
                    return Err(usage_err("--id needs a positive decimal integer"));
                }
                id = Some(v.as_str());
            }
            _ => return Err(usage_err(format!("unexpected argument {arg}"))),
        }
    }
    if id.is_some() && !status {
        return Err(usage_err("--id requires --status"));
    }
    let path = Path::new(socket.ok_or_else(|| usage_err("--native-socket is required"))?);
    let mut client = crate::admin::Client::connect(path)?;
    let method = [("method", if status { "GET" } else { "POST" })];
    let with_id = [method[0], ("id", id.unwrap_or_default())];
    let report = client.call(crate::admin::REORG, "", if id.is_some() { &with_id } else { &method }, &[])?;
    writeln!(out, "{report}").map_err(|e| e.to_string())?;
    Ok(if report["state"] == "failed" { 1 } else { 0 })
}

#[cfg(not(unix))]
fn reorg(_: &[String], _: &mut dyn Write) -> Result<i32, String> {
    Err("reorg needs a native Unix socket; use the admin API on this platform".into())
}

fn need<T: Clone>(v: &Option<T>, what: &str) -> Result<T, String> {
    v.clone().ok_or_else(|| usage_err(format!("{what} is required")))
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
            let left = store_files(&d);
            if !left.is_empty() {
                return Err(refused_err(format!(
                    "{}: not a store: CURRENT is missing, but the directory holds a store's files ({}). Keep the directory and restore from a backup; nothing was created",
                    d.display(),
                    left.join(", ")
                )));
            }
            let what = if d.exists() { "holds no store" } else { "does not exist" };
            return Err(refused_err(format!("{}: not a store (the directory {what}); nothing was created", d.display())));
        }
    }
    Ok(())
}

/// Up to five files of `dir` that only a store holds, by name.
fn store_files(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| {
            n == "CLOSED" || n.starts_with("MANIFEST-") || (n.starts_with("wal-") && n.ends_with(".log")) || (n.starts_with("t-") && n.ends_with(".sst"))
        })
        .collect();
    v.sort();
    v.truncate(5);
    v
}

/// A store that could not be opened; a directory that could not be made says so.
pub(crate) fn open_failed(store: &Path, e: impl std::fmt::Display) -> String {
    if store.exists() {
        format!("{}: {e}", store.display())
    } else {
        format!("{}: the directory does not exist and could not be created: {e}", store.display())
    }
}

fn open_system(a: &Args, store: &Path, maps: &[(String, PathBuf)], libs: &[PathBuf]) -> Result<System, String> {
    for tree in std::iter::once(store).chain(maps.iter().map(|(_, p)| p.as_path())) {
        backup::refuse_loss_of_tree(tree).map_err(refused_err)?;
    }
    open_system_on(OsVfs::arc(), std::sync::Arc::new(SystemClock), store, maps, libs, &modules(a)?)
}

/// The system of a command that only looks: opened through a file system that cannot write.
fn look_system(a: &Args, store: &Path, maps: &[(String, PathBuf)], libs: &[PathBuf]) -> Result<System, String> {
    open_system_on(ReadView::arc(OsVfs::arc()), look_clock(), store, maps, libs, &modules(a)?)
}

/// The randomizing modules of a command: the environment's, then the command line's (a later
/// one of a name wins), as `oliviadb-dlirun` takes them.
fn modules(a: &Args) -> Result<Vec<(String, PathBuf)>, String> {
    let mut v = oliviadb_dli_serve::rmlib::from_env().map_err(refused_err)?;
    v.extend(a.randomizers.iter().cloned());
    Ok(v)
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
    randomizers: &[(String, PathBuf)],
) -> Result<System, String> {
    for l in libs {
        must_exist(l)?;
    }
    let mut sys =
        System::open_with_clock(vfs, store.to_str().ok_or("path not UTF-8")?, oliviadb_dli::store_options(None), clock).map_err(|e| open_failed(store, e))?;
    for (name, lib) in randomizers {
        oliviadb_dli_serve::rmlib::register(&mut sys, name, lib).map_err(|e| refused_err(format!("--randomizer {name}: {e}")))?;
    }
    for l in libs {
        sys.load_library(l).map_err(|e| e.to_string())?;
    }
    for (d, p) in maps {
        sys.map_database(d, p.to_str().ok_or("path not UTF-8")?).map_err(|e| e.to_string())?;
    }
    // Open every mapped database's store, so its tree is checked too. A database that cannot
    // be opened by its DBD is for the command to report.
    for (d, _) in maps {
        sys.db_index(d).map_err(|e| e.to_string())?;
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
    let sys = look_system(a, &copies[0], &maps, &a.libs)?;
    Ok((sys, tmp))
}

fn charset(a: &Args) -> Charset {
    if a.ascii { Charset::Ascii } else { Charset::Ebcdic }
}

/// The options that take one value. Given twice, one of the two values would be dropped without a
/// word, so the command line is refused. `--map`, `--lib`, `--psb`, `--copybooks`, `--plural`,
/// `--rollback`, `--randomizer`, `--local-allow-uid` and codegen's `--dbd` repeat by design.
const SINGLE_VALUE: &[&str] = &[
    "--max-connections",
    "--key-order",
    "--pitr-dir",
    "--after",
    "--against",
    "--aggregate",
    "--api",
    "--as-of",
    "--at",
    "--audit",
    "--backup",
    "--ca",
    "--ca-file",
    "--cache-mb",
    "--chunk",
    "--concurrency",
    "--copybook-map",
    "--customers",
    "--days",
    "--dbd",
    "--dir",
    "--emit-json",
    "--environment",
    "--format",
    "--from",
    "--id",
    "--high-values",
    "--in",
    "--job",
    "--key-file",
    "--keys-from",
    "--kind",
    "--lang",
    "--listen",
    "--local",
    "--local-group",
    "--lock-wait",
    "--log",
    "--lrecl",
    "--min-examined",
    "--mode",
    "--name",
    "--native-socket",
    "--out",
    "--overflow",
    "--overflow-lrecl",
    "--package",
    "--page",
    "--parallel",
    "--part-records",
    "--path",
    "--port",
    "--profile",
    "--restored",
    "--resume",
    "--runtime",
    "--s3",
    "--s3-allow-http",
    "--s3-endpoint",
    "--s3-region",
    "--schema",
    "--sdk",
    "--seed",
    "--server",
    "--server-dir",
    "--store",
    "--target",
    "--timestamp-ms",
    "--to",
];

/// The first single-value option that `argv` gives a second time.
fn repeated_option(argv: &[String]) -> Option<&str> {
    let first = argv.first().map(String::as_str);
    let second = argv.get(1).map(String::as_str);
    let codegen = matches!(first, Some("codegen" | "schema" | "database"));
    let multi_profile = first == Some("codegen") || (matches!(first, Some("schema" | "database")) && second == Some("codegen"));
    let mut seen = std::collections::BTreeSet::new();
    argv.iter()
        .map(String::as_str)
        .filter(|a| SINGLE_VALUE.contains(a) && !(codegen && *a == "--dbd") && !(multi_profile && *a == "--profile"))
        .find(|a| !seen.insert(*a))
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

/// A backup, baseline or log named on the command line that is not there, or a directory without
/// its `marker` file, is refused (exit code `3`); any other failure to read it stays a failure.
fn holds(dir: &Path, marker: &str, what: &str) -> Result<(), String> {
    match std::fs::metadata(dir.join(marker)) {
        // A baseline keeps its trees in `0`, `1`, ...; its manifest is written when they are whole.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && marker == "BASE.json" && dir.join("0").is_dir() => Err(refused_err(format!(
            "{}: an incomplete {} (no {marker}: `pitr begin` did not finish); take a new one in another directory; nothing was created",
            dir.display(),
            what.trim_start_matches("a ")
        ))),
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {
            Err(refused_err(format!("{}: not {what} (it does not exist or has no {marker}); nothing was created", dir.display())))
        }
        _ => Ok(()),
    }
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
        return 2;
    };
    // `oliviadb --version` and `-V` (the first argument only: a later `-V` belongs to its command).
    if matches!(cmd.as_str(), "--version" | "-V") {
        let _ = writeln!(out, "oliviadb {}", oliviadb_core::build_info::LINE);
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
                2
            }
        };
    }
    if matches!(cmd.as_str(), "--help" | "-h" | "help") || argv[1..].iter().any(|a| a == "--help" || a == "-h") {
        let _ = writeln!(out, "{}", if matches!(cmd.as_str(), "--help" | "-h" | "help") { USAGE.to_string() } else { usage_for(argv) });
        return 0;
    }
    if let Some(option) = repeated_option(argv) {
        let _ = writeln!(err, "oliviadb {cmd}: {option} was given twice");
        return 2;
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
    } else if cmd == "codegen"
        && let Some(lang) = argv.get(1).and_then(|a| crate::codegen_dli::Lang::parse(a))
    {
        crate::codegen_dli::run(lang, &argv[2..], out)
    } else if cmd == "codegen" {
        crate::schema_cmd::run("schema", argv, out)
    } else if let Some(k) = kind {
        crate::schema_cmd::run(k, &argv[1..], out)
    } else {
        parse(cmd, &argv[1..]).inspect(show_keys).and_then(|a| match cmd.as_str() {
            "check" => check_reported(&a, out),
            "backup" => backup_cmd(&a, out),
            "restore" => restore_cmd(&a, out),
            "upgrade" => upgrade_cmd(&a, out),
            "extract" => extract(&a, out),
            "load" => load(&a, out, ingest),
            "apply" => apply(&a, out, ingest),
            "serve" => serve(&a, out),
            "demo" => demo(&a, out),
            "stats" | "status" | "unfreeze" => admin(cmd, &a, out),
            _ => Err(usage_err(format!("unknown command {cmd}\n{USAGE}"))),
        })
    };
    match r {
        Ok(code) => code,
        Err(e) => {
            if let Some(msg) = e.strip_prefix(USAGE_ERR_PREFIX) {
                let _ = writeln!(err, "oliviadb {cmd}: {msg}");
                2
            } else if let Some(msg) = e.strip_prefix(REFUSED_PREFIX) {
                let _ = writeln!(err, "oliviadb {cmd}: {}", module_hint(msg));
                3
            } else {
                let _ = writeln!(err, "oliviadb {cmd}: {}", module_hint(&e));
                1
            }
        }
    }
}

const ALLOW_HTTP: &str = "--s3-allow-http";

/// Separate flags from the ordinary backup commands: refuse unused arguments.
fn pitr(argv: &[String], out: &mut dyn Write) -> Result<i32, String> {
    use crate::pitr;
    use std::collections::BTreeMap;
    let (sub, args) = argv.split_first().ok_or_else(|| usage_err("pitr needs begin, archive, ship, restore, verify or end"))?;
    let needed: &[&str] = match sub.as_str() {
        "begin" => &["--out"],
        "archive" => &["--backup", "--out"],
        "ship" => &["--backup", "--out", "--at"],
        "fetch" => &["--backup", "--out", "--s3"],
        "restore" => &["--backup", "--log", "--out"],
        "check-archive" => &["--backup", "--log"],
        "verify" => &["--restored"],
        "end" => &["--backup"],
        _ => return Err(usage_err(format!("unknown pitr command {sub}"))),
    };
    let mut inv = pitr::Inventory::default();
    let mut values = BTreeMap::new();
    // The one switch without a value (no value starts with `--`).
    let allow_http = args.iter().any(|a| a == ALLOW_HTTP);
    if allow_http && !matches!(sub.as_str(), "ship" | "fetch") {
        return Err(usage_err(format!("{ALLOW_HTTP} is not a switch for pitr {sub}")));
    }
    let args: Vec<&String> = args.iter().filter(|a| *a != ALLOW_HTTP).collect();
    for arg in args.chunks(2) {
        let flag = arg[0].as_str();
        let v = arg.get(1).filter(|v| !v.starts_with("--")).ok_or_else(|| usage_err(format!("{flag} needs a value")))?;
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
            return Err(usage_err(format!("{flag} is not a switch for pitr {sub}")));
        }
        if flag == "--map" {
            let (n, p) = v.split_once('=').filter(|(n, p)| !n.is_empty() && !p.is_empty()).ok_or_else(|| usage_err("--map takes DBD=DIR"))?;
            inv.maps.push((n.to_string(), p.into()));
        } else if values.insert(flag, v.as_str()).is_some() {
            return Err(usage_err(format!("{flag} was given twice")));
        }
    }
    if !allow_http && values.get("--s3-endpoint").is_some_and(|e| crate::s3::plain_http_elsewhere(e)) {
        return Err(usage_err(format!("--s3-endpoint: plain http to another host sends the WAL archive in clear text; use https, or add {ALLOW_HTTP}")));
    }
    for flag in needed {
        if !values.contains_key(flag) {
            return Err(usage_err(format!("{flag} is required")));
        }
    }
    if let Some(b) = values.get("--backup") {
        holds(Path::new(b), "BASE.json", "a point-in-time baseline")?;
    }
    for flag in ["--restored", "--keys-from"] {
        if let Some(p) = values.get(flag) {
            must_exist(Path::new(p))?;
        }
    }
    if sub == "verify"
        && let Some(p) = values.get("--server-dir")
    {
        must_exist(Path::new(p))?;
    }
    if matches!(sub.as_str(), "restore" | "check-archive") {
        holds(Path::new(values["--log"]), ".", "a WAL archive")?;
    }
    if let Some(addr) = values.get("--server") {
        // The running DL/I server takes the baseline itself (it holds the stores).
        if values.contains_key("--server-dir") || values.contains_key("--store") || !inv.maps.is_empty() {
            return Err(usage_err("--server names a running `oliviadb serve`; it is not combined with --server-dir, --store or --map"));
        }
        let out_dir = std::path::absolute(values["--out"]).map_err(|e| e.to_string())?;
        let mut c = dli_server(addr)?;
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
                return Err(usage_err("--s3-endpoint and --s3-region need --s3"));
            }
            let at = values["--at"].parse().map_err(|_| usage_err("--at takes the unsigned version `POST /v1/admin/pitr/seal` answered"))?;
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
                (Some(v), None) => v.parse().map_err(|_| usage_err("--at takes an unsigned version"))?,
                (None, Some(t)) => pitr::timestamp_version(t.parse().map_err(|_| usage_err("--timestamp-ms takes Unix milliseconds"))?)?,
                _ => return Err(usage_err("give exactly one of --at and --timestamp-ms")),
            };
            if !pitr::baseline_is_listed(path("--backup"))? {
                eprintln!("oliviadb pitr restore: warning: this baseline was taken by 0.6.7 or earlier and lists no files: it cannot be verified fully");
            }
            let applied = match pitr::restore(path("--backup"), path("--log"), path("--out"), version, values.get("--keys-from").map(Path::new)) {
                Err(e) if e.starts_with(backup::REFUSED) => return Err(refused_err(e)),
                r => r?,
            };
            writeln!(out, "restored version {version}: {applied} WAL batches in {} ms", t0.elapsed().as_millis())
        }
        "check-archive" => {
            let (ships, pieces, bytes) = pitr::check_archive(path("--backup"), path("--log"))?;
            writeln!(out, "archive ok: {ships} ships, {pieces} pieces, {bytes} bytes read")
        }
        "verify" => match pitr::verify(path("--restored"), &inv) {
            Ok((v, rows)) => writeln!(out, "verified version {v}: {rows} records match the reference"),
            Err(m) if m.contains("differs from the reference") => {
                eprintln!("oliviadb pitr: {m}");
                return Ok(3);
            }
            Err(m) => return Err(m),
        },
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
    let sub = argv.first().ok_or_else(|| usage_err(format!("oliviadb layouts: list, show or copybook\n{USAGE}")))?.clone();
    let id = argv.get(1).filter(|s| !s.starts_with("--")).cloned();
    let a = parse("layouts", &argv[1 + id.is_some() as usize..])?;
    let opts =
        crate::layouts_cmd::Opts { from: a.from.as_deref(), out: a.out.as_deref().filter(|p| p.as_os_str() != "-"), json: a.json, at: a.at, force: a.force };
    let open = || -> Result<(System, Option<PathBuf>), String> {
        existing_stores(&a)?;
        if a.online { snapshot(&a).map(|(s, t)| (s, Some(t))) } else { Ok((look_system(&a, &need(&a.store, "--store")?, &a.maps, &a.libs)?, None)) }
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

/// Map `CheckReport::exit_code` (0 clean, 1 warnings, 2 errors) to the CLI exit-code table
/// (0 clean, 1 warnings, 3 check found errors).
fn check_cli_code(report_code: i32) -> i32 {
    if report_code == 2 { 3 } else { report_code }
}

/// `oliviadb check --server-dir DIR`: the trees, keys and format mark of a server's data directory.
fn check_server(a: &Args, dir: &Path, out: &mut dyn Write) -> Result<i32, String> {
    holds(dir, "memory", "a server's data directory")?;
    let rep = backup::check_server(dir, a.online)?;
    let text = if a.json { rep.to_json().canonical() + "\n" } else { rep.to_text() };
    out.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    Ok(check_cli_code(rep.exit_code()))
}

/// Set for this run what `--show-keys` asks for.
fn show_keys(a: &Args) {
    if a.show_keys {
        oliviadb_core::db::SHOW_KEYS.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// `check`; with `--json` a failure or a refusal is a JSON report too, with the same exit code
/// (OliviaDB/oliviadb#881).
fn check_reported(a: &Args, out: &mut dyn Write) -> Result<i32, String> {
    match check(a, out) {
        Err(e) if a.json && !e.starts_with(USAGE_ERR_PREFIX) => {
            let (code, message) = match e.strip_prefix(REFUSED_PREFIX) {
                Some(m) => (3, m),
                None => (1, e.as_str()),
            };
            let text = |s: &str| Json::Str(s.to_string());
            let finding =
                BTreeMap::from([("severity".to_string(), text("error")), ("code".to_string(), text("storage")), ("message".to_string(), text(message))]);
            let report = BTreeMap::from([
                ("result".to_string(), text("error")),
                ("exit_code".to_string(), Json::Int(code.into())),
                ("findings".to_string(), Json::Arr(vec![Json::Obj(finding)])),
            ]);
            writeln!(out, "{}", Json::Obj(report).canonical()).map_err(|e| e.to_string())?;
            Ok(code)
        }
        r => r,
    }
}

/// `oliviadb check --remove-bad-paths`: the one repair `check` makes. Without it, and with
/// `--dry-run`, nothing is written.
fn remove_bad_paths(a: &Args, out: &mut dyn Write) -> Result<i32, String> {
    if a.server_dir.is_some() || a.online || a.at.is_some() {
        return Err(usage_err(
            "--remove-bad-paths works on stopped DL/I stores: give --store DIR [--map DBD=DIR]... --lib DIR..., without --server-dir, --online or --at",
        ));
    }
    if a.dry_run && a.out.is_some() {
        return Err(usage_err("--dry-run writes nothing: give it or --out FILE, not both"));
    }
    if a.json {
        return Err(usage_err("--json is not a switch of --remove-bad-paths: its plan and report are text"));
    }
    if let Some(p) = &a.out
        && p.symlink_metadata().is_ok()
    {
        return Err(refused_err(format!("{} exists; give a new file name (nothing was removed)", p.display())));
    }
    let store = need(&a.store, "--store")?;
    existing_stores(a)?;
    for d in store_dirs(a)? {
        backup::refuse_loss_of_tree(&d).map_err(refused_err)?;
        if server_dir_of_tree(&d).is_some() {
            return Err(refused_err(format!("{}: a tree of a server's data directory, which holds no DL/I database", d.display())));
        }
        if of_ha_node(&d) {
            return Err(refused_err(format!(
                "{}: a store of a node of a high-availability pair: a change made beside replication would make the nodes differ, so nothing is removed here. Restore a backup on a single server, repair that, and set the pair up again from it",
                d.display()
            )));
        }
    }
    let to = match (&a.out, a.dry_run) {
        (Some(p), false) => Some(p),
        (None, false) => return Err(usage_err("--remove-bad-paths needs --out FILE, which keeps what is removed (or --dry-run)")),
        _ => None,
    };
    let mut sys = if a.dry_run { look_system(a, &store, &a.maps, &a.libs)? } else { open_system(a, &store, &a.maps, &a.libs)? };
    let oliviadb_dli::check::MisplacedScan { found, read, unread } = sys.scan_misplaced().map_err(|e| e.to_string())?;
    let say = |out: &mut dyn Write, t: String| writeln!(out, "{t}").map_err(|e| e.to_string());
    for m in &found {
        let what = if m.removable { "misplaced" } else { "left (a logical child or logical parent)" };
        // The key is data: shown only with --show-keys, as in every report of `check`.
        let key = oliviadb_core::db::key_text(|| wire_hex(&m.key));
        say(out, format!("{what}: database {} root {} segment {} ({} bytes) key {key}", m.database, m.root, m.segment, m.data.len()))?;
    }
    for u in &unread {
        say(out, format!("not read: database {}: {}", u.database, module_hint(&u.reason)))?;
    }
    // A module that did not write the store says the command is wrong: nothing is changed.
    let to = to.filter(|_| !unread.iter().any(|u| u.wrong_module));
    let removable = found.iter().filter(|m| m.removable).count();
    let scope = if unread.is_empty() { String::new() } else { format!(" (databases read: {read}; not read: {})", unread.len()) };
    if let Some(p) = to
        && removable > 0
    {
        save_removed(p, &found).map_err(|e| refused_err(format!("{}: {e}; nothing was removed", p.display())))?;
        let n = sys.remove_misplaced(&found).map_err(|e| e.to_string())?;
        say(out, format!("removed {n} segments; their keys and bytes are in {}{scope}", p.display()))?;
    } else {
        say(out, format!("{removable} segments can be removed{scope}; nothing was changed"))?;
    }
    if to.is_none() || removable == 0 {
        return Ok(if found.is_empty() && unread.is_empty() { 0 } else { check_cli_code(2) });
    }
    let mut rep = sys.check(u64::MAX, charset(a)).map_err(|e| e.to_string())?;
    hint_findings(&mut rep);
    out.write_all(rep.to_text().as_bytes()).map_err(|e| e.to_string())?;
    Ok(check_cli_code(rep.exit_code()))
}

/// The engine's message for a module that is not registered, with this command's way to give it.
fn module_hint(message: &str) -> String {
    if message.contains("randomizing module") && message.contains("is not registered") {
        format!("{message}; give it with --randomizer NAME=LIB or OLIVIADB_DLI_RANDOMIZERS")
    } else {
        message.to_string()
    }
}

fn hint_findings(rep: &mut oliviadb_dli::check::CheckReport) {
    for f in rep.findings.iter_mut().filter(|f| f.code == "database-unusable") {
        f.message = module_hint(&f.message);
    }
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
        return Err(usage_err("--dry-run and --out go with --remove-bad-paths"));
    }
    if let Some(dir) = server_dir(a)? {
        return check_server(a, &dir, out);
    }
    if let Some(dir) = a.store.as_deref().and_then(server_dir_of_tree) {
        return Err(usage_err(format!(
            "{} is a tree of the server's data directory {}: the DL/I check does not read it (it would report its data as unknown namespaces); use: oliviadb check --server-dir {} [--online]",
            a.store.as_ref().unwrap().display(),
            dir.display(),
            dir.display()
        )));
    }
    existing_stores(a)?;
    let (mut sys, tmp) =
        if a.online { snapshot(a).map(|(s, t)| (s, Some(t)))? } else { (look_system(a, &need(&a.store, "--store")?, &a.maps, &a.libs)?, None) };
    let rep = sys.check(a.at.unwrap_or(u64::MAX), charset(a)).map_err(|e| e.to_string());
    drop(sys);
    if let Some(t) = tmp {
        let _ = std::fs::remove_dir_all(t);
    }
    let mut rep = rep?;
    hint_findings(&mut rep);
    // An online check read a copy: the store itself is told what it found, for the next start.
    if a.online && a.at.is_none() {
        oliviadb_dli::check::note_findings(&need(&a.store, "--store")?, &rep);
    }
    let text = if a.json { rep.to_json().canonical() + "\n" } else { rep.to_text() };
    out.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    Ok(check_cli_code(rep.exit_code()))
}

/// `--server-dir` names a whole server's data directory: no `--store`, `--map` or `--lib` with it.
fn server_dir(a: &Args) -> Result<Option<PathBuf>, String> {
    match &a.server_dir {
        Some(_) if a.store.is_some() || !a.maps.is_empty() || !a.libs.is_empty() || !a.randomizers.is_empty() => {
            Err(usage_err("--server-dir names a server's whole data directory: give it without --store, --map or --lib, and without --randomizer"))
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
        holds(&dir, "memory", "a server's data directory")?;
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
    let dir = a.server_dir.clone().ok_or_else(|| usage_err("--server-dir is required"))?;
    if !dir.try_exists().map_err(|e| format!("{}: {e}", dir.display()))? {
        return Err(refused_err(format!("{}: the directory does not exist", dir.display())));
    }
    match (&a.backup, a.no_backup) {
        (Some(_), true) => Err(usage_err("--backup and --no-backup exclude each other")),
        (None, false) => Err(usage_err(
            "give --backup DIR (where the backup of the old directory goes), or --no-backup if you back up yourself (dangerous: the earlier version cannot read the upgraded directory)",
        )),
        (b, skip) => crate::upgrade::run(&dir, b.as_deref(), skip, out),
    }
}

/// The exit code of a restore that wrote its destinations: 5 when `--accept-incomplete` restored
/// something that differs from what was backed up (OliviaDB/oliviadb#1019).
/// The `bad-path-key` entries of each database a check found.
fn bad_entries(rep: &oliviadb_dli::check::CheckReport) -> std::collections::BTreeMap<String, usize> {
    let mut n = std::collections::BTreeMap::new();
    for f in rep.findings.iter().filter(|f| f.code == "bad-path-key") {
        *n.entry(f.database.clone().unwrap_or_default()).or_insert(0) += 1;
    }
    n
}

fn restored_code(r: &backup::RestoreInfo) -> i32 {
    if r.incomplete { 5 } else { 0 }
}

fn warn_restore(r: &backup::RestoreInfo) {
    for w in &r.warnings {
        eprintln!("oliviadb restore: warning: {w}");
    }
}

/// `oliviadb restore --verify-only`: exit 0 when every file is as the backup wrote it, 3 when
/// not, or when the backup is too old to tell without restoring it.
fn verify_backup(dir: &std::path::Path, out: &mut dyn Write) -> Result<i32, String> {
    must_exist(dir)?;
    let m = backup::read_manifest(dir)?;
    let problems = backup::verify_files(dir, &m)?;
    if !m.problems.is_empty() {
        return Err(refused_err(format!("{}: the backup's own check found problems: {}", backup::REFUSED, m.problems.join("; "))));
    }
    match (&m.files, problems) {
        (Some(files), Some(p)) if p.is_empty() => {
            writeln!(out, "verified: {} files as the backup wrote them", files.len()).map_err(|e| e.to_string())?;
            Ok(0)
        }
        (_, Some(p)) => Err(refused_err(format!("{}: {}", backup::REFUSED, p.join("; ")))),
        (_, None) => Err(refused_err("this backup was made by 0.6.7 or earlier and lists no files: it can only be verified by restoring it")),
    }
}

/// Whether the store's catalog names a DL/I database. False for a store that cannot be read
/// here (a restore has succeeded by then).
fn holds_dli(store: &Path) -> bool {
    let prefix = [&oliviadb_dli::system::CATALOG_NS[..], b"dbd:"].concat();
    let found = || -> Option<bool> {
        let sys = open_system_on(ReadView::arc(OsVfs::arc()), look_clock(), store, &[], &[], &[]).ok()?;
        let mut it = sys.db.iter(u64::MAX);
        it.seek(&prefix).ok()?;
        Some(it.valid() && it.key().starts_with(&prefix))
    };
    found().unwrap_or(false)
}

fn restore_cmd(a: &Args, out: &mut dyn Write) -> Result<i32, String> {
    // Somebody who names a library with `--verify-only` expects the DL/I databases checked.
    if a.verify_only && (a.ascii || !a.libs.is_empty() || !a.randomizers.is_empty()) {
        return Err(usage_err("--verify-only reads the backup's files against its manifest and checks no database: give it without --lib and --ascii"));
    }
    // `--ascii` says how the restored databases of `--lib` are read; alone it does nothing.
    if a.ascii && a.libs.is_empty() {
        return Err(usage_err("--ascii goes with --lib"));
    }
    if !a.randomizers.is_empty() && a.libs.is_empty() {
        return Err(usage_err("--randomizer goes with --lib"));
    }
    if let Some(dir) = server_dir(a)? {
        let b = need(&a.backup, "--backup")?;
        if a.verify_only {
            return verify_backup(&b, out);
        }
        holds(&b, "BACKUP.json", "a complete backup")?;
        let (r, keys) = match backup::restore_server_with(&b, &dir, a.at, a.accept_incomplete) {
            Err(e) if e.starts_with(backup::REFUSED) => return Err(refused_err(e)),
            r => r?,
        };
        warn_restore(&r);
        for (d, dropped) in &r.stores {
            writeln!(out, "restored {} at version {} ({dropped} newer versions left out)", d.display(), r.version).map_err(|e| e.to_string())?;
        }
        writeln!(out, "restored {} key files and the master key into {}", keys, dir.display()).map_err(|e| e.to_string())?;
        if let Some((d, _)) = r.stores.iter().find(|(d, _)| holds_dli(d)) {
            writeln!(out, "DL/I databases not checked: run oliviadb check --store {} with --lib", d.display()).map_err(|e| e.to_string())?;
        }
        return Ok(restored_code(&r));
    }
    let b = need(&a.backup, "--backup")?;
    if a.verify_only {
        return verify_backup(&b, out);
    }
    holds(&b, "BACKUP.json", "a complete backup")?;
    let dirs = store_dirs(a)?;
    let r = match backup::restore_with(&b, &dirs, a.at, a.accept_incomplete) {
        Err(e) if e.starts_with(backup::REFUSED) => return Err(refused_err(e)),
        r => r?,
    };
    warn_restore(&r);
    for (d, dropped) in &r.stores {
        writeln!(out, "restored {} at version {} ({dropped} newer versions left out)", d.display(), r.version).map_err(|e| e.to_string())?;
    }
    mark_memory(&b, &dirs, out)?;
    if a.libs.is_empty() {
        // Nothing here read the DL/I data: it is said, so that exit 0 is not taken for it.
        if !a.maps.is_empty() || holds_dli(&dirs[0]) {
            writeln!(out, "DL/I databases not checked: give --lib").map_err(|e| e.to_string())?;
        }
        return Ok(restored_code(&r));
    }
    // Verify: the integrity check, then every database's JSON export equal to the backup's
    // at the restored version.
    let mut sys = look_system(a, &dirs[0], &a.maps, &a.libs)?;
    let mut rep = sys.check(u64::MAX, charset(a)).map_err(|e| e.to_string())?;
    hint_findings(&mut rep);
    out.write_all(rep.to_text().as_bytes()).map_err(|e| e.to_string())?;
    // A database that was not read was not verified: the backup having the same finding says
    // nothing about its data.
    let unread: Vec<&str> = rep.findings.iter().filter(|f| f.code == "database-unusable").filter_map(|f| f.database.as_deref()).collect();
    if !unread.is_empty() {
        writeln!(out, "restored, and not verified: database {} was not read", unread.join(", ")).map_err(|e| e.to_string())?;
        return Ok(3);
    }
    let m = backup::read_manifest(&b)?;
    let copies: Vec<PathBuf> = m.stores.iter().map(|s| b.join(&s.0)).collect();
    let maps: Vec<(String, PathBuf)> = a.maps.iter().map(|(d, p)| (d.clone(), copies[dirs.iter().position(|x| x == p).unwrap()].clone())).collect();
    let mut orig = look_system(a, &copies[0], &maps, &a.libs)?;
    // A restore of data that was damaged when it was backed up worked: it is told from one
    // that did not by the backup having the same findings.
    let damaged = rep.exit_code() != 0;
    if damaged {
        let found = |r: &oliviadb_dli::check::CheckReport| {
            let mut f: Vec<_> = r.findings.iter().map(|f| (f.code, f.database.clone(), f.key.clone())).collect();
            f.sort();
            f
        };
        let before = orig.check(r.version, charset(a)).map_err(|e| e.to_string())?;
        if rep.exit_code() != 2 || found(&before) != found(&rep) {
            return Ok(check_cli_code(rep.exit_code()));
        }
    }
    let names: Vec<String> = rep.databases.iter().map(|d| d.name.clone()).collect();
    let unreadable = bad_entries(&rep);
    for n in names {
        // An export reads every segment and stops at a damaged one; the findings above are
        // what such a database is compared by.
        if unreadable.contains_key(&n) {
            writeln!(out, "database {n}: not exported (damaged); compared with the backup by the check's findings").map_err(|e| e.to_string())?;
            continue;
        }
        let (mut x, mut y) = (vec![], vec![]);
        orig.export_json(&n, r.version, &mut x).map_err(|e| e.to_string())?;
        sys.export_json(&n, u64::MAX, &mut y).map_err(|e| e.to_string())?;
        if x != y {
            writeln!(out, "database {n}: the restored export differs from the backup's at version {}", r.version).map_err(|e| e.to_string())?;
            return Ok(3);
        }
        writeln!(out, "database {n}: export equal to the backup's ({} bytes)", x.len()).map_err(|e| e.to_string())?;
    }
    if damaged {
        for (db, n) in bad_entries(&rep) {
            writeln!(
                out,
                "restored, and database {db} holds {n} damaged entries (bad-path-key), as the backup does: see `oliviadb check --remove-bad-paths` and docs/runbooks/incidents.md, \"A DL/I database damaged by a path insert\""
            )
            .map_err(|e| e.to_string())?;
        }
        if rep.findings.iter().any(|f| f.severity == oliviadb_dli::check::Severity::Error && f.code != "bad-path-key") {
            writeln!(out, "restored, and the data has the other errors above, as the backup does").map_err(|e| e.to_string())?;
        }
        return Ok(5);
    }
    Ok(restored_code(&r))
}

/// A tree restored into a server's memory directory gets the format mark the backup holds,
/// unless the directory has one: without it the server takes the data for an earlier
/// version's. The list of trees stays the operator's step, taken once the keys are there.
fn mark_memory(backup: &Path, dirs: &[PathBuf], out: &mut dyn Write) -> Result<(), String> {
    for memory in dirs.iter().filter_map(|d| backup::server_memory(d)) {
        let (from, to) = (backup.join(backup::FORMAT_FILE), memory.join(backup::FORMAT_FILE));
        if from.is_file() && !to.exists() {
            std::fs::copy(&from, &to)
                // Windows flushes only a handle opened for writing.
                .and_then(|_| std::fs::OpenOptions::new().read(true).write(cfg!(windows)).open(&to)?.sync_all())
                .map_err(|e| format!("{}: {e}", to.display()))?;
            writeln!(out, "wrote the format mark {}", to.display()).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn extract(a: &Args, out: &mut dyn Write) -> Result<i32, String> {
    let dbd = need(&a.dbd, "--dbd")?;
    existing_stores(a)?;
    let (mut sys, tmp) =
        if a.online { snapshot(a).map(|(s, t)| (s, Some(t)))? } else { (look_system(a, &need(&a.store, "--store")?, &a.maps, &a.libs)?, None) };
    // Refuse a missing randomizing module, unknown DBD or wrong placement before creating
    // `--out FILE`, with exit 3 (matching `check`, `load` and `restore --lib`).
    let open = sys.refuse_wrong_placement().and_then(|()| sys.store(&dbd).map(|_| ())).map_err(|e| match e {
        oliviadb_dli::Error::Invalid(m) | oliviadb_dli::Error::Engine(oliviadb_core::Error::Invalid(m)) => refused_err(m),
        e => e.to_string(),
    });
    // `--out -` is standard output, as without --out.
    let r = match open {
        Err(e) => Err(e),
        Ok(()) => match a.out.as_ref().filter(|p| p.as_os_str() != "-") {
            Some(p) => {
                let f = oliviadb_core::vfs::private_file().create(true).write(true).truncate(true).open(p).map_err(|e| format!("{}: {e}", p.display()))?;
                let mut w = std::io::BufWriter::new(f);
                let n = sys.extract_text(&dbd, a.at.unwrap_or(u64::MAX), &mut w).map_err(|e| e.to_string());
                w.flush().map_err(|e| e.to_string())?;
                n
            }
            None => sys.extract_text(&dbd, a.at.unwrap_or(u64::MAX), out).map_err(|e| e.to_string()),
        },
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
/// input) exits 3, "refused by a check"; a failure of the store or the files exits 1; bad usage exits 2.
fn load(a: &Args, out: &mut dyn Write, ingest: &oliviadb_dli::ingest::Ingest) -> Result<i32, String> {
    match load_run(a, out, ingest) {
        Err(LoadErr::Refused(m)) => Err(refused_err(m)),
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
    check_format_flags(a)?;
    // The input files are looked at before the store is opened: opening creates the store
    // directory, and a load that cannot read its input must leave nothing behind
    // (OliviaDB/oliviadb#290).
    for p in [a.input.as_ref(), a.overflow.as_ref()].into_iter().flatten() {
        std::fs::metadata(p).map_err(|e| crate::cli::path_err(p, e))?;
    }
    if a.key_order && !a.ascii {
        return Err(LoadErr::Other(usage_err("--key-order ebcdic needs --ascii: EBCDIC data is in that order as it is")));
    }
    if a.key_order && a.replace {
        return Err(LoadErr::Other(usage_err("--key-order ebcdic is chosen on an empty database: not with --replace")));
    }
    let mut sys = open_system(a, &need(&a.store, "--store")?, &a.maps, &a.libs)?;
    sys.refuse_wrong_placement()?;
    let rt = if a.ascii { Runtime::ASCII_BE } else { Runtime::EBCDIC };
    match a.format.as_deref() {
        None | Some("text") => {}
        Some(f) => return load_format(a, f, &mut sys, rt, out, ingest),
    }
    if a.replace {
        // The whole input replaces what the store holds, all or nothing (docs/operations.md).
        if a.chunk.is_some() || a.sorted.is_some() {
            return Err(LoadErr::Other(usage_err("--replace reads the whole input as one commit: it takes no --chunk, --sorted or --unsorted")));
        }
        let started = std::time::Instant::now();
        let (dbd, n) = match &a.input {
            Some(p) => {
                sys.replace_text(std::io::BufReader::with_capacity(1 << 20, std::fs::File::open(p).map_err(|e| crate::cli::path_err(p, e))?), rt, a.allow_empty)
            }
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
    let inp: Box<dyn std::io::BufRead> = match &a.input {
        Some(p) => Box::new(std::io::BufReader::with_capacity(1 << 20, std::fs::File::open(p).map_err(|e| crate::cli::path_err(p, e))?)),
        None => Box::new(std::io::stdin().lock()),
    };
    let (dbd, n, stats) = if a.key_order { sys.load_text_ebcdic_order(inp, rt, &opts) } else { sys.load_text_with(inp, rt, &opts) }?;
    if a.key_order {
        report_key_order(&sys, &dbd, out)?;
    }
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

/// What `--key-order ebcdic` set: the character positions of every key, and the keys where
/// that rests on a default or an overlap (docs/mainframe/target.md, "Key order").
fn report_key_order(sys: &System, dbd: &str, out: &mut dyn Write) -> Result<(), String> {
    let d = sys.dbd(dbd).ok_or_else(|| format!("no DBD {dbd}"))?;
    let r = oliviadb_dli::keyorder::KeyOrder::from_dbd(&d).report(&d);
    writeln!(out, "{dbd}: keys in EBCDIC order (code page 037)").map_err(|e| e.to_string())?;
    for k in &r.keys {
        writeln!(out, "  {k}").map_err(|e| e.to_string())?;
    }
    for k in &r.by_default {
        writeln!(out, "  {k}: its FIELD has no TYPE=, so it is taken as characters (TYPE=C)").map_err(|e| e.to_string())?;
    }
    for k in &r.overlapped {
        writeln!(out, "  {k}: fields of another type lie in it; their bytes keep their order").map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// `--chunk` bounds the memory of the text format's reader. The readers of source system
/// formats (`--format F`) take the whole file as one buffer (`LoadInput::data`), so they cannot
/// honour it: refuse it rather than accept it and hold the whole file (docs/operations.md,
/// "Loading").
fn check_chunk(a: &Args) -> Result<(), String> {
    match (a.format.as_deref(), a.chunk) {
        (Some(f), Some(_)) if f != "text" => Err(usage_err(format!(
            "--chunk applies to --format text only: --format {f} reads the whole input file into memory (and takes no --chunk); \
             split the input, or load a database that fits in memory"
        ))),
        _ => Ok(()),
    }
}

/// Options of `load` that the chosen format does not use are refused, never dropped.
/// (`--sorted` and `--unsorted` go to the reader, which uses or refuses them.)
fn check_format_flags(a: &Args) -> Result<(), String> {
    if matches!(a.format.as_deref(), None | Some("text")) {
        // A text extract names its database and lays out its own records.
        if a.dbd.is_some() || a.lrecl.is_some() || a.overflow.is_some() || a.overflow_lrecl.is_some() {
            return Err(usage_err("--dbd, --lrecl, --overflow and --overflow-lrecl need --format F: a text extract names its database and its records itself"));
        }
        if a.allow_empty && !a.replace {
            return Err(usage_err("--allow-empty applies to --replace only"));
        }
        return Ok(());
    }
    if a.format.as_deref() != Some("ims-unload") {
        // A reader of a source system's format replaces the database's contents, with or without
        // --replace; emptying a database that holds segments takes both flags.
        if a.allow_empty && !a.replace {
            return Err(usage_err("--allow-empty applies to --replace only"));
        }
        return Ok(());
    }
    if a.replace || a.allow_empty {
        return Err(usage_err("--replace and --allow-empty apply to --format text only: load --format ims-unload into an empty store"));
    }
    if a.lrecl.is_some() || a.overflow.is_some() || a.overflow_lrecl.is_some() {
        return Err(usage_err("--lrecl, --overflow and --overflow-lrecl do not apply to --format ims-unload: the file describes its own records"));
    }
    Ok(())
}

/// `oliviadb load --format F`: a source system's unload or data set, read by the build's reader
/// of format F (`oliviadb_dli::ingest`; the open build has none, `oliviadb-migrate` the IMS ones).
fn load_format(a: &Args, format: &str, sys: &mut System, rt: Runtime, out: &mut dyn Write, ingest: &oliviadb_dli::ingest::Ingest) -> Result<i32, LoadErr> {
    let reader = match ingest.unload(Some(format)) {
        Ok(r) => r,
        // An unknown name on the command line: wrong usage.
        Err(e) => {
            eprintln!("oliviadb load: --format {format}: {e} (text is always read)");
            return Ok(2);
        }
    };
    let dbd = need(&a.dbd, "--dbd")?;
    let read = |p: &Path| std::fs::read(p).map_err(|e| crate::cli::path_err(p, e));
    let input = read(&need(&a.input, "--in")?)?;
    let overflow = match &a.overflow {
        Some(p) => Some(read(p)?),
        None => None,
    };
    let li = oliviadb_dli::ingest::LoadInput {
        data: &input,
        lrecl: a.lrecl,
        overflow: overflow.as_deref(),
        overflow_lrecl: a.overflow_lrecl,
        allow_empty: a.replace && a.allow_empty,
    };
    if a.key_order {
        sys.keep_ebcdic_order(&dbd).map_err(|e| LoadErr::Refused(e.to_string()))?;
        report_key_order(sys, &dbd, out)?;
    }
    let got = reader.load_with(sys, &dbd, &li, rt, a.sorted).map_err(|e| match LoadErr::from(e) {
        // --replace is the text format's: do not advise what this command refuses.
        LoadErr::Refused(m) => LoadErr::Refused(m.replace("use --replace to replace the contents", "load into an empty store")),
        other => other,
    })?;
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
    let data = std::fs::read(&input).map_err(|e| crate::cli::path_err(&input, e))?;
    let reader = ingest.log(format).map_err(|e| e.to_string())?;
    if a.after.is_some() && reader.name() != "ims-changes" {
        return Err(usage_err(format!("--after is read by the ims-changes format only, not {}", reader.name())));
    }
    let mut sys = open_system(a, &need(&a.store, "--store")?, &a.maps, &a.libs)?;
    sys.refuse_wrong_placement().map_err(|e| refused_err(e.to_string()))?;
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

/// Whether `--listen` names a port: `HOST:PORT` or `[IPV6]:PORT`.
fn has_port(listen: &str) -> bool {
    listen.rsplit_once(':').is_some_and(|(host, port)| port.parse::<u16>().is_ok() && (!host.contains(':') || host.ends_with(']')))
}

fn serve(a: &Args, out: &mut dyn Write) -> Result<i32, String> {
    let mut cfg = server::Config::new(need(&a.store, "--store")?);
    // What the command line itself says wrong comes before what the files say.
    if a.local.is_none() && (!a.local_allow.is_empty() || a.local_group.is_some()) {
        return Err(usage_err("--local-allow-uid and --local-group go with --local"));
    }
    if a.schema.is_none() && (a.environment.is_some() || a.audit.is_some()) {
        return Err(usage_err("--environment and --audit go with --schema"));
    }
    for p in a.libs.iter().chain(a.schema.iter()).chain(a.randomizers.iter().map(|r| &r.1)) {
        must_exist(p)?;
    }
    cfg.libs = a.libs.clone();
    cfg.maps = a.maps.clone();
    if let Some(l) = &a.listen {
        if !has_port(l) {
            return Err(usage_err(format!("--listen {l}: ADDR:PORT is needed, for example --listen 127.0.0.1:7000 (port 0: one the system picks)")));
        }
        cfg.listen = l.clone();
    }
    cfg.allow_remote_unauthenticated = a.allow_remote_unauthenticated;
    cfg.tcp_admin = a.tcp_admin;
    cfg.pitr_dir = a.pitr_dir.clone();
    if a.tcp_admin {
        eprintln!(
            "oliviadb serve: --tcp-admin: unfreeze, pitr begin and a reset of the statistics are taken over TCP from anyone who can connect; this option goes away in 0.8.0, use --local SOCKET and `--server unix:SOCKET`"
        );
    }
    if let Some(n) = a.max_connections {
        cfg.max_connections = n;
    }
    // With --local, TCP only where it is asked for: the TCP protocol has no authentication.
    cfg.tcp = a.local.is_none() || a.listen.is_some();
    cfg.local = a.local.clone();
    cfg.local_allow = a.local_allow.clone();
    cfg.local_group = a.local_group;
    cfg.randomizers = a.randomizers.clone();
    if a.ascii {
        cfg.runtime = Runtime::ASCII_BE;
    }
    cfg.cache_bytes = a.cache_mb.map(|m| m << 20);
    if let Some(w) = a.lock_wait {
        cfg.lock_wait = std::time::Duration::from_millis(w);
    }
    if let Some(f) = &a.schema {
        cfg.schema = Some(oliviadb_schema::load_file(f)?);
    }
    cfg.staging = match a.environment.as_deref() {
        None | Some("production") => false,
        Some("staging") => true,
        Some(o) => return Err(usage_err(format!("--environment {o}: production or staging"))),
    };
    cfg.audit = a.audit.clone();
    for tree in std::iter::once(&cfg.store).chain(cfg.maps.iter().map(|(_, p)| p)) {
        backup::refuse_loss_of_tree(tree).map_err(refused_err)?;
    }
    // Held back before any thread starts, so that one thread takes them below.
    #[cfg(unix)]
    let stop = block_stop_signals()?;
    for d in std::iter::once(&cfg.store).chain(cfg.maps.iter().map(|m| &m.1)) {
        if let Some(w) = oliviadb_core::vfs::open_to_others(d) {
            eprintln!("oliviadb serve: WARNING: {w}");
        }
    }
    // An address the server does not listen on is a refusal: nothing was opened.
    let s = server::start(&cfg).map_err(|e| if e.starts_with("--listen ") { refused_err(e) } else { e })?;
    let tcp = if cfg.tcp { format!("listening on {}", s.addr) } else { "no TCP listener".into() };
    let local = a.local.as_ref().map_or(String::new(), |p| format!("; local calls on {}", p.display()));
    writeln!(out, "oliviadb serve: opened in {} ms; {tcp} (instance {}){local}", s.open_millis, s.instance).map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        let mut signal = 0;
        // SAFETY: `stop` is an initialised set and `signal` a place for one signal number.
        if unsafe { libc::sigwait(&stop, &mut signal) } == 0 {
            end_in_bounded_time(stop);
            // An orderly stop (OliviaDB/oliviadb#960): the call in work ends, no other starts,
            // and the record of each store is written. A unit of work that is not committed is
            // not: it was never in a store.
            s.with_system(|sys| {
                let code = match sys.record_close() {
                    Ok(()) => 0,
                    Err(e) => {
                        eprintln!("oliviadb serve: the record of this stop was not written: {e}");
                        1
                    }
                };
                std::process::exit(code)
            });
        }
    }
    loop {
        std::thread::park();
    }
}

/// How long a stop waits for the calls in work before the process ends without its record.
#[cfg(unix)]
const STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// After the first stop signal: a second one, or [`STOP_WAIT`], ends the process (the locks and
/// the stores are then free as after a kill, and the next open recovers).
#[cfg(unix)]
fn end_in_bounded_time(stop: libc::sigset_t) {
    std::thread::spawn(move || {
        let mut signal = 0;
        // SAFETY: as in `serve`.
        if unsafe { libc::sigwait(&stop, &mut signal) } == 0 {
            eprintln!("oliviadb serve: second signal: exiting at once");
            std::process::exit(1);
        }
    });
    std::thread::spawn(|| {
        std::thread::sleep(STOP_WAIT);
        eprintln!("oliviadb serve: a call did not end in {} s: exiting without the record of this stop", STOP_WAIT.as_secs());
        std::process::exit(1);
    });
}

/// Block SIGTERM and SIGINT in this thread and every thread made after it.
#[cfg(unix)]
fn block_stop_signals() -> Result<libc::sigset_t, String> {
    // SAFETY: the set is initialised by sigemptyset before it is read.
    unsafe {
        let mut set = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGTERM);
        libc::sigaddset(&mut set, libc::SIGINT);
        match libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut()) {
            0 => Ok(set),
            e => Err(format!("cannot block the stop signals: {}", std::io::Error::from_raw_os_error(e))),
        }
    }
}

/// The `--server` of an operator's command: `HOST:PORT` of `oliviadb serve`, or `unix:SOCKET`,
/// its local socket.
fn dli_server(addr: &str) -> Result<Client, String> {
    match addr.strip_prefix("unix:") {
        #[cfg(unix)]
        Some(path) => Client::connect_local(Path::new(path), crate::client::LocalMode::Wake).map_err(|e| e.to_string()),
        #[cfg(not(unix))]
        Some(_) => Err("--server unix: there is no Unix socket on this system; give HOST:PORT".into()),
        None => Client::connect(addr).map_err(|e| e.to_string()),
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
        return Err(usage_err(hint(format!("oliviadb {cmd}: --server takes the address HOST:PORT of `oliviadb serve`, not a URL ({addr})"))));
    }
    let mut c = dli_server(&addr).map_err(hint)?;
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
    if spec.customers == 0 || spec.customers > crate::demo::MAX_CUSTOMERS || spec.days > 364 {
        return Err(usage_err(format!("--customers must be 1 to {} and --days at most 364", crate::demo::MAX_CUSTOMERS)));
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
        parse("load", &v.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap()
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
        let e = e.strip_prefix(USAGE_ERR_PREFIX).unwrap_or(&e);
        assert!(e.starts_with("--chunk applies to --format text only"), "{e}");
    }

    #[test]
    fn help_lists_documented_flags_and_exit_code_four() {
        let dev_help = usage_for(&["dev".into(), "--help".into()]);
        assert!(dev_help.contains("--port") && dev_help.contains("--no-start"), "{dev_help}");
        assert!(dev_help.contains("  --port ") && dev_help.contains("  --no-start "), "dev --help lacks flag descriptions:\n{dev_help}");
        let plan_help = usage_for(&["schema".into(), "plan".into(), "--help".into()]);
        assert!(plan_help.contains("--fail-on-lost-access"), "{plan_help}");
        let apply_help = usage_for(&["schema".into(), "apply".into(), "--help".into()]);
        assert!(apply_help.contains("--json"), "{apply_help}");
        let mig_help = usage_for(&["migrate".into(), "--help".into()]);
        assert!(mig_help.contains("--rollback") && mig_help.contains("--materialize") && mig_help.contains("4 "), "{mig_help}");
    }
}

#[cfg(test)]
mod repeated_tests {
    /// Every option the usage shows with a value is either single-value or one that repeats.
    #[test]
    fn every_option_of_the_usage_that_takes_a_value_is_listed() {
        const REPEAT: &[&str] = &["--map", "--lib", "--psb", "--copybooks", "--plural", "--rollback", "--randomizer", "--local-allow-uid"];
        // Taken twice by 0.7.x (the last wins), so a patch release does not start to refuse it.
        const UNTIL_0_8: &[&str] = &["--numeric"];
        let words: Vec<&str> = super::USAGE.split_whitespace().collect();
        for w in words.windows(2) {
            let option = w[0].trim_start_matches(['[', '(']);
            let value = w[1].starts_with(|c: char| c.is_ascii_uppercase()) || (w[1].len() > 1 && w[1].contains('|'));
            if option.starts_with("--") && !option.ends_with([']', ')']) && value {
                assert!(
                    super::SINGLE_VALUE.contains(&option) || REPEAT.contains(&option) || UNTIL_0_8.contains(&option),
                    "{option} {} is in neither list",
                    w[1]
                );
            }
        }
    }
}

#[cfg(test)]
mod command_flags_tests {
    use super::*;

    /// The `--options` of the usage lines of `cmd`, with the lines that continue them.
    fn in_usage(cmd: &str) -> std::collections::BTreeSet<String> {
        let mut found = std::collections::BTreeSet::new();
        let mut mine = false;
        for line in USAGE.lines() {
            if let Some(rest) = line.strip_prefix("  oliviadb ") {
                // `stats --native-socket` is another program path with its own parser.
                mine = rest.split_whitespace().next() == Some(cmd) && !rest.contains("--native-socket");
            } else if !line.starts_with("      ") {
                mine = false;
            }
            if mine {
                let words = line.split(|c: char| !(c.is_ascii_lowercase() || c == '-'));
                found.extend(words.filter(|w| w.starts_with("--")).map(str::to_string));
            }
        }
        found
    }

    #[test]
    fn the_usage_and_the_table_name_the_same_options() {
        for (cmd, flags) in COMMAND_FLAGS {
            let table: std::collections::BTreeSet<String> = flags.split_whitespace().map(str::to_string).collect();
            assert_eq!(in_usage(cmd), table, "{cmd}: the usage (left) and COMMAND_FLAGS (right) differ");
        }
    }

    #[test]
    fn an_option_without_the_one_it_goes_with_is_refused_naming_it() {
        for (line, missing) in [
            ("restore --backup b --store s --ascii", "--lib"),
            ("restore --backup b --verify-only --lib l", "checks no database"),
            ("restore --backup b --verify-only --ascii", "checks no database"),
            ("restore --backup b --server-dir d --lib l", "without --store, --map or --lib"),
            ("check --store s --lib l --dry-run", "--remove-bad-paths"),
            ("check --store s --lib l --out f", "--remove-bad-paths"),
            ("serve --store s --lib l --audit f", "--schema"),
            ("serve --store s --lib l --environment staging", "--schema"),
        ] {
            let argv: Vec<String> = line.split(' ').map(str::to_string).collect();
            let (mut out, mut err) = (vec![], vec![]);
            let rc = run_capturing(&argv, &mut out, &mut err);
            let said = String::from_utf8_lossy(&err);
            assert_eq!(rc, 2, "{line}: {said}");
            assert!(said.contains(missing), "{line}: {said}");
        }
    }

    #[test]
    fn a_command_refuses_the_options_of_another_and_names_both() {
        let all: std::collections::BTreeSet<&str> = COMMAND_FLAGS.iter().flat_map(|(_, f)| f.split_whitespace()).collect();
        for (cmd, own) in COMMAND_FLAGS {
            for flag in all.iter().filter(|f| !own.split_whitespace().any(|o| o == **f)) {
                let argv: Vec<String> = [*cmd, "x", *flag].iter().map(|s| s.to_string()).collect();
                // `layouts` takes a subcommand and an ID before its options.
                let argv = if *cmd == "layouts" {
                    [vec!["layouts".into(), "list".into()], argv[2..].to_vec()].concat()
                } else {
                    [argv[..1].to_vec(), argv[2..].to_vec()].concat()
                };
                let (mut out, mut err) = (vec![], vec![]);
                let rc = run_capturing(&argv, &mut out, &mut err);
                let said = format!("{}{}", String::from_utf8_lossy(&out), String::from_utf8_lossy(&err));
                assert_eq!(rc, 2, "{argv:?}: {said}");
                assert!(said.contains(&format!("oliviadb {cmd}: {flag} belongs to")), "{argv:?}: {said}");
            }
        }
    }
}
