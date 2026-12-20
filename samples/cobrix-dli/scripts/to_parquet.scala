// SPDX-License-Identifier: MIT
// Reads the multi-segment file with Cobrix (PART records, each followed by its NOTE records) and writes
// Parquet with the two columns OliviaDB's bulk load takes: `path` (the segment's path, notes numbered
// ~01, ~02, ... in file order) and `fields` (the segment's fields as JSON, the names of the DBD's FIELD
// statements). Run by run.sh: spark-shell --packages za.co.absa.cobrix:spark-cobol_2.12:2.11.3 -i this.
// Inputs: the environment variables PARTS_DATA, PARTS_COPYBOOK and PARTS_OUT.
import org.apache.spark.sql.functions._

val data = sys.env("PARTS_DATA")
val copybook = sys.env("PARTS_COPYBOOK")
val out = sys.env("PARTS_OUT")

// segment-children makes Cobrix put the NOTE records of a PART into an array of that PART's row.
val parts = spark.read
  .format("cobol")
  .option("copybook", copybook)
  .option("record_format", "V")
  .option("is_rdw_big_endian", "true")
  .option("rdw_adjustment", "-4") // the RDW of a mainframe file counts its own four bytes
  .option("encoding", "ebcdic")
  .option("ebcdic_code_page", "cp037")
  .option("segment_field", "SEG_ID")
  .option("redefine-segment-id-map:0", "PART_DATA => P")
  .option("redefine-segment-id-map:1", "NOTE_DATA => N")
  .option("segment-children:1", "PART_DATA => NOTE_DATA")
  .load(data)

parts.printSchema()
parts.show(false)

val partRows = parts.select(
  col("PART_DATA.PARTNO").as("partno"),
  lit(0).as("seq"),
  concat(lit("PARTDB/PART/"), col("PART_DATA.PARTNO")).as("path"),
  to_json(struct(
    col("PART_DATA.PARTNO").as("PARTNO"),
    col("PART_DATA.DESC").as("DESC"),
    col("PART_DATA.PRICE").cast("string").as("PRICE"))).as("fields"))

val noteRows = parts
  .select(col("PART_DATA.PARTNO").as("partno"), posexplode(col("PART_DATA.NOTE_DATA")).as(Seq("pos", "note")))
  .select(
    col("partno"),
    (col("pos") + 1).as("seq"),
    concat(lit("PARTDB/PART/"), col("partno"), lit("/NOTE/~"), lpad((col("pos") + 1).cast("string"), 2, "0")).as("path"),
    to_json(struct(col("note.TEXT").as("TEXT"))).as("fields"))

// One file, parents before their children (hierarchic order), as the load needs them. The load wants two
// required (not nullable) UTF-8 columns, `path` then `fields`, which Spark only writes with this schema.
import org.apache.spark.sql.types._
val ordered = partRows.union(noteRows).orderBy("partno", "seq").select("path", "fields")
val required = StructType(Seq(StructField("path", StringType, nullable = false), StructField("fields", StringType, nullable = false)))
spark.createDataFrame(ordered.rdd, required).coalesce(1).write.mode("overwrite").option("compression", "zstd").parquet(out)
sys.exit(0)
