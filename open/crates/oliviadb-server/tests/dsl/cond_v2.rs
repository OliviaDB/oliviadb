// SPDX-License-Identifier: Apache-2.0
// Declared conditions through the API 2 types (spec/sdk-dsl.md 3.1), as cond_v2.py.
use cond_v2_app::{AccountCondition, AccountDraft, AccountKey, AccountPatch, AccountStatus, Change, CustomerDraft, CustomerKey, Decimal, IndexName};
use oliviadb::dsl::DeclaredCondition;
use oliviadb::v2::db::{Db, Guards};

fn main() {
    let key = std::env::var("OLIVIADB_KEY").unwrap();
    let client = oliviadb::Client::builder([std::env::var("OLIVIADB_URL").unwrap()]).api_key(&key).build().unwrap();
    let db = Db::new(client);
    let customer = CustomerKey { id: "v2r".into() };
    let account = AccountKey { no: "a".into() };
    db.insert(&CustomerDraft { name: "n".into() }, (&customer,)).unwrap();
    db.insert(
        &AccountDraft { balance: Decimal::parse("1.00").unwrap(), status: AccountStatus::Closed, currency: "EUR".into(), iban: "v2ra".into(), secret: 1 },
        (&customer, &account),
    )
    .unwrap();
    let patch = AccountPatch { currency: Change::Set("USD".into()), ..Default::default() };
    let open = Guards::default().require(AccountCondition::Open);
    let e = db.update(&patch, (&customer, &account), &open).unwrap_err();
    assert_eq!(AccountCondition::of(&e), Some(AccountCondition::Open), "{e}");
    db.update(&patch, (&customer, &account), &Guards::default().require(AccountCondition::Funds)).unwrap();
    assert_eq!(IndexName::ACCOUNT_IBAN, "account_iban");
    println!("cond v2 ok");
}
