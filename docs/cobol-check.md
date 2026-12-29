<!-- SPDX-License-Identifier: Apache-2.0 -->
# Unit tests of a COBOL DL/I program: COBOL Check on a real database

[COBOL Check](https://github.com/openmainframeproject/cobol-check) (Open Mainframe Project) merges a
test suite into your COBOL source and runs the result. It was made for programs that have no
database behind them, so it **mocks every `CALL` of the program under test**: the generated program has
the statement as a comment, `PERFORM UT-PROCESS-UNMOCK-CALL` and a `CONTINUE` in its place. For a
DL/I program that means `CALL 'CBLTDLI'` does nothing: no status, no segment, and a test that
checks the program's logic checks nothing.

This page shows how to run COBOL Check 0.2.19 unchanged with the DL/I calls real, on an OliviaDB store
that each test case finds as the suite loaded it. The recipe is
[`samples/cobol-check`](https://github.com/OliviaDB/oliviadb/tree/main/samples/cobol-check) (MIT
licensed) and a test runs it (`cobol_check_sample` in `crates/oliviadb-dlirun/tests/samples.rs`; it needs
`cobc`, a JDK, `liboliviadb_dli` and `COBOL_CHECK_JAR`, and says so when it skips).

## The pieces

| Piece | What it does |
|---|---|
| `src/main/cobol/STOCKSVC.CBL` | the program under test, an ordinary DL/I program: `PROCEDURE DIVISION USING DBPCB`, `GET-ITEM` (GU) and `ADD-ITEM` (ISRT) paragraphs |
| `src/test/cobol/STOCKSVC/items.cut` | the test suite, plain COBOL Check, plus one `AFTER EACH` block |
| `scripts/olv_run_tests` | COBOL Check's run script: restores the `CALL 'CBLTDLI'` statements, builds the module, runs it |
| `src/main/cobol/DRIVER.cbl` | the region controller: schedules the PSB and calls the test program with its PCB |
| `config.properties` | COBOL Check's configuration, naming the run script |

### The suite

The only line that is about the database is the reset after each test case:

```cobol
       AFTER EACH
           CALL 'oliviadb_test_reset'
       END-AFTER
```

`oliviadb_test_reset` backs out everything the test program changed since it was scheduled or
since the last reset, and sets every PCB's position back to the start. The next test case finds
the data as it was; without the reset, the second test case of the sample fails because the
first one's insert is still there. The test cases then use the program's paragraphs as COBOL Check
always does, and `EXPECT PCB-STATUS TO BE 'GE'` reads the status the database gave
(statuses as IMS gives them: IMS 15.5 Messages and Codes, Volume 4, chapter 9, "DL/I status codes").

### The library entries

Three entries of `liboliviadb_dli` (C ABI 21, [embedding the DL/I layer](integration.md)) replace the
hand-written C helper such a test run otherwise needs:

| Entry | Does |
|---|---|
| `oliviadb_test_schedule(dir, library, psb, runtime)` | opens the store `dir` once (no durable commits: a test does not need them), reads the DBDs and PSBs of `library`, ends the program of an earlier call (its changes are discarded), schedules `psb` and makes it the program that `CBLTDLI` calls go to; returns the program |
| `oliviadb_test_reset()` | the backout between test cases; `-1` when no test program is scheduled |
| `oliviadb_test_end()` | ends the test program and closes the store |

`DRIVER` calls the first (runtime `1`, ASCII with big-endian binary items, as GnuCOBOL stores
data), takes the address of PCB 1 with `oliviadb_pcb_address` and calls the generated module with it
(`CALL 'STOCKSVC' USING BY VALUE PCB-PTR`), as IMS calls a program. The library is found at run time
through `COB_PRE_LOAD=liboliviadb_dli` ([how `CALL 'CBLTDLI'` is resolved](dli-gnucobol.md)), so nothing is linked in.

### The run script

COBOL Check runs the script named in `config.properties` with the path of the generated program as
its argument. The sample's script

1. puts every `CALL 'CBLTDLI'` back: the commented statement (and its continuation comment lines) is
   un-commented and the `PERFORM UT-PROCESS-UNMOCK-CALL` and `CONTINUE` after it are dropped (the calls
   of other programs stay as COBOL Check made them);
2. builds the program as a module (`cobc -m`) and `DRIVER` as the main program;
3. runs the driver on a new store in the test directory.

## Run it

COBOL Check 0.2.19 is built from its repository (a JDK is needed); this page was run with the
revision below:

```sh
git clone https://github.com/openmainframeproject/cobol-check.git "$HOME/cobol-check"
cd "$HOME/cobol-check" && git checkout c79624bd286d5f08f156ccce755bc5d4fffd1909 && ./gradlew jar
```

Then, from a checkout of OliviaDB:

```sh
export OLIVIADB_HOME=$PWD/oliviadb-v0.7.1-x86_64-unknown-linux-gnu   # liboliviadb_dli
export COBOL_CHECK_JAR=$HOME/cobol-check/build/libs/cobol-check-0.2.19.jar
samples/cobol-check/run.sh
```

```text
TESTSUITE:
Item lookup on a real DL/I database
     PASS:   1. finds an item that was added
     PASS:   2. finds an item that was added
     PASS:   3. the reset took the item away
     PASS:   4. the reset took the item away
     PASS:   5. a second insert of the same key is II

  5 TEST CASES WERE EXECUTED
  5 PASSED
  0 FAILED
```

COBOL Check numbers each expectation, so the three test cases make five lines. The script restores
only `CALL 'CBLTDLI'`; mocking the calls of other programs works as COBOL Check documents it. A
`MOCK CALL 'CBLTDLI'` in a suite is not what this recipe is for and is not covered by it.

!!! agent "Ask your agent"
    ```text
    Take samples/cobol-check as the template for the COBOL program src/main/cobol/PROG.CBL: write
    a test suite in src/test/cobol/PROG/ that loads what it needs with the program's own ISRT
    paragraphs, uses oliviadb_test_reset after each case, and run it with run.sh. Tell me which
    CALLs the script left mocked.
    ```
