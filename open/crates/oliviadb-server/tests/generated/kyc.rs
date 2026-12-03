// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The `kyc_agent` profile of spec/schema/examples/bank.olv through its generated Rust
//! client, after teller.rs ran. Expected values worked out by hand: personal data masked
//! (`pii masked`: "[masked]"; `mask ... token`: "tok:..."), the transaction note taken out,
//! rows (branches B1 and B2), as-of reads, and the changes the data and teller.rs made.

use bank_kyc_agent_client::*;

fn main() {
    let c = Client::connect(&std::env::var("OLIVIADB_URL").unwrap(), &std::env::var("OLIVIADB_KEY").unwrap()).unwrap();
    let before: u64 = std::env::var("OLIVIADB_BEFORE").unwrap().parse().unwrap();

    // get Customer/{id}/** except Customer/Account/Txn.note
    let t = c.get_customer_tree("C2", None).unwrap();
    let f = &t.fields;
    assert_eq!(
        (f.name.as_str(), f.branch.as_str(), f.kind, f.reg_no.as_deref(), f.birth_date.as_deref()),
        ("[masked]", "B2", CustomerKind::Corporate, Some("HRB 1"), None)
    );
    assert!(f.tax_id.starts_with("tok:"), "{}", f.tax_id);
    let acc = &t.children.Account;
    assert_eq!(acc.len(), 1);
    assert_eq!((acc[0].key.number.as_str(), acc[0].fields.currency.as_str(), acc[0].fields.balance.as_str()), ("A9", "USD", "5.50"));
    assert!(acc[0].children.Txn.is_empty());
    assert_eq!((t.children.Card[0].key.pan.as_str(), t.children.Card[0].fields.account.as_str()), ("5500000000000004", "A9"));
    assert!(t.children.Note.is_empty());

    let t = c.get_customer_tree("C1", None).unwrap();
    assert_eq!((t.fields.birth_date.as_deref(), t.fields.reg_no.as_deref()), (Some("[masked]"), None));
    let a1 = &t.children.Account[0];
    assert_eq!(a1.fields.status, AccountStatus::Closed, "teller closed it");
    let txns: Vec<(&str, &str)> = a1.children.Txn.iter().map(|x| (x.fields.amount.as_str(), x.fields.merchant.as_str())).collect();
    assert_eq!(txns, [("-12.00", "M2"), ("-4.50", "M1"), ("-3.00", "M1")]);
    let notes: Vec<&str> = t.children.Note.iter().map(|n| n.fields.text.as_str()).collect();
    assert_eq!(notes, ["first", "called back"], "teller put the second note before the first");
    // as_of allowed: the account before teller's update.
    let old = c.get_customer_tree("C1", Some(Version(before))).unwrap();
    assert_eq!(old.children.Account[0].fields.status, AccountStatus::Open);
    // Branch B3 is outside the agent's rows.
    assert_eq!(c.get_customer_tree("C3", None).unwrap_err().status(), Some(404));

    // search Customer by text budget 4000 tokens
    let s = c.search_customer("HRB", None, None).unwrap();
    assert_eq!(s.results.len(), 1);
    match &s.results[0] {
        SearchCustomerHit::Customer(h) => assert_eq!((h.path.as_str(), h.fields.reg_no.as_deref()), ("Customer/C2", Some("HRB 1"))),
        other => panic!("a customer, not {other:?}"),
    }
    assert!(s.tokens > 0 && s.tokens <= 4000);
    assert!(c.search_customer("Lovelace", None, None).unwrap().results.is_empty(), "a masked name does not rank");
    assert_eq!(c.search_customer("HRB", None, Some(4001)).unwrap_err().status(), Some(403), "over the budget");

    // watch Customer/*/Account: the accounts and their transactions as loaded, then
    // teller's update.
    let ch = c.watch_customer_account("start", Some(100)).unwrap();
    let got: Vec<(Op, &str)> = ch
        .changes
        .iter()
        .map(|r| match r {
            WatchCustomerAccountChange::Account(x) => (x.op, x.path.as_str()),
            WatchCustomerAccountChange::Txn(x) => (x.op, "Txn"),
        })
        .collect();
    assert_eq!(
        got,
        [
            (Op::Insert, "Customer/C1/Account/A1"),
            (Op::Insert, "Customer/C2/Account/A9"),
            (Op::Insert, "Txn"),
            (Op::Insert, "Txn"),
            (Op::Insert, "Txn"),
            (Op::Replace, "Customer/C1/Account/A1")
        ]
    );
    let WatchCustomerAccountChange::Account(last) = &ch.changes[5] else { unreachable!() };
    assert_eq!((last.before.as_ref().unwrap().status, last.after.as_ref().unwrap().status), (AccountStatus::Open, AccountStatus::Closed));
    let WatchCustomerAccountChange::Txn(first) = &ch.changes[2] else { unreachable!() };
    assert_eq!((first.after.as_ref().unwrap().amount.as_str(), first.node_key.seq), ("-4.50", 1));
    // Resumed from the batch's position: nothing new.
    assert!(c.watch_customer_account(&ch.position, None).unwrap().changes.is_empty());
    println!("kyc_agent: ok");
}
