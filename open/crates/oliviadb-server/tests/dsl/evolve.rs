// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Code generated from the next version of bank.olv (Account with field 4 `memo`) against the
//! server restarted with that version, whose accounts C1/A1 and C1/A2 were written under the
//! older one (tests/dsl_server start_evolved): read by field number, the new field with its
//! declared default (`spec/schema.md` 4.5: an empty string); an update writes the node back in
//! the generated (deployed) layout. Expected values worked out by hand from that data.
use bank_next::*;

fn dec(s: &str) -> Decimal {
    s.parse().unwrap()
}

fn layout(db: &Db, n: &str) -> String {
    db.get_untyped(Path::root("Customer").key(["C1"]).child("Account").key([n])).send().unwrap().layout
}

fn main() {
    let url = std::env::var("OLIVIADB_URL").unwrap();
    let key = std::env::var("OLIVIADB_KEY").unwrap();
    let http = Db::new(oliviadb::Client::builder([url.as_str()]).api_key(&key).build().unwrap());
    let rows = Db::new(oliviadb::native::Native::connect_tcp(&std::env::var("OLIVIADB_NATIVE_ADDR").unwrap(), "token", &key).unwrap());
    let old = layout(&http, "A1");
    assert_ne!(old, <Account as Model>::LAYOUT, "A1 is stored with the older layout");
    for db in [&http, &rows] {
        let a = db.get(Customer::key("C1").account("A1")).send().unwrap();
        assert_eq!((a.number.as_str(), a.balance, a.status, a.memo.as_str()), ("A1", dec("100.00"), AccountStatus::Open, ""));
        let c = db.get(Customer::key("C1")).tree().send().unwrap();
        assert_eq!(c.accounts.iter().map(|a| (a.number.as_str(), a.memo.as_str())).collect::<Vec<_>>(), [("A1", ""), ("A2", "")]);
    }
    // update_checked over HTTP: read by the older layout, written back in the generated one.
    http.txn(|t| t.update_checked(Customer::key("C1").account("A1"), |a| a.memo = "moved".into())).unwrap();
    assert_eq!(layout(&http, "A1"), <Account as Model>::LAYOUT);
    // A patch over the native protocol, the same.
    rows.update(Customer::key("C1").account("A2"), AccountPatch::new().set_memo("n2".into())).unwrap();
    assert_eq!(layout(&rows, "A2"), <Account as Model>::LAYOUT);
    for db in [&http, &rows] {
        let c = db.get(Customer::key("C1")).tree().send().unwrap();
        let got: Vec<_> = c.accounts.iter().map(|a| (a.number.as_str(), a.balance, a.memo.as_str())).collect();
        assert_eq!(got, [("A1", dec("100.00"), "moved"), ("A2", dec("0.00"), "n2")]);
    }
    println!("dsl evolve: older versions read by field number, written back in the generated layout");
}
