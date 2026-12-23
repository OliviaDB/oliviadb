// SPDX-License-Identifier: Apache-2.0
//! `oliviadb schema` and `oliviadb profile` (`spec/schema.md`, docs/schema.md): check, format and
//! convert schemas in the `.olv` language, export a DBD library as one, plan a new
//! version against what a store has deployed (breaking changes refused), deploy it, and
//! check that every path a profile grants has a cheap plan, and generate typed models and
//! queries (`oliviadb codegen`, `oliviadb schema client` for one profile; docs/typed-clients.md). `oliviadb database ...` and
//! `oliviadb psb ...` are synonyms of `oliviadb schema ...` and `oliviadb profile ...`.
//!
//! Exit codes as for the other commands: 0 done, 2 the schema has errors (or the plan is
//! refused, or a path scans without saying so), 3 the command failed.

use oliviadb_core::vfs::OsVfs;
use oliviadb_core::view::ReadView;
use oliviadb_dli::System;
use oliviadb_dli::dbd::Dbd;
use oliviadb_dli::psb::Psb;
use oliviadb_schema::Schema;
use oliviadb_schema::plan::Deployed;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const USAGE: &str = "  oliviadb schema  check FILE...
  oliviadb schema  fmt FILE [--write]
  oliviadb schema  json FILE
  oliviadb schema  export --lib DIR... [--name NAME] [--json]
  oliviadb schema  import-ddl FILE.sql... [--name NAME] [--numeric P,S]
  oliviadb schema  plan FILE --against STORE|FILE [--lib DIR...] [--json] [--fail-on-lost-access]
  oliviadb schema  apply FILE --store DIR [--lib DIR...]
  oliviadb codegen FILE --lang rust|ts|python|java|openapi --out DIR [--profile NAME] [--sdk version:REQ|path:DIR|git:URL[#REV]] [--plural Type=word]... [--package NAME] [--validation] [--spring] [--api 1|2] [--admin]
  oliviadb schema  client FILE --lang rust|ts|python|java|openapi --profile NAME --out DIR [the options of codegen]
  oliviadb profile check FILE [--profile NAME]";

#[derive(Default)]
struct A {
    files: Vec<PathBuf>,
    libs: Vec<PathBuf>,
    against: Option<PathBuf>,
    out: Option<PathBuf>,
    lang: Option<String>,
    sdk: Option<String>,
    store: Option<PathBuf>,
    name: Option<String>,
    profile: Option<String>,
    package: Option<String>,
    validation: bool,
    spring: bool,
    api: Option<String>,
    admin: bool,
    plurals: Vec<String>,
    write: bool,
    json: bool,
    fail_on_lost: bool,
    numeric: Option<(u8, u8)>,
}

fn parse(args: &[String]) -> Result<A, String> {
    let mut a = A::default();
    let mut i = 0;
    while i < args.len() {
        let f = args[i].as_str();
        let mut val = || -> Result<String, String> {
            i += 1;
            args.get(i).cloned().ok_or_else(|| format!("{f} needs a value"))
        };
        match f {
            "--lib" => a.libs.push(val()?.into()),
            "--against" => a.against = Some(val()?.into()),
            "--out" | "-o" => a.out = Some(val()?.into()),
            "--lang" => a.lang = Some(val()?),
            "--sdk" => a.sdk = Some(val()?),
            "--package" => a.package = Some(val()?),
            "--validation" => a.validation = true,
            "--spring" => a.spring = true,
            "--api" => a.api = Some(val()?),
            "--admin" => a.admin = true,
            "--plural" => a.plurals.push(val()?),
            "--store" => a.store = Some(val()?.into()),
            "--name" => a.name = Some(val()?),
            "--profile" => a.profile = Some(val()?),
            "--numeric" => {
                let v = val()?;
                let (p, sc) = v.split_once(',').ok_or("--numeric P,S: precision and scale, such as 18,2")?;
                a.numeric = Some((
                    p.trim().parse().map_err(|_| format!("--numeric {v}: precision is a number"))?,
                    sc.trim().parse().map_err(|_| format!("--numeric {v}: scale is a number"))?,
                ));
            }
            "--write" => a.write = true,
            "--json" => a.json = true,
            "--fail-on-lost-access" => a.fail_on_lost = true,
            x if x.starts_with("--") => return Err(format!("unknown argument {x}")),
            x => a.files.push(x.into()),
        }
        i += 1;
    }
    Ok(a)
}

fn one(a: &A) -> Result<&Path, String> {
    match a.files.as_slice() {
        [f] => Ok(f),
        _ => Err("one schema file is required".into()),
    }
}

fn read(p: &Path) -> Result<String, String> {
    std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))
}

