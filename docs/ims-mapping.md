<!-- SPDX-License-Identifier: Apache-2.0 -->
# If you know IMS: the DBD, the PSB and OliviaDB

This page was part of [Get started](get-started.md). It maps what an IMS programmer knows onto
OliviaDB's words. For moving an application, see [Migrate from the mainframe](guide-mainframe.md).

If you know IMS: **the aggregate is the DBD, the access profile is the PSB.**

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/dbd-psb.svg"

<figcaption>The DBD and the PSB beside their OliviaDB counterparts</figcaption>
</figure>


| | IMS | OliviaDB |
|---|---|---|
| The data's structure | DBD: segments, their parents, sequence fields, fields, access method, randomizer | **aggregate**: node types, their parents, keys, typed fields, `placement`, `partition`, `history` |
| A program's view | PSB: PCBs, SENSEG, SENFLD, PROCOPT | **access profile**: grants per path (`get`, `list`, `insert`, `update fields(...)`, `delete`, `lookup`, `search`, `watch`), `fields(...)` and `except` per grant, `mask`, `rows ... where`, `txn scope`, `consistency` |
| Bound to | a load module (PSB name) | an identity: a service, an agent or a program (API key, token) |
| Units of work | sync points (CHKP, program end) | one transaction per call or per `POST /v1/txn` |
| Programs | COBOL, PL/I, assembler calling DL/I | applications over the network API or the native protocol; DL/I programs too |

Existing IMS programs keep calling DL/I: `liboliviadb_dli` takes `CBLTDLI` calls against
OliviaDB databases ([migrate from the mainframe](guide-mainframe.md)).
