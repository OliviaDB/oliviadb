// SPDX-License-Identifier: Apache-2.0
// Must not type-check: the teller profile does not delete customers.
import { Customer, Db } from "./bank_teller.ts";
export async function f(db: Db): Promise<void> {
  await db.delete(Customer.key("C1"));
}
