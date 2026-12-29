<!-- SPDX-License-Identifier: Apache-2.0 -->
# DL/I status code coverage

Before you move a program, you want to know whether every call it makes will behave as on
IMS. This page answers that per status code: what works, what is refused and how, and how
you find out for your own programs.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/dli-coverage.svg"

<figcaption>Every DL/I call gets one of three answers; none of them is a silent success</figcaption>
</figure>

See also the [compatibility matrix](dli-compat-matrix.md): what the tests cover, by access method
and logical relationship, generated from the test sources.

## What works

* **Full-function databases**: HDAM, HIDAM, HISAM, SHISAM, HSAM, SHSAM, GSAM, secondary
  indexes (PROCSEQ, index databases read as databases) and logical relationships with logical
  databases; variable-length segments; field sensitivity; your own HDAM randomizing routines.
* **Database calls**: GU, GN, GNP and their hold forms, ISRT, REPL, DLET, FLD; SSAs with
  command codes (C D F L N P Q U V -) and boolean qualification; path calls.
* **Multiple positioning (`POS=M`)** on physical databases: a position per hierarchic path,
  as IMS keeps it; the four examples of the manual's Table 41 run as tests
  (`oliviadb-dli/tests/multiple_positioning.rs`).
* **System service calls**: CHKP, XRST, ROLL, ROLB, ROLS, SETS, SETU, SYNC, INIT, INQY, LOG,
  DEQ, STAT, SNAP, RLSE.
* **Entry points**: `CBLTDLI`, `CEETDLI`, `ASMTDLI`, `PLITDLI`, `AIBTDLI`.
* **OliviaDB Enterprise adds** Fast Path (DEDB, MSDB), HALDB (PHDAM, PHIDAM), the IMS unload
  readers and change capture from IMS logs ([Fast Path and HALDB](fastpath-haldb.md),
  [OliviaDB Enterprise](enterprise.md)).

