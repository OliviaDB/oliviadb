// SPDX-License-Identifier: Apache-2.0
// The listings of API 2 (spec sdk-dsl 3.2, OliviaDB/oliviadb#353) against a server; the same steps and
// hand-worked expectations as listing.py, listing.rs and Listing.java.
import { ForbiddenError, OliviaDbClient, OliviaDbError } from "@olivia-db/client";
import { Cursor, Db2, Decimal, month, type Page, year } from "@olivia-db/client/v2";
import { NativeClient } from "@olivia-db/client/native";
import * as lister from "./shop_lister_v2.ts";
import * as plain from "./shop_plain_v2.ts";
import * as small from "./shop_small_v2.ts";
import * as lister1 from "./shop_lister.ts";
import * as plain1 from "./shop_plain.ts";

function fail(what: string): never {
  throw new Error(what);
}
const show = (v: unknown): string => JSON.stringify(v, (_k, x) => (typeof x === "bigint" ? `${x}n` : x)) ?? "undefined";
const assert = {
  ok(v: unknown, what = "not true"): void {
    if (!v) fail(what);
  },
  equal(a: unknown, b: unknown): void {
    if (a !== b) fail(`${show(a)} is not ${show(b)}`);
  },
  deepEqual(a: unknown, b: unknown): void {
    if (show(a) !== show(b)) fail(`${show(a)} is not ${show(b)}`);
  },
  async rejects(p: Promise<unknown>, kind: abstract new (...a: never[]) => unknown): Promise<void> {
    await p.then(
      () => fail("not refused"),
      (e) => (e instanceof kind ? undefined : fail(`another error: ${String(e)}`)),
    );
  },
};

declare const process: { env: Record<string, string | undefined> };
const client = (apiKey: string): OliviaDbClient =>
  new OliviaDbClient({ baseUrl: process.env.OLIVIADB_URL!, apiKey });
const db = new Db2(client("k-ops"));
const other = new Db2(client("k-poster"));
const c1: lister.CustomerKey = { id: "C1" };
const p1: plain.CustomerKey = { id: "C1" };
const p2: plain.CustomerKey = { id: "C2" };

async function all<T>(items: AsyncIterable<T>): Promise<T[]> {
  const out: T[] = [];
  for await (const x of items) out.push(x);
  return out;
}
const seqs = (items: { key: { seq: bigint } }[]): number[] => items.map((o) => Number(o.key.seq));

const orders = lister.listCustomerOrders(c1).limit(2);
assert.deepEqual(seqs(await all(db.all(orders))), [1, 2, 3, 4, 5]);
assert.deepEqual(seqs(await all(db.all(orders.descending()))), [5, 4, 3, 2, 1]);
const ends = orders.from({ seq: 2n }).to({ seq: 4n });
assert.deepEqual(seqs(await all(db.all(ends))), [2, 3, 4]);
assert.deepEqual(seqs(await all(db.all(ends.descending()))), [4, 3, 2]);

const branch = lister.listCustomersByBranch().from("B1").to("B1").limit(1);
assert.deepEqual((await all(db.all(branch))).map((h) => h.path), ["Customer/C1", "Customer/C2", "Customer/C4"]);
const hits = await db.list(branch);
assert.ok(hits.oneState && hits.cursor !== undefined);
const again = await db.list(branch.after(new Cursor(hits.cursor!.toString())));
assert.deepEqual(again.items.map((h) => h.path), ["Customer/C2"]);

