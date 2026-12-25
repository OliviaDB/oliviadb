// SPDX-License-Identifier: Apache-2.0
//! Declared conditions, index names, a field of another node and the conflicts of a 409 in the
//! generated Rust (spec/sdk-dsl.md 3.1). Expected outcomes are worked out from spec/schema.md 4.21
//! and spec/native-protocol.md 4.11 and the data written here.
use cond_app::*;
use oliviadb::dsl::{Cmp, DeclaredCondition, Guards, Operand, Where};
use oliviadb::Error;

fn dec(s: &str) -> Decimal {
    s.parse().unwrap()
}

fn why<T: std::fmt::Debug>(r: oliviadb::Result<T>) -> (&'static str, Error) {
    let e = r.expect_err("not refused");
    let w = match AccountCondition::of(&e) {
        Some(AccountCondition::Open) => "closed",
        Some(AccountCondition::Funds) => "no funds",
        None => "other",
    };
    (w, e)
}

fn both() -> Guards {
    Guards::new().require(AccountCondition::Open).require(AccountCondition::Funds)
}

fn new_account(cid: &str, no: &str, currency: &str, status: AccountStatus) -> NewAccount {
    NewAccount { no: no.into(), balance: dec("10"), status, currency: currency.into(), iban: format!("{cid}{no}"), secret: 1 }
}

fn run(db: &Db, cid: &str) {
    db.insert(Customer::all(), NewCustomer { id: cid.into(), name: "n".into() }).send().unwrap();
    let mine = Customer::key(cid);
    let (eur, usd) = (mine.account("eur"), mine.account("usd"));
    for (no, cur, status) in [("eur", "EUR", AccountStatus::Open), ("usd", "USD", AccountStatus::Closed)] {
        db.insert(mine.accounts(), new_account(cid, no, cur, status)).send().unwrap();
    }
    db.update(mine.account("eur"), AccountPatch::new().add_balance(dec("-4"))).guards(both()).send().unwrap();
    assert_eq!(db.get(mine.account("eur")).send().unwrap().balance, dec("6"));
    let (w, e) = why(db.update(mine.account("eur"), AccountPatch::new().add_balance(dec("-100"))).guards(both()).send());
    assert_eq!((w, e.problem().unwrap().condition_index()), ("no funds", Some(1)), "{e}");
    let (w, e) = why(db.update(mine.account("usd"), AccountPatch::new().add_balance(dec("1"))).guards(both()).send());
    assert_eq!(w, "closed", "{e}");
    let (w, e) = why(db.delete(mine.account("usd")).guards(Guards::new().require(AccountCondition::Open)).send());
    assert_eq!(w, "closed", "{e}");
    // An ad-hoc condition is no declared one.
    let rich = Guards::new().where_(Where::default().with("balance", Cmp::Gt, &dec("100")));
    let (w, e) = why(db.update(mine.account("eur"), AccountPatch::new().add_balance(dec("1"))).guards(rich).send());
    assert_eq!(w, "other", "{e}");
    // A field of another node: the currencies differ.
    let same = |other: &AccountPath| Guards::new().where_(Where::default().with("currency", Cmp::Eq, &Operand::field_of(other, "currency")));
    let (_, e) = why(db.update(mine.account("eur"), AccountPatch::new().add_balance(dec("1"))).guards(same(&usd)).send());
    assert!(e.to_string().contains("condition-failed"), "{e}");
    db.update(mine.account("eur"), AccountPatch::new().add_balance(dec("1"))).guards(same(&eur)).send().unwrap();
    // A condition of another node type is refused before anything is sent.
    let e = db.update(mine.clone(), CustomerPatch::new().set_name("x".to_string())).guards(Guards::new().require(AccountCondition::Open)).send().unwrap_err();
    assert!(matches!(&e, Error::Config(m) if m.contains("require")), "{e}");
    // Index names and every conflict of a transaction.
    let e = db
        .txn(|t| {
            for no in ["eur", "usd"] {
                let mut a = new_account(cid, no, "X", AccountStatus::Open);
                a.no = format!("{no}2");
                t.insert(mine.accounts(), a)?;
            }
            Ok(())
        })
        .unwrap_err();
    assert_eq!(e.index(), Some(IndexName::ACCOUNT_IBAN), "{e}");
    let conflicts: Vec<_> = e.problem().unwrap().conflicts().into_iter().map(|c| (c.op_index, c.index)).collect();
    let iban = Some(IndexName::ACCOUNT_IBAN.to_string());
    assert_eq!(conflicts, [(Some(0), iban.clone()), (Some(1), iban)], "{e}");
}

fn main() {
    let url = std::env::var("OLIVIADB_URL").unwrap();
    let key = std::env::var("OLIVIADB_KEY").unwrap();
    run(&Db::new(oliviadb::Client::builder([url]).api_key(&key).build().unwrap()), "c1");
    let native = oliviadb::native::Native::connect_tcp(&std::env::var("OLIVIADB_NATIVE_ADDR").unwrap(), "token", &key).unwrap();
    run(&Db::new(native), "c2");
    println!("cond ok");
}
