// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
// The `kyc_agent` profile of spec/schema/examples/bank.olv through its typed TypeScript code,
// after teller.ts ran: the same requests and hand-worked expectations as kyc.rs.
import { Customer, Db, type AccountChange, type Change } from "./bank_kyc_agent.ts";
import { OliviaDbClient, OliviaDbError } from "@olivia-db/client";
import { NativeClient } from "@olivia-db/client/native";

declare const process: { env: Record<string, string | undefined> };

function eq(a: unknown, b: unknown, what: string): void {
  const s = (x: unknown) => JSON.stringify(x, (_k, v: unknown) => (typeof v === "bigint" ? `${v}n` : v));
  if (s(a) !== s(b)) throw new Error(`${what}: ${s(a)} != ${s(b)}`);
}

async function status(p: Promise<unknown>): Promise<number> {
  try {
    await p;
  } catch (e) {
    if (e instanceof OliviaDbError) return e.status;
    throw e;
  }
  throw new Error("expected a refusal");
}

const key = process.env.OLIVIADB_KEY!;
const db = new Db(new OliviaDbClient({ baseUrl: process.env.OLIVIADB_URL!, apiKey: key }));

// get Customer/{id}/** except Customer/Account/Txn.note
const t = await db.get(Customer.key("C2"), { tree: true });
eq([t.name, t.branch, t.kind], ["[masked]", "B2", { kind: "corporate", regNo: "HRB 1" }], "C2");
if (!t.taxId.startsWith("tok:")) throw new Error(t.taxId);
const a9 = t.accounts![0];
eq([t.accounts!.length, a9.number, a9.currency, a9.balance.toString(), a9.txns], [1, "A9", "USD", "5.50", []], "A9");
eq([t.cards![0].pan, t.cards![0].account.text, t.notes], ["5500000000000004", "A9", []], "card");

const c1 = await db.get(Customer.key("C1"), { tree: true });
eq(c1.kind, { kind: "retail", birthDate: "[masked]" }, "masked birth date");
const a1 = c1.accounts![0];
eq(a1.status, "closed", "teller closed it");
eq(a1.txns!.map((x) => [x.amount.toString(), x.merchant.text]), [["-12.00", "M2"], ["-4.50", "M1"], ["-3.00", "M1"]], "txns");
eq(c1.notes!.map((x) => x.text), ["first", "called back"], "teller put the second note before the first");
// as_of allowed: the account before teller's update.
const old = await db.get(Customer.key("C1"), { tree: true, asOf: process.env.OLIVIADB_BEFORE! });
eq(old.accounts![0].status, "open", "as of");
// `get Customer/{id}/**` grants each node of the subtree by its own path, with its subtree.
const own = await db.get(Customer.key("C1").account("A1"), { tree: true });
eq([own.status, (own.txns ?? []).length], ["closed", 3], "A1 by its own path");
// Branch B3 is outside the agent's rows.
eq(await status(db.get(Customer.key("C3"), { tree: true })), 404, "C3");

// search Customer by text budget 4000 tokens
const s = await db.search(Customer.search, "HRB");
eq(s.length, 1, "hits");
const h = s[0].hit;
if (h.type !== "Customer") throw new Error(`a customer, not ${h.type}`);
eq([s[0].path, h.node.kind], ["Customer/C2", { kind: "corporate", regNo: "HRB 1" }], "hit");
eq((await db.search(Customer.search, "Lovelace")).length, 0, "a masked name does not rank");
eq(await status(db.search(Customer.search, "HRB", { budget: 4001 })), 403, "over the budget");

// watch Customer/*/Account: the accounts and their transactions as loaded, then teller's update.
const seen = (c: Change<AccountChange>) => [c.op, (c.after ?? c.before)?.type === "Account" ? c.path : "Txn"];
const expected = [
  ["insert", "Customer/C1/Account/A1"],
  ["insert", "Customer/C2/Account/A9"],
  ["insert", "Txn"],
  ["insert", "Txn"],
  ["insert", "Txn"],
  ["replace", "Customer/C1/Account/A1"],
];
const ch = await db.watch(Customer.any().accounts(), { from: "start", limit: 100 });
eq(ch.changes.map(seen), expected, "changes");
const last = ch.changes[5];
if (last.before?.type !== "Account" || last.after?.type !== "Account") throw new Error("an account's change");
eq([last.before.node.status, last.after.node.status], ["open", "closed"], "the update");
const first = ch.changes[2].after;
if (first?.type !== "Txn") throw new Error("a transaction");
eq([first.node.amount.toString(), first.node.seq], ["-4.50", 1], "first txn");
// Resumed from the batch's position: nothing new.
eq((await db.watch(Customer.any().accounts(), { from: ch.position })).changes.length, 0, "resumed");
// The same records over the native protocol's stream, each with the same idempotency key.
const [host, port] = process.env.OLIVIADB_NATIVE_ADDR!.split(":");
const nat = await NativeClient.connectTcp(host, Number(port), "token", key);
try {
  const rows = new Db(nat);
  const got: Change<AccountChange>[] = [];
  for await (const c of rows.watchStream(Customer.any().accounts(), { from: "start" })) {
    got.push(c);
    if (got.length === 6) break;
  }
  eq(got.map(seen), expected, "streamed");
  eq(got.map((c) => c.key), ch.changes.map((c) => c.key), "keys");
  // A batch is an HTTP request; the stream needs the native protocol.
  let refused = false;
  await rows.watch(Customer.any().accounts()).catch(() => (refused = true));
  eq(refused, true, "batch over native");
} finally {
  nat.close();
}
console.log("dsl kyc.ts: ok");
