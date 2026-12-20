# cobrix-dli

A multi-segment mainframe file (EBCDIC, variable-length records with record descriptor words, a `PART`
record followed by its `NOTE` records) read with [Cobrix](https://github.com/AbsaOSS/cobrix) on Apache Spark,
written as Parquet with the columns `path` and `fields`, and loaded into a DL/I database with
`oliviadb bulk load --kind dli --format parquet`. The data are made up (`scripts/make_data.py`).
MIT licensed (see `LICENSES/MIT.txt` of the repository). Neither Spark nor Cobrix is part of this repository.

```sh
export SPARK_HOME=/path/to/spark-3.5.10-bin-hadoop3     # a JDK 17 runs it
export OLIVIADB_BIN=/path/to/the/directory/with/oliviadb-and-oliviadb-server
./run.sh
```

`run.sh` makes the file, runs `scripts/to_parquet.scala` with `spark-shell --packages
za.co.absa.cobrix:spark-cobol_2.12:2.11.3` (Maven Central, network needed), starts a server on a Unix
socket, loads the Parquet files and exports the database, and compares the number of `PART` and `NOTE`
records with `parts.expected`, which `make_data.py` writes from the same list that made the file.
Documentation: `docs/cobrix.md`.
