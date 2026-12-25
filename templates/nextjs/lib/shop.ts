// SPDX-License-Identifier: Apache-2.0
// Server only: the API key must never reach the browser. A small shop on OliviaDB: typed
// records, one transaction, and notes an agent can search.
import { randomUUID } from "node:crypto";
import { OliviaDbClient, OliviaDbError } from "@olivia-db/client";
import { Customer, Db, Decimal } from "./shop_app.ts";

let connection: { client: OliviaDbClient; db: Db } | undefined;

// Made at the first request, not at import: `next build` runs without the server's settings.
function oliviadb() {
  if (!connection) {
    const baseUrl = process.env.OLIVIADB_URL;
    const apiKey = process.env.OLIVIADB_API_KEY;
    if (!baseUrl || !apiKey) throw new Error("set OLIVIADB_URL and OLIVIADB_API_KEY");
    // A private certificate: NODE_EXTRA_CA_CERTS (compose.yaml).
    const client = new OliviaDbClient({ baseUrl, apiKey });
    connection = { client, db: new Db(client) };
  }
  return connection;
}

export async function createCustomer(id: string, name: string, balance: string): Promise<void> {
  await oliviadb().db.insert(Customer.all(), { id, name, balance: Decimal.parse(balance) });
}

/** The customer and its orders, one read. */
export async function readCustomer(id: string) {
  const c = await oliviadb().db.get(Customer.key(id), { tree: true });
  const orders = (c.orders ?? []).map((o) => ({ number: o.number, item: o.item, total: o.total.toString() }));
  return { id: c.id, name: c.name, balance: c.balance.toString(), orders };
}

export async function listCustomers() {
  const page = await oliviadb().db.list(Customer.all(), { limit: 100 });
  return page.nodes.map((c) => ({ id: c.id, name: c.name, balance: c.balance.toString() }));
}

export class InsufficientBalance extends Error {}

/** Take the money and record the order: both or neither. */
export async function placeOrder(id: string, number: string, item: string, total: string): Promise<void> {
  const amount = Decimal.parse(total);
  if (total.trim().startsWith("-")) throw new RangeError("total must not be negative");
  const customer = Customer.key(id);
  try {
    await oliviadb().db.txn((t) => {
      t.check(customer, { balance: { ge: amount } });
      t.update(customer, { add: { balance: Decimal.parse(`-${total}`) } });
      t.insert(customer.orders(), { number, item, total: amount });
    });
  } catch (e) {
    // 412: the check failed, nothing was written.
    if (e instanceof OliviaDbError && e.status === 412) throw new InsufficientBalance("insufficient balance");
    throw e;
  }
}

/** Agent memory: a note about the customer, indexed for search. */
export async function addNote(id: string, text: string): Promise<void> {
  const { client, db } = oliviadb();
  await db.get(Customer.key(id));
  await client.statePut({ namespace: ["notes", id], key: randomUUID(), value: { text }, index: ["text"] });
}

export async function searchNotes(id: string, query: string): Promise<string[]> {
  const items = await oliviadb().client.stateSearch(["notes", id], { query, limit: 5 });
  return items.map((i) => (i.value as { text: string }).text);
}
