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
use oliviadb_dli::System;
use oliviadb_dli::dbd::Dbd;
use oliviadb_dli::psb::Psb;
use oliviadb_schema::Schema;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const USAGE: &str = "  oliviadb schema  check FILE...
  oliviadb schema  fmt FILE [--write]
  oliviadb schema  json FILE
  oliviadb schema  export --lib DIR... [--name NAME] [--json]
  oliviadb schema  plan FILE --against STORE|FILE [--lib DIR...] [--json]
  oliviadb schema  apply FILE --store DIR [--lib DIR...]
  oliviadb codegen FILE --lang rust|ts|python|java --out DIR [--profile NAME] [--sdk version:REQ|path:DIR|git:URL[#REV]] [--plural Type=word]... [--package NAME]
  oliviadb schema  client FILE --lang rust|ts|python|java --profile NAME --out DIR [the options of codegen]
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
    plurals: Vec<String>,
    write: bool,
    json: bool,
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
            "--plural" => a.plurals.push(val()?),
            "--store" => a.store = Some(val()?.into()),
            "--name" => a.name = Some(val()?),
            "--profile" => a.profile = Some(val()?),
            "--write" => a.write = true,
            "--json" => a.json = true,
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

fn open_store(p: &Path) -> Result<System, String> {
    System::open(OsVfs::arc(), p.to_str().ok_or("path not UTF-8")?, oliviadb_core::Options::default()).map_err(|e| format!("{}: {e}", p.display()))
}

/// What a store has deployed: the schema recorded by `oliviadb schema apply`, or else the
/// schema of its DBD and PSB libraries.
fn deployed(store: &Path, libs: &[PathBuf], name: &str) -> Result<Schema, String> {
    let sys = open_store(store)?;
    if let Some(j) = sys.deployed_schema(u64::MAX).map_err(|e| e.to_string())? {
        return oliviadb_schema::canon::parse_json(&j).map_err(|e| format!("{}: the deployed schema: {e}", store.display()));
    }
    if libs.is_empty() {
        return Err(format!("{}: no schema deployed; give the store's DBD libraries (--lib) to plan against them", store.display()));
    }
    let mut sc = import_libraries(name, libs)?;
    sc.version = 0;
    Ok(sc)
}

fn w(out: &mut dyn Write, s: &str) -> Result<(), String> {
    out.write_all(s.as_bytes()).map_err(|e| e.to_string())
}

/// `oliviadb schema ...` (`kind` "schema") and `oliviadb profile ...` (`kind` "profile").
pub fn run(kind: &str, args: &[String], out: &mut dyn Write) -> Result<i32, String> {
    let Some(sub) = args.first() else { return Err(format!("oliviadb {kind}: a subcommand is required\n{USAGE}")) };
    let a = parse(&args[1..])?;
    match (kind, sub.as_str()) {
        ("schema", "check") => {
            if a.files.is_empty() {
                return Err("schema files are required".into());
            }
            let mut code = 0;
            for f in &a.files {
                match load(f)? {
                    Ok(sc) => w(
                        out,
                        &format!("{}: ok, {} aggregates, {} indexes, {} profiles\n", f.display(), sc.aggregates.len(), sc.indexes.len(), sc.profiles.len()),
                    )?,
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
            let old = if store.is_dir() {
                deployed(&store, &a.libs, &new.name)?
            } else {
                match load(&store)? {
                    Ok(s) => s,
                    Err(e) => return w(out, &e).map(|_| 2),
                }
            };
            let p = oliviadb_schema::plan::plan(&old, &new);
            if a.json {
                let ch: Vec<String> = p
                    .changes
                    .iter()
                    .map(|c| {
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
                    })
                    .collect();
                w(out, &format!("{{\"breaking\":{},\"changes\":[{}]}}\n", p.breaking(), ch.join(",")))?;
            } else {
                w(out, &p.to_text())?;
            }
            if p.breaking() {
                return Ok(2);
            }
            if sub == "apply" {
                let mut sys = open_store(&store)?;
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
            let lang = a.lang.as_deref().ok_or("--lang rust|java|ts|python is required")?;
            let lang = oliviadb_schema::codegen::Lang::from_word(lang).ok_or_else(|| format!("--lang {lang}: rust, java, ts or python"))?;
            let dir = a.out.clone().ok_or("--out DIR is required")?;
            let mut opts = oliviadb_schema::codegen::dsl::DslOptions { profile: a.profile.clone(), package: a.package.clone(), ..Default::default() };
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
            w(out, &oliviadb_schema::check::to_text(&r))?;
            Ok(if r.iter().any(|x| x.fails) { 2 } else { 0 })
        }
        _ => Err(format!("unknown command oliviadb {kind} {sub}\n{USAGE}")),
    }
}
