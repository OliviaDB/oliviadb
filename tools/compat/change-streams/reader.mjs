// SPDX-License-Identifier: Apache-2.0
// As reader.py, with @olivia-db/client. CA: the PEM file (HTTP trusts NODE_EXTRA_CA_CERTS).
import { OliviaDbClient, OliviaDbError } from "@olivia-db/client";
import { NativeClient } from "@olivia-db/client/native";

const { MODE, URL: url, NATIVE, CA, KEY } = process.env;
const COUNT = Number(process.env.COUNT);

const http = () => new OliviaDbClient({ baseUrl: url, apiKey: KEY });
const native = () => {
  const [host, port] = NATIVE.split(":");
  return CA
    ? NativeClient.connectTls(host, Number(port), "token", KEY, { caFile: CA })
    : NativeClient.connectTcp(host, Number(port), "token", KEY);
};

async function typed(client) {
  const { Path, V } = await import("@olivia-db/client/dsl");
  const { Db2 } = await import("@olivia-db/client/v2");
  const fields = {
    label: { name: "label", conv: V.str, required: true },
    count: { name: "count", conv: V.int, required: true },
  };
  const numbered = [
    [1, "label", "string(40)"],
    [2, "count", "int32"],
  ];
  const shelf = { type: "Shelf", layout: "sha256:00", numbered, key: {}, twin: false, fields, children: {} };
  const shelves = { path: Path.root("Shelf"), watchTypes: () => ({ Shelf: ["shelf", shelf] }) };
  return new Db2(client).changes(shelves, { from: "start", buffer: 4, pollMs: 50 });
}

async function* paths() {
  if (MODE === "raw-http") {
    const s = await http().changeStream(["Shelf"], "start");
    for await (const e of s.events) yield e.data.path;
  } else if (MODE === "raw-native") {
    for await (const c of (await native()).changes(["Shelf"], "start")) yield c.toJson().path;
  } else {
    for await (const c of await typed(MODE === "typed-http" ? http() : await native())) yield c.path;
  }
}

try {
  let n = 0;
  for await (const p of paths()) {
    console.log("c", p);
    n++;
    if (n === 10) await new Promise((r) => setTimeout(r, 1500));
    if (n === COUNT) break;
  }
  console.log(n === COUNT ? "ok" : `ended after ${n}`);
} catch (e) {
  // The client's own error; anything else is a failure.
  if (!(e instanceof OliviaDbError)) throw e;
  console.log("refused:", e.name, String(e.message).replaceAll("\n", " "));
}
process.exit(0);