// sdk-dsl 3.6: a node with what is under it, from one state; a cut goes on as a listing.
const whole = await db.getTree(lister.CustomerSubtree, [lister.CustomerKey.at(c1)]);
assert.equal(whole.value.node.branch, "B1");
assert.deepEqual(seqs([...whole.value.orders]), [1, 2, 3, 4, 5]);
assert.ok(whole.complete && whole.rest(lister.listCustomerOrders(c1)) === undefined);
const cut = await db.getTree(lister.CustomerSubtree, [lister.CustomerKey.at(c1)], { each: 2 });
assert.deepEqual(seqs([...cut.value.orders]), [1, 2]);
assert.ok(!cut.complete);
const rest = cut.rest(lister.listCustomerOrders(c1))!;
const tail = await db.list(rest.limit(2));
assert.deepEqual(seqs(tail.items), [3, 4]);
assert.ok(tail.oneState && tail.version.toString() === cut.version.toString());
const last = await db.next(tail);
assert.ok(last !== undefined && last.oneState && !last.hasMore);
assert.deepEqual(seqs(last!.items), [5]);
assert.deepEqual((await db.getTree(lister.CustomerSubtree, [lister.CustomerKey.at(c1)], { asOf: whole.version })).value, whole.value);
// Without as_of the rest is read as it is now, and the page says so.
const now = await other.getTree(plain.CustomerSubtree, [plain.CustomerKey.at(p1)], { each: 2 });
const tail2 = await other.list(now.rest(plain.listCustomerOrders(p1))!);
assert.deepEqual(seqs(tail2.items), [3, 4, 5]);
assert.ok(!tail2.oneState);

// Without as_of a deletion shows; the key the page ended at may be the one deleted.
const up = await other.list(plain.listCustomerOrders(p1).limit(2));
assert.deepEqual(seqs(up.items), [1, 2]);
assert.ok(up.hasMore && up.oneState);
const pinned = await db.list(orders.snapshot("required"));
assert.deepEqual(seqs(pinned.items), [1, 2]);
await other.delete([plain.CustomerKey.at(p1), plain.OrderKey.at({ seq: 2n })]);
await other.delete([plain.CustomerKey.at(p1), plain.OrderKey.at({ seq: 3n })]);
const up2 = (await other.next(up))!;
assert.deepEqual(seqs(up2.items), [4, 5]);
assert.ok(!up2.oneState);
// The pinned listing still shows the state of its first page.
const second = (await db.next(pinned))!;
assert.deepEqual(seqs(second.items), [3, 4]);
assert.ok(second.oneState);

const down = await other.list(plain.listCustomerOrders(p2).limit(2).descending());
assert.deepEqual(seqs(down.items), [5, 4]);
await other.delete([plain.CustomerKey.at(p2), plain.OrderKey.at({ seq: 4n })]);
const down2 = (await other.next(down))!;
assert.deepEqual(seqs(down2.items), [3, 2]);
const down3 = (await other.next(down2)) as Page<plain.Order>;
assert.deepEqual(seqs(down3.items), [1]);
assert.ok(!down3.hasMore);

// A read gives the node's version; ifVersion refuses a write once the node changed (spec 4.11).
const k1 = [lister.CustomerKey.at(c1), lister.OrderKey.at({ seq: 1n })] as const;
const read = await db.getVersioned(lister.Order, ...k1);
assert.equal(read.model.note, "C1-1");
const note = (text: string): lister.OrderPatch => ({ note: lister.Change.set(text) });
await db.update(note("a"), lister.OrderPatch, k1, { ifVersion: read.version });
await db.update(note("b"), lister.OrderPatch, k1, { ifVersion: read.version }).then(
  () => fail("the node changed since the version"),
  (e) => assert.equal((e as OliviaDbError).status, 412),
);
assert.equal((await db.get(lister.Order, ...k1)).note, "a");
// The version of a listing page is one too.
await db.update(note("c"), lister.OrderPatch, k1, { ifVersion: (await db.list(orders)).version });
assert.equal((await db.get(lister.Order, ...k1)).note, "c");
// The stored result of a transaction by its idempotency key, without writing (spec schema.md 6.4).
assert.equal(await db.txnResult("e21:note"), null);
const sent = await db.transaction((t) => { t.update(note("d"), lister.OrderPatch, k1); }, { idempotencyKey: "e21:note" });
const stored = (await db.txnResult("e21:note"))!;
assert.equal(stored.replayed, true);
assert.deepEqual(stored.version, sent.version);
assert.equal((await db.get(lister.Order, ...k1)).note, "d");

// A writer of the test moves money between orders 1 and 5 of C4: every state sums to 50.00.
const cents = (items: { amount: { toString(): string } }[]): number =>
  items.reduce((n, o) => n + Math.round(Number(o.amount.toString()) * 100), 0);
