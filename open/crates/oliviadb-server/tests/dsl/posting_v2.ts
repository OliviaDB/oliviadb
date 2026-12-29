// SPDX-License-Identifier: Apache-2.0
// Reads, a check, a bound key and the rerun inside a transaction of API 2 (spec sdk-dsl 3) against a
// server, on both transports. The expected values follow from the steps by hand.
import assert from "node:assert/strict";
import * as http from "@olivia-db/client";
import { NativeClient } from "@olivia-db/client/native";
import { Change, Db2, type Txn2, TxnClosedError } from "@olivia-db/client/v2";
import * as bank from "./bank_poster_v2.ts";

const url = process.env.OLIVIADB_URL!;
const [host, port] = process.env.OLIVIADB_NATIVE_ADDR!.split(":") as [string, string];

/** The 412 `f` is refused with. */
async function refused(f: () => Promise<unknown>): Promise<http.OliviaDbError> {
  try {
    await f();
  } catch (e) {
    assert.ok(e instanceof http.OliviaDbError && e.status === 412, String(e));
    return e;
  }
  return assert.fail("not refused");
}

async function run(db: Db2, name: string): Promise<void> {
  const key = bank.LedgerKey.at({ id: name });
  await db.insert({ status: "open", nextSeq: 0n }, bank.LedgerDraft.toFields, [key]);
  const plusOne: bank.LedgerPatch = { addNextSeq: 1n };
  const isOpen: bank.LedgerCond = { status: "open" };
  const ledger = () => db.get(bank.Ledger, key);
  const bump = () => db.update(plusOne, bank.LedgerPatch, [key]);

  const bound: ReturnType<Txn2["updateAs"]>[] = [];
  const w = await db.runTxn((t) => {
    t.check([key], bank.LedgerCond, isOpen);
    bound.push(t.updateAs(plusOne, bank.LedgerPatch, [key], "s", "next_seq"));
    t.insertBound({ memo: "posted" }, bank.EntryDraft.toFields, bound.at(-1)!, bank.EntryKey, [key]);
  });
  assert.equal(String(bound.at(-1)!.valueIn(w)), "1");
  assert.equal(w.results[2]!.path, `Ledger/${name}/Entry/1`);
  assert.equal((await db.get(bank.Entry, key, bank.EntryKey.at({ seq: 1n }))).memo, "posted");

  // A failed check names the field and is not run again.
  await db.update({ status: Change.set("closed") } satisfies bank.LedgerPatch, bank.LedgerPatch, [key]);
  let runs: number[] = [];
  const e = await refused(() =>
    db.runTxn((t) => {
      runs.push(t.attempt);
      t.check([key], bank.LedgerCond, isOpen);
      t.update(plusOne, bank.LedgerPatch, [key]);
    }),
  );
  assert.equal((e.problem as { field?: unknown }).field, "status");
  assert.deepEqual(runs, [1]);
  assert.equal((await ledger()).nextSeq, 1n);

  // A node the run read and another writer changed: the run is repeated.
  runs = [];
  await db.runTxn(async (t) => {
    runs.push(t.attempt);
    assert.equal((await t.read(bank.Ledger, key)).model.nextSeq, BigInt(t.attempt));
    if (t.attempt === 1) await bump();
    t.update({ status: Change.set("open") } satisfies bank.LedgerPatch, bank.LedgerPatch, [key]);
  });
  assert.deepEqual(runs, [1, 2]);
  assert.equal((await ledger()).nextSeq, 2n);

  // A version read outside the transaction is as stale in the next run: raised at once.
  const old = (await db.getVersioned(bank.Ledger, key)).version;
  await bump();
  runs = [];
  await refused(() =>
    db.runTxn((t) => {
      runs.push(t.attempt);
      t.unchangedSince([key], old);
      t.update(plusOne, bank.LedgerPatch, [key]);
    }),
  );
  assert.deepEqual(runs, [1]);
  assert.equal((await ledger()).nextSeq, 3n);

  runs = [];
  await db.runTxn(async (t) => {
    runs.push(t.attempt);
    if (runs.length === 1) {
      // The other writer comes between the read and the commit.
      await t.updateChecked(bank.Ledger, bank.LedgerPatch, [key], (model) => ({
        nextSeq: Change.set(model.nextSeq + 10n),
      }));
      await bump();
    } else {
      await t.updateChecked(bank.Ledger, bank.LedgerPatch, [key], (model) => ({
        nextSeq: Change.set(model.nextSeq + 10n),
      }));
    }
  });
  assert.deepEqual(runs, [1, 2]);
  assert.equal((await ledger()).nextSeq, 14n);

  // A call of updateChecked nobody awaited sends nothing. The call itself fails once its read is
  // back, as the transaction takes no more operations by then.
  let late: Promise<void> | undefined;
  await assert.rejects(
    db.runTxn((t) => {
      late = t.updateChecked(bank.Ledger, bank.LedgerPatch, [key], () => plusOne);
    }),
    /still running/,
  );
  await assert.rejects(late!, TxnClosedError);

  // retries: 0 runs once, and so does transaction().
  const senders = [
    (f: (t: Txn2) => Promise<void>) => db.runTxn(f, { retries: 0 }),
    (f: (t: Txn2) => Promise<void>) => db.transaction(f),
  ];
  for (const send of senders) {
    runs = [];
    await refused(() =>
      send(async (t) => {
        runs.push(t.attempt);
        await t.read(bank.Ledger, key);
        await bump();
        t.update(plusOne, bank.LedgerPatch, [key]);
      }),
    );
    assert.deepEqual(runs, [1]);
  }
  assert.equal((await ledger()).nextSeq, 16n);
}

await run(new Db2(new http.OliviaDbClient({ baseUrl: url, apiKey: "k-poster" })), "H");
const native = await NativeClient.connectTcp(host, Number(port), "token", "k-poster");
try {
  await run(new Db2(native), "N");
} finally {
  native.close();
}
