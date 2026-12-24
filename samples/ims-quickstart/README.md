# ims-quickstart

A small IMS estate: a HIDAM database (root `CUSTOMER`, child `ORDER`) with its primary index,
a PSB, a load program and a report program in COBOL (`CALL 'CBLTDLI'`), test data and the
expected output. MIT licensed (see `LICENSES/MIT.txt` of the repository).

```sh
export OLIVIADB_HOME=/path/to/the/release/archive   # oliviadb-dlirun and liboliviadb_dli
./run.sh
```

`run.sh` runs the programs as modules with `oliviadb-dlirun`; `docs/dli-sample.md` also shows
them as executables of `oliviadb-cobc -x`.

`expected/report.txt` was derived by hand from DL/I semantics and the data, not from a run.
Documentation: `docs/dli-sample.md`.
