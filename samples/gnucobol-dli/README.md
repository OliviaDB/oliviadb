# gnucobol-dli

One COBOL program (`cbl/STOCKDEM.cbl`) that opens the store, schedules the PSB and makes GU, GN,
ISRT, REPL and DLET calls with `CALL` only, built three ways with GnuCOBOL: libcob preloading the
library from `runtime.cfg` (`COB_PRE_LOAD`), the same from the environment, and static `CALL`s
(`-K`, `-l`). MIT licensed (see `LICENSES/MIT.txt` of the repository).

```sh
export OLIVIADB_HOME=/path/to/the/directory/with/liboliviadb_dli
./run.sh
```

`expected/out.txt` is what each build must print. Documentation: `docs/dli-gnucobol.md`.
