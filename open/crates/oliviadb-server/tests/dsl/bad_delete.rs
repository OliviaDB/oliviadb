// SPDX-License-Identifier: Apache-2.0
// Must not compile: the teller profile grants no delete of an account.
use bank_teller::*;
fn main() {
    let db: Db = unimplemented!();
    let _ = db.delete(Customer::key("C1").account("A1"));
}
