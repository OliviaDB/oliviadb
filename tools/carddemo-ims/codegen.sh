#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Typed code from CardDemo's IMS sources in Java, Python, Rust and TypeScript (oliviadb codegen):
# each reads the authorization database run.sh loaded, and every field of every segment must be
# what CardDemo's unload program PAUDBUNL wrote, read through CardDemo's own copybooks by a small
# COBOL program (codegen/dump.cbl).
#
# usage: codegen.sh WORKDIR        (the work directory of a run.sh that passed)
#   OLIVIADB_HOME as for run.sh, with liboliviadb_dli, liboliviadb_dli_node and
#   liboliviadb_dli_jni beside the programs.
#   OLIVIADB_DLI_PY=<src of the Python package oliviadb-dli> unless it is installed.
#   OLIVIADB_RUST=<checkout of oliviadb-rust>; OLIVIADB_JS=<checkout of oliviadb-js, installed,
#   @olivia-db/client and @olivia-db/dli built>; OLIVIADB_JAVA=<checkout of oliviadb-java with
#   dli/oliviadb-dli and dli/oliviadb-dli-mapping built (mvn compile)>.
# Needs: cobc, python3, cargo, node, a JDK.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
W=$(cd "${1:?usage: codegen.sh WORKDIR}" && pwd)
: "${OLIVIADB_HOME:?}" "${OLIVIADB_RUST:?}" "${OLIVIADB_JS:?}" "${OLIVIADB_JAVA:?}"
export PATH=$OLIVIADB_HOME:$PATH
lib() { for f in "$OLIVIADB_HOME/lib$1.so" "$OLIVIADB_HOME/lib$1.dylib"; do if [ -e "$f" ]; then echo "$f"; fi; done; }
export OLIVIADB_DLI_LIB=$(lib oliviadb_dli) OLIVIADB_DLI_NODE_LIB=$(lib oliviadb_dli_node)
JNI=$(lib oliviadb_dli_jni)
unset OLIVIADB_DLI_SERVER OLIVIADB_DLI_KEY_FILE
G=$W/codegen
rm -rf "$G"
mkdir -p "$G/cobol" "$G/java/classes" "$G/rs/src" "$G/ts/src"
cd "$W"

# 1. What the COBOL programs write, field by field.
DD_OUTFIL1=$G/cobol/OUTFIL1 DD_OUTFIL2=$G/cobol/OUTFIL2 \
  oliviadb-dlirun --store store --lib lib --module mod DLI,PAUDBUNL,PAUTBUNL > "$G/cobol/PAUDBUNL.out"
cobc -x -std=ibm -fbinary-byteorder=big-endian -I carddemo/cpy -o "$G/cobol/dump" "$HERE/codegen/dump.cbl"
(cd "$G/cobol" && ./dump > dump.txt)

# 2. The code, from the sources as CardDemo has them.
gen() { l=$1; shift; oliviadb codegen "$l" --dbd lib --psb lib --copybooks carddemo/cpy --copybook-map out/copybooks.json "$@"; }
gen java --target plain --package demo.carddemo --out "$G/java/src"
gen python --package auth_dli --out "$G/py"
gen rust --out "$G/rs/src"
gen typescript --package auth_dli --out "$G/ts/src"

# 3. Each language reads the database (in process, one after the other).
PYTHONPATH=$G/py${OLIVIADB_DLI_PY:+:$OLIVIADB_DLI_PY} python3 "$HERE/codegen/read.py" store lib > "$G/python.txt"

cp "$HERE/codegen/read.rs" "$G/rs/src/main.rs"
cat > "$G/rs/Cargo.toml" <<CARGO
[package]
name = "read"
version = "0.0.0"
edition = "2021"
publish = false

[dependencies]
oliviadb-dli = { path = "$OLIVIADB_RUST/oliviadb-dli" }
oliviadb = { path = "$OLIVIADB_RUST/oliviadb", default-features = false }

[workspace]
CARGO
RUST_TARGET=${RUST_TARGET:-$G/rs-target}
CARGO_TARGET_DIR=$RUST_TARGET cargo build --quiet --manifest-path "$G/rs/Cargo.toml"
"$RUST_TARGET/debug/read" store lib > "$G/rust.txt"

cp "$HERE/codegen/read.ts" "$G/ts/src/"
ln -s "$(cd "$OLIVIADB_JS" && pwd)/node_modules" "$G/ts/node_modules"
echo '{"type": "module"}' > "$G/ts/package.json"
cat > "$G/ts/tsconfig.json" <<'TS'
{"compilerOptions": {"target": "ES2022", "module": "NodeNext", "moduleResolution": "NodeNext", "strict": true,
  "noUnusedLocals": true, "noUnusedParameters": true, "exactOptionalPropertyTypes": true, "verbatimModuleSyntax": true,
  "types": ["node"], "rootDir": "src", "outDir": "dist"}, "include": ["src"]}
TS
"$G/ts/node_modules/.bin/tsc" -p "$G/ts"
node "$G/ts/dist/read.js" store lib > "$G/typescript.txt"

CP=
for m in oliviadb-dli oliviadb-dli-mapping; do CP=$CP:$(cd "$OLIVIADB_JAVA/dli/$m/target/classes" && pwd); done
javac -d "$G/java/classes" -cp "$CP" "$HERE/codegen/Read.java" $(find "$G/java/src" -name '*.java')
OLIVIADB_JNI_LIB=$JNI java --enable-native-access=ALL-UNNAMED -cp "$G/java/classes$CP" Read store lib > "$G/java.txt"

# 4. The same segments and values everywhere.
for l in cobol/dump python rust typescript java; do python3 -I "$HERE/codegen/canon.py" "$G/$l.txt" > "$G/$l.canon"; done
n=$(grep -c '^PAUTSUM0|' "$G/cobol/dump.canon") d=$(grep -c '^PAUTDTL1|' "$G/cobol/dump.canon")
[ "$n" = 21 ] && [ "$d" = 202 ] || { echo "FAIL the COBOL dump has $n summaries and $d details"; exit 1; }
for l in python rust typescript java; do
  diff "$G/cobol/dump.canon" "$G/$l.canon" > "$G/$l.diff" || { echo "FAIL $l differs from what COBOL wrote:"; head -6 "$G/$l.diff"; exit 1; }
  echo "ok   $l: 21 summaries and 202 details, every field as PAUDBUNL wrote it"
done
# The one summary whose account id is no number (PAUDBUNL skips it too) is refused by name.
for l in python rust typescript java; do
  grep -q '^list: .*PA-ACCT-ID' "$G/$l.txt" || { echo "FAIL $l did not refuse the record by its field: $(grep '^list' "$G/$l.txt")"; exit 1; }
  echo "     $l: $(grep '^list' "$G/$l.txt")"
done
echo "carddemo-ims codegen: all checks passed"
