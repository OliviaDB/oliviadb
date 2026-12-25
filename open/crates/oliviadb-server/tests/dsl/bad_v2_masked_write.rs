// SPDX-License-Identifier: Apache-2.0
// Must not compile (OliviaDB/oliviadb#357): a masked value goes into neither a draft nor a patch.
#![allow(unused)]

fn draft(mut d: bank_admin::CustomerDraft, c: bank_kyc::Customer) {
    d.tax_id = c.tax_id;
}

fn patch(mut p: bank_admin::CustomerPatch, c: bank_kyc::Customer) {
    p.tax_id = bank_admin::Change::Set(c.tax_id);
}

fn main() {}
