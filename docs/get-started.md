<!-- SPDX-License-Identifier: Apache-2.0 -->
# Get started

There are two ways in. **The short one**: [your first write](first-write.md) takes a server, a
schema of one record type and two `curl` calls, with four ideas to hold (a server, a schema, a
key, an access profile). **The full path** below takes you on from there to an application
that reads and writes its data in OliviaDB through the native client (the binary protocol,
typed code generated from the schema) in Rust, Java, TypeScript or Python, with tenants, an
index and a schema change. An AI agent takes the [MCP server](mcp.md) instead ([OliviaDB for AI
agents](ai-agents.md)); [what kind of database](#what-kind-of-database-oliviadb-is) this is comes after the path. Each step is one page; every command and program on them runs in CI,
in this order (`tools/docs-snippets.py`, groups `guide-first`, `start` and `app-*`; the optional
step 6, `guide-memory`).

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/first-write.svg"

<figcaption>The shortest path to a first write; the full path below continues from it</figcaption>
</figure>

## The path

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/get-started-flow.svg"

<figcaption>The Get started path; step 6 is optional</figcaption>
</figure>

Each step says what it does, how to do it by hand (every command, file and program), and
what to ask your coding agent (to install the OliviaDB skills for it first, see the
[optional step 0](#step-0-give-your-coding-agent-the-oliviadb-skills) at the end).

1. [Run the server](run.md): the container image, the release binaries (or `brew install oliviadb`), or from source.
2. [Connect](connect.md): the API key, a first call with the native client, health checks and
   HTTP with curl, the console.
3. [Databases and tenants](databases.md): what a database is in OliviaDB and how to create one.
4. [Write a schema](schemas.md): aggregates, an index, a profile; deploy it; change it later.
5. [Connect an application](applications.md): Rust, Java, TypeScript and Python, reading a
   tree, writing, a transaction; typed clients. Where your application owns the data, you can
   work with [your own classes](sdk2/index.md) instead.
6. Optional: [give your agents memory](agent-memory.md#start-remember-recall-correct-ask-the-past-forget):
   remember, recall, correct, ask the past, erase a person; curl, Python, TypeScript and MCP.

One default to know before you measure anything over HTTP: a caller is limited to 10,000
requests a second per API key (20,000 per client address), logged when the server starts; past
it the answer is 429 with `retry-after-ms`. The native protocol has no per-caller rate. Set
`http_limits` to 0 for a benchmark or an internal service ([limits](limits.md)).

Then: the [guides](guide-bank.md) (a banking application end to end, migrating from a
relational database or from the mainframe), the [platforms and languages](platforms.md)
OliviaDB runs on, and the [protocols](protocols.md) it speaks.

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
* **Access profiles.** Every client works under an access profile declared in the schema: which
  paths it may read or change, which fields it sees, which values are masked, which rows it
  may touch. The server enforces it on every call.
* **One schema file.** Aggregates, indexes and profiles are written in the schema language
  (`.olv`, [specification](spec/schema.md)) and given to the server.

Words that look alike are listed in the [glossary](glossary.md); how a key, a principal and an
access profile fit together is on [Identity and access](identity-access.md). If you come from
IMS, [the mapping of DBD and PSB](ims-mapping.md) is on its own page. AI agents get memory and a
data source from the same server ([OliviaDB for AI agents](ai-agents.md)).

## Step 0: give your coding agent the OliviaDB skills

This step is optional and you can do it at any point. Most code is written through a coding agent today, and OliviaDB ships three skills for them:
**oliviadb-develop** (run the server, model aggregates, write schemas and profiles, use the
clients and transactions, SQL, facades, limits, test), **oliviadb-migrate** (move a relational
schema or an IMS/DL/I application) and **oliviadb-operate** (run it in production: the image,
backups, upgrades, rotation, monitoring, limits, high availability). Install all three into
Claude Code with one command:

```sh
mkdir -p ~/.claude/skills && curl -fsSL https://github.com/OliviaDB/oliviadb/archive/refs/tags/v0.7.1.tar.gz | tar -xz -C ~/.claude/skills --strip-components=2 oliviadb-0.7.1/skills
```

For other agents (Codex, Cursor, Gemini CLI, ...), and for a project-level installation:
[skills for coding agents](skills.md). Then ask, for instance:

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, run an OliviaDB server locally with a bank schema
    (customers, accounts, entries) and write a Python program that posts an entry to an
    account and updates its balance in one transaction.
    ```

Each step above says what to ask at that point, and shows the commands the agent will run,
so you can check its work.
