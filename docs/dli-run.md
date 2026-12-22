<!-- SPDX-License-Identifier: Apache-2.0 -->
# Run a DL/I program: `oliviadb-cobc` and `oliviadb-dlirun`

Two commands take a COBOL DL/I program from its source to a run on OliviaDB with GnuCOBOL,
without a hand-written host program:

* `oliviadb-dlirun` is what the IMS region controller is for a DL/I batch or BMP step: it opens
  the store, schedules the PSB, calls the program with its PCB list and ends the unit of work.
* `oliviadb-cobc` is `cobc` with the translation of `EXEC DLI` commands built in: one command
  builds a program written with `EXEC DLI` or with `CALL 'CBLTDLI'` (IMS does the translation with
  its own translator before the compiler; here it is not a step of its own).
  `oliviadb-dlipp`, which does only the translation, stays for those who want the translated source.

[AWS CardDemo's IMS module](carddemo-ims.md) is the worked example. Both commands are built
in the release archives (see [Install](run.md)): `oliviadb-cobc` and `oliviadb-dlipp` in all of them, `oliviadb-dlirun` in the
Linux glibc and macOS archives (not musl: a static program cannot load the library and the program's module).
`oliviadb-dlirun` needs GnuCOBOL's run time `libcob` (`apt install gnucobol` or `brew install gnucobol`; 3.2
or later), which is not bundled. From a checkout: `cargo build --release -p oliviadb-dlirun -p oliviadb-dlipp`.

## `oliviadb-dlirun`

```sh
cobc -m -o mod/PAUDBLOD.so PAUDBLOD.CBL -I cpy                 # the program, as a module
oliviadb-dlirun --store store --lib lib --module mod BMP,PAUDBLOD,PSBPAUTB
```

The last argument is the PARM of the IMS region controller: `REGION,PROGRAM,PSB`.

| Part | Meaning |
|---|---|
| `DLI` | a DL/I batch region. The program gets the I/O PCB only when its PSBGEN says `CMPAT=YES`; otherwise its PCB list starts with the first database PCB |
| `BMP` | a batch message program: the I/O PCB is always first, and the program may use what a BMP may (`oliviadb_set_bmp`) |
| `PROGRAM` | the module `PROGRAM.so` (`.dylib` on macOS) in a `--module` directory (default `.`) |
| `PSB` | a PSB of the `--lib` directories (default `lib`) |

What it does: loads `liboliviadb_dli` (`--library`, `OLIVIADB_DLI_LIB`, `OLIVIADB_HOME`, or next to
the executable), opens the store `--store` (default `store`) and imports the DBDs and PSBs of
`--lib`, schedules the PSB with the data in ASCII and big-endian binary (`--runtime ebcdic|ascii-be|ascii-le`),
initializes GnuCOBOL's run time and calls the module's entry with one argument per PCB. The program's
`CALL 'CBLTDLI'` goes to the library loaded by the runner.

On macOS the released binaries have Apple's hardened runtime. `oliviadb-dlirun`, `oliviadb-server`
and `oliviadb` carry the
[entitlement](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.security.cs.disable-library-validation)
that lets them load libraries you built (a COBOL module and GnuCOBOL's run time, a randomizing
routine); no other binary does. The runner also sets
`COB_LIBRARY_PATH` on macOS to absolute directories (the working directory, what you set, the
`--module` directories), so that a `CALL` of another module by name loads; macOS refuses a relative
path. The value replaces a `library_path` of a GnuCOBOL `runtime.cfg`. A `CALL` that names a
relative path itself (`CALL './SUB'`) still fails.

* **Normal end:** a program that returns (`GOBACK`, or `STOP RUN`) ends normally. The unit of work is
  committed whatever its `RETURN-CODE`, and the runner exits with that return code (the shell sees it
  modulo 256). IMS: "Except for a program that accesses Fast Path resources, normal program termination is
  always a commit point" (IMS 15.2, Application programming,
  [How IMS protects data integrity: commit points](https://www.ibm.com/support/knowledgecenter/SSEPH2_15.2.0/com.ibm.ims152.doc.apg/ims_dataintegritycommitpoints.htm));
  the page names no return code as a condition. A program that wants its updates backed out issues `ROLB`
  (or `ROLL`); a program that only sets `RETURN-CODE 16` and returns, as CardDemo's `9999-ABEND` does,
  has committed what it did up to that point, as it would have on IMS.
* **Abnormal end:** the same page says that when a program ends abnormally IMS and Db2 "back out all of
  the changes the program has made to the database since the last commit point". Under GnuCOBOL that is a
  runtime error of the run time (an unknown `CALL` target, a subscript or size check the program was built
  with) or a fatal signal (SIGSEGV, SIGBUS, SIGFPE, SIGILL, SIGABRT, SIGTERM, SIGINT, SIGHUP). The unit of
  work is backed out, `oliviadb-dlirun: abnormal end (runtime error: ...)` or `(signal N)` goes to stderr, and
  the exit code is not 0 (the run time's own code, or the signal's). GnuCOBOL 3.2 or later is needed to
  tell a runtime error from `STOP RUN` (`cob_last_runtime_error`); with an older `libcob` the runner refuses
  to start and says so.
* **`--out DATASET=FILE`:** after the commit, the records of a GSAM output data set are written to a
  file (what the DD statement of the JCL would hold).
* **Against a server:** with `OLIVIADB_DLI_SERVER` (and `OLIVIADB_DLI_KEY`, see the
  [start page](dli-quickstart.md#4-run-it-through-a-server)) set, the library connects to the server and the
  program's calls run there; `--store` is then not used. A BMP in client mode is scheduled without
  `oliviadb_set_bmp`, which the library refuses in client mode.
* The program's files are GnuCOBOL's: `DD_NAME=path` in the environment maps `ASSIGN TO NAME`, and
  `ACCEPT ... FROM SYSIN` reads standard input.

Exit status 1: something OliviaDB refused (a message on stderr), 2: usage.

## `oliviadb-cobc`

```sh
oliviadb-cobc --dbd lib -m -I cpy PROG.cbl      # builds PROG.so (PROG.dylib), as cobc -m would
```

The arguments are those of GnuCOBOL's `cobc` (`$OLIVIADB_COBC` names another compiler command),
plus `--dbd DIR` (repeatable; also the colon-separated `OLIVIADB_DBD`), the DBD sources the
translator reads. A source file with `EXEC DLI` commands is translated into a temporary file of the
same name, so the module is named as the original, and that file is compiled; the directory of the
original is searched for copybooks after your `-I` directories. Any other source file is passed to
`cobc` untouched, so the same command builds every program of an application. The temporary
files are removed afterwards. Messages of the compiler carry the file name and line of your source
(`PROG.cbl:73: error: ...`); a line the translation generated is reported at the command or
section it comes from, and a command the translator cannot translate is an error that names it
and its line, as for `oliviadb-dlipp`. The source must be fixed-format COBOL.

## `oliviadb-dlipp`

```sh
oliviadb-dlipp --dbd lib -o PROG.translated.cbl PROG.cbl
```

The source must be fixed-format COBOL (columns 8 to 72). Every command between `EXEC DLI` and
`END-EXEC` is replaced by statements that build the SSAs, call `CBLTDLI`, copy the segments to and
from the I/O areas and fill the DL/I interface block (DIB: `DIBSTAT`, `DIBSEGM`, `DIBSEGLV`,
`DIBKFBL`, `DIBDBDNM`; the block is added to WORKING-STORAGE when the program does not declare
`DIBSTAT`). `--dbd DIR` (repeatable) gives the DBD sources, needed for `KEYS` and for field lengths a
`WHERE` does not state.

The rules below apply to both tools.

Translated: the commands `GU`, `GN`, `GNP`, `GHU`, `GHN`, `GHNP`, `ISRT`, `REPL`, `DLET` and `CHKP ID(area)`
(also spelled out, `GET HOLD NEXT IN PARENT` and so on), with `USING PCB(n)`, `SEGMENT(name)` or
`SEGMENT((area))`, `INTO`, `FROM`, `SEGLENGTH`, `WHERE(field op value [AND|OR ...])` with
`FIELDLENGTH`, `KEYS` with `KEYLENGTH`, `KEYFEEDBACK` with `FEEDBACKLEN`, and the command-code
options `FIRST`, `LAST`, `CURRENT`, `SETPARENT`, `LOCKED`, `LOCKCLASS`, `VARIABLE`. Several `SEGMENT`
options make a path: the levels with `INTO` or `FROM` but the last get the D command code and the areas
are exchanged through one I/O buffer.

How the rules read (the sources are named in the header of `open/crates/oliviadb-dlipp/src/lib.rs`):

* `PCB(n)` is the n-th item of the program's `PROCEDURE DIVISION USING`; in a BMP number 1 is the I/O
  PCB. `PCB(variable)` is looked up at run time.
* The options of a command belong to the `SEGMENT` before them.
* `REPL` and `DLET` are calls with the I/O area and no SSAs: they act on the segment the previous Get Hold
  command retrieved (IMS answers `DJ` otherwise, as it does for a CALL program).
* `DIBSTAT` holds a blank or one of the exceptional conditions of the manual (BA, BC, FH, FW, GA, GB, GD,
  GE, GG, GK, II, LB, NI, TG). Any other status, and a failed call, ends the program abnormally, as IMS does
  (abend 1041 in a batch region): after a message on stderr the translated program issues `ROLL`, which backs out
  the changes since the last commit point, and returns with `RETURN-CODE` 1041 (the shell sees 17).
* The I/O area of a path or a `SEGLENGTH` is moved to and from a 32,000-byte buffer; without
  `SEGLENGTH` the length of an area is its declared length.

**Not translated, each an error that names it and the line:** `SCHD` and `TERM` (CICS commands; a batch
region schedules the PSB), every other command (`SYMCHKP`, `XRST`, `ROLB`, `SETS`, ...), the subset pointer
options of DEDBs (`MOVENEXT`, `GETFIRST`, `SET`, `SETCOND`, `SETZERO`), `OFFSET`, a `WHERE` value
that is a number (use a data name or a quoted literal), a `FIELDLENGTH` that is not a number, a field whose
length is neither stated nor in a `--dbd`, a command on a `USING` list it cannot index, free-format
source, a continuation line inside a command, two commands on one line. `DIBVER` and `DIBDBORG` are not
filled: the manual does not give what `DIBVER` holds and the organization of the database is not in the PCB.
