<!-- SPDX-License-Identifier: Apache-2.0 -->
# Fast Path and HALDB (Enterprise)

IMS has two database families beyond the full-function ones: **Fast Path** (DEDBs and MSDBs,
for high-volume online work: account balances, counters, journals) and **HALDB** (PHDAM,
PHIDAM and their secondary indexes, PSINDEX: a database split into partitions by key).
OliviaDB Enterprise runs programs that use them with the same DL/I calls, the same status
codes and the same PCB feedback as on IMS. The open core reads their DBDs but refuses to open
them, naming the extension they need.

Use this page when your IMS application has a DBD with `ACCESS=DEDB`, `ACCESS=MSDB`,
`ACCESS=PHDAM`, `ACCESS=PHIDAM` or `ACCESS=PSINDEX`.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/fastpath-haldb.svg"

<figcaption>A program calls the DL/I layer through the C ABI; the Enterprise library registers the Fast Path and HALDB extensions at load time, so DEDB, MSDB and HALDB databases open like the others</figcaption>
</figure>

## Turn it on

The extensions are part of the Enterprise DL/I library, `liboliviadb_dli_enterprise` (the same
C ABI and header as `liboliviadb_dli`), and of the Enterprise image and binaries
([OliviaDB Enterprise](enterprise.md)). Link the program's host against it instead of
`liboliviadb_dli`; `oliviadb_extensions()` tells which are present (`OLIVIADB_EXT_FAST_PATH`,
`OLIVIADB_EXT_HALDB`, `OLIVIADB_EXT_CAPTURE`, `OLIVIADB_EXT_IMS_UNLOAD`). In Rust, `oliviadb_dli_fp::install(&mut sys)`
registers them on a `System`. Without them, scheduling a PSB on such a database, or opening
its store, fails with "... need the Fast Path extension, which is not registered" (or the
HALDB extension); there is no fallback.

## Fast Path: DEDBs

