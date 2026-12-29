<!-- SPDX-License-Identifier: Apache-2.0 -->
# Typed models and queries in the SDKs

**Status: implemented in the four SDKs for 0.1.2 (`oliviadb codegen --lang rust|ts|python|java`); the Java runtime interface is number 2 since 0.4.0 (section 4).**

Applications name OliviaDB data through the schema's own types: `Customer`, its `Account`s,
their `Txn`s. No SDK call takes a path as a string or options as a map of strings. This
document is the contract the four SDKs (Rust, Java, TypeScript, Python) and the generator
share: what is generated from a schema, what each operation sends over the network API
(`docs/network-api.md`, "Native aggregates") or the native protocol (`native-protocol.md`),
and how the names and types of a schema become names and types of each language.

Throughout, the example schema is `schema/examples/bank.olv`.

## 1. Generation

```sh
oliviadb codegen --lang rust|java|ts|python [--profile NAME] [--out DIR] [--sdk ...] schema.olv
```

* **Without `--profile`**: the model of the whole schema (every aggregate, child type,
  field, index), for services that hold an administrator's key or that read under several
  profiles. The server still enforces the caller's profile: an operation outside it is
  answered 403, as today.
* **With `--profile NAME`**: the profile is the contract (`oliviadb schema client` is another
  name of this command that requires `--profile`): a node type has the fields the profile shows
  (masked fields as strings, fields some grant does not show optional, `except` fields absent),
  and only granted operations exist on a path. A `get A/{id}/**` grant makes every type of the
  subtree readable by its own path, with its own subtree, as the server serves it. An ungranted operation does not compile (Rust, Java, TypeScript) or is
  absent from the generated class or not among the path's grant classes (Python, checked by
  mypy in the tests).
* Output: Rust a crate on the `oliviadb` crate; Java a source set (package from `--package`,
  default `com.oliviadb.gen.<schema>`) on `oliviadb-client`; TypeScript one module on
  `@olivia-db/client`; Python a package on `oliviadb`. Generated code holds no network code:
  everything runs in the SDK's runtime (section 4).
