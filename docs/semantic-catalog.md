<!-- SPDX-License-Identifier: Apache-2.0 -->
# Semantic catalog from COBOL sources

!!! info "OliviaDB Enterprise"
    The `oliviadb-catalog` command is part of OliviaDB Enterprise. The catalog library it
    uses is in the open crate `oliviadb-dli-view`.

A DBD knows a segment's length and its key, rarely more: the meaning of the bytes lives in
the COBOL copybooks of the programs that read and write them. The semantic catalog reads
those programs and copybooks and tells, for every segment, which fields it holds, how each
is encoded, what its values mean, and which programs read or change it.

**What it is for**

* An **AI agent** asked "which of this customer's accounts are closed?" needs to know that
  byte 31 of `ACCT` is `ACCT-STATUS`, that `'C'` is the 88-level `ACCT-CLOSED`, and that the
  balance is packed decimal with two decimals. The catalog gives it exactly that, under its
  agent PSB's masks ([agent data access](agent-data.md)).
* **SQL reports** get real column names and types instead of a byte string
  ([SQL projection](sql.md)).
* **A migration team** sees which programs write which segments before it moves or
  rewrites one of them.

## How it works

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/semantic-catalog.svg"

<figcaption>Programs and copybooks are parsed, each DL/I call's I/O area is bound to its record layout, and the result serves agents and SQL</figcaption>
</figure>

