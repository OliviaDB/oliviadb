// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
// Must not compile: the teller profile grants no delete of an account.
use bank_teller::*;
fn main() {
    let db: Db = unimplemented!();
    let _ = db.delete(Customer::key("C1").account("A1"));
}