* **Whole schema and what the server shows.** Without `--profile` a node type has every field
  as declared. When an answer lacks a field (the caller's profile does not show it) or shows it
  masked, decoding fails with an error naming the type and the field: generate with the
  caller's `--profile` to get the types that profile reads. A field is never filled with a
  default the server did not send.
* Every generated module records the schema name and version and, per node type, its layout
  hash (`schema.md` 4.1) and its fields as (number, name, type), the type written as type
  descriptors write it (`native-protocol.md` 5: `string(80)`, `decimal(18,2)`, the canonical
  JSON of an enum or a reference). A node written with another layout of its type (stored
  before a schema change, or after one the code does not know yet) is read **by field
  number** (`schema.md` 4.5), from that layout's fields: the descriptor over the native
  protocol, `GET /v1/layouts/{id}` over HTTP (`{"id", "node_type", "fields": [{"number",
  "name", "type"}]}`, read scope, 404 for an id the registry lacks; fetched once per layout
  and connection). A client may check the code against the server before its first use:
  `GET /v1/data/catalog` (read scope) answers `schema: {name, version}`, the schema the server
  serves, and per aggregate the node types with their current `layout` id (`sha256:<hex>`, the
  id `GET /v1/layouts/{id}` takes). A name or version other than the generated module's, or a
  type whose current layout id differs from the module's layout hash, means the module and the
  server disagree; what a client then does (refuse, warn, ignore) is its own setting. The
  catalog lists only the types the caller's profile covers, and says of each which fields it
  reads and writes (`native-protocol.md` 5, "The data catalog"). A field the writer's layout lacks gets the value the server showed for it
  (the deployed layout's default) or, when it showed none, its type's default (`schema.md`
  4.5); a field the model lacks is ignored; a field renamed under the same number is read
  under the model's name. Types must agree under the same number, except that an `enum` may
  have been widened (every written member, name and stored value, still in the model's) or the
  written one is the widened (every member of the model, name and stored value, is in the written
  enum: code a version behind reading a newer node), and a `ref` reads as its target's path either
  way. In the second case only a node whose value is a member the model lacks is a `SchemaMismatch`,
  naming the type, the field, its number, the member and the layout; the other nodes, and a listing
  of them, read. `string(n)` or `string(n chars)` and `string(m chars)` of the same collation with m at least n
  read as each other, whichever of the two was written (the widening of `schema.md` 4.17: the value
  is the same string in both). A client that checks a value before sending it counts a `chars`
  limit in Unicode scalar values (`schema.md` 4.17), not in UTF-16 units or bytes, and refuses a
  longer one as the server does (422, `field` and `limit`). A conflict (another type, length or scale) is a
  `SchemaMismatch` error naming the type, the field, its number and both types; a layout
  neither the connection nor the server can describe is one too. Nothing is decoded by guess.
  A schema may be numbered in more than one place (`schema.md` 4.22). When the writer's layout
  holds a field name of the model under another number than the model's, the client asks the server
  for the model's own layout (`GET /v1/layouts/{id}`, `LAYOUT_GET` over the native protocol; a
  layout the connection already describes needs no request). If the server does not have it, the
  numbers were given in two places: `SchemaMismatch` naming the type, the field and both numbers.
  A client that cannot make the request at that point refuses in the same way.
  Key parts are not checked against the writer: a key change makes another type and is
  refused by `schema plan`. Writes always send the generated code's fields, which the server
  writes with the deployed layout, so an update of an older node writes it back in that
  layout.

### 1.1 Several profiles in one unit (from 0.7.0)

`--profile A --profile B` (two or more) generates one unit for a program that holds several keys:
one module per profile, named by the profile's name in the language's case for a module, with that
profile's paths, `Db` and grants, and beside the modules the types the profiles share. A module
offers exactly what `--profile` of that one name offers.

* **What is shared is decided for each generated type on its own.** The read model of a node type
  (with the enums of its fields) is one type for the profiles that read the node type when at least
  two do and all of them see it alike: the same key, the same fields with the same types, masks and
  optionality, the same types behind its references, and child collections of a tree read whose
  models are themselves shared. What a profile may write does not count. The patch type is shared
  when the model is and the profiles may change the same fields; the new-node type goes with the
  model. Operations are never part of a shared type. Where a profile sees fewer fields or masked
  values, the types stay different on purpose: a masked value must not pass for the stored one, and
  no conversion between the two is generated. The generator prints one line for each model or patch
  type that two or more profiles have and do not share, naming the type, the profiles and the first
  difference.
* **A shared type is data only.** It holds no grants. Path constructors are on each module's path
  type, for shared and unshared types alike: `app::CustomerPath::key("42")`
  (`app.CustomerPath.key("42")`), `::all()`, and `::node(&model)` (`.node(model)`), the path of a
  model that was read, under that module's grants. So a function that takes a `Customer` serves
  both profiles, and what each may do stays checked by its module's types. Paths, `Db`, condition
  enums, `Index`, search and watch types belong to their module.
* **Names.** Generation stops, naming the profiles or the profile and the type, when two profiles
  give the same module name, or a module name is the name of a generated type or a word the unit
  itself uses.
* **Output.** Rust: a crate with the shared types at its root and `mod` per profile; Java: the
  shared records in the base package and a subpackage per profile; TypeScript: `shared.ts` and one
  module per profile; Python: a package with `shared` and one module per profile. `--package` names
  the crate or package; with `--lang ts` the files are named by the profiles and it is refused.
* **What differs from a unit of one profile.** A reference is `Ref<T>` without a typed key
  (`XPath.of(ref)` names the node); in Python and Java what is not part of a shared class has the
  module's own name (`CustomerCondition`, and `CustomerPatch` where the patch is not shared); in
  Java the search and change unions are interfaces that are not `sealed`, because a shared record
  implements them from another package.
* `--profile` given once generates what it always did, byte for byte. Several profiles are for the
  version 1 facade: with `--api 2`, with `--spring` and with `--lang openapi` they are refused.

## 2. What is generated per node type

For a node type `T` (an aggregate root or a child type):

| item | Rust | Java | TypeScript | Python |
|---|---|---|---|---|
| model: fields and, for tree reads, child collections | `struct Customer { id, name, .., accounts: Vec<Account>, cards: Vec<Card>, notes: Vec<Note> }` | `record Customer(String id, String name, .., Children<Account> accounts, .., Path path)` (the last component is the node's own path, section 4) | `interface Customer { id: string; name: string; ..; accounts?: Account[] }` | `@dataclass(frozen=True) class Customer: id: str; name: str; ..; accounts: list[Account]` |
| key | `CustomerKey { id }` | `Customer.Key(String id)` | `{ id: string }` | `Customer.Key(id=...)` |
| node path (one node) | `CustomerPath` | `CustomerPath` | `CustomerPath` | `CustomerPath` |
| collection path (a type under a parent) | `Coll<Account>` | `AccountColl` | `AccountColl` | `AccountColl` |
| description the runtime decodes and writes the type by | not generated (derives and impls) | `Customer.TYPE`, a `ModelType` built from `FieldType` descriptors (`FieldType.string(16)`, `FieldType.INT32`, ..): `ModelType.of(name, layoutId).key(..).field(n, name, type).child(..).build(row -> new Customer(..))` | not generated (the module's table) | not generated (the dataclass's table) |
| patch (fields to set, numbers to add) | `AccountPatch` | `Account.Patch` | `AccountPatch` | `Account.Patch` |
| new node (all fields of the type) | `NewAccount` | `Account.New` | `NewAccount` | `Account.New` |

Child collections in a model are filled by tree reads only; a node read leaves them empty
(Rust `Vec::new()`, Java `List.of()`, TypeScript and Python `[]`; the TypeScript interface
types them optional as `accounts?: Account[]`, while the SDK still returns `[]`), and the
model says which it was (`is_tree` / `isTree`).

**Names.** A type keeps the schema's name (`Customer`, `Txn`). A field keeps its name in the
language's case (`tax_id`: Rust and Python `tax_id`, Java and TypeScript `taxId`). A child
type gives two path steps: its node step, the type's name in the language's case with the
key parts as arguments (`account("1001")`, `txn(posted, seq)`), and its collection step, the
plural (`accounts()`, `txns()`), formed by appending `s` (`es` after s, x, z, ch, sh; `ies`
for a consonant and `y`); `--plural Txn=transactions` overrides one. A name that collides with
a word of the language or of the runtime (`type`, `class`, `get`) gets a trailing `_`, and
so does a generated member whose name a field of the schema has (the compare method
`<field>_cmp`, the add member of a patch `add_<field>`): the field keeps its name. Two names
of the schema that would give one member are refused, naming both, and nothing is written: a
field and the list of a child type (`notes` and `child Note`; `--plural Note=WORD` or a field
rename is the way out), two child types with one plural, two fields (`key` and `key_`,
`ab_c` and `abC`), two enum members that differ in case only (where the language writes them
in one case), and a type named like a class generated for another type (`<Type>Path`,
`<Type>Coll`, `<Type><Field>` of an enum field). The same holds for every name the generated code of one language declares: a type or a file
declared twice (two node types whose derived names are one) is refused, naming both, and so is
a type whose generated name hides a name of the language or of the runtime that the code uses
(a node type `String` in Java or `Self` in Rust). Two child types of one node whose names are
the singular and the plural of each other are refused for Rust, TypeScript and Python; Java,
where the two methods differ in their parameters, accepts them with a warning in 0.7.1 and
refuses them from 0.8.0.

**The discriminator carries its case.** A field with `variant on` is typed by its cases, not by a
plain enum: `kind: CustomerKind` where `CustomerKind::Retail { birth_date }` and
`CustomerKind::Corporate { reg_no }` (an enum member without a case has no fields). Reading it
says which case the node is and gives that case's fields; a patch that sets it gives the new
case's fields with it, as the network API requires. A case field is read as required when every
read the profile grants shows it unmasked, and reads and inserts then use the same case types;
where they differ (a case field a read leaves out or masks) inserts have case types of their own,
and the generator says which field differs and what to change in the profile.

**Optional fields.** A field declared `optional` (`schema.md` 3) is read as the language's
"maybe" type, and the type table below gives the type of its value: Rust `Option<T>`, Java a
`@Nullable` record component (`null` is no value, as for a field a profile does not show),
TypeScript `T | null`, Python `T | None`. The server sends `null` for an absent field; a member
that is missing from the answer reads as absent too. A field that an older layout lacks and that
is optional now reads as absent. `New<T>` takes the optional field as the "maybe" type and
leaves an absent one out (Java's `newNode(..)` builder leaves an optional field not set absent;
a required field not set is an error: `build()` throws `IllegalStateException` naming each such
field, and the builder fills no default, no `""`, `0`, epoch or first enum member, as the Rust,
TypeScript and Python types do not offer a `New` without it). A patch tells three things apart for an
optional field: leave (not named), set (a value) and **clear**: Rust `AccountPatch::new().clear_nick()`,
Java `Account.Patch.clearNick()`, TypeScript `{ set: { nick: null } }`, Python
`Account.Patch(nick=None)` (the patch's fields default to the sentinel `UNSET`, so `None` is a
request to clear). A required field cannot be cleared: Rust and Java have no method for it,
TypeScript does not type-check and Python refuses it when the patch is built (`ValueError`). On the
wire a clear is `null` in the patch's `fields` (`schema.md` 3). Over the native protocol the
client decodes the descriptor's `presence` section (`native-protocol.md` 5).

**A typed null in conditions.** An optional field's condition (a transaction's `check`, a
listing's `where`) can ask that it has no value or that it has one (`schema.md` 3): Rust
`x_is_none()` and `x_is_some()`, Java `xIsNull()` and `xIsNotNull()`, TypeScript `{ x: null }`
and `{ x: { ne: null } }`, Python `{"x": None}` and `{"x": PRESENT}`. A required field has
neither form.

**The identity of a twin.** A node of a child without a unique key is named by the ordinal the
server gave it, which stays the same whatever is inserted or deleted beside it. The generated
code gives it as a `Twin`, what the path step takes: Rust `note.twin_id()` and
`Written::twin_id()`, Java `note.twinId()` and `Written.twinId()`, Python `note.twin_id()` and
`Written.twin_id()`, TypeScript `Note.twinId(x)` for a node read or an insert's answer; and a
position takes it (Rust `Position::before_twin(&id)`, Java `Position.before(id)`, Python
`("before", id)`, TypeScript `{ before: id }`). A program needs neither the ordinal's text nor
a path string.

**Types.**

| schema | Rust | Java | TypeScript | Python |
|---|---|---|---|---|
| `string(n)`, `text` | `String` | `String` | `string` | `str` |
| `int8..int32`, `uint8..uint16` | `i8..i32`, `u8, u16` | `int` | `number` | `int` |
| `int64`, `uint32`, `uint64` | `i64`, `u32`, `u64` | `long` (uint64: `BigInteger`) | `bigint` | `int` |
| `decimal(p,s)` | `oliviadb::Decimal` (exact, no float) | `BigDecimal` | `Decimal` (the client's exact decimal) | `decimal.Decimal` |
| `float32`, `float64` | `f32`, `f64` | `float`, `double` | `number` | `float` |
| `bool` | `bool` | `boolean` | `boolean` | `bool` |
| `date`, `timestamp` | `oliviadb::Date`, `oliviadb::Timestamp` | `LocalDate`, `Instant` | `PlainDate`, `Instant` (the client's) | `datetime.date`, `datetime.datetime` (UTC) |
| `bytes(n)` | `Vec<u8>` | `byte[]` | `Uint8Array` | `bytes` |
| `enum { .. }` | `enum` | `enum` | union of the member names | `enum.Enum` |
| `ref T`, `ref ../T` | `Ref<T>` (a node path) | `Ref<T>` | `Ref<T>` | `Ref[T]` |
| `variant on k { .. }` | the discriminator field's type is an `enum` of the cases, each with its fields | the discriminator's type is a sealed interface, a record per case | a discriminated union on the discriminator | the discriminator's type is a union of dataclasses, one per case |
| masked by the profile | `String` | `String` | `string` | `str` |

The row is API 1, whose output stays as it is (the generator prints which fields of a profile are
masked). **API 2** types a masked field of any declared type as the runtime's `Masked`: it prints and
serialises to JSON as the text the server sent, gives that text for a screen by `display()`, compares
only with another `Masked`, and is not a value of the field's type, so no draft, patch, condition or
index lookup takes it. An optional masked field is an optional `Masked`.

## 3. Operations

Every operation takes a typed path or query object, and has the same shape in the four
languages (Rust and Java build a request and end it with `.send()`; TypeScript and Python
take the options as arguments): `db.get(Customer.key("42"))` (Rust `Customer::key`). Each maps to one request of the
network API (HTTP or native protocol: the transport of the client, section 4); the server's
answer and errors are as documented there.

| operation | from | network API |
|---|---|---|
| `get(node)` | a node path | `GET /v1/aggregates/<path>` |
| `.tree()` | on `get` | `?tree=true` |
| `.as_of(v)` | on any read | `?as_of=v` |
| `.each(n)` | on a tree `get` | `&each=n`; a child collection the read cut (by `each`, or by the 1000 nodes of a tree) also gives its `next` (empty text: list it from its start), which `after` takes, and the tree read gives `cuts`, every cut listing's path with its `next` |
| `list(coll)`, `.after(k)`, `.to(k)`, `.prefix(..)`, `.limit(n)` | a collection path | `GET .../<Type>?after=&to=&prefix=&limit=`; a page with `next` |
| `.where(cond)`, `.count()` | a collection path | `?where=<json>` (conditions on fields the profile shows; `limit` is then the most matches of a page, which may hold fewer, even none, and still have a `next`: only a null `next` is the end), `?count=true` (`native-protocol.md` 4.6). `count()` follows `next` at one `as_of` version and gives the total (Python `count(coll, ..)`); a filter on a masked or hidden field is not offered by the generated conditions (and is 403 if sent) |
| `.sum(F)`, `.min(F)`, `.max(F)` | a collection path | `?aggregate=sum:field` (`min:`, `max:`; `native-protocol.md` 4.7). `F` is a generated **field handle** (Rust `NoteFields::amount()`, Java `Note.Fields.amount()`, TypeScript `NoteFields.amount`, Python `Note.Fields.amount`): only a field the profile shows as stored has one, and the handle's type decides what compiles: `sum` takes an integer or decimal field's handle only (a float has `min` and `max`), `min` and `max` any field with an order (not bool, enum, bytes, reference). The call follows `next` at one `as_of` version and combines the pages exactly (sum of sums, minimum of minimums, maximum of maximums). The result is the field's type, or none for no value (Rust `Option<T>`, Java `Optional<T>`, TypeScript `T \| undefined`, Python `T \| None`); the sum of an integer field is the language's wide integer (Rust `i128`, Java `BigInteger`, TypeScript `bigint`, Python `int`), of a decimal field the exact decimal (the client's own `Decimal`, `BigDecimal`, `decimal.Decimal`). A total the server cannot hold is 422 `aggregate overflow`, and one the pages' sums make that the client's decimal cannot hold is an error too, never a wrapped number. A handle built by hand for a masked field is sent and answered 403 (`refused by access profile`). `where`, `limit`, `as_of`, `after` are as for `list`/`count` (Python `sum(coll, F, ..)`, TypeScript `db.sum(coll, F, opts)`) |
| `lookup(Index.name(parts))`, `.from(..)`, `.to(..)`, `.prefix(..)`, `.after(c)`, `.limit(n)`, `.count()` | an index of the schema, a range of its entries (`native-protocol.md` 4.5): a page with `next`; `count()` follows it |
| `lookup(Index.name(parts))` | an index of the schema: a `unique` index answers the record's root or none (Rust `Option`, Java `Optional`, TypeScript `T \| undefined`, Python `T \| None`); another index a list of hits (indexed path, record path, root) | `GET /v1/lookup/<index>?key=` |
| `search(Aggregate, text)`, `.budget(n)` | an aggregate | `POST /v1/search/<aggregate>` |
| `insert(coll, New{..})`, `.position(..)` for twins | a collection path | `POST`; the answer gives the version and the new node's path (a twin's with its ordinal) |
| `put(coll, New{..})` | a collection path of a keyed type, the node named by the key in `New` | `POST /v1/txn` with one op `put` (an update when the node exists, an insert when not, each under its own grant); the answer's `results[i].op` (`insert` or `update`) is what the write's result reports (`Written.op`, `Written.ops`). Generated only where the profile grants `insert` and an `update` that may change every field a new node sets (a `put` of a node that exists sends them all), and not for twins or unkeyed types; elsewhere it does not compile (Python: absent). A write that was sent and got no answer is not sent again |
| `update(node, patch)` | a node path | `PATCH` with `fields` and `add` |
| `delete(node)`, `.if_exists()` | a node path | `DELETE` |
| `txn(|t| ..)` | the above, inside one transaction; `t.unchanged_since(node, v)` | `POST /v1/txn` with their ops, all or none and serialisable, over any records the profile may write (`schema.md` 6.2: one aggregate record under `txn scope aggregate`, several under `txn scope cross`) |
| `watch(paths)`, `.from(position)`, `.limit(n)` | node or collection paths a `watch` grant covers, `*` for a key (`Customer::any().accounts()`); a change's `before` and `after` are models of the watched type or a type under it | one batch of `GET /v1/changes` over HTTP; over the native protocol the change stream as it comes (`stream()`, TypeScript `watchStream`, Python `watch_stream`). A batch over the native protocol, and the stream over HTTP, fail with an error that says which to use; Java does not compile them: the batch (`send()`) is on `HttpDb` only and the stream (`stream()`) on `NativeDb` only (section 4) |

A patch sets fields (`set`) and adds to numeric fields (`add`, the network API's relative
update: no read, exact for integers and decimals). A patch cannot name a field the profile
does not let the operation change (it does not compile, or for Python is absent).

In API 2 a write compiles only for what the profile grants: `insert` and `insert_auto` need an
`insert` grant on the node's type, `update` an `update` grant, `delete` (the node and what is under
it) a `delete` grant, and `put` an insert and an update that may change every field a new node
sets. The generated keys, drafts and patches carry the grants (Rust marker traits, Java marker
interfaces, TypeScript branded types, Python protocols that a type checker checks), the write calls
ask for them, and the refusal names the operation and the node type as far as the language's
compiler lets it. Code of the whole schema carries every grant. The markers exist only for the
compiler: nothing changes on the wire, and the server decides every write as before.

`txn` runs the closure once, collecting operations; nothing is sent until it returns, then
the transaction is one `POST /v1/txn`. Reads inside the closure (`t.get`) are sent at once
and record the version they read; `t.update_checked(node, f)` reads the node, applies `f`
to the model, and sends the difference with `unchanged since` that version (412 when another
writer changed it; the SDK retries the closure, by default three times, only on 412; in Python `with db.txn() as t:` runs its block once and raises the 412, and `db.run_txn(f)` is the form that retries).

`t.read(node)` (version 0.7) is `t.get` whose node is part of the transaction: besides returning
the node and its version, it adds `unchanged since` that version, so the commit fails with a 412
when the node changed after the read. What is under it is not covered: a child added, changed or
removed since is not a change of the node. `t.unchanged_since_aggregate(node, v)` (TypeScript and Java
`unchangedSinceAggregate`) covers the node and everything under it: it is sent as `unchanged` with
`scope: "aggregate"`, which the server refuses under a profile with `rows` rules in the aggregate and above
100,000 nodes. `t.get` alone adds nothing.

In API 2 the same steps are methods of the transaction of a generated handle. `run_txn` (TypeScript and
Java `runTxn`) is the form that runs the closure again; `transaction` runs it once. Inside either: `peek`
(a read the commit does not check: API 1's `t.get`; API 2's transaction has no `get`),
`read` (the node's read type with its version), `unchanged_since`, `unchanged_since_aggregate`, `update_checked` (a function is given the
node and returns a patch, or nothing: nothing is written and the transaction still depends on the read),
`check` (the generated condition of the node type), and `update_as` with `insert_bound` for a bound value
(the field by its wire name; the new node by the generated key type and the keys above it). Python and
TypeScript spell these names their own way. A transaction not made by a handle cannot read.

`txn_result(key)` (TypeScript `txnResult`, Java `txnResult`) asks for the stored result of a
transaction sent under an idempotency key (`schema.md` 6.4) without writing: the result, with
`replayed` true; nothing when no request with the key has committed (sending it is safe); 409
`in-progress` (retryable) while one is running. An application that builds its transaction from
data it reads asks first, and does not run it when there is a result. It needs a server of 0.7
(capability `txn.idempotency-lookup`). An older one refuses it with 422 in words that differ from version
to version, so an SDK does not read them: after a 422 it asks for the server's capabilities (`GET /v1/capabilities`,
or the `features` of READY) and, when `txn.idempotency-lookup` is not listed, gives its not-supported error;
when the capability is listed, or the capabilities cannot be read, the 422 stands. `replayed` can be `true` after one call of the
application, when the SDK sent the keyed request again; the result is that of the call's own write.

A precondition on a value: `t.check(node, where)` (`where`: field and value, or field and one
of `eq`, `ne`, `gt`, `ge`, `lt`, `le` with a value, built from the node's generated field
names) is sent as `{"op": "check", "path", "where"}`. It is refused (412, `precondition-failed`,
members `path`, `field`, `op`, `expected`) only when a value differs, not when another field of
the node was changed. The SDK's retry of the closure on 412 is for `unchanged`; a 412 that has
the members `field` and `op` is the answer of a `check`, not a race, and is raised to the caller.
A field the profile masks or hides is not offered by the generated `where`; sending it is 403.

The closure runs again (version 0.7) only when the refused operation states a version that this
run read itself: by `t.read`, `t.update_checked`, or `t.get` followed by `unchanged_since` with
that version. The operation is the one the refusal names (`op_index`; without it, every version
the operations state). A version the caller gave, or one the closure read outside `t`, would be as
stale in the next run, so the refusal goes to the caller at once and the closure, with its side
effects, is not run again.

Before the k-th further run (version 0.7) the SDK waits a whole number of milliseconds drawn
evenly from 1 to min(20 * 2^(k-1), 200): 1..20, 1..40, 1..80 with the default limit. Without the
wait, writers of one record read the same version again at once and push each other out until
their runs are used up. No wait follows the last run, and there is no setting: `retries` bounds
the runs.

A number taken inside the transaction: `t.update(node, patch)` with an `add` returns, besides
the operation, a **bound value** for each added field (Rust `t.update_as(account, patch.add_next_seq(1), "s", "next_seq")?`, Python `t.update_as(account, patch, "s", Account.Fields.next_seq)`, Java `t.updateAs(account, p -> p.addNextSeq(1), Ledger.Added.NEXT_SEQ)`, TypeScript `t.updateAs(account, patch, "s", "nextSeq")`: a name for the value and the field. In Rust, Python and Java the field is a typed handle, so a field of another node type does not compile (or does not type-check), and in Rust and Java neither does a field without a bound value; Rust and Python also take the field's name as a string (Rust `"next_seq"`), and TypeScript takes only the string; a wrong string is refused when the transaction runs), which can
be a key part of a later node path of the same closure (`account.child(Entry.key(seq))`). The
SDK sends `"as"` on the update and `$name` as that path segment (`POST /v1/txn`); the answer of
the update holds the new values (`values`). No read is made, so no `unchanged` precondition and
no 412 retry on a hot record: the server retries the transaction itself on a conflict. A bound
value is a number, a key part of an integer or decimal type.

### 3.1 Declared conditions, index names, a field of another node

Version 0.7. Three things a program would otherwise write as strings.

**Declared conditions** (`schema.md` 4.21). For a node type that declares `condition NAME` and that the
profile may update or delete, the generator emits the conditions as values of one type: Rust
`enum AccountCondition { Open, Funds }`, Java `Account.Condition { OPEN, FUNDS }`, TypeScript
`AccountCondition.open` (and the union type `AccountCondition`), Python the enum `Account.Condition`.
A condition that names a field the profile does not show as stored is not generated (asking for it is 403).
The runtime interface they share is `DeclaredCondition`. An update and a delete ask for them by value, at
most 16 with the items of `where` and `after`, wherever the language takes the other conditions of a write
(Java and TypeScript: the write of a transaction; Python: also `Db.update` and `Db.delete`):

| | asked as |
|---|---|
| Rust | `Guards::new().require(AccountCondition::Open)`, given as any `Guards` |
| Java | `Guards.none().require(Account.Condition.OPEN, Account.Condition.FUNDS)` |
| TypeScript | the `require` member of `Guards`: `{ require: [AccountCondition.open] }` |
| Python | the `require` argument: `require=[Account.Condition.OPEN]` |

A condition of another node type than the node written is refused before anything is sent. They are sent
as `require` (names, `native-protocol.md` 4.11); a server without `txn.require` refuses the request.

The refusal (412 `condition-failed` with `declared: true`) is matched back to the value, so that a program
handles every condition of a type and the compiler says when one is missing (`match`, `switch`,
`assert_never`): Rust `AccountCondition::of(&error) -> Option<AccountCondition>`, Java
`e.condition(Account.Condition.class) -> Optional<Account.Condition>` on `ConditionFailedException`,
TypeScript `declaredCondition(e, AccountCondition) -> AccountCondition | undefined`, Python
`Account.Condition.of(e) -> Account.Condition | None`. It is none for an ad-hoc `where`, for a condition of
another node type (the refusal's `path` says whose it is) and for a name the generated code does not know
(a newer schema).

**Index names.** `IndexName` has a constant for each `unique` index over a type the generated code may insert or
update
(Rust `IndexName::POSTING_BY_REF`, Java `IndexName.POSTING_BY_REF`, TypeScript `IndexName.postingByRef`,
Python `IndexName.POSTING_BY_REF`), the value the `index` member of a 409 `unique-index` holds. It is not
generated when there is none.

**A field of another node** (`native-protocol.md` 4.11, operand `{"field", "of"}`). A comparison of `where`
or `after` may name a field of a node of the same transaction or any other the profile may read: Rust
`Operand::field_of(&Account::key(..), "currency")`, Java `Operand.fieldOf(path, "currency")`, TypeScript
`fieldOf(path, "currency")`, Python `fld("currency", of=path)`. Capability `txn.condition-of`. API 2 (`--api 2`) has no operands in its
conditions, so this form is API 1's; `require`, the condition types (`{Type}Condition` in every language)
and `IndexName` are in both.

**All conflicts.** The member `conflicts` of a 409 (`native-protocol.md` 4.11) is read by an accessor on the
client's error: Rust `Problem::conflicts()`, Java `ConflictException.conflicts()`, TypeScript
`ConflictError.conflicts`, Python `ConflictError.conflicts`; each element has the operation's place
(`op_index`), `reason`, `path`, `existing` and, for a unique index, `index`. Empty when the server does not
send it.

### 3.2 Listings in API 2 (OliviaDB/oliviadb#353)

API 2 has one listing verb. The generator writes one function for each listing a profile grants, and
the function gives a `Listing` value, as the function of a `lookup` gives a `Find`:

| grant | function (in each language's spelling) | from / to bound | a page holds |
|---|---|---|---|
| `list` or `range` of the roots | `listCustomers()` | the key | read values |
| `list` or `range` of a child type | `listCustomerAccounts(customerKey)`: the keys of the levels above, root first | the key | read values |
| `lookup` of an index that is not unique | `listCustomersByBranch()`: the index's parts but the last, each equal | the index's last part | hits (the node's path, its record's path, the record's root), as a find's |

The name is `list`, the names of the levels above, and the plural of the listed type (`--plural`
names another); for an index, the plural of the record's root type, `By` and the parts' names. A
`list` and a `range` grant of one type are one listing; two grants that would give one name to
different listings are an error of the generator that names both: it invents no suffix. A listing of a type without a key has no `from` and no `to`.

From 0.7.1 this is the only page vocabulary of the typed layer (OliviaDB/oliviadb#353): children,
ranges of roots and of an index, and lookups that are not unique are all `Listing`s read by `db.list`,
`db.next` and `db.all`; the version 2 code has no second name for "next page" and no untyped bound.
Search is ranked and is not a listing: it takes a budget and has no cursor.

The options are methods of the `Listing`, each returning a new one, named alike in the four
languages: `from`, `to` (both inclusive; Python `from_`), `after(cursor)`, `limit(n)`,
`descending()`, `where(condition)` (the generated condition of the listed type), `asOf(version)`,
`snapshot(required)`. A bound of a key of several parts is the generated `XBound`: the first part, then
any number of the following ones, without a gap.

`db.list(listing)` reads one page. A page has `items` (its values or hits), `cursor` (absent after the
last page), `hasMore`, `oneState` and `version`. `db.next(page)` reads the following page, or gives
nothing after the last. `db.all(listing)` reads every page to the end, lazily; it never stops short
without an error, and what it returns has `oneState` too. The totals of a listing are in 3.5.

A **cursor** is opaque text made by the client from the server's `next`. It names its listing and
order, and `after` of another listing or order refuses it before anything is sent. It holds the
version of the listing's first page when the listing reads one state, so a walk resumed from a saved
cursor shows that state too. `after` of the server is by key, so deleting the last node of a page
loses no node of the next one, in either order.

**One state.** When the profile's grant says `as_of allowed`, the pages after the first are read at
the first page's version. Otherwise they are read as the data are then. See 3.3.

### 3.3 One state or a sign (OliviaDB/oliviadb#324)

Both APIs tell the caller whether what was read came from one state, and let the caller demand it.

- `oneState` (each language's spelling) on a page is true when everything the listing read up to and
  including that page came from one state: a first page always, a later page when it was read at the
  first page's version. The iteration over all pages (`all`, `listAll`, `iter`, `walk`) has the same
  property, true to the end only if every page was.
- The option `snapshot(required)` (Python `snapshot="required"`, TypeScript `snapshot: "required"`,
  Rust `.snapshot(Snapshot::Required)`, Java `.snapshot(Snapshot.REQUIRED)`) makes the client never
  read a later page without the version: a profile without `as_of allowed` then gets the server's
  403, as the runtime's `ForbiddenError`. It is taken by API 2 listings and by the API 1 listing
  reads, iterations, `count`, `sum`, `min`, `max` and `group_by`. One page, or a total that the server
  answers in one request, is one state and succeeds.
- API 2 listings also take `snapshot(any)`, which its totals need to be read over changing data (3.5).

Without the option API 1 behaves as before: after the 403 it reads on without a version.

### 3.4 The version of a read in API 2

`db.get_versioned(Read, keys...)` (TypeScript and Java `getVersioned`) reads as `get` and gives a
`Versioned` value with two members: `model`, the read type, and `version`, the version of the answer
(`native-protocol.md` 4.11). A write's `if_version` takes it: the write is refused (412,
`precondition-failed`) when the node changed since. The `version` of a listing's page and of a
`get_many` answer is the same kind of value and can be given to `if_version` too.

### 3.5 Totals of a listing in API 2

| call | result |
|---|---|
| `db.count(listing)` | how many items the listing has |
| `db.sum(listing, F)` | the exact sum of an integer or decimal field, or none for no value |
| `db.min(listing, F)`, `db.max(listing, F)` | the least and greatest value of a field with an order, or none |
| `db.avg(listing, F, scale, rounding)` | sum divided by the number of values, at `scale` decimal places, or none |
| `db.group_by(listing, keys, sum=F)` | one group per distinct value of 1 to 4 keys: the key, the count, the sum if `F` was given |

`F` and the keys are generated field handles (`AccountFields.balance`), one for each field the read
shows as it is stored; a masked or hidden field has none. The handle's type says what takes it: `sum`
and `avg` integer and decimal fields, `min` and `max` also strings, dates, timestamps and floats,
`group_by` any field, and `year(F)`, `month(F)`, `day(F)` of a date or timestamp field.

* A listing of a type (roots or children) has totals. The listing of an index has none: the server has
  no aggregate over an index range (`native-protocol.md` 4.7), and such a call is refused before
  anything is sent.
* `from`, `to`, `where` and `as_of` of the listing hold. A listing with `limit`, `after` or
  `descending` is refused: a total is of the whole listing.
* **Pages.** One server answer covers at most 1000 examined nodes (`native-protocol.md` 4.6, 4.7),
  fewer where the grant has a smaller `limit`. The client follows `next` and folds the pages: counts
  and sums added, the least of the minima, the greatest of the maxima, groups merged by key. A total
  over a longer listing therefore costs one request per page.
* **One state.** Every page is read at the version of the first answer, and a profile without
  `as_of allowed` gets the server's 403 on the second page, as the runtime's `ForbiddenError`. A total
  that one answer holds succeeds. `snapshot("any")` on the listing relaxes this: such a profile is then
  read over the data as they change, and the total may match no state the data were in.
* **Exact.** Sums are exact (the server's totals have up to 38 digits); a total the client's decimal
  cannot hold is an error. `avg` divides the exact sum and rounds once, by the mode given (the modes
  of `rescale`; `exact` refuses a quotient that does not end at `scale`).

### 3.6 A node with what is under it

For every node type that a profile may read with what is under it (`get Type/{id}/**`; without a profile, every
type that has children) the generator writes a **subtree type** `XSubtree`: the member `node` (the read type of
`X`) and one member per child type the profile may see, named with the plural of the child's name (`--plural`
names another) and holding the child's subtree type, or its read type when the child has no children. Two members
of one name, or a child whose plural is `node`, are an error of the generator that names both.

`db.get_tree(XSubtree, keys...)` (TypeScript `getTree(XSubtree, keys, options)`, Java
`getTree(XSubtree::fromWire, keys...)`) reads `?tree=true` and gives a `Tree` with `value` (the subtree type),
`version`, `cuts`, `complete` and `rest(listing)`. The options are `each`, the most children of one listing
(`native-protocol.md`, the same parameter), and `as_of`. The whole tree is one state, so it has no `oneState`
member.

`cuts` maps the path of each listing the server cut (because of `each` or of its limit of nodes in one answer) to
the key to go on after; it is empty when nothing was cut, and then `complete` is true. `rest(listing)`, given a
listing of API 2 (3.2) under a node of the tree, is that listing starting behind the last node the tree holds, or
nothing when the tree holds all of it. When the profile says `as_of allowed` it is read at the tree's version;
otherwise it is read as the data are then, and its page says `oneState` false.

### 3.7 The nodes a page refers to (include)

For every listing of nodes (3.2; not an index listing) whose read type shows a `ref` field as stored,
and whose target the profile may `get` (without a profile, every type), the generator writes an
**include** of that field: Rust `AccountInclude::owner()`, Java `AccountInclude.OWNER`, TypeScript
`AccountInclude.owner`, Python `AccountInclude.owner`. No include is written for a field that is a key
part, a reference `by` an index, a relative reference (`../`), or a field of a variant's case: their
target is not named by the value alone. A type whose name is `<Type>Include` in the schema is an error
of the generator.

`db.include(page, AccountInclude.owner)` reads the distinct nodes the field of the page's items names,
with `POST /v1/aggregates:batchGet` (at most 100 in a request), and gives `page`, `targets` (by the
reference's text), `failed` (by the reference's text: the error that target's own read would raise, such
as not found or forbidden), `get(ref)` (the target of a reference, or nothing when the reference is unset
or failed) and `one_state`. A node is read once however many items name it. An item whose field has no
value has no target.

When the profile says `as_of allowed`, the targets are read at the page's version, and `one_state` is
the page's. Otherwise they are read as the data are then and `one_state` is false (a page without any
reference keeps its own). A listing with `snapshot` required (3.3) asks for the page's version also
without `as_of allowed`, and the server's 403 is raised.

### 3.8 Watching in API 2

For every `watch` grant (without a profile, every type) the generator writes a function for the watched
node type, named like its listing (3.2) with `watch` for `list`: `watch_customers`,
`watch_customer_orders` (Rust, Python), `watchCustomers`, `watchCustomerOrders` (TypeScript, Java). It
takes the key of each level of the path, root first, each optional: a level without a key is any node
(`*`). It gives what `db.changes(..)` of API 2 takes, so a program needs no API 1 code to watch; several
watches of one change type are one stream. The options (start position, buffer, poll), position,
resumption and `PositionExpired` are those of 8.

The `before` and `after` of a change are the read types of the watched type and the types under it that
the profile's `watch` shows, as one sum per watched type, named `<Type>Change`: Rust an enum with a
variant per type, Java a sealed interface with a record `Of<Type>` per type (member `node`), TypeScript a
union of `{ type, node }`, Python the union of the read classes. Two types of one name under one watched
type, or a schema type named `<Type>Change`, are an error of the generator.

### 3.9 Many inserts in API 2

`db.insert_many(rows)` (TypeScript `insertMany(rows, toFields)`, Java `insertMany(rows)` of `V2Db.Row`) inserts
many nodes, each row a draft and the keys of its node, and `db.insert_many_auto(drafts, KeyType, parents)`
(`insertManyAuto`) the nodes of one collection whose last key part the server assigns. As in `insert`, a row
compiles only for a type the profile may insert. The rows are cut into chunks of `chunk` (default 100, at most
1000), each one `POST /v1/txn` of `insert` ops, all or none. It is one behaviour with `insert_many` of API 1:

* A chunk refused because it writes several aggregate records (403, `txn scope aggregate`) is sent again as
  one transaction for each run of rows of the same root, and later chunks are cut that way at once. A chunk
  refused as too large (413 `txn-too-large`) is sent again in halves, down to one row.
* The answer has one outcome per row, in the order given: inserted; failed, with the error of its chunk
  (nothing of the chunk was applied, unless the error says the outcome is unknown); or not sent.
* With `concurrency` 1 (the default) the chunks go one after another and the first failed chunk stops the rest.
  With more, up to that many are in flight, every chunk is sent and the nodes are inserted in no fixed order.
* A chunk that was sent and got no answer is not sent again. A row that cannot be written as a request (a
  value the draft's type refuses, a key missing) is an error of the call before anything is sent.
* Not atomic over chunks: for all or nothing use one transaction.

**With an idempotency key** (`idempotency_key`, `idempotencyKey`) a load can be run again. The rows are then
cut only by rules the client applies before it sends anything, so that a repeat cuts at the same places
whatever the server answered before:

* A transaction ends before a row of another root than the row before it, before the row that would make it
  hold more than `chunk` rows, and before the row that would make the operations of the transaction, as the
  compact JSON the client writes, more than 1048576 bytes of UTF-8 (a row that is larger alone goes alone).
* Transaction `n`, counted from 0, is sent under the key `K.n`. A `K` for which the longest of these keys
  is over 255 characters is an error of the call, before anything is sent.
* A repeat with the same `K`, rows and `chunk` replays the transactions that committed and runs the others.
  Other rows or another `chunk` give a transaction another request under its key: the server answers 409
  `idempotency-conflict` and the call stops there.
* A refused transaction is not cut again. 413 `txn-too-large` is the error of its rows, which says how many
  rows before them are committed and that the rows from there on are loaded by a new call, with those rows
  alone, under a new key and with a smaller `chunk`: the same key with another `chunk` is a conflict.
* The answer has, besides the outcome of each row, one entry per transaction: its first and last row and
  whether it was committed by this call, replayed, refused, of unknown outcome or not sent.
* The server keeps a key for the time the profile declares (`idempotency keep`); a repeat after that time
  runs again. A profile without it: the first transaction answers 422 `idempotency-not-kept`, nothing is
  written, and no row is sent without the key the caller gave.

Without a key a repeat inserts again: a row with a key of its own then fails as existing, a row whose key
part the server assigns is stored twice.

### 3.10 Results of writes and records of changes (from 0.7.1)

One set of verbs names what happened to a node, in a write's result and in a change record
(OliviaDB/oliviadb#356). It is a type of each language, not text: Rust `enum Outcome` with `Other(String)`,
Java a sealed interface `Outcome`, TypeScript a union of string literals and `{ other: string }`, Python a
`str` subclass with named constants.

| outcome | a write's result (`results[i].op`) | a change record |
|---|---|---|
| inserted | `insert`, a `put` that inserted | `insert` |
| updated | `update`, a `put` that updated | `replace` (the wire's name; no typed surface shows it) |
| deleted | `delete` | `delete` |
| checked (a precondition held) | `unchanged`, `check` | none |
| read | `read` | none |
| moved, copied | `move`, `copy` | the records of the delete and the inserts |

The outcome is an open type: a value the client does not know (a newer server) keeps its text, is no
error and is none of the above.

* Every write, one node or a transaction, answers `version`, `replayed` (absent without an
  idempotency key) and one result per operation with its outcome.
* A result's node is typed. In API 2 the transaction gives the number of the step it has just made
  (`last_step`; TypeScript and Java `lastStep`; asking before the first step is an error), which is
  the place of its result. The result, and a change record, give the node's key as the generated
  key class of its type: Python `written.results[step].node_key(Note.Key)`, TypeScript
  `written.nodeKey(step, NoteKey)`, Java `written.results().get(step).nodeKey(Note.Key.TYPE,
  Note.Key::fromWire)`, Rust `written.results[step].node_key(NoteKey::TYPE, NoteKey::from_wire)`;
  a change record: `node_key` / `nodeKey` with the same arguments. It holds the node's own key parts
  (also the one the server assigned) and a twin's identity. The key class of another node type, a
  result with no path and an erased record without one are errors, never a key with values from
  another level. No application code parses a path. With `returning`, the handle also reads the
  node's read type.
* A change record gives the outcome, the node's typed key, `before`, `after` and `position`.
* A path inside a refusal or a lookup hit is read as the typed path of its type (`from_text`,
  section 4).
* A write whose answer the server left out (`results_omitted`) says so and gives no outcomes: it is
  not reported as if it had none.

### 3.11 Ordered children in typed code (from 0.7.1)

No typed surface addresses a node by its position (OliviaDB/oliviadb#352): two clients that
"delete the first note" would delete two notes.

* A child without a unique key is named by its identity (`Twin`, section 2), which a read node and
  an insert's result give.
* An insert is placed `first`, `last` (the default), `before(identity)` or `after(identity)`.
* `update` and `delete` take the identity only. A position by number (`Twin.At(n)`, `{ at: n }`,
  `@n`, an ordinal written by the program) exists in the untyped API alone. Where an existing
  generated class offers it and removing it would break a program that compiles today, it is
  deprecated in 0.7.1.
* An identity is stable while neighbours are added and removed. **It can be given again** after its
  node is deleted (the last twin deleted, then one added): a program that keeps an identity guards
  what it read (`unchanged`, `check`). An identity that names no node is the 404 of the request.

## 4. Runtime

* **One decoder for both transports.** A read is decoded into the model from the node form of
  the network API (`path`, `type`, `key`, `fields`, `layout`, `children`): over HTTP the
  JSON answer, over the native protocol the rows given in that form by the SDK's row reader
  (`Rows::to_json`, which decodes each value by the layout of its descriptor,
  `native-protocol.md` 5). The same read therefore gives equal models over both, and the
  layout check is one. Rust's `get(..).rows()` gives the rows themselves, undecoded.
* **Java runtime interface 2.** Generated Java code names the release of the generator and the
  runtime interface number it was written for (`ModelType.requireRuntime("0.6.4", 2)`, checked
  when the generated class loads); a runtime of another interface number refuses it, naming both,
  so code generated by an older `oliviadb` is regenerated, never half-working. Number 2 is the
  shape of this section: descriptors built by `ModelType.of(..)` and `FieldType` (the ten-argument
  `ModelType` constructor of interface 1 is gone), enum fields as `Coded` (the stored code is
  written once, by the enum), and the node's path as the last component of every model
  (`entry.path()`, and `entry.node()` for the typed path, so a child read in a tree can be
  addressed: `db.delete(entry.node())`).
* **A model is written only where it was read (from 0.7.0).** A generated `node()` of a model
  gives a handle only when the model's `path` is the one that model was read with. Java (the
  decoded object itself) and TypeScript (the same) refuse a model the program built or copied;
  Python and Rust keep it over copies that leave `path` alone (`dataclasses.replace`, `..model`),
  in a part of the model the SDK fills and `==`, `repr` and `Debug` leave out. A refusal names the
  typed key or the parent's handle. In Rust `node()` keeps its signature: the handle it gives for
  such a model refuses every request and every transaction step before anything is sent, and a
  transaction with a refused step is not sent even when the step's error is ignored.
* **A typed path from its text (from 0.7.0).** The paths the server gives as text (`existing` of a
  409, the `path` of a lookup hit) become the typed path of a generated node type: `XPath.from_text(text)`
  (Rust, Python), `XPath.fromText(text)` (Java, TypeScript). The text must name a node of that type, its
  levels alternating the type names of the type path and one key each (`path-keys.md`); a listing, another
  type or another depth is refused before anything is sent (Rust an `Err`, the others the SDK's error for a
  refused request; Java `IllegalArgumentException`).
* **One typed class per transport.** `Db` is the transport-neutral base. A profile that grants a
  watch also gets `<Schema>HttpDb` (extends `HttpDb`: `watch(..).send()`, a batch) and
  `<Schema>NativeDb` (extends `NativeDb`: `watch(..).stream()`, the change stream as it comes), so
  a watch the transport cannot serve does not compile. `NativeDb` takes a `NativeTransport`, which
  is a `NativeClient` (one connection) or a `NativePool` (opens connections when requests need
  them, replaces one that ended, tries a list of nodes in order, sends a read again once and
  never a write that was sent and got no answer: that is `OutcomeUnknownException`).
* **One client per database**, as today: `Client` (Rust), `OliviaDbClient` (Java, TS,
  Python) or `NativeClient`; a generated `Db` wraps either: `Db::new(client)`.
* **Untyped paths**, for dynamic schemas and tools: `Path::root("Customer").key(["42"])
  .child("Account").key(["1001"])` (each language's builder), read with one entry point
  spelled alike in the four (`get_untyped` / `getUntyped`, likewise `list_untyped`), which
  answers generic nodes (`Node { type, key, fields: map of values }`). Key parts are encoded by the
  runtime (percent-encoding, `,` between parts, `~ordinal`), never by the caller.
* Errors keep the network API's: problem documents with `status`, `retryable`, and the
  version of a write whose outcome is unknown. A problem also carries what its `detail`
  says in words as extension members (RFC 9457, section 3.2): `index` and `existing` (409,
  a unique index and the path of the node that has the key), `grant` and `limit` (403, a
  grant and the most nodes it gives per call), `field` and `target` (422, a reference to
  a node that does not exist). A client exposes them as accessors of its error type
  (`index()`, `existing()`, `grant()`, `limit()`, `field()`, `target()`, each empty when the
  problem has no such member) and the whole document as a map, so that no client parses
  `detail`.
* A 401 (`unauthenticated`: the credential does not authenticate) is an error of its own in every
  SDK, apart from the 403 of a grant: `AuthenticationError` (TypeScript, Python),
  `AuthenticationException` (Java), `ErrorKind::Unauthenticated` (Rust). Sending the request again
  with the same credential fails again.
* A 413 is an error of its own too (`TooLargeError`, `TooLargeException`, `ErrorKind::TooLarge`); a
  429 has its own class where the language has classes (`RateLimitedError`, `RateLimitedException`).

## 5. Examples

The same four tasks in each language: (1) a customer with all accounts and their cards;
(2) a page of accounts after a key; (3) a transfer from an account of one customer to an
account of another in one transaction (a profile with `txn scope cross`, `schema.md` 6.2);
(4) the customer of a
card through an index, and an untyped read.

### Rust

```rust
use bank::{Customer, Account, AccountPatch, Index};

let db = bank::Db::new(oliviadb::Client::builder([url]).api_key(&key).build()?);
// 1
let c: Customer = db.get(Customer::key("42")).tree().send()?;
for a in &c.accounts { println!("{} {}", a.number, a.balance); }
// 2
let page = db.list(Customer::key("42").accounts()).after("1001").limit(50).send()?;
// 3
db.txn(|t| {
    t.update(Customer::key("42").account("1001"), AccountPatch::new().add_balance(-amount))?;
    t.update(Customer::key("77").account("2001"), AccountPatch::new().add_balance(amount))
})?;
// 4
let owner: Option<Customer> = db.lookup(Index::card_by_pan("5500000000000004")).send()?;
let any: oliviadb::Node = db.get_untyped(oliviadb::Path::root("Customer").key(["42"])).send()?;
```

### Java

```java
var db = new BankDb(OliviaDbClient.builder(uri).apiKey(key).build());   // BankHttpDb and BankNativeDb are generated only for a profile that grants a watch (section 2)
// 1
Customer c = db.get(Customer.key("42")).tree().send();
c.accounts().forEach(a -> System.out.println(a.number() + " " + a.balance()));
// 2
Page<Account> page = db.list(Customer.key("42").accounts()).after("1001").limit(50).send();
// 3
db.txn(t -> {
    t.update(Customer.key("42").account("1001"), a -> a.addBalance(amount.negate()));
    t.update(Customer.key("77").account("2001"), a -> a.addBalance(amount));
});
// 4
Optional<Customer> owner = db.lookup(Index.cardByPan("5500000000000004")).send();
Node any = db.getUntyped(Path.root("Customer").key("42")).send();
```

### TypeScript

```ts
const db = new bank.Db(new OliviaDbClient({ baseUrl, apiKey }));
// 1
const c: Customer = await db.get(Customer.key("42"), { tree: true });
for (const a of c.accounts ?? []) console.log(a.number, a.balance.toString());
// 2
const page = await db.list(Customer.key("42").accounts(), { after: "1001", limit: 50 });
// 3
await db.txn((t) => {
  t.update(Customer.key("42").account("1001"), { add: { balance: amount.neg() } });
  t.update(Customer.key("77").account("2001"), { add: { balance: amount } });
});
// 4
const owner: Customer | undefined = await db.lookup(Index.cardByPan("5500000000000004"));
const any: Node = await db.getUntyped(Path.root("Customer").key("42"));
```

### Python

```python
db = bank.Db(OliviaDbClient(url, api_key=key))
# 1
c: Customer = db.get(Customer.key("42"), tree=True)  # also Customer["42"]
for a in c.accounts:
    print(a.number, a.balance)
# 2
page = db.list(Customer.key("42").accounts(), after="1001", limit=50)
# 3
with db.txn() as t:
    t.update(Customer.key("42").account("1001"), Account.Patch(add_balance=-amount))
    t.update(Customer.key("77").account("2001"), Account.Patch(add_balance=amount))
# 4
owner: Customer | None = db.lookup(bank.Index.card_by_pan("5500000000000004"))
anything: Node = db.get_untyped(Path.root("Customer").key("42"))
```

(Python's transaction is a context manager: the operations are sent at its end, none when
the block raises; a 412 is raised. `db.run_txn(f)` runs a function as the transaction and runs
it again on a 412, as the other languages' `txn`; `update_checked` belongs there.)

**Per language.**

* Rust: grants are traits on the path types (`CanGet`, `CanTree`, `CanUpdate`, `CanDelete`,
  `CanList`, `CanInsert`); `Option` for a unique lookup.
* TypeScript: the model is an interface and a value of the same name holds its table and, for a
  root, `key`/`all`/`search`; a discriminator's value is a union keyed by the field's own name
  (`{ kind: "retail", birthDate }`); a patch is `{ set: {..}, add: {..} }`; grants are brands
  (unique symbols) on the path classes; the generated module uses erasable syntax only.
* Python: models are frozen dataclasses (`dataclasses.replace` for `update_checked`); a
  discriminator's value is one of its case dataclasses; grants are base classes of the path
  classes (`Gettable`, `Treeable`, `Updatable`, `Deletable`, `Listable`, `Insertable`).
* Java: models and paths are records; grants are interfaces the operations bound
  (`<M, P extends CanGet & NodePath<M>>`); `tree()` exists only on the request of a path that
  may be read as a tree; `update(path, a -> a.addBalance(..))` builds the patch from an empty
  one, `updateWith(path, patch)` takes one built before; `watch(..)` is on `HttpDb` (`send()`) and
  `NativeDb` (`stream()`) only, not on `Db`.

## 6. Tests the implementation carries

* `schema/examples/bank.olv` generated in all four languages, whole and per profile
  (`teller`, `kyc_agent`): the profiles' programs check rows, masks, ranges with pages, twins'
  ordinals, inserts at a position, as-of reads, the search budget and the change stream; the four example programs above, each in each language, against a
  live server, with the answers worked out by hand from the data loaded (as the generated
  clients' tests do today).
* Compile-fail cases: an operation the profile does not grant, a patch field it does not let
  change, a key of the wrong arity or type (Rust trybuild, Java and TypeScript compiler runs,
  Python with mypy).
* Aggregates (`.sum`, `.min`, `.max`): against a live server, over all pages at one `as_of`
  version, with the totals worked out by hand from the data loaded: an exact decimal sum, an
  integer sum, `min` and `max` of strings, dates and decimals, none for an empty range, a `where`,
  and the 403 of a masked field sent by a hand-built handle; a float's `sum` and a masked field's
  handle do not compile or type-check.
* Decoding the same reads from rows (native) and from JSON (HTTP) gives equal models.
* After a schema change (a field added to a type): nodes the older version wrote are read by
  code generated from the newer one, over HTTP and the native protocol, the new field with its
  default; an update of such a node writes it back in the newer layout. Code generated from a
  conflicting version (a field's scale changed under the same number) gives `SchemaMismatch`
  naming the field and both types.

## 7. Open

* The change stream over HTTP as server-sent events in the typed layer (batches today).
* Aggregates over an index range, `avg` and grouping; sorting by anything but the key
  (an index gives another order); a typed bridge to the SQL projection's tables.
* Async forms (planned for 0.7.1): Rust (`tokio`) and Python (`asyncio`) get async twins of the
  version 2 `Db`, Java `CompletableFuture` forms, with the same names and results; `changes` of an
  async handle is the language's asynchronous stream, typed (OliviaDB/oliviadb#354). TypeScript's
  forms are asynchronous already.
* DL/I aggregates (`oliviadb_dli_view` layouts) as generated models of their own.

## 8. Change streams

One stream of changes, the same in the four SDKs and on both transports (OliviaDB/oliviadb#333,
OliviaDB/oliviadb#354). It is opened by `watch(paths).from(p).stream()` (TypeScript `watchStream`,
Python `watch_stream` and `watch_started`, the asynchronous forms in the languages that have them)
and by `changes(paths, from)` on the version 2 handle. The records are those of
`native-protocol.md` 6.2, over HTTP those of `GET /v1/changes`.

* **Start.** The call returns when the start is fixed: over the native protocol at STARTED, over
  HTTP at the answer of the first `GET /v1/changes?from=...`. A write made after it returns is on
  the stream. `start_position` is where the stream starts.
* **The consumer's pace is the only flow control.** `buffer` (default 256, at least 1) is the most
  records the client holds that the consumer has not taken. Over the native protocol the stream is
  opened with `credit=buffer` and the client sends CREDIT as records are taken (at the latest when
  half of `buffer` has been taken since the last grant); the server never sends more than the credit.
  Over HTTP the stream is a paged pull: `GET /v1/changes?limit=min(buffer,1000)` from the position of
  the answer before, sent only when the consumer has taken the records of that answer, and after
  `poll` (default 500 ms) when an answer had no record. The server holds nothing for an HTTP stream
  (no event-stream slot). A slow consumer therefore costs bounded memory in client and server, and
  no record is dropped.
* **A server without credit.** Over the native protocol a client sends `credit` only to a server
  whose READY `features` list `watch.start-ack` (0.6.0 and later; credit itself is older, but a
  server older than the features list cannot be asked). Against another server the client bounds its
  own queue (the SDK's bound of 0.6, not `buffer`), and a consumer that falls further behind gets
  `change-buffer-full`, which names the position to resume from: the stream is cancelled, nothing is
  dropped silently. Over HTTP the pull works against every server.
* **Position and resumption.** `position` of the stream is the position after the last record the
  consumer took (before the first, the position the stream starts after; `None`/`null` while a server
  that does not say has confirmed none). A stream opened with `from` = `position` continues with
  exactly the records after it: within one stream nothing is lost or repeated; across restarts of an
  application that stores `position` after it has handled a record, a record handled but not yet
  stored is delivered again (at least once; `key` is the same).
* **The SDK resumes by itself** from `position` when the server ends the stream with `stream-paused`
  (the consumer took nothing for longer than `credit_timeout_ms`), when the connection is lost and the
  client can connect again, and after a retryable 503 (`busy`, `shutting-down`). Five failures in a
  row without a record or a successful answer end the stream with the last error.
* **Position expired.** A `position` older than the changes the server keeps is 410
  (`native-protocol.md` 4.10): the SDK raises its named error `PositionExpired` (Rust: the problem's
  `reason` `position-expired`; see the language's error type) with the refused position and the
  oldest one the server accepts (`oldest_position`, absent from a server older than 0.7). It is never
  retried: the application reads the current data again and opens a new stream.
* **Ending.** The stream is closeable in the language's way (Rust drop, Java `close()` /
  try-with-resources, TypeScript `return`/`break`/`signal`, Python `close`/`aclose`/`with`/`async
  with`). Closing sends CANCEL; the server frees the stream's slot before it handles the next
  request of that connection (`native-protocol.md` 3). Over HTTP there is nothing to free.

## 9. A token given as a function (OliviaDB/oliviadb#1153, from 0.7.1)

Every client form that takes a token also takes a function that gives it. An API key stays a string.

1. The SDK keeps the token. It is due when the JWT's `exp` (read without checking the signature) is
   near: a fifth of the lifetime the token had when it came, 30 s at most. A token without a readable
   `exp`, or already past it by the local clock, is kept until a 401.
2. One call at a time: requests that find the token due or dropped wait for one refresh.
3. A 401 drops the token the refused request carried, not a newer one. The function is asked; if it
   gives another token the request is sent once more, a write too (401 is answered before any work).
   The same token again: the 401 is raised. One resend per request.
4. A function that fails while the token is only due: the old token stays in use, asked again after
   5 s. Without a token its error reaches the caller.
5. A write already sent once without an answer, then refused with 401 and no new token: outcome
   unknown, never "not done".
6. Native protocol: the server checks the connection's credential on every frame but PING, answers
   401 (P12) and closes the connection. A reconnecting client opens a new connection before `exp`
   and leaves the old one to its requests and streams in flight. After a P12 it takes another token,
   connects and sends the refused request once more. Other writes in flight on a closed connection
   end as outcome unknown (this is why the SDK moves before `exp`). A single connection asks once.
7. Streams: the server ends a stream with 401 when its credential ends. A stream the SDK resumes
   after a cut is resumed after a 401 too, from its position (once per opening; a refused opening
   is raised). A raw stream (SSE, CHANGES, watch events) ends with the 401.
8. A capability probe answered 401 is not an answer about the node: it is not remembered.

Python: a blocking client takes a plain function (an `async def` is a TypeError); the asyncio native
client takes both, and runs a plain one on a worker thread.

Not covered: the DL/I library's client mode takes `key`/`key_file` (C ABI), no function.
