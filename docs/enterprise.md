<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- editions-reviewed: 0.7.1 -->
# OliviaDB Enterprise

OliviaDB Enterprise is the commercial edition of OliviaDB. It is the open core, unchanged, with
a layer on top for what production systems with mainframe data and strict availability need:
a high-availability pair, the Fast Path and HALDB database types of IMS, readers for IMS
unloads and logs, and AI agents reading the mainframe's data under the same rules as its
programs.

Use it when:

* the database must keep serving when a machine fails, without losing an acknowledged write while
  the disks [keep what they confirmed](ha.md#lost-log-end);
* your IMS applications use DEDBs, MSDBs or HALDB (PHDAM, PHIDAM) databases;
* you move IMS data by its unloads, or keep a replica current from IMS logs;
* agents should search, watch and read as of a past time a replica of the IMS data, through agent PSBs with row filters and masks (reading the data live under a view PSB, with the same filters and masks, is in the open core).

Everything else (the engine, agent memory, the network API and native protocol, MCP, the SQL
projection, full-function DL/I with its C ABI and DL/I server, the client libraries) is in the
open core and the same in both editions.

The DL/I server serves full-function databases only. Fast Path and HALDB run in process (the
C ABI and its JNI binding); no server serves them yet ([Fast Path and HALDB](fastpath-haldb.md)).

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/enterprise.svg"

<figcaption>OliviaDB Enterprise is a layer on the open core: high availability, Fast Path, HALDB, IMS migration and capture, and agent data access on top of the same engine, APIs and DL/I layer</figcaption>
</figure>

## What each edition has

| | Open core | Enterprise |
|---|---|---|
| Storage engine, transactions, as-of reads, backups | yes | yes |
| Native aggregates, schema language, access profiles, typed clients | yes | yes |
| Agent memory, agent state, MCP, framework adapters, models | yes | yes |
| Native protocol, network API, Redis and Mem0-compatible interfaces | yes | yes |
| SQL projection (data described by a DBD/PSB or by an OliviaDB schema) | yes | yes, DBD/PSB-described data also on the standby of an HA pair |
| Full-function DL/I: HDAM, HIDAM, HISAM, SHISAM, HSAM, SHSAM, GSAM, secondary indexes, logical relationships, C ABI, Java, Rust and Python bindings, the DL/I server | yes | yes |
| High availability: primary, standby and witness, automatic failover ([high availability](ha.md)) | no: one node | yes |
| Fast Path: DEDB, MSDB, FLD, subset pointers ([Fast Path and HALDB](fastpath-haldb.md)) | refused, naming the extension | yes |
| HALDB: PHDAM, PHIDAM, PSINDEX, partition selection exits ([Fast Path and HALDB](fastpath-haldb.md)) | refused, naming the extension | yes |
| IMS unload readers: `oliviadb-migrate load` for HD, HISAM, SHISAM and DEDB ([operations](operations.md#ims-unloads-and-data-sets-oliviadb-migrate-load-format)), the library call `oliviadb_load_msdbinit` for MSDBINIT | OliviaDB's portable unload format (`ims-unload`, `HDBUNL01`/`HDBUNL02`) and bulk formats (NDJSON, CSV, Parquet) only | yes, also the IMS HD, HISAM, SHISAM, DEDB and MSDBINIT unload layouts |
| A replica kept current from IMS logs with data capture records | no | yes, through the library calls (`oliviadb_apply_capture_log`, `oliviadb_apply_capture_log2`, `System::apply_changes`); no shipped command reads IMS data capture logs (commands read portable `ims-changes` change files) |
| DBD/PSB-described data under a view PSB (SENSEG, SENFLD, ROWS with the caller's attributes, MASK), read live with the copybook's field names: MCP `dli_read`, `GET /v1/dli/...`, SQL users ([agent data access](agent-data.md#open-core-and-enterprise)) | yes | yes |
| Agent data access to a replica of IMS databases: `data_recall` search, `data_watch`, catalog and navigation tools, reads as of a past time, served by `oliviadb-agent-server` and `oliviadb-agent-mcp`; the semantic catalog built from COBOL programs, `oliviadb-catalog` ([agent data access](agent-data.md), [semantic catalog](semantic-catalog.md)) | no | yes |
| Distributed engine: data spread over many nodes by key ranges ([multi-Raft plan](multi-raft.md)) | no | in development: a preview that runs on one host ([performance](performance.md#the-distributed-engine-is-a-preview-with-no-performance-claim)) |

What the open core refuses it refuses loudly: a DEDB or HALDB database, or an IMS unload
format, gets an error naming the extension it needs, never a silent fallback.


## Support

| | Open core | Enterprise |
|---|---|---|
| Support | community: GitHub issues and discussions | commercial support from the engineers who build OliviaDB, by e-mail and a support portal |
| Response times | best effort | a service-level agreement with response times by severity; 24x7 for production-down incidents |
| Ticket priority | the public queue | priority: your tickets are triaged and fixed first |
| Fixes for the release you run | security and data-loss fixes backported to supported lines, the rest in the next release ([policy](support-policy.md)) | hotfixes and backports to your supported release |
| Security advisories | published with the fix | advance notice and patched builds before public disclosure |
| Long-term support releases | no | yes: one a year, supported for 2 years ([release support policy](support-policy.md)) |
| Onboarding and reviews | documentation, guides and agent skills | a technical account manager, onboarding, architecture and IMS migration reviews |
| Upgrades | upgrade guides | assisted upgrades, checked on your workload before you switch |
| Licence | Apache-2.0, as is | commercial, by agreement, with warranty and IP indemnification |

## Pricing

The open core is free under the Apache License 2.0. OliviaDB Enterprise is priced on request,
per deployment: write to **sales@olivia-db.com** with what you run (databases, the HA pair or
not, the IMS formats you load, the support level you need) and you get a quote and an
evaluation. The exact response times and support windows are in the agreement.

## How it is delivered

Enterprise is delivered to licensees, not through the public registries:

* **A container image**: one container with `oliviadb-agent-server` (the network API with
  agent memory and the replica's databases under agent PSBs), the console, MCP, the SQL
  projection and a demo database; one `/data` volume, non-root, hardened as the
  [open image](docker.md#run-it-hardened). The open [Helm chart](kubernetes.md) deploys the
  open image; a chart for the Enterprise image is not part of this release.
* **Binaries**, per platform as the open release archives: `oliviadb-ha-node` (a node or the
  witness of an HA pair), `oliviadb-migrate` (`oliviadb` with the IMS unload readers),
  `oliviadb-agent-server` (the network API with agent data access), `oliviadb-agent-mcp` and
  `oliviadb-catalog`.
* **The DL/I library with the extensions**: `liboliviadb_dli_enterprise`, the same C ABI as
  `liboliviadb_dli` (`oliviadb_dli.h`) with Fast Path, HALDB and the IMS readers registered at
  load time (`oliviadb_extensions()` reports them), and its JNI binding for the Java DL/I
  package.

An application written against the open core runs on Enterprise unchanged: the APIs, the C ABI
and the client libraries are the same.

## Licensing

* The **open core** is licensed under the Apache License 2.0.
* The **client libraries and the specifications** are Apache-2.0 too: your application's code
  that uses them is yours, under any licence.
* **Enterprise** is proprietary and licensed by agreement only.

For a licence, an evaluation, or a question about terms, write to **sales@olivia-db.com**
(**legal@olivia-db.com** is for legal matters only). The licence files of the repositories (`LICENSE`) are what applies; this page explains them
in plain words, and [Licensing](licensing.md) lists what is in each edition.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, list what our IMS application needs from OliviaDB:
    read the DBDs in ims/lib and mark each database open core (full-function) or Enterprise
    (DEDB, MSDB, PHDAM, PHIDAM, PSINDEX), list the unload formats we would load, and say
    whether we need the HA pair. Check each DBD with the open build to show which are
    refused and with what message.
    ```
