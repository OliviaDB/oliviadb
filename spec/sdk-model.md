# The application's own classes as the model (SDK 0.7.1)

Status: third draft, after review and the Python pilot. It specifies what OliviaDB/oliviadb#626, #629, #630, #631,
#632 and #635 ask for (#634 comes last). It adds to `sdk-dsl.md`. Generated code (API 1 and API 2)
keeps working; API 1 is marked deprecated in 0.7.1 and nothing is removed.

The classes a developer writes are what the SDK reads, writes and returns. There is no second,
generated model, and no path, layout or field number on a user's type. Everything here is client
code over the network API of a 0.7 server (capabilities `txn.returning`, `read.fetch`,
`txn.idempotency-lookup`; `open` says which is missing).

**The one rule of transactions.** The server's transaction is serialisable. The application's
`work` is optimistic: it is protected exactly by the reads listed in 5.1, and it sees **no
snapshot** while it runs.

**Beside API 2:** there the transaction has `read` (a dependency) and `peek` (none) and no `get`. In
the model every point read in a transaction is a dependency and is called `get`; `peek` means the same
in both.

## 1. Declaring the model

The marks of code-first schemas are the declaration. A class that emits the schema is the class the
SDK returns.

| | Python | TypeScript | Java | Rust |
|---|---|---|---|---|
| root, child | `@olv.aggregate()`, `@olv.child(P)` on a dataclass or pydantic model | `class Customer extends entity(customerNode) {}` | `@Aggregate`, `@Child(parent=)` on a class or record | `#[derive(oliviadb::Node)]` |
| key, field | `olv.key(..)`, `olv.field(..)` | `k(..)`, `f(..)` of the node | `@Key`, `@Field` | `#[olv(key)]`, `#[olv(field)]` |
| children | `orders: Children[Order] = olv.children()` | the node's `children` | `@ChildCollection Children<Order> orders` | `#[olv(children)] orders: Children<Order>` |
| version, optional | `version: Version = olv.version()` | `{ version: "version" }` in the node | `@EntityVersion Version version` | `#[olv(version)] version: Version` |

A version field only shows the number of the version the node was read at. It is not a field of the
schema and changes nothing in what is guarded.

**Rust:** the derive implements the model only for a struct marked `#[olv(model)]`; without it a
struct is a schema description as in 0.6, so an existing code-first struct still compiles. Every field
of a model struct implements `model::Value`. The model's refusal is `oliviadb::model::Refusal`.

**TypeScript** uses no decorators, parameter properties or enums, so that a model runs under Node's
type stripping. `aggregate` and `child` give descriptors; the classes are bound to them by the list
given to `open` (`await EntityDb.open(client, schema, [Customer, Order])`), and only that list
says which class a child is built as.

Where a mark names no type, it is taken from the language's standard words (Java `@Size`,
`@Digits`; Python `StringConstraints`, `Field(max_digits=)`; value types in Rust and TypeScript). A
size that cannot be found is an error of the emitter, not a default.

**What `open` checks:** the classes against the deployed schema (their layouts and declared
conditions, as far as the data catalog lists them for the profile) and the server's capabilities,
and the fields against what the profile reads (1.4). Over the native protocol (Java's
`NativeTransport`) the data catalog is the route `CATALOG` of a server with the capability
`catalog.native` (`native-protocol.md` 4). A server without it has no catalog route there: a
class is then checked by its layout at its first decoded node, before an object is built from
it, and writes rely on the server's refusal of an unknown field or a wrong type, which applies
nothing. A refusal by a grant or a row rule can still come at run time.

**Facts of the profile.** Whether the profile keeps results for idempotency keys is in the data
catalog (`idempotency_keep`, `native-protocol.md` 5). Where the catalog cannot say (a server
without `catalog.fields`, a key without the read scope) it is learnt from the first refusal and
kept for the life of the handle: a 422 with `reason` `idempotency-not-kept` (a 0.7.0 server: a
`detail` that starts with `idempotency_key:`) to a write that carried a key the SDK made. The
refused request applied nothing, so the SDK sends it once more without the key and makes no more
keys (5.5). A key the application gave is never dropped: that refusal is passed on.

### 1.1 Value types and stored codes (#632)

A value type has one component that is stored as that component: a Java record with one component,
a Rust newtype deriving `oliviadb::Value`, a one-field frozen dataclass marked `@olv.value`, a
TypeScript `value(schemaType, from, to)`. Its constructor runs when it is read; a failure is a
decode error naming the field. A Python `NewType` is a name only and checks nothing. An enum's
members carry their stored codes; a stored code with no member is a decode error, never a default.

### 1.2 How objects are built

| language | built by | a declared field the answer does not have |
|---|---|---|
| Python | without running `__init__` or pydantic validators | `NotLoaded` when used |
| TypeScript | the class's prototype; no `#private` fields in an entity | `NotLoaded` when used |
| Java | the canonical constructor of a record, a no-argument constructor of a class | cannot be built: a decode error at the read |
| Rust | the struct literal of the derive | the same as Java |

