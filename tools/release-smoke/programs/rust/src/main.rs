// SPDX-License-Identifier: Apache-2.0
//! Release smoke: the crates.io client `oliviadb` against a running server with bank.olv, the
//! same checks as programs/python/aggregates.py (HTTP client and native protocol).
use oliviadb::native::{Native, TlsOptions};
use oliviadb::typed::PageOpts;
use oliviadb::{AggPath, Client, TxnOp};
use serde_json::{json, Value};

fn env(k: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| panic!("{k} is not set"))
}

fn check(cond: bool, what: &str) {
    if !cond {
        println!("FAIL rust: {what}");
        std::process::exit(1);
    }
    println!("ok   rust: {what}");
}

fn status<T>(r: oliviadb::Result<T>) -> u16 {
    match r {
        Ok(_) => 200,
        Err(e) => e.status().unwrap_or(0),
    }
}

fn main() {
    let id = env("SMOKE_ID") + "RS";
    let (a, b) = (format!("{id}-A"), format!("{id}-B"));
    let cust = AggPath::new("Customer").key([id.as_str()]);
    let acct = |n: &str| cust.clone().child("Account").key([n]);
    let http = Client::builder([env("OLIVIADB_URL")])
        .api_key(&env("OLIVIADB_KEY"))
        .ca_file(env("OLIVIADB_CA_FILE"))
        .unwrap()
        .build()
        .unwrap();

    // HTTP client.
    let w = http.agg_insert(&cust, json!({"name": "Grace Hopper", "branch": "B1"}), None);
    check(w.is_ok(), &format!("http insert customer ({w:?})"));
    for n in [&a, &b] {
        let w = http.agg_insert(&acct(n), json!({"currency": "EUR", "balance": "100.00", "status": "open"}), None);
        check(w.is_ok(), &format!("http insert account {n}"));
    }
    let st = status(http.agg_insert(&cust, json!({"name": "again", "branch": "B1"}), None));
    check(st == 409, &format!("http insert existing customer -> 409 ({st})"));
    let tree = http.agg_tree(&cust, None).unwrap();
    let kids = tree["children"]["Account"].as_array().map(|v| v.len());
    check(kids == Some(2), &format!("http tree read: {kids:?} accounts"));
    let opts = PageOpts { limit: Some(1), ..Default::default() };
    let p1 = http.agg_list(&cust.clone().child("Account"), &opts, None).unwrap();
    check(p1.nodes.len() == 1 && p1.next.is_some(), "http list page 1");
    let opts2 = PageOpts { limit: Some(1), after: p1.next.clone(), ..Default::default() };
    let p2 = http.agg_list(&cust.clone().child("Account"), &opts2, None).unwrap();
    check(p2.nodes.len() == 1 && p2.nodes[0].path.ends_with(&b), "http list page 2");
    let l = http.lookup("account_by_number", &[b.as_str()], None).unwrap();
    check(l.results.len() == 1 && l.results[0].record == format!("Customer/{id}"), "http lookup on the unique index");
    let u = http.agg_update(&acct(&a), json!({"balance": "90.00"}));
    check(u.is_ok(), "http update balance");
    let t = http.txn(&[
        TxnOp::Insert { path: acct(&a).child("Entry").key(["2026-12-01T10:00:00Z", "1"]), fields: json!({"amount": "-10.00", "memo": "x"}), position: None },
        TxnOp::Update { path: acct(&a), fields: json!({"balance": "80.00"}) },
    ]);
    check(t.is_ok(), &format!("http transaction ({t:?})"));
    let st = status(http.txn(&[
        TxnOp::Update { path: acct(&a), fields: json!({"balance": "0.00"}) },
        TxnOp::Insert { path: acct(&b), fields: json!({"currency": "EUR", "balance": "1.00", "status": "open"}), position: None },
    ]));
    let bal = |c: &Client| c.agg_get(&acct(&a), None).unwrap().fields["balance"].clone();
    check(st == 409 && bal(&http) == json!("80.00"), &format!("http failing transaction -> 409, nothing applied ({st})"));
    let st = status(http.agg_delete(&cust));
    check(st == 403, &format!("http delete (not granted) -> 403 ({st})"));

    // Native protocol (the Get started program's calls).
    let addr = format!("{}:{}", env("OLIVIADB_NATIVE_HOST"), env("OLIVIADB_NATIVE_PORT"));
    let tls = TlsOptions { ca_file: Some(env("OLIVIADB_CA_FILE").into()), server_name: None };
    let db = Native::connect_tls(&addr, &tls, "token", &env("OLIVIADB_KEY")).unwrap();
    let (st, _) = db
        .txn(&json!({"ops": [{"op": "update", "path": format!("Customer/{id}/Account/{a}"), "add": {"balance": "-12.50"}}]}))
        .unwrap();
    check(st == 200 && bal(&http) == json!("67.50"), &format!("native transaction with add -> 67.50 ({st})"));
    let rows = db.get(&format!("Customer/{id}"), &[("tree", "true")]).unwrap();
    let types: Vec<String> = rows.nodes().map(|n| n.unwrap().desc().type_name().to_string()).collect();
    check(types == ["Customer", "Account", "Entry", "Account"], &format!("native tree read {types:?}"));
    let hits = db.lookup("account_by_number", &[("key", a.as_str())]).unwrap();
    let segs: Vec<String> = hits.nodes().map(|n| n.unwrap().segment().unwrap()).collect();
    check(segs == [id.clone()], &format!("native lookup {segs:?}"));
    let r = db.write("POST", &format!("Customer/{id}"), &json!({"fields": {"name": "x"}}));
    let st = match r {
        Ok((s, _)) => s,
        Err(e) => e.status().unwrap_or(0),
    };
    check(st == 409, &format!("native insert existing -> 409 ({st})"));
    let r: Result<(u16, Value), _> = db.write("DELETE", &format!("Customer/{id}"), &json!({}));
    let st = match r {
        Ok((s, _)) => s,
        Err(e) => e.status().unwrap_or(0),
    };
    check(st == 403, &format!("native delete (not granted) -> 403 ({st})"));
    println!("PASS rust");
}
