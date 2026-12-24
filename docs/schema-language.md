<!-- SPDX-License-Identifier: Apache-2.0 -->
# The schema language

A schema is one text file, by convention `NAME.olv`. It says what your data is (aggregates,
their record types, keys and fields), how it is found (indexes) and who may do what with it
(profiles). This page shows every construct you can write, each with an example and what it
means. The normative definition, with the grammar and the intermediate representation, is the
specification [Schemas, access profiles and the layout registry](spec/schema.md) (the
[glossary](glossary.md) has one name per concept); where this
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
| `oliviadb schema check FILE...` | parses and validates; errors name the line and column. A declaration that works but has no effect or costs more than it looks is a `warning:` line after `ok` (exit code 0): `insert ... fields(...)` (an insert gives every field), `except` on a key part, a `string` or `bytes` wider than 4,096 bytes (every node stores the full width), `unique async` (async has no effect on a unique index) |
| `oliviadb profile check FILE [--profile NAME]` | gives each grant of each profile its access plan, lists the profiles' `txn scope` (`profile P: txn scope ...`) and `approve proposals of` (`profile P: approve proposals of ...`) lines (before 0.6.4 the labels were `scope P:` and `approve P:`); fails (exit code 2) when a grant would scan without saying `scan` |
| `oliviadb schema fmt FILE [--write]` | prints the file in the one canonical layout, `--write` rewrites it. The layout is written from the schema, which holds no `//` comments: `--write` refuses a file that has one (exit code 2, naming the line) and leaves it as it is, and without `--write` standard error says that the comments are not shown |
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
  timestamp). A child type whose key starts with a `desc` part lists the **twins** of one key
  newest first too (a new twin goes before the older ones; `"position": "last"` still puts it
  last); with any other first part twins list in insertion order, oldest first.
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

### Optional fields

Every field is **required** unless you write `optional`: it may then have *no value*. No value
is not the empty value: `""`, `0`, `false` and the epoch are values, and an absent field is none
of them. Every reader shows it as nothing: `null` in JSON and MCP, `NULL` in the SQL projection,
`Option`, a `@Nullable` component, `T | null` and `None` in the typed clients.

<!-- test: schema-language/03b-optional.olv -->
```text
schema people version 2

aggregate Person {
  key id: string(12)
  1 name:  string(80)
  2 phone: string(20) optional       // NULL in SQL; "" is a phone number that is empty
  3 note:  text optional
  4 tier:  enum { gold = "G", basic = "B" } optional
}
```