**A declared field the answer does not have is never shown as null, empty or zero,** optional or
not. An answer has `null` for a field that is absent from the node and no member at all for one
the profile does not show (`native-protocol.md` 5), so a client tells them apart: none or `null`
is only ever the first. The way out where a profile shows part of a node is a **projection**: a
class of the same node that declares the fields it reads (`@olv.projection(Customer)`,
`projection(customerNode, [..])`, `@Projection(Customer.class)`,
`#[olv(projection = Customer)]`). A projection is read only. A masked field is read as the server
shows it where its type can hold the mask, and is never written. The class keeps its own
equality; the SDK promises none.

### 1.3 Keys, addresses, references (#635)

* A **key** is the key parts of one node among its siblings (`o-1`).
* An **address** is the whole chain of types and keys from the root, with a twin's identity.
  `db.ref(Customer, "C1").child(Order, "o-1")`. No call takes a path string or a type name.
* A **stored reference** `Ref<Customer>` is a field. It is made from an entity or an address,
  compares by address, and is read with `get(ref)`. It loads nothing by itself. A target that is
  gone is the target's `NotFound`. References by index and relative references are not in 0.7.1.

### 1.4 What the profile reads and writes, at `open`

With the capability `catalog.fields`, `open` compares each class with its type in the data catalog
(`native-protocol.md` 5). The client cannot tell a hidden field from one the schema does not
have, and its message says both: `<Class>.<field>: this key's profile does not show it, or the
schema does not have it`.

| the catalog says | `open` |
|---|---|
| the type is listed with `fields`; a field of the class is in neither `fields` nor `writable` | refuses, naming the field in those words. A projection that leaves the field out opens |
| the field is in `writable` and not in `fields` | accepts: the field is written. A read does not show it (1.2) |
| the type is listed without `fields`: the profile only writes it | accepts without looking at the fields; an unknown field or one no grant names is refused by the server at the write, which applies nothing |
| the type is not listed | does not check the class; a call is answered as the server answers it |
| a field is in `masked` | refuses a class, projection or not, whose type for it cannot hold the mask |
| a field is in `partial` | accepts: a read that does not have the field shows it as not loaded in Python and TypeScript and fails in Java and Rust (1.2), never as none |
| `rows` | accepts. The client's `NotFound` of the type says that the node may be hidden by the profile's row rules |

**A server without `catalog.fields`** (0.7.0 and older) answers none of these members, and a key
without the read scope is refused the catalog (403). `open` then makes no field check and says
so once, through the language's usual log, naming the reason; it never takes a missing member to
mean that a field is shown or hidden.

### 1.5 Variants: a node type's cases as the application's own types (#634)

A `variant on` (`schema.md`) is declared by the classes of its cases. The application writes no
discriminator field: a class that stands for one enum member implies it, a class that stands for
several declares it.

| | Python | TypeScript | Java | Rust |
|---|---|---|---|---|
| base | `@olv.aggregate(discriminator="kind")` on a dataclass | a node with `discriminator: "kind"` and `cases: {person: {code, fields}}` | `@Aggregate(discriminator = "kind")` on a sealed interface or a sealed abstract class | `#[derive(oliviadb::Node)]` struct with `#[olv(variant)] kind: PartyKind` |
| case | `@olv.case(Party, person="P")` on a subclass | `class Person extends variant(Party, "person") {}` | `@Case(name = "person", code = "P")` | a variant of `#[derive(oliviadb::Variant)] enum PartyKind`, `#[olv(code = "P")]` |
| several members | `@olv.case(Party, company="C", trust="T")`, the class declares `kind: Literal["company", "trust"] = olv.discriminator()` | `variant(Party, "company", "trust")` | `@Case` repeated, a `@Discriminator` component | one variant for each member |
| fallback | `@olv.unknown_case(Party)` | `unknownCase(Party)` | `@UnknownCase` | `#[olv(unknown)] Unknown(String)` |

TypeScript's cases form a discriminated union on the discriminator; members whose entries of `cases`
share one `fields` object are one class's block, and `open` is given the base and every case class. Java's
`open` is given the sealed type alone; of a sealed interface the common fields are those it declares
as methods, marked alike in every case. In Rust a
member is its variant's name in snake case (`name = "..."` overrides it); there are no case
repositories: the discriminator is a field to query by (`Party::KIND.eq("person")`). Spring's model repositories are beans of `Repository<T>`, so
there `list()` is the `findAll` below. Rust has no subclasses: the
cases are an enum in the struct.

**The schema they emit** is the one the schema language has: the discriminator as an enum with its
members in the order of the cases, then `variant on <field>` with a block for each case in that
order. Fields of cases take their numbers from the lock file as other fields do. Classes written for
a schema that was deployed from generated code emit exactly that schema: names, codes, order and
numbers.

