// SPDX-License-Identifier: Apache-2.0
//! Remote NDJSON export and import of native aggregates over the HTTP(S) network API
//! (`oliviadb export`, `oliviadb import`; docs/operations.md).
//!
//! Both go through an API key and its access profile (no `admin` profile or `txn scope cross`
//! required), so grants, `rows` predicates, `fields`/`except` and `mask` rules apply.

use crate::{Api, call_listing, call_with_retry};
use oliviadb_core::sha256;
use serde_json::{Map, Value, json};
use std::collections::{HashSet, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct ExportOptions {
    /// Aggregate root or listing path (e.g. `Customer` or `Customer/C1/Account`).
    pub aggregate: String,
    /// When true, include each node's full visible subtree (`?tree=true`), automatically
    /// completing any cut child listings at the same snapshot version.
    pub tree: bool,
    /// Optional fixed snapshot version; when `None`, pinned from the first listing page.
    pub as_of: Option<u64>,
    /// Nodes per listing page (1 to 1000).
    pub page: usize,
    /// Whether `page` was asked for (`--page`): when not, a listing that the profile limits to fewer
    /// nodes per call is read with that many (#263).
    pub page_explicit: bool,
    /// Retries on 429/502/503/504 or transient connection errors, and initial back-off.
    pub retries: u32,
    pub backoff: Duration,
    /// With `tree`: how many subtrees of a page are read at the same time (1 to 64), each by a
    /// thread of its own on its own connection. The lines are written in the order of the listing
    /// whatever the order the reads finish in. 1: one after another.
    pub concurrency: usize,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            aggregate: String::new(),
            tree: false,
            as_of: None,
            page: 100,
            page_explicit: false,
            retries: 6,
            backoff: Duration::from_millis(200),
            concurrency: 1,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExportReport {
    pub aggregate: String,
    pub records: u64,
    pub as_of: Option<String>,
    pub tree: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ImportMode {
    #[default]
    Insert,
    Put,
}

impl ImportMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Insert => "insert",
            Self::Put => "put",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "insert" => Ok(Self::Insert),
            "put" => Ok(Self::Put),
            other => Err(format!("--mode {other:?}: expected insert or put")),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ImportOptions {
    pub mode: ImportMode,
    /// Concurrent worker threads (1 to 64); each input line runs as its own transaction.
    pub parallel: usize,
    /// Optional checkpoint file recording the input SHA-256, mode and completed 1-based line numbers.
    pub resume: Option<PathBuf>,
    /// Retries on 429/502/503/504 or transient connection errors, and initial back-off.
    pub retries: u32,
    pub backoff: Duration,
}

impl Default for ImportOptions {
    fn default() -> Self {
        Self { mode: ImportMode::Insert, parallel: 1, resume: None, retries: 6, backoff: Duration::from_millis(200) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusedLine {
    /// 1-based line number in the input NDJSON file.
    pub line: usize,
    pub path: Option<String>,
    pub status: Option<u16>,
    pub error: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub total: u64,
    pub imported: u64,
    pub skipped: u64,
    pub refused: Vec<RefusedLine>,
}

/// A record path as part of a request target: what cannot stand there (spaces, control
/// characters, `?`, `#` and the like) is encoded; `/` and the path's own `%XX` stay.
fn encode_path(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:@/%".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Percent-encode a query parameter value so server `query()` decoding recovers `s` verbatim
/// (important when a cursor already contains `%XX` escapes).
fn encode_query_value(s: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b':' | b',') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 15) as usize] as char);
        }
    }
    out
}

fn version_str(v: &Value) -> Option<String> {
    v.as_str().map(String::from).or_else(|| v.as_u64().map(|n| n.to_string()))
}

fn list_url(listing_path: &str, limit: usize, as_of: Option<&str>, after: Option<&str>) -> String {
    let mut q = format!("/v1/aggregates/{listing_path}?limit={}", limit.clamp(1, 1000));
    if let Some(v) = as_of {
        q.push_str("&as_of=");
        q.push_str(v);
    }
    if let Some(a) = after
        && !a.is_empty()
    {
        q.push_str("&after=");
        q.push_str(&encode_query_value(a));
    }
    q
}

/// Export one aggregate (or listing path) as NDJSON, one aggregate per line in the HTTP API's
/// JSON form, read at a single snapshot version.
pub fn export(api: &mut dyn Api, opts: &ExportOptions, out: &mut dyn Write) -> Result<ExportReport, String> {
    let agg = opts.aggregate.trim();
    if agg.is_empty() || agg.starts_with('/') || agg.ends_with('/') {
        return Err(format!("invalid --aggregate path {agg:?}"));
    }
    if opts.page == 0 || opts.page > 1000 {
        return Err("--page takes a number from 1 to 1000".into());
    }
    let mut pinned: Option<String> = opts.as_of.map(|v| v.to_string());
    let mut after: Option<String> = None;
    let mut records = 0u64;
    let mut size = opts.page;

    loop {
        let url = |n: usize| list_url(agg, n, pinned.as_deref(), after.as_deref());
        let page = call_listing(api, opts.retries, opts.backoff, &mut size, opts.page_explicit, &url).map_err(|e| format!("exporting {agg}: {e}"))?;
        if pinned.is_none() {
            pinned = version_str(&page["version"]);
        }
        let nodes = page["nodes"].as_array().ok_or_else(|| format!("exporting {agg}: listing answer has no nodes array"))?;
        // The subtrees of a page, read by `concurrency` threads at the same time when asked (issue 295: one
        // request per aggregate, one after the other, made 285 aggregates a second of a 20 000 customer export).
        let mut trees: Vec<Option<Value>> = vec![None; nodes.len()];
        if opts.tree && opts.concurrency > 1 && nodes.len() > 1 {
            trees = fetch_trees_parallel(api, opts, size, nodes, pinned.as_deref())?;
        }
        for (i, node) in nodes.iter().enumerate() {
            let item = if opts.tree {
                match trees[i].take() {
                    Some(t) => t,
                    None => {
                        let path = node["path"].as_str().ok_or("exported node has no path")?;
                        fetch_complete_tree(api, opts, &mut size, path, pinned.as_deref())?
                    }
                }
            } else {
                node.clone()
            };
            serde_json::to_writer(&mut *out, &item).map_err(|e| e.to_string())?;
            out.write_all(b"\n").map_err(|e| e.to_string())?;
            records += 1;
        }
        match page["next"].as_str() {
            Some(next) if !next.is_empty() => {
                if after.as_deref() == Some(next) {
                    return Err(format!("exporting {agg}: listing cursor {next:?} did not advance"));
                }
                after = Some(next.to_string());
            }
            _ => break,
        }
    }
    out.flush().map_err(|e| e.to_string())?;
    Ok(ExportReport { aggregate: agg.to_string(), records, as_of: pinned, tree: opts.tree })
}

/// The complete subtrees of `nodes`, in the order of `nodes`, read by `opts.concurrency` threads each on
/// its own handle of the API; the first failure (in the order of the nodes) is the answer.
fn fetch_trees_parallel(api: &mut dyn Api, opts: &ExportOptions, size: usize, nodes: &[Value], as_of: Option<&str>) -> Result<Vec<Option<Value>>, String> {
    if opts.concurrency > 64 {
        return Err("--concurrency takes a number from 1 to 64".into());
    }
    let n = opts.concurrency.min(nodes.len());
    let mut handles: Vec<Box<dyn Api + Send>> =
        (0..n).map(|_| api.fork().ok_or("this API cannot be shared between threads: --concurrency above 1 is not available")).collect::<Result<_, _>>()?;
    type Part = Vec<(usize, Result<Value, String>)>;
    let parts: Vec<Part> = std::thread::scope(|sc| {
        let hs: Vec<_> = handles
            .iter_mut()
            .enumerate()
            .map(|(t, h)| {
                sc.spawn(move || {
                    let mut size = size;
                    let mut out: Part = vec![];
                    for (i, node) in nodes.iter().enumerate().skip(t).step_by(n) {
                        let r = match node["path"].as_str() {
                            Some(path) => fetch_complete_tree(&mut **h, opts, &mut size, path, as_of),
                            None => Err("exported node has no path".to_string()),
                        };
                        let failed = r.is_err();
                        out.push((i, r));
                        if failed {
                            break;
                        }
                    }
                    out
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap_or_else(|_| vec![(usize::MAX, Err("an export thread panicked".to_string()))])).collect()
    });
    let mut trees: Vec<Option<Value>> = vec![None; nodes.len()];
    let mut first_err: Option<(usize, String)> = None;
    for (i, r) in parts.into_iter().flatten() {
        match r {
            Ok(v) => trees[i] = Some(v),
            Err(e) => {
                if first_err.as_ref().is_none_or(|(j, _)| i < *j) {
                    first_err = Some((i, e));
                }
            }
        }
    }
    match first_err {
        Some((_, e)) => Err(e),
        None => Ok(trees),
    }
}

/// Read `path?tree=true` at `as_of` and, if the server cut any child listing at its 1,000-node
/// tree budget (`"next": { "<parent>/<ChildType>": "<cursor>" }`), continue those listings at
/// the same version and merge every remaining child subtree into the JSON tree.
fn fetch_complete_tree(api: &mut dyn Api, opts: &ExportOptions, size: &mut usize, path: &str, as_of: Option<&str>) -> Result<Value, String> {
    let mut url = format!("/v1/aggregates/{path}?tree=true");
    if let Some(v) = as_of {
        url.push_str("&as_of=");
        url.push_str(v);
    }
    let mut tree = call_with_retry(api, opts.retries, opts.backoff, "GET", &url, None).map_err(|e| format!("exporting tree {path}: {e}"))?;
    let cuts = tree.as_object_mut().and_then(|o| o.remove("next"));
    if let Some(Value::Object(map)) = cuts {
        for (listing_path, cursor_val) in map {
            let Some((parent_path, child_type)) = listing_path.rsplit_once('/') else {
                return Err(format!("exporting tree {path}: malformed cut listing {listing_path:?}"));
            };
            let mut after = cursor_val.as_str().map(String::from);
            let mut extra = vec![];
            loop {
                let lurl = |n: usize| list_url(&listing_path, n, as_of, after.as_deref());
                let page = call_listing(api, opts.retries, opts.backoff, size, opts.page_explicit, &lurl)
                    .map_err(|e| format!("continuing cut tree {listing_path}: {e}"))?;
                let nodes = page["nodes"].as_array().ok_or_else(|| format!("continuing cut tree {listing_path}: no nodes array"))?;
                for child in nodes {
                    let cpath = child["path"].as_str().ok_or("cut tree child has no path")?;
                    let mut ctree = fetch_complete_tree(api, opts, size, cpath, as_of)?;
                    if let Some(obj) = ctree.as_object_mut() {
                        obj.remove("version");
                    }
                    extra.push(ctree);
                }
                match page["next"].as_str() {
                    Some(next) if !next.is_empty() => {
                        if after.as_deref() == Some(next) {
                            return Err(format!("continuing cut tree {listing_path}: cursor {next:?} did not advance"));
                        }
                        after = Some(next.to_string());
                    }
                    _ => break,
                }
            }
            if !append_children(&mut tree, parent_path, child_type, extra) {
                return Err(format!("exporting tree {path}: cut parent {parent_path:?} not found in tree"));
            }
        }
    }
    Ok(tree)
}

fn append_children(node: &mut Value, parent_path: &str, child_type: &str, extra: Vec<Value>) -> bool {
    let Some(obj) = node.as_object_mut() else {
        return false;
    };
    if obj.get("path").and_then(Value::as_str) == Some(parent_path) {
        let children = obj.entry("children").or_insert_with(|| Value::Object(Map::new()));
        if let Some(cmap) = children.as_object_mut() {
            let arr = cmap.entry(child_type).or_insert_with(|| Value::Array(vec![]));
            if let Some(list) = arr.as_array_mut() {
                list.extend(extra);
                return true;
            }
        }
        return false;
    }
    if let Some(Value::Object(cmap)) = obj.get_mut("children") {
        for arr in cmap.values_mut() {
            if let Some(list) = arr.as_array_mut() {
                for child in list {
                    if append_children(child, parent_path, child_type, extra.clone()) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Flatten one HTTP-API JSON aggregate (a single node or a `--tree` subtree with `children`)
/// into pre-order `/v1/txn` operations (`insert` or `put`). Returns `(root_path, ops)`.
pub fn flatten_tree(value: &Value, mode: ImportMode) -> Result<(String, Vec<Value>), String> {
    let mut ops = vec![];
    let root_path = push_node(value, mode.as_str(), &mut ops)?;
    Ok((root_path, ops))
}

fn push_node(value: &Value, op: &str, ops: &mut Vec<Value>) -> Result<String, String> {
    let obj = value.as_object().ok_or("expected a JSON object")?;
    let path = obj.get("path").and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or("missing string member \"path\"")?;
    let fields = obj.get("fields").and_then(Value::as_object).ok_or("missing object member \"fields\"")?;
    ops.push(json!({"op": op, "path": path, "fields": fields}));
    if let Some(children) = obj.get("children") {
        let cmap = children.as_object().ok_or("\"children\" must be an object")?;
        for (ctype, list) in cmap {
            let arr = list.as_array().ok_or_else(|| format!("children.{ctype} must be an array"))?;
            for child in arr {
                push_node(child, op, ops)?;
            }
        }
    }
    Ok(path.to_string())
}

fn file_sha256(path: &Path) -> Result<String, String> {
    let mut f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut h = sha256::Hasher::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("{}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(sha256::hex(&h.finish()))
}

struct ResumeLog {
    file: File,
}

impl ResumeLog {
    fn open(path: &Path, source: &str, mode: ImportMode) -> Result<(Self, HashSet<usize>), String> {
        let mut done = HashSet::new();
        if path.exists() {
            let mut had_header = false;
            let f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let mut lines = BufReader::new(f).lines();
            let first = lines.next().transpose().map_err(|e| format!("{}: {e}", path.display()))?;
            if let Some(header) = first {
                had_header = true;
                let h: Value = serde_json::from_str(&header).map_err(|e| format!("{}: bad resume header: {e}", path.display()))?;
                if h["source"].as_str() != Some(source) {
                    return Err(format!("{}: resume file belongs to a different input file", path.display()));
                }
                if h["mode"].as_str() != Some(mode.as_str()) {
                    return Err(format!("{}: resume file was recorded for --mode {}", path.display(), h["mode"].as_str().unwrap_or("?")));
                }
                for line in lines {
                    let line = line.map_err(|e| format!("{}: {e}", path.display()))?;
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    // A partial trailing line from an interrupted write is ignored cleanly.
                    if let Ok(n) = trimmed.parse::<usize>() {
                        done.insert(n);
                    }
                }
            }
            let mut file = OpenOptions::new().append(true).open(path).map_err(|e| format!("{}: {e}", path.display()))?;
            if !had_header {
                // An empty file (a run killed before its header was written): start it now, or
                // the next run would take the first checkpoint line for the header.
                writeln!(file, "{}", json!({"source": source, "mode": mode.as_str()})).map_err(|e| format!("{}: {e}", path.display()))?;
                file.flush().map_err(|e| format!("{}: {e}", path.display()))?;
            }
            Ok((Self { file }, done))
        } else {
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                oliviadb_core::vfs::private_dirs(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            let mut file =
                oliviadb_core::vfs::private_file().create(true).write(true).truncate(true).open(path).map_err(|e| format!("{}: {e}", path.display()))?;
            writeln!(file, "{}", json!({"source": source, "mode": mode.as_str()})).map_err(|e| format!("{}: {e}", path.display()))?;
            file.flush().map_err(|e| format!("{}: {e}", path.display()))?;
            Ok((Self { file }, done))
        }
    }

    fn record(&mut self, line: usize) -> Result<(), String> {
        writeln!(self.file, "{line}").map_err(|e| e.to_string())?;
        self.file.flush().map_err(|e| e.to_string())
    }
}

/// Import an NDJSON file of aggregates (single nodes or `--tree` subtrees), each line as its
/// own transaction, with bounded concurrency (`--parallel N`), optional `--resume` checkpoint,
/// and per-line refusal reporting.
pub fn import_file(api: &mut dyn Api, input: &Path, opts: &ImportOptions, progress: &mut dyn FnMut(&str)) -> Result<ImportReport, String> {
    if opts.parallel == 0 || opts.parallel > 64 {
        return Err("--parallel takes a number from 1 to 64".into());
    }
    if opts.parallel > 1 && api.fork().is_none() {
        return Err("this API cannot be shared between threads: --parallel above 1 is not available".into());
    }
    let source = file_sha256(input)?;
    let (resume_log, done) = match &opts.resume {
        Some(p) => {
            let (log, d) = ResumeLog::open(p, &source, opts.mode)?;
            (Some(Mutex::new(log)), d)
        }
        None => (None, HashSet::new()),
    };

    let f = File::open(input).map_err(|e| format!("{}: {e}", input.display()))?;
    let mut work: VecDeque<(usize, String)> = VecDeque::new();
    let mut total = 0u64;
    let mut skipped = 0u64;
    for (idx, line) in BufReader::new(f).lines().enumerate() {
        let line_no = idx + 1;
        let text = line.map_err(|e| format!("{}: line {line_no}: {e}", input.display()))?;
        if text.trim().is_empty() {
            continue;
        }
        total += 1;
        if done.contains(&line_no) {
            skipped += 1;
            continue;
        }
        work.push_back((line_no, text));
    }

    let mut report = ImportReport { total, imported: 0, skipped, refused: vec![] };
    if work.is_empty() {
        return Ok(report);
    }

    let skipped_now = std::sync::atomic::AtomicU64::new(0);
    let run_one = |client: &mut dyn Api, line_no: usize, raw: &str| -> Result<(), RefusedLine> {
        let val: Value = serde_json::from_str(raw).map_err(|e| RefusedLine { line: line_no, path: None, status: None, error: format!("invalid JSON: {e}") })?;
        let hint_path = val.get("path").and_then(Value::as_str).map(String::from);
        let (root_path, ops) = flatten_tree(&val, opts.mode).map_err(|e| RefusedLine { line: line_no, path: hint_path, status: None, error: e })?;
        let body = json!({"ops": ops});
        match call_with_retry(client, opts.retries, opts.backoff, "POST", "/v1/txn", Some(&body)) {
            Ok(_) => Ok(()),
            // A run that is resumed may have been cut between the write of a record and the
            // write of its line number in the resume file: the record is there, and the insert
            // of it is refused with 409. When every node of the line is stored as the line says,
            // it was imported before (OliviaDB/oliviadb#296).
            Err(e) if e.status == 409 && opts.resume.is_some() && opts.mode == ImportMode::Insert && stored_as_in_line(client, opts, &ops) => {
                skipped_now.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Ok(())
            }
            Err(e) => {
                let detail = e.detail();
                let msg = if detail.is_empty() { format!("HTTP {}", e.status) } else { detail };
                Err(RefusedLine { line: line_no, path: Some(root_path), status: Some(e.status), error: msg })
            }
        }
    };

    if opts.parallel == 1 || work.len() == 1 {
        for (line_no, raw) in work {
            match run_one(api, line_no, &raw) {
                Ok(()) => {
                    if let Some(log) = &resume_log {
                        log.lock().unwrap().record(line_no)?;
                    }
                    report.imported += 1;
                }
                Err(r) => {
                    progress(&format_refusal(&r));
                    report.refused.push(r);
                }
            }
        }
    } else {
        let n = opts.parallel.min(work.len());
        let mut handles: Vec<Box<dyn Api + Send>> = (0..n).map(|_| api.fork().ok_or("this API cannot be shared between threads")).collect::<Result<_, _>>()?;
        let queue = Mutex::new(work);
        let results: Vec<(u64, Vec<RefusedLine>, Option<String>)> = std::thread::scope(|sc| {
            let hs: Vec<_> = handles
                .iter_mut()
                .map(|client| {
                    let queue = &queue;
                    let resume_log = &resume_log;
                    sc.spawn(move || {
                        let mut imported = 0u64;
                        let mut refused = vec![];
                        let mut fatal = None;
                        loop {
                            let next = queue.lock().unwrap().pop_front();
                            let Some((line_no, raw)) = next else { break };
                            match run_one(&mut **client, line_no, &raw) {
                                Ok(()) => {
                                    if let Some(log) = resume_log
                                        && let Err(e) = log.lock().unwrap().record(line_no)
                                    {
                                        fatal = Some(e);
                                        break;
                                    }
                                    imported += 1;
                                }
                                Err(r) => refused.push(r),
                            }
                        }
                        (imported, refused, fatal)
                    })
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap_or_else(|_| (0, vec![], Some("an import worker panicked".into())))).collect()
        });
        let mut first_fatal = None;
        for (imp, refs, fatal) in results {
            report.imported += imp;
            report.refused.extend(refs);
            if let Some(e) = fatal {
                first_fatal.get_or_insert(e);
            }
        }
        if let Some(e) = first_fatal {
            return Err(e);
        }
        report.refused.sort_by_key(|r| r.line);
        for r in &report.refused {
            progress(&format_refusal(r));
        }
    }

    // Lines found stored as they are: not written by this run.
    let found = skipped_now.load(std::sync::atomic::Ordering::Relaxed);
    report.imported -= found.min(report.imported);
    report.skipped += found;
    Ok(report)
}

/// Whether every node an import line inserts is already stored with the fields the line gives
/// (a read through the same API key, so a field its profile hides makes the nodes differ and the
/// refusal stands).
fn stored_as_in_line(client: &mut dyn Api, opts: &ImportOptions, ops: &[Value]) -> bool {
    ops.iter().all(|op| {
        let (Some(path), Some(fields)) = (op["path"].as_str(), op["fields"].as_object()) else { return false };
        match call_with_retry(client, opts.retries, opts.backoff, "GET", &format!("/v1/aggregates/{}", encode_path(path)), None) {
            Ok(node) => fields.iter().all(|(k, v)| node["fields"].get(k) == Some(v)),
            Err(_) => false,
        }
    })
}

pub fn format_refusal(r: &RefusedLine) -> String {
    let error = crate::printable(&r.error);
    let path = r.path.as_deref().map(crate::printable);
    match (&path, r.status) {
        (Some(p), Some(st)) => format!("line {} ({p}): refused ({st}): {}", r.line, error),
        (Some(p), None) => format!("line {} ({p}): refused: {}", r.line, error),
        (None, Some(st)) => format!("line {}: refused ({st}): {}", r.line, error),
        (None, None) => format!("line {}: refused: {}", r.line, error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resumed_import_asks_for_a_path_that_stays_one_request() {
        assert_eq!(encode_path("Customer/a b\r\nX: y?z#"), "Customer/a%20b%0D%0AX:%20y%3Fz%23");
        assert_eq!(encode_path("Customer/a%2Fb/Txn/1~01,2"), "Customer/a%2Fb/Txn/1~01,2");
    }

    #[test]
    fn a_refusal_prints_no_control_characters() {
        let r = RefusedLine { line: 1, path: Some("a\u{1b}]0;x\u{7}".into()), status: Some(422), error: "bad\u{1b}[2J".into() };
        assert!(!format_refusal(&r).chars().any(char::is_control), "{:?}", format_refusal(&r));
    }

    #[test]
    fn flatten_tree_emits_preorder_ops_and_rejects_malformed_lines() {
        let tree = json!({
            "path": "Customer/C1",
            "fields": {"name": "Ada"},
            "layout": 1,
            "version": 9,
            "children": {
                "Account": [{
                    "path": "Customer/C1/Account/A1",
                    "fields": {"balance": "10.00"},
                    "children": {
                        "Txn": [{"path": "Customer/C1/Account/A1/Txn/1~01", "fields": {"amount": "1.00"}}]
                    }
                }]
            }
        });
        let (root, ops) = flatten_tree(&tree, ImportMode::Put).unwrap();
        assert_eq!(root, "Customer/C1");
        assert_eq!(ops.len(), 3);
        assert_eq!(ops[0], json!({"op": "put", "path": "Customer/C1", "fields": {"name": "Ada"}}));
        assert_eq!(ops[1], json!({"op": "put", "path": "Customer/C1/Account/A1", "fields": {"balance": "10.00"}}));
        assert_eq!(ops[2], json!({"op": "put", "path": "Customer/C1/Account/A1/Txn/1~01", "fields": {"amount": "1.00"}}));

        assert!(flatten_tree(&json!({"fields": {}}), ImportMode::Insert).is_err());
        assert!(flatten_tree(&json!({"path": "Customer/C1"}), ImportMode::Insert).is_err());
        assert!(flatten_tree(&json!("not-an-object"), ImportMode::Insert).is_err());
    }

    #[test]
    fn an_empty_resume_file_gets_its_header() {
        let dir = std::env::temp_dir().join(format!("olv-resume-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("r.resume");
        std::fs::write(&p, "").unwrap();
        let (mut log, done) = ResumeLog::open(&p, "abc", ImportMode::Insert).unwrap();
        assert!(done.is_empty());
        log.record(3).unwrap();
        drop(log);
        let (_log, done) = ResumeLog::open(&p, "abc", ImportMode::Insert).unwrap();
        assert_eq!(done, HashSet::from([3]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn encode_query_value_preserves_percent_escapes() {
        assert_eq!(encode_query_value("C%204%2Fx"), "C%25204%252Fx");
        assert_eq!(encode_query_value("A001"), "A001");
    }
}
