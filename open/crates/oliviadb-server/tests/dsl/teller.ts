// SPDX-License-Identifier: Apache-2.0
// The `teller` profile of spec/schema/examples/bank.olv through its typed TypeScript code: the
// same requests and hand-worked expectations as teller.rs.
import { Customer, Db, Index, Ref, type AccountStatus, type Page, type Txn } from "./bank_teller.ts";
import { OliviaDbClient, OliviaDbError } from "@olivia-db/client";

declare const process: { env: Record<string, string | undefined> };

const T1 = "2026-11-30T08:00:00.000000Z";
const T2 = "2026-12-01T09:30:00.000000Z";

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

const db = new Db(new OliviaDbClient({ baseUrl: process.env.OLIVIADB_URL!, apiKey: process.env.OLIVIADB_KEY! }));

// get Customer/{id} fields(name, branch, kind): the case without the fields it hides.
const n = await db.get(Customer.key("C1"));
eq([n.id, n.name, n.branch, n.kind], ["C1", "Ada Lovelace", "B1", { kind: "retail" }], "customer");
// A key that needs percent-encoding ("C 4/x" is Customer/C%204%2Fx).
eq(Customer.key("C 4/x").path.text, "Customer/C%204%2Fx", "encoded");
eq((await db.get(Customer.key("C 4/x"))).name, "Di Slash", "encoded key");
// Another branch's customer is hidden by rows: 404, as if absent.
eq(await status(db.get(Customer.key("C2"))), 404, "C2");
eq(await status(db.get(Customer.key("C9"))), 404, "C9");

// list Customer/{id}/Account
const p = await db.list(Customer.key("C1").accounts());
eq([p.nodes.length, p.next], [1, undefined], "accounts");
const a = p.nodes[0];
eq([a.number, a.currency, a.balance.toString(), a.status], ["A1", "EUR", "100.00", "open"], "A1");

// range Customer/{id}/Account/{n}/Txn by posted limit 100: newest first, equal keys newest first (spec/path-keys.md)
// too; pages of two.
const txns = () => Customer.key("C1").account("A1").txns();
const amounts = (pg: Page<Txn>) => pg.nodes.map((t) => t.amount.toString());
const p1 = await db.list(txns(), { limit: 2 });
eq(amounts(p1), ["-12.00", "-3.00"], "page 1");
eq([p1.nodes[0].posted.toString(), p1.nodes[0].seq, p1.nodes[1].posted.toString()], [T2, 1, T1], "keys");
const p2 = await db.list(txns(), { limit: 2, after: { next: p1.next! } });
eq([amounts(p2), p2.next], [["-4.50"], undefined], "page 2");
const all = await db.list(txns());
eq(amounts(all), ["-12.00", "-3.00", "-4.50"], "all");
eq([all.nodes[1].merchant.text, all.nodes[1].note], ["M1", "espresso"], "txn fields");
// The two twins with key (T1, 1) are distinct nodes, each named by its ordinal.
if (!all.nodes[1].ordinal || all.nodes[1].ordinal === all.nodes[2].ordinal) throw new Error("twins' ordinals");
// prefix: the first key part.
eq(amounts(await db.list(txns(), { prefix: T1 })), ["-3.00", "-4.50"], "prefix");
// count (native-protocol.md 4.6): the nodes the profile shows. A count past the first page reads at
// that page's version (as_of), which this profile (consistency strong) does not allow (403 on the
// wire); since 0.5.5 the client repeats such a page without as_of, so the count is the real one.
eq(await db.count(txns()), 3n, "count");
eq(await db.count(txns(), { limit: 2 }), 3n, "count pages");
// The refusal itself stays tested: a raw read with as_of is 403 for this profile
// (spec/schema.md: `as_of` reads only when the profile says `as_of allowed`).
const raw = await fetch(`${process.env.OLIVIADB_URL}/v1/aggregates/Customer/C1/Account/A1/Txn?count=true&limit=2&as_of=1`, {
  headers: { authorization: `Token ${process.env.OLIVIADB_KEY}` },
});
eq(raw.status, 403, "raw as_of");
// where: the nodes of a page that hold the value.
eq(amounts(await db.list(txns(), { where: { merchant: new Ref("M1") } })), ["-3.00", "-4.50"], "where");
eq(await db.count(txns(), { where: { merchant: new Ref("M2") } }), 1n, "where count");
// A page holds at most `limit` matches: the first match, and the listing goes on.
const first = await db.list(txns(), { where: { merchant: new Ref("M1") }, limit: 1 });
eq(amounts(first), ["-3.00"], "where first page");
eq(first.next !== undefined, true, "where first page goes on");
// More than the grant's limit is refused by the client (status 0: nothing was sent).
eq(await status(db.list(txns(), { limit: 101 })), 0, "limit");

// update Customer/{id}/Account/{n} fields(status): the patch has no other field.
const closed: AccountStatus = "closed";
await db.update(Customer.key("C1").account("A1"), { set: { status: closed } });
eq((await db.list(Customer.key("C1").accounts())).nodes[0].status, "closed", "closed");

// insert Customer/{id}/Note: an unkeyed twin, at the end, then one before it.
const w1 = await db.insert(Customer.key("C1").notes(), { text: "called back" });
const o1 = w1.path!.replace("Customer/C1/Note/~", "");
const w2 = await db.insert(Customer.key("C1").notes(), { text: "first" }, { position: { before: o1 } });
const o2 = w2.path!.replace("Customer/C1/Note/~", "");
if (!(o2 < o1)) throw new Error(`before: a smaller ordinal (${o2} < ${o1})`);
// Under another branch's customer the parent is not visible.
eq(await status(db.insert(Customer.key("C2").notes(), { text: "x" })), 404, "C2 note");

// lookup card_by_pan -> Customer: the record's root as the get grant shows it.
eq((await db.lookup(Index.cardByPan("4111111111111111")))?.root?.name, "Ada Lovelace", "lookup");
eq(await db.lookup(Index.cardByPan("5500000000000004")), undefined, "another branch's card");
console.log("dsl teller.ts: ok");