**Reading** gives each node as its case's class. A member the classes do not know (a newer schema)
gives the fallback, which holds the common fields and the member's name; it may be saved (common
fields only, and only those that changed) and deleted, not inserted or changed in case. Without a
fallback it is a decode error naming the type, the key and the member; a listing does not skip the
node. An application deployed separately from its schema declares a fallback.

**Queries.** A repository of the base type gives every case; its conditions, order, indexes and
grants are on the common fields. A repository of a case gives only that case: its listings add the
condition on the discriminator, and `get` of a node of another case is its own refusal, naming the
case asked for and the case the node is (not `NotFound`). Conditions on fields of a case are not
offered (`schema.md`, expressions). Spring Data: `findAll` of the base repository gives every case,
a case's repository its own.

**What the profile shows.** A discriminator that is hidden or masked leaves no way to choose a
class: `open` refuses the classes, from the data catalog. A hidden field of a case follows the rule
of hidden fields of other classes (1.4); it is never shown as absent. Without `catalog.fields` both
show at the first node read, as a decode error naming the field.

**Changing the case** of a stored node is its own operation, since an object's class cannot change:
`change_case(loaded, new)` (TypeScript and Java `changeCase`; Rust assigns the field and saves).
One request patches the discriminator, every field of the new case and the common fields that
differ, guarded by what `loaded` was read at. The server drops the old case's fields and their
index entries, unique ones included, in the same operation; `loaded` is stale afterwards and the
result is of the new class. A case has no child types of its own, so no child is affected. A plain
save never changes the case.

## 2. Tracking

What the SDK knows about an object read or written (its address, the version, which fields it has,
their values at the load) is SDK state, never a field. In Python, TypeScript and Java it is held
beside the object; in Rust a read gives `Loaded<T>`, which derefs to `T` and carries it.

The values at the load are a **copy in the wire's encoding**, so that a list or a byte array changed
in place is seen, and are compared by the schema's types (a decimal at the field's scale). An
optional field set to none is sent as null. Keys cannot be changed; server-assigned and masked
fields are never sent.

## 3. Reading and writing (#629)

The handle is `EntityDb`, opened by `EntityDb.open`. It does not replace a generated `Db`.

**Repositories read.** `db.repository(Customer)`. The application's repository class holds or
extends one.

| read | does |
|---|---|
| `find(address)` | the entity or none |
| `get(address)` | the entity, or `NotFound` |
| `get(address, fetch)` | with the children named, at one version |
| `get_all(addresses)` | in their order; a missing one is `NotFound`. More than 100 are several requests, each at its own version |
| `list()`, `list(parent)` | a `Listing` of `sdk-dsl.md` 3.2, of entities |
| `find_by(fields, values)` | by a unique index, all its parts: the node of the indexed type, or none |
| `list_by(fields, values)` | by an index that is not unique: a `Listing` (3.2) |

`fields` names the index by its fields in order (one field may be given alone); `values` likewise.
A collection that a fetch did not give whole is never shown as whole: iterating it goes on with
pages, at the same version. Iterating a collection that was not fetched at all is `NotLoaded`.

**The handle writes;** a transaction writes with the same words and arguments. There is one form of
each write, and **nothing cascades**: children are inserted, saved and deleted by their own calls.

| write | does |
|---|---|
| `insert(entity)` | a new root; `AlreadyExists` |
| `insert_under(parent, entity)` | a new child of an address or an entity, read or not |
| `save(entity)` | the changed fields of this node |
| `update(before, after)` | the same between two values of one node, for records and frozen classes |
| `delete(entity or address)` | the node; what the schema's rules do with what is under it |

`save` and `update` with no change send nothing. `before` is an object this `EntityDb` read; `after`
has the same key. `save` refuses a record or frozen object with an error that names `update`.

**Guard.** `save` and `update` send only the changed fields and **guard the whole node's version as
loaded** (`unchanged`): a write of the node by anyone since the load, of any field, is
`ConcurrentUpdate`. `delete(entity)` is guarded the same way; `delete(address)` is not.

**By field, on request.** `save_by_field(entity)` and `update_by_field(before, after)` guard only
that each changed field still has the loaded value (`check`), so two writers of different fields
both succeed. **Weaker:** no rule between two fields holds (one writer lowers `limit`, another
raises `balance`: both succeed), and a value changed and changed back is not seen. A changed field
of a type `check` cannot compare is refused at the call.

### 3.1 The receipt

Every write outside a transaction returns a receipt; a transaction returns one for each write:
`address`, `version`, `outcome` (`sdk-dsl.md` 3.10), `replayed`, and the node's `value` when the
server returned it whole. The SDK asks for it (`returning`).

* The whole node returned: a mutable object is **refreshed completely** (every field and the
  version); for a record or frozen class the receipt's `value` is the new tracked object and the
  old one is stale.
