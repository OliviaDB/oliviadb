<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- status-release: 0.6.4 -->
# Status

<p align="center">
  <a href="https://github.com/OliviaDB/oliviadb/releases"><img alt="Version" src="https://img.shields.io/github/v/release/OliviaDB/oliviadb?sort=semver&label=version&color=2f7d57&style=flat-square"></a>
  &nbsp;
  <a href="https://github.com/OliviaDB/oliviadb/milestones"><img alt="Milestones" src="https://img.shields.io/badge/roadmap-milestones-eef7a8?style=flat-square"></a>
</p>

What OliviaDB does today, what each release brought and what comes next. The page is regenerated
with every release; the progress of each coming release is its GitHub milestone.

## ![](assets/readme/icon-start.svg) Where we are

<!-- status:now -->
* **Latest release:** [0.6.4](https://github.com/OliviaDB/oliviadb/releases/tag/v0.6.4), 21 Dec 2026 ([release notes](release-notes.md))
* **Next release:** [0.6.5](https://github.com/OliviaDB/oliviadb/milestone/29), **Marketplace readiness, open edition**: Helm chart for Kubernetes and OpenShift (restricted SCC, Routes), Kubernetes app deployer, minimal and UBI images with a vulnerability gate, marketplace-compliant authentication defaults, stable release and support policy, deployment guides for GKE, EKS and OpenShift. Listing not planned yet (Backlog #713); legal pack moved to 0.7.7.
<!-- /status:now -->

## ![](assets/readme/icon-why.svg) What you can use today

🟢 available &nbsp; 🟡 in the next release &nbsp; 🔵 in development &nbsp; ⚪ planned

| Area | What you get | Edition | Read more |
| --- | --- | --- | --- |
| 🟢 Storage engine | Each aggregate stored as one tree, in key order; versions for reads as of a time; serializable transactions across aggregates; a deterministic simulator that crashes and corrupts it in tests | Open source | [Concepts](concepts.md), [storage layout](storage-layout.md) |
| 🟢 Schema and typed clients | Aggregates, indexes and access profiles in one `.olv` file; typed clients for Rust, Java, TypeScript and Python; schema migrations | Open source | [Schema language](schema-language.md), [typed clients](typed-clients.md) |
| 🟢 Ways in | The native protocol, the HTTP API, MCP, DL/I, SQL over the PostgreSQL protocol, a Redis facade and Mem0-compatible routes, all on the same data | Open source | [Protocols](protocols.md), [facades](facades.md) |
| 🟢 AI agents | An MCP server, agent memory and state, field-level grants and masks enforced by the server, also on IMS data read through view PSBs | Open source | [MCP](mcp.md), [agent memory](agent-memory.md), [agent access](guide-agent-access.md) |
| 🟢 Frameworks and streams | Adapters for LangChain, LangGraph, LlamaIndex, CrewAI, the OpenAI Agents SDK, Google ADK, the Vercel AI SDK, Mastra and Spring AI; Spring Boot; Kafka Connect; a change stream | Open source | [Adapters](framework-adapters.md), [Spring](spring.md), [Kafka](kafka.md) |
| 🟢 Search | Vector indexes on aggregates and full-text search | Open source | [Vector search](vector-search.md), [full-text search](full-text-search.md) |
| 🟢 SQL | Reports, BI tools and psql use the same data over the PostgreSQL protocol, under the same grants | Open source | [SQL projection](sql.md) |
| 🟢 IMS DL/I | DL/I levels 1 to 5 from IBM's public manuals, GSAM and HSAM; COBOL and PL/I programs call `CBLTDLI` in process or through one server, unchanged | Open source | [DL/I quick start](dli-quickstart.md), [coverage](dli-coverage.md) |
| 🟢 IMS Fast Path and HALDB | DEDBs, MSDBs and partitioned databases | Enterprise | [Fast Path and HALDB](fastpath-haldb.md) |
| 🟢 IMS replica | An IMS database kept current from its log, migration from unload data sets, the agent replica with search, watches and as-of reads | Enterprise | [Agent data](agent-data.md) |
| 🟡 Mainframe programs as they are | The PSB runner (DLI and BMP regions), EXEC DLI programs built in one step, AWS CardDemo's IMS module end to end | Open source | [Running DL/I programs](dli-run.md), [CardDemo](carddemo-ims.md) |
| 🟢 Operations | Online backup, point-in-time recovery, an online integrity check, metrics, a web console, the Docker image | Open source | [Operations](operations.md), [Docker](docker.md) |
| 🟢 High availability | A primary, a standby and a witness; automatic failover with no committed write lost | Enterprise | [High availability](ha.md) |
| 🔵 Distributed engine | Many nodes that act as one database: a Raft group per key range, ACID transactions across ranges, failover per range, online splits and rebalancing | Enterprise | [Multi-Raft plan](multi-raft.md) |
| ⚪ More clients | Go and .NET | Open source | [Roadmap](#roadmap) |

Edition by edition, feature by feature: [Open source and Enterprise](enterprise.md).

## ![](assets/readme/icon-build.svg) Releases

<!-- status:releases -->
| Version | Date | What it brought |
| --- | --- | --- |
| [0.6.4](https://github.com/OliviaDB/oliviadb/releases/tag/v0.6.4) | 21 Dec 2026 | **Mainframe programs as they are**: CardDemo's IMS module end to end (PSB runner, EXEC DLI built in one step), COBOL toolchains (GnuCOBOL, COBOL Check, opensource COBOL 4J, Cobrix, Java DL/I client, Spring Boot 3.5), SQL with copybook columns and writes as DL/I calls, field masks, the status page, and every fix planned for 0.6.2 and 0.6.3. |
| [0.6.1](https://github.com/OliviaDB/oliviadb/releases/tag/v0.6.1) | 20 Dec 2026 | Engine and server performance (write sync, compaction, caches, MANIFEST, DL/I round trips), and the high-priority defects and regressions found in 0.6.0. |
| [0.6.0](https://github.com/OliviaDB/oliviadb/releases/tag/v0.6.0) | 18 Dec 2026 | Integrations and migrations (Flyway, change data capture, IMS transfer, DDL importer), framework adapter and SDK fixes from the 0.5.x reviews, agent memory and state fixes, MCP, Redis and SQL fixes, docs that match the code. |
| [0.5.5](https://github.com/OliviaDB/oliviadb/releases/tag/v0.5.5) | 16 Dec 2026 | Fixes after 0.5.4 (0.5.3 and 0.5.4 merged into it). |
| [0.5.2](https://github.com/OliviaDB/oliviadb/releases/tag/v0.5.2) | 15 Dec 2026 | **Patch release**: defects found after 0.5.1, and publishing oliviadb-embedded to crates.io |
| [0.5.1](https://github.com/OliviaDB/oliviadb/releases/tag/v0.5.1) | 15 Dec 2026 | Fixes after 0.5.0 |
| [0.5.0](https://github.com/OliviaDB/oliviadb/releases/tag/v0.5.0) | 14 Dec 2026 | Every open user issue fixed and tested; optional fields, code-first schemas, async clients, Liquibase, migrate, bulk, DL/I performance. |
| [0.4.0](https://github.com/OliviaDB/oliviadb/releases/tag/v0.4.0) | 10 Dec 2026 | Release 0.4.0 adds proposals, vector indexes on aggregates, native operator routes and the closed-loop and swarm memory tools. |
<!-- /status:releases -->

Every change, release by release: [release notes](release-notes.md).

## ![](assets/readme/icon-ways.svg) Roadmap

<!-- status:roadmap -->
| Release | What it brings | Progress |
| --- | --- | --- |
| [0.6.5](https://github.com/OliviaDB/oliviadb/milestone/29) | **Marketplace readiness, open edition**: Helm chart for Kubernetes and OpenShift (restricted SCC, Routes), Kubernetes app deployer, minimal and UBI images with a vulnerability gate, marketplace-compliant authentication defaults, stable release and support policy, deployment guides for GKE, EKS and OpenShift. Listing not planned yet (Backlog #713); legal pack moved to 0.7.7. | `░░░░░░░░░░` 0 of 5 |
| [0.7.0](https://github.com/OliviaDB/oliviadb/milestone/3) | **SDK v2, one API shape across languages**: typed transactions and results, conditions, idempotency, reads, as_of, typed errors, generated code, protocol; agent-tool marketplaces (Claude, Cursor, Copilot, Codex, Docker MCP catalog). | `░░░░░░░░░░` 1 of 55 |
| [0.7.1](https://github.com/OliviaDB/oliviadb/milestone/15) | **SDK v2 per language, and framework integrations**: Rust, Python, TypeScript, Java and Spring Data; Python agent frameworks, low-code builders, LangChain4j and Spring AI, agent-memory ecosystems, starter templates. | `░░░░░░░░░░` 0 of 23 |
| [0.7.2](https://github.com/OliviaDB/oliviadb/milestone/16) | **Schema, data model and identity providers**: check rules, TTL, views, refs by unique index and as key parts, key changes with references, cycle protection, per-user identity; Okta, Entra ID, Auth0, Keycloak and other identity providers. | `░░░░░░░░░░` 0 of 25 |
| [0.7.3](https://github.com/OliviaDB/oliviadb/milestone/17) | **SQL with writes, and the PostgreSQL tool ecosystem**: set operations and WITH, hash joins, UPDATE/DELETE on .olv data, the table mapping spec, passwordless authentication; PostgreSQL drivers, GUIs and BI tools, ORMs, replication tools, Liquibase and Flyway. | `░░░░░░░░░░` 0 of 11 |
| [0.7.4](https://github.com/OliviaDB/oliviadb/milestone/18) | **Enterprise HA pair in production**: grouped durability, replicated GC watermark, standby repair, upgrade guard, payments correctness harness, quotas; Kubernetes operator, rolling upgrade, scheduled backups to object storage, observability pack, key stores, observability vendors. | `█░░░░░░░░░` 3 of 21 |
| [0.7.5](https://github.com/OliviaDB/oliviadb/milestone/19) | **Distributed engine (Enterprise)**: several hosts, zones, replication factor 3 with quorum commit, range moves, cross-range transactions; Kubernetes operations for the cluster, OpenShift certification, cloud partner programmes. | `██░░░░░░░░` 2 of 13 |
| [0.7.6](https://github.com/OliviaDB/oliviadb/milestone/20) | **Engine at scale, multi-region, and partners**: lock holding, single authorisation path, simulation, MANIFEST checkpoints, lazy open; multi-region placement; AI platforms of the clouds as MCP recipes; mainframe toolchains and modernisation partners. | `░░░░░░░░░░` 0 of 13 |
| [0.7.7](https://github.com/OliviaDB/oliviadb/milestone/30) | **Marketplace readiness, Enterprise**: public price list, support programme, usage metering and billing integration, VM images, Terraform and CloudFormation, audit log, OIDC sign-on, legal pack (EULA, terms, privacy, DPA). Listing, private offers and trials are not planned yet (Backlog #714, #721, #722). | `░░░░░░░░░░` 0 of 8 |
| [0.8.0](https://github.com/OliviaDB/oliviadb/milestone/4) | **Large aggregates, streams, operations and the private cloud**: windows, streams, rollups, event sourcing, lazy children, token-budget reads for agents; operations console, OliviaDB Operator agent (#834), private database cloud on Kubernetes and OpenShift (#835); migration kit, change-stream sinks, Airbyte/Fivetran/Airflow, Spark and Flink, Kafka, GraphQL, training and community. | `░░░░░░░░░░` 0 of 25 |
| [0.8.1](https://github.com/OliviaDB/oliviadb/milestone/21) | **Go and .NET, search, and infrastructure providers**: Go and .NET clients and their ecosystems, vector and text search, native lookup and range performance, point-in-time restore, concurrent compaction; Terraform, Pulumi and Crossplane providers, Vault secrets engine, vector and RAG ecosystem. | `░░░░░░░░░░` 0 of 12 |
| [0.9.0](https://github.com/OliviaDB/oliviadb/milestone/5) | **Industry standards, foundation**: installable packs, use standard, aggregates from a standard, field binding, conformance report, version upgrades as proposals. | `░░░░░░░░░░` 0 of 8 |
| [0.9.1](https://github.com/OliviaDB/oliviadb/milestone/22) | **Industry standards for agents and APIs**: MCP in the standard's terms, PII and grants from packs, API facades, messages as they are, explanations; standards bodies and conformance programmes; A2A and AG-UI. | `░░░░░░░░░░` 0 of 12 |
| [0.9.2](https://github.com/OliviaDB/oliviadb/milestone/23) | **Industry standards, governance and interchange**: COBOL mapping, lineage, code lists, synthetic data, conformance suite, bitemporal catalog, ontology export; data catalogs; core-banking and payments ISVs. | `░░░░░░░░░░` 0 of 16 |
| [0.9.3](https://github.com/OliviaDB/oliviadb/milestone/24) | **Graph relations and temporal agent memory**: graph relations, temporal agent memory, agent task transactions. | `░░░░░░░░░░` 0 of 3 |
| [0.9.4](https://github.com/OliviaDB/oliviadb/milestone/32) | **Industry standard packs**: BIAN, ISO 20022, FHIR, OMOP, ACORD, ISO 8583, FpML and FIX, XBRL, TM Forum SID, IEC CIM, GS1, UN/CEFACT, IATA ONE Order, NIEM, as installable OliviaDB types (on the 0.9.0 pack mechanism). | `░░░░░░░░░░` 0 of 14 |
| [0.10.0](https://github.com/OliviaDB/oliviadb/milestone/26) | **Evidence**: benchmarks, scale and compliance: published DL/I, agent-memory, SQL and tree benchmarks, scale tests to 1 TB, capacity planning; SOC 2 and ISO 27001 programme, reference customers, directories and analysts. | `░░░░░░░░░░` 0 of 14 |
| [0.11.0](https://github.com/OliviaDB/oliviadb/milestone/31) | **Managed service**: control plane, provisioning, dedicated and shared plans, regions and data residency, managed backups and upgrades, private connectivity and CMEK, metering and billing, serverless tier, availability SLA (no credits) and a status page, on-call SRE, Azure and bring-your-own-cloud, Vercel and Netlify, native AI-platform connectors. | `░░░░░░░░░░` 0 of 69 |
<!-- /status:roadmap -->

The order can change; each release's milestone lists its issues. To ask for something, open an
[issue](https://github.com/OliviaDB/oliviadb/issues).

## ![](assets/readme/icon-docs.svg) Going deeper

* [DL/I coverage](dli-coverage.md) and the [compatibility matrix](dli-compat-matrix.md): every DL/I
  call, status code and option, with the test that backs it.
* [Limits](limits.md): sizes and limits an application meets.
* [Engineering notes](engineering-notes.md): implementation detail by area, with its tests and
  what is open.