/// A schema file, checked; its errors as `file:line:col: message` lines.
fn load(p: &Path) -> Result<Result<Schema, String>, String> {
    let t = read(p)?;
    Ok(oliviadb_schema::load(&t).map_err(|d| oliviadb_schema::report(&p.display().to_string(), &d)))
}

/// The schema of DBD and PSB libraries (every `*.dbd` and `*.psb` file, in name order).
pub fn import_libraries(name: &str, libs: &[PathBuf]) -> Result<Schema, String> {
    let (mut dbds, mut psbs) = (vec![], vec![]);
    for l in libs {
        let mut files: Vec<PathBuf> = std::fs::read_dir(l).map_err(|e| format!("{}: {e}", l.display()))?.filter_map(|e| e.ok().map(|e| e.path())).collect();
        files.sort();
        for f in files {
            match f.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref() {
                Some("dbd") => dbds.push(Arc::new(Dbd::parse(&read(&f)?).map_err(|e| format!("{}: {e}", f.display()))?)),
                Some("psb") => psbs.push(Arc::new(Psb::parse(&read(&f)?).map_err(|e| format!("{}: {e}", f.display()))?)),
                _ => {}
            }
        }
    }
    Ok(oliviadb_dli::ir::library(name, 1, &dbds, &psbs))
}

/// The tree an offline schema step works on. A server keeps its native aggregates, and the schema
/// record its start compares with, in `<dir>/memory/state`; `--store` names the server's data
/// directory (`dir` of its configuration, as the guides say) or that tree itself. For a directory
/// that holds `memory/state` the step must open that tree: opening the directory itself would
/// make a second, empty tree beside it that the server never reads (#291).
pub fn native_tree(p: &Path) -> std::path::PathBuf {
    let t = p.join("memory").join("state");
    if t.is_dir() { t } else { p.to_path_buf() }
}

/// The tree an offline schema step opens: `native_tree`, except for a directory with nothing in it (or
/// that does not exist yet), which is a server's data directory-to-be: the step creates the server's
/// tree (`<dir>/memory/state`) there. A tree made at the directory's root would be a second tree beside
/// the one the server creates when it first starts on the directory, and the steps recorded in the
/// first would be unknown to the second (`oliviadb migrate` then applied them again).
pub fn step_tree(p: &Path) -> std::path::PathBuf {
    let t = native_tree(p);
    let vacant = match std::fs::read_dir(p) {
        Ok(mut d) => d.next().is_none(),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    };
    if t == p && vacant { p.join("memory").join("state") } else { t }
}

/// Whether there is no store to read under `--store`. Opening creates one, so a command that only reads,
/// or that may still refuse, asks first (OliviaDB/oliviadb#912).
pub(crate) fn vacant_store(p: &Path) -> bool {
    !step_tree(p).join("CURRENT").is_file()
}

/// The store of a command that only looks: opened through a file system that cannot write.
pub(crate) fn look_store(p: &Path) -> Result<System, String> {
    let p = &step_tree(p);
    System::open_with_clock(ReadView::arc(OsVfs::arc()), p.to_str().ok_or("path not UTF-8")?, oliviadb_core::Options::default(), crate::cli::look_clock())
        .map_err(|e| crate::cli::open_failed(p, e))
}

