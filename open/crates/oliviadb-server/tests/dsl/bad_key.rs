// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
// Must not compile: a Txn's key is a timestamp and an int32 (and a twin), not a string.
use bank::*;
fn main() {
    let _ = Customer::key("C1").account("A1").txn("2026-12-01", 1, &Twin::At(0));
}
