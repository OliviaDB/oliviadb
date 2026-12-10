// SPDX-License-Identifier: Apache-2.0
//! The `oliviadb` command (docs/operations.md). Exit codes: 0 done (check: clean), 1 check found
//! warnings, 2 check found errors, 3 the command failed (usage, I/O, a refused request).

use crate::backup;
use crate::client::Client;
use crate::server;
use oliviadb_core::vfs::OsVfs;
use oliviadb_dli::ebcdic::Charset;
use oliviadb_dli::{Runtime, System};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const USAGE: &str = "usage:
  oliviadb check   --store DIR [--map DBD=DIR]... --lib DIR... [--at VERSION] [--online] [--json] [--ascii]
  oliviadb backup  --store DIR [--map DBD=DIR]... --out DIR [--json]
  oliviadb backup  --server-dir DIR --out DIR [--json]
  oliviadb restore --backup DIR --store DIR [--map DBD=DIR]... [--at VERSION] [--lib DIR... [--ascii]]
  oliviadb restore --backup DIR --server-dir NEWDIR [--at VERSION]
  oliviadb extract --store DIR [--map DBD=DIR]... --lib DIR... --dbd NAME [--at VERSION] [--online] [--out FILE]
  oliviadb load    --store DIR [--map DBD=DIR]... --lib DIR... [--in FILE] [--ascii]
              [--format text|F --dbd NAME [--lrecl N] [--overflow FILE --overflow-lrecl N]]
              (F: a format of the build's readers; oliviadb-migrate: hd, hisam, shisam, dedb)
  oliviadb serve   --store DIR [--map DBD=DIR]... --lib DIR... [--listen ADDR] [--local SOCKET [--local-allow-uid UID]... [--local-group GID]] [--randomizer NAME=LIB]... [--ascii] [--lock-wait MS]
              [--schema FILE [--environment production|staging] [--audit FILE]]
  oliviadb stats   --server ADDR [--json] [--reset]
  oliviadb status  --server ADDR
  oliviadb unfreeze --server ADDR
  oliviadb demo    --out DIR [--customers N] [--days N] [--seed N]
  oliviadb schema  check FILE...
  oliviadb schema  fmt FILE [--write]
  oliviadb schema  json FILE
  oliviadb schema  export --lib DIR... [--name NAME] [--json]
  oliviadb schema  plan FILE --against STORE|FILE [--lib DIR...] [--json]
  oliviadb schema  apply FILE --store DIR [--lib DIR...]
  oliviadb codegen FILE --lang rust|ts|python|java --out DIR [--profile NAME] [--sdk version:REQ|path:DIR|git:URL[#REV]] [--plural Type=word]... [--package NAME]
  oliviadb schema  client FILE --lang rust|ts|python|java --profile NAME --out DIR [the options of codegen]
  oliviadb profile check FILE [--profile NAME]
  oliviadb layouts list     --store DIR [--map DBD=DIR]... --lib DIR... [--online] [--at VERSION] [--json]
  oliviadb layouts show     ID --store DIR [--map DBD=DIR]... --lib DIR... [--online] [--at VERSION] [--out FILE]
  oliviadb layouts copybook ID --store DIR [--map DBD=DIR]... --lib DIR... [--online] [--at VERSION] [--out FILE]
  oliviadb layouts copybook --from FILE|- [--out FILE]
  oliviadb --help | -h               this text; `oliviadb COMMAND [SUBCOMMAND] --help` prints the lines of that command
  (oliviadb database ... and oliviadb psb ... are synonyms of oliviadb schema ... and oliviadb profile ...)";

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
            return format!("usage:\n{}", hit.join("\n"));
        }
    }
    USAGE.to_string()
}

