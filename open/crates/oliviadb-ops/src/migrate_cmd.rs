// SPDX-License-Identifier: Apache-2.0
//! `oliviadb migrate --dir DIR [--store DIR] [--server URL] ...` (docs/migrations.md): the ordered steps
//! of a directory. A step is a data step (`NAME.step`, run by [`oliviadb_backfill`] against a server's
//! network API) or a schema step (`NAME.olv`, a schema file planned against what the store has deployed
//! and applied to the store).
//!
//! Schema steps are **offline**: they are applied to the store directory with the server stopped, the way
//! `oliviadb schema apply` does; there is no network deploy call. Data steps need the server. So one
//! migration runs in two kinds of invocation, and each stops (exit 4) at the first step that is for the
//! other kind:
//!
//! * `--store DIR` without `--server`: applies the schema steps, stops at the first data step not yet done;
//! * `--server URL` (with `--store DIR`, read for the history only): runs the data steps, stops at the
//!   first schema step not yet applied.
//!
//! What a schema step did is recorded in the store's layout registry in the same commit that deploys its
//! schema, so after a crash the step is applied entirely or not at all and the next run goes on after it.
//! `DIR/migrations.json` in the store mirrors that history (and the data steps done) so that the run with
//! the server up can check the order without opening the store.

use crate::cli::usage_err;
use oliviadb_backfill::{Api, Options, Report, Runner, Step, http::HttpApi, parse_step};
use oliviadb_core::sha256;
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const USAGE: &str = "  oliviadb migrate --dir DIR [--store DIR] [--server URL] [--key-file FILE] [--ca-file FILE] [--dry-run] [--allow-breaking] [--materialize] [--rollback STEP]... [--page N] [--concurrency N] [--json]
              (steps are DIR/*.step data steps and DIR/*.olv schema steps, in the order of their names; schema steps
               are applied offline to --store with the server stopped, data steps run against --server; the API key:
               --key-file, or the variable OLIVIADB_KEY. --rollback STEP: run the inverse of a finished data step against --server. --materialize: a schema step that makes a field required with a backfill needs a finished `fill` step before it. Exit 4: the next step is for the other kind of run)";

/// A step of the directory.
pub enum Item {
    Schema { name: String, text: String, hash: String },
    Data(Step),
}

impl Item {
    pub fn name(&self) -> &str {
        match self {
            Item::Schema { name, .. } => name,
            Item::Data(s) => &s.name,
        }
    }
}

/// The steps of a directory: `*.step` and `*.olv`, in the order of their file names.
pub fn read_items(dir: &Path) -> Result<Vec<Item>, String> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| crate::cli::path_err(dir, e))?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "step" || x == "olv"))
        .collect();
    files.sort();
    let mut out: Vec<Item> = vec![];
    for p in files {
        let text = std::fs::read_to_string(&p).map_err(|e| crate::cli::path_err(&p, e))?;
        let name = p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string();
        if out.iter().any(|i| i.name() == name) {
            return Err(format!("two steps are named {name}"));
        }
        out.push(if p.extension().is_some_and(|x| x == "olv") {
            let hash = sha256::hex(&sha256::digest(text.as_bytes()));
            Item::Schema { name, text, hash }
        } else {
            Item::Data(parse_step(&name, &text)?)
        });
    }
    Ok(out)
}

/// What a step did in this run.
#[derive(Debug, Clone)]
pub struct Line {
    pub step: String,
    pub kind: &'static str,
    /// `applied`, `already applied`, `dry run`.
    pub status: String,
    pub report: Option<Report>,
}

/// How a run ended.
#[derive(Debug)]
pub enum End {
    Done,
    /// The next step is for the other kind of run (exit 4); the text says what to do.
    Paused(String),
    /// A schema step's plan has breaking changes and `--allow-breaking` was not given (exit 3); its plan.
    Refused(String),
}

pub struct Config<'a> {
    pub store: Option<&'a Path>,
    pub api: Option<&'a mut dyn Api>,
    pub opts: Options,
    pub allow_breaking: bool,
    /// `--materialize`: a schema step that makes an optional field required with a backfill runs only after a
    /// finished `for T fill F = ...` step of the directory has written the value into the nodes that hold none.
    pub materialize: bool,
    /// The (type path, field) pairs of `fill` steps that are done, in the order of the directory (filled in by the run).
    pub filled: Vec<(String, String)>,
}

const SIDECAR: &str = "migrations.json";

fn read_sidecar(store: &Path) -> Result<Value, String> {
    match std::fs::read_to_string(store.join(SIDECAR)) {
        Ok(t) => serde_json::from_str(&t).map_err(|e| format!("{}: {e}", store.join(SIDECAR).display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({"schema": {}, "data": {}})),
        Err(e) => Err(format!("{}: {e}", store.join(SIDECAR).display())),
    }
}

fn write_sidecar(store: &Path, v: &Value) -> Result<(), String> {
    let tmp = store.join(format!("{SIDECAR}.tmp"));
    // Written and synced through one handle: Windows flushes only a handle opened for writing.
    oliviadb_core::vfs::create_new_private(&tmp)
        .and_then(|mut f| std::io::Write::write_all(&mut f, (serde_json::to_string_pretty(v).unwrap() + "\n").as_bytes()).and_then(|()| f.sync_all()))
        .map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, store.join(SIDECAR)).map_err(|e| format!("{}: {e}", store.join(SIDECAR).display()))?;
    #[cfg(unix)]
    std::fs::File::open(store).and_then(|f| f.sync_all()).map_err(|e| format!("{}: {e}", store.display()))?;
    Ok(())
}

/// Records `name` as done in the mirror (`kind` is `schema` or `data`), refusing a changed step.
fn mirror(store: &Path, kind: &str, name: &str, hash: &str) -> Result<(), String> {
    let mut v = read_sidecar(store)?;
    match v[kind][name].as_str() {
        Some(h) if h == hash => return Ok(()),
        Some(h) => return Err(format!("{name}: the step was changed after it was recorded (hash {h}); a change is a new step")),
        None => {}
    }
    v[kind][name] = json!(hash);
    write_sidecar(store, &v)
}

/// The mirror's verdict on a step: `Some(true)` done, `Some(false)` not yet, an error when its text changed.
fn mirrored(store: &Path, kind: &str, name: &str, hash: &str) -> Result<bool, String> {
    match read_sidecar(store)?[kind][name].as_str() {
        Some(h) if h == hash => Ok(true),
        Some(h) => Err(format!("{name}: the step was changed after it was recorded (hash {h}); a change is a new step")),
        None => Ok(false),
    }
}

/// Plans a schema step against the store's deployed schema and applies it with its record in one commit.
fn schema_step(store: &Path, name: &str, text: &str, hash: &str, cfg: &Config) -> Result<StepResult, String> {
    let line = |status: &str| Line { step: name.to_string(), kind: "schema", status: status.to_string(), report: None };
    let new = oliviadb_schema::load(text).map_err(|d| oliviadb_schema::report(&format!("{name}.olv"), &d));
    // A dry run creates nothing: with no store yet, the step is planned against nothing deployed.
    if cfg.opts.dry_run && crate::schema_cmd::vacant_store(store) {
        let mut new = new?;
        let old = oliviadb_schema::Schema { name: new.name.clone(), version: 0, aggregates: vec![], indexes: vec![], profiles: vec![], views: vec![] };
        crate::schema_cmd::assign(&mut new, &Default::default(), Some(&old), &|_| 0)?;
        let p = oliviadb_schema::plan::plan_with(&old, &new, &|_, _| false);
        return Ok(Ok(Line { status: format!("dry run: {}", p.to_text().trim_end().replace('\n', "; ")), ..line("") }));
    }
    let mark_clean = crate::schema_cmd::should_mark_clean_stop(store);
    let mut sys = crate::schema_cmd::open_store(store)?;
    if let Some(r) = sys.migration_step(name).map_err(|e| e.to_string())? {
        let r: Value = serde_json::from_str(&r).map_err(|e| format!("{name}: its record is damaged: {e}"))?;
        if r["hash"].as_str() != Some(hash) {
            return Err(format!("{name}: the step was changed after it was recorded (hash {}); a change is a new step", r["hash"]));
        }
        drop(sys);
        mirror(store, "schema", name, hash)?;
        if mark_clean {
            crate::schema_cmd::write_clean_stop_marker(store)?;
        }
        return Ok(Ok(line("already applied")));
    }
    let mut new = new?;
    let (old, floor, set_aside) = match crate::schema_cmd::current_deployed(&sys, store)? {
        Some(d) => (d.schema, d.floor, d.set_aside),
        None => {
            (oliviadb_schema::Schema { name: new.name.clone(), version: 0, aggregates: vec![], indexes: vec![], profiles: vec![], views: vec![] }, 0, vec![])
        }
    };
    crate::schema_cmd::settle(&mut new, &Default::default(), &sys, &old)?;
    if old.name == new.name && new.version < floor {
        return Ok(Err(End::Refused(format!(
            "{name}: version {} is older than the deployed version {floor}{}: plan refused\n",
            new.version,
            if set_aside.is_empty() { String::new() } else { format!(" (its changes are set aside: {})", set_aside.join("; ")) }
        ))));
    }
    let vacant = crate::schema_cmd::vacant_types(&sys, &old, &new)?;
    let p = oliviadb_schema::plan::plan_with(&old, &new, &|a, t| vacant.contains(&(a.to_string(), t.to_string())));
    if p.breaking() && !cfg.allow_breaking {
        drop(sys);
        if mark_clean {
            crate::schema_cmd::write_clean_stop_marker(store)?;
        }
        return Ok(Err(End::Refused(format!(
            "{name}: {}plan refused: breaking changes (--allow-breaking applies them where the store holds no data they touch)\n",
            p.to_text()
        ))));
    }
    if p.breaking() {
        let left = crate::schema_cmd::not_forcible(&sys, &old, &p)?;
        if !left.is_empty() {
            let left: Vec<String> = left.iter().map(|c| format!("{}: {}", c.what, c.change)).collect();
            return Ok(Err(End::Refused(format!(
                "{name}: {}--allow-breaking does not apply these, as the server would not start with the file or would read stored data wrongly:\n{}\n",
                p.to_text(),
                left.join("\n")
            ))));
        }
    }
    if cfg.materialize {
        let missing: Vec<String> = p
            .becomes_required()
            .into_iter()
            .filter(|x| !cfg.filled.contains(x))
            .map(|(t, f)| format!("{t}.{f} (add a step `for {t} fill {f} = \"value\"` before this one)"))
            .collect();
        if !missing.is_empty() {
            drop(sys);
            if mark_clean {
                crate::schema_cmd::write_clean_stop_marker(store)?;
            }
            return Ok(Err(End::Refused(format!(
                "{name}: --materialize: the data of {} is not complete: no finished fill step before this schema step\n",
                missing.join(", ")
            ))));
        }
    }
    if cfg.opts.dry_run {
        drop(sys);
        if mark_clean {
            crate::schema_cmd::write_clean_stop_marker(store)?;
        }
        return Ok(Ok(Line { status: format!("dry run: {}", p.to_text().trim_end().replace('\n', "; ")), ..line("") }));
    }
    let record = json!({"hash": hash, "schema": p.deployed.name, "version": p.deployed.version, "breaking_allowed": p.breaking()}).to_string();
    crate::unique::offline(sys.db_at(0), &old, &p.deployed, store)?;
    sys.deploy_schema_step(&oliviadb_schema::canon::canonical(&p.deployed), name, &record).map_err(|e| e.to_string())?;
    drop(sys);
    mirror(store, "schema", name, hash)?;
    if mark_clean {
        crate::schema_cmd::write_clean_stop_marker(store)?;
    }
    Ok(Ok(line("applied")))
}

fn note_fill(filled: &mut Vec<(String, String)>, step: &Step) {
    if matches!(step.kind, oliviadb_backfill::Kind::Fill { .. }) {
        filled.push((step.types.join("/"), step.to.clone()));
    }
}

/// A step that ran, or the step's refusal.
type StepResult = Result<Line, End>;

/// A test's kill point: called with each step's name after it finished.
pub type AfterStep<'a> = &'a mut dyn FnMut(&str) -> Result<(), String>;

/// Runs the steps in order. `after_step` is called after each step finished (a test's kill point).
pub fn run_items(items: &[Item], mut cfg: Config, progress: &mut dyn FnMut(&str), mut after_step: Option<AfterStep>) -> Result<(Vec<Line>, End), String> {
    let mut lines = vec![];
    for it in items {
        let name = it.name().to_string();
        match it {
            Item::Schema { text, hash, .. } => {
                let store = cfg.store.ok_or_else(|| usage_err(format!("{name}: a schema step is applied to a store: --store DIR is required")))?;
                if cfg.api.is_some() {
                    // The server is up: the store is not ours to open. The mirror says whether the step was applied.
                    if mirrored(store, "schema", &name, hash)? {
                        progress(&format!("{name}: already applied"));
                        lines.push(Line { step: name, kind: "schema", status: "already applied".into(), report: None });
                        continue;
                    }
                    return Ok((
                        lines,
                        End::Paused(format!(
                            "{name} is a schema step: stop the server and run `oliviadb migrate --dir ... --store {}` (without --server), then start it and run this again",
                            store.display()
                        )),
                    ));
                }
                match schema_step(store, &name, text, hash, &cfg)? {
                    Ok(l) => {
                        progress(&format!("{name}: {}", l.status));
                        let dry = l.status.starts_with("dry run");
                        lines.push(l);
                        if dry {
                            // What follows depends on this step being applied.
                            return Ok((lines, End::Paused(format!("dry run stops at {name}: the steps after it are planned once it is applied"))));
                        }
                    }
                    Err(end) => return Ok((lines, end)),
                }
            }
            Item::Data(step) => {
                let Some(api) = cfg.api.as_deref_mut() else {
                    if let Some(store) = cfg.store
                        && mirrored(store, "data", &name, &step.hash)?
                    {
                        note_fill(&mut cfg.filled, step);
                        progress(&format!("{name}: already applied"));
                        lines.push(Line { step: name, kind: "data", status: "already applied".into(), report: None });
                        continue;
                    }
                    return Ok((
                        lines,
                        End::Paused(format!(
                            "{name} is a data step: start the server and run `oliviadb migrate --dir ... --server URL --store {}`",
                            cfg.store.map(|s| s.display().to_string()).unwrap_or_else(|| "DIR".into())
                        )),
                    ));
                };
                let mut reports = Runner::new(api, cfg.opts.clone(), progress).run(std::slice::from_ref(step))?;
                let r = reports.remove(0);
                if let (Some(store), false) = (cfg.store, cfg.opts.dry_run) {
                    mirror(store, "data", &name, &step.hash)?;
                }
                if !cfg.opts.dry_run {
                    note_fill(&mut cfg.filled, step);
                }
                lines.push(Line { step: name.clone(), kind: "data", status: r.status.clone(), report: Some(r) });
            }
        }
        if let Some(f) = after_step.as_deref_mut() {
            f(&name)?;
        }
    }
    Ok((lines, End::Done))
}

/// `--rollback NAME...`: undoes finished data steps, last file first (whatever order the names were given in), by
/// running each one's inverse against the server. A schema step is refused: schema steps only add.
pub fn rollback_items(items: &[Item], names: &[String], api: &mut dyn Api, opts: Options, progress: &mut dyn FnMut(&str)) -> Result<Vec<Line>, String> {
    let mut picked: Vec<&Step> = vec![];
    for n in names {
        match items.iter().find(|i| i.name() == n) {
            Some(Item::Data(s)) => picked.push(s),
            Some(Item::Schema { .. }) => return Err(format!("{n}: a schema step is not rolled back (schema steps only add; drop a field with a new step)")),
            None => return Err(format!("{n}: no such step in the directory")),
        }
    }
    let order = |s: &Step| items.iter().position(|i| i.name() == s.name);
    picked.sort_by_key(|s| std::cmp::Reverse(order(s)));
    let mut lines = vec![];
    for s in picked {
        let r = Runner::new(api, opts.clone(), progress).rollback(s)?;
        lines.push(Line { step: r.step.clone(), kind: "data", status: r.status.clone(), report: Some(r) });
    }
    Ok(lines)
}

/// The exit codes are the command's: 0 every step applied (or already was, or a dry run was made),
/// 1 failure (I/O, server error), 2 wrong usage, 3 a schema step was refused, 4 the next step is
/// for the other kind of run.
pub fn run(argv: &[String], out: &mut dyn Write) -> Result<i32, String> {
    let (mut server, mut dir, mut key_file, mut ca, mut store) = (None, None, None, None, None);
    let (mut dry, mut json, mut page, mut conc, mut brk, mut mat) = (false, false, None, None, false, false);
    let mut rollback: Vec<String> = vec![];
    let mut i = 0;
    while i < argv.len() {
        let flag = argv[i].as_str();
        let mut val = || -> Result<String, String> {
            i += 1;
            argv.get(i).cloned().ok_or_else(|| usage_err(format!("{flag} needs a value")))
        };
        match flag {
            "--server" => server = Some(val()?),
            "--dir" => dir = Some(PathBuf::from(val()?)),
            "--store" => store = Some(PathBuf::from(val()?)),
            "--key-file" => key_file = Some(PathBuf::from(val()?)),
            "--ca" | "--ca-file" => ca = Some(PathBuf::from(val()?)),
            "--page" => page = Some(val()?.parse::<usize>().map_err(|_| usage_err("--page takes a number (1 to 1000)"))?),
            "--concurrency" => conc = Some(val()?.parse::<usize>().map_err(|_| usage_err("--concurrency takes a number (1 to 64)"))?),
            "--dry-run" => dry = true,
            "--allow-breaking" => brk = true,
            "--materialize" => mat = true,
            "--rollback" => rollback.push(val()?),
            "--json" => json = true,
            _ => return Err(usage_err(format!("unknown argument {flag}\nusage:\n{USAGE}"))),
        }
        i += 1;
    }
    let dir = dir.ok_or_else(|| usage_err("--dir is required"))?;
    let items = read_items(&dir)?;
    if items.is_empty() {
        return Err(format!("{}: no *.step or *.olv files", dir.display()));
    }
    if server.is_none() && store.is_none() {
        return Err(usage_err("--server URL (data steps) or --store DIR (schema steps) is required"));
    }
    let mut api = match &server {
        Some(url) => {
            let key = crate::ndjson_cmd::read_key(key_file)?;
            Some(HttpApi::new(url, &key, crate::ndjson_cmd::ca_file(ca).as_deref())?)
        }
        None => None,
    };
    let opts = Options { dry_run: dry, page: page.unwrap_or(100), page_explicit: page.is_some(), concurrency: conc.unwrap_or(1), ..Options::default() };
    let mut progress = |l: &str| eprintln!("{l}");
    if !rollback.is_empty() {
        let api = api.as_mut().ok_or_else(|| usage_err("--rollback runs against a server: --server URL is required"))?;
        let lines = rollback_items(&items, &rollback, api, opts, &mut progress)?;
        if json {
            let v: Vec<_> = lines.iter().map(line_json).collect();
            let _ = writeln!(out, "[{}]", v.join(","));
        } else {
            for l in &lines {
                if let Some(r) = &l.report {
                    let _ = writeln!(out, "{}: {} ({} examined, {} copied, {} skipped)", r.step, r.status, r.examined, r.copied, r.skipped);
                }
            }
        }
        return Ok(0);
    }
    let cfg = Config { store: store.as_deref(), api: api.as_mut().map(|a| a as &mut dyn Api), opts, allow_breaking: brk, materialize: mat, filled: vec![] };
    let (lines, end) = run_items(&items, cfg, &mut progress, None)?;
    if json {
        let mut v: Vec<_> = lines.iter().map(line_json).collect();
        if let End::Refused(ref m) = end {
            let step = m.split_once(": ").map(|(s, _)| s).unwrap_or("");
            v.push(json!({"step": step, "kind": "schema", "status": "refused", "reason": m.trim_end()}).to_string());
        }
        let _ = writeln!(out, "[{}]", v.join(","));
    } else {
        for l in &lines {
            match &l.report {
                Some(r) => {
                    let _ = writeln!(out, "{}: {} ({} examined, {} copied, {} skipped)", r.step, r.status, r.examined, r.copied, r.skipped);
                }
                None => {
                    let _ = writeln!(out, "{}: {} (schema)", l.step, l.status);
                }
            }
        }
    }
    match end {
        End::Done => Ok(0),
        End::Paused(m) => {
            eprintln!("{m}");
            Ok(4)
        }
        End::Refused(m) => {
            if !json {
                let _ = write!(out, "{m}");
            }
            Ok(3)
        }
    }
}

fn line_json(l: &Line) -> String {
    let q = |s: &str| serde_json::to_string(s).unwrap();
    match &l.report {
        Some(r) => format!(
            "{{\"step\":{},\"kind\":\"data\",\"status\":{},\"examined\":{},\"copied\":{},\"skipped\":{},\"conflicts\":{}}}",
            q(&r.step),
            q(&r.status),
            r.examined,
            r.copied,
            r.skipped,
            r.conflicts
        ),
        None => format!("{{\"step\":{},\"kind\":\"schema\",\"status\":{}}}", q(&l.step), q(&l.status)),
    }
}
