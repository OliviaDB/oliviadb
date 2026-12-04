// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The `kyc_agent` profile of spec/schema/examples/bank.olv through its typed Rust code, after
//! teller.rs ran. Expected values worked out by hand: personal data masked (`pii masked`:
//! "[masked]"; `mask ... token`: "tok:..."), the transaction note taken out, rows (branches B1
//! and B2), as-of reads, the search budget, and the change stream with the changes the data
//! and teller.rs made, over HTTP in a batch and over the native protocol as a stream.
use bank_kyc::*;

fn main() {
    let key = std::env::var("OLIVIADB_KEY").unwrap();
    let db = Db::new(oliviadb::Client::builder([std::env::var("OLIVIADB_URL").unwrap().as_str()]).api_key(&key).build().unwrap());
    let before: u64 = std::env::var("OLIVIADB_BEFORE").unwrap().parse().unwrap();

    // get Customer/{id}/** except Customer/Account/Txn.note
    let t = db.get(Customer::key("C2")).tree().send().unwrap();
    assert_eq!((t.name.as_str(), t.branch.as_str()), ("[masked]", "B2"));
    assert_eq!(t.kind, CustomerKind::Corporate { reg_no: Some("HRB 1".into()) });
    assert!(t.tax_id.starts_with("tok:"), "{}", t.tax_id);
    assert_eq!(t.accounts.len(), 1);
    let a9 = &t.accounts[0];
    assert_eq!((a9.number.as_str(), a9.currency.as_str(), a9.balance.to_string()), ("A9", "USD", "5.50".to_string()));
    assert!(a9.txns.is_empty());
    assert_eq!((t.cards[0].pan.as_str(), t.cards[0].account.text.as_str()), ("5500000000000004", "A9"));
    assert!(t.notes.is_empty());

    let t = db.get(Customer::key("C1")).tree().send().unwrap();
    assert_eq!(t.kind, CustomerKind::Retail { birth_date: Some("[masked]".into()) });
    let a1 = &t.accounts[0];
    assert_eq!(a1.status, AccountStatus::Closed, "teller closed it");
    let txns: Vec<(String, &str)> = a1.txns.iter().map(|x| (x.amount.to_string(), x.merchant.text.as_str())).collect();
    assert_eq!(txns, [("-12.00".to_string(), "M2"), ("-4.50".into(), "M1"), ("-3.00".into(), "M1")]);
    let notes: Vec<&str> = t.notes.iter().map(|n| n.text.as_str()).collect();
    assert_eq!(notes, ["first", "called back"], "teller put the second note before the first");
    // as_of allowed: the account before teller's update.
    let old = db.get(Customer::key("C1")).tree().as_of(Version(before)).send().unwrap();
    assert_eq!(old.accounts[0].status, AccountStatus::Open);
    // `get Customer/{id}/**` grants each node of the subtree by its own path, with its subtree.
    let a1 = db.get(Customer::key("C1").account("A1")).tree().send().unwrap();
    assert_eq!((a1.status, a1.txns.len()), (AccountStatus::Closed, 3));
    // Branch B3 is outside the agent's rows.
    assert_eq!(db.get(Customer::key("C3")).tree().send().unwrap_err().status(), Some(404));

    // search Customer by text budget 4000 tokens
    let s = db.search(Customer::SEARCH, "HRB").send().unwrap();
    assert_eq!(s.len(), 1);
    match &s[0].hit {
        CustomerHit::Customer(c) => assert_eq!((s[0].path.as_str(), &c.kind), ("Customer/C2", &CustomerKind::Corporate { reg_no: Some("HRB 1".into()) })),
        other => panic!("a customer, not {other:?}"),
    }
    assert!(db.search(Customer::SEARCH, "Lovelace").send().unwrap().is_empty(), "a masked name does not rank");
    assert_eq!(db.search(Customer::SEARCH, "HRB").budget(4001).send().unwrap_err().status(), Some(403), "over the budget");

    // watch Customer/*/Account: the accounts and their transactions as loaded, then teller's
    // update.
    let seen = |c: &Change<AccountChange>| match (&c.after, &c.before) {
        (Some(AccountChange::Account(_)), _) | (None, Some(AccountChange::Account(_))) => (c.op, c.path.clone()),
        _ => (c.op, "Txn".to_string()),
    };
    let expected = [
        (Op::Insert, "Customer/C1/Account/A1".to_string()),
        (Op::Insert, "Customer/C2/Account/A9".into()),
        (Op::Insert, "Txn".into()),
        (Op::Insert, "Txn".into()),
        (Op::Insert, "Txn".into()),
        (Op::Replace, "Customer/C1/Account/A1".into()),
    ];
    let ch = db.watch(Customer::any().accounts()).from("start").limit(100).send().unwrap();
    assert_eq!(ch.changes.iter().map(seen).collect::<Vec<_>>(), expected);
    let (Some(AccountChange::Account(b)), Some(AccountChange::Account(a))) = (&ch.changes[5].before, &ch.changes[5].after) else { panic!("{:?}", ch.changes[5]) };
    assert_eq!((b.status, a.status), (AccountStatus::Open, AccountStatus::Closed));
    let Some(AccountChange::Txn(first)) = &ch.changes[2].after else { panic!("{:?}", ch.changes[2]) };
    assert_eq!((first.amount.to_string(), first.seq), ("-4.50".to_string(), 1));
    // Resumed from the batch's position: nothing new.
    assert!(db.watch(Customer::any().accounts()).from(&ch.position).send().unwrap().changes.is_empty());
    // The same records over the native protocol's stream, each with the same idempotency key.
    let native = Db::new(oliviadb::native::Native::connect_tcp(&std::env::var("OLIVIADB_NATIVE_ADDR").unwrap(), "token", &key).unwrap());
    let streamed: Vec<Change<AccountChange>> = native.watch(Customer::any().accounts()).from("start").stream().unwrap().take(6).collect::<Result<_>>().unwrap();
    assert_eq!(streamed.iter().map(seen).collect::<Vec<_>>(), expected);
    assert_eq!(streamed.iter().map(|c| &c.key).collect::<Vec<_>>(), ch.changes.iter().map(|c| &c.key).collect::<Vec<_>>());
    // A batch is an HTTP request; the stream needs the native protocol.
    assert!(matches!(native.watch(Customer::any().accounts()).send(), Err(Error::Config(_))));
    println!("dsl kyc: ok");
}
