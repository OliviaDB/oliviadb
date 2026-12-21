// SPDX-License-Identifier: Apache-2.0
//! `POST /v1/admin/pitr/seal`: seal a recovery cut on the running server (issue 293).
//!
//! `oliviadb pitr archive` needs stopped stores. The cut it seals is a version at which every
//! tree's write-ahead log holds all commits up to it and every later commit is after it. This
//! route makes the same cut on the live trees, so that an operator can name a version (and the
//! WAL segment that holds it) without stopping the server: it takes the newest version any tree
//! has issued (or the last completed millisecond), and in each tree, under that tree's write lock,
//! appends an empty synced batch at the cut when the tree has not reached it (`Db::seal_version`).
//! A tree observes the cut, so each commit after the seal is at a later version in every tree.
//! Copying the retained WAL files to an archive is still `oliviadb pitr archive` on stopped stores.

use crate::{App, Caller, Problem};
use oliviadb_core::Db;
use oliviadb_core::clock::{Clock, LOGICAL_BITS, SystemClock};
use oliviadb_mcp::Profile;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub(crate) const PATH: &str = "/v1/admin/pitr/seal";
pub(crate) const BEGIN_PATH: &str = "/v1/admin/pitr/begin";

/// Runs a closure on a tree under its write lock.
type With<'a> = Box<dyn Fn(&mut dyn FnMut(&mut Db)) + 'a>;

/// The server's trees: report name and how to run a closure on each.
fn trees(app: &App) -> Vec<(&'static str, With<'_>)> {
    let mem = app.core.memory();
    vec![
        ("memory/durable", Box::new(move |f| mem.with_tree(true, |db| f(db)))),
        ("memory/session", Box::new(move |f| mem.with_tree(false, |db| f(db)))),
        ("memory/state", Box::new(move |f| mem.state.with_tree(|db| f(db)))),
    ]
}

pub(crate) fn handle(app: &App, caller: &Caller, method: &str, query: &BTreeMap<String, String>, body: &[u8]) -> Result<(u16, Value), Problem> {
    if !caller.identity.profiles.contains(&Profile::Admin) {
        return Err(Problem::new(403, "forbidden", "sealing a recovery cut needs the admin profile"));
    }
    if method != "POST" {
        return Err(Problem::new(405, "method-not-allowed", "sealing a recovery cut is a POST"));
    }
    if !body.is_empty() || !query.is_empty() {
        return Err(Problem::new(400, "invalid-request", "sealing a recovery cut takes no parameters"));
    }
    let (cut, report) = seal_cut(app)?;
    Ok((200, json!({"version": cut.to_string(), "trees": report})))
}

/// Seal a cut in every tree (the work of `POST /v1/admin/pitr/seal`): the version and, per tree,
/// the active log's sequence.
pub(crate) fn seal_cut(app: &App) -> Result<(u64, Vec<Value>), Problem> {
    let trees = trees(app);
    // The newest version issued so far, or the end of the last completed millisecond.
    let wall = (SystemClock.now_millis().saturating_sub(1) << LOGICAL_BITS) | ((1 << LOGICAL_BITS) - 1);
    let mut cut = wall;
    for (_, with) in &trees {
        with(&mut |db| cut = cut.max(db.last_ts()));
    }
    if cut == u64::MAX {
        return Err(Problem::new(500, "internal", "the version space is exhausted"));
    }
    let mut report = vec![];
    for (name, with) in &trees {
        let mut row = json!({"tree": name});
        with(&mut |db| match db.seal_version(cut) {
            Ok(()) => row["wal_sequence"] = json!(db.wal_sequence().to_string()),
            Err(e) => row["error"] = json!(e.to_string()),
        });
        report.push(row);
    }
    if let Some(bad) = report.iter().find(|r| r.get("error").is_some()) {
        return Err(Problem::new(500, "internal", format!("the cut was not sealed in every tree: {bad}")));
    }
    Ok((cut, report))
}

