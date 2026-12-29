// SPDX-License-Identifier: Apache-2.0
//! `oliviadb bulk export|load|convert`: resumable file interchange through a server's native
//! socket, plus offline conversion between `ims-unload` (`spec/unload-format.md`) and bulk
//! NDJSON. The server enforces grants and masks page by page; this client only moves files.

use crate::admin::{BULK, Client};
use crate::bulk_format::{self, Format, Record};
use crate::cli::{refused_err, usage_err};
use oliviadb_core::vfs::{OsVfs, Vfs};
use oliviadb_dli::Runtime;
use oliviadb_dli::dbd::Dbd;
use oliviadb_dli::keyorder::KeyOrder;
use oliviadb_dli_view::unload::{HighValues, Refusals, Refused, TwinState, Written, ndjson_to_unload_with, retarget, unload_to_ndjson};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};

const PAGE: usize = 256;
const BATCH_BYTES: usize = 384 * 1024;
const MANIFEST: &str = "MANIFEST.json";

fn e(x: impl std::fmt::Display) -> String {
    x.to_string()
}

fn parse_runtime(s: &str) -> Result<Runtime, String> {
    match s {
        "ebcdic" => Ok(Runtime::EBCDIC),
        "ascii-be" => Ok(Runtime::ASCII_BE),
        "ascii-le" => Ok(Runtime::ASCII_LE),
        other => Err(usage_err(format!("--runtime {other:?}: must be ebcdic, ascii-be or ascii-le"))),
    }
}

#[derive(Default)]
struct Opts {
    socket: Option<PathBuf>,
    kind: Option<String>,
    path: Option<String>,
    format: Option<Format>,
    out: Option<PathBuf>,
    force: bool,
    input: Option<PathBuf>,
    job: Option<String>,
    dbd: Option<PathBuf>,
    runtime: Option<Runtime>,
    from: Option<String>,
    to: Option<String>,
    part_records: usize,
    as_of: Option<u64>,
    tree: bool,
    high_values: Option<HighValues>,
    key_order: bool,
}

fn parse(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts { part_records: 4096, ..Opts::default() };
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut val = || it.next().cloned().ok_or_else(|| usage_err(format!("{flag} needs a value")));
        match flag.as_str() {
            "--native-socket" => o.socket = Some(val()?.into()),
            "--kind" => o.kind = Some(val()?),
            "--path" => o.path = Some(val()?),
            "--format" => o.format = Some(Format::parse(&val()?).map_err(usage_err)?),
            "--tree" => o.tree = true,
            "--show-keys" => oliviadb_core::db::SHOW_KEYS.store(true, std::sync::atomic::Ordering::Relaxed),
            "--out" => o.out = Some(val()?.into()),
            "--force" => o.force = true,
            "--in" => o.input = Some(val()?.into()),
            "--job" => o.job = Some(val()?),
            "--dbd" => o.dbd = Some(val()?.into()),
            "--runtime" => o.runtime = Some(parse_runtime(&val()?)?),
            "--key-order" => match val()?.as_str() {
                "ebcdic" => o.key_order = true,
                other => return Err(usage_err(format!("--key-order {other:?}: the one value is ebcdic"))),
            },
            "--from" => o.from = Some(val()?),
            "--to" => o.to = Some(val()?),
            "--high-values" => o.high_values = Some(HighValues::parse(&val()?).map_err(usage_err)?),
            "--as-of" => o.as_of = Some(val()?.parse().map_err(|_| usage_err("--as-of takes a version"))?),
            "--part-records" => {
                o.part_records = val()?.parse().ok().filter(|n| (1..=1_000_000).contains(n)).ok_or_else(|| usage_err("--part-records: 1 to 1000000"))?
            }
            _ => return Err(usage_err(format!("unexpected argument {flag}"))),
        }
    }
    Ok(o)
}

pub fn run(args: &[String], out: &mut dyn Write) -> Result<i32, String> {
    let (sub, rest) = args.split_first().ok_or_else(|| usage_err("bulk needs export, load or convert"))?;
    let o = parse(rest)?;
    if o.force && sub != "convert" {
        return Err(usage_err(format!("--force belongs to bulk convert, not to bulk {sub}")));
    }
    let report = match sub.as_str() {
        "export" => export(&o)?,
        "load" => load(&o)?,
        "convert" => convert(&o)?,
        _ => return Err(usage_err("bulk needs export, load or convert")),
    };
    writeln!(out, "{report}").map_err(e)?;
    Ok(0)
}

