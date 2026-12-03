<p align="center"><img src="docs/assets/logo.png" alt="OliviaDB" width="200"></p>

<h1 align="center">OliviaDB</h1>

<p align="center">A hierarchical database with a DL/I interface and memory for AI agents.</p>

<p align="center">
  <a href="https://github.com/OliviaDB/oliviadb/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/OliviaDB/oliviadb/actions/workflows/ci.yml/badge.svg"></a>
  <a href="https://github.com/OliviaDB/oliviadb/releases"><img alt="Release" src="https://img.shields.io/github/v/release/OliviaDB/oliviadb?include_prereleases&sort=semver"></a>
  <a href="LICENSE.md"><img alt="Licence: AGPL-3.0 or commercial" src="https://img.shields.io/badge/licence-AGPL--3.0%20%7C%20commercial-blue"></a>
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

## Quick start

```bash
docker build -f docker/Dockerfile -t oliviadb:dev .
docker run -d --name oliviadb -p 8443:8443 -p 5432:5432 -v oliviadb-data:/data oliviadb:dev
until curl -fsk https://localhost:8443/readyz; do sleep 1; done   # ready
KEY=$(docker exec oliviadb cat /data/api-key)            # the generated API key
H=(-sk -H "Authorization: Bearer $KEY" -H 'content-type: application/json')
curl "${H[@]}" https://localhost:8443/v1/memory/remember -d '{"thread": "t1", "step_id": "s1", "text": "Ada prefers email."}'
curl "${H[@]}" https://localhost:8443/v1/memory/recall -d '{"query": "how does Ada want to be contacted?"}'
```

The image serves the network API (agent memory, native aggregates), the web console at
`https://localhost:8443/console`, MCP over HTTP at `/mcp`, and the SQL projection of a demo
bank on port 5432; [`docs/docker.md`](docs/docker.md) has the rest. From source:
`cargo build --release` (the `oliviadb` command, `oliviadb-server`, `liboliviadb_dli`).

## What it is

A hierarchical database with a DL/I interface and, later, memory for AI agents. One
idea carries it: for hierarchical physical databases, hierarchic sequence equals the
lexicographic order of *path keys* when key fields are stored as raw bytes, so "get next"
is a cursor step over an ordered store. OliviaDB's engine is an LSM tree with a write-ahead log
and versions in the key, built to be deterministic (and simulated) from the first day.

Status: **phase 0** (single node, DL/I level 1). What works, with evidence, and what is
open: [`docs/status.md`](docs/status.md).

## Layout and licences

| directory | what | licence |
|-----------|------|---------|
| `open/crates/oliviadb-core` | engine: path keys, LSM (WAL, tables, manifest, compaction), MVCC, units of work, file-system boundary | AGPL-3.0-only or commercial |
| `open/crates/oliviadb-sim` | deterministic simulator: seeded workloads, crashes, storage faults, model checks | AGPL-3.0-only or commercial |
| `spec/` | open formats: path keys, storage files, the network API (OpenAPI) | Apache-2.0 |
| (other repositories) | clients of the network API and framework adapters: `oliviadb-java` (also the DL/I API for Java), `oliviadb-python`, `oliviadb-js`, `oliviadb-rust`; specifications: `oliviadb-spec` | Apache-2.0 |
| `open/crates/oliviadb-server` | network API: agent memory over HTTPS (REST/JSON, SSE), OAuth 2.1 tokens or API keys | AGPL-3.0-only or commercial |
| `open/crates/oliviadb-dli` | DL/I (full function): DBDGEN/PSBGEN import, calls, PCB, SSA, status codes, randomizers; extension points for Fast Path and HALDB | AGPL-3.0-only or commercial |
| `open/crates/oliviadb-dli-ffi`, `open/crates/oliviadb-dli-lib`, `open/crates/oliviadb-dli-jni` | `liboliviadb_dli` (built by `oliviadb-dli-lib`): CBLTDLI, PLITDLI, AIBTDLI, CEETDLI, ASMTDLI with a C ABI; its JNI binding | AGPL-3.0-only or commercial |
| `open/crates/oliviadb-dli-view` | DL/I data views: agent PSBs, catalog, copybook layouts, replica reads | AGPL-3.0-only or commercial |
| `open/crates/oliviadb-sql` | SQL projection over the PostgreSQL wire protocol | AGPL-3.0-only or commercial |
| `open/crates/oliviadb-lsp` | `oliviadb-lsp`, the language server of `.olv` schemas (the editor plugins in `oliviadb-vscode` and `oliviadb-intellij` start it; `docs/editors.md`) | AGPL-3.0-only or commercial |
| `open/crates/oliviadb-ops` | the `oliviadb` command: check, backup/restore, extract/load, stats, freeze, demo, the DL/I server | AGPL-3.0-only or commercial |
| `open/crates/oliviadb-shm` | the shared-memory call slot of the DL/I server's local call path | AGPL-3.0-only or commercial |
| (repository `oliviadb-enterprise`) | Fast Path and HALDB (`oliviadb-dli-fp`), IMS log capture and IMS unload readers (`oliviadb-dli-capture`, `oliviadb-dli-migrate`, `oliviadb-migrate`), `liboliviadb_dli_enterprise` and its JNI binding, the IMS agent replica (`oliviadb-agent`, `oliviadb-agent-server`), high availability (`oliviadb-ha`), the enterprise Docker image | proprietary |

See [`LICENSE.md`](LICENSE.md) and [`CLA.md`](CLA.md).

## Build and test

```sh
cargo build --release
cargo test --workspace                       # unit, integration, simulator seeds, C ABI
cargo run --release -p oliviadb-sim -- --seeds 2000   # longer simulator run
```

### DL/I rules

Every comment that states a DL/I rule cites the public manual and section that give it;
`python3 tools/dli-citations.py` (run by `cargo test -p oliviadb-dli`) fails on one that does not,
unless `tools/dli-citations-allow.txt` lists it as having no manual source yet (OliviaDB's
own choice where the manuals are silent).

### Benchmarks

```sh
cargo bench -p oliviadb-dli --bench dli               # DL/I call latency, synthetic bank database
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
