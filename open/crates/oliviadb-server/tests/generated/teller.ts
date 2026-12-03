// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
// The `teller` profile of spec/schema/examples/bank.olv through its generated TypeScript
// client: the same requests and hand-worked expectations as teller.rs.
import { Client, OliviaDbError, type AccountStatus } from "./teller/client.ts";

declare const process: { env: Record<string, string | undefined>; exitCode?: number };

const T1 = "2026-11-30T08:00:00.000000Z";
const T2 = "2026-12-01T09:30:00.000000Z";

// JSON with object keys sorted: objects compare by content.
function canon(v: unknown): string {
  return JSON.stringify(v, (_k, x: unknown) =>
    x && typeof x === "object" && !Array.isArray(x) ? Object.fromEntries(Object.entries(x).sort(([a], [b]) => (a < b ? -1 : 1))) : x,
  );
}

function eq(a: unknown, b: unknown, what: string): void {
  const x = canon(a);
  const y = canon(b);
  if (x !== y) throw new Error(`${what}: ${x} != ${y}`);
}

async function status(p: Promise<unknown>): Promise<number> {
  try {
    await p;
  } catch (e) {
    if (e instanceof OliviaDbError) return e.status;
    throw e;
  }
  return 200;
}

const c = new Client({ baseUrl: process.env.OLIVIADB_URL!, token: process.env.OLIVIADB_KEY! });

let n = await c.getCustomer("C1");
eq([n.path, n.type, n.key.id, n.fields], ["Customer/C1", "Customer", "C1", { name: "Ada Lovelace", branch: "B1", kind: "retail" }], "get C1");
n = await c.getCustomer("C 4/x");
eq([n.path, n.key.id, n.fields.name], ["Customer/C%204%2Fx", "C 4/x", "Di Slash"], "an encoded key");
eq(await status(c.getCustomer("C2")), 404, "another branch");

let accts = await c.listCustomerAccount("C1");
eq([accts.nodes.length, accts.next], [1, null], "accounts");
eq([accts.nodes[0].key.number, accts.nodes[0].fields], ["A1", { currency: "EUR", balance: "100.00", status: "open" }], "account A1");

const p1 = await c.rangeCustomerAccountTxn("C1", "A1", { limit: 2 });
eq(p1.nodes.map((x) => x.fields.amount), ["-12.00", "-4.50"], "page 1");
eq([p1.nodes[0].key.posted, p1.nodes[0].key.seq, p1.nodes[1].key.posted], [T2, 1, T1], "keys");
const p2 = await c.rangeCustomerAccountTxn("C1", "A1", { limit: 2, after: p1.next! });
eq([p2.nodes.map((x) => x.fields.amount), p2.next], [["-3.00"], null], "page 2");
const all = await c.rangeCustomerAccountTxn("C1", "A1");
eq(all.nodes.map((x) => [x.fields.amount, x.fields.merchant, x.fields.note]), [["-12.00", "M2", "novel"], ["-4.50", "M1", "flat white"], ["-3.00", "M1", "espresso"]], "all");
eq(all.nodes[1].path, `Customer/C1/Account/A1/Txn/${T1},1~${all.nodes[1].key["~"]}`, "a twin's path");
eq((await c.rangeCustomerAccountTxn("C1", "A1", { prefix: [T1] })).nodes.length, 2, "prefix");
eq(await status(c.rangeCustomerAccountTxn("C1", "A1", { limit: 101 })), 403, "over the limit");

const closed: AccountStatus = "closed";
eq((await c.updateCustomerAccount("C1", "A1", { status: closed })).path, "Customer/C1/Account/A1", "update");
accts = await c.listCustomerAccount("C1");
eq(accts.nodes[0].fields.status, "closed", "closed");

const w1 = await c.insertCustomerNote("C1", { text: "called back" });
const o1 = w1.path.replace("Customer/C1/Note/~", "");
const w2 = await c.insertCustomerNote("C1", { text: "first" }, { before: o1 });
const o2 = w2.path.replace("Customer/C1/Note/~", "");
eq(o2 < o1, true, "before: a smaller ordinal");
eq(await status(c.insertCustomerNote("C2", { text: "x" })), 404, "another branch's customer");

const l = await c.lookupCardByPan("4111111111111111");
eq([l.results.length, l.results[0].path, l.results[0].record, l.results[0].root?.fields.name], [1, "Customer/C1/Card/4111111111111111", "Customer/C1", "Ada Lovelace"], "lookup");
eq((await c.lookupCardByPan("5500000000000004")).results, [], "another branch's card");
console.log("teller: ok");
