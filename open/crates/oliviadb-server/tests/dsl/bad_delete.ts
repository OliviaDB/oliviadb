// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
// Must not type-check: the teller profile does not delete customers.
import { Customer, Db } from "./bank_teller.ts";
export async function f(db: Db): Promise<void> {
  await db.delete(Customer.key("C1"));
}