/// `POST /v1/admin/pitr/begin` with `{"out": "/absolute/new/directory"}`: take the baseline of
/// point-in-time recovery on the running server. In each tree, under its write lock, the
/// memtable is flushed, WAL retention is switched on, the live tables are hard-linked and the
/// manifest and logs copied (`Db::checkpoint`): the writes of one tree wait for a copy of a few
/// small files, not for the data. The trees are taken one after the other, each at its own
/// version; the baseline's version is the newest of them and the answer lists each.
pub(crate) fn begin(app: &App, caller: &Caller, method: &str, body: &[u8]) -> Result<(u16, Value), Problem> {
    if !caller.identity.profiles.contains(&Profile::Admin) {
        return Err(Problem::new(403, "forbidden", "taking a baseline needs the admin profile"));
    }
    if method != "POST" {
        return Err(Problem::new(405, "method-not-allowed", "taking a baseline is a POST"));
    }
    let req: Value = serde_json::from_slice(body).map_err(|e| Problem::new(400, "invalid-request", format!("the body is {{\"out\": DIRECTORY}}: {e}")))?;
    let out = req
        .get("out")
        .and_then(Value::as_str)
        .filter(|o| std::path::Path::new(o).is_absolute() && req.as_object().is_some_and(|m| m.len() == 1))
        .ok_or_else(|| Problem::new(400, "invalid-request", "the body is {\"out\": ABSOLUTE DIRECTORY}"))?;
    let out = std::path::Path::new(out);
    if out.exists() {
        return Err(Problem::new(409, "conflict", "the baseline directory exists; give a new one"));
    }
    let parent = out
        .parent()
        .and_then(|p| std::fs::canonicalize(p).ok())
        .ok_or_else(|| Problem::new(400, "invalid-request", "the parent of the baseline directory must exist"))?;
    let trees = trees(app);
    let mut server_dir = None;
    for (_, with) in &trees {
        with(&mut |db| server_dir = std::path::Path::new(db.dir()).parent().and_then(|p| p.parent()).and_then(|p| std::fs::canonicalize(p).ok()));
    }
    let server_dir = server_dir.ok_or_else(|| Problem::new(500, "internal", "the server directory is unknown"))?;
    if parent.starts_with(&server_dir) {
        return Err(Problem::new(400, "invalid-request", "the baseline must be outside the server directory"));
    }
    // A second begin while WAL retention is on is an operator's mistake, not a server fault (issue 595):
    // 409, with no file system path of the server.
    let mut retained = false;
    for (_, with) in &trees {
        with(&mut |db| retained |= db.retains_wal());
    }
    if retained {
        return Err(Problem::new(
            409,
            "conflict",
            "WAL retention is already on (a baseline was taken); end it with `oliviadb pitr end` first, then take a new baseline",
        ));
    }
    let internal = |e: String| Problem::new(500, "internal", e);
    let id = oliviadb_ops::pitr::baseline_id().map_err(internal)?;
    std::fs::create_dir(out).map_err(|e| internal(format!("{}: {e}", out.display())))?;
    let mut taken = vec![];
    let mut failure = None;
    for (i, (name, with)) in trees.iter().enumerate() {
        let dest = out.join(i.to_string());
        let marker = oliviadb_ops::pitr::retention_marker(&id, i);
        with(&mut |db| match db.checkpoint(&dest.to_string_lossy(), Some(&marker)) {
            Ok(t) => taken.push(t),
            Err(e) => failure = Some(format!("{name}: {e}")),
        });
        if failure.is_some() {
            break;
        }
    }
    if failure.is_none() {
        match oliviadb_ops::pitr::finish_online_baseline(&server_dir, out, &id, &taken) {
            Ok(v) => {
                let rows: Vec<Value> = trees
                    .iter()
                    .zip(&taken)
                    .map(|((name, _), (log, ver))| json!({"tree": name, "wal_sequence": log.to_string(), "version": ver.to_string()}))
                    .collect();
                return Ok((200, json!({"version": v.to_string(), "trees": rows})));
            }
            Err(e) => failure = Some(e),
        }
    }
    let _ = std::fs::remove_dir_all(out);
    let note = if taken.is_empty() { "" } else { "; WAL retention stays on in the trees already taken (pitr end turns it off)" };
    Err(internal(format!("the baseline was not taken: {}{note}", failure.unwrap_or_default())))
}

