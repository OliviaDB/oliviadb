// SPDX-License-Identifier: Apache-2.0
//! `oliviadb schema` and `oliviadb profile` (`spec/schema.md`, docs/schema.md): check, format and
//! convert schemas in the `.olv` language, export a DBD library as one, plan a new
//! version against what a store has deployed (breaking changes refused), deploy it, and
//! check that every path a profile grants has a cheap plan, and generate typed models and
//! queries (`oliviadb codegen`, `oliviadb schema client` for one profile; docs/typed-clients.md). `oliviadb database ...` and
//! `oliviadb psb ...` are synonyms of `oliviadb schema ...` and `oliviadb profile ...`.
//!
//! Exit codes as for the other commands: 0 done, 1 failure (I/O), 2 wrong usage or unknown
//! `--profile` name, 3 refused by a check (the schema has errors, the plan is refused, or a path
//! scans without saying so).

use crate::cli::{refused_err, usage_err};
use oliviadb_core::vfs::OsVfs;
use oliviadb_core::view::ReadView;
use oliviadb_dli::System;
use oliviadb_dli::dbd::Dbd;
use oliviadb_dli::psb::Psb;
use oliviadb_schema::Schema;
use oliviadb_schema::numbers::Lock;
use oliviadb_schema::plan::Deployed;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const USAGE: &str = "  oliviadb schema  check FILE... [--json]
  oliviadb schema  fmt FILE [--write]
  oliviadb schema  json FILE
  oliviadb schema  export --lib DIR... [--name NAME] [--json]
  oliviadb schema  import-ddl FILE.sql... [--name NAME] [--numeric P,S] [--json]
  oliviadb schema  plan FILE --against STORE|FILE [--lib DIR...] [--json] [--fail-on-lost-access]
  oliviadb schema  lock FILE [--against STORE]
  oliviadb schema  apply FILE --store DIR [--lib DIR...] [--json]
  oliviadb codegen FILE --lang rust|ts|python|java|openapi --out DIR [--profile NAME]... [--sdk version:REQ|path:DIR|git:URL[#REV]] [--plural Type=word]... [--package NAME] [--validation] [--spring] [--api 1|2] [--admin]
  oliviadb schema  client FILE --lang rust|ts|python|java|openapi --profile NAME --out DIR [the options of codegen]
  oliviadb profile check FILE [--profile NAME] [--json]";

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
    /// Every `--profile` given (`codegen` takes several).
    profiles: Vec<String>,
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
    /// The options given, as they were written.
    given: Vec<String>,
}

fn parse(args: &[String]) -> Result<A, String> {
    let mut a = A::default();
    let mut i = 0;
    while i < args.len() {
        let f = args[i].as_str();
        if f.starts_with('-') && f.len() > 1 {
            a.given.push(f.to_string());
        }
        let mut val = || -> Result<String, String> {
            i += 1;
            args.get(i).cloned().ok_or_else(|| usage_err(format!("{f} needs a value")))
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
            "--profile" => {
                let v = val()?;
                a.profiles.push(v.clone());
                a.profile = Some(v);
            }
            "--numeric" => {
                let v = val()?;
                let (p, sc) = v.split_once(',').ok_or_else(|| usage_err("--numeric P,S: precision and scale, such as 18,2"))?;
                a.numeric = Some((
                    p.trim().parse().map_err(|_| usage_err(format!("--numeric {v}: precision is a number")))?,
                    sc.trim().parse().map_err(|_| usage_err(format!("--numeric {v}: scale is a number")))?,
                ));
            }
            "--write" => a.write = true,
            "--json" => a.json = true,
            "--fail-on-lost-access" => a.fail_on_lost = true,
            x if x.starts_with("--") => return Err(usage_err(format!("unknown argument {x}"))),
            x => a.files.push(x.into()),
        }
        i += 1;
    }
    Ok(a)
}

fn one(a: &A) -> Result<&Path, String> {
    match a.files.as_slice() {
        [f] => Ok(f),
        _ => Err(usage_err("one schema file is required")),
    }
}

/// Drop the written numbers from a schema, for the text that relies on its lock.
fn unnumber(sc: &mut Schema) {
    fn node(n: &mut oliviadb_schema::ir::NodeType) {
        let fields = n.fields.iter_mut().chain(n.variants.iter_mut().flat_map(|v| v.cases.iter_mut().flat_map(|c| c.fields.iter_mut())));
        for f in fields {
            f.pin = oliviadb_schema::ir::Pin::Locked;
        }
        n.children.iter_mut().for_each(node);
    }
    sc.aggregates.iter_mut().for_each(|a| node(&mut a.root));
}

fn read(p: &Path) -> Result<String, String> {
    std::fs::read_to_string(p).map_err(|e| crate::cli::path_err(p, e))
}

/// A schema file with the lock beside it, checked; its errors as `file:line:col: message` lines.
fn load(p: &Path) -> Result<Result<Schema, String>, String> {
    let t = read(p)?;
    let lock = oliviadb_schema::read_lock(p)?;
    Ok(oliviadb_schema::load_with(&t, &lock).map_err(|d| oliviadb_schema::report(&p.display().to_string(), &d)))
}

/// [`load`] for `schema check`: also what a new schema may not do (`oliviadb_schema::load_new`),
/// returning the structured diagnostics on error.
fn load_new_diags(p: &Path) -> Result<Result<Schema, Vec<oliviadb_schema::Diagnostic>>, String> {
    let t = read(p)?;
    let lock = oliviadb_schema::read_lock(p)?;
    Ok(oliviadb_schema::load_new(&t, &lock))
}

/// [`load`] returning structured diagnostics on error.
fn load_diags(p: &Path) -> Result<Result<Schema, Vec<oliviadb_schema::Diagnostic>>, String> {
    let t = read(p)?;
    let lock = oliviadb_schema::read_lock(p)?;
    Ok(oliviadb_schema::load_with(&t, &lock))
}

/// Settle the numbers of `new` against what the store has deployed (spec/schema.md 4.22).
pub(crate) fn settle(new: &mut Schema, lock: &Lock, sys: &System, old: &Schema) -> Result<(), String> {
    let floors = layout_floors(sys)?;
    assign(new, lock, Some(old), &|t| floors.get(t).copied().unwrap_or(0))
}

pub(crate) fn assign(new: &mut Schema, lock: &Lock, old: Option<&Schema>, floor: &dyn Fn(&str) -> u32) -> Result<(), String> {
    oliviadb_schema::numbers::assign(new, lock, old, floor).map_err(|r| r.iter().map(|x| x.msg.clone() + "\n").collect())
}

/// The highest field number per type among the native layouts the store has registered.
fn layout_floors(sys: &System) -> Result<std::collections::HashMap<String, u32>, String> {
    Ok(oliviadb_schema::numbers::highest(registered_layouts(sys)?.iter()))
}

/// The layouts the store has registered.
fn registered_layouts(sys: &System) -> Result<Vec<oliviadb_core::layout::Layout>, String> {
    let pre = [oliviadb_memory::state::NATIVE_LAYOUTS, b"d/"].concat();
    let mut it = sys.db_at(0).iter(u64::MAX);
    it.seek(&pre).map_err(|e| e.to_string())?;
    let mut layouts = vec![];
    while it.valid() && it.key().starts_with(&pre) {
        if let Some(Ok((l, _))) = it.value().get(4..).and_then(|x| std::str::from_utf8(x).ok()).map(oliviadb_core::layout::Layout::parse) {
            layouts.push(l);
        }
        it.next().map_err(|e| e.to_string())?;
    }
    Ok(layouts)
}

/// Keep the lock of the schema file `p` up to date, for a file that leaves numbers out or has a
/// lock already. `sc`'s numbers are settled.
pub(crate) fn write_lock(p: &Path, sc: &Schema, deployed: Option<&Schema>) -> Result<bool, String> {
    let at = oliviadb_schema::lock_path(p);
    if !oliviadb_schema::numbers::needs_lock(sc) && !at.exists() {
        return Ok(false);
    }
    let prior = oliviadb_schema::read_lock(p)?;
    let lock = Lock::updated(&prior, sc, deployed);
    if lock != prior {
        std::fs::write(&at, lock.text()).map_err(|e| format!("{}: {e}", at.display()))?;
        return Ok(true);
    }
    Ok(false)
}

/// What `schema check` says of a file whose numbers are not kept.
fn lock_warnings(p: &Path, sc: &Schema) -> Vec<String> {
    if !oliviadb_schema::numbers::needs_lock(sc) {
        return vec![];
    }
    let lock = oliviadb_schema::lock_path(p);
    let name = lock.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mut out = vec![];
    let loose = oliviadb_schema::numbers::unsettled(sc);
    if !lock.exists() {
        out.push(format!("no lock file {name}: the numbers of the fields are not kept (run `oliviadb schema lock FILE` and commit it)"));
    } else if !loose.is_empty() {
        out.push(format!("the lock {name} has no number for {} (run `oliviadb schema lock FILE` and commit it)", loose.join(", ")));
    }
    let dir = p.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let ignored = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["check-ignore", "-q", &name])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if ignored {
        out.push(format!("git ignores {name}: the numbers must be committed with the schema (add `!{name}` to .gitignore)"));
    }
    out
}

