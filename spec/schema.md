<!-- SPDX-License-Identifier: Apache-2.0 -->
# Schemas, access profiles and the layout registry (DRAFT)

**Status: draft, 2026-12-01.** Implemented (2026-12-01): the layout (4.1:
`oliviadb_core::layout`, canonical JSON, SHA-256 identity without `source`), the registry for
DL/I databases (4.2: `oliviadb_dli::registry`, in the catalog of the database's store; local
numbers, sources as metadata, versioned defaults, program bindings; registration refused
on a node that may not register), the writer layout id (4.3: `oliviadb_core::meta`, set for
Java writes by `spring-data-oliviadb`, for DL/I writes from the semantic catalog's binding or
the default), decoding by the writer's layout in the JSON export and in the agent layer's
reads as of a version, format-2 keys with the native typed-node API (`spec/path-keys.md`), the replication of
the registry over HA (4.7), and unload format 2 carrying layouts (4.6); the IR and its
canonical JSON with the JSON Schema `spec/schema/oliviadb-schema.schema.json` (3), the language
with its formatter (7, example `spec/schema/examples/bank.olv`), import of DBDGEN, PSBGEN
and agent PSBs with the round-trip test (5, 8), evolution plans and
deployment (4.5), profile checks (6.1) and enforcement in the network API (6), all in the
open crate `oliviadb-schema` and, for the importers, in `oliviadb-dli` and `oliviadb-agent`; the change
stream of the IMS replica decoded by writer layout and masked per consumer profile
(`docs/network-api.md`, "Change stream"); aggregates of the schema language served natively
by the network API under profiles, with their layouts (4.1, "Layouts of the schema
language"), writes as optimistic transactions within the profile's transaction scope (6.2: one
aggregate record, or any records under `txn scope cross`), and
their change stream decoded by writer layout (`docs/network-api.md`, "Native aggregates");
typed models and queries generated from the schema or a profile, in Rust, Java, TypeScript and
Python (`oliviadb codegen`, `oliviadb schema client`; `sdk-dsl.md`). Not yet: SQL
views generated from profiles, `oliviadb profile suggest`. Names, fields and encodings may still change.

The language and its JSON Schema are open (Apache-2.0, like the rest of `spec/`). The
importers of IMS definitions (DBDGEN and PSBGEN source) stay in the enterprise layer.

## 1. Why

A hierarchical database knows two things in advance, and OliviaDB keeps both:

1. **What the data is**: the aggregate (a tree of node types, their keys, their fields,
   how they are placed). In IMS this is the DBD, together with the COBOL copybooks that
   give the segments' fields.
2. **How each program may use it**: which node types and fields it sees, what it may do,
   by which paths. In IMS this is the PSB (PCB, SENSEG, SENFLD, PROCOPT, PROCSEQ).

OliviaDB is schema-first and contract-first. This document gives both a modern form that lives
in git, is checked in CI and generates clients, and maps one to one onto the IMS forms that
migrated applications already have.

**The record structure is a layout, wherever it comes from.** In COBOL the copybook defines
the bytes of a segment; in Java the class does (`oliviadb-dli-mapping` records, and later the
`spring-data-oliviadb` entities); in a new application the `aggregate` declaration does. OliviaDB
treats all three the same way: as immutable, versioned *layouts* kept in a registry inside
the database, and every stored version of a node records the layout it was written with.

## 2. Terms and their IMS equivalents

Documentation of OliviaDB always shows the IMS equivalent next to the new term.

| OliviaDB term | IMS equivalent | Notes |
|---|---|---|
| `aggregate` | DBD (physical database) | one tree of node types; the root type's key identifies a database record |
| `child` (node type) | SEGM with PARENT= | |
| key parts | FIELD with SEQ (U or M) | format 1 (raw bytes) for imported DBDs, format 2 (typed, `spec/path-keys.md`) for declared aggregates |
| `unique` / duplicates / `ordered` | SEQ,U / SEQ,M / no SEQ field with RULES=(,FIRST\|LAST\|HERE) | `oliviadb_core::schema::Twins` |
| field numbers (`1 name: ...`) | none (START= offsets in the DBD, copybook positions) | stable ids, like protobuf tags |
| `variant on` | REDEFINES in a copybook | the discriminator is declared, not guessed |
| `enum` with labels | 88-level condition names | |
| `ref ... on delete` | logical child, insert/replace/delete rules P, L, V | |
| `placement hash` | HDAM/PHDAM randomizing module | |
| `partition by range` | HALDB partitions | |
| `index ... [async]` | LCHILD/XDFLD (secondary index) | in the same unit of work, or asynchronous with a freshness mark (a `unique` index is always in the same unit of work) |
| `profile` | PSB | bound to an identity (service, agent), not to a load module name |
| path grants (`get`, `list`, `range`, `update`, `insert`, `delete`) | PCB + SENSEG + PROCOPT (G, I, R, D, A, K) | granted per access path, not per segment type |
| `fields(...)`, `except` | SENFLD | |
| `lookup index -> Aggregate` | PROCSEQ | |
| `rows`, `mask`, `pii` | OliviaDB's agent PSB statements ROWS, MASK, PDATA | no IMS equivalent |
| layout | copybook record (or Java class) bound to a segment | kept in the registry, versioned |

## 3. The intermediate representation (IR)

One IR holds aggregates, profiles and layouts. Every input (the `.olv` language, DBDGEN,
PSBGEN, the agent PSB, copybooks through the semantic catalog, Java classes) produces it;
every consumer (the engine's `oliviadb_core::schema::Schema`, the DL/I layer, policies,
generated clients, SQL views, CDC, export) reads it. Its canonical form is JSON with sorted
object keys and no insignificant whitespace; the JSON Schema will be
`spec/schema/oliviadb-schema.schema.json`.

```
Schema      { name, version:int, aggregates:[Aggregate], indexes:[Index],
              profiles:[Profile] }
Aggregate   { name, root:NodeType, placement?, partition?, residency?, history?,
              subject?, ims?:{dbd, access} }
NodeType    { name, key_format:1|2, key:[KeyPart], twins:"unique"|"duplicate"|"ordered",
              fields:[Field], variants:[Variant], children:[NodeType],
              refs:[Ref], tier?, expires?:{field, after?}, owned?:string, checks?:[{name, expr}], conditions?:[{name, expr, after?}], code?:int, group?:string, listing_index?:{include?:[name]},
              ims?:{segm, bytes, rules}, retired?:[int] }      ; numbers of removed fields, 4.22
KeyPart     { name, type:Type, desc:bool }            ; format 1: one part of type bytes(n)
Field       { number:int, name, type:Type, optional?:bool, backfill?:string, pii?:class, label?,
              description? }
Variant     { discriminator:field-number, cases:[{values:[...], fields:[Field]}] }
Ref         { name, target:path, on_delete:"restrict"|"cascade"|"keep",
              ims?:{rules:"P"|"L"|"V" x3, pair?} }
IndexPart   { field, desc?:bool, func?:"lower"|"upper"|"trim"|"prefix"|"date"|"year"|"month"|"day",
              arg?:int }                                ; arg: the length of prefix (1 to 255)
Index       { name, on:path, parts:[IndexPart], unique:bool, mode:"sync"|"async",
              where?:{field, op:"eq"|"ne"|"in"|"present", values?:[string]},
              vector?:{embedder?:string, pii?:[field]}, ims?:{lchild, xdfld, procseq_dbd} }
Profile     { name, principal:{kind:"service"|"agent"|"program", id}, identities?,
              mode:"enforce"|"observe", consistency:{level:"strong"|"follower",
              max_lag_ms?, as_of?}, txn_scope:"aggregate"|"cross", txn_max_records?:int,
              txn_on?:[aggregate], rows:[Rows],
              masks:[Mask], pii_masked:[aggregate|"*"], grants:[Grant], purpose?,
              quota?:{calls, per:"s"|"min"|"h"}, ims?:{lang, cmpat, pcb} }
Grant       { verb:"get"|"list"|"range"|"update"|"insert"|"delete"|"lookup"|"search"
                   |"watch", path, fields?:[...], except?:[...], by?, limit?,
              target?, budget?, scan?, propose? }
```

The JSON Schema (`spec/schema/oliviadb-schema.schema.json`) is the exact form; absent options,
empty lists and false flags are left out of the canonical text, so a schema has exactly one.
Layouts are not part of the schema document: they live in the registry (4), which names
the node types they describe.

`Type` is one of `string(n[, collation])`, `bytes(n)`, `int8..int64`, `uint8..uint64`,
`decimal(p,s)`, `date`, `timestamp`, `bool`, `float64`, `enum{...}`, `text` (variable
length), `ref`. The *logical* type says what a value is; the *physical* encoding (zoned,
packed, binary big- or little-endian, EBCDIC code page, fixed offset) belongs to a layout
(section 4), because the same logical field is stored differently by a COBOL program and
by a new service.

The members of an `enum` have distinct names and distinct stored values. Two members that
store one value cannot be told apart when the value is read, so the schema is refused and
the error names the value and both members.

**Values as text.** A `date` is an RFC 3339 `full-date` (`YYYY-MM-DD`; a client whose language has no year 0 cannot read one). A
`timestamp` is an RFC 3339 section 5.6 `date-time` (`T` or `t`; `Z`, `z` or an offset from `-23:59` to `+23:59`; no
leap second) whose instant, in UTC, is from `0001-01-01T00:00:00Z` to `9999-12-31T23:59:59.999999Z`. A `decimal` is
digits with an optional sign and point, without exponent. Digits are ASCII. A day the calendar does not have, an hour
of 24, a minute or second of 60 and the like are refused by the server and by every client; none is moved to another
value. The server refuses a fraction finer than a microsecond; a client's parser may cut it off. The cases are
`conformance/value-parse.json`. Values already stored are read as they are.

**Optional fields.** A field is *required* unless it is declared `optional`. A required field
always has a value. An optional field may have *no value*: it is **absent**. Absent is not
the empty value: an empty `string(n)`, a zero, `false` and the epoch are values, and an
absent field is none of them. Every reader shows an absent field as `null` (JSON, MCP), as
`NULL` (the SQL projection) or in the language's own form (`Option`, `Optional`, `| null`,
`None`, section `sdk-dsl.md` 2). Rules:

* Every field of a schema written before this section is required; nothing changes for it,
  and data written under such a schema has no absent values.
* A key part, the discriminator of a `variant on` and a field of a variant case are required;
  `optional` on them is refused by the schema check. A field of any type may otherwise be
  optional, `text` and `ref` included. An ordered index (not a vector index) may have an
  optional part: a node that has no value for it has no entry in the index, so a lookup or range
  finds only nodes that have one, and a `unique` index lets any number of nodes be without one
  (as PostgreSQL's unique index does for NULLs). A vector index part must be required.
* **Partial index.** An ordered index may carry a condition, `where FIELD = v`, `FIELD != v`,
  `FIELD in (v, ...)` or `FIELD is present` (`present`: the field has a value). `FIELD` is a
  field or key part of the indexed type, and each value is a string, a number, `true` or
  `false` written in the field's text form. A node has an entry only when the condition is true
  of it: an absent `FIELD` makes it unknown, so the node has no entry (also for `!=`). The entry
  is written, and deleted, when a write moves the node into or out of the condition, in the
  transaction of a `sync` index. A `unique` index is unique among the nodes that have an entry
  only. A lookup by the index's name and a range over it find the nodes that have an entry; a
  query that is answered without naming the index (SQL, a `where` of a listing) does not use a
  partial index. A vector index has no condition.
* **Unique and `async`.** A `unique` index is maintained in the writing transaction whatever its `mode` says, so that a duplicate is refused (409) when the write commits; `async` on it has no effect and the schema check warns. The canonical IR keeps `mode` as written.
* **Expression index.** A part of an ordered index may be a function of one field or key part of
  the indexed type: `lower(f)`, `upper(f)`, `trim(f)` (a `string(n)` field, result `string(n)`),
  `prefix(f, n)` (a string field; the first `n` characters, 1 to 255, result `string(n)`),
  `date(f)` (a `timestamp`; the UTC day, result `date`), `year(f)`, `month(f)`, `day(f)` (a `date`
  or `timestamp`; the UTC calendar part, result `int32`). Unicode simple case mapping is used for
  `lower` and `upper`, and `trim` removes Unicode white space at both ends. The entry holds the
  function's value in the result type, ordered as a field of that type is (collation of the
  argument for the string functions). A function of an absent field is absent, so the node has no
  entry. A `unique` index is unique over the function's value. A lookup by the index's name takes
  the value in the result type's text form, and applies the string functions to it, so
  `lookup by_email key=ADA@X.org` finds the node whose `lower(email)` is `ada@x.org`. A function
  is not a part of a vector index, the functions do not nest, and an index on a function is not
  used by an SQL or `where` query that is answered without naming it. Changing a part's function
  redefines the index (rebuilt online).
