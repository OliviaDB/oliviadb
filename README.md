<p align="center">
  <a href="https://olivia-db.com/"><img width="100%" src="docs/assets/readme/hero.png" alt="OliviaDB, the next-generation database for the agentic enterprise"></a>
</p>

<!-- Project -->
<p align="center">
  <a href="https://github.com/OliviaDB/oliviadb/releases"><img alt="Version" src="https://img.shields.io/github/v/release/OliviaDB/oliviadb?sort=semver&label=version&color=2f7d57&style=flat-square"></a>
  &nbsp;
  <a href="https://github.com/OliviaDB/oliviadb/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/OliviaDB/oliviadb/ci.yml?branch=main&label=CI&style=flat-square"></a>
  &nbsp;
  <a href="https://www.rust-lang.org/"><img alt="Built with Rust" src="https://img.shields.io/badge/built_with-Rust-dca282?style=flat-square"></a>
  &nbsp;
  <a href="LICENSE"><img alt="Licence: Apache-2.0" src="https://img.shields.io/badge/licence-Apache--2.0-00bfff?style=flat-square"></a>
  &nbsp;
  <a href="https://github.com/OliviaDB/oliviadb/stargazers"><img alt="Stars" src="https://img.shields.io/github/stars/OliviaDB/oliviadb?color=eef7a8&style=flat-square"></a>
  &nbsp;
  <a href="https://www.linkedin.com/company/oliviadb"><img alt="LinkedIn" src="https://img.shields.io/badge/linkedin-follow_us-0a66c2?style=flat-square"></a>
</p>

<!-- Supply chain and security -->
<p align="center">
  <a href="https://slsa.dev/spec/v1.0/levels#build-l3"><img alt="SLSA 3" src="https://slsa.dev/images/gh-badge-level3.svg"></a>
  &nbsp;
  <a href="https://www.bestpractices.dev/projects/18404"><img alt="OpenSSF Best Practices" src="https://www.bestpractices.dev/projects/18404/badge"></a>
  &nbsp;
  <a href="https://scorecard.dev/viewer/?uri=github.com/OliviaDB/oliviadb"><img alt="OpenSSF Scorecard" src="https://api.scorecard.dev/projects/github.com/OliviaDB/oliviadb/badge?style=flat-square"></a>
  &nbsp;
  <a href="https://api.reuse.software/info/github.com/OliviaDB/oliviadb"><img alt="REUSE status" src="https://api.reuse.software/badge/github.com/OliviaDB/oliviadb"></a>
</p>

<!-- Install -->
<p align="center">
  <a href="https://hub.docker.com/r/oliviadb/oliviadb"><img alt="Docker pulls" src="https://img.shields.io/docker/pulls/oliviadb/oliviadb?label=docker%20pulls&color=1d63ed&style=flat-square"></a>
  &nbsp;
  <a href="https://github.com/OliviaDB/oliviadb/releases"><img alt="GitHub downloads" src="https://img.shields.io/github/downloads/OliviaDB/oliviadb/total?label=github%20downloads&color=8259dd&style=flat-square"></a>
  &nbsp;
  <a href="https://crates.io/crates/oliviadb"><img alt="crates.io" src="https://img.shields.io/crates/v/oliviadb?label=crates.io&color=dca282&style=flat-square"></a>
  &nbsp;
  <a href="https://central.sonatype.com/artifact/com.olivia-db/oliviadb-client"><img alt="Maven Central" src="https://img.shields.io/maven-metadata/v?metadataUrl=https%3A%2F%2Frepo1.maven.org%2Fmaven2%2Fcom%2Folivia-db%2Foliviadb-client%2Fmaven-metadata.xml&label=maven%20central&color=c71a36&style=flat-square"></a>
</p>

