// SPDX-License-Identifier: Apache-2.0
// Must not type-check: the teller profile updates an account's status only (no balance).
import { Customer, Db, Decimal } from "./bank_teller.ts";
export async function f(db: Db): Promise<void> {
  await db.update(Customer.key("C1").account("A1"), { set: { balance: Decimal.parse("1") } });
}