1. COPY members are expanded (reference format, REPLACING), and each program is parsed by a
   parse service you provide (below). Record layouts of copybooks alone (what `oliviadb codegen` and
   `dli.mapping` need) do not use it: OliviaDB reads data description entries itself, see
   [Java from DBD, PSB and copybooks](dli-codegen.md#copybooks).
2. Every `CALL 'CBLTDLI'` whose last SSA names a segment binds that segment to the layout of
   the call's I/O area: field names, offsets, PICTURE and USAGE.
3. 88-level condition names become value labels; the conditions under which programs use a
   REDEFINES variant become the rule that tells the variants apart.
4. The DBDs say which database each segment belongs to; the result is printed as JSON and
   can be put in service for agents and SQL.

## Start

You need the programs, their copybooks, the DBDs, and, for the analysis of the programs'
PROCEDURE DIVISION (which call binds which I/O area), a parse service: a command that
reads COBOL text and answers with a syntax tree as JSON (protocol in
`open/crates/oliviadb-dli-view/src/cobol/cst.rs`). OliviaDB is tested with one that runs the
ANTLR4 grammar of the Eclipse Che4z COBOL language support (EPL-2.0); it is not part of
OliviaDB and is not distributed with it.

```sh
OLIVIADB_COBOL_PARSER="java -jar /path/to/parse-service.jar serve" \
  oliviadb-catalog --cobol src/cobol --copy src/copy --dbd src/dbd > catalog.json
```

| Switch | Effect |
|---|---|
| `OLIVIADB_COBOL_PARSER` | the parse service's command line (required for this command; without it the command stops and says so. Not used by `oliviadb codegen`) |
| `OLIVIADB_COBOL_PARSER_TIMEOUT` | seconds a program's answer is waited for (120 when unset). A service that does not answer in time, or breaks the protocol, is stopped, the program is listed as failed, and the next program gets a new one |
| `--cobol DIR` | the COBOL programs, one per file |
| `--copy DIR[,DIR...]` | where COPY members are found, by member name (any extension) |
| `--dbd DIR` | the DBDGEN sources |

`catalog.json` lists each segment with its fields (name, offset, length, encoding,
description, labels, the variant rule), `read_by` and `written_by`, every call bound
(program, line, paragraph, function, segment) and the programs that could not be analysed,
with the reason.

The exit status is 0 when the catalog was built; 1 when the parse service could not be started
or no program of `--cobol` could be analysed (the reasons are in the output's `failed`); 2 for
wrong usage, or without `OLIVIADB_COBOL_PARSER`; 3 when a directory that was named does not
exist. `--help` prints the usage.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, build the semantic catalog of the COBOL programs in
    src/cobol with the copybooks in src/copy and the DBDs in lib/, then list the segments no
    program binds and the programs that failed to parse, with their errors.
    ```

## Reference: what it builds

For each segment a program reads or changes through DL/I:

* **Binding.** A `CALL 'CBLTDLI'` (also `AIBTDLI`, `CEETDLI`; a leading parameter count
  is recognised) whose last SSA names the segment binds it to the I/O area's layout: the
  area's subordinate items, moved by the area's offset in its record and by a reference
  modification (`AREA (5:)`), with the copybook the record comes from. Function and SSA
  values are found by data flow: the last literal moved or strung into the item earlier
  in the same paragraph or section, else literals moved to it anywhere, else its VALUE
  (also through a subordinate item over the SSA's first 8 bytes).
* **Types.** PICTURE and USAGE give the encoding: zoned decimal (DISPLAY numeric),
  packed decimal (COMP-3), binary (COMP, COMP-4, COMP-5, BINARY) with scale and sign,
  characters; floating point and pointers as bytes. Sizes as the Enterprise COBOL
  Language Reference ("PICTURE clause", "USAGE clause") gives them; OCCURS tables become
  numbered fields (up to 50 occurrences).
* **Meanings.** 88-level condition names give value labels; a derived field
  `FIELD:meaning` shows the condition name of the value (searchable: "closed account"
  finds accounts whose status is the value of `ACCT-CLOSED`).
* **REDEFINES discriminators.** For each variant group, the conditions under which
  programs use a variant's fields (IF with comparisons or 88-level names, EVALUATE
  subject/WHEN) vote for a discriminator field and its values; a value claimed by two
  variants drops both rules. A variant's fields are shown only where its rule holds.
  `SemanticCatalog::check` runs the rules over the replica's data: for each occurrence a
  rule selects, whether the variant's numeric fields hold valid values.
* **Usage.** Which programs read (GU, GN, GNP, hold forms) and change (ISRT, REPL, DLET)
  each segment: `read_by` / `written_by` in the catalog.

`ReplicaSource::with_layouts(catalog.layouts())` puts it in service: the catalog
(`CATALOG`, `CUSTDB`, `CATALOG/CUSTDB/ACCT` paths) shows copybook names, types,
descriptions, labels, conditions and programs; values are decoded with scale and sign;
`data_recall` also searches the catalog entries the agent may see. Masks of an agent PSB
hide bytes, not names: a masked field's REDEFINES aliases and every overlapping field
are redacted too, and a masked field's labels leave the catalog.

## Reference: parsing

OliviaDB reads copybooks (data description entries) with its own reader, for `oliviadb codegen`
and `dli.mapping`; that needs no parse service. For the analysis of programs it does not contain a
COBOL parser: it expands COPY members itself (reference format, REPLACING of words and
pseudo-text) and sends the program text to the parse service, a separate process, which answers
with a concrete syntax tree as JSON.

## Reference: evidence

* An OliviaDB Enterprise test (it runs when a parse service is available, and is skipped otherwise):
  two programs and two copybooks written for the test: calls, functions, segments,
  reference modification, offsets and encodings, 88-level labels, discriminators from an
  88-level name and from EVALUATE, the check against loaded data, the catalog and values
  through an agent view, masks across REDEFINES.

## Reference: open

* EXEC DLI commands, PL/I and assembler programs are not analysed; PCBs are not mapped to
  the PSB (the segment name decides the database; a name in several databases is noted
  and skipped).
* Calls without an SSA (unqualified GN) and SSAs built at run time from data are noted,
  not bound.
* Discriminators: equality tests only (no ranges, NOT, or compound conditions), within
  one record; nested OCCURS keep the innermost table only.
* The catalog is not versioned bitemporally yet (one current version, built on demand);
  descriptions are generated from the analysis (no language model drafts).
