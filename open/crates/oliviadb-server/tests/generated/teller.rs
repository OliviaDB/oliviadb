// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The `teller` profile of spec/schema/examples/bank.olv through its generated Rust client,
//! against the data generated_clients.rs loads. Expected values worked out by hand: the
//! profile's field grants, the order of keys (`posted desc`, twins in insertion order),
//! its rows (branch B1) and its limits.

use bank_teller_client::*;

const T1: &str = "2026-11-30T08:00:00.000000Z";
const T2: &str = "2026-12-01T09:30:00.000000Z";

fn main() {
    let c = Client::connect(&std::env::var("OLIVIADB_URL").unwrap(), &std::env::var("OLIVIADB_KEY").unwrap()).unwrap();

    // get Customer/{id} fields(name, branch, kind)
    let n = c.get_customer("C1").unwrap();
    assert_eq!((n.path.as_str(), n.key.id.as_str()), ("Customer/C1", "C1"));
    assert_eq!((n.fields.name.as_str(), n.fields.branch.as_str(), n.fields.kind), ("Ada Lovelace", "B1", CustomerKind::Retail));
    // A key that needs percent-encoding ("C 4/x" is Customer/C%204%2Fx).
    let n = c.get_customer("C 4/x").unwrap();
    assert_eq!((n.path.as_str(), n.key.id.as_str(), n.fields.name.as_str()), ("Customer/C%204%2Fx", "C 4/x", "Di Slash"));
    // Another branch's customer is hidden by rows: 404, as if absent.
    assert_eq!(c.get_customer("C2").unwrap_err().status(), Some(404));
    assert_eq!(c.get_customer("C9").unwrap_err().status(), Some(404));

    // list Customer/{id}/Account
    let p = c.list_customer_account("C1", &PageOpts::default()).unwrap();
    assert_eq!((p.nodes.len(), p.next.as_deref()), (1, None));
    let a = &p.nodes[0];
    assert_eq!((a.key.number.as_str(), a.fields.currency.as_str(), a.fields.balance.as_str(), a.fields.status), ("A1", "EUR", "100.00", AccountStatus::Open));

    // range Customer/{id}/Account/{n}/Txn by posted limit 100: newest first, equal keys
    // in the order inserted; pages of two.
    let p1 = c.range_customer_account_txn("C1", "A1", &PageOpts { limit: Some(2), ..Default::default() }).unwrap();
    let amounts = |p: &Page<Node<TxnFields, TxnKey>>| p.nodes.iter().map(|n| n.fields.amount.clone()).collect::<Vec<_>>();
    assert_eq!(amounts(&p1), ["-12.00", "-4.50"]);
    assert_eq!((p1.nodes[0].key.posted.as_str(), p1.nodes[0].key.seq), (T2, 1));
    assert_eq!((p1.nodes[1].key.posted.as_str(), p1.nodes[1].key.seq), (T1, 1));
    assert!(!p1.nodes[1].key.ord.is_empty());
    let p2 = c.range_customer_account_txn("C1", "A1", &PageOpts { limit: Some(2), after: p1.next.clone(), ..Default::default() }).unwrap();
    assert_eq!((amounts(&p2), p2.next), (vec!["-3.00".to_string()], None));
    let all = c.range_customer_account_txn("C1", "A1", &PageOpts::default()).unwrap();
    assert_eq!(amounts(&all), ["-12.00", "-4.50", "-3.00"]);
    let t = &all.nodes[1].fields;
    assert_eq!((t.merchant.as_str(), t.note.as_str()), ("M1", "flat white"));
    // The two twins with key (T1, 1) are distinct nodes; the path names one by ordinal.
    assert_ne!(all.nodes[1].key.ord, all.nodes[2].key.ord);
    assert!(all.nodes[1].path.ends_with(&format!("/Txn/{T1},1~{}", all.nodes[1].key.ord)), "{}", all.nodes[1].path);
    // prefix: the first key part.
    let p = c.range_customer_account_txn("C1", "A1", &PageOpts { prefix: vec![T1.into()], ..Default::default() }).unwrap();
    assert_eq!(amounts(&p), ["-4.50", "-3.00"]);
    // More than the grant's limit is refused.
    let e = c.range_customer_account_txn("C1", "A1", &PageOpts { limit: Some(101), ..Default::default() }).unwrap_err();
    assert_eq!(e.status(), Some(403), "{e}");

    // update Customer/{id}/Account/{n} fields(status): the patch has no other field.
    let w = c.update_customer_account("C1", "A1", &AccountPatch { status: Some(AccountStatus::Closed) }).unwrap();
    assert_eq!(w.path, "Customer/C1/Account/A1");
    let p = c.list_customer_account("C1", &PageOpts::default()).unwrap();
    assert_eq!(p.nodes[0].fields.status, AccountStatus::Closed);

    // insert Customer/{id}/Note: an unkeyed twin, at the end, then one before it.
    let w1 = c.insert_customer_note("C1", &NoteNew { text: "called back".into() }, &Position::Last).unwrap();
    let o1 = w1.path.strip_prefix("Customer/C1/Note/~").expect("a twin's ordinal").to_string();
    let w2 = c.insert_customer_note("C1", &NoteNew { text: "first".into() }, &Position::Before(o1.clone())).unwrap();
    let o2 = w2.path.strip_prefix("Customer/C1/Note/~").unwrap();
    assert!(o2 < o1.as_str(), "before: a smaller ordinal ({o2} < {o1})");
    // Under another branch's customer the parent is not visible.
    assert_eq!(c.insert_customer_note("C2", &NoteNew { text: "x".into() }, &Position::Last).unwrap_err().status(), Some(404));

    // lookup card_by_pan -> Customer: the record's root as the get grant shows it.
    let l = c.lookup_card_by_pan("4111111111111111", None).unwrap();
    assert_eq!(l.results.len(), 1);
    let h = &l.results[0];
    assert_eq!((h.path.as_str(), h.record.as_str(), l.asynchronous), ("Customer/C1/Card/4111111111111111", "Customer/C1", false));
    assert_eq!(h.root.as_ref().unwrap().fields.name, "Ada Lovelace");
    assert!(c.lookup_card_by_pan("5500000000000004", None).unwrap().results.is_empty(), "another branch's card");
    println!("teller: ok");
}