/// Every field `--high-values keep:` names is a character field of the database.
fn check_fields(keep: &HighValues, dbd: &Dbd) -> Result<(), String> {
    match keep.unknown(dbd) {
        u if u.is_empty() => Ok(()),
        u => Err(usage_err(format!("--high-values: {} is no TYPE=C field of {}", u.join(", "), dbd.name))),
    }
}

fn load_dbd(path: &Path) -> Result<Dbd, String> {
    let src = fs::read_to_string(path).map_err(|x| crate::cli::path_err(path, x))?;
    Dbd::parse(&src).map_err(|x| format!("{}: {x}", path.display()))
}

fn sync_dir(dir: &Path) -> Result<(), String> {
    let text = dir.to_str().ok_or_else(|| format!("{}: not UTF-8", dir.display()))?;
    OsVfs.sync_dir(text).map_err(|x| format!("{}: {x}", dir.display()))
}

fn parent(p: &Path) -> &Path {
    p.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."))
}

/// `create_dir_all`, with the name of every directory it made (and of `dir` itself) synced
/// into its parent (OliviaDB/oliviadb#868).
fn create_dir_durably(dir: &Path) -> Result<(), String> {
    let mut made: Vec<&Path> = dir.ancestors().take_while(|a| !a.as_os_str().is_empty() && !a.exists()).collect();
    if made.is_empty() {
        made.push(dir);
    }
    oliviadb_core::vfs::private_dirs(dir).map_err(e)?;
    made.iter().rev().try_for_each(|d| sync_dir(parent(d)))
}

fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    let tmp = dir.join(format!(".{name}.tmp"));
    let mut f = oliviadb_core::vfs::create_new_private(&tmp).map_err(e)?;
    f.write_all(bytes).map_err(e)?;
    f.sync_all().map_err(e)?;
    fs::rename(&tmp, dir.join(name)).map_err(e)?;
    sync_dir(dir)?;
    Ok(())
}

