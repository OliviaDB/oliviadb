<!-- SPDX-License-Identifier: Apache-2.0 -->
# The schema language

A schema is one text file, by convention `NAME.olv`. It says what your data is (aggregates,
their record types, keys and fields), how it is found (indexes) and who may do what with it
(profiles). This page shows every construct you can write, each with an example and what it
means. The normative definition, with the grammar and the intermediate representation, is the
specification [Schemas, access profiles and the layout registry](spec/schema.md); where this
page and the specification differ, the specification wins.

Every example on this page is a complete schema file that passes `oliviadb schema check` (and
`oliviadb profile check` when it has profiles); the documentation's test suite runs them. The
examples shown as invalid are checked to fail with the error shown.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/schema-parts.svg"

<figcaption>The parts of a schema file and what each becomes in the database</figcaption>
</figure>

Commands that read schema files:

| Command | Does |
|---|---|
| `oliviadb schema check FILE...` | parses and validates; errors name the line and column |
| `oliviadb profile check FILE [--profile NAME]` | gives each grant of each profile its access plan; fails (exit code 2) when a grant would scan without saying `scan` |
| `oliviadb schema fmt FILE [--write]` | writes the file in the one canonical layout |
| `oliviadb schema json FILE` | prints the schema's canonical JSON (the intermediate representation) |
| `oliviadb schema plan NEW --against OLD` | compares two versions and refuses breaking changes ([below](#changing-a-schema)) |

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, write an OliviaDB schema for our domain in schema/app.olv
    (the tables in db/schema.sql show what we store; the transactions in src/ show what changes
    together), with one profile per service that grants only what it uses. Run
    oliviadb schema check and oliviadb profile check, and explain each aggregate's boundary.
    ```

## The file

<!-- test: schema-language/01-file.olv -->
```text
// A schema file starts with its name and version.
schema library version 1

aggregate Book {          // a comment runs to the end of the line
  key isbn: string(13)
  1 title: string(200)
}
```

* **`schema NAME version N`** comes first. `N` is a whole number; each new version of the
  file you deploy takes a higher one. `oliviadb schema check` refuses a file without this
  line.
* **Comments** start with `//` and run to the end of the line.
* **Names** (of aggregates, types, fields, indexes, profiles) are ASCII letters, digits and
  `_ # @ $`, starting with a letter or one of those four signs, and may have a `-` between two
  of their characters (`teller-ui`); any other text can be a name when written in backquotes,
  `` `like this` ``.
* **Keywords** are lowercase and mean something only where the grammar expects them.
* After the first line come `aggregate`, `index` and `profile` declarations, in any order.
  `database` may be written for `aggregate` and `psb` for `profile` (their IMS names).
* The text is UTF-8. Spaces and line breaks are free; `oliviadb schema fmt` lays a file out
  one way.

## Aggregates and keys

An **aggregate** is a tree of record types (IMS: a DBD). Its root type has the aggregate's
name, unless `root NAME` names it otherwise. A root record and everything under it is an
*aggregate record*: one customer and its accounts, stored as one contiguous range of keys
([how OliviaDB stores data](concepts.md)).

<!-- test: schema-language/02-keys.olv -->
```text
schema keys version 1

// One key part: no two customers have the same id.
aggregate Customer {
  key id: string(12)
  1 name: string(80)
}

// Two key parts, the second newest first; duplicates allowed.
aggregate Ledger {
  key branch: string(4), day: date desc duplicate
  1 total: decimal(18,2)
}

// The root type named apart from the aggregate; no key: records keep their order.
aggregate Journal root Entry {
  ordered
  1 line: text
}
```

* **`key NAME: TYPE`** is the root's key; several parts are separated by commas and written
  on one `key` line. Records sort by the first part, then the second, and so on.
* **`desc`** after a part sorts that part in descending order (newest first for a date or a
  timestamp).
* A root key is **unique** unless the line ends with **`duplicate`**.
* **`ordered`** instead of a key: records have no key and keep the order they were inserted
  in.
* **`format 1`** after the key (`key k: bytes(8) format 1`) keeps the key as raw bytes, the
  format of DL/I databases: one ascending part of type `bytes(n)`. Imported DBDs use it;
  declared aggregates use the typed format 2, the default. The network API's native aggregates
  serve format 2 only.

A key part is not a field: it has no number, it is part of the record's place in the tree,
and it cannot change by a schema change.

## Fields

<!-- test: schema-language/03-fields.olv -->
```text
schema people version 1

aggregate Person {
  key id: string(12)
  1 name:    string(80)   pii(name)            "Full name"
  2 email:   string(120)  pii   description "Where receipts go"
  3 country: string(2)
  5 joined:  date                              // 4 was removed in an earlier version
}
```

A field is **`NUMBER NAME: TYPE`**, followed by any of:

* **`pii`** or **`pii(CLASS)`**: the field holds personal data, of class `CLASS` (any name you
  choose; `pii` alone is the class `personal`). Profiles mask personal data with
  `pii masked`, and an aggregate with a [`subject`](#data-protection-history-and-storage)
  seals it per data subject.
* **`"TEXT"`**: a label, a short human name for the field.
* **`description "TEXT"`**: a longer description.

Labels and descriptions are kept in the schema (`oliviadb schema json` shows them) for people
and tools; they change nothing in how data is stored or who may read it.

**Field numbers.** The number is the field's identity, as a tag is in Protocol Buffers: a
record stores each value under its field's number, never under its name or its position in the
file. Numbers start at 1, are unique within one record type (each type numbers its own
fields), need not be contiguous, and need not be in order. Renaming a field keeps its number
and its data; a new field takes a number no field of the type has had; a number is never given
to another field of a different type ([changing a schema](#changing-a-schema),
[field numbers](schemas.md#field-numbers)).

<!-- test: schema-language/04-duplicate-number.bad.olv -->
```text
schema people version 1

aggregate Person {
  key id: string(12)
  1 name:  string(80)
  1 email: string(120)
}
```

is refused:

<!-- test: schema-language/04-duplicate-number.bad.err -->
```text
Person: field number 1 used twice
```

## Types

<!-- test: schema-language/05-types.olv -->
```text
schema types version 1

aggregate Sample {
  key id: string(12)
  1  name:     string(40)
  2  code:     string(8, ebcdic(37))
  3  notes:    text
  4  small:    int8
  5  count:    int32
  6  big:      int64
  7  flags:    uint16
  8  amount:   decimal(18,2)
  9  whole:    decimal(9)
  10 born:     date
  11 seen:     timestamp
  12 active:   bool
  13 ratio:    float64
  14 raw:      bytes(16)
  15 status:   enum { open = "O" "Open", closed = "C" "Closed" }
  16 owner:    ref Owner on delete keep
}

aggregate Owner {
  key id: string(12)
  1 name: string(40)
}
```

| Type | Holds |
|---|---|
| `string(n)` | text of at most `n` bytes in UTF-8, stored in a fixed width of `n` bytes |
| `string(n, COLLATION)` | the same, with a collation that orders it where it is a key part (`ebcdic(37)`: EBCDIC code page 37 order, as imported DL/I databases sort) |
| `text` | text of any length |
| `int8`, `int16`, `int32`, `int64` | signed whole numbers of that many bits |
| `uint8`, `uint16`, `uint32`, `uint64` | unsigned whole numbers of that many bits |
| `decimal(p,s)` | an exact decimal number of `p` digits (1 to 63), `s` of them after the point (`s` at most `p`); `decimal(p)` has no fraction |
| `date` | a calendar date |
| `timestamp` | a point in time |
| `bool` | `true` or `false` |
| `float64` | a binary floating-point number (IEEE 754 double) |
| `bytes(n)` | exactly `n` bytes |
| `enum { NAME = "STORED" ["LABEL"], ... }` | one of a fixed set of members: `NAME` is what programs and profiles say, `"STORED"` what is stored, the optional `"LABEL"` a human name (IMS: COBOL 88-level condition names) |
| `ref PATH [on delete RULE]` | a reference to a record of the type `PATH` names ([references](#references)) |

These are logical types: what a value is. How a value is laid out in bytes (packed decimal,
EBCDIC, an offset in a copybook record) belongs to a layout, which the server keeps per type
and version ([layouts](spec/schema.md#41-layout)).

An `enum` may gain members in a later version (**widening**). A record written before a field existed reads that field as its type's default:
empty text, zero, `false`, the first member of an `enum`.

## Child types

<!-- test: schema-language/06-children.olv -->
```text
schema bank version 1

aggregate Customer {
  key id: string(12)
  1 name: string(80)

  child Account [number: string(20)] unique {
    1 currency: string(3)

    child Txn [posted: timestamp desc, seq: int32] {
      1 amount: decimal(18,2)
    }
  }

  child Address [kind: string(1)] duplicate {
    1 line: string(80)
  }

  child Note ordered {
    1 text: text
  }
}
```

**`child NAME [KEY PARTS] [unique | duplicate] { ... }`** declares a record type under the
enclosing one (IMS: a segment with `PARENT=`). Its body takes the same statements as the
root's: fields, further children, variants, references.

* The key is in square brackets, parts separated by commas, each `NAME: TYPE` with an optional
  `desc`. A child's key orders and identifies it among the children of one parent: two
  accounts of different customers may have the same number.
* **`unique`**: no two children of one parent have the same key. Without it a keyed child
  allows **duplicates** (`duplicate` says so explicitly).
* **`ordered`**, with no key: the children keep the order they were inserted in (IMS: no
  sequence field).
* A keyed child cannot be `ordered`, and `unique` or `duplicate` need a key.

<!-- test: schema-language/07-unique-without-key.bad.olv -->
```text
schema bank version 1

aggregate Customer {
  key id: string(12)
  child Note unique {
    1 text: text
  }
}
```

is refused:

<!-- test: schema-language/07-unique-without-key.bad.err -->
```text
Note: unique or duplicate needs a key [name: type]
```

## References

<!-- test: schema-language/08-refs.olv -->
```text
schema bank version 1

aggregate Customer {
  key id: string(12)
  1 home: ref Branch on delete restrict

  child Account [number: string(20)] unique {
    1 currency: string(3)
  }

  child Card [pan: string(19)] unique {
    1 account: ref ../Account on delete cascade
  }
}

aggregate Branch {
  key code: string(4)
  1 name: string(40)
}
```

A **`ref`** field holds the key of another record.

* The path names the target type: an aggregate (`Branch`), a type within one
  (`Customer/Account`), or a path relative to the field's record: each `../` goes up one level
  (`ref ../Account` on a card: up to the customer, then one of its accounts).
* **`on delete`** says what happens to the referring record when the target is deleted:
  **`restrict`** (the default) refuses the delete while a reference to it exists,
  **`cascade`** deletes the referring records with it, **`keep`** keeps them with a reference
  to nothing (IMS: the logical delete rules).

A **relationship without a field**, `ref NAME -> PATH [on delete RULE]`, written as a statement
in a type's body, is what imported DBDs' logical relationships become; the network API does not
serve native aggregates with such statements yet ([network API](network-api.md#native-aggregates)).

## Variants

<!-- test: schema-language/09-variants.olv -->
```text
schema party version 1

aggregate Party {
  key id: string(12)
  1 name: string(80)
  2 kind: enum { person = "P", company = "C", trust = "T" }
  variant on kind {
    person         { 3 birth_date: date pii }
    company, trust { 4 reg_no: string(20)  5 country: string(2) }
    "X"            { 6 legacy: bytes(40) }
  }
}
```

**`variant on FIELD { CASES }`** declares fields that exist only for some values of another
field, the discriminator (IMS: a `REDEFINES` in a copybook, with the condition that selects it
written down instead of guessed). The discriminator is a field declared before the `variant`.
Each case lists the values it applies to, separated by commas: members of the discriminator's
`enum`, or stored values in quotes. Then, in braces, its fields, written one after the other
without commas. Field numbers are shared with the type's other fields. A value belongs to one
case only.

## Indexes

<!-- test: schema-language/10-indexes.olv -->
```text
schema shop version 1

aggregate Customer {
  key id: string(12)
  1 name:  string(80)
  2 email: string(120)

  child Order [placed: timestamp desc, seq: int32] {
    1 total:  decimal(18,2)
    2 status: enum { open = "O", paid = "P" }
  }
}

index customer_by_email on Customer(email) unique
index order_by_status   on Customer/Order(status, placed desc) async
```

**`index NAME on TYPE-PATH(FIELD [desc], ...) [unique] [async]`** (IMS: a secondary index,
`LCHILD` and `XDFLD`).

* `TYPE-PATH` is the type the index finds (`Customer`, `Customer/Order`); the parts are its
  fields or key parts, or fields of a type under it, each ascending or `desc`.
* **`unique`**: no two indexed records have the same values.
* **`async`**: the index is brought up to date after each transaction commits instead of in
  it; reads through it may lag the data. Without `async` it changes in the same transaction
  as the record. The uniqueness of an `async unique` index is not checked yet
  ([specification, open items](spec/schema.md#9-open)).
* A profile uses an index with a [`lookup`](#grants) grant.

For nearest-neighbor search, `index NAME vector on TYPE-PATH(FIELD, ...) [using MODEL]`
declares a separate, asynchronous [vector index](vector-search.md). Its parts are
text or string fields of that type. Write `FIELD pii` in the parts only to explicitly
allow embedding a field marked personal data. A caller searches through the index with a
`search` grant on the aggregate and `get` grants on the records, not a `lookup` grant.

A type that is listed far more than it is read whole may also keep a **listing index**, a
copy of its keys with no subtrees between them: `listing index` in the type's body, with
`include (FIELD, ...)` for fields a listing shows ([listing
indexes](spec/schema.md#48-listing-indexes)).

## Data protection, history and storage

<!-- test: schema-language/11-aggregate-options.olv -->
```text
schema bank version 1

aggregate Customer {
  key id: string(12)
  subject id                              // personal data sealed per customer
  history 7y                              // versions kept for seven years
  residency eu
  placement hash(id) buckets 4096
  partition by range(id)
  listing index include (name)

  1 name:   string(80)  pii(name)
  2 tax_id: string(12)  pii(tax_id)

  child Txn [posted: timestamp desc, seq: int32] {
    1 amount: decimal(18,2)
    tier cold after 400d
  }
}
```

Statements of the aggregate (at the top level of its body):

| Statement | Means | Today |
|---|---|---|
| `subject KEY` | each aggregate record is one data subject's: its data is sealed under a key of its own, and erasing the subject destroys that key | acted on (the root's one-part unique key; [data subjects](network-api.md#native-aggregates)) |
| `history DURATION` | how long old versions are kept, for reads as of a past version and the change stream | acted on: the server keeps the longest `history` of the aggregates it serves, at least a day |
| `residency NAME` | where the aggregate's data must live (a label, such as a jurisdiction) | recorded, not acted on yet |
| `placement hash(KEYS) buckets N` | spread root records over `N` buckets by a hash of these root key parts (IMS: an HDAM randomizer) | accepted; on one node or an HA pair records stay in key order |
| `partition by range(KEYS)` | divide the aggregate into ranges of these root key parts (IMS: HALDB partitions) | as `placement` |

Statements of any type (in its body):

| Statement | Means | Today |
|---|---|---|
| `tier NAME after DURATION` | records of this type older than the duration move to a storage tier (`cold`) | recorded, not acted on yet |
| `listing index [include (FIELDS)]` | [above](#indexes) | |
| `code N` | the type's code in stored keys (0 to 65535) | set by the server when the type is first deployed; written only to keep the code of an imported type |

Durations are a whole number and a unit: `ms`, `s`, `min`, `h`, `d`, `w`, `y` (`400d`, `7y`).

`ims { ... }` statements (on aggregates, types, fields, references and indexes, and
`ims aggregate { ... }`) carry the attributes of an imported IMS definition as JSON, so that it
exports back unchanged; you do not write them by hand.

## Profiles

A **profile** says what one service, AI agent or program may do (IMS: a PSB). Everything a
profile does not grant is refused (HTTP 403).

<!-- test: schema-language/12-profiles.olv -->
```text
schema shop version 1

aggregate Customer {
  key id: string(12)
  1 name:   string(80)  pii(name)
  2 tax_id: string(12)  pii(tax_id)
  3 region: string(4)

  child Order [placed: timestamp desc, seq: int32] {
    1 total: decimal(18,2)
    2 note:  text
  }
}

index customer_by_name on Customer(name)

profile support for service "support-ui" {
  identity oidc client "support-ui"
  consistency follower max_lag 2s, as_of allowed
  txn scope aggregate
  purpose "customer support"
  quota 100 calls/s

  rows Customer where region in ($user.regions, "EU")
  mask Customer.tax_id partial(4)

  get    Customer/{id}                  fields(name, region)
  get    Customer/{id}/**               except Customer/Order.note
  list   Customer                       limit 50
  range  Customer/{id}/Order by placed limit 100
  insert Customer/{id}/Order
  update Customer/{id}                  fields(region)
  delete Customer/{id}/Order/{p}
  lookup customer_by_name -> Customer
  watch  Customer/*/Order
}

profile kyc for agent "kyc-agent" {
  mode observe
  pii masked
  search Customer by text budget 2000 tokens
  propose update Customer/{id} fields(region)
  list   Customer/*/Order scan
}
```

**`profile NAME for service|agent|program "ID" { ... }`**: the principal the profile is for, a
service, an AI agent, or a program (a DL/I program, whose imported PSB is a profile). The body
holds settings and grants.

### Settings

| Statement | Means | Default |
|---|---|---|
| `identity KIND ATTRIBUTE "VALUE"` | a caller proving this identity is under the profile (`identity oidc client "support-ui"`); several may be given | the principal named in the header |
| `mode enforce` \| `mode observe` | `observe` lets refused calls through and records each in the audit log, for trying a profile out; a production server refuses to start with a profile in observe mode | `enforce` |
| `consistency strong` | reads see every committed write: served by the primary only | `strong` |
| `consistency follower [max_lag DURATION]` | reads may come from a follower, while it is less than `max_lag` behind (else 503, retryable) | |
| `..., as_of allowed` | after either consistency: reads as of a past version are allowed (else 403) | not allowed |
| `txn scope aggregate` | a transaction writes within one aggregate record | `aggregate` |
| `txn scope cross [max N records] [on (A, B, ...)]` | a transaction writes any records the profile may write, all or none: at most `N` records (else 413; without `max` the server's bound, 16 by default), of the aggregates `on` names. Services may say it; agents only with `propose` grants; imported PSBs say it without `max` and `on` (a DL/I sync point commits every record the program changed). The server's `"cross_txn": false` refuses such service and agent profiles at start | |
| `purpose "TEXT"` | why the principal reads the data, written to the audit log | |
| `quota N calls/s\|min\|h` | calls allowed per second, minute or hour; more are answered 429 (retryable) | none |
| `rows TYPE-PATH where FIELD = \| != \| in VALUES` | only records whose field matches are visible (and what is under them); a write that would leave a record the profile cannot see is refused. Values are strings or `$user.ATTRIBUTE`, taken from the caller's credentials; several in parentheses | every record |
| `rows TYPE-PATH all` | every record of the type, said explicitly | |
| `mask TYPE-PATH.FIELD redact\|token\|partial(N)\|partial(N, fixed)` | the field's value is replaced: `redact` hides it, `token` replaces it with a token, `partial(N)` shows only the last `N` characters, `partial(N, fixed)` the same after a fixed `***` (below) | |
| `pii masked [on AGGREGATE, ...]` | every `pii` field is masked, of the aggregates named or of all | |
| `approve proposals of PROFILE, ...` | the profile may list, inspect, approve and reject the [proposals](proposals.md) of the agent profiles named (each must have `propose` grants). A service or program profile only: an agent does not approve | none |

**What `partial(N)` shows.** The last `N` characters of the value, each earlier character
replaced by one `*`: with `partial(4)`, `Ada Lovelace` is shown as `********lace` and a card
number as `************1111`. A value of `N` characters or fewer is shown whole. The number of
`*` equals the number of hidden characters, so **the length of the value is disclosed**. That
is the customary display of a card number (PCI DSS lets the first six and last four digits
show); for a name or free text it tells the reader more than they asked for.

**`partial(N, fixed)`** shows `***` and the last `N` characters whatever the length: with
`partial(4, fixed)`, `Ada Lovelace` and `Alan Mathison Turing` are shown as `***lace` and
`***ring`, so the length is not disclosed (data minimisation for names and free text). A
value of `N` characters or fewer is shown whole, after the `***`. `redact` (`[masked]`) or
`token` hide the value altogether. Test: `open/crates/oliviadb-server/tests/native_mask.rs`.

### Grants

A grant is a verb and a path: **`VERB PATH [options]`**. The path alternates types and keys from
the aggregate down: `Customer/{id}/Order` is the orders of the customer whose key the caller
names, `Customer/{id}/Order/{p}` one order. `{name}` stands for one key the caller names, `*`
for any key, and `/**` at the end for everything under a record.

| Verb | Allows | IMS |
|---|---|---|
| `get PATH` | reading the record the path names (with `/**`: and everything under it) | PROCOPT G |
| `list PATH` | listing the records of a type under one parent (or the aggregate's roots) | PROCOPT G |
| `range PATH by FIELD` | reading a type's records within a range of one field; `by` is required | PROCOPT G |
| `insert PATH` | adding records of the type (a path ending with the type covers any key) | PROCOPT I |
| `update PATH` | changing the records the path names | PROCOPT R |
| `delete PATH` | deleting them | PROCOPT D |
| `lookup INDEX -> AGGREGATE` | finding records of the aggregate through the index | PROCSEQ |
| `search PATH by text` | text search over the records, ranked | |
| `watch PATH` | following changes of the records under the path | |

Options after the path:

* **`fields(F, ...)`**: only these fields are shown, or, for `update`, may be changed.
* **`except TYPE-PATH.FIELD, ...`**: these fields are taken out, from every grant of the profile
  that reaches the type (IMS: `SENFLD`, the other way round).
* **`limit N`**: at most `N` records per call of a `list` or `range`.
* **`by FIELD`**: the field of a `range`; `by text` for `search`.
* **`budget N tokens`**: the most text a `search` returns per call.
* **`scan`**: the grant may read a whole aggregate or type, and says so ([below](#checking-profiles)).
* **`propose`**, before `insert`, `update` or `delete`: the principal may propose the write
  for someone to approve, not make it ([Proposals](proposals.md): the agent submits the
  change set, a profile that says `approve proposals of` applies it as one transaction).

### Checking profiles

`oliviadb profile check` plans each grant: through the record's key, a key prefix, an index, a
listing with a limit, a BM25 scan for a search grant, or the change stream. A search grant
needs no separate `scan` declaration, and its plan names the ceiling (`BM25 scan (at most 100 000
nodes of the aggregate; 501 beyond)`; see [Network API](network-api.md#native-aggregates)).
A `get Type/{id}/**` grant whose subtree holds a child type the same profile also reads with
`list` or `range` gets a `warn` line (it does not fail the check): that type can grow without
a bound, and a tree read of a record with more than 1000 nodes is refused, so read it with
`each=N` or list it. The check cannot know how many nodes a child type will hold: the schema
language has no way to declare a child **bounded** (`child Phone [n: int16] unique max 10`
was considered and is not built, [Designs considered](considered.md)), so the warning rests
on what the profile does: a child type it pages through is treated as growing without a
bound, and a child type it only reads inside the tree is not warned about, however many nodes
it ends up with. A subtree that is small by its nature (a customer's phones, a few addresses)
needs no action; one that grows with time is read with `each=N` or as a listing, and the
record is kept small by closing periods ([design pitfalls](design-pitfalls.md)). Other grants that would read a whole aggregate or type (for example a
`*` key or a listing without a limit) fail the check unless they say `scan`:

<!-- test: schema-language/13-scan.bad.olv -->
```text
schema shop version 1

aggregate Customer {
  key id: string(12)
  child Order [placed: timestamp desc, seq: int32] {
    1 total: decimal(18,2)
  }
}

profile report for service "report" {
  list Customer/*/Order
}
```

is refused:

<!-- test: schema-language/13-scan.bad.err -->
```text
report: list Customer/*/Order
1 of 1 paths scan without declaring scan
```

## Changing a schema

A schema changes by a new version of the file, with a higher version number. Data already
stored stays as it was written: every stored version records the layout it was written with,
and reads show a field a newer version adds with its type's default. Before deploying the new
version, plan it against the deployed one (`oliviadb schema plan NEW --against OLD`, where
`OLD` is the deployed file or the server's store); a server started with a schema the stored
data cannot follow refuses to start, naming the changes.

**Allowed:** a new field with a new number; renaming a field (its number stays); removing a
field no profile names; a new child type, anywhere among its siblings; widening an `enum`; a new
or changed index (built online); a new or changed profile.

A new field is accepted with a `warn` line, not `ok`: reads of old data and updates by
older clients work (an update names only the fields it changes), but an **insert** names every
field of the type, so an insert from a client generated from the older version, which does not
give the new field, is refused with 422 (`field overdraft missing`). Roll out a new field in
this order: deploy the server, regenerate and deploy the clients that insert, and only then
rely on the field. `plan --json` carries the same as `"warning": true`.

**Refused:** changing a key part's type, order, direction (`desc`) or collation; giving a field
number to a field of another type; removing a field a profile grants; making a fixed layout
shorter; changing a variant's discriminator or moving a value to another case; removing a type
or moving it under another parent; changing a type's code; removing an aggregate; changing
`placement` or `partition`; making an index unique.

Version 1:

<!-- test: schema-language/14-v1.olv -->
```text
schema shop version 1

aggregate Customer {
  key id: string(12)
  1 name:   string(80)
  2 status: enum { active = "A", closed = "C" }
}
```

Version 2 renames a field, widens the `enum`, adds a field and a child type:

<!-- test: schema-language/14-v2.olv -->
```text
schema shop version 2

aggregate Customer {
  key id: string(12)
  1 full_name: string(80)
  2 status:    enum { active = "A", closed = "C", frozen = "F" }
  3 email:     string(120)

  child Note ordered { 1 text: text }
}
```

<!-- test: schema-language/14-plan.sh -->
```sh
oliviadb schema plan 14-v2.olv --against 14-v1.olv
```

<!-- test: schema-language/14-plan.out -->
```text
ok      field Customer.name: renamed to full_name (number 1 kept)
ok      field Customer.status: enum widened
warn    field Customer.email: added (number 3; older versions read without it); inserts that do not give it are refused, so clients of the older version cannot insert until they are regenerated
ok      node Customer/Note: added (a new type in a code gap: online)
plan accepted
```

Version 3 changes the key's type, gives number 1 to an `int32`, and drops the notes: refused
(exit code 2), each change named:

<!-- test: schema-language/15-v3.olv -->
```text
schema shop version 3

aggregate Customer {
  key id: int64
  1 full_name: int32
  2 status:    enum { active = "A", closed = "C", frozen = "F" }
}
```

<!-- test: schema-language/15-plan.sh -->
```sh
oliviadb schema plan 15-v3.olv --against 14-v2.olv || test $? = 2
```

<!-- test: schema-language/15-plan.out -->
```text
REFUSED node Customer: key part id: type, collation or direction changes ("string(12)" -> "int64")
REFUSED field Customer.full_name: type change "string(80)" -> "int32" is not allowed (only an enum gains members); add a new field with a new number and copy the values (number 1)
ok      field Customer.email: removed (number 3; stored versions keep their bytes)
REFUSED node Customer/Note: removed (its stored nodes would be orphaned)
plan refused: breaking changes
```

The rules are the specification's [schema evolution checks](spec/schema.md#45-schema-evolution-checks).

## The IMS equivalents

Each construct next to what an IMS definition says. `oliviadb schema export --lib DIR` turns
DBDGEN and PSBGEN sources into a schema ([importing](spec/schema.md#5-import)).

| Schema language | IMS |
|---|---|
| `aggregate` | DBD (a physical database); its root type is the root segment |
| `child` | `SEGM` with `PARENT=` |
| key parts (`key ...`, `[...]`) | `FIELD` with `SEQ=`; `format 1`: the sequence field's bytes |
| `unique` / `duplicate` / `ordered` | `SEQ=(...,U)` / `SEQ=(...,M)` / no sequence field, `RULES=(,FIRST\|LAST\|HERE)` |
| numbered fields | `FIELD` statements without `SEQ` (`START=` offsets; here: numbers, with layouts for the bytes) |
| `variant on` | `REDEFINES` in a copybook, with its discriminator |
| `enum` members and labels | COBOL 88-level condition names |
| `ref ... on delete` | logical child and logical parent; insert, replace and delete rules P, L, V |
| `placement hash` | HDAM or PHDAM randomizing module |
| `partition by range` | HALDB partitions |
| `index` | `LCHILD` and `XDFLD` (a secondary index) |
| `profile` | PSB |
| a grant's path | PCB and `SENSEG` |
| `get`, `list`, `range` / `insert` / `update` / `delete` | `PROCOPT` G / I / R / D |
| `fields(...)`, `except` | `SENFLD` |
| `lookup INDEX -> AGGREGATE` | `PROCSEQ` |
| `rows`, `mask`, `pii masked` | no equivalent |
