// SPDX-License-Identifier: Apache-2.0
// Must not type-check: `sum` takes an integer or decimal field, and `note` is a string (spec sdk-dsl 3.5).
import type { Db2 } from "@olivia-db/client/v2";
import * as lister from "./shop_lister_v2.ts";

export function f(db: Db2): unknown {
  return db.sum(lister.listCustomerOrders({ id: "C1" }), lister.OrderFields.note);
}