pub(crate) fn open_store(p: &Path) -> Result<System, String> {
    let p = &step_tree(p);
    // The server's tree sits in a memory directory that carries a format mark; a server refuses data of
    // a directory with none ("no mark (0.4.0 or earlier)"), so a tree made here brings the mark.
    if p.file_name().is_some_and(|n| n == "state")
        && !p.exists()
        && let Some(mem) = p.parent()
    {
        std::fs::create_dir_all(mem).map_err(|e| format!("{}: {e}", mem.display()))?;
        oliviadb_memory::format::open(mem, false).map_err(|e| format!("{}: {e}", mem.display()))?;
    }
    System::open(OsVfs::arc(), p.to_str().ok_or("path not UTF-8")?, oliviadb_core::Options::default()).map_err(|e| crate::cli::open_failed(p, e))
}

/// What a store has deployed, by the judgement the server makes at start
/// ([`oliviadb_schema::plan::deployed_record`]): the record of an offline step or the server's
/// own, whichever is newer.
pub(crate) fn current_deployed(sys: &System, store: &Path) -> Result<Option<Deployed>, String> {
    let parse = |what: &str, b: &[u8]| -> Result<Schema, String> {
        let t = std::str::from_utf8(b).map_err(|_| format!("{}: the {what} is not UTF-8", store.display()))?;
        oliviadb_schema::canon::parse_json(t).map_err(|e| format!("{}: the {what}: {e}", store.display()))
    };
    let offline = sys.deployed_schema(u64::MAX).map_err(|e| e.to_string())?.map(|j| parse("deployed schema", j.as_bytes())).transpose()?;
    let key = [oliviadb_memory::state::NATIVE_LAYOUTS, b"deployed"].concat();
    let served =
        sys.db_at(0).get(&key, u64::MAX).map_err(|e| format!("{}: {e}", store.display()))?.map(|b| parse("schema the server deployed", &b)).transpose()?;
    let prefix = oliviadb_dli::registry::migration_key_prefix();
    let steps = scan(sys, &prefix, oliviadb_core::pathkey::prefix_successor(&prefix).as_deref())?;
    let forced = oliviadb_dli::registry::forced_version(steps.iter().map(|(_, v)| v.as_slice()));
    oliviadb_schema::plan::deployed_record(served, offline, forced, oliviadb_memory::state::NATIVE, &mut |a, z| scan(sys, a, z))
}

/// Keys and values.
type Entries = Vec<(Vec<u8>, Vec<u8>)>;

/// The entries of `[start, end)` of the store's first tree.
fn scan(sys: &System, start: &[u8], end: Option<&[u8]>) -> Result<Entries, String> {
    let mut it = sys.db_at(0).iter(u64::MAX);
    it.seek(start).map_err(|e| e.to_string())?;
    let mut out = vec![];
    while it.valid() && end.is_none_or(|e| it.key() < e) {
        out.push((it.key().to_vec(), it.value().to_vec()));
        it.next().map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// The changes of `p` that `--allow-breaking` does not apply to this store
/// ([`oliviadb_schema::plan::not_forcible`]).
pub(crate) fn not_forcible<'a>(sys: &System, old: &Schema, p: &'a oliviadb_schema::plan::Plan) -> Result<Vec<&'a oliviadb_schema::plan::Change>, String> {
    oliviadb_schema::plan::not_forcible(old, p, oliviadb_memory::state::NATIVE, &mut |a, z| scan(sys, a, z))
}

/// The node types `old` has and `new` drops of which the store holds no node (OliviaDB/oliviadb#591), the
/// check the server makes at start; the plan then accepts their removal.
pub(crate) fn vacant_types(sys: &System, old: &Schema, new: &Schema) -> Result<std::collections::BTreeSet<(String, String)>, String> {
    oliviadb_schema::plan::vacant_removed_types(old, new, oliviadb_memory::state::NATIVE, &mut |a, z| scan(sys, a, z))
}

