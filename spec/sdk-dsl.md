<!-- SPDX-License-Identifier: Apache-2.0 -->
# Typed models and queries in the SDKs

**Status: implemented in the four SDKs for 0.1.2 (`oliviadb codegen --lang rust|ts|python|java`).**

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
  and connection). A field the writer's layout lacks gets the value the server showed for it
  (the deployed layout's default) or, when it showed none, its type's default (`schema.md`
  4.5); a field the model lacks is ignored; a field renamed under the same number is read
  under the model's name. Types must agree under the same number, except that an `enum` may
  have been widened (every written member, name and stored value, still in the model's) and a
  `ref` reads as its target's path either way. A conflict (another type, length or scale) is a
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
| model: fields and, for tree reads, child collections | `struct Customer { id, name, .., accounts: Vec<Account>, cards: Vec<Card>, notes: Vec<Note> }` | `record Customer(String id, String name, .., List<Account> accounts, ..)` | `interface Customer { id: string; name: string; ..; accounts?: Account[] }` | `@dataclass(frozen=True) class Customer: id: str; name: str; ..; accounts: list[Account]` |
| key | `CustomerKey { id }` | `Customer.Key(String id)` | `{ id: string }` | `Customer.Key(id=...)` |
| node path (one node) | `CustomerPath` | `CustomerPath` | `CustomerRef` | `CustomerPath` |
| collection path (a type under a parent) | `Coll<Account>` | `AccountColl` | `AccountColl` | `AccountColl` |
| patch (fields to set, numbers to add) | `AccountPatch` | `Account.Patch` | `AccountPatch` | `Account.Patch` |
| new node (all fields of the type) | `NewAccount` | `Account.New` | `NewAccount` | `Account.New` |

Child collections in a model are filled by tree reads only; a node read leaves them empty
(Rust, Python), `List.of()` (Java) or absent (TypeScript), and the model says which it was
(`is_tree()`).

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
| `list(coll)`, `.after(k)`, `.to(k)`, `.prefix(..)`, `.limit(n)` | a collection path | `GET .../<Type>?after=&to=&prefix=&limit=`; a page with `next` |
| `lookup(Index.name(parts))` | an index of the schema: a `unique` index answers the record's root or none (Rust `Option`, Java `Optional`, TypeScript `T \| undefined`, Python `T \| None`); another index a list of hits (indexed path, record path, root) | `GET /v1/lookup/<index>?key=` |
| `search(Aggregate, text)`, `.budget(n)` | an aggregate | `POST /v1/search/<aggregate>` |
| `insert(coll, New{..})`, `.position(..)` for twins | a collection path | `POST`; the answer gives the version and the new node's path (a twin's with its ordinal) |
| `update(node, patch)` | a node path | `PATCH` with `fields` and `add` |
| `delete(node)`, `.if_exists()` | a node path | `DELETE` |
| `txn(|t| ..)` | the above, inside one transaction; `t.unchanged_since(node, v)` | `POST /v1/txn` with their ops, all or none, within one aggregate record (`txn scope aggregate`: a transaction across records is answered 403) |
| `watch(paths)`, `.from(position)`, `.limit(n)` | node or collection paths a `watch` grant covers, `*` for a key (`Customer::any().accounts()`); a change's `before` and `after` are models of the watched type or a type under it | one batch of `GET /v1/changes` over HTTP; over the native protocol the change stream as it comes (`stream()`, TypeScript `watchStream`, Python `watch_stream`). A batch over the native protocol, and the stream over HTTP, fail with an error that says which to use |

A patch sets fields (`set`) and adds to numeric fields (`add`, the network API's relative
update: no read, exact for integers and decimals). A patch cannot name a field the profile
does not let the operation change (it does not compile, or for Python is absent).

`txn` runs the closure once, collecting operations; nothing is sent until it returns, then
the transaction is one `POST /v1/txn`. Reads inside the closure (`t.get`) are sent at once
and record the version they read; `t.update_checked(node, f)` reads the node, applies `f`
to the model, and sends the difference with `unchanged since` that version (412 when another
writer changed it; the SDK retries the closure, by default three times, only on 412).

## 4. Runtime

* **One decoder for both transports.** A read is decoded into the model from the node form of
  the network API (`path`, `type`, `key`, `fields`, `layout`, `children`): over HTTP the
  JSON answer, over the native protocol the rows given in that form by the SDK's row reader
  (`Rows::to_json`, which decodes each value by the layout of its descriptor,
  `native-protocol.md` 5). The same read therefore gives equal models over both, and the
  layout check is one. Rust's `get(..).rows()` gives the rows themselves, undecoded.
* **One client per database**, as today: `Client` (Rust), `OliviaDbClient` (Java, TS,
  Python) or `NativeClient`; a generated `Db` wraps either: `Db::new(client)`.
* **Untyped paths**, for dynamic schemas and tools: `Path::root("Customer").key(["42"])
  .child("Account").key(["1001"])` (each language's builder), read with one entry point
  spelled alike in the four (`get_untyped` / `getUntyped`, likewise `list_untyped`), which
  answers generic nodes (`Node { type, key, fields: map of values }`). Key parts are encoded by the
  runtime (percent-encoding, `,` between parts, `~ordinal`), never by the caller.
* Errors keep the network API's: problem documents with `status`, `retryable`, and the
  version of a write whose outcome is unknown.

## 5. Examples

The same four tasks in each language: (1) a customer with all accounts and their cards;
(2) a page of accounts after a key; (3) a transfer between two accounts of the customer in one
transaction (between two customers it is two transactions and a record of the transfer, as the
banking guide of the core's documentation shows); (4) the customer of a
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
    t.update(Customer::key("42").account("1002"), AccountPatch::new().add_balance(amount))
})?;
// 4
let owner: Option<Customer> = db.lookup(Index::card_by_pan("5500000000000004")).send()?;
let any: oliviadb::Node = db.get_untyped(oliviadb::Path::root("Customer").key(["42"])).send()?;
```

### Java

```java
var db = new BankDb(OliviaDbClient.builder(uri).apiKey(key).build());
// 1
Customer c = db.get(Customer.key("42")).tree().send();
c.accounts().forEach(a -> System.out.println(a.number() + " " + a.balance()));
// 2
Page<Account> page = db.list(Customer.key("42").accounts()).after("1001").limit(50).send();
// 3
db.txn(t -> {
    t.update(Customer.key("42").account("1001"), a -> a.addBalance(amount.negate()));
    t.update(Customer.key("42").account("1002"), a -> a.addBalance(amount));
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
  t.update(Customer.key("42").account("1002"), { add: { balance: amount } });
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
    t.update(Customer.key("42").account("1002"), Account.Patch(add_balance=amount))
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
  one, `updateWith(path, patch)` takes one built before.

## 6. Tests the implementation carries

* `schema/examples/bank.olv` generated in all four languages, whole and per profile
  (`teller`, `kyc_agent`): the profiles' programs check rows, masks, ranges with pages, twins'
  ordinals, inserts at a position, as-of reads, the search budget and the change stream; the four example programs above, each in each language, against a
  live server, with the answers worked out by hand from the data loaded (as the generated
  clients' tests do today).
* Compile-fail cases: an operation the profile does not grant, a patch field it does not let
  change, a key of the wrong arity or type (Rust trybuild, Java and TypeScript compiler runs,
  Python with mypy).
* Decoding the same reads from rows (native) and from JSON (HTTP) gives equal models.
* After a schema change (a field added to a type): nodes the older version wrote are read by
  code generated from the newer one, over HTTP and the native protocol, the new field with its
  default; an update of such a node writes it back in the newer layout. Code generated from a
  conflicting version (a field's scale changed under the same number) gives `SchemaMismatch`
  naming the field and both types.

## 7. Open

* The change stream over HTTP as server-sent events in the typed layer (batches today).

* Async forms: Rust (`tokio`) and Python (`asyncio`) get async twins of `Db`; Java's
  `CompletableFuture` forms. The blocking forms come first.
* DL/I aggregates (`oliviadb_dli_view` layouts) as generated models of their own.
