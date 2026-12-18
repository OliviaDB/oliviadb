// SPDX-License-Identifier: Apache-2.0
//! `oliviadb migrate` (docs/migrations.md): the runner of `oliviadb-backfill` against a real server
//! over HTTP. Expected values follow from the data written here: how many accounts there are, what
//! each balance was when it was copied, and the rules of the step (a step is recorded, a recorded
//! step is not run again, a node changed under the copy is copied as it is then).

use oliviadb_backfill::http::HttpApi;
use oliviadb_backfill::{Api, ApiError, Options, Report, Runner, parse_step};
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const SCHEMA: &str = r#"schema bank version 1
aggregate Account {
  key id: string(6)
  1 balance: decimal(9,2)
  2 owner: string(20)
  3 balance_v2: decimal(9,4)
  child Entry [seq: int64] unique {
    1 amount: decimal(9,2)
    2 amount_v2: decimal(9,4)
  }
}
profile app for service "svc" {
  get Account/{id}
  get Account/{id}/Entry/{seq}
  list Account limit 1000
  list Account/{id}/Entry limit 1000
  insert Account
  insert Account/{id}/Entry
  update Account/{id} fields(balance, balance_v2)
  update Account/{id}/Entry/{seq} fields(amount, amount_v2)
}
"#;

fn server(name: &str) -> String {
    server_tls(name, None)
}

/// The server, over TLS with this certificate (a PEM pair) when given.
fn server_tls(name: &str, tls: Option<(String, String)>) -> String {
    server_full(name, tls, SCHEMA)
}

fn server_full(name: &str, tls: Option<(String, String)>, schema: &'static str) -> String {
    let d = std::env::temp_dir().join(format!("oliviadb-migrate-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let tls_given = tls.is_some();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        rt.block_on(async {
            let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-migrate"))).unwrap());
            let key = ApiKey {
                id: None,
                expires_ms: None,
                sha256: sha256(b"key-svc"),
                identity: Identity { tenant: "t".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
                attrs: HashMap::new(),
                act_for: vec![],
            };
            let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![key] }, Arc::new(MemoryOnly))
                .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap())
                .with_native_data()
                .unwrap();
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(l.local_addr().unwrap()).unwrap();
            let tls = tls.map(|(c, k)| oliviadb_server::tls_config(c.as_bytes(), k.as_bytes()).unwrap());
            let _ = oliviadb_server::serve(Arc::new(app), l, tls).await;
        });
    });
    let scheme = if tls_given { "https" } else { "http" };
    format!("{scheme}://{}", rx.recv().unwrap())
}

fn api(url: &str) -> HttpApi {
    HttpApi::new(url, "key-svc", None).unwrap()
}

fn seed(api: &mut HttpApi, n: usize) {
    for i in 0..n {
        api.call(
            "POST",
            &format!("/v1/aggregates/Account/A{i:03}"),
            Some(&json!({"fields": {"balance": format!("{i}.50"), "owner": "x", "balance_v2": "0.0000"}})),
        )
        .unwrap();
    }
}

fn accounts(api: &mut HttpApi) -> Vec<Value> {
    let mut out = vec![];
    let mut after = String::new();
    loop {
        let p = api.call("GET", &format!("/v1/aggregates/Account?limit=1000&after={after}"), None).unwrap();
        out.extend(p["nodes"].as_array().unwrap().iter().cloned());
        match p["next"].as_str() {
            Some(n) => after = n.into(),
            None => return out,
        }
    }
}

fn run(api: &mut dyn Api, text: &str, opts: Options) -> Result<Report, String> {
    let step = parse_step("V001_copy_balance", text)?;
    let mut sink = |_: &str| {};
    Runner::new(api, opts, &mut sink).run(&[step]).map(|mut r| r.remove(0))
}

const STEP: &str = "for Account set balance_v2 = balance";

fn opts(page: usize) -> Options {
    Options { page, backoff: std::time::Duration::from_millis(5), ..Options::default() }
}

