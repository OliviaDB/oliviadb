---
description: "Mastra with OliviaDB: how to install the adapter, what it keeps and how users and sessions are kept apart."
---
<!-- SPDX-License-Identifier: Apache-2.0 -->
# Mastra

Part of the [framework adapters](../framework-adapters.md). How a framework's user, session or thread
argument separates data: [Users and tenants](../framework-adapters.md#users).

## Install and use

```sh
npm install @olivia-db/mastra @olivia-db/client @mastra/core @mastra/memory
```

`OliviaDBMemoryStorage` is the memory domain of a Mastra storage: threads, messages, resources
and working memory. `@mastra/core` (`>=1.87.0 <2`) and `@mastra/memory` (`>=1.42.0 <2`) are peer dependencies, tested
with their lowest and with 1.91.0 and 1.45.0: the application's copy is the one used, so the
storage type matches (with 0.5.5, which pinned them, npm kept two copies and TypeScript refused
to pass the storage between them). Give the same `memory` to a Mastra `Agent`;
the example drives `Memory` directly, so it needs no model (`node mastra.mts`).

<!-- test: adapters-js/91-mastra.ts -->
```ts
import { randomUUID } from "node:crypto";
import { OliviaDbClient } from "@olivia-db/client";
import { OliviaDBMemoryStorage } from "@olivia-db/mastra";
import { MastraCompositeStore } from "@mastra/core/storage";
import { Memory } from "@mastra/memory";

const client = new OliviaDbClient({
  baseUrl: process.env.OLIVIADB_URL!,
  apiKey: process.env.OLIVIADB_KEY!,
  caFile: process.env.OLIVIADB_CA_FILE,
});

function memory(): Memory {
  const storage = new MastraCompositeStore({
    id: "oliviadb",
    domains: { memory: new OliviaDBMemoryStorage(client, ["mastra", "docs"]) },
  });
  return new Memory({ storage, options: { lastMessages: 10 } });
}

const thread = await memory().createThread({ resourceId: "user-1", title: "Support" });
await memory().saveMessages({
  messages: [
    {
      id: randomUUID(), // message ids are global in Mastra: a fixed id moves the message to the newest thread
      threadId: thread.id,
      resourceId: "user-1",
      role: "user",
      createdAt: new Date(),
      content: { format: 2, parts: [{ type: "text", text: "My order 1234 is late." }] },
    },
  ],
});
// Another Memory (another process would do) over the same OliviaDB reads the thread back.
const { messages } = await memory().recall({ threadId: thread.id });
console.log(messages.length, messages[0]?.content.parts);
```

It prints:

<!-- test: adapters-js/91-mastra.ts.out -->
```text
1 [ { type: 'text', text: 'My order 1234 is late.' } ]
```

## What is stored

Threads, messages, resources and working memory in state under the `root` you pass
  (`["mastra", "docs"]`).

* **Pending signals:** `enqueuePendingSignal`, `claimPendingSignals`, `listPendingSignals`,
  `cancelPendingSignals`, `setSignalRun`, `getSignalRun`, `closeSignalRun` and
  `releaseQueuedRows` keep Mastra's pending signals in OliviaDB with the other rows, under the same
  `root`, so they survive a restart and are seen by every process over the same root. They are safe with one
  storage object in a process (Mastra's conformance suite for pending signals passes with one object). Across
  storage objects over one root, as with two processes, one case is not: a claim that races with `closeSignalRun`
  from the other can leave signals claimed by a closed run, which are then no longer pending and are lost
  (OliviaDB/oliviadb#405, follow-up comment). Until that is fixed, claim and close the signals of one run from one process.

## Options

`new OliviaDBMemoryStorage(client, root)`

| Option | Default | Effect |
|---|---|---|
| `client` | required | An `OliviaDbClient` |
| `root` | `["mastra", "memory"]` | Namespace of the storage; give each tenant or user its own |

## Errors

The server's refusals reach you as the client's errors (`OliviaDbError` and its subclasses: an
authentication failure, a profile that does not allow the namespace, a request over the size limit,
a server that is not available, a write whose outcome is unknown). The client's own settings apply to
every call of the package.

The package adds:

| Error | When |
|---|---|
| `OliviaDbConflictError` | A thread or other row was changed by another process: retry |

## Limits

* **Nesting:** a thread's `metadata` nests at most 99 levels of objects and arrays; a deeper one is refused (422), because the server's state documents nest at most 100.
* **Limits:** a concurrent change to the same thread is reported (`OliviaDbConflictError`), not
  lost; retry it. Every operation first reads **all rows of the root** (every thread, message and
  resource of every user under it) and operations of one storage object run one at a time, so the
  cost of each call grows with the size of the root: give each tenant or user its own `root`.
  A message is stored as one document whose `content` is a JSON string inside the row, so quotes
  and backslashes in it count twice or more toward the server's 1 MiB request body (measured on a
  local server with one message: about 1,048,000 plain characters are accepted, about 262,000
  `"` characters are not).
* **Not supported:** observational memory (`supportsObservationalMemory` is `false`), run fencing
  (`supportsRunFencing()` is `false`), and retention (`prune()` of a composite store with a
  `retention` setting deletes nothing in this storage).

## Versions and source

Source: [`adapters/mastra`](https://github.com/OliviaDB/oliviadb-js/tree/main/adapters/mastra).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, use OliviaDBMemoryStorage as the memory domain of our Mastra
    storage and give the resulting Memory to our agent. Test that a new process lists the same
    thread and its messages.
    ```