const c4 = lister.listCustomerOrders({ id: "C4" }).limit(1);
const p4 = plain.listCustomerOrders({ id: "C4" }).limit(1);
for (let i = 0; i < 10; i++) {
  const walk = db.all(c4.snapshot("required"));
  assert.equal(cents(await all(walk)), 5000);
  assert.ok(walk.oneState);
}
const pwalk = other.all(p4);
assert.equal((await all(pwalk)).length, 5);
assert.ok(!pwalk.oneState);
await assert.rejects(all(other.all(p4.snapshot("required"))), ForbiddenError);

// The same in API 1: totals, and the iteration's sign.
const old = new lister1.Db(client("k-ops"));
const oldp = new plain1.Db(client("k-poster"));
const o4 = lister1.Customer.key("C4").orders();
const q4 = plain1.Customer.key("C4").orders();
const required = { limit: 1, snapshot: "required" } as const;
for (let i = 0; i < 10; i++) {
  assert.equal((await old.sum(o4, lister1.OrderFields.amount, required))!.toString(), "50.00");
  assert.equal(await old.count(o4, required), 5n);
  const w = old.listAll(o4, required);
  assert.equal(cents(await all(w)), 5000);
  assert.ok(w.oneState);
}
const w1 = oldp.listAll(q4, { limit: 1 });
assert.equal((await all(w1)).length, 5);
assert.ok(!w1.oneState);
assert.equal(await oldp.count(q4, { limit: 1 }), 5n);
assert.equal((await oldp.sum(q4, plain1.OrderFields.amount, { snapshot: "required" }))!.toString(), "50.00");
await assert.rejects(oldp.sum(q4, plain1.OrderFields.amount, required), ForbiddenError);
await assert.rejects(oldp.count(q4, required), ForbiddenError);
await assert.rejects(oldp.min(q4, plain1.OrderFields.amount, required), ForbiddenError);
await assert.rejects(all(oldp.listAll(q4, required)), ForbiddenError);
await assert.rejects(oldp.next(await oldp.list(q4, required)), ForbiddenError);
const page = (await oldp.next(await oldp.list(q4, { limit: 1 })))!;
assert.equal(page.oneState, false);
// Totals (spec sdk-dsl 3.5), as in listing.py: the grants say `limit 2`, so they are folded from pages.
const F = lister.OrderFields;
const c4all = lister.listCustomerOrders({ id: "C4" });
for (let i = 0; i < 10; i++) {
  assert.equal((await db.sum(c4all, F.amount))!.toString(), "50.00");
  assert.equal(await db.count(c4all), 5n);
}
const smallDb = new Db2(client("k-small"));
const s4 = small.listCustomerOrders({ id: "C4" });
await assert.rejects(smallDb.sum(s4, small.OrderFields.amount), ForbiddenError);
await assert.rejects(smallDb.count(s4), ForbiddenError);
assert.equal(await smallDb.count(s4.snapshot("any")), 5n);

