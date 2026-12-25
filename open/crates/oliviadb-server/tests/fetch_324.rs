// SPDX-License-Identifier: Apache-2.0
//! Fetch plans (OliviaDB/oliviadb#324, spec/native-protocol.md 4.14): `?fetch=` reads a node and the
//! children it names in one snapshot. Expected values: what a plain read and a plain listing of the
//! same nodes answer (the spec's rule), and the keys inserted below.

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema bank version 1
aggregate Customer {
  key id: string(4)
  1 name: string(20)
  child Account [no: string(4)] unique {
    1 balance: decimal(9,2)
    child Posting [seq: int32] unique {
      1 amount: decimal(9,2)
    }
  }
  child Card [no: string(4)] unique { 1 limit: int32 }
  child Secret [no: string(4)] unique { 1 x: int32 }
}
profile teller for service "svc" {
  consistency strong, as_of allowed
  get Customer/{id}
  get Customer/{id}/Account/{a}
  get Customer/{id}/Account/{a}/Posting/{p}
  get Customer/{id}/Card/{c}
  list Customer/{id}/Account limit 100
  list Customer/{id}/Account/{a}/Posting limit 100
  list Customer/{id}/Card limit 100
  insert Customer
  insert Customer/{id}/Account
  insert Customer/{id}/Account/{a}/Posting
  mask Customer.name partial(2)
}
"#;

const C: &str = "/v1/aggregates/Customer/C1";

fn t(name: &str) -> T {
    let t = T::with_schema(name, SCHEMA);
    t.ok("POST", "/v1/aggregates/Customer/C1", json!({"fields": {"name": "Ada Lovelace"}}));
    for a in ["A1", "A2"] {
        t.ok("POST", &format!("{C}/Account/{a}"), json!({"fields": {"balance": "0.00"}}));
        for s in 1..=3 {
            t.ok("POST", &format!("{C}/Account/{a}/Posting/{s}"), json!({"fields": {"amount": "1.00"}}));
        }
    }
    t
}

fn paths(v: &Value) -> Vec<&str> {
    v.as_array().unwrap_or_else(|| panic!("{v}")).iter().map(|n| n["path"].as_str().unwrap()).collect()
}

fn get(t: &T, q: &str) -> Value {
    t.ok("GET", &format!("{C}?{q}"), Value::Null)
}

#[test]
fn the_children_named_are_read_and_no_others() {
    let t = t("f324-named");
    let v = get(&t, "fetch=Account,Card");
    assert_eq!(paths(&v["children"]["Account"]), ["Customer/C1/Account/A1", "Customer/C1/Account/A2"]);
    // Named and empty is an empty list; not named is absent, at every level.
    assert_eq!(v["children"]["Card"], json!([]), "{v}");
    assert!(v["children"].get("Secret").is_none(), "{v}");
    assert!(v["children"]["Account"][0].get("children").is_none(), "{v}");
    assert!(v.get("next").is_none() && v.get("selected").is_none(), "{v}");
    // Each node as a plain read gives it, masks included.
    let plain = get(&t, "");
    assert_eq!(v["fields"], plain["fields"]);
    assert_eq!(v["fields"]["name"], "**********ce");
    assert_eq!(v["version"], plain["version"]);
}

#[test]
fn a_window_per_listing_gives_the_newest_and_says_where_to_go_on() {
    let t = t("f324-window");
    let v = get(&t, "fetch=Account.Posting(desc,limit=2)");
    for (i, a) in ["A1", "A2"].iter().enumerate() {
        let got = &v["children"]["Account"][i]["children"]["Posting"];
        assert_eq!(paths(got), [format!("Customer/C1/Account/{a}/Posting/3"), format!("Customer/C1/Account/{a}/Posting/2")]);
        let plain = t.ok("GET", &format!("{C}/Account/{a}/Posting?order=desc&limit=2"), Value::Null);
        assert_eq!(v["next"][format!("Customer/C1/Account/{a}/Posting")], plain["next"], "{v}");
    }
}

#[test]
fn one_child_is_selected_by_its_key() {
    let t = t("f324-key");
    let v = get(&t, "fetch=Account[A2].Posting(limit=1)");
    assert_eq!(paths(&v["children"]["Account"]), ["Customer/C1/Account/A2"]);
    assert_eq!(paths(&v["children"]["Account"][0]["children"]["Posting"]), ["Customer/C1/Account/A2/Posting/1"]);
    // The listing holds a selection, not all accounts: the answer says so.
    assert_eq!(v["selected"], json!(["Customer/C1/Account"]));
    // With the whole listing named too, every account is there and only A2 has its postings.
    let v = get(&t, "fetch=Account,Account[A2].Posting");
    assert_eq!(paths(&v["children"]["Account"]), ["Customer/C1/Account/A1", "Customer/C1/Account/A2"]);
    assert!(v["children"]["Account"][0].get("children").is_none(), "{v}");
    assert_eq!(paths(&v["children"]["Account"][1]["children"]["Posting"]).len(), 3);
    assert!(v.get("selected").is_none(), "{v}");
    // A selected child outside the window of the listing follows it; one that does not exist is not there.
    let v = get(&t, "fetch=Account(limit=1),Account[A2],Account[ZZ]");
    assert_eq!(paths(&v["children"]["Account"]), ["Customer/C1/Account/A1", "Customer/C1/Account/A2"]);
}

#[test]
fn a_fetch_plan_is_read_at_one_version() {
    let t = t("f324-asof");
    let before = get(&t, "")["version"].as_str().unwrap().to_string();
    t.ok("POST", &format!("{C}/Account/A1/Posting/4"), json!({"fields": {"amount": "1.00"}}));
    let v = get(&t, &format!("fetch=Account[A1].Posting&as_of={before}"));
    assert_eq!(paths(&v["children"]["Account"][0]["children"]["Posting"]).len(), 3);
    assert_eq!(v["version"], json!(before));
}

#[test]
fn a_plan_that_cannot_be_answered_is_refused_whole() {
    let t = t("f324-refused");
    for (q, status, what) in [
        ("fetch=Nothing", 422, "Nothing"),
        ("fetch=Account.Nothing", 422, "Nothing"),
        ("fetch=Secret", 403, "Secret"),
        ("fetch=Account(limit=0)", 422, "limit"),
        ("fetch=Account(limit=1),Account(limit=2)", 422, "Account"),
        ("fetch=Account[A1](limit=1)", 422, "Account"),
        ("fetch=Account[A1", 422, "fetch"),
        ("fetch=Account&tree=true", 422, "tree"),
        ("fetch=Account&limit=1", 422, "limit"),
    ] {
        let e = t.run("GET", &format!("{C}?{q}"), Value::Null).unwrap_err();
        assert_eq!(e.status, status, "{q}: {}", e.detail);
        assert!(e.detail.contains(what), "{q}: {}", e.detail);
    }
    let e = t.run("GET", &format!("{C}/Account?fetch=Posting"), Value::Null).unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
}
