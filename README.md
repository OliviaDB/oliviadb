<p align="center"><img src="docs/assets/logo.png" alt="OliviaDB" width="200"></p>

<h1 align="center">OliviaDB</h1>

<p align="center"><b>The hierarchical database that stores your business the way your app sees it.</b><br>One read per customer. Not twenty joins.</p>

<p align="center">
  <a href="https://github.com/OliviaDB/oliviadb/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/OliviaDB/oliviadb/actions/workflows/ci.yml/badge.svg"></a>
  <a href="https://github.com/OliviaDB/oliviadb/releases"><img alt="Release" src="https://img.shields.io/github/v/release/OliviaDB/oliviadb?include_prereleases&sort=semver"></a>
  <a href="LICENSE"><img alt="Licence: Apache-2.0" src="https://img.shields.io/badge/licence-Apache--2.0-blue"></a>
  <a href="https://docs.olivia-db.com/"><img alt="Docs" src="https://img.shields.io/badge/docs-docs.olivia--db.com-informational"></a>
  <img alt="MSRV 1.99" src="https://img.shields.io/badge/MSRV-1.99-orange">
</p>

<p align="center">
  <a href="https://olivia-db.com/">Website</a> ·
  <a href="https://docs.olivia-db.com/">Docs</a> ·
  <a href="CHANGELOG.md">Changelog</a> ·
  <a href="SECURITY.md">Security</a> ·
  <a href="CONTRIBUTING.md">Contributing</a>
</p>

OliviaDB keeps each customer, order or policy on disk as one tree: the record, then its
children, then theirs, as one ordered run of keys. Your application reads a whole customer in
one call, changes it in serializable transactions, and its AI agents use the same data under
field-level grants. Programs written for IMS DL/I run against it unchanged.

* **One read per aggregate.** A customer with its accounts, cards and their latest
  transactions is one key range: read over the native protocol at 1.78 times PostgreSQL's
  throughput (operations per second, 16 clients, 10,000 customers, both in containers with TLS
  and durability on; measured 2026-12-08; [selected workloads, method and raw records](docs/performance.md)).
* **DL/I in the program's own process.** A DL/I program with `liboliviadb_dli` runs a GU by key 22 to 28 times and a batch update 13 to 15 times as fast as through a DL/I-to-JDBC adapter on PostgreSQL (1 program, 50,000 customers; conditions in [the evidence page](docs/performance.md)).
* **ACID.** Every write is a serializable transaction; several writes commit all or none.
* **Your schema is the model.** Aggregates, indexes and access profiles live in one `.olv`
  file; clients for Rust, Java, TypeScript and Python read typed trees. Java transactions can
  check values and use the result of an atomic add as a later insert key. Java models
  expose nullable read components with JSpecify. Generated Java
  builders let you name fields on insert; see [typed clients](docs/typed-clients.md).
* **Safe for AI agents.** Profiles give each agent the fields and rows it may see, with masks,
  enforced by the server; agent memory and an MCP server are built in.
* **Bring the mainframe along.** The aggregate is the DBD, the profile is the PSB: COBOL
  programs calling `CBLTDLI` run in process or through one server.
* **One node today; distributed in development for Enterprise.** The single-node engine is
  Apache-2.0; a standby (high availability) is OliviaDB Enterprise. Distributed
  (scale-out across nodes, ACID across ranges, failover) is in development for OliviaDB
  Enterprise ([multi-Raft plan](docs/multi-raft.md)).

## Quick start

```sh
docker run -d --name oliviadb -p 8443:8443 -p 7655:7655 \
  -e OLIVIADB_NATIVE=1 -e OLIVIADB_PRINCIPAL=app -e OLIVIADB_TENANT=acme \
  -v oliviadb-data:/data ghcr.io/oliviadb/oliviadb:0.6
docker exec oliviadb cat /data/api-key > api-key        # the generated API key
docker cp oliviadb:/data/tls/server.pem server.pem       # its certificate, to trust it
```