* A write gives an optional field a value, `null` or nothing. `null` and nothing both leave it
  absent in an insert. In an update (`PATCH`, the typed clients' patches) a field that is not
  named keeps its value, and `null` clears it: this is the only way to tell "do not touch"
  from "make absent". A required field given `null` is refused (422, naming the field).
* `check` (a precondition on a field's value) takes `null` for an optional field: `{"f": null}`
  holds when it is absent, `{"f": {"ne": null}}` when it has a value. `gt`, `ge`, `lt` and `le`
  with `null` are refused, and an absent field fails every comparison with a value (it is
  neither equal to it nor ordered against it).
* A `rows` predicate (`where f = 'x'`) is false for a node whose `f` is absent, as SQL's
  comparison with NULL is not true (PostgreSQL, "Comparison Functions and Operators",
  https://www.postgresql.org/docs/current/functions-comparison.html); `!=` against a `$user`
  attribute the caller does not have is false too.
* `pii` and masks apply to an optional field as to any: a masked field shows the mask whether
  or not it has a value, so that the mask does not tell whether it does.

`code` is assigned on the first deployment and then never changes: it is the node type's
format-1/format-2 component code. A new type takes a free code between its neighbours
(the gaps of `spec/path-keys.md`); this is the online addition of a segment type.

Anything an IMS definition holds that the IR has no field for is kept in the `ims`
extension objects, verbatim, so that an imported definition exports back unchanged.

## 4. Layouts and the registry

### 4.1 Layout

A layout is the byte-level description of one node type's data:

```
Layout { node_type, length | {min,max}, fields:[{number, name, offset, length,
         encoding, scale?, signed?, occurs?}], variants:[{discriminator, values,
         fields}], source:{kind:"copybook"|"java"|"dsl"|"dbd", name, digest} }
```

`source` says where the layout came from; it is **not part of the layout's identity**
(section 4.2): the canonical JSON that is hashed holds everything above except `source`,
so renaming a copybook or a Java class keeps the layout's id, and two sources that
describe the same bytes are one layout.

`encoding` is one of `char(ccsid)`, `zoned`, `packed`, `binary-be`, `binary-le`,
`float-hex`, `float-ieee`, `bytes`. A zoned number whose sign is not in the zone of its last byte has no encoding: a
copybook layout registers `SIGN LEADING` without `SEPARATE` as `bytes`, and `SIGN ... SEPARATE` (a `+` or `-` of its
own) as `char`, never as another number. The DL/I mapping document records both and reads them as numbers. Field sizes of copybook layouts are computed as the
semantic catalog does it (`docs/semantic-catalog.md`, from the Enterprise COBOL Language
Reference, "PICTURE clause" and "USAGE clause").

#### Layouts of the schema language

A node type declared in the language gets one layout (`source.kind = "dsl"`, built by
`oliviadb_schema::codec`), its fields in field-number order at fixed offsets, then one area per
`variant on` as long as its longest case (the fields of the case the discriminator
selects, zeros otherwise), then a *tail* of the `text` fields:

| type | encoding | bytes |
|---|---|---|
| `string(n)` | `char(1208)` (UTF-8), padded with spaces | n |
| `string(n chars)` | `char(1208)` (UTF-8), padded with spaces (4.17) | 4n |
| `bytes(n)` | `bytes` | n |
| `intN`, `uintN` | `binary-be` (`signed: false` for `uint`) | N/8 |
| `decimal(p,s)` | `packed`, sign nibble C or D, `scale` s | p/2 + 1 |
| `date` | `binary-be`, days since 1970-01-01 | 4 |
| `timestamp` | `binary-be`, microseconds since 1970-01-01T00:00:00Z | 8 |
| `bool` | `binary-be`, 0 or 1 | 1 |
| `float64` | `float-ieee`, big-endian | 8 |
| `enum` | `char(1208)` of the stored value, padded | the longest stored value |
| `text` | in `tail`: a varint length and the UTF-8 bytes | variable |
| `ref` | in `tail`: a varint length and the target's path (UTF-8) | variable |

Every field of such a layout carries its logical type as `"type"` (the type's canonical
JSON), and the tail fields are listed under `"tail"` (`number`, `name`, `encoding`,
`type`); both are part of the canonical JSON and so of the identity. `length` is the fixed
part (it may be 0, and it includes the presence bytes below). A `ref` field is in the tail too, holding its target's path text
(`docs/network-api.md`, "References"). `text` and `ref` fields of a variant case are tail
fields with the case's `discriminator` and `values`, present only when the case is
selected. A field a newer layout adds reads, in versions written before, as its type's
default (`oliviadb_schema::codec::default_value`), as its `backfill` when it has one (4.5), or as
absent when it is optional.

**Presence bytes.** A node type with at least one optional field has, at the end of its fixed
area (after the variant areas), `ceil(k/8)` *presence bytes* for its `k` optional fields. The
optional fields, in field-number order, take the bits 0, 1, 2, ...: bit `i` is bit `i mod 8`
(0 is the least significant) of presence byte `i div 8`: the bit order is OliviaDB's own choice, which
the PostgreSQL documentation does not fix for its null bitmap. As there ("Database Page Layout",
https://www.postgresql.org/docs/16/storage-page-layout.html: "a 1 bit indicates not-null, a 0 bit is
a null"), a set bit means *has a value*. Unused bits are 0. A field whose bit is
clear is absent: its fixed slot holds its type's default bytes (the bytes a zero-length write of
`default_value` gives), and a `text` or `ref` field has the empty tail entry (a varint 0), so that
a reader that knows nothing of presence parses the node as before and sees the type's default. A
type without optional fields has no presence bytes: its layout, and so its id, is what it was.
The layout JSON gets, per optional field, `"optional": true` and `"bit": i`, and, at the top,
`"presence": {"offset": o, "length": ceil(k/8)}`; they are part of the canonical JSON and so of the
identity. Making a field optional (or adding an optional one) is therefore a new layout of the
type (section 4.5); data written with the older layout keeps it, and none of it has an absent
value.

### 4.2 Registry

* **Immutable and content-addressed.** A layout's identity is the SHA-256 of its
  canonical JSON without `source`. Registering the same layout twice gives the same entry.
  A layout is never changed; a new version is a new layout with `supersedes` pointing at
  the old one.
* **Sources are metadata.** The registry keeps, per layout, the set of sources that
  registered it (`kind`, `name`, `digest`): several sources (a copybook and the Java class
  generated from it, two classes with the same fields) may map to one layout. Adding a
  source to an existing layout changes neither its id nor its local number.
* **Source texts.** A registration's `source` may carry `text`: the source itself (the
  copybook, the class, the schema declaration), UTF-8, at most 1 MiB. Its `digest` is then
  `sha256:` and the SHA-256 (FIPS 180-4) of the text's UTF-8 bytes in lower-case
  hexadecimal; a `digest` given with a text must be that one, else the registration is
  refused. The registry keeps the text once under its digest, whatever number of sources
  name it; the source's own JSON (`kind`, `name`, `digest`) never holds the text, so a text
  changes neither the layout's identity nor its number. Texts are read back by digest, as
  of a version, like the rest of the registry. Registrations that carry texts: a host's call
  site (`oliviadb_call_layout`, `dli-programs.md` 3.5) with the copybook it compiled the I/O
  area from; the semantic catalog with the copybook member; the native aggregates with the
  aggregate's declaration (the deployed schema reduced to it, as `oliviadb schema fmt`
  writes it); clients with the class or schema they generated from.
* **Inside the database.** The registry is a tree in the store's catalog namespace (with
  the database catalog of `oliviadb-dli`), so it is backed up, replicated, versioned and read
  "as of" like any data. Catalog keys: `L/d/<digest>` (number and canonical JSON),
  `L/n/<number>`, `L/next`, `L/s/<digest><source JSON>`, `L/x/<SHA-256 of a source text>`
  (the text), `L/def/<DBD> 0x00 <segment>`, `L/bind/<program> 0x00 <DBD> 0x00 <segment>`.
  The native aggregates' registry, in the network server's store, has the same keys without
  the `L/` prefix (`d/`, `n/`, `next`, `s/`, `x/`).
* **Registration on a standby.** A standby refuses registration: on an HA node the
  registry is a replicated class (4.7) written only by the primary; a node without HA can
  be told to refuse (`Registration::Refused`, C ABI `oliviadb_set_layout_registration(sys,
  0)`). It writes with the layouts it has.
* **Local number.** Each registered layout also gets a small number, assigned in
  registration order per store, starting at 1. Stored versions use the number (section
  4.3); the registry maps it to the digest. 0 means "no layout recorded".
* **Validity.** The registry records, per node type, which layout is the *default* from
  which version on (`default_from: hlc`). A read as of version `v` uses the default valid
  at `v` where a version carries no layout of its own.

### 4.3 Writer layout id

Every stored version of a node carries the local number of the layout its writer used,
and optionally the REDEFINES variant the writer knew:

```
stored value = meta  segment-bytes
meta         = flags:varint  [layout:varint]  [variant:varint]
flags        : bit 0 layout present, bit 1 variant present, other bits reserved (0)
```

* The meta prefix is **outside the segment bytes**: the DL/I layer strips it before the
  data reaches an I/O area, and adds it on ISRT/REPL. A DL/I program sees exactly the
  bytes it wrote; unload in IMS formats writes exactly the segment bytes.
* Where it lives: the meta prefix is part of the stored value, so the write-ahead log,
  tables, replication batches and resynchronisation carry it without a format change of
  their own. A store records in its catalog that its values carry meta (a store created
  before this format has none; conversion is a rewrite by compaction). Implemented: a
  DL/I database store created from now on is marked in the catalog (`meta:<store>`) and
  keeps headers; an older one keeps its format. The alternative,
  a field in the table entry next to the version (`ts`), would need a new table, log and
  replication format for the same information; it is kept in reserve if the prefix shows
  a measurable cost.
* **Who sets it:**

| writer | layout | variant |
|---|---|---|
| native API, DSL clients | the aggregate's layout of the schema version in use | written explicitly by the client |
| Java (`oliviadb-dli-mapping`, `spring-data-oliviadb`) | the class's layout (registered at startup from the class, or generated by `oliviadb-codegen` from the catalog) | from the `@When` case the object is |
| DL/I call from a migrated program (CBLTDLI, AIBTDLI, C ABI) | the call site's layout when the host gave one for the call (`oliviadb_call_layout`, `dli-programs.md` 3.5); else the copybook layout bound to (program, segment) in the semantic catalog, when known; else the node type's default | the call site's when it gave one; else not recorded (the catalog's discriminator rule decides at read time) |
| replica applier (IMS log, unload) | the binding of the program named in the log record when known; else the default | not recorded |

* **Readers that decode** (CDC, JSON export, the SQL projection, agent views): each
  version is decoded by its writer layout; a version without one by the default valid at
  its version. As-of reads therefore decode history in the layout that was valid then.
  Readers that do not decode (DL/I) ignore the meta.

### 4.4 Cost

* **Bytes per version.** `flags` is one byte; a layout number below 128 is one more
  byte, below 16 384 two. Typically 2 bytes per version (3 with a variant). On the
  benchmark database of `docs/status.md` (segments of 40 to 60 bytes) this is 3-5 % of
  the stored value and less of the stored entry (key and version included); on entries of
  ~150 bytes it is ~1.3 %. A store may set "layout implied" for a node type whose every
  version uses the default: then `flags` is 0 and the cost is 1 byte. Whether a
  table-level dictionary (one layout number per block when all entries share it) is worth
  a storage format change is open; measure first.
