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
| `oliviadb schema check FILE... [--json]` | parses and validates; errors name the line and column. A declaration that works but has no effect or costs more than it looks is a `warning:` line after `ok` (exit code 0): `insert ... fields(...)` (an insert gives every field), a `string` or `bytes` wider than 4,096 bytes (every node stores the full width), `unique async` (async has no effect on a unique index), a `history` shorter than another aggregate's or than a day (the server keeps the longest, at least a day). What the server cannot serve is an error: `except` or `mask` on a key part (it hides nothing), a `ref` into an aggregate with format 1 keys, an aggregate `codec::unservable` refuses, and a grant that scans without `scan` (what `oliviadb profile check` fails; exit 3 in both). `schema check` reports it as an error, and `schema plan` refuses a change that introduces it. A server whose deployed schema already has it starts, serves it as before, and warns in its log and in `/v1/admin/check` |
| `oliviadb profile check FILE [--profile NAME] [--json]` | gives each grant of each profile its access plan, lists the profiles' `txn scope` (`profile P: txn scope ...`) and `approve proposals of` (`profile P: approve proposals of ...`) lines (before 0.6.4 the labels were `scope P:` and `approve P:`); fails (exit code 3) when a grant would scan without saying `scan` |
| `oliviadb schema fmt FILE [--write]` | prints the file in the one canonical layout; `--write` rewrites it without field numbers and writes the [lock file](#field-numbers-and-the-lock-file). The layout is written from the schema, which holds no `//` comments: `--write` refuses a file that has one (exit code 3, naming the line) and leaves it as it is, and without `--write` standard error says that the comments are not shown |
| `oliviadb schema lock FILE [--against STORE]` | writes or updates the lock file and leaves the schema file as it is; with a store, takes the numbers it has deployed |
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
  title: string(200)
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
  name: string(80)
}

// Two key parts, the second newest first; duplicates allowed.
aggregate Ledger {
  key branch: string(4), day: date desc duplicate
  total: decimal(18,2)
}

