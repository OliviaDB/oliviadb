// SPDX-License-Identifier: Apache-2.0
//! The aggregates in the test's process: the server's own answers (grants, masks, the codec's
//! refusals), tenants that do not see each other, and the fixture loader. Expected values
//! follow from the schema below and the documented routes (docs/network-api.md).

use oliviadb_embedded::Embedded;
use serde_json::json;

const SCHEMA: &str = r#"schema ledger version 1
aggregate Account {
  key id: string(4)
  1 balance: decimal(9,2)
  2 status: enum { open = "O", closed = "C" }
  3 owner: string(20)
}
profile teller for service "svc" {
  txn scope cross
  get Account/{id}
  insert Account
  update Account/{id} fields(balance, status)
  list Account limit 50
  mask Account.owner partial(2)
}
"#;

#[test]
fn requests_are_answered_as_the_server_answers_them() {
    let e = Embedded::open(SCHEMA).unwrap();
    let s = e.session("t", "svc");
    s.post("/v1/aggregates/Account/A1", json!({"balance": "10.50", "status": "open", "owner": "Ada Lovelace"})).unwrap();
    let got = s.get("/v1/aggregates/Account/A1").unwrap();
    assert_eq!(got["fields"]["balance"], "10.50");
    // The profile's mask applies, as over HTTP: the owner is not shown whole.
    assert_ne!(got["fields"]["owner"], "Ada Lovelace");
    // The codec refuses what the schema does not hold, with the server's status.
    let bad = s.post("/v1/aggregates/Account/A2", json!({"balance": "1.0", "status": "paused", "owner": "x"})).unwrap_err();
    assert_eq!(bad.status, 422, "{}", bad.detail);
    // A caller no profile is declared for is refused.
    assert!(e.session("t", "stranger").get("/v1/aggregates/Account/A1").is_err());
}

#[test]
fn a_fresh_tenant_sees_only_its_own_data() {
    let e = Embedded::open(SCHEMA).unwrap();
    let (a, b) = (e.fresh_tenant("svc"), e.fresh_tenant("svc"));
    a.post("/v1/aggregates/Account/A1", json!({"balance": "1.00", "status": "open", "owner": "Ada"})).unwrap();
    assert!(a.get("/v1/aggregates/Account/A1").is_ok());
    assert_eq!(b.get("/v1/aggregates/Account/A1").unwrap_err().status, 404);
}

#[test]
fn an_ndjson_fixture_seeds_through_the_profile() {
    let e = Embedded::open(SCHEMA).unwrap();
    let s = e.fresh_tenant("svc");
    let mut text = String::from("# accounts of the test\n\n");
    for i in 0..250 {
        text.push_str(&format!(
            "{{\"op\":\"insert\",\"path\":\"Account/N{i:03}\",\"fields\":{{\"balance\":\"{i}.00\",\"status\":\"open\",\"owner\":\"Ada\"}}}}\n"
        ));
    }
    assert_eq!(s.load_ndjson(&text).unwrap(), 250);
    assert_eq!(s.get("/v1/aggregates/Account/N249").unwrap()["fields"]["balance"], "249.00");
    let page = s.get("/v1/aggregates/Account?limit=50").unwrap();
    assert_eq!(page["nodes"].as_array().map(Vec::len), Some(50), "{page}");
    // A refused line names where its batch began, and nothing of that batch is applied.
    let e2 = s.load_ndjson("{\"op\":\"insert\",\"path\":\"Account/Z1\",\"fields\":{\"balance\":\"1.00\",\"status\":\"nope\",\"owner\":\"x\"}}\n").unwrap_err();
    assert!(e2.contains("fixture lines from 1") && e2.contains("422"), "{e2}");
    assert_eq!(s.get("/v1/aggregates/Account/Z1").unwrap_err().status, 404);
    // A line that is not an operation is refused before anything is sent.
    assert!(s.load_ndjson("[1]\n").unwrap_err().contains("fixture line 1"));
    assert!(s.load_ndjson("{oops\n").unwrap_err().contains("fixture line 1"));
}

/// OliviaDB/oliviadb#269: the default `txn scope aggregate` refuses a transaction that writes two
/// aggregate records (403, nothing applied), so a fixture of several roots was refused whole.
#[test]
fn a_multi_root_fixture_loads_under_txn_scope_aggregate() {
    let schema = SCHEMA.replace("  txn scope cross\n", "");
    let e = Embedded::open(&schema).unwrap();
    let s = e.fresh_tenant("svc");
    // The refusal the loader answers: a transaction of two roots is 403.
    let two = [
        json!({"op":"insert","path":"Account/A1","fields":{"balance":"1.00","status":"open","owner":"Ada"}}),
        json!({"op":"insert","path":"Account/A2","fields":{"balance":"2.00","status":"open","owner":"Ada"}}),
    ];
    assert_eq!(s.txn(two.to_vec()).unwrap_err().status, 403);
    assert_eq!(s.get("/v1/aggregates/Account/A1").unwrap_err().status, 404, "nothing was applied");
    let mut text = String::new();
    for i in 0..40 {
        text.push_str(&format!(
            "{{\"op\":\"insert\",\"path\":\"Account/R{i:02}\",\"fields\":{{\"balance\":\"{i}.00\",\"status\":\"open\",\"owner\":\"Ada\"}}}}\n"
        ));
    }
    assert_eq!(s.load_ndjson(&text).unwrap(), 40);
    assert_eq!(s.get("/v1/aggregates/Account/R00").unwrap()["fields"]["balance"], "0.00");
    assert_eq!(s.get("/v1/aggregates/Account/R39").unwrap()["fields"]["balance"], "39.00");
    // A refusal that is not about roots still names the first line of its transaction.
    let bad = s.load_ndjson("{\"op\":\"insert\",\"path\":\"Account/Z1\",\"fields\":{\"balance\":\"1.00\",\"status\":\"nope\",\"owner\":\"x\"}}\n").unwrap_err();
    assert!(bad.contains("fixture lines from 1") && bad.contains("422"), "{bad}");
}

