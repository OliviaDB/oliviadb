// SPDX-License-Identifier: Apache-2.0
// Must not type-check: the teller profile reads a customer's own fields, not its tree.
import { Customer, Db } from "./bank_teller.ts";
export async function f(db: Db): Promise<void> {
  await db.get(Customer.key("C1"), { tree: true });
}
