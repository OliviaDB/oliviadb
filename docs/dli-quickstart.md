<!-- SPDX-License-Identifier: Apache-2.0 -->
# Start: a COBOL DL/I program

This page takes a COBOL program that calls `CBLTDLI`, as it runs on IMS, and runs it on
OliviaDB: first in its own process, as a batch DL/I step runs, then unchanged through a
server, as online programs share IMS. Then you read what it wrote over HTTP, check the store,
and move the data to another store with an extract and a load. About 15 minutes. Why and
when you would do this: [Legacy & DL/I](legacy.md).

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/dli-start.svg"

<figcaption>The six steps of this page: the same program runs in process (3) and through a server (4)</figcaption>
</figure>

**What you need**

* A release archive of OliviaDB for your platform ([run the server](run.md)): it holds
  `oliviadb`, `oliviadb-server`, the library `liboliviadb_dli` (`.so` on Linux, `.dylib` on
  macOS) and its header `oliviadb_dli.h`, side by side. Point `OLIVIADB_HOME` at the directory
  you unpacked and put it on `PATH`:

    ```sh
    export OLIVIADB_HOME=$PWD/oliviadb-v0.7.1-x86_64-unknown-linux-gnu
    export PATH=$OLIVIADB_HOME:$PATH
    ```

* GnuCOBOL 3.1 or later (`cobc`: `apt install gnucobol` or `brew install gnucobol`), a C
  compiler, `curl` and `openssl`.

Every block below is run in CI, in order, in one empty directory (`tools/docs-snippets.py`,
group `guide-dli`): what it prints is what this page shows.

Writing new code against an existing DBD? [Generate typed code from the DBD, PSB and copybooks](dli-codegen.md)
(Java, Python, Rust, TypeScript).

## 1. The database and the PSB

A DL/I database is described by a DBD; a program's view of it by a PSB. Both are the
DBDGEN and PSBGEN source as on IMS, unchanged, in a library directory `lib/`. This one is a
parts database: a `PART` root with `STOCK` children, keyed by part number and location.

<!-- test: guide-dli/lib/PARTDB.dbd -->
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

<!-- test: guide-dli/lib/PARTPSB.psb -->
```text
         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=10
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=STOCK,PARENT=PART
         PSBGEN LANG=COBOL,PSBNAME=PARTPSB
         END
```

* `SEGM ... PARENT=0` is the root; `FIELD NAME=(PARTNO,SEQ,U)` its sequence field (unique), the
  key segments are kept in order by. `BYTES` and `START` place a field in the segment.
* `PCB TYPE=DB` gives the program one database; `SENSEG` the segment types it may see;
  `PROCOPT=A` all calls (get, insert, replace, delete); `KEYLEN` the longest concatenated key.

To see what OliviaDB made of them, export them to the schema language (the form new
applications and profiles are written in):

<!-- test: guide-dli/01-export.sh -->
```sh
oliviadb schema export --lib lib --name parts
```

<!-- test: guide-dli/01-export.out -->
```text
schema parts version 1

aggregate PARTDB root PART {
  ims aggregate {"access":"HIDAM"}
  key PARTNO: bytes(6) format 1
  ims {"bytes":20,"insert":"LAST","rules":"LLL"}
  PARTNO: string(6) ims {"bytes":6,"seq":"U","start":1,"type":"C"}
  DESC: string(14) ims {"bytes":14,"start":7,"type":"C"}
  child STOCK [LOC: bytes(4)] unique format 1 {
    ims {"bytes":10,"insert":"LAST","rules":"LLL"}
    LOC: string(4) ims {"bytes":4,"seq":"U","start":1,"type":"C"}
    QTY: string(6) ims {"bytes":6,"start":5,"type":"C"}
  }
}

profile PARTPSB for program "PARTPSB" {
  consistency strong
  txn scope cross
  ims {"cmpat":false,"lang":"COBOL","pcb":[{"dbd":"PARTDB","keylen":10,"kind":"DB","procopt":"A","senseg":[{"name":"PART"},{"name":"STOCK","parent":"PART"}]}]}
  get PARTDB/{PARTNO}
  list PARTDB scan
  insert PARTDB
  update PARTDB/{PARTNO}
  delete PARTDB/{PARTNO}
  get PARTDB/{PARTNO}/STOCK/{LOC}
  list PARTDB/{PARTNO}/STOCK
  insert PARTDB/{PARTNO}/STOCK
  update PARTDB/{PARTNO}/STOCK/{LOC}
  delete PARTDB/{PARTNO}/STOCK/{LOC}
}
```

