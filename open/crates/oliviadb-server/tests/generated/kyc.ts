// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
// The `kyc_agent` profile of spec/schema/examples/bank.olv through its generated
// TypeScript client, after teller.ts ran: the same expectations as kyc.rs.
import { Client, OliviaDbError } from "./kyc_agent/client.ts";

declare const process: { env: Record<string, string | undefined> };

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

let t = await c.getCustomerTree("C2");
const f = t.fields;
eq([f.name, f.branch, f.kind, f.reg_no, f.birth_date], ["[masked]", "B2", "corporate", "HRB 1", undefined], "C2");
eq(f.tax_id.startsWith("tok:"), true, "tax_id token");
const acc = t.children?.Account ?? [];
eq([acc.length, acc[0].key.number, acc[0].fields.balance, acc[0].children?.Txn], [1, "A9", "5.50", []], "A9");
eq([t.children?.Card?.[0].key.pan, t.children?.Card?.[0].fields.account], ["5500000000000004", "A9"], "card");

t = await c.getCustomerTree("C1");
eq([t.fields.birth_date, t.fields.reg_no], ["[masked]", undefined], "C1 variant");
const a1 = t.children!.Account![0];
eq(a1.fields.status, "closed", "teller closed it");
eq(a1.children!.Txn!.map((x) => [x.fields.amount, x.fields.merchant, "note" in x.fields]), [["-12.00", "M2", false], ["-4.50", "M1", false], ["-3.00", "M1", false]], "txns without note");
eq(t.children!.Note!.map((x) => x.fields.text), ["first", "called back"], "notes in order");
const old = await c.getCustomerTree("C1", BigInt(process.env.OLIVIADB_BEFORE!));
eq(old.children!.Account![0].fields.status, "open", "as of before the update");
eq(await status(c.getCustomerTree("C3")), 404, "branch B3");

const s = await c.searchCustomer("HRB");
eq(s.results.length, 1, "one hit");
const h = s.results[0];
if (h.type !== "Customer") throw new Error(`a customer, not ${h.type}`);
eq([h.path, h.fields.reg_no], ["Customer/C2", "HRB 1"], "hit");
eq((await c.searchCustomer("Lovelace")).results, [], "masked name");
eq(await status(c.searchCustomer("HRB", { budget: 4001 })), 403, "over the budget");

const ch = await c.watchCustomerAccount("start", 100);
eq(ch.changes.map((r) => [r.op, r.type === "Account" ? r.path : r.type]), [
  ["insert", "Customer/C1/Account/A1"],
  ["insert", "Customer/C2/Account/A9"],
  ["insert", "Txn"],
  ["insert", "Txn"],
  ["insert", "Txn"],
  ["replace", "Customer/C1/Account/A1"],
], "changes");
const last = ch.changes[5];
if (last.type !== "Account") throw new Error("an account");
eq([last.before?.status, last.after?.status], ["open", "closed"], "the update");
const first = ch.changes[2];
if (first.type !== "Txn") throw new Error("a txn");
eq([first.after?.amount, first.node_key.seq, first.after !== undefined && "note" in first.after], ["-4.50", 1, false], "txn change");
eq((await c.watchCustomerAccount(ch.position)).changes, [], "resumed");
console.log("kyc_agent: ok");