// The root type named apart from the aggregate; no key: records keep their order.
aggregate Journal root Entry {
  ordered
  line: text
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
  name:    string(80)   pii(name)            "Full name"
  email:   string(120)  pii   description "Where receipts go"
  country: string(2)
  joined:  date                              // 4 was removed in an earlier version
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

<a id="field-numbers-and-the-lock-file"></a>**Field numbers.** A field is identified in stored data by a number, as a tag is in Protocol
Buffers, never by its name or its position in the file. You do not have to write it: a field
may be `name: type`, and a generated **lock file** next to the schema (`people.olv`,
`people.lock`) keeps the numbers. **Commit the lock with the schema** (some `.gitignore` files
exclude `*.lock`; add `!people.lock`). `oliviadb schema check` warns when it is missing, behind
or ignored by git.

```sh
oliviadb schema fmt --write people.olv                # write the lock; take numbers out of the text
oliviadb schema lock people.olv                       # write or update the lock only
oliviadb schema lock people.olv --against STORE       # the same, from what a store has deployed
```

`schema apply` writes the lock too. A file with numbers written in stays valid, and the two
forms may be mixed; moving a file to the new form changes no number and no stored byte.

* **Rename** a field by saying so: `full_name: string(80) renamed from name`. The line may stay
  in the file. A field renamed twice lists both (`renamed from b renamed from a`).
* **Remove** a field by deleting its line; its number is never given again. When one change
  also adds a field to the same type, add `removed name` to the type's body, so that a rename
  that does not say so is refused instead of hiding the data.
* Two branches that each add a field to one type conflict in the lock when merged. Resolve it
  by giving the two fields different numbers, not by dropping a line.
* A server without the lock file numbers fields from what it has deployed. Code generators need
  the lock (or written numbers) and refuse to guess.

Numbers written in the text start at 1, are unique within one record type (each type numbers
its own fields), need not be contiguous, and need not be in order
([changing a schema](#changing-a-schema), [field numbers](schemas.md#field-numbers)).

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
  name:  string(80)
  phone: string(20) optional       // NULL in SQL; "" is a phone number that is empty
  note:  text optional
  tier:  enum { gold = "G", basic = "B" } optional
}
```

Writing: an insert that leaves an optional field out, or gives `null`, leaves it absent; an
update (`PATCH`, a typed client's patch) that does not name it keeps its value, and `null`
clears it. A required field given `null` is refused with 422. A precondition takes `null`
(`{"phone": null}` holds for an absent phone, `{"phone": {"ne": null}}` for a present one), and a
`rows` predicate on an absent field is false, as SQL's comparison with NULL is not true.

Not optional: a key part, the discriminator of a `variant on`, a field of a variant case, a part
of a vector index and a field that a listing index includes. Each is refused by `schema check`. An
ordered index may name an optional field: a node without a value has no entry in it.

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
credit: int32 backfill "0"      # was: credit: int32 optional
```

A version that holds no value for the field, because it was written while the field was optional or
before the field existed, then reads the backfill value, in JSON, MCP, SQL (`WHERE`, `ORDER BY`),
lookups, preconditions and the native rows, as if it had been written; a version that holds a
value (also 0 or an empty string) keeps it. No node is rewritten by the deploy: it gets the value
in its bytes when it is next written. An index that holds the field is built again at the
start, and until it is complete what needs it answers 503 `index-building`; the same happens when the
backfill value is changed later. To have the value stored in every node, run a
[fill step](migrations.md#make-a-field-required-fill-it-first) while the field is still optional:
afterwards every node reads as having a value, and a fill step finds nothing to do. A field added with a `backfill` is refused: add it `optional` first. To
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
  name:     string(40)
  code:     string(8, ebcdic(37))
  notes:    text
  small:    int8
  count:    int32
  big:      int64
  flags:    uint16
  amount:   decimal(18,2)
  whole:    decimal(9)
  born:     date
  seen:     timestamp
  active:   bool
  ratio:    float64
  raw:      bytes(16)
  status:   enum { open = "O" "Open", closed = "C" "Closed" }
  owner:    ref Owner on delete keep
}

aggregate Owner {
  key id: string(12)
  name: string(40)
}
```

| Type | Holds |
|---|---|
| `string(n)` | text of at most `n` bytes in UTF-8, stored in a fixed width of `n` bytes. A longer value is 422 (`field`, `limit`), for a field and for a key part of a new node; a key written before the check stays readable and can be updated or deleted |
| `string(n chars)` | text of at most `n` characters (Unicode scalar values, [string lengths in characters](#string-lengths-in-characters)), stored in a fixed width of `4n` bytes. 422 for a longer value, naming the count |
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

### String lengths in characters

`string(n)` counts the bytes of the UTF-8 text: `string(20)` holds ten `é`, which are two bytes each. The length
annotations of the languages count characters (Jakarta `@Size`, pydantic `max_length`, class-validator
`@MaxLength`, the Rust `validator` crate's `length`), and so do PostgreSQL's `varchar(n)` ("up to n
characters (not bytes)") and JSON Schema's `maxLength`. Say `chars` and the schema counts the same way:

<!-- test: schema-language/05b-chars.olv -->
```text
schema names version 1

aggregate Customer {
  key id: string(12 chars)
  name: string(80 chars)
  country: string(2)
}
```

* A character is a Unicode scalar value (code point). `e` followed by a combining accent is two; the
  grapheme clusters of UAX #29 are not counted. Clients count by code point, not by UTF-16 unit, so an
  emoji is one in Java and TypeScript too.
* A value of more than `n` characters is 422, for a field and for a key part of a new node. Trailing
  spaces are not kept (as for `string(n)`), and unlike PostgreSQL's `varchar(n)` a value whose excess
  characters are all spaces is refused too.
* The fixed area holds the longest UTF-8 form of `n` characters, `4n` bytes, so `string(255 chars)`
  takes 1020 bytes in every node; `schema check` warns of wide fields, and `text` is for long values.
  A key part's stored key does not depend on the limit.
* `string(n)` to `string(m chars)` with `m` at least `n`, and `string(n chars)` to `string(m chars)`
  with `m` at least `n`, are widenings in `schema plan`: every stored value fits (the type gets a new
  layout, older nodes keep theirs). The other way round is breaking.
* Imported SQL `VARCHAR(n)` is `string(n chars)`, as in PostgreSQL. Generated Java, Python and TypeScript
  code keeps the length annotation, which is exact for `chars` and a necessary condition for a byte limit;
  the generated descriptors say `string(80 chars)` (Java: `FieldType.stringChars(80)`), which the client runtimes have to read.

## Child types

<!-- test: schema-language/06-children.olv -->
```text
schema bank version 1

aggregate Customer {
  key id: string(12)
  name: string(80)

  child Account [number: string(20)] unique {
    currency: string(3)

    child Txn [posted: timestamp desc, seq: int32] unique {
      amount: decimal(18,2)
    }
  }

  child Address [kind: string(1)] duplicate {
    line: string(80)
  }

  child Note ordered {
    text: text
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

### A child that may be an aggregate of its own

<!-- test: schema-language/06c-owned.olv -->
```text
schema parts version 1

aggregate Project {
  key id: string(8)
  name: string(40)
  child Task [no: int32] unique {
    title: string(80)
    owned "a task is never shared between projects"
  }
}
```

A child exists under one parent, is stored once per parent and goes when the parent goes. A thing
that other records refer to (parts that several projects use, with `ref Project/Part` in
another aggregate) is usually an aggregate of its own: stored as a child, a part used by two
projects is two copies, a rename reaches one of them, it cannot be stored before a project uses
it, and deleting a project deletes the only record of its parts. `schema check` warns where
another aggregate has a `ref` to a child type; it is a hint, never a refusal, and it is a guess
from the schema alone (a child that nothing refers to, or that is only referred to from its own
aggregate, is not flagged). **`owned "REASON"`** in the child says it belongs to its parent on
purpose and silences the hint for that type; the reason stays in the schema. See [Designing
aggregates](design-pitfalls.md#a-child-that-is-a-thing-of-its-own).

### Keys and times the server assigns

<!-- test: schema-language/06b-auto.olv -->
```text
schema ledger version 1

aggregate Account {
  key number: string(20)
  balance: decimal(18,2)

  child Posting [seq: int64 auto per_parent] unique {
    posted: timestamp auto commit_time
    amount: decimal(18,2)
  }
}

// A root with a composite key: the counter runs per account.
aggregate Entry {
  key account: string(20), seq: int64 auto per_parent
  memo: string(80)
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
* **In generated code** (`oliviadb codegen`, every language, `--api 2` drafts too): the new-node
  type of such a type has neither the `auto per_parent` key part nor the `auto commit_time`
  fields, and a typed insert goes to `.../+` by itself (`ModelType` has `auto_key`, `autoKey`
  or `autoKey()`; the answer's path has the value). With `returning` on an insert in a
  transaction the answer's `values` has the commit time. The reads show both fields. A
  repository's `save` (Spring) and `put` do not exist for such a type, because they need the
  key the server has not assigned yet.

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
    text: text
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
  home: ref Branch on delete restrict

  child Account [number: string(20)] unique {
    currency: string(3)
  }

  child Card [pan: string(19)] unique {
    account: ref ../Account on delete cascade
  }
}

aggregate Branch {
  key code: string(4)
  name: string(40)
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

### A delete that removes several records

One delete can remove more than the record it names: its children, and every record that holds a
`cascade` reference to something that goes. The rules are judged against **all of it**, so the
answer depends on the schema and the data only, never on names, declaration order or how many
cascades lie in between.

| A reference to a record that goes, held by | `restrict` | `cascade` | `keep` |
|---|---|---|---|
| a record that stays | refuses the delete | the holder goes too | the holder stays |
| another record that a cascade of the same delete removes | **refuses the delete** | goes anyway | goes anyway |
| a node of the same aggregate record that goes too | does not refuse | goes anyway | goes anyway |
| what the request names (the record or subtree being deleted) | does not refuse | goes anyway | goes anyway |

The second row is where OliviaDB is **stricter than PostgreSQL**:

<!-- test: schema-language/08-refs-cascade.olv -->
```text
schema bank version 1

aggregate Customer {
  key id: string(12)
  name: string(40)
}

aggregate Account {
  key id: string(12)
  owner: ref Customer on delete cascade
}

aggregate Payment {
  key id: string(12)
  customer: ref Customer on delete cascade
  account: ref Account on delete restrict
}
```

Deleting a customer with an account and a payment from it is refused with 409 (`referenced`):
`Account/a1 is referred to by Payment/p1 (account, on delete restrict)`. The answer names the
account that was to go, the payment that holds it and the field whose rule refuses (members
`target`, `existing`, `field`). Nothing is deleted. Two ways out:

* Say what should happen to the payment: `on delete cascade` (it goes with the account) or
  `keep` on `Payment.account`.
* Keep `restrict` and delete the payments first, in the same transaction:

    ```json
    {"ops": [{"op": "delete", "path": "Payment/p1"},
             {"op": "delete", "path": "Customer/c1"}]}
    ```

PostgreSQL 16.16, run with these three tables, deletes all three rows; with a longer cascade path to
the payment than to the account it refuses. Its manual says of `RESTRICT`: "This prevents the action
even if the state after the action would not violate the foreign key constraint"
([CREATE TABLE](https://www.postgresql.org/docs/18/sql-createtable.html)), and does not say how
that meets a cascade. Specification: [4.20](spec/schema.md#420-on-delete-when-one-delete-removes-several-records).

A **relationship without a field**, `ref NAME -> PATH [on delete RULE]`, written as a statement
in a type's body, is what imported DBDs' logical relationships become; the network API does not
serve native aggregates with such statements yet ([network API](network-api.md#native-aggregates)).
`oliviadb schema check` therefore refuses the statement in an aggregate with typed keys that is not an
imported definition (the server would answer every request of it with 501); declare a `ref` field instead.

### A reference as a key part

<!-- test: schema-language/08b-ref-key.olv -->
```text
schema parts version 1

aggregate Part {
  key no: string(8)
  name: string(20)
}

aggregate Item {
  key no: string(8)
  child Uses [part: ref Part on delete restrict] unique {
    qty: int32
  }
}
```

A key part may be a `ref`, which makes the child a **link** between two aggregates (many to
many): `Item/A/Uses/P1` says that item `A` uses part `P1`, and the part number is stored once,
in the key, so the key and a second field cannot disagree.

* **The target** is the root of an aggregate with typed keys and **one `string(n)` key part**
  of the default collation, named by its aggregate (`ref Part`). A child type, a relative path
  (`ref ../X`), a target with a composite or non-string key, `by`, `on erase cascade` and `optional`
  on a key part are refused by `schema check`, naming the part. Other targets are open.
* **Stored** as the target's key: the same bytes and the same order as a `string(n)` part, so
  a listing of the links is in key order and a `prefix` or `from` works as before. The part is
  shown as the key text in paths, in answers, in SQL (a text column, so
  `JOIN part p ON p.no = uses.part` reads the target by its key) and in generated clients,
  where it is `Ref<Part>` (api 2).
* **Checked on insert.** A key that names no node of the target is refused with 422, naming
  the part and the target, in a request and in a transaction (nothing is written). The key
  cannot change, so no later write checks it again.
* **`on delete`** is the rule of a `ref` field and uses the same reference entries:
  `restrict` (the default) refuses (409 `referenced`) a delete of a part that a link names,
  `cascade` deletes the links with it, `keep` leaves them with a key that names a node that
  is gone. Deleting the item deletes its links, which frees the parts.
* **Moves.** A link moves with its key (`move` under another parent keeps the part, and its
  reference entry follows, so the part stays protected at the new place); a move to another key
  names another part, which must exist (422 otherwise).
* **Not offered yet.** `include` answers a ref field, not a key part; the SQL catalogs show
  no foreign key on the column (they show none for a `ref` field either). Changing an existing
  key part from `string(n)` to a `ref` changes no stored byte, but `schema plan` reports it as
  a change of the key part's type, because the stored keys are not checked against the target.

### A reference by the value of an index

<!-- test: schema-language/08c-ref-by.olv -->
```text
schema bank version 1

aggregate Customer {
  key id: string(12)
  child Account [number: string(8)] unique {
    iban: string(34)
  }
}

index account_by_iban on Customer/Account(iban) unique

aggregate Payment {
  key id: string(12)
  account: ref Customer/Account by account_by_iban on delete restrict
}
```

A `ref` to a child holds the target's keys from the root (`C1/A1`), so it is wrong when a level
is added above the account or the account moves to another customer. **`by INDEX`** makes the
field hold the value of a unique index of the target instead (`DE02...`): the reference does not
depend on where the account is.

* **The index** is on the type the reference leads to, `unique`, not partial (`where`), with one
  part that is a field or key part (not a function of it), and the reference names its target
  absolutely (`Customer/Account`). `schema check` refuses anything else, naming the field. `by`
  is not offered on a key part, and `acyclic` and `part()` do not apply to such a field.
* **Checked on write** through the index, in the writing transaction: a value no node has is
  refused with 422 (naming the field, the index and the value). The value is stored in the
  form the index shows it (a number as its digits). Reads, SQL (a text column) and generated
  clients (text, not a typed `Ref`) show the value; `include` does not follow it, a `lookup` of
  the index finds the node.
* **`on delete`** is the rule of a `ref` field: `restrict` refuses the delete of the account,
  `cascade` deletes the referring nodes, `keep` leaves them with a value that names nothing (a
  node that gets the value later is not referred to by it).
* **The target may move.** A `move` of the account to another customer, or of its customer to
  another key, leaves the payments valid, and the delete rules follow the account to its new
  place; a `move` is refused only for nodes referred to by path or by key part.
* **The indexed value does not change while it is referred to.** A write that changes or removes
  `iban` of an account that a payment names is refused (409 `referenced`, naming the index and the
  payment); delete or re-point the payments first. (The alternative, rewriting the payments, would
  leave every old version of a payment naming a value that no longer exists.)
* **Cost:** one index read for each such field written. A path reference is the better choice when
  the target never moves and its path is what you read (a read that follows the reference costs
  one lookup more by index than by path; clients follow a path reference directly, and a
  reference by index with a `lookup`).
* **Changing a schema:** adding or removing `by`, or naming another index, changes what stored
  values mean, and `schema plan` refuses it as a breaking change.

### Changing the key of a record that is referred to

A key cannot change in place. To rename a record and keep every reference to it valid, move it
to its new key with **`rewrite_refs`**, in a transaction (`POST /v1/txn`):

```json
{"ops": [{"op": "move", "path": "Customer/C1", "to": "Customer/C9", "rewrite_refs": true}]}
```

The record and everything below it get the new key, and every `ref` value that leads to the
record or to a node below it is rewritten to the new path, in the same transaction: a `Payment`
that held `C1/A1` holds `C9/A1`. A reader sees the old key with the old references, or the new
key with the new ones (also `as_of` a version before or after the rename), never a reference to
a record that is missing. The referring records are found through the reference entries the
server keeps (no scan), and their indexes and listing entries follow. The answer says how many
were written (`rewritten`). This is the behaviour of `ON UPDATE CASCADE` on a foreign key
(PostgreSQL documentation, "Foreign Keys").

* `to` has the **same parent** as `path`; to move a record under another parent, use `move`
  without `rewrite_refs` (it refuses a record that is referred to).
* The referring records are written in the transaction, so they count against the transaction's
  limits: with more of them than `txn_limits.max_records` (16 unless raised, at most 256 by
  default) the rename is refused whole with 413 `txn-too-large` and nothing is written. Raise the
  limit for the rename. Renaming in steps, with the old key answering until the references are
  rewritten, is not offered yet.
* A reference by index (above) needs none of this: the value stays valid, and a plain `move` also works.
* The profile needs `delete` of the types in the subtree, `insert` at the new key and `update`
  of the `ref` field on every type that refers to it (403 naming the referring record otherwise).
* A reference that is a **key part** (above) is not rewritten, because the referring record's own
  key would change: a record that is referred to that way refuses the rename (409 `referenced`,
  naming it).
* The change stream shows the deletes and inserts of the renamed records and an update of each
  referring record, not a single rename event.

An example that runs: a payment follows the customer it refers to. The server is plain HTTP on a
local port, for a trial only.

<!-- test: guide-rekey/rekey.olv -->
```text
schema rekey version 1

aggregate Customer {
  key id: string(8)
  name: string(40)
}

aggregate Payment {
  key id: string(8)
  customer: ref Customer
}

profile app for service "app" {
  txn scope cross
  get    Customer/{id}
  get    Payment/{id}
  insert Customer
  insert Payment
  update Payment/{id} fields(customer)
  delete Customer/{id}
}
```

<!-- test: guide-rekey/00-server.sh -->
```sh
(umask 077; openssl rand -hex 24 > api-key)
cat > config.json <<EOF
{"listen": "127.0.0.1:8080", "dir": "data", "schema": "rekey.olv",
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key "$(cat api-key)")",
               "tenant": "demo", "principal": "app", "scopes": ["read", "write"]}]}
EOF
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 150); do curl -fsS http://127.0.0.1:8080/readyz >/dev/null 2>&1 && exit 0; sleep 0.2; done
echo "the server did not start: see server.log" >&2; exit 1
```

<!-- test: guide-rekey/10-rename.sh -->
```sh
auth="Authorization: Token $(cat api-key)"; u=http://127.0.0.1:8080/v1
post() { curl -fsS "$u/$1" -H "$auth" -H 'content-type: application/json' -d "$2"; }
post aggregates/Customer/C1 '{"fields": {"name": "Ada"}}' >/dev/null
post aggregates/Payment/P1 '{"fields": {"customer": "C1"}}' >/dev/null
post txn '{"ops": [{"op": "move", "path": "Customer/C1", "to": "Customer/C9", "rewrite_refs": true}]}'
echo
# The payment leads to the new key, and the old key is gone.
curl -fsS "$u/aggregates/Payment/P1" -H "$auth" \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d["fields"]["customer"] == "C9", d'
test "$(curl -sS -o /dev/null -w '%{http_code}' "$u/aggregates/Customer/C1" -H "$auth")" = 404
```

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
  name: string(80)
  kind: enum { person = "P", company = "C", trust = "T" }
  variant on kind {
    person         { birth_date: date pii }
    company, trust { reg_no: string(20)  country: string(2) }
    "X"            { legacy: bytes(40) }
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

**`placement`** after a `ref` field of a child type (`person: ref Person on delete restrict placement`) says
that the child places the referenced record in this hierarchy, and adds the reverse index that finds every
place (`Family_Child_person`). See [one record in several hierarchies](multiple-hierarchies.md).

## Indexes

Every kind of index, with when to use each, is on the [Indexes](indexes.md) page.

<!-- test: schema-language/10-indexes.olv -->
```text
schema shop version 1

aggregate Customer {
  key id: string(12)
  name:  string(80)
  email: string(120)

  child Order [placed: timestamp desc, seq: int32] unique {
    total:  decimal(18,2)
    status: enum { open = "O", paid = "P" }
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

`index NAME text on TYPE-PATH(FIELD [pii], ...) [language en|none]` declares a
[full-text index](full-text-search.md): records ranked by the words in up to 8 `string` or `text`
fields, searched with `POST /v1/text-search/{index}` under the same `search` grant.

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

  name:   string(80)  pii(name)
  tax_id: string(12)  pii(tax_id)

  child Txn [posted: timestamp desc, seq: int32] unique {
    amount: decimal(18,2)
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
| `expires at FIELD`, `expires DURATION after FIELD` | nodes of this type expire: [Expiry](#expiry) | acted on |
| `acyclic` (after a `ref` field) | the references of the field never form a cycle: [Acyclic references](#acyclic-references) | acted on |
| `check NAME: EXPRESSION` | a rule every write of a node of this type must satisfy: [Check rules](#check-rules) | acted on |
| `listing index [include (FIELDS)]` | [above](#indexes) | |
| `code N` | the type's code in stored keys (0 to 65535) | set by the server when the type is first deployed; written only to keep the code of an imported type |

Durations are a whole number and a unit: `ms`, `s`, `min`, `h`, `d`, `w`, `y` (`400d`, `7y`).

`ims { ... }` statements (on aggregates, types, fields, references and indexes, and
`ims aggregate { ... }`) carry the attributes of an imported IMS definition as JSON, so that it
exports back unchanged; you do not write them by hand.

### How long history is kept

`history DURATION` on an aggregate (`history 7y`, `history 30d`) is the retention setting. The server keeps old
versions for the **longest** `history` of the aggregates it serves, and for at least one day when that is
shorter or none is declared. Maintenance gives older versions up; after that a read as of them is 410 `gone`
with `oldest_version` and `oldest_time`, never an older or a newer state. `GET /v1/capabilities` answers the
window as `limits.history_ms`. A longer `history` declared today does not bring back versions already given up,
and history takes disk space in proportion to the writes in the window.

### Acyclic references

<!-- test: schema-language/11d-acyclic.olv -->
```text
schema bom version 1

aggregate Item {
  key id: string(12)
  name: string(40)
  part: ref Item on delete restrict optional acyclic   // the part this item is made of
}
```

**`acyclic`** after a `ref` field that leads to its own type (a part refers to a part: a bill of
materials) says that its references never form a cycle. A write that would close one is refused with
**409**, `reason: "cycle"` and the member `cycle`, the paths in order with the node first and last
(`["Item/C", "Item/A", "Item/B", "Item/C"]`); a node that refers to itself is the shortest cycle.
Nothing is written. Two writes that close a cycle from two sides at once (A to B and B to A) cannot both
commit: the nodes a check walks are read by its transaction, so one conflicts and, retried, is
refused. The walk is at most **1000 hops**: a write that needs more is refused with 409,
`reason: "acyclic-limit"`, because a chain that long cannot be shown to end. Every write of the
field costs one node read for each hop (on a loopback server in a debug build, a write 10 levels deep took
about 5 ms and one 1000 levels deep about 15 ms, round trip included); without `acyclic` the field is
not walked and costs nothing. Without the option cycles stay accepted, as a graph of references
may need them. Nodes stored before the declaration are not walked until they are written (`schema
plan` says so). A ref to another type, or any other field, with `acyclic` is refused by `schema
check`.

### Named conditions

`condition NAME: [after] EXPRESSION` in a node type declares a condition a write asks for with
`"require": ["NAME"]`; see [Conditions on a write](write-conditions.md#conditions-declared-in-the-schema).
It uses the expression language of the check rules below, and is enforced only when asked for
(`spec/schema.md` 4.21).

### Check rules

<!-- test: schema-language/11c-check.olv -->
```text
schema bank version 1

aggregate Customer {
  key id: string(8)
  child Account [no: string(8)] unique {
    balance:   decimal(9,2)
    overdraft: decimal(9,2) optional
    status:    enum { open = "O", closed = "C" }
    owned "an account belongs to its customer"
    check funds:           balance >= -coalesce(overdraft, 0)
    check closed_is_empty: status = closed implies balance = 0
  }
}

aggregate Payment {
  key id: string(8)
  cust: ref Customer on delete keep
  acct: ref Customer/Account on delete keep
  check same_customer: part(acct, 1) = cust     // the account belongs to the customer
}
```

**`check NAME: EXPRESSION`** declares a rule the nodes of a type must satisfy on every write
(insert, update, a transaction, a bulk load, an applied proposal), so that a program that
forgets it cannot store bad data. A write that leaves a node breaking a rule is refused with
**422**: the answer has `reason: "check-failed"`, the member `rule` with the rule's name and the
`path`, and nothing is written. The expression is specified in the
specification (`spec/schema.md` 4.13):

* **Operands:** fields and key parts of the node by name, numbers, strings, `true`, `false`, `null`,
  enum members by name (`status = closed`), `part(ref, n)` (the n-th key of a reference's value,
  from 1: `C1/A1` is `C1` and `A1`), `coalesce(a, b, ...)`.
* **Operators:** `= != < <= > >=`, `+ - *` (exact for decimals, no division), `is null`,
  `is not null`, `not`, `and`, `or`, `implies` (the lowest). Write `a - b` with spaces: a name may
  hold a hyphen. A rule ends at the end of its line, unless the line ends with an operator or inside
  parentheses.
* **Null is as in SQL.** A comparison with null is unknown, `and`, `or` and `not` follow the
  three-valued tables, and **a node satisfies a rule unless it is false**: PostgreSQL 16, "Check
  Constraints" (5.5.1): "a check constraint is satisfied if the check expression evaluates to true or
  the null value". So `balance >= -overdraft` lets a node with no overdraft through; write
  `coalesce(overdraft, 0)` to say that no overdraft means zero, or `overdraft is not null` to require it.
* **A rule and a mask.** A refused write says that a rule does not hold. A profile that does not see one
  field of a rule (`mask`, `except`) and may update another therefore finds the hidden value by trying
  values. `oliviadb schema check` warns of such a pair; keep the two fields out of one rule, or do not
  grant the update.
* **Scope.** A rule sees the one node it is written in, as the write leaves it. It does not see the
  node's earlier value, its parent or children (rules over a subtree and rules about a change, such as
  "a closed account does not move", are not there yet). A field the server fills in
  (`auto commit_time`) reads as null. Nodes stored before a rule was added are not checked until they
  are written; `schema plan` says so. The rules of a type are in the catalog (`checks`).
* **Size.** A rule or condition has at most 4,000 words, values and signs, and at most 64
  operators one inside another. Every `and`, `or`, `+`, `-` and `*` of a chain is one: 64
  comparisons joined by `and` are the most, 65 are refused. Write them as several rules (every
  rule of a type is checked), or group a long chain in parentheses, which makes it less deep:
  `(a or b) or (c or d)` is two operators deep, `a or b or c or d` three. `not`, `-` and
  `coalesce` count too, and parentheses, `not`, `-`, `implies` and `coalesce` together nest at
  most 129 deep.
* **`schema check`** refuses a rule that names no field, is not true or false, compares what
  cannot be compared, or uses `part` beyond the levels of the reference.

**How long a rule may be.** An expression of a `check` rule or a `condition` has at most 4,000
words, values and signs, and nests at most 64 levels. A chain counts by its length: 64
comparisons joined by `and` (or `or`, or 64 terms joined by `+`) are taken, 65 are refused with
`the rule nests more than 64 levels deep`; each `not` is a level too. Split a longer rule into
several rules of the same node type: every `check` rule is applied on every write. A long
condition splits the same way into several conditions, which a write names together in
`require`.

### Expiry

<!-- test: schema-language/11b-expires.olv -->
```text
schema sessions version 1

aggregate Session {
  key id: string(20)
  owner: string(20)
  valid_until: timestamp optional
  expires at valid_until                    // the node's own field

  child Code [n: int32] unique {
    created: timestamp auto commit_time
    expires 15min after created             // a field plus a duration
  }
}
index session_owner on Session(owner) unique
```

**`expires at FIELD`** or **`expires DURATION after FIELD`** in the body of a root or a child
type: `FIELD` is a `timestamp` field of the type itself; a node expires at its value, plus the
duration with `after`. `auto commit_time` on the field makes the expiry run from the commit.
A node whose field has no value (an `optional` field) never expires, and neither does one whose
field is exactly `1970-01-01T00:00:00Z`: that is what a node older than a required timestamp without a
`backfill` reads. To end a node at once, set the field to the current time or delete the node.
Changing the field moves the instant, so an update can extend a node until it is removed.

A field that turns required with a `backfill` expires the nodes without a value at the backfill:
give a time in the future, or keep the field `optional` for nodes that are to stay.

* **Reads.** From the instant on, a read does not return the node, whether or not it has been
  removed yet: a path read is 404, and a listing, a count, a tree, a search, an index lookup and
  a SQL table leave it out. The clock is the server's. A node takes its subtree with it, whatever
  the types of the descendants say. A read as of a past version (`as_of`) uses the time of that
  version, so it shows what a reader then saw: **expiry is not erasure**, old versions stay
  readable until the `history` window has passed, and a data subject's data is destroyed by
  [erasure](network-api.md#native-aggregates), not by expiry.
* **Writes.** A write finds an expired node absent. An insert of its key succeeds and replaces
  it with its subtree; an update, a delete and an insert below it are 404; a value of a unique
  index that only an expired node holds is free; a `ref` to an expired node is refused as a ref
  to nothing.
* **Removal.** The server's maintenance pass removes expired nodes with their subtrees as
  ordinary deletes: index and reference entries go, the `on delete` rules of references apply,
  and the change stream has a `delete` record with `"expired": true`, which a consumer tells
  from a user's delete. A pass examines a bounded portion of the nodes and deletes at most 100
  expired roots in a commit, from where the last pass stopped, so a large number of expirations
  at once does not hold up other writers; until a node is reached it is hidden, not yet gone,
  so the storage it uses is freed later than it is hidden (the time depends on how many nodes
  the aggregates hold, not on how many expired). `oliviadb_expiry_nodes_total{aggregate,state}`
  counts nodes hidden from reads (`hidden`) and removed (`removed`),
  `oliviadb_expiry_scanned_nodes_total` the nodes the removal examined, and
  `oliviadb_expiry_blocked_nodes` the subtrees the last pass could not remove (a delete rule
  refused it).
* **Refused by `schema check`.** A field that is not a `timestamp` of the type, `after` with a
  duration of zero, `expires` in an aggregate imported from DL/I (programs do not expect
  segments to disappear), and an `on delete restrict` reference to a type that expires (an
  expired node could not be removed while it is referred to; `cascade` and `keep` are fine).
  `schema plan` lists a change of an expiry: nodes that are expired under the new rule
  disappear at once.
* **What the other systems do.** Amazon DynamoDB's TTL is an attribute holding a time; an item
  without it is left alone, deletion comes later, and the delete is marked in the stream as a
  service deletion ([Using time to live (TTL) in
  DynamoDB](https://docs.aws.amazon.com/amazondynamodb/latest/developerguide/TTL.html)); it still
  returns an expired item until it is deleted and advises a filter. Here an expired node is
  never returned. In Cassandra `USING TTL` sets a time to live in seconds for the written
  values, "A TTL of 0 is equivalent to no TTL" and values never expire by default ([CQL, Data
  Manipulation](https://cassandra.apache.org/doc/latest/cassandra/developing/cql/dml.html));
  expired values are not returned. Here the expiry is a field and a duration in the schema, not
  a number given with each write.
* **Not yet.** The binary change frame has no flag for an expiry (the JSON stream has); DL/I
  segments do not expire; the agent state's own TTL (`docs/features.md`) is a separate feature.

## Views: a stable name for moving data

A view names some fields of one node type, and the keys above it, so that programs query the name
rather than the place in the tree:

<!-- test: schema-language/15-view.olv -->
```text
schema plant version 1

aggregate Project {
  key pno: string(8)
  child Commit [part: string(8)] unique {
    qty: int32
  }
}

view commitment {
  from Project/Commit
  part_no = part, project_no = ../pno, qty = qty
}
```

`SELECT part_no, project_no, qty FROM commitment` then reads it. If commitments move under parts,
only the body changes, and the same query answers the same rows:

<!-- test: schema-language/15b-view-moved.olv -->
```text
schema plant version 2

aggregate Part {
  key pno: string(8)
  child Commit [project: string(8)] unique {
    qty: int32
  }
}

view commitment {
  from Part/Commit
  part_no = ../pno, project_no = project, qty = qty
}
```

* A column is a field or key part of the viewed type, or, with `../` once per level up, a key part of an
  ancestor. A field of an ancestor, joins, filters and writes are not offered.
* The view shows what the profile shows of the base table: masked values stay masked, a hidden field's
  column is not there, row rules hold.
* `schema check` refuses a view that names nothing; `schema plan` refuses to drop a view or a column and
  to change a column's type.
* Views are in SQL (`public` schema) only, for now; the native and HTTP API and generated clients have
  none. Moving the stored data is a separate step.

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
  name:   string(80)  pii(name)
  tax_id: string(12)  pii(tax_id)
  region: string(4)

  child Order [placed: timestamp desc, seq: int32] unique {
    total: decimal(18,2)
    note:  text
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
| `txn scope cross [max N records] [on (A, B, ...)]` | a transaction writes any records the profile may write, all or none: at most `N` records (else 413; without `max` the server's bound, 100 by default), of the aggregates `on` names. Services may say it; agents only with `propose` grants (an agent with the scope and no `propose` grant is refused: the scope could never be used); imported PSBs say it without `max` and `on` (a DL/I sync point commits every record the program changed). The server's `"cross_txn": false` refuses such service and agent profiles at start | |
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

**A masked optional field with no value.** A mask hides whether a value exists: where the field
has no value, a reader under the mask gets `""` (as a stored empty value would show), over HTTP and
in SQL. For that reader `WHERE tax_id IS NULL` finds nothing and `count(tax_id)` counts the row;
a reader without the mask sees the field absent and `NULL`. Test: `a_masked_optional_field_with_no_value_is_shown_as_empty` in the same file.

### A delete under rows

A delete takes the node's descendants and what `on delete cascade` rules take with it. Under a
profile with `rows` rules all of them must be records the profile sees: if the rules hide one,
the whole delete is refused with **403** and nothing is written. The answer says only that the
record has dependents this profile may not delete; it does not name them, their type or their
number. A principal whose profile has no `rows` rule can delete the record. The check adds no limit of its own: a delete too large
for one transaction is refused with 413 as for any profile; delete the records below the node
first. Expired nodes are absent and are not counted
([upgrade notes](upgrade-0.7.md#a-delete-that-takes-hidden-records-is-refused)).

A `move` with `rewrite_refs` writes the records that refer to the moved node, so it is refused
in the same way when the rules hide one of them.

### Rows that follow a ref

<!-- test: schema-language/12c-rows-via.olv -->
```text
schema ledger version 1

aggregate Customer {
  key id: string(12)
  branch: string(4)
}

// Postings are an aggregate of their own that refers to the customer.
aggregate Posting {
  key id: string(20)
  customer: ref Customer
  amount: decimal(18,2)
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
update whose result the rule would not admit, such as a posting with no reference, is refused
(403). A posting that refers to a customer of another branch is answered like one that refers to
a customer that does not exist (422), so the answer does not tell which it is. The profile must have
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
  name: string(40)
}

aggregate Posting {
  key id: string(20)
  customer: ref Customer on delete restrict on erase cascade
  amount: decimal(18,2)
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
  branch: string(4)
  name: string(40)
}

aggregate Posting {
  key id: string(20)
  customer: ref Customer on delete restrict on erase cascade
  amount: decimal(18,2)
}

aggregate Note {
  key id: string(20)
  customer: ref Customer
  text: string(80)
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
h() { printf '%s' "$1" | oliviadb-server --hash-key -; }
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
# A posting of a customer of branch B2 is refused as one of a customer that does not exist (422).
test "$(as teller -X POST "$OLIVIADB_URL/v1/aggregates/Posting/P3" -o /dev/null -w '%{http_code}' \
  -d '{"fields": {"customer": "C2", "amount": "1.00"}}')" = 422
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
  balance: decimal(18,2)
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
server stopped between the two, the replay names the version it read). A client library sends the
key with the request and resends under it after a 429, 503 or 504; the library's page says how to
set it.

* **One-node writes.** `POST`, `PUT`, `PATCH` and `DELETE` of `/v1/aggregates/...` (the native
  WRITE) take the header or parameter too; the MCP tool `aggregate_txn` takes `idempotency_key`.
  The SQL projection of a schema is read only and takes no key.
* **Durable.** A replay is answered only when the first request's writes are synced and, with a
  standby that must confirm them, confirmed: after a 504 `outcome-unknown`, a repeat is 504 until
  then. The record is data like the writes, so restarts, failovers, backups and restores keep both.
* **Asking.** `{"idempotency_key": "post:R-1001", "lookup": true}` with no `ops` answers the stored
  result (`"replayed": true`), 409 `in-progress` while a request with the key runs, or 404
  `not-found`: then nothing committed under the key and sending the request is safe. A key without
  the read scope gets from a lookup each operation, its counts and an empty `values`, and no `path`:
  a replay, which has the request, answers the paths.
* **Retention.** After `keep`, the key is free again and the server's maintenance removes the record.
* **Erasure.** Stored results that hold a data subject's values are sealed under the subject's key.
  After the subject is erased, a repeat or a lookup still answers 200 (the request was committed and is
  not run again) with `"erased": true`, `"results_omitted": true` and results without `value` and
  `values`.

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

### Naming a node by its type

Type names are unique in an aggregate, so a path may leave levels out: `Customer/{c}/**/Account/{a}`.
The `**` before `Account` stands for whatever is between the customer and the account. When a later
schema puts a `Contract` between them, this text still means the account, in a grant and in a request,
and a full path (`Customer/{c}/Account/{a}`) no longer does.

<!-- test: schema-language/14-by-type.olv -->
```text
schema bank version 1

aggregate Customer {
  key id: string(12)
  child Contract [no: string(8)] unique {
    child Account [number: string(8)] unique {
      balance: decimal(18,2)
    }
  }
}

profile teller for service "teller" {
  get Customer/{c}/**/Account/{a} scan
  update Customer/{c}/**/Account/{a} fields(balance) scan
}
```

* **A grant** in this form is the grant with the levels written out and any key at them
  (`Customer/{c}/Contract/*/Account/{a}`): no more access, filled in from the schema that is loaded.
* **A request** (`GET /v1/aggregates/Customer/C1/**/Account/A1`) finds the node and answers as for
  its full path, which the answer shows. A key is unique only under its parent, so two contracts may
  both hold an account `A1`: the request is refused (409 `ambiguous-path`) and names both.
* Inserting names the parent. A list is not offered in this form. Finding the node reads the levels
  left out: at most 1000 of their nodes, else 422.
* Generated clients build full paths: after a change of the tree they are regenerated.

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
    total: decimal(18,2)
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

**Allowed:** a new field; renaming a field (`renamed from`; its number stays); removing a
field no profile names; a new child type, anywhere among its siblings; widening an `enum`; a new
or changed index (built from the data, see below); a new or changed profile.

An index added to existing data is built from it in the background, and a new `unique`
index is refused over duplicates, naming the two records. `oliviadb schema plan --against` reads the values
of a store or server directory and refuses such a step; where it cannot read them (the other side is a
schema file) the line says that it did not check. A server that is started with such a schema anyway
stops with the same message and does not serve any tenant: start it with the previous schema file,
change or delete one of the two records, then deploy again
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
number to a field of another type; removing **or renaming** a field that a deployed profile grants or names in a row rule or mask; making a fixed layout
shorter; changing a variant's discriminator or moving a value to another case; removing a type
or moving it under another parent; changing a type's code; removing an aggregate; changing
`placement` or `partition`; making an index unique; changing the kind of a type's twins
(`ordered`, `duplicate`, `unique`); widening a field (`string(20)` to `string(40)`,
`decimal(9,2)` to `decimal(18,2)`, `int32` to `int64`): that is a different layout, so add a
new field and copy the values.

A field a deployed profile names is renamed or removed in two versions, because the callers of the deployed version
still send the old name: first a version whose profiles no longer name the field (`plan` warns that the profile loses
access), then, when the callers have moved, the version that renames or removes it. To keep access under the new
name, grant it again in the second version or a third.

Version 1:

<!-- test: schema-language/14-v1.olv -->
```text
schema shop version 1

aggregate Customer {
  key id: string(12)
  name:   string(80)
  status: enum { active = "A", closed = "C" }
}
```

Version 2 renames a field, widens the `enum`, adds a field and a child type:

<!-- test: schema-language/14-v2.olv -->
```text
schema shop version 2

aggregate Customer {
  key id: string(12)
  full_name: string(80) renamed from name
  status:    enum { active = "A", closed = "C", frozen = "F" }
  email:     string(120)

  child Note ordered { text: text }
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
(exit code 3), each change named:

<!-- test: schema-language/15-v3.olv -->
```text
schema shop version 3

aggregate Customer {
  key id: int64
  full_name: int32
  status:    enum { active = "A", closed = "C", frozen = "F" }
}
```

<!-- test: schema-language/15-plan.sh -->
```sh
oliviadb schema plan 15-v3.olv --against 14-v2.olv || test $? = 3
```

<!-- test: schema-language/15-plan.out -->
```text
REFUSED node Customer: key part id: type, collation or direction changes (string(12) -> int64)
REFUSED field Customer.full_name: type change string(80) -> int32 is not allowed (only an enum gains members); add a new field with a new number and copy the values (number 1)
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
