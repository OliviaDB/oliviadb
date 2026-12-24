// SPDX-License-Identifier: Apache-2.0
//! `oliviadb bulk export|load|convert`: resumable file interchange through a server's native
//! socket, plus offline conversion between `ims-unload` (`spec/unload-format.md`) and bulk
//! NDJSON. The server enforces grants and masks page by page; this client only moves files.

use crate::admin::{BULK, Client};
use crate::bulk_format::{self, Format, Record};
use oliviadb_core::vfs::{OsVfs, Vfs};
use oliviadb_dli::Runtime;
use oliviadb_dli::dbd::Dbd;
use oliviadb_dli_view::unload::{TwinState, ndjson_to_unload, unload_to_ndjson};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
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
        other => Err(format!("--runtime {other:?}: must be ebcdic, ascii-be or ascii-le")),
    }
}

#[derive(Default)]
struct Opts {
    socket: Option<PathBuf>,
    kind: Option<String>,
    path: Option<String>,
    format: Option<Format>,
    out: Option<PathBuf>,
    input: Option<PathBuf>,
    job: Option<String>,
    dbd: Option<PathBuf>,
    runtime: Option<Runtime>,
    from: Option<String>,
    to: Option<String>,
    part_records: usize,
    as_of: Option<u64>,
    tree: bool,
}

fn parse(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts { part_records: 4096, ..Opts::default() };
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut val = || it.next().cloned().ok_or_else(|| format!("{flag} needs a value"));
        match flag.as_str() {
            "--native-socket" => o.socket = Some(val()?.into()),
            "--kind" => o.kind = Some(val()?),
            "--path" => o.path = Some(val()?),
            "--format" => o.format = Some(Format::parse(&val()?)?),
            "--tree" => o.tree = true,
            "--out" => o.out = Some(val()?.into()),
            "--in" => o.input = Some(val()?.into()),
            "--job" => o.job = Some(val()?),
            "--dbd" => o.dbd = Some(val()?.into()),
            "--runtime" => o.runtime = Some(parse_runtime(&val()?)?),
            "--from" => o.from = Some(val()?),
            "--to" => o.to = Some(val()?),
            "--as-of" => o.as_of = Some(val()?.parse().map_err(|_| "--as-of takes a version")?),
            "--part-records" => o.part_records = val()?.parse().ok().filter(|n| (1..=1_000_000).contains(n)).ok_or("--part-records: 1 to 1000000")?,
            _ => return Err(format!("unexpected argument {flag}")),
        }
    }
    Ok(o)
}

pub fn run(args: &[String], out: &mut dyn Write) -> Result<i32, String> {
    let (sub, rest) = args.split_first().ok_or("bulk needs export, load or convert")?;
    let o = parse(rest)?;
    let report = match sub.as_str() {
        "export" => export(&o)?,
        "load" => load(&o)?,
        "convert" => convert(&o)?,
        _ => return Err("bulk needs export, load or convert".into()),
    };
    writeln!(out, "{report}").map_err(e)?;
    Ok(0)
}

fn load_dbd(path: &Path) -> Result<Dbd, String> {
    let src = fs::read_to_string(path).map_err(|x| format!("{}: {x}", path.display()))?;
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
    fs::create_dir_all(dir).map_err(e)?;
    made.iter().rev().try_for_each(|d| sync_dir(parent(d)))
}

fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    let tmp = dir.join(format!(".{name}.tmp"));
    let mut f = File::create(&tmp).map_err(e)?;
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
    let (kind, path) = (o.kind.as_deref().ok_or("--kind is required")?, o.path.as_deref().ok_or("--path is required")?);
    let format = o.format.ok_or("--format is required")?;
    if o.tree && kind != "aggregate" {
        return Err("--tree is only for --kind aggregate".into());
    }
    let dir = o.out.as_deref().ok_or("--out is required")?;
    let socket = o.socket.as_deref().ok_or("--native-socket is required")?;
    let ims: Option<(Dbd, Runtime)> = if format == Format::ImsUnload {
        if kind != "dli" {
            return Err("--format ims-unload requires --kind dli".into());
        }
        let dbd_path = o.dbd.as_deref().ok_or("--format ims-unload requires --dbd FILE")?;
        let dbd = load_dbd(dbd_path)?;
        let root_listing = dbd.segments.first().map(|s| format!("{}/{}", dbd.name, s.name));
        if path != dbd.name && root_listing.as_deref() != Some(path) {
            return Err(format!(
                "--format ims-unload requires --path {} (whole database) or {} (root listing), not {path:?}",
                dbd.name,
                root_listing.as_deref().unwrap_or("")
            ));
        }
        Some((dbd, o.runtime.unwrap_or(Runtime::EBCDIC)))
    } else {
        if o.dbd.is_some() {
            return Err("--dbd is only used with --format ims-unload".into());
        }
        if o.runtime.is_some() {
            return Err("--runtime is only used with --format ims-unload".into());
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
            create_dir_durably(dir)?;
            if fs::read_dir(dir).map_err(e)?.next().is_some() {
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
            if !chunk.is_empty() {
                let name = format!("part-{:06}.{}", m["parts"].as_array().map_or(0, Vec::len), format.extension());
                let tmp = dir.join(format!(".{name}.tmp"));
                let mut f = File::create(&tmp).map_err(e)?;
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
                    let mut f = File::create(&tmp).map_err(e)?;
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
    Ok(json!({"state": "complete", "records": m["records"], "fetched_now": fetched, "parts": m["parts"].as_array().map_or(0, Vec::len),
              "as_of": m["as_of"], "elapsed_ms": started.elapsed().as_millis() as u64}))
}

/// The part files of an input, in order: one file, or the parts an export manifest lists.
fn inputs(input: &Path, format: Format) -> Result<Vec<PathBuf>, String> {
    if !input.is_dir() {
        return Ok(vec![input.into()]);
    }
    let m: Value = serde_json::from_slice(&fs::read(input.join(MANIFEST)).map_err(e)?).map_err(e)?;
    if m["complete"] != true || m["format"] != format.name() {
        return Err("the export directory is incomplete or of another format".into());
    }
    let mut out = vec![];
    for p in m["parts"].as_array().ok_or("bad manifest")? {
        let f = input.join(p["file"].as_str().ok_or("bad manifest")?);
        if sha_file(&f)? != p["sha256"].as_str().unwrap_or("") {
            return Err(format!("{}: checksum differs from the manifest", f.display()));
        }
        out.push(f);
    }
    Ok(out)
}

fn load(o: &Opts) -> Result<Value, String> {
    let format = o.format.ok_or("--format is required")?;
    if format == Format::CsvTable {
        return Err("--format csv-table is for export only; load a csv, ndjson or parquet export".into());
    }
    let kind = o.kind.as_deref().unwrap_or(if format == Format::ImsUnload { "dli" } else { "aggregate" });
    if !matches!(kind, "aggregate" | "dli") {
        return Err("--kind must be aggregate or dli".into());
    }
    let ims: Option<(Dbd, Runtime)> = if format == Format::ImsUnload {
        if kind != "dli" {
            return Err("--format ims-unload requires --kind dli".into());
        }
        let dbd_path = o.dbd.as_deref().ok_or("--format ims-unload requires --dbd FILE")?;
        Some((load_dbd(dbd_path)?, o.runtime.unwrap_or(Runtime::EBCDIC)))
    } else {
        if o.dbd.is_some() {
            return Err("--dbd is only used with --format ims-unload".into());
        }
        if o.runtime.is_some() {
            return Err("--runtime is only used with --format ims-unload".into());
        }
        None
    };
    let (input, job) = (o.input.as_deref().ok_or("--in is required")?, o.job.as_deref().ok_or("--job is required")?);
    let socket = o.socket.as_deref().ok_or("--native-socket is required")?;
    let files = inputs(input, format)?;
    let mut h = Sha256::new();
    for f in &files {
        h.update(sha_file(f)?.as_bytes());
    }
    let source: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    let mut client = Client::connect(socket)?;
    let q = [("method", "GET"), ("kind", kind), ("job", job), ("source", source.as_str())];
    let start: u64 = client.call(BULK, "load", &q, &[])?["next"].as_str().and_then(|s| s.parse().ok()).ok_or("bad load status")?;
    let started = std::time::Instant::now();
    let (mut index, mut next, mut batch, mut size) = (0u64, start, vec![], 0usize);
    let flush = |client: &mut Client, batch: &mut Vec<Record>, size: &mut usize, next: &mut u64| -> Result<(), String> {
        if batch.is_empty() {
            return Ok(());
        }
        let body = json!({"kind": kind, "job": job, "source": source, "offset": next.to_string(), "records": batch});
        let r = client.call(BULK, "load", &[("method", "POST")], body.to_string().as_bytes())?;
        *next = r["next"].as_str().and_then(|s| s.parse().ok()).ok_or("bad load reply")?;
        batch.clear();
        *size = 0;
        Ok(())
    };
    let mut push_record = |rec: Record| -> Result<(), String> {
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
            twins = bulk_format::read_ims_file(&dbd, rt, f, twins, &mut push_record).map_err(|x| format!("{}: {x}", f.display()))?;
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
    Ok(json!({"state": "complete", "records": next.to_string(), "resumed_from": start.to_string(),
              "elapsed_ms": started.elapsed().as_millis() as u64}))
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

fn convert(o: &Opts) -> Result<Value, String> {
    let dbd_path = o.dbd.as_deref().ok_or("--dbd is required")?;
    let from = o.from.as_deref().ok_or("--from is required (ims-unload or ndjson)")?;
    let to = o.to.as_deref().ok_or("--to is required (ndjson or ims-unload)")?;
    let input = o.input.as_deref().ok_or("--in is required")?;
    let output = o.out.as_deref().ok_or("--out is required")?;
    let dbd = load_dbd(dbd_path)?;
    let rt = o.runtime.unwrap_or(Runtime::EBCDIC);
    let started = std::time::Instant::now();
    let inp = BufReader::new(File::open(input).map_err(|x| format!("{}: {x}", input.display()))?);
    if same_file(input, output) {
        return Err(format!("{}: --out is the --in file, which would be emptied; nothing was changed", output.display()));
    }
    let out = File::create(output).map_err(|x| format!("{}: {x}", output.display()))?;
    let written = out.try_clone().map_err(e)?;
    let count = match (from, to) {
        ("ims-unload", "ndjson") => unload_to_ndjson(&dbd, rt, inp, out)?,
        ("ndjson", "ims-unload") => ndjson_to_unload(&dbd, rt, inp, out, false)?,
        _ => return Err("--from and --to must be ims-unload -> ndjson or ndjson -> ims-unload".into()),
    };
    // The file and its name are durable before the command says it is complete.
    written.sync_all().map_err(|x| format!("{}: {x}", output.display()))?;
    sync_dir(parent(output))?;
    Ok(json!({"state": "complete", "from": from, "to": to, "records": count, "elapsed_ms": started.elapsed().as_millis() as u64}))
}
