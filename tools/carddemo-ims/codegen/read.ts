// SPDX-License-Identifier: Apache-2.0
// CardDemo's authorization database read with the code `oliviadb codegen typescript` wrote from
// its DBDs, PSBs and copybooks. usage: read.js STORE LIBRARY
import { Library } from "@olivia-db/dli";
import { Pautbunl, Runtime, dbpautp0 } from "./auth_dli/index.js";

interface Layout {
  readonly segment: string;
  readonly fields: readonly { readonly attr: string; readonly name: string }[];
}

function line(layout: Layout, account: number, record: object): void {
  const values = record as Record<string, unknown>;
  const fields = layout.fields.map((f) => {
    const v = values[f.attr];
    return `${f.name}=${v instanceof Uint8Array ? Buffer.from(v).toString("hex").toUpperCase() : String(v)}`;
  });
  console.log([layout.segment, String(account), ...fields].join("|"));
}

const [, , store, library] = process.argv;
const system = await Library.load().open(store!);
await system.loadLibrary(library!);
await Pautbunl.schedule(
  system,
  async (db) => {
    for (let account = 1; account <= 22; account++) {
      const summary = await db.pautsum0.get(account);
      if (!summary) continue;
      line(dbpautp0.Pautsum0, account, summary);
      for (const detail of await db.pautdtl1.list(account)) line(dbpautp0.Pautdtl1, account, detail);
    }
    try {
      await db.pautsum0.list();
    } catch (e) {
      console.log(`list: ${(e as Error).name}: ${(e as Error).message}`);
    }
  },
  { runtime: Runtime.ASCII_BE },
);
await system.close();