/// The schema of DBD and PSB libraries (every `*.dbd` and `*.psb` file, in name order), and a
/// line per field whose FIELD statement has no TYPE=: a schema writes every type out, so this
/// is the last place that knows which were given by default.
pub fn import_libraries(name: &str, libs: &[PathBuf]) -> Result<(Schema, Vec<String>), String> {
    let (mut dbds, mut psbs) = (vec![], vec![]);
    for l in libs {
        let mut files: Vec<PathBuf> = std::fs::read_dir(l).map_err(|e| crate::cli::path_err(l, e))?.filter_map(|e| e.ok().map(|e| e.path())).collect();
        files.sort();
        for f in files {
            match f.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref() {
                Some("dbd") => dbds.push(Arc::new(Dbd::parse(&read(&f)?).map_err(|e| format!("{}: {e}", f.display()))?)),
                Some("psb") => psbs.push(Arc::new(Psb::parse(&read(&f)?).map_err(|e| format!("{}: {e}", f.display()))?)),
                _ => {}
            }
        }
    }
    let defaulted = dbds
        .iter()
        .flat_map(|d| d.default_type.iter().map(|(seg, f)| format!("{}.{seg}.{f}: its FIELD has no TYPE=, so it is taken as characters (TYPE=C)", d.name)))
        .collect();
    Ok((oliviadb_dli::ir::library(name, 1, &dbds, &psbs), defaulted))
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
    crate::backup::refuse_loss_of_tree(p).map_err(crate::cli::refused_err)?;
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
    let mut deployed = oliviadb_schema::plan::deployed_record(served, offline, forced, oliviadb_memory::state::NATIVE, &mut |a, z| scan(sys, a, z))?;
    if let Some(d) = &mut deployed {
        oliviadb_schema::numbers::repair(&mut d.schema, &registered_layouts(sys)?);
    }
    Ok(deployed)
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

/// Whether `store` already holds database files (so opening it will not create a new empty tree).
pub(crate) fn store_has_files(store: &Path) -> bool {
    let t = native_tree(store);
    t.is_dir() && std::fs::read_dir(&t).is_ok_and(|mut d| d.next().is_some())
}

/// Whether an offline schema tool should leave `<store>/clean-shutdown` when it finishes: true when
/// the server data directory already carries an orderly-stop marker or has no `memory/` directory
/// yet (a new store). An existing `memory/` without `clean-shutdown` means the last server stop was
/// not orderly, which an offline tool must never mask (#921).
pub(crate) fn should_mark_clean_stop(store: &Path) -> bool {
    // A marker that is empty or damaged stays as it is: a new one would hide what it says.
    // Nor one that records less than the last stop held.
    store.join("clean-shutdown").is_file() && crate::backup::refuse_loss(store).is_ok() || !store.join("memory").exists()
}

/// Write `<store>/clean-shutdown` in the format `oliviadb-server` expects after an offline tool
/// finishes writing and closes the store. No-op for stores that are not a server data directory
/// (`<store>/memory/state`).
pub(crate) fn write_clean_stop_marker(store: &Path) -> Result<(), String> {
    if !store.join("memory").join("state").is_dir() {
        return Ok(());
    }
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let text = format!("{{\"version\":\"{}\",\"stopped_unix_ms\":{ms}}}\n", env!("CARGO_PKG_VERSION"));
    crate::backup::write_stop_marker(store, &text).map_err(|e| format!("{}: {e}", store.join("clean-shutdown").display()))?;
    Ok(())
}

/// What a store has deployed: the schema recorded by `oliviadb schema apply` or by the server, or else the
/// schema of its DBD and PSB libraries. Does not open (and therefore never creates) an empty or missing
/// store directory (#921).
fn deployed(store: &Path, libs: &[PathBuf], name: &str) -> Result<Deployed, String> {
    if !store.exists() {
        return Err(refused_err(format!(
            "{}: directory does not exist (start oliviadb-server with the schema to deploy the first version of a new store, or create the directory and pass --lib for a DL/I store)",
            store.display()
        )));
    }
    if !vacant_store(store) {
        let sys = look_store(store)?;
        if let Some(d) = current_deployed(&sys, store)? {
            return Ok(d);
        }
    }
    if libs.is_empty() {
        return Err(refused_err(format!(
            "{}: no schema deployed (start oliviadb-server with the schema to deploy the first version of a new store, or pass --lib for a DL/I store)",
            store.display()
        )));
    }
    let (mut sc, _) = import_libraries(name, libs)?;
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

/// Format an unknown `--profile` usage error (exit 2), listing the schema's declared profiles
/// (matching `oliviadb-schema::codegen`; Refs OliviaDB/oliviadb#1163).
fn no_profile_err(sc: &oliviadb_schema::Schema, name: &str) -> String {
    if sc.profiles.is_empty() {
        usage_err(format!("no profile {name} (the schema declares no profiles)"))
    } else {
        let declared = sc.profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ");
        usage_err(format!("no profile {name} (the schema declares {declared})"))
    }
}

/// The options each command takes.
const FLAGS: &[(&str, &str, &str)] = &[
    ("schema", "check", "--json"),
    ("schema", "fmt", "--write"),
    ("schema", "json", ""),
    ("schema", "export", "--lib --name --json"),
    ("schema", "import-ddl", "--name --numeric --json"),
    ("schema", "plan", "--against --lib --json --fail-on-lost-access"),
    ("schema", "lock", "--against --lib"),
    ("schema", "apply", "--store --lib --json --fail-on-lost-access"),
    ("schema", "codegen", CODEGEN_FLAGS),
    ("schema", "client", CODEGEN_FLAGS),
    ("profile", "check", "--profile --json"),
];
const CODEGEN_FLAGS: &str = "--lang --out -o --profile --sdk --plural --package --validation --spring --api --admin";

/// An option of another command is ignored, as before 0.7.1, and said to be: a script that
/// passes one keeps its exit code until 0.8.0.
fn warn_foreign_options(kind: &str, sub: &str, given: &[String]) {
    let Some((_, _, own)) = FLAGS.iter().find(|(k, c, _)| *k == kind && *c == sub) else { return };
    for f in given.iter().filter(|f| !own.split_whitespace().any(|o| o == f.as_str())) {
        eprintln!("oliviadb {kind} {sub}: warning: {f} is ignored; 0.8.0 will refuse it");
    }
}

/// `oliviadb schema ...` (`kind` "schema") and `oliviadb profile ...` (`kind` "profile").
pub fn run(kind: &str, args: &[String], out: &mut dyn Write) -> Result<i32, String> {
    let Some(sub) = args.first() else { return Err(usage_err(format!("oliviadb {kind}: a subcommand is required\n{USAGE}"))) };
    let a = parse(&args[1..])?;
    // A flag the command would ignore is refused, so that `--json` never looks honoured when the
    // output is text (issue 263).
    if a.json && !matches!((kind, sub.as_str()), ("schema", "check" | "export" | "import-ddl" | "plan" | "apply") | ("profile", "check")) {
        return Err(usage_err(format!(
            "oliviadb {kind} {sub} does not take --json (its output is text); `schema check --json`, `profile check --json`, `schema export --json`, `schema import-ddl --json`, `schema plan --json` and `schema apply --json` write JSON"
        )));
    }
    if a.fail_on_lost && !matches!((kind, sub.as_str()), ("schema", "plan" | "apply")) {
        return Err(usage_err(format!("oliviadb {kind} {sub} does not take --fail-on-lost-access; `schema plan` and `schema apply` do")));
    }
    warn_foreign_options(kind, sub, &a.given);
    match (kind, sub.as_str()) {
        ("schema", "check") => {
            if a.files.is_empty() {
                return Err(usage_err("schema files are required"));
            }
            let mut code = 0;
            if a.json {
                let mut files_json = vec![];
                for f in &a.files {
                    let fname = f.display().to_string();
                    match load_new_diags(f)? {
                        Ok(sc) => {
                            let diags: Vec<serde_json::Value> = oliviadb_schema::lint::warnings(&sc)
                                .into_iter()
                                .chain(lock_warnings(f, &sc))
                                .map(|m| {
                                    serde_json::json!({
                                        "file": fname,
                                        "line": 1,
                                        "column": 1,
                                        "severity": "warning",
                                        "message": m,
                                    })
                                })
                                .collect();
                            files_json.push(serde_json::json!({
                                "file": fname,
                                "ok": true,
                                "aggregates": sc.aggregates.len(),
                                "indexes": sc.indexes.len(),
                                "profiles": sc.profiles.len(),
                                "diagnostics": diags,
                            }));
                        }
                        Err(ds) => {
                            code = 3;
                            let diags: Vec<serde_json::Value> = ds
                                .into_iter()
                                .map(|d| {
                                    serde_json::json!({
                                        "file": fname,
                                        "line": d.line,
                                        "column": d.col,
                                        "severity": "error",
                                        "message": d.msg,
                                    })
                                })
                                .collect();
                            files_json.push(serde_json::json!({
                                "file": fname,
                                "ok": false,
                                "diagnostics": diags,
                            }));
                        }
                    }
                }
                let doc = serde_json::json!({
                    "ok": code == 0,
                    "files": files_json,
                });
                w(out, &(doc.to_string() + "\n"))?;
                return Ok(code);
            }
            for f in &a.files {
                match load_new_diags(f)? {
                    Ok(sc) => {
                        w(
                            out,
                            &format!("{}: ok, {} aggregates, {} indexes, {} profiles\n", f.display(), sc.aggregates.len(), sc.indexes.len(), sc.profiles.len()),
                        )?;
                        // What passes and works but has no effect or costs more than it looks.
                        for m in oliviadb_schema::lint::warnings(&sc).into_iter().chain(lock_warnings(f, &sc)) {
                            w(out, &format!("{}: warning: {m}\n", f.display()))?;
                        }
                    }
                    Err(ds) => {
                        w(out, &oliviadb_schema::report(&f.display().to_string(), &ds))?;
                        code = 3;
                    }
                }
            }
            Ok(code)
        }
        // The lock of a file (the file itself is not touched), with the numbers a store has
        // deployed when one is named.
        ("schema", "lock") => {
            let f = one(&a)?;
            let mut sc = match load(f)? {
                Ok(s) => s,
                Err(e) => return w(out, &e).map(|_| 3),
            };
            let old = match &a.against {
                None => None,
                Some(store) => {
                    let old = deployed(store, &a.libs, &sc.name)?.schema;
                    let r = if store_has_files(store) {
                        settle(&mut sc, &oliviadb_schema::read_lock(f)?, &look_store(store)?, &old)
                    } else {
                        assign(&mut sc, &oliviadb_schema::read_lock(f)?, Some(&old), &|_| 0)
                    };
                    if let Err(e) = r {
                        return w(out, &e).map(|_| 3);
                    }
                    Some(old)
                }
            };
            let at = oliviadb_schema::lock_path(f);
            let lock = Lock::updated(&oliviadb_schema::read_lock(f)?, &sc, old.as_ref());
            std::fs::write(&at, lock.text()).map_err(|e| format!("{}: {e}", at.display()))?;
            w(out, &format!("wrote {}\n", at.display()))?;
            Ok(0)
        }
        ("schema", "fmt") => {
            let f = one(&a)?;
            let sc = match load(f)? {
                Ok(s) => s,
                Err(e) => return w(out, &e).map(|_| 3),
            };
            let source = std::fs::read_to_string(f).map_err(|e| crate::cli::path_err(f, e))?;
            if let Some(line) = oliviadb_schema::fmt::comment_line(&source) {
                let lost = "the formatter writes the schema without its // comments";
                if a.write {
                    eprintln!("oliviadb schema fmt: {}:{line}: not written: {lost}", f.display());
                    return Ok(3);
                }
                eprintln!("oliviadb schema fmt: {}:{line}: warning: {lost}: they are not shown", f.display());
            }
            if a.write {
                // The new form: the lock keeps the numbers, the text leaves them out.
                let mut sc = sc;
                let lock = Lock::updated(&oliviadb_schema::read_lock(f)?, &sc, None);
                unnumber(&mut sc);
                let text = oliviadb_schema::fmt::format(&sc);
                let at = oliviadb_schema::lock_path(f);
                if !lock.types.is_empty() {
                    std::fs::write(&at, lock.text()).map_err(|e| format!("{}: {e}", at.display()))?;
                }
                // The text is replaced only if, with the lock, it says the same numbers.
                let back = oliviadb_schema::load_with(&text, &lock).map_err(|d| oliviadb_schema::report(&f.display().to_string(), &d))?;
                if oliviadb_schema::canon::canonical(&back) != oliviadb_schema::canon::canonical(&sc) {
                    return Err(format!("{}: left as it is: the rewritten text would not give the same numbers", f.display()));
                }
                std::fs::write(f, &text).map_err(|e| format!("{}: {e}", f.display()))?;
            } else {
                w(out, &oliviadb_schema::fmt::format(&sc))?;
            }
            Ok(0)
        }
        ("schema", "json") => match load(one(&a)?)? {
            Ok(sc) => w(out, &(oliviadb_schema::canon::canonical(&sc) + "\n")).map(|_| 0),
            Err(e) => w(out, &e).map(|_| 3),
        },
        ("schema", "import-ddl") => {
            // A draft from relational DDL: the .olv text on standard output (notes and refusals
            // at its top as comments, and on standard error), or a JSON object (`schema`, `olv`,
            // `notes`, `refused`) with `--json`; exit 3 when anything was refused.
            if a.files.is_empty() {
                return Err(usage_err("one or more .sql files are required"));
            }
            let mut sql = String::new();
            for f in &a.files {
                sql.push_str(&read(f)?);
                sql.push_str(";\n");
            }
            let opts = oliviadb_schema::ddl::Options { name: a.name.clone(), numeric: a.numeric };
            let r = oliviadb_schema::ddl::import(&sql, &opts)?;
            if a.json {
                use oliviadb_core::json::Json;
                let schema_json = Json::parse(&oliviadb_schema::canon::canonical(&r.schema)).map_err(|e| e.to_string())?;
                let obj = Json::Obj(
                    [
                        ("notes".to_string(), Json::Arr(r.notes.iter().map(|s| Json::Str(s.clone())).collect())),
                        ("olv".to_string(), Json::Str(r.olv.clone())),
                        ("refused".to_string(), Json::Arr(r.refused.iter().map(|s| Json::Str(s.clone())).collect())),
                        ("schema".to_string(), schema_json),
                    ]
                    .into_iter()
                    .collect(),
                );
                w(out, &(obj.canonical() + "\n"))?;
            } else {
                w(out, &r.olv)?;
            }
            for m in &r.refused {
                eprintln!("oliviadb schema import-ddl: refused: {m}");
            }
            Ok(if r.refused.is_empty() { 0 } else { 3 })
        }
        ("schema", "export") => {
            if a.libs.is_empty() {
                return Err(usage_err("--lib DIR is required"));
            }
            let (sc, defaulted) = import_libraries(a.name.as_deref().unwrap_or("imported"), &a.libs)?;
            for d in &defaulted {
                eprintln!("oliviadb schema export: {d}");
            }
            let probs = oliviadb_schema::validate::validate(&sc);
            let text = if a.json { oliviadb_schema::canon::canonical(&sc) + "\n" } else { oliviadb_schema::fmt::format_unnumbered(&sc) };
            w(out, &text)?;
            for p in &probs {
                eprintln!("oliviadb schema export: {}", p.msg);
            }
            Ok(if probs.is_empty() { 0 } else { 3 })
        }
        ("schema", "plan") | ("schema", "apply") => {
            let file = one(&a)?;
            let emit_refusal = |out: &mut dyn Write, msg: &str| -> Result<i32, String> {
                if a.json {
                    let doc = serde_json::json!({
                        "breaking": true,
                        "refused": true,
                        "errors": msg.lines().filter(|l| !l.is_empty()).collect::<Vec<_>>(),
                    });
                    w(out, &(doc.to_string() + "\n"))?;
                } else {
                    w(out, msg)?;
                }
                Ok(3)
            };
            let mut new = match load(file)? {
                Ok(s) => s,
                Err(e) => return emit_refusal(out, &e),
            };
            let lock = oliviadb_schema::read_lock(file)?;
            let store = if sub == "apply" {
                a.store.clone().ok_or_else(|| usage_err("--store DIR is required"))?
            } else {
                a.against.clone().ok_or_else(|| usage_err("--against STORE|FILE is required"))?
            };
            let is_store = sub == "apply" || store.is_dir();
            let mut vacant = std::collections::BTreeSet::new();
            let (mut floor, mut set_aside) = (0, vec![]);
            if !store.exists() && (sub == "apply" || store.extension().is_none_or(|e| e != "olv")) {
                return Err(refused_err(format!("{}: the directory does not exist; nothing was created", store.display())));
            }
            let old = if is_store {
                let d = deployed(&store, &a.libs, &new.name)?;
                // A directory with no store yet has nothing deployed; nothing is made to find that out.
                if !vacant_store(&store) {
                    let sys = look_store(&store)?;
                    if let Err(e) = settle(&mut new, &lock, &sys, &d.schema) {
                        return emit_refusal(out, &e);
                    }
                    vacant = vacant_types(&sys, &d.schema, &new)?;
                } else if let Err(e) = assign(&mut new, &lock, Some(&d.schema), &|_| 0) {
                    return emit_refusal(out, &e);
                }
                (floor, set_aside) = (d.floor, d.set_aside);
                d.schema
            } else {
                match load(&store)? {
                    Ok(s) => {
                        if let Err(e) = assign(&mut new, &lock, Some(&s), &|_| 0) {
                            return emit_refusal(out, &e);
                        }
                        s
                    }
                    Err(e) => return emit_refusal(out, &e),
                }
            };
            // What `schema check` refuses is refused here when this change introduces it; what the
            // deployed schema already has, the server goes on serving (OliviaDB/oliviadb#258).
            let had: std::collections::BTreeSet<String> = oliviadb_schema::check::deploy_problems(&old).into_iter().map(|x| x.msg).collect();
            let introduced: Vec<_> = oliviadb_schema::check::deploy_problems(&new).into_iter().filter(|x| !had.contains(&x.msg)).collect();
            if !introduced.is_empty() {
                let mut msg = String::new();
                for x in introduced {
                    msg.push_str(&format!("{}: {}\n", file.display(), x.msg));
                }
                return emit_refusal(out, &msg);
            }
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
            let starts = is_store && p.breaking() && !p.changes.iter().any(|c| c.breaking && c.what != "schema") && new.version >= floor;
            if !is_store {
                // Without the data a removal cannot be told from one that orphans nodes: say what to give.
                for c in p.changes.iter_mut().filter(|c| c.change.starts_with("removed (its stored nodes would be orphaned)")) {
                    c.change += "; the plan was made without a store, which it needs to see that no node of the type is stored (--against STORE)";
                }
            }
            let change_val = |c: &oliviadb_schema::plan::Change| {
                serde_json::json!({
                    "breaking": c.breaking,
                    "change": c.change,
                    "warning": c.warning,
                    "what": c.what,
                })
            };
            let lost_refused = a.fail_on_lost && p.loses_access();
            let refused = lost_refused || p.breaking();
            let build_json = |applied: Option<(bool, bool)>| {
                let mut pc: Vec<serde_json::Value> = p.profile_changes.iter().map(change_val).collect();
                for line in &p.profiles {
                    if let Some((pname, rest)) = line.split_once(' ')
                        && rest != "changed"
                    {
                        pc.push(serde_json::json!({
                            "breaking": false,
                            "change": rest,
                            "warning": rest.ends_with("removed (its callers are refused)"),
                            "what": format!("profile {pname}"),
                        }));
                    }
                }
                let mut m = serde_json::Map::new();
                m.insert("breaking".into(), serde_json::json!(p.breaking()));
                if !p.build.is_empty() {
                    m.insert("build".into(), serde_json::json!(p.build));
                }
                m.insert("changes".into(), serde_json::Value::Array(p.changes.iter().map(change_val).collect()));
                m.insert("loses_access".into(), serde_json::json!(p.loses_access()));
                m.insert("profile_changes".into(), serde_json::Value::Array(pc));
                if !p.profiles.is_empty() {
                    m.insert("profiles".into(), serde_json::json!(p.profiles));
                }
                if lost_refused {
                    m.insert("refused".into(), serde_json::json!(true));
                    m.insert("reason".into(), serde_json::json!("access is lost (--fail-on-lost-access)"));
                } else if p.breaking() {
                    m.insert("refused".into(), serde_json::json!(true));
                    m.insert("reason".into(), serde_json::json!("breaking changes"));
                }
                if let Some((ok, lock_written)) = applied {
                    m.insert("applied".into(), serde_json::json!(ok));
                    if ok {
                        m.insert("schema".into(), serde_json::json!(p.deployed.name));
                        m.insert("version".into(), serde_json::json!(p.deployed.version));
                        m.insert("store".into(), serde_json::json!(store.display().to_string()));
                        m.insert("lock_written".into(), serde_json::json!(lock_written));
                    }
                }
                serde_json::Value::Object(m).to_string() + "\n"
            };
            if refused {
                if a.json {
                    let applied = if sub == "apply" { Some((false, false)) } else { None };
                    w(out, &build_json(applied))?;
                } else {
                    let text = p.to_text();
                    // A plan refused for lost access is not also called accepted.
                    w(out, text.strip_suffix("plan accepted\n").filter(|_| lost_refused).unwrap_or(&text))?;
                    if starts {
                        w(out, "a server on this store starts with this file; `schema apply` and `migrate` record it only with a higher version\n")?;
                    }
                    if lost_refused {
                        w(out, "plan refused: access is lost (--fail-on-lost-access)\n")?;
                    }
                }
                return Ok(3);
            }
            if sub == "apply" {
                let mark_clean = should_mark_clean_stop(&store);
                let mut sys = open_store(&store)?;
                crate::unique::offline(sys.db_at(0), &old, &p.deployed, &store)?;
                sys.deploy_schema(&oliviadb_schema::canon::canonical(&p.deployed)).map_err(|e| e.to_string())?;
                drop(sys);
                if mark_clean {
                    write_clean_stop_marker(&store)?;
                }
                let lock_written = write_lock(file, &p.deployed, Some(&old))?;
                if a.json {
                    w(out, &build_json(Some((true, lock_written))))?;
                } else {
                    w(out, &p.to_text())?;
                    if lock_written {
                        w(out, &format!("wrote {} (commit it)\n", oliviadb_schema::lock_path(file).display()))?;
                    }
                    w(out, &format!("deployed {} version {} in {}\n", p.deployed.name, p.deployed.version, store.display()))?;
                }
            } else if a.json {
                w(out, &build_json(None))?;
            } else {
                w(out, &p.to_text())?;
            }
            Ok(0)
        }
        // `schema client` is `codegen` for one profile (spec/sdk-dsl.md 1).
        ("schema", "codegen") | ("schema", "client") => {
            if sub == "client" && a.profile.is_none() {
                return Err(usage_err("--profile NAME is required (`oliviadb schema client` generates the typed code of one profile)"));
            }
            let sc = match load(one(&a)?)? {
                Ok(s) => s,
                Err(e) => return w(out, &e).map(|_| 3),
            };
            for n in &a.profiles {
                if sc.profile(n).is_none() {
                    return Err(no_profile_err(&sc, n));
                }
            }
            let loose = oliviadb_schema::numbers::unsettled(&sc);
            if !loose.is_empty() {
                return Err(format!(
                    "no lock file states the numbers of {}: generated code would guess them. Run `oliviadb schema lock FILE` (with `--against STORE` for a deployed store), commit the .lock file and generate again",
                    loose.join(", ")
                ));
            }
            let lang = a.lang.as_deref().ok_or_else(|| usage_err("--lang rust|java|ts|python|openapi is required"))?;
            let lang = oliviadb_schema::codegen::Lang::from_word(lang).ok_or_else(|| usage_err(format!("--lang {lang}: rust, java, ts, python or openapi")))?;
            if lang == oliviadb_schema::codegen::Lang::OpenApi && a.profile.is_none() {
                return Err(usage_err("--profile NAME is required for --lang openapi (the document is what one profile may do)"));
            }
            let dir = a.out.clone().ok_or_else(|| usage_err("--out DIR is required"))?;
            if a.spring && lang != oliviadb_schema::codegen::Lang::Java {
                return Err(usage_err("--spring is for --lang java"));
            }
            let mut opts = oliviadb_schema::codegen::dsl::DslOptions {
                profile: a.profile.clone().filter(|_| a.profiles.len() < 2),
                profiles: if a.profiles.len() < 2 { vec![] } else { a.profiles.clone() },
                package: a.package.clone(),
                validation: a.validation,
                spring: a.spring,
                api: match a.api.as_deref() {
                    None | Some("1") => 1,
                    Some("2") => 2,
                    Some(x) => return Err(usage_err(format!("--api {x}: 1 or 2"))),
                },
                admin: a.admin,
                ..Default::default()
            };
            if let Some(x) = &a.sdk {
                if lang != oliviadb_schema::codegen::Lang::Rust {
                    return Err(usage_err("--sdk is for --lang rust"));
                }
                opts.sdk = oliviadb_schema::codegen::Sdk::parse(x).map_err(usage_err)?;
            }
            for p in &a.plurals {
                let (t, w) = p.split_once('=').ok_or_else(|| usage_err(format!("--plural {p}: Type=plural")))?;
                opts.plurals.insert(t.to_string(), w.to_string());
            }
            // A name that cannot be written into the code: said with the line of the schema that has it first. Such
            // a name is always written in backquotes.
            if let Some((name, refused)) = oliviadb_schema::codegen::dsl::unwritable_name(&sc, lang, &opts) {
                let file = one(&a)?;
                let quoted = format!("`{name}`");
                let line = std::fs::read_to_string(file)
                    .ok()
                    .and_then(|t| t.lines().position(|l| l.contains(&quoted)))
                    .map_or(String::new(), |n| format!(":{}", n + 1));
                return w(out, &format!("{}{line}: {refused}\n", file.display())).map(|_| 3);
            }
            let files = match oliviadb_schema::codegen::dsl::generate(&sc, lang, &opts) {
                Ok(f) => f,
                Err(e) => return w(out, &format!("{}: {e}\n", one(&a)?.display())).map(|_| 3),
            };
            // Java's code for these compiles by overloading; a later release refuses them.
            if lang == oliviadb_schema::codegen::Lang::Java && opts.api != 2 {
                for m in oliviadb_schema::lint::overloads(&sc, &opts.plurals) {
                    w(out, &format!("warning: {m}\n"))?;
                }
            }
            for p in crate::generated::write_all(&dir, files.iter().map(|(p, t)| (p.as_str(), t.as_str())))? {
                w(out, &format!("wrote {}\n", p.display()))?;
            }
            if !opts.profiles.is_empty() {
                for note in oliviadb_schema::codegen::multi::unit(&sc, lang, &opts)?.notes {
                    w(out, &format!("{note}\n"))?;
                }
            }
            if opts.api != 2 && lang != oliviadb_schema::codegen::Lang::OpenApi {
                // Not for Java: the Spring integrations take the API 1 classes.
                if lang != oliviadb_schema::codegen::Lang::Java {
                    eprintln!(
                        "oliviadb codegen: deprecation: --api 1 is deprecated (keeps working through 0.7); use your classes as the model (EntityDb) or --api 2"
                    );
                }
                for note in oliviadb_schema::codegen::api1_mask_notes(&sc, &a.profiles)? {
                    w(out, &format!("{note}\n"))?;
                }
                for note in oliviadb_schema::codegen::dsl::case_notes(&sc, &opts)? {
                    w(out, &format!("{note}\n"))?;
                }
            }
            for note in oliviadb_schema::codegen::dsl::spring_notes(&sc, lang, &opts)? {
                w(out, &format!("{}\n", note))?;
            }
            Ok(0)
        }
        ("profile", "check") => {
            let f = one(&a)?;
            let fname = f.display().to_string();
            let sc = match load_diags(f)? {
                Ok(s) => s,
                Err(ds) => {
                    if a.json {
                        let diags: Vec<serde_json::Value> = ds
                            .into_iter()
                            .map(|d| {
                                serde_json::json!({
                                    "file": fname,
                                    "line": d.line,
                                    "column": d.col,
                                    "severity": "error",
                                    "message": d.msg,
                                })
                            })
                            .collect();
                        let doc = serde_json::json!({
                            "ok": false,
                            "file": fname,
                            "checks": [],
                            "diagnostics": diags,
                        });
                        w(out, &(doc.to_string() + "\n"))?;
                    } else {
                        w(out, &oliviadb_schema::report(&fname, &ds))?;
                    }
                    return Ok(3);
                }
            };
            if let Some(n) = &a.profile
                && sc.profile(n).is_none()
            {
                return Err(no_profile_err(&sc, n));
            }
            let r = oliviadb_schema::check::check(&sc, a.profile.as_deref());
            let has_fails = r.iter().any(|x| x.fails);
            if a.json {
                let checks: Vec<serde_json::Value> = r
                    .iter()
                    .map(|p| {
                        serde_json::json!({
                            "profile": p.profile,
                            "grant": p.grant,
                            "plan": p.plan,
                            "scans": p.scans,
                            "fails": p.fails,
                            "warning": p.warn,
                        })
                    })
                    .collect();
                let mut diags: Vec<serde_json::Value> = vec![];
                for p in &r {
                    if p.fails {
                        diags.push(serde_json::json!({
                            "file": fname,
                            "line": 1,
                            "column": 1,
                            "severity": "error",
                            "message": format!("profile {}: {}: {}", p.profile, p.grant, p.plan),
                        }));
                    }
                    if let Some(warn) = &p.warn {
                        diags.push(serde_json::json!({
                            "file": fname,
                            "line": 1,
                            "column": 1,
                            "severity": "warning",
                            "message": format!("profile {}: {}: {}", p.profile, p.grant, warn),
                        }));
                    }
                }
                let doc = serde_json::json!({
                    "ok": !has_fails,
                    "file": fname,
                    "checks": checks,
                    "diagnostics": diags,
                });
                w(out, &(doc.to_string() + "\n"))?;
            } else {
                w(out, &oliviadb_schema::check::declaration_lines(&sc, a.profile.as_deref()))?;
                w(out, &oliviadb_schema::check::to_text(&r))?;
            }
            Ok(if has_fails { 3 } else { 0 })
        }
        _ => Err(usage_err(format!("unknown command oliviadb {kind} {sub}\n{USAGE}"))),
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

    // OliviaDB/oliviadb#880: `import-ddl --json` emits machine-readable notes, refusals, olv and schema.
    #[test]
    fn import_ddl_json_emits_notes_and_schema() {
        let d = std::env::temp_dir().join(format!("oliviadb-import-ddl-json-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let sql = d.join("shop.sql");
        std::fs::write(
            &sql,
            "CREATE TABLE customer (id INTEGER PRIMARY KEY);\n\
             CREATE TABLE orders (customer_id INTEGER NOT NULL REFERENCES customer(id) ON DELETE RESTRICT, no INTEGER NOT NULL, PRIMARY KEY (customer_id, no));\n",
        )
        .unwrap();
        let mut out = Vec::new();
        let args = vec!["import-ddl".to_string(), sql.to_string_lossy().into_owned(), "--json".to_string()];
        let rc = super::run("schema", &args, &mut out).unwrap();
        assert_eq!(rc, 0);
        let text = String::from_utf8(out).unwrap();
        let v = oliviadb_core::json::Json::parse(&text).unwrap();
        let notes = v.get("notes").and_then(|x| x.as_arr()).expect("notes array");
        assert!(
            notes.iter().any(|n| n.as_str().is_some_and(|s| s.contains("ON DELETE RESTRICT") && s.contains("ref Customer on delete restrict"))),
            "{notes:?}"
        );
        assert!(v.get("refused").and_then(|x| x.as_arr()).is_some_and(|a| a.is_empty()));
        assert!(v.get("olv").and_then(|x| x.as_str()).is_some_and(|s| s.contains("// note:")));
        assert!(v.get("schema").and_then(|x| x.get("name")).and_then(|x| x.as_str()) == Some("imported"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