#[test]
fn a_step_copies_every_value_and_is_not_run_twice() {
    let url = server("basic");
    let mut a = api(&url);
    seed(&mut a, 25);
    let r = run(&mut a, STEP, opts(10)).unwrap();
    assert_eq!((r.status.as_str(), r.examined, r.copied, r.skipped), ("applied", 25, 25, 0));
    for (i, n) in accounts(&mut a).iter().enumerate() {
        assert_eq!(n["fields"]["balance_v2"], format!("{i}.5000"), "{}", n["path"]);
    }
    // The history is in the database: one document per step.
    let h = a.call("POST", "/v1/state/get", Some(&json!({"namespace": ["migrations"], "key": "V001_copy_balance"}))).unwrap();
    assert_eq!((h["value"]["status"].clone(), h["value"]["copied"].clone()), (json!("done"), json!(25)));
    // Run again: nothing happens. Even with the data changed, as the record says it was applied.
    a.call("PATCH", "/v1/aggregates/Account/A000", Some(&json!({"fields": {"balance": "99.00"}}))).unwrap();
    let r = run(&mut a, STEP, opts(10)).unwrap();
    assert_eq!((r.status.as_str(), r.examined), ("already applied", 0));
    assert_eq!(a.call("GET", "/v1/aggregates/Account/A000", None).unwrap()["fields"]["balance_v2"], "0.5000");
    // A step edited after it ran is refused: a change is a new step.
    let e = run(&mut a, "for Account set balance_v2 = owner", opts(10)).unwrap_err();
    assert!(e.contains("changed after it was recorded"), "{e}");
}

#[test]
fn a_dry_run_counts_and_writes_nothing() {
    let url = server("dry");
    let mut a = api(&url);
    seed(&mut a, 12);
    // Three accounts already hold the value (a dual writer): they are not counted as changes.
    for i in 0..3 {
        a.call("PATCH", &format!("/v1/aggregates/Account/A{i:03}"), Some(&json!({"fields": {"balance_v2": format!("{i}.5")}}))).unwrap();
    }
    let r = run(&mut a, STEP, Options { dry_run: true, ..opts(5) }).unwrap();
    assert_eq!((r.status.as_str(), r.examined, r.copied, r.skipped), ("dry run", 12, 9, 3));
    assert_eq!(accounts(&mut a).iter().filter(|n| n["fields"]["balance_v2"] == "0.0000").count(), 9);
    // Nothing was recorded: the real run still runs, and copies the same 9.
    let r = run(&mut a, STEP, opts(5)).unwrap();
    assert_eq!((r.status.as_str(), r.copied, r.skipped), ("applied", 9, 3));
}

/// An API that fails with a server error at its n-th call: the process died there.
struct Dies<'a> {
    inner: &'a mut HttpApi,
    left: usize,
}

impl Api for Dies<'_> {
    fn call(&mut self, m: &str, p: &str, b: Option<&Value>) -> Result<Value, ApiError> {
        if self.left == 0 {
            return Err(ApiError::new(500, "killed"));
        }
        self.left -= 1;
        self.inner.call(m, p, b)
    }
}

#[test]
fn a_step_killed_at_a_checkpoint_goes_on_after_it() {
    let url = server("resume");
    let mut a = api(&url);
    seed(&mut a, 25);
    let step = parse_step("V001_copy_balance", STEP).unwrap();
    let mut sink = |_: &str| {};
    let mut kill = |n: u64| if n == 2 { Err("killed after the second page".to_string()) } else { Ok(()) };
    let mut r = Runner::new(&mut a, opts(10), &mut sink);
    r.after_checkpoint = Some(&mut kill);
    assert!(r.run(std::slice::from_ref(&step)).unwrap_err().contains("killed"));
    // Two pages of 10 were copied and recorded.
    assert_eq!(accounts(&mut a).iter().filter(|n| n["fields"]["balance_v2"] != "0.0000").count(), 20);
    let h = a.call("POST", "/v1/state/get", Some(&json!({"namespace": ["migrations"], "key": "V001_copy_balance"}))).unwrap();
    assert_eq!((h["value"]["status"].clone(), h["value"]["cursor"].clone()), (json!("running"), json!("Account/A019")));
    // The next run starts after A019 and examines only the last 5.
    let r = run(&mut a, STEP, opts(10)).unwrap();
    assert_eq!((r.status.as_str(), r.resumed_from.as_deref(), r.examined, r.copied), ("applied", Some("Account/A019"), 5, 5));
    let h = a.call("POST", "/v1/state/get", Some(&json!({"namespace": ["migrations"], "key": "V001_copy_balance"}))).unwrap();
    assert_eq!((h["value"]["status"].clone(), h["value"]["copied"].clone(), h["value"]["examined"].clone()), (json!("done"), json!(25), json!(25)));
    for (i, n) in accounts(&mut a).iter().enumerate() {
        assert_eq!(n["fields"]["balance_v2"], format!("{i}.5000"));
    }
}

