<!-- SPDX-License-Identifier: Apache-2.0 -->
# An IMS sample for conversion tools

A small, complete IMS estate to try a COBOL conversion or code generation tool on, and to
smoke-test an OliviaDB installation: [`samples/ims-quickstart`](https://github.com/OliviaDB/oliviadb/tree/main/samples/ims-quickstart).
It is MIT licensed, written for this purpose, and holds no customer code.

| Part | File |
|---|---|
| HIDAM database, root `CUSTOMER` (key `CUSTNO`) and child `ORDER` (key `ORDNO`) | `dbd/ORDERDB.dbd` |
| Its primary index | `dbd/ORDERIX.dbd` |
| PSB, one database PCB, `PROCOPT=A` | `psb/ORDERPSB.psb` |
| Load program: reads a sequential file, `ISRT` of a `CUSTOMER` and of its `ORDER`s (parent qualified by key) | `cbl/ORDLOAD.cbl` |
| Report program: `GN` through the customers, `GNP` through each customer's orders, totals | `cbl/ORDRPT.cbl` |
| Test data: three customers (loaded out of key order) and three orders | `data/orders.dat` |
| What the programs must print | `expected/load.txt`, `expected/report.txt` |
| Build, run and compare | `run.sh` |

The expected report was derived by hand from the DL/I rules (hierarchic order, `GN` returning a
customer and then its orders, `GNP` ending with `GE` when the parent has no more children, `GB`
at the end of the database) and from the data file, before the programs were first run. It does
not come from a run of OliviaDB, so a difference is a finding about the run, not a new baseline:

```text
--8<-- "samples/ims-quickstart/expected/report.txt"
```

## Run it

You need GnuCOBOL (`cobc`) and a release archive ([Install](run.md)):

As executables, one per program:

```sh
export OLIVIADB_HOME=$PWD/oliviadb-v0.6.12-x86_64-unknown-linux-gnu   # the unpacked archive
S=$PWD/samples/ims-quickstart
mkdir -p quickstart/lib && cp $S/dbd/*.dbd $S/psb/*.psb quickstart/lib/ && cd quickstart
"$OLIVIADB_HOME"/oliviadb-cobc -x --psb ORDERPSB --store store -o ORDLOAD $S/cbl/ORDLOAD.cbl
"$OLIVIADB_HOME"/oliviadb-cobc -x --psb ORDERPSB --store store -o ORDRPT $S/cbl/ORDRPT.cbl
DD_INFILE=$S/data/orders.dat ./ORDLOAD | sed 's/ *$//' | diff - $S/expected/load.txt
./ORDRPT | sed 's/ *$//' | diff - $S/expected/report.txt
cd ..
```

Or as modules run by `oliviadb-dlirun`, which `run.sh` does:

```sh
samples/ims-quickstart/run.sh
```

`run.sh` compiles both programs as modules, runs `ORDLOAD` and then `ORDRPT` with
[`oliviadb-dlirun`](dli-run.md) on a new store, and compares each output with `expected/`.
The CI job that builds the workspace runs it (`cargo test -p oliviadb-dlirun --test samples`).

## Use it as a test estate

* **Conversion tools.** The DBDs and the PSB are the DBDGEN and PSBGEN sources, the programs
  are fixed-format COBOL with `CALL 'CBLTDLI'` and ordinary file I/O. A tool that reads them can
  check its output against `expected/`. `oliviadb codegen java --dbd dbd --psb psb` turns the
  same estate into Java ([Java records from DBD, PSB and copybooks](dli-codegen-java.md)).
* **An OliviaDB installation.** `run.sh` is a smoke test of the DL/I layer: the HIDAM
  primary index, ISRT with a qualified parent, GN and GNP, and the end-of-database status.

!!! agent "Ask your agent"
    ```text
    Take samples/ims-quickstart and convert ORDRPT.cbl to the language of my project, keeping
    the DL/I call sequence. Run the result against the data in data/orders.dat and compare its
    report with expected/report.txt.
    ```

For a program that is its own region controller and uses no runner, see [GnuCOBOL and DL/I](dli-gnucobol.md).
