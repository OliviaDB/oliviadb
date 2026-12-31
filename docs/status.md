<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- status-release: 0.7.1 -->
# Status

<p align="center">
  <a href="https://github.com/OliviaDB/oliviadb/releases"><img alt="Version" src="https://img.shields.io/github/v/release/OliviaDB/oliviadb?sort=semver&label=version&color=2f7d57&style=flat-square"></a>
  &nbsp;
  <a href="https://github.com/OliviaDB/oliviadb/milestones"><img alt="Milestones" src="https://img.shields.io/badge/roadmap-milestones-eef7a8?style=flat-square"></a>
</p>

What OliviaDB does today, what each release brought and what comes next. The page is regenerated
with every release.

## ![](assets/readme/icon-start.svg) Where we are

<!-- status:now -->
* **Latest release:** [0.7.1](https://github.com/OliviaDB/oliviadb/releases/tag/v0.7.1), 29 Dec 2026 ([release notes](release-notes.md))
* **Next release:** [0.7.2](https://github.com/OliviaDB/oliviadb/milestone/16), **Schema and data model**: new field types, expiry of records, check rules, views, references and key changes, schema changes with the server running, one consistent HTTP API; the Go client, and the native protocol as the normal way to connect in every client.
<!-- /status:now -->

## ![](assets/readme/icon-why.svg) What you can use today

🟢 available &nbsp; 🟡 in the next release &nbsp; 🔵 in development &nbsp; ⚪ planned

| Area | What you get | Edition | Read more |
| --- | --- | --- | --- |
| 🟢 Storage engine | Each aggregate stored as one tree, in key order; versions for reads as of a time; serializable transactions across aggregates; a deterministic simulator that crashes and corrupts it in tests | Open source | [Concepts](concepts.md), [storage layout](storage-layout.md) |
| 🟢 Schema and typed clients | Aggregates, indexes and access profiles in one `.olv` file; typed clients for Rust, Java, TypeScript and Python; schema migrations | Open source | [Schema language](schema-language.md), [typed clients](typed-clients.md) |
| 🟢 Ways in | The native protocol, MCP, DL/I, SQL over the PostgreSQL protocol, the HTTP API, a Redis facade and Mem0-compatible routes, all on the same data | Open source | [Protocols](protocols.md), [facades](facades.md) |
| 🟢 AI agents | An MCP server, agent memory and state, field-level grants and masks enforced by the server, also on IMS data read through view PSBs | Open source | [MCP](mcp.md), [agent memory](agent-memory.md), [agent access](guide-agent-access.md) |
| 🟢 Frameworks and streams | Adapters for LangChain, LangGraph, LlamaIndex, CrewAI, the OpenAI Agents SDK, Google ADK, the Vercel AI SDK, Mastra and Spring AI; Spring Boot; Kafka Connect; a change stream | Open source | [Adapters](framework-adapters.md), [Spring](spring.md), [Kafka](kafka.md) |
| 🟢 Search | Vector indexes on aggregates and full-text search | Open source | [Vector search](vector-search.md), [full-text search](full-text-search.md) |
| 🟢 SQL | Reports, BI tools and psql use the same data over the PostgreSQL protocol, under the same grants | Open source | [SQL projection](sql.md) |
| 🟢 IMS DL/I | DL/I levels 1 to 5 from IBM's public manuals, GSAM and HSAM; COBOL and PL/I programs call `CBLTDLI` in process or through one server, unchanged | Open source | [DL/I quick start](dli-quickstart.md), [coverage](dli-coverage.md) |
| 🟢 IMS Fast Path and HALDB | DEDBs, MSDBs and partitioned databases | Enterprise | [Fast Path and HALDB](fastpath-haldb.md) |
| 🟢 IMS replica | An IMS database kept current from its log, migration from unload data sets, the agent replica with search, watches and as-of reads | Enterprise | [Agent data](agent-data.md) |
| 🟢 Mainframe programs as they are | The PSB runner (DLI and BMP regions), EXEC DLI programs built in one step, AWS CardDemo's IMS module end to end | Open source | [Running DL/I programs](dli-run.md), [CardDemo](carddemo-ims.md) |
| 🟢 Operations | Online backup, point-in-time recovery, an online integrity check, metrics, a web console, the Docker image | Open source | [Operations](operations.md), [Docker](docker.md) |
| 🟢 High availability | A primary, a standby and a witness; automatic failover | Enterprise | [High availability](ha.md) |
| 🔵 Distributed engine | Many nodes that act as one database: a Raft group per key range, ACID transactions across ranges, failover per range, online splits and rebalancing | Enterprise | [Multi-Raft plan](multi-raft.md) |
| 🟡 Go client | The fifth typed client, with the native protocol | Open source | [Roadmap](#roadmap) |
| ⚪ .NET client | A typed client for C# | Open source | [Roadmap](#roadmap) |

Edition by edition, feature by feature: [Open source and Enterprise](enterprise.md).

## ![](assets/readme/icon-build.svg) Releases

<!-- status:releases -->
| Version | Date | What it brought |
| --- | --- | --- |
| [0.7.1](https://github.com/OliviaDB/oliviadb/releases/tag/v0.7.1) | 30 Dec 2026 | Your own classes as the model (repositories, typed references, value types, projections), and SDK v2 per language with framework integrations: Rust, Python, TypeScript, Java and Spring Data; Python agent frameworks, low-code builders, LangChain4j and Spring AI, agent-memory ecosystems, starter templates. |
| [0.7.0](https://github.com/OliviaDB/oliviadb/releases/tag/v0.7.0) | 25 Dec 2026 | **Minor**: agent memory on every surface and for more frameworks, erasure of a person, watches, operations and access; security fixes |
| [0.6.13](https://github.com/OliviaDB/oliviadb/releases/tag/v0.6.13) | 25 Dec 2026 | **Patch**: security fixes: scopes and program profiles for DL/I, keys without read, text search, file modes, limits of agent memory |
| [0.6.12](https://github.com/OliviaDB/oliviadb/releases/tag/v0.6.12) | 24 Dec 2026 | **Patch**: security fixes: rows rules in deletes and refusals, limits of copy and move, the memory change stream, DL/I views, pitr ship |
| [0.6.11](https://github.com/OliviaDB/oliviadb/releases/tag/v0.6.11) | 24 Dec 2026 | **Patch**: DL/I path inserts, DL/I grants by tenant, nesting of agent state, limits of oliviadb serve |
| [0.6.10](https://github.com/OliviaDB/oliviadb/releases/tag/v0.6.10) | 24 Dec 2026 | **Patch**: limits of SQL statement memory and of connections that have not authenticated |
| [0.6.9](https://github.com/OliviaDB/oliviadb/releases/tag/v0.6.9) | 23 Dec 2026 | **Patch**: security fixes; a damaged or incomplete data directory is refused and left as it is; a DL/I unit of work over several stores is completed or undone |
| [0.6.8](https://github.com/OliviaDB/oliviadb/releases/tag/v0.6.8) | 23 Dec 2026 | **Patch**: an acknowledged DL/I commit could be lost in a power cut; security fixes; input that was accepted and lost data is refused; restore verifies a backup |
<!-- /status:releases -->

Every change, release by release: [release notes](release-notes.md).

## ![](assets/readme/icon-ways.svg) Roadmap

The progress of each release is on its GitHub milestone, behind the version. Releases come out when they are ready: 0.8.0 follows 0.7.2, and the smaller 0.7 releases are built beside it.

<!-- status:roadmap -->
| Release | What it brings |
| --- | --- |
| [0.7.2](https://github.com/OliviaDB/oliviadb/milestone/16) | **Schema and data model**: new field types, expiry of records, check rules, views, references and key changes, schema changes with the server running, one consistent HTTP API; the Go client, and the native protocol as the normal way to connect in every client. |
| [0.7.3](https://github.com/OliviaDB/oliviadb/milestone/17) | **SQL and Datadog**: UPDATE and DELETE on .olv data, UNION and WITH, hash joins, window functions, statistics per kind of request; PostgreSQL drivers, GUIs, BI tools, ORMs, replication and migration tools; Datadog package. |
| [0.7.4](https://github.com/OliviaDB/oliviadb/milestone/18) | **Governed transactional business operations**: operations declared in the schema instead of stored procedures, offered as tools and typed methods; agents as objects with an owner, a purpose and a version; policies for proposals; an atomic step over business data, memory and decision; text and hybrid search from every interface; extraction of facts; a plugin that recalls and captures on its own. |
| [0.7.5](https://github.com/OliviaDB/oliviadb/milestone/20) | **Skills, clients and administration**: skills as versioned objects of the database, budgets and access reports per agent; access profiles as typed code, a test kit from the model classes, JSON from the application's own classes, bulk insert, Spring Data; .NET client, identity providers, stopping a running request, diagnostic bundle, dashboards, security events to a SIEM. |
| [0.7.6](https://github.com/OliviaDB/oliviadb/milestone/30) | **Mainframe programs**: the remaining EXEC DLI commands, PL/I and CICS scheduling, all EBCDIC code pages, conversion by copybook, gcobol, mainframe toolchains, proof of equivalence with the source system, impact analysis. |
| [0.7.7](https://github.com/OliviaDB/oliviadb/milestone/21) | **Data connectors**: change-stream sinks to object stores, warehouses and cloud streams, Airbyte, Fivetran, Airflow, Dagster and Prefect, Spark, Flink and Trino, Kafka catalogues, GraphQL, migration kit from PostgreSQL and MySQL. |
| [0.7.8](https://github.com/OliviaDB/oliviadb/milestone/42) | **Developer ecosystem and infrastructure**: JPA and Quarkus, Go and .NET frameworks, starter templates, low-code builders, AI platforms of the clouds, vector and RAG tools, Terraform, Pulumi and Crossplane providers, Vault secrets engine. |
| [0.8.0](https://github.com/OliviaDB/oliviadb/milestone/19) | **Distributed database with one common store**: several replicated logs, each carrying many ranges; one store, one log format and one transaction for all data, including data used by DL/I programs, which clients, SQL, agents, search and change streams see as ordinary records. One engine everywhere: a single server is a cluster of one node. Writes and data volume grow with the number of machines; transfers between any two records in one transaction; ranges move while serving; replacement of lost nodes, backup, restore and point-in-time recovery, rolling upgrade, migration from a high-availability pair, Kubernetes operator. |
| [0.8.1](https://github.com/OliviaDB/oliviadb/milestone/43) | **Branches, history and search on the new storage**: branches of a database and three-way merge, stored versions of a record, bringing deleted records back, vector indexes on declared fields that see every committed record. |
| [0.8.2](https://github.com/OliviaDB/oliviadb/milestone/44) | **Storage operations**: external key stores for encryption at rest, scheduled backups to object storage, quotas per tenant, complete erasure of a person's data with a report. |
| [0.9.0](https://github.com/OliviaDB/oliviadb/milestone/26) | **Readiness**: marketplace packages, billing, legal and support pages; known defects closed; correctness under faults; published benchmarks; scale test to 1 TB and capacity planning. |
| [1.0.0](https://github.com/OliviaDB/oliviadb/milestone/41) | **Stable release**: general availability, versioning and support policy. No new features. |
| [1.1.0](https://github.com/OliviaDB/oliviadb/milestone/4) | **Events, large aggregates and private cloud**: domain events stored with the change, reactions that start an operation instead of triggers, windows, streams, rollups, event sourcing; DBA-Agent, operations console, private database cloud on Kubernetes and OpenShift, multi-region deployments, detection rules in the engine. |
| [1.2.0](https://github.com/OliviaDB/oliviadb/milestone/5) | **Industry standards, foundation**: installable packs, use standard, aggregates from a standard, field binding, conformance report, version upgrades as proposals. |
| [1.2.1](https://github.com/OliviaDB/oliviadb/milestone/22) | **Industry standards for agents and APIs**: MCP in the standard's terms, PII and grants from packs, API facades, messages as they are, explanations; standards bodies and conformance programmes; A2A and AG-UI. |
| [1.2.2](https://github.com/OliviaDB/oliviadb/milestone/23) | **Industry standards, governance and interchange**: COBOL mapping, lineage, code lists, synthetic data, conformance suite, bitemporal catalog, ontology export; data catalogs; core-banking and payments ISVs. |
| [1.2.3](https://github.com/OliviaDB/oliviadb/milestone/32) | **Industry standard packs**: BIAN, ISO 20022, FHIR, OMOP, ACORD, ISO 8583, FpML and FIX, XBRL, TM Forum SID, IEC CIM, GS1, UN/CEFACT, IATA ONE Order, NIEM, as installable OliviaDB types (on the 0.9.0 pack mechanism). |
| [1.3.0](https://github.com/OliviaDB/oliviadb/milestone/24) | **Contracts, graph relations and agent knowledge**: contracts in the schema with states, parties and consent; graph relations, temporal agent memory, agent task transactions, documents as knowledge, reviewed lessons, text search in more languages. |
| [1.4.0](https://github.com/OliviaDB/oliviadb/milestone/31) | **Managed service**: control plane, provisioning, dedicated and shared plans, regions and data residency, managed backups and upgrades, private connectivity and CMEK, metering and billing, serverless tier, availability SLA (no credits) and a status page, on-call SRE, Azure and bring-your-own-cloud, Vercel and Netlify, native AI-platform connectors. |
<!-- /status:roadmap -->

The order can change; each release's milestone lists its issues. To ask for something, open an
[issue](https://github.com/OliviaDB/oliviadb/issues).

## ![](assets/readme/icon-docs.svg) Going deeper

* [DL/I coverage](dli-coverage.md) and the [compatibility matrix](dli-compat-matrix.md): every DL/I
  call, status code and option, with the test that backs it.
* [Limits](limits.md): sizes and limits an application meets.
* [Engineering notes](engineering-notes.md): implementation detail by area, with its tests and
  what is open.
