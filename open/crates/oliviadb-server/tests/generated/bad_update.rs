// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Must not compile: `update Customer/{id}/Account/{n} fields(status)` grants no balance.
fn main() {
    let _ = bank_teller_client::AccountPatch { balance: Some("0".into()), ..Default::default() };
}