The DBD is an aggregate, its segments node types, the sequence fields keys (`format 1`: the
key's bytes, as DL/I compares them); the PSB is a profile for the program, one grant per
call its PROCOPT allows. `ims {...}` keeps every DBD and PSB attribute that has no place in
the schema language, so nothing is lost. `txn scope cross`: a sync point commits every
record the program changed, as on IMS.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, copy the DBDGEN and PSBGEN sources of ims/ into lib/,
    run `oliviadb schema export --lib lib`, and tell me for each PSB which segments and calls
    it grants. Name any DBD or PSB statement that is refused.
    ```

## 2. The program

The program inserts two parts and a stock record, reads them back with GU and GN, replaces
one part and deletes the other. It is ordinary IMS COBOL, unchanged: no call passes an
argument count. The library asks GnuCOBOL how many arguments each `CALL` passed
(`cob_get_num_params`), as IMS finds the end of the parameter list. (A runtime that cannot
tell needs the count first in every call, the optional parmcount of IMS; see
[the languages and their entry points](mainframe/programs.md#the-languages-and-their-entry-points).) An unqualified GN that goes up to a higher
level returns GA ("IMS crossed a hierarchic boundary into a higher level"), the end of the
database GB (IMS 15.5 Messages and Codes, Volume 4, Chapter 9 "DL/I status codes", GA
p.157).

The status is in the PCB, as in IMS: IMS's COBOL interface routine does not return it as a
result (of the C routine `ctdli` the manual says: "Unlike the COBOL, PL/I, and Pascal interface
routines, ctdli also returns the status code as its result"; IMS 15.1 Application Programming,
chapter 11, C language example, note 8). GnuCOBOL stores the integer a called routine returns in
`RETURN-CODE`, so a `CALL 'CBLTDLI'` from COBOL returns 0 for a status code, and `RETURN-CODE`
is not changed into the two status characters as a number. What the manual leaves open is what
the COBOL routine returns instead (register 15 is not described for it); only `CBLTDLI` is
changed, `CEETDLI`, `ASMTDLI` and `AIBTDLI` keep returning the status. C callers get the status
as the result, as `ctdli` does. Several units of work in one process (a call of a C function
that runs `oliviadb_backout` between them) work with calls that carry no count.

<!-- test: guide-dli/PARTPGM.cbl -->
```cobol
       IDENTIFICATION DIVISION.
       PROGRAM-ID. PARTPGM.
       DATA DIVISION.
       WORKING-STORAGE SECTION.
       01  GU-FUNC    PIC X(4) VALUE 'GU  '.
       01  GN-FUNC    PIC X(4) VALUE 'GN  '.
       01  GHU-FUNC   PIC X(4) VALUE 'GHU '.
       01  ISRT-FUNC  PIC X(4) VALUE 'ISRT'.
       01  REPL-FUNC  PIC X(4) VALUE 'REPL'.
       01  DLET-FUNC  PIC X(4) VALUE 'DLET'.
       01  PART-SSA   PIC X(9)  VALUE 'PART     '.
       01  STOCK-SSA  PIC X(9)  VALUE 'STOCK    '.
       01  PART-Q.
           05 FILLER  PIC X(19) VALUE 'PART    (PARTNO  = '.
           05 Q-KEY   PIC X(6).
           05 FILLER  PIC X     VALUE ')'.
       01  PART-IO.
           05 PARTNO  PIC X(6).
           05 PDESC   PIC X(14).
       01  STOCK-IO.
           05 LOC     PIC X(4).
           05 QTY     PIC X(6).
       LINKAGE SECTION.
       01  DBPCB.
           05 DBD-NAME   PIC X(8).
           05 SEG-LEVEL  PIC X(2).
           05 STATUS-CD  PIC X(2).
           05 FILLER     PIC X(28).
       PROCEDURE DIVISION USING DBPCB.
      *    Insert two parts, each with a stock record.
           MOVE 'P00001BOLT          ' TO PART-IO
           CALL 'CBLTDLI' USING ISRT-FUNC DBPCB PART-IO PART-SSA
           MOVE 'A1  000010' TO STOCK-IO
           MOVE 'P00001' TO Q-KEY
           CALL 'CBLTDLI' USING ISRT-FUNC DBPCB STOCK-IO
                                PART-Q STOCK-SSA
           MOVE 'P00002NUT           ' TO PART-IO
           CALL 'CBLTDLI' USING ISRT-FUNC DBPCB PART-IO PART-SSA
           DISPLAY 'ISRT ' STATUS-CD
      *    Read one part back by key, then the database in sequence.
           MOVE 'P00001' TO Q-KEY
           CALL 'CBLTDLI' USING GU-FUNC DBPCB PART-IO PART-Q
           DISPLAY 'GU   ' STATUS-CD ' ' PART-IO
      *    GA: an unqualified GN went up a level; GB: the end.
           PERFORM UNTIL STATUS-CD NOT = SPACES AND STATUS-CD NOT = 'GA'
               MOVE SPACES TO PART-IO
               CALL 'CBLTDLI' USING GN-FUNC DBPCB PART-IO
               IF STATUS-CD NOT = 'GB'
                   DISPLAY 'GN   ' STATUS-CD ' ' PART-IO
               END-IF
           END-PERFORM
      *    Replace a part's description, then delete the other part.
           MOVE 'P00002' TO Q-KEY
           CALL 'CBLTDLI' USING GHU-FUNC DBPCB PART-IO PART-Q
           MOVE 'HEX NUT' TO PDESC
           CALL 'CBLTDLI' USING REPL-FUNC DBPCB PART-IO
           DISPLAY 'REPL ' STATUS-CD
           MOVE 'P00001' TO Q-KEY
           CALL 'CBLTDLI' USING GHU-FUNC DBPCB PART-IO PART-Q
           CALL 'CBLTDLI' USING DLET-FUNC DBPCB PART-IO
           DISPLAY 'DLET ' STATUS-CD
           GOBACK.
```

On IMS the region controller schedules the PSB and calls the program with its PCB list.
Here a small C host does that:

<!-- test: guide-dli/run.c -->
```c
/* Runs the COBOL program PARTPGM against OliviaDB: opens the database directory,
 * loads the DBD and PSB, schedules PARTPSB, and calls the program with its PCB.
 * usage: run <database directory> <library directory> */
/* libcob.h of GnuCOBOL 3.1 uses size_t without including its header. */
#include <stddef.h>
#include <libcob.h>
#include <stdio.h>
#include "oliviadb_dli.h"

extern int PARTPGM(void *pcb);

int main(int argc, char **argv) {
    if (argc < 3) return 2;
    cob_init(0, NULL);
    oliviadb_system *sys = oliviadb_open(argv[1], 1);
    if (!sys || oliviadb_load_library(sys, argv[2]) != 0) {
        fprintf(stderr, "%s\n", oliviadb_last_error());
        return 1;
    }
    /* GnuCOBOL: ASCII data, big-endian binary items. */
    oliviadb_program *prog = oliviadb_schedule(sys, "PARTPSB", OLIVIADB_RUNTIME_ASCII_BE);
    if (!prog) {
        fprintf(stderr, "%s\n", oliviadb_last_error());
        return 1;
    }
    oliviadb_set_current(prog); /* CBLTDLI calls go to this program */
    PARTPGM(oliviadb_pcb_address(prog, 1));
    int rc = oliviadb_terminate(prog); /* commits */
    oliviadb_close(sys);
    return rc == 0 ? 0 : 1;
}
```

* `oliviadb_open` opens the store, a directory (created when missing); `oliviadb_load_library`
  reads `lib/`.
* `oliviadb_schedule` schedules the PSB with the data's representation:
  `OLIVIADB_RUNTIME_ASCII_BE` for GnuCOBOL (ASCII text, big-endian binary items),
  `OLIVIADB_RUNTIME_EBCDIC` for data as the mainframe wrote it.
* `oliviadb_pcb_address(prog, 1)` is the first database PCB (0 is the I/O PCB);
  `oliviadb_terminate` commits, as the program's normal end does on IMS.

Build both with GnuCOBOL against the library:

<!-- test: guide-dli/02-build.sh -->
```sh
cobc -x -o run run.c PARTPGM.cbl -I "$OLIVIADB_HOME" -L "$OLIVIADB_HOME" -loliviadb_dli \
  -Q -Wl,-rpath,"$OLIVIADB_HOME"
```

The run path (`-Wl,-rpath`, passed to the linker with cobc's `-Q`) is where the program finds
the shared library when it runs; without it, set `LD_LIBRARY_PATH` (Linux) or
`DYLD_LIBRARY_PATH` (macOS) to that directory. A COBOL `CALL` does not use C's variadic
convention; `CBLTDLI` takes such calls on every platform (C ABI 13 and later), see
[embedding the DL/I layer](integration.md).

## 3. Run it in process

<!-- test: guide-dli/03-run.sh -->
```sh
./run parts lib
```

<!-- test: guide-dli/03-run.out -->
```text
ISRT   
GU      P00001BOLT          
GN      A1  000010
GN   GA P00002NUT           
REPL   
DLET   
```

The program ran in its own process, on the store `parts/` it created. Blank statuses are
successful calls; `GA` is the GN that left part P00001's stock for the next part. While it
runs, the process holds the store: a second program, or a server, that opens `parts/` at
the same time is refused with `store parts is open in process PID` (one opener per store).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, build src/PARTUPD.cbl with GnuCOBOL against
    liboliviadb_dli and the host run.c from the docs' start page, run it against a new store
    with the DBDs and PSBs in lib/, and compare every status code it prints with the
    statuses the same program printed on IMS (ims/expected/PARTUPD.out).
    ```

## 4. Run it through a server

Many programs at once, and new applications beside them, share one server that holds the
store. The server's configuration names the store, the library and, per API key, the PSBs it
may schedule:

<!-- test: guide-dli/04-server.sh -->
```sh
# An API key for the batch programs: you keep the key, the server gets its hash.
(umask 077; openssl rand -hex 24 > api-key)
cat > config.json <<EOF
{"listen": "127.0.0.1:8080", "dir": "data",
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key - < api-key)",
               "tenant": "acme", "principal": "batch", "scopes": ["read", "write"]}],
 "dli": {"store": "parts", "library": "lib", "runtime": "ascii-be",
         "views": {"acme": {"batch": "view.psb"}},
         "programs": {"unix": "dli.sock", "record_prefetch_bytes": 262144, "pattern_bytes": 262144,
                      "grants": {"acme": {"batch": ["PARTPSB"]}}}}}
EOF
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
# Ready when /readyz answers (at most 30 seconds).
for i in $(seq 150); do curl -fsS http://127.0.0.1:8080/readyz >/dev/null 2>&1 && break; sleep 0.2; done
curl -fsS http://127.0.0.1:8080/readyz
```

* `dli.store`: the store the program wrote in step 3; `library`: the DBD and PSB sources;
  `runtime`: the data's representation, as the programs schedule it (`ebcdic`, the default,
  `ascii-be`, `ascii-le`).
