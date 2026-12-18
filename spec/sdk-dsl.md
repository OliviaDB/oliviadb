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
  catalog lists only the aggregates the caller's profile reads. A field the writer's layout lacks gets the value the server showed for it
  (the deployed layout's default) or, when it showed none, its type's default (`schema.md`
  4.5); a field the model lacks is ignored; a field renamed under the same number is read
  under the model's name. Types must agree under the same number, except that an `enum` may
  have been widened (every written member, name and stored value, still in the model's) or the
  written one is the widened (every member of the model, name and stored value, is in the written
  enum: code a version behind reading a newer node), and a `ref` reads as its target's path either
  way. In the second case only a node whose value is a member the model lacks is a `SchemaMismatch`,
  naming the type, the field, its number, the member and the layout; the other nodes, and a listing
  of them, read. A conflict (another type, length or scale) is a
  `SchemaMismatch` error naming the type, the field, its number and both types; a layout
  neither the connection nor the server can describe is one too. Nothing is decoded by guess.
  Key parts are not checked against the writer: a key change makes another type and is
  refused by `schema plan`. Writes always send the generated code's fields, which the server
  writes with the deployed layout, so an update of an older node writes it back in that
  layout.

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
a word of the language or of the runtime (`type`, `class`, `get`) gets a trailing `_`.

**The discriminator carries its case.** A field with `variant on` is typed by its cases, not by a
plain enum: `kind: CustomerKind` where `CustomerKind::Retail { birth_date }` and
`CustomerKind::Corporate { reg_no }` (an enum member without a case has no fields). Reading it
says which case the node is and gives that case's fields; a patch that sets it gives the new
case's fields with it, as the network API requires.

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
| `.where(cond)`, `.count()` | a collection path | `?where=<json>` (conditions on fields the profile shows; `limit` is then the nodes examined, the page has `next`), `?count=true` (`native-protocol.md` 4.6). `count()` follows `next` at one `as_of` version and gives the total (Python `count(coll, ..)`); a filter on a masked or hidden field is not offered by the generated conditions (and is 403 if sent) |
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

`txn` runs the closure once, collecting operations; nothing is sent until it returns, then
the transaction is one `POST /v1/txn`. Reads inside the closure (`t.get`) are sent at once
and record the version they read; `t.update_checked(node, f)` reads the node, applies `f`
to the model, and sends the difference with `unchanged since` that version (412 when another
writer changed it; the SDK retries the closure, by default three times, only on 412; in Python `with db.txn() as t:` runs its block once and raises the 412, and `db.run_txn(f)` is the form that retries).

A precondition on a value: `t.check(node, where)` (`where`: field and value, or field and one
of `eq`, `ne`, `gt`, `ge`, `lt`, `le` with a value, built from the node's generated field
names) is sent as `{"op": "check", "path", "where"}`. It is refused (412, `precondition-failed`,
members `path`, `field`, `op`, `expected`) only when a value differs, not when another field of
the node was changed. The SDK's retry of the closure on 412 is for `unchanged`; a 412 that has
the members `field` and `op` is the answer of a `check`, not a race, and is raised to the caller.
A field the profile masks or hides is not offered by the generated `where`; sending it is 403.

A number taken inside the transaction: `t.update(node, patch)` with an `add` returns, besides
the operation, a **bound value** for each added field (Rust `t.update_as(account, patch.add_next_seq(1), "s", "next_seq")?`, Python `t.update_as(account, patch, "s", "next_seq")`, TypeScript `t.updateAs(account, patch, "s", "nextSeq")`: a name for the value and the field's name as a string, so a wrong field is refused when the transaction runs; Java `t.updateAs(account, p -> p.addNextSeq(1), Ledger.Added.NEXT_SEQ)`: a typed field handle, so a field that cannot be bound does not compile), which can
be a key part of a later node path of the same closure (`account.child(Entry.key(seq))`). The
SDK sends `"as"` on the update and `$name` as that path segment (`POST /v1/txn`); the answer of
the update holds the new values (`values`). No read is made, so no `unchanged` precondition and
no 412 retry on a hot record: the server retries the transaction itself on a conflict. A bound
value is a number, a key part of an integer or decimal type.

## 4. Runtime

* **One decoder for both transports.** A read is decoded into the model from the node form of
  the network API (`path`, `type`, `key`, `fields`, `layout`, `children`): over HTTP the
  JSON answer, over the native protocol the rows given in that form by the SDK's row reader
  (`Rows::to_json`, which decodes each value by the layout of its descriptor,
  `native-protocol.md` 5). The same read therefore gives equal models over both, and the
  layout check is one. Rust's `get(..).rows()` gives the rows themselves, undecoded.
* **Java runtime interface 2.** Generated Java code names the release of the generator and the
  runtime interface number it was written for (`ModelType.requireRuntime("0.6.0", 2)`, checked
  when the generated class loads); a runtime of another interface number refuses it, naming both,
  so code generated by an older `oliviadb` is regenerated, never half-working. Number 2 is the
  shape of this section: descriptors built by `ModelType.of(..)` and `FieldType` (the ten-argument
  `ModelType` constructor of interface 1 is gone), enum fields as `Coded` (the stored code is
  written once, by the enum), and the node's path as the last component of every model
  (`entry.path()`, and `entry.node()` for the typed path, so a child read in a tree can be
  addressed: `db.delete(entry.node())`).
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
* Async forms: Rust (`tokio`) and Python (`asyncio`) get async twins of `Db`; Java's
  `CompletableFuture` forms. The blocking forms come first.
* DL/I aggregates (`oliviadb_dli_view` layouts) as generated models of their own.
