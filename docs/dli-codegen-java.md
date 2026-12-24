<!-- SPDX-License-Identifier: Apache-2.0 -->
# Java records and repositories from DBD, PSB and copybooks

`oliviadb codegen java` turns the DBD and PSB sources of an IMS estate, and the COBOL copybooks
of its segments, into Java for the [Java SDK](https://github.com/OliviaDB/oliviadb-java): a record
per segment (`@Segment`, `@Field`, `@Key`, `@When`, `@Child`), a Spring Data repository per root segment
(`OliviaDbRepository`), and a class per PSB with the operations its PCBs allow. It also writes a
description of the mapping (`--emit-json`) that other tools read, and that `oliviadb-server` reads
(`dli.mapping`) to answer over HTTP with every field of a segment, not only its key.

!!! info "What you give it"
    The DBDGEN and PSBGEN sources (`*.dbd`, `*.psb`), and, for the layout of the data, the copybook
    of each segment's I/O area. A DBD names a segment's length and its sequence field and usually few
    more fields; the meaning of the bytes is in the copybooks. Without a copybook a segment has the fields
    of its DBD `FIELD` statements.

```sh
oliviadb codegen java --dbd dbd --psb psb --copybooks cpy \
    --package com.example.auth --out src/main/java --emit-json mapping.json
```

| Option | Meaning |
|---|---|
| `--dbd DIR` | DBD sources: every `*.dbd` of the directory (or a file). May be repeated. Required |
| `--psb DIR` | PSB sources, every `*.psb` |
| `--copybooks DIR` | where copybooks are found. May be repeated |
| `--copybook-map FILE` | which copybook is which segment's I/O area, and the rules for REDEFINES ([below](#copybooks)). Default: `copybooks.json` in a copybook directory, if there is one |
| `--target` | `spring-boot-4` (default) and `spring-boot-3`: aggregates with `@Child` lists and repositories (the same text: it uses only `com.oliviadb.data` and `com.oliviadb.dli.mapping`, which the Java SDK's Boot 4 and Boot 3.5 builds both have; the target says which Spring Data artifact the project depends on, `spring-data-oliviadb` or `spring-data-oliviadb-boot3`); `plain`: records with `parent`, no Spring types |
| `--package NAME` | package of the generated classes; one subpackage per DBD, `psb` for the PSB classes (default `com.example.ims`) |
| `--out DIR` | source root for the Java files |
| `--emit-json FILE` | the mapping description ([schema](#the-mapping-description)) |

One of `--out` and `--emit-json` is required. In a Maven build the same is the goal
`oliviadb-codegen:generate-dbd` of `oliviadb-codegen-maven-plugin`, which runs this command
(`executable`, default `oliviadb`) and adds the output to the compile source roots; its parameters are the
options above (`dbd`, `psb`, `copybooks`, `copybookMap`, `target`, `packageName`, `mappingFile`,
`outputDirectory`, and `cobolParser` for the parse service).

## Copybooks

OliviaDB reads copybooks itself; no parse service is needed (`OLIVIADB_COBOL_PARSER` is not used here, and the
`cobolParser` option of the build plugins has no effect on copybooks). A copybook holds data description entries
only. What is read:

* reference format, fixed (sequence area in columns 1-6, the indicator in column 7 for comment, debugging and
  continuation lines, text in columns 8-72, a literal open at column 72 continued on the next line) or free
  (a `>>SOURCE FORMAT FREE` directive, or lines that cannot be fixed format), and `*>` floating comments;
* `COPY member [REPLACING ==a== BY ==b==, word BY word, LEADING|TRAILING ==a== BY ==b==]`, nested up to 8 deep;
  pseudo-text must sit on one line;
* level numbers 01-49, 66 (RENAMES, THRU: laid out, not mapped as a field), 77 and 88 (VALUE, VALUES, a THRU range
  keeps its first value);
* PICTURE (`S 9 X A N G V P Z B 0 / , . + - * $ CR DB E`, repeat counts) and USAGE (DISPLAY, NATIONAL and PIC N/G at
  two bytes a character, BINARY and COMP-4/COMP-5 at 2, 4 or 8 bytes for 1-4, 5-9 and 10-18 digits, PACKED-DECIMAL and
  COMP-3 at digits/2+1, COMP-1 four bytes, COMP-2 eight, INDEX four). **A group's USAGE applies to every item under it**;
* SIGN (on an item or a group, whose clause applies to its signed DISPLAY items) with SEPARATE CHARACTER (one byte
  more), SYNCHRONIZED (on an item, or on the level-01 record, which synchronizes every elementary item under it:
  slack bytes before the item to its halfword, fullword or doubleword boundary), BLANK WHEN ZERO on edited items, OCCURS (fixed, `n TO m`, DEPENDING ON, KEY and INDEXED BY),
  REDEFINES (the redefined item must be an earlier entry of the same level and group) and VALUE.

The layouts are checked, item by item, against those GnuCOBOL gives for a few hundred random records made of these
clauses, some brought in by `COPY ... REPLACING` (`tools/copybook_oracle.py`). For `SYNCHRONIZED` on the level-01
record alone GnuCOBOL is given the clause on every item, since it ignores it on the record.

A word or clause the reader does not know, a PICTURE symbol outside that list, a literal left open, or a COPY it
cannot read stops the run with the copybook, the line and the word; nothing is skipped. The rules come from the
Enterprise COBOL Language Reference (Data division: PICTURE, USAGE, SIGN, SYNCHRONIZED, OCCURS, REDEFINES,
RENAMES, VALUE, "Reference format", COPY) and the GnuCOBOL Programmer's Guide; for the CardDemo copybooks `CIPAUSMY` and
`CIPAUDTY` the layouts are the same, item for item, as those an external parser gives.

A segment's copybook is, in order: the `copybook` member of its entry in the map file, else a copybook
named like the segment (`PAUTSUM0.cpy`, extensions `cpy`, `copy`, `cbl`, `cob`, `cobol`, `inc` or none,
case does not matter). The map file is JSON, keyed by segment name or `DBD.SEGMENT`:

```json
{"segments": {
  "PAUTSUM0": {"copybook": "CIPAUSMY"},
  "PAUTDTL1": {"copybook": "CIPAUDTY",
               "record": "DETAIL-REC",
               "when": {"CARD-PARTS": {"field": "AUTH-KIND", "values": ["C"]}},
               "ignore": ["SCRATCH-AREA"]}}}
```

A copybook that holds level-05 and deeper items only (as copybooks that are copied under a program's
`01` do) is read under an `01` of its own; one that starts with an `01` is read as it is, and when it holds
several `01` records `record` names the one that is the segment's I/O area.

| COBOL | Mapped as |
|---|---|
| `PIC X(n)`, `PIC A(n)`, DISPLAY alphanumeric | character field, `String` |
| `PIC 9(n)`, `S9(n)V9(m)` DISPLAY | zoned decimal, `long`, or `BigDecimal` with decimal places or more than 18 digits |
| `S9(n)V9(m)` DISPLAY with `SIGN ... SEPARATE` | **character field**, `String`: the sign character and the digits, without the decimal point, with a warning. A write is not checked: give it exactly the characters COBOL stores (`-123.45` in `S9(3)V99 SIGN TRAILING SEPARATE` is `12345-`) |
| `COMP-3`, `PACKED-DECIMAL` | packed decimal, `long` or `BigDecimal` as above |
| `COMP`, `COMP-4`, `COMP-5`, `BINARY` | big-endian binary of 2, 4 or 8 bytes, `long` (or `BigDecimal`) |
| `COMP-1`, `COMP-2` | bytes, `byte[]` |
| `OCCURS n` (up to 100) | one field per occurrence, `NAME(1)` ... `NAME(n)`; a Java component `nameN` |
| 88-level condition names | constants of the record (`SUM_OPEN = "O"`) and `labels` in the mapping |
| group item | not a field; its elementary items are |
| `FILLER` | not a field |
| `REDEFINES` | the redefined item is a field as any other. The redefining item's fields are `@When(field, values)` components: boxed, `null` when the discriminator does not have those values. The rule is the entry's `when`; `ignore` leaves the item out |

Sizes follow the Enterprise COBOL Language Reference, "USAGE clause" and "PICTURE clause": packed decimal holds two
digits to a byte and a sign nibble, binary 2, 4 or 8 bytes for 1-4, 5-9 and 10-18 digits, DISPLAY one byte
per position.

**What is refused, naming the item:** a `REDEFINES` with no `when` or `ignore` rule; `OCCURS ... DEPENDING ON` and
anything that follows such a table; nested `OCCURS`; a table of more than 100 occurrences; named `POINTER`, `INDEX` and
`NATIONAL` items; `PROCEDURE-POINTER` (8 bytes); `PICTURE P` in a numeric item; a signed DISPLAY item under `SIGN LEADING` without `SEPARATE`; `JUSTIFIED` in a segment a PCB may
replace or insert (a value written through the mapping would be left-aligned); `SYNCHRONIZED` on a group below level 01
over binary items, and a table whose slack bytes would differ between occurrences; a name that is used twice; a
`REPLACING` pseudo-text that spans lines; a copybook longer than the DBD's `BYTES=`; a DBD `FIELD` with the name of a
copybook item but other bytes; a COPY member that is not found.

**What is warned about, naming the item** (the layout is that of the Language Reference, which is what EBCDIC data
has, except 8-byte `SYNCHRONIZED` binary, below; check it if a GnuCOBOL program writes the data): pointers that are not named (4 bytes, GnuCOBOL 64-bit 8);
`COMP-5` of 1 or 2 digits (2 bytes, GnuCOBOL 1); `SYNCHRONIZED` binary items of more than 9 digits (mapped on a doubleword
as GnuCOBOL does; the offsets with the fullword boundary of EBCDIC data are shown); `SYNCHRONIZED` on the level-01
record where it moves items (they are named: GnuCOBOL ignores the clause there, so for data a GnuCOBOL program wrote,
take it off the `01` entry in a copy of the copybook); a number with `SIGN ... SEPARATE` (mapped as text); a group's `SIGN SEPARATE` over a signed edited item; `BLANK WHEN ZERO` on a numeric item (a zero stored as
blanks reads as `x:` and its bytes); `JUSTIFIED` in a segment no PCB writes; a longer `REDEFINES`; and what compilers
refuse (`SIGN` without `S` or on a non-DISPLAY item, more than 18 binary digits, a USAGE that contradicts the group's,
an elementary item without a PICTURE).

**The length of the record** is compared with the segment's `BYTES=` in the DBD. Longer stops the run. Shorter warns
with both numbers (**an error from 0.7.0**), unless the segment's entry in the map file says `"shorter": true`. The
mapping records the length (`record_bytes`) and the server warns at start. A mapping file made before 0.6.7 does not
record it, so the server cannot check it: generate it again.

**The DBD's fields.** Every `FIELD` of the DBD is in the mapping. A `FIELD` over exactly the bytes of a copybook item
names that field (`dbd_name`: `ACCNTID` is `PA-ACCT-ID`) and, for the sequence field, becomes the record's
`@Key` (`@Key("ACCNTID")` when the component is named by the copybook). A `FIELD` over other bytes (a key that
is a group of two packed items) stays a field of its own, typed as the DBD types it (`TYPE=C` is `String`);
a sequence field over a copybook group is bytes (`byte[]`), as its content is the packed items.

## Numeric clauses that are not supported

| Clause | What happens | What to do |
|---|---|---|
| `SIGN IS LEADING` without `SEPARATE` | `oliviadb codegen` refuses a copybook with a signed DISPLAY item under the clause and names the item ([#893](https://github.com/OliviaDB/oliviadb/issues/893)). A mapping file made by 0.6.6 or earlier from such a copybook does not say which fields they are: the server, the Java library and the generated code treat the sign as trailing, so **a negative value written through them is another number to COBOL** | do not write those fields through a mapping made earlier; keep their writes in COBOL |
| `COMP-5` with `ascii-be` | GnuCOBOL keeps `COMP-5` in the machine's byte order (little-endian on x86-64 and Arm) even with big-endian `COMP`; the mapping reads and writes it big-endian, so the numbers are wrong ([#894](https://github.com/OliviaDB/oliviadb/issues/894)). `ascii-le` and EBCDIC are right | do not read or write those fields through the mapping; use the bytes |

`COMP-1` and `COMP-2` items are not converted: they are shown as their bytes.

## PSB: allowed operations

Each `SENSEG` of each database `PCB` gives its segment's operations from the PROCOPT of the SENSEG, else of the PCB.
The letters: `G` read, `R` read and replace, `I` insert, `D` read and delete, `A` all four
(`G`, `R`, `I`, `D`), `GO` read without locking, `L` (load) insert, `P` path calls (command code `D`),
which adds no operation of its own; `E`, `N` and `T` do not change what is allowed. The operations are
`get`, `replace`, `insert` and `delete`. The generated class of a PSB (`com.example.ims.psb.Psbname`) holds
`OPERATIONS` (`"DBD.SEGMENT"` to the set of operations) and `PROCOPT` (the letters as the PSB gives them); the Javadoc of a root's
repository lists them per PSB. The generated code does not enforce them; the DL/I engine and the server do
([below](#what-is-enforced)).

**Refused:** `K` (key sensitivity), and `O` without `G`, are not defined: the generator stops and names the letter
and the segment instead of guessing what they allow. `SENFLD` names are listed in the mapping (`fields`) and not used further.

### What is enforced

| PROCOPT | Allows | A call it does not allow |
|---|---|---|
| `G` | GU, GN, GNP and their hold forms | AM |
| `R` | the gets, and REPL | ISRT and DLET: AM |
| `D` | the gets, and DLET | ISRT and REPL: AM |
| `I` | ISRT | any get: AM |
| `A` | `G`, `I`, `R` and `D` | none |
| `GO` | the gets, without locks | ISRT, REPL and DLET: AM |
| `L` | ISRT (load) | |
| `P` | path calls (command code `D`) on a PCB that reads | a path call without `P`: AM |

A SENSEG's PROCOPT overrides the PCB's. An SSA naming a segment the PCB is not sensitive to ends `AC`. This
holds for `CBLTDLI` programs, for `EXEC DLI` and for the DL/I server's programs, which all run in the same
engine. Over HTTP and the native protocol a view reads a segment when its PSB gives `G`, `R`, `D` or `A`
(`GO` has `G`); a segment the view's PSB lacks, or gives only `I`, `O` or `P`, answers 403 (read option) or 404
(not sensitive). Bulk loads need `I` or `A`, SQL writes `I`, `R` or `D` as for the program.
`SENFLD` names are listed in the mapping (`fields`) and not used further.

## The generated Java

For the authorization example of the tests (`AUTHDB`: `AUTSUM`, `AUTDTL`, `AUTNOTE`):

```java
@Segment(name = "AUTSUM", database = "AUTHDB", length = 60)
public record Autsum(
        @Key("ACCTID") @Field(name = "SUM-ACCT-ID", offset = 0, length = 6, type = FieldType.PACKED) long sumAcctId,
        @Field(name = "SUM-STATUS", offset = 15, length = 1) String sumStatus,
        @Field(name = "SUM-LIMIT", offset = 22, length = 5, type = FieldType.PACKED, scale = 2) BigDecimal sumLimit,
        ...
        @Child List<Autdtl> autdtlList,
        @Child List<Autnote> autnoteList) {
    public static final String SUM_OPEN = "O";
}

public interface AutsumRepository extends OliviaDbRepository<Autsum, Long> {}
```

The classes are `Camel` forms of the segment names (`PAUTSUM0` is `Pautsum0`) and the components `camel` forms of the
copybook names. A root without a sequence field has no repository. The records compile against `oliviadb-dli-mapping`
(and `spring-data-oliviadb` for `spring-boot-4`, `spring-data-oliviadb-boot3` for `spring-boot-3`) and read and write the segment's bytes by the layout they declare; the
Java SDK's tests compile the generated text of the core repository's fixtures and round-trip segments through it.

## The mapping description

`--emit-json` writes the document the generator works from. It is stable: members are only added, and `schema`
changes when one is removed or changes meaning.

```json
{
  "schema": "oliviadb-dli-mapping/1",
  "databases": [{
    "dbd": "AUTHDB",
    "segments": [{
      "name": "AUTSUM", "parent": null, "bytes": 60, "key": "ACCTID", "unique": true,
      "copybook": {"member": "AUTSUM.cpy", "record": ""},
      "fields": [{
        "name": "SUM-ACCT-ID", "dbd_name": "ACCTID", "origin": "copybook",
        "offset": 0, "length": 6, "encoding": "packed", "scale": 0, "signed": true,
        "when": null, "labels": []
      }]
    }]
  }],
  "psbs": [{
    "name": "AUTUPD", "lang": "COBOL",
    "pcbs": [{"dbd": "AUTHDB", "procopt": "G",
      "segments": [{"name": "AUTSUM", "procopt": "A", "operations": ["get", "replace", "insert", "delete"], "fields": []}]}]
  }]
}
```

| Member | Meaning |
|---|---|
| `segments[].parent` | parent segment name, `null` for a root |
| `segments[].bytes` | `BYTES=` of the DBD (the maximum for a variable-length segment) |
| `segments[].key` | the sequence field's DBD name, `null` if none; `unique` whether it is unique |
| `segments[].copybook` | the copybook member and its `01` record (empty when the copybook was read under a generated `01`), `null` for a segment without one |
| `fields[].name` | the copybook item (`NAME(n)` for an occurrence) or the DBD field |
| `fields[].dbd_name` | the DBD `FIELD` over exactly the same bytes, or `null` |
| `fields[].origin` | `copybook` or `dbd` |
| `fields[].offset`, `length` | 0-based offset and length in bytes in the segment's data |
| `fields[].encoding` | `char`, `packed`, `zoned`, `binary` or `hex`; numeric ones have `scale` and `signed` |
| `fields[].when` | `{"field": name, "values": [...]}` for a REDEFINES variant, else `null` |
| `fields[].labels` | `[[value, condition name], ...]` of the 88-level names, the value as the decoded text shows it |
| `psbs[].pcbs[].segments[]` | sensitive segment with its effective `procopt`, `operations`, and `SENFLD` names |

## Numbers written with EBCDIC zones by 0.6.6 and earlier

In the ASCII runtimes, releases up to 0.6.6 of the Java mapping wrote `PIC 9(n)` and `S9(n)` items
with EBCDIC zones (`X'F0'` to `X'F9'`, sign `X'C'` or `X'D'`), which a GnuCOBOL program does not read
as the same number. From 0.6.7 the library writes what GnuCOBOL writes, and the old values
still read with the same value, in the library and in the non-key fields of the server's mapping.
**Keys are the exception until the data is rewritten.** A lookup by a zoned key (`GU` with a
qualified SSA, `findById`, `GET /v1/dli/DB/SEG/key`, SQL `WHERE key = n`) compares bytes and does
not find a key stored in the old form. The server's HTTP answers show such a key as `x:` and its
bytes, and SQL shows NULL in the key column (`WHERE key IS NULL` lists those rows).
**A NULL in a key column is the sign of such a record**: a key is never NULL otherwise, unless its
bytes are not a number at all.

To find and rewrite them, read every segment through the mapping and write it back; a segment whose
bytes change was stored in the old form. Stop the programs that write the database, take a backup,
and run this once in process (`item` is the mapper of the segment type; with several segment types,
pick the mapper by `r.segment()`):

```java
SegmentMapper<Item> item = SegmentMapper.of(Item.class, Runtime.ASCII_BE);
List<SegmentRecord> records = new ArrayList<>();
int changed = 0;
for (SegmentRecord r : system.exportRecords("ITEMDB")) {
    byte[] image = item.write(item.read(r.image()), r.image()); // one mapper per segment type
    if (!Arrays.equals(image, r.image())) {
        changed++;
    }
    records.add(new SegmentRecord(r.segment(), image));
}
System.out.println(changed + " of " + records.size() + " segments to rewrite");
if (changed > 0) {
    system.replaceRecords("ITEMDB", records, Runtime.ASCII_BE); // all or nothing
}
```

`replaceRecords` writes the whole database in one step and rebuilds its secondary indexes. If a
record was inserted again in the new form because the lookup missed the old one, the database has
the key twice: the call is refused (`ITEM key appears twice`) and nothing changes; delete one of the
two first. The example is a test of the Java repository (`RewriteEbcdicZonedTest`).

## The server shows every field

Point the server's `dli` section at the mapping:

```json
{"dli": {"store": "store", "library": "lib", "views": {"acme": {"reader": "view.psb"}}, "mapping": "mapping.json"}}
```

For each mapped segment the HTTP and native answers hold the fields of the mapping (decimals with their decimal places,
binary fields as integers, character fields without trailing blanks, bytes in hexadecimal), under the copybook's
names, and under the DBD's name too where a `FIELD` covers the same bytes (view PSBs, `SENFLD` and masks keep using DBD names).
A value that is not of its type is shown as `x:` and its bytes, as for DBD fields. The fields of a REDEFINES variant are in the answer of a
record whose discriminator value its rule (`when`) selects, as the `@When` components of the Java records are, and in no
other: of two variants of one segment each record shows its own. A record whose discriminator value no rule selects shows none
of the variants' fields, and says so: over HTTP the node holds `"unmatched_variant": {"DTL-KIND": "Z"}` (the discriminator
and its value, `null` when the view does not show the discriminator); over the native protocol the read is refused
with 422 `unmatched-variant` naming the discriminator, since a row has no place for the note: read such a segment over HTTP.
The rules are compared with the discriminator as the answer shows it, trailing blanks aside. Bulk export and bulk load use the
fields that apply to every record. A mapping whose `bytes` differ from the DBD's is refused
at start ("out of date"). Segments the mapping does not name keep the fields of their DBD.

The layout is built from the copybook in the open core (`oliviadb-dli-view`, which also holds the
[semantic catalog](semantic-catalog.md)'s COBOL reading); nothing of OliviaDB Enterprise is used. The Enterprise
semantic catalog differs: it binds a segment to the I/O area of the programs that call DL/I, and it is not needed here.

## CardDemo

[`tools/carddemo-ims/run.sh`](carddemo-ims.md) runs `codegen java` on CardDemo's DBDs, PSBs and copybooks `CIPAUSMY`
and `CIPAUDTY` (fetched at run time) and starts the server with the mapping: the summary then shows
`PA-ACCT-ID`, `PA-CREDIT-LIMIT`, `PA-APPROVED-AUTH-CNT` and the others by name.
