<!-- SPDX-License-Identifier: Apache-2.0 -->
# Skills for coding agents

For a step-by-step walkthrough from installing these skills and connecting MCP to a generated
typed client and a passing live-server test, see
[Runbook: Build with a coding agent](guide-coding-agent.md).

OliviaDB ships three skills, in the repository's `skills/` directory:

| Skill | For |
|---|---|
| [`oliviadb-develop`](https://github.com/OliviaDB/oliviadb/blob/main/skills/oliviadb-develop/SKILL.md) | running a server (container or binaries), connecting, databases and tenants, writing and changing `.olv` schemas and profiles, application code in Rust, Java, TypeScript and Python (tree reads, writes, transactions, lookups, idempotency, errors), Spring Boot applications, typed clients, agent memory, limits and the security defaults, SQL, the Redis and Mem0-compatible interfaces, editor support, tests against a live server |
| [`oliviadb-migrate`](https://github.com/OliviaDB/oliviadb/blob/main/skills/oliviadb-migrate/SKILL.md) | moving a relational schema and its data (modelling tables as aggregates, loading, rewriting queries) and IMS DL/I applications (DBDs and PSBs, unloads, COBOL programs built with `oliviadb-cobc` as executables or modules run by `oliviadb-dlirun` (`CALL 'CBLTDLI'` or `EXEC DLI`), in process or through a server, HDAM randomizers, multiple positioning, program isolation, copybook field names in HTTP, SQL and MCP, SQL writes as DL/I calls, the coverage check) |
| [`oliviadb-operate`](https://github.com/OliviaDB/oliviadb/blob/main/skills/oliviadb-operate/SKILL.md) | running it in production: the hardened image and every variable, backup and restore, upgrades, key and certificate rotation, monitoring and the audit log, write freeze, limits and sizing, the SQL projection server, the Enterprise HA pair |

Each is a `SKILL.md` file: a short description an agent uses to decide when it applies, then
the instructions, commands and code it follows. They are kept short on purpose (about 300 lines for
develop, 200 each for migrate and operate: decision rules, exact commands and pitfalls, with links
to these pages for the rest) and are reviewed against every release's changelog; `tools/check_skills.py`
fails a skill over its budget or one that names a command, flag, MCP tool, configuration key or
variable that does not exist. They carry what the [Get started](get-started.md)
path and the [guides](guide-bank.md) teach, in the form an agent works from.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/skills.svg"

<figcaption>What a skill gives a coding agent, and what you check</figcaption>
</figure>

## Which skill covers which page

A skill carries the commands and rules; the pages hold the detail. When an agent needs more
than its skill says, these are the pages to read:

| Topic | Skill | Pages |
|---|---|---|
| Agent proposals (propose grants, approval) | develop | [Proposals](proposals.md), [schema language](schema-language.md) |
| Run a server, connect, databases, schemas | develop | [Get started](get-started.md), [run](run.md), [connect](connect.md), [databases](databases.md), [schemas](schemas.md), [schema language](schema-language.md) |
| Application code, typed clients, transactions | develop | [client libraries](sdks.md), [typed clients](typed-clients.md), [network API](network-api.md), [HTTP API by example](http-examples.md), [a banking application](guide-bank.md) |
| Limits, paging, 429/503/413 | develop, operate | [limits](limits.md), [server limits](spec/server-limits.md) |
| Agent memory, agent state, security defaults | develop | [agent memory](agent-memory.md), [MCP server](mcp.md), [network API](network-api.md#authentication) |
| External and built-in models, reindex | develop, operate | [models](models.md) |
| SQL over the store (DBD/PSB-described or schema-described data) | develop, operate | [SQL projection](sql.md) |
| SQL writes as DL/I calls (test data, corrections, migration checks): when to use them, the switch and the rights | migrate, operate | [writes as DL/I calls](sql.md#writes-as-dli-calls) |
| Redis and Mem0-compatible interfaces | develop | [protocol facades](facades.md), [network API](network-api.md) |
| Editor support (`.olv`) | develop | [editor support](editors.md) |
| From a relational database | migrate | [migrate from a relational database](guide-relational.md) |
| From IMS DL/I | migrate | [migrate from the mainframe](guide-mainframe.md), [Start: a COBOL DL/I program](dli-quickstart.md), [status code coverage](dli-coverage.md), [embedding the DL/I layer](integration.md) |
| The image, variables, hardening, upgrades | operate | [the container image](docker.md), [operate](operate.md) |
| Backups, rotation, monitoring, audit, freeze | operate | [operations](operations.md) |
| High availability (Enterprise) | operate | [high availability](ha.md) |

## Claude Code

Claude Code loads skills from `~/.claude/skills/<name>/SKILL.md` (for you, in every project)
and from `.claude/skills/<name>/SKILL.md` in a project (for everyone working on it).

For you:

```sh
mkdir -p ~/.claude/skills && curl -fsSL https://github.com/OliviaDB/oliviadb/archive/refs/tags/v0.7.1.tar.gz | tar -xz -C ~/.claude/skills --strip-components=2 oliviadb-0.7.1/skills
```

For a project (commit the files, so the whole team and CI agents have them):

```sh
mkdir -p .claude/skills && curl -fsSL https://github.com/OliviaDB/oliviadb/archive/refs/tags/v0.7.1.tar.gz | tar -xz -C .claude/skills --strip-components=2 oliviadb-0.7.1/skills
```

Run the same command again to update them. Claude Code picks a skill by its description when a
task matches ("write an OliviaDB schema for ...", "migrate this DDL to OliviaDB"); you can
also name it: *"Using the oliviadb-develop skill, ..."*.

## Other coding agents

Agents that read `AGENTS.md` (Codex, Cursor, Gemini CLI, Jules, Aider and others) take
instructions from that file at the project's root. Put the skills next to it and point to
them:

```sh
mkdir -p docs/agents && curl -fsSL https://github.com/OliviaDB/oliviadb/archive/refs/tags/v0.7.1.tar.gz | tar -xz -C docs/agents --strip-components=2 oliviadb-0.7.1/skills
cat >> AGENTS.md <<'EOF'

## OliviaDB
This project uses OliviaDB. Before working on its schema (`*.olv`), its data access code or a
migration to it, read and follow docs/agents/oliviadb-develop/SKILL.md; for migrations also
docs/agents/oliviadb-migrate/SKILL.md; for deploying and running it,
docs/agents/oliviadb-operate/SKILL.md.
EOF
```

## What to ask

Every Get started page ends with the request for its step. A few more:

To check that the skills are installed and picked up, ask for something small whose result
you can see:

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, start a local OliviaDB server, write a schema with one
    aggregate Note (key id, a title) and a profile for our service app, check it with
    oliviadb schema check and oliviadb profile check, deploy it, and show me one note written
    and read back with curl.
    ```


* *Using the oliviadb-develop skill, add an index on the customer's tax id to bank.olv, plan
  it against the deployed schema, deploy it, and add a lookup to our service with a test.*
* *Using the oliviadb-develop skill, give the support agent a profile that sees only its
  branch's customers with the tax id masked, and test that it cannot write.*
* *Using the oliviadb-operate skill, write a nightly backup job for our OliviaDB server with
  a restore test that reads a known record back, and alert on /readyz and write freezes.*
* *Using the oliviadb-migrate skill, propose aggregates for the tables in db/schema.sql and
  explain each boundary by the transactions in src/.*
* *Using the oliviadb-migrate skill, seed the test cases of our migration check with SQL
  INSERT statements on the IMS data (writes as DL/I calls, on a test server only), run the batch
  programs, and compare their reports with the expected ones.*
* *Using the oliviadb-migrate skill, run the COBOL batch program PAYROLL against OliviaDB with
  the DBDs in ims/lib and the unload in ims/unload, and compare its report with the
  mainframe's.*

Review what the agent produces as you would a colleague's change: the schema plan's output,
the profile check, and tests that compare with an outside reference (the source database, the
mainframe's report), not with OliviaDB's own output.
