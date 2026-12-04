// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
// The four tasks of spec/sdk-dsl.md section 5 on the whole-schema module of bank.olv, over HTTP
// and over the native protocol, against the data tests/codegen_ts.rs loads: the same tasks and
// hand-worked expectations as bank.rs.
import { Customer, Db, Decimal, Index, Path, PlainDate, type Account } from "./bank.ts";
import { OliviaDbClient } from "@olivia-db/client";
import { NativeClient } from "@olivia-db/client/native";

declare const process: { env: Record<string, string | undefined>; exitCode?: number };

// JSON with object keys sorted and bigints as text: values compare by content.
function canon(v: unknown): string {
  return JSON.stringify(v, (_k, x: unknown) =>
    typeof x === "bigint"
      ? `${x}n`
      : x && typeof x === "object" && !Array.isArray(x) && Object.getPrototypeOf(x) === Object.prototype
        ? Object.fromEntries(Object.entries(x).sort(([a], [b]) => (a < b ? -1 : 1)))
        : x,
  );
}

function eq(a: unknown, b: unknown, what: string): void {
  if (canon(a) !== canon(b)) throw new Error(`${what}: ${canon(a)} != ${canon(b)}`);
}

const dec = Decimal.parse;

async function tasks(db: Db): Promise<unknown> {
  // 1. A customer with all accounts, their transactions and the cards.
  const c = await db.get(Customer.key("C1"), { tree: true });
  eq([c.id, c.name, c.branch], ["C1", "Ada Lovelace", "B1"], "customer");
  eq(c.kind, { kind: "retail", birthDate: PlainDate.of(1815, 12, 10) }, "kind");
  if (c.kind.kind === "retail") eq(c.kind.birthDate.toString(), "1815-12-10", "birth date");
  eq(c.isTree, true, "isTree");
  const accounts: Account[] = c.accounts ?? [];
  eq(accounts.map((a) => a.number), ["A1", "A2"], "accounts");
  const a1 = accounts[0];
  eq([a1.currency, a1.status], ["EUR", "open"], "A1");
  // Newest first (posted desc); the two twins of T1 in their insertion order.
  eq((a1.txns ?? []).map((t) => t.amount.toString()), ["-12.00", "-4.50", "-3.00"], "amounts");
  eq(a1.txns![0].merchant.text, "M2", "merchant");
  eq((c.cards ?? []).map((k) => [k.pan, k.account.text]), [["4111111111111111", "A1"]], "cards");
  // A node read leaves the child listings out and says so.
  const n = await db.get(Customer.key("C1"));
  eq([n.isTree, n.accounts], [false, undefined], "node read");
  // 2. A page of accounts after a key.
  const page = await db.list(Customer.key("C1").accounts(), { after: "A1", limit: 50 });
  eq([page.nodes.map((a) => a.number), page.next], [["A2"], undefined], "page");
  // 4. The customer of a card through the unique index, and an untyped read.
  const owner = await db.lookup(Index.cardByPan("4111111111111111"));
  eq(owner?.id, "C1", "owner");
  eq(await db.lookup(Index.cardByPan("0000")), undefined, "no owner");
  const any = await db.getUntyped(Path.root("Customer").key("C1"));
  eq([any.type, any.fields.name], ["Customer", "Ada Lovelace"], "untyped");
  return c;
}

async function balance(db: Db, n: string): Promise<string> {
  return (await db.get(Customer.key("C1").account(n))).balance.toString();
}

const key = process.env.OLIVIADB_KEY!;
const [host, port] = process.env.OLIVIADB_NATIVE_ADDR!.split(":");
const http = new Db(new OliviaDbClient({ baseUrl: process.env.OLIVIADB_URL!, apiKey: key }));
const native = await NativeClient.connectTcp(host, Number(port), "token", key);
const rows = new Db(native);
try {
  // The same reads decoded from JSON (HTTP) and from rows (native) give equal models.
  eq(await tasks(http), await tasks(rows), "HTTP and native");
  // 3. A transfer between two accounts of the customer in one transaction, relative.
  for (const db of [http, rows]) {
    await db.txn((t) => {
      t.update(Customer.key("C1").account("A1"), { add: { balance: dec("10.00").neg() } });
      t.update(Customer.key("C1").account("A2"), { add: { balance: dec("10.00") } });
    });
  }
  eq([await balance(http, "A1"), await balance(http, "A2")], ["80.00", "20.00"], "after the transfers");
  // updateChecked: read, change, write back unchanged since the read. Another writer changes
  // the account between the first read and the commit: 412, the function runs again.
  let runs = 0;
  await http.txn(async (t) => {
    runs++;
    await t.updateChecked(Customer.key("C1").account("A2"), (a) => {
      a.balance = a.balance.add(dec("1.00"));
    });
    if (runs === 1) await rows.update(Customer.key("C1").account("A2"), { add: { balance: dec("5.00") } });
  });
  eq(runs, 2, "runs");
  // 20.00 + 5.00 by the other writer, then + 1.00 once.
  eq(await balance(http, "A2"), "26.00", "after updateChecked");
  // A transfer between two customers in one transaction (profile ops: txn scope cross), over
  // each transport: 26.00 - 2 x 6.00 on C1's A2, 2 x 6.00 on C5's A5.
  for (const db of [http, rows]) {
    await db.txn((t) => {
      t.update(Customer.key("C1").account("A2"), { add: { balance: dec("6.00").neg() } });
      t.update(Customer.key("C5").account("A5"), { add: { balance: dec("6.00") } });
    });
  }
  eq(
    [await balance(http, "A2"), (await http.get(Customer.key("C5").account("A5"))).balance.toString()],
    ["14.00", "12.00"],
    "after the transfers between customers",
  );
  console.log("dsl bank.ts: all tasks passed over HTTP and the native protocol");
} finally {
  native.close();
}
