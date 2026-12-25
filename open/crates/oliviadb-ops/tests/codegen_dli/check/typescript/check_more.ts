// SPDX-License-Identifier: Apache-2.0
// The TypeScript written from ../../more/: segments without a unique sequence field, addressed by
// position, and field-sensitive PCBs (SENFLD), on a live oliviadb-server (grants for LOGUPD,
// LOGVIEW and LOGCITY). The order of segments without a key and of equal keys is insertion order,
// the DBDGEN default insert rule LAST.
import assert from "node:assert/strict";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Library } from "@olivia-db/dli";
import { Logcity, Logupd, Logview, NotFoundError } from "./log_dli/index.js";

const system = await Library.load().open(mkdtempSync(join(tmpdir(), "olv-ts-")));
await Logupd.schedule(system, async (db) => {
  await db.cust.insert({ custno: "C001", city: "BERLIN" });
  await db.cust.insert({ custno: "C002", city: "ROME" });
  for (const notex of ["n0", "n1"]) await db.note.insert("C001", { notex });
  const notes = async () => (await db.note.list("C001")).map((n) => n.notex);
  const lines = async (note: number) => (await db.line.list("C001", note)).map((r) => r.linetx);
  assert.deepStrictEqual(await notes(), ["n0", "n1"]);
  await db.line.insert("C001", 1, { lineno: "01", linetx: "a" });
  await db.line.insert("C001", 1, { lineno: "02", linetx: "b" });
  assert.deepStrictEqual(await lines(1), ["a", "b"]);
  assert.deepStrictEqual([await lines(0), await lines(5)], [[], []]);
  assert.deepStrictEqual(await db.line.get("C001", 1, "02"), { lineno: "02", linetx: "b" });
  assert.equal(await db.line.get("C001", 0, "02"), undefined);
  await db.line.replace("C001", 1, { lineno: "02", linetx: "B" });
  await db.line.delete("C001", 1, "01");
  assert.deepStrictEqual(await lines(1), ["B"]);
  await assert.rejects(db.line.insert("C001", 7, { lineno: "09", linetx: "z" }), NotFoundError);
  for (const vtext of ["A", "B"]) await db.visit.insert("C001", { vdate: "20260101", vtext });
  const visits = async () => (await db.visit.list("C001")).map((v) => v.vtext);
  assert.deepStrictEqual(await visits(), ["A", "B"]);
  assert.equal((await db.visit.get("C001", 1))?.vtext, "B");
  assert.equal(await db.visit.get("C001", 2), undefined);
  await db.visit.replace("C001", 1, { vdate: "20260101", vtext: "B2" });
  await db.visit.delete("C001", 0);
  assert.deepStrictEqual(await visits(), ["B2"]);
  await db.note.replace("C001", 0, { notex: "x0" });
  assert.deepStrictEqual(await notes(), ["x0", "n1"]);
  await db.note.delete("C001", 0);
  assert.deepStrictEqual(await notes(), ["n1"]);
  assert.deepStrictEqual(await lines(0), ["B"]);
});
await Logview.schedule(system, async (view) => {
  assert.deepStrictEqual(await view.cust.get("C001"), { city: "BERLIN", custno: "C001" });
  await view.cust.replace({ city: "PARIS", custno: "C001" });
  await view.cust.insert({ city: "OSLO", custno: "C003" });
});
await Logcity.schedule(system, async (city) => {
  assert.deepStrictEqual(await city.cust.list(), [{ city: "PARIS" }, { city: "ROME" }, { city: "OSLO" }]);
  assert.deepStrictEqual(await city.cust.get("C002"), { city: "ROME" });
  assert.ok(!("insert" in city.cust) && !("replace" in city.cust));
});
await Logupd.schedule(system, async (db) => {
  assert.deepStrictEqual(await db.cust.get("C001"), { custno: "C001", city: "PARIS" });
  assert.deepStrictEqual(await db.cust.get("C003"), { custno: "C003", city: "OSLO" });
});
await system.close();
console.log("typescript (positions, SENFLD): ok");
