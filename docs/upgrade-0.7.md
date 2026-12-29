# Upgrading to 0.7.0

This page lists every stricter refusal and behaviour change that an application, schema,
configuration or script running on 0.6.5 can meet when moving to 0.7.0. Nothing in a data
directory is converted.

Programs written for 0.6.5 keep working, with the exceptions on this page. Regenerate typed code
(`oliviadb codegen`) and update the client library together.

Coming from a 0.6 release before the last one, also read the notes of each step in
[Upgrading within 0.6](upgrade-0.6.md): what 0.6.9 and later 0.6 releases changed (`rows` rules, the change
stream, the Redis listener, `audit_fail: "closed"`, damaged data directories) holds in 0.7.0 too.

Coming from 0.6.12 or 0.6.13 (the last 0.6 release), you have some of this page already: they refuse a
[delete that takes hidden records](#a-delete-that-takes-hidden-records-is-refused) and leave out of a 403 and a 409
[a node the caller may not read](#a-refusal-names-a-node-only-to-a-caller-that-may-read-it). Everything else here
can be new to you; what 0.6.10 to 0.6.12 changed is in [Upgrading within 0.6](upgrade-0.6.md).

## 0.7.1: your classes as the model

0.7.1 adds [your classes as the model](sdk2/index.md) to the four client libraries. Programs that use
the generated client of either `--api` keep working; API 1 is marked deprecated and nothing is
removed. Move an aggregate at a time: [Python](sdk2/python/migrate.md),
[TypeScript](sdk2/typescript/migrate.md), [Java](sdk2/java/migrate.md), [Rust](sdk2/rust/migrate.md).

## The upgrade, in order

Upgrade the server first, then the programs. A program built with a 0.6 client library and the
typed code generated with it works against a 0.7.0 server, apart from what this page lists.

1. [Back up](operations.md#back-up-and-restore) the data directory.
2. While 0.6 still runs, go through the "before upgrading" notes below. At least: run
   `oliviadb profile check` on every schema file
   ([why](#oliviadb-schema-check-refuses-undeclared-full-aggregate-scans)), decide
   [how long history is kept](#old-versions-are-released-after-30-days), and in a container look
   at the [length of your keys](#a-short-api-or-operator-key-is-refused).
3. Stop the 0.6 server. Put the 0.7.0 programs or the image (tag `0.7`) in place of the old ones,
   and start it on the same data directory (the same volume) with the same configuration.
   The log warns once that the last orderly stop was by another version.
4. With DL/I stores, two required steps for each store, in this order: first
   [start and stop once](#first-close-record), then, with 0.6.10 or earlier in the store's past,
   [check it once](#check-old-dli-stores).
5. Check `/readyz`, `GET /v1/admin/check` (operator key; `result` is `clean`, or `warning` with
   the findings [named below](#a-deployed-schema-with-an-undeclared-scan-starts-with-a-warning-on-v1admincheck))
   and one read your programs depend on.
6. Then, program by program: the 0.7.0 client library together with code generated again
   (`oliviadb codegen`).

### Going back to 0.6

The safe way back is to [restore](operations.md#back-up-and-restore) the backup of step 1 with your
0.6 release; writes made after the backup are not in it.

Starting 0.6.11 or 0.6.12 on the directory 0.7.0 has used, without a restore, behaves as follows:

* If 0.7.0 has deployed a schema that uses something 0.6 does not have (`check`, `condition`,
  `expires`, `string(n chars)`, `acyclic`, a `ref` as a key part or `by` an index, a `view`,
  `owned`), the old server refuses to start and names it, also with the old schema file.
* If 0.7.0 has written a fact under an alias of an entity, or an episode or a state document with
  `derived_from`, it refuses to start: `... was written by 0.7.0 (format 2); this is 0.6.11
  (format 2) and does not know alias links and derived_from`. An old release would drop these
  links when it rewrites a record.
* Otherwise it starts and reads what 0.7.0 wrote: agent memory and state without these links,
  vectors, DL/I stores, and aggregates whose deployed schema uses nothing new. Watches do not
  survive a restart in either release.

A DL/I program restarted by 0.6 from a symbolic checkpoint that 0.7 made gets its save areas back;
its GSAM data sets start again, as on 0.6 (the input at record 1, the output written anew).

On a replicated pair, a 0.6 node takes what a 0.7 primary writes without knowing the links: use
aliases and `derived_from` only once both nodes run 0.7, and do not go back to 0.6 on a node of
such a pair. A 0.7 standby marks its own directory for what it takes. A 0.6 node started on that
directory runs as long as it does not open agent memory, so it can look healthy as a standby and
refuse only when it takes over.

What was tried: started by 0.6.11 (and, for a deployed schema, for the links
and for reading a 0.6.12 store with 0.7.0, by 0.6.12) on copies of stores written by 0.7.0:
aggregates with each new schema feature, agent memory and state, 40,000 state documents after
`kill -9`, vector search, an embedded and a served DL/I store of 150,000 segments, and
point-in-time recovery archives of a DL/I store and of a server directory restored by 0.6.11. On
a pair, a 0.6.12 node took over the directory of a 0.7 standby that held a fact written under an
alias, and refused it. If 0.7.0 has released history
before you go back, do not rely on 0.6 for `as_of` reads older than the `history` window.

## DL/I stores: start and stop once { #first-close-record }

0.7.0 compares each DL/I store with a record of its last orderly close, the file `CLOSED` in the
store directory, and refuses a store whose logs hold less
([A log or manifest damaged after an orderly stop](operations.md#damaged-after-stop)). **A store
last written by 0.6 has no such record**: until 0.7.0 has opened it for writing and closed it, a
damaged log is still cut without a word, and `oliviadb check` reports what is left as clean.

This is a required step. After the upgrade, for each store:

1. Take a backup.
2. Run `oliviadb check --store DIR --lib LIB` and compare the segment counts with what you expect.
3. Start the server on the store and stop it in order (SIGTERM or SIGINT). Nothing has to be
   changed by it. For a store no server opens, load an extract that holds no segment instead (any
   run that writes does the same; `check` and `extract` only read and make no record):

    ```sh
    echo '{"oliviadb_extract":1,"dbd":"PARTDB"}' > empty.extract
    oliviadb load --store DIR --lib LIB --in empty.extract
    ```

4. See that `DIR/CLOSED` is there. A database kept in a directory of its own (`--map DBD=DIR`)
   needs the file in that directory too.

## DL/I stores written by 0.6.10 or earlier: then check once { #check-old-dli-stores }

A store that DL/I programs wrote with 0.6.10 or earlier must be checked once with 0.7.0. Do this
after the store was [started and stopped once](#first-close-record), not before, while nothing has
it open:

```sh
oliviadb check --store DIR --lib LIBDIR --remove-bad-paths --dry-run
```

It changes nothing. Exit 0 with `0 segments can be removed` means there is nothing to do. For
an HDAM, PHDAM or DEDB database use 0.7.1 or later and give the randomizing module that wrote it
(`--randomizer NAME=LIB`): 0.7.0 takes no module here and passes over a database it cannot open,
saying `0 segments can be removed`. If it lists
segments, repair the store as the runbook says:
[a DL/I database damaged by a path insert](runbooks/incidents.md#a-dli-database-damaged-by-a-path-insert).
Who followed this step of the [0.6 upgrade notes](upgrade-0.6.md) has nothing left to do.

**A database whose DBD names a randomizing module of your installation** (HDAM or PHDAM,
`RMNAME=`) is not read by this command: the offline commands cannot be given the module, and
`0 segments can be removed` says nothing about such a database. So run the plain check first:

```sh
oliviadb check --store DIR --lib LIBDIR
```

It names each database it cannot open (`database-unusable`). Check those through a server that
has the module registered: [`dli.randomizers`](dli-quickstart.md) in the configuration of a
server over this store, then `GET /v1/admin/check` with an operator key. Damage of this kind is
reported as `bad-path-key`; [the runbook](runbooks/incidents.md#a-dli-database-damaged-by-a-path-insert)
says how to repair such a database.

## Old versions are released after 30 days

Up to 0.6 a server kept every replaced version of agent state unless an aggregate schema was
deployed. From 0.7.0 it releases, on its own, the replaced versions of agent state, aggregates
and agent memory that are older than the `history` setting, 30 days by default. Current values are
never released. A read `as_of` a released version, or a change stream from a released position, is
410 `gone`.

Nothing is released during the first 7 days after the upgrade.

**What to do before upgrading:** if you rely on reading older versions, write `"history": "all"`
(or a longer time, such as `"1y"`) in the server's configuration. See
[how long history is kept](operations.md#how-long-history-is-kept). DL/I databases keep every
version.

## A change stream that is too far behind answers 410

With history released by default, a reader of a change stream that is behind a released change
gets 410 `gone` with `reason` `position-expired` and `oldest_position`
([network API](network-api.md#change-stream-cdc)). It happens on both streams: aggregates
(`agg_` positions) and agent memory (`mem_`). In 0.6.x the memory stream did not say: after
consolidation was run, a reader more than 30 days behind went on from what was left.

What a consumer does on 410:

1. Read the data it mirrors again, in full.
2. Open a new stream from `now`, taken before that read, or from the `oldest_position` of the
   answer; records repeat, and their keys tell repeats.
3. Keep the new position.

Continuing from `oldest_position` without reading again loses the changes that were released.
The client libraries raise the refusal by name ([typed clients](typed-clients.md#change-streams)).
A reader that polls, or holds a stream open, does not fall behind.

## Memory adapters recall the thread only

The Vercel AI SDK adapter (`withOliviaDbMemory`, `oliviaDbMemoryTools`), the Microsoft Agent
Framework memory provider and the LlamaIndex memory block (when `thread` is given) now recall only
the episodes of their thread: the default of `threadOnly` / `thread_only` is true. Facts carry no
thread, so they are no longer recalled by default. To recall across the key's threads, and facts,
as before, pass `threadOnly: false` (`thread_only=False`). In the Agent Framework provider the
thread is the session's id when no `thread` is given, so memory no longer crosses sessions by
default.

## Memory adapters pass recalled text as data

The Vercel AI SDK middleware (`withOliviaDbMemory`), the Microsoft Agent Framework provider
(`OliviaDBMemoryProvider`) and the Pydantic AI memory (`OliviaDBMemory`) send what they recall in
a user message between `<memory-data>` markers, not in a system message or the instructions. The
LlamaIndex block (`OliviaDBMemoryBlock`) returns text marked as data; LlamaIndex puts memory blocks
into the system message unless the `Memory` is built with `insert_method="user"`. Code or tests
that look for recalled text in the system prompt or instructions, or count the messages of a model
call, must look at the user message between the markers.

## The memory change stream: batches and deletes

A batch of `GET /v1/changes?path=MEMORY` ends at `limit` records, also inside a commit; in 0.6.x
it held whole commits. A consumer that counted on one commit arriving in one batch pages until a
batch is shorter than `limit`, and passes `position` back as it is (positions from 0.6 stay
valid).

The changes of a retracted claim or episode carry no `text` for anybody but its author and an
administrator. A consumer that mirrors the stream drops its copy when `status` is `retracted`;
copies it took before the upgrade are not recalled by the server.

The deletes of an erasure go to the callers that could read the record, also for erasures made
by an older version; nothing is migrated. The teams and the policy of the caller decide at the
time it reads: before you remove a consumer from a team, let it read the stream to its end, or
have it read its mirror anew.

## Call-site layouts of DL/I programs

A server stores a layout a program sends (`oliviadb_call_layout`) only for a PCB that can change
data and a key with the write scope; otherwise the call answers 0 and nothing is stored (in
0.6.x it stored it). A database's registry takes at most 4096 layouts from call sites. A host
that treats only -1 as an error needs no change.

## TypeScript: `NODE_TLS_REJECT_UNAUTHORIZED=0` no longer turns the certificate check off { #node-tls-reject }

`OliviaDbClient` of `@olivia-db/client` 0.7 checks the server's certificate whatever the variable
says, as `NativeClient` did. If you used the variable to reach a server with a certificate of its
own, each call now fails with `UnavailableError`:

```text
503 unavailable: POST /v1/state/{...}: localhost:8443: TLS handshake: self-signed certificate; if the
root CA is installed locally, try running Node.js with --use-system-ca (DEPTH_ZERO_SELF_SIGNED_CERT)
(the request did not reach the server: its certificate is not trusted; pass caFile)
```

(one line; wrapped here). Give the client the server's certificate, or the root that signed it, as
`caFile` (a file) or `ca` (the PEM text), and unset the variable:

```ts
const client = new OliviaDbClient({ baseUrl: "https://localhost:8443", apiKey, caFile: "server.pem" });
```

The certificate must name the host you connect to (here `localhost`). To skip the check in a test,
give a `fetch` of your own.

## Schema

### Exported and imported schema drafts carry no field numbers

`oliviadb schema export` and `schema import-ddl` write drafts without field numbers, and
`oliviadb codegen` refuses a schema whose numbers no lock file states. A script that generates
code from such a draft needs `oliviadb schema lock FILE` (with `--against STORE` for a deployed
store) first; commit the `.lock` file with the schema. Schema files with numbers, as 0.6 wrote
them, need no change.

### `oliviadb schema check` refuses undeclared full-aggregate scans

In 0.6.5 `oliviadb schema check` exited `0` on a profile grant such as `list Book` without a
`limit` or `scan`. In 0.7.0 `oliviadb schema check` exits `3` (`scan: every record of the
aggregate (give a limit or declare scan)`).

**What to do before upgrading:** run `oliviadb profile check` of your 0.6 release, or
`oliviadb schema check` of 0.7.0, against every schema file in your repository and CI pipelines
(`schema check` of 0.6 says `ok` about such a schema). Add a `limit` to each `list` grant,
or write `scan` explicitly where a full scan is intended.

### `oliviadb schema plan` refuses new undeclared full-aggregate scans

In 0.6.5 `oliviadb schema plan --against` exited `0` when a schema change added an undeclared
scanning grant (`list Book` without `limit` or `scan`). In 0.7.0 it exits `3` when the change
introduces such a grant. If the deployed schema already has that grant, the plan still exits `0`.

**What to do before upgrading:** add `limit` or `scan` to any new scanning grant before planning a
schema change.

### A deployed schema with an undeclared scan starts, with a warning on `/v1/admin/check`

The 0.7.0 server still starts and serves a deployed 0.6.5 schema that has an undeclared scanning
grant (`GET /v1/aggregates/...` still returns `200`). However, it logs a warning at startup, and
`GET /v1/admin/check` now returns `result: "warning"` (`exit_code: 1`, finding `code: "schema"`)
instead of `result: "clean"` (`exit_code: 0`).

**What to do before upgrading:** if health checks, monitoring or deployment gates fail when
`GET /v1/admin/check` reports `warning` (`exit_code: 1`), update the deployed schema to declare
`limit` or `scan` on those grants before upgrading.

### `oliviadb schema check` refuses a `ref` field into a non-native aggregate

In 0.6.5 `oliviadb schema check` exited `0` when a `ref` field pointed to an aggregate that is not
served natively (for example a DL/I aggregate with format-1 keys), and the server failed later at
run time with `501`. In 0.7.0 `oliviadb schema check` exits `3` naming the field and target
aggregate.

**What to do before upgrading:** run `oliviadb schema check` on your schema files and remove any
`ref` field that targets a non-native aggregate, or move the target aggregate to native serving.

### A `DELETE` that hits `on delete restrict` alongside a `cascade` is now always refused

In 0.6.5 a `DELETE` could succeed (`200 OK`) even when another record held an `on delete restrict`
reference to a deleted target, if a `cascade` of the same delete happened to remove the referring
record first (the outcome depended on record-name order). In 0.7.0 `on delete restrict` always
refuses the delete with `409 Conflict` (`reason: "referenced"`, naming the referring record, field
and target).

**What to do before upgrading:** check schemas where one delete can reach both a `cascade` and an
`on delete restrict` path to the same target. Either delete the referring records first in the same
transaction, or change the reference rule to `cascade` or `keep`
([A delete that removes several records](schema-language.md#a-delete-that-removes-several-records)).

### A delete that takes hidden records is refused

Under a profile with `rows` rules, a delete up to 0.6.11 removed records the rules hide, when they
were below the deleted node or went through `on delete cascade`. From 0.6.12 it is refused as a whole
with 403 (`forbidden`), and nothing is deleted. Have a principal that sees all the records
delete such a tree, or remove the hidden records first under a profile that sees them. A
profile without `rows` rules behaves as before. No new limit applies: a delete that writes more than
`txn_limits.max_bytes` in one transaction is refused with 413 (`txn-too-large`) as before; the
answer says to delete in parts, the records below a node before the node. A `move` with `rewrite_refs` that would rewrite a
hidden record is refused with 403 in the same way.

### `PUT` of a field the caller does not see in clear

A `PUT` (or `put` operation without `merge`) that sends a value for a field the caller's profile
masks, or leaves out of its `get` grant, now needs the `update` grant on that field, also when
the value is the stored one. Before, the answer said whether a guess was right. A `PUT` of a
node as it was read is not affected when such fields are left out of it and are empty, or when
the mask shows the value whole; to change other fields of a node, send only those with `PATCH`.

### A mask is not written back as the value

A caller that may update a field it sees only masked could destroy it without a word: a `PUT` (or
a typed client's save) of the node as read stored the mask, `************3333`, in the place of
the value, or deleted a masked number or date the client read as absent. Both are now refused
with 422, `reason: "masked-value"` and the field's name:

* a write of exactly the mask the caller is shown, over another stored value;
* a replacement (`PUT`, `put` without `merge`) that leaves out, or sends as null, a masked field
  that has a value.

**What to do before upgrading:** find services whose profile has `mask` or `pii masked` together
with an `update` grant, and write with `PATCH` (or a `put` with `merge: true`) there. To delete a
masked field, `PATCH` it with `null`. Spring Data `save` of an existing aggregate is a full
replacement and is refused for such a profile when a masked field has a value; use a patch.
Callers that see the value plain, or have no `get` grant of the field, are not affected. A new node
is written as sent: copying a masked read into a new node copies the masks.

### `add` on a field the caller does not see in clear

`add` on a masked field, or on one left out of the caller's `get` grant, is refused with 403:
the check of the sum's range told its value. A profile that must count on such a field needs to
see it, or a service that does.

## DL/I programs: `write` for a PSB that changes data

Up to 0.6 a key with only `read` could schedule any PSB it was granted, and change data with it.
From 0.7.0 a PSB that can change data (PROCOPT `A`, `I`, `R`, `D` or `L` in a PCB or a sensitive
segment; `A` when there is none) also needs the `write` scope, else `DLI_SCHEDULE` answers 403.
A configuration that relied on `read` changes one line per such key:

```json
"api_keys": [{"sha256": "...", "tenant": "acme", "principal": "batch", "scopes": ["read", "write"]}]
```

The server's start log and `GET /v1/admin/check` (finding `dli-access`, which 0.6.11 to 0.6.13 named
`dli-tenant`: change a script that looks for that name) name each API key that is granted such a PSB
and lacks `read` or `write`, with the `scopes` to give it: the key's own plus both. Tokens
need the `oliviadb.write` scope from their issuer; the server cannot list them in advance.
PSBs that only read keep working with `read`
([grants and scopes](dli-quickstart.md#grants-and-scopes)).

Entries of `dli.views` and `dli.programs.grants` also name the tenant now
(`{"acme": {"batch": [...]}}`); see [from 0.6.10 to 0.6.11](upgrade-0.6.md).

**A DL/I session name belongs to one caller.** From 0.7.0 on, the server records a commit point under the tenant, the principal and the `dli_session` name, so another caller can no longer write or replace an entry of your session. Entries that 0.6 wrote stay under the name alone. `DLI_OUTCOME` reads such an entry only while the caller has no commit of its own under that name on 0.7.0, so that a program interrupted by the upgrade still learns whether its last commit point was kept. Until then the answer can come from another caller who used the same name on 0.6. To rule this out at once, let your DL/I programs end before the upgrade, or restart them after it once no outcome is open: the OliviaDB client library takes a new session name each time a program connects. A client of your own that uses a fixed name should change it.

## A key without `read` reads nothing

A key or token with `write` and without `read`:

* gets 403 from a watch and its event stream, from `GET /v1/data/catalog` and the DL/I library;
* gets from `returning` only the values that the request's `fields` gave (another field is 403), and
  no result of `add`;
* gets 403 for `as`, which puts a value of `add` into a later path: a client that allocates ids by a
  counter needs `read`, or makes its own ids (UUIDv7);
* gets 403 for a condition on a stored value (`where`, `after`, `require`, a `check` operation, an
  `If-Match` with an entity tag): whether it holds tells the value. `if_version`, `unchanged`,
  `if_exists`, `If-Match: *` and `If-None-Match: *` stay;
* is told by a 409 that a unique value is taken, not by which record.

It still learns by 404 and 409 whether a record exists. A client that uses any of the refused forms
needs `read` and `write`; other writes are unchanged.

**Spring Boot with the typed client** (both starters): from the starters of 0.7.0 such a key no longer
turns the health indicator `oliviaDbClient` DOWN (the catalog is "not checked"). The startup schema
check needs `read`: `oliviadb.client.schema-check=warn` logs that the key has no read scope, `fail`
refuses to start. Give the key `read`, or set the property to `warn` or `off`
([Spring](spring.md)).

A record that `rows` hides now answers these as one that is not there: `delete` with `if_exists`
(also Redis `DEL`) gives `deleted: 0`, a reference to it is 422, `copy` and `move` onto it are 404.
A repeat or lookup by an idempotency key is 404 for a caller whose `rows` hide what the stored
answer names.

Text and vector search refuse what the profile hides (403): text search over an index with a field
that the `get` grants do not show, and a `where` on a hidden field.

## A version condition sees every committed write

`unchanged` and `if_version` compared what the node held at the version with what it holds. They now
compare versions, and judge what was committed before the transaction:

* a write of the same value counts as a change: 412 where 0.6 passed (also a Redis `WATCH`);
* the transaction's own earlier writes play no part: a write followed by a condition on the version
  read before it now passes.

A client that retries on 412 needs no change.

## Program profiles hold on `oliviadb-server`

A profile `for program` in the server's `schema` was checked by `oliviadb serve` only; the DL/I
programs of `oliviadb-server` ran under the whole PSB. Now the profile narrows the PSB: a call past it
gets the status a PSB without the grant gives (AM for a function the PCB no longer allows). Once the
schema has a profile for a program, a production server schedules no program without one, and does
not start with a profile in observe mode or one that a PSB cannot express. To find what would be
refused, run first with `"environment": "staging"` and `mode observe` in the profiles; the records go
to standard error ([programs under access profiles](operations.md#programs-under-access-profiles)).
A schema without program profiles changes nothing.

## DL/I calls that answer differently

| Call | 0.6 | 0.7.0 |
|---|---|---|
| `ROLB`, `SETS` and `ROLS` in a BMP | status `AL` | they back out |
| a database call without an I/O area | it ran | status `AB` |
| `CHKP` and `XRST` that name no save areas | the length was taken for the ID; `XRST` ended with U0102 | the ID is read from the I/O area |
| `XRST` of a program whose PSB has a GSAM PCB | blank status; the GSAM input started again at record 1 and the output was written anew | the data sets are [repositioned](integration.md#gsam-restart); a checkpoint made by 0.6 ends the program U0273 |

A DL/I listing over HTTP, MCP or the native protocol gives an opaque `next` for twins with ordinals, and
answers 422 to an `after` that the data's code page or the sequence field cannot hold.

**What to do before upgrading:** look for programs that test for `AL` after these calls in a BMP, and for
clients that build a `next` or `after` of their own.

## DL/I in process: a refused call that is not repeated

A call that returns -3 (`LockWaitError`) takes a place in the lock queue of the record. Up to 0.6
the program kept that place while it made other calls that took no lock, and later requests waited
behind it. From 0.7.0 a program that makes another call instead of repeating the refused one, or
reaches a sync point, gives the place up: when it asks again it queues behind those that asked in
between. Hosts that repeat the refused call, as they should, see no change. A program that neither
calls again nor ends still keeps its place, and [`oliviadb_waiting_for`](integration.md#c-abi-version-23-who-holds-the-lock)
names it to those it keeps waiting.

## Limits of one call, `serve --local`, file modes

The changes of 0.6.13 are part of 0.7.0: a bound on one `remember` and one Mem0 `add`, no TCP
port with `serve --local` unless `--listen` is given, and data files readable by their owner only.
See [the 0.6 upgrade page](upgrade-0.6.md).

## Agent PSBs: `OP=NE` rows and lines past column 71

A `ROWS` statement with `OP=NE` no longer shows a segment whose field it cannot judge: a
variable-length segment too short for the field, bytes that are no value of its type, a
`REDEFINES` variant that the record is not, or a `$USER.` attribute that the user does not have.
Rows that were visible can disappear, and a memory policy with `NE` on an entity attribute now
hides an entity without that attribute.

An agent PSB with a line that column 71 would cut is refused, with file and line. Before, the line
was read as far as the column. Before upgrading, keep every line of an agent PSB within column 71.

## Erasures made before 0.7.0

Repeat the erasure of each person erased on 0.6 or earlier. A write that was running during an
erasure could be stored after it, and the repeat removes such state documents and Mem0 memories,
with their histories and events. It does not remove Mem0 feedback (`mem0/memories/~feedback/`)
or add events (`mem0/memories/~events/`, which hold the memory's text) that an earlier erasure
left behind: their memories and histories are gone, so nothing ties them to the person any more.
A clean-up command for these is planned for 0.7.1.

## A watch is made only by a key that can read it

`POST /v1/watches` and the `memory_watch` tool answer `403` (`a watch needs the read scope
(oliviadb.read)`) to a key or token without `read`. 0.6 made the watch and refused every read of it.
**What to do:** give the caller the `read` scope, or stop making the watch.

## Claims of a wrong type are refused

A token is refused (`401`) when a claim it holds has another type than the server reads: `exp` or
`nbf` that is no number (a fraction is a number), `act` without a non-empty string `sub`, `sub`,
`client_id`, `azp`, `scope` or a claim named in `jwt.attr_claims` that is no string, `scp` or the
teams claim (`groups`) that is neither a string nor a list of strings, `aud` with an entry that is no
string. 0.6 treated such a claim as absent. A teams claim that is one string is now that one team, and
`scp` may be one string of scopes separated by spaces. **What to do:** correct the issuer's mapper.

## A group for the server's sockets

`native_socket` and `dli.programs.unix` stay 0600. `native_socket_group` and
`dli.programs.unix_group` (a group id) make the socket 0660 and that group's, for tools and programs
of another account ([operations](operations.md#sockets-and-other-accounts)).

## The image takes a program name as arguments

`docker run IMAGE oliviadb --version` runs that program (`oliviadb`, `oliviadb-server`,
`oliviadb-sql-server` or `oliviadb-mcp`). Any other argument ends the container with exit 2; 0.6
ignored arguments and started the server. **What to do:** remove a leftover `command:` or `args:`.

## Tools: other accounts' files, keys and the SQL log

* **`OLIVIADB_SQL_LOG`.** Only `1` turns the statement log on. `0` (which used to turn it on) and an
  empty value leave it off; any other value stops the server at start.
* **`pitr ship` and `fetch` over plain HTTP.** An `http://` `--s3-endpoint` on another host is refused,
  since the WAL archive would cross the network in clear text. Use `https://` (with
  `OLIVIADB_S3_CA` for a private authority), or add `--s3-allow-http`. A loopback endpoint needs no
  switch.
* **The server's scheduled archive over plain HTTP.** `pitr_archive.s3.endpoint` follows the same
  rule: the server does not start with an `http://` endpoint on another host, and refuses a reload of
  such a file, unless `pitr_archive.s3.allow_http` is `true`. Add it, before you upgrade, where an
  S3-compatible service is reached over HTTP by name or address, for example a MinIO service inside a
  Compose or Kubernetes network (`http://minio:9000`), and add `--s3-allow-http` to the timers and
  scripts that run `pitr ship` or `fetch` against it. Using HTTPS needs neither.
* **`oliviadb dev --dir`.** The directory must not be another account's or writable by others, and
  the files `dev` uses in it must not be links. Root may use a directory of another owner.
* **Randomizing libraries** (`--randomizer`, `dli.randomizers`). The file must exist, must not be
  writable by other accounts and, unless the server runs as root, must belong to its user or root.
  The same holds for the directory that holds it (and, behind a link, the one that holds the file).
  Fix with `chmod go-w FILE DIRECTORY`; a Kubernetes `emptyDir` is writable by everyone, so copy the
  library out of it first.
* **`--native-socket`.** The tool sends its request and the API key to a server of its own user or of
  root wherever the socket is. It sends them to another user's server too, unless a directory above
  the socket (or above where a link to it leads) is writable by everyone, with the sticky bit (as
  `/tmp`) or without: then nothing is sent. A socket shared between accounts, for example on a
  Kubernetes `emptyDir` (writable by everyone), needs a directory that only those accounts can write.
* **Keys.** Prefer `oliviadb-server --hash-key - < key-file`: an argument can be read by other
  accounts in the process list. The argument form still works.

## A damaged file answers 500, not 422

A request of agent memory (HTTP, the native protocol, MCP) or of data that meets a block failing its
checksum answers **500** `data-damaged`, not retryable; the text names the file and the next step, as
before. 0.6 answered agent memory with 422 `invalid-request`, so a client or an alert that looks for
it should look for 5xx. `oliviadb-mcp` that cannot open its data directory writes one line and exits
1 (it ended with a panic, exit 101).

## Server requests that are now refused

Each of these was accepted, or ignored, by 0.6.5. **What to do before upgrading:** look for them
in your application and agent code; the server's answer names the member.

| Request | 0.7.0 |
|---|---|
| `Idempotency-Key` (header, or the native parameter `idempotency-key`) on a route that cannot honour it | `400` naming `Idempotency-Key`. It is honoured by `POST /v1/txn`, `POST`/`PUT`/`PATCH`/`DELETE /v1/aggregates/...` and `POST /v1/memory/remember` |
| `memory_remember` with a `step_id` other than the `Idempotency-Key` | `422` |
| `memory_assert` with an empty `entity`, `attr` or `value` | `422` |
| A negative `expected_version` or `expected_revision` | `422` (0 means "only if absent") |
| `memory_query` with `max_rows` above 1000 | `422` |
| A `memory_read` `cursor` of another principal, thread or direction, or one issued by 0.6 | `422` `invalid cursor`; start the reading again |
| `memory_remember` with another `durability` than `durable` or `session`; `memory_remember` or `memory_assert` with `visibility: null` | `422` (omit `visibility` for private) |
| A proposal, approval, rejection or withdrawal with an unknown body member | `422` |

An unknown member of a `state_put` item now answers `422`, not `409`.

Bytes given as hexadecimal text (a value, a key part, the `sha256` of an API key) take digits
only: a `+` sign, which 0.6 read as part of a pair, is refused.

**Native protocol, before `AUTH_OK`.** A frame is at most 16 KiB; a longer one answers `ERROR 413`
and the connection is closed. A client that sends a long first message, for example `AUTH` with a
very large token, has to keep it below that ([limits](limits.md)).

**`**` in a path** (new in 0.7.0) is bounded: one lookup examines at most 1000 nodes, and the
different `**` paths of one transaction together at most 100000 (`422` past that; the transaction
looks up one path once for all the operations that use it). Name the levels of the path instead.

### What a profile does not show is not named

A 0.6 server named every field of a type in its type descriptors and in `GET /v1/layouts/{id}`.
From 0.7.0 a field the profile does not show keeps its number, type and place and has an empty
name (an enum without its members, a reference without its target), a child type the profile reads
nowhere has an empty name, and the layout of a type the profile reads nowhere is 404. The published
0.6.12 clients read such answers as before; in the Python, Java and TypeScript native clients a
look-up of a hidden field by name in a descriptor now finds nothing, where it found a hidden field.
`GET /v1/data/catalog` needs the read scope and leaves out `check`s and `condition`s that name a
hidden field (`rules_omitted`; the admin scope is given all). Vector search `examined` counts only
candidates the caller may see. **What to do:** give a key that reads the catalog the read scope,
and test a descriptor look-up for "no such field" before using its result.

### A DL/I program is given only its own PSBs

A 0.6 server gave every DBD and PSB of its library to every DL/I principal. From 0.7.0 it gives the
PSBs of the principal's grant (`dli.programs.grants`) and the DBDs they use. The 0.7.0 client
library loads a directory that holds more than that; scheduling a PSB that is not granted, or not on
the server, fails with `PSB X is not on the server or not granted to this user`.

A **0.6 client** against a 0.7.0 server fails when it loads such a directory
(`... is not in the DL/I server's library`). **What to do:** upgrade the client library first, or
grant the principal every PSB of the directory until it is upgraded.

### A grant of a PSB that the library does not hold stops the start

**What changed.** `dli.programs.grants` may name only PSBs of `dli.library`. Before, the server
started and a program that scheduled the missing PSB was refused then. The start now fails with
`dli.programs.grants.<tenant>.<principal>: PSB <name> is not in the library <dir>`.

**What to do:** before the upgrade, compare the names under `grants` with the `*.psb` files of
the library; add the missing file or remove the name.

### The identities file takes `api_keys` and `jwt` only

Up to 0.6.9 another member of the `identities_file` was taken as a member of the configuration.
0.7.0 refuses to start and names it.

**What to do before upgrading:** move any other member into the configuration file.

### A rotated audit log needs `SIGHUP`

A 0.6 server wrote on into a renamed or deleted audit file and said nothing. 0.7.0 counts that as a
write failure and, under `audit_fail: "closed"`, refuses requests.

No record is lost until the signal arrives: it is written to the renamed file.

**What to do:** a rotation that renames the file sends `SIGHUP` after the rename, or uses
`copytruncate`. For logrotate:

```text
/var/audit/audit.log {
    daily
    rotate 90
    compress
    delaycompress
    postrotate
        pidof oliviadb-server | xargs -r kill -HUP
    endscript
}
```

See [the audit log](operations.md#the-audit-log).

### `mask` and `except` cannot name a key part

0.6 warned: the key is in every path, so neither hid anything. 0.7.0 refuses such a line in
`schema check` and `schema plan` when the schema adds it; a deployed schema that has one still opens,
with the warning.

**What to do:** remove the line. A value a profile must not see cannot be a key part.

## Helm chart: a published Service

* **Say who may connect.** With `service.type` `LoadBalancer` or `NodePort`, the NetworkPolicy on
  and both `service.loadBalancerSourceRanges` and `networkPolicy.allowFrom` empty, `helm upgrade`
  now stops with a message, also on a release that exists. 0.6 rendered such a
  release, and its NetworkPolicy admitted only the namespace. Set
  `service.loadBalancerSourceRanges` or `networkPolicy.allowFrom`
  ([publish the server](kubernetes.md#publish-the-server)), for example
  `--set 'service.loadBalancerSourceRanges={203.0.113.0/24}'` (`{0.0.0.0/0}` opens it to every
  IPv4 address).
* **`externalTrafficPolicy` is `Local` for `LoadBalancer`**, so that the server sees the client's
  address. The balancer then sends only to the node of the pod. To keep the old behaviour set
  `service.externalTrafficPolicy=Cluster`.
* **A value the chart does not have is refused** (it was ignored: a misspelt name, or `replicas`).
  Before the upgrade, remove such values from your values files. A release upgraded with
  `--reuse-values` keeps the ones it was given: take them out once, then give the rest again:

  ```sh
  helm get values oliviadb -n oliviadb -o yaml > values.yaml    # remove the refused names
  helm upgrade oliviadb ./deploy/helm/oliviadb -n oliviadb --reset-values -f values.yaml
  ```

  `global` values and a parent chart's `oliviadb.enabled` pass.

## Container image

### A short API or operator key is refused

0.6.x started with a warning when `OLIVIADB_API_KEY` or `OLIVIADB_ADMIN_KEY` was shorter than 16 characters.
0.7.0 stops at the start, naming the variable. A blank before or after either value is refused too: HTTP
removes it from the `Authorization` header, so such a key was never accepted from a client.

**If your container runs with a short key today, it does not start after the upgrade.** Check the
length of the key itself, and change a short one before you upgrade. The image of 0.6.9 and later
releases also logs `warning: OLIVIADB_API_KEY is shorter than 16 characters` (or `OLIVIADB_ADMIN_KEY`);
the Enterprise images of 0.6 do not warn.

**What to do:** give a random key (`openssl rand -hex 24`) and change it in the clients, or leave
`OLIVIADB_API_KEY` unset and read the generated one from `/data/api-key`.

### API keys of several tenants and the DL/I variables

Entries the image writes from `OLIVIADB_DLI_PSB` and `OLIVIADB_DLI_PROGRAMS` grant nothing when the keys
name several tenants. Set `OLIVIADB_DLI_TENANT` to the tenant they are for
([tenants](docker.md#dli-and-api-keys-of-several-tenants)); with one tenant nothing is to be done.

## A data directory with an empty `clean-shutdown` marker is refused

0.6 could leave `clean-shutdown` empty when the disk was full at the stop, and went on at the next
start. 0.7.0 refuses to start and `oliviadb check --server-dir` reports an error: nothing says what
the logs held at that stop. Before upgrading, look at the file; if it is empty, start and stop 0.6
once with room on the disk, which writes it whole. A marker that 0.5 wrote (it wrote it empty) is
taken as before. See [operations](operations.md#damaged-after-stop).

## SQL

### TLS and failed logins on the SQL listeners

* **TLS.** The SQL listeners take TLS 1.3, and TLS 1.2 with ECDHE key exchange and authenticated
  encryption only (AES-GCM or ChaCha20-Poly1305). 0.6.13 refuses a CBC suite too, so a client that
  connects with TLS 1.2 to 0.6.13 needs no change ([SQL](sql.md)).
* **A failed login** is answered after a pause that grows with each further failure (100 ms
  doubling, up to 5 s), as on the other listeners; on the native protocol's Unix socket it grows per
  user id of the peer. 0.6.13 answered a wrong SQL password at once. A script that retries a wrong
  password in a loop is slowed down: fix the password rather than the loop's deadline.

### A function or operator on a column of the wrong type is refused

A function or operator applied to a column of a type PostgreSQL does not take there answers SQLSTATE
`42883`. 0.6 answered NULL, false, the value's text or another error. `replace` takes a `character` column,
`concat` and `octet_length` count its blanks, and `substr`, `||`, `LIKE` and `string_agg` work on the bytes
of a `bytea` column.

```sql
SELECT upper(amount) FROM account;        -- 42883 where amount is a number
SELECT upper(amount::text) FROM account;  -- works
```

**What to do before upgrading:** look for queries that use a number or date column as text, and add the cast.

### `SHOW statement_timeout` answers the limit in force, with a unit

**What changed.** It was the number of milliseconds last set (`60000`), also above the user's
`timeout_ms`, which still applied. It is now the limit that ends a statement, written as
PostgreSQL writes it (`30s`, `2500ms`, `0` for none). `pg_settings.setting` stays a number of
milliseconds.

**What to do:** a tool that read the value as a number of milliseconds parses the unit, or reads
`pg_settings`.

### Settings that 0.6.8 warned about are refused

0.6.8 took each of these with a WARNING. 0.7.0 refuses them, as the client would otherwise go on believing it has
what it asked for.

| Sent | 0.7.0 | What to do |
|---|---|---|
| `ISOLATION LEVEL REPEATABLE READ` or `SERIALIZABLE` (also `setTransactionIsolation` in JDBC, `isolation_level` in SQLAlchemy) | 0A000 | ask for `READ COMMITTED` or nothing |
| a parameter PostgreSQL 16 does not have, in `SET` or `RESET` | 42704 | remove it |
| `lock_timeout`, `idle_in_transaction_session_timeout`, `idle_session_timeout`, `transaction_timeout` other than 0 | 0A000 | remove it; `statement_timeout` is honoured |
| `DateStyle` other than ISO, `bytea_output = escape`, `standard_conforming_strings = off` | 0A000 | leave the default |

The settings in the `options` of a connection are still only warned about ([SQL](sql.md#settings-and-transaction-modes)).

### Some results differ: compare reports that depend on them

0.6 answered these differently from PostgreSQL. 0.7.0 answers as PostgreSQL does, so a report, a test
with stored expected values or a condition that relied on the old answer changes.

| Statement | 0.6 | 0.7.0 |
|---|---|---|
| `array_to_string(array['b c',null], ';', '*')` | `"b c";NULL` | `b c;*` |
| `'abcdefgh'::char(3)`, `::varchar(3)` | `abcdefgh` | `abc` |
| `'ab'::char(5)` | `ab` | `ab` followed by three blanks; `octet_length` 5 |
| a `character(6)` column holding `POS`: `LIKE 'POS'`, `~ 'S$'` | true | false: use `LIKE 'POS%'` or `rtrim(col)` |
| `character(n)` compared with a `text` value ending in blanks | equal | not equal |
| `'z' = any(array['a',null])` | false | NULL |
| `1::numeric / 3`, `2 / 3.0` | 16 places | 20 places here; the places follow the size of the result |
| `numeric(p,s)` casts | the value unchanged | rounded to s places, 22003 when it does not fit |
| `round(1234.5678, -2)` | `1235` | `1200` |

## Answers that changed

* **A listing with `where`**: `limit` is the most matches a page holds. 0.6 counted the nodes it examined.
  A page examines at most 1000 nodes, so it can be short or empty and still have a `next`: page until `next`
  is `null` ([Queries](queries.md)).
* **A character field of a DL/I database that holds a letter such as `é` or `¢`** is text in the answers of
  HTTP, MCP and the native protocol. 0.6 showed it as `x:` and hexadecimal. A character field of `n` bytes
  has the type `string(2n)` in the segment's layout.
* **`POST /mcp`** with a body that is no JSON-RPC message answers `400` (`-32600`). 0.6 answered `202`.
* **MCP data tools** leave the node's `layout` id out; `"include": ["layout"]` asks for it
  ([MCP](mcp.md)). The network API is unchanged.
* **The stdio MCP server** no longer has `memory_erase_subject` and refuses `--scopes memory_audit`: erase
  through `oliviadb-server`.
* **`ttl_ms` of agent state** is at most 3153600000000 (100 years). A larger one is `422`.
* **Mem0-compatible routes**: filters on `created_at` and `updated_at` compare times, not text. A value that
  is no date or RFC 3339 date-time is `400`.
* **A team the caller is not in.** A memory write with `visibility` `team:<name>` and a task claim for
  such a team answer `403` (`forbidden`), over HTTP and MCP; 0.6 answered `422`. The answer is the
  same whether or not anyone is in a team of that name. Change code that retries or reports these
  by their status.

* **Name matching in agent memory** joins a write only to an entity the writer sees something of,
  and a name joined to an entity leads there only for who sees it. Another principal who writes that
  name, or one that would match it, gets an entity of his own, so what `recall` and the listings
  return can differ between principals.

**What to do before upgrading:** change code that reads a filtered listing as one page, that parses the `x:`
form of such a field, or that expects the `layout` id from an MCP tool.

## A refusal names a node only to a caller that may read it

The member `existing` (the record that has the key or refers), `target` or `cycle` of a refused write
is left out, and `detail` says `a node you may not read`, when the request did not name that node and
the caller may not read it. 0.6.10 and earlier named it to every caller. 0.6.11 and 0.6.12 closed this for
403 and 409 answers; 0.7.0 does it for 422 answers and the member `cycle` too, and also leaves out a
node linked through a field the caller does not see in clear
([network API](network-api.md#what-a-refusal-does-not-name)).

**What to do before upgrading:** code that reads `existing` or `target` treats the member as optional.
A retry that recognised its own earlier insert by `existing` sends an idempotency key instead.

## Client libraries: errors and retries

The four libraries now follow one table for a request that fails on the way. What a program can
notice:

* **One URL is retried like several.** A call to a server that is down or restarting is tried
  again until both the retry time (15 s by default) and the retry rounds are used up, where 0.6
  often failed at once. A program that must fail fast sets both to zero.
* **The native reconnecting clients retry** the first connect and every request the same way
  (Java `NativePool`, Rust `reconnecting_*`, the reconnecting clients of Python and TypeScript).
* **A certificate or TLS failure is final**: an untrusted certificate, a wrong name, TLS to a
  plain port or the reverse raises `unavailable` with `retryable` false. 0.6 reported some of
  these as retryable.
* **A write with an idempotency key is sent again** by the client when no answer came; if it
  gives up, the outcome is unknown. A write without a key is still sent only once.
* **A CA file that does not exist is a configuration error**, not a retryable failure: `OSError`
  (Python), `UncheckedIOException` (Java; `OliviaDbClient.Builder.build` threw
  `IllegalArgumentException`), `Error::Config` (Rust), an `Error` with the file system's code
  (TypeScript).
* **A refused credential at a native connect** is the server's authentication error.
* **A change stream whose connection drops** resumes by itself or raises a retryable
  `unavailable`; it does not end as if the server had closed it.
* **Error texts** name `host:port` and the step that failed. Do not match on the old wording.
* **A 401 is an error of its own**: `AuthenticationError` (Python, TypeScript),
  `AuthenticationException` (Java), `ErrorKind::Unauthenticated` (Rust). Code that catches the
  class it got for a 401 before has to catch this one.
* **A transaction function refused with a 412** waits before it runs again: a random 1 ms to
  min(20 * 2^(k-1), 200) ms before the k-th further run.

**What to do before upgrading:** check the code that catches these errors, and any deadline
shorter than 15 s around a single call.

## Client libraries: deprecated, removed in 0.8

No client call uses the version 2 retry controller any more (a version 2 call is sent once, a
keyed one again under its key), so there is nothing to put in its place: Java
`com.oliviadb.client.v2.Retry`, TypeScript `runRetry` and `RetryBudgets` of
`@olivia-db/client/v2`, Python `oliviadb.v2.run_retry` and `run_retry_async`, Rust
`oliviadb::v2::retry`. In Rust `dsl::Decimal::new` is deprecated too (it accepts any scale):
use `checked_new` or `parse`.

## HTTP client

### `as_of` on `/v1/lookup` and `/v1/find` is now enforced

In 0.6.5 `GET /v1/lookup/...` and `GET /v1/find/...` silently ignored the `as_of` query parameter
and returned the newest state (`200 OK`). In 0.7.0 both routes honour `as_of` and enforce its
rules:

* **Profile without `as_of allowed`:** returns `403 Forbidden` instead of `200 OK`.
* **Asynchronous index on `GET /v1/lookup/...`:** returns `422 Unprocessable Entity` even when the
  profile has `as_of allowed`, because an `async` index holds the newest state only.
  (`GET /v1/find/...` on an `async` index already returned `422` in 0.6.5.)
* **Version older than retained history (`gc_watermark`):** returns `410 Gone` on `/v1/lookup` and
  `/v1/find` (as node reads, listings and `batchGet` already did). In 0.7.0 every `410 Gone`
  response for an expired `as_of` also includes `oldest_version` and `oldest_time`.

**What to do before upgrading:**

* Stop passing `as_of` to `/v1/lookup` and `/v1/find` where callers want the current state, or add
  `as_of allowed` to the caller's access profile.
* Remove `as_of` from `/v1/lookup` requests against `async` indexes, or make the index synchronous
  if point-in-time lookups are needed.
* Handle `410 Gone` on `/v1/lookup` and `/v1/find` when passing `as_of`, or raise the aggregate's
  `history` retention window if older reads are needed.

### `Idempotency-Key` header on single-node HTTP writes is now enforced

In 0.6.5 the `Idempotency-Key` header was silently ignored on single-node HTTP writes
(`POST`, `PUT`, `PATCH`, `DELETE /v1/aggregates/...`). In 0.7.0 it is honoured and validated:

* **Profile without `idempotency keep <duration>`:** returns `422 Unprocessable Entity` instead of
  `200`/`201`.
* **Empty or invalid key:** an empty header, a key longer than 255 characters, or one containing
  control characters returns `422 Unprocessable Entity` instead of `201`.
* **Key reused with a different request body:** when the profile declares `idempotency keep`,
  reusing an active key with a different body returns `409 Conflict` (`idempotency-conflict`)
  instead of overwriting the record (`200 OK`).

**What to do before upgrading:**

* Check whether any HTTP client sends `Idempotency-Key` on single-node writes (including proxies or
  generic retry middleware). Either add `idempotency keep <duration>` to the matching access
  profile, or stop sending the header.
* Make sure every `Idempotency-Key` value is 1 to 255 printable characters with no control
  characters, and generate a new key for every distinct write body (reusing a key only to retry the
  exact same request).

### An erasure that has begun is completed at start

A server records an erasure of a person when it begins, completes a recorded one before it
serves, and logs it; the answer has `finished_interrupted`
([Agent memory](agent-memory.md#what-an-erasure-reaches)).

### Replay after an erasure says `"erased": true`

A repeat under an idempotency key whose stored values were erased with a data subject answers 200 with
`"replayed": true`, `"erased": true`, `"results_omitted": true` and results without `value` and `values`,
as 0.6.9 does; `"request_compared": false` says that the request could be compared by its operations and
paths only. The request was committed: do not send it under a new key, and read the data back for any
value.

### Unknown query parameters on `POST /v1/admin/reload` and `POST /v1/watches` are refused

In 0.6.5 `POST /v1/admin/reload` and `POST /v1/watches` ignored unknown query parameters (`200` and
`201`). In 0.7.0 they return `400 Bad Request` with the `parameter` member and the allowed
parameter list, matching the other routes. `GET /v1/admin/stats/types` already returned `400` in
0.6.5 and now includes the same `parameter` member and allowed list (`refresh`). (`GET /metrics`
continues to accept and ignore unknown query parameters so Prometheus scrapers keep working.)

**What to do before upgrading:** remove extra or misspelled query parameters from calls to
`POST /v1/admin/reload` and `POST /v1/watches`.

### Unknown query parameters and members of a wrong shape are refused on every route

0.6 ignored a query parameter it did not know on routes such as `GET /v1/capabilities`,
`GET /v1/ping/`, `GET /v1/entities/` and `GET /v1/admin/layouts`, an `index` of `state_put` or
`state_append` that was neither a list of fields nor `false`, a `request_state` of
`/v1/admin/subjects/erase` that was not a string, and members of `POST /v1/watches` other than
`paths` and `entities`. 0.7.0 answers `400` (query) or `422` (member) and names the input. A
route takes the query parameters `/v1/openapi.json` lists for it, `traceparent` and `profile`.
`/healthz`, `/readyz` and `/metrics` still ignore the query.

**What to do before upgrading:** remove extra query parameters (cache busters such as `?_=1`,
tracking parameters a proxy adds) from calls to these routes.

### Out-of-range integers in untyped JSON documents are refused

In 0.6.5 an integer smaller than `-2^63` or larger than `2^64 - 1` in an untyped JSON document
request (such as `POST /v1/state/put`) was accepted (`200 OK`) and silently stored as a lossy
`float64`. In 0.7.0 it is refused with `422 Unprocessable Entity` naming the JSON member. (Typed
`int64` aggregate fields already returned `422` in 0.6.5, and typed `float64` fields continue to
accept them.)

**What to do before upgrading:** encode integers outside `-2^63` to `2^64 - 1` as JSON strings in
agent state and other untyped JSON document writes (or as decimal floats if an approximate floating
value is intended).

### Failed log syncs surface as write errors instead of conflicts

In 0.6.5 a conditional write that collided with a committed-but-not-yet-synced write could return
`409 Conflict`, `412 Precondition Failed`, or DL/I status `II` even if the underlying log sync
subsequently failed. In 0.7.0 the server waits for that commit to become durable before returning a
conflict; if the log sync fails, the request fails with a write-failure error instead of a
conflict.

**What to do before upgrading:** no schema or configuration change is required. Make sure client
error handling does not assume every failed conditional write returns `409`/`412` during a storage
or sync fault, and treats `5xx` / storage I/O errors as write failures rather than version
conflicts.

### A time of day without `Z` or an offset is refused on the agent memory routes

In 0.6.8 `valid_at`, `known_at`, `valid_from`, `since` and `until` of the agent memory routes and
MCP tools took `"2024-07-03T00:00:00"` and read it as UTC. In 0.7.0 such a time is `422` naming
the member, as the documentation of the forms says: an RFC 3339 time needs `Z` or an offset.
`T` and `Z` may now be written in lower case (RFC 3339 section 5.6).

**What to do before upgrading:** add `Z` (or the offset) to every time of day that your client
sends to `/v1/memory/...`; a date (`2024-07-03`) and milliseconds are unchanged.

### An empty operator object in an agent state filter is refused

In 0.6.8 `state_search` with `{"filter": {"kind": {}}}` kept every document. In 0.7.0 it is `422`
naming the field (`filter: kind has an empty operator object`), like the other malformed
filters. (`{"$or": []}` still keeps nothing.)

**What to do before upgrading:** remove such a condition from the filters your agents send, or give
it an operator (`{"kind": {"$exists": true}}`) when every document that has the field is meant.

### Java: Spring Data no longer brings the DL/I engine

`spring-data-oliviadb` and `spring-data-oliviadb-boot3` declare `oliviadb-dli-mapping` as an optional
dependency, as the Spring Boot starters do.

**What to do before upgrading:** an application that uses `OliviaDbRepository`, `OliviaDbTemplate` or
`@Segment` records adds `com.olivia-db:oliviadb-dli-mapping` itself.

### `codegen` refuses names that would collide

A schema whose names would give two members of the generated code one name is refused, naming both: a field
named like the list of a child type (`notes` beside `child Note`), two child types with one plural, fields such
as `key` and `key_`, enum members that differ in case only, a type named like a generated class. 0.6 wrote code
that did not compile, or, in Python, silently lost the field. `schema check` warns of the first.

**What to do before upgrading:** run `oliviadb codegen` of 0.7.0 on your schema files and rename what it names
(`renamed from` keeps the stored data).

### API 2 code: a write compiles only for what the profile grants

Code of `codegen --api 2` carries the profile's grants on its keys, so a write without the grant does not
compile. A Java write takes `Keys.of(..)`, a Rust one a tuple of keys
([Typed clients](typed-clients.md)).

**What to do before upgrading:** generate the code again and change the write calls the compiler names.

## DL/I copybook mapping

### A mapping made with 0.6.6 or earlier: generate it again

0.6.6 laid some copybooks out wrongly (group `USAGE` and `SIGN`, `SYNCHRONIZED` on a level-01 group, `PICTURE P`
and [others](upgrade-0.6.md#067-generate-every-mapping-and-code-made-from-copybooks-again)).

**What to do:** generate every mapping and code made from copybooks again and compare. If an offset or a length
changed, check what was written through the old one.

### `SIGN LEADING` and `COMP-5` need the mapping and the code generated again

A mapping file or generated code made before 0.7.0 is read as before: a `SIGN IS LEADING` sign as a
trailing one and `COMP-5` in `ascii-be` as big-endian, both wrong numbers without an error. 0.7.0
records both ([how](dli-codegen.md#sign-leading-and-comp-5)).

**What to do:** generate the mapping and the code again from the copybooks, and check what was
written through the old ones into such fields. A server older than 0.7.0 ignores the new members
`sign_leading` and `native`: upgrade the server before you give it a new mapping file.

### A number with `SIGN ... SEPARATE` changes its type

Before 0.7.0 such an item was mapped as characters: the server answered `"12345-"` and the generated code had a string.
From 0.7.0 it is a number: the server answers `"-123.45"`, the SQL column is `numeric`, and the generated record has
`long` or `BigDecimal` (Java), `int` or `Decimal` (Python), `number`, `bigint` or `Decimal` (TypeScript) and `i64` or
`Decimal` (Rust). Writes are checked. A mapping file or code made before 0.7.0 is read as before, as characters.

**What to do:** upgrade the server and `oliviadb-dli-mapping` first, then generate the mapping and the code again and
change what reads or writes such fields as text. A server older than 0.7.0 ignores `sign_separate` and would write such a
field wrongly: do not give it a new mapping file. Registered layouts keep the field as characters.

### A long binary item under a level-01 `SYNCHRONIZED` record moves

In a record with `SYNCHRONIZED` on its `01` entry, a binary item of more than 9 digits is now on a fullword boundary, as
Enterprise COBOL lays it out; before, it was on a doubleword, which is neither Enterprise COBOL's layout nor GnuCOBOL's.

**What to do:** if a copybook has both, generate its mapping and code again, and check what was written through the
old ones.

### A copybook shorter than its segment stops `oliviadb codegen`

0.6.7 warned when the copybook's record was shorter than the segment's `BYTES=` in the DBD. 0.7.0 stops.

**What to do:** complete the copybook (a `FILLER` for the rest), or put `"shorter": true` for the segment in the copybook
map when the rest is left out on purpose.

### A `SYNCHRONIZED` table may need `"slack"` in the copybook map

Nothing to do for a mapping you have: 0.6.6 refused such tables. 0.7.0 maps them, and where IBM and GnuCOBOL place
the items differently, `oliviadb codegen` stops and asks which wrote the data
([SYNCHRONIZED in a table](dli-codegen.md#synchronized-in-a-table)).

### `COPY REPLACING` compares text words

As the compilers do: a literal is one word (`==A==` no longer changes `VALUE 'A B'`), punctuation in a PICTURE string
is part of it (`9,999.99`), what one pair puts in is not changed by the next, and pseudo-text is found across lines and
with or without blanks around parentheses. A `LEADING` or `TRAILING` operand of more than one text word
(`==:A:==`) is now refused: the compilers refuse it too; use `==:A:== BY ==WS==` without `LEADING`.

**What to do:** nothing unless generated code or a mapping changes; compare when you generate them again (above).

## Typed client

### API 2: `Txn` in Rust, `Decimal` and `Txn2` in TypeScript

* **Rust.** `v2::db::Txn` has a lifetime parameter. A struct that holds one names it
  (`struct Holder<'a> { t: Option<Txn<'a>> }`, or `Txn<'_>` where it can be left to the compiler);
  a parameter `&mut Txn` needs no change.
* **TypeScript and JavaScript, `Decimal`.** It has no public constructor: `new Decimal(5n, -2)`
  throws. Use `Decimal.parse`, `Decimal.fromInt` or `Decimal.fromDigits`.
* **`rescale` needs a rounding mode** (`exact`, `down`, `up`, `floor`, `ceiling`, `half-up`,
  `half-even`). `rescale(1)` compiled and truncated in 0.6; in plain JavaScript it now throws at run
  time. `rescale(1, "down")` gives what 0.6 gave.
* **`Txn2`** no longer shows `ops`, the list of operations to be sent.

### A rebuilt model is no longer written to another record

A model read from the server carries its `path`, and `node()` gives the typed handle of that path.
In 0.6.5 the clients checked the path's form, not that the model was read with it (TypeScript
did since 0.6.1), so a model that carried the path of another record was written to that record,
with no error. From 0.7.0 `node()` of every language refuses it, before anything is sent. The
typed key (`Customer.key(..).account(..)`) and the handle of the parent always work. This only
takes effect once you regenerate code and upgrade the client library together.

In the examples `mine` was read as `Customer/A/Account/A1` and `theirs` as
`Customer/B/Account/A1`.

#### Python

`dataclasses.replace` of other fields keeps working: the model remembers, out of sight of `repr`,
`==` and `asdict`, the path it was read with. A replaced `path`, a model the program built, and a
model rebuilt from `asdict` are refused (`RequestRefusedError`).

```python
# 0.6.5 and 0.7.0: works, the write goes to mine
db.update(dataclasses.replace(mine, balance=Decimal("5")).node(), Account.Patch(status="closed"))

# 0.6.5: wrote to theirs. 0.7.0: RequestRefusedError
db.update(dataclasses.replace(mine, path=theirs.path).node(), Account.Patch(status="closed"))

# 0.7.0: name the record you mean
db.update(Customer.key("A").account("A1"), Account.Patch(status="closed"))
```

#### Java

A model is turned into a handle only if it is the object the client decoded. Every copy the program
makes (a `new` record, also one that changes another field only) is refused with
`IllegalStateException`.

```java
// 0.6.5: wrote to theirs. 0.7.0: IllegalStateException
db.update(new Account(mine.number(), mine.balance(), mine.status(), theirs.path()).node(), p -> p.setStatus(CLOSED));

// 0.6.5: wrote to mine. 0.7.0: IllegalStateException, the copy was not read
db.update(new Account(mine.number(), newBalance, mine.status(), mine.path()).node(), p -> p.setStatus(CLOSED));

// 0.7.0: take the handle from the model as read, or name the record by its key
db.update(mine.node(), p -> p.setStatus(CLOSED));
db.update(Customer.key("A").account("A1"), p -> p.setStatus(CLOSED));
```

#### Rust

A generated model has a new hidden field, `sdk_origin`, which the client fills. `..model` copies
keep it, so they work as before. A `path` set to another record's (or a changed key) gives a handle
whose every read, write, watch, batch and transaction step returns `Error::Config`; a transaction
with such a step is not sent, also when the step's error is ignored. `try_node()` returns the error
at once. `node()` of a model with no path is `None`, as before.

A struct literal that names every field no longer compiles. To change a model that was read, copy it
with `..model`; to insert, use the `New` type.

```rust
// 0.6.5
let copy = Account { number: mine.number.clone(), balance, status: mine.status, path: mine.path.clone() };

// 0.7.0
let copy = Account { balance, ..mine.clone() };
db.update(copy.try_node()?, AccountPatch::new().set_status(Status::Closed)).send()?;

// 0.6.5: wrote to theirs. 0.7.0: Error::Config
let wrong = Account { path: theirs.path.clone(), ..mine };
db.update(wrong.try_node()?, AccountPatch::new().set_status(Status::Closed)).send()?;
```

#### TypeScript

No change from 0.6.5: a copy (`{ ...mine }`), a model the program built and one made from JSON
have no server path and are refused (`RequestRefusedError`).

```ts
// 0.6.5 and 0.7.0: RequestRefusedError
await db.update(Account.node({ ...mine, path: theirs.path }), { status: "closed" });
// name the record you mean
await db.update(Customer.key("A").account("A1"), { status: "closed" });
```

**What to do before upgrading:** before upgrading the client library and regenerating code, replace
calls that build a model manually or overwrite `path` and then call `.node()` with typed keys
(`Customer.key(..).account(..)`) or the original read model. In Rust, replace full struct literals
of read models with `..model` copies (or `New` types for inserts).

### Java generated `TYPE` and `*Db.RUNTIME_ABI` are no longer public

In 0.6.5 each generated Java model exposed `public static final ModelType<...> TYPE` and the
generated `*Db` class exposed `public static final int RUNTIME_ABI`. In 0.7.0 `TYPE` is
package-private (used by generated paths, collections and indexes in the same package) and
`*Db.RUNTIME_ABI` is private (matching the model classes).

**What to do before upgrading:** replace any direct use of `Model.TYPE` from outside the generated
package with `db.get(...)` / `db.getUntyped(...)` (or `BankDb.LAYOUTS` for layout ids), and remove
references to `*Db.RUNTIME_ABI`.

### A stale version you gave no longer runs the transaction function again (and `txn_result` needs a 0.7 server)

Before 0.7.0 `txn` (Python `run_txn`) ran the function again after a 412 whenever the second run
built other operations. With a version the function did not read itself, the second run could not
succeed, and everything the function did besides the transaction (mail, files, metrics) happened
twice. From 0.7.0 the function runs again only when the refused version is one this run read:

* `t.read(node)` (new): a read the commit checks (the node, not what is under it:
  `t.unchanged_since_aggregate(node, version)` covers that);
* `t.update_checked(node, f)` (`updateChecked`);
* `t.get(node)`, with its version given to `t.unchanged_since(node, version)`.

A version from outside the run (a form, an earlier request, `db.get_versioned` called inside the
function) is refused at once with the same 412 error as before (`StaleRecordError`,
`StaleRecordException`), and the function is not run again.

The new `txn_result` method (looking up a stored transaction idempotency key) returns a
not-supported error (for example `NotSupportedError`) when called against a 0.6.x server.

**What to do before upgrading:**

* If a transaction callback reads a node through the outer database handle (`db.get_versioned`,
  `getVersioned`) and passes that version to `unchanged_since`, switch to `t.get` or `t.read`
  inside the callback. Nothing else changes: `update_checked` and `t.get` behave as before.
* Upgrade the server to 0.7.0 before rolling out client code that calls `txn_result`. (A 0.6 client
  library against a 0.7 server keeps the old retry behaviour.)

## DL/I views

### A DL/I view that masks a key field gives sealed names

A view PSB under `dli.views` that masks a segment's key field (`MASK ... FIELD=<the key>`) was answered with
the key in every `path` and `key` object. `/v1/dli` now puts a sealed name (`~...`) there. A client that built
paths from key values gets 404 for such a segment: follow the `path` of an answer instead. A client that
needs the key uses a view without that `MASK`. Leaving a key field out of `SENFLD` does not withhold the key,
here as in a DL/I program's key feedback area: it is in `path` and `key` as before, and the server warns of
it at its start.

## IMS unload loads (Enterprise `oliviadb-migrate load`) { #migrate-load }

`oliviadb-migrate load --format hd|hisam|shisam|dedb` still replaces a database with the
contents of its input without `--replace`. Three inputs that 0.6 took are now refused with exit
3, and the database stays as it was:

* an input without a segment, when the database holds segments (0.6 emptied it);
* an HD unload with a segment record whose length is not the DBD's;
* a HISAM data set with a chain pointer inside a logical record of the overflow data set.

**What to do:** a script that empties a database this way must say `--replace --allow-empty`
(`--allow-empty` alone is a usage error, exit 2). Scripts that load data need no change. See
[operations](operations.md#ims-unloads-and-data-sets-oliviadb-migrate-load-format).

## DBD system-related fields (`/CK`, `/SX`) { #system-fields }

**Secondary indexes over a `/CK` field with a longer name** (`/CK1` and so on): 0.6 took the bytes
at `START=` of the segment's data instead of the concatenated key, so the index holds wrong keys.
**What to do:** unload and reload the indexed database with 0.7.0.

A DBD that 0.6 took may now be refused when it is defined: a `/CK` or `/SX` field in a segment
that is no index source, a `/CK` field outside the concatenated key, a `/SX` field named by
`SRCH=` or `DDATA=`, a `/SX` field in a database that is not HD, a `SENFLD` or SSA naming either
kind, or a list in parentheses in `SRCH=`, `SUBSEQ=` or `DDATA=` (0.6 dropped it).
See [the rules](dli-coverage.md#what-is-refused).

## A `PSINDEX` with `(SEQ,M)` is refused { #psindex-seq-m }

0.6 took a partitioned secondary index whose sequence field is `(..,SEQ,M)`. IMS does not: the
IMS 15 *Database Administration* book says "HALDB PSINDEXes require unique keys" (converting
non-unique keys to unique keys), and *System Utilities* (DBDGEN, restrictions) that non-unique
PSINDEX databases are not supported for HALDB. 0.7.0 refuses such a DBD wherever it is loaded,
naming the field; the stored data is not changed.

**What to do:** if no two index source segments have the same values in the `SRCH=` fields, change
`M` to `U` in the index DBD; that is all. If values repeat, also name a `SUBSEQ=` field that
makes each key unique (a source field or a `/CK` field, not `/SX`), lengthen the sequence field of
the index by it, and unload the indexed database with 0.6 and load it with 0.7.0.

## Command line

### `oliviadb serve`: unfreeze, pitr begin and a statistics reset need the local socket

Over TCP, which has no authentication, `oliviadb unfreeze --server HOST:PORT`,
`oliviadb pitr begin --server HOST:PORT` and `oliviadb stats --server HOST:PORT --reset` are now
refused. `pitr begin` through the server is also refused until the server names the directory for
baselines.

**What to do:** start `oliviadb serve` with `--local SOCKET` and `--pitr-dir DIR`, and give the
commands `--server unix:SOCKET` as the server's user; `--out` must be below `DIR`. To move scripts
over later, `--tcp-admin` takes them over TCP until 0.8.0 (`--pitr-dir` is needed there too). On
Windows see [the operator's requests](operations.md#dli-server-operator).

### `oliviadb serve` stops on SIGTERM and SIGINT, and exits 0

In 0.6 either signal killed it (a supervisor saw death by signal). In 0.7.0 the call in work ends,
the record of each store is written and it exits `0`; a unit of work that was not committed is
gone, as before. A second signal, or a call that does not end within 30 s, ends it at once with `1`.
A supervisor that restarts it only on failure (`Restart=on-failure`) no longer restarts it after
such a stop.

### `oliviadb demo` and `oliviadb-cobc -x --psb` refuse early

`oliviadb demo` takes at most 100,000 customers and 364 days and refuses more before it starts
(0.6 accepted them and failed above about 40,000 customers). `oliviadb-cobc -x --psb` with a
GnuCOBOL older than 3.2 is refused before the compiler runs.

### One table of exit codes, and an option given twice is refused

All programs follow [one table of exit codes](operations.md#exit-codes). What a script meets:

| Command | 0.6 | 0.7.0 |
|---|---|---|
| an unknown command or `--profile` name, or a missing option (`schema client` without `--profile`) | `3` | `2` |
| `oliviadb schema check` of a schema with an error | `2` | `3` |
| `check`, `backup` or `pitr` with a `--server-dir` that does not exist or holds no server data | `1` | `3` |
| an option that takes one value, given twice (`--port`, `--dir`, `--store`, `--config` ...) | one of the two was dropped | `2`, naming it |

```sh
oliviadb check --server-dir a --server-dir b; echo $?   # --server-dir was given twice; 2
oliviadb check --server-dir /no/such/directory; echo $?   # 3
```

**What to do before upgrading:** look for scripts that test for a particular code, and for command lines
that build options from several places.

### Messages of `check` and `load` carry no keys or values

They say where a record is (segment, table and block, or the line number of the input). `--show-keys` adds
the keys and values. Without it the `key` member of a `check --json` finding is `null`
([Operations](operations.md#integrity-check-oliviadb-check)).

**What to do before upgrading:** a job that reads keys from this output adds `--show-keys`, and keeps the
output where such data may be kept.

### `oliviadb restore --accept-incomplete` exits 5 when something was missing

In 0.6 it exited `0` whether or not the restored data was whole. In 0.7.0 it exits `5` when what it
restored differs from what was backed up; `0` still means nothing differed. A script that treats
any non-zero code as failure now stops there: read the warnings, then accept code `5` where that is
what you want.

`restore --lib` of a backup that holds damaged data (`check` finds the same errors in both) exits `5` too:
the restore did its work and the store stays in place; 0.6 exited `2`.

### `oliviadb schema client --lang java --api 2 --spring` is refused

In 0.6.5 `oliviadb schema client --lang java --api 2 --spring` exited `0` and generated version-2
code while ignoring `--spring`. In 0.7.0 it exits `3` (`--spring is for --api 1: version 2 code has
no Spring repositories yet`).

**What to do before upgrading:** remove `--spring` from scripts and build steps that pass
`--lang java --api 2`, or keep `--api 1` when generating Spring repositories.

### `oliviadb-server --test-hooks` is refused on release builds

In 0.6.5 `oliviadb-server` silently ignored the unknown `--test-hooks` flag and started listening.
In 0.7.0 release binaries exit `2` (`--test-hooks: this build has no test hooks`), and even a
test-hooks build refuses `--test-hooks` on a persistent data directory.

**What to do before upgrading:** remove `--test-hooks` from server start commands, container
entry points and service unit files.

### `--version` says the commit and the build profile; the version is the second word

In 0.6 `oliviadb --version` (and the same flag of the other programs) printed `oliviadb 0.6.8`. In
0.7.0 it prints `oliviadb 0.7.0 (commit 0123456789ab, release build)`.

**What to do before upgrading:** a script that takes the last word of the line, or compares the
whole line, must take the second word: `oliviadb --version | awk '{print $2}'`.

### Options that did nothing are refused

In 0.6 `oliviadb` accepted these and ignored them. In 0.7.0 each is exit `2`, and the message
names the option and what it belongs to or needs. A supervised `oliviadb serve` started with
one of them **no longer starts**.

| Command line | Way out |
|---|---|
| an option of another command on `check`, `backup`, `restore`, `upgrade`, `extract`, `load`, `apply`, `serve`, `demo`, `stats`, `status`, `unfreeze` or `layouts` (`extract --ascii`, `serve --online`) | remove it; `oliviadb COMMAND --help` lists the command's own |
| `load` of a text extract with `--dbd`, `--lrecl`, `--overflow` or `--overflow-lrecl` | remove it: the extract names its database and records |
| `load` with `--allow-empty` and no `--replace` | remove `--allow-empty` |
| `load --format ims-unload` with `--replace` or `--allow-empty` | remove it, and load into an empty store |
| `load --format ims-unload` with `--lrecl`, `--overflow` or `--overflow-lrecl` | remove it: the file describes its own records |
| `restore --ascii` without `--lib` | remove `--ascii`, or name the library with `--lib` |
| `restore --verify-only` with `--lib` or `--ascii` | remove them: it checks the backup's files only. To check the databases, restore into a new `--store` with `--lib` |

`load --format ims-unload --unsorted` was ignored too; it is now honoured.

**What to do before upgrading:** no check reads a command line without running it, so search
your scripts, service unit files, compose files and job definitions for `oliviadb` commands and
compare their options with the table.

## Configuration

### `pitr_archive.out` and `pitr_archive.baseline` cannot resolve inside the server data directory

In 0.6.5 a `pitr_archive.out` or `pitr_archive.baseline` path that used `..` after nonexistent
directory segments (such as `.../no/such/../../data/arch`) could pass validation even though it
pointed inside the server data directory. In 0.7.0 the server resolves the path lexically at load
time and exits `2` (`pitr_archive.out: must be outside the server directory`).

**What to do before upgrading:** check `pitr_archive.out` and `pitr_archive.baseline` in your
server configuration, remove any `..` traversal that lands inside the server data directory, and
point them to a directory outside it. Test the configuration with `oliviadb-server --config FILE`
against a copy before the upgrade window.

### A PITR archive that contains the server directory

`pitr_archive.out` and `pitr_archive.baseline` must neither lie inside the server data directory
nor contain it. The server does not start with such a configuration (exit `2`).

**What to do before upgrading:** give the archive and the baseline directories of their own.

### Helm: `route.enabled` needs `platform: openshift`

The chart's values schema refuses `route.enabled: true` for another platform.

**What to do before upgrading:** set `platform: openshift`, or set `route.enabled: false`.

### Traces of HTTP requests

With OTLP on, the span of an MCP call to a data tool is named after the tool (`mcp tools/call aggregate_read`;
before, `mcp tools/call`). `/healthz`, `/livez`, `/readyz` and `/metrics` are no longer traced, and an HTTP
span of a `4xx` answer no longer has the status `Error` (the OpenTelemetry conventions for server
spans).

**What to do before upgrading:** an alert or a dashboard that counts error spans counts `5xx`
from 0.7.0; select `4xx` by `http.response.status_code`. `OLIVIADB_TRACE_HEALTH=1` traces the
probes again.

### A write during a freeze is not retryable

A write refused because writes are frozen after a storage error answers `503` with
`"retryable": false` (0.6 said `true`): only an operator's restart ends the freeze. A freeze of one
node of a pair stays retryable, since the standby takes over.

**What to do before upgrading:** a client that repeats every `503` should follow `retryable`, and
alert the operator when it is `false`.

### A lost or damaged data key answers 503

Every request that needs a data key file that is gone or damaged answers `503` with
`"retryable": false`. 0.6 answered `500` to a read of the native record and `409` to the insert of
a child of it. The server names missing and damaged keys at its start and in `/v1/admin/check`,
and `oliviadb check` of a stopped server names tenant, thread and state keys
([operations](operations.md)).

**What to do before upgrading:** a client or an alert that looks for the `500` or the `409`
should look for a `503` with `retryable: false`.
