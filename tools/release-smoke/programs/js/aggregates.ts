// SPDX-License-Identifier: Apache-2.0
// Release smoke: the npm client @olivia-db/client against a running server with bank.olv.
// The same checks as programs/python/aggregates.py (expected results from the Get started
// pages and the spec's network API).
import { OliviaDbClient, OliviaDbError } from "@olivia-db/client";
import { NativeClient, type Rows } from "@olivia-db/client/native";

const env = process.env;
const need = (k: string): string => {
  const v = env[k];
  if (v === undefined) throw new Error(`${k} is not set`);
  return v;
};
const ID = need("SMOKE_ID") + "JS";
const A = `${ID}-A`;
const B = `${ID}-B`;
const C = `Customer/${ID}`;

function check(cond: boolean, what: string): void {
  if (!cond) {
    console.log(`FAIL js: ${what}`);
    process.exit(1);
  }
  console.log(`ok   js: ${what}`);
}

// (status, body): a refusal may be raised as OliviaDbError, which carries the status.
async function call(p: Promise<[number, unknown]>): Promise<[number, unknown]> {
  try {
    return await p;
  } catch (e) {
    if (e instanceof OliviaDbError) return [e.status, e.problem];
    throw e;
  }
}

const db = await NativeClient.connectTls(need("OLIVIADB_NATIVE_HOST"), Number(need("OLIVIADB_NATIVE_PORT")), "token",
  need("OLIVIADB_KEY"), { caFile: need("OLIVIADB_CA_FILE") });

async function bal(acct: string): Promise<unknown> {
  const n = (await db.get(`${C}/Account/${acct}`)).nodes()[0];
  const f = n?.desc.field("balance");
  return n && f ? n.json(f) : undefined;
}

let [st] = await call(db.write("POST", C, { fields: { name: "Grace Hopper", branch: "B1" } }));
check(st === 201, `insert customer -> 201 (${st})`);
for (const a of [A, B]) {
  [st] = await call(db.write("POST", `${C}/Account/${a}`, { fields: { currency: "EUR", balance: "100.00", status: "open" } }));
  check(st === 201, `insert account ${a} -> 201 (${st})`);
}
[st] = await call(db.write("POST", C, { fields: { name: "again", branch: "B1" } }));
check(st === 409, `insert existing customer -> 409 (${st})`);

const types = (await db.get(C, { tree: "true" })).nodes().map((n) => n.desc.typeName);
check(JSON.stringify(types) === '["Customer","Account","Account"]', `tree read ${types}`);

const p1: Rows = await db.get(`${C}/Account`, { limit: "1" });
const k1 = p1.nodes().map((n) => n.segment());
check(k1.join() === A && p1.next !== undefined && p1.next !== null, `list page 1 ${k1} next=${p1.next}`);
const p2 = await db.get(`${C}/Account`, { limit: "1", after: String(p1.next) });
const k2 = p2.nodes().map((n) => n.segment());
check(k2.join() === B, `list page 2 ${k2} next=${p2.next}`);
// spec native-protocol.md, rows: `next` is present on a full page; the end is a page that is not full.
if (p2.next) {
  const p3 = await db.get(`${C}/Account`, { limit: "1", after: String(p2.next) });
  check(p3.nodes().length === 0 && (p3.next === undefined || p3.next === null), "list page 3 empty, no next");
}

const hits = (await db.lookup("account_by_number", { key: B })).nodes();
check(hits.length === 1 && hits[0]!.desc.typeName === "Customer" && hits[0]!.segment() === ID,
  `lookup account_by_number ${B} -> customer ${hits.map((h) => h.segment())}`);

[st] = await call(db.write("PATCH", `${C}/Account/${A}`, { fields: { balance: "90.00" } }));
check(st === 200 && (await bal(A)) === "90.00", `update balance -> 90.00 (${st})`);

[st] = await call(db.txn({ ops: [
  { op: "insert", path: `${C}/Account/${A}/Entry/2026-12-01T10:00:00Z,1`, fields: { amount: "-12.50", memo: "beans" } },
  { op: "update", path: `${C}/Account/${A}`, add: { balance: "-12.50" } },
] }));
check(st === 200 && (await bal(A)) === "77.50", `transaction -> 200, balance 77.50 (${st})`);
[st] = await call(db.txn({ ops: [
  { op: "update", path: `${C}/Account/${A}`, add: { balance: "-1.00" } },
  { op: "insert", path: `${C}/Account/${B}`, fields: { currency: "EUR", balance: "1.00", status: "open" } },
] }));
check(st === 409 && (await bal(A)) === "77.50", `failing transaction -> 409, nothing applied (${st})`);

[st] = await call(db.write("DELETE", C, {}));
check(st === 403, `delete (not granted) -> 403 (${st})`);
[st] = await call(db.write("PATCH", `${C}/Account/${A}`, { fields: { currency: "USD" } }));
check(st === 403, `update of a field not granted -> 403 (${st})`);
try {
  await db.get("Customer/NO-SUCH-ONE");
  check(false, "get of a missing node raises");
} catch (e) {
  check(e instanceof OliviaDbError && e.status === 404, `get of a missing node -> 404 (${String(e)})`);
}
db.close();

const http = new OliviaDbClient({ baseUrl: need("OLIVIADB_URL"), apiKey: need("OLIVIADB_KEY") });
await http.remember({ thread: `${ID}-t`, step_id: `${ID}-1`, text: "Ann works at Acme.",
  facts: [{ entity: `Ann${ID}`, attr: "employer", value: "Acme" }] });
const pack = await http.recall({ query: `Where does Ann${ID} work?`, budget: 300 });
check(pack.text.includes("Acme"), "memory remember/recall over HTTP");
console.log("PASS js");
