---
title: OliviaDB documentation
description: Documentation of OliviaDB, the next-generation database for the agentic enterprise. Get started, agent access and memory, models, client libraries, operations and IMS DL/I.
hide:
  - navigation
  - toc
---

<div class="olv-home" markdown>

<div class="olv-top" markdown>
<div class="olv-hero" markdown>

# Next-generation database for the agentic enterprise

Business applications and AI agents operate on the same transactional data. A business object is
one record, children right after their parent, and the server decides what each agent may see and
change.

[Get started](get-started.md){ .md-button .md-button--primary } [All features](features.md){ .md-button }

</div>
<div class="olv-panel" markdown>
--8<-- "docs/assets/diagrams/home-record.svg"
<p>One customer, one read.</p>
</div>
</div>

<div class="olv-run" markdown>

**Run it now**

```sh
docker run -d --name oliviadb -p 127.0.0.1:8443:8443 -p 127.0.0.1:7655:7655 \
  -e OLIVIADB_NATIVE=1 -v oliviadb-data:/data ghcr.io/oliviadb/oliviadb:0.7
```

Port 7655 is the native protocol (`OLIVIADB_NATIVE=1`), 8443 HTTPS and MCP; both use TLS and are
published on the loopback address only.

Then follow [Get started](get-started.md), or give the
[skills](skills.md) to your coding agent and let it do the steps.

</div>

<div class="olv-area" markdown>
<div markdown>

## Start here

From an empty machine to an application that reads and writes its first record.

</div>
<div class="olv-links" markdown>

- [Get started](get-started.md)

    Run the server, connect, create a database, write a schema, connect your application.

- [Your first write](first-write.md)

    Five minutes: one server, one record written, one record read back.

- [A banking application](guide-bank.md)

    The full tutorial: customers, accounts, transfers and access rules, end to end.

- [Skills for coding agents](skills.md)

    One command teaches Claude Code and other agents to build, migrate and operate.

- [All features](features.md)

    Every feature in one tour, with the switch that turns it on or off.

- [Starter templates](templates.md)

    Complete projects to copy and change.

</div>
</div>

<div class="olv-area" markdown>
<div markdown>

## The hierarchical core

How a business object becomes one record, and what holds when many programs change it.

</div>
<div class="olv-links" markdown>

- [How data is stored](concepts.md)

    Records, path keys, and why a whole customer is one read.

- [Schemas](schemas.md)

    Records, indexes, rules and access profiles in one `.olv` file.

- [Transactions](consistency-transactions.md)

    Serializable changes, within one record and across several.

- [Queries and indexes](queries.md)

    Find records by any field, page through lists, join by reference.

</div>
</div>

<div class="olv-area" markdown>
<div markdown>

## DBMS for AI

Agents work on the same data as your applications, inside rights the server enforces.

</div>
<div class="olv-links" markdown>

- [Give an agent access](guide-agent-access.md)

    Decide which rows, fields and operations exist for each agent.

- [Proposals](proposals.md)

    The agent proposes a change, a person or a service approves it.

- [Agent memory](agent-memory.md)

    Facts with the time they were true and the time they became known.

- [MCP server](mcp.md)

    Connect Claude, Cursor or your own agent to the database.

- [Coordination](ai-agents.md)

    Shared state, tasks with leases and checkpoints for several agents.

- [Agent frameworks](framework-adapters.md)

    LangChain, LangGraph, CrewAI, OpenAI Agents SDK, Spring AI and more.

</div>
</div>

<div class="olv-area" markdown>
<div markdown>

## AI inside DBMS

Models and search run where the data is.

</div>
<div class="olv-links" markdown>

- [Models in the server](models.md)

    Embedding, reranking, injection and personal-data detection, or your own service.

- [Search by meaning](vector-search.md)

    Vector indexes on your records, under the same access rules.

- [Full-text search](full-text-search.md)

    Search by words, and combine it with vectors.

- [AI in the core, step by step](guide-ai-core.md)

    Switch the models on, test them, and point them at your own service.

</div>
</div>

<div class="olv-area" markdown>
<div markdown>

## Build applications

Typed clients and open protocols for services, tools and reports.

</div>
<div class="olv-links" markdown>

- [Client libraries](sdks.md)

    Rust, Java, TypeScript and Python over the native protocol.

- [Your classes are the model](sdk2/index.md)

    Write the classes, get repositories, queries and transactions.

- [Integrations and plugins](integrations.md)

    Every library, adapter and tool, with its install command.

- [SQL](sql.md)

    Reports and BI tools over the PostgreSQL protocol.

- [Network API](network-api.md)

    HTTP calls for records, search, transactions and the change stream.

- [Which protocol to use](protocols.md)

    Native and MCP first, then DL/I, SQL and HTTP.

</div>
</div>

<div class="olv-area" markdown>
<div markdown>

## Run it

From one container to a monitored production system.

</div>
<div class="olv-links" markdown>

- [Kubernetes and OpenShift](kubernetes.md)

    A Helm chart, with guides for GKE, Amazon EKS and OpenShift.

- [Container image](docker.md)

    Every setting of the image, and the minimal and UBI variants.

- [Operations](operations.md)

    Backups, restore, audit log, index advice and the web console.

- [Observability](observability.md)

    Metrics, traces and profiles.

- [High availability](ha.md)

    A primary, a standby and a witness, in OliviaDB Enterprise.

- [Upgrade](upgrade-0.7.1.md)

    What to check before you move to the newest release.

</div>
</div>

<div class="olv-area" markdown>
<div markdown>

## Moving off the mainframe?

Keep the hierarchy. IMS data and the programs that use it move without a relational model.

</div>
<div class="olv-links" markdown>

- [Migration guide](guide-mainframe.md)

    Nine steps, from the assessment to new applications on the same data.

- [DL/I quick start](dli-quickstart.md)

    Run a program that calls CBLTDLI against OliviaDB.

- [If you know IMS](ims-mapping.md)

    What DBDs, PSBs and status codes become.

- [CardDemo on OliviaDB](carddemo-ims.md)

    AWS's card application with its COBOL programs, step by step on a laptop.

</div>
</div>

<div class="olv-area" markdown>
<div markdown>

## Look it up

The exact answer, the numbers, and what comes next.

</div>
<div class="olv-links" markdown>

- [Specifications](spec/native-protocol.md)

    The native protocol, the schema language and the storage formats.

- [Compared with other databases](compare.md)

    How each kind models a customer, and when another one fits better.

- [Performance](performance.md)

    Measured workloads, with the method and the raw records.

- [Limits](limits.md)

    Sizes, counts and what is not supported.

- [Roadmap and status](status.md)

    What works today, and what is in development.

- [Release notes](release-notes.md)

    What changed in each release.

</div>
</div>

</div>
