// SPDX-License-Identifier: Apache-2.0
// As typed.py, with @olivia-db/client and the generated TypeScript (compat.ts beside this file).
import assert from "node:assert/strict";
import { OliviaDbClient, NotFoundError } from "@olivia-db/client";
import { NativeClient } from "@olivia-db/client/native";
import { Db, Shelf } from "./compat.js";

const { MODE, URL: url, NATIVE, CA, KEY, P } = process.env;

let client;
if (MODE === "typed-http") client = new OliviaDbClient({ baseUrl: url, apiKey: KEY });
else {
  const [host, port] = NATIVE.split(":");
  client = CA
    ? await NativeClient.connectTls(host, Number(port), "token", KEY, { caFile: CA })
    : await NativeClient.connectTcp(host, Number(port), "token", KEY);
}
const db = new Db(client);
const [a, b] = [P + "1", P + "2"];
await db.insert(Shelf.all(), { id: a, label: "a", count: 1 });
await db.insert(Shelf.all(), { id: b, label: "b", count: 2 });
assert.equal((await db.get(Shelf.key(a))).count, 1);
await db.update(Shelf.key(a), { set: { count: 5 } });
assert.equal((await db.get(Shelf.key(a))).count, 5);
await db.txn((t) => t.updateChecked(Shelf.key(a), (m) => void (m.count += 1)));
assert.equal((await db.get(Shelf.key(a))).count, 6);
const ids = new Set((await db.list(Shelf.all())).nodes.map((n) => n.id));
assert.ok(ids.has(a) && ids.has(b));
await db.delete(Shelf.key(b));
await assert.rejects(db.get(Shelf.key(b)), NotFoundError);
const seen = [];
const last = (c) => c.path === `Shelf/${b}` && c.op === "delete";
if (MODE === "typed-http") {
  let from = "start";
  while (!seen.some(last)) {
    const batch = await db.watch(Shelf.any(), { from, limit: 1000 });
    assert.ok(batch.changes.length > 0, "the batches end before the delete");
    seen.push(...batch.changes);
    from = batch.position;
  }
} else {
  for await (const c of db.watchStream(Shelf.any(), { from: "start" })) {
    seen.push(c);
    if (last(c)) break;
  }
}
const ops = (id) => seen.filter((c) => c.path === `Shelf/${id}`).map((c) => c.op);
assert.deepEqual(ops(a), ["insert", "replace", "replace"]);
assert.deepEqual(ops(b), ["insert", "delete"]);
console.log("ok");
process.exit(0);
