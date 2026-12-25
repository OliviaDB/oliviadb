// SPDX-License-Identifier: Apache-2.0
// Declared conditions, index names, a field of another node and the conflicts of a 409 in the generated
// TypeScript (spec/sdk-dsl.md 3.1), over HTTP and over the native protocol. The same requests and
// hand-worked expectations (spec/schema.md 4.21, spec/native-protocol.md 4.11) as cond.py.
import { AccountCondition, Customer, Db, Decimal, IndexName, declaredCondition, fieldOf, type Guards } from "./cond.ts";
import { ConditionFailedError, ConflictError, OliviaDbClient } from "@olivia-db/client";
import { NativeClient } from "@olivia-db/client/native";

declare const process: { env: Record<string, string | undefined> };

function eq(a: unknown, b: unknown, what: string): void {
  if (JSON.stringify(a) !== JSON.stringify(b)) throw new Error(`${what}: ${JSON.stringify(a)} != ${JSON.stringify(b)}`);
}

function why(e: ConditionFailedError): string {
  const c = declaredCondition(e, AccountCondition);
  switch (c) {
    case AccountCondition.open:
      return "closed";
    case AccountCondition.funds:
      return "no funds";
    case undefined:
      return "other";
    default: {
      const never: never = c;
      return never;
    }
  }
}

async function refused(p: Promise<unknown>): Promise<ConditionFailedError> {
  try {
    await p;
  } catch (e) {
    if (e instanceof ConditionFailedError) return e;
    throw e;
  }
  throw new Error("not refused");
}

const dec = Decimal.parse;

async function run(db: Db, cid: string): Promise<void> {
  await db.insert(Customer.all(), { id: cid, name: "n" });
  const mine = Customer.key(cid);
  const eur = mine.account("eur");
  const usd = mine.account("usd");
  for (const [no, currency, status] of [["eur", "EUR", "open"], ["usd", "USD", "closed"]] as const) {
    await db.insert(mine.accounts(), { no, balance: dec("10.00"), status, currency, iban: cid + no, secret: 1 });
  }
  const both: Guards = { require: [AccountCondition.open, AccountCondition.funds] };
  const post = (p: typeof eur, amount: string, g: Guards) =>
    db.txn((t) => {
      t.update(p, { add: { balance: dec(amount) } }, g);
    });
  await post(eur, "-4.00", both);
  eq((await db.get(eur)).balance.toString(), "6.00", "balance");
  let e = await refused(post(eur, "-100.00", both));
  eq([why(e), e.problem.condition], ["no funds", 1], "funds");
  eq(why(await refused(post(usd, "1.00", both))), "closed", "open");
  e = await refused(
    db.txn((t) => {
      t.delete(usd, { require: [AccountCondition.open] });
    }),
  );
  eq(why(e), "closed", "delete");
  // An ad-hoc condition is no declared one.
  eq(why(await refused(post(eur, "1.00", { where: { balance: { gt: dec("100") } } }))), "other", "ad hoc");
  // A field of another node: the currencies differ.
  e = await refused(post(eur, "1.00", { where: { currency: { eq: fieldOf(usd, "currency") } } }));
  eq(e.problem.expected, "USD", "field of");
  await post(eur, "1.00", { where: { currency: { eq: fieldOf(eur, "currency") } } });
  // A condition of another node type is refused before anything is sent.
  try {
    await db.txn((t) => {
      t.update(mine, { set: { name: "x" } }, { require: [AccountCondition.open] });
    });
    throw new Error("a condition of another type was sent");
  } catch (err) {
    if (!(err instanceof Error) || err.name !== "RequestRefusedError") throw err;
  }
  // Index names and every conflict of a transaction.
  try {
    await db.txn((t) => {
      for (const no of ["eur", "usd"]) {
        t.insert(mine.accounts(), { no: `${no}2`, balance: dec("0"), status: "open", currency: "X", iban: cid + no, secret: 1 });
      }
    });
    throw new Error("the duplicates were written");
  } catch (err) {
    if (!(err instanceof ConflictError)) throw err;
    eq(err.index, IndexName.accountIban, "index");
    eq(err.conflicts.map((c) => [c.op_index, c.index]), [[0, IndexName.accountIban], [1, IndexName.accountIban]], "conflicts");
  }
}

const key = process.env.OLIVIADB_KEY!;
await run(new Db(new OliviaDbClient({ baseUrl: process.env.OLIVIADB_URL!, apiKey: key })), "c1");
const [host, port] = process.env.OLIVIADB_NATIVE_ADDR!.split(":");
const native = await NativeClient.connectTcp(host, Number(port), "token", key);
try {
  await run(new Db(native), "c2");
} finally {
  native.close();
}
console.log("cond ok");