**Equal keys in a secondary index** (`FIELD NAME=(..,SEQ,M)` on the index, no `SUBSEQ=` that makes
them differ): every index entry is retrieved, through `PROCSEQ=` and on the index database read as a
database. IMS returns duplicates last-in first-out (Database Administration, "Fields in the HISAM
secondary index pointer"); OliviaDB returns them in the order of the source segments' keys. A
program that needs a particular order among equal keys names a subsequence field (`SUBSEQ=`): a
field of the index source segment, or a `/CK` field (part of its concatenated key). `SUBSEQ=/SX..`
is refused: IMS puts the source segment's address there, which OliviaDB does not have. A
partitioned secondary index (`PSINDEX`) needs unique keys: `(SEQ,M)` on it is refused when the DBD
is defined.

## What is refused

**System-related fields** (`FIELD NAME=/CK..`, `/SX..`, for secondary indexing only; [IMS System
Utilities, FIELD statements](https://www.ibm.com/docs/en/SSEPH2_15.5.0/pdf/IMS_15.5_System_Utilities.pdf),
p.119-120). A `/CK` field takes `BYTES=` and `START=` (counted in the segment's concatenated key);
`BYTES=` and `START=` of a `/SX` field are disregarded and may be left out. Refused when the DBD is
defined, naming the field: a `/SX` field named by `SUBSEQ=`, `SRCH=` or `DDATA=`, a `/SX` field in
a DEDB or a database that is not HD (HDAM, HIDAM, PHDAM, PHIDAM), either kind in a segment that is no index source or as a sequence field, and Fast Path's
`SUBSEQ=((/CK,start,length))` form. A program cannot name either kind: an SSA that does gets `AK`,
a `SENFLD` is refused.

* **Parts of IMS that are not here**: the transaction manager (message queues, message calls,
  MPP and IFP regions, terminals), the CICS DL/I interface, the IMS catalog database, the
  Utility Control Facility.
* **`EXEC DLI` beyond what is translated**: [`oliviadb-cobc`](dli-run.md) translates the commands
  of fixed-format COBOL batch programs into calls. Not translated: `SCHD`, `TERM` (CICS),
  `SYMCHKP`, `XRST`, `ROLB`, `SETS` and the others [listed there](dli-run.md#oliviadb-dlipp),
  PL/I, free-format source.
* **Multiple positioning (`POS=M` on a DB PCB) where it is not built**: it is served on
  physical databases (HDAM, HIDAM, HISAM, SHISAM, PHDAM, PHIDAM; the table under "Where
  IMS behaviour was checked against the manuals"). A PCB with `POS=M` on an HSAM or SHSAM database (IMS does not support it there),
  through a logical database, with a secondary
  processing sequence (`PROCSEQ=`) or on an index database read as a database is refused
  when the program is scheduled, naming the case. Running it with single positioning would
  answer the program's calls differently without any error.
* **A call on a DEDB with two dependent segment types under the root that single and multiple
  positioning answer differently**: Application Programming p.250 gives DEDBs multiple
  positioning only, Application Programming APIs p.678 single positioning for a DEDB with two
  or fewer dependent segments. Each call on such a PCB runs under both; one whose results
  differ is refused (AO naming both pages) and leaves the position as it was.
* **The calls the manual calls unpredictable under multiple positioning** fail with AO and
  the reason in `oliviadb_last_error()`: a qualified GN or GNP in another hierarchic path
  after an unqualified GN or GNP (rule 2 of "Mixing qualified and unqualified GN and GNP
  calls"), an unqualified GN or GNP when a position is held on a segment it could reach (rule
  3), an unqualified GN or GNP after a call that ended without a position, a GU or ISRT with
  no SSA for a level between two SSAs while a position is held at that level, and a path
  call GU of another root than the one positioned on.
* **How a refusal looks**: a call gets the status IMS gives for a call it cannot do there
  (POS: AD or AJ; GSCD: AD, no IMS control blocks; GUR: AD through a PCB, AIB return code
  X'104'/X'248', no IMS catalog; INIT VERSION: BF, no database versioning), or the C ABI
  returns -1 with the reason in `oliviadb_last_error()` (a DBD or PSB statement that is not
  understood, a function the client mode cannot do). A program never gets a blank status for
  something that did not happen.

## Where IMS behaviour was checked against the manuals

Each case below once ran without telling the program anything. Each is now settled from the
IMS 15.5 manual named in the row: the same as IMS, built to the manual, or refused with an
error that names it.

| Case | What IMS does (manual, section) | OliviaDB |
|---|---|---|
| REPL of a logical child with a changed logical parent's concatenated key (LPCK) in the I/O area | The LPCK is not replaceable and is not checked; the REPL does not fail and the LPCK is not changed (Database Administration, "Logical relationship pointer types", note) | The same: the change is ignored, the call succeeds |
| An HDAM, PHDAM or DEDB database whose `RMNAME=` module is not registered | The DBD names the randomizing module that places the roots, IBM's or the installation's own (Database Administration, "Determining which randomizing module to use (HDAM and PHDAM only)"); the root order is that module's | Refused when the PSB is scheduled (`oliviadb_schedule` fails with `invalid: DBD ...: randomizing module ... is not registered`, before any call, so no call gets a status), the error names the module. `OLVHASH1` serves only when the installation registers it under `*` (`oliviadb serve --randomizer '*=OLVHASH1'`) |
| HALDB with a partition selection exit: the order of the partitions | The exit gives the first and the next partition; sequential processing follows it (Database Administration, "Partition selection using a partition selection exit routine") | The exit's order: the Rust trait's `order`, or `next` of `oliviadb_register_partition_selector2` (C ABI 15). The older `oliviadb_register_partition_selector` keeps partition ID order, as documented with it |
| A FLD VERIFY true at call time and false at the sync point | The unit of work is backed out and reprocessed (Database Administration, "Overhead resulting from reprocessing") | Backed out; the sync call (or the end of the program) fails, AO, with an error that asks the host to reprocess. Before, the FLD's change was dropped and the rest committed |
| A DB batch program that calls a DEDB or MSDB | Not possible: "A DB batch program cannot access DEDBs or MSDBs" (Application Programming, "DB batch processing") | AO with that reason, unless the host says the program is a BMP (`Program::set_bmp`, `oliviadb_set_bmp`, C ABI 15) or online (`oliviadb_set_online`). A BMP that ends with Fast Path calls after its last sync point ends U1008 (`oliviadb_terminate` returns -1 naming it) |
| Replica: a captured insert of a twin without a unique key | FIRST, LAST or HERE on the SEGM statement places it (Application Programming APIs, "ISRT command", Usage) | FIRST before the twins, LAST after them; HERE among existing twins stops the applier with an error naming the segment (the log does not say where the program put it). Before, every such insert went last |
| GSAM record search arguments (RSAs) | The RSA's content depends on the access method: a relative byte address, or a disk address in relative track and record form; a program saves one from GN or ISRT and gives it back on GU; a fullword 1 and zeros resets to the start (Application Programming, "Processing GSAM databases") | The documented uses behave as IMS: a saved RSA finds its record, the reset RSA starts over. The RSA holds OliviaDB's record number, so an RSA a program computes from an address is not supported (gap: such a program reads another record) |
| XRST with GSAM data sets | XRST repositions them to where they were at the symbolic CHKP (Application Programming, "Symbolic CHKP and XRST with GSAM"); a failed repositioning abends (Messages and Codes, Volume 3: IMS Abend Codes, 0273) | Repositioned by record number. U0273 with the reason when a data set does not fit the checkpoint (fewer records, another RECFM= or RECORD=, another length of the last record, a dummy), when the PSB's GSAM PCBs differ, or for a checkpoint made by 0.6. Record contents before the position are not compared: give the same data sets |
| A DEDB PCB's positioning | `POS=` is disregarded on a DEDB; multiple positioning for a DEDB with more than two dependent segment types (Application Programming, "Multiple positioning", p.250; Application Programming APIs, "DB PCB statement", POS=, p.678). For one or two the pages differ: multiple only (p.250), single (p.678) | `POS=` ignored on DEDB PCBs; more than two dependent types: multiple positioning; two under the root: each call run under both readings and refused (AO, naming both pages) when they answer differently; one path (one dependent type, or two in a chain): single positioning, which gives the same results there. Tested by Enterprise's Fast Path tests. Before, `POS=M` on a DEDB was refused and every DEDB ran with single positioning |
| An `ISRT` with only the segment's own SSA while the position reaches only part of its path | The level without a position is taken as an unqualified SSA; "you must be sure that current position is at the correct place" (Application Programming APIs, "ISRT call") | GE, nothing is written. Give the SSAs of the parents to insert under the first occurrence |
| A PCB with multiple positioning (`POS=M`) | IMS keeps a position in each hierarchic path; retrieving a segment clears its dependents' positions only; qualified GN and GNP move forward in the path their SSAs name; GU and ISRT take missing levels from the position at each level; an unqualified GN or GNP starts from the last call and leaves one path; a GU of a root resets (Application Programming, chapter 15, "Multiple positioning" to "Resetting position with multiple positioning", p.250-255) | Built on physical databases, Table 41's four examples as tests; the calls the manual calls unpredictable are refused (AO, naming the rule); an unqualified GNP after a GNP that ended GE ends GE again, as the reference runs show (suite fp1); refused at schedule on HSAM, logical databases, secondary processing sequences and index databases (see "What is refused"). Before, a PSB with `POS=M` was refused at load |
| A qualified GNP that finds nothing, then another GNP (single positioning) | Position follows the last segment IMS examined (Application Programming, "Position after an unsuccessful retrieval or ISRT call", p.247); in Table 41, example 1, single positioning, GNP B finds nothing to the right of C11 and the next GNP C returns C12 (p.252) | The same: a GNP that examined no segment of its path's types leaves position where it was. Before, it moved position to the end of the parent and the next GNP found nothing |
| Program isolation through a logical database | IMS locks the database record when position is first obtained in it, and the other segments an insert or delete alters (Database Administration, "Locking to provide program isolation") | Built: a call through a logical database locks every physical database record on the path of the segment it reaches (the logical root's, each concatenated segment's logical child and destination parent, in whichever database and store); an insert, replace or delete of a physically paired logical child also locks the record of its pair, and a delete the records its delete rules reach. Test `oliviadb-dli/tests/logical_isolation.rs` |

## How well the engine's own tests catch faults (mutation score)

Passing tests prove little if they would also pass with the code broken. Two measures exist.
The planted-fault sweep (`tools/dli-mutation.sh`, [conformance mutation](conformance-mutation.md))
plants named faults in the engine and checks the suites notice. The second measure, described
here, is automatic: **cargo-mutants** (version 27.1) replaces each function's body and flips
each operator in the source of the engine's pure-logic modules, and runs the engine's own test
crate (`oliviadb-engine-dli`: unit tests and every test in `tests/`) against each change. A
mutant that makes a test fail is **caught**; one that still passes is a **survivor**: behaviour
no test pins; one that does not compile is **unviable** and not counted.

Scope: `index.rs`, `pcb.rs`, `pattern.rs`, `dataset.rs`, `randomizer.rs`, `inqy.rs` and
`status.rs` (270 mutants); the figures say nothing about the rest of the crate's about 5,000 mutants. Command:

```sh
cargo mutants -p oliviadb-engine-dli -j 1 --timeout 180 --minimum-test-timeout 60 \
  --file open/crates/oliviadb-dli/src/index.rs --file open/crates/oliviadb-dli/src/pcb.rs \
  --file open/crates/oliviadb-dli/src/pattern.rs --file open/crates/oliviadb-dli/src/dataset.rs \
  --file open/crates/oliviadb-dli/src/randomizer.rs --file open/crates/oliviadb-dli/src/inqy.rs \
  --file open/crates/oliviadb-dli/src/status.rs
```

| Run | Mutants tested | Unviable | Caught | Survived | Hung | Score (caught / viable) |
|---|---:|---:|---:|---:|---:|---:|
| First run, existing tests | 270 | 12 | 189 | 67 | 2 | 73% (189 of 258) |
| After the tests added for it | 266 | 12 | 252 | 1 | 1 | 99% (252 of 254) |

The first run's survivors were the secondary-index namespace prefix and exit wrappers, the
INQY ENVIRON user ID of a BMP, `Call::shape_eq` and the pattern learner and its limits, the
`oliviadb-dli` data set replacement (which must delete only its own records), the whole
`OLVHASH1` randomizer (nothing checked its places), the DB PCB mask writers (level, key
feedback and its length) and the `Display` of a status. Each now has a test with its expected
value taken from the manual it implements (INQY ENVIRON, the DB PCB mask, Messages and Codes) or from the
published FNV-1a test vectors for `OLVHASH1`. One dead computation in `SecIndex::split_value` was
removed instead of tested (its mutants could not matter).

Two mutants remain, both of one function, the pattern encoder's variable-length integer: the
mutant that replaces `|` by `^` is **equivalent** (the operand's high bit is clear, so the two
give the same bytes), and the one that inverts the loop's end test never ends: the run's time-out
stops it, which is a detection by a hang, and it is counted apart.

Read it as a lower bound: the score covers these seven modules only, mutants that do not change
behaviour a test can see (equivalent) are counted as survivors until judged, and a high score
says the tests would notice a changed line, not that the line does what IMS does (that is the
job of the reference comparisons above).

!!! agent "Ask your agent"
    ```text
    Run cargo-mutants on the engine module I name (for example open/crates/oliviadb-dli/src/status.rs
    with -p oliviadb-engine-dli) as docs/dli-coverage.md describes, list the survivors, and for
    each say whether it is equivalent or which test would kill it, citing the manual for the
    expected value. Do not write a test whose expected value came from the code's own output.
    ```

## How you find out

1. List the status codes your programs test for (`IF STATUS-CD = 'GE'`, an `EVALUATE` on the
   PCB status) and the calls they make.
2. Look each up in the table below: **produced** (with the test that shows it), or **not
   produced** with the reason.
3. Run the program against a copy of its data, in process ([start page](dli-quickstart.md)),
   and compare the statuses it prints with the ones it printed on IMS. A difference is a
   defect to report, with the call and its SSAs.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, scan the COBOL programs in src/ for every DL/I call and
    every status code they test, look each up on the status code coverage page, and give me
    a table: program, call or status, produced or not, and the reason when not.
    ```

## Every status code

One row per DL/I status code the IMS 15.5 manuals list for the calls in OliviaDB's scope:
the database calls (GU, GN, GNP and their hold forms, ISRT, REPL, DLET, FLD), the system
service calls OliviaDB serves (CHKP, XRST, ROLL, ROLB, ROLS, SETS, SETU, SYNC, INIT, INQY,
LOG, DEQ, STAT, SNAP, RLSE), GSAM, and the calls it refuses (GSCD, GUR). Each row is either
**produced**, with the test that shows it, or **not produced**, with the reason: the
condition cannot arise in OliviaDB, or the code belongs to a part of IMS that OliviaDB
doesn't have.

Sources: Messages and Codes, Volume 4, IMS 15.5, chapter 9, "DL/I status codes" (Table 21,
the categories and calls of each code, and the explanations, printed pages 131-175);
Application Programming APIs, IMS 15.5, chapter 1. Test files are under
`open/crates/oliviadb-dli/tests/` unless a path is given; "extension" means the Fast Path and
HALDB extension, whose tests live with it.

Parts of IMS that OliviaDB does not have, named below by these keys:

* **TM**: the transaction manager (message queues, message calls, terminals, alternate PCB
  destinations, MPP/IFP regions, shared queues).
* **CMD**: the status codes the manual marks "command-level programs only" (`EXEC DLI`). The
  library takes calls, so it does not return them. [`oliviadb-cobc`](dli-run.md) translates
  `EXEC DLI` into calls; a host with a translator of its own sets these codes itself.
* **CICS**: the CICS DL/I interface (PCB/TERM scheduling calls).
* **CAT**: the IMS catalog database. Its record schemas are not in the public manuals, so a
  clean-room GUR or catalog PCB is not possible; GUR is refused (below).
* **UCF**: the Utility Control Facility.
* **OS**: control blocks and storage of the IMS control region (ACB work areas, OLDS
  buffers, SCD, PST, CSA), which OliviaDB doesn't have.

| code | OliviaDB | evidence or reason |
|---|---|---|
| blank | produced | every test |
| AB | produced (database calls, DEQ, SNAP) | the manual contradicts itself on database calls, and both places are cited: Messages and Codes, Volume 4, IMS 15.5, chapter 9, Tables 17 and 18 (pages before p.131) list AB for GU/GHU, GN/GHN, GNP/GHNP, DLET, REPL, ISRT, FLD, POS and REFRESH, while the explanation of AB (p.137) ends "AB only applies to full-function DEQ calls". OliviaDB follows the tables and the first sentence of that explanation ("An I/O area is required as one of the parameters on this call, and the call did not specify one"): a database call without an I/O area gets AB and keeps its position (GSAM calls are not covered by this check): `status_coverage.rs` `a_database_call_without_an_io_area_gets_ab`; DEQ: `deq_without_an_io_area_gets_ab`; SNAP (Application Programming APIs p.69): `stat.rs`` `snap_takes_its_parameters_by_ll` |
| AC | produced | `calls.rs`; STAT's undefined function: `stat.rs` |
| AD | produced | `calls.rs`, `system_calls.rs`, `inqy.rs` (INQY through a PCB, wrong PCB type), `stat.rs` (STAT/SNAP on a non-full-function PCB, GSCD, GUR through a PCB) |
| AF | produced | a variable-length GSAM record longer than RECORD= allows, on a get call (Application Programming, IMS 15.5, "GSAM status codes", p.288): `status_coverage.rs` `gsam_variable_length_records` |
| AG | produced | `inqy.rs` `environ2_adds_its_fields_and_a_short_area_gets_ag` |
| AH | produced | `calls.rs` |
| AI | not produced | a database's store is opened when the program is scheduled or the database is defined; a failure there is an error of that function, never a call status |
| AJ | produced | `calls.rs`, `command_codes.rs`, `dlet_ssa.rs`; INIT with no listed function: `status_coverage.rs` |
| AK | produced | `calls.rs`, `command_codes.rs` |
| AL | produced | `system_calls.rs` |
| AM | produced | `calls.rs`, `senseg_procopt.rs` |
| AO | produced: a storage error, a failing exit or randomizer, an I/O area too short | `extensions.rs`, `sim.rs`, `stat.rs` |
| AP | not produced | TM: message calls and CHKP in a transaction-oriented BMP |
| AQ | produced | `inqy.rs` `null_and_msginfo_get_aq` |
| AT | not produced | OS: the control region's I/O area and the OLDS buffer |
| AU | not produced | OS: the control region's SSA area |
| BA | produced | `status_coverage.rs` `unavailable_data_gets_ba_after_init_status_groupa_and_u3303_without`; `oliviadb-dli-ffi/tests/online.rs` |
| BB | not produced | the explanation makes BB "the same as BA" with the unit of work backed out and names one case, a DEDB with updates by the current call (p.147-148): Fast Path, the extension's scope. It names no full-function case, so OliviaDB answers unavailable data with BA (after INIT STATUS GROUPA) or U3303 |
| BC | produced | `concurrency.rs` |
| BD | not produced | OliviaDB has no LOCKTIME: a call that waits for a lock returns to the host (`Status::WAIT`), which retries it or gives up |
| BE | not produced | INIT VERSION is answered BF before any database name is looked at |
| BF | produced | `status_coverage.rs` `init_version_gets_bf_and_an_unknown_function_aj` (no database versioning) |
| BG | not produced | BG is for INIT VERSION naming a database type that does not support versioning (GSAM, logical databases, MSDB: p.148). OliviaDB answers every INIT VERSION with BF (versioning not enabled) before any database is looked at |
| BJ, BK | produced | `inqy.rs` `dbquery_sets_na_in_db_pcbs_and_bj_or_bk_in_the_io_pcb` |
| DA, DJ | produced. A `DLET` after another call on the same PCB, such as a `GNP` that ended `GE`, gets DJ: IMS allows no call on that PCB between the retrieval and the `DLET` ([IMS 13, Application Programming APIs](https://public.dhe.ibm.com/software/IMS/documentation/ims13pdfs/IMS_13_Application_Programming_APIs.pdf), DLET command, Restrictions) | `calls.rs` |
| DE | not produced | GUR through a PCB gets AD, GUR through the AIB X'104'/X'248' (CAT); `stat.rs`, `oliviadb-dli-ffi/tests/c/basic.c` |
| DX | produced | `logical.rs` |
| FA, FT | produced (extension) | the extension's MSDB tests |
| FM | produced (extension) | the extension's HALDB tests |
| FD, FF, FH, FI, FP, FR, FS, FV, FW, FY, GC, L2, LS | not produced by this repository | Fast Path (DEDB, MSDB, HSSP, SDEP) and the BMP buffer and deadlock rules of Fast Path: the extension's scope |
| GA, GB, GE, GK, GP | produced | `calls.rs` (also `logical.rs`, `senseg_procopt.rs`, `sim.rs`) |
| GD | produced | the first case of the explanation, a parent position whose segment another DB PCB deleted (p.158): `status_coverage.rs` `isrt_on_a_position_another_pcb_deleted_gets_gd` (two PCBs on one database). The second case needs an ISRT through a secondary processing sequence, which OliviaDB answers AM (`docs/status.md`) |
| GG | not produced | PROCOPT GOT/GON and a segment with an invalid pointer: OliviaDB stores no pointers between segments |
| GL | produced | `system_calls.rs`, `q_command.rs` |
| II | produced | `calls.rs`, `logical.rs` |
| IX | produced | `logical.rs`, `logical_isrt.rs` |
| LB, LC, LD, LE | produced | `status_coverage.rs` `load_mode_statuses_lb_lc_ld_le` |
| LF | produced (extension) | a logical child in the input of a HALDB load (p.160): HALDB (PHDAM, PHIDAM) is the extension's scope, as Fast Path is; the core gives LF only for a HALDB store, which needs the extension |
| NA | produced | `inqy.rs` (INQY and INIT DBQUERY, at schedule) |
| NE, NI, NO | not produced | NE and NO are index maintenance errors of IMS's own DL/I calls and I/O; OliviaDB maintains indexes in the same unit of work as the source segment. NI concerns the IMS catalog PCB (CAT) |
| NL | not produced | OS: CHKP with no IMS log DD; OliviaDB's checkpoints are kept in the database |
| NU | not produced | OliviaDB marks a database unavailable as a whole, never for update only (`docs/integration.md`, "INQY") |
| QC, QE, QF | not produced | TM |
| RA | produced | `status_coverage.rs` `rols_with_an_unknown_token_gets_ra` |
| RC | not produced | ROLS with unsupported PCBs or an attached subsystem: every PCB OliviaDB serves takes part in SETS/ROLS, and there is no attached subsystem |
| RR | not produced | restricted update mode (RREPL) is not part of OliviaDB |
| RX | produced | `logical.rs` |
| SA | not produced | OS: storage for SETS |
| SB, SC | not produced | SETS with unsupported PCBs (DEDB, MSDB, GSAM) or an attached subsystem: SETS covers every PCB OliviaDB serves |
| SD | not produced | command code O on a Fast Path secondary index (extension) |
| SF | not produced | database versioning (not in OliviaDB) |
| SY | not produced | IMS Java SYNC |
| TA, TC, TE, TJ, TL, TR, TY, TZ | not produced | CICS and CMD |
| TI, TN, TO, TP, V2, V3, V4, V5, V6, V7 | not produced | CMD |
| UC, US, UX | not produced | UCF |
| V1 | produced | `variable_length.rs` |
| XD | produced | a batch program's SYNC (p.173: "IMS also returns XD when a batch program issues a SYNC call"): `status_coverage.rs` `sync_gets_xd_in_batch_and_commits_in_a_bmp`. An XRST with an unknown checkpoint ID ends the program U0102 (Application Programming APIs, "XRST call", p.74): `xrst_with_an_unknown_checkpoint_ends_u0102` |
| XX | not produced | GSAM initialization and call errors of the access method; OliviaDB's GSAM data sets are the host's data sets |

Codes the AIB adds to these (AIBRETRN and AIBREASN) are listed in `docs/integration.md`,
"C ABI version 12: the AIB" and "INQY".