<!-- Clients and integrations -->
<p align="center">
  <a href="https://pypi.org/project/oliviadb/"><img alt="Python downloads" src="https://img.shields.io/pepy/dt/oliviadb?label=python&color=426c99&style=flat-square"></a>
  &nbsp;
  <a href="https://www.npmjs.com/package/@olivia-db/client"><img alt="JavaScript downloads" src="https://img.shields.io/npm/d18m/%40olivia-db%2Fclient?label=javascript&color=f7df1e&style=flat-square"></a>
  &nbsp;
  <a href="https://pypi.org/project/oliviadb-langgraph/"><img alt="LangGraph adapter downloads" src="https://img.shields.io/pepy/dt/oliviadb-langgraph?label=langgraph&color=1c3c3c&style=flat-square"></a>
  &nbsp;
  <a href="https://glama.ai/mcp/servers/OliviaDB/oliviadb"><img alt="OliviaDB MCP server on Glama" src="https://glama.ai/mcp/servers/OliviaDB/oliviadb/badges/score.svg"></a>
  &nbsp;
  <a href="https://mcpservers.org/servers/oliviadb/oliviadb"><img alt="Listed on mcpservers.org" src="https://mcpservers.org/badge.svg"></a>
</p>

<p align="center"><b><a href="https://olivia-db.com/">Website</a> &nbsp;·&nbsp; <a href="https://docs.olivia-db.com/">Docs</a> &nbsp;·&nbsp; <a href="https://olivia-db.com/blog/">Blog</a> &nbsp;·&nbsp; <a href="https://olivia-db.com/editions">Editions</a> &nbsp;·&nbsp; <a href="CHANGELOG.md">Changelog</a> &nbsp;·&nbsp; <a href="https://glama.ai/mcp/servers/OliviaDB/oliviadb">MCP on Glama</a> &nbsp;·&nbsp; <a href="https://www.linkedin.com/company/oliviadb">LinkedIn</a></b></p>

**Next-generation database for the agentic enterprise.** OliviaDB is a governed operational database
for the agentic enterprise, where business applications and AI agents operate on the same
transactional data.

Its native hierarchical architecture combines high-performance data access with granular
permissions, temporal state and controlled agent execution. OliviaDB enables enterprises to
modernize their legacy data infrastructure and build trusted, autonomous business operations on a
single data foundation.

<h2><img height="24" align="absmiddle" src="docs/assets/readme/icon-why.svg" alt="">&nbsp;&nbsp;Why OliviaDB</h2>

### One native hierarchical engine

A business object is a tree, and OliviaDB stores it as one. The path of a node is its key, and
children follow their parent on disk:

```text
The record                 The same rows on disk

Customer C1                C1
├─ Account 4711            C1/Account/4711
│  ├─ Entry 15 June        C1/Account/4711/15-06
│  └─ Entry 14 June        C1/Account/4711/14-06
├─ Card 1188               C1/Card/1188
└─ Note 1                  C1/Note/1
```

* **One read per record.** A customer with its accounts, cards and entries is one key range, read
  in one call, with no joins ([concepts](docs/concepts.md)).
* **ACID across records.** Every write is a serializable transaction. A transfer between two
  customers changes both, or neither, when the profile declares `txn scope cross` ([transactions](docs/consistency-transactions.md)).
* **The schema is the contract.** Records, indexes, rules and access profiles live in one `.olv`
  file. The clients are generated from it, and in Rust, Java and TypeScript an operation the
  profile forbids does not compile ([typed clients](docs/typed-clients.md)).

### DBMS for AI

* **Identity and governance.** Every call can carry the agent and the person it acts for. The server
  decides which rows, fields and operations exist for them; a record outside the grant answers as
  if it did not exist ([give an agent access](docs/guide-agent-access.md)).
* **Controlled autonomy.** An agent proposes a change, a person or a service approves it, and
  versions and grants are checked again when it is applied ([proposals](docs/proposals.md)).
* **Memory with two clocks.** Facts keep when they were true and when they became known, and recall
  fits the token budget you name ([agent memory](docs/agent-memory.md)).
