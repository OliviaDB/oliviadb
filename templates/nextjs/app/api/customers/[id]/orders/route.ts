// SPDX-License-Identifier: Apache-2.0
import { fields, handle } from "../../../../../lib/http.ts";
import { placeOrder } from "../../../../../lib/shop.ts";

export function POST(request: Request, { params }: { params: Promise<{ id: string }> }) {
  return handle(201, async () => {
    const o = await fields(request, "number", "item", "total");
    await placeOrder((await params).id, o.number, o.item, o.total);
  });
}