* `scopes`: the programs of step 6 change data, so the key has `write`; see "Grants and scopes" below.
* `programs.grants`: the PSBs each principal of a tenant may schedule (`acme` and `batch`, the
  tenant and the principal of the API key); see "Who an entry is for" below. `programs.unix`: a Unix socket for programs on the server's host (no TLS: its file
  permissions guard it; the key is still checked). The operating system limits the length of the socket's
  path (`sun_path`: 104 bytes on macOS, 108 on Linux; `unix(7)`, `unix(4)`); a longer path stops the server at
  its start with `path must be shorter than SUN_LEN`. A relative path is resolved against the directory of the
  configuration, so a deep directory cannot make it shorter: give a short absolute path (`/run/oliviadb/dli.sock`). Programs on other hosts use the native
  protocol over TLS (`native_listen`, port 7655, with `tls` configured).
* `programs.record_prefetch_bytes`: the most bytes the server sends ahead of a program that
  reads a whole database record (see "Fewer round trips" below); 262144 is the default, 0 turns it
  off. `programs.pattern_bytes`: the same for the call patterns of a program ("Patterns" below).
* `views`: who may read the databases over HTTP, and through which view PSB (step 5).
* The server holds `parts/` while it runs: in-process programs cannot open it until it stops.

The view PSB is a PSB with read-only PROCOPT and OliviaDB's `ROWS` statement (which records
the reader sees; `ALL=YES` all of them):

<!-- test: guide-dli/view.psb -->
```text
         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=G,KEYLEN=10
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=STOCK,PARENT=PART
         PSBGEN LANG=COBOL,PSBNAME=PARTVIEW
         ROWS  DBDNAME=PARTDB,ALL=YES
         END
```

Now the same program, not rebuilt, with two settings: where the server is and the key.

<!-- test: guide-dli/05-through-server.sh -->
```sh
OLIVIADB_DLI_SERVER=unix:dli.sock OLIVIADB_DLI_KEY_FILE=api-key ./run parts lib
```

<!-- test: guide-dli/05-through-server.out -->
```text
ISRT II
GU      P00001BOLT          
GN      A1  000010
GN   GA P00002HEX NUT       
REPL   
DLET   
```

