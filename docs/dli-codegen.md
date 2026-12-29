<!-- SPDX-License-Identifier: Apache-2.0 -->
# Typed DL/I code from DBD, PSB and copybooks: Java, Python, Rust, TypeScript

A DBD says which segments a database has, a PSB what a program may do with them, and the COBOL
copybooks what the bytes mean. `oliviadb codegen` reads the three and writes code in your language:
a type per segment with every field of the copybook, and typed DL/I access to it. Nothing is
typed twice, and packed decimals, dates in digits, REDEFINES and OCCURS come out the same in all
four languages.

```sh
oliviadb codegen java       --dbd dbd --psb psb --copybooks cpy --out src/main/java --package com.example.auth
oliviadb codegen python     --dbd dbd --psb psb --copybooks cpy --out src --package auth_dli
oliviadb codegen rust       --dbd dbd --psb psb --copybooks cpy --out src
oliviadb codegen typescript --dbd dbd --psb psb --copybooks cpy --out src --package auth_dli
```

| Language | What is written | Runs on |
|---|---|---|
| Java | a record per segment, a Spring Data repository per root, a class per PSB | `oliviadb-dli` and `spring-data-oliviadb` ([oliviadb-java](https://github.com/OliviaDB/oliviadb-java)) |
| Python | a dataclass per segment, a class per PSB | [`oliviadb-dli`](https://pypi.org/project/oliviadb-dli/) |
| Rust | a struct per segment, a type per PSB | the `oliviadb-dli` crate, with `oliviadb` for its `Decimal` |
| TypeScript | an interface and a layout per segment, a class per PSB | `@olivia-db/dli`, with `@olivia-db/client` for its `Decimal` |

The calls are DL/I calls, on a store in the process or on a DL/I server (`OLIVIADB_DLI_SERVER`
and `OLIVIADB_DLI_KEY_FILE`).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, generate typed code from our DBDs, PSBs and copybooks with
    `oliviadb codegen` for <language>. List every statement or copybook item it refuses, add the
    rules it asks for to copybooks.json, then read one root and its dependents with the generated
    code and compare the values with what our COBOL program prints.
    ```

## The same program in four languages

The database is `AUTHDB`: account summaries (`AUTSUM`) with their authorizations (`AUTDTL`), from
[the test sources](https://github.com/OliviaDB/oliviadb/tree/main/open/crates/oliviadb-ops/tests/codegen_dli).
The program inserts an account with one authorization, reads them back, and adds one to the
account's count. Each prints:

```text
SHOP 19.99
2 5000.00
```

=== "Java"

    ```java
    var detail = new Autdtl(
            HexFormat.of().parseHex("23001C123456789C"),
            23001,
            123456789,
            "C",
            new BigDecimal("19.99"),
            "4111111111111111",
            "411111",
            "1111111111",
            "SHOP");
    accounts.insert(new Autsum(
            12345678901L,
            42,
            Autsum.SUM_OPEN,
            "A1",
            "B2",
            "C3",
            new BigDecimal("5000.00"),
            1,
            100,
            List.of(detail),
            List.of()));

    new TransactionTemplate(tm).executeWithoutResult(tx -> {
        Autsum found = accounts.findById(12345678901L).orElseThrow();
        for (Autdtl d : found.autdtlList()) {
            System.out.println(d.dtlMerchant() + " " + d.dtlAmount());
        }
        accounts.save(new Autsum(
                found.sumAcctId(),
                found.sumCustId(),
                found.sumStatus(),
                found.sumFlag1(),
                found.sumFlag2(),
                found.sumFlag3(),
                found.sumLimit(),
                found.sumCount() + 1,
                found.sumTotal(),
                found.autdtlList(),
                found.autnoteList()));
    });
    new TransactionTemplate(tm).executeWithoutResult(tx -> {
        Autsum after = accounts.findById(12345678901L).orElseThrow();
        System.out.println(after.sumCount() + " " + after.sumLimit());
    });
    ```

=== "Python"

    ```python
    import dataclasses
    from decimal import Decimal

    from auth_dli import authdb
    from auth_dli.psb.autupd import Autupd
    from oliviadb_dli import Library

    account = authdb.Autsum(
        sum_acct_id=12345678901, sum_cust_id=42, sum_status=authdb.Autsum.SUM_OPEN,
        sum_flag1="A1", sum_flag2="B2", sum_flag3="C3",
        sum_limit=Decimal("5000.00"), sum_count=1, sum_total=100,
    )
    detail = authdb.Autdtl(
        autkey=bytes.fromhex("23001C123456789C"), dtl_date=23001, dtl_time=123456789, dtl_kind="C",
        dtl_amount=Decimal("19.99"), dtl_card_text="4111111111111111",
        dtl_card_bin="411111", dtl_card_rest="1111111111", dtl_merchant="SHOP",
    )

    with Library.load().open("store") as system:
        with Autupd.schedule(system) as db:  # committed at the end of the block
            db.autsum.insert(account)
            db.autdtl.insert(account.sum_acct_id, detail)
        with Autupd.schedule(system) as db:
            found = db.autsum.get(12345678901)
            assert found is not None
            for d in db.autdtl.list(found.sum_acct_id):
                print(d.dtl_merchant, d.dtl_amount)
            db.autsum.replace(dataclasses.replace(found, sum_count=found.sum_count + 1))
            after = db.autsum.get(12345678901)
            assert after is not None
            print(after.sum_count, after.sum_limit)
    ```

=== "Rust"

    ```rust
    use crate::dli::authdb::{Autdtl, Autsum};
    use crate::dli::psb::autupd::Autupd;
    use oliviadb::v2::Decimal;
    use oliviadb_dli::{Library, Runtime};

    pub fn example() -> Result<(), Box<dyn std::error::Error>> {
        let dec = |s: &str| s.parse::<Decimal>();
        let account = Autsum {
            sum_acct_id: 12345678901,
            sum_cust_id: 42,
            sum_status: Autsum::SUM_OPEN.into(),
            sum_flag1: "A1".into(),
            sum_flag2: "B2".into(),
            sum_flag3: "C3".into(),
            sum_limit: dec("5000.00")?,
            sum_count: 1,
            sum_total: 100,
        };
        let detail = Autdtl {
            autkey: vec![0x23, 0x00, 0x1C, 0x12, 0x34, 0x56, 0x78, 0x9C],
            dtl_date: 23001,
            dtl_time: 123456789,
            dtl_kind: "C".into(),
            dtl_amount: dec("19.99")?,
            dtl_card_text: "4111111111111111".into(),
            dtl_card_bin: Some("411111".into()),
            dtl_card_rest: Some("1111111111".into()),
            dtl_merchant: "SHOP".into(),
        };

        let system = Library::load()?.open("store", true)?;
        Autupd::run(&system, Runtime::Ebcdic, |db| {
            // committed when the closure returns Ok
            db.autsum().insert(&account)?;
            db.autdtl().insert(account.sum_acct_id, &detail)
        })?;
        Autupd::run(&system, Runtime::Ebcdic, |db| {
            let Some(mut found) = db.autsum().get(12345678901)? else {
                return Ok(());
            };
            for d in db.autdtl().list(found.sum_acct_id, None)? {
                println!("{} {}", d.dtl_merchant, d.dtl_amount);
            }
            found.sum_count += 1;
            db.autsum().replace(&found)?;
            println!("{} {}", found.sum_count, found.sum_limit);
            Ok(())
        })?;
        Ok(())
    }
    ```

=== "TypeScript"

    ```ts
    import { Library } from "@olivia-db/dli";
    import { Autupd, Decimal, authdb } from "./auth_dli/index.js";

    const account: authdb.Autsum = {
      sumAcctId: 12345678901,
      sumCustId: 42,
      sumStatus: authdb.Autsum.SUM_OPEN,
      sumFlag1: "A1",
      sumFlag2: "B2",
      sumFlag3: "C3",
      sumLimit: Decimal.parse("5000.00"),
      sumCount: 1,
      sumTotal: 100,
    };
    const detail: authdb.Autdtl = {
      autkey: Uint8Array.from(Buffer.from("23001C123456789C", "hex")),
      dtlDate: 23001,
      dtlTime: 123456789,
      dtlKind: "C",
      dtlAmount: Decimal.parse("19.99"),
      dtlCardText: "4111111111111111",
      dtlCardBin: "411111",
      dtlCardRest: "1111111111",
      dtlMerchant: "SHOP",
    };

    const system = await Library.load().open("store");
    await Autupd.schedule(system, async (db) => {
      // committed when the function returns
      await db.autsum.insert(account);
      await db.autdtl.insert(account.sumAcctId, detail);
    });
    await Autupd.schedule(system, async (db) => {
      const found = await db.autsum.get(12345678901);
      if (!found) return;
      for (const d of await db.autdtl.list(found.sumAcctId)) console.log(d.dtlMerchant, d.dtlAmount.toString());
      await db.autsum.replace({ ...found, sumCount: found.sumCount + 1 });
      const after = await db.autsum.get(12345678901);
      console.log(after?.sumCount, after?.sumLimit.toString());
    });
    await system.close();
    ```

The Python, Rust and TypeScript programs run in this repository's CI against a live server
(`tools/codegen_dli_check.sh`); the Java one is the test `CodegenDocsExampleTest` of
[oliviadb-java](https://github.com/OliviaDB/oliviadb-java). The Java repositories schedule PSBs of
their own for the aggregate; the other three schedule the PSB you name (`AUTUPD`).

## Names, types and errors

| Copybook item | Java | Python | Rust | TypeScript |
|---|---|---|---|---|
| `SUM-ACCT-ID` (the name) | `sumAcctId` | `sum_acct_id` | `sum_acct_id` | `sumAcctId` |
| characters, without trailing blanks | `String` | `str` | `String` | `string` |
| bytes (`hex`) | `byte[]` | `bytes` | `Vec<u8>` | `Uint8Array` |
| no decimal places: zoned up to 18 digits, packed up to 17 digits (9 bytes), binary up to 4 bytes (9 digits) | `long` | `int` | `i64` | `number` (up to 15 digits), else `bigint` |
| other numbers | `BigDecimal` | `decimal.Decimal` | `Decimal` | `Decimal` |
| a field of a REDEFINES variant | boxed, `null` | `None` | `Option` | left out |
| 88-level condition names | constants of the record | constants of the class | constants of the struct | constants of the layout |

A status the operation does not expect is an error that names it. II (the key exists) is
`DuplicateKeyException` in Java, `DuplicateKeyError` in Python and TypeScript and
`Error::DuplicateKey` in Rust; AM (the PSB does not allow the call) and GE (not found) are
`NotAllowedError` and `NotFoundError` (Rust `Error::NotAllowed`, `Error::NotFound`); other
statuses `DliStatusError` (Rust `Error::Status`). Bytes that are no value of their field, and
values that do not fit, are refused (`CodecError`), never cut.

## Python, Rust and TypeScript: the PSB's methods

A module per DBD holds the segments, a module per PSB a class that schedules it. Each sensitive
segment has the methods its PROCOPT allows and no others: `get` and `list` (`G`), `insert` (`I`),
`replace` (`R`), `delete` (`D`). The calls are `GU`, `GN`, `GNP`, `ISRT`, and `GHU` with `REPL` or
`DLET`. A schedule that returns normally commits; an exception or an error backs out.

- `--package` names the directory and, for Python, the import package (defaults: `ims_dli`, `dli`, `dli`).
- The runtime is EBCDIC (default) or ASCII big-endian; ASCII little-endian is refused. In ASCII,
  zoned decimals are as GnuCOBOL stores them: digits `X'3n'`, a negative sign `X'7n'` in the last byte.
- **Segments without a unique sequence field.** Such a segment, as a parent or as the target, is
  addressed by its position among the segments of its type under its parent, 0 the first, in the
  order `list` gives: `db.line.list("C001", 1)` are the lines of the second note of customer C001;
  `get`, `replace` and `delete` of such a segment take a position where others take a key. A
  position is true for the unit of work that read it: an insert or delete by another program may
  move it.
- **Field-sensitive PCBs.** When a PCB names fields (`SENFLD`), the segment's calls take and give a
  view type with those fields at their `START=` places (`LogviewCustView`). `insert` and `replace`
  are written only when the view has the segment's sequence field, if it has a unique one.

## Options

Every language takes these; `--target` is for Java only.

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
* SIGN LEADING or TRAILING (on an item or a group, whose clause applies to its signed DISPLAY items), with or without
  SEPARATE CHARACTER (one byte more), SYNCHRONIZED (on an item, or on the level-01 record, which synchronizes every elementary item under it:
  slack bytes before the item to its halfword, fullword or doubleword boundary; under a level-01 record with the clause a binary item of more than 9 digits is on a fullword boundary, as Enterprise COBOL lays it out), BLANK WHEN ZERO on edited items, OCCURS (fixed, `n TO m`, DEPENDING ON, KEY and INDEXED BY),
  REDEFINES (the redefined item must be an earlier entry of the same level and group) and VALUE.

The layouts are checked, item by item, against those GnuCOBOL gives for a few hundred random records made of these
clauses (`tools/copybook_oracle.py`).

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

| COBOL | Mapped as (Java types shown; the others are in [the table above](#names-types-and-errors)) |
|---|---|
| `PIC X(n)`, `PIC A(n)`, DISPLAY alphanumeric | character field, `String` |
| `PIC 9(n)`, `S9(n)V9(m)` DISPLAY | zoned decimal, `long`, or `BigDecimal` with decimal places or more than 18 digits |
| `S9(n)V9(m)` DISPLAY with `SIGN ... SEPARATE` | as without the clause (`long` / `BigDecimal`): the sign is a `+` or `-` of its own (`X'4E'`, `X'60'` in EBCDIC), first or last; reads of other bytes give `x:` and the bytes, and a value that does not fit is refused. Mapping members `"sign_separate": true` and, for `LEADING`, `"sign_leading": true` |
| `COMP-3`, `PACKED-DECIMAL` | packed decimal, `long` or `BigDecimal` as above |
| `COMP`, `COMP-4`, `BINARY` | binary of 2, 4 or 8 bytes, `long` (or `BigDecimal`), in the runtime's byte order: big-endian in EBCDIC and `ascii-be`, little-endian in `ascii-le` |
| `COMP-5` | the same sizes, in the machine's byte order ([below](#sign-leading-and-comp-5)) |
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
`NATIONAL` items; `PROCEDURE-POINTER` (8 bytes); `PICTURE P` in a numeric item; `JUSTIFIED` in a segment a PCB may
replace or insert (a value written through the mapping would be left-aligned); `SYNCHRONIZED` on a group below level 01
over binary items, and a table whose slack bytes IBM and GnuCOBOL place differently while the copybook map does not
say which ([below](#synchronized-in-a-table)); a name that is used twice; a
`REPLACING` operand that is a comma or semicolon alone, or a `LEADING` or `TRAILING` operand of more than one text word; a copybook longer than the DBD's `BYTES=`; a DBD `FIELD` with the name of a
copybook item but other bytes; a COPY member that is not found.

**What is warned about, naming the item** (the layout is that of the Language Reference, which is what EBCDIC data
has; check it if a GnuCOBOL program writes the data): pointers that are not named (4 bytes, GnuCOBOL 64-bit 8);
`COMP-5` of 1 or 2 digits (2 bytes, GnuCOBOL 1); `SYNCHRONIZED` binary items of more than 9 digits whose own clause, not the record's, aligns them (both offsets are
shown); `SYNCHRONIZED` on the level-01 record where it moves items (they are named: GnuCOBOL ignores the clause there,
so for data a GnuCOBOL program wrote, take it off the `01` entry in a copy of the copybook); a group's `SIGN SEPARATE` over a signed edited item; `BLANK WHEN ZERO` on a numeric item (a zero stored as
blanks reads as `x:` and its bytes); `JUSTIFIED` in a segment no PCB writes; a longer `REDEFINES`; and what compilers
refuse (`SIGN` without `S` or on a non-DISPLAY item, more than 18 binary digits, a USAGE that contradicts the group's,
an elementary item without a PICTURE).

**The length of the record** is compared with the segment's `BYTES=` in the DBD. Longer stops the run. Shorter stops it
too (it warned in 0.6.7), with both numbers, unless the segment's entry in the map file says `"shorter": true`. The
mapping records the length of every copybook's record (`record_bytes`). Where it is less than the segment's, the
server warns at start and `GET /v1/admin/check` has an `info` finding with the code `mapping` that names the segment and
both numbers; the result of the check stays as it is. A mapping file made before 0.6.7 does not record the length, so
the server cannot tell: generate it again.

**The DBD's fields.** Every `FIELD` of the DBD is in the mapping. A `FIELD` over exactly the bytes of a copybook item
names that field (`dbd_name`: `ACCNTID` is `PA-ACCT-ID`) and, for the sequence field, becomes the record's
`@Key` (`@Key("ACCNTID")` when the component is named by the copybook). A `FIELD` over other bytes (a key that
is a group of two packed items) stays a field of its own, typed as the DBD types it (`TYPE=C` is `String`);
a sequence field over a copybook group is bytes (`byte[]`), as its content is the packed items.

## SYNCHRONIZED in a table

A table of a group with `SYNCHRONIZED` items needs padding in each occurrence when the occurrence's length is not a
multiple of the largest boundary in it, and the two compilers place that padding differently: IBM at the end of the
occurrence (Language Reference, "Slack bytes within records"), GnuCOBOL 3.2 before the group's last item. Where this
moves a named item or changes the record's length, the copybook map says which compiler's programs wrote the data:

```json
{"segments": {"PAUTSUM0": {"slack": "ibm"}}}
```

The file is `copybooks.json` in a copybook directory, or the one `--copybook-map` names. `"ibm"` if programs compiled
with IBM COBOL wrote the data, `"gnucobol"` if GnuCOBOL programs did; without it `oliviadb codegen` stops and shows the first item's two offsets. Where the padded
occurrence holds a group, GnuCOBOL's placement is not known and only `"ibm"` is taken. Where the last item is a
`FILLER` the two agree and nothing has to be said. These records were refused before 0.7.0.

## SIGN LEADING and COMP-5

| Clause | How the bytes are read and written | Mapping member |
|---|---|---|
| `SIGN IS LEADING` without `SEPARATE`, on the item or its group | zoned decimal with the sign in the zone of the **first** byte: in EBCDIC `X'C'` or `X'D'`, in ASCII `X'3'` or `X'7'`, as GnuCOBOL stores it | `"sign_leading": true` |
| `COMP-5`, on the item or its group | binary in the machine's byte order: big-endian in EBCDIC; **little-endian in `ascii-be`** as in `ascii-le`, as GnuCOBOL stores it on x86-64 and Arm also when `COMP` is big-endian | `"native": true` |

The server (HTTP, SQL reads and writes), the Java annotation (`@Field(signLeading = true)`,
`@Field(nativeOrder = true)`) and the generated Python, Rust and TypeScript follow these members
([#893](https://github.com/OliviaDB/oliviadb/issues/893), [#894](https://github.com/OliviaDB/oliviadb/issues/894)).

**A mapping file or code generated before 0.7.0 does not say which fields these are, and is read as before**: a
leading sign as a trailing one, so a negative value written through it is another number to COBOL, and `COMP-5`
in `ascii-be` as big-endian. Generate the mapping and the code again. If your `COMP-5` data in `ascii-be` comes
from a big-endian machine, remove `"native": true` from those fields of the mapping file.

A layout registered with the server (the `layouts` of a program or of `spring-data-oliviadb`) has no encoding for a
leading sign: such a field is registered as `bytes` and shown in hexadecimal; `COMP-5` in an ASCII runtime is
registered as `binary-le`. A `COMP-5` item of 1 or 2 digits is still mapped as 2 bytes (GnuCOBOL: 1; see the
warning above). `COMP-1` and `COMP-2` items are not converted: they are shown as their bytes.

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
| `fields[].sign_leading`, `sign_separate`, `native` | `true` for a zoned field with `SIGN IS LEADING`, one with `SIGN ... SEPARATE`, and a `COMP-5` field; absent otherwise ([above](#sign-leading-and-comp-5)) |
| `fields[].when` | `{"field": name, "values": [...]}` for a REDEFINES variant, else `null` |
| `fields[].labels` | `[[value, condition name], ...]` of the 88-level names, the value as the decoded text shows it |
| `psbs[].pcbs[].segments[]` | sensitive segment with its effective `procopt`, `operations`, and `SENFLD` names |

## Numbers written with EBCDIC zones by 0.6.6 and earlier

In the ASCII runtimes, releases up to 0.6.6 of the Java mapping wrote `PIC 9(n)` and `S9(n)` items
with EBCDIC zones (`X'F0'` to `X'F9'`, sign `X'C'` or `X'D'`), which a GnuCOBOL program does not read
as the same number. From 0.6.7 and 0.7.0 the library writes what GnuCOBOL writes, and the old values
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
two first. The message names the segment and the key. The example is a test of the Java repository (`RewriteEbcdicZonedTest`).

`Path` and `Runtime` of `com.oliviadb.dli` have the names of `java.nio.file.Path` and
`java.lang.Runtime`: with `import com.oliviadb.dli.*;` next to `import java.nio.file.*;` a use of
either name does not compile. Import the classes you use by name.

## The server shows every field

Point the server's `dli` section at the mapping:

```json
{"dli": {"store": "store", "library": "lib", "views": {"reader": "view.psb"}, "mapping": "mapping.json"}}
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
