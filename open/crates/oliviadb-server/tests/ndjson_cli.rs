// SPDX-License-Identifier: Apache-2.0
//! Remote NDJSON export and import (`oliviadb export`, `oliviadb import`; OliviaDB/oliviadb#117)
//! against real HTTP servers: profile grants, `rows` predicates, `mask` rules, fixed `as_of`
//! snapshots, `--tree` (including cut trees over 1,000 nodes), `--mode insert|put`, `--parallel`,
//! `--resume`, per-line refusal reporting, and 429/503 exponential back-off.

use oliviadb_backfill::http::HttpApi;
use oliviadb_backfill::ndjson::{ExportOptions, ImportMode, ImportOptions, export, import_file};
use oliviadb_backfill::{Api, ApiError};
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const SCHEMA: &str = r#"schema shop version 1
aggregate Customer {
  key id: string(16)
  1 name: string(40)
  2 branch: string(4)
  3 tax_id: string(16)
  child Account [number: string(12)] unique {
    1 balance: decimal(12,2)
  }
  child Note ordered {
    1 text: string(40)
  }
}
profile branch_reader for service "reader" {
  consistency strong, as_of allowed
  rows Customer where branch = $user.branch
  mask Customer.tax_id partial(4)
  get Customer/{id}/**
  list Customer limit 100
}
profile app_writer for service "writer" {
  consistency strong, as_of allowed
  txn scope aggregate
  get Customer/{id}/**
  list Customer limit 1000
  list Customer/{id}/Account limit 1000
  list Customer/{id}/Note limit 1000
  insert Customer
  insert Customer/{id}/Account
  insert Customer/{id}/Note
  update Customer/{id}
  update Customer/{id}/Account/{number}
  update Customer/{id}/Note/{ord}
}
profile insert_only for service "inserter" {
  txn scope aggregate
  get Customer/{id}
  insert Customer
}
"#;

fn start_server(tag: &str) -> String {
    let dir = std::env::temp_dir().join(format!("oliviadb-ndjson-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        rt.block_on(async {
            let mem = Arc::new(Memory::open(Config::new(&dir, oliviadb_testkit::key("master-ndjson"))).unwrap());
            let mk = |tok: &str, principal: &str, attrs: &[(&str, &str)]| ApiKey {
                id: None,
                expires_ms: None,
                sha256: sha256(tok.as_bytes()),
                // Notice: NO Profile::Admin — ordinary Read + Memory keys only.
                identity: Identity { tenant: "t".into(), principal: principal.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
                attrs: attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<HashMap<_, _>>(),
                act_for: vec![],
            };
            let auth = AuthConfig {
                jwt: None,
                api_keys: vec![mk("k-writer", "writer", &[]), mk("k-b1", "reader", &[("branch", "B1")]), mk("k-insert-only", "inserter", &[])],
            };
            let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly))
                .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
                .with_native_data()
                .unwrap();
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(l.local_addr().unwrap()).unwrap();
            let _ = oliviadb_server::serve(Arc::new(app), l, None).await;
        });
    });
    format!("http://{}", rx.recv().unwrap())
}

#[test]
fn export_respects_profile_rows_masks_and_fixed_as_of_without_admin_or_cross() {
    let url = start_server("rows-masks");
    let mut writer = HttpApi::new(&url, "k-writer", None).unwrap();

    for (id, name, branch, tax) in [("C1", "Ada", "B1", "123456789012"), ("C2", "Bo", "B2", "999999999999"), ("C%204%2Fx", "Di Slash", "B1", "ABCDEF123456")] {
        writer.call("POST", &format!("/v1/aggregates/Customer/{id}"), Some(&json!({"fields": {"name": name, "branch": branch, "tax_id": tax}}))).unwrap();
    }
    let ver = writer.call("GET", "/v1/aggregates/Customer/C1", None).unwrap()["version"].clone();
    let snap: u64 = ver.as_u64().unwrap_or_else(|| ver.as_str().unwrap().parse().unwrap());

    // Write a new B1 customer AFTER `snap` to verify `--as-of` reads the earlier snapshot.
    writer.call("POST", "/v1/aggregates/Customer/C9", Some(&json!({"fields": {"name": "Later", "branch": "B1", "tax_id": "000011112222"}}))).unwrap();

    let mut reader = HttpApi::new(&url, "k-b1", None).unwrap();
    let mut buf = Vec::new();
    let rep =
        export(&mut reader, &ExportOptions { aggregate: "Customer".into(), tree: false, as_of: Some(snap), page: 1, ..ExportOptions::default() }, &mut buf)
            .unwrap();
    assert_eq!(rep.records, 2, "only B1 customers at snap must be exported (B2 hidden by rows, C9 newer than as_of)");
    let lines: Vec<Value> = String::from_utf8(buf).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let paths: Vec<&str> = lines.iter().map(|v| v["path"].as_str().unwrap()).collect();
    assert_eq!(paths, vec!["Customer/C%204%2Fx", "Customer/C1"]);
    // Masking applies: partial(4) keeps last 4 characters and masks the prefix with '*'.
    assert_eq!(lines[0]["fields"]["tax_id"], "********3456");
    assert_eq!(lines[1]["fields"]["tax_id"], "********9012");
}

#[test]
fn export_tree_and_import_support_insert_put_parallel_resume_and_refusals() {
    let src_url = start_server("src-tree");
    let dst_url = start_server("dst-tree");
    let mut src = HttpApi::new(&src_url, "k-writer", None).unwrap();

    for i in 1..=6 {
        let cid = format!("Customer/C{i:02}");
        src.call(
            "POST",
            &format!("/v1/aggregates/{cid}"),
            Some(&json!({"fields": {"name": format!("User {i}"), "branch": "B1", "tax_id": format!("TAX00000{i:02}")}})),
        )
        .unwrap();
        src.call("POST", &format!("/v1/aggregates/{cid}/Account/A{i:02}"), Some(&json!({"fields": {"balance": format!("{i}0.00")}}))).unwrap();
        src.call("POST", &format!("/v1/aggregates/{cid}/Note"), Some(&json!({"fields": {"text": format!("first note {i}")}}))).unwrap();
        src.call("POST", &format!("/v1/aggregates/{cid}/Note"), Some(&json!({"fields": {"text": format!("second note {i}")}}))).unwrap();
    }

    let tmp = std::env::temp_dir().join(format!("oliviadb-ndjson-files-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let ndjson_path = tmp.join("customers.ndjson");
    let resume_path = tmp.join("customers.resume");

    let mut out = std::fs::File::create(&ndjson_path).unwrap();
    let exp =
        export(&mut src, &ExportOptions { aggregate: "Customer".into(), tree: true, as_of: None, page: 2, ..ExportOptions::default() }, &mut out).unwrap();
    assert_eq!(exp.records, 6);
    assert!(exp.tree);

    // The same export with the subtrees of a page read by 4 threads is the same file, line for line, in the order of the listing (issue 295).
    let mut sequential = Vec::new();
    export(&mut src, &ExportOptions { aggregate: "Customer".into(), tree: true, page: 4, concurrency: 1, ..ExportOptions::default() }, &mut sequential)
        .unwrap();
    let mut parallel = Vec::new();
    let par = export(&mut src, &ExportOptions { aggregate: "Customer".into(), tree: true, page: 4, concurrency: 4, ..ExportOptions::default() }, &mut parallel)
        .unwrap();
    assert_eq!(par.records, 6);
    assert_eq!(String::from_utf8(parallel).unwrap(), String::from_utf8(sequential).unwrap());

    // Import into fresh server with --mode insert --parallel 4 --resume using ordinary aggregate-scoped key.
    let mut dst = HttpApi::new(&dst_url, "k-writer", None).unwrap();
    let mut errs = vec![];
    let imp = import_file(
        &mut dst,
        &ndjson_path,
        &ImportOptions { mode: ImportMode::Insert, parallel: 4, resume: Some(resume_path.clone()), ..ImportOptions::default() },
        &mut |m| errs.push(m.to_string()),
    )
    .unwrap();
    assert_eq!((imp.total, imp.imported, imp.skipped, imp.refused.len()), (6, 6, 0, 0), "{errs:?}");

    // Verify full subtree including ordered twin notes arrived intact.
    let c3 = dst.call("GET", "/v1/aggregates/Customer/C03?tree=true", None).unwrap();
    assert_eq!(c3["fields"]["name"], "User 3");
    assert_eq!(c3["children"]["Account"][0]["fields"]["balance"], "30.00");
    let notes = c3["children"]["Note"].as_array().unwrap();
    assert_eq!(notes.len(), 2);
    assert_eq!(notes[0]["fields"]["text"], "first note 3");
    assert_eq!(notes[1]["fields"]["text"], "second note 3");

    // Re-running with the same --resume skips every already-imported line.
    let resumed = import_file(
        &mut dst,
        &ndjson_path,
        &ImportOptions { mode: ImportMode::Insert, parallel: 4, resume: Some(resume_path.clone()), ..ImportOptions::default() },
        &mut |_| {},
    )
    .unwrap();
    assert_eq!((resumed.total, resumed.imported, resumed.skipped, resumed.refused.len()), (6, 0, 6, 0));

    // Resume file rejects a different mode.
    let wrong_mode = import_file(
        &mut dst,
        &ndjson_path,
        &ImportOptions { mode: ImportMode::Put, parallel: 1, resume: Some(resume_path.clone()), ..ImportOptions::default() },
        &mut |_| {},
    );
    assert!(wrong_mode.is_err(), "resume must refuse a mismatched --mode");

    // --mode put upserts existing nodes and inserts new ones in parallel.
    let put_path = tmp.join("put.ndjson");
    {
        let mut f = std::fs::File::create(&put_path).unwrap();
        writeln!(f, "{}", json!({"path": "Customer/C01", "fields": {"name": "Updated 1", "branch": "B1", "tax_id": "TAX0000001"}})).unwrap();
        writeln!(f, "{}", json!({"path": "Customer/C07", "fields": {"name": "New 7", "branch": "B1", "tax_id": "TAX0000007"}})).unwrap();
    }
    let put_rep =
        import_file(&mut dst, &put_path, &ImportOptions { mode: ImportMode::Put, parallel: 2, resume: None, ..ImportOptions::default() }, &mut |_| {}).unwrap();
    assert_eq!((put_rep.total, put_rep.imported, put_rep.refused.len()), (2, 2, 0));
    assert_eq!(dst.call("GET", "/v1/aggregates/Customer/C01", None).unwrap()["fields"]["name"], "Updated 1");
    assert_eq!(dst.call("GET", "/v1/aggregates/Customer/C07", None).unwrap()["fields"]["name"], "New 7");

    // Per-line refusal reporting: valid lines still import while duplicate (409), malformed JSON,
    // and missing fields are all reported by 1-based line number without aborting the batch.
    let mixed_path = tmp.join("mixed.ndjson");
    let mixed_resume = tmp.join("mixed.resume");
    {
        let mut f = std::fs::File::create(&mixed_path).unwrap();
        writeln!(f, "{}", json!({"path": "Customer/C01", "fields": {"name": "Dup", "branch": "B1", "tax_id": "T"}})).unwrap(); // line 1: 409 conflict
        writeln!(f, "not json at all").unwrap(); // line 2: invalid JSON
        writeln!(f, "{}", json!({"path": "Customer/C08", "fields": {"name": "Valid 8", "branch": "B1", "tax_id": "T8"}})).unwrap(); // line 3: ok
        writeln!(f, "{}", json!({"path": "Customer/C09", "fields": {"name": "Missing fields"}})).unwrap(); // line 4: 422 missing field
        writeln!(f, "{}", json!({"path": "Customer/C10", "fields": {"name": "Valid 10", "branch": "B1", "tax_id": "T10"}})).unwrap(); // line 5: ok
    }
    let mixed = import_file(
        &mut dst,
        &mixed_path,
        &ImportOptions { mode: ImportMode::Insert, parallel: 2, resume: Some(mixed_resume.clone()), ..ImportOptions::default() },
        &mut |_| {},
    )
    .unwrap();
    assert_eq!((mixed.total, mixed.imported, mixed.skipped), (5, 2, 0));
    assert_eq!(mixed.refused.len(), 3);
    assert_eq!((mixed.refused[0].line, mixed.refused[0].status), (1, Some(409)));
    assert_eq!((mixed.refused[1].line, mixed.refused[1].status), (2, None));
    assert_eq!((mixed.refused[2].line, mixed.refused[2].status), (4, Some(422)));
    assert_eq!(dst.call("GET", "/v1/aggregates/Customer/C08", None).unwrap()["fields"]["name"], "Valid 8");
    assert_eq!(dst.call("GET", "/v1/aggregates/Customer/C10", None).unwrap()["fields"]["name"], "Valid 10");

    // Re-running with mixed_resume skips the 2 valid lines and still reports only the 3 refused ones.
    let mixed_again = import_file(
        &mut dst,
        &mixed_path,
        &ImportOptions { mode: ImportMode::Insert, parallel: 2, resume: Some(mixed_resume), ..ImportOptions::default() },
        &mut |_| {},
    )
    .unwrap();
    assert_eq!((mixed_again.total, mixed_again.imported, mixed_again.skipped, mixed_again.refused.len()), (5, 0, 2, 3));

    // --mode put on an existing node with an insert-only profile is refused with 403.
    let mut inserter = HttpApi::new(&dst_url, "k-insert-only", None).unwrap();
    let put_forbidden =
        import_file(&mut inserter, &put_path, &ImportOptions { mode: ImportMode::Put, parallel: 1, resume: None, ..ImportOptions::default() }, &mut |_| {})
            .unwrap();
    assert_eq!(put_forbidden.refused.len(), 2);
    assert_eq!(put_forbidden.refused[0].status, Some(403));

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn export_tree_stitches_cut_trees_over_1000_nodes() {
    let url = start_server("cut-tree");
    let mut writer = HttpApi::new(&url, "k-writer", None).unwrap();
    writer.call("POST", "/v1/aggregates/Customer/BIG", Some(&json!({"fields": {"name": "Big", "branch": "B1", "tax_id": "BIG123456"}}))).unwrap();
    // Insert 1,050 child notes in batches of 150 (all inside one aggregate record).
    for batch in 0..7 {
        let ops: Vec<Value> = (0..150)
            .map(|j| {
                let n = batch * 150 + j;
                json!({"op": "insert", "path": "Customer/BIG/Note", "fields": {"text": format!("n{n:04}")}})
            })
            .collect();
        writer.call("POST", "/v1/txn", Some(&json!({"ops": ops}))).unwrap();
    }

    // Confirm raw tree read is indeed cut by the 1,000-node tree budget.
    let raw = writer.call("GET", "/v1/aggregates/Customer/BIG?tree=true", None).unwrap();
    assert!(raw.get("next").is_some(), "expected server to cut a 1,050-child tree at 1,000 nodes");

    let mut buf = Vec::new();
    let rep =
        export(&mut writer, &ExportOptions { aggregate: "Customer".into(), tree: true, as_of: None, page: 200, ..ExportOptions::default() }, &mut buf).unwrap();
    assert_eq!(rep.records, 1);
    let line: Value = serde_json::from_slice(&buf).unwrap();
    assert!(line.get("next").is_none(), "stitched export must not leave a dangling next cut");
    let notes = line["children"]["Note"].as_array().unwrap();
    assert_eq!(notes.len(), 1050);
    assert_eq!(notes[0]["fields"]["text"], "n0000");
    assert_eq!(notes[1049]["fields"]["text"], "n1049");
}

#[test]
fn export_and_import_retry_429_and_503_with_backoff() {
    struct Flaky {
        inner: HttpApi,
        calls: Arc<AtomicUsize>,
    }
    impl Api for Flaky {
        fn call(&mut self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, ApiError> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                return Err(ApiError { status: 429, body: json!({"detail": "rate limit"}), retry_after: Some(Duration::from_millis(1)) });
            }
            if n == 1 {
                return Err(ApiError::new(503, "temporarily busy"));
            }
            self.inner.call(method, path, body)
        }
    }

    let url = start_server("flaky-retry");
    let mut writer = HttpApi::new(&url, "k-writer", None).unwrap();
    writer.call("POST", "/v1/aggregates/Customer/C1", Some(&json!({"fields": {"name": "Ada", "branch": "B1", "tax_id": "12345678"}}))).unwrap();

    let calls = Arc::new(AtomicUsize::new(0));
    let mut flaky = Flaky { inner: writer.clone(), calls: calls.clone() };
    let mut buf = Vec::new();
    let rep =
        export(&mut flaky, &ExportOptions { aggregate: "Customer".into(), backoff: Duration::from_millis(1), ..ExportOptions::default() }, &mut buf).unwrap();
    assert_eq!(rep.records, 1);
    assert!(calls.load(Ordering::SeqCst) >= 3, "expected 429 + 503 retries before success");

    let tmp = std::env::temp_dir().join(format!("oliviadb-ndjson-flaky-{}.ndjson", std::process::id()));
    std::fs::write(&tmp, format!("{}\n", json!({"path": "Customer/C2", "fields": {"name": "Grace", "branch": "B1", "tax_id": "87654321"}}))).unwrap();
    calls.store(0, Ordering::SeqCst);
    let imp = import_file(
        &mut flaky,
        &tmp,
        &ImportOptions { mode: ImportMode::Insert, parallel: 1, backoff: Duration::from_millis(1), ..ImportOptions::default() },
        &mut |_| {},
    )
    .unwrap();
    let _ = std::fs::remove_file(&tmp);
    assert_eq!((imp.imported, imp.refused.len()), (1, 0));
    assert!(calls.load(Ordering::SeqCst) >= 3);
}

/// The server listens on 127.0.0.1 only; `localhost` resolves to ::1 first on many hosts. The
/// HTTP runner (migrate, export, import) must go on to the next address (the unit test in
/// oliviadb-core `net` pins the order independent of the host's resolver).
#[test]
fn the_runner_reaches_a_server_on_127_0_0_1_through_localhost() {
    let url = start_server("localhost");
    let port = url.rsplit(':').next().unwrap();
    let mut api = HttpApi::new(&format!("http://localhost:{port}"), "k-writer", None).unwrap();
    let r = api.call("GET", "/v1/aggregates/Customer?limit=1", None);
    assert!(r.is_ok(), "{r:?}");
}

/// OliviaDB/oliviadb#296: a resumed import whose last run was cut between the write of a record and
/// the line number in the resume file gets 409 for that record. When the stored node is what the
/// line says, the line was imported before (not refused); when it differs, the refusal stands.
#[test]
fn a_resumed_import_takes_a_409_for_a_stored_identical_node_as_imported() {
    let src_url = start_server("src-resume409");
    let dst_url = start_server("dst-resume409");
    let mut src = HttpApi::new(&src_url, "k-writer", None).unwrap();
    for i in 1..=4 {
        src.call(
            "POST",
            &format!("/v1/aggregates/Customer/C{i:02}"),
            Some(&json!({"fields": {"name": format!("User {i}"), "branch": "B1", "tax_id": format!("TAX00000{i:02}")}})),
        )
        .unwrap();
    }
    let tmp = std::env::temp_dir().join(format!("oliviadb-ndjson-resume409-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let ndjson = tmp.join("c.ndjson");
    let resume = tmp.join("c.resume");
    let mut out = std::fs::File::create(&ndjson).unwrap();
    export(&mut src, &ExportOptions { aggregate: "Customer".into(), tree: false, page: 10, ..ExportOptions::default() }, &mut out).unwrap();
    let mut dst = HttpApi::new(&dst_url, "k-writer", None).unwrap();
    let opts = ImportOptions { mode: ImportMode::Insert, parallel: 2, resume: Some(resume.clone()), ..ImportOptions::default() };
    let first = import_file(&mut dst, &ndjson, &opts, &mut |_| {}).unwrap();
    assert_eq!((first.imported, first.refused.len()), (4, 0));
    // The run was cut: the resume file lost the last two line numbers (the records are stored).
    let text = std::fs::read_to_string(&resume).unwrap();
    let kept: Vec<&str> = text.lines().filter(|l| !matches!(*l, "3" | "4")).collect();
    std::fs::write(&resume, kept.join("\n") + "\n").unwrap();
    let again = import_file(&mut dst, &ndjson, &opts, &mut |_| {}).unwrap();
    assert_eq!((again.total, again.imported, again.skipped, again.refused.len()), (4, 0, 4, 0), "{:?}", again.refused);
    // The resume file has them again: the next run skips them without a request.
    let third = import_file(&mut dst, &ndjson, &opts, &mut |_| {}).unwrap();
    assert_eq!((third.skipped, third.refused.len()), (4, 0));
    // A stored node that is not what the line says stays a refusal.
    let put = tmp.join("put.ndjson");
    std::fs::write(&put, json!({"path": "Customer/C03", "fields": {"name": "Changed", "branch": "B1", "tax_id": "TAX0000003"}}).to_string() + "\n").unwrap();
    import_file(&mut dst, &put, &ImportOptions { mode: ImportMode::Put, ..ImportOptions::default() }, &mut |_| {}).unwrap();
    let text = std::fs::read_to_string(&resume).unwrap();
    let kept: Vec<&str> = text.lines().filter(|l| *l != "3").collect();
    std::fs::write(&resume, kept.join("\n") + "\n").unwrap();
    let last = import_file(&mut dst, &ndjson, &opts, &mut |_| {}).unwrap();
    assert_eq!((last.skipped, last.refused.len(), last.refused.first().and_then(|r| r.status)), (3, 1, Some(409)), "{:?}", last.refused);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// What `oliviadb export` writes is its user's alone, also into a directory it makes.
#[cfg(unix)]
#[test]
fn an_export_file_is_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let url = start_server("modes");
    let mut writer = HttpApi::new(&url, "k-writer", None).unwrap();
    writer.call("POST", "/v1/aggregates/Customer/C1", Some(&json!({"fields": {"name": "Ada", "branch": "B1", "tax_id": "1"}}))).unwrap();
    let dir = std::env::temp_dir().join(format!("oliviadb-ndjson-modes-out-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let (key, out) = (dir.join("key"), dir.join("new").join("c.ndjson"));
    std::fs::write(&key, "k-writer").unwrap();
    let args = ["export", "--server", &url, "--aggregate", "Customer", "--key-file", key.to_str().unwrap(), "--out", out.to_str().unwrap()];
    let mut said = vec![];
    let rc = oliviadb_ops::cli::run(&args.map(String::from), &mut said);
    assert_eq!(rc, 0, "{}", String::from_utf8_lossy(&said));
    for p in [out.parent().unwrap(), &out] {
        assert_eq!(std::fs::metadata(p).unwrap().permissions().mode() & 0o077, 0, "{}", p.display());
    }
    let _ = std::fs::remove_dir_all(&dir);
}
