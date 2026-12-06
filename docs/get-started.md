<!-- SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial -->
# Get started

This path takes you from nothing to an application that reads and writes its data in
OliviaDB through the native client (the binary protocol, typed code generated from the
schema): run the server, connect, create a database, write its schema, connect an
application in Rust, Java, TypeScript or Python. curl shows the same steps over HTTP. An AI
agent takes the [MCP server](mcp.md) instead ([OliviaDB for AI agents](ai-agents.md)). Each step is one page; every command and
program on them runs in CI, in this order (`tools/docs-snippets.py`, groups `start` and
`app-*`; the optional step 6, `guide-memory`).

## What kind of database OliviaDB is

OliviaDB is a **hierarchical database**. You describe your data as **aggregates**: a root
record (a customer) with its children (accounts), their children (account entries), and so
on. Each aggregate is stored as **one ordered run of keys**: the customer first, then
everything under it, in the order you would walk the tree. Reading a whole customer is one
range read, not a join per table ([how OliviaDB stores data](concepts.md)).

* **Transactions.** Every write is a serializable transaction; several writes commit
  together, all or none, over any records the profile lets one transaction write: one
  aggregate record by default (one customer and everything under it), several under `txn
  scope cross` (a transfer between two customers).
* **Profiles.** Every client works under an access profile declared in the schema: which
  paths it may read or change, which fields it sees, which values are masked, which rows it
  may touch. The server enforces it on every call.
* **One schema file.** Aggregates, indexes and profiles are written in the schema language
  (`.olv`, [specification](spec/schema.md)) and given to the server.

If you know IMS: **the aggregate is the DBD, the profile is the PSB.**

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/dbd-psb.svg"

<figcaption>The DBD and the PSB beside their OliviaDB counterparts</figcaption>
</figure>


| | IMS | OliviaDB |
|---|---|---|
| The data's structure | DBD: segments, their parents, sequence fields, fields, access method, randomizer | **aggregate**: node types, their parents, keys, typed fields, `placement`, `partition`, `history` |
| A program's view | PSB: PCBs, SENSEG, SENFLD, PROCOPT | **profile**: grants per path (`get`, `list`, `insert`, `update fields(...)`, `delete`, `lookup`, `search`, `watch`), `fields(...)` and `except` per grant, `mask`, `rows ... where`, `txn scope`, `consistency` |
| Bound to | a load module (PSB name) | an identity: a service, an agent or a program (API key, token) |
| Units of work | sync points (CHKP, program end) | one transaction per call or per `POST /v1/txn` |
| Programs | COBOL, PL/I, assembler calling DL/I | applications over the network API or the native protocol; DL/I programs too (below) |

Existing IMS programs keep calling DL/I: `liboliviadb_dli` takes `CBLTDLI` calls against
OliviaDB databases ([migrate from the mainframe](guide-mainframe.md)).

### What OliviaDB gives AI agents

The same server is also a memory and a data source for AI agents, with nothing to install
([AI agents](ai-agents.md) has the overview):

* **Agent memory.** An agent remembers what was said (episodes) and the facts it took from it,
  and recalls, for a question, the best of it within a token budget. Corrections keep their
  history; it can answer as memory knew things on an earlier date; one person can be erased
  completely, confirmed by a second administrator ([Agent memory](agent-memory.md)).
* **MCP.** Agents connect with the Model Context Protocol at `POST /mcp` and get the memory
  tools their key allows ([MCP server](mcp.md)); framework adapters plug it into LangGraph,
  LlamaIndex, CrewAI, the AI SDK, Spring AI and others.
* **Profiles for agents.** A profile `for agent` limits what an agent reads in your
  aggregates, as for any service, and IMS data can be served to agents through agent PSBs
  (Enterprise, [Agent data access](agent-data.md)).

## Step 0: give your coding agent the OliviaDB skills

Most code is written through a coding agent today. OliviaDB ships three skills for them:
**oliviadb-develop** (run the server, model aggregates, write schemas and profiles, use the
clients and transactions, SQL, facades, limits, test), **oliviadb-migrate** (move a relational
schema or an IMS/DL/I application) and **oliviadb-operate** (run it in production: the image,
backups, upgrades, rotation, monitoring, limits, high availability). Install all three into
Claude Code with one command:

```sh
mkdir -p ~/.claude/skills && curl -fsSL https://github.com/OliviaDB/oliviadb/archive/refs/heads/main.tar.gz | tar -xz -C ~/.claude/skills --strip-components=2 oliviadb-main/skills
```

For other agents (Codex, Cursor, Gemini CLI, ...), and for a project-level installation:
[skills for coding agents](skills.md). Then ask, for instance:

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, run an OliviaDB server locally with a bank schema
    (customers, accounts, entries) and write a Python program that posts an entry to an
    account and updates its balance in one transaction.
    ```

Each page below says what to ask at that step, and shows the commands the agent will run,
so you can check its work.

## The path

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/get-started-flow.svg"

<figcaption>The Get started path; step 6 is optional</figcaption>
</figure>

Each step says what it does, how to do it by hand (every command, file and program), and
what to ask your coding agent.

1. [Run the server](run.md): the container image, the release binaries, or from source.
2. [Connect](connect.md): the API key, a first call with the native client, health checks and
   HTTP with curl, the console.
3. [Databases and tenants](databases.md): what a database is in OliviaDB and how to create one.
4. [Write a schema](schemas.md): aggregates, an index, a profile; deploy it; change it later.
5. [Connect an application](applications.md): Rust, Java, TypeScript and Python, reading a
   tree, writing, a transaction; typed clients.
6. Optional: [give your agents memory](agent-memory.md#start-remember-recall-correct-ask-the-past-forget):
   remember, recall, correct, ask the past, erase a person; curl, Python, TypeScript and MCP.

Then: the [guides](guide-bank.md) (a banking application end to end, migrating from a
relational database or from the mainframe), the [platforms and languages](platforms.md)
OliviaDB runs on, and the [protocols](protocols.md) it speaks.
