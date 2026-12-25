// SPDX-License-Identifier: Apache-2.0
//! CardDemo's authorization database read with the code `oliviadb codegen rust` wrote from its
//! DBDs, PSBs and copybooks. usage: read STORE LIBRARY

#![allow(dead_code)]
mod dli;

use dli::dbpautp0::{Pautdtl1, Pautsum0};
use dli::psb::pautbunl::Pautbunl;
use oliviadb_dli::{Library, Runtime};

fn print(segment: &str, account: i64, fields: &[(&str, String)]) {
    let fields: String = fields.iter().map(|(n, v)| format!("|{n}={v}")).collect();
    println!("{segment}|{account}{fields}");
}

fn summary(r: &Pautsum0) {
    print(
        "PAUTSUM0",
        r.pa_acct_id,
        &[
            ("PA-ACCT-ID", r.pa_acct_id.to_string()),
            ("PA-CUST-ID", r.pa_cust_id.to_string()),
            ("PA-AUTH-STATUS", r.pa_auth_status.to_string()),
            ("PA-ACCOUNT-STATUS(1)", r.pa_account_status1.to_string()),
            ("PA-ACCOUNT-STATUS(2)", r.pa_account_status2.to_string()),
            ("PA-ACCOUNT-STATUS(3)", r.pa_account_status3.to_string()),
            ("PA-ACCOUNT-STATUS(4)", r.pa_account_status4.to_string()),
            ("PA-ACCOUNT-STATUS(5)", r.pa_account_status5.to_string()),
            ("PA-CREDIT-LIMIT", r.pa_credit_limit.to_string()),
            ("PA-CASH-LIMIT", r.pa_cash_limit.to_string()),
            ("PA-CREDIT-BALANCE", r.pa_credit_balance.to_string()),
            ("PA-CASH-BALANCE", r.pa_cash_balance.to_string()),
            ("PA-APPROVED-AUTH-CNT", r.pa_approved_auth_cnt.to_string()),
            ("PA-DECLINED-AUTH-CNT", r.pa_declined_auth_cnt.to_string()),
            ("PA-APPROVED-AUTH-AMT", r.pa_approved_auth_amt.to_string()),
            ("PA-DECLINED-AUTH-AMT", r.pa_declined_auth_amt.to_string()),
        ],
    );
}

fn detail(account: i64, r: &Pautdtl1) {
    print(
        "PAUTDTL1",
        account,
        &[
            ("PAUT9CTS", r.paut9cts.iter().map(|b| format!("{b:02X}")).collect()),
            ("PA-AUTH-DATE-9C", r.pa_auth_date_9c.to_string()),
            ("PA-AUTH-TIME-9C", r.pa_auth_time_9c.to_string()),
            ("PA-AUTH-ORIG-DATE", r.pa_auth_orig_date.to_string()),
            ("PA-AUTH-ORIG-TIME", r.pa_auth_orig_time.to_string()),
            ("PA-CARD-NUM", r.pa_card_num.to_string()),
            ("PA-AUTH-TYPE", r.pa_auth_type.to_string()),
            ("PA-CARD-EXPIRY-DATE", r.pa_card_expiry_date.to_string()),
            ("PA-MESSAGE-TYPE", r.pa_message_type.to_string()),
            ("PA-MESSAGE-SOURCE", r.pa_message_source.to_string()),
            ("PA-AUTH-ID-CODE", r.pa_auth_id_code.to_string()),
            ("PA-AUTH-RESP-CODE", r.pa_auth_resp_code.to_string()),
            ("PA-AUTH-RESP-REASON", r.pa_auth_resp_reason.to_string()),
            ("PA-PROCESSING-CODE", r.pa_processing_code.to_string()),
            ("PA-TRANSACTION-AMT", r.pa_transaction_amt.to_string()),
            ("PA-APPROVED-AMT", r.pa_approved_amt.to_string()),
            ("PA-MERCHANT-CATAGORY-CODE", r.pa_merchant_catagory_code.to_string()),
            ("PA-ACQR-COUNTRY-CODE", r.pa_acqr_country_code.to_string()),
            ("PA-POS-ENTRY-MODE", r.pa_pos_entry_mode.to_string()),
            ("PA-MERCHANT-ID", r.pa_merchant_id.to_string()),
            ("PA-MERCHANT-NAME", r.pa_merchant_name.to_string()),
            ("PA-MERCHANT-CITY", r.pa_merchant_city.to_string()),
            ("PA-MERCHANT-STATE", r.pa_merchant_state.to_string()),
            ("PA-MERCHANT-ZIP", r.pa_merchant_zip.to_string()),
            ("PA-TRANSACTION-ID", r.pa_transaction_id.to_string()),
            ("PA-MATCH-STATUS", r.pa_match_status.to_string()),
            ("PA-AUTH-FRAUD", r.pa_auth_fraud.to_string()),
            ("PA-FRAUD-RPT-DATE", r.pa_fraud_rpt_date.to_string()),
        ],
    );
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let system = Library::load()?.open(&args[1], true)?;
    system.load_library(&args[2])?;
    Pautbunl::run(&system, Runtime::AsciiBigEndian, |db| {
        for account in 1..=22 {
            let Some(s) = db.pautsum0().get(account)? else { continue };
            summary(&s);
            for d in db.pautdtl1().list(account, None)? {
                detail(account, &d);
            }
        }
        if let Err(e) = db.pautsum0().list(None) {
            println!("list: {e}");
        }
        Ok(())
    })?;
    Ok(())
}
