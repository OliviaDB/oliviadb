// SPDX-License-Identifier: Apache-2.0
//! The listings of API 2 (spec sdk-dsl 3.2, OliviaDB/oliviadb#353) against a server; the same steps and
//! hand-worked expectations as listing.py, listing.ts and Listing.java.

use oliviadb::v2::db::{Cmp, Db, Guards};
use oliviadb::v2::{month, year, Cursor, Decimal, Rounding, Snapshot};
use shop_lister_v2 as lister;
use shop_plain_v2 as plain;
use shop_small_v2 as small;

fn client(key: &str) -> oliviadb::Client {
    let url = std::env::var("OLIVIADB_URL").unwrap();
    oliviadb::Client::builder([url.as_str()]).api_key(key).build().unwrap()
}

fn all<T>(items: impl Iterator<Item = oliviadb::Result<T>>) -> Vec<T> {
    items.map(|x| x.unwrap()).collect()
}

fn refused<T>(r: oliviadb::Result<T>) {
    match r {
        Ok(_) => panic!("a profile without as_of cannot promise one state"),
        Err(e) => assert_eq!(e.status(), Some(403), "{e}"),
    }
}

fn main() {
    let db = Db::new(client("k-ops"));
    let other = Db::new(client("k-poster"));
    let c1 = lister::CustomerKey { id: "C1".into() };
    let p1 = plain::CustomerKey { id: "C1".into() };
    let p2 = plain::CustomerKey { id: "C2".into() };
    let seqs = |v: &[lister::Order]| v.iter().map(|o| o.key.seq).collect::<Vec<_>>();
    let pseqs = |v: &[plain::Order]| v.iter().map(|o| o.key.seq).collect::<Vec<_>>();
    let key = |seq| lister::OrderKey { seq };

    let orders = lister::list_customer_orders(&c1).limit(2);
    assert_eq!(seqs(&all(db.all(&orders))), [1, 2, 3, 4, 5]);
    assert_eq!(seqs(&all(db.all(&orders.clone().descending()))), [5, 4, 3, 2, 1]);
    let ends = orders.clone().from(key(2)).to(key(4));
    assert_eq!(seqs(&all(db.all(&ends))), [2, 3, 4]);
    assert_eq!(seqs(&all(db.all(&ends.clone().descending()))), [4, 3, 2]);

    let branch = lister::list_customers_by_branch().from("B1".to_string()).to("B1".to_string()).limit(1);
    let paths: Vec<String> = all(db.all(&branch)).into_iter().map(|h| h.path).collect();
    assert_eq!(paths, ["Customer/C1", "Customer/C2", "Customer/C4"]);
    let hits = db.list(&branch).unwrap();
    assert!(hits.one_state);
    let cursor = hits.cursor.as_ref().unwrap().to_string();
    let again = db.list(&branch.clone().after(Cursor::new(cursor))).unwrap();
    assert_eq!(again.items.iter().map(|h| h.path.as_str()).collect::<Vec<_>>(), ["Customer/C2"]);

    // sdk-dsl 3.6: a node with what is under it, from one state; a cut goes on as a listing.
    let whole = db.get_tree(lister::CustomerSubtree::from_wire, &[&c1], None).unwrap();
    assert_eq!(whole.value.node.branch, "B1");
    assert_eq!(seqs(&whole.value.orders), [1, 2, 3, 4, 5]);
    assert!(whole.complete() && whole.rest(lister::list_customer_orders(&c1)).is_none());
    let cut = db.get_tree(lister::CustomerSubtree::from_wire, &[&c1], Some(2)).unwrap();
    assert_eq!(seqs(&cut.value.orders), [1, 2]);
    assert!(!cut.complete());
    let tail = db.list(&cut.rest(lister::list_customer_orders(&c1)).unwrap().limit(2)).unwrap();
    assert_eq!(seqs(&tail.items), [3, 4]);
    assert!(tail.one_state && tail.version == cut.version);
    let last = db.next(&tail).unwrap().unwrap();
    assert_eq!(seqs(&last.items), [5]);
    assert!(last.one_state && !last.has_more());
    let then = db.get_tree_as_of(lister::CustomerSubtree::from_wire, &[&c1], None, whole.version).unwrap();
    assert_eq!(then.value, whole.value);
    // Without as_of the rest is read as it is now, and the page says so.
    let now = other.get_tree(plain::CustomerSubtree::from_wire, &[&p1], Some(2)).unwrap();
    let tail2 = other.list(&now.rest(plain::list_customer_orders(&p1)).unwrap()).unwrap();
    assert_eq!(pseqs(&tail2.items), [3, 4, 5]);
    assert!(!tail2.one_state);

    // Without as_of a deletion shows; the key the page ended at may be the one deleted.
    let up = other.list(&plain::list_customer_orders(&p1).limit(2)).unwrap();
    assert_eq!(pseqs(&up.items), [1, 2]);
    assert!(up.has_more() && up.one_state);
    let pinned = db.list(&orders.clone().snapshot(Snapshot::Required)).unwrap();
    assert_eq!(seqs(&pinned.items), [1, 2]);
    other.delete((&p1, &plain::OrderKey { seq: 2 }), &Guards::default()).unwrap();
    other.delete((&p1, &plain::OrderKey { seq: 3 }), &Guards::default()).unwrap();
    let up2 = other.next(&up).unwrap().unwrap();
    assert_eq!(pseqs(&up2.items), [4, 5]);
    assert!(!up2.one_state);
    // The pinned listing still shows the state of its first page.
    let second = db.next(&pinned).unwrap().unwrap();
    assert_eq!(seqs(&second.items), [3, 4]);
    assert!(second.one_state);

    let down = other.list(&plain::list_customer_orders(&p2).limit(2).descending()).unwrap();
    assert_eq!(pseqs(&down.items), [5, 4]);
    other.delete((&p2, &plain::OrderKey { seq: 4 }), &Guards::default()).unwrap();
    let down2 = other.next(&down).unwrap().unwrap();
    assert_eq!(pseqs(&down2.items), [3, 2]);
    let down3 = other.next(&down2).unwrap().unwrap();
    assert_eq!(pseqs(&down3.items), [1]);
    assert!(!down3.has_more());

    // A read gives the node's version; if_version refuses a write once the node changed (spec 4.11).
    let k1 = lister::OrderKey { seq: 1 };
    let read = db.get_versioned(lister::Order::from_wire, &[&c1, &k1]).unwrap();
    assert_eq!(read.model.note, "C1-1");
    let note = |text: &str| {
        let mut p = lister::OrderPatch::default();
        p.note = lister::Change::Set(text.into());
        p
    };
    let at = |version| Guards { if_version: Some(version), ..Default::default() };
    db.update(&note("a"), (&c1, &k1), &at(read.version.clone())).unwrap();
    let stale = db.update(&note("b"), (&c1, &k1), &at(read.version)).unwrap_err();
    assert_eq!(stale.status(), Some(412), "{stale}");
    assert_eq!(db.get(lister::Order::from_wire, &[&c1, &k1]).unwrap().note, "a");
    // The version of a listing page is one too.
    let page = db.list(&orders).unwrap();
    db.update(&note("c"), (&c1, &k1), &at(page.version)).unwrap();
    assert_eq!(db.get(lister::Order::from_wire, &[&c1, &k1]).unwrap().note, "c");
    // The stored result of a transaction by its idempotency key, without writing (spec schema.md 6.4).
    assert!(db.txn_result("e21:note").unwrap().is_none());
    let sent = db
        .transaction(|t| {
            t.idempotency_key("e21:note")?;
            t.update(&note("d"), (&c1, &k1), &Guards::default())
        })
        .unwrap();
    let stored = db.txn_result("e21:note").unwrap().unwrap();
    assert!(stored.replayed == Some(true) && stored.version == sent.version);
    assert_eq!(db.get(lister::Order::from_wire, &[&c1, &k1]).unwrap().note, "d");

    // A writer of the test moves money between orders 1 and 5 of C4: every state sums to 50.00.
    let cents = |amounts: Vec<String>| amounts.iter().map(|a| (a.parse::<f64>().unwrap() * 100.0).round() as i64).sum::<i64>();
    let c4 = lister::list_customer_orders(&lister::CustomerKey { id: "C4".into() }).limit(1);
    let p4 = plain::list_customer_orders(&plain::CustomerKey { id: "C4".into() }).limit(1);
    for _ in 0..10 {
        let mut walk = db.all(&c4.clone().snapshot(Snapshot::Required));
        let amounts = walk.by_ref().map(|o| o.unwrap().amount.to_string()).collect();
        assert_eq!(cents(amounts), 5000);
        assert!(walk.one_state());
    }
    let mut pwalk = other.all(&p4);
    assert_eq!(pwalk.by_ref().count(), 5);
    assert!(!pwalk.one_state());
    refused(other.all(&p4.snapshot(Snapshot::Required)).collect::<oliviadb::Result<Vec<_>>>());

    totals(&db);
    old();
    println!("rust listings ok");
}

