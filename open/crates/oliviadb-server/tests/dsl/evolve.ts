// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
// Code generated from the next version of bank.olv (Account with field 4 `memo`) against the
// server restarted with that version, whose accounts C1/A1 and C1/A2 were written under the
// older one: read by field number, the new field with its declared default (an empty string);
// an update writes the node back in the generated layout. The same as evolve.rs.
import { Account, Customer, Db, Path } from "./bank_next.ts";
import { OliviaDbClient } from "@olivia-db/client";
import { NativeClient } from "@olivia-db/client/native";

declare const process: { env: Record<string, string | undefined> };

function eq(a: unknown, b: unknown, what: string): void {
  if (JSON.stringify(a) !== JSON.stringify(b)) throw new Error(`${what}: ${JSON.stringify(a)} != ${JSON.stringify(b)}`);
}

const layout = async (db: Db, n: string) =>
  (await db.getUntyped(Path.root("Customer").key("C1").child("Account").key(n))).layout;

const key = process.env.OLIVIADB_KEY!;
const [host, port] = process.env.OLIVIADB_NATIVE_ADDR!.split(":");
const native = await NativeClient.connectTcp(host, Number(port), "token", key);
const http = new Db(new OliviaDbClient({ baseUrl: process.env.OLIVIADB_URL!, apiKey: key }));
const rows = new Db(native);
try {
  if ((await layout(http, "A1")) === Account.type.layout) throw new Error("A1 is stored with the older layout");
  for (const db of [http, rows]) {
    const a = await db.get(Customer.key("C1").account("A1"));
    eq([a.number, a.balance.toString(), a.status, a.memo], ["A1", "100.00", "open", ""], "A1");
    const c = await db.get(Customer.key("C1"), { tree: true });
    eq((c.accounts ?? []).map((x) => [x.number, x.memo]), [["A1", ""], ["A2", ""]], "tree");
  }
  // updateChecked over HTTP: read by the older layout, written back in the generated one.
  await http.txn(async (t) => {
    await t.updateChecked(Customer.key("C1").account("A1"), (a) => {
      a.memo = "moved";
    });
  });
  eq(await layout(http, "A1"), Account.type.layout, "A1 written back");
  // A patch over the native protocol, the same.
  await rows.update(Customer.key("C1").account("A2"), { set: { memo: "n2" } });
  eq(await layout(rows, "A2"), Account.type.layout, "A2 written back");
  for (const db of [http, rows]) {
    const c = await db.get(Customer.key("C1"), { tree: true });
    eq((c.accounts ?? []).map((x) => [x.number, x.balance.toString(), x.memo]), [["A1", "100.00", "moved"], ["A2", "0.00", "n2"]], "after");
  }
  console.log("dsl evolve.ts: older versions read by field number, written back in the generated layout");
} finally {
  native.close();
}