The calls ran in the server, on the data of step 3: P00002 is already there (`II` on its
insert: the segment exists), and its description is `HEX NUT`, as step 3's REPL left it.
`./run`'s first argument is not used in this mode: the store is the server's.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, run our DL/I programs through a local oliviadb-server:
    a config with a dli section on store ims-store and library lib/, one API key per job
    with grants for the PSBs it schedules, a Unix socket; then run src/PARTUPD.cbl
    unchanged with OLIVIADB_DLI_SERVER and OLIVIADB_DLI_KEY_FILE and show that its statuses
    match the in-process run.
    ```

## 5. Read the results and check the store

New code reads the same data over HTTP, under the view PSB, without touching the program:

<!-- test: guide-dli/06-read.sh -->
```sh
curl -fsS -H "Authorization: Bearer $(cat api-key)" \
  'http://127.0.0.1:8080/v1/dli/PARTDB/PART/P00002?tree=true' > part.json
cat part.json
grep -q '"DESC":"HEX NUT"' part.json
```

It prints the segment, its fields typed by the DBD and its children (`version` names the
committed state it was read at, `layout` the field layout):

```json
{"children":{"STOCK":[]},"fields":{"DESC":"HEX NUT","PARTNO":"P00002"},"key":{"PARTNO":"P00002"},"layout":"sha256:aa5ae1ae...","path":"PARTDB/PART/P00002","type":"PART","version":"117729105661394944"}
```

`oliviadb check` verifies a store: every segment readable, indexes and logical
relationships consistent. With `--online` it reads a copy, beside the server that holds the
store; `--ascii` because these programs wrote ASCII data:

<!-- test: guide-dli/07-check.sh -->
```sh
oliviadb check --store parts --lib lib --online --ascii
```

```text
oliviadb check at version 117729105661394944
store 0 /tmp/oliviadb-snapshot-39660-1796403602066387000/0: 0 tables, 0 blocks, 9 entries, last version 117729105661394944
database PARTDB: 1 segments, 0 index entries, 0 logical-link entries
result: clean (0 errors, 0 warnings)
```

The exit code says the result: 0 clean, 1 warnings or the check could not run, 2 wrong usage, 3 errors.

## 6. Extract and load

Moving data between stores, and into OliviaDB from IMS, is a load. `oliviadb extract`
writes a database as OliviaDB's text extract (one JSON line per database record, with
its segments nested under `children` in hierarchic sequence, the bytes kept); `oliviadb load` loads it into a store, here a new one:

<!-- test: guide-dli/08-extract-load.sh -->
```sh
oliviadb extract --store parts --lib lib --dbd PARTDB --online --out PARTDB.txt
oliviadb load --store parts-copy --lib lib --in PARTDB.txt --ascii
oliviadb check --store parts-copy --lib lib --ascii
```

```text
oliviadb extract: 1 segments of PARTDB
loaded 1 segments into PARTDB
oliviadb check at version 117729106469060608
store 0 parts-copy: 0 tables, 0 blocks, 4 entries, last version 117729106469060608
database PARTDB: 1 segments, 0 index entries, 0 logical-link entries
result: clean (0 errors, 0 warnings)
```

**Replacing a store that holds data.** `oliviadb load` refuses an extract whose keys are already in the store.
`oliviadb load --replace` puts an extract in place of the store's contents, all or nothing: the
extract is read and checked first, and a refused extract leaves the old contents. Here a second extract
with another description of the same part replaces `parts-copy`. A plain load of it is refused, because
the store already holds that key:

<!-- test: guide-dli/08b-replace.sh -->
```sh
hex=$(printf 'P00002%-14s' WASHER | od -An -tx1 | tr -d ' \n' | tr a-f A-F)
printf '{"dbd":"PARTDB","oliviadb_extract":1,"version":"1"}\n{"data":"x:%s","dbd":"PARTDB","layout":null,"segment":"PART"}\n' "$hex" > WASHER.txt
# The store holds that key: a plain load is refused, and nothing changes.
if oliviadb load --store parts-copy --lib lib --in WASHER.txt --ascii 2>/dev/null; then exit 1; fi
oliviadb extract --store parts-copy --lib lib --dbd PARTDB --online --out before.txt >/dev/null
grep -q 484558204E5554 before.txt
# --replace swaps the contents: the old description is gone, the new one is there.
oliviadb load --store parts-copy --lib lib --in WASHER.txt --ascii --replace
oliviadb extract --store parts-copy --lib lib --dbd PARTDB --online --out after.txt
grep -q "x:$hex" after.txt
! grep -q 484558204E5554 after.txt
oliviadb check --store parts-copy --lib lib --ascii
```

**From IMS.** An HD Reorganization Unload (and HISAM, SHISAM and DEDB unloads) of the
production database loads the same way, with `oliviadb-migrate load --format hd --dbd
PARTDB --in PARTDB.unl --store parts --lib lib` (OliviaDB Enterprise; keys, secondary
indexes and logical relationships are rebuilt, the bytes stay in EBCDIC). Then check the
store as in step 5 and compare record counts and sample records with the source
([operations](operations.md#ims-unloads-and-data-sets-oliviadb-migrate-load-format)).

When you are done, stop the server: `kill $(cat oliviadb.pid)`.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, load the HD unload ims/unload/PARTDB.unl into a new
    store with the DBDs in lib/, run oliviadb check on it, and compare the number of
    segments of each type and ten sampled records with the IMS unload. Report every
    difference.
    ```

## Fewer round trips: read-ahead and the whole record

Through a server every DL/I call is a round trip. Two things cut them down without changing what
a program sees: the same calls, the same statuses, the same data, the same locks as when each
call is made alone (`spec/dli-programs.md` 3.6).

**Read-ahead of a walk.** After a GN, GNP, GHN or GHNP that returned a segment, the server runs
the same call again and sends the results with the answer; the program's next identical calls
are answered from them. How many calls the library asks for follows the program, separately for
each PCB: it starts at 4, doubles while the program takes every result (a sweep of 3,000 roots
takes ten requests), and after a walk that stopped early it becomes the length of that walk, so a
program that reads ten roots at a time is sent about one result it does not use per walk, not a
thousand. A result the program is not given costs it nothing: its locks go (for GHN too) when the
program makes any other call, and another program that needs the record is not made to wait.

