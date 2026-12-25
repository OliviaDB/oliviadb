---
title: OliviaDB documentation
hide:
  - navigation
  - toc
---

<div class="olv-hero" markdown>

# The hierarchical database that stores your business the way your app sees it.

<p class="olv-kicker">One read per customer. Not twenty joins.</p>

OliviaDB keeps each customer, order or policy on disk as one tree, children right after
their parent. You read it whole in one call, change it in serializable transactions, and
let AI agents use the same data under field-level grants. Programs that call IMS DL/I run
against it unchanged.

[Get started](get-started.md){ .md-button .md-button--primary } [All features](features.md){ .md-button } [How it stores data](concepts.md){ .md-button }

</div>

<div class="grid cards" markdown>

-   :material-rocket-launch-outline:{ .lg } **Get started**

    ---

    Run the server, connect, create a database, write a schema, connect an application in
    Rust, Java, TypeScript or Python. Every step by hand, or through your coding agent.

    [:octicons-arrow-right-24: Get started](get-started.md)

-   :material-view-grid-outline:{ .lg } **All features**

    ---

    Every feature in one tour: what it is, why, how it works, and the exact switch to turn it
    on or off, including your own models.

    [:octicons-arrow-right-24: Features](features.md)

-   :material-kubernetes:{ .lg } **Run it on Kubernetes or OpenShift**

    ---

    A Helm chart and three image variants (Debian, minimal, Red Hat UBI), with guides for GKE,
    Amazon EKS and OpenShift.

    [:octicons-arrow-right-24: Kubernetes and OpenShift](kubernetes.md)

-   :material-robot-happy-outline:{ .lg } **Skills for coding agents**

    ---

    Install the OliviaDB skills into Claude Code (or AGENTS.md for other agents) with one
    command, and let the agent build and migrate with you.

    [:octicons-arrow-right-24: Install the skills](skills.md)

-   :material-bank-outline:{ .lg } **Guides**

    ---

    A banking application end to end; migrating from a relational database; migrating IMS
    DL/I applications from the mainframe.

    [:octicons-arrow-right-24: A banking application](guide-bank.md)

-   :material-credit-card-outline:{ .lg } **CardDemo on OliviaDB**

    ---

    AWS's open source 1990s-style card application, its COBOL programs and IMS database, runs
    on a laptop; repeat it step by step, then read the same data over HTTP.

    [:octicons-arrow-right-24: CardDemo](carddemo-ims.md)

-   :material-transit-connection-variant:{ .lg } **Platforms and protocols**

    ---

    What runs where, which clients exist, and which protocol to use: native protocol and MCP first, then DL/I, SQL and HTTP.

    [:octicons-arrow-right-24: Protocols](protocols.md)

-   :material-file-tree-outline:{ .lg } **Concepts**

    ---

    Aggregates, path keys, and why a whole customer is one ordered key range on disk.

    [:octicons-arrow-right-24: How OliviaDB stores data](concepts.md)

-   :material-code-braces:{ .lg } **Build**

    ---

    The network API: aggregates, listings, lookups, search, transactions and the change stream.

    [:octicons-arrow-right-24: Network API](network-api.md)

-   :material-robot-outline:{ .lg } **AI agents**

    ---

    Memory for agents, governed access to the system of record, and an MCP server.

    [:octicons-arrow-right-24: Agent memory](agent-memory.md)

-   :material-package-variant-closed:{ .lg } **SDKs**

    ---

    Rust, Java, TypeScript and Python clients over the native binary protocol (typed code), and HTTP.

    [:octicons-arrow-right-24: Client libraries](sdks.md)

-   :material-puzzle-outline:{ .lg } **Integrations and plugins**

    ---

    Client libraries, adapters for AI agent frameworks, the MCP server, Spring, Kafka and the
    COBOL tools: find yours and copy its install command.

    [:octicons-arrow-right-24: All integrations](integrations.md)

-   :material-console-line:{ .lg } **Legacy & DL/I**

    ---

    Run COBOL and other programs that call CBLTDLI, locally or through one server.

    [:octicons-arrow-right-24: DL/I quick start](dli-quickstart.md)

-   :material-server-outline:{ .lg } **Operate**

    ---

    The container image, backups, monitoring and high availability.

    [:octicons-arrow-right-24: Operations](operations.md)

-   :material-book-open-variant:{ .lg } **Reference**

    ---

    The native protocol, the schema language, path keys and the storage formats.

    [:octicons-arrow-right-24: Specifications](spec/native-protocol.md)

-   :material-scale-balance:{ .lg } **Compared with other databases**

    ---

    Relational, document, graph, key-value, vector and hierarchical databases, and PostgreSQL
    with ltree: how each models a customer, and where another kind is the better choice.

    [:octicons-arrow-right-24: Compared with other databases](compare.md)

-   :material-chart-bar:{ .lg } **Evidence**

    ---

    The same workloads against PostgreSQL, selected workloads where OliviaDB is ahead, with the method and the raw records.

    [:octicons-arrow-right-24: Evidence](performance.md)

</div>

<div class="olv-band" markdown>
**Try it now:**

```sh
docker run -d --name oliviadb -p 127.0.0.1:8443:8443 -v oliviadb-data:/data ghcr.io/oliviadb/oliviadb:0.7
```

Then follow [Get started](get-started.md). What changed lately is in the
[release notes](release-notes.md).
</div>
