// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
// Code generated from a bank.olv whose Account balance has another scale under the same field
// number (a change `schema plan` refuses) reads an account written under the schema the server
// serves: the two layouts conflict on that field, so SchemaMismatchError naming it and both
// types, never a guess. The same as mismatch.rs.
import { Customer, Db, SchemaMismatchError } from "./bank_conflict.ts";
import { OliviaDbClient } from "@olivia-db/client";
import { NativeClient } from "@olivia-db/client/native";

declare const process: { env: Record<string, string | undefined> };

const key = process.env.OLIVIADB_KEY!;
const [host, port] = process.env.OLIVIADB_NATIVE_ADDR!.split(":");
const native = await NativeClient.connectTcp(host, Number(port), "token", key);
try {
  for (const db of [new Db(new OliviaDbClient({ baseUrl: process.env.OLIVIADB_URL!, apiKey: key })), new Db(native)]) {
    try {
      await db.get(Customer.key("C1").account("A1"));
      throw new Error("expected SchemaMismatchError, the read succeeded");
    } catch (e) {
      if (!(e instanceof SchemaMismatchError)) throw e;
      for (const want of ["Customer/Account", "balance", "field 2", "decimal(18,2)", "decimal(18,3)"])
        if (!e.message.includes(want)) throw new Error(`${want} not in ${e.message}`);
    }
    // A type whose layout did not change reads as before.
    if ((await db.get(Customer.key("C1"))).name !== "Ada Lovelace") throw new Error("C1");
  }
  console.log("dsl mismatch.ts: SchemaMismatchError naming the field over HTTP and the native protocol");
} finally {
  native.close();
}