#[test]
fn a_step_killed_between_checkpoints_repeats_only_idempotent_work() {
    let url = server("midpage");
    let mut a = api(&url);
    seed(&mut a, 25);
    let step = parse_step("V001_copy_balance", STEP).unwrap();
    let mut sink = |_: &str| {};
    // Calls: state get, list, then a txn per node, then the checkpoint's state put. Die in the 2nd page.
    let mut dies = Dies { inner: &mut a, left: 2 + 10 + 1 + 1 + 4 };
    assert!(Runner::new(&mut dies, opts(10), &mut sink).run(std::slice::from_ref(&step)).is_err());
    let r = run(&mut a, STEP, opts(10)).unwrap();
    assert_eq!(r.resumed_from.as_deref(), Some("Account/A009"));
    for (i, n) in accounts(&mut a).iter().enumerate() {
        assert_eq!(n["fields"]["balance_v2"], format!("{i}.5000"));
    }
    // Nodes the killed run had copied after its last checkpoint were examined again, not copied again.
    assert_eq!(r.examined, 15);
    assert_eq!(r.copied + r.skipped, 15);
    assert!(r.skipped >= 3, "{r:?}");
}

/// Runs a write of the old field just before the runner's guarded copy of one node.
struct Races<'a> {
    inner: &'a mut HttpApi,
    done: bool,
}

impl Api for Races<'_> {
    fn call(&mut self, m: &str, p: &str, b: Option<&Value>) -> Result<Value, ApiError> {
        if !self.done && p == "/v1/txn" {
            self.done = true;
            // The writer of the old field gets in between the read and the copy.
            let path = b.unwrap()["ops"][1]["path"].as_str().unwrap().to_string();
            self.inner.call("PATCH", &format!("/v1/aggregates/{path}"), Some(&json!({"fields": {"balance": "777.00"}}))).unwrap();
        }
        self.inner.call(m, p, b)
    }
}

#[test]
fn a_concurrent_write_of_the_old_field_is_never_overwritten() {
    let url = server("race");
    let mut a = api(&url);
    seed(&mut a, 5);
    let mut racer = Races { inner: &mut a, done: false };
    let r = run(&mut racer, STEP, opts(10)).unwrap();
    assert_eq!((r.copied, r.conflicts), (5, 1));
    let all = accounts(&mut a);
    // A000 was changed to 777.00 between the read and the copy: the copy has the new value.
    assert_eq!((all[0]["fields"]["balance"].clone(), all[0]["fields"]["balance_v2"].clone()), (json!("777.00"), json!("777.0000")));
    assert_eq!(all[1]["fields"]["balance_v2"], "1.5000");
}

#[test]
fn a_dual_writer_and_the_copy_agree_at_the_end() {
    let url = server("dual");
    let mut a = api(&url);
    let n = 60;
    seed(&mut a, n);
    let stop = Arc::new(AtomicBool::new(false));
    let writer = {
        let (stop, url) = (stop.clone(), url.clone());
        std::thread::spawn(move || {
            let mut w = api(&url);
            let mut k = 0u64;
            while !stop.load(Ordering::Relaxed) && k < 2000 {
                // The dual write of the recipe: both fields in one write, the new balance.
                let i = (k * 7) % n as u64;
                let v = format!("{}.25", 1000 + k);
                w.call("PATCH", &format!("/v1/aggregates/Account/A{i:03}"), Some(&json!({"fields": {"balance": v, "balance_v2": v}}))).unwrap();
                k += 1;
            }
            k
        })
    };
    let r = run(&mut a, STEP, opts(7)).unwrap();
    stop.store(true, Ordering::Relaxed);
    let writes = writer.join().unwrap();
    assert!(writes > 0);
    assert_eq!(r.examined, n as u64);
    // No account holds a value in the new field that the old one did not have: the copy never put a stale value.
    for acc in accounts(&mut a) {
        let (b, v2) = (acc["fields"]["balance"].as_str().unwrap().to_string(), acc["fields"]["balance_v2"].as_str().unwrap().to_string());
        assert_eq!(format!("{b}00"), v2, "{}", acc["path"]);
    }
}

