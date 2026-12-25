// SPDX-License-Identifier: Apache-2.0
import { fields, handle } from "../../../lib/http.ts";
import { createCustomer } from "../../../lib/shop.ts";

export function POST(request: Request) {
  return handle(201, async () => {
    const c = await fields(request, "id", "name", "balance");
    await createCustomer(c.id, c.name, c.balance);
  });
}
