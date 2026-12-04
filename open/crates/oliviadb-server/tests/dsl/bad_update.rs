// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
// Must not compile: the teller profile updates an account's status only (no balance).
use bank_teller::*;
fn main() {
    let _ = AccountPatch::new().set_balance("1".parse().unwrap());
}
