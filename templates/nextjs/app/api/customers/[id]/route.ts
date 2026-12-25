// SPDX-License-Identifier: Apache-2.0
import { handle } from "../../../../lib/http.ts";
import { readCustomer } from "../../../../lib/shop.ts";

export function GET(_: Request, { params }: { params: Promise<{ id: string }> }) {
  return handle(200, async () => readCustomer((await params).id));
}
