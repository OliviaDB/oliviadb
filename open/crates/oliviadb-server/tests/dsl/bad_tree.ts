// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
// Must not type-check: the teller profile reads a customer's own fields, not its tree.
import { Customer, Db } from "./bank_teller.ts";
export async function f(db: Db): Promise<void> {
  await db.get(Customer.key("C1"), { tree: true });
}
