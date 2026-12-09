// SPDX-License-Identifier: Apache-2.0
// Must not compile: the teller profile updates an account's status only (no balance).
use bank_teller::*;
fn main() {
    let _ = AccountPatch::new().set_balance("1".parse().unwrap());
}
