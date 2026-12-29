<!-- SPDX-License-Identifier: Apache-2.0 -->
# Stage 4: Move the data

Each database is unloaded on the mainframe, transferred as bytes, loaded into its store and
then proved equal to the source: the same segments, in the same parents, with the same bytes.
This page says what OliviaDB reads today, how to produce it on IMS, how to convert the data's
representation when the programs need it, how to load and how to verify.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/mainframe-data.svg"

<figcaption>An unload program on IMS writes OliviaDB's portable unload format, or (Enterprise) an HD Reorganization Unload is taken; the file is transferred in binary, loaded, and verified by counts, checksums and a comparison with the source</figcaption>
</figure>

**You are done when**, for every database: the transferred files have the sender's checksums,
the load completed, the segments OliviaDB holds equal the source's segment for segment, and
`oliviadb check` (or, for an HDAM database with the installation's module, the comparison
through the server) finds nothing.

## What OliviaDB reads today

| Input | Command | Edition | Notes |
|---|---|---|---|
| OliviaDB's portable unload format (`HDBUNL01`, [spec](../spec/unload-format.md)) | `oliviadb bulk load --kind dli --format ims-unload` through the server | open core | resumable by job name; every insert goes through the DL/I rules; secondary indexes and logical links maintained |
| NDJSON, CSV, Parquet (`path` and `fields`) | `oliviadb bulk load --kind dli --format ndjson\|csv\|parquet` | open core | fields encoded by the DBD's `FIELD` statements |
| OliviaDB's text extract (one JSON line per database record) | `oliviadb load --store DIR --lib DIR --in FILE` offline | open core | the fastest load: key-ordered tables written straight to the store; not for an HDAM database with the installation's module (stage 3) |
| An HD Reorganization Unload, HISAM or SHISAM data sets, a DEDB unload | `oliviadb-migrate load --format hd\|hisam\|shisam\|dedb --dbd NAME --in FILE` offline | **OliviaDB Enterprise** | keys, secondary indexes and logical links rebuilt; what is refused is listed in [operations](../operations.md#ims-unloads-and-data-sets-oliviadb-migrate-load-format) |
| OliviaDB's portable unload format, offline | `oliviadb load --format ims-unload --dbd NAME --in FILE` | open core | for a store without a running server; into an empty database, `--unsorted` when the input is not in the key order of its representation |
| Changes committed on IMS since an unload, as OliviaDB's portable change file ([spec](../spec/change-file-format.md)) | `oliviadb apply --in FILE [--after TIME]` | open core | a capture program on IMS writes the file; see "Changes since the unload" below |
| A database kept in step with IMS **from its logs** | | not a migration path | OliviaDB Enterprise reads IMS logs with data capture records into a read-only replica (below); the open core reads no IMS log: use the change file |

OliviaDB Enterprise also builds a read-only replica of IMS databases for agents and SQL, kept
current from IMS logs with data capture records ([embedding, C ABI
4](../integration.md#c-abi-version-4-replica-of-an-ims-database)). That replica is not a
migration path: its databases are not written by programs.

## 1. Unload on IMS

**With OliviaDB Enterprise**, take an HD Reorganization Unload of each HD database (or the
HISAM or SHISAM data sets, or a DEDB unload) as your operations do today, and load it with
`oliviadb-migrate load` in step 4.

**With the open core**, write an unload program: a DL/I program with a PSB that is sensitive to
every segment type of the database (`PROCOPT=G`), that reads the database from start to end with unqualified GN calls and
writes each segment in the portable unload format:

```text
file    = "HDBUNL01" name_len:u16 name:name_len bytes record* 0x00
record  = level:u8 (1..)  seg_len:u8  segment_name:seg_len bytes  data_len:u32  data
```

* Integers are big-endian (as the mainframe writes them). `"HDBUNL01"`, the database `name` and
  each `segment_name` are ASCII: write them as hexadecimal constants (`PART` is X'50415254'),
  not as EBCDIC text.
* After each GN with a blank or GA/GK status, the PCB gives the record's fields: the level
  (`SEG-LEVEL`, as a number), the segment name (the PCB's segment name feedback, without
  trailing blanks), and the I/O area holds the data: `data_len` is the segment's length
  (`BYTES=`; for a variable-length segment its size field, which `data` includes).
* GB ends the walk; write the final 0x00. Nothing may follow it: a reader refuses trailing
  bytes, so make sure the file system or the transfer does not pad the file.
* Count the segments per type as you write them, and print the counts: they are the source's
  side of step 5.

The data stays exactly as IMS holds it: EBCDIC text, packed and zoned decimals, binary fields
and bytes outside any field. Unload while nothing updates the database (stage 7 for the final
one), so the file is one consistent state.

GSAM, HSAM and SHSAM data are not databases in a store: they are data sets the host gives the
program (`oliviadb_set_dd`, `oliviadb_dataset_write`; `oliviadb_dataset_write_v` for GSAM
`RECFM=V`, `VB` or `U`, whose records keep their own lengths). Transfer them as files with the
programs' other data sets ([embedding, C ABI 2](../integration.md#c-abi-version-2)).

In the rehearsal there is no IMS, so the first script makes the two files the unload programs
would have written, EBCDIC data in the portable unload format, and the sender's checksums:

<!-- test: guide-mainframe/40-unload.sh -->
```sh
# Stand-in for the files that arrive from the mainframe: EBCDIC segments in OliviaDB's
# portable unload format (HDBUNL01), one file per database.
cat > PARTDB.src.ndjson <<'DATA'
{"path":"PARTDB/PART/P00001","fields":{"PARTNO":"P00001","DESC":"BOLT"}}
{"path":"PARTDB/PART/P00001/STOCK/NRTH","fields":{"LOC":"NRTH","QTY":"000120"}}
{"path":"PARTDB/PART/P00001/STOCK/SOUT","fields":{"LOC":"SOUT","QTY":"000040"}}
{"path":"PARTDB/PART/P00002","fields":{"PARTNO":"P00002","DESC":"NUT"}}
{"path":"PARTDB/PART/P00002/STOCK/NRTH","fields":{"LOC":"NRTH","QTY":"000300"}}
{"path":"PARTDB/PART/P00003","fields":{"PARTNO":"P00003","DESC":"WASHER"}}
DATA
cat > ORDDB.src.ndjson <<'DATA'
{"path":"ORDDB/ORDER/00000101","fields":{"ORDNO":"00000101","PARTNO":"P00001"}}
{"path":"ORDDB/ORDER/00000102","fields":{"ORDNO":"00000102","PARTNO":"P00002"}}
{"path":"ORDDB/ORDER/00000103","fields":{"ORDNO":"00000103","PARTNO":"P00001"}}
DATA
for db in PARTDB ORDDB; do
  oliviadb bulk convert --dbd lib/$db.dbd --from ndjson --to ims-unload --runtime ebcdic \
    --in $db.src.ndjson --out $db.unl > /dev/null
done
od -A d -t x1 PARTDB.unl | head -3 | tr -s ' '
# The sender's checksums, sent with the files.
openssl dgst -sha256 -r PARTDB.unl ORDDB.unl > sent.sha256
```

<!-- test: guide-mainframe/40-unload.out -->
```text
0000000 48 44 42 55 4e 4c 30 31 00 06 50 41 52 54 44 42
0000016 01 04 50 41 52 54 00 00 00 14 d7 f0 f0 f0 f0 f1
0000032 c2 d6 d3 e3 40 40 40 40 40 40 40 40 40 40 02 05
```

The dump reads as the format above: `HDBUNL01`, the name length 6 and `PARTDB` in ASCII; then
level 1, name length 4, `PART`, data length X'14' (20) and the segment in EBCDIC (`D7 F0 F0 F0
F0 F1` is `P00001`, `C2 D6 D3 E3` `BOLT`, `40` the EBCDIC blank); then level 2 and `STOCK`.

* `oliviadb bulk convert --dbd FILE --from ndjson --to ims-unload --runtime ebcdic`: offline,
  no server: NDJSON records (`path`, `fields`) to the portable unload format, each field encoded
  by the DBD's `FIELD` statement in the given representation. The rehearsal uses it to make
  test data; step 3 uses it to convert.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, write an IMS unload program in COBOL for each database
    in lib/ (the runbook's Move the data page, step 1): a PSB sensitive to every segment
    type, an unqualified GN walk, each segment written as an HDBUNL01 record with level,
    segment name in ASCII and the data as it is, the 0x00 at the end, and the count per
    segment type printed at the end. Test it with GnuCOBOL against a copy of our test store
    and check its output with oliviadb bulk convert --from ims-unload --to ndjson.
    ```

## 2. Transfer

Transfer every unload **in binary**: no character conversion, no record handling, no trailing
padding. A text transfer would turn packed decimals and binary fields into garbage. Send a
checksum of each file with it and compare at the other end:

```sh
openssl dgst -sha256 -r PARTDB.unl ORDDB.unl
```

A file whose checksum differs is not loaded: transfer it again. Keep the transferred files
until the cut-over is accepted; they are the source side of every comparison.

## 3. Convert the representation (ASCII programs only)

If the programs run with EBCDIC program storage (`runtime` `ebcdic`, stage 2), skip this step:
the bytes load as they are.

If the programs are compiled for ASCII (GnuCOBOL, `ascii-be`), their character fields must be
ASCII too. `oliviadb bulk convert` converts a database field by field by its DBD: it decodes
each segment by the `FIELD` statements in the source representation and encodes it again in
the target's:

| `FIELD TYPE=` | Decoded as | Encoded as |
|---|---|---|
| `C` (the default) | text, when every byte is a character and no field of another type lies in it | text in the target's character set, padded with blanks |
| `P` | a packed decimal number | the same packed bytes |
| `H`, `F` | a 2- or 4-byte binary integer | the integer in the target's byte order |
| `X` and others | bytes | the same bytes |

What to know before you rely on it:

* **The `FIELD` statement decides, not the value.** IMS itself calls a `TYPE=C` field
  alphanumeric data or a mix of types of data and checks none of it (IMS 13 System Utilities,
  SC19-3662-04, DBD generation, `FIELD` statement, `TYPE=`), so a character key often holds a
  packed or binary part. Declare that part with a `FIELD` statement of its own, `TYPE=P`, `X`,
  `H` or `F`: fields may overlap (the same section, `START=`), and the part keeps its bytes while
  the rest of the field is recoded. A control character in a part that no such statement covers
  stops the conversion. Packed bytes that happen to look like characters cannot be told from
  characters: compare your copybooks with the DBD before you convert.
* **HIGH-VALUES** (X'FF', an end marker in many databases) is no character of code page 037. A
  character field that is X'FF' throughout stops the conversion unless you say
  `--high-values keep` (or `keep:SEGMENT.FIELD,...`) to the second step: the field then keeps
  its bytes, and the report counts such fields. Say it again on the way back. X'FF' in a part
  of a field needs a `FIELD` statement for that part.
* **LOW-VALUES** (X'00') stays X'00'.
* **All that cannot be converted is listed at once**: per field, how many records and the first
  lines. Nothing is written. `--show-keys` adds the bytes.

* **The order of keys can change**: ASCII does not sort like EBCDIC ([key
  order](target.md#key-order-what-ascii-be-changes); the check below). A database can [keep the
  EBCDIC order](target.md#keep-the-ebcdic-order).
* **EBCDIC means code page 037** ([code pages](target.md#code-pages); see below for another).

* **Every byte must be covered by a `FIELD`.** DBDs often declare only the sequence field and the
  search fields. A byte that no `FIELD` covers and that is not a blank stops the conversion,
  naming it: `PART: byte offset 6 is covered by no FIELD of the DBD and is not a space; it
  cannot be written as bulk fields`. For the conversion, make a copy of the DBD whose `FIELD`
  statements cover every byte of each segment with its type, taken from the segment's
  copybook, and give that copy to `--dbd`. The store keeps using the library's DBD.
* **Zoned decimals declared `C`** convert character by character. A signed zoned field's last
  byte carries its sign in its zone (a positive 1 is X'C1', the character `A`), and becomes the
  same character in ASCII. Check how your compiler represents signed `DISPLAY` fields in ASCII
  before you accept the result for such fields.
* **REDEFINES**: a segment whose bytes mean different things by a type code needs one
  conversion DBD per variant, or a conversion program of your own.

The rehearsal checks the checksums and converts both databases to ASCII with big-endian
binary:

<!-- test: guide-mainframe/41-to-ascii.sh -->
```sh
# The files arrived whole: the same checksums as the sender's.
openssl dgst -sha256 -r PARTDB.unl ORDDB.unl | cmp - sent.sha256 && echo "checksums: same as sent"
# EBCDIC to ASCII, field by field, by the DBD's FIELD statements: decode, then encode.
for db in PARTDB ORDDB; do
  oliviadb bulk convert --dbd lib/$db.dbd --from ims-unload --to ndjson --runtime ebcdic \
    --in $db.unl --out $db.ndjson > /dev/null
  oliviadb bulk convert --dbd lib/$db.dbd --from ndjson --to ims-unload --runtime ascii-be \
    --in $db.ndjson --out $db.ascii.unl > /dev/null
  echo "$db: $(wc -l < $db.ndjson | tr -d ' ') segments"
done
```

<!-- test: guide-mainframe/41-to-ascii.out -->
```text
checksums: same as sent
PARTDB: 6 segments
ORDDB: 3 segments
```

`$db.ndjson`, the decoded source, is kept: step 5 compares the loaded database with it.

### Find the fields whose order changes

This compares, for every text value of each segment type and field, the order IMS has with
the order of the converted bytes:

<!-- test: guide-mainframe/41-verify-order.sh -->
```sh
cat > keyorder.py <<'PY'
import json, sys
PAGE = "cp037"          # the code page of the IMS data, as Python names it
values = {}             # (segment, field) -> its text values
for name in sys.argv[1:]:
    for line in open(name, encoding="utf-8"):
        record = json.loads(line)
        segment = record["path"].split("/")[-2]
        for field, value in record["fields"].items():
            if isinstance(value, str):
                values.setdefault((segment, field), set()).add(value)

def stored(value, page):    # "x...:..." is how bulk convert writes bytes that are not text
    return bytes.fromhex(value.split(":", 1)[1]) if value.startswith(("x:", "x037:")) else value.encode(page)

changed = 0
for (segment, field), found in sorted(values.items()):
    ims = sorted(found, key=lambda v: stored(v, PAGE))
    for a, b in zip(ims, ims[1:]):
        if stored(a, "latin-1") > stored(b, "latin-1"):
            print(f"{segment}.{field}: IMS has {a!r} before {b!r}, ascii-be the other way round")
            changed += 1
            break
print(f"{len(values)} fields compared, {changed} change their order")
PY
python3 keyorder.py PARTDB.ndjson ORDDB.ndjson
```

<!-- test: guide-mainframe/41-verify-order.out -->
```text
6 fields compared, 0 change their order
```

It takes all parents' segments together, so it can report a field whose values never meet
under one parent, and a `TYPE=X` field, which is written as hexadecimal digits and keeps its
bytes: check each line it prints against the DBD. A field it reports matters when programs
read by it (the sequence field, a search field in a range SSA) or match on it.

The server's load (step 4) puts the segments into their new order: an unload whose twins are
in EBCDIC order, loaded with `oliviadb bulk load --runtime ascii-be`, is read back in ASCII
order. Offline, load such a file with `oliviadb load --format ims-unload --unsorted`.

### Data in another code page

`bulk convert` decodes EBCDIC as 037, one character for each byte, so no byte is lost:
between the two conversions above, encode each text value as 037 again (its original bytes)
and decode it with the right page. Name the fields to treat: **text fields only**. Signed
zoned fields must stay as they are (in page 273, X'C0', the positive zero, is `ä`).

```sh
cat > recode.py <<'PY'
import json, sys, urllib.parse as url
page, text = sys.argv[1], set(sys.argv[2:])     # e.g. cp273 PART.DESC CUSTOMER.NAME
def fix(value):
    return value if value.startswith(("x:", "x037:")) else value.encode("cp037").decode(page)
moved = {}                                      # old path -> new path, for the children
for line in sys.stdin:
    record = json.loads(line)
    old = record["path"]
    parts = old.split("/")                      # DBD/SEGMENT/key/SEGMENT/key...
    segment, key = parts[-2], url.unquote(parts[-1])
    for field, value in record["fields"].items():
        if f"{segment}.{field}" in text:
            record["fields"][field] = fix(value)
            if value == key:                    # the sequence field is in the path too
                parts[-1] = url.quote(fix(value), safe="~")
    parent = "/".join(parts[:-2])
    record["path"] = moved[old] = "/".join([moved.get(parent, parent), segment, parts[-1]])
    print(json.dumps(record, ensure_ascii=False))
PY
python3 recode.py cp273 PART.DESC < PARTDB.ndjson > PARTDB.recoded.ndjson
```

Then convert `PARTDB.recoded.ndjson` to `ascii-be` in place of `PARTDB.ndjson`, and compare
with it in step 5. The `ascii-be` side is Latin-1, one byte per character. Python has the
pages 037, 273, 500 and 1140; for one it does not have (297, 1047), decode with a tool that
has that table. Set `PAGE` in `keyorder.py` to the page too, and run it on the recoded files.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, make a conversion DBD for each database whose programs
    run with ASCII data: a copy of the DBD in conv/ whose FIELD statements cover every byte
    of every segment, typed from the copybooks in copy/. Convert each unload with oliviadb
    bulk convert (ebcdic to ndjson, ndjson to ascii-be) and show me ten converted segments
    per type beside the EBCDIC originals, with every signed zoned field called out.
    ```

### Files converted by an earlier version

Versions 0.5.0 to 0.7.0 decided by the value of a `TYPE=C` field whether to recode it, in `bulk
convert` and in `bulk load` of an `ims-unload` file of another runtime, and reported success.
Affected data:

* a `TYPE=C` field, key or not, filled to its whole length with at least one letter outside
  ASCII (`é`, `ü`), or one holding a control character (binary or packed bytes among
  characters, HIGH-VALUES): copied in EBCDIC, the characters too;
* packed or binary bytes inside a `TYPE=C` field that all look like characters: recoded.

Convert the source files again with this version, after declaring the packed and binary parts in
the DBD, and compare the result byte for byte with what you loaded (`cmp`, or an export of the
loaded database): each difference is a record to reload. Converting an affected file back to
EBCDIC gives the original bytes, so a round trip does not show the fault. Data that ASCII
programs have changed since the load has no other way back than the source.

## 4. Load

The server must be running (stage 3) and hold the stores. `oliviadb bulk load` sends the file
to it over its local native socket, in batches; each batch is one commit of ordinary DL/I
inserts under the operator's view PSB (it needs `PROCOPT` `I` or `A` on every segment, and the
key's scopes `admin` and `write`).

<!-- test: guide-mainframe/42-load.sh -->
```sh
for db in PARTDB ORDDB; do
  oliviadb bulk load --native-socket ops.sock --kind dli --job load-$db --format ims-unload \
    --dbd lib/$db.dbd --runtime ascii-be --in $db.ascii.unl < migration-key
done
```

It prints one JSON line per database: `"records"` loaded and `"state":"complete"`.

| Switch | Meaning |
|---|---|
| `--native-socket ops.sock` | the server's `native_socket`; the API key comes on standard input |
| `--kind dli` | DL/I databases (the default for `--format ims-unload`) |
| `--job NAME` | the name of the checkpoint: run the same command again after an interruption and it goes on from the last committed batch (`resumed_from`); a finished job loads nothing twice |
| `--format ims-unload` | the portable unload format; `ndjson`, `csv`, `parquet` take `path` and `fields` |
| `--dbd FILE` | the DBD whose `FIELD`s describe the segments |
| `--runtime ascii-be` | the representation of the file's data |
| `--in FILE\|DIR` | a file, or the directory of an export |

* **Order.** Load a logical relationship's logical parent's database before the database of
  its logical children (a logical child whose logical parent is not there yet is refused), and the databases
  with secondary indexes like any other: their index entries are written with each source
  segment.
* **Refused batches.** A segment that exists already, a missing parent or twins out of order
  fail the batch with 409 and leave the checkpoint where it was; a segment the view PSB does not
  allow is refused with 403. The command says which and stops; nothing of that batch is stored.
* **Speed.** Each batch is synced to disk. A client of the bulk admin routes can sync every Nth batch only
  (`"sync": false` on the others; [bulk loads of DL/I databases](../operations.md#export-and-load-data-in-bulk));
  measure your own rates on a sample, as operations' "Sizing a rehearsal" does.

**Offline, faster:** `oliviadb load --store DIR --lib DIR --in EXTRACT` loads OliviaDB's text
extract with the server stopped, writing key-ordered tables directly; it is how data moves
between OliviaDB stores ([extract and load](../dli-quickstart.md#6-extract-and-load)).
**OliviaDB Enterprise:** `oliviadb-migrate load --format hd --dbd PARTDB --in PARTDB.unl --store
plant --lib lib` reads an HD Reorganization Unload directly (`hisam` and `shisam` with
`--lrecl`, and `--overflow`, `--overflow-lrecl` for a HISAM overflow data set; `dedb`).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, load every converted unload into the server with
    oliviadb bulk load --kind dli --format ims-unload, one --job per database, logical
    parents' databases first. If a run stops, run the same command again without changing the
    job name. Report records loaded per database and every refused batch with its reason.
    ```

## 5. Verify

Three checks, all of which must hold:

1. **Counts**: segments per type in OliviaDB equal the counts the unload program printed.
2. **Contents**: every segment equal to the source's, in the same parent: unload the database
   from OliviaDB, decode it the same way the source was decoded, sort both and compare. Sort,
   because an HDAM database comes out in its randomizer's order of roots.
3. **Integrity**: `oliviadb check` reads every block, every index entry and every logical link
   of the store.

<!-- test: guide-mainframe/43-verify.sh -->
```sh
# Unload each database from OliviaDB, decode it as the source was decoded, and compare.
for db in PARTDB ORDDB; do
  rm -rf check-$db
  oliviadb bulk export --native-socket ops.sock --kind dli --path $db --format ims-unload \
    --dbd lib/$db.dbd --runtime ascii-be --out check-$db < migration-key > /dev/null
  for part in check-$db/part-*.unl; do
    oliviadb bulk convert --dbd lib/$db.dbd --from ims-unload --to ndjson --runtime ascii-be \
      --in $part --out $part.ndjson > /dev/null
  done
  sort check-$db/*.ndjson > $db.loaded.sorted
  sort $db.ndjson > $db.source.sorted
  if cmp -s $db.source.sorted $db.loaded.sorted; then
    echo "$db: $(wc -l < $db.loaded.sorted | tr -d ' ') segments, same as the source"
  else
    echo "$db: differs from the source"; diff $db.source.sorted $db.loaded.sorted; exit 1
  fi
done
oliviadb check --store plant --lib lib --online --ascii > check.txt
grep -E '^database|^result' check.txt
```

<!-- test: guide-mainframe/43-verify.out -->
```text
PARTDB: 6 segments, same as the source
ORDDB: 3 segments, same as the source
database PARTDB: 6 segments, 0 index entries, 0 logical-link entries
result: clean (0 errors, 0 warnings)
```

* `oliviadb bulk export --kind dli --path DB --format ims-unload --out DIR`: a consistent
  snapshot of the database in parts of at most `--part-records` records (4096 by default), each
  starting at a root, with `MANIFEST.json` (records per part, their checksums, the version read).
  Run again with the same `--out`, it continues an interrupted export.
* `oliviadb check --store plant --lib lib --online --ascii`: checks a copy taken beside the
  server. `ORDDB` is not in its report: it is in its own store (`orders`), which the command
  does not open without `--map`. To check it too, give `--map ORDDB=orders` and the randomizing
  module the server is given (`--randomizer NAME=LIB`); a database that cannot be opened is
  reported as `database-unusable`, exit 3.
* Exit codes of `oliviadb check`: 0 clean, 1 warnings or the check could not run, 2 wrong usage, 3 errors.

A field written as bytes (`x037:` in the source, `x819:` after the load) differs in the sorted
comparison although the data is right: for such a segment type, decode the converted file
(`bulk convert --from ims-unload --to ndjson --runtime ascii-be --in $db.ascii.unl`) and
compare with that.

**If a check fails**: a count that differs points at the unload or the transfer (compare the
unload program's counts with the source's own statistics first); a content difference names
the segment: look at its bytes on both sides, usually a field the conversion DBD types wrongly;
an error of `oliviadb check` names the store, the database and the finding ([integrity
check](../operations.md#integrity-check-oliviadb-check)). Fix the cause, then reload the
database into an empty store: do not patch a loaded database by hand.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, verify every loaded database as in the runbook's Move
    the data page, step 5: segment counts per type against the counts our unload programs
    printed, a sorted comparison of every segment exported through the server with the
    decoded source, and oliviadb check --online on every store it can open. Give me one line
    per database, and for any difference the first three differing segments with their bytes
    on both sides.
    ```

## Changes since the unload (a short freeze)

An unload takes time, and IMS goes on updating while it is transferred and loaded. The open
core can load the unload, then apply the changes IMS committed after it, so the final freeze
only has to cover the last few changes instead of the whole transfer.

What is supported:

* **Initial load** from the portable unload format, offline (`oliviadb load --format
  ims-unload`) or through the server (`oliviadb bulk load`, step 4).
* **Ongoing capture** from OliviaDB's portable change file ([format](../spec/change-file-format.md)):
  `ISRT`, `REPL` and `DLET` of segments, grouped in units of work by commit lines, each unit one
  OliviaDB commit. `oliviadb apply` keeps the position it reached in the store, so a run can be
  repeated or continued with a longer file; `--after TIME` leaves out the units the unload
  already holds (those committed at or before the time the unload was taken).
* The database is read by DL/I programs only after the last file is applied; while changes are
  applied nothing else writes it.

What is not supported:

* **Reading IMS logs.** The open core reads no IMS log or data capture record: a capture
  program on IMS (an exit, or a program that reads your own change records) writes the change
  file. Reading the logs is OliviaDB Enterprise.
* **A change file produced for you.** Neither IMS nor OliviaDB writes one by itself: you write the
  capture program, from the format.
* **Checking that the unload and the first change fit.** The applier does not know at which
  source time the unload was taken: you give it with `--after`. A change that finds the copy
  different (a delete of a segment that is not there) is counted and the command exits 4: a
  nonzero count means the unload and the changes do not fit, so load again.
* **Applying while programs write the copy**, and a cut-over without the final freeze: the
  last unit is only known when IMS has stopped.

The rehearsal loads a database of two parts, then applies one unit that changes one part and
adds another (the rehearsal's data is ASCII, so the hexadecimal bytes can be read; on IMS they
are the EBCDIC bytes the database holds):

<!-- test: schema-ims-capture/lib/PARTDB.dbd -->
```text
         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=20
         FIELD NAME=(PARTNO,SEQ,U),BYTES=8,START=1,TYPE=C
         FIELD NAME=DESC,BYTES=12,START=9,TYPE=C
         DBDGEN
         FINISH
         END
```

<!-- test: schema-ims-capture/10-capture.sh -->
```sh
# The unload, taken at source time 100 (in the rehearsal: made from two records).
cat > P.ndjson <<'DATA'
{"path":"PARTDB/PART/P00001","fields":{"PARTNO":"P00001","DESC":"BOLT"}}
{"path":"PARTDB/PART/P00002","fields":{"PARTNO":"P00002","DESC":"NUT"}}
DATA
oliviadb bulk convert --dbd lib/PARTDB.dbd --from ndjson --to ims-unload --runtime ascii-be \
  --in P.ndjson --out PARTDB.unl > /dev/null
# The changes IMS committed afterwards: P00001 gets a new description, P00003 is added.
# (A unit at time 90, which the unload already holds, is in the file too.)
cat > changes.ndjson <<'DATA'
{"op":"DLET","dbd":"PARTDB","segment":"PART","ckey":"x:","data":"x:503030303039202047484f535420202020202020","time":90}
{"commit":true,"time":90}
{"op":"REPL","dbd":"PARTDB","segment":"PART","ckey":"x:","data":"x:5030303030312020574153484552202020202020","time":101}
{"op":"ISRT","dbd":"PARTDB","segment":"PART","ckey":"x:","data":"x:5030303030332020534352455720202020202020","time":101}
{"commit":true,"time":101}
DATA
oliviadb load --store plant --lib lib --ascii --format ims-unload --dbd PARTDB --in PARTDB.unl
oliviadb apply --store plant --lib lib --ascii --in changes.ndjson --after 100
# Again: nothing is applied twice.
oliviadb apply --store plant --lib lib --ascii --in changes.ndjson --after 100
oliviadb extract --store plant --lib lib --dbd PARTDB 2>/dev/null > extract.txt
grep -o '"data":"x:[0-9A-F]*"' extract.txt
```

<!-- test: schema-ims-capture/10-capture.out -->
```text
loaded 2 segments into PARTDB (2 roots, 0 deleted segments dropped, 0 control records)
applied 1 units (2 changes), 0 units already applied skipped, 0 changes found the copy different
applied 0 units (0 changes), 1 units already applied skipped, 0 changes found the copy different
"data":"x:5030303030312020574153484552202020202020"
"data":"x:50303030303220204E5554202020202020202020"
"data":"x:5030303030332020534352455720202020202020"
```

`oliviadb apply` prints the units and changes applied, the units skipped because the store
already holds them, and the changes that found the copy different; it exits 0, 4 when any
change found the copy different, and 3 when the file or a line of it is refused (the message
names the line).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, plan the capture for our cut-over from the runbook's
    "Changes since the unload": which of our IMS databases change while the unload is
    transferred, a capture program on IMS that writes OliviaDB's change file (ISRT, REPL, DLET
    with the concatenated key and the segment bytes, one commit line per IMS sync point), and
    the order: unload at time T, load, then oliviadb apply --after T on each file until the
    last one, taken in the freeze. Say what the applier reports for a database that did not fit.
    ```

Next: [stage 5, run the programs](programs.md).
