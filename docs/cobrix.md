<!-- SPDX-License-Identifier: Apache-2.0 -->
# Multi-segment mainframe files: Cobrix to Parquet to OliviaDB

A mainframe file that holds several record types (a `PART` record, then its `NOTE` records, each type with its
own layout of the same record area) is a hierarchy flattened into a sequence. [Cobrix](https://github.com/AbsaOSS/cobrix)
(`spark-cobol`, Apache-2.0) is an Apache Spark data source that reads such files with the COBOL copybook:
EBCDIC text, packed decimal, `REDEFINES` per segment and the variable-length record format. Its option
`segment-children` puts the children of a record into an array of the parent's row. From there the way into OliviaDB is the
`path` and `fields` columns of [bulk load](operations.md#export-and-load-data-in-bulk).

```mermaid
flowchart LR
  A["parts.dat<br/>EBCDIC, RDW"] -- "Cobrix + copybook" --> B["Spark rows<br/>PART with NOTE array"]
  B -- "path, fields" --> C["Parquet"]
  C -- "oliviadb bulk load<br/>--kind dli --format parquet" --> D[("DL/I database")]
```

The sample is [`samples/cobrix-dli`](https://github.com/OliviaDB/oliviadb/tree/main/samples/cobrix-dli) (MIT licensed;
the data are made up). A test runs it (`cobrix_dli_sample` in `crates/oliviadb-dlirun/tests/samples.rs`; it needs
`SPARK_HOME`, a JDK 17 and the network for Cobrix, and says so when it skips). It was run with Spark 3.5.10
(`archive.apache.org`, checksum verified) and Cobrix 2.11.3 (Maven Central).

## The file and its copybook

```cobol
       01  PART-REC.
           05  SEG-ID                PIC X(1).
           05  PART-DATA.
               10  PARTNO            PIC X(8).
               10  DESC              PIC X(12).
               10  PRICE             PIC S9(7) COMP-3.
           05  NOTE-DATA REDEFINES PART-DATA.
               10  TEXT              PIC X(10).
```

`SEG-ID` is `P` for a part record and `N` for a note record. The records are variable length with a four-byte
record descriptor word that counts itself, as a transfer of a `RECFM=V` data set gives them. The database is the
`PARTDB` of [the bulk guide](operations.md#bulk-dli-ims-unload): `PART` (key `PARTNO`, `DESC`, `PRICE` packed) with the
child `NOTE` (`TEXT`), `samples/cobrix-dli/lib/PARTDB.dbd`.

## Read it with Cobrix

```scala
val parts = spark.read
  .format("cobol")
  .option("copybook", copybook)
  .option("record_format", "V")
  .option("is_rdw_big_endian", "true")
  .option("rdw_adjustment", "-4")         // the RDW of a mainframe file counts its own four bytes
  .option("encoding", "ebcdic")
  .option("ebcdic_code_page", "cp037")
  .option("segment_field", "SEG_ID")
  .option("redefine-segment-id-map:0", "PART_DATA => P")
  .option("redefine-segment-id-map:1", "NOTE_DATA => N")
  .option("segment-children:1", "PART_DATA => NOTE_DATA")
  .load(data)
```

Three options decide whether the read is right, and a wrong value reads *less* without an error: Cobrix's RDW is little-endian
unless `is_rdw_big_endian` says otherwise, and it does not count the descriptor word's own four bytes unless `rdw_adjustment` is `-4`.
Without them the sample read one part and no notes. The schema Cobrix gives has the notes inside the part:

```text
 |-- PART_DATA: struct
 |    |-- PARTNO: string
 |    |-- DESC: string
 |    |-- PRICE: integer
 |    |-- NOTE_DATA: array<struct<TEXT: string>>
```

## Write Parquet with `path` and `fields`

One row per segment: `path` is `PARTDB/PART/<PARTNO>` for a part and `PARTDB/PART/<PARTNO>/NOTE/~01`, `~02`, ... for its
notes (twins are numbered in file order), and `fields` is the segment's fields as JSON with the names of the DBD's `FIELD`
statements. The rows are sorted so that a parent comes before its children, in one file. Bulk load wants two **required**
(not nullable) UTF-8 columns, `path` then `fields`; Spark writes nullable columns unless the DataFrame is given that
schema, so the script does:

```scala
val required = StructType(Seq(StructField("path", StringType, nullable = false), StructField("fields", StringType, nullable = false)))
spark.createDataFrame(ordered.rdd, required).coalesce(1).write.mode("overwrite").option("compression", "zstd").parquet(out)
```

Spark annotates the columns with the Parquet logical type `STRING`; bulk load accepts that as it accepts `UTF8`
(its loader used to refuse the file because it compared the whole schema with its own). Any compression
codec that Parquet readers have (`snappy`, `zstd`) loads. `--in` names the file: a directory is read as an
export with a `MANIFEST.json`, which Spark does not write.

## Load it and check the counts

```sh
oliviadb bulk load --native-socket bulk.sock --kind dli --job cobrix --format parquet --in parquet/part-00000.zstd.parquet < key
oliviadb bulk export --native-socket bulk.sock --kind dli --path PARTDB --format ndjson --out out < key
```

The sample counts the segments per type in the export and compares them with `parts.expected`, which
`scripts/make_data.py` writes from the list it made the file from (3 parts, 3 notes), then checks the packed price of
`P0000001` (`1250`) and the second note's path. The load goes through the ordinary insert rules: a missing parent or a
repeated key fails the batch (409) and the job name resumes where it stopped.

!!! agent "Ask your agent"
    Using the oliviadb-operate skill and Cobrix on Spark, convert the multi-segment file and copybook I name to Parquet
    with `path` and `fields` for my DBD (children under their parents, twins numbered `~01`...), load it into a staging
    server with `oliviadb bulk load --kind dli --format parquet`, and compare the segment counts per type with the
    record counts of the source file. Say what Cobrix read and what it dropped.