* **CPU.** Decoders are compiled once per layout (a field list with offsets and
  converters) and cached by local number in a bounded map per node; the number of
  layouts is small (a few per segment type: copybook versions and classes), so the cache
  hit rate is effectively 100 % after warm-up. DL/I calls pay only the strip/add of the
  prefix (one varint read; no decode).

### 4.5 Schema evolution checks

`oliviadb schema plan --against <store>` compares a candidate schema with the registry and the
profiles (an analogue of protobuf's `buf breaking`):

* **Refused (breaking):** an optional field becomes required without a `backfill` clause
  (versions written while it was optional may hold no value; give the field a `backfill` or set
  one on every node first); a field added with a `backfill` clause (a backfill is for a field
  that was optional); a key part's type, order, direction or collation changes; a field
  number is reused with another type; a field that a profile grants is removed; a fixed
  layout gets shorter; a discriminator changes its field or a value moves to another
  variant; a node type changes its parent or code.
* **Allowed with a backfill:** an optional field becomes required when it has a `backfill`
  clause (section 7: the value in its text form, checked against the type; not for `text` or
  `ref`, whose values lie after the fixed area). A version that holds no value for it, written
  while the field was optional or before the field existed (fields match by number), reads the
  backfill value in its place: every reader (JSON, MCP, SQL,
  `check` and `where` of a transaction, and the native rows, which carry the value in the
  field's slot with its presence bit set) shows it as a value of the field. A version that holds
  a value (also an empty string or 0) keeps it. The stored bytes are not rewritten by the
  deploy: a write of the node stores them in the new layout with the value, and a data step
  (`oliviadb migrate`) run while the field is optional stores it in the nodes nobody writes. An
  index that holds the field is built again online when versions without a value are stored, and
  again when the backfill changes or the field turns optional; until it is complete, what needs it answers 503
  `index-building`. The plan reports the change, not
  breaking.
* **Allowed, rebuilt:** a new, changed or removed `where` condition of an index (the index is
  rebuilt online; a `unique` index whose condition widens is refused when the new entries would
  hold duplicates, as any index that becomes unique).
* **Allowed:** a required field becomes `optional` (a new layout; every version written before
  has a value, and readers that cannot show `null` have not been told of one until a node is
  written without it: the plan warns that code generated before the change must be regenerated
  before any writer clears the field); a new optional field (older versions read it as absent);
  a new field with a new number (a default for old versions); a new node type
  in a code gap; a new layout for an existing node type (old versions keep theirs); a new
  index (built online, `sync` or `async`); a new profile; widening an `enum`. Code generated
  before a widening reads every node except one that holds a new member (`sdk-dsl.md` 1), so
  the plan warns of the new members.
* The plan lists the indexes that will be built, the profiles affected and the layouts
  added.
* A version lower than the deployed one is refused, with or without a change.

**One judgement.** The server at start and the offline tools (`schema plan`, `schema apply`,
`migrate`) judge a candidate against the same deployed schema: the newer of the one the server
last recorded and the one an offline step recorded. A tool records no schema that a server would
not start with. A tool that offers to apply a refused plan (`migrate --allow-breaking`) does so
for changes that break callers only (a removed or renamed field that a profile grants); the other
refused changes only where the store holds no node of what they change, and never a version that
is not above the deployed one.

### 4.5.1 Absent values and DL/I-described data

A segment described by a DBD, a copybook or a Java class (layout kinds `dbd`, `copybook`,
`java`) is a fixed layout of bytes that a program reads and writes as it is: it has no
presence bytes and no NULL, as a COBOL record has none. Every field of such a layout is
required, and it is shown to every reader (SQL projection, JSON, generated clients) with the
value its bytes decode to; a field of spaces or zeros is the value spaces or zero, not an
absent one. OliviaDB does not invent a NULL for it: a program that uses a value to mean "none"
(a blank, a zero date, 9999-12-31, `LOW-VALUES`) keeps that convention, and `docs/migrations.md`
shows how to state it for a table projection (a `CASE` or `NULLIF` in a view over the
projection, standard SQL). Only node types declared in the schema language have optional
fields; a node type that is both declared and described by a DBD takes its layout from the
declaration, and `optional` on it is refused when `ims` data of the node type is present.

### 4.6 Unload, reload and IMS formats

* **IMS formats** (HD Reorganization Unload, HISAM and SHISAM data sets, DEDB unloaded
  segment records, DL/I programs, GSAM; readers in `docs/operations.md`) hold segment bytes only:
  exporting to them drops the writer layout ids. Reloading data in an IMS format sets them
  by the rule for DL/I writers (binding when known, else default); the reload reports how
  many versions got a bound layout and how many the default.
* **OliviaDB's unload format** (`spec/unload-format.md`) gets an optional version 2: a layout
  table (digest, canonical JSON) after the header and a layout index per record, so an
  OliviaDB-to-OliviaDB unload and reload keeps the ids (renumbered into the target's registry by
  digest).
* **JSON export** (an aggregate as one JSON document, field names from the layout, keys
  decoded where the collation is reversible) carries the layout digest per node; JSON
  import needs a schema and refuses fields the layout does not have.

### 4.7 Replication

* The registry tree is a replicated class (as the agent memory's key store is in phase 1,
  `docs/ha.md`): it is shipped from the primary to the standby with the durable class's
  guarantees. Implemented: `Class::Layouts` of `oliviadb-ha`; registration is admitted only on
  the primary and acknowledged once the standby holds it; a promoted standby is a primary
  and registers through the same class.
* **Invariant:** a layout is committed no later than the first version that refers to it
  (in the same commit batch or an earlier one). A reader that meets an unknown local
  number has found a bug and fails loudly.
* Layer-1 data of the IMS replica is not shipped: each node applies the IMS change stream
  itself (`docs/ha.md`). Its local numbers therefore must agree on both nodes. Rule: only
  the primary registers layouts; the standby's applier waits until the registry it
  received holds the digest it needs, and uses that number. On promotion the new primary
  registers, through the replicated class, to its own standby.
* Resynchronisation ships every version of every key with its meta prefix; the registry
  is resynchronised first.

### 4.8 Listing indexes

A listing of one type under one parent (the customers of an aggregate, the accounts of a
customer) reads the children in key order. Nodes are stored in pre-order
(`spec/path-keys.md`), so between two children lies the first one's subtree, and the listing
seeks past each child's subtree. A type that is listed more than it is read whole can declare
a **listing index**: a second copy of its nodes' keys, in the same order, with no subtrees in
between, and optionally the fields a listing shows. It is what a table with a covering index
gives a relational database (PostgreSQL: an index with `INCLUDE` columns), chosen by the
schema's author per type.

```text
child Account [number: string(20)] unique {
  listing index include (currency, balance)
  ...
}
aggregate Customer {
  key id: string(12)
  listing index include (name, branch)
  ...
}
```

**Entries.** One entry per node of the type, its key the node's key path (the parent's
components and the node's own component, `spec/path-keys.md`) under the index's own prefix,
so the entries of one parent's children are one key range in the children's key order. The
entry's value is empty without `include`. With `include` it is the node's stored value (its
version header, writer layout and data) with every field outside the list cleared as a
masked field is (fixed fields filled with zero bytes, variable fields empty): the entry is
decoded by the node's own writer layout.

**Writes.** An entry is written in the same commit as the insert of its node and deleted in
the same commit as the delete of the node or of a subtree holding it, so it is in the same
write-ahead log record. An update of the node writes the entry again only when a field in the
`include` list changes; an index without `include` is written on inserts and deletes only.
Each entry costs one key (the node's key with the index prefix) and, with `include`, the
included fields' bytes.

**Reads.** A listing of the type (`GET` of the type, the native protocol's GET, a profile's
`list` or `range` grant) reads the index instead of the nodes when every field the caller's
profile shows of the type, and every field its `rows` rules and masks of the type read, is in
the `include` list. The answer is the one the listing over the nodes gives: the same nodes,
in the same order, at the same version, each shown, hidden or masked by the same rules, with
`limit`, `after`, `prefix` and `to` as before. A listing that needs a field outside the list
reads the nodes as before. An index without `include` serves no listing on its own: its
entries name the children, and their fields are read from the nodes.

**Changes to the declaration.** Adding a listing index to a type, or a field to its
`include` list, is a schema change (4.5) that builds the entries online before the index is
read; removing one deletes its entries. The server's check report (`GET /v1/admin/check`) gives,
for each listing index marked complete, the number of entries missing, in excess or different
from the nodes.

### 4.9 Aggregate vector indexes

```text
index passages vector on Library/Passage(title, body) using lexical
index directory vector on Directory(summary, display_name pii)
```

The syntax is `index NAME vector on TYPE-PATH(FIELD [pii], …) [using MODEL]`.
`TYPE-PATH` names a native aggregate or one of its child types, without key
placeholders. Parts are distinct `text` or `string(n)` fields of that type, not key parts,
and are embedded separately. A `pii` part is an explicit opt-in to derive a vector from
that field, required if the field is declared personal data; it does not change any profile.
In the canonical IR `vector` is an object (possibly empty), `mode` is `"async"`, and
neither `unique` nor `desc` nor `ims` is present. `vector.pii` lists the opted-in fields.
A vector index is not an ordered index or a lookup grant target. To change between
these index kinds, use a new name.

If omitted, `using` selects the server's configured embedder. A model id (an identifier
or a string) selects that configured model or the built-in `lexical` embedder
(`oliviadb-hash-v1`); an unknown id is rejected at open. Changing the indexed type/layout,
indexed fields, embedding opt-ins or model id/dimension invalidates the old index.
Removing the declaration removes its entries in maintenance.

The initial build walks a snapshot; catch-up replays the native change journal.
Every bounded write batch commits its resume checkpoint with its vectors. Partial builds,
including a journal entry too large for one batch, do not answer queries. On restart
maintenance resumes a valid checkpoint, or rebuilds if the base version fell outside
the retained history. Deletes remove entries during replay. Subject vectors and their
text fingerprints are sealed with the subject key, not a separate index key; erasure
makes them unreadable immediately and replay removes the entries.

Search uses the caller's aggregate `search` grant and each candidate's current `get`
grant, row predicates and masks. An unreadable or masked field contributes neither
a vector score nor reranker text, even when it was explicitly opted into embedding.
An unreadable or masked equality filter cannot match. A deleted node or an indexed
field whose visible current text differs from the indexed text cannot match through
an outdated vector. No profile gets a score based on a more privileged projection.
See [native protocol §4.1](native-protocol.md#41-vector-search) and
[server limits](server-limits.md#12-aggregate-vector-search).


### 4.9a Full-text indexes

```
index NAME text on TYPE(field [pii], ...) [language en|none]
```

A text index tokenises the string and `text` fields it names and answers ranked word search
(`POST /v1/text-search/{index}`, `native-protocol.md` 4.1a). It is asynchronous in effect: the
structure is brought to the latest committed version before a query is answered, and is derived
data, rebuilt from the stored rows. The IR is `{"text": {"language": ..., "pii": [...]}}` in the
index object, with `mode` `async`. Rules:

* At most 8 fields, each a `string(n)` or `text` field of the type (optional is allowed: a node
  without a value contributes no words); a field marked `pii` needs `pii` after it in the part
  list. A part has no `desc`, no function and the index has no `unique`, `where` or `ims`.
* `language en` (the default) lower-cases words of letters and digits, drops English stop words
  and cuts one common suffix (`ing`, `ed`, `es`, `s`); `language none` only lower-cases. Any other
  language is refused by the schema check.
* A text index is not an ordered index or a lookup grant target; changing an index between
  ordered, vector and text needs a new name.
* A text index on a `subject` aggregate is not served (sealed data); the server refuses to start
  with one.
### 4.10 Storage groups

By default a database record is stored clustered: a root and all its dependents are one
contiguous key range (`path-keys.md`). A node type can instead be stored in a storage group of
its own, so that a walk over that type alone does not read past its siblings and dependents. The
group is a storage choice only: key order, positions, parentage, twin order, locks and every
status are those of the clustered layout.

`group <name>` on a node type puts that type and its descendants in the group; a descendant can
name another group, or `primary`, the clustered layout, which is the default and the only
group of the root. At most 9 groups besides `primary` per aggregate; names are compared without
regard to case. In the IR it is the node type's `group` (absent: the parent's). An imported DBD
gives the same through its DATASET statements: the first defines `primary`, each later one with
operands a further group (IMS System Utilities, SC19-3662-04, "DATASET statements", PDF p.50-52:
HDAM and HIDAM, one to 10 data set groups; a label shared by DATASET statements puts the segments
after them in the group of the first). The statement's operands that place the data set (DD1=,
BLOCK=, SIZE=, DEVICE=, FRSPC=, SCAN=) are not used by OliviaDB: the page defines them for IBM's
access methods, and a group is a keyspace of the store. The page is silent on a labelled
DATASET without operands whose label no earlier statement carries: refused. HALDB's DSGROUP= on
SEGM is refused.

Storage: group g (g >= 1) of a database is stored under a namespace of its own, assigned from the
same counter as the database's (catalog entry `grp:<database name>:<g>`), with the path key
unchanged, so a read of a whole record is the root's range in the primary namespace and one range
in each group, merged in key order. The catalog entry `layout:<database name>` holds, for each
segment type in DBD order, its group number; a database that holds data keeps its layout: opening
it with another is refused with an error that says to regroup, and regrouping is an unload
(`oliviadb extract`) and reload (`oliviadb load`) with the new definition. A layout
change of a type already deployed is not a compatible schema change (4.5). A unit of work that
writes several groups is one commit of one tree, atomic as any other. Replication, backup and the
log carry the physical keys.

### 4.11 Server-assigned keys and times

Two declarations let the server, not the client, write a value.

* **`auto per_parent`** after the type of the last key part of a node type whose key has format 2
  (typed parts) and whose part is `int64` or `uint64`: the value is assigned by the server. In the
  canonical JSON the key part has `"auto": true`.
* **`auto commit_time`** after the type of a field that is a required `timestamp` (no `optional`, no
  `backfill`): the server writes the field when the node is inserted. In the canonical JSON the field
  has `"auto_time": true`.

Assignment. An `insert` of a transaction (`POST /v1/txn`, and the same request over the native protocol) whose path ends with the key part `+`
asks for the next counter value of the type's last key part; the answer's `path` names the node with
the value taken. `+` on a type whose last part is not `auto per_parent` is refused (422, naming the
type). The counter is one per parent node, and for a root with a composite key one per value of the
key parts before the last. The first value is 1 and each value is the previous plus 1. The counter is
read and written in the transaction that inserts the node: a transaction that is refused or rolled
back takes no value (no gap), and two transactions that take a value under one parent conflict, so one
is retried (an optimistic transaction) and every committed insert has a distinct value.
A value is not given again after its node is deleted. A key written by hand is allowed; an assigned
value that names an existing node is skipped. Every node of one transaction that has an `auto
commit_time` field is written with the same value, taken from the server's clock when the
transaction's last attempt runs, to the microsecond. A request that gives the field is refused (422,
naming the field). An update does not change it.

Schema evolution (4.5): adding or removing either declaration changes no stored value and is not a
breaking change by itself; a field that becomes `auto commit_time` must already be a required
timestamp.

### 4.12 Expiry

`expires at FIELD` or `expires DURATION after FIELD` in the body of a node type (the root or a
child type) makes the nodes of the type expire. `FIELD` is a field of the type itself (not of a
variant case) of type `timestamp`; with `after` the expiry is the field's value plus the
duration (above zero), without it the field's value. In the canonical JSON the type has
`"expires": {"field", "after"?}`. Each type has at most one.

* **Expiry instant.** A node expires at that instant. A node whose field has no value (an
  optional field) does not expire, nor does one whose field is `1970-01-01T00:00:00Z`, the
  type's default, which a version older than the field reads: a program that ends a node at once
  writes the current time. A field that is changed moves the instant; a node that is updated
  before it is removed can be made to live on.
* **Reads.** A read at the instant or later does not return the node, whether or not it has been
  removed: it is as if absent (404 for a path, left out of listings, counts, searches, lookups
  and rows). The clock is the server's. A read as of a past version evaluates the instant at
  that version's time, so it shows what a reader then saw. A node takes its subtree with it: a
  descendant of an expired node is not returned either.
* **Writes.** A write sees an expired node as absent: an insert of its key succeeds and
  replaces it, an update or delete is 404 (a delete with `if_exists` deletes nothing), a unique
  index value held only by an expired node is free, and a parent that is expired is missing.
* **Removal.** The server removes expired nodes with their subtrees in bounded commits, as
  ordinary deletes: index and reference entries go and the `on delete` rules apply. A
  change-stream record of such a delete has `"expired": true`. Removal is not erasure: older
  versions stay readable as of a past version, and in the change stream, until the history window
  (`history`) has passed, and a data subject's data is destroyed only by erasure.
* **Declarations refused.** A field that is not a timestamp of the type, an aggregate
  imported from DL/I, and an `on delete restrict` reference to a type that expires.

`owned "REASON"` in a child type says that the child belongs to its parent on purpose. It changes no
behaviour: it silences the hint `schema check` gives for a child type that another aggregate
refers to (such a child is usually an aggregate of its own). In the canonical JSON the type has
`"owned": "REASON"`; an empty reason, and `owned` on a root, are refused.

Schema evolution (4.5): adding, removing or changing an expiry changes no stored value and is
not breaking, but nodes that are expired under the new rule disappear for readers at once.

### 4.13 Check rules

`check NAME: EXPRESSION` in the body of a node type declares a rule that every node of the type
must satisfy on every write: insert, update, put, a transaction, a bulk load, a proposal that is
applied. The rules of a type have different names. In the canonical JSON the type has
`"checks": [{"name", "expr"}]`, `expr` being the canonical text below.

```text
expr    = or [ "implies" expr ]                          ; lowest precedence, right associative
or      = and { "or" and }
and     = not { "and" not }
not     = "not" not | cmp
cmp     = sum [ ( "=" | "!=" | "<" | "<=" | ">" | ">=" ) sum | "is" [ "not" ] "null" ]
sum     = prod { ( "+" | "-" ) prod }
prod    = unary { "*" unary }
unary   = "-" unary | atom
atom    = number | string | "true" | "false" | "null" | name
        | "coalesce" "(" expr { "," expr } ")"
        | "part" "(" name "," int ")"
        | "(" expr ")"
```

* **Names** are the fields of the type (not those of variant cases) and its key parts, as the node's
  JSON shows them. A name that is none of these is an enum member's name, valid only next to
  an enum (`status = closed`), and then compared by name. A word of the grammar used as a name is
  written in backquotes. A name may hold a hyphen, so `-` as an operator is written with a space
  before it (`a - b`).
* **A rule ends** at the end of its line, unless the line ends inside parentheses or with an
  operator, `,`, `and`, `or`, `not`, `implies` or `is`; and at a `}`.
* **Types.** A rule must be true or false (a comparison, `and`, `or`, `not`, `implies`, `is null`, a
  `bool` field). Numbers (`int`, `decimal`, `float64`) are compared and computed with each other
  (`+ - *`, no division; decimals are exact); strings and `text` with strings; a `date` or
  `timestamp` with a string that is one (checked when the schema is read) or with its own
  type; enums, `bool` and references only with `=` and `!=`. A reference holds the keys of the
  levels of its target joined by `/`, and `part(ref, n)` is the n-th of them (from 1), a string: it
  is how a rule says that two references agree (`part(acct, 1) = cust`). Comparing other types is
  refused when the schema is read, naming the rule. A `bytes` field is not usable.
* **Size.** A rule has at most 4,000 words, values and signs, and at most 64 operators stand one
  inside another. Each `and`, `or`, `+`, `-` and `*` of a chain counts: a chain stands for
  operators nested from the left, so 64 terms joined by `and`, each a comparison, are the most.
  Parentheses group a chain and do not count here: `(a or b) or (c or d)` is two operators deep,
  `a or b or c or d` three. `not`, `-` and `coalesce` count, and parentheses, `not`, `-`,
  `implies` and `coalesce` together nest at most 129 deep as written. A longer or deeper rule is
  refused when the schema is read, and the message says to split it.
* **Null.** The rule is evaluated in the three-valued logic of SQL, and a node satisfies it
  unless it is false. `null`, an optional field without a value, and a comparison with null are
  unknown; `and`, `or`, `not` follow the tables of PostgreSQL 16, 9.1 "Logical Operators"
  (`false and unknown` is false, `true or unknown` is true, otherwise unknown); `a implies b` is
  `(not a) or b`; `x is null` and `x is not null` are never unknown; `coalesce` returns its first
  argument that is not null. This is what SQL says of a `CHECK` constraint: "a check constraint is
  satisfied if the check expression evaluates to true or the null value" (PostgreSQL 16, 5.5.1
  Check Constraints, which also advises `IS NOT NULL` where a value is required; the standard's text
  was not available to the author of this section). A rule that must hold for a missing value says so:
  `coalesce(overdraft, 0)`, `overdraft is not null`.