#[test]
fn a_step_walks_child_types_and_goes_on_inside_a_parent() {
    let url = server("child");
    let mut a = api(&url);
    seed(&mut a, 4);
    for i in 0..4 {
        for e in 1..=6 {
            a.call(
                "POST",
                &format!("/v1/aggregates/Account/A{i:03}/Entry/{e}"),
                Some(&json!({"fields": {"amount": format!("{e}.10"), "amount_v2": "0.0000"}})),
            )
            .unwrap();
        }
    }
    let text = "for Account/Entry set amount_v2 = amount where amount_v2 = default";
    let step = parse_step("V002_entries", text).unwrap();
    let mut sink = |_: &str| {};
    let mut kill = |n: u64| if n == 3 { Err("killed".to_string()) } else { Ok(()) };
    let mut r = Runner::new(&mut a, opts(4), &mut sink);
    r.after_checkpoint = Some(&mut kill);
    assert!(r.run(std::slice::from_ref(&step)).is_err());
    // Checkpoints: A000's pages of 4 and 2, then A001's first page of 4: the position is inside a parent.
    let h = a.call("POST", "/v1/state/get", Some(&json!({"namespace": ["migrations"], "key": "V002_entries"}))).unwrap();
    assert_eq!(h["value"]["cursor"], "Account/A001/Entry/4");
    let mut sink = |_: &str| {};
    let r = Runner::new(&mut a, opts(4), &mut sink).run(&[step]).unwrap().remove(0);
    assert_eq!(r.examined, 14, "the last 2 entries of A001, then all 6 of A002 and of A003");
    for i in 0..4 {
        let p = a.call("GET", &format!("/v1/aggregates/Account/A{i:03}/Entry?limit=10"), None).unwrap();
        for n in p["nodes"].as_array().unwrap() {
            let e = n["path"].as_str().unwrap().rsplit('/').next().unwrap();
            assert_eq!(n["fields"]["amount_v2"], format!("{e}.1000"), "{}", n["path"]);
        }
    }
}

