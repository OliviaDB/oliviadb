# cobol-check

Unit tests of a COBOL DL/I program with COBOL Check 0.2.19, unchanged, on a real OliviaDB store:
`CALL 'CBLTDLI'` is kept real by the run script, `oliviadb_test_schedule` schedules the PSB and
`oliviadb_test_reset` backs out between test cases. MIT licensed (see `LICENSES/MIT.txt` of the
repository). COBOL Check is not part of this repository.

```sh
export OLIVIADB_HOME=/path/to/the/directory/with/liboliviadb_dli
export COBOL_CHECK_JAR=/path/to/cobol-check-0.2.19.jar
./run.sh
```

Documentation, with how to build the COBOL Check jar: `docs/cobol-check.md`.
