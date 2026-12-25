// SPDX-License-Identifier: Apache-2.0
// Watching in API 2 (spec sdk-dsl 3.8) against a server; the same writes and expected changes, worked out
// by hand, as watch.py, watch.rs and Watch.java.
import assert from "node:assert/strict";
import * as http from "@olivia-db/client";
import { Db2 } from "@olivia-db/client/v2";
import * as lister from "./books_lister_v2.ts";

const url = process.env.OLIVIADB_URL!;
const db = new Db2(new http.OliviaDbClient({ baseUrl: url, apiKey: "k-ops" }));
const write = async (method: string, path: string, body?: unknown): Promise<void> => {
  const r = await fetch(`${url}/v1/aggregates/${path}`, {
    method,
    headers: { authorization: "Token k-loader", "content-type": "application/json" },
    ...(body === undefined ? {} : { body: JSON.stringify(body) }),
  });
  assert.ok(r.ok, `${method} ${path}: ${r.status}`);
};
const brief = (c: lister.AccountChange | undefined): string | undefined => {
  if (c === undefined) return undefined;
  return c.type === "Account" ? `Account ${c.node.key.id} ${c.node.owner?.text() ?? "-"}` : `Txn ${c.node.key.seq} ${c.node.note}`;
};

const every = await db.changes(lister.watchAccounts());
const one = await db.changes(lister.watchAccounts({ id: "A7" }));
await write("POST", "Account/A6", { fields: { owner: "K1" } });
await write("POST", "Account/A7", { fields: { owner: "K2" } });
await write("POST", "Account/A6/Txn/1", { fields: { note: "t" } });
await write("PATCH", "Account/A6", { fields: { owner: "K2" } });
await write("DELETE", "Account/A6/Txn/1");
const expected = [
  ["insert", "Account", undefined, "Account A6 K1"],
  ["insert", "Account", undefined, "Account A7 K2"],
  ["insert", "Txn", undefined, "Txn 1 t"],
  ["replace", "Account", "Account A6 K1", "Account A6 K2"],
  ["delete", "Txn", "Txn 1 t", undefined],
];
const got: unknown[] = [];
for (let i = 0; i < expected.length; i++) {
  const { value: c } = await every.next();
  assert.ok(c);
  got.push([c.op, c.type, brief(c.before), brief(c.after)]);
}
assert.deepEqual(got, expected);
const { value: seen } = await one.next();
assert.equal(seen?.op, "insert");
assert.equal(seen?.path, "Account/A7");
assert.equal(brief(seen?.after), "Account A7 K2");
// A stream goes on from its position: nothing is left of the writes above.
const position = every.position;
assert.ok(position);
await write("PATCH", "Account/A7", { fields: { owner: "K1" } });
const again = await db.changes(lister.watchAccounts(), { from: position });
const { value: next } = await again.next();
assert.equal(next?.op, "replace");
assert.equal(next?.path, "Account/A7");
await every.return();
await one.return();
await again.return();
console.log("typescript watch ok");