**The whole record after a GU.** A program that reads a segment and then its dependents (a GU of
a customer, then GNP until GE) is given the GU and its GNPs in one answer. The library asks for
them once it has seen the program make a GU and then at once an unqualified GNP on a PCB; the
server runs the GNPs under the segment the GU found, up to `programs.record_prefetch_bytes`
bytes (256 KiB by default) and 1,024 calls, and not at all when the PCB is sensitive to one
segment type only. The record is one range of keys, so it is read in one pass. A record the
limit cuts is read on by the walk's read-ahead.

**Patterns: a dossier of several kinds of segment in one request.** The two read-aheads above
only cover calls that repeat unchanged. A program that reads a customer by GU, then its `ACCT`
segments by `GNP` with an SSA, then its `TXN` segments by `GNP` with another, makes calls the
server cannot guess. The library learns them instead: it watches the retrieval calls (GU, GN
and GNP) a program makes on one database PCB. When a call comes again that has the shape of the
one that began the repetition before (a GU of any customer has the same shape), the calls between
are one repetition: each call with its SSAs and the length of its I/O area, and a run of identical
calls (the GNPs of one type until GE) counted as one step that goes on while it succeeds. From the
next repetition on, the first call carries that pattern, the server runs the steps after it, and
its answer holds the results. A pattern that ends where the next call is the first one again (a
walk by GN) goes round and round, up to the window the library asks for, and ends at GB.

Nothing else about the program changes. A result is given to the program only when its next call
is exactly the one the pattern predicted (same function, same SSAs, same I/O area length, same
PCB mask); at the first call that differs the rest is dropped, the server puts the program back
where its own calls would have left it and its locks go, and the call is made as if there had
been no pattern. A GE in the middle goes on to the next step, a GB or any other status ends the
run, and the server never runs a hold call (GHU, GHN, GHNP) or an update ahead: a pattern that
contains one is not run. The locks a program holds and what it reads of another program's
changes are those of calls made one by one, as for the read-aheads above.

When it does not apply: SSAs whose values change from one repetition to the next (a GNP
qualified on a key the program computes) end the pattern at that call, so that part is
read call by call; calls on another PCB, any update or hold call, or a different order break the
repetition in progress and nothing is learned from it; a pattern is kept per program and PCB for
as long as the program runs (a new program starts without one); a PCB with PROCOPT GO, a
Fast Path or GSAM PCB is not run ahead; and the answer stops at `programs.pattern_bytes` and at
the window, which follows the program as the walk's does.

A pattern run that `programs.pattern_bytes` cuts short while the pattern has steps left is not
answered when every step of the pattern is the same call as its first and that call is a GN or
GNP: the server runs the ordinary read-ahead of that call instead (the next calls), so a small
`pattern_bytes` does not turn one request into two. It is then not counted as a pattern hit. A
pattern that starts with a GU, or has other steps, is answered with the cut run itself: the
ordinary read-ahead of a GU is the unqualified GNPs of the record walk, and the client gives a
result only to the call of the step it belongs to (0.6.0 answered it with the record walk, and
a qualified GNP was given the segments of other types).

A variable fills every setting the connect options do not give (also when options are passed, as the Python `Library.connect()` always does); an option wins over its variable.

| Switch | Where | Effect |
|---|---|---|
| `OLIVIADB_DLI_COMPACT=0` / `1` | library (also the connect option `compact`) | `0`: do not ask for the compact call frames: every call sends its mask and areas whole. `1`: ask for them on a Unix socket or loopback address too, where the library does not by itself |
| `OLIVIADB_DLI_PATTERN=0` | library (also the connect option `pattern`) | learn no patterns and send none |
| `programs.pattern_bytes` | server configuration | the most bytes of one pattern's results sent ahead; `0` turns it off and the server does not offer it |