fn sha_file(path: &Path) -> Result<String, String> {
    let mut f = File::open(path).map_err(e)?;
    let mut h = Sha256::new();
    let mut buf = vec![0; 1 << 16];
    loop {
        let n = f.read(&mut buf).map_err(e)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn is_root(rec: &Record) -> bool {
    rec.path.split('/').count() == 3
}

fn export(o: &Opts) -> Result<Value, String> {
    let (kind, path) = (o.kind.as_deref().ok_or_else(|| usage_err("--kind is required"))?, o.path.as_deref().ok_or_else(|| usage_err("--path is required"))?);
    let format = o.format.ok_or_else(|| usage_err("--format is required"))?;
    if o.tree && kind != "aggregate" {
        return Err(usage_err("--tree is only for --kind aggregate"));
    }
    let dir = o.out.as_deref().ok_or_else(|| usage_err("--out is required"))?;
    let socket = o.socket.as_deref().ok_or_else(|| usage_err("--native-socket is required"))?;
    let ims: Option<(Dbd, Runtime)> = if format == Format::ImsUnload {
        if kind != "dli" {
            return Err(usage_err("--format ims-unload requires --kind dli"));
        }
        let dbd_path = o.dbd.as_deref().ok_or_else(|| usage_err("--format ims-unload requires --dbd FILE"))?;
        let dbd = load_dbd(dbd_path)?;
        let root_listing = dbd.segments.first().map(|s| format!("{}/{}", dbd.name, s.name));
        if path != dbd.name && root_listing.as_deref() != Some(path) {
            return Err(usage_err(format!(
                "--format ims-unload requires --path {} (whole database) or {} (root listing), not {path:?}",
                dbd.name,
                root_listing.as_deref().unwrap_or("")
            )));
        }
        Some((dbd, o.runtime.unwrap_or(Runtime::EBCDIC)))
    } else {
        if o.dbd.is_some() {
            return Err(usage_err("--dbd is only used with --format ims-unload"));
        }
        if o.runtime.is_some() {
            return Err(usage_err("--runtime is only used with --format ims-unload"));
        }
        None
    };

    // The manifest is the resume point: it names the finished parts and the cursor after them.
    let mut m = match fs::read(dir.join(MANIFEST)) {
        Ok(b) => {
            let m: Value = serde_json::from_slice(&b).map_err(|x| format!("{MANIFEST}: {x}"))?;
            if m["kind"] != kind || m["path"] != path || m["format"] != format.name() || m["tree"].as_bool().unwrap_or(false) != o.tree {
                return Err("--out holds an export of another kind, path or format".into());
            }
            if o.as_of.is_some_and(|v| m["as_of"].as_str().and_then(|s| s.parse::<u64>().ok()) != Some(v)) {
                return Err("--as-of differs from the version of the export being resumed".into());
            }
            m
        }
        Err(_) => {
            // The directory is made when the server has answered: a refused export leaves none.
            if dir.exists() && fs::read_dir(dir).map_err(e)?.next().is_some() {
                return Err("--out is not empty and holds no export manifest".into());
            }
            json!({"kind": kind, "path": path, "format": format.name(), "tree": o.tree, "as_of": o.as_of.map(|v| v.to_string()),
                   "next": null, "complete": false, "parts": [], "records": 0})
        }
    };
    // Parts the manifest does not list were cut off by a crash; they are rewritten.
    let mut client = Client::connect(socket)?;
    let started = std::time::Instant::now();
    let mut fetched = 0u64;
    let mut pending: Vec<Record> = vec![];
    let mut server_next: Option<String> = m["next"].as_str().map(String::from);
    let mut server_done = m["complete"] == true;
    let was_complete = server_done;
    let ims_ref = ims.as_ref().map(|(d, rt)| (d, *rt));

    while m["complete"] != true {
        if format == Format::ImsUnload {
            while !server_done && (pending.len() < o.part_records || pending.iter().rposition(is_root).unwrap_or(0) == 0) {
                let mut q = vec![("method", "GET".to_string()), ("kind", kind.into()), ("path", path.into()), ("limit", PAGE.to_string())];
                if o.tree {
                    q.push(("tree", "true".to_string()));
                }
                if let Some(v) = m["as_of"].as_str() {
                    q.push(("as_of", v.into()));
                }
                if let Some(n) = &server_next {
                    q.push(("after", n.clone()));
                }
                let q: Vec<(&str, &str)> = q.iter().map(|(k, v)| (*k, v.as_str())).collect();
                let page = client.call(BULK, "export", &q, &[])?;
                if m["as_of"].is_null() {
                    m["as_of"] = json!(page["version"].to_string().trim_matches('"'));
                }
                let rows: Vec<Record> = serde_json::from_value(page["records"].clone()).map_err(e)?;
                pending.extend(rows);
                match page["next"].as_str() {
                    Some(n) => server_next = Some(n.to_string()),
                    None => {
                        server_next = None;
                        server_done = true;
                    }
                }
            }
            // Cut each .unl part on a level-1 root boundary so every part is a valid standalone
            // HDBUNL01 file (spec/unload-format.md).
            let split = if let Some((i, _)) = pending.iter().enumerate().skip(1).find(|(i, r)| *i >= o.part_records && is_root(r)) {
                Some(i)
            } else if !server_done {
                pending.iter().rposition(is_root).filter(|&i| i > 0)
            } else {
                None
            };
            let (chunk, done) = match split {
                Some(i) => (pending.drain(..i).collect::<Vec<_>>(), false),
                None => (std::mem::take(&mut pending), true),
            };
            create_dir_durably(dir)?;
            if !chunk.is_empty() {
                let name = format!("part-{:06}.{}", m["parts"].as_array().map_or(0, Vec::len), format.extension());
                let tmp = dir.join(format!(".{name}.tmp"));
                let mut f = oliviadb_core::vfs::create_new_private(&tmp).map_err(e)?;
                bulk_format::write_with(format, &mut f, &chunk, ims_ref)?;
                f.sync_all().map_err(e)?;
                fs::rename(&tmp, dir.join(&name)).map_err(e)?;
                m["parts"].as_array_mut().unwrap().push(json!({"file": name, "records": chunk.len(), "sha256": sha_file(&dir.join(&name))?}));
                m["records"] = json!(m["records"].as_u64().unwrap_or(0) + chunk.len() as u64);
                fetched += chunk.len() as u64;
                if done {
                    m["next"] = Value::Null;
                } else {
                    let last = &chunk.last().unwrap().path;
                    let cursor = if path.contains('/') { last.rsplit('/').next().unwrap_or(last) } else { last.as_str() };
                    m["next"] = json!(cursor);
                }
            } else if done {
                m["next"] = Value::Null;
            }
            m["complete"] = json!(done);
            write_atomic(dir, MANIFEST, &serde_json::to_vec_pretty(&m).map_err(e)?)?;
        } else {
            let mut records: Vec<Record> = vec![];
            let mut done = false;
            while records.len() < o.part_records {
                let mut q = vec![("method", "GET".to_string()), ("kind", kind.into()), ("path", path.into()), ("limit", PAGE.to_string())];
                if o.tree {
                    q.push(("tree", "true".to_string()));
                }
                if let Some(v) = m["as_of"].as_str() {
                    q.push(("as_of", v.into()));
                }
                if let Some(n) = m["next"].as_str() {
                    q.push(("after", n.into()));
                }
                let q: Vec<(&str, &str)> = q.iter().map(|(k, v)| (*k, v.as_str())).collect();
                let page = client.call(BULK, "export", &q, &[])?;
                if m["as_of"].is_null() {
                    m["as_of"] = json!(page["version"].to_string().trim_matches('"'));
                }
                let rows: Vec<Record> = serde_json::from_value(page["records"].clone()).map_err(e)?;
                records.extend(rows);
                match page["next"].as_str() {
                    Some(n) => m["next"] = json!(n),
                    None => {
                        done = true;
                        break;
                    }
                }
            }
            create_dir_durably(dir)?;
            if !records.is_empty() {
                // A part: one file, or for csv-table one file per record type (a table each).
                let index = m["part_count"].as_u64().unwrap_or(m["parts"].as_array().map_or(0, Vec::len) as u64);
                let mut groups: Vec<(Option<String>, Vec<Record>)> = vec![];
                if format == Format::CsvTable {
                    for r in std::mem::take(&mut records) {
                        let t = bulk_format::record_type(&r.path).to_string();
                        match groups.iter_mut().find(|(g, _)| g.as_deref() == Some(t.as_str())) {
                            Some((_, v)) => v.push(r),
                            None => groups.push((Some(t), vec![r])),
                        }
                    }
                } else {
                    groups.push((None, std::mem::take(&mut records)));
                }
                for (ty, group) in groups {
                    let name = match &ty {
                        Some(t) => format!("part-{index:06}.{}.{}", t.replace(['/', '\\'], "_"), format.extension()),
                        None => format!("part-{index:06}.{}", format.extension()),
                    };
                    let tmp = dir.join(format!(".{name}.tmp"));
                    let mut f = oliviadb_core::vfs::create_new_private(&tmp).map_err(e)?;
                    let mut entry = json!({"file": name, "records": group.len()});
                    if format == Format::CsvTable {
                        entry["type"] = json!(ty);
                        entry["columns"] = json!(bulk_format::write_table(&mut f, &group)?);
                    } else {
                        bulk_format::write(format, &mut f, &group)?;
                    }
                    f.sync_all().map_err(e)?;
                    fs::rename(&tmp, dir.join(&name)).map_err(e)?;
                    entry["sha256"] = json!(sha_file(&dir.join(&name))?);
                    m["parts"].as_array_mut().unwrap().push(entry);
                    m["records"] = json!(m["records"].as_u64().unwrap_or(0) + group.len() as u64);
                    fetched += group.len() as u64;
                }
                m["part_count"] = json!(index + 1);
            }
            m["complete"] = json!(done);
            write_atomic(dir, MANIFEST, &serde_json::to_vec_pretty(&m).map_err(e)?)?;
        }
    }
    let mut report = json!({"state": "complete", "records": m["records"], "fetched_now": fetched, "parts": m["parts"].as_array().map_or(0, Vec::len),
                            "as_of": m["as_of"], "elapsed_ms": started.elapsed().as_millis() as u64});
    if was_complete {
        report["note"] = json!(complete_note(&m["as_of"]));
    }
    Ok(report)
}

/// What a second run over a finished export says: it fetched nothing, and the data may have changed since.
fn complete_note(as_of: &Value) -> String {
    let version = as_of.as_str().map_or_else(|| as_of.to_string(), String::from);
    format!("this export is complete as of version {version} and nothing was fetched; use a new --out directory for a new snapshot")
}

/// The part files of an input, in order: one file, or the parts an export manifest lists.
fn inputs(input: &Path, format: Format) -> Result<Vec<PathBuf>, String> {
    if !input.is_dir() {
        return Ok(vec![input.into()]);
    }
    let manifest = crate::backup::read_brought(&input.join(MANIFEST), 16 << 20)?.ok_or("the export directory is incomplete: no manifest")?;
    let m: Value = serde_json::from_slice(&manifest).map_err(e)?;
    if m["complete"] != true || m["format"] != format.name() {
        return Err("the export directory is incomplete or of another format".into());
    }
    let mut out = vec![];
    for p in m["parts"].as_array().ok_or("bad manifest")? {
        // A part is a file of the directory itself: no path, no link, no device.
        let name = p["file"].as_str().ok_or("bad manifest")?;
        let mut parts = Path::new(name).components();
        if !matches!((parts.next(), parts.next()), (Some(std::path::Component::Normal(n)), None) if n == name) {
            return Err(format!("bad manifest: {name:?} is not the name of a file of the export"));
        }
        let f = input.join(name);
        if !fs::symlink_metadata(&f).map_err(|x| format!("{}: {x}", f.display()))?.is_file() {
            return Err(format!("{}: not a regular file", f.display()));
        }
        if sha_file(&f)? != p["sha256"].as_str().unwrap_or("") {
            return Err(format!("{}: checksum differs from the manifest", f.display()));
        }
        out.push(f);
    }
    Ok(out)
}

fn load(o: &Opts) -> Result<Value, String> {
    let format = o.format.ok_or_else(|| usage_err("--format is required"))?;
    if o.high_values.is_some() && format != Format::ImsUnload {
        return Err(usage_err("--high-values is only used with --format ims-unload"));
    }
    if format == Format::CsvTable {
        return Err(usage_err("--format csv-table is for export only; load a csv, ndjson or parquet export"));
    }
    let kind = o.kind.as_deref().unwrap_or(if format == Format::ImsUnload { "dli" } else { "aggregate" });
    if o.key_order && kind != "dli" {
        return Err(usage_err("--key-order is only used with --kind dli"));
    }
    if !matches!(kind, "aggregate" | "dli") {
        return Err(usage_err("--kind must be aggregate or dli"));
    }
    let ims: Option<(Dbd, Runtime)> = if format == Format::ImsUnload {
        if kind != "dli" {
            return Err(usage_err("--format ims-unload requires --kind dli"));
        }
        let dbd_path = o.dbd.as_deref().ok_or_else(|| usage_err("--format ims-unload requires --dbd FILE"))?;
        Some((load_dbd(dbd_path)?, o.runtime.unwrap_or(Runtime::EBCDIC)))
    } else {
        if o.dbd.is_some() {
            return Err(usage_err("--dbd is only used with --format ims-unload"));
        }
        if o.runtime.is_some() {
            return Err(usage_err("--runtime is only used with --format ims-unload"));
        }
        None
    };
    let (input, job) = (o.input.as_deref().ok_or_else(|| usage_err("--in is required"))?, o.job.as_deref().ok_or_else(|| usage_err("--job is required"))?);
    let socket = o.socket.as_deref().ok_or_else(|| usage_err("--native-socket is required"))?;
    let files = inputs(input, format)?;
    let mut h = Sha256::new();
    for f in &files {
        h.update(sha_file(f)?.as_bytes());
    }
    let source: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    let mut client = Client::connect(socket)?;
    let q = [("method", "GET"), ("kind", kind), ("job", job), ("source", source.as_str())];
    let status = client.call(BULK, "load", &q, &[])?;
    let start: u64 = status["next"].as_str().and_then(|s| s.parse().ok()).ok_or("bad load status")?;
    // A file of another character set or byte order than the server's is converted by the
    // server field by field. What cannot be converted, and what --high-values decides, is
    // settled here, over the whole file, before the first batch is sent.
    let keep = o.high_values.clone().unwrap_or_default();
    let convert_to = match (&ims, status["runtime"].as_str()) {
        (Some((dbd, from)), Some(to)) => {
            check_fields(&keep, dbd)?;
            Some(parse_runtime(to)?).filter(|to| to != from)
        }
        _ => None,
    };
    // A server that knows EBCDIC key order lists the databases that keep it, and compares
    // the character positions of this DBD with those of its own.
    let ordered = status["ebcdic_key_order"].as_array();
    if o.key_order && ordered.is_none() {
        return Err(refused_err("--key-order ebcdic: the server is of a version without EBCDIC key order"));
    }
    let key_ranges = ims.as_ref().filter(|_| ordered.is_some()).map(|(dbd, _)| String::from_utf8_lossy(&KeyOrder::from_dbd(dbd).to_bytes(dbd)).into_owned());
    let from_ebcdic = convert_to.is_some()
        && ims.as_ref().is_some_and(|(dbd, from)| {
            *from == Runtime::EBCDIC && (o.key_order || ordered.is_some_and(|l| l.iter().any(|n| n.as_str() == Some(dbd.name.as_str()))))
        });
    let mut key_report = Value::Null;
    let mut kept: BTreeMap<String, u64> = BTreeMap::new();
    if let (Some((dbd, rt)), Some(to)) = (&ims, convert_to) {
        let (mut refusals, mut total, mut twins) = (Refusals::default(), 0u64, TwinState::new());
        for f in &files {
            twins = bulk_format::read_ims_file(dbd, *rt, f, twins, from_ebcdic, |mut rec| {
                total += 1;
                match retarget(dbd, to, &keep, &rec.path, &mut rec.fields, &mut kept) {
                    Ok(_) => Ok(()),
                    Err(Refused::Fields(r)) => {
                        refusals.add(total, r);
                        Ok(())
                    }
                    Err(e) => Err(e.to_string()),
                }
            })
            .map_err(|x| format!("{}: {x}", f.display()))?;
        }
        if !refusals.is_empty() {
            return Err(refused_err(refusals.report(total, "record")));
        }
    }
    let dbd_for_load = ims.as_ref().map(|(d, _)| d.clone());
    let started = std::time::Instant::now();
    let (mut index, mut next, mut batch, mut size) = (0u64, start, vec![], 0usize);
    let mut flush = |client: &mut Client, batch: &mut Vec<Record>, size: &mut usize, next: &mut u64| -> Result<(), String> {
        if batch.is_empty() {
            return Ok(());
        }
        let mut body = json!({"kind": kind, "job": job, "source": source, "offset": next.to_string(), "records": batch});
        if o.key_order {
            body["key_order"] = json!("ebcdic");
        }
        if let Some(r) = &key_ranges {
            body["key_ranges"] = json!(r);
        }
        let r = client.call(BULK, "load", &[("method", "POST")], body.to_string().as_bytes())?;
        *next = r["next"].as_str().and_then(|s| s.parse().ok()).ok_or("bad load reply")?;
        if let Some(k) = r.get("key_order") {
            key_report = k.clone();
        }
        batch.clear();
        *size = 0;
        Ok(())
    };
    let mut push_record = |mut rec: Record| -> Result<(), String> {
        if let (Some(dbd), Some(to)) = (&dbd_for_load, convert_to) {
            rec.path = retarget(dbd, to, &keep, &rec.path, &mut rec.fields, &mut BTreeMap::new()).map_err(|x| x.to_string())?;
        }
        index += 1;
        if index <= start {
            return Ok(());
        }
        size += rec.path.len() + serde_json::to_string(&rec.fields).map_err(e)?.len() + 32;
        batch.push(rec);
        if batch.len() == PAGE || size >= BATCH_BYTES {
            flush(&mut client, &mut batch, &mut size, &mut next)?;
        }
        Ok(())
    };
    if let Some((dbd, rt)) = ims {
        let mut twins = TwinState::new();
        for f in &files {
            twins = bulk_format::read_ims_file(&dbd, rt, f, twins, false, &mut push_record).map_err(|x| format!("{}: {x}", f.display()))?;
        }
    } else {
        for f in &files {
            for rec in bulk_format::read_path(format, f)? {
                let rec = rec.map_err(|x| format!("{}: {x}", f.display()))?;
                push_record(rec)?;
            }
        }
    }
    flush(&mut client, &mut batch, &mut size, &mut next)?;
    let mut report = json!({"state": "complete", "records": next.to_string(), "resumed_from": start.to_string(),
                            "elapsed_ms": started.elapsed().as_millis() as u64});
    if o.high_values.is_some() {
        report["high_values_kept"] = json!(kept);
    }
    if !key_report.is_null() {
        report["key_order"] = key_report;
    }
    Ok(report)
}

/// Whether the two names are one file (through links of either kind).
fn same_file(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        matches!((fs::metadata(a), fs::metadata(b)), (Ok(x), Ok(y)) if x.dev() == y.dev() && x.ino() == y.ino())
    }
    #[cfg(not(unix))]
    {
        matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
    }
}

/// Writes `output` through `write`, into a new file beside it that takes its name only when
/// `write` succeeded (OliviaDB/oliviadb#1114). What is not a regular file (a device, a pipe) is
/// written to as it is; of a link, the file it names is replaced.
pub(crate) fn replace_when_done<T>(output: &Path, write: impl FnOnce(File) -> Result<T, String>) -> Result<T, String> {
    let name = |x: std::io::Error| format!("{}: {x}", output.display());
    let old = fs::metadata(output).ok();
    if old.as_ref().is_some_and(|m| !m.is_file()) {
        return write(fs::OpenOptions::new().write(true).open(output).map_err(name)?);
    }
    let target = if old.is_some() { fs::canonicalize(output).map_err(name)? } else { output.to_path_buf() };
    let file = target.file_name().ok_or_else(|| format!("--out {}: not a file name", output.display()))?;
    let tmp = parent(&target).join(format!(".{}.{}.tmp", file.to_string_lossy(), std::process::id()));
    // A new file is the user's alone; one that is there keeps its mode.
    let out = oliviadb_core::vfs::private_file().write(true).create_new(true).open(&tmp).map_err(name)?;
    let done = (|| {
        if let Some(m) = &old {
            out.set_permissions(m.permissions()).map_err(name)?;
        }
        let written = out.try_clone().map_err(e)?;
        let value = write(out)?;
        // The file and its name are durable before the command says it is complete.
        written.sync_all().map_err(name)?;
        fs::rename(&tmp, &target).map_err(name)?;
        sync_dir(parent(&target))?;
        Ok(value)
    })();
    if done.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    done
}

fn convert(o: &Opts) -> Result<Value, String> {
    let dbd_path = o.dbd.as_deref().ok_or_else(|| usage_err("--dbd is required"))?;
    let from = o.from.as_deref().ok_or_else(|| usage_err("--from is required (ims-unload or ndjson)"))?;
    let to = o.to.as_deref().ok_or_else(|| usage_err("--to is required (ndjson or ims-unload)"))?;
    let input = o.input.as_deref().ok_or_else(|| usage_err("--in is required"))?;
    let output = o.out.as_deref().ok_or_else(|| usage_err("--out is required"))?;
    let dbd = load_dbd(dbd_path)?;
    let rt = o.runtime.unwrap_or(Runtime::EBCDIC);
    let started = std::time::Instant::now();
    let inp = BufReader::new(File::open(input).map_err(|x| crate::cli::path_err(input, x))?);
    if same_file(input, output) {
        return Err(refused_err(format!("{}: --out is the --in file, which would be emptied; nothing was changed", output.display())));
    }
    if output.is_dir() {
        return Err(refused_err(format!("--out {}: is a directory; name the output file", output.display())));
    }
    if !matches!((from, to), ("ims-unload", "ndjson") | ("ndjson", "ims-unload")) {
        return Err(usage_err("--from and --to must be ims-unload -> ndjson or ndjson -> ims-unload"));
    }
    if o.high_values.is_some() && to != "ims-unload" {
        return Err(usage_err("--high-values is used when writing ims-unload (--from ndjson --to ims-unload)"));
    }
    let keep = o.high_values.clone().unwrap_or_default();
    check_fields(&keep, &dbd)?;
    let replaced = crate::cli::will_replace(output, o.force);
    let written = replace_when_done(output, |out| match from {
        "ims-unload" => unload_to_ndjson(&dbd, rt, inp, out).map(|records| Written { records, ..Written::default() }),
        _ => ndjson_to_unload_with(&dbd, rt, inp, out, false, &keep),
    })?;
    if replaced {
        crate::cli::warn_replaced(output);
    }
    let mut report = json!({"state": "complete", "from": from, "to": to, "records": written.records, "elapsed_ms": started.elapsed().as_millis() as u64});
    if o.high_values.is_some() {
        report["high_values_kept"] = json!(written.high_values_kept);
    }
    // Neither output format has a place for them: a server that loads the file takes the
    // character positions of its own library's DBD.
    report["key_ranges"] = json!(KeyOrder::from_dbd(&dbd).report(&dbd).keys);
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An export that the server did not accept leaves no directory behind (OliviaDB/oliviadb#1098).
    #[cfg(unix)]
    #[test]
    fn a_refused_export_leaves_no_directory() {
        let d = std::env::temp_dir().join(format!("obr{}", std::process::id()));
        let out = d.join("out");
        let args: Vec<String> = ["export", "--kind", "aggregate", "--path", "acme/A", "--format", "ndjson", "--native-socket"]
            .into_iter()
            .map(String::from)
            .chain([d.join("none.sock").display().to_string(), "--out".into(), out.display().to_string()])
            .collect();
        assert!(run(&args, &mut Vec::new()).is_err());
        assert!(!out.exists(), "a refused export left {}", out.display());
    }

    fn convert_to(d: &Path, input: &str, out: &Path) -> Result<i32, String> {
        fs::write(d.join("PDB.dbd"), "         DBD   NAME=PDB,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=S01,PARENT=0,BYTES=12\n         FIELD NAME=(K01,SEQ,U),BYTES=4,START=1\n         DBDGEN\n         FINISH\n         END\n").unwrap();
        fs::write(d.join("in"), input).unwrap();
        let args: Vec<String> = ["convert", "--from", "ndjson", "--to", "ims-unload", "--runtime", "ascii-be", "--dbd"]
            .into_iter()
            .map(String::from)
            .chain([d.join("PDB.dbd").display().to_string(), "--in".into(), d.join("in").display().to_string(), "--out".into(), out.display().to_string()])
            .collect();
        run(&args, &mut Vec::new())
    }

    /// `--out` is written only by a conversion that succeeded (OliviaDB/oliviadb#1114): a failed one
    /// leaves no file, or the old one whole.
    #[test]
    fn a_failed_conversion_leaves_out_as_it_was() {
        let d = std::env::temp_dir().join(format!("obc{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("sub")).unwrap();
        let good = "{\"path\":\"PDB/S01/0001\",\"fields\":{\"K01\":\"0001\"}}\n";
        let names = || {
            let mut v: Vec<String> = fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
            v.sort();
            v
        };
        fs::write(d.join("keep.out"), "precious notes\n").unwrap();
        assert!(convert_to(&d, "garbage\n", &d.join("keep.out")).is_err());
        assert_eq!(fs::read_to_string(d.join("keep.out")).unwrap(), "precious notes\n");
        assert!(convert_to(&d, "garbage\n", &d.join("new.out")).is_err());
        assert_eq!(names(), ["PDB.dbd", "in", "keep.out", "sub"], "a failed conversion left a file");
        assert!(convert_to(&d, good, &d.join("keep.out")).is_ok());
        assert!(fs::read(d.join("keep.out")).unwrap().starts_with(b"HDBUNL"));
        #[cfg(unix)]
        {
            // A link stays a link: the file it names is replaced.
            fs::write(d.join("target"), "old").unwrap();
            std::os::unix::fs::symlink(d.join("target"), d.join("link")).unwrap();
            assert!(convert_to(&d, good, &d.join("link")).is_ok());
            assert!(d.join("link").symlink_metadata().unwrap().is_symlink());
            assert!(fs::read(d.join("target")).unwrap().starts_with(b"HDBUNL"));
            // A device is written to as it is.
            assert!(convert_to(&d, good, Path::new("/dev/null")).is_ok());
        }
        let why = convert_to(&d, good, &d.join("sub")).unwrap_err();
        assert!(why.contains("--out") && why.contains("is a directory"), "{why}");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn the_note_of_a_finished_export_names_its_version() {
        assert!(complete_note(&json!("42")).starts_with("this export is complete as of version 42 and nothing was fetched"));
    }
}

#[cfg(test)]
mod export_input_tests {
    use super::*;

    #[test]
    fn a_part_is_a_regular_file_of_the_export_directory() {
        let d = std::env::temp_dir().join(format!("obi{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("out/sub")).unwrap();
        fs::write(d.join("secret.ndjson"), "s\n").unwrap();
        fs::write(d.join("out/sub/p.ndjson"), "s\n").unwrap();
        fs::write(d.join("out/p.ndjson"), "s\n").unwrap();
        let sha = sha_file(&d.join("secret.ndjson")).unwrap();
        let try_part = |name: &str| {
            let m = serde_json::json!({"complete": true, "format": Format::Ndjson.name(), "parts": [{"file": name, "sha256": sha}]});
            fs::write(d.join("out").join(MANIFEST), m.to_string()).unwrap();
            inputs(&d.join("out"), Format::Ndjson)
        };
        assert!(try_part("p.ndjson").is_ok());
        let absolute = d.join("secret.ndjson").display().to_string();
        for name in ["../secret.ndjson", "sub/p.ndjson", "./p.ndjson", "", "..", absolute.as_str()] {
            assert!(try_part(name).is_err(), "{name:?}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(d.join("secret.ndjson"), d.join("out/link")).unwrap();
            assert!(try_part("link").unwrap_err().contains("not a regular file"));
        }
        let _ = fs::remove_dir_all(&d);
    }
}