#[derive(Default)]
struct Args {
    store: Option<PathBuf>,
    from: Option<PathBuf>,
    maps: Vec<(String, PathBuf)>,
    libs: Vec<PathBuf>,
    at: Option<u64>,
    online: bool,
    json: bool,
    ascii: bool,
    reset: bool,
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
    customers: Option<u32>,
    days: Option<u32>,
    seed: Option<u64>,
    schema: Option<PathBuf>,
    environment: Option<String>,
    audit: Option<PathBuf>,
    format: Option<String>,
    lrecl: Option<usize>,
    overflow: Option<PathBuf>,
    overflow_lrecl: Option<usize>,
    server_dir: Option<PathBuf>,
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
            "--json" => a.json = true,
            "--ascii" => a.ascii = true,
            "--reset" => a.reset = true,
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
            "--lrecl" => a.lrecl = Some(val()?.parse().map_err(|_| "--lrecl takes a number")?),
            "--overflow" => a.overflow = Some(val()?.into()),
            "--overflow-lrecl" => a.overflow_lrecl = Some(val()?.parse().map_err(|_| "--overflow-lrecl takes a number")?),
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

fn open_system(store: &Path, maps: &[(String, PathBuf)], libs: &[PathBuf]) -> Result<System, String> {
    let mut sys = System::open(OsVfs::arc(), store.to_str().ok_or("path not UTF-8")?, oliviadb_core::Options::default())
        .map_err(|e| format!("{}: {e}", store.display()))?;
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
    let info = backup::backup(&dirs, &tmp)?;
    let copies: Vec<PathBuf> = info.stores.iter().map(|s| tmp.join(&s.name)).collect();
    let maps: Vec<(String, PathBuf)> = a.maps.iter().map(|(d, p)| (d.clone(), copies[dirs.iter().position(|x| x == p).unwrap()].clone())).collect();
    let sys = open_system(&copies[0], &maps, &a.libs)?;
    Ok((sys, tmp))
}

fn charset(a: &Args) -> Charset {
    if a.ascii { Charset::Ascii } else { Charset::Ebcdic }
}

/// Run `oliviadb` with its arguments (without the program name), writing to `out`; returns the
/// exit code.
pub fn run(argv: &[String], out: &mut dyn Write) -> i32 {
    run_with(argv, out, &oliviadb_dli::ingest::Ingest::default())
}

/// [`run`] with the build's readers of source system formats (`load --format`): the open
/// build has none; the enterprise command `oliviadb-migrate` passes the IMS readers.
pub fn run_with(argv: &[String], out: &mut dyn Write, ingest: &oliviadb_dli::ingest::Ingest) -> i32 {
    let Some(cmd) = argv.first() else {
        let _ = writeln!(out, "{USAGE}");
        return 3;
    };
    if matches!(cmd.as_str(), "--help" | "-h" | "help") || argv[1..].iter().any(|a| a == "--help" || a == "-h") {
        let _ = writeln!(out, "{}", if matches!(cmd.as_str(), "--help" | "-h" | "help") { USAGE.to_string() } else { usage_for(argv) });
        return 0;
    }
    let kind = match cmd.as_str() {
        "schema" | "database" => Some("schema"),
        "profile" | "psb" => Some("profile"),
        _ => None,
    };
    let r = if cmd == "layouts" {
        layouts(&argv[1..], out)
    } else if cmd == "codegen" {
        crate::schema_cmd::run("schema", argv, out)
    } else if let Some(k) = kind {
        crate::schema_cmd::run(k, &argv[1..], out)
    } else {
        parse(&argv[1..]).and_then(|a| match cmd.as_str() {
            "check" => check(&a, out),
            "backup" => backup_cmd(&a, out),
            "restore" => restore_cmd(&a, out),
            "extract" => extract(&a, out),
            "load" => load(&a, out, ingest),
            "serve" => serve(&a, out),
            "demo" => demo(&a, out),
            "stats" | "status" | "unfreeze" => admin(cmd, &a, out),
            _ => Err(format!("unknown command {cmd}\n{USAGE}")),
        })
    };
    match r {
        Ok(code) => code,
        Err(e) => {
            eprintln!("oliviadb {cmd}: {e}");
            3
        }
    }
}

/// `oliviadb layouts SUB [ID] FLAGS...` (`crate::layouts_cmd`).
fn layouts(argv: &[String], out: &mut dyn Write) -> Result<i32, String> {
    let sub = argv.first().ok_or_else(|| format!("oliviadb layouts: list, show or copybook\n{USAGE}"))?.clone();
    let id = argv.get(1).filter(|s| !s.starts_with("--")).cloned();
    let a = parse(&argv[1 + id.is_some() as usize..])?;
    let opts = crate::layouts_cmd::Opts { from: a.from.as_deref(), out: a.out.as_deref(), json: a.json, at: a.at };
    let open = || -> Result<(System, Option<PathBuf>), String> {
        if a.online { snapshot(&a).map(|(s, t)| (s, Some(t))) } else { Ok((open_system(&need(&a.store, "--store")?, &a.maps, &a.libs)?, None)) }
    };
    crate::layouts_cmd::run(&sub, id.as_deref(), &opts, open, out)
}

fn check(a: &Args, out: &mut dyn Write) -> Result<i32, String> {
    let (mut sys, tmp) = if a.online { snapshot(a).map(|(s, t)| (s, Some(t)))? } else { (open_system(&need(&a.store, "--store")?, &a.maps, &a.libs)?, None) };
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
    if let Some(dir) = server_dir(a)? {
        let o = need(&a.out, "--out")?;
        let t0 = std::time::Instant::now();
        let b = backup::backup_server(&dir, &o)?;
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
    let dirs = store_dirs(a)?;
    let o = need(&a.out, "--out")?;
    let t0 = std::time::Instant::now();
    let info = backup::backup(&dirs, &o)?;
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

fn restore_cmd(a: &Args, out: &mut dyn Write) -> Result<i32, String> {
    if let Some(dir) = server_dir(a)? {
        let b = need(&a.backup, "--backup")?;
        let (r, keys) = backup::restore_server(&b, &dir, a.at)?;
        for (d, dropped) in &r.stores {
            writeln!(out, "restored {} at version {} ({dropped} newer versions left out)", d.display(), r.version).map_err(|e| e.to_string())?;
        }
        writeln!(out, "restored {} key files and the master key into {}", keys, dir.display()).map_err(|e| e.to_string())?;
        return Ok(0);
    }
    let dirs = store_dirs(a)?;
    let b = need(&a.backup, "--backup")?;
    let r = backup::restore(&b, &dirs, a.at)?;
    for (d, dropped) in &r.stores {
        writeln!(out, "restored {} at version {} ({dropped} newer versions left out)", d.display(), r.version).map_err(|e| e.to_string())?;
    }
    if a.libs.is_empty() {
        return Ok(0);
    }
    // Verify: the integrity check, then every database's JSON export equal to the backup's
    // at the restored version.
    let mut sys = open_system(&dirs[0], &a.maps, &a.libs)?;
    let rep = sys.check(u64::MAX, charset(a)).map_err(|e| e.to_string())?;
    out.write_all(rep.to_text().as_bytes()).map_err(|e| e.to_string())?;
    if rep.exit_code() != 0 {
        return Ok(rep.exit_code());
    }
    let m = backup::read_manifest(&b)?;
    let copies: Vec<PathBuf> = m.stores.iter().map(|s| b.join(&s.0)).collect();
    let maps: Vec<(String, PathBuf)> = a.maps.iter().map(|(d, p)| (d.clone(), copies[dirs.iter().position(|x| x == p).unwrap()].clone())).collect();
    let mut orig = open_system(&copies[0], &maps, &a.libs)?;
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
    let (mut sys, tmp) = if a.online { snapshot(a).map(|(s, t)| (s, Some(t)))? } else { (open_system(&need(&a.store, "--store")?, &a.maps, &a.libs)?, None) };
    let r = match &a.out {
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

fn load(a: &Args, out: &mut dyn Write, ingest: &oliviadb_dli::ingest::Ingest) -> Result<i32, String> {
    let mut sys = open_system(&need(&a.store, "--store")?, &a.maps, &a.libs)?;
    let rt = if a.ascii { Runtime::ASCII_BE } else { Runtime::EBCDIC };
    match a.format.as_deref() {
        None | Some("text") => {}
        Some(f) => return load_format(a, f, &mut sys, rt, out, ingest),
    }
    let (dbd, n) = match &a.input {
        Some(p) => sys.load_text(std::io::BufReader::new(std::fs::File::open(p).map_err(|e| format!("{}: {e}", p.display()))?), rt),
        None => sys.load_text(std::io::stdin().lock(), rt),
    }
    .map_err(|e| e.to_string())?;
    writeln!(out, "loaded {n} segments into {dbd}").map_err(|e| e.to_string())?;
    Ok(0)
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

fn serve(a: &Args, out: &mut dyn Write) -> Result<i32, String> {
    let mut cfg = server::Config::new(need(&a.store, "--store")?);
    cfg.libs = a.libs.clone();
    cfg.maps = a.maps.clone();
    if let Some(l) = &a.listen {
        cfg.listen = l.clone();
    }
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
    let s = server::start(&cfg)?;
    let local = a.local.as_ref().map_or(String::new(), |p| format!("; local calls on {}", p.display()));
    writeln!(out, "oliviadb serve: opened in {} ms; listening on {} (instance {}){local}", s.open_millis, s.addr, s.instance).map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())?;
    loop {
        std::thread::park();
    }
}

fn admin(cmd: &str, a: &Args, out: &mut dyn Write) -> Result<i32, String> {
    let addr = need(&a.server, "--server")?;
    let mut c = Client::connect(&addr).map_err(|e| e.to_string())?;
    let extra = if a.reset { vec![("reset", oliviadb_core::json::Json::Bool(true))] } else { vec![] };
    let j = c.admin(cmd, extra).map_err(|e| e.to_string())?;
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