/// What a store has deployed: the schema recorded by `oliviadb schema apply` or by the server, or else the
/// schema of its DBD and PSB libraries.
fn deployed(store: &Path, libs: &[PathBuf], name: &str) -> Result<Deployed, String> {
    if !vacant_store(store)
        && let Some(d) = current_deployed(&look_store(store)?, store)?
    {
        return Ok(d);
    }
    if libs.is_empty() {
        return Err(format!("{}: no schema deployed; give the store's DBD libraries (--lib) to plan against them", store.display()));
    }
    let mut sc = import_libraries(name, libs)?;
    sc.version = 0;
    Ok(Deployed { schema: sc, floor: 0, set_aside: vec![] })
}

/// A new or changed unique index is refused over duplicates (docs/schema-language.md). A plan against a
/// store reads the values and refuses them here, not only when the server starts
/// (OliviaDB/oliviadb#917); where it cannot read them, its line says that it did not check.
fn check_unique(p: &mut oliviadb_schema::plan::Plan, old: &Schema, store: &Path) -> Result<(), String> {
    let changed: Vec<_> = p
        .deployed
        .indexes
        .iter()
        .filter(|ix| ix.ordered() && ix.unique && old.index(&ix.name) != Some(*ix))
        // An aggregate that is not deployed yet holds no record.
        .filter(|ix| old.aggregate(ix.on.split('/').next().unwrap_or_default()).is_some())
        .cloned()
        .collect();
    for ix in changed {
        // A directory with no store yet holds no record either.
        if store.is_dir() && vacant_store(store) {
            break;
        }
        let why = if store.is_dir() {
            let mut one = p.deployed.clone();
            one.indexes = vec![ix.clone()];
            crate::unique::offline(look_store(store)?.db_at(0), old, &one, store).err()
        } else {
            Some("give the store to --against".into())
        };
        let what = format!("index {}", ix.name);
        let Some((why, c)) = why.zip(p.changes.iter_mut().find(|c| c.what == what)) else { continue };
        if why.contains(": duplicate in tenant ") {
            c.change = format!("{}: refused, the server would not start: {why}", c.change);
            c.breaking = true;
        } else {
            c.change = format!("{}; the server refuses to start if stored records share a value (not checked by plan: {why})", c.change);
        }
    }
    Ok(())
}

fn w(out: &mut dyn Write, s: &str) -> Result<(), String> {
    out.write_all(s.as_bytes()).map_err(|e| e.to_string())
}

