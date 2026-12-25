<!-- SPDX-License-Identifier: Apache-2.0 -->
# Runbook: move an IMS DB application off the mainframe

This runbook takes a team with an IMS DB application (COBOL, PL/I or assembler programs that
make DL/I calls, their DBDs and PSBs, perhaps HDAM randomizing routines, secondary indexes,
logical relationships and GSAM data sets) from the first inventory to production on OliviaDB,
and on to running it. The data stays hierarchical and the programs keep their DL/I calls:
nothing is turned into tables, nothing is rewritten.

## What you keep, what changes

| You keep | What changes |
|---|---|
| The DBDGEN and PSBGEN sources, as they are | They are read by OliviaDB from a directory, not generated into control blocks |
| The data's hierarchy, keys, segment bytes and field formats | It lives in a store (a directory) instead of VSAM or OSAM data sets |
| The programs' DL/I calls, SSAs, PCB masks and status codes | The program links `liboliviadb_dli` instead of the IMS language interface, and a small host schedules the PSB as the region controller does |
| Batch steps and online sharing | A batch step runs the program in its own process; shared work goes through `oliviadb-server` |

What OliviaDB does not have, and what each edition has, is listed in stage 1. OliviaDB
refuses what it does not have with a status or an error that names it, never with a blank
status for something that did not happen.

## The stages

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/mainframe-runbook.svg"

<figcaption>The nine stages of the move. A mismatch found in stage 6 goes back to the data or the programs; the cut-over comes only after parity holds</figcaption>
</figure>

| Stage | You finish with | Page |
|---|---|---|
| 1. Assess | an inventory of databases, PSBs, programs and interfaces; each part marked open core, Enterprise, refused or planned; a size estimate | [Assess](mainframe/assess.md) |
| 2. Prepare the target | a server (or the in-process library) with TLS, one API key per job, grants per PSB, the stores' layout decided | [Prepare the target](mainframe/target.md) |
| 3. Import the definitions | every DBD and PSB read without error, randomizing modules registered | [Import the definitions](mainframe/definitions.md) |
| 4. Move the data | each database loaded, segment counts and contents equal to the source | [Move the data](mainframe/data.md) |
| 5. Run the programs | the programs built against the library and run in process and through the server | [Run the programs](mainframe/programs.md) |
| 6. Prove parity | the same call log and the same data on both systems, program by program | [Prove parity](mainframe/parity.md) |
| 7. Cut over | IMS frozen, the final load checked, the jobs switched, a rollback plan | [Cut over](mainframe/cutover.md) |
| 8. Operate | backups, point-in-time recovery, monitoring, upgrades, tuning | [Operate](mainframe/operate.md) |
| 9. Open the data | new applications and agents reading the same data under views | [Open the data](mainframe/new-apps.md) |

For the new applications of stage 9 that keep DL/I calls, `oliviadb codegen` writes typed code in
Java, Python, Rust and TypeScript from the same DBDs, PSBs and copybooks ([typed DL/I
code](dli-codegen.md)).

When something goes wrong at any stage: [troubleshooting](mainframe/troubleshooting.md), the
status codes and errors seen after a move with their usual causes.

## What is in which edition, and what is planned

| | Open core (Apache-2.0) | OliviaDB Enterprise | Planned |
|---|---|---|---|
| Full-function databases: HDAM, HIDAM, HISAM, SHISAM, HSAM, SHSAM, GSAM, secondary indexes, logical relationships | yes | yes | |
| Fast Path (DEDB, MSDB), HALDB (PHDAM, PHIDAM, PSINDEX) | refused, naming the extension | yes ([Fast Path and HALDB](fastpath-haldb.md)) | |
| Loading OliviaDB's own formats (text extract, portable unload, NDJSON, CSV, Parquet) | yes | yes | |
| Reading IMS unloads (HD Reorganization Unload, HISAM, SHISAM, DEDB) | no | `oliviadb-migrate load` | |
| A high-availability pair | no: one node | yes ([high availability](ha.md)) | |
| Keeping a loaded database in step with IMS changes before the cut-over (`oliviadb apply` of a change file your capture program writes; reading IMS logs is Enterprise) | yes ([changes since the unload](mainframe/data.md)) | yes, with capture from IMS logs | |
| Data set groups (segment types stored apart, as `DATASET` statements declare) | yes, HDAM and HIDAM ([storage layout](storage-layout.md)) | yes | |
| A compatibility matrix generated from the tests | [status code coverage](dli-coverage.md) and the [compatibility matrix](dli-compat-matrix.md) | yes | |

No change file is produced for you, and the databases are frozen for the last unload and switch
([cut over](mainframe/cutover.md)).

## The rehearsal

Every stage page carries one part of a rehearsal you can run on a laptop: a parts database
(`PARTDB`, HIDAM) and an orders database (`ORDDB`, HDAM with the installation's randomizing
module `ORDRAND`), a COBOL report program, a server with TLS, a load, a parity check, a
cut-over and a day of operation. The pages' blocks run in CI, in order, in one empty directory
(`tools/docs-snippets.py`, group `guide-mainframe`): what they print is what the pages show.

What you need for the rehearsal:

* a release archive of OliviaDB for your platform ([run the server](run.md)), with
  `OLIVIADB_HOME` pointing at the unpacked directory and that directory on `PATH`:

    ```sh
    export OLIVIADB_HOME=$PWD/oliviadb-v0.7.0-x86_64-unknown-linux-gnu
    export PATH=$OLIVIADB_HOME:$PATH
    ```

* GnuCOBOL 3.1 or later (`cobc`), a C compiler, `curl`, `openssl`, `awk`.

For the shorter path of one program through one database, read [Start: a COBOL DL/I
program](dli-quickstart.md) first; this runbook assumes it.

## Roles and order of work

| Who | Does |
|---|---|
| The IMS database administrator | the DBD, PSB and randomizer sources (stage 1, 3), the unloads and the freeze (4, 7) |
| The application team | the programs, their hosts and job scripts (5), the reference runs and the comparison (6) |
| Operations | the server, keys and certificates (2), backups and monitoring (8) |
| Security | the API keys, grants and view PSBs (2, 9) |

Move one database and the programs that use it at a time, and run stages 4 to 6 for each
before the cut-over of any. A program that uses several databases moves with all of them.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, read the runbook "Move an IMS DB application off the
    mainframe" and make a migration plan for the IMS application in ims/ (DBDs and PSBs in
    ims/lib, programs in ims/src): which databases move together with which programs, in what
    order, what each needs from the open core or from OliviaDB Enterprise. Write the plan to docs/migration-plan.md, one section per
    stage, and list the checks that prove each stage done.
    ```
