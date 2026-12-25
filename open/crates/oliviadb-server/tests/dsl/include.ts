// SPDX-License-Identifier: Apache-2.0
// Include of API 2 (spec sdk-dsl 3.7) against a server; the same steps and expectations, worked out by
// hand from the data of dsl_server::start_include, as include.py, include.rs and Include.java.
import assert from "node:assert/strict";
import * as http from "@olivia-db/client";
import { Db2 } from "@olivia-db/client/v2";
import type { Included } from "@olivia-db/client/v2";
import * as lister from "./books_lister_v2.ts";
import * as plain from "./books_plain_v2.ts";

const url = process.env.OLIVIADB_URL!;
const db = new Db2(new http.OliviaDbClient({ baseUrl: url, apiKey: "k-ops" }));
const other = new Db2(new http.OliviaDbClient({ baseUrl: url, apiKey: "k-poster" }));
const rename = async (name: string): Promise<void> => {
  const r = await fetch(`${url}/v1/aggregates/Customer/K1`, {
    method: "PATCH",
    headers: { authorization: "Token k-loader", "content-type": "application/json" },
    body: JSON.stringify({ fields: { name } }),
  });
  assert.equal(r.status, 200);
};
const names = (got: Included<unknown, { name: string }>): Record<string, string> =>
  Object.fromEntries([...got.targets].map(([k, c]) => [k, c.name]));

const a = lister.listAccounts().limit(5);
let page = await db.list(a);
const got = await db.include(page, lister.AccountInclude.owner);
assert.deepEqual(names(got), { K1: "Ann", K2: "Bob" });
assert.ok(got.oneState);
assert.deepEqual([...got.failed.keys()], ["K3"]);
assert.ok(got.failed.get("K3") instanceof http.NotFoundError);
assert.equal(got.get(page.items[0]!.owner)?.name, "Ann");
assert.equal(got.get(page.items[3]!.owner), undefined);
// A target of a child type: the reference names both levels.
const last = await db.include(page, lister.AccountInclude.last);
assert.equal(last.get(page.items[0]!.last)?.note, "first");
assert.deepEqual([...last.targets.keys()], ["A2/1"]);
assert.equal(last.failed.size, 0);

// The targets are read at the page's version, or as they are now when the profile has no as_of.
const old = await other.list(plain.listAccounts().limit(5));
page = await db.list(a);
await rename("Zed");
assert.equal(names(await db.include(page, lister.AccountInclude.owner)).K1, "Ann");
const now = await other.include(old, plain.AccountInclude.owner);
assert.equal(names(now).K1, "Zed");
assert.ok(!now.oneState);
await rename("Ann");

// A page whose items name nothing is one state also without as_of.
const a4 = { id: "A4" };
const empty = await other.list(plain.listAccounts().from(a4).to(a4));
const none = await other.include(empty, plain.AccountInclude.owner);
assert.equal(none.targets.size + none.failed.size, 0);
assert.ok(none.oneState);

// `snapshot` required: no include without as_of.
const strict = await other.list(plain.listAccounts().limit(2).snapshot("required"));
await assert.rejects(other.include(strict, plain.AccountInclude.owner), http.ForbiddenError);

// More targets than one batchGet takes.
const many = await db.include(
  await db.list(lister.listAccounts().from({ id: "B100" }).limit(200)),
  lister.AccountInclude.owner,
);
assert.equal(many.page.items.length, 105);
assert.equal(many.targets.size, 105);
assert.equal(many.targets.get("C204")?.name, "n204");
console.log("typescript include ok");
