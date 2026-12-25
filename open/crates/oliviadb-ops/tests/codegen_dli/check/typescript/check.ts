// SPDX-License-Identifier: Apache-2.0
// The TypeScript that `oliviadb codegen typescript --package auth_dli` wrote from dbd/, psb/ and
// cpy/: the encodings against ../../vectors.json, then the access classes on a live
// oliviadb-server.
//
// usage: check VECTORS  (OLIVIADB_DLI_NODE_LIB the addon; OLIVIADB_DLI_SERVER and
// OLIVIADB_DLI_KEY_FILE a server with grants for AUTRD and AUTUPD on an empty store)
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Library } from "@olivia-db/dli";
import { Autrd, Autupd, CodecError, Decimal, DuplicateKeyError, NotAllowedError, NotFoundError, Runtime, authdb } from "./auth_dli/index.js";
import { SegmentType, type Field } from "./auth_dli/runtime.js";

type Vectors = Record<string, { hex: string; values: Record<string, unknown> }>;
const vectors = JSON.parse(readFileSync(process.argv[2]!, "utf8")) as Vectors;

const hex = (s: string) => Uint8Array.from(Buffer.from(s.replace(/^hex:/, ""), "hex"));

function value(f: Field, v: unknown): unknown {
  if (f.type === "bytes") return hex(v as string);
  if (f.type === "number") return Number(v);
  if (f.type === "bigint") return BigInt(v as string | number);
  if (f.type === "decimal") return Decimal.parse(String(v));
  return v;
}

function record<T extends object>(cls: SegmentType<T>, change: Partial<T> = {}): T {
  const values = vectors[cls.segment]!.values;
  const out: Record<string, unknown> = {};
  for (const [name, v] of Object.entries(values)) {
    // The vectors name the fields as Python does (`sum_acct_id`).
    const k = name.replace(/_(.)/g, (_, c: string) => c.toUpperCase());
    out[k] = value(cls.fields.find((f) => f.attr === k)!, v);
  }
  return { ...out, ...change } as T;
}

function refused(kind: new (...args: never[]) => Error, contains: string, f: () => unknown): void {
  assert.throws(f, (e: unknown) => e instanceof kind && e.message.includes(contains), `${kind.name}: ${contains}`);
}

async function rejected(kind: new (...args: never[]) => Error, contains: string, p: Promise<unknown>): Promise<void> {
  await assert.rejects(p, (e: unknown) => e instanceof kind && e.message.includes(contains), `${kind.name}: ${contains}`);
}

/** The ASCII runtimes: the bytes GnuCOBOL 3.2 stores for PIC S9(3) and PIC 9(3) (digits X'3n',
 *  a negative sign as X'7n' in the last byte). */
function asciiZoned(): void {
  const zoned = new SegmentType<{ s: number; u: number }>({
    segment: "ZONED",
    dbd: "ZONED",
    length: 6,
    key: undefined,
    keyField: undefined,
    fields: [
      { attr: "s", name: "S", offset: 0, length: 3, kind: "zoned", type: "number" },
      { attr: "u", name: "U", offset: 3, length: 3, kind: "zoned", type: "number", unsigned: true },
    ],
  });
  for (const [s, text] of [
    [-120, "12p120"],
    [120, "120120"],
    [-129, "12y120"],
  ] as const) {
    assert.equal(zoned.toBytes({ s, u: 120 }, Runtime.ASCII_BE).toString("latin1"), text);
    assert.deepEqual(zoned.fromBytes(Buffer.from(text, "latin1"), Runtime.ASCII_BE), { s, u: 120 });
  }
  // As the Java mapping up to 0.6.5 wrote it.
  assert.deepEqual(zoned.fromBytes(Buffer.from("f1f2d0f1f2f0", "hex"), Runtime.ASCII_BE), { s: -120, u: 120 });
  assert.throws(() => zoned.fromBytes(Buffer.from("1p0120", "latin1"), Runtime.ASCII_BE), CodecError);
}