* **When.** A rule is evaluated on the node a write leaves (after an `add` and the merge of an
  update, with the canonical form of references), once for each node written, in the transaction
  that writes it. It sees that node only; it does not see the node's earlier version, its parent or
  its children (rules over a subtree, transitions and the previous value are not part of this
  section). A field that the server fills in (`auto commit_time`) is not there for a rule yet and
  reads as null. A node that was stored before the rule was declared is not checked until it is
  written.
* **Refusal.** A false rule refuses the write with 422 (`invalid-request`), `reason`
  `check-failed`, the member `rule` with the rule's name and `path` and `type`; the text names the
  rule and gives its expression. In a transaction nothing is written. A rule whose evaluation fails
  (a number too large) is refused the same way, with the text saying it could not be evaluated.
* **Declarations refused** when the schema is read: a name that does not exist, a rule that is not
  true or false, operands that do not fit, a number of `part` outside the levels, two rules of one
  name.

Schema evolution (4.5): adding or changing a rule is not breaking and stored nodes are not checked
(`schema plan` says so); removing one is not breaking.

### 4.14 Acyclic references

`acyclic` after a `ref` field (`1 part: ref Item on delete restrict acyclic`) says that the references
of this field never form a cycle. The field must lead to its own type (a part refers to a part: a bill
of materials). In the canonical JSON the field has `"acyclic": true`. A declaration on another field,
or on a ref to another type, is refused when the schema is read.

* **Check.** A write that sets the field of a node (an insert, an update, a put, in a transaction or a
  bulk load) follows the field from the node it now leads to, node by node, through the stored
  values. A walk that comes back to the node written closes a cycle, and a node that refers to
  itself is the shortest one: the write is refused with 409, reason `cycle`, and the member `cycle`
  lists the paths in order, the node first and last (`["Item/C", "Item/A", "Item/B", "Item/C"]`).
  Nothing is written.
* **Limit.** A walk is at most 1000 hops. A write that would need more is refused with 409, reason
  `acyclic-limit`, and `limit`: a chain that long cannot be shown to end in a node without a
  reference, and the server does not accept what it could not check.
* **Concurrency.** The nodes the walk reads belong to the transaction's reads. Two writes that close
  a cycle from two sides (A to B and B to A at once) conflict: one commits and the other, retried,
  walks the committed one and is refused as above.
* **Cost.** One read of a node for each hop; a write at the end of a chain of n references reads n
  nodes. Nodes stored before the declaration are not walked until written.

Schema evolution (4.5): adding `acyclic` is not breaking; `schema plan` says that references already
stored are not checked.

### 4.15 A reference as a key part

A key part may be `ref T` (`child Uses [part: ref Part on delete restrict] unique { 1 qty: int32 }`):
the child's key is the key of a node of another aggregate, so a link between two aggregates (many to
many) stores the other side once, in the key, and the two cannot disagree. A key part is not
optional, so the reference is always set.

* **Target.** `T` is the root of an aggregate with typed keys (format 2), named by its absolute
  name, and that root has one key part, `string(n)` with the default collation. A path to a child, a
  relative path (`../X`), a target with a composite or non-string key, and a format 1 target are
  refused when the schema is read, naming the part (open: references to child types and to other
  key types in a key).
