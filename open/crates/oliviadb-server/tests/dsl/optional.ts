// SPDX-License-Identifier: Apache-2.0
// Optional fields in the generated TypeScript (spec/sdk-dsl.md 2): `T | null` in the model, a
// patch that clears with `null`, over HTTP and over the native protocol. Expected values are
// worked out by hand from the writes.
import { Db, Note, Person, type PersonWhere } from "./people.ts";
import { OliviaDbClient } from "@olivia-db/client";
import { NativeClient } from "@olivia-db/client/native";

declare const process: { env: Record<string, string | undefined> };

function eq(a: unknown, b: unknown, what: string): void {
  if (JSON.stringify(a) !== JSON.stringify(b)) throw new Error(`${what}: ${JSON.stringify(a)} != ${JSON.stringify(b)}`);
}

async function run(db: Db, id: string): Promise<void> {
  await db.insert(Person.all(), { id, name: "Ann", phone: "555" });
  let p = await db.get(Person.key(id));
  eq([p.phone, p.note, p.age, p.tier], ["555", null, null, null], "after insert");
  // A value, an empty string and a zero are not absent.
  await db.update(Person.key(id), { set: { note: "", age: 0 } });
  p = await db.get(Person.key(id));
  eq([p.note, p.age, p.phone], ["", 0, "555"], "after set");
  // null clears; a field the patch does not name keeps its value.
  await db.update(Person.key(id), { set: { note: null, age: null, tier: "gold" } });
  p = await db.get(Person.key(id));
  eq([p.note, p.age, p.phone, p.tier], [null, null, "555", "gold"], "after clear");
  await db.update(Person.key(id), { set: { phone: null, tier: null } });
  p = await db.get(Person.key(id));
  eq([p.phone, p.tier, p.name], [null, null, "Ann"], "after clearing the rest");
  // Issue 256: a put of a node that exists writes the whole node: an optional field given as null
  // or undefined, or left out, is cleared (it was kept, as the field was left out of the body).
  await db.update(Person.key(id), { set: { phone: "777", note: "keep?", age: 9 } });
  const w = await db.put(Person.all(), { id, name: "Ann2", phone: undefined, note: "n" });
  eq(w.op, "update", "put of a node that exists");
  p = await db.get(Person.key(id));
  eq([p.name, p.phone, p.note, p.age, p.tier], ["Ann2", null, "n", null, null], "after put");
}

const key = process.env.OLIVIADB_KEY!;
const [host, port] = process.env.OLIVIADB_NATIVE_ADDR!.split(":");
const http = new Db(new OliviaDbClient({ baseUrl: process.env.OLIVIADB_URL!, apiKey: key }));
const native = await NativeClient.connectTcp(host, Number(port), "token", key);
const rows = new Db(native);
await run(http, "H1");
await run(rows, "N1");
eq(await http.get(Person.key("N1")), await rows.get(Person.key("N1")), "both transports");
// A required field refuses null before anything is sent.
let refused = false;
try {
  // @ts-expect-error name is required: null is not a value of it
  await http.update(Person.key("H1"), { set: { name: null } });
} catch {
  refused = true;
}
if (!refused) throw new Error("a required field accepted null");
// OliviaDB/oliviadb#280: a typed null in conditions (spec/schema.md 3). H1 and N1 have no phone
// after `run`; P1 has one.
await http.insert(Person.all(), { id: "P1", name: "Bo", phone: "1" });
for (const db of [http, rows]) {
  eq((await db.list(Person.all(), { where: { phone: null } })).nodes.map((p) => p.id), ["H1", "N1"], "absent");
  eq((await db.list(Person.all(), { where: { phone: { ne: null } } })).nodes.map((p) => p.id), ["P1"], "present");
  await db.txn((t) => {
    t.check(Person.key("H1"), { phone: null });
    t.check(Person.key("P1"), { phone: { ne: null } });
  });
  for (const [who, cond] of [["P1", { phone: null }], ["H1", { phone: { ne: null } }]] as const) {
    let message = "";
    await db.txn((t) => t.check(Person.key(who), cond)).catch((e: unknown) => { message = String(e); });
    if (!message.includes("412")) throw new Error(`check passed on ${who}: ${message}`);
  }
}
// @ts-expect-error name is required: it is never absent
const bad: Parameters<typeof http.list<Person, PersonWhere>>[1] = { where: { name: null } };
void bad;
// OliviaDB/oliviadb#352: a note has no key; the identity of a note read or inserted names it, whatever
// is inserted before it since, where a position would name another note.
for (const [db, id] of [[http, "H1"], [rows, "N1"]] as const) {
  const notes = Person.key(id).notes();
  const first = Note.twinId(await db.insert(notes, { text: "a" }));
  await db.insert(notes, { text: "b" });
  if (first === undefined) throw new Error("no twin id");
  await db.insert(notes, { text: "z" }, { position: { before: first } });
  const read = (await db.list(notes)).nodes;
  eq(read.map((n) => n.text), ["z", "a", "b"], "placed before");
  eq(Note.twinId(read[1]!), first, "the same identity");
  await db.delete(Person.key(id).note(first));
  eq((await db.list(notes)).nodes.map((n) => n.text), ["z", "b"], "deleted by identity");
}
native.close();
console.log("dsl optional: all tasks passed over HTTP and the native protocol");