function encodings(): void {
  for (const cls of [authdb.Autsum, authdb.Autdtl, authdb.Autnote] as SegmentType<object>[]) {
    const data = hex(vectors[cls.segment]!.hex);
    const want = record(cls);
    assert.deepStrictEqual(cls.fromBytes(data), want, cls.segment);
    assert.deepStrictEqual(Uint8Array.from(cls.toBytes(want)), data, cls.segment);
  }
  assert.equal(authdb.Autsum.SUM_OPEN, record(authdb.Autsum).sumStatus);
  const bad = hex(vectors["AUTSUM"]!.hex);
  bad[5] = 0x11; // the sign nibble of SUM-ACCT-ID becomes 1
  refused(CodecError, "invalid sign", () => authdb.Autsum.fromBytes(bad));
  const sum = (change: Partial<authdb.Autsum>) => () => authdb.Autsum.toBytes(record(authdb.Autsum, change));
  refused(CodecError, "digits", sum({ sumAcctId: 10 ** 11 }));
  refused(CodecError, "decimal places", sum({ sumLimit: Decimal.parse("1.005") }));
  refused(CodecError, "unsigned", sum({ sumCustId: -1 }));
  refused(CodecError, "bytes", sum({ sumStatus: "XX" }));
  // DTL-CARD-BIN and DTL-CARD-REST apply when DTL-KIND is C (cpy/copybooks.json).
  const other = hex(vectors["AUTDTL"]!.hex);
  other[8] = 0xe9; // "Z"
  const d = authdb.Autdtl.fromBytes(other);
  assert.deepStrictEqual([d.dtlKind, d.dtlCardBin, d.dtlCardRest, d.dtlCardText], ["Z", undefined, undefined, "4111111111111111"]);
  refused(CodecError, "variant", () => authdb.Autdtl.toBytes(record(authdb.Autdtl, { dtlKind: "Z" })));
}

async function calls(): Promise<void> {
  const summary = record(authdb.Autsum);
  const detail = record(authdb.Autdtl);
  const key = summary.sumAcctId;
  const dir = mkdtempSync(join(tmpdir(), "olv-ts-"));
  const system = await Library.load().open(dir);
  assert.ok(await system.isRemote(), "set OLIVIADB_DLI_SERVER");

  await Autupd.schedule(system, async (db) => {
    assert.equal(await db.autsum.get(key), undefined);
    await db.autsum.insert(summary);
    await db.autsum.insert(record(authdb.Autsum, { sumAcctId: 2, sumStatus: "C" }));
    await rejected(DuplicateKeyError, "II", db.autsum.insert(summary));
    const later = record(authdb.Autdtl, { autkey: hex("23002C000000001C"), dtlDate: 23002, dtlTime: 1 });
    await db.autdtl.insert(key, later);
    await db.autdtl.insert(key, detail);
    await rejected(NotFoundError, "GE", db.autdtl.insert(999, detail));
  });
  const later = record(authdb.Autdtl, { autkey: hex("23002C000000001C"), dtlDate: 23002, dtlTime: 1 });
  // Committed when the body returned; another program reads it.
  await Autrd.schedule(system, async (read) => {
    assert.deepStrictEqual(await read.autsum.get(key), summary);
    assert.deepStrictEqual((await read.autsum.list()).map((r) => r.sumAcctId), [2, key]);
    assert.equal((await read.autsum.list(1))[0]!.sumAcctId, 2);
    assert.deepStrictEqual(await read.autdtl.list(key), [detail, later], "sequence field order");
    assert.deepStrictEqual(await read.autdtl.get(key, detail.autkey), detail);
    assert.deepStrictEqual([await read.autdtl.list(2), await read.autdtl.list(999)], [[], []]);
    assert.equal(await read.autdtl.get(key, new Uint8Array(8)), undefined);
    // What the PSB does not allow has no method, and the library refuses the call.
    for (const name of ["insert", "replace", "delete"]) assert.ok(!(name in read.autsum), name);
  });
  await rejected(
    NotAllowedError,
    "AM",
    Autrd.schedule(system, (read) =>
      read.calls.insert("AUTHDB", 0, [authdb.Autsum], authdb.Autsum, [], record(authdb.Autsum, { sumAcctId: 3 })),
    ),
  );
  await Autupd.schedule(system, async (db) => {
    assert.ok(!("replace" in db.autdtl) && !("delete" in db.autdtl) && !("insert" in db.autnote));
    assert.equal(await db.autnote.get(key, 0), undefined, "PROCOPT=GRD; no note was written");
    assert.equal(await db.autsum.get(3), undefined);
    const limit = Decimal.parse("9999999.99");
    await db.autsum.replace(record(authdb.Autsum, { sumLimit: limit, sumCount: 7 }));
    const got = await db.autsum.get(key);
    assert.ok(got?.sumLimit.equals(limit) && got.sumCount === 7);
    await rejected(NotFoundError, "GE", db.autsum.delete(999));
    await db.commit();
    await db.autsum.delete(2);
    assert.equal(await db.autsum.get(2), undefined);
    await db.rollback();
    assert.ok(await db.autsum.get(2));
  });
  // An exception backs the program out.
  await assert.rejects(
    Autupd.schedule(system, async (db) => {
      await db.autsum.delete(2);
      throw new Error("stop");
    }),
    /stop/,
  );
  await Autrd.schedule(system, async (read) => {
    assert.deepStrictEqual((await read.autsum.list()).map((r) => r.sumAcctId), [2, key]);
  });
  await system.close();
}

encodings();
asciiZoned();
await calls();
console.log("typescript: ok");
