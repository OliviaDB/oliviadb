// SPDX-License-Identifier: Apache-2.0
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
    // Newest first (posted desc); the two twins of T1 newest first too (spec/path-keys.md, twins under a desc key).
    let amounts: Vec<Decimal> = a1.txns.iter().map(|t| t.amount).collect();
    assert_eq!(amounts, [dec("-12"), dec("-3"), dec("-4.50")]);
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
    assert_eq!(owner.and_then(|o| o.root).map(|o| o.id), Some("C1".to_string()));
    assert_eq!(db.lookup(Index::card_by_pan("0000")).send().unwrap(), None);
    // count over pages of `limit` examined, one version (native-protocol.md 4.6); where on a page.
    let txns = || Customer::key("C1").account("A1").txns();
    assert_eq!(db.list(txns()).count().unwrap(), 3);
    assert_eq!(db.list(txns()).where_(TxnWhere::default().merchant(Ref::new("M1"))).count().unwrap(), 2);
    // A reference gives the typed key of its target, which `get` takes (OliviaDB/oliviadb#344).
    let t1 = db.list(txns()).where_(TxnWhere::default().merchant(Ref::new("M1"))).send().unwrap();
    let mk: MerchantKey = t1.nodes[0].merchant.key().unwrap();
    assert_eq!(mk, MerchantKey::new("M1"));
    assert_eq!(db.get(mk).send().unwrap().id, "M1");
    let m2 = db.list(txns()).where_(TxnWhere::default().merchant(Ref::new("M2"))).send().unwrap();
    assert_eq!(m2.nodes.iter().map(|t| t.amount).collect::<Vec<_>>(), [dec("-12")]);
    // An index range: txn_by_merchant (merchant, posted desc), M1's two entries, then M2's one.
    assert_eq!(db.list(txns()).where_(TxnWhere::default().amount_cmp(Cmp::Lt, dec("-4"))).count().unwrap(), 2);
    let by_m1 = || db.lookup(Index::txn_by_merchant_range("M1"));
    // The index is `async`: its entries appear shortly after the writes.
    let mut waited = 0;
    while by_m1().count().unwrap() != 2 && waited < 100 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        waited += 1;
    }
    assert_eq!(by_m1().count().unwrap(), 2);
    assert_eq!(by_m1().page().unwrap().hits.len(), 2);
    let p1 = by_m1().limit(1).page().unwrap();
    assert_eq!(p1.hits.len(), 1);
    let p2 = by_m1().limit(1).after(Cursor::next(p1.next.as_deref().unwrap())).page().unwrap();
    assert_eq!(p2.hits.len(), 1);
    assert_ne!(p1.hits[0].path, p2.hits[0].path);
    assert_eq!(db.lookup(Index::txn_by_merchant_range("M2")).count().unwrap(), 1);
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
    // A path the server gave as text (`existing`, a lookup hit) is the typed path again (#356); text
    // that names another type, or a listing, is refused.
    let again = AccountPath::from_text(Customer::key("C1").account("A1").0.as_str()).unwrap();
    assert_eq!(http.get(again).send().unwrap().balance, db_balance(&http, "A1"));
    for wrong in ["Customer/C1", "Customer/C1/Account", "Customer/C1/Card/A1"] {
        assert!(AccountPath::from_text(wrong).is_err(), "{wrong}");
    }
    assert_eq!((bal("A1"), bal("A2")), (dec("80.00"), dec("20.00")));
    // update_checked: read, change, write back unchanged since the read. Another writer
    // changes the account between the first read and the commit: 412, the closure runs again.
    let runs = AtomicUsize::new(0);
    http.txn(|t| {
        if runs.fetch_add(1, Ordering::SeqCst) == 0 {
            t.update_checked(Customer::key("C1").account("A2"), |a| a.balance = Decimal::new(a.balance.unscaled + 100, 2))?;
            rows.update(Customer::key("C1").account("A2"), AccountPatch::new().add_balance(dec("5.00"))).send().unwrap();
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
    // The testers' three cases (OliviaDB/oliviadb#557): a `..` copy that changes another field only is
    // still its record's; the path another record was read with (the same number under another
    // customer) and a key changed after the read are refused, before anything is sent.
    let a1 = http.get(Customer::key("C1").account("A1")).send().unwrap();
    let other = http.get(Customer::key("C5").account("A1")).send().unwrap();
    assert!(Account { balance: dec("0.00"), ..a1.clone() }.try_node().is_ok());
    for (what, wrong) in [
        ("another record's path", Account { path: other.path.clone(), ..a1.clone() }),
        ("a changed key", Account { number: "A2".into(), ..a1.clone() }),
    ] {
        assert!(wrong.try_node().is_err(), "a model with {what} was accepted");
        let handle = wrong.node().unwrap();
        assert!(matches!(http.get(handle).send(), Err(oliviadb::Error::Config(_))), "{what}");
    }
    println!("dsl bank: all tasks passed over HTTP and the native protocol");
}

fn db_balance(db: &Db, n: &str) -> Decimal {
    db.get(Customer::key("C1").account(n)).send().unwrap().balance
}