/// What the server's own archive schedule (`pitr_archive` in the configuration) did, for
/// `/metrics`: the recovery point is the last cycle that sealed a cut, shipped it and (with an
/// object store) uploaded it, so `oliviadb_pitr_archive_lag_seconds` is how much recent work a
/// loss of the data disk would lose, at most.
#[derive(Default)]
pub struct ArchiveStatus {
    enabled: AtomicBool,
    started_ms: AtomicU64,
    last_ok_ms: AtomicU64,
    last_version: AtomicU64,
    shipped_bytes: AtomicU64,
    uploaded_bytes: AtomicU64,
    ok: AtomicU64,
    failed: AtomicU64,
    /// Cycles that shipped nothing because nothing was committed since the last shipped cut.
    skipped: AtomicU64,
    last_error: std::sync::Mutex<String>,
}

impl ArchiveStatus {
    /// The exposition lines for `/metrics` (nothing when the schedule is not configured).
    pub(crate) fn metrics(&self, t: &mut String) {
        use std::fmt::Write;
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        let now = SystemClock.now_millis();
        let since = self.last_ok_ms.load(Ordering::Relaxed).max(self.started_ms.load(Ordering::Relaxed));
        let _ =
            writeln!(t, "# TYPE oliviadb_pitr_archive_lag_seconds gauge\noliviadb_pitr_archive_lag_seconds {:.3}", now.saturating_sub(since) as f64 / 1000.0);
        let _ = writeln!(t, "# TYPE oliviadb_pitr_archive_last_success_timestamp_seconds gauge");
        let _ = writeln!(t, "oliviadb_pitr_archive_last_success_timestamp_seconds {}", self.last_ok_ms.load(Ordering::Relaxed) / 1000);
        // A version is 64 bits (wall clock in ms shifted left 16, plus a counter): above 2^53, which a Prometheus
        // sample (a float64) cannot hold. So the time is a gauge and the exact version a label (issue 596).
        let version = self.last_version.load(Ordering::Relaxed);
        let _ = writeln!(
            t,
            "# TYPE oliviadb_pitr_archive_version_timestamp_seconds gauge\noliviadb_pitr_archive_version_timestamp_seconds {}",
            (version >> 16) / 1000
        );
        let _ = writeln!(t, "# TYPE oliviadb_pitr_archive_info gauge\noliviadb_pitr_archive_info{{version=\"{version}\"}} 1");
        let _ = writeln!(t, "# TYPE oliviadb_pitr_archive_runs_total counter");
        let _ = writeln!(t, "oliviadb_pitr_archive_runs_total{{result=\"ok\"}} {}", self.ok.load(Ordering::Relaxed));
        let _ = writeln!(t, "oliviadb_pitr_archive_runs_total{{result=\"failed\"}} {}", self.failed.load(Ordering::Relaxed));
        let _ = writeln!(t, "oliviadb_pitr_archive_runs_total{{result=\"skipped\"}} {}", self.skipped.load(Ordering::Relaxed));
        let _ = writeln!(
            t,
            "# TYPE oliviadb_pitr_archive_shipped_bytes_total counter\noliviadb_pitr_archive_shipped_bytes_total {}",
            self.shipped_bytes.load(Ordering::Relaxed)
        );
        let _ = writeln!(
            t,
            "# TYPE oliviadb_pitr_archive_uploaded_bytes_total counter\noliviadb_pitr_archive_uploaded_bytes_total {}",
            self.uploaded_bytes.load(Ordering::Relaxed)
        );
    }

    pub fn last_error(&self) -> String {
        self.last_error.lock().map(|e| e.clone()).unwrap_or_default()
    }

    /// Failed cycles so far (tests).
    pub fn failures(&self) -> u64 {
        self.failed.load(Ordering::Relaxed)
    }

    /// Cycles that shipped nothing because nothing had been committed since the last shipped cut (tests).
    pub fn skipped(&self) -> u64 {
        self.skipped.load(Ordering::Relaxed)
    }

    /// Cycles that completed (tests).
    pub fn successes(&self) -> u64 {
        self.ok.load(Ordering::Relaxed)
    }
}

/// The schedule of `pitr_archive`: seal a cut, ship it, upload it, every `interval`.
pub struct ArchivePlan {
    /// The baseline taken by `POST /v1/admin/pitr/begin` (a directory with `BASE.json`).
    pub baseline: std::path::PathBuf,
    /// The continuous archive directory (created by the first ship), outside the data directory.
    pub out: std::path::PathBuf,
    pub interval: std::time::Duration,
    /// `s3://bucket/prefix`, its endpoint and region (credentials from `AWS_*` variables).
    pub s3: Option<(String, String, String)>,
}