/// Over TLS (the path of `--ca`): the certificate of the server is checked against the CA file
/// given, a client that trusts nothing else refuses the server, and the whole copy works.
/// The host is `127.0.0.1`, so the certificate names that address.
#[test]
fn the_runner_works_over_https_with_a_ca_file() {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string(), "127.0.0.1".to_string()]).unwrap();
    let dir = std::env::temp_dir().join(format!("oliviadb-migrate-ca-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ca = dir.join("ca.pem");
    std::fs::write(&ca, cert.cert.pem()).unwrap();
    let url = server_tls("https", Some((cert.cert.pem(), cert.signing_key.serialize_pem())));
    assert!(url.starts_with("https://"));
    let mut a = HttpApi::new(&url, "key-svc", Some(&ca)).unwrap();
    seed_dyn(&mut a, 7);
    let r = run(&mut a, STEP, opts(3)).unwrap();
    assert_eq!((r.status.as_str(), r.copied), ("applied", 7));
    // Another certificate is not trusted: the connection fails, as a 503 the runner would retry.
    let other = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
    let wrong = dir.join("wrong.pem");
    std::fs::write(&wrong, other.cert.pem()).unwrap();
    let mut b = HttpApi::new(&url, "key-svc", Some(&wrong)).unwrap();
    let e = b.call("GET", "/v1/aggregates/Account?limit=1", None).unwrap_err();
    assert_eq!(e.status, 503, "{e}");
    // A plain http:// address of a TLS server gets no answer either.
    let mut c = HttpApi::new(&url.replacen("https://", "http://", 1), "key-svc", None).unwrap();
    assert!(c.call("GET", "/v1/aggregates/Account?limit=1", None).is_err());
}

fn seed_dyn(api: &mut dyn Api, n: usize) {
    for i in 0..n {
        api.call(
            "POST",
            &format!("/v1/aggregates/Account/A{i:03}"),
            Some(&json!({"fields": {"balance": format!("{i}.50"), "owner": "x", "balance_v2": "0.0000"}})),
        )
        .unwrap();
    }
}

fn concurrent(page: usize, threads: usize) -> Options {
    Options { concurrency: threads, ..opts(page) }
}

/// Several nodes of a page are copied at the same time; every node is copied once, with its value.
#[test]
fn a_concurrent_run_copies_every_node_once() {
    let url = server("concurrent");
    let mut a = api(&url);
    seed(&mut a, 60);
    let r = run(&mut a, STEP, concurrent(20, 4)).unwrap();
    assert_eq!((r.status.as_str(), r.examined, r.copied, r.skipped), ("applied", 60, 60, 0));
    for (i, n) in accounts(&mut a).iter().enumerate() {
        assert_eq!(n["fields"]["balance_v2"], format!("{i}.5000"), "{}", n["path"]);
    }
    let h = a.call("POST", "/v1/state/get", Some(&json!({"namespace": ["migrations"], "key": "V001_copy_balance"}))).unwrap();
    assert_eq!((h["value"]["status"].clone(), h["value"]["copied"].clone(), h["value"]["cursor"].clone()), (json!("done"), json!(60), json!("Account/A059")));
}

/// The parents of a page are walked at the same time (issue 295: one listing of children per parent
/// made a backfill of one account per customer sequential): every child is copied once, the position
/// recorded after a page is the last leaf of its last parent, and a restart from it finishes the rest.
#[test]
fn the_parents_of_a_page_are_walked_together_and_a_restart_goes_on_after_the_page() {
    let url = server("parents");
    let mut a = api(&url);
    seed(&mut a, 12);
    for i in 0..12 {
        for e in 1..=3 {
            a.call(
                "POST",
                &format!("/v1/aggregates/Account/A{i:03}/Entry/{e}"),
                Some(&json!({"fields": {"amount": format!("{e}.10"), "amount_v2": "0.0000"}})),
            )
            .unwrap();
        }
    }
    let text = "for Account/Entry set amount_v2 = amount where amount_v2 = default";
    let step = parse_step("V003_parents", text).unwrap();
    let mut sink = |_: &str| {};
    let mut kill = |n: u64| if n == 1 { Err("killed".to_string()) } else { Ok(()) };
    let mut r = Runner::new(&mut a, concurrent(5, 4), &mut sink);
    r.after_checkpoint = Some(&mut kill);
    assert!(r.run(std::slice::from_ref(&step)).is_err());
    // The first page of parents (A000 to A004) is done and recorded as one position: the last leaf of the last parent.
    let h = a.call("POST", "/v1/state/get", Some(&json!({"namespace": ["migrations"], "key": "V003_parents"}))).unwrap();
    assert_eq!((h["value"]["cursor"].clone(), h["value"]["examined"].clone()), (json!("Account/A004/Entry/3"), json!(15)), "{h}");
    for i in 0..5 {
        let p = a.call("GET", &format!("/v1/aggregates/Account/A{i:03}/Entry?limit=10"), None).unwrap();
        assert!(p["nodes"].as_array().unwrap().iter().all(|n| n["fields"]["amount_v2"] != "0.0000"), "A{i:03} of the first page is copied");
    }
    let mut sink = |_: &str| {};
    let r = Runner::new(&mut a, concurrent(5, 4), &mut sink).run(&[step]).unwrap().remove(0);
    assert_eq!(r.examined, 21, "the 7 parents after the recorded one, 3 entries each");
    for i in 0..12 {
        let p = a.call("GET", &format!("/v1/aggregates/Account/A{i:03}/Entry?limit=10"), None).unwrap();
        for n in p["nodes"].as_array().unwrap() {
            let e = n["path"].as_str().unwrap().rsplit('/').next().unwrap();
            assert_eq!(n["fields"]["amount_v2"], format!("{e}.1000"), "{}", n["path"]);
        }
    }
    let h = a.call("POST", "/v1/state/get", Some(&json!({"namespace": ["migrations"], "key": "V003_parents"}))).unwrap();
    assert_eq!((h["value"]["status"].clone(), h["value"]["examined"].clone()), (json!("done"), json!(36)));
}

/// Threads and a writer that keeps changing the old field: the guard still holds, so after the
/// last write every copied value equals the old field as it ended (nothing is overwritten with a
/// stale value), and the record is the same as a sequential run's.
#[test]
fn a_concurrent_run_never_overwrites_a_writer() {
    let url = server("concurrent-writer");
    let mut a = api(&url);
    seed(&mut a, 80);
    let stop = Arc::new(AtomicBool::new(false));
    let w = {
        let (stop, url) = (stop.clone(), url.clone());
        std::thread::spawn(move || {
            let mut w = api(&url);
            let mut n = 0u32;
            while !stop.load(Ordering::SeqCst) {
                let i = (n * 7) % 80;
                w.call(
                    "PATCH",
                    &format!("/v1/aggregates/Account/A{i:03}"),
                    Some(&json!({"fields": {"balance": format!("{}.25", 1000 + n % 500), "balance_v2": format!("{}.2500", 1000 + n % 500)}})),
                )
                .unwrap();
                n += 1;
            }
        })
    };
    let r = run(&mut a, STEP, concurrent(16, 4));
    stop.store(true, Ordering::SeqCst);
    w.join().unwrap();
    let r = r.unwrap();
    assert_eq!(r.status, "applied");
    // The writer wrote both fields together; the runner copies old into new under a check: after
    // both are done, the two fields agree on every node (a stale copy would break that).
    for n in accounts(&mut a) {
        let (old, new) = (n["fields"]["balance"].as_str().unwrap().to_string(), n["fields"]["balance_v2"].as_str().unwrap().to_string());
        assert_eq!(format!("{old}00"), new, "{}", n["path"]);
    }
}

/// An API that cannot be shared refuses concurrency above 1 instead of running one at a time.
#[test]
fn concurrency_needs_an_api_that_can_be_shared() {
    struct One;
    impl Api for One {
        fn call(&mut self, _: &str, _: &str, _: Option<&Value>) -> Result<Value, ApiError> {
            Err(ApiError::new(404, "none"))
        }
    }
    let e = run(&mut One, STEP, concurrent(10, 2)).unwrap_err();
    assert!(e.contains("cannot be shared"), "{e}");
    let url = server("concurrency-range");
    let mut a = api(&url);
    assert!(run(&mut a, STEP, concurrent(10, 0)).unwrap_err().contains("1 to 64"));
    assert!(run(&mut a, STEP, concurrent(10, 65)).unwrap_err().contains("1 to 64"));
}

const FILL_SCHEMA: &str = r#"schema crm version 1
aggregate Customer {
  key id: string(6)
  1 name: string(20)
  2 credit: int32 optional
  3 tier: string(8) optional
}
profile app for service "svc" {
  get Customer/{id}
  list Customer limit 1000
  insert Customer
  update Customer/{id} fields(name, credit, tier)
}
"#;

/// Issue #183: a fill step writes the value into the nodes that hold none and leaves every other node alone.
/// The expected values follow from what is seeded: two nodes without a credit (one null, one omitted), one with 7,
/// one with 0 (a value, not "none").
#[test]
fn a_fill_step_writes_only_where_the_field_holds_none() {
    let url = server_full("fill", None, FILL_SCHEMA);
    let mut a = api(&url);
    for (id, f) in [
        ("C1", json!({"name": "a"})),
        ("C2", json!({"name": "b", "credit": null})),
        ("C3", json!({"name": "c", "credit": 7})),
        ("C4", json!({"name": "d", "credit": 0})),
    ] {
        a.call("POST", &format!("/v1/aggregates/Customer/{id}"), Some(&json!({"fields": f}))).unwrap();
    }
    let step = || parse_step("V001_fill_credit", "for Customer fill credit = 0").unwrap();
    let mut sink = |_: &str| {};
    // A dry run counts and writes nothing.
    let r = Runner::new(&mut a, Options { dry_run: true, ..opts(10) }, &mut sink).run(&[step()]).unwrap().remove(0);
    assert_eq!((r.examined, r.copied, r.skipped), (4, 2, 2));
    assert_eq!(a.call("GET", "/v1/aggregates/Customer/C1", None).unwrap()["fields"]["credit"], Value::Null);
    let r = Runner::new(&mut a, opts(10), &mut sink).run(&[step()]).unwrap().remove(0);
    assert_eq!((r.status.as_str(), r.examined, r.copied, r.skipped), ("applied", 4, 2, 2));
    let credit = |a: &mut HttpApi, id: &str| a.call("GET", &format!("/v1/aggregates/Customer/{id}"), None).unwrap()["fields"]["credit"].clone();
    assert_eq!([credit(&mut a, "C1"), credit(&mut a, "C2"), credit(&mut a, "C3"), credit(&mut a, "C4")], [json!(0), json!(0), json!(7), json!(0)]);
}

#[test]
fn a_fill_statement_is_checked_when_it_is_read() {
    for (text, ok) in [
        ("for Customer fill tier = \"basic\"", true),
        ("for Customer/Order fill n = 3", true),
        ("for Customer fill n = true", true),
        ("for Customer fill n", false),
        ("for Customer fill n = basic", false),
        ("for Customer fill n = \"a\"b\"", false),
        ("for Customer fill n.m = 1", false),
    ] {
        assert_eq!(parse_step("S", text).is_ok(), ok, "{text}");
    }
}
