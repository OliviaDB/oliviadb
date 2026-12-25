// SPDX-License-Identifier: Apache-2.0
// The four tasks of spec/sdk-dsl.md section 5 on the whole-schema module of bank.olv, over HTTP
// and over the native protocol, against the data tests/codegen_ts.rs loads: the same tasks and
// hand-worked expectations as bank.rs.
import { Customer, Db, Decimal, Merchant, Ref, Index, Path, PlainDate, Account, AccountPath, type MerchantKey } from "./bank.ts";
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
  // A path of the same type with another key must not steer a write (OliviaDB/oliviadb#343).
  eq(Customer.node(c).path.text, "Customer/C1", "node path");
  try {
    Customer.node({ ...c, path: "Customer/OTHER" });
    throw new Error("a model with the path of another customer was accepted");
  } catch (e) {
    if (!(e instanceof Error) || e.name !== "RequestRefusedError") throw e;
  }
  const accounts: Account[] = c.accounts ?? [];
  eq(accounts.map((a) => a.number), ["A1", "A2"], "accounts");
  const a1 = accounts[0];
  eq([a1.currency, a1.status], ["EUR", "open"], "A1");
  // Every level of the path is the one the server gave (OliviaDB/oliviadb#557): a child whose path names
  // another parent, or a twin suffix, or a copy of the model, is refused; the model as read is not.
  eq(Account.node(a1).path.text, "Customer/C1/Account/A1", "child node path");
  for (const forged of ["Customer/OTHER/Account/A1", "Customer/C1/Account/A1~01"]) {
    try {
      Account.node({ ...a1, path: forged });
      throw new Error(`a model with the path ${forged} was accepted`);
    } catch (e) {
      if (!(e instanceof Error) || e.name !== "RequestRefusedError") throw e;
    }
  }
  // The testers' three cases (#557): a copy that changes another field only, the path another record was
  // read with (the same number under another customer), and a key changed after the read.
  const other = await db.get(Customer.key("C5").account("A1"));
  for (const [what, wrong] of [
    ["a copy with a changed field", { ...a1, currency: "USD" }],
    ["another record's path", { ...a1, path: other.path }],
    ["a changed key", { ...a1, number: "A2" }],
  ] as const) {
    try {
      Account.node(wrong);
      throw new Error(`a model with ${what} was accepted`);
    } catch (e) {
      if (!(e instanceof Error) || e.name !== "RequestRefusedError") throw e;
    }
  }
  // Newest first (posted desc); the two twins of T1 newest first too (spec/path-keys.md, twins under a desc key).
  eq((a1.txns ?? []).map((t) => t.amount.toString()), ["-12.00", "-3.00", "-4.50"], "amounts");
  eq(a1.txns![0].merchant.text, "M2", "merchant");
  eq((c.cards ?? []).map((k) => [k.pan, k.account.text]), [["4111111111111111", "A1"]], "cards");
  // A node read leaves the child listings empty and says so.
  const n = await db.get(Customer.key("C1"));
  eq([n.isTree, n.accounts], [false, []], "node read");
  // 2. A page of accounts after a key.
  const page = await db.list(Customer.key("C1").accounts(), { after: "A1", limit: 50 });
  eq([page.nodes.map((a) => a.number), page.next], [["A2"], undefined], "page");
  // 4. The customer of a card through the unique index, and an untyped read.
  const owner = await db.lookup(Index.cardByPan("4111111111111111"));
  eq(owner?.root?.id, "C1", "owner");
  eq(await db.lookup(Index.cardByPan("0000")), undefined, "no owner");
  // count and where on a listing; an index range: txn_by_merchant (merchant, posted desc), M1's two
  // entries then M2's one (the index is async: its entries appear after the maintenance pass).
  const txns = () => Customer.key("C1").account("A1").txns();
  eq(await db.count(txns()), 3n, "count");
  eq(await db.count(txns(), { where: { merchant: new Ref<Merchant>("M1") } }), 2n, "where count");
  // A reference gives the typed key of its target, which `get` takes (OliviaDB/oliviadb#344).
  const t1 = await db.list(txns(), { where: { merchant: new Ref<Merchant>("M1") } });
  const mk: MerchantKey = t1.nodes[0].merchant.key();
  eq((await db.get(mk)).id, "M1", "typed key of a reference");
  eq(mk.toString(), Merchant.key("M1").toString(), "the key is the typed path");
  eq(t1.nodes[0].merchant.keyParts, ["M1"], "key parts");
  const m2 = await db.list(txns(), { where: { merchant: new Ref<Merchant>("M2") } });
  eq(m2.nodes.map((t) => t.amount.toString()), ["-12.00"], "where");
  const byM1 = Index.txnByMerchantRange("M1");
  for (let i = 0; i < 100 && (await db.lookupCount(byM1)) !== 2n; i++) await new Promise((r) => setTimeout(r, 100));
  eq(await db.lookupCount(byM1), 2n, "range count");
  const r1 = await db.lookupPage(byM1, { limit: 1 });
  const r2 = await db.lookupPage(byM1, { limit: 1, after: { next: r1.next! } });
  eq([r1.hits.length, r2.hits.length, r1.hits[0].path !== r2.hits[0].path], [1, 1, true], "range pages");
  eq(await db.lookupCount(Index.txnByMerchantRange("M2")), 1n, "range M2");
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
  // A path the server gave as text (`existing`, a lookup hit) is the typed path again (#356); text
  // that names another type, or a listing, is refused.
  const again = AccountPath.fromText(Customer.key("C1").account("A1").path.text);
  eq((await http.get(again)).balance.toString(), "80.00", "a path from its text");
  for (const wrong of ["Customer/C1", "Customer/C1/Account", "Customer/C1/Card/A1"]) {
    let refused = false;
    try {
      AccountPath.fromText(wrong);
    } catch {
      refused = true;
    }
    eq(refused, true, wrong);
  }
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