/// Whether no tree has committed anything since the cut the last cycle shipped: a cut is the
/// newest version of every tree afterwards (`seal_cut`), and a later commit is newer than it, so
/// the newest version still being that cut means an idle server (OliviaDB/oliviadb#598).
fn unchanged_since_last_cut(app: &App) -> bool {
    let last = app.pitr_archive.last_version.load(Ordering::Relaxed);
    if last == 0 {
        return false;
    }
    let mut newest = 0;
    for (_, with) in &trees(app) {
        with(&mut |db| newest = newest.max(db.last_ts()));
    }
    newest <= last
}

/// One cycle. Returns the cut shipped.
pub fn archive_once(app: &App, server_dir: &std::path::Path, plan: &ArchivePlan, sink: Option<&dyn oliviadb_ops::s3::Sink>) -> Result<u64, String> {
    let (cut, _) = seal_cut(app).map_err(|p| p.detail)?;
    let inv = oliviadb_ops::pitr::Inventory { server: Some(server_dir.to_path_buf()), ..Default::default() };
    let (_, bytes) = oliviadb_ops::pitr::ship(&inv, &plan.baseline, &plan.out, cut)?;
    let st = &app.pitr_archive;
    st.shipped_bytes.fetch_add(bytes, Ordering::Relaxed);
    if let Some(sink) = sink {
        let up = oliviadb_ops::pitr::upload(&plan.baseline, &plan.out, sink)?;
        st.uploaded_bytes.fetch_add(up.bytes, Ordering::Relaxed);
    }
    st.last_version.store(cut, Ordering::Relaxed);
    st.last_ok_ms.store(SystemClock.now_millis(), Ordering::Relaxed);
    Ok(cut)
}

/// Check the plan and start the schedule on a thread of its own. An object store whose
/// credentials are missing, or a baseline that is not one, is refused here, at start-up.
pub fn spawn_archive(app: &Arc<App>, server_dir: std::path::PathBuf, plan: ArchivePlan) -> Result<(), String> {
    if !plan.baseline.join("BASE.json").is_file() {
        return Err(format!("pitr_archive.baseline: {} holds no BASE.json (take it with POST /v1/admin/pitr/begin)", plan.baseline.display()));
    }
    let sink = match &plan.s3 {
        Some((url, endpoint, region)) => Some(oliviadb_ops::s3::S3::new(oliviadb_ops::s3::S3Config::from_url(url, endpoint, region)?)?),
        None => None,
    };
    let st = app.pitr_archive.clone();
    st.started_ms.store(SystemClock.now_millis(), Ordering::Relaxed);
    st.enabled.store(true, Ordering::Relaxed);
    let weak = Arc::downgrade(app);
    std::thread::Builder::new()
        .name("oliviadb-pitr-archive".into())
        .spawn(move || {
            let idle_logged = std::cell::Cell::new(false);
            loop {
                std::thread::sleep(plan.interval);
                let Some(app) = weak.upgrade() else { return };
                if unchanged_since_last_cut(&app) {
                    // An idle server: a new manifest and empty pieces every interval would only grow the
                    // archive. The archive is current, so the lag gauge restarts.
                    st.skipped.fetch_add(1, Ordering::Relaxed);
                    if !idle_logged.replace(true) {
                        crate::elog!(
                            "pitr archive: nothing was committed since version {}; cycles are skipped until something is (oliviadb_pitr_archive_runs_total{{result=\"skipped\"}} counts them)",
                            st.last_version.load(Ordering::Relaxed)
                        );
                    }
                    st.last_ok_ms.store(SystemClock.now_millis(), Ordering::Relaxed);
                    continue;
                }
                idle_logged.set(false);
                match archive_once(&app, &server_dir, &plan, sink.as_ref().map(|s| s as &dyn oliviadb_ops::s3::Sink)) {
                    Ok(_) => {
                        st.ok.fetch_add(1, Ordering::Relaxed);
                        if let Ok(mut e) = st.last_error.lock() {
                            e.clear();
                        }
                    }
                    Err(e) => {
                        st.failed.fetch_add(1, Ordering::Relaxed);
                        crate::elog!("pitr archive: {e}");
                        if let Ok(mut l) = st.last_error.lock() {
                            *l = e;
                        }
                    }
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}