* **Stored form.** The part is the target's key, encoded as a `string` key part is (`path-keys.md`):
  the bytes, the order and the ranges of a listing or `prefix` are those of a `string(n)` part. A
  schema that changes a `string(n)` key part to `ref T` or back changes no stored byte; `schema plan`
  still reports it as a key change (the stored keys are not checked against the target; open).
* **Check.** Inserting a node (insert, put, transaction, bulk load) whose key part names no node of
  `T` is refused with 422 (`invalid-request`) as a `ref` field is, naming the part and the target.
  Nothing is written. The key cannot change, so no later write checks it again.
* **`on delete`.** The rules are those of a `ref` field (`restrict` the default, `cascade`, `keep`)
  and work through the same reference entries: deleting the target is refused with 409 (`referenced`)
  under `restrict`; under `cascade` the referring node goes with its subtree; under `keep` the node
  stays and its key names a node that is gone. `on erase cascade` on a key part is refused when the schema is read (open).
* **Reads and clients.** The part is shown as the target's key text, in paths and in the key of an
  answer. SQL shows it as a text column, as it shows a `ref` field.

Schema evolution (4.5): a new child type with a ref key part is not breaking.

### 4.16 A reference by the value of a unique index

`ref Customer/Account by account_by_iban` (`1 account: ref Customer/Account by account_by_iban on delete
restrict`) makes the field hold the value of a unique index of the target type, not the target's path
(`DE02...`, not `C1/A1`). The reference then does not depend on where the target is: it stays valid
when a level is added above it or the node is moved to another parent. In the canonical JSON the type
has `"by": "INDEX"`.

* **Declaration.** The index is named by `by`, is declared on the type the reference leads to, is
  `unique` (`async` has no effect on a unique index, 3), is not partial (`where`), has one part, a
  field or key part of the target and not a function of it, and that part is not a `ref`. The
  reference leads to its target by an absolute name (`Customer/Account`, not `../Account`). `by` on a
  key part (4.15) and `acyclic` on such a field are refused, and `part()` of a check rule cannot take
  its levels (the value is one string). All are refused when the schema is read, naming the field.
* **Stored form.** The value as the index part's type shows it (`key_json`: the text of a string, the
  decimal digits of an integer). It is written in that canonical form.
* **Check.** A write that gives the field looks the value up in the index (inside the writing
  transaction): when no node has it the write is refused with 422 (`invalid-request`), naming the field,
  the index and the value, as for a path that names no node.
* **`on delete`.** The rules of a `ref` field (`restrict`, `cascade`, `keep`) hold for the node the
  index names, through the same reference entries, which are keyed by the target node. A node that is
  moved (`native-protocol.md` 4.9) takes its entries along, so the rules keep holding at the new place,
  and a `move` of a node that nothing refers to by path or by key part is no longer refused because
  references by index exist. Deleting the target removes the entries that name it: under `keep` the
  referring node stays with a value that names nothing, and a node that gets the value later is not
  referred to by it (open: re-attaching).
* **Changing the indexed value.** A write that changes or removes the indexed value of a node that is
  referred to by it is refused with 409, reason `referenced`, naming the index and the referring node:
  the references would name nothing. Change the references first, or delete the node. (A choice
  between this and rewriting the references: the refusal keeps every reference valid at every
  version.)
* **Reads and clients.** Reads show the value. SQL shows it as a text column. Generated clients take it
  as text (a typed `Ref` of a node builds and reads paths). `include` does not follow it (422);
  a lookup on the index finds the node. Open: following the reference in a read, and a read that
  reports referring nodes whose value names nothing.
* **Cost.** One index read for each such field written; a delete of a node with referring nodes is as
  for a path reference.

Schema evolution (4.5): changing what a reference goes by (adding or removing `by`, or naming another
index) changes what its stored values mean and is breaking.

### 4.17 String lengths in characters

`string(n)` limits the UTF-8 *bytes* of a value. `string(n chars)` (`1 name: string(80 chars)`,
`string(80 chars, ebcdic(37))` with a collation) limits its *characters*: Unicode scalar values (code
points, Unicode Standard, definition D76), the unit PostgreSQL's `varchar(n)` ("up to n characters
(not bytes)", https://www.postgresql.org/docs/16/datatype-character.html) and JSON Schema's `maxLength`
(Validation 6.3.1: "the number of its characters as defined by RFC 8259") use, and the one the length
annotations of Bean Validation `@Size`, pydantic `max_length`, class-validator `@MaxLength` and
`validator` `length` count. A character is one scalar value: a combining sequence or an emoji with a
modifier is several (grapheme clusters, UAX #29, are not counted), and a client counts by code point,
not by UTF-16 unit.

* **Unit.** `string(n)` stays bytes (a fixed-width code of an old record layout); `string(n chars)` is
  characters. The two spell different types: the canonical text and JSON are `string(n chars)`, and
  `chars` is not assumed.
* **Check.** A value of more than n characters is refused with 422, naming the field, the count and the
  limit (`limit` is n; the text says characters, not bytes), for a field and for a key part of a new
  node (the check of a key part is the one of `string(n)`: keys written before stay readable). Unlike
  PostgreSQL's `varchar(n)`, a value whose excess characters are all spaces is refused too; trailing
  spaces are not kept by either string type (4.1).
* **Storage.** The fixed area of a `string(n chars)` field is 4n bytes, the longest UTF-8 form of n
  scalar values (RFC 3629: at most 4 bytes each), so the layout stays fixed-width. A type that changes
  `string(n)` to `string(n chars)` has a new layout (4.5); older nodes keep theirs. `schema check`
  warns of widths over the wide-field limit with the 4n figure.
* **Keys.** A key part's path key is escaped and terminated whatever its limit (`path-keys.md`), so a
  key part changing between the two forms changes no stored byte.
* **Generated code.** `codegen --validation` and the schema documents (OpenAPI `maxLength`, a JSON Schema)
  write the language's length annotation (`@Size(max = n)`, `max_length`, `@MaxLength`, `length(max = n)`)
  with n for both forms: exact for `chars`, and for a byte limit a necessary condition (a value of at most n
  bytes has at most n characters), so it never refuses what the server accepts; the server's byte check is
  the exact one. The limit a generated type gives its runtime is the type's text (`string(80 chars)`;
  Java `FieldType.stringChars(80)`), so a runtime counts as the server does. Open: a byte check
  generated next to the annotation of a byte limit; code-first derivation of `string(n chars)` from an
  annotation (it belongs to the clients' code-first tools).
* **Functions.** `lower`, `upper` and `trim` of an index keep the unit of the field; `prefix(f, n)` is
  `string(n chars)` (it takes n characters, 3).
* **Schema evolution (4.5).** `string(n)` to `string(m chars)` with m at least n, and `string(n chars)`
  to `string(m chars)` with m at least n (same collation), are widenings: every stored value fits, and
  the plan says so. `string(n chars)` to `string(n)` narrows (a value of n characters can exceed n
  bytes) and is breaking, like every other change of a stored type's length.

### 4.18 Addressing a node by its type

Type names are unique within an aggregate (3), so a path may leave out the levels between a node and a
type below it: `Customer/{c}/**/Account/{a}`. The part `**` followed by a type name T stands for the
levels from the node before it down to T, whatever they are (none, when T is a child of it). A path
written this way survives a level put in between (Customer, Contract, Account), which a full path does
not (the access path dependence of E. F. Codd, "A Relational Model of Data for Large Shared Data Banks",
CACM 13(6), 1970). `**` alone, last, still means the node and everything under it; a `**` not followed
by a type name of the aggregate below the node before it is refused. A raw path segment `**` is always
this sign; a key that is the text `**` is written percent-encoded (`%2A%2A`).

* **Grants.** A grant path may use the form, and it means exactly the grant with the levels written out,
  any key at each level left out: `get Customer/{c}/**/Account/{a}` is `get
  Customer/{c}/Contract/*/Account/{a}`. It gives no more access than the same full paths. The levels
  are filled in when the schema is loaded, so the same declaration covers the new tree after a change;
  the schema (canonical JSON and text) keeps the form as written.
* **Requests.** A request that reads or writes one node (`GET`, `PATCH`, `DELETE` of
  `/v1/aggregates/...`, a transaction operation on such a path, the native protocol's GET) may name it
  in this form. The server finds the node, then treats the request as the same request on the node's full
  path: the grants, masks and row rules are those of that path, and the answer names the full path.
  Only nodes the caller may act on with the request's verb are considered: a node the caller may not see
  is as if absent, and is not named.
* **Several matches.** A child key is unique only under its own parent, so more than one node may
  match; the request is refused with 409, `reason` `ambiguous-path`, naming the candidates (their full
  paths, `candidates`). No match is 404.
* **Not offered.** An insert names the parent; a listing and `**` as a plain subtree are not this form
  (422).
* **Cost and limit.** Finding the node reads the keys of the levels between, one level at a time: the
  cost is the number of nodes of the types between, under the node before `**`. At most 1000 nodes are
  examined at a time; above that the request is refused with 422 (name the levels). A level with no
  type between costs one read.

### 4.19 Read-only views

A view is a name, declared in the schema, for some fields of one node type and key parts of its
ancestors:

```text
view commitment {
  from Project/Commit
  part_no = part, project_no = ../pno, qty = qty
}
```

Programs query the view's name; when the data moves (commitments of parts to projects kept under Part
instead of Project) the body changes and the queries do not. This is the external level of the
ANSI/SPARC three-schema architecture and SQL's `CREATE VIEW` without updates (PostgreSQL 16,
CREATE VIEW).