* **Roots** are placed by the DBD's randomizing module (`RMNAME=`), which must be registered,
  as for HDAM ([HDAM and PHDAM root order](integration.md#hdam-and-phdam-root-order-your-own-randomizing-routine));
  an unregistered module is refused, naming it.
* **Sequential dependents** (`TYPE=SEQ`) are read newest first under their root; REPL and DLET
  of one get AJ, as on IMS.
* **Direct dependents** and **subset pointers**: command codes R (start at the pointer), S
  (set it), M (move it past the segment), Z (reset), W (set when unset), with the pointer
  numbers of `SSPTR=` on the SEGM and the SENSEG; a pointer the segment does not have, or the
  PCB is not sensitive to, is AJ; an ISRT with R goes in front of the subset; deleting the
  segment a pointer points to moves the pointer to the next twin.
* **Variable-length segments**, and the MSDB commit view (`VIEW=MSDB` on a DEDB PCB: REPL
  takes effect at the sync point).
* **Positioning**: `POS=` is disregarded on a DEDB PCB, as IMS disregards it; the database
  decides. A DEDB with more than two dependent segment types runs with multiple positioning
  (IMS 15.5 Application Programming, "Multiple positioning", p.250, and Application
  Programming APIs, "DB PCB statement", `POS=`, p.678, agree). A DEDB whose dependents form one
  path (one dependent type, or two in a chain) runs with single positioning, which gives the
  same results there. For two dependent types under the root the two pages differ (multiple
  positioning only, p.250; single, p.678): each call runs under both readings, and a call the
  two answer differently is refused with AO naming both pages. An unqualified GNP after a GNP
  that ended GE ends GE again, as the reference run of suite fp1 shows
  ([status code coverage](dli-coverage.md)).

## Fast Path: MSDBs

Non-terminal-related main storage databases (`REL=NO`): root-only databases in key order,
loaded from MSDBINIT records (`oliviadb_load_msdbinit`). The call rules are IMS's: GNP is AD,
two SSAs FT, command codes and Boolean operators AJ; REPL takes effect at the sync point and
releases the segment (a second REPL is DJ); PROCOPT G and R only.

## FLD

The field call of DEDBs and MSDBs: it finds the segment as GHU does, then verifies fields (E,
G, H, L, M, N against the data as it was before the call) and changes them (+, -, =) at the
sync point. A failed verification gives FE with the field search argument's status byte and
changes nothing; an unknown field FN; an overflow found at the sync point FA, with the
interval backed out.

**A verification that held at the call and fails at the sync point** (another program changed
the field in between): IMS backs the unit of work out and reprocesses it. OliviaDB backs it out
and the sync call (CHKP, SYNC, or the end of the program) fails with AO and an error that asks
the host to run the unit of work again.

## BMP or batch

IMS gives a **DB batch program** no access to DEDBs or MSDBs. A program is a batch program
unless its host says otherwise; its calls on a DEDB or MSDB get AO with that reason. The host
says the program runs as a **BMP** with `oliviadb_set_bmp(prog, 1)` after scheduling (C ABI 15;
Rust `Program::set_bmp`), or that the whole system is online with `oliviadb_set_online(sys, 1)`.
A BMP that ends with Fast Path changes after its last sync point ends abnormally: U1008,
`oliviadb_terminate` returns -1 and its changes since that sync point are backed out. Issue a
SYNC or CHKP before the end.

```c
oliviadb_program *p = oliviadb_schedule(sys, "FPPSB", OLIVIADB_RUNTIME_EBCDIC);
oliviadb_set_bmp(p, 1);              /* a BMP: DEDB and MSDB calls allowed */
/* ... CBLTDLI calls ... then a SYNC or CHKP ... */
if (oliviadb_terminate(p) != 0)      /* U1008: Fast Path changes after the last sync point */
    fprintf(stderr, "%s\n", oliviadb_last_error());
```

## HALDB

* **Partitions** are defined as IMS defines them in RECON, with the DBRC commands' text:
  `oliviadb_define_partitions(sys, text, runtime)` before the database is first used.

  ```text
  INIT.DB DBD(CUSTDB) TYPHALDB
  INIT.PART DBD(CUSTDB) PART(CUSTA) KEYSTRNG(C00004)
  INIT.PART DBD(CUSTDB) PART(CUSTB) KEYSTRNG(X'FF')
  ```

  A root goes to the first partition whose high key (`KEYSTRNG`, padded with X'FF') is at or
  above its key; a key no partition takes is FM. The store keeps the definition; a different
  one later is refused (repartitioning is an unload and a reload).
* **A partition selection exit** (`PARTSEL(exit)` on INIT.DB, or `PSNAME=` on the DBD) chooses
  the partition instead: `oliviadb_register_partition_selector2(sys, name, select, next, ctx)`
  (C ABI 15). `select` gets the root key and sets the partition ID (1, 2, ... in INIT.PART
  order; 0: FM); `next` gives the order sequential processing visits the partitions in, as
  IMS asks an exit for the first and the next partition. An order that leaves a partition out
  or names one twice is refused when the database is first used. The older
  `oliviadb_register_partition_selector` (no `next`) visits them in partition ID order.
* **Order of roots**: PHIDAM by key across partitions with high keys, partition by partition
  with an exit; PHDAM partition by partition, randomized within (each partition's randomizing
  module must be registered).
* **HALDB control statements** (`HALDB PCB=(nnn,partition)`, the DFSHALDB data set):
  `oliviadb_set_haldb_control(sys, text)` restricts a PCB to one partition for programs
  scheduled afterwards; GB at the partition's end, FM for another partition's record.
* Loads go in key sequence within a partition; a logical child in a load's input is LF.

## What is refused

| What | Why |
|---|---|
| A DEDB, MSDB or HALDB database without the Enterprise extensions | the open core does not have them; the error names the extension |
| DEDB or MSDB calls from a DB batch program | IMS does not allow them (Application Programming, "DB batch processing"): AO |
| A BMP ending with Fast Path changes after its last sync point | U1008, as IMS |
| A call on a DEDB with two dependent types under the root that single and multiple positioning answer differently | the manuals differ there (Application Programming p.250, Application Programming APIs p.678): AO, naming both pages |
| Terminal-related MSDBs, HSSP, DEDB areas as separate units, the Fast Path buffer statuses (FD, FF, FH, FI, FP, FR, FS, FV, FW, FY), GC | not built ([status code coverage](dli-coverage.md)) |
| Repartitioning a HALDB in place | an unload and a reload |

## Where this is tested

The examples on this page need the Enterprise build, so this documentation's CI, which builds
the open core, does not run them. OliviaDB Enterprise's own test suite runs every rule above
(`oliviadb-dli-fp`: `tests/fastpath.rs`, `msdb.rs`, `haldb.rs`, `dedb_positioning.rs`; the C ABI
in `oliviadb-dli-ffi-ent`: `tests/haldb_abi.rs`, `ext_abi.rs`), and the reference replay compares
the Fast Path runs of a real IMS (suite fp1, a DEDB with sequential dependents and subset
pointers) call by call.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, run our Fast Path BMP against OliviaDB Enterprise:
    link the host with liboliviadb_dli_enterprise, mark the program a BMP with
    oliviadb_set_bmp, register the DEDB's randomizing module, define our HALDB partitions from
    the RECON listing as INIT.DB/INIT.PART text, and compare every status and record with the
    program's run on IMS.
    ```
