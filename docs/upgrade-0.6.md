# Upgrading to 0.6.0

This page lists what changes for an application when it moves from 0.5.x to 0.6.0. Nothing in a data directory is converted.

## A keyed child type is `unique` unless it says `duplicate`

Before 0.6.0 a child type with a key (`child Entry [posted: timestamp desc, seq: int32] { ... }`)
that said neither `unique` nor `duplicate` was `duplicate`: a second insert of a key did not
fail, it made a twin whose path carries an ordinal (`Entry/R1~02`), a retried insert was written
twice, and a GET by the key alone answered 422 ("name the twin"). The root's key was unique by
default, so the two read alike but meant different things (issue 247). From 0.6.0 the keyed
child is unique as the root is: a second insert of a key is 409 and the path of a node is the
key you wrote.

### What to do

1. Find the keyed children that rely on the old default. On 0.5.5, `oliviadb schema check FILE`
   and `oliviadb profile check FILE` warn of each one ("a keyed child type with neither `unique`
   nor `duplicate`").
2. For each, decide what the key means.
   * It names one node (a ledger entry, an order line, a posting): write nothing (it is `unique`
     now) or write `unique` for the reader's sake. **If the stored nodes already contain twins**
     (two nodes with one key, `~02` in a path), the data does not fit `unique`: keep the type
     `duplicate` (next point), and copy the nodes into a new unique type when you can.
   * Twins are meant (IMS `SEQ,M`, a log where several entries share a time stamp): write
     `duplicate`, so the type reads the same on every version.
3. Before upgrading, write `unique` or `duplicate` on every keyed child of your schema files. The
   file then means the same on 0.5.5 and 0.6.0, and the deployed schema does not change.

### What happens if you do not

`oliviadb schema plan` and a deploy compare the new schema with the deployed one. A type that
was `duplicate` and now parses as `unique` is a change of twin kind. The stored nodes are keyed
by the old kind, so the plan **refuses** it and says so: `twins duplicate -> unique: ... write
duplicate to keep the stored kind`. Nothing is written; add `duplicate` to the type and plan
again. A type that was deployed `unique` is unchanged. A new schema, or a new type, that says
nothing gets `unique`.

Generated clients are unchanged: the generated code reads the key from the schema, and a
`unique` child has no ordinal in its paths.

## `PUT` replaces the node

In 0.5.x, `PUT /v1/aggregates/<path>` (and the `put` operation of `POST /v1/txn`) on an
existing node merged the body into it, as `PATCH` does, and 0.5.5 documented that. In 0.6.0 it
replaces the node, as the first documentation said:

* a field the body leaves out is cleared if it is `optional`, and refused (422) if it is
  required, exactly as on create;
* the `update` grant must cover every field the replacement changes or clears (a field sent
  with the value it already has is no change);
* `PATCH` and `update` are unchanged: they merge.

What to do: a caller that used `PUT` with a partial body to change some fields must send
`PATCH` (or `update`), or add `"merge": true` to the `put` operation. A caller that sends the
whole node needs no change. The generated clients' typed `put` already sends the whole node.

## The server refuses a configuration key it does not know

In 0.5.x a key that no setting reads was ignored: `"http_limits": {"rate_per_caller": 4}` started
and the server ran on its default rates. 0.6.0 refuses to start, in the file and in every section
that is an object, and names the key and the valid ones, for example
`http_limits.rate_per_caller: unknown configuration key (valid: ..., requests_per_second_per_caller, burst_per_caller, ...)`.

What to do: start the new server once with the configuration (`oliviadb-server --config FILE`) before the
upgrade window, and remove or correct each key it names. A key that was a typo had no effect, so removing
it does not change behaviour, but correcting it does.

## Twins under a `desc` key list newest first

A child type whose key starts with a `desc` part (for example `[posted: timestamp desc, seq: int32]` without
`unique`) lists the twins of one key in the key's direction: a new twin goes before the older ones. In 0.5.x
it went after them, so a "newest first" listing showed twins of one key oldest first.

Stored data is not rewritten. Twins written by 0.5.x keep their order (oldest first among themselves), and
twins written by 0.6.0 under the same key list before them, newest first. To get one order for old and new
twins, read the twins of a key and write them again in the order wanted, or give the key a tiebreaker part
(`seq`) so that it has no twins. Types whose key starts with an ascending part are unchanged.
This page lists what 0.6.0 refuses or answers differently from 0.5.x, so that a client that
worked before is changed on purpose. Nothing in a data directory changes for these items.

## The HTTP API is stricter

* **Unknown members of a request body are refused** with 422 and the member `member`
  (`unknown member "postion" of insert ... (it takes: ...)`) on the node routes (`POST`, `PUT`,
  `PATCH` of `/v1/aggregates/<path>`) and on the operations of `POST /v1/txn`. 0.5.x ignored them:
  a misspelled `postion` was written at the end. Remove or correct a member the client sends by
  mistake.
* **One rule for the status of a bad request:** 400 when the request cannot be read (not
  JSON, not UTF-8, a query parameter the route does not take), 422 when it is read and a
  value is refused (a `limit` of 0 or above its maximum, a `limit` that is not a number,
  an `as_of` that is not a version, an `each` out of range). On `GET /v1/aggregates/...` and
  `GET /v1/admin/hot` these values answered 400 in 0.5.x and now answer 422, with `limit`
  naming the maximum. A client that retries or branches on 400 for them must look at 422.
* **A `limit` outside 1 to 200 on `memory_list_facts`, `memory_list_episodes` is refused**
  (`limit: 1 to 200`; `memory_export`: 1 to 1000); 0.5.x clamped it.

## Agent memory

* `memory_recall` answers `overhead_tokens` beside `tokens`: the tokens no item carries (the
  pinned prefix, the `## Memory` header, the notice about unchecked text). The items' `tokens`
  plus `overhead_tokens` equal `tokens`.
* A repeated retraction of an episode or a fact answers the `wts` of the first retraction and
  writes nothing.
## IMS imports: NULLVAL becomes a `where` condition

A secondary index imported from a DBD whose `XDFLD` has `NULLVAL=` on one character search field
is now exported with `where FIELD != "<the character repeated over the field>"` (issue 217).
Re-export such a library and run `oliviadb schema plan` against a schema deployed from the earlier
export: the plan shows the changed condition and rebuilds the index online. DL/I programs are
unaffected. An index with `EXTRTN=`, or with a `NULLVAL` no condition can say, is refused when a
native index is built from it, naming the exit or `NULLVAL` ([indexes](indexes.md)).

## SDKs

* **Rust:** `oliviadb::schema::FieldDesc` has a new field `optional` (code-first `optional` fields,
  also in TypeScript, Java and Python). Code that builds a `FieldDesc` with a struct literal adds
  `optional: false`; code that uses `#[derive(Node)]` is unchanged, except that a field of type
  `Option<T>` is now emitted `optional` (it was emitted as required): planning that schema against
  the deployed one adds `optional` to the field, which is accepted with a warning (a required field
  that becomes optional).
* **Java:** a component of type `java.util.Optional<T>` (`OptionalInt`, `OptionalLong`,
  `OptionalDouble`) used to need `type` to be given and was emitted as required; it is now `optional`.

## One name for key scopes and for query plans

"Profile" meant three things (a key's scopes, an access profile, a query plan); 0.6.0 keeps the word for the **access profile** of the schema language and gives the other two their own names ([glossary](glossary.md)). Nothing breaks: each old name is accepted as a deprecated alias, and giving both names of one setting in a configuration, on the command line or in an MCP call is refused.

| Before | From 0.6.0 |
|---|---|
| `api_keys[].profiles` in the server configuration | `api_keys[].scopes` |
| `oliviadb-mcp --profiles read,memory` | `oliviadb-mcp --scopes read,write` |
| `?profile=explain`, `?profile=stats` on a read | `?explain=plan`, `?explain=stats` |
| the `profile` argument of MCP `aggregate_read` and `dli_read` | `explain` (`plan` or `stats`) |

The 403 for a key whose principal no access profile names says so (`principal "..." has no access profile in the schema`). ## One name for the scope that permits writes, for the state counter and for the window counts

The key scope `memory` permitted every write, to aggregates as well as to agent memory. It is now called `write`. The other naming decisions of the glossary are made too. Each old name is still accepted for one release (a request that gives both names of one setting is refused), and answers carry the new name beside the old one.

| Before | From 0.6.0 |
|---|---|
| scope `memory` in `api_keys[].scopes`, `--scopes` | `write` |
| token scope `oliviadb.memory` | `oliviadb.write` |
| the error text `writes need the memory scope (oliviadb.memory)` | `writes need the write scope (oliviadb.write)`: an application that matches the text must match the new one |
| `version` of a state document (`state_put`, `state_get`, ...) | `revision` (answers carry both) |
| `expected_version` of `state_put` | `expected_revision` |
| `memory_read` arguments `before`, `after` | `before_count`, `after_count` (`after` is a cursor everywhere else) |
| `as_of` of an export, bulk export or a DL/I read: a version only | a version or an RFC 3339 time, as for an aggregate read |

`expected_version` of `memory_assert` is unchanged: it is the length of the attribute's history, not the state counter.

What to do: change `memory` to `write` in your key configuration when you next edit it; read `revision` instead of `version` from state answers. The OpenAPI document lists the scope `oliviadb.write`; a token that carries `oliviadb.memory` is still accepted.

## Command line

* `oliviadb export`, `import` and `migrate` take `--ca-file` (`--ca` still works) and read the
  CA file from `OLIVIADB_CA_FILE` when no flag is given; `--key-file -` reads the key from standard input.

## Spring: one name for each repository model, and the aggregate manager is primary

* The starter's abstract base class `com.oliviadb.spring.client.AggregateRepository` is now
  `AggregateTemplateRepository`, so it is no longer mistaken for the Spring Data
  `com.oliviadb.data.aggregate.AggregateRepository`. The old name is a deprecated subclass and is
  removed in 0.7: change the `extends` clause (and the import).
* With the DL/I side and the typed client in one application, an unqualified `@Transactional` now
  gets `aggregateTransactionManager` (it was the DL/I manager). A DL/I method names its manager,
  `@Transactional("transactionManager")`; or set `oliviadb.client.primary-transaction-manager=dli`
  to keep the 0.5 choice.
* `oliviadb codegen --spring` writes a repository for a root whose profile grants only `get` and
  `list` (read-only) or lacks `delete` or `update` (append-only), with mappings that need the 0.6
  `spring-data-oliviadb`; before, it wrote none and said nothing. Regenerate with the same version
  as the library.
* The generated `<Schema>Repositories` configuration is registered from `oliviadb.client.db-class`
  without an `@Import`. If your application already declares mapping beans of the same names
  (`customerMapping`) in its own configuration, the start fails with `BeanDefinitionOverrideException`:
  rename yours, or set `oliviadb.client.aggregate-mappings=off` to keep registering them yourself.

## A member of a write body that the route does not take is refused

In 0.5.x `POST /v1/aggregates/Account/A1` with `{"fields": {...}, "postion": "first"}` answered 201 and
ignored `postion`; an operation of `POST /v1/txn` with `feilds` failed only later with "fields missing". 0.6.0
refuses an unknown member of a node write, and of an operation of a transaction, with 422 naming it and the members
the operation takes (`op`, `path`, `fields`, `since`, `add`, `if_exists`, `as`, `where`, `to`, `merge`,
`position`). The state and memory routes already refused unknown arguments; they now all answer 422 (a tool
whose arguments include `expected_version` or `min_ts` was answered 409 or 412 for the same mistake).

What to do: send only those members. A client that sent an extra member (a generated one from an older
schema, an `id` in the body) gets 422 until it stops.

Also new, nothing to change: a read of a node carries an `ETag`, and a write to a node takes
`If-Match` and `If-None-Match: *` ([network API](network-api.md), "Native aggregates"). Before, `If-Match` was
ignored on a write; a client that sent one by habit, with a value that is not an ETag of this server, now gets 422.

## A profile that writes several aggregates is `txn scope cross` unless it says otherwise

Before 0.6.0 a profile with no `txn scope` line was `aggregate`: a transaction that wrote two aggregates (a transfer between two accounts, an order and its stock) was refused with 403 even though each write was granted. A **service** profile with no `txn scope` line whose direct writes (`update`, `insert`, `delete`, not `propose`) name more than one aggregate is now `txn scope cross`, with no `max` and no `on`, so the transaction is atomic instead of refused. Agent and DL/I program profiles are not inferred; a stored (canonical) schema keeps the scope it has.

What to do:

1. Run `oliviadb profile check schema.olv`: each inferred scope is listed as `scope NAME: txn scope cross (inferred ...)`.
2. A profile that must stay to one aggregate record: write `txn scope aggregate`. A profile that should bound its transactions: write `txn scope cross max N records on (A, B)`.
3. A server with `"cross_txn": false` is not affected: it keeps an inferred scope at `aggregate` and starts (an explicit `txn scope cross` still keeps it from starting).

## A key can name its access profile

New and optional: `api_keys[].profile` names a profile of the schema; the key's `principal` is the profile's and `read` and `write` follow from its grants when `scopes` is not given. Existing keys are unchanged; `admin` is never derived. A profile that the schema does not have, a `principal` that disagrees, or no `schema` in the configuration keeps the server from starting. See [Identity and access](identity-access.md).

## A `get .../**` grant no longer widens a listing past its `list` limit

In 0.5.x a profile that granted both `list X limit N` and `get X/{id}/**` could read a listing of more
than N children through the `get` grant, because the request matched both rules. 0.6.0 serves a listing
only under the `list` or `range` rule that covers it, so a request over the limit is refused with 403.

What to do: raise the `limit` of the `list` grant if callers need larger pages, or page through with
`after`. `get .../**` still reads single nodes and whole subtrees as before; a tree read (`?tree=true`) still includes
the children it covers, whatever the `list` limit, because it is not a listing request.

## A `ref` statement in a native aggregate is refused when the schema is loaded

In 0.5.x `schema check` accepted `ref Rel -> B` (a relationship without a field) in an aggregate with typed
keys, the server started, and every request for that aggregate answered 501 "aggregate A is not served
natively". 0.6.0 refuses the schema ("ref statements (relationships without a field) are not served
natively; declare a ref field") in `schema check` and at server start.

What to do: declare a `ref` field in the aggregate instead of the `ref` statement, or remove the statement.
Aggregates that came from IMS definitions (`ims`) are not affected.

## Rust generated code: typed keys, `Ref` has no `Default`

The generated Rust code has a `<Type>Key` (`MerchantKey`) for each type with no parent and no twins; `db.get(key)` takes it and `ref.key()` returns it (`Result<MerchantKey>`). The decoded parts that `ref.key()` returned before are `ref.key_parts()`. `Ref<T>` no longer implements `Default`: a struct that derived `Default` over a `Ref` field fails to compile; hold an `Option<Ref<T>>` or set the reference. Regenerate the code after updating the client.

## TypeScript, Python and Java: `ref.key` is `ref.keyParts`; typed keys of references

The decoded key parts of a reference are `ref.keyParts` (TypeScript, a getter), `ref.key_parts` (Python, a property) and `ref.keyParts()` (Java), as in Rust. `ref.key()` of the generated TypeScript and Python code is the typed key of the target, `MerchantKey` (the typed path `Merchant.key("M1")`), for a type with no parent and no twins; `db.get(key)` takes it. A reference to another type, or one built from bare text (`new Ref("M1")`), has no typed key and `key()` raises. What to do: rename `ref.key` (TypeScript, Python) and `ref.key()` (Java) to the parts names where you compared parts; regenerate the code. Java has no `key()` on a reference: use `Merchant.of(ref)`.

## Rust client: `Db::update` is a builder

`db.update(path, patch)` no longer sends at once: it returns an `Update` that sends at `.send()`, like `insert`,
`put` and `delete`; `update_async(..)` is `update(..).send_async()`. Add `.send()` to each call
(`db.update(Shelf::key(&id), patch).send()?`), and use `.guards(Guards::new()..)` for conditions stated in the
write. The compiler flags every call that was missed (an unused `Update` is `#[must_use]`; a `Result` method such as
`unwrap` does not exist on it).

## Rust and Python clients: new members and classes

* Rust: `Members` (the extra members of a `Problem`) has new public fields (`op_index`, `path`, `reason`,
  `phase`, `condition_name`, `condition_index`, `since`, `scope`); code that builds one with a struct literal adds
  them or uses `..Default::default()`. `Written` has `replayed`. `Db::txn` no longer runs its closure again after
  a `condition-failed`.
* Python: refusals are subclasses of the class their status gave (`PreconditionFailedError`, `ConflictError`), so
  `except` clauses are unchanged; `run_txn` does not run its function again after a `ConditionFailedError`.
  `as_of` with a naive `datetime` is a `ValueError`.

See [typed-clients.md](typed-clients.md#version-2-writes-and-reads-rust-and-python) for the features.
