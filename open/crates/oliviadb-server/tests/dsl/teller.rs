// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The `teller` profile of spec/schema/examples/bank.olv through its typed Rust code, against the
//! data tests/dsl_server loads for the profile programs. Expected values worked out by hand: the
//! profile's field grants, the order of keys (`posted desc`, twins in insertion order), its rows
//! (branch B1), its limits, inserts of unkeyed twins at a position.
use bank_teller::*;

const T1: &str = "2026-11-30T08:00:00.000000Z";
const T2: &str = "2026-12-01T09:30:00.000000Z";

fn main() {
    let key = std::env::var("OLIVIADB_KEY").unwrap();
    let db = Db::new(oliviadb::Client::builder([std::env::var("OLIVIADB_URL").unwrap().as_str()]).api_key(&key).build().unwrap());

    // get Customer/{id} fields(name, branch, kind): the case without the fields it hides.
    let n = db.get(Customer::key("C1")).send().unwrap();
    assert_eq!((n.id.as_str(), n.name.as_str(), n.branch.as_str(), n.kind.clone()), ("C1", "Ada Lovelace", "B1", CustomerKind::Retail));
    // A key that needs percent-encoding ("C 4/x" is Customer/C%204%2Fx).
    assert_eq!(Customer::key("C 4/x").0.as_str(), "Customer/C%204%2Fx");
    assert_eq!(db.get(Customer::key("C 4/x")).send().unwrap().name, "Di Slash");
    // Another branch's customer is hidden by rows: 404, as if absent.
    assert_eq!(db.get(Customer::key("C2")).send().unwrap_err().status(), Some(404));
    assert_eq!(db.get(Customer::key("C9")).send().unwrap_err().status(), Some(404));

    // list Customer/{id}/Account
    let p = db.list(Customer::key("C1").accounts()).send().unwrap();
    assert_eq!((p.nodes.len(), p.next.as_deref()), (1, None));
    let a = &p.nodes[0];
    assert_eq!((a.number.as_str(), a.currency.as_str(), a.balance.to_string(), a.status), ("A1", "EUR", "100.00".to_string(), AccountStatus::Open));

    // range Customer/{id}/Account/{n}/Txn by posted limit 100: newest first, equal keys in the
    // order inserted; pages of two.
    let txns = || Customer::key("C1").account("A1").txns();
    let amounts = |p: &Page<Txn>| p.nodes.iter().map(|t| t.amount.to_string()).collect::<Vec<_>>();
    let p1 = db.list(txns()).limit(2).send().unwrap();
    assert_eq!(amounts(&p1), ["-12.00", "-4.50"]);
    assert_eq!((p1.nodes[0].posted.to_string(), p1.nodes[0].seq), (T2.to_string(), 1));
    assert_eq!((p1.nodes[1].posted.to_string(), p1.nodes[1].seq), (T1.to_string(), 1));
    let p2 = db.list(txns()).limit(2).after(Cursor::next(p1.next.as_deref().unwrap())).send().unwrap();
    assert_eq!((amounts(&p2), p2.next), (vec!["-3.00".to_string()], None));
    let all = db.list(txns()).send().unwrap();
    assert_eq!(amounts(&all), ["-12.00", "-4.50", "-3.00"]);
    assert_eq!((all.nodes[1].merchant.text.as_str(), all.nodes[1].note.as_str()), ("M1", "flat white"));
    // The two twins with key (T1, 1) are distinct nodes, each named by its ordinal.
    let (o1, o2) = (all.nodes[1].ordinal.clone().unwrap(), all.nodes[2].ordinal.clone().unwrap());
    assert_ne!(o1, o2);
    // prefix: the first key part.
    let p = db.list(txns()).prefix(T1).send().unwrap();
    assert_eq!(amounts(&p), ["-4.50", "-3.00"]);
    // More than the grant's limit is refused.
    assert_eq!(db.list(txns()).limit(101).send().unwrap_err().status(), Some(403));

    // update Customer/{id}/Account/{n} fields(status): the patch has no other field.
    db.update(Customer::key("C1").account("A1"), AccountPatch::new().set_status(AccountStatus::Closed)).unwrap();
    assert_eq!(db.list(Customer::key("C1").accounts()).send().unwrap().nodes[0].status, AccountStatus::Closed);

    // insert Customer/{id}/Note: an unkeyed twin, at the end, then one before it.
    let w1 = db.insert(Customer::key("C1").notes(), NewNote { text: "called back".into() }).send().unwrap();
    let w1 = w1.path.unwrap();
    let n1 = w1.strip_prefix("Customer/C1/Note/~").expect("a twin's ordinal").to_string();
    let w2 = db.insert(Customer::key("C1").notes(), NewNote { text: "first".into() }).position(Position::Before(n1.clone())).send().unwrap();
    let w2 = w2.path.unwrap();
    let n2 = w2.strip_prefix("Customer/C1/Note/~").unwrap();
    assert!(n2 < n1.as_str(), "before: a smaller ordinal ({n2} < {n1})");
    // Under another branch's customer the parent is not visible.
    assert_eq!(db.insert(Customer::key("C2").notes(), NewNote { text: "x".into() }).send().unwrap_err().status(), Some(404));

    // lookup card_by_pan -> Customer: the record's root as the get grant shows it.
    assert_eq!(db.lookup(Index::card_by_pan("4111111111111111")).send().unwrap().map(|c| c.name), Some("Ada Lovelace".into()));
    assert_eq!(db.lookup(Index::card_by_pan("5500000000000004")).send().unwrap(), None, "another branch's card");
    println!("dsl teller: ok");
}
