<!-- SPDX-License-Identifier: Apache-2.0 -->
# Operate

This section is for the person who keeps OliviaDB running: what to run in production, how
big to make it, how to back it up and watch it, and how to upgrade it. Each page is written
by task: when you need it, the exact command, what it prints, and what to do when it fails.

## What runs in production

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/operate.svg"

<figcaption>One server process, one data directory; backups go elsewhere; monitoring polls the health routes and metrics</figcaption>
</figure>

* **`oliviadb-server`**, one process: the network API (HTTPS, port 8443), the native protocol
  (port 7655), MCP for agents, the console, and DL/I programs and read views when its
  configuration has a `dli` section. Run it from a release archive under your service manager
  (systemd and the like), or as the [container image](docker.md).
* **Its data directory** (`dir` in the configuration; `/data/state` in the image) holds
  everything it keeps: the trees of agent memory, agent state and native aggregates, the
  per-tenant keys and the master key that wraps them. Put it on a local SSD with a file
  system that honours `fsync`; never on a network file system shared by two servers.
* **DL/I stores** (directories of DL/I databases), when you migrated IMS data: held by the
  server that serves them, or opened by one batch program at a time
  ([migrate from the mainframe](guide-mainframe.md)).
* **The SQL projection**, optional, for reports: the `sql` section of `oliviadb-server`, for
  data an OliviaDB schema describes and for the DL/I databases its programs use (data a DBD/PSB
  describes), or `oliviadb-sql-server` beside a store no server holds.
* **High availability** (OliviaDB Enterprise): two data nodes and a witness, one primary at a
  time ([high availability](ha.md)). What else the commercial edition adds, and how it is
  licensed: [OliviaDB Enterprise](enterprise.md).

## Sizing

| Resource | What decides it | Setting |
|---|---|---|
| Memory | a block cache per tree (64 MiB each by default), the agent memory's recall index (256 MiB), the built-in models when enabled (the embedder about 134 MB on disk, the guard and the masker about 500 MB of memory each: [built-in models](models.md)), and the requests in flight | `cache_mb` (one cache for every tree), `memtable_mb` (one memtable budget for every tree), `recall_index_mb`, `compression` (`none` or `lz4`, one way: [upgrade](upgrade-0.6.md#rolling-back-from-061-with-lz4-tables)); in the image `OLIVIADB_CACHE_MB`, `OLIVIADB_MEMTABLE_MB`, `OLIVIADB_RECALL_INDEX_MB` |
| Disk | the data, its history (versions kept for reads "as of" a past time), the write-ahead logs, and room for compaction | at least twice the data; watch the trees' bytes in `/v1/admin/stats` |
| CPU | requests, compaction, and the models (embeddings on the CPU) | more cores for more clients; the models are the heaviest part |
| Connections and requests | limits per connection, per watch, per transaction | [limits](limits.md), [server limits](spec/server-limits.md) |

Measured numbers for one node against PostgreSQL are on [performance](performance.md).

## Backups

Back up the data directory with `oliviadb backup --server-dir` while the server runs (the
trees, the keys and the master key in one command), and keep the backup on another disk or
site, encrypted and restricted: it opens every tenant's data
([what a backup gives its holder](operations.md#backup-is-a-secret)). Restore into a new directory with `oliviadb restore --server-dir` and start the
server on it. The exact commands, and how a backup interacts with
erasure: [operations, back up and restore](operations.md#back-up-and-restore).

## Monitoring

| Watch | Route | Who may call it |
|---|---|---|
| Is the process alive | `GET /healthz` (`{"status":"ok"}`; `"frozen"` with a `detail` saying why and which store when writes are frozen: alive, reads work, writes are refused; the route takes no key and names no path) | anyone |
| Should it get traffic | `GET /readyz` (no answer while starting; 503 retryable while writes are frozen, on a single server too; on an HA node 503 unless it is the primary and not frozen) | anyone |
| Requests, statuses, transactions | `GET /metrics` (Prometheus text) | a key with the `admin` scope |
| Trees, caches, write freeze | `GET /v1/admin/stats` | `admin` |
| Storage integrity | `GET /v1/admin/check` (a freeze is a `frozen` warning: `result` "warning", `exit_code` 1) | `admin` |
| Who did what | the audit log (`audit_log` in the configuration) | the file's readers |

What each prints and what to alert on: [operations, monitor](operations.md#monitor).
For OTLP and per-request diagnostics, see [Observability and profiling](observability.md).

## Upgrades

Releases add to the network API without breaking it (`/v1/`), and the C ABI only grows
([compatibility](spec/COMPATIBILITY.md)). To upgrade: back up, stop the server, replace the
binaries (or pull the new image), start, and check. Some upgrades ask for one more step,
named in the release notes and in the server's refusal when it is skipped (for example
`oliviadb-server memory-index reindex` after a change of embedder).
[Operations, upgrade](operations.md#upgrade-a-version).

## Which page do I need

| I want to | Page |
|---|---|
| Follow a procedure step by step (install, backup, recovery, monitoring, incidents, hardening, capacity) | [Runbooks](runbooks/index.md) |
| Run the container image, with every variable and volume | [The container image](docker.md) |
| Run on Kubernetes or OpenShift (Helm chart, GKE, EKS, OpenShift) | [Kubernetes and OpenShift](kubernetes.md) |
| Back up, restore, check, rotate keys, monitor, upgrade | [Operations](operations.md) |
| Keep serving when a machine fails | [High availability](ha.md) (Enterprise) |
| Know the limits and how to change them | [Limits](limits.md) |

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, write a production runbook for our OliviaDB server:
    a systemd unit, the data directory on /srv/oliviadb, a nightly backup with oliviadb
    backup --server-dir to /backup, Prometheus scraping /metrics with an
    admin key, and alerts on /readyz and on writes frozen. Test the backup by restoring it
    into a scratch directory and starting a server on it.
    ```