Writing: an insert that leaves an optional field out, or gives `null`, leaves it absent; an
update (`PATCH`, a typed client's patch) that does not name it keeps its value, and `null`
clears it. A required field given `null` is refused with 422. A precondition takes `null`
(`{"phone": null}` holds for an absent phone, `{"phone": {"ne": null}}` for a present one), and a
`rows` predicate on an absent field is false, as SQL's comparison with NULL is not true.

Not optional: a key part, the discriminator of a `variant on`, a field of a variant case, and
(for now) a field named by an index or a listing index. Each is refused by `schema check`.

Stored form: a type with optional fields has presence bytes at the end of its fixed area
(`spec/schema.md` 4.1), so it has another layout than before; a type without them keeps the
layout it had, so adding `optional` to one field changes only that type. Data written before
the change has a value in every field and is read by the layout it was written with.

**Making a field optional or required.** `oliviadb schema plan` accepts a required field that
becomes `optional`, with a warning: code generated before the change cannot read a node whose
value was cleared, so regenerate and deploy the readers before any writer clears the field. The
other way is refused, because versions written while the field was optional may hold no value,
unless the field has a `backfill "<value>"` clause (the value in its text form, checked against
the type; not for `text` or `ref`):

```
4 credit: int32 backfill "0"      # was: 4 credit: int32 optional
```

A version that holds no value for the field then reads the backfill value, in JSON, MCP, SQL
(`WHERE`, `ORDER BY`), preconditions and the native rows, as if it had been written; a version that
holds a value (also 0 or an empty string) keeps it. Nothing is rewritten by the deploy: a node
gets the value in its bytes when it is next written, and `oliviadb migrate` can write it to the
nodes nobody writes. A field added with a `backfill` is refused: add it `optional` first. To
backfill a `text` or `ref`, set the values with `oliviadb migrate` before the field turns required.

**Data described by a DBD, a copybook or a Java class** has no NULL: it is a fixed layout that a
program reads and writes as it is, and a blank or a zero in it is that value, not an absent one.
OliviaDB does not invent a NULL for it; a table projection of it shows what the bytes say, and
a convention such as "spaces mean none" is written in the query (`NULLIF(phone, '')`).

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
| `string(n)` | text of at most `n` bytes in UTF-8, stored in a fixed width of `n` bytes. A longer value is 422 (`field`, `limit`), for a field and for a key part of a new node; a key written before the check stays readable and can be updated or deleted |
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

**A field added later.** A node written before a required field existed reads the type's empty
value for it: `""` for `string` and `text`, `0` for numbers and decimals, `false`, the epoch for
`date` and `timestamp`, zero bytes for `bytes`, and the **first member** of an `enum`, which is
often a real business state (`open`). `oliviadb schema plan` names that value in its warning.
Where "unknown" is the truth for old data, add the field `optional` (old nodes then read no
value) and, once every node has one, make it required with a `backfill`.

Three edges of the values:

* **`string(n)` has blank-padded (CHAR) semantics.** The value is stored in `n` bytes padded
  with blanks and read back without its trailing blanks, as SQL `CHAR(n)` does: `"ab   "` is
  stored and returned as `"ab"`, and `"A "` and `"A"` are one value. Where trailing blanks mean
  something (padded mainframe codes), keep them out of the data or use `text`. Keys are the
  exception: a key part keeps its blanks, so `Customer/K%20` and `Customer/K` are two records.
* **`uint64` and `int64`** take JSON numbers over their whole range (`18446744073709551615` is
  accepted); a value beyond `2^53-1` is returned as a string, so that no client rounds it.
* **`timestamp`** takes RFC 3339 with an offset and stores UTC, microseconds, in the years 0001
  to 9999. A value that the offset moves outside them (`9999-12-31T23:59:59-01:00`) is refused
  with 422, so that every timestamp the server returns can be written back.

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

    child Txn [posted: timestamp desc, seq: int32] unique {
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
* **`unique`** (the default for a keyed child, as for a root key): no two children of one parent
  have the same key; a second insert of a key is 409, so a retried insert is refused and the key
  names one node (a ledger entry, an order line). **`duplicate`** allows the same key twice: a
  repeated key makes a twin whose path carries an ordinal (`Entry/R1~02`), and the key alone
  cannot be read back; write it only where twins are meant (IMS: a segment with `SEQ,M`). Before
  0.6.0 a keyed child that said neither was `duplicate`: [Upgrading to 0.6.0](upgrade-0.6.md).
* **`ordered`**, with no key: the children keep the order they were inserted in (IMS: no
  sequence field).
* A keyed child cannot be `ordered`, and `unique` or `duplicate` need a key.

### Keys and times the server assigns

<!-- test: schema-language/06b-auto.olv -->
```text
schema ledger version 1

aggregate Account {
  key number: string(20)
  1 balance: decimal(18,2)

  child Posting [seq: int64 auto per_parent] unique {
    1 posted: timestamp auto commit_time
    2 amount: decimal(18,2)
  }
}

// A root with a composite key: the counter runs per account.
aggregate Entry {
  key account: string(20), seq: int64 auto per_parent
  1 memo: string(80)
}
```

* **`auto per_parent`** on the last part of a typed key (an `int64` or `uint64`): the server
  assigns it. Write `+` for the part in the path of an `insert` of a transaction
  (`Account/A1/Posting/+`, `Entry/A1,+`); the answer's `path` names the node with the value
  taken. The counter is one per parent node (per value of the key parts before the last one for
  a root), starts at 1 and counts by 1. It lives in the transaction that uses it: a refused
  transaction leaves no gap, a node deleted afterwards does not free its value, and two
  inserts under one parent conflict and the server retries one, so concurrent postings take
  distinct numbers without a counter field in the schema. A key written by hand is still
  allowed; the counter skips a value that exists.
* **`auto commit_time`** on a required `timestamp` field: the server writes it on `insert`,
  the same value for every node of one transaction; giving it is a 422. It is the server's
  clock read once when the transaction's last attempt runs, not a value from the client's
  clock, so it does not go backwards between clients.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, replace the next_seq counter field of our Account in
    schema/app.olv with `auto per_parent` on Posting's key and `auto commit_time` on posted, and
    change the insert of postings to write the path Account/{number}/Posting/+ . Run
    oliviadb schema plan against the deployed schema and tell me what it says.
    ```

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

**A required `ref` names a target.** An insert or update that gives it the empty text `""` is
refused (422, `field` names it): the empty text is not a key, and a schema that says every
employee has a manager must be able to rely on it. "No reference" is an `optional` ref: leave it
out or give `null`. An `optional` ref given `""` stores no value, so it reads as null in every
client and in SQL (`IS NULL` is true), never as `""`. A required ref that holds `""` from before
this check stays updatable while the update leaves the field as it is; give it a target (or make
the field `optional`) the next time it is written.

Finding the records an older client wrote with `""` (the empty text was the convention of
earlier client libraries): `SELECT id FROM employee WHERE manager = ''` in SQL. Give each a
target, or declare the field `optional` (`schema plan` accepts required to optional) and write
`null` with a `oliviadb migrate` step.

When two `ref` fields of one record point to the same target (a payment whose payer and payee
are the same customer), a delete of the target applies the strictest of their `on delete` rules,
whatever the order of the fields: `restrict` over `cascade` over `keep`. Changing one of the two
fields leaves the other protecting the target.

A **relationship without a field**, `ref NAME -> PATH [on delete RULE]`, written as a statement
in a type's body, is what imported DBDs' logical relationships become; the network API does not
serve native aggregates with such statements yet ([network API](network-api.md#native-aggregates)).
`oliviadb schema check` therefore refuses the statement in an aggregate with typed keys that is not an
imported definition (the server would answer every request of it with 501); declare a `ref` field instead.

## Integrity on every write path

The rules of this page hold on every write path that goes through the server's native write: a
parent must exist (404), a key is unique among its siblings (409), a `unique` index admits one
node per key (409), types and lengths are checked (422), a required field is required (422), a
`ref` names a node that exists and a required `ref` is not empty (422), an update cannot name a
field the type lacks or a key field (422), and `on delete` restrict, cascade and keep apply, the
strictest rule first when two refs of a record point to one target. This is tested for `POST`,
`PATCH`, `PUT`, `DELETE` and the operations of `POST /v1/txn` in one table (rules in the rows,
paths in the columns; `integrity_every_path.rs`). MCP, proposals and the native protocol call the
same write.

Exceptions, by design:

* **Erasing a data subject** does not stop at `on delete restrict`: the erasure goes through, and
  a reference to the erased record can remain unless its `ref` says `on erase cascade`.
* **A put that replaces a node** is not an insert: it does not meet the "node exists" conflict.

Paths that have their own code and are **not yet in the table**: SQL writes to DL/I data, bulk
load, `oliviadb migrate`, restore and point-in-time recovery, and the Redis facade where it writes.
Until each has a column, do not rely on this page for them.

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

**`placement`** after a `ref` field of a child type (`1 person: ref Person on delete restrict placement`) says
that the child places the referenced record in this hierarchy, and adds the reverse index that finds every
place (`Family_Child_person`). See [one record in several hierarchies](multiple-hierarchies.md).

## Indexes

Every kind of index, with when to use each, is on the [Indexes](indexes.md) page.

<!-- test: schema-language/10-indexes.olv -->
```text
schema shop version 1

aggregate Customer {
  key id: string(12)
  1 name:  string(80)
  2 email: string(120)

  child Order [placed: timestamp desc, seq: int32] unique {
    1 total:  decimal(18,2)
    2 status: enum { open = "O", paid = "P" }
  }
}

index customer_by_email on Customer(email) unique
index order_by_status   on Customer/Order(status, placed desc) async
```

**`index NAME on TYPE-PATH(PART [desc], ...) [where CONDITION] [unique] [async]`** (IMS: a secondary index,
`LCHILD` and `XDFLD`).

* `TYPE-PATH` is the type the index finds (`Customer`, `Customer/Order`); the parts are its
  fields or key parts, or fields of a type under it, each ascending or `desc`.
* A part is a field, or a function of one: `lower(email)`, `upper(f)`, `trim(f)`, `prefix(f, n)`,
  `date(f)`, `year(f)`, `month(f)`, `day(f)` (an expression index; the functions do not nest and
  the lookup takes the function's value, see [indexes](indexes.md#secondary-indexes)).
* **`where`**: a partial index (`where status = open`, `!=`, `in (a, b)`, `FIELD is present`): a record has an
  entry only while the condition is true of it, and `unique` holds among those records ([indexes](indexes.md)).
* **`unique`**: no two indexed records have the same values.
* **`async`**: the index is brought up to date after each transaction commits instead of in
  it; reads through it may lag the data. Without `async` it changes in the same transaction
  as the record. A `unique` index is always kept in the transaction, so `async` has no effect on it
  and a duplicate is refused (409).
* A profile uses an index with a [`lookup`](#grants) grant.

For nearest-neighbor search, `index NAME vector on TYPE-PATH(FIELD, ...) [using MODEL]`
declares a separate, asynchronous [vector index](vector-search.md). Its parts are
text or string fields of that type. Write `FIELD pii` in the parts only to explicitly
allow embedding a field marked personal data. A caller searches through the index with a
`search` grant on the aggregate and `get` grants on the records, not a `lookup` grant.

A type that is listed far more than it is read whole may also keep a **listing index**, a
copy of its keys with no subtrees between them: `listing index` in the type's body, with
`include (FIELD, ...)` for fields a listing shows ([listing
indexes](spec/schema.md#48-listing-indexes)). Without it, a page in primary-key order
seeks past each returned node's subtree. Those seeks can get more expensive as the store
grows; if a profile hides rows, the page also has to find enough visible nodes. A ready
listing index keeps the entries adjacent, so a page walks the index rather than seeking
past each subtree. Include the fields the listing needs to cover to avoid point reads.
`oliviadb profile check` suggests this index for a list grant over a type with children.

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

  child Txn [posted: timestamp desc, seq: int32] unique {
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
| `residency NAME` | where the aggregate's data must live (a label, such as a jurisdiction) | recorded, not acted on yet; `schema check` warns |
| `placement hash(KEYS) buckets N` | spread root records over `N` buckets by a hash of these root key parts (IMS: an HDAM randomizer) | accepted; on one node or an HA pair records stay in key order; `schema check` warns |
| `partition by range(KEYS)` | divide the aggregate into ranges of these root key parts (IMS: HALDB partitions) | as `placement` (`schema check` warns too) |

Statements of any type (in its body):

| Statement | Means | Today |
|---|---|---|
| `tier NAME after DURATION` | records of this type older than the duration move to a storage tier (`cold`) | recorded, not acted on yet; `schema check` warns |
| `listing index [include (FIELDS)]` | [above](#indexes) | |
| `code N` | the type's code in stored keys (0 to 65535) | set by the server when the type is first deployed; written only to keep the code of an imported type |

Durations are a whole number and a unit: `ms`, `s`, `min`, `h`, `d`, `w`, `y` (`400d`, `7y`).

`ims { ... }` statements (on aggregates, types, fields, references and indexes, and
`ims aggregate { ... }`) carry the attributes of an imported IMS definition as JSON, so that it
exports back unchanged; you do not write them by hand.

## Profiles

A **profile** says what one service, AI agent or program may do (IMS: a PSB). Everything a
profile does not grant is refused (HTTP 403).

`profile x for service "name"` applies to the principal of that name in every tenant: the same
name in two tenants gets the same rights, each on its own tenant's data
([identity and access](identity-access.md)).

<!-- test: schema-language/12-profiles.olv -->
```text
schema shop version 1

aggregate Customer {
  key id: string(12)
  1 name:   string(80)  pii(name)
  2 tax_id: string(12)  pii(tax_id)
  3 region: string(4)

  child Order [placed: timestamp desc, seq: int32] unique {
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
| `consistency follower [max_lag DURATION]` | reads may come from a follower, while it is less than `max_lag` behind (else 503, retryable); `max_lag 0s` accepts only a follower exactly at the leader's version and `schema check` warns of it | |
| `..., as_of allowed` | after either consistency: reads as of a past version are allowed (else 403) | not allowed |
| `txn scope aggregate` | a transaction writes within one aggregate record | `aggregate`, unless the profile is a service with no `txn` line whose direct writes name several aggregates: then `cross` ([Consistency and transaction scope](consistency-transactions.md#choosing)) |
| `txn scope cross [max N records] [on (A, B, ...)]` | a transaction writes any records the profile may write, all or none: at most `N` records (else 413; without `max` the server's bound, 16 by default), of the aggregates `on` names. Services may say it; agents only with `propose` grants (an agent with the scope and no `propose` grant is refused: the scope could never be used); imported PSBs say it without `max` and `on` (a DL/I sync point commits every record the program changed). The server's `"cross_txn": false` refuses such service and agent profiles at start | |
| `idempotency keep DURATION` | transactions of the profile may carry an `idempotency_key`; the server keeps the result of the request for `DURATION` ([below](#idempotency-keys)) | a key is refused (422) |
| `purpose "TEXT"` | why the principal reads the data, written to the audit log | |
| `quota N calls/s\|min\|h` | calls allowed per second, minute or hour; more are answered 429 (retryable) | none |
| `rows TYPE-PATH where FIELD = \| != \| in VALUES` | only records whose field matches are visible (and what is under them); a write that would leave a record the profile cannot see is refused, and so is [a delete that would take one with it](#a-delete-under-rows). Values are strings or `$user.ATTRIBUTE`, taken from the caller's credentials; several in parentheses | every record |
| `rows TYPE-PATH all` | every record of the type, said explicitly | |
| `rows TYPE-PATH via REF-FIELD` | a record is visible when the node its `ref` field names is visible to the caller, under the profile's own `rows` rules for that node's type ([below](#rows-that-follow-a-ref)) | |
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

### A delete under rows

A delete takes the node's descendants and what `on delete cascade` rules take with it. Under a
profile with `rows` rules all of them must be records the profile sees: if the rules hide one,
the whole delete is refused with **403** and nothing is written. The answer says only that the
record has dependents this profile may not delete. A principal whose profile has no `rows` rule
can delete the record.

### Rows that follow a ref

<!-- test: schema-language/12c-rows-via.olv -->
```text
schema ledger version 1

aggregate Customer {
  key id: string(12)
  1 branch: string(4)
}

// Postings are an aggregate of their own that refers to the customer.
aggregate Posting {
  key id: string(20)
  1 customer: ref Customer
  2 amount: decimal(18,2)
}

profile teller for service "teller" {
  rows Customer where branch = $user.branch
  rows Posting via customer
  get Customer/{id}
  get Posting/{id}
  list Posting limit 100
  insert Posting
}
```

A `rows` rule applies to the type it names. When postings are split from the customer, a rule on
`Customer` does not reach them: a teller of branch B1 would list the postings of a customer it
cannot read. `rows Posting via customer` says that a posting is visible when the customer its
`customer` field names is: the node exists and the profile's rows rules for `Customer` (and for its
ancestors, for a reference to a child) admit it. Reads, listings, lookups, queries and SQL hide
the others as they hide a record whose own field fails a rule (404 for a read); an insert or
update whose result the rule would not admit, such as a posting that refers to a customer of
another branch, is refused (403); a posting with no reference is not visible. The profile must have
a rule on the referenced type (else the rule would do nothing: `schema check` refuses it), and a
chain of `via` rules is followed to a depth of 8. Each posting read reads its customer too.
`oliviadb profile check` warns of a grant on an aggregate that refers to an aggregate the profile
restricts with `rows` when the grant's aggregate has no rule of its own.

Erasing a data subject follows a reference only when it says so:

<!-- test: schema-language/12d-on-erase.olv -->
```text
schema ledger version 1

aggregate Customer {
  key id: string(12)
  subject id
  1 name: string(40)
}

aggregate Posting {
  key id: string(20)
  1 customer: ref Customer on delete restrict on erase cascade
  2 amount: decimal(18,2)
}
```

`on erase cascade` erases the records that refer to the erased `subject` aggregate through this
field, and the records that refer to those with `on erase cascade` in turn, together with the
subject's own tree (the erase answer counts them in `nodes_deleted`). Erasure is not stopped by
`on delete restrict`: the rule applies to ordinary deletes, as before. `on erase keep` (the
default, not written to the canonical form) leaves the referring record where it is, with its
reference dangling. The target must be an aggregate that declares a `subject`, or one that is
itself erased through an `on erase cascade` reference; `schema check` refuses anything else.
Changing the rule is not breaking (stored nodes do not carry it). `on erase seal` (sealing the
referring record's fields under the subject's key) is refused when the schema is loaded: no
key per referring record exists to seal with; use `cascade`.

Open: an ordinary delete of a customer does not yet cascade into the postings through `via`
(use `on delete cascade`). Test: `open/crates/oliviadb-server/tests/erase_ref.rs`.

**Try both on a running server.** The two rules in one schema, with a teller who sees branch `B1`
and an operator who erases a data subject. The examples run in CI, in order, as the group
`guide-rows`; they use plain HTTP on a local port, for a trial only.

<!-- test: guide-rows/shop.olv -->
```text
schema shop version 1

aggregate Customer {
  key id: string(12)
  subject id
  1 branch: string(4)
  2 name: string(40)
}

aggregate Posting {
  key id: string(20)
  1 customer: ref Customer on delete restrict on erase cascade
  2 amount: decimal(18,2)
}

aggregate Note {
  key id: string(20)
  1 customer: ref Customer
  2 text: string(80)
}

profile loader for service "loader" {
  insert Customer
  insert Posting
  insert Note
  delete Customer/{id}
  get Customer/{id}
  get Posting/{id}
  get Note/{id}
}

profile teller for service "teller" {
  rows Customer where branch = $user.branch
  rows Posting via customer
  get Customer/{id}
  get Posting/{id}
  list Posting limit 100
  insert Posting
}
```

<!-- test: guide-rows/00-server.sh -->
```sh
h() { oliviadb-server --hash-key "$1"; }
cat > config.json <<EOF2
{"listen": "127.0.0.1:8080", "dir": "data", "schema": "shop.olv",
 "api_keys": [
  {"sha256": "$(h loader-key)", "tenant": "demo", "principal": "loader", "scopes": ["read", "write"]},
  {"sha256": "$(h teller-key)", "tenant": "demo", "principal": "teller", "scopes": ["read", "write"],
   "attrs": {"branch": "B1"}},
  {"sha256": "$(h ops-key)",  "tenant": "demo", "principal": "ops",  "scopes": ["read", "admin"]},
  {"sha256": "$(h ops2-key)", "tenant": "demo", "principal": "ops2", "scopes": ["read", "admin"]}]}
EOF2
cat > shop.env <<'EOF2'
OLIVIADB_URL=http://127.0.0.1:8080
JSON='content-type: application/json'
as() { who=$1; shift; curl -sS -H "Authorization: Token $who-key" -H "$JSON" "$@"; }
EOF2
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 150); do curl -fsS http://127.0.0.1:8080/readyz >/dev/null 2>&1 && break; sleep 0.2; done
curl -fsS http://127.0.0.1:8080/readyz >/dev/null
. ./shop.env
put() { as loader -X POST "$OLIVIADB_URL/v1/aggregates/$1" -d "$2" -o /dev/null -w '%{http_code}\n'; }
test "$(put Customer/C1 '{"fields": {"branch": "B1", "name": "Ada"}}')" = 201
test "$(put Customer/C2 '{"fields": {"branch": "B2", "name": "Bo"}}')" = 201
test "$(put Posting/P1 '{"fields": {"customer": "C1", "amount": "5.00"}}')" = 201
test "$(put Posting/P2 '{"fields": {"customer": "C2", "amount": "7.00"}}')" = 201
test "$(put Note/N1 '{"fields": {"customer": "C1", "text": "call back"}}')" = 201
```

The teller reads the postings of its own branch's customers, and no others:

<!-- test: guide-rows/10-rows-via.sh -->
```sh
. ./shop.env
status() { as "$1" -o /dev/null -w '%{http_code}' "$OLIVIADB_URL/v1/aggregates/$2"; }
# The customer rule: C1 is the teller's branch, C2 is not (404, as for a key that does not exist).
test "$(status teller Customer/C1)" = 200
test "$(status teller Customer/C2)" = 404
# The posting follows its customer: P1 is visible, P2 is hidden. The loader sees both.
test "$(status teller Posting/P1)" = 200
test "$(status teller Posting/P2)" = 404
test "$(status loader Posting/P2)" = 200
# A listing leaves the hidden posting out.
as teller "$OLIVIADB_URL/v1/aggregates/Posting" \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); s=json.dumps(d); assert "P1" in s and "P2" not in s, d'
# An insert whose result the rule would not admit is refused: a posting of a customer of branch B2.
test "$(as teller -X POST "$OLIVIADB_URL/v1/aggregates/Posting/P3" -o /dev/null -w '%{http_code}' \
  -d '{"fields": {"customer": "C2", "amount": "1.00"}}')" = 403
test "$(as teller -X POST "$OLIVIADB_URL/v1/aggregates/Posting/P4" -o /dev/null -w '%{http_code}' \
  -d '{"fields": {"customer": "C1", "amount": "1.00"}}')" = 201
```

Erasing customer `C1` as a data subject takes its postings with it, because `Posting.customer` says
`on erase cascade`; the note, whose reference says nothing, stays, and so does everything of `C2`. The
erasure needs a second operator to confirm it:

<!-- test: guide-rows/20-erase-cascade.sh -->
```sh
. ./shop.env
status() { as "$1" -o /dev/null -w '%{http_code}' "$OLIVIADB_URL/v1/aggregates/$2"; }
# Before the erasure `on delete restrict` stops an ordinary delete of the customer.
test "$(as loader -X DELETE "$OLIVIADB_URL/v1/aggregates/Customer/C1" -o /dev/null -w '%{http_code}')" = 409
body='{"aggregate": "Customer", "subject": "C1"}'
state=$(as ops -X POST "$OLIVIADB_URL/v1/admin/aggregates/erase" -d "$body" \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)["request_state"])')
nonce=${state#ae_}
test "$(as ops2 -X POST "$OLIVIADB_URL/v1/admin/confirmations/$nonce" -o /dev/null -w '%{http_code}')" = 200
as ops -X POST "$OLIVIADB_URL/v1/admin/aggregates/erase" \
  -d "{\"aggregate\": \"Customer\", \"subject\": \"C1\", \"request_state\": \"$state\"}" \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d["nodes_deleted"] == 3, d'
# The customer and its two postings (P1, P4) are gone; the note and the other customer's records stay.
for gone in Customer/C1 Posting/P1 Posting/P4; do test "$(status loader $gone)" = 404; done
for kept in Note/N1 Customer/C2 Posting/P2; do test "$(status loader $kept)" = 200; done
```

Stop the server with `kill $(cat oliviadb.pid)`.


!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, make the Posting aggregate of schema/app.olv go with its
    customer when the customer is erased as a data subject (on erase cascade), keep the notes
    that refer to the customer, and run oliviadb schema check.
    ```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, run oliviadb profile check on schema/app.olv and tell me
    for each profile which aggregates that refer to a rows-restricted aggregate have no rows
    rule. Add `rows X via field` where the records should follow the node they refer to, and
    show the change.
    ```

### Idempotency keys

<!-- test: schema-language/12b-idempotency.olv -->
```text
schema ledger version 1

aggregate Account {
  key number: string(20)
  1 balance: decimal(18,2)
}

profile app for service "app" {
  insert Account
  update Account/{number} fields(balance)
  idempotency keep 7d
}
```

A transaction of `app` may say `{"idempotency_key": "post:R-1001", "ops": [...]}`, or send the key
in the HTTP header `Idempotency-Key: post:R-1001` (the native protocol: the request parameter
`idempotency-key`); a header that disagrees with the body is 422. The first
request runs and the server stores its results under the key, in the same transaction, for
seven days; the answer has `"replayed": false`. The same request again, for instance after a
504 whose outcome the client could not know, writes nothing and answers the stored results (the
values the first request produced, not the state now) with `"replayed": true`. The same key
with another request is 409 `idempotency-conflict`. A request that failed stores nothing, so a
retry runs. The key belongs to the tenant, the principal and the profile. Two requests with one
key at once conflict, and the one that commits second replays. `version` of a replay is the
version the first request committed at (the key's record learns it right after the commit; if the
server stopped between the two, the replay names the version it read). Expired results are overwritten when the key is used
again and are not swept (open). A client library sends the key with the request and resends
under it after a 429, 503 or 504; the library's page says how to set it.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add `idempotency keep 7d` to the profile of the posting
    service in schema/app.olv, put the client's reference into the transaction as its
    idempotency key, and remove the unique index and the code that rebuilt the answer of a
    repeated posting from it. Run oliviadb profile check and show me the transaction.
    ```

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
* **`limit N`**: at most `N` records per call of a `list` or `range`. A `get PATH/**` grant does
  not lift it: where a `list` or `range` grant covers a listing, that grant alone governs it
  (a request over its limit is 403), and the subtree `get` serves a listing only where no
  `list` or `range` grant covers it.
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
a bound, and a tree read of a record with more than 1000 nodes is cut at 1000, so read it with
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
  child Order [placed: timestamp desc, seq: int32] unique {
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
or changed index (built from the data, see below); a new or changed profile.

An index added to existing data is built from it in the background, and a new `unique`
index is refused over duplicates, naming the two records. `oliviadb schema plan --against` reads the values
of a store or server directory and refuses such a step; where it cannot read them (the other side is a
schema file) the line says that it did not check
([adding or changing an index](indexes.md#adding-or-changing-a-secondary-index); for stores
that used 0.6.6 or earlier, [what the upgrade checks](indexes.md#an-index-added-by-an-earlier-release)).

A new field is accepted with a `warn` line, not `ok`: reads of old data and updates by
older clients work (an update names only the fields it changes), but an **insert** names every
field of the type, so an insert from a client generated from the older version, which does not
give the new field, is refused with 422 (`field overdraft missing`). Roll out a new field in
this order: deploy the server, regenerate and deploy the clients that insert, and only then
rely on the field. `plan --json` carries the same as `"warning": true`.

Other changes that are accepted but lose something are `warn` lines too, with exit code 0:
a shorter `history` (what is older than the new window is dropped, and `as_of` reads and
change-stream positions before it answer 410); `pii` added to or taken off a field (every
reader under `pii masked`, SQL and agent readers see it masked or unmasked from then on); and
a changed `on delete` rule of a `ref` (nothing stored changes; later deletes follow the new
rule).

**Refused:** changing a key part's type, order, direction (`desc`) or collation; giving a field
number to a field of another type; removing a field a profile grants; making a fixed layout
shorter; changing a variant's discriminator or moving a value to another case; removing a type
or moving it under another parent; changing a type's code; removing an aggregate; changing
`placement` or `partition`; making an index unique; changing the kind of a type's twins
(`ordered`, `duplicate`, `unique`); widening a field (`string(20)` to `string(40)`,
`decimal(9,2)` to `decimal(18,2)`, `int32` to `int64`): that is a different layout, so add a
new field with a new number and copy the values.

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
warn    field Customer.status: new member frozen: code generated before the change reads every node except one that holds a new member, which it refuses with SchemaMismatch; regenerate and deploy the services that read it before writing the new member
warn    field Customer.email: added (number 3; older versions read without it); nodes written before the change read "" (the empty string) for it, which looks like a real value; inserts that do not give it are refused, so clients of the older version cannot insert until they are regenerated; consider `optional` plus a `backfill` instead, so that absent is absent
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
REFUSED node Customer/Note: removed (its stored nodes would be orphaned); the plan was made without a store, which it needs to see that no node of the type is stored (--against STORE)
plan refused: breaking changes
```

The rules are the specification's [schema evolution checks](spec/schema.md#45-schema-evolution-checks).

### Renaming a type

A field can be renamed (its number is kept), a node type cannot: its stored nodes, the indexes
on it and the profiles' grants belong to the type's code, which only a new type gets. A plan that
shows a removed type and a new type of the same parent, key and numbered fields refuses with
`removed (its stored nodes would be orphaned)` and names the likely rename. Two ways out:

1. Keep the name, and put the better name in the field and key names, labels or descriptions.
2. Add the new type in a new version (with its indexes and grants), copy the nodes with a
   program of yours (read each node, insert it under the new type), move the callers to the
   new type, delete every node of the old type, then remove the old type and its indexes and grants in a
   later version. The server accepts the removal at start once no node of the type is stored (it reads the
   keys of the aggregate once, only when a type is dropped); while one is stored, the start is refused
   naming the type. `oliviadb schema plan --against STORE`, `schema apply` and `oliviadb migrate` read the store's keys in the same
   way and accept the removal of a type that has no stored node (the plan says "removed (no node of it is stored)"),
   and refuse one that has. A plan made against a schema file (`--against FILE`) has no data to look at and lists
   every removal as refused, saying that a store is needed.

A rename that carries the stored nodes over is not part of the language
([issue 314](https://github.com/OliviaDB/oliviadb/issues/314)).

## The IMS equivalents

Each construct next to what an IMS definition says. `oliviadb schema export --lib DIR` turns
DBDGEN and PSBGEN sources into a schema ([importing](spec/schema.md#5-import)).

| Schema language | IMS |
|---|---|
| `aggregate` | DBD (a physical database); its root type is the root segment |
| `child` | `SEGM` with `PARENT=` |
| `group NAME` on a type | the `DATASET` statement before its `SEGM` (a data set group; [storage layout](storage-layout.md)) |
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