/// Totals (spec sdk-dsl 3.5), as in listing.py: the grants say `limit 2`, so they are folded from pages.
fn totals(db: &Db) {
    use lister::OrderFields as F;
    let total: Decimal = "50.00".parse().unwrap();
    let c4all = lister::list_customer_orders(&lister::CustomerKey { id: "C4".into() });
    for _ in 0..10 {
        assert_eq!(db.sum(&c4all, F::amount()).unwrap(), Some(total.clone()));
        assert_eq!(db.count(&c4all).unwrap(), 5);
    }
    let small_db = Db::new(client("k-small"));
    let s4 = small::list_customer_orders(&small::CustomerKey { id: "C4".into() });
    refused(small_db.sum(&s4, small::OrderFields::amount()));
    refused(small_db.count(&s4));
    assert_eq!(small_db.count(&s4.clone().snapshot(Snapshot::Any)).unwrap(), 5);

    // C2 has the orders 1, 2, 3 and 5, each of 10.00; order 1 becomes 10.01: 40.01 / 4 = 10.0025.
    let c2 = lister::CustomerKey { id: "C2".into() };
    let mut p = lister::OrderPatch::default();
    p.amount = lister::Change::Set("10.01".parse().unwrap());
    db.update(&p, (&c2, &lister::OrderKey { seq: 1 }), &Guards::default()).unwrap();
    let two = lister::list_customer_orders(&c2);
    let dec = |v: Option<Decimal>| v.map(|d| d.to_string());
    assert_eq!(db.count(&two).unwrap(), 4);
    assert_eq!(dec(db.sum(&two, F::amount()).unwrap()).as_deref(), Some("40.01"));
    assert_eq!(dec(db.min(&two, F::amount()).unwrap()).as_deref(), Some("10.00"));
    assert_eq!(dec(db.max(&two, F::amount()).unwrap()).as_deref(), Some("10.01"));
    assert_eq!(db.min(&two, F::note()).unwrap().as_deref(), Some("C2-1"));
    assert_eq!(db.max(&two, F::note()).unwrap().as_deref(), Some("C2-5"));
    let avg = |scale, mode| dec(db.avg(&two, F::amount(), scale, mode).unwrap()).unwrap();
    assert_eq!(avg(2, Rounding::HalfEven), "10.00");
    assert_eq!(avg(2, Rounding::Up), "10.01");
    assert_eq!(avg(3, Rounding::HalfUp), "10.003");
    assert_eq!(avg(3, Rounding::HalfEven), "10.002");
    assert_eq!(avg(4, Rounding::Exact), "10.0025");
    assert!(db.avg(&two, F::amount(), 2, Rounding::Exact).is_err(), "10.0025 does not end at 2 places");
    let mut groups: Vec<String> = db
        .group_by_sum(&two, &[&F::amount()], F::amount())
        .unwrap()
        .iter()
        .map(|g| format!("{} {} {}", g.key(&F::amount()).unwrap().unwrap(), g.count, g.sum.as_ref().unwrap()))
        .collect();
    groups.sort();
    assert_eq!(groups, ["10.00 3 30.00", "10.01 1 10.01"]);
    let some = two.clone().from(lister::OrderKey { seq: 2 }).to(lister::OrderKey { seq: 3 });
    assert_eq!(db.count(&some).unwrap(), 2);
    assert_eq!(dec(db.sum(&some, F::amount()).unwrap()).as_deref(), Some("20.00"));
    let none = two.clone().from(lister::OrderKey { seq: 6 });
    assert_eq!(db.count(&none).unwrap(), 0);
    assert_eq!(db.sum(&none, F::amount()).unwrap(), None);
    assert!(db.group_by(&none, &[&F::amount()]).unwrap().is_empty());
    assert_eq!(db.min(&none, F::note()).unwrap(), None);
    assert_eq!(db.avg(&none, F::amount(), 2, Rounding::Up).unwrap(), None);
    for bad in [two.clone().limit(1), two.clone().descending()] {
        assert!(db.count(&bad).is_err(), "a total is of the whole listing");
    }
    assert!(db.count(&lister::list_customers_by_branch().to("B1".to_string())).is_err(), "an index listing has no totals");

    // Group keys of a date (order n is placed on 2024-0n-15), a condition, and the native protocol:
    // C2 has the orders 1, 2, 3 and 5, 40.01 in all. Every listing is longer than the grant's `limit 2`.
    let date = |v: Option<oliviadb::dsl::Date>| v.map(|d| d.to_string());
    assert_eq!(date(db.min(&two, F::placed()).unwrap()).as_deref(), Some("2024-01-15"));
    assert_eq!(date(db.max(&two, F::placed()).unwrap()).as_deref(), Some("2024-05-15"));
    let y = year(F::placed());
    let years = db.group_by_sum(&two, &[&y], F::amount()).unwrap();
    assert_eq!(years.len(), 1);
    assert_eq!(date(years[0].key(&y).unwrap()).as_deref(), Some("2024-01-01"));
    assert_eq!((years[0].count, years[0].sum.as_ref().unwrap().to_string().as_str()), (4, "40.01"));
    let m = month(F::placed());
    let mut months: Vec<String> = db.group_by(&two, &[&m]).unwrap().iter().map(|g| format!("{} {}", date(g.key(&m).unwrap()).unwrap(), g.count)).collect();
    months.sort();
    assert_eq!(months, ["2024-01-01 1", "2024-02-01 1", "2024-03-01 1", "2024-05-01 1"]);
    assert_eq!(db.group_by(&two, &[&year(F::placed()), &F::amount()]).unwrap().len(), 2);
    let third = two.clone().where_(lister::OrderCond { note: Some(Cmp::eq("C2-3".to_string())), ..Default::default() });
    assert_eq!(db.count(&third).unwrap(), 1);
    assert_eq!(dec(db.sum(&third, F::amount()).unwrap()).as_deref(), Some("10.00"));
    let addr = std::env::var("OLIVIADB_NATIVE_ADDR").unwrap();
    let nat = Db::new(oliviadb::native::Native::connect_tcp(&addr, "token", "k-ops").unwrap());
    assert_eq!(nat.count(&two).unwrap(), 4);
    assert_eq!(dec(nat.sum(&two, F::amount()).unwrap()).as_deref(), Some("40.01"));
    assert_eq!(date(nat.max(&two, F::placed()).unwrap()).as_deref(), Some("2024-05-15"));
    assert_eq!(nat.group_by(&two, &[&month(F::placed())]).unwrap().len(), 4);
    // Rounding of a negative average, by the definitions of java.math.RoundingMode: -40.01 / 4 = -10.0025.
    for (seq, amount) in [(1, "-10.01"), (2, "-10.00"), (3, "-10.00"), (5, "-10.00")] {
        let mut p = lister::OrderPatch::default();
        p.amount = lister::Change::Set(amount.parse().unwrap());
        db.update(&p, (&c2, &lister::OrderKey { seq }), &Guards::default()).unwrap();
    }
    for (scale, mode, want) in [
        (2, Rounding::Floor, "-10.01"),
        (2, Rounding::Ceiling, "-10.00"),
        (2, Rounding::Down, "-10.00"),
        (2, Rounding::Up, "-10.01"),
        (3, Rounding::HalfUp, "-10.003"),
        (3, Rounding::HalfEven, "-10.002"),
    ] {
        assert_eq!(dec(db.avg(&two, F::amount(), scale, mode).unwrap()).as_deref(), Some(want), "{scale} {mode:?}");
    }
}