/// `oliviadb schema ...` (`kind` "schema") and `oliviadb profile ...` (`kind` "profile").
pub fn run(kind: &str, args: &[String], out: &mut dyn Write) -> Result<i32, String> {
    let Some(sub) = args.first() else { return Err(format!("oliviadb {kind}: a subcommand is required\n{USAGE}")) };
    let a = parse(&args[1..])?;
    // A flag the command would ignore is refused, so that `--json` never looks honoured when the
    // output is text (issue 263).
    if a.json && !matches!((kind, sub.as_str()), ("schema", "export" | "plan" | "apply")) {
        return Err(format!(
            "oliviadb {kind} {sub} does not take --json (its output is text); `schema export --json`, `schema plan --json` and `schema apply --json` write JSON"
        ));
    }
    if a.fail_on_lost && !matches!((kind, sub.as_str()), ("schema", "plan" | "apply")) {
        return Err(format!("oliviadb {kind} {sub} does not take --fail-on-lost-access; `schema plan` and `schema apply` do"));
    }
    match (kind, sub.as_str()) {
        ("schema", "check") => {
            if a.files.is_empty() {
                return Err("schema files are required".into());
            }
            let mut code = 0;
            for f in &a.files {
                match load(f)? {
                    Ok(sc) => {
                        w(
                            out,
                            &format!("{}: ok, {} aggregates, {} indexes, {} profiles\n", f.display(), sc.aggregates.len(), sc.indexes.len(), sc.profiles.len()),
                        )?;
                        // What passes and works but has no effect or costs more than it looks.
                        for m in oliviadb_schema::lint::warnings(&sc) {
                            w(out, &format!("{}: warning: {m}\n", f.display()))?;
                        }
                    }
                    Err(e) => {
                        w(out, &e)?;
                        code = 2;
                    }
                }
            }
            Ok(code)
        }
        ("schema", "fmt") => {
            let f = one(&a)?;
            let sc = match load(f)? {
                Ok(s) => s,
                Err(e) => return w(out, &e).map(|_| 2),
            };
            let text = oliviadb_schema::fmt::format(&sc);
            let source = std::fs::read_to_string(f).map_err(|e| format!("{}: {e}", f.display()))?;
            if let Some(line) = oliviadb_schema::fmt::comment_line(&source) {
                let lost = "the formatter writes the schema without its // comments";
                if a.write {
                    eprintln!("oliviadb schema fmt: {}:{line}: not written: {lost}", f.display());
                    return Ok(2);
                }
                eprintln!("oliviadb schema fmt: {}:{line}: warning: {lost}: they are not shown", f.display());
            }
            if a.write {
                std::fs::write(f, &text).map_err(|e| format!("{}: {e}", f.display()))?;
            } else {
                w(out, &text)?;
            }
            Ok(0)
        }
        ("schema", "json") => match load(one(&a)?)? {
            Ok(sc) => w(out, &(oliviadb_schema::canon::canonical(&sc) + "\n")).map(|_| 0),
            Err(e) => w(out, &e).map(|_| 2),
        },
        ("schema", "import-ddl") => {
            // A draft from relational DDL: the .olv text on standard output (notes and refusals
            // at its top as comments, and on standard error); exit 2 when anything was refused.
            if a.files.is_empty() {
                return Err("one or more .sql files are required".into());
            }
            let mut sql = String::new();
            for f in &a.files {
                sql.push_str(&read(f)?);
                sql.push_str(";\n");
            }
            let opts = oliviadb_schema::ddl::Options { name: a.name.clone(), numeric: a.numeric };
            let r = oliviadb_schema::ddl::import(&sql, &opts)?;
            w(out, &r.olv)?;
            for m in &r.refused {
                eprintln!("oliviadb schema import-ddl: refused: {m}");
            }
            Ok(if r.refused.is_empty() { 0 } else { 2 })
        }
        ("schema", "export") => {
            if a.libs.is_empty() {
                return Err("--lib DIR is required".into());
            }
            let sc = import_libraries(a.name.as_deref().unwrap_or("imported"), &a.libs)?;
            let probs = oliviadb_schema::validate::validate(&sc);
            let text = if a.json { oliviadb_schema::canon::canonical(&sc) + "\n" } else { oliviadb_schema::fmt::format(&sc) };
            w(out, &text)?;
            for p in &probs {
                eprintln!("oliviadb schema export: {}", p.msg);
            }
            Ok(if probs.is_empty() { 0 } else { 2 })
        }
        ("schema", "plan") | ("schema", "apply") => {
            let new = match load(one(&a)?)? {
                Ok(s) => s,
                Err(e) => return w(out, &e).map(|_| 2),
            };
            let store =
                if sub == "apply" { a.store.clone().ok_or("--store DIR is required")? } else { a.against.clone().ok_or("--against STORE|FILE is required")? };
            let mut vacant = std::collections::BTreeSet::new();
            let (mut floor, mut set_aside) = (0, vec![]);
            if !store.exists() && (sub == "apply" || store.extension().is_none_or(|e| e != "olv")) {
                return Err(format!("{}: the directory does not exist; nothing was created", store.display()));
            }
            let old = if store.is_dir() {
                // A directory with no store yet has nothing deployed; nothing is made to find that out.
                let d = deployed(&store, &a.libs, &new.name)?;
                if !vacant_store(&store) {
                    vacant = vacant_types(&look_store(&store)?, &d.schema, &new)?;
                }
                (floor, set_aside) = (d.floor, d.set_aside);
                d.schema
            } else {
                match load(&store)? {
                    Ok(s) => s,
                    Err(e) => return w(out, &e).map(|_| 2),
                }
            };
            let mut p = oliviadb_schema::plan::plan_with(&old, &new, &|a, t| vacant.contains(&(a.to_string(), t.to_string())));
            // What the server holds against a candidate beyond the plan from its record: the version
            // of a later step whose changes are set aside.
            if old.name == new.name && new.version >= old.version && new.version < floor {
                p.changes.push(oliviadb_schema::plan::Change {
                    what: "schema".into(),
                    change: format!("version {} is older than the deployed version {floor}", new.version),
                    breaking: true,
                    warning: false,
                    callers_only: false,
                });
            }
            if !set_aside.is_empty() {
                eprintln!(
                    "oliviadb schema {sub}: `migrate --allow-breaking` recorded version {floor} with changes that the stored data does not follow; planned against version {} the server deployed:\n{}",
                    old.version,
                    set_aside.join("\n")
                );
            }
            if sub == "plan" {
                check_unique(&mut p, &old, &store)?;
            }
            // A plan against a store also says what a server on it does with the file: it starts on
            // an edited file of the deployed version, which `schema apply` does not record.
            let starts = store.is_dir() && p.breaking() && !p.changes.iter().any(|c| c.breaking && c.what != "schema") && new.version >= floor;
            if !store.is_dir() {
                // Without the data a removal cannot be told from one that orphans nodes: say what to give.
                for c in p.changes.iter_mut().filter(|c| c.change.starts_with("removed (its stored nodes would be orphaned)")) {
                    c.change += "; the plan was made without a store, which it needs to see that no node of the type is stored (--against STORE)";
                }
            }
            let obj = |c: &oliviadb_schema::plan::Change| {
                oliviadb_core::json::Json::Obj(
                    [("what", c.what.as_str()), ("change", c.change.as_str())]
                        .into_iter()
                        .map(|(k, v)| (k.to_string(), oliviadb_core::json::Json::Str(v.to_string())))
                        .chain([
                            ("breaking".to_string(), oliviadb_core::json::Json::Bool(c.breaking)),
                            ("warning".to_string(), oliviadb_core::json::Json::Bool(c.warning)),
                        ])
                        .collect(),
                )
                .canonical()
            };
            if a.json {
                let ch: Vec<String> = p.changes.iter().map(obj).collect();
                let pc: Vec<String> = p.profile_changes.iter().map(obj).collect();
                w(
                    out,
                    &format!(
                        "{{\"breaking\":{}{},\"changes\":[{}],\"loses_access\":{},\"profile_changes\":[{}]}}\n",
                        p.breaking(),
                        // The indexes the server will build, when there are any.
                        if p.build.is_empty() { String::new() } else { format!(",\"build\":{}", serde_json::json!(p.build)) },
                        ch.join(","),
                        p.loses_access(),
                        pc.join(",")
                    ),
                )?;
            } else {
                w(out, &p.to_text())?;
                if starts {
                    w(out, "a server on this store starts with this file; `schema apply` and `migrate` record it only with a higher version\n")?;
                }
            }
            if a.fail_on_lost && p.loses_access() {
                w(out, "plan refused: access is lost (--fail-on-lost-access)\n")?;
                return Ok(2);
            }
            if p.breaking() {
                return Ok(2);
            }
            if sub == "apply" {
                let mut sys = open_store(&store)?;
                crate::unique::offline(sys.db_at(0), &old, &p.deployed, &store)?;
                sys.deploy_schema(&oliviadb_schema::canon::canonical(&p.deployed)).map_err(|e| e.to_string())?;
                w(out, &format!("deployed {} version {} in {}\n", p.deployed.name, p.deployed.version, store.display()))?;
            }
            Ok(0)
        }
        // `schema client` is `codegen` for one profile (spec/sdk-dsl.md 1).
        ("schema", "codegen") | ("schema", "client") => {
            if sub == "client" && a.profile.is_none() {
                return Err("--profile NAME is required (`oliviadb schema client` generates the typed code of one profile)".into());
            }
            let sc = match load(one(&a)?)? {
                Ok(s) => s,
                Err(e) => return w(out, &e).map(|_| 2),
            };
            let lang = a.lang.as_deref().ok_or("--lang rust|java|ts|python|openapi is required")?;
            let lang = oliviadb_schema::codegen::Lang::from_word(lang).ok_or_else(|| format!("--lang {lang}: rust, java, ts, python or openapi"))?;
            let dir = a.out.clone().ok_or("--out DIR is required")?;
            if a.spring && lang != oliviadb_schema::codegen::Lang::Java {
                return Err("--spring is for --lang java".into());
            }
            let mut opts = oliviadb_schema::codegen::dsl::DslOptions {
                profile: a.profile.clone(),
                package: a.package.clone(),
                validation: a.validation,
                spring: a.spring,
                api: match a.api.as_deref() {
                    None | Some("1") => 1,
                    Some("2") => 2,
                    Some(x) => return Err(format!("--api {x}: 1 or 2")),
                },
                admin: a.admin,
                ..Default::default()
            };
            if let Some(x) = &a.sdk {
                if lang != oliviadb_schema::codegen::Lang::Rust {
                    return Err("--sdk is for --lang rust".into());
                }
                opts.sdk = oliviadb_schema::codegen::Sdk::parse(x)?;
            }
            for p in &a.plurals {
                let (t, w) = p.split_once('=').ok_or_else(|| format!("--plural {p}: Type=plural"))?;
                opts.plurals.insert(t.to_string(), w.to_string());
            }
            let files = match oliviadb_schema::codegen::dsl::generate(&sc, lang, &opts) {
                Ok(f) => f,
                Err(e) => return w(out, &format!("{}: {e}\n", one(&a)?.display())).map(|_| 2),
            };
            for (rel, text) in files {
                let p = dir.join(&rel);
                if let Some(d) = p.parent() {
                    std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
                }
                std::fs::write(&p, text).map_err(|e| format!("{}: {e}", p.display()))?;
                w(out, &format!("wrote {}\n", p.display()))?;
            }
            for note in oliviadb_schema::codegen::dsl::spring_notes(&sc, lang, &opts)? {
                w(out, &format!("{}\n", note))?;
            }
            Ok(0)
        }
        ("profile", "check") => {
            let sc = match load(one(&a)?)? {
                Ok(s) => s,
                Err(e) => return w(out, &e).map(|_| 2),
            };
            if let Some(n) = &a.profile
                && sc.profile(n).is_none()
            {
                return Err(format!("no profile {n}"));
            }
            let r = oliviadb_schema::check::check(&sc, a.profile.as_deref());
            w(out, &oliviadb_schema::check::declaration_lines(&sc, a.profile.as_deref()))?;
            w(out, &oliviadb_schema::check::to_text(&r))?;
            Ok(if r.iter().any(|x| x.fails) { 2 } else { 0 })
        }
        _ => Err(format!("unknown command oliviadb {kind} {sub}\n{USAGE}")),
    }
}

#[cfg(test)]
mod tests {
    use super::native_tree;

    /// A server's data directory resolves to its native tree; the tree itself and any other directory
    /// are used as given (#291).
    #[test]
    fn a_server_data_directory_resolves_to_its_native_tree() {
        let d = std::env::temp_dir().join(format!("oliviadb-native-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("memory").join("state")).unwrap();
        assert_eq!(native_tree(&d), d.join("memory").join("state"));
        assert_eq!(native_tree(&d.join("memory").join("state")), d.join("memory").join("state"));
        assert_eq!(native_tree(&d.join("elsewhere")), d.join("elsewhere"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