// C2 has the orders 1, 2, 3 and 5, each of 10.00; order 1 becomes 10.01: 40.01 / 4 = 10.0025.
const c2: lister.CustomerKey = { id: "C2" };
await db.update(
  { amount: lister.Change.set(Decimal.parse("10.01")) },
  lister.OrderPatch,
  [lister.CustomerKey.at(c2), lister.OrderKey.at({ seq: 1n })],
);
const two = lister.listCustomerOrders(c2);
const s = (v: unknown): string => String(v);
assert.equal(await db.count(two), 4n);
assert.equal(s(await db.sum(two, F.amount)), "40.01");
assert.equal(s(await db.min(two, F.amount)), "10.00");
assert.equal(s(await db.max(two, F.amount)), "10.01");
assert.equal(await db.min(two, F.note), "C2-1");
assert.equal(await db.max(two, F.note), "C2-5");
assert.equal(s(await db.avg(two, F.amount, 2, "half-even")), "10.00");
assert.equal(s(await db.avg(two, F.amount, 2, "up")), "10.01");
assert.equal(s(await db.avg(two, F.amount, 3, "half-up")), "10.003");
assert.equal(s(await db.avg(two, F.amount, 3, "half-even")), "10.002");
assert.equal(s(await db.avg(two, F.amount, 4, "exact")), "10.0025");
await db.avg(two, F.amount, 2, "exact").then(
  () => fail("10.0025 does not end at 2 places"),
  () => undefined,
);
const groups = await db.groupBy(two, [F.amount], { sum: F.amount });
assert.deepEqual(
  groups.map((g) => `${s(g.key.amount)} ${g.count} ${s(g.sum)}`).sort(),
  ["10.00 3 30.00", "10.01 1 10.01"],
);
const some = two.from({ seq: 2n }).to({ seq: 3n });
assert.equal(await db.count(some), 2n);
assert.equal(s(await db.sum(some, F.amount)), "20.00");
const none = two.from({ seq: 6n });
assert.equal(await db.count(none), 0n);
assert.equal(await db.sum(none, F.amount), undefined);
assert.deepEqual(await db.groupBy(none, [F.amount]), []);
assert.equal(await db.min(none, F.note), undefined);
assert.equal(await db.avg(none, F.amount, 2, "up"), undefined);
for (const bad of [two.limit(1), two.descending()])
  await db.count(bad).then(() => fail("a total is of the whole listing"), () => undefined);
await db.count(branch.to("B1")).then(() => fail("an index listing has no totals"), () => undefined);
// Group keys of a date (order n is placed on 2024-0n-15), a condition, and the native protocol: C2 has
// the orders 1, 2, 3 and 5, 40.01 in all. Every listing is longer than the grant's `limit 2`.
assert.equal(s(await db.min(two, F.placed)), "2024-01-15");
assert.equal(s(await db.max(two, F.placed)), "2024-05-15");
const years = await db.groupBy(two, [year(F.placed)], { sum: F.amount });
assert.deepEqual(years.map((g) => [s(g.key["year(placed)"]), g.count, s(g.sum)]), [["2024-01-01", 4n, "40.01"]]);
const months = await db.groupBy(two, [month(F.placed)]);
assert.deepEqual(months.map((g) => `${s(g.key["month(placed)"])} ${g.count}`).sort(), [
  "2024-01-01 1",
  "2024-02-01 1",
  "2024-03-01 1",
  "2024-05-01 1",
]);
const both = await db.groupBy(two, [year(F.placed), F.amount]);
assert.deepEqual(both.map((g) => `${s(g.key.amount)} ${g.count}`).sort(), ["10.00 3", "10.01 1"]);
const third = two.where({ note: "C2-3" });
assert.equal(await db.count(third), 1n);
assert.equal(s(await db.sum(third, F.amount)), "10.00");
const [host, port] = process.env.OLIVIADB_NATIVE_ADDR!.split(":");
const conn = await NativeClient.connectTcp(host, Number(port), "token", "k-ops");
const nat = new Db2(conn);
assert.equal(await nat.count(two), 4n);
assert.equal(s(await nat.sum(two, F.amount)), "40.01");
assert.equal(s(await nat.max(two, F.placed)), "2024-05-15");
assert.equal((await nat.groupBy(two, [month(F.placed)])).length, 4);
conn.close();
// Rounding of a negative average, by the definitions of java.math.RoundingMode: -40.01 / 4 = -10.0025.
for (const [seq, amount] of [
  [1n, "-10.01"],
  [2n, "-10.00"],
  [3n, "-10.00"],
  [5n, "-10.00"],
] as const)
  await db.update({ amount: lister.Change.set(Decimal.parse(amount)) }, lister.OrderPatch, [
    lister.CustomerKey.at(c2),
    lister.OrderKey.at({ seq }),
  ]);
for (const [scale, mode, want] of [
  [2, "floor", "-10.01"],
  [2, "ceiling", "-10.00"],
  [2, "down", "-10.00"],
  [2, "up", "-10.01"],
  [3, "half-up", "-10.003"],
  [3, "half-even", "-10.002"],
] as const)
  assert.equal(s(await db.avg(two, F.amount, scale, mode)), want);
console.log("typescript listings ok");