* **Coordination.** Versioned shared state, tasks with leases, checkpoints and ordered change
  streams ([AI agents](docs/ai-agents.md)). MCP is part of the server ([MCP](docs/mcp.md)).

### AI inside DBMS

* **Models in the server process.** Embedding, reranking, prompt-injection detection and
  personal-data detection run on CPUs in the container image, each switched on by itself. Nothing
  has to leave the server ([models](docs/models.md)).
* **Search on the records.** Vector and full-text indexes are declared in the schema and filtered
  by the same grants as every read ([vector search](docs/vector-search.md),
  [full-text search](docs/full-text-search.md)).
* **Erasure.** Each person's data can be sealed under a key of its own. Destroy the key, and the
  data is unreadable in the store and in later backups.

### AI for DBMS

* **Available now:** index advice from the queries that really ran, metrics, traces and integrity
  checks ([operations](docs/operations.md)), and [skills](docs/skills.md) that teach a coding agent
  to build, migrate and operate.
* **In development:** a DBA agent that finds causes and shows its evidence, tuning with a way
  back, and a distributed multi-Raft engine ([status](docs/status.md)).

### Moving off the mainframe? Keep the hierarchy.

Hierarchical mainframe data and the programs that use it can move to OliviaDB without changing
their storage paradigm and without migrating to a relational model. Your DBDs and PSBs describe it,
and DL/I calls keep their meaning and their status codes. New services read the same data over the
network, with agents and AI under the same grants ([migration guide](docs/guide-mainframe.md),
[DL/I quick start](docs/dli-quickstart.md)).

<h2><img height="24" align="absmiddle" src="docs/assets/readme/icon-start.svg" alt="">&nbsp;&nbsp;Quick start</h2>

```sh
docker run -d --name oliviadb -p 127.0.0.1:8443:8443 -p 127.0.0.1:7655:7655 \
  -e OLIVIADB_NATIVE=1 -e OLIVIADB_PRINCIPAL=app -e OLIVIADB_TENANT=acme \
  -v oliviadb-data:/data ghcr.io/oliviadb/oliviadb:0.7
until [ "$(docker inspect -f '{{.State.Health.Status}}' oliviadb)" = healthy ]; do sleep 1; done
docker exec oliviadb cat /data/api-key > api-key        # the generated API key
docker cp oliviadb:/data/tls/server.pem server.pem       # its certificate, to trust it
```

On Kubernetes or OpenShift, with the Helm chart in this repository (a Secret holds the identities
and the certificate; the [guide](docs/kubernetes.md) creates it):

```sh
helm install oliviadb ./deploy/helm/oliviadb --set auth.existingSecret=oliviadb-auth --set tls.existingSecret=oliviadb-tls
```

Without Docker, on macOS or Linux:

```sh
brew tap oliviadb/tap
brew trust --formula oliviadb/tap/oliviadb   # Homebrew 7 and later
brew install oliviadb
```