* Not returned (no `get` grant, the answer too large, a field not shown): the object is **stale**.
  It is never left with old fields under a new version.

A stale object raises `StaleEntity` at `save`, `update` and `delete`: read it again. So does an
object this `EntityDb` never read or inserted. After `update(before, after)`, `after` is the refreshed
object (a mutable class) and `before` is stale.

A receipt of a write in a transaction is filled when the transaction commits. Its `address` is known at
once; reading `version`, `outcome`, `replayed` or `value` before that is `NotLoaded`. (The address of an
insert whose key the server assigns is known only then too.)

### 3.2 Listings

`list()`, `list(parent)` and `list_by` give a `Listing` of entities with the options, words and rules of
`sdk-dsl.md` 3.2 and 3.3: `from` (Python `from_`), `to`, `after`, `limit`, `descending`, `where`, `as_of`,
`snapshot`. Each returns a new listing; `page()` reads one page, iterating reads all (section 8).

* `from` and `to` take a key of the listed type, or its leading parts, both inclusive; `from` is the
  lower end in either order. A type without a key has neither.
* `limit` is the most items of one page. **The newest N** of a child whose key orders by time is
  `.descending().limit(n).page()`.
* `where` is a condition on fields; a key part is bounded with `from` and `to`, not with `where`.
* Of `list_by`: `values` are equal values for all the index's parts, or for all but the last; only in
  the second case do `from` and `to` apply, to the last part. An index listing has no `descending`
  (the server has none).
* The objects of a page are tracked at that page's version.

## 4. What is not in an object

An object is one node and the children that were fetched. It is not a graph that is saved: adding
to or removing from a collection in memory changes nothing on the server.

## 5. Transactions (#636, the part in 0.7.1)

`db.run_txn(work)` (TypeScript and Java `runTxn`) runs `work(tx)` and commits it, rerunning as 5.4
says; `db.transaction` runs it once. **First read, then write:** after the first queued write, a
read of any kind raises `ReadAfterWrite` before any request. So no read can miss the run's own
writes. `tx` has the repositories' reads and the writes of section 3. An exception of `work` sends
nothing; its return value is returned after the commit.

### 5.1 What the commit depends on

| read | dependency sent with the commit |
|---|---|
| `get`, `find`, `get_all`, reading a `Ref` | the node as read: `unchanged`. **A node that was not there is a dependency too**: it must still not be there |
| `get(.., fetch)`, `list(parent)` | the node and everything under it, new children too: `unchanged` with `scope: aggregate` |
| `peek` | **none.** Reads at once, like `get` |
| `find_by_unguarded`, `list_unguarded`, `list_by_unguarded` | **none:** an index or a range of roots cannot be guarded, and the names say so. `get` what the decision rests on |

`find_by`, `list_by` and `list()` of roots do not exist on `tx`. An aggregate guard is refused by
the server where the profile has `rows` rules in the aggregate, or above 100,000 nodes under the
node; the refusal reaches the caller.

A second read of one address in a run gives the first read's answer. Point reads of a run are sent
by `batchGet`, whose answer carries the version that guards "not there". Where the parent of an
absent node is absent too, the highest absent node is guarded.

