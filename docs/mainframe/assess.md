<!-- SPDX-License-Identifier: Apache-2.0 -->
# Stage 1: Assess

Before anything moves, you need three answers: **what the application is made of** (databases,
PSBs, programs, call interfaces, randomizing routines, indexes, logical relationships, GSAM
data sets), **what OliviaDB does with each part** (runs it in the open core, needs OliviaDB
Enterprise, refuses it, or has it only as planned work), and **how much data there is**. This
page gets each answer with commands you can rerun whenever the sources change.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/mainframe-assess.svg"

<figcaption>The DBDs, PSBs, programs and data go through an inventory and oliviadb schema export; every part comes out as open core, Enterprise, or refused or planned</figcaption>
</figure>

**You are done when** you have a table with one row per database and per program, each marked
open core, Enterprise, refused (with the reason) or planned (with its issue), and a size
estimate per database checked against a sample load.

Also find out, because they decide the data's representation in [stage 2](target.md):

- [ ] Which EBCDIC code page the data is in. OliviaDB converts 037 only
      ([code pages](target.md#code-pages)).
- [ ] Which key and search fields mix letters with digits, upper with lower case, or hold
      special or national characters: in ASCII they sort differently
      ([key order](target.md#key-order-what-ascii-be-changes)).
- [ ] Which programs match database records against sorted files, check their sequence, or
      read ranges by key.

## 1. Collect the sources

Copy these from the mainframe as text (a text transfer that converts EBCDIC to your
platform's character set is right for sources; data comes later, in binary):

| What | Where it goes | Notes |
|---|---|---|
| DBDGEN sources, one member per database | `lib/NAME.dbd` | including index databases (`ACCESS=INDEX`) and logical databases (`ACCESS=LOGICAL`) |
| PSBGEN sources, one member per PSB | `lib/NAME.psb` | the PSBs the programs schedule, not the ACBs |
| Program sources | `src/` | COBOL (`.cbl`, `.cob`), PL/I (`.pli`), assembler (`.asm`), C (`.c`) |
| Randomizing routines named by `RMNAME=` | `randomizers/` | the source of the installation's own routines; for a routine you only have as a load module, see [stage 3](definitions.md#2-randomizing-routines) |
| Copybooks and includes of the segment layouts | `copy/` | for field meanings later ([layouts and copybooks](../layouts.md)) |
| The JCL of the DL/I steps | `jcl/` | which program runs with which PSB, which DDs, in what order |

DBDGEN and PSBGEN statements keep their assembler format: a statement ends at column 71, and
column 72 marks a continuation. A line that runs past column 71 is cut there, and the error
names the line (`DBD line 1: expected ',' or ')' in list`). Keep the members as they are on
the mainframe and this does not happen.

This rehearsal's library: the parts database (HIDAM), the orders database (HDAM, placed by the
installation's randomizing module `ORDRAND`), a report PSB and an order PSB.

<!-- test: guide-mainframe/lib/PARTDB.dbd -->
```text
         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=20
         FIELD NAME=(PARTNO,SEQ,U),BYTES=6,START=1
         FIELD NAME=DESC,BYTES=14,START=7
         SEGM  NAME=STOCK,PARENT=PART,BYTES=10
         FIELD NAME=(LOC,SEQ,U),BYTES=4,START=1
         FIELD NAME=QTY,BYTES=6,START=5
         DBDGEN
         FINISH
         END
```

<!-- test: guide-mainframe/lib/ORDDB.dbd -->
```text
         DBD   NAME=ORDDB,ACCESS=(HDAM,VSAM),RMNAME=(ORDRAND,2,50,400)
         SEGM  NAME=ORDER,PARENT=0,BYTES=14
         FIELD NAME=(ORDNO,SEQ,U),BYTES=8,START=1
         FIELD NAME=PARTNO,BYTES=6,START=9
         DBDGEN
         FINISH
         END
```

<!-- test: guide-mainframe/lib/RPTPSB.psb -->
```text
         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=G,KEYLEN=10
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=STOCK,PARENT=PART
         PSBGEN LANG=COBOL,PSBNAME=RPTPSB
         END
```

<!-- test: guide-mainframe/lib/ORDPSB.psb -->
```text
         PCB   TYPE=DB,DBDNAME=ORDDB,PROCOPT=A,KEYLEN=8,POS=M
         SENSEG NAME=ORDER,PARENT=0
         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=G,KEYLEN=10
         SENSEG NAME=PART,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=ORDPSB
         END
```

What the statements say:

* `DBD NAME=...,ACCESS=(HIDAM,VSAM)`: the database and its organization. `RMNAME=(ORDRAND,2,50,400)`
  on an HDAM database: the randomizing module that places the roots, then root anchor points per
  block (2), blocks in the root addressable area (50) and the bytes a database record may take
  there before it overflows (400).
* `SEGM NAME=...,PARENT=...,BYTES=n`: a segment type, its parent (`0`: the root) and its length.
* `FIELD NAME=(PARTNO,SEQ,U),BYTES=6,START=1`: a field at byte 1, 6 bytes; `SEQ,U` makes it the
  unique sequence field the segments are kept in order by.
* `PCB TYPE=DB,DBDNAME=...,PROCOPT=G,KEYLEN=10`: one database for the program, the calls it may
  make (`G` get, `A` all), the longest concatenated key; `POS=M` multiple positioning.
* `SENSEG`: the segment types the program may see.

The rehearsal's programs: the report program of [stage 5](programs.md), and an order entry
program written with `EXEC DLI` commands, of which only the first lines matter here:

<!-- test: guide-mainframe/src/ORDENT.cbl -->
```cobol
      *    An order entry program written with DL/I commands, not calls.
           EXEC DLI GU USING PCB(1) SEGMENT(ORDER) INTO(ORDER-IO)
                WHERE(ORDNO = WS-ORDNO)
           END-EXEC.
```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, set up the migration workspace: copy the DBDGEN and
    PSBGEN members I put in ims/dbdlib and ims/psblib into lib/ as NAME.dbd and NAME.psb, the
    program sources into src/, the copybooks into copy/ and the JCL into jcl/. Keep columns 1
    to 72 exactly as they are. List any member longer than 72 columns or with characters that
    did not convert, and tell me which JCL step runs which program with which PSB.
    ```

## 2. Inventory the application

The script below reads the library and the sources and prints one line per database, PSB and
program interface. It is plain `sh` and `awk`, so it runs anywhere; keep it with the migration
and rerun it when a source changes.

<!-- test: guide-mainframe/inventory.sh -->
```sh
#!/bin/sh
# Inventory of an IMS application: usage: sh inventory.sh [LIBDIR [SRCDIR]] (lib, src)
lib=${1:-lib} src=${2:-src}
echo "== databases (DBD, access, randomizing module, indexes, logical)"
for f in "$lib"/*.dbd; do
  awk '
    $1 == "DBD"    { match($0, /NAME=[A-Z0-9@#$]+/); name = substr($0, RSTART + 5, RLENGTH - 5)
                     match($0, /ACCESS=\(?[A-Z]+/); acc = substr($0, RSTART + 7, RLENGTH - 7); sub(/^\(/, "", acc)
                     if (match($0, /RMNAME=\(?[A-Z0-9@#$]+/)) { rm = substr($0, RSTART + 7, RLENGTH - 7); sub(/^\(/, "", rm) } }
    $1 == "LCHILD" { lc++ }
    $1 == "XDFLD"  { xd++ }
    $1 == "SEGM"   { segs++ }
    END { printf "%-8s %-8s segments=%d randomizer=%s xdfld=%d lchild=%d\n", name, acc, segs, (rm == "" ? "-" : rm), xd, lc }
  ' "$f"
done
echo "== PSBs (PCBs, processing options, multiple positioning)"
for f in "$lib"/*.psb; do
  awk '
    $1 == "PCB"    { pcb++; if (match($0, /DBDNAME=[A-Z0-9@#$]+/)) dbs = dbs (dbs == "" ? "" : ",") substr($0, RSTART + 8, RLENGTH - 8)
                     if ($0 ~ /POS=M/) posm++; if ($0 ~ /PROCSEQ=/) seq++ }
    $1 == "PSBGEN" { match($0, /PSBNAME=[A-Z0-9@#$]+/); name = substr($0, RSTART + 8, RLENGTH - 8) }
    END { printf "%-8s pcbs=%d dbs=%s pos_m=%d procseq=%d\n", name, pcb, dbs, posm, seq }
  ' "$f"
done
echo "== programs (DL/I interfaces)"
for f in "$src"/*; do
  case "$f" in *.cbl|*.cob|*.pli|*.asm|*.c) ;; *) continue ;; esac
  for i in CBLTDLI AIBTDLI PLITDLI ASMTDLI CEETDLI "EXEC DLI"; do
    n=$(grep -c "$i" "$f" || true)
    [ "$n" -gt 0 ] && printf '%-12s %-9s %d\n' "${f##*/}" "$i" "$n"
  done
done
exit 0
```

<!-- test: guide-mainframe/10-inventory.sh -->
```sh
sh inventory.sh lib src
```

<!-- test: guide-mainframe/10-inventory.out -->
```text
== databases (DBD, access, randomizing module, indexes, logical)
ORDDB    HDAM     segments=1 randomizer=ORDRAND xdfld=0 lchild=0
PARTDB   HIDAM    segments=2 randomizer=- xdfld=0 lchild=0
== PSBs (PCBs, processing options, multiple positioning)
ORDPSB   pcbs=2 dbs=ORDDB,PARTDB pos_m=1 procseq=0
RPTPSB   pcbs=1 dbs=PARTDB pos_m=0 procseq=0
== programs (DL/I interfaces)
ORDENT.cbl   EXEC DLI  1
PARTRPT.cbl  CBLTDLI   3
```

How to read it:

* **databases**: `xdfld` counts secondary index source fields (`XDFLD` statements), `lchild`
  logical or index children (`LCHILD`); either one means the database comes with an index or a
  logical relationship, and the related DBDs must be in `lib/` too. `randomizer` names the
  module stage 3 must register.
* **PSBs**: `pos_m` counts PCBs with multiple positioning, `procseq` PCBs that read through a
  secondary index. Both are served, with the limits in the table of step 4.
* **programs**: the number of lines naming each interface. `CBLTDLI`, `CEETDLI`, `AIBTDLI`,
  `PLITDLI` and `ASMTDLI` are entry points of the library. `EXEC DLI` is not an entry point:
  [`oliviadb-cobc`](../dli-run.md) translates it into calls in fixed-format COBOL batch programs
  (step 4).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, write inventory.sh from the runbook's Assess page into
    our workspace, run it on lib/ and src/, and turn its output into docs/inventory.md: one
    row per database (organization, randomizing module, secondary indexes, logical
    relationships, GSAM), one per PSB (PCBs, PROCOPT, POS=M, PROCSEQ) and one per program
    (interfaces, the PSB its JCL step schedules). Check every count against the sources by
    hand for two databases and two programs and say so in the file.
    ```

## 3. Read every definition with OliviaDB

`oliviadb schema export` parses every DBD and PSB of the library the way the DL/I layer will,
and writes them in the schema language. A statement it does not understand stops it with the
file and line; a library that exports and checks clean is ready for stage 3.

<!-- test: guide-mainframe/11-export.sh -->
```sh
oliviadb schema export --lib lib --name plant > plant.olv
oliviadb schema check plant.olv
grep -c '^aggregate ' plant.olv
grep '^profile ' plant.olv
```

<!-- test: guide-mainframe/11-export.out -->
```text
plant.olv: ok, 2 aggregates, 0 indexes, 2 profiles
plant.olv: warning: ORDDB: placement has no effect on one node or an HA pair: records stay in key order
plant.olv: warning: no lock file plant.lock: the numbers of the fields are not kept (run `oliviadb schema lock FILE` and commit it)
2
profile ORDPSB for program "ORDPSB" {
profile RPTPSB for program "RPTPSB" {
```

* `--lib lib`: the library directory; `--name plant`: the schema's name.
* `oliviadb schema check`: the file is valid schema language (`ok`, with what it declares). The
  warning is about the HDAM database: its randomizer becomes `placement hash(...)`, which is
  recorded, and records stay in key order on one node or an HA pair.
* Each DBD becomes an `aggregate`, each PSB a `profile ... for program`; the export keeps every
  DBD and PSB attribute with no place in the schema language in `ims {...}` members, so
  nothing is lost. The HDAM database keeps its module in `ims aggregate
  {"access":"HDAM","rmname":{...,"module":"ORDRAND"}}`.

Exit status 0 means every member parsed. Any other status: the message names the member and
line; fix the member (or, if the statement is valid on IMS and OliviaDB does not read it,
that is a finding for step 4).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, run oliviadb schema export --lib lib --name app on our
    library and oliviadb schema check on the result. For every member that fails, give me the
    member, the line, the statement and whether it is valid IMS source; do not edit a member
    to make it pass without telling me what changed and why.
    ```

## 4. Decide what each part needs

Look up every finding of steps 2 and 3 here. The [status code coverage](../dli-coverage.md)
page has the detail, one row per status code with its test or its reason.

| Finding | What OliviaDB does | What to do |
|---|---|---|
| HDAM, HIDAM, HISAM, SHISAM, HSAM, SHSAM, GSAM, INDEX, LOGICAL databases | served (open core) | nothing |
| DEDB or MSDB (Fast Path), PHDAM, PHIDAM or PSINDEX (HALDB) | parsed, then refused when opened or scheduled, naming the extension | OliviaDB Enterprise ([Fast Path and HALDB](../fastpath-haldb.md)) |
| `RMNAME=` naming a module | the database is refused until the module is registered | stage 3, randomizing routines |
| `XDFLD`, `LCHILD` (secondary indexes, logical relationships) | served; index entries and logical links are rebuilt at load | load the related databases together (stage 4) |
| A secondary index maintenance exit (`XDFLD ... EXTRTN=`) | the database is not opened until the exit is registered | register it in the host (C ABI 11, [embedding](../integration.md#c-abi-version-11-exit-routines-named-in-a-dbd)) |
| Segment edit/compression routines (`COMPRTN=`) | refused, unless the host declares the routine compression-only (`oliviadb_declare_compression_only`): a routine that only compresses changes nothing a program sees | declare it, or decide with the DBA what an editing routine does and move that into the programs |
| Data Capture exit routines (`EXIT=name`) | refused; `EXIT=*` (logging only) is accepted | remove the exit, or keep `EXIT=*` |
| `POS=M` | served on physical databases; refused when the program is scheduled on HSAM, SHSAM, through a logical database, with `PROCSEQ=`, or on an index database read as a database | change the PSB or the program |
| Variable-length segments | served; in a logical database refused | |
| GSAM | served, through the host's data sets (C ABI 2, `oliviadb_set_dd`) | a GSAM record search argument a program computes from a disk address is not supported |
| `CBLTDLI`, `CEETDLI`, `AIBTDLI`, `PLITDLI`, `ASMTDLI` | entry points of `liboliviadb_dli` | stage 5 |
| `EXEC DLI` (command-level programs) | fixed-format COBOL batch programs: [`oliviadb-cobc`](../dli-run.md) translates the commands into calls. Not translated: `SCHD`, `TERM` (CICS), `SYMCHKP`, `XRST`, `ROLB`, `SETS` and the others [listed there](../dli-run.md#oliviadb-dlipp), PL/I, free-format source | build the programs with `oliviadb-cobc`; for what it does not translate, a rewrite as calls or a translator of your own |
| DL/I from CICS (PCB and TERM scheduling calls), the transaction manager (message queues, message calls, MPP and IFP regions, terminals) | not part of OliviaDB | out of this runbook's scope: the online transaction layer needs a runtime of its own |
| GUR (the IMS catalog), GSCD, the Utility Control Facility | GUR and GSCD get AD; no catalog database | remove the dependency |
| INIT VERSION (database versioning) | BF | remove the dependency |

Then list the status codes the programs test for and look each up on the [coverage
page](../dli-coverage.md#every-status-code). A program that tests for a code OliviaDB never
produces (one of the transaction manager's, say) keeps working; the branch is simply never
taken. Note those branches for stage 6.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, classify every row of docs/inventory.md with the table
    in step 4 of the runbook's Assess page: open core, Enterprise (name the feature), refused
    (name the reason and the change it needs) or planned (name the issue). Then scan src/ for
    every DL/I function code and every status code the programs test, look each up on the
    status code coverage page, and add the result. Show me the rows that block a move.
    ```

## 5. Estimate the size

Start from the occurrences per segment type, as the IMS side reports them (a pointer checker
or the statistics of an unload), and the segment lengths of the DBDs:

<!-- test: guide-mainframe/12-size.sh -->
```sh
# Occurrences per segment type, as the IMS side counts them (a pointer checker or
# unload report): database, segment, count.
cat > counts.csv <<'DATA'
PARTDB,PART,1200000
PARTDB,STOCK,4800000
ORDDB,ORDER,9000000
DATA
# Segment lengths from the DBDs (BYTES=), times the counts: the raw data.
awk 'FNR == 1 { d = "" }
     $1 == "DBD"  { match($0, /NAME=[A-Z0-9]+/); d = substr($0, RSTART + 5, RLENGTH - 5) }
     $1 == "SEGM" { match($0, /NAME=[A-Z0-9]+/); s = substr($0, RSTART + 5, RLENGTH - 5)
                    match($0, /BYTES=[0-9]+/); len[d "," s] = substr($0, RSTART + 6, RLENGTH - 6) }
     FILENAME == "counts.csv" { split($0, c, ","); b = c[3] * len[c[1] "," c[2]]; total += b
                    printf "%-7s %-6s %9d x %3d bytes = %6.1f MB\n", c[1], c[2], c[3], len[c[1] "," c[2]], b / 1e6 }
     END { printf "raw data %.1f MB\n", total / 1e6 }' lib/*.dbd counts.csv
```

<!-- test: guide-mainframe/12-size.out -->
```text
PARTDB  PART     1200000 x  20 bytes =   24.0 MB
PARTDB  STOCK    4800000 x  10 bytes =   48.0 MB
ORDDB   ORDER    9000000 x  14 bytes =  126.0 MB
raw data 198.0 MB
```

That is the data alone. What the store takes on disk depends on keys, history and compaction,
so measure it: load a sample of each database in stage 4 (a few per cent of the roots),
read the store's size with `du -sh` on its directory, and scale by the share of roots you
loaded. Plan the disk for **at least twice the data**, for its history, the write-ahead logs
and room for compaction ([operate, sizing](../operate.md#sizing)), plus the backups and, if
you keep them, the point-in-time logs of stage 8. Variable-length segments: use their average
length, not `BYTES=`'s maximum.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, build counts.csv from the segment counts in the IMS
    statistics I put in ims/stats/, run the sizing script of the runbook's Assess page, and
    after the sample load of stage 4 measure each store with du and scale it to the full
    database. Give me the disk to order per environment (rehearsal, production, backups) with
    the factor of two the runbook asks for.
    ```

Next: [stage 2, prepare the target](target.md).
