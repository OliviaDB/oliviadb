// SPDX-License-Identifier: Apache-2.0
// Over HTTP against the running app (APP_URL) and its OliviaDB: `docker compose run --rm test`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";

const app = process.env.APP_URL;
if (!app) throw new Error("APP_URL is not set");

const post = (path: string, body: object) =>
  fetch(`${app}${path}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
const get = async (path: string) => (await fetch(`${app}${path}`)).json();

async function customer(balance: string): Promise<string> {
  const id = randomUUID().replaceAll("-", "");
  assert.equal((await post("/api/customers", { id, name: "Ada Lovelace", balance })).status, 201);
  return id;
}

test("an order takes the money and is recorded, or neither", async () => {
  const id = await customer("100.00");
  const order = { number: "o-1", item: "keyboard", total: "30.00" };
  assert.equal((await post(`/api/customers/${id}/orders`, order)).status, 201);
  const tooMuch = { number: "o-2", item: "laptop", total: "70.01" };
  assert.equal((await post(`/api/customers/${id}/orders`, tooMuch)).status, 409);
  // the same order number again: refused, and the money is not taken twice
  assert.equal((await post(`/api/customers/${id}/orders`, order)).status, 409);
  const got = (await get(`/api/customers/${id}`)) as { balance: string; orders: object[] };
  assert.equal(got.balance, "70.00");
  assert.deepEqual(got.orders, [order]);
});

test("notes are searched per customer", async () => {
  const [a, b] = [await customer("0.00"), await customer("0.00")];
  await post(`/api/customers/${a}/notes`, { text: "Prefers delivery on Fridays" });
  await post(`/api/customers/${a}/notes`, { text: "Allergic to latex" });
  const found = (await get(`/api/customers/${a}/notes?q=delivery+day`)) as string[];
  assert.equal(found[0], "Prefers delivery on Fridays");
  assert.deepEqual(await get(`/api/customers/${b}/notes?q=delivery+day`), []);
});

test("unknown customer, and the page", async () => {
  assert.equal((await fetch(`${app}/api/customers/nobody`)).status, 404);
  const page = await fetch(`${app}/`);
  assert.equal(page.status, 200);
  assert.match(await page.text(), /Ada Lovelace/);
});
