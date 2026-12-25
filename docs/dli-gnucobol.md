<!-- SPDX-License-Identifier: Apache-2.0 -->
# GnuCOBOL and DL/I: how `CALL 'CBLTDLI'` is resolved

A COBOL program that calls `CBLTDLI` needs two things from the system around it: a routine
under that name, and a list of PCBs to call it with. IMS gives both. Under GnuCOBOL the routine
is an entry point of `liboliviadb_dli`, and which way the program finds it depends on how the
program was built. This page shows the ways, on one sample program that does GU, GN, ISRT,
REPL and DLET, and says what the library gives the program in return. Every command below is
run by a test (`samples/gnucobol-dli/run.sh`, run by `cargo test -p oliviadb-dlirun --test samples`).

The sample is in [`samples/gnucobol-dli`](https://github.com/OliviaDB/oliviadb/tree/main/samples/gnucobol-dli):
a DBD and its primary index (`STOCKDB`, `STOCKIX`: items with bins), the PSB `STOCKPSB`, the
program `STOCKDEM`, `runtime.cfg`, the output it must print (`expected/out.txt`) and `run.sh`.
All of it is MIT licensed. The program is also its own region controller: it opens the store,
schedules the PSB, makes the DL/I calls and commits, with `CALL`s only, so no C host program is
needed. (To run an existing program with the region controller `oliviadb-dlirun` instead, see
[Run a DL/I program](dli-run.md).)

**Encoding.** A GnuCOBOL program is an ASCII program: its data is `ascii-be` or `ascii-le`, and
data from the mainframe is converted once, at the load. Such programs and programs with EBCDIC
storage cannot share one system. What HTTP, SQL, MCP and the unloads show of either is in
[What each side sees](mainframe/target.md#what-each-side-sees).

## What the library gives the program

* **The routine.** `CBLTDLI` (and `CEETDLI`, `ASMTDLI`, `AIBTDLI`) take the arguments of an IMS
  call: function, PCB, I/O area, SSAs. You do not pass an argument count: the library asks
  GnuCOBOL how many arguments the `CALL` passed (`cob_get_num_params`).
* **The PCB list.** `oliviadb_schedule` schedules a PSB and `oliviadb_pcb_address(prog, i)` gives
  the address of PCB `i` (0 is the I/O PCB). The program sets the address of its `LINKAGE`
  PCB to it (`SET ADDRESS OF DBPCB TO PCB-PTR`). A program started by `oliviadb-dlirun` gets
  the same list as its `USING` parameters.
* **The data's representation.** `oliviadb_schedule(..., 1)` is `OLIVIADB_RUNTIME_ASCII_BE`:
  text in ASCII and binary items big-endian, as GnuCOBOL stores them by default. A program built
  with `cobc -fbinary-byteorder=native` on a little-endian machine stores `COMP` little-endian and
  needs `OLIVIADB_RUNTIME_ASCII_LE` (`ascii-le`): `PIC S9(9) COMP VALUE 123456789` is `X'075BCD15'`
  by default and `X'15CD5B07'` with the option (GnuCOBOL 3.2). The wrong runtime reads another
  number, without an error.
* **The status in the PCB.** As in IMS, the status code is in the PCB. `CBLTDLI` returns 0 to a
  COBOL `CALL` whatever the status, so `RETURN-CODE` does not show it (GnuCOBOL would store the
  returned integer there); [the start page](dli-quickstart.md#2-the-program) gives the reason.
* **The current program.** `oliviadb_set_current` names the scheduled program that the calls of
  this thread go to; a runtime that runs one program per thread calls it for each.
* **Commit.** `oliviadb_terminate` commits what the program changed, as a normal end does on
  IMS; `oliviadb_abort` discards it.

## Way 1: dynamic `CALL`, the library preloaded

`cobc -x STOCKDEM.cbl` builds a program that links nothing of OliviaDB. A `CALL` of a name the
program does not contain is looked up by GnuCOBOL's run time among the modules it has loaded;
`COB_PRE_LOAD` (the `pre_load` tag of the run time configuration) names libraries to load at
start, so their entry points are found:

```text
--8<-- "samples/gnucobol-dli/runtime.cfg"
```

* The library's name has no extension: libcob adds the platform's (`.so`, `.dylib`).
* The directory that holds it is `COB_LIBRARY_PATH` (`library_path:` in the file); in a
  release archive, the directory of `liboliviadb_dli`. Without it libcob warns
  `preloading of 'liboliviadb_dli' failed` and the first call ends with
  `module 'oliviadb_open' not found`.
* The file is named by `COB_RUNTIME_CONFIG`; `COB_PRE_LOAD=liboliviadb_dli` in the environment
  does the same without a file.

```sh
cobc -x -o stockdem STOCKDEM.cbl
COB_RUNTIME_CONFIG=runtime.cfg COB_LIBRARY_PATH=$OLIVIADB_HOME ./stockdem
```

## Way 2: static `CALL`, `-K` and `-l`

`cobc -K NAME` makes the compiler call `NAME` as a static entry (a direct reference the linker
resolves) instead of looking it up at run time, and `-l` links the library:

```sh
cobc -x -o stockdem STOCKDEM.cbl \
  -K CBLTDLI -K oliviadb_open -K oliviadb_load_library -K oliviadb_schedule \
  -K oliviadb_set_current -K oliviadb_pcb_address -K oliviadb_terminate -K oliviadb_close \
  -L "$OLIVIADB_HOME" -loliviadb_dli -Q "-Wl,-rpath,$OLIVIADB_HOME"
```

Each entry the program calls needs its `-K`. The run path (`-Q "-Wl,-rpath,..."`) is where the
program finds the shared library; without it set `LD_LIBRARY_PATH` (Linux) or
`DYLD_LIBRARY_PATH` (macOS). No `runtime.cfg` is needed. Linking with `-l` but without `-K`
works too: the run time then finds the entry points in the program's own symbols.

## Way 3: an executable of `oliviadb-cobc -x`

The program is the one IMS would run, with a `PROCEDURE DIVISION USING` its PCBs and no calls to
`oliviadb_*`. `oliviadb-cobc -x --psb PSB` builds it into an executable that is its own region
controller ([Run a DL/I program](dli-run.md#an-executable-oliviadb-cobc-x)). For an existing IMS
program this is the shortest way:

```sh
oliviadb-cobc -x --psb PSB -I cpy -o PROG PROG.cbl && ./PROG
```

## Way 4: a module run by `oliviadb-dlirun`

The program is built as a module (`cobc -m`), has a `PROCEDURE DIVISION USING` its PCBs and no
calls to `oliviadb_*`; `oliviadb-dlirun DLI,PROGRAM,PSB` plays the region controller and loads
the library with global visibility, so the program's `CALL 'CBLTDLI'` finds it. See
[Run a DL/I program](dli-run.md) and the [IMS sample](dli-sample.md).


## The sample's output

The program inserts two items with a bin each, reads, scans, replaces and deletes. The statuses
are those of IMS: GE for a GU that finds nothing, GA for an unqualified GN that goes up a level
into the next root (IMS 15.5 Messages and Codes, Volume 4, chapter 9 "DL/I status codes"), GB at
the end of the database. The expected output was written from these rules before the first
run:

```text
--8<-- "samples/gnucobol-dli/expected/out.txt"
```

!!! agent "Ask your agent"
    ```text
    Build my COBOL DL/I program PROG.cbl with GnuCOBOL against liboliviadb_dli the way
    docs/dli-gnucobol.md describes (preload with runtime.cfg first, static -K if the
    preload cannot be used), run it on a new store with the DBDs and PSBs in lib/, and
    tell me which entry points libcob could not find.
    ```