A work that only reads still has its dependencies confirmed before its result is returned. Where they
are all node dependencies (a node as it was, or still not there) and at most 100, the SDK sends one
`batchGet` of those paths, which reads one snapshot: for each node the same `layout` and `fields` as
first read, and 404 for each absent one. Versions are **not** compared: the `version` of a node in an
answer is the version of the snapshot it was read at, not of its last change, so it moves with any write
in the store (`unchanged` and `if_version` ask the server whether the node changed after that snapshot,
which is exact). A node changed and changed back is accepted. A difference is treated as a 412 (`ConcurrentUpdate`, or the next run). This needs the read
scope only. A dependency on what is under a node, a `check` or `require` (which advances its node's version), or more than 100 nodes go to
`POST /v1/txn` as operations, which needs the **write scope** although nothing is written; with a key
that has only the read scope the server's 403 reaches the caller. A result that was not confirmed is
never returned. A work that neither reads nor writes sends nothing.

### 5.2 Writes that read nothing

| write | sends |
|---|---|
| `tx.increment(entity or address, field, n)` | `add`, on the server: writers of one record do not conflict |
| `tx.set(entity or address, field, value)` | `update`: the field whatever it was |
| `tx.check(entity or address, condition)` | `check`: an ad-hoc condition on the values |
| `tx.require(entity or address, condition)` | a condition the schema declares, as in API 2 |

**Order of the request:** first all dependencies of 5.1, then the writes and conditions in the order
called, with the values they had at the call. So a `check` after an `increment` sees the
increment. One exception: a `require` of an `after` condition is a rule on the result, so it is sent **after all
the writes**, wherever it was called (at its call place it would be judged on the old value and pass).
A second `save` or `update` of one node in a run is `DuplicateWrite`; `tx.delete` and
`tx.save` take only objects read by this run (`StaleEntity` otherwise). `save` in a transaction
needs no guard beyond the dependency of its read; an object from `peek` or an unguarded read gets
one.

A field is named by a typed member (section 7), never by text.

### 5.3 Attempts

Each run of `work` is an attempt of its own: its reads, tracked objects, queued writes and receipts.
Nothing is filled into an object before the commit is confirmed. **After a refused or abandoned
attempt its objects are detached** (stale); an object the application made and inserted is as it
made it. The SDK does not undo changes the application made to objects in memory, and `work` may
run more than once: mail, payments and logs that must happen once go after the commit.

### 5.4 When `work` runs again

Only when the refusal is `precondition-failed` with reason `changed`, or 410 `gone`, of a
dependency the SDK added from this attempt's reads (told by `op_index`). One attempt and at most
three more, with the pauses of `sdk-dsl.md` 3. Never for a `check`, a `require`, `AlreadyExists`, a
version the application gave, `not-yet-visible`, a refusal without `op_index`, or an unknown
outcome.

### 5.5 An answer that does not come

A key travels in the body of `POST /v1/txn` (`idempotency_key`) and, for a write of one node, in the
HTTP header `Idempotency-Key`. **The header value is the key as it is, without quotes**: the server
takes every character as part of the key, so a quoted value is another key and `txn_result` finds
nothing.

Where the profile declares `idempotency keep <duration>` (`schema.md` 6.4), the SDK makes a key for
**every submitted attempt** and every single write, freezes the request, and on an unknown outcome
sends **the same request under the same key** again, at most three times; it is never rebuilt. Then
`OutcomeUnknown`, with the key, for `db.txn_result(key)`. A new attempt is made only after a
definite refusal.

For recovery across a restart the application gives `run_txn` its own durable key. The SDK then asks
for its result first and does not run `work` when there is one. A result that is gone or expired is
not permission to run again: that is the application's decision.

With the application's key, a stored result means `work` is not run and there is no return value:
`run_txn` raises `AlreadyCommitted`. **It is the success path of a restart, not a failure**, and the
documentation shows it so. It carries the stored `TxnResult`: `version` and `receipts`, **one per stored
write** in order (the address from its path, `outcome`, `version`, `replayed` true, the `value` where
it was stored). The stored result also holds the
`unchanged`, `check` and `read` operations: they wrote nothing and have no receipt. A `require` **has**
one: the server takes it as an update of its node with no fields, which advances the node's version, and
stores it like any update. The SDK drops no stored `update`, with or without values (a real update has
none where `returning` was not granted). `txn_result(key)` gives the `TxnResult` or none.

Where the profile does not declare it the server refuses a key (section 1, facts of the profile): nothing is
sent twice and the outcome is `OutcomeUnknown`. The SDK does not turn it on, because the server keeps a record (a hash
of the request and its results) of every keyed write for the whole duration. **The documentation's
profiles declare it** (`keep 1d`).

### 5.6 Frameworks

In Spring, the starter's transaction manager covers the model's writes under `@Transactional`: one
attempt, no rerun. It uses these names, Java only: `Tx db.begin()`, `tx.commit()`, `tx.rollback()`
(sends nothing), `db.joining(Supplier<Optional<Tx>>)` and `Optional<Tx> db.current()`. While a `Tx` is
joined, writes of `db` queue into it (receipts filled at commit) and repository reads are its reads, so
`ReadAfterWrite` and 5.1 apply. A `Tx` is dead after `commit` or `rollback`.

## 6. Refusals as the application's exceptions (#630)

Errors the model adds: `NotLoaded`, `ConcurrentUpdate` (a changed node under a guard of `save`,
`update`, `delete` or a read), `StaleEntity`, `ReadAfterWrite`, `DuplicateWrite`. The application
names the exception a refusal becomes; the SDK decides by the problem's `type`, `reason`, `index`
and `op_index`, never by the status alone.

| refusal | declared on | Python (the others alike) |
|---|---|---|
| 404 of a node | the class | `@olv.aggregate(not_found=CustomerNotFound)` |
| 409 `exists` | the class | `already_exists=DuplicateCustomer` |
| 409 `unique-index` | the index | `olv.Index(.., raises=DuplicateEmail)` |
| 412 of a declared condition | the condition | `olv.condition(.., raises=InsufficientFunds)` |

The exception is built from a `Refusal`: `kind` (`not_found`, `already_exists`, `unique_index`,
`condition`, `check`), typed `address`, `index`, `condition`, `cause`. Java takes a
`Class<? extends RuntimeException>` with a constructor from `Refusal`.

**An ad-hoc check** names its exception at the call: `tx.check(target, condition, raises=X)` (the
`Refusal` has kind `check`).

**Where nothing is declared** the client's runtime error for that problem is raised, as in API 2:
NotFound, DuplicateKey, UniqueViolation, ConditionFailed (a `require`), PreconditionFailed (a `check`),
each spelled as that client spells it. A failed `check` of `save_by_field` or `update_by_field` is
`ConcurrentUpdate`.

**Rust** declares nothing on types: every refusal above is `Error::Refused(Refusal)`, `work` returns
`Result<R, E>` with `E: From<oliviadb::Error>`, and that one `From` names the application's errors.
`tx.check_named(target, condition, "funds")` gives an ad-hoc check a `condition` to match on.

A declared condition is a mark of the class, emitted as `condition NAME: EXPRESSION` (`schema.md`;
the text starts with `after ` for a condition on the result): Python
`funds = olv.condition("funds", "after balance >= 0", raises=X)`; TypeScript in the node's options
`conditions: { funds: condition("after balance >= 0", { raises: X }) }`; Java
`@Condition(name = "funds", value = "after balance >= 0", raises = X.class)` on the class; Rust
`#[olv(condition(funds = "after balance >= 0"))]`. `not_found` and `already_exists` are options of the
class mark (`notFound`, `alreadyExists`), `raises` of the index mark.

## 7. Fields, conditions and fetch plans (#631)

| | Python | TypeScript | Java | Rust |
|---|---|---|---|---|
| a field | `lambda c: c.balance` | `(c) => c.balance` | `Customer_.BALANCE` | `Customer::BALANCE` |
| a condition | `lambda c: c.balance >= total` | `(c) => c.balance.ge(total)` | `Customer_.BALANCE.ge(total)` | `Customer::BALANCE.ge(total)` |
| a fetch plan | `fetch=lambda c: [c.orders]` | `{ fetch: (c) => [c.orders] }` | `Customer_.ORDERS` | `Customer::ORDERS` |

* Python and TypeScript give the lambda a **restricted proxy** of typed field handles; no source is
  parsed. A Python
  condition used as a truth value (`and`, `not`, a chained comparison) raises `TypeError`.
* Python's type checkers reject methods of a field's type and `~` on a `bool`, so absence and
  negation are functions: `olv.is_absent(c.x)`, `olv.not_(c.x >= 1)`; `&` and `|` join.
* A declared condition is named like a field: `c.funds`, `Customer_.FUNDS`, `Customer::FUNDS`.
* Java's `Customer_` holds typed descriptors made by the annotation processor, as in JPA.
* Rust's derive makes associated constants, `Loaded<T>` and the address type.

`work` in Rust is `FnMut` and returns `Result`; an operation that failed marks the transaction
failed, so an ignored error cannot commit part of the work. Comparisons are what the server's
`where` takes, on stored fields the profile shows.

## 8. Iteration (#637)

A `Listing` is iterated directly and lazily, at one version when the profile allows it
(`sdk-dsl.md` 3.2): Python `for o in ..`, TypeScript `for await`, Java `stream()` and `Iterable`,
Rust an iterator of `Result`. A walk never stops short without an error.

## 9. Not in 0.7.1

Cascading save of a graph; reads of several calls at one version; JSON of entities (#643), a test
kit from the classes (#642), moving an existing ORM model (#644), the same model from `codegen`
(#654), a JPA provider (#658), interactive transactions (#336).

## 10. The same use case in the four languages

The order of the shop template: take the money and record the order, both or neither.

```python
def place(tx):
    customer = db.ref(Customer, id)
    tx.check(customer, lambda c: c.balance >= order.total)
    tx.increment(customer, lambda c: c.balance, -order.total)
    tx.insert_under(customer, order)
db.run_txn(place)
```

```ts
await db.runTxn(async (tx) => {
  const customer = db.ref(Customer, id);
  tx.check(customer, (c) => c.balance.ge(order.total));
  tx.increment(customer, (c) => c.balance, order.total.neg());
  tx.insertUnder(customer, order);
});
```

```java
db.runTxn(tx -> {
    var customer = db.ref(Customer.class, id);
    tx.check(customer, Customer_.BALANCE.ge(order.total()));
    tx.increment(customer, Customer_.BALANCE, order.total().negate());
    tx.insertUnder(customer, order);
});
```

```rust
db.run_txn(|tx| {
    let customer = db.reference::<Customer>(&id);
    tx.check(&customer, Customer::BALANCE.ge(order.total.clone()))?;
    tx.increment(&customer, Customer::BALANCE, -order.total.clone())?;
    tx.insert_under(&customer, &order)?;
    Ok(())
})?;
```

## 11. Names and signatures

No implementer adds a public name or changes an argument's order; a missing one is added here first.
`[x]` is optional. `T` is an entity class, `R` the result of `work`, `target` an entity or an `Address`,
`at` an `Address` or a `Ref`. A key is the value of the key part, or for several parts the tuple of
them (Java: one argument each).

| | Python | TypeScript | Java | Rust |
|---|---|---|---|---|
| module | `oliviadb.model` | `@olivia-db/client/model` | `com.oliviadb.client.model` | `oliviadb::model` |

Types, all languages: `EntityDb`, `Repository<T>`, `Tx`, `Address<T>`, `Ref<T>`, `Children<T>`,
`Listing<T>`, `Page<T>` (`items`, `cursor`, `hasMore`, `oneState`, `version`), `Receipt<T>` (`address`,
`version`, `outcome`, `replayed`, `value`), `TxnResult` (`version`, `receipts`), `Outcome`, `Version`,
`Refusal`; Rust also `Loaded<T>`. Errors: `NotLoaded`, `ConcurrentUpdate`, `StaleEntity`,
`ReadAfterWrite`, `DuplicateWrite`, `OutcomeUnknown`, `AlreadyCommitted` (Java with `Exception`; Rust
variants of `Error`, and `Error::Refused(Refusal)`). Asyncio Python: `AsyncEntityDb`,
`AsyncRepository`, `AsyncTx`, `AsyncListing`, the same methods; TypeScript is asynchronous as it is;
Rust has the same types with methods ending `_async`; Java has no second form (blocking calls, on virtual
threads where many wait).

**Python** (keyword arguments after `*`):

```text
EntityDb.open(client, schema) -> EntityDb
db.repository(T) -> Repository[T]                 db.ref(T, key) -> Address[T]
address.child(C, key) -> Address[C]
repo/tx: find(at) -> T | None                     get(at, fetch=None) -> T
         get_all(ats) -> list[T]
repo:    list(parent=None) -> Listing[T]          find_by(fields, values) -> T | None
         list_by(fields, values=()) -> Listing[T]
tx:      ref(T, key)   peek(at) -> T              list(T, parent) -> Listing[T]
         list_unguarded(T) -> Listing[T]          find_by_unguarded(T, fields, values) -> T | None
         list_by_unguarded(T, fields, values=()) -> Listing[T]
db/tx:   insert(entity)   insert_under(parent, entity)   save(entity)   update(before, after)
         save_by_field(entity)   update_by_field(before, after)   delete(target)      -> Receipt
tx:      increment(target, field, amount)   set(target, field, value)                 -> Receipt
         check(target, condition, *, raises=None)   require(target, condition)        -> None
db:      run_txn(work, *, key=None, max_attempts=4) -> R       transaction(work, *, key=None) -> R
         txn_result(key) -> TxnResult | None
listing: from_(key) to(key) after(cursor) limit(n) descending() where(condition) as_of(v) snapshot(s)
         page() -> Page[T]                        for item in listing
```

**TypeScript** (every call that sends returns a `Promise`; options are one object):

```text
EntityDb.open(client, schema, classes: [..])
db.repository(T)   db.ref(T, key)   address.child(C, key)
repo/tx: find(at)   get(at, { fetch? })   getAll(ats)
repo:    list(parent?)   findBy(fields, values)   listBy(fields, values?)
tx:      ref(T, key)   peek(at)   list(T, parent)   listUnguarded(T)
         findByUnguarded(T, fields, values)   listByUnguarded(T, fields, values?)
db/tx:   insert(entity)  insertUnder(parent, entity)  save(entity)  update(before, after)
         saveByField(entity)  updateByField(before, after)  delete(target)
tx:      increment(target, field, amount)   set(target, field, value)
         check(target, condition, { raises? })   require(target, condition)
db:      runTxn(work, { key?, maxAttempts? })   transaction(work, { key? })   txnResult(key)
listing: from(key) to(key) after(cursor) limit(n) descending() where(cond) asOf(v) snapshot(s)
         page()   for await (const item of listing)
```

The attribute of a child collection (`c.orders`) comes from the node: `aggregate` and `child` take
`children` also as a record `{ orders: orderNode }`, whose keys are the attribute names and whose order
is the order emitted; with the array form there is no collection. A key that is also a field's name is a
schema error. A field handle has `eq ne gt ge lt le isAbsent()`, a condition `.and(c) .or(c) .not()`.

A `fields` argument is a field lambda or an array of them. Writes of `tx` are queued and return their
`Receipt` at once; `check` and `require` return nothing.

**Java:**

```text
EntityDb.open(client, String schema, int version, Class<?>... classes)
db.repository(Class<T>)   db.ref(Class<T>, Object... key)   address.child(Class<C>, Object... key)
repo/tx: Optional<T> find(at)   T get(at, Field<T, ?>... fetch)   List<T> getAll(List<at>)
repo:    Listing<T> list()   list(parent)   Optional<T> findBy(Field<T,V>, V)
         Listing<T> listBy(Field<T,V>)   listBy(Field<T,V>, V)
         (several fields: findBy(List<Field<T,?>>, List<?>), listBy(List<Field<T,?>>, List<?>))
tx:      ref(..)   T peek(at)   list(Class<T>, parent)   listUnguarded(Class<T>)
         findByUnguarded(Class<T>, ..)   listByUnguarded(Class<T>, ..)   (the rest as findBy, listBy)
db/tx:   insert(entity)  insertUnder(parent, entity)  save(entity)  update(before, after)
         saveByField(entity)  updateByField(before, after)  delete(target)          -> Receipt<T>
tx:      increment(target, field, amount)   set(target, field, value)               -> Receipt<T>
         check(target, condition)   check(target, condition, Class<? extends RuntimeException> raises)
         require(target, condition)
db:      R runTxn(work)   runTxn(TxnOptions, work)   transaction(work)   Optional<TxnResult> txnResult(key)
         TxnOptions.key(String).maxAttempts(int)
listing: from(Object... key) to(Object... key) after(c) limit(n) descending() where(cond) asOf(v) snapshot(s)
         Page<T> page()   stream()   Iterable<T>
```

A `get` with no field fetches none.

Java's further names: the marks of `com.oliviadb.client.schema` are joined by `@ChildCollection`,
`@EntityVersion`, `@Condition(name, value, raises)` (repeatable), `@Projection(T.class)`, `@Code("O")`
on an enum constant (the stored code), `notFound` and `alreadyExists` of `@Aggregate` and `@Child`,
`raises` of `@Index`. `Field<T,V>` has `eq ne gt ge lt le isAbsent`; `NumericField<T,V>` (integers,
decimals and value types of them) is what `increment` takes; `Condition<T>` has `and or not`. `At<T>`
is the sealed type above `Address<T>` and `Ref<T>`; `Ref.of(address or entity)`. `Version` and the
cursor and snapshot types are API 2's. `Outcome` is sealed: `Named` (the constants `INSERTED UPDATED
DELETED CHECKED READ MOVED COPIED`) and `Other(String)`. `Refusal` is a record (`Refusal.Kind kind`,
`Address<?> address`, `String index`, `String condition`, `OliviaDbException cause`). `receipt.value()`
and `txnResult` give `Optional`; `OutcomeUnknownException.key()`;
`AlreadyCommittedException.result()`. A record with a `Children` component is built by the application
with `null` there. `open` takes a `JsonTransport` or a `NativeTransport` (over native it cannot check
capabilities: the server refuses what it lacks). The processor makes `Field.of`, `NumericField.of` and
`Condition.declared` calls, which are public; `Repository` has a protected constructor `(EntityDb,
Class<T>)`; a nested `Shop.Order` gives `Shop_Order_`. From JDK 23 the application enables the
processor. A `runTxn` lambda whose body is one expression is ambiguous between the two forms: write
braces. A work that returns nothing is a `runTxn` overload taking a
consumer.

**Rust** (every call that sends returns `Result`; addresses are passed by reference):

```text
EntityDb::open(client, &schema)
db.repository::<T>()   db.reference::<T>(key)   address.child::<C>(key)
repo/tx: find(at) -> Option<Loaded<T>>   get(at) -> Loaded<T>   get_with(at, &[T::FIELD]) -> Loaded<T>
         get_all(&[at]) -> Vec<Loaded<T>>
repo:    list() -> Listing<T>   list_of(&parent)   find_by(fields, values)   list_by(fields, values)
tx:      reference::<T>(key)   peek(at)   list::<T>(&parent)   list_unguarded::<T>()
         find_by_unguarded::<T>(fields, values)   list_by_unguarded::<T>(fields, values)
         (on tx, find, get, get_with, get_all take the type from the address)
db/tx:   insert(&entity)  insert_under(&parent, &entity)  save(&loaded)  update(&loaded, &after)
         save_by_field(&loaded)  update_by_field(&loaded, &after)  delete(target)   -> Receipt<T>
         (on db, not tx: save(&mut loaded) and save_by_field(&mut loaded) refresh it in place)
tx:      increment(target, T::FIELD, amount)   set(target, T::FIELD, value)         -> Receipt<T>
         check(target, condition)   check_named(target, condition, name)   require(target, condition)
db:      run_txn(work) -> Result<R, E>   run_txn_with(TxnOptions, work)   transaction(work)
         txn_result(key) -> Option<TxnResult>
         TxnOptions::new().key(k).max_attempts(n)
listing: from(key) to(key) after(c) limit(n) descending() where_(cond) as_of(v) snapshot(s)
         page() -> Page<T>   iter()
```

A transaction's listing takes every option but `as_of` and `snapshot`; whatever the options, what the
commit depends on is the whole parent (5.1).

## 12. Conformance

`conformance/model-operations.json` gives, for one schema and profile, operations on the model and
the requests each must send, with the server's answers. Every SDK runs every case against its own
classes, and `conformance/model_operations_server.py` runs the requests against a real server.

`conformance/model-twins.json` gives a schema with a child whose key is unique, one whose key several
children may share and one without a key, and cases that insert, list, read, save, refer to and delete
them. Every SDK runs them with its own classes on a real server, over every transport it has.