/// The same in API 1: totals, and the iteration's sign.
fn old() {
    use shop_lister::{Customer, Db, OrderFields, Snapshot};
    let old = Db::new(client("k-ops"));
    let oldp = shop_plain::Db::new(client("k-poster"));
    let o4 = || Customer::key("C4").orders();
    let q4 = || shop_plain::Customer::key("C4").orders();
    let amount = shop_plain::OrderFields::amount;
    for _ in 0..10 {
        let sum = old.list(o4()).limit(1).snapshot(Snapshot::Required).sum(OrderFields::amount()).unwrap();
        assert_eq!(sum.unwrap().to_string(), "50.00");
        assert_eq!(old.list(o4()).limit(1).snapshot(Snapshot::Required).count().unwrap(), 5);
        let mut w = old.list(o4()).limit(1).snapshot(Snapshot::Required).iter();
        assert_eq!(w.by_ref().map(|o| o.unwrap()).count(), 5);
        assert!(w.one_state());
    }
    let mut w = oldp.list(q4()).limit(1).iter();
    assert_eq!(w.by_ref().map(|o| o.unwrap()).count(), 5);
    assert!(!w.one_state());
    assert_eq!(oldp.list(q4()).limit(1).count().unwrap(), 5);
    let sum = oldp.list(q4()).snapshot(Snapshot::Required).sum(amount()).unwrap();
    assert_eq!(sum.unwrap().to_string(), "50.00");
    refused(oldp.list(q4()).limit(1).snapshot(Snapshot::Required).sum(amount()));
    refused(oldp.list(q4()).limit(1).snapshot(Snapshot::Required).count());
    refused(oldp.list(q4()).limit(1).snapshot(Snapshot::Required).min(amount()));
    refused(oldp.list(q4()).limit(1).snapshot(Snapshot::Required).iter().collect::<oliviadb::Result<Vec<_>>>());
    let first = oldp.list(q4()).limit(1).send().unwrap();
    refused(oldp.list(q4()).limit(1).snapshot(Snapshot::Required).continue_after(&first).unwrap().send());
    let page = oldp.list(q4()).limit(1).continue_after(&first).unwrap().send().unwrap();
    assert!(first.one_state && !page.one_state);
}
