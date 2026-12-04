// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The four tasks of spec/sdk-dsl.md section 5 on the whole-schema crate of bank.olv, over HTTP
//! and over the native protocol, against the data tests/codegen_rust.rs loads. The expected
//! values are worked out by hand from that data.
use bank::*;
use std::sync::atomic::{AtomicUsize, Ordering};

fn dec(s: &str) -> Decimal {
    s.parse().unwrap()
}

fn tasks(db: &Db) -> Customer {
    // 1. A customer with all accounts, their transactions and the cards.
    let c: Customer = db.get(Customer::key("C1")).tree().send().unwrap();
    assert_eq!((c.id.as_str(), c.name.as_str(), c.branch.as_str()), ("C1", "Ada Lovelace", "B1"));
    assert_eq!(c.kind, CustomerKind::Retail { birth_date: Date::ymd(1815, 12, 10) });
    assert!(c.is_tree);
    assert_eq!(c.accounts.iter().map(|a| a.number.as_str()).collect::<Vec<_>>(), ["A1", "A2"]);
    let a1 = &c.accounts[0];
    assert_eq!((a1.currency.as_str(), a1.status), ("EUR", AccountStatus::Open));
    // Newest first (posted desc); the two twins of T1 in their insertion order.
    let amounts: Vec<Decimal> = a1.txns.iter().map(|t| t.amount).collect();
    assert_eq!(amounts, [dec("-12"), dec("-4.50"), dec("-3")]);
    assert_eq!(a1.txns[0].merchant.text, "M2");
    assert_eq!(c.cards.len(), 1);
    assert_eq!((c.cards[0].pan.as_str(), c.cards[0].account.text.as_str()), ("4111111111111111", "A1"));
    // A node read leaves the child listings empty and says so.
    let n: Customer = db.get(Customer::key("C1")).send().unwrap();
    assert!(!n.is_tree && n.accounts.is_empty());
    // 2. A page of accounts after a key.
    let page = db.list(Customer::key("C1").accounts()).after("A1").limit(50).send().unwrap();
    assert_eq!(page.nodes.iter().map(|a| a.number.as_str()).collect::<Vec<_>>(), ["A2"]);
    assert_eq!(page.next, None);
    // 4. The customer of a card through the unique index, and an untyped read.
    let owner = db.lookup(Index::card_by_pan("4111111111111111")).send().unwrap();
    assert_eq!(owner.map(|o| o.id), Some("C1".to_string()));
    assert_eq!(db.lookup(Index::card_by_pan("0000")).send().unwrap(), None);
    let any = db.get_untyped(Path::root("Customer").key(["C1"])).send().unwrap();
    assert_eq!((any.type_.as_str(), any.fields["name"].as_str()), ("Customer", Some("Ada Lovelace")));
    c
}

fn main() {
    let url = std::env::var("OLIVIADB_URL").unwrap();
    let native = std::env::var("OLIVIADB_NATIVE_ADDR").unwrap();
    let key = std::env::var("OLIVIADB_KEY").unwrap();
    let http = Db::new(oliviadb::Client::builder([url.as_str()]).api_key(&key).build().unwrap());
    let rows = Db::new(oliviadb::native::Native::connect_tcp(&native, "token", &key).unwrap());
    // The same reads decoded from JSON (HTTP) and from rows (native) give equal models.
    assert_eq!(tasks(&http), tasks(&rows));
    // 3. A transfer between two accounts of the customer in one transaction, relative.
    for db in [&http, &rows] {
        db.txn(|t| {
            t.update(Customer::key("C1").account("A1"), AccountPatch::new().add_balance(dec("-10.00")))?;
            t.update(Customer::key("C1").account("A2"), AccountPatch::new().add_balance(dec("10.00")))
        })
        .unwrap();
    }
    let bal = |n: &str| db_balance(&http, n);
    assert_eq!((bal("A1"), bal("A2")), (dec("80.00"), dec("20.00")));
    // update_checked: read, change, write back unchanged since the read. Another writer
    // changes the account between the first read and the commit: 412, the closure runs again.
    let runs = AtomicUsize::new(0);
    http.txn(|t| {
        if runs.fetch_add(1, Ordering::SeqCst) == 0 {
            t.update_checked(Customer::key("C1").account("A2"), |a| a.balance = Decimal::new(a.balance.unscaled + 100, 2))?;
            rows.update(Customer::key("C1").account("A2"), AccountPatch::new().add_balance(dec("5.00"))).unwrap();
            return Ok(());
        }
        t.update_checked(Customer::key("C1").account("A2"), |a| a.balance = Decimal::new(a.balance.unscaled + 100, 2))
    })
    .unwrap();
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    // 20.00 + 5.00 by the other writer, then + 1.00 once.
    assert_eq!(bal("A2"), dec("26.00"));
    // A transfer between two customers in one transaction (profile ops: txn scope cross), over
    // each transport: 26.00 - 2 x 6.00 on C1's A2, 2 x 6.00 on C5's A5.
    for db in [&http, &rows] {
        db.txn(|t| {
            t.update(Customer::key("C1").account("A2"), AccountPatch::new().add_balance(dec("-6.00")))?;
            t.update(Customer::key("C5").account("A5"), AccountPatch::new().add_balance(dec("6.00")))
        })
        .unwrap();
    }
    assert_eq!((bal("A2"), http.get(Customer::key("C5").account("A5")).send().unwrap().balance), (dec("14.00"), dec("12.00")));
    println!("dsl bank: all tasks passed over HTTP and the native protocol");
}

fn db_balance(db: &Db, n: &str) -> Decimal {
    db.get(Customer::key("C1").account(n)).send().unwrap().balance
}
