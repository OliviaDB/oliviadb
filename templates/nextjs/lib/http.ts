// SPDX-License-Identifier: Apache-2.0
import { OliviaDbError } from "@olivia-db/client";
import { InsufficientBalance } from "./shop.ts";

/** The body's fields, each a non-empty text; 400 otherwise. */
export async function fields<K extends string>(request: Request, ...names: K[]): Promise<Record<K, string>> {
  const body = (await request.json().catch(() => ({}))) as Record<string, unknown>;
  for (const n of names) {
    if (typeof body[n] !== "string" || !body[n]) throw new RangeError(`${n}: a non-empty text is required`);
  }
  return body as Record<K, string>;
}

export async function handle(status: number, run: () => Promise<unknown>): Promise<Response> {
  try {
    return Response.json((await run()) ?? null, { status });
  } catch (e) {
    if (e instanceof InsufficientBalance) return Response.json({ detail: e.message }, { status: 409 });
    if (e instanceof RangeError) return Response.json({ detail: e.message }, { status: 400 });
    // 404 no such record, 409 it exists already, 422 a value over its limit.
    if (e instanceof OliviaDbError) {
      const s = [404, 409, 422].includes(e.status) ? e.status : 502;
      return Response.json({ detail: e.message }, { status: s });
    }
    throw e;
  }
}