The admin statistics count `pattern_learned` (patterns the server was sent that differ from the
last one on the PCB), `pattern_aheads`, `pattern_hits` (a pattern's results given in full),
`pattern_misses` (some left) and `pattern_unused` (the results left). The test
`a_repeated_dossier_is_read_in_one_request_after_its_pattern_is_learned` reads 60 customers and
their accounts with and without it; the numbers are in the [benchmarks](benchmarks.md).

For DL/I programs run in their own process, measured against a DL/I-to-JDBC adapter on PostgreSQL, see [the evidence page](performance.md).

| Switch | Where | Effect |
|---|---|---|
| `OLIVIADB_DLI_READ_AHEAD=N` | library | the most calls asked for at once, 1024 by default; `0`: no read-ahead of any kind |
| `OLIVIADB_DLI_RECORD_PREFETCH=0` | library (also the connect option `record_prefetch`) | never ask for the record after a GU; walks are still read ahead |
| `programs.record_prefetch_bytes` | server configuration | the most bytes of one record sent ahead; `0` turns the server's side off |

Both are on by default; set the switches to see what a program does without them. The server's
admin statistics (`GET /v1/admin/stats`, section `dli_server`) count `requests` (round trips),
`read_aheads`, `ahead_results` and `ahead_unused` (results sent and not used), so the round trips
of a dossier are the difference of `requests` over the dossiers read. The settings above are in
the table below, and the `programs.record_prefetch_bytes` key is in the configuration of step 4.

## Every setting

**The library** (`liboliviadb_dli`, and the Rust, Java and Python bindings that load it):

| Setting | Default | Effect | Turn off |
|---|---|---|---|
| `OLIVIADB_DLI_SERVER` | unset: in process | `host:port` (native protocol over TLS) or `unix:/path`: every call goes to that server | unset it |
| `OLIVIADB_DLI_KEY` | unset | the API key for the server | unset |
| `OLIVIADB_DLI_KEY_FILE` | unset | a file holding the key (kept out of child processes' environments); preferred | unset |
| `OLIVIADB_DLI_CA_FILE` | the platform's roots | a CA file for the server's certificate | unset |
| `OLIVIADB_DLI_SERVER_NAME` | the host of `OLIVIADB_DLI_SERVER` | the name the server's certificate must carry | unset |
| `OLIVIADB_DLI_STORE` | the server's default store | the store, when the server serves several | unset |
| `OLIVIADB_DLI_READ_AHEAD` | 1024 | the most calls asked of the server to run ahead of a GN, GNP, GHN, GHNP or after a GU; the window follows the program (above) | `0` |
| `OLIVIADB_DLI_RECORD_PREFETCH` | on | the database record after a GU in the GU's answer, when the program was seen to read it | `0` |
| `OLIVIADB_DLI_COMPACT` | on, except over a Unix socket and loopback (off there) | call and answer frames as the bytes that differ from the program's last call on the PCB (`spec/dli-programs.md` 3.9) | `0` (off everywhere), `1` (on everywhere) |
| `OLIVIADB_DLI_PATTERN` | on | the call patterns of a program, learned and sent with its first call of a repetition (above) | `0` |
| `OLIVIADB_DLI_LIB` | the system's library search path (Rust); the copy in the wheel (Python) | the `liboliviadb_dli` file the Rust and Python bindings load | unset |
| `OLIVIADB_JNI_LIB`, system property `oliviadb.jni.lib` | the copy in the jar | the JNI library the Java binding loads | unset |

A host can give the same settings in code: `oliviadb_connect(address, options)` with a JSON
object (`key`, `key_file`, `ca_file`, `server_name`, `store`, `read_ahead`, `record_prefetch`, `pattern`). A server that cannot be reached
or refuses the key fails the open with the reason in `oliviadb_last_error()`; the library
never opens the store itself instead.

**The server** (`oliviadb-server`, the `dli` section of its configuration, [network
API](network-api.md#dli-programs)):

| Key | Default | Effect |
|---|---|---|
| `store` | required | the DL/I system's directory, held by the server while it runs |
| `library` | required | the DBD and PSB sources |
| `runtime` | `ebcdic` | the data's representation: `ebcdic`, `ascii-be`, `ascii-le` |
| `databases` | none | databases kept in stores of their own: `{"DBD": "directory"}` |
| `views` | none | read access over HTTP and the native protocol: `{"tenant": {"principal": "view.psb"}}` |
| `randomizers` | none: an HDAM or PHDAM database is refused, naming its module | the installation's randomizing modules: `{"MODULE": "lib.so"}` (the module name of the DBD's `RMNAME=`, or `*` for every module not named, to a shared library that exports `oliviadb_randomizer`), or `"OLVHASH1"` for OliviaDB's own; see [HDAM and PHDAM root order](integration.md#hdam-and-phdam-root-order-your-own-randomizing-routine) |
| `mapping` | none | the segment mapping of [`oliviadb codegen java --emit-json`](dli-codegen.md#the-server-shows-every-field): answers show every field of the copybooks, not only the DBD's `FIELD`s |
| `programs.grants` | required with `programs` | `{"tenant": {"principal": ["PSB", ...]}}`: who may schedule which PSB |
| `programs.unix` | none | a Unix socket for programs on the server's host |
| `programs.record_prefetch_bytes` | 262144 | the most bytes of a database record sent with the answer of a GU (0: none) |
| `programs.lock_timeout_s` | off: wait until granted or a deadlock is found | a call that waited this long ends its program with U3310, backed out |

### Grants and scopes

A grant names the PSBs; the key's (or token's) scopes say whether the caller may change data. A PSB
that only reads needs `read`. A PSB that can change data needs `write` as well: a database or GSAM
PCB of it, or a sensitive segment, has a PROCOPT with `A` (all), `I` (insert), `R` (replace), `D`
(delete) or `L` (load, also in `LS`); a PCB without PROCOPT has `A`
([IMS 15.5 System Utilities](https://www.ibm.com/docs/en/SSEPH2_15.5.0/pdf/IMS_15.5_System_Utilities.pdf),
PSB generation: the PCB, GSAM PCB and SENSEG statements). Without the scope `DLI_SCHEDULE` answers
403 and names it. The server warns at start and in `GET /v1/admin/check` (finding `dli-access`)
about an API key that is granted such a PSB and has no `write`.

### Who an entry is for

An entry of `views` and of `programs.grants` is for one principal of one tenant: a principal of the
same name in another tenant has nothing from it.

```json
"views":  {"acme": {"batch": "view.psb"}},
"grants": {"acme": {"batch": ["PARTPSB"]}}
```

The older form without a tenant (`{"batch": ["PARTPSB"]}`) is still read when the configuration names
exactly one tenant: every API key has it and, with a `jwt` block, `jwt.default_tenant` is set to it.
The entry is then for the principal of that tenant; a token of another tenant is refused. Otherwise it
grants nothing (403). The server says at start, after a reload of the API keys and in
`GET /v1/admin/check` (finding `dli-access`: `info` when the entry is bound to a tenant, `warning` when
it grants nothing) what became of each such entry and what to write.

At least one of `views` and `programs` is required. In the container image the same keys are
variables: `OLIVIADB_DLI_STORE`, `OLIVIADB_DLI_LIBRARY`, `OLIVIADB_DLI_PSB` (the view PSB),
`OLIVIADB_DLI_PROGRAMS` (the PSBs, with `OLIVIADB_NATIVE=1`), `OLIVIADB_DLI_SOCKET`,
`OLIVIADB_DLI_LOCK_TIMEOUT`, `OLIVIADB_DLI_DATABASES`, `OLIVIADB_DLI_RUNTIME`
([the container image](docker.md)).

**Locks and timeouts.** In process, a call that needs a lock another program of the same
system holds returns -3 with nothing done, and the host retries it. Through the server it
waits there until the lock is granted; with `lock_timeout_s` it ends the program with U3310.
Waiting requests for a record are granted in the order they arrived (a holder's request for
a stronger lock on a record it holds goes first), also when they are retried in another order.
A deadlock ends one program with BC (when it issued INIT STATUS GROUPB) or U0777, in both
modes. A program whose connection ends is backed out to its last commit point; after a
lost commit (`OLIVIADB_LOST`, -5) `oliviadb_outcome` says whether it committed.

**The C ABI version.** `oliviadb_abi_version()` returns 24 in this build. Each version
only added functions; a program built for an older version keeps working. What each version
added: [embedding the DL/I layer](integration.md#c-abi-versions).

| Version | Added |
|---|---|
| 1 | open, schedule, `CBLTDLI` and the other entry points, terminate |
| 2 | host-owned PCB masks, calls with lengths, randomizers with context, mapped databases, data sets, unload and reload |
| 3 | several programs and threads on one system (online use) |
| 4 to 9 | replica, HALDB, layouts, batch logs, extensions, OliviaDB names |
| 10 | the local call path to `oliviadb serve` (shared memory) |
| 11 | exit routines named in a DBD |
| 12 | the AIB (`AIBTDLI`), INQY, STAT, SNAP |
| 13 | callers that do not use C's variadic convention (COBOL on Apple silicon) |
| 14 | client mode: `OLIVIADB_DLI_SERVER`, `oliviadb_connect`, `oliviadb_outcome` |
| 15 | `oliviadb_set_bmp` (a program run as a BMP), `oliviadb_register_partition_selector2` (the exit's partition order), `oliviadb_register_olvhash1` |
| 16 | `oliviadb_call_layout` (a call site's layout) |
| 17 | `oliviadb_call_group` (an ordered group of database calls, client mode) |
| 18 | `oliviadb_call_group_sync` (such a group closed by a commit point, client mode) |
| 19 | `oliviadb_call_reads` (independent GU, GN or GNP through distinct database PCBs in one request, client mode) |
| 20 | `oliviadb_replace_records` (a whole database's content in one atomic step, or only checked), `oliviadb_export_records` (its segments in hierarchic sequence) |
| 21 | `oliviadb_test_schedule`, `oliviadb_test_reset`, `oliviadb_test_end` (unit tests of programs: [COBOL Check](cobol-check.md)) |
| 22 | `oliviadb_program_pcb`, `oliviadb_set_pcb_list` (an `EXEC DLI` program without a PCB list, `oliviadb-cobc --pcb-from-library`) |
| 23 | `oliviadb_program_id`, `oliviadb_waiting_for` (who blocks a call that returned -3) |

## The same calls from C, Rust, Java and Python

Typed segments and PSB classes instead of I/O areas and SSAs, from your DBDs, PSBs and
copybooks, in Java, Python, Rust and TypeScript: [Typed DL/I code](dli-codegen.md).

The examples below make the same calls from other languages against their own store (the
DBD and PSB of step 1). They are run in CI as well (groups `dli`, `dli-rust`, `dli-java`,
`dli-python`).

### C

<!-- test: dli/capi.c -->
```c
/* The DL/I C ABI from C: open a database directory, load the DBD and PSB, schedule the
 * PSB, then ISRT, GU and GN through CBLTDLI (oliviadb_set_argc gives each call's argument
 * count), and commit. usage: capi <database directory> <library directory> */
#include <stdio.h>
#include <string.h>
#include "oliviadb_dli.h"

static char *status(unsigned char *pcb) {
    static char s[3];
    memcpy(s, pcb + 10, 2); /* the PCB's status code */
    return s;
}

int main(int argc, char **argv) {
    if (argc < 3) return 2;
    oliviadb_system *sys = oliviadb_open(argv[1], 1);
    if (!sys || oliviadb_load_library(sys, argv[2]) != 0) {
        fprintf(stderr, "%s\n", oliviadb_last_error());
        return 1;
    }
    oliviadb_program *prog = oliviadb_schedule(sys, "PARTPSB", OLIVIADB_RUNTIME_ASCII_LE);
    if (!prog) {
        fprintf(stderr, "%s\n", oliviadb_last_error());
        return 1;
    }
    oliviadb_set_current(prog);
    unsigned char *pcb = oliviadb_pcb_address(prog, 1);
    char part[21], io[21];
    const char *parts[] = {"P00010WASHER        ", "P00011SPRING        "};
    for (int i = 0; i < 2; i++) {
        memcpy(part, parts[i], 20);
        oliviadb_set_argc(4);
        CBLTDLI("ISRT", pcb, part, "PART     ");
        printf("ISRT %s\n", status(pcb));
    }
    oliviadb_set_argc(4);
    CBLTDLI("GU  ", pcb, io, "PART    (PARTNO  = P00011)");
    io[20] = 0;
    printf("GU   %s %s\n", status(pcb), io);
    oliviadb_set_argc(3);
    CBLTDLI("GN  ", pcb, io);
    printf("GN   %s\n", status(pcb)); /* GB: the end of the database */
    int rc = oliviadb_terminate(prog);
    oliviadb_close(sys);
    return rc == 0 ? 0 : 1;
}
```

```sh
cc -o capi capi.c -I <dir of oliviadb_dli.h> -L <dir of liboliviadb_dli> -loliviadb_dli \
  -Wl,-rpath,<dir of liboliviadb_dli>
./capi partdb2 lib
```

<!-- test: dli/capi.out -->
```text
ISRT   
ISRT   
GU      P00011SPRING        
GN   GB
```

### Rust

The crate [`oliviadb-dli`](https://crates.io/crates/oliviadb-dli) loads `liboliviadb_dli` at run
time (the file `OLIVIADB_DLI_LIB` names, else the system's library search path) and makes the
same calls as the C example through `oliviadb_call`, each argument with its length; `Ssa`
builds the segment search arguments. It prints what the C example prints. The crate is
Apache-2.0; the library it loads is licensed separately.

```toml
[dependencies]
oliviadb-dli = "0.7"
```

<!-- test: dli-rust/main.rs -->
```rust
// usage: main <database directory> <library directory>
use oliviadb_dli::{Library, Runtime, Ssa};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let sys = Library::load()?.open(&args[1], true)?;
    sys.load_library(&args[2])?;
    let mut prog = sys.schedule("PARTPSB", Runtime::AsciiLittleEndian)?;
    let part = Ssa::new("PART").build()?;
    for p in [b"P00010WASHER        ", b"P00011SPRING        "] {
        let mut io = p.to_vec();
        println!("ISRT {}", prog.call(1, "ISRT", &mut io, &[&part])?);
    }
    let mut io = vec![b' '; 20];
    let q = Ssa::new("PART").qual("PARTNO", "=", b"P00011").build()?;
    let status = prog.call(1, "GU", &mut io, &[&q])?;
    println!("GU   {status} {}", String::from_utf8_lossy(&io));
    println!("GN   {}", prog.call(1, "GN", &mut io, &[])?); // GB: the end of the database
    prog.terminate()?; // commit
    Ok(())
}
```

### Java

The Maven artifact `com.olivia-db:oliviadb-dli` carries the library (with its JNI binding) for
Linux x86_64 and aarch64 and macOS aarch64 and x86_64, and loads it from the jar unless the
system property `oliviadb.jni.lib` or the variable `OLIVIADB_JNI_LIB` names a file. Its Java code
is Apache-2.0; the jar as a whole, with the library, is
`Apache-2.0`. It prints what the C example
prints.

```xml
<dependency>
  <groupId>com.olivia-db</groupId>
  <artifactId>oliviadb-dli</artifactId>
  <version>0.7.1</version>
</dependency>
```

That jar is about 23 MB because it holds all four platforms. To ship one platform, depend on the
classes alone and on that platform's library, each its own classifier of the same artifact
(`slim`; `linux-x86_64`, `linux-aarch64`, `macos-aarch64`, `macos-x86_64`); the loader finds the
library on the class path whichever jar holds it:

```xml
<dependency><groupId>com.olivia-db</groupId><artifactId>oliviadb-dli</artifactId><version>0.7.1</version><classifier>slim</classifier></dependency>
<dependency><groupId>com.olivia-db</groupId><artifactId>oliviadb-dli</artifactId><version>0.7.1</version><classifier>linux-x86_64</classifier></dependency>
```

<!-- test: dli-java/Main.java -->
```java
// usage: java Main.java <database directory> <library directory>
import com.oliviadb.dli.DliProgram;
import com.oliviadb.dli.DliStatus;
import com.oliviadb.dli.OliviaDbSystem;
import com.oliviadb.dli.Pcb;
import com.oliviadb.dli.Runtime;
import java.nio.charset.StandardCharsets;
import java.nio.file.Path;

public class Main {
    public static void main(String[] args) {
        try (OliviaDbSystem sys = OliviaDbSystem.open(Path.of(args[0]))) {
            sys.loadLibrary(Path.of(args[1]));
            try (DliProgram prog = sys.schedule("PARTPSB", Runtime.ASCII_LE)) {
                Pcb pcb = prog.pcb(1);
                for (String part : new String[] {"P00010WASHER        ", "P00011SPRING        "}) {
                    byte[] io = part.getBytes(StandardCharsets.ISO_8859_1);
                    System.out.println("ISRT " + pcb.call("ISRT", io, "PART     ").code());
                }
                byte[] io = new byte[20];
                DliStatus st = pcb.call("GU", io, "PART    (PARTNO  = P00011)");
                System.out.println("GU   " + st.code() + " " + new String(io, StandardCharsets.ISO_8859_1));
                System.out.println("GN   " + pcb.call("GN", io).code()); // GB: the end of the database
            } // close: the program ends normally, its updates are committed
        }
    }
}
```

### Python

The PyPI distribution `oliviadb-dli` (`pip install oliviadb-dli`) has wheels for Linux x86_64
and aarch64 and macOS arm64 and x86_64 that carry the library, and loads it from the wheel
unless `OLIVIADB_DLI_LIB` names a file. Its Python code is Apache-2.0; a wheel as a whole, with
the library, is `Apache-2.0`. It prints
what the C example prints.

<!-- test: dli-python/main.py -->
```python
# usage: python main.py <database directory> <library directory>
import sys

from oliviadb_dli import Library, Runtime, Ssa

with Library.load().open(sys.argv[1]) as system:
    system.load_library(sys.argv[2])
    prog = system.schedule("PARTPSB", Runtime.ASCII_LE)
    part = Ssa("PART").build()
    for p in (b"P00010WASHER        ", b"P00011SPRING        "):
        print("ISRT", prog.call(1, "ISRT", bytearray(p), [part]))
    io = bytearray(20)
    status = prog.call(1, "GU", io, [Ssa("PART").qual("PARTNO", "=", b"P00011").build()])
    print("GU  ", status, io.decode("latin-1"))
    print("GN  ", prog.call(1, "GN", io))  # GB: the end of the database
    prog.terminate()  # commit
```

### Errors

A DL/I status code (`GE`, `GB`, `II`) is a result of the call, not a failure: read it as the
examples do. A failure is one of these:

| What happened | Rust (`oliviadb_dli::Error`) | Java (`com.oliviadb.dli`) | Python (`oliviadb_dli`) | Node.js (`@olivia-db/dli`) |
|---|---|---|---|---|
| The library is not found, or has an older C ABI | `Load` | `LibraryException` | `LoadError` | `LoadError` |
| A call of the library failed (a store that cannot be opened, a PSB that is not there) | `Library` | `LibraryException` (`StoreDamagedException`, `ForbiddenException`) | `LibraryError` (`StoreDamagedError`, `ForbiddenError`) | `LibraryError` (`StoreDamagedError`, `ForbiddenError`) |
| The call ended the program abnormally; the unit of work was backed out | `Abend` | `DliException.DliAbendException` | `AbendError` | `AbendError` |
| Another program holds the lock; nothing was done, call again later | `LockWait` | `DliException.LockWaitException` | `LockWaitError` | `LockWaitError` |
| Client mode: the connection to the DL/I server ended; see [outcome](integration.md#c-abi-version-14-client-mode) | `Lost` | `DliException.LostException` | `LostError` | `LostError` |
| An argument that cannot be passed | `Argument` | `IllegalArgumentException` | `ArgumentError` | `ArgumentError` |

### Versions

Use the library and the package of one release. The minimum C ABI each package accepts is checked
when it loads the library. Python 3.10 or later, Java 17 or later, Node.js 22.18 or later; the
platforms are in [Platforms and languages](platforms.md), the functions each language wraps in
[DL/I API by language](dli-api-by-language.md). Node.js programs install `@olivia-db/dli`; its
typed PSB classes are shown in [Typed code from DBD, PSB and copybooks](dli-codegen.md).