const OPTIONAL: &str = r#"schema people version 1
aggregate Person {
  key id: string(8)
  1 name: string(20)
  2 phone: string(12) optional
  3 age: int32 optional
}
profile svc for service "svc" {
  txn scope cross
  get Person/{id}
  list Person limit 100
  insert Person
  update Person/{id}
}
"#;

#[test]
fn an_optional_field_is_absent_null_and_cleared_as_over_http() {
    let e = Embedded::open(OPTIONAL).unwrap();
    let s = e.fresh_tenant("svc");
    // Absent on insert: shown as null (spec/schema.md 3), not a default (an empty string, 0).
    s.post("/v1/aggregates/Person/P1", json!({"name": "Ada"})).unwrap();
    let got = s.get("/v1/aggregates/Person/P1").unwrap();
    assert!(got["fields"]["phone"].is_null() && got["fields"]["age"].is_null(), "{got}");
    // A value of zero or empty is a value.
    s.post("/v1/aggregates/Person/P2", json!({"name": "Bob", "phone": "", "age": 0})).unwrap();
    let got = s.get("/v1/aggregates/Person/P2").unwrap();
    assert_eq!(got["fields"]["phone"], "", "{got}");
    assert_eq!(got["fields"]["age"], 0, "{got}");
    // Writing null clears it again.
    s.request("PATCH", "/v1/aggregates/Person/P2", json!({"fields": {"age": null}})).unwrap();
    assert!(s.get("/v1/aggregates/Person/P2").unwrap()["fields"]["age"].is_null());
    // A required field is not optional: null there is refused, with the codec's status.
    let bad = s.post("/v1/aggregates/Person/P3", json!({"name": null})).unwrap_err();
    assert_eq!(bad.status, 422, "{}", bad.detail);
}

#[test]
fn sessions_of_one_embedded_work_from_several_threads_and_listings_page() {
    let e = Embedded::open(OPTIONAL).unwrap();
    std::thread::scope(|sc| {
        for t in 0..4 {
            let e = &e;
            sc.spawn(move || {
                let s = e.session("shared", "svc");
                for i in 0..25 {
                    s.post(&format!("/v1/aggregates/Person/T{t}-{i:02}"), json!({"name": "n"})).unwrap();
                }
            });
        }
    });
    let s = e.session("shared", "svc");
    let (mut seen, mut after) = (0, String::new());
    loop {
        let q = if after.is_empty() { "/v1/aggregates/Person?limit=30".to_string() } else { format!("/v1/aggregates/Person?limit=30&after={after}") };
        let page = s.get(&q).unwrap();
        seen += page["nodes"].as_array().unwrap().len();
        match page["next"].as_str() {
            Some(n) if !n.is_empty() => after = n.to_string(),
            _ => break,
        }
    }
    assert_eq!(seen, 100);
}

#[test]
fn a_query_string_is_percent_decoded_as_the_server_decodes_it() {
    let e = Embedded::open(SCHEMA).unwrap();
    let s = e.session("t", "svc");
    s.post("/v1/aggregates/Account/A1", json!({"balance": "1.00", "status": "open", "owner": "x"})).unwrap();
    s.post("/v1/aggregates/Account/A2", json!({"balance": "2.00", "status": "closed", "owner": "y"})).unwrap();
    // where={"status":"closed"}, percent-encoded as a client sends it (docs/network-api.md).
    let got = s.get("/v1/aggregates/Account?limit=50&where=%7B%22status%22%3A%22closed%22%7D").unwrap();
    let text = got.to_string();
    assert!(text.contains("A2") && !text.contains("A1"), "{text}");
}

/// Stores opened at the same time do not take each other's directory for one that was left
/// behind: the owner file appears already locked.
#[test]
fn stores_opened_at_the_same_time_keep_their_directories() {
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                for _ in 0..25 {
                    Embedded::open(SCHEMA).unwrap();
                }
            });
        }
    });
}

/// The same between processes, as parallel test runners start them: they share the temporary
/// directory and each sweeps it at every open.
#[test]
fn stores_opened_by_processes_at_once_keep_their_directories() {
    let children: Vec<_> = (0..4)
        .map(|_| {
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "stores_opened_at_the_same_time_keep_their_directories"])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for c in children {
        let o = c.wait_with_output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    }
}

/// OliviaDB/oliviadb#1144: a test uses `?` on the calls of a session, and names the error type
/// through this crate alone.
#[test]
fn a_refusal_is_an_error_for_the_question_mark() -> Result<(), Box<dyn std::error::Error>> {
    let e = Embedded::open(SCHEMA)?;
    let s = e.fresh_tenant("svc");
    s.post("/v1/aggregates/Account/A1", json!({"balance": "1.00", "status": "open", "owner": "Ada"}))?;
    assert_eq!(s.get("/v1/aggregates/Account/A1")?["fields"]["balance"], "1.00");
    let missing: oliviadb_embedded::Problem = s.get("/v1/aggregates/Account/A2").unwrap_err();
    // Status, kind and the detail the caller is sent; the other members are not printed.
    assert_eq!(missing.to_string(), format!("404 not-found: {}", missing.detail));
    Ok(())
}
