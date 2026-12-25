#!/bin/sh
# SPDX-License-Identifier: MIT
# Multi-segment mainframe file -> Cobrix (Spark) -> Parquet -> `oliviadb bulk load --kind dli`.
#   SPARK_HOME      Apache Spark 3.5 (spark-shell), run with a JDK 17
#   OLIVIADB_BIN    the directory with the programs `oliviadb` and `oliviadb-server`
#   COBRIX_PACKAGE  the Maven coordinates of Cobrix (default za.co.absa.cobrix:spark-cobol_2.12:2.11.3)
set -eu
here=$(cd "$(dirname "$0")" && pwd)
spark=${SPARK_HOME:?set SPARK_HOME to an Apache Spark 3.5 directory}
bin=${OLIVIADB_BIN:?set OLIVIADB_BIN to the directory with oliviadb and oliviadb-server}
pkg=${COBRIX_PACKAGE:-za.co.absa.cobrix:spark-cobol_2.12:2.11.3}
work=$(mktemp -d)
pid=
cleanup() {
  [ -z "$pid" ] || { kill "$pid" 2>/dev/null && wait "$pid" 2>/dev/null; } || true
  rm -rf "$work"
}
trap cleanup EXIT
cd "$work"
cp -R "$here/lib" "$here/ops.psb" .

# 1. The made-up file as the source system wrote it: EBCDIC, variable-length records with RDWs.
python3 -I "$here/scripts/make_data.py" "$work"

# 2. Cobrix reads it (NOTE records under their PART) and Spark writes Parquet: path and fields.
#    slf4j comes with Spark; asking Maven for 1.7.25 as well can fail.
PARTS_DATA="$work/parts.dat" PARTS_COPYBOOK="$here/PARTS.cpy" PARTS_OUT="$work/parquet" \
  "$spark/bin/spark-shell" --master 'local[1]' --packages "$pkg" --exclude-packages org.slf4j:slf4j-api \
  --conf spark.ui.enabled=false -i "$here/scripts/to_parquet.scala" > spark.log 2>&1 || { cat spark.log; exit 1; }
file=$(ls parquet/*.parquet)
test "$(echo "$file" | wc -l)" -eq 1   # one file: coalesce(1)

# 3. A server with the PARTDB database, and the bulk load of the Parquet files.
apikey=cobrix-operator
hash=$(printf '%s' "$apikey" | openssl dgst -sha256 -r | cut -d' ' -f1)
cat > config.json <<JSON
{"listen":"127.0.0.1:0","native_socket":"bulk.sock","dir":"demo",
 "dli":{"store":"dli/system","library":"lib","runtime":"ebcdic","views":{"test":{"operator":"ops.psb"}}},
 "api_keys":[{"sha256":"$hash","tenant":"test","principal":"operator","scopes":["admin","read","write"]}]}
JSON
"$bin/oliviadb-server" --config config.json > server.log 2>&1 &
pid=$!
i=0
while [ ! -S bulk.sock ] && [ "$i" -lt 100 ]; do i=$((i + 1)); sleep 0.1; done
[ -S bulk.sock ] || { cat server.log; echo "cobrix-dli: the server did not start" >&2; exit 1; }
key() { printf '%s\n' "$apikey"; }
key | "$bin/oliviadb" bulk load --native-socket bulk.sock --kind dli --job cobrix --format parquet --in "$file"

# 4. Count what is there, by segment type, and compare with what the file holds (parts.expected).
key | "$bin/oliviadb" bulk export --native-socket bulk.sock --kind dli --path PARTDB --format ndjson --out out
cat out/part-*.ndjson > all.ndjson
parts=$(grep -c '^{"path":"PARTDB/PART/[^/]*",' all.ndjson || true)
notes=$(grep -c '/NOTE/~' all.ndjson || true)
printf 'PART %s\nNOTE %s\n' "$parts" "$notes" > counts
cat counts
cmp counts parts.expected
# A value that went through the packed-decimal field and back.
grep -q '"PRICE":"1250"' all.ndjson
grep -q 'PARTDB/PART/P0000001/NOTE/~02' all.ndjson
echo "cobrix-dli: ok"