On macOS or Linux without Docker: `brew tap oliviadb/tap && brew install oliviadb` installs the
binaries ([Run the server](https://docs.olivia-db.com/latest/run/)).

Then follow [Get started](https://docs.olivia-db.com/latest/get-started/): connect, create a
database, write a schema, and connect an application in your language.

**With a coding agent.** Install the OliviaDB skills (oliviadb-develop, oliviadb-migrate,
oliviadb-operate) into Claude Code and ask it to build, migrate or operate; other agents read the same files through `AGENTS.md`
([skills](https://docs.olivia-db.com/latest/skills/)):

```sh
mkdir -p ~/.claude/skills && curl -fsSL https://github.com/OliviaDB/oliviadb/archive/refs/heads/main.tar.gz | tar -xz -C ~/.claude/skills --strip-components=2 oliviadb-main/skills
```

From source: `cargo build --release` (the `oliviadb` command, `oliviadb-server`,
`liboliviadb_dli`). Supported platforms and languages:
[platforms](https://docs.olivia-db.com/latest/platforms/).

Ways in ([protocols](https://docs.olivia-db.com/latest/protocols/)), in this order: the
**native protocol** through the typed clients, for services, and **MCP**, for AI agents (agent
memory and state through it), both recommended by default; **DL/I** for programs written for
IMS; **SQL** (the PostgreSQL protocol) and the **HTTP API**; the Redis facade and the
Mem0-compatible routes.

## MCP server

OliviaDB has an MCP server: agents remember, recall and correct facts with it and, on
`oliviadb-server`, read the data their access profile allows. It runs over stdio
(`oliviadb-mcp`, for one agent on one machine) or over HTTP (`POST /mcp` on
`oliviadb-server`, for many callers). How to start each: [MCP server](https://docs.olivia-db.com/latest/mcp/).

[![OliviaDB on Glama](https://glama.ai/mcp/servers/OliviaDB/oliviadb/badges/score.svg)](https://glama.ai/mcp/servers/OliviaDB/oliviadb)

The [listing on Glama](https://glama.ai/mcp/servers/OliviaDB/oliviadb) shows the server's tools
and its quality score.

## Layout and licences

| directory | what | licence |
|-----------|------|---------|
| `open/crates/oliviadb-core` | engine: path keys, LSM (WAL, tables, manifest, compaction), MVCC, units of work, file-system boundary | Apache-2.0 |
| `open/crates/oliviadb-sim` | deterministic simulator: seeded workloads, crashes, storage faults, model checks | Apache-2.0 |
| `spec/` | open formats: path keys, storage files, the network API (OpenAPI) | Apache-2.0 |
| (other repositories) | clients of the network API and framework adapters: `oliviadb-java` (also the DL/I API for Java), `oliviadb-python`, `oliviadb-js`, `oliviadb-rust`; specifications: `oliviadb-spec` | Apache-2.0 |
| `open/crates/oliviadb-server` | network API: agent memory over HTTPS (REST/JSON, SSE), OAuth 2.1 tokens or API keys | Apache-2.0 |
| `open/crates/oliviadb-dli` (package `oliviadb-engine-dli`) | DL/I (full function): DBDGEN/PSBGEN import, calls, PCB, SSA, status codes, randomizers; extension points for Fast Path and HALDB | Apache-2.0 |
| `open/crates/oliviadb-dli-ffi`, `open/crates/oliviadb-dli-lib`, `open/crates/oliviadb-dli-jni` | `liboliviadb_dli` (built by `oliviadb-dli-lib`): CBLTDLI, PLITDLI, AIBTDLI, CEETDLI, ASMTDLI with a C ABI; its JNI binding | Apache-2.0 |
| `open/crates/oliviadb-dli-view` | DL/I data views: agent PSBs, catalog, copybook layouts, replica reads | Apache-2.0 |
| `open/crates/oliviadb-dli-serve` | the DL/I engine of a server: programs of many clients on one DL/I system, waits, deadlocks, units of work | Apache-2.0 |
| `open/crates/oliviadb-sql` | SQL projection over the PostgreSQL wire protocol | Apache-2.0 |
| `open/crates/oliviadb-lsp` | `oliviadb-lsp`, the language server of `.olv` schemas (an editor's LSP client starts it; `docs/editors.md`) | Apache-2.0 |
| `open/crates/oliviadb-ops` | the `oliviadb` command: check, backup/restore, extract/load, stats, freeze, demo, the DL/I server | Apache-2.0 |
| `open/crates/oliviadb-shm` | the shared-memory call slot of the DL/I server's local call path | Apache-2.0 |
| (repository `oliviadb-enterprise`) | Fast Path and HALDB (`oliviadb-dli-fp`), IMS log capture and IMS unload readers (`oliviadb-dli-capture`, `oliviadb-dli-migrate`, `oliviadb-migrate`), `liboliviadb_dli_enterprise` and its JNI binding, the IMS agent replica (`oliviadb-agent`, `oliviadb-agent-server`), high availability (`oliviadb-ha`), the enterprise Docker image | proprietary |

The open core is licensed under the Apache License 2.0 ([`LICENSE`](LICENSE), [`NOTICE`](NOTICE)); OliviaDB Enterprise is a separate commercial product. What is in each: [`docs/licensing.md`](docs/licensing.md). The name is covered by [`TRADEMARKS.md`](TRADEMARKS.md); contributions by [`CLA.md`](CLA.md).

## Build and test

```sh
cargo build --release
cargo test --workspace                       # unit, integration, simulator seeds, C ABI
cargo run --release -p oliviadb-sim -- --seeds 2000   # longer simulator run
```

### DL/I rules

Every comment that states a DL/I rule cites the public manual and section that give it;
`python3 tools/dli-citations.py` (run by `cargo test -p oliviadb-engine-dli`) fails on one that does not,
unless `tools/dli-citations-allow.txt` lists it as having no manual source yet (OliviaDB's
own choice where the manuals are silent).

### Benchmarks

```sh
cargo bench -p oliviadb-engine-dli --bench dli               # DL/I call latency, synthetic bank database
OLIVIADB_RANGES=4000 cargo bench -p oliviadb-core --bench lsm_memory   # many LSM trees on one node
```

## Documents

* [`docs/status.md`](docs/status.md): what works, measured numbers, what is open.
* [`docs/docker.md`](docs/docker.md): getting started: the all-in-one image, the web console, the demo bank.
* [`docs/integration.md`](docs/integration.md): embedding the DL/I layer in a host runtime.
* [`docs/network-api.md`](docs/network-api.md): the network API (REST/JSON, SSE) and its authentication.
* Adapters for agent frameworks (LangGraph, OpenAI Agents SDK, ...): repositories `oliviadb-python` and `oliviadb-js` (`docs/adapters.md` there).
* [`docs/agent-data.md`](docs/agent-data.md): the replica's databases for agents (agent PSBs).
* [`docs/ha.md`](docs/ha.md): primary, warm standby and witness.
* [`docs/semantic-catalog.md`](docs/semantic-catalog.md): field meaning from COBOL sources.
* [`docs/memory-model.md`](docs/memory-model.md): memory and file cost of thousands of LSM trees per node.
* [`docs/limits.md`](docs/limits.md): limits enforced today and the ones still open.
* [`spec/`](spec/): open formats (drafts: the schema language and layout registry, typed keys).
* [`TRADEMARKS.md`](TRADEMARKS.md): use of the name (draft).
