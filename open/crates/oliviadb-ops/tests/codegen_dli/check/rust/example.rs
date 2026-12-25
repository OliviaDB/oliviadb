// SPDX-License-Identifier: Apache-2.0
//! The example of docs/dli-codegen.md; tools/codegen_dli_check.sh runs it on an empty store.
// docs:begin
use crate::dli::authdb::{Autdtl, Autsum};
use crate::dli::psb::autupd::Autupd;
use oliviadb::v2::Decimal;
use oliviadb_dli::{Library, Runtime};

pub fn example() -> Result<(), Box<dyn std::error::Error>> {
    let dec = |s: &str| s.parse::<Decimal>();
    let account = Autsum {
        sum_acct_id: 12345678901,
        sum_cust_id: 42,
        sum_status: Autsum::SUM_OPEN.into(),
        sum_flag1: "A1".into(),
        sum_flag2: "B2".into(),
        sum_flag3: "C3".into(),
        sum_limit: dec("5000.00")?,
        sum_count: 1,
        sum_total: 100,
    };
    let detail = Autdtl {
        autkey: vec![0x23, 0x00, 0x1C, 0x12, 0x34, 0x56, 0x78, 0x9C],
        dtl_date: 23001,
        dtl_time: 123456789,
        dtl_kind: "C".into(),
        dtl_amount: dec("19.99")?,
        dtl_card_text: "4111111111111111".into(),
        dtl_card_bin: Some("411111".into()),
        dtl_card_rest: Some("1111111111".into()),
        dtl_merchant: "SHOP".into(),
    };

    let system = Library::load()?.open("store", true)?;
    Autupd::run(&system, Runtime::Ebcdic, |db| {
        // committed when the closure returns Ok
        db.autsum().insert(&account)?;
        db.autdtl().insert(account.sum_acct_id, &detail)
    })?;
    Autupd::run(&system, Runtime::Ebcdic, |db| {
        let Some(mut found) = db.autsum().get(12345678901)? else {
            return Ok(());
        };
        for d in db.autdtl().list(found.sum_acct_id, None)? {
            println!("{} {}", d.dtl_merchant, d.dtl_amount);
        }
        found.sum_count += 1;
        db.autsum().replace(&found)?;
        println!("{} {}", found.sum_count, found.sum_limit);
        Ok(())
    })?;
    Ok(())
}
// docs:end