Then [Get started](https://docs.olivia-db.com/latest/get-started/) takes you from the first call
to a schema and an application in your language.

<h2><img height="24" align="absmiddle" src="docs/assets/readme/icon-clients.svg" alt="">&nbsp;&nbsp;Clients</h2>

| Language | Install | |
| --- | --- | --- |
| Rust | `cargo add oliviadb` | [oliviadb-rust](https://github.com/OliviaDB/oliviadb-rust) |
| Java | `com.olivia-db:oliviadb-client` (Maven Central), Spring Boot starter included | [oliviadb-java](https://github.com/OliviaDB/oliviadb-java) |
| TypeScript | `npm install @olivia-db/client` | [oliviadb-js](https://github.com/OliviaDB/oliviadb-js) |
| Python | `pip install oliviadb` | [oliviadb-python](https://github.com/OliviaDB/oliviadb-python) |
| Go | in development, planned for 0.7.2 | [#1244](https://github.com/OliviaDB/oliviadb/issues/1244) |

Adapters for LangChain, LangGraph, LlamaIndex, CrewAI, the OpenAI Agents SDK, Google ADK, the
Vercel AI SDK, Mastra and Spring AI live in the same repositories; Kafka Connect in
`oliviadb-java` ([Kafka](docs/kafka.md)). For tests, the embedded engine runs in your process
([embedded aggregates](docs/embedded-aggregates.md)).
Every library, adapter, plugin and tool is on one page: [Integrations](docs/integrations.md).

**With a coding agent.** The OliviaDB skills teach Claude Code (and any agent that reads
`AGENTS.md`) to build, migrate and operate ([skills](https://docs.olivia-db.com/latest/skills/)):

```sh
mkdir -p ~/.claude/skills && curl -fsSL https://github.com/OliviaDB/oliviadb/archive/refs/tags/v0.7.1.tar.gz | tar -xz -C ~/.claude/skills --strip-components=2 oliviadb-0.7.1/skills
```

<h2><img height="24" align="absmiddle" src="docs/assets/readme/icon-ways.svg" alt="">&nbsp;&nbsp;Ways in</h2>

The **native protocol** through the typed clients, for services, and **MCP**, for AI agents, are
the recommended ways in; then **DL/I** for IMS programs, **SQL** (the PostgreSQL protocol) and the
**HTTP API**; a Redis facade and Mem0-compatible routes for drop-in use
([protocols](https://docs.olivia-db.com/latest/protocols/)).

<h2><img height="24" align="absmiddle" src="docs/assets/readme/icon-editions.svg" alt="">&nbsp;&nbsp;Free and Enterprise</h2>

The single-node server, the clients and the adapters are open source under Apache-2.0. OliviaDB
Enterprise adds high availability (a standby and a witness), IMS Fast Path and HALDB, IMS log
capture and unload migration, and the IMS agent replica; a distributed engine is in development
for it. Feature by feature: [editions](https://olivia-db.com/editions); price on request,
sales@olivia-db.com.

<h2><img height="24" align="absmiddle" src="docs/assets/readme/icon-docs.svg" alt="">&nbsp;&nbsp;Documentation</h2>

* [docs.olivia-db.com](https://docs.olivia-db.com/): get started, concepts, every feature with
  its switches, operations.
* [Status](docs/status.md): what works today, the releases and the roadmap; [limits](docs/limits.md).
* [Platforms](https://docs.olivia-db.com/latest/platforms/) and [CHANGELOG](CHANGELOG.md).

<h2><img height="24" align="absmiddle" src="docs/assets/readme/icon-build.svg" alt="">&nbsp;&nbsp;Build from source</h2>

```sh
cargo build --release          # oliviadb, oliviadb-server, liboliviadb_dli
cargo test --workspace         # unit, integration, simulator seeds, C ABI
```

The project's repositories: [oliviadb](https://github.com/OliviaDB/oliviadb) (engine, server,
DL/I, SQL, tools, docs), [oliviadb-spec](https://github.com/OliviaDB/oliviadb-spec) (formats and
protocols), [oliviadb-rust](https://github.com/OliviaDB/oliviadb-rust),
[oliviadb-java](https://github.com/OliviaDB/oliviadb-java),
[oliviadb-js](https://github.com/OliviaDB/oliviadb-js),
[oliviadb-python](https://github.com/OliviaDB/oliviadb-python) (clients and adapters) and
[homebrew-tap](https://github.com/OliviaDB/homebrew-tap).

Contributions: [CONTRIBUTING.md](CONTRIBUTING.md) and [CLA.md](CLA.md). Security reports:
[SECURITY.md](SECURITY.md).

<h2><img height="24" align="absmiddle" src="docs/assets/readme/icon-licence.svg" alt="">&nbsp;&nbsp;Licence</h2>

Apache License 2.0 ([`LICENSE`](LICENSE), [`NOTICE`](NOTICE)); OliviaDB Enterprise is a separate
commercial product ([licensing](docs/licensing.md)). The name is covered by
[`TRADEMARKS.md`](TRADEMARKS.md).