* **Declaration.** `from` names a node type by its path from the aggregate. Each column is a field or
  key part of that type, or, with one `../` for each level up, a key part of an ancestor (a column of
  the child's SQL table). Of an ancestor only key parts are read: a field of a parent would need a join
  and is not offered. A view is refused when a name does not exist, a column is named twice, or the
  view's name is also the name of a type. Canonical JSON: `views`, each with `name`, `from` and
  `columns` (`name`, `source`).
* **Access.** The view shows the base table as the session sees it: its grants, masks, row rules and
  hidden fields. A column the session does not see is not in the view, and a session that cannot see
  the base table has no view. A view gives no right of its own.
* **SQL.** The view is in the schema `public` (its name does not change with the aggregate), listed in
  `information_schema.views`, not writable, and `EXPLAIN` names the table it reads.
* **Evolution (4.5).** `schema check` refuses a view that names nothing of the schema, so a plan cannot
  leave one broken. A plan reports a removed view, a removed column and a changed column type as
  breaking; another body with the same columns is not.
* **Not offered.** Writes through a view, joins in a view, filters, and views in the native and HTTP
  API and in generated clients.

### 4.20 `on delete` when one delete removes several records

The **removed set** of a delete is the node the request names with its subtree and, repeatedly,
every node with its subtree that holds a `cascade` reference (a `ref` field or a ref key part) to a
node already in the set. The `on delete` rules are judged against this whole set, so the answer
depends on the schema and the data only: not on the names of aggregates, fields or keys, the order
of their declaration, or the order or depth in which cascades are followed.

A `restrict` reference to a node of the removed set **refuses** the delete (409 `conflict`, reason
`referenced`, members `target`, `existing` for the referring node, and `field`), and nothing is
written. A cascade of the same delete that would also remove the referring record does not lift the
refusal. A `restrict` reference does not refuse when:

* the node that holds it is the node the request names or lies under it: the caller removes it
  explicitly; or
* the node that holds it is in the removed set and belongs to the same aggregate record as its
  target: references inside a record that goes are not judged.

A node that holds several references to one target takes the strictest rule, `restrict` over
`cascade` over `keep`. The operations of one transaction apply in their order, each with its own
removed set: deleting the referring records first lets the delete of the target through, and a
refusal in any operation refuses the transaction. Erasure of a data subject is not stopped by
`restrict` (6.6).

This is stricter than PostgreSQL. Its manual says of `RESTRICT`: "Produce an error if a row to be
deleted or updated matches a row in the referencing table. This prevents the action even if the
state after the action would not violate the foreign key constraint."
(<https://www.postgresql.org/docs/18/sql-createtable.html>); it does not say how this meets a
cascade. Observed on PostgreSQL 16.16: with `payment.customer` cascading from `customer`,
`account.owner` cascading from `customer` and `payment.account` restricting `account`, deleting the
customer deletes all three rows; when the cascade path to the payment is longer than the one to the
account, the same delete is refused. OliviaDB refuses both.

### 4.21 Named conditions

`condition NAME: [after] EXPRESSION` in the body of a node type declares a condition that a write may
ask for by name. It states nothing about writes that do not ask (a rule that always holds is a `check`,
4.13). `EXPRESSION` is the language of 4.13, over the same names and with the same types. The conditions
of a type have different names. In the canonical JSON the type has `"conditions": [{"name", "expr",
"after"}]` (`after` written only when true).

```text
child Account [number: string(20)] unique {
  ...
  condition open:  status = open
  condition funds: after balance >= -coalesce(overdraft, 0)
}
```

* **Asking.** `update`, `put` and `delete` take `"require": ["open", "funds"]` (up to 16 names, together
  with the items of `where` and `after`; spec/native-protocol.md 4.11). A condition without `after` is
  evaluated on the node as it is when the operation runs, one with `after` on the node as the operation
  leaves it. The write is done only when every condition asked for is **true**: unknown (a value that is
  absent) is not true, as for `where`; `coalesce` gives an absent value a meaning. A `put` that would
  create the node fails a condition without `after`.
* **Refusal.** 412 `condition-failed` with `path`, `condition_name` (the declared name), `phase` (`where`
  or `after`), `condition` (its place in `require`), `declared: true` and `op_index`. Nothing is written.
* **Errors of the request** (422, `invalid-request`): a name the node's type does not declare, a name
  twice, an `after` condition on a `delete`, `require` on another operation. A field the expression names
  that the profile does not show is 403, as for `where`; a condition needs the `get` grant of the node.
* **Evolution** (4.5): adding a condition or changing its expression is not breaking (`schema plan` says
  what changed); removing one is breaking (requests that name it are refused).

### 4.22 Field numbers

A field is identified in stored data by its **number** (4.1, 4.3, 4.5). The IR and the canonical
JSON always carry it. The text of a schema need not: a field is written `name: type`, and a number
before the name, as every schema before this section has it, stays valid; a file may mix both.
Key parts have no numbers.

**The lock file** keeps the numbers of a `.olv` file whose fields do not all state them. It stands
next to the file under the same name with the extension `lock` (`bank.olv`, `bank.lock`), is written
by the tools and is committed with the schema:

```text
# Generated by oliviadb from the .olv file of the same name. Do not edit.
oliviadb-lock 1
Customer
  1 name
  2 status
  3 retired memo
Customer/Account
  1 currency
```

A block names a node type by its path of type names; its lines give a number and the field's name,
or `retired` and the last name of a removed field. Blocks are in the order of the path text and
lines in number order (former names follow `was`, newest first), so the same schema and history give the same bytes; two branches that each
add a field to one type change the same place of the file and merge with a conflict. A number or a
name given twice in a block is refused.

**The number of a field** is the first of:

1. the number written in the text;
2. the lock's number for the field's name, or for the name `renamed from` states when the lock has
   no line for the new name;
3. the number of the field of that name (or of the `renamed from` name) in the schema the store has
   deployed, in the type of the same path;
4. for a new field, one more than the highest number the type has ever had (in the file, the lock,
   retired ones included, the deployed schema, its `retired` list and the layouts the store has
   registered for the type); several new fields take numbers in the order they are written.

`renamed from OLD` may stay in the file. Once the new name is known (to the lock or the deployed
schema) it does nothing: not on a later run, not when a new field takes the name `OLD`; on a fresh
store there is nothing to rename and both are new fields. A field renamed twice may state both
(`renamed from b renamed from a`): a store still at `a` needs that when no lock carries the history
(the lock records the former names, `1 c was b a`). A rename onto a name that already has its own
number is refused; remove that field in one deployment and rename in the next.

A field whose name is gone, without a `renamed from` that claims it, is removed: its number is
retired and is never given to another field. A node type of the deployed schema keeps the retired
numbers in `retired`. `removed OLD` in a type body says that the field is meant to be gone; a
name cannot be both declared and listed as removed. When one change removes a field of the deployed
type and adds a field written without a number to the same type, it is refused unless each removed
field is named by `removed`, and the message gives both lines (`new: T renamed from old`, or
`removed old`): otherwise a rename that does not say so would hide the data. A field added with a
written number is a deliberate addition.

**Versions written under other names.** A server reads a stored version by its writer's layout and
presents it in the deployed layout, field by field number: a renamed field under its name of now, a
removed field left out, an added field as 4.5 says. The answer names the deployed layout, and all
that the schema says of a field applies to that record. The change stream is history: `before` and
`after` keep the names and the layout id of the writer's layout and leave removed fields out. An
index over a field that stored versions have under another name is built again when the server
starts, also after a release that reads by name opened the store, and answers 503 `index-building`
until it is complete; what it cannot hold is listed by `/v1/admin/check`, as for any index built
again.

**What is numbered.** Only fields (those of variant cases included; a variant's discriminator
follows its field). Key parts have no numbers, the values of an `enum` are written by the author,
and a node type's `code` is assigned by the store at deployment (4.6).

**Outside the store** numbers travel in layouts (4.1): in the code generated from a schema and in
what a server describes to a client. A code generator refuses a schema with a field whose number
neither the text nor the lock states. A client that finds, in a layout it has to read by field
number, a name of its own under another number accepts it only when the server knows the client's
own layout of the type (`sdk-dsl.md` 1). A server answers for the layouts of its deployed schema
whether or not anything has been written with them.

**Refusals**, each naming the type and the field: a written number that is retired; a written number
that belongs to another field while the written field's own name has a different number (two fields
would exchange their data); a lock and a deployed schema that give one name two numbers, or one
number two names with no `renamed from` between them, unless the lock has retired the deployed
schema's number. Nothing is written and nothing is deployed when a refusal applies.

**Who reads and writes.** `schema check`, `plan`, the code generators and editors read the lock; a
server reads the lock beside the schema file it starts with and records the deployed schema as
before. `schema fmt --write` rewrites a file without numbers and writes the lock; `schema apply` and
the development server write the lock. Without a lock and without a deployed schema, fields are
numbered in the order they are written: the same text gives the same numbers on every machine.
A server without the lock numbers by the deployed record, which every node reads; numbers it
assigns are recorded with the schema, once, and it says in its log how to obtain the lock
(`oliviadb schema lock FILE --against STORE`). `schema check` warns when a file leaves numbers
out and its lock is missing, lacks a field or is ignored by git.

`schema plan NEW --against OLD`, where `OLD` is a file, reads each file's own lock; a `NEW` without
one takes `OLD`'s numbers by name (step 3).

Moving a file to this form changes no number, so no stored byte and no layout id, and `schema plan`
reports no change.

## 5. Import

| input | gives | where |
|---|---|---|
| DBDGEN source | aggregates (key format 1), default layouts from FIELD statements, indexes from LCHILD/XDFLD, refs from logical relationships with their P/L/V rules, `ims` extensions | enterprise (`oliviadb-dli`) |
| PSBGEN source | profiles of `principal.kind = "program"`: one grant set per PCB from SENSEG and PROCOPT, fields from SENFLD, `lookup` from PROCSEQ | enterprise |
| agent PSB (PSBGEN + ROWS, MASK, PDATA) | profiles of `kind = "agent"` with rows, masks, pii | enterprise (`oliviadb-agent`) |
| semantic catalog (copybooks bound to segments) | layouts with `source.kind = "copybook"` and the program-to-layout bindings used for DL/I writes | enterprise (`oliviadb-agent`) |
| Java classes (`@Segment`, `spring-data-oliviadb` entities) | layouts with `source.kind = "java"` | enterprise Java libraries |
| `.olv` source | everything | open |

`oliviadb schema export` prints a store's schema as `.olv` text: a migrated IMS database is
shown in the new form, and the customer can evolve it there while DL/I programs go on.

## 6. Enforcement

* A call by a path that the caller's profile does not declare is **refused in
  production**. A profile in `mode: "observe"` (staging) lets the call through and logs it
  with the path, the profile and the purpose; `oliviadb profile suggest` (later) turns such a
  log into a minimal profile.
* DL/I programs keep their PSB semantics unchanged: an imported PSB is a profile whose
  grants reproduce PROCOPT and SENSEG exactly; the status codes are those of DL/I.
* Enforcement starts in `oliviadb-server`, where the agent policies are already applied.

In the DL/I call path (`oliviadb serve --schema`, `docs/operations.md`, "Programs under access
profiles") a program's profile narrows its PSB: a segment the profile grants nothing of is
not sensitive, an option taken from every segment of a PCB leaves its PROCOPT, I, R or D
taken from some segments only leaves their SENSEG PROCOPT, and the
program runs under the narrowed PSB, so its calls get the status codes a PSB without them
gives (AC, AM, the GN that passes over a segment). A profile cannot widen its PSB; what a
PSB cannot express is refused when the server starts. Observe mode runs the whole PSB and
records the calls the profile would have refused.

Implemented in the network API (`oliviadb-server`, `oliviadb-agent-server`): the configuration names
a schema (`"schema"`) and an environment (`"environment": "production"` or `"staging"`).
Each caller is under the profile declared for its principal (or naming it in an
`identity`). On every operational-data call (path reads and listings, search, watches):

* the path must be granted: `get` for a node (or `get .../**` for anything under one),
  `list` or `range` for a listing (within the grant's `limit`), `search` for a search
  (within its token `budget`), `watch` for a watch (and what is under the watched path);
  otherwise 403. `fields(...)` keeps only the named fields of what the grant serves;
  `except Type/Path.field` takes a field out of every grant of the profile that reaches
  that type, whichever grant serves the call (deny wins: a field one grant hides is not
  shown by a listing, a watch or a change stream under another). `except` and `mask` cannot
  name a key part: it is in every path the profile shows, so neither would hide anything. A
  new or changed schema with one is refused, naming the field; a server still serves a
  deployed schema that has one, and warns;
* the consistency must be what the node can give: `strong` only on the leader, `follower
  max_lag d` only while the follower knows it is less than `d` behind (otherwise 503,
  retryable); `as_of` reads only when the profile says `as_of allowed` (otherwise 403). The
  IMS replica's agent server is a follower: `strong` is refused there, `follower max_lag`
  is served while the replica's measured lag (`docs/agent-data.md`, "Lag") is within it;
* the `quota` is counted per profile (429, retryable).

A profile in observe mode lets the call through and writes a record (`"observe": true`,
profile, purpose, principal, path, the reason it would have been refused) to the audit log.
A production server refuses to start with a profile in observe mode and gives a caller
without a profile no data; a staging server lets such a caller through and records each
call. Memory calls are outside profiles. `txn scope` bounds the records one transaction
writes (6.2). Native aggregates (`docs/network-api.md`, "Native aggregates") are written
through the network API in transactions whose records the scope bounds; writes need
`insert` (a grant ending with the type covers any key
of it), `update` (its `fields(...)` bound the fields changed, `except` fields cannot be
changed) or `delete` grants, and `rows` refuse a write that would leave a node the
profile does not admit.

### 6.1 Profile check

`oliviadb profile check FILE [--profile NAME]` gives every grant its plan: `key` (every key on
the path named), `key prefix` (a listing or subtree under named keys; a range `by` the
first key part), `index <name>` (a range by the first field of an index on the type, a
`lookup`), `key order, first n` (the aggregate's records with a limit), `text index`
(`search`), `change stream` (`watch`). A path that would read a whole aggregate or type
(a `*` key, every record without a limit, a range by another field) fails the check
unless the grant says `scan`. Exit code 2 when one fails.

### 6.2 Transactions

A transaction is all or none and serialisable, whatever records of the database it writes:
a transfer between two customers (debit an account of one, credit an account of the other,
an entry under each) is one transaction. The database is everything one server, one HA
pair or one cluster of the distributed engine holds for a tenant; where its records are
stored does not bound a transaction. The profile's `txn scope` says which records one
transaction of its caller may write (`Guard::txn`):

* **`txn scope aggregate`** (the default for a profile whose direct writes reach one aggregate, or that writes nothing; see below for the others): one aggregate record, the root and everything
  under it. A transaction that writes a second record (by an operation, a cascade or a
  reference rule) is refused with **403** (problem type `forbidden`), the detail naming both
  records; nothing is written.
* **No `txn scope` line, a `service` profile whose direct writes (`update`, `insert`, `delete`
  without `propose`) name more than one aggregate: `cross`**, as if the profile said
  `txn scope cross` (no `max`, no `on`). The profile that says `txn scope aggregate` keeps one
  aggregate record; agent and program profiles are not inferred. The inference is made when the
  schema text is read: a canonical form always carries the scope it has, so a stored schema is
  not changed by it. Formatting the schema writes the scope that applies. A server whose
  `cross_txn` is `false` keeps an inferred scope at `aggregate` and starts (an explicit `cross`
  still keeps it from starting).
* **`txn scope cross`**: any records the profile may write. Each operation is still checked
  by its own grants (path, `fields`, `except`, `rows`; deny wins), so a cross-record
  transaction writes nothing a single write of the profile could not. That holds for what
  the schema's rules write too: a node that an `on delete cascade` rule deletes is checked as
  a `delete` of its own path against the profile (under either scope), and the delete is
  refused with **403** (`forbidden`, member `target`: the path of that node) when the profile
  has no such grant; nothing is deleted. An `on delete restrict` or `keep` rule reads and
  writes no further node. **Rows hold for what a delete takes with it:** every node below the
  deleted one, and every node a cascade deletes with what is below that, must be one the
  profile's `rows` rules admit, as must the nodes above it. Otherwise the delete is refused
  with **403** (`forbidden`) and nothing is written; the answer says only that the record has
  dependents the profile may not delete, and has no `target`: it gives no name, path, type or
  number of them. A node that has expired (4.12) is absent and does not count. The server's
  own removals are not checked: expiry, also when an insert replaces an expired node, and
  erasure by an administrator. The same holds for a `move` with `rewrite_refs`: every
  referring record it rewrites must be admitted by `rows`, as it is and as it is left, else
  the whole move is refused with the same **403**. The check adds no limit: a delete
  is bounded by the bytes a transaction writes (`server-limits.md` 7).
  A refusal of a write, whatever its status, names a node (in its
  text or in `target`, `existing`, `cycle` or `conflicts`) only when the request named it or
  the caller may read it (a `get` grant and the `rows` rules of section 6): otherwise the node
  is written as "a node you may not read" and the member that held it is left out. The other
  members stay. Bounded by:
  * **`max N records`** (N at least 2): at most N aggregate records, counted as distinct
    (aggregate, root key) pairs and including the records cascades and reference rules
    write. Without `max`, the server's default bound (`server-limits.md` 7, 100 records).
    A transaction over the bound is refused with **413** (problem type `txn-too-large`),
    the detail naming the bound and the count; nothing is written.
  * **`on (A, B, ...)`**: the aggregates whose records may be written together. A
    transaction that writes more than one record, one of them of another aggregate, is
    refused with **403** (`forbidden`), the detail naming that record and the list. A
    transaction of one record is not bounded by `on`.
* **Who.** Services: `cross` with or without `max` and `on`. Agents: `cross` only for
  proposed writes (`propose update|insert|delete`, applied after simulation and a person's
  confirmation); `oliviadb schema check` refuses an agent profile that says `txn scope
  cross` and has a direct write grant, with a message that names `propose`. Programs
  (imported PSBs): `cross`, which is what a DL/I sync point does (it commits every record
  the program changed), without `max` or `on`.
* **The server.** Its limits (`server-limits.md` 7) apply to every transaction: the
  server's maximum bound on records, and the bytes a transaction writes (413
  `txn-too-large`). The operator's kill switch `"cross_txn": false` makes a server refuse to
  start with a schema in which a service or agent profile says `txn scope cross`, naming
  the profile; it never turns a granted transaction into a partial one.
* **Audit.** Every committed transaction that wrote more than one record writes a line to
  the audit log with the tenant, principal, profile, purpose, the records written and the
  commit version (`server-limits.md` 7).
* **Observe mode.** A transaction the profile's scope, `max` or `on` would refuse is let
  through and recorded with its records (section 6, observe mode); the server's limits are
  not relaxed by it.
* **Bounds of a transaction.** One tenant and the native aggregates of its database. DL/I
  databases keep DL/I's own sync points and are not written by `POST /v1/txn`. In the
  distributed engine (the core's `docs/multi-raft.md`, step 10) a transaction whose records
  are in several ranges commits with two-phase commit at one hybrid-logical-clock timestamp,
  with the same answers as on one server.

### 6.3 Proposals

An agent's `propose update|insert|delete` grants authorize no write. They let the agent
submit a **proposal**: a change set of inserts, updates and deletes (no `put`, no
`unchanged`), a reason and an optional expiry, which a person or service applies.

* **Rights.** Submitting needs at least one `propose` grant; each operation is checked against
  the propose grants only (a direct grant does not propose), with the same path, `fields` and
  `except` rules as a write, then against the profile's `txn scope` (one aggregate record
  unless `cross`; `max` and `on` as in 6.2; an agent with `cross` and a direct write grant is
  refused by the profile check). A profile says **`approve proposals of P1, P2`** to list,
  inspect, approve and reject the proposals of the agent profiles named; each must have a
  `propose` grant, and the statement is refused in an agent profile. Proposals are always
  enforced, also under a profile in observe mode.
* **Stored.** A proposal is a durable record of the database: id, author principal, the
  author's profile and user attributes (for `rows` rules), reason, creation time, expiry
  (default 7 days, at most 30), the operations, the records they touch and the **base
  version**: the version the change set was tried at. At submission the whole change set runs
  in a transaction that is then dropped, so a violated reference, unique key, limit or scope
  refuses it at once (the status of the write it would have been). Values of operations on
  an aggregate with a data subject are sealed under the subject's key. A twin named by
  position (`@n`, `path-keys.md`) is the node standing there at that moment, so submission
  replaces it by the twin's ordinal (`key~ordinal`) and stores that: the difference and the
  approval name the node the author meant whatever the twins do meanwhile (a position that
  holds no twin is refused with 404, as for a write).
* **Inspection.** The author and the approvers list and read a proposal; anyone else is told
  404. Each operation is shown as a difference against the record now, by the **viewer's**
  profile: its masks, `fields`, `except` and `rows` rules; an operation on a record the
  viewer's profile does not grant `get` for is shown as `hidden`, with its path for the
  author only. A field the viewer's profile shows masked is listed as changed whatever the
  proposed value is, so that the difference never tells whether a value equals the stored
  one. A changed field that the viewer's grant does not show (`fields`, `except`) is not
  named; the operation says how many there are, `hidden_changes`, so that it never reads as
  one that changes nothing. The records a proposal touches are listed to an approver only where its profile
  grants `get`. A pending proposal also says whether it applies now.
  Proposals follow the row rules of the user (6.5): a proposal that touches a node the
  caller's profile rows do not admit, or whose ancestor they do not admit, is not listed, and
  reading, withdrawing, approving or rejecting it answers as for one that does not exist
  (404). The nodes are judged as they stand now; an insert not yet made by the fields it
  would write; a record that is gone cannot be judged and
  admits only a caller with the user attributes the proposal was submitted with, or a profile
  without rows.
* **Decision.** *Approve*, by a profile that approves the author's profile, applies the
  operations in order as one transaction under the author's profile with its propose grants
  taken as direct ones, with the author's stored attributes, and the profile's scope and
  bounds. Every node an update or delete names must be unchanged since the base version (a
  node inserted earlier by the same proposal excepted): otherwise nothing is written and the
  proposal becomes `stale` (409 `proposal-stale`, the detail naming the record). Failures that
  say the data no longer fits (404, 409, 410, 412) make it stale; refusals by grants or bounds
  (403, 413) leave it pending. The status change commits in the transaction that applies the
  change set, so two approvals of one proposal apply it once (409 `proposal-decided`).
  *Reject* needs a reason. The author may *withdraw*. An expired proposal cannot be approved
  (409 `proposal-expired`). Final statuses: `approved`, `rejected`, `stale`, `expired`,
  `withdrawn`, `erased`.
* **Erasure.** Erasing a data subject closes its pending proposals (`erased`, operations
  dropped); values in decided proposals become unreadable with the subject's key. In every
  proposal that names the subject, decided ones included, the subject's records, the paths
  of its operations and the reason, decision and error texts are removed.
* **Audit.** `proposal.submit`, `proposal.approve` (with the commit version), `proposal.reject`,
  `proposal.withdraw`, `proposal.stale`, `proposal.erase`: tenant, principal, profile,
  proposal id, author, author's profile, reason, records; never values.
* **Routes.** `POST /v1/proposals`, `GET /v1/proposals`, `GET /v1/proposals/{id}`,
  `POST /v1/proposals/{id}/approve|reject|withdraw` (`oliviadb-api.openapi.json`); native
  protocol route `0x08`; MCP tools `proposal_*`, the approval tools offered only to
  approvers, never to an agent.

### 6.4 Idempotency keys

A profile that declares `idempotency keep <duration>` (a duration such as `7d`; canonical JSON member
`idempotency`) lets its writes carry an idempotency key: `"idempotency_key"`, a string of 1 to 255
characters without control characters, in the body of `POST /v1/txn` (and of the same request over the
native protocol). The key may instead be sent as the HTTP header `Idempotency-Key`, or in the native
protocol as the request parameter `idempotency-key`; a header or parameter that names another key than
the body is refused (422). A request with a key under a profile that does not declare it is refused (422).
The single-node writes (`POST`, `PUT`, `PATCH`, `DELETE` of `/v1/aggregates/...`, the native WRITE) take
the key as the header or the parameter, with the same storage, answer (`replayed`, `values` when
`returning` is set) and 409 conflict behaviour as `POST /v1/txn`. A route that cannot honour
idempotency keys refuses `Idempotency-Key` (and the native parameter `idempotency-key`) with 400
naming the header, never silently ignores it. The MCP tool `aggregate_txn` takes the member
`idempotency_key`. The SQL projection of schema data is read only and takes no key.

* **Scope.** A key is scoped by tenant, principal and profile: the same text from another caller is
  another key.
* **First request.** The server runs the transaction and, in the same transaction, stores under the
  key a hash of the request and its `results`, until the duration has passed. The answer has
  `"replayed": false`. The record is data like the writes: a restart, a failover to a standby, a backup
  and a restore keep or lose it together with them.
* **Repeat.** A request with the same key and the same hash (the same operations and values, in the
  same order) within the duration answers `{"results": <the stored results>, "version": <the version
  the first request committed at>, "replayed": true}` and writes nothing. The results are those of the
  first request (the values it produced), not the state now. The server writes the commit version into
  the key's record right after the commit; a replay that finds the record without it (the server
  stopped between the two) answers the version the repeat read.
  The profile's grants are checked again. A caller without the read scope is answered from a stored
  result only the values its own request gave (the fields it wrote, not the ones it added to); a lookup
  answers it each operation and its counts, without paths or values (a result that has values has an
  empty `values`). A request that named nodes by their type (4.18) is matched as
  the caller wrote it, and uses the paths the first request found, so it also replays when the request
  itself deleted or moved the node. A record written by an earlier version of the server still matches.
* **Confirmed before answered.** A replay says the writes are done, so it is answered only when they are
  durable (synced and, with a standby that must confirm, confirmed by it). A repeat of a request whose
  answer was 504 `outcome-unknown` is 504 again until they are.
* **Different request.** The same key with another request, within the duration: 409
  `idempotency-conflict`, nothing written.
* **Failure.** A request that is refused or fails stores nothing: the key is free for the retry. A
  request whose outcome the client does not know (a 504) is resent with the same key: if the first
  committed, the answer is the replay; if not, the transaction runs.
* **Concurrent requests.** Two requests with one key at the same time are two transactions that
  write the same key's record: they conflict, one is retried by the server, and the one that commits
  second finds the record and replays.
* **Asking for a key.** `POST /v1/txn` with `{"idempotency_key": <key>, "lookup": true}` and no `ops`
  writes nothing and answers: the stored result in the replay form (`results`, `version`,
  `"replayed": true`) when there is one; else 409 `in-progress` (retryable) while a request with the key
  is running; else 404 `not-found` (no request with the key has committed within the duration, so
  sending it is safe). The values of a stored result are answered only if the profile may still perform
  that operation on that path (403). Capability `txn.idempotency-lookup`.
* **After the duration** the key is free: the next request with it runs as a first request. A stored
  result that has expired is overwritten when its key is used again, and maintenance deletes
  expired ones.
* **Data subjects.** Results of a transaction that read or wrote a data subject's records are
  stored, with the request's hash, sealed under that subject's key. A record is written in the same
  transaction as the writes, so it is proof that they committed. After the subject is erased a repeat
  still answers 200 and is not run again: `"replayed": true`, `"erased": true`, `"results_omitted": true`,
  the commit `version`, and `results` without their `value` and `values` members (operations and paths
  stay). The request's hash is gone with the subject's key, so the answer says `"request_compared": false`;
  a request whose operations or paths differ is still 409 `idempotency-conflict`. Answers stored in clear
  by 0.6.8 and before lose their values and hashes at the first erasure and answer the same way; they are
  compared by the number of operations only. `lookup` answers the same way (it has no request, so no
  `request_compared`), and a replay or lookup of a result that was erased never runs the request again.
* **Transaction handles.** A server with the capability `txn.id` can also say what became of a write
  whose caller keeps no idempotency key (`native-protocol.md` 4.15). A request carries one or the
  other, never both. It is optional, and no released server offers it.

### 6.5 Rows that follow a reference

`rows <type path> via <field>` (canonical JSON `{"on": <type path>, "via": <field>}`) names a `ref`
field of the type. A node of the type is visible to the caller when the node the field names is
visible to it: the node exists, the profile's `rows` rules for its type admit it (a `via` rule of
that type is followed in turn, to a depth of 8; a loop is not visible), and the rules for its
ancestors admit them. A node whose field is absent or empty is not visible. The rule hides nodes as
a condition on the node's own fields does (a read is 404, a listing and a query leave it out), and a
write whose result the rule does not admit is refused (403), so a node cannot be inserted or changed
into a state the caller cannot see. A written reference to a node that the rules hide is answered
as a reference to a node that does not exist (422), here as under any `rows` rule, so that the answer
does not tell whether the node is there. The profile must have a `rows` rule for the referenced type
(else the declaration is refused). `profile check` warns when a grant is on an aggregate that has a
`ref` field to an aggregate with a `rows` rule of the profile and the grant's aggregate has no `rows`
rule. A listing index cannot hold the result of a `via` rule: reads under it read the nodes.

### 6.6 Erasure through a reference

A `ref` field of a child type may end with `placement`. It declares that the child places the referenced
record in its own hierarchy: the schema then has the reverse index
`index <Aggregate>_<Child>_<field> on <Aggregate>/<Child>(<field>)` (the type path with `/` written as `_`,
then the field name), as if it had been declared by hand, and its canonical form (`fmt`) writes that index and
not the word `placement`. `placement` is refused on a field that is not a `ref`, on a field of an aggregate
itself (a root has no hierarchy to place into), and when an index of the generated name is also declared. It
changes no stored data and no layout.

A `ref` field may say `on erase keep|cascade` after `on delete` (either order). It applies when the
data subject of the target's aggregate is erased (the aggregate declares `subject`): with `cascade`
the nodes that refer to a node of the erased tree through this field are erased with it, and, by
the same rule, the nodes that refer to those; with `keep` (the default) the referring node stays and
its reference names a node that is gone. Erasure is not stopped by `on delete restrict`: that rule
applies to ordinary deletes only. The target aggregate of an `on erase cascade` reference must declare
`subject` or be itself reached by an `on erase cascade` reference, else the schema is refused. The
canonical form writes `on_erase` only for `cascade`, so that the form of a schema without the clause
does not change. Changing the rule is not a breaking change (stored nodes do not carry it).

`on erase seal` (sealing the referring node's personal fields with the subject's key instead of erasing
the node) is not part of the language: a schema that writes it is refused with an error that says
so, because no key per referring record exists to seal with. The erase answer counts the
referring nodes in `nodes_deleted`.

## 7. The language

The full example is `spec/schema/examples/bank.olv`. Text is UTF-8; `//` starts a comment
to the end of the line; names are letters, digits and `_ # @ $ -` (not first), or any text
in backquotes. Keywords are lowercase and only special where the grammar expects them.
`database` and `psb` are accepted for `aggregate` and `profile`.

```text
file       = [ "schema" name "version" int ] { aggregate | index | profile | view }
view       = "view" name "{" "from" typepath { name "=" { "../" } name [ "," ] } "}"   // 4.19
aggregate  = "aggregate" name [ "root" name ] "{" { aggstmt | nodestmt } "}"
aggstmt    = "key" keypart { "," keypart } [ "duplicate" ] [ "format" ("1"|"2") ]
           | "ordered"                                  // an unkeyed root
           | "placement" "hash" "(" names ")" "buckets" int
           | "partition" "by" "range" "(" names ")"
           | "residency" name | "history" duration | "subject" name
           | "ims" "aggregate" json
nodestmt   = field | variant | child | ref | "tier" name "after" duration
           | "removed" name                                           // 4.22
           | "expires" ( "at" name | duration "after" name )
           | "owned" string                              // a child type only
           | "check" name ":" expr                       // 4.13
           | "code" int | "group" name | "ims" json
           | "listing" "index" [ "include" "(" names ")" ]
field      = [ int ] name ":" type { "optional" | "acyclic" | "backfill" string | "pii" [ "(" name ")" ] | string
                                 | "renamed" "from" name                           // 4.22
                                 | "description" string | "ims" json }
                                                    // a backfill is the value's text form: "0", "12.50", "2000-01-01", "false", an enum member's name
keypart    = name ":" type [ "desc" ]
type       = "string(" int [ "chars" ] [ "," collation ] ")" | "bytes(" int ")" | int8..int64
           | uint8..uint64 | "decimal(" int [ "," int ] ")" | "date" | "timestamp"
           | "bool" | "float64" | "text"
           | "enum" "{" name "=" string [ string ] { "," ... } "}"
           | "ref" refpath [ "on" "delete" ("restrict"|"cascade"|"keep") ]
                         [ "on" "erase" ("keep"|"cascade") ] [ "placement" ]
variant    = "variant" "on" name "{" { case { "," case } "{" { field } "}" } "}"
case       = name /* an enum member */ | string /* a stored value */
child      = "child" name [ "[" keypart { "," keypart } "]" ]
             [ "unique" | "duplicate" | "ordered" ] [ "format" ("1"|"2") ]
             "{" { nodestmt } "}"
ref        = "ref" name "->" refpath [ "on" "delete" word ] [ "ims" json ]
index      = "index" name "on" typepath "(" ipart [ "desc" ] { "," ... } ")"
ipart      = name | ("lower"|"upper"|"trim"|"date"|"year"|"month"|"day") "(" name ")" | "prefix" "(" name "," int ")"
             [ "where" name ( "=" | "!=" ) literal | "where" name "in" "(" literal { "," literal } ")"
                       | "where" name "is" "present" ]
             [ "unique" ] [ "async" ] [ "ims" json ]
profile    = "profile" name "for" ("service"|"agent"|"program") string "{" { pstmt } "}"
pstmt      = "identity" name name string | "mode" ("enforce"|"observe")
           | "consistency" ( "strong" | "follower" [ "max_lag" duration ] )
             [ "," "as_of" "allowed" ]
           | "txn" "scope" ( "aggregate" | "cross" [ "max" int "records" ]
                                         [ "on" "(" names ")" ] )
           | "purpose" string
           | "rows" typepath ( "all" | "where" name ("="|"!="|"in") values )
           | "mask" typepath "." name ( "redact" | "token" | "partial(" int [ "," "fixed" ] ")" )
           | "pii" "masked" [ "on" names ]
           | "approve" "proposals" "of" name { "," name }
           | "quota" int "calls" "/" ("s"|"min"|"h") | "ims" json
           | [ "propose" ] verb grantpath { "fields(" names ")" | "except" fieldref { "," fieldref }
                                           | "by" name | "limit" int
                                           | "budget" int "tokens" | "scan" }
           | "lookup" name "->" name
grantpath  = name { "/" ( "{" name "}" | "*" | name ) } [ "/**" ]
values     = value | "(" value { "," value } ")"        value = string | "$user." name
duration   = int ( "ms" | "s" | "min" | "h" | "d" | "w" | "y" )
```

A `mask` replaces the field's value in what the profile shows: `redact` by `[masked]`, `token` by
a keyed pseudonym, `partial(n)` by the last n characters of the value (characters, not bytes)
with one `*` for each earlier character, `partial(n, fixed)` by `***` and the last n characters
whatever the value's length, so that the length is not shown. A value of n characters or fewer
is shown whole by both `partial` forms. In the JSON form a mask is `{on, field, how:"redact"
|"token"|"partial", keep?:int, fixed?:bool}`, `fixed` only with `partial`.

Defaults: a root `key` is unique; a keyed child that says neither `unique` nor `duplicate` is `unique` (before 0.6.0 it had duplicates); an
unkeyed type is `ordered`; key format 2 unless `format 1` (raw bytes, the DL/I format:
one part of type `bytes(n)`); consistency `strong`; `txn scope aggregate` (`cross` for a service profile with no line that writes several aggregates; `cross` without
`max`: the server's default bound); `mode enforce`. A grant path alternates keys and types after the aggregate (the root's key
first): `Customer/{id}/Account` lists a customer's accounts, `Customer/{id}/Account/{n}`
names one. The `ims` members carry an imported definition's own attributes as JSON.

Errors name the line and column: syntax errors where the text stops making sense, the
checks (names resolve, field numbers unique, keys well formed, grants name real paths and
fields) at the declaration they are about. The formatter (`oliviadb schema fmt`) writes one
layout; parsing its output gives the same IR.

## 8. Round-trip test

The importer is correct only if nothing is lost or invented on the way. The round trip is
tested on a corpus of definitions that is not published with the specification (63 DBDs and
37 PSBs in 19 libraries); item 3 compares the `Dbd` and `Psb` values, not regenerated DBDGEN
text:

1. For every DBD and PSB of the corpus: DBDGEN/PSBGEN → IR → `.olv` text → IR gives the
   same canonical JSON.
2. DBDGEN → IR → `oliviadb_core::schema::Schema` equals the schema the current importer
   builds (codes, bucket and key lengths, twin rules), and a database loaded under either
   has identical keys.
3. IR → DBDGEN-shaped text → the current DBD parser gives the same `Dbd`.
4. Call scripts run on stores whose schemas were built through the IR print, step by step,
   the same lines as on definitions read from the sources. `System::load_library_through_ir`
   imports a library into the IR, writes it as `.olv` text, reads it back and defines the
   databases and programs from that (`System::define_schema`: `to_dbd`, `to_psb`, each
   store's tree schema from `core_schema` of its aggregate).

## 9. Open

* Names: `aggregate`/`profile` (decided) are shown with DBD/PSB everywhere; the language
  and the CLI accept `database`/`psb` as synonyms.
* A table-level layout dictionary (section 4.4).
* Layout of OCCURS DEPENDING ON and variable-length segments with several layouts.
* Generating DBDGEN and PSBGEN text from the IR (round trip item 3 compares the parsed
  values instead).
* In the DL/I call path: `get`/`list` taken from some segments of a PCB only, field
  sensitivity narrower than the SENFLDs, profiles that would remove a PCB, and rows or
  masks for programs are refused at start.
* Optional fields: an index entry for an absent value (the intended rule is PostgreSQL's
  `NULLS LAST` ascending; today a node without a value has no entry); `optional` on a field
  of a variant case.
* Cedar or another policy language as an alternative input for complex `rows` predicates.
* Partial indexes: a query is not answered from a partial index unless it names the index
  (implication of the condition by a `where` is not decided); the NULLVAL and EXTRTN
  suppression of an imported IMS secondary index stays in its `ims` member and is not turned
  into a `where`.
* Native aggregates (`docs/network-api.md`): `ref` statements without a field,
  `placement`/`partition`/`residency`/`tier` acted on (one node keeps key order), `range ... by` bounds other than a key prefix, history kept per aggregate (the
  tree keeps the longest window for all).
* Generated clients: a method per node type
  under a `get .../**` grant (only the tree is generated).
