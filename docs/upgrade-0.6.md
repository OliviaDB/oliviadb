# Upgrading within 0.6

This page lists what changes when moving from 0.5.x to 0.6.x and between 0.6 patch releases (newest patch first). Nothing in a data directory is converted.

## `serve --local` opens no TCP port (0.6.13)

`oliviadb serve --local SOCKET` also listened on 127.0.0.1, on a random port when no `--listen`
was given. It now listens on TCP only with `--listen`.

**What to do before upgrading:** where programs or commands (`status`, `unfreeze`,
`pitr begin --server`) reach such a server over TCP, add `--listen 127.0.0.1:PORT`.

## Files are their owner's alone (0.6.13)

New data files are 0600 and new directories 0700, also below a directory that was there before,
and so are a new audit log and the server's sockets (`native_socket`, `dli.programs.unix`).
Existing files keep their modes; the server warns about a data directory others can open.

**What to do before upgrading:** another account that reads data files (a backup agent, a log
collector) or connects to a socket needs another way. For the audit log, create the file yourself
with the group and mode 0640 before the server starts: a file that is there keeps its mode.

## Limits of one call (0.6.13)

One `remember` takes at most 1,000 entities and 1,000 facts, and one Mem0 `add` at most 1,000
messages. A call with more is refused (`422`) and writes nothing.

**What to do before upgrading:** a loader that sends more in one call splits it.

## From 0.6.12 to 0.6.13

No conversion of data. What can change for a client or an operator:

**A DL/I program needs a scope.** A key with only `read` could schedule any PSB it was granted and
change data with it. A PSB that can change data (PROCOPT `A`, `I`, `R`, `D` or `L` in a PCB or a
sensitive segment; `A` when there is none) now also needs the `write` scope, and every PSB needs
`read`; else `DLI_SCHEDULE` answers 403. Change one line per such key:

```json
"api_keys": [{"sha256": "...", "tenant": "acme", "principal": "batch", "scopes": ["read", "write"]}]
```

The server's start log and `GET /v1/admin/check` (finding `dli-access`)
name each API key that is granted a PSB that can change data and has no `write` scope (from 0.7.0:
that lacks `read` or `write`, with the `scopes` line that lets it schedule). They do **not**
name a key that lacks `read` and is granted only PSBs that only read. Find those in the configuration: each `api_keys` entry whose `principal` is in
`dli.programs.grants` and whose `scopes` do not hold `read` (an entry with a `profile` and no `scopes`
has `read` when the profile has a reading grant). Tokens need the scopes from their issuer; the server
cannot list them in advance.
PSBs that only read keep working with `read` ([grants and scopes](dli-quickstart.md#grants-and-scopes)).

**The data catalog needs `read`.** `GET /v1/data/catalog` (and `DLI_LIBRARY`) answer 403 to a key
with only `admin` or only `write`, which 0.6.12 answered. Add `read` to the `scopes` of a key that calls
them, or call them with a key that has it.

**Program profiles hold on `oliviadb-server`.** A profile `for program` in the server's `schema` was
checked by `oliviadb serve` only; the DL/I programs of `oliviadb-server` ran under the whole PSB.
Now the profile narrows the PSB: a call past it gets the status a PSB without the grant gives (AM for
a function the PCB no longer allows). Once the schema has a profile for a program, a production server
schedules no program without one, and does not start with a profile in observe mode or one that a PSB
cannot express. To find what would be refused, run first with `"environment": "staging"` and
`mode observe` in the profiles; the records go to standard error
([programs under access profiles](operations.md#programs-under-access-profiles)). A schema without program profiles changes nothing.

**A key without `read` reads nothing through a watch or a write.** A watch and its event stream
answer 403. `returning` answers only fields that the request's `fields` gave (another field is 403),
and the answer holds no result of `add`. `as`, which puts a value of `add` into a later path, is 403:
a client that allocates ids by a counter needs `read`, or makes its own ids (UUIDv7). A client that
uses any of these needs `read` and `write`; other writes are unchanged.

**Text and vector search refuse what the profile hides** (403): text search over an index with a field
that the `get` grants do not show, and a `where` on a hidden field.

### `serve --local` opens no TCP port

`oliviadb serve --local SOCKET` also listened on 127.0.0.1, on a random port when no `--listen`
was given. It now listens on TCP only with `--listen`.

**What to do before upgrading:** where programs or commands (`status`, `unfreeze`,
`pitr begin --server`) reach such a server over TCP, add `--listen 127.0.0.1:PORT`.

### Files are their owner's alone

New data files of the server are 0600 and new directories 0700, also below a directory that was there before,
and so are a new audit log and the server's sockets (`native_socket`, `dli.programs.unix`).
Existing files keep their modes; the server warns about a data directory others can open. Not
covered: the `clean-shutdown` marker, which holds times and file names and no data, and what
`oliviadb backup`, `restore`, `demo` and the exports write, which follows the umask (a backup's
directories, `master.key` and key files are its owner's alone). Run those commands with `umask 077`.

**From 0.6.11:** if you followed the hardening page, which said that the data backups do not hold
`master.key`, check who can read your existing backups: every backup holds it.

**What to do before upgrading:** another account that reads data files (a backup agent, a log
collector) or connects to a socket needs another way. For the audit log, create the file yourself
with the group and mode 0640 before the server starts: a file that is there keeps its mode.

### Limits of one call

One `remember` takes at most 1,000 entities and 1,000 facts, and one Mem0 `add` at most 1,000
messages. A call with more is refused (`422`) and writes nothing.

**What to do before upgrading:** a loader that sends more in one call splits it.

## From 0.6.11 to 0.6.12

No conversion of data. What can change for a client or an operator:

**A refused write (403, 409) no longer names a node that the request did not name and the caller may
not read.** `existing` and `target` that named it are left out, and the text says `a node you may not
read`. Code that recognised its own earlier insert by `existing` needs another sign: send the write as
`POST /v1/txn` with an `idempotency_key` (the profile says `idempotency keep`), and a repeat answers
`"replayed": true`. MCP's `aggregate_txn` and the Redis facade take no idempotency key: there,
insert at a key that only this write uses (a request id in it). On the retry, `exists` (MCP) or a
nil answer of `SET key {fields} NX` (Redis) then means that the first attempt stored it.

**A delete that takes hidden records is refused.** Under a profile with `rows` rules, a delete
used to remove records the rules hide when they were below the deleted node or went through
`on delete cascade`. It is now refused as a whole with 403, and nothing is deleted. Have a
principal that sees all the records delete such a tree. A profile without `rows` rules behaves
as before.

**The memory change stream follows a record's visibility in every status**: a subscriber gets no
change of a record it may not read.

**`oliviadb pitr ship` takes as `--out` only a new or empty directory or an archive of its own.** An
archive that holds files of yours (other than hidden ones) is refused until they are moved out;
archives written by 0.6 go on as they are.

**One transaction is bounded while it runs.** All its writes, also those a later operation
replaces, may be at most sixteen times `txn_limits.max_bytes` (64 MiB by default), the node values it
answers (`read`, `returning`, `add`) sixteen times (64 MiB), and its `move` and `copy` operations
rewrite at most 200000 nodes together. A transaction over a bound, or over `max_records` at any
operation, is refused; split it. One `copy` of a large subtree works as before.

**DL/I views that mask a key field.** If a view masks a segment's key field (`MASK`), `/v1/dli`, MCP
`dli_read` and the native protocol now answer 403 for that segment and for the segments below it,
where 0.6.11 answered with the key in clear; a tree read that reaches such a segment is refused as
well. The server still starts with such a configuration and logs a warning that names the view and
the segment. To read the segment again, take the `MASK` off its key field, or use another view.
Leaving a key field out of `SENFLD` does not withhold the key: paths and `key` objects hold it, as
the key feedback area of a DL/I program does. Such a view is answered as before and the server warns
of it at its start; `MASK` the key to withhold it.

**Container image, API keys of several tenants.** Since 0.6.11 the entries the image wrote from
`OLIVIADB_DLI_PSB` and `OLIVIADB_DLI_PROGRAMS` granted nothing on such a server. Set
`OLIVIADB_DLI_TENANT` to the tenant they are for
([tenants](docker.md#dli-and-api-keys-of-several-tenants)); with one tenant nothing is to be done.

**`add` needs the field in clear.** `add` is refused (403) on a field that the caller's `get` grant
masks or leaves out. A program that counts in such a field needs a grant that reads it.

**Path commands keep what is not theirs.** `oliviadb serve --local PATH` removes what is at `PATH`
only when it is a socket: a plain file left there now stops the start, so remove or move it.
`oliviadb bulk convert` refuses an `--out` that is the `--in` file, `oliviadb demo` and `oliviadb dev`
refuse to overwrite files they did not write, and `oliviadb restore --at` no longer removes a
`.cut` directory beside its destination.

## From 0.6.10 to 0.6.11

No conversion of data. **If programs of yours insert several segments with one `ISRT` (command code
`D`), check your DL/I databases.**

In every release up to 0.6.10, a path insert with command code `D` on the first SSA only (or on some
levels and not on every one below the first) over three or more levels stored only the levels marked
with `D` and the last one. The call answered blank, the unit of work committed, and the last segment
was stored directly under the wrong parent. A level left without any SSA did the same. Path inserts
with `D` on every SSA down to the next to last, over two levels, and segments inserted one call at a
time are not affected. Programs translated from `EXEC DLI` are affected only where a level with no
`FROM` or no `SEGMENT` stood below the first `FROM`.

* **Find out:** `oliviadb check --store DIR --lib DIR... [--map DBD=DIR]...` (for a server's data
  directory `--server-dir DIR`; a running `oliviadb-server`: `GET /v1/admin/check`). Damage shows as
  `bad-path-key` errors that name the database and the root (counted from 1 in database order).
  A check that is clean means no database is damaged this way. Calls that reach a damaged segment
  answer `AO`, and `oliviadb extract` of the database fails.
* **What is lost:** of a damaged call only its first segments, down to the first level that was left
  out, are stored as they should be. **The call's last segment was never stored**, and what was
  stored under the wrong parent holds another level's data: take the rest of the call from your
  source.
* **What to do:** stop the server, back up, then `oliviadb check --store DIR --lib DIR...
  --remove-bad-paths --dry-run` lists what is misplaced and `--remove-bad-paths --out FILE` removes
  it, keeping it in the file; the rest of each record can be read again. Then insert what is
  missing. Steps: [a DL/I database damaged by a path insert](runbooks/incidents.md#a-dli-database-damaged-by-a-path-insert).
* **The call now** inserts every segment from the first `D` down, as IMS does. A level below the
  first `D` without an unqualified SSA is refused with `AJ`; `oliviadb-dlipp` refuses an `EXEC DLI
  ISRT` with a level without `FROM` below one with `FROM`.

**Agent state documents nest at most 100 levels** (objects and arrays; a `state_update` path and
the value put at it count together). A write that would go beyond is now refused with 422,
including an update of a document that already has more levels.

A document stored more deeply than a server can read, by 0.6.10 or earlier, made lists and searches
over it fail. After the upgrade it is listed with a null `value` and `"unreadable": "too-deep"`,
and `oliviadb check --server-dir DIR` (exit status 1) and `GET /v1/admin/check` (result `warning`)
name its tenant, namespace and key, and for a shared document the principal that wrote it. (On the Enterprise all-in-one image `GET /v1/admin/check` looks at
the replica's databases only: use `state_list` (`unreadable`) there, or `oliviadb check` on the stopped
server.) To remove it, delete it by its key, with an API key of the
principal that wrote it (only that principal deletes a tenant document; an admin scope does not).
If it has no key any more, add one for it with the same `tenant` and `principal` (and `scopes`
`read` and `write`, and its `teams` for a team document) to `api_keys`,
[reload the keys](operations.md#rotate-keys-and-certificates), delete the document, then remove
the key and reload again:

```sh
curl -fsS -X POST "$OLIVIADB_URL/v1/state/delete" -H "Authorization: Token $OLIVIADB_KEY" \
  -d '{"namespace": ["team", "notes"], "key": "plan"}'
```

A `state_put` to the same key, with the visibility it has, replaces it. To keep its content, read
`value_text` from `state_list` before. A delete with `"prefix": true` removes the caller's private
documents only, not tenant-visible ones: delete those by key.

**Who has to change the configuration** of a server with a `dli` section:

* servers with API keys of more than one tenant;
* servers that take tokens (a `jwt` block) and have no `jwt.default_tenant`, or one that differs from
  the API keys' tenant.

Entries of `dli.views` and `dli.programs.grants` without a tenant grant nothing on such a server (403).
Write them with the tenant: `"grants": {"acme": {"batch": ["PARTPSB"]}}`,
`"views": {"acme": {"batch": "view.psb"}}`. The server's start log and `GET /v1/admin/check` (finding
`dli-tenant`; `dli-access` from 0.7.0) give the line to write for each entry. Other servers keep working: their entries without
a tenant are for the one tenant the configuration names, and a token of another tenant is refused
([DL/I quickstart](dli-quickstart.md)).

**The way back.** 0.6.10 and earlier read only the form without a tenant: 0.6.10 refuses the tenant
form at start (`dli.views.acme: a path`, exit status 2). To go back, write the entries without a
tenant again; such an entry is then not tied to any tenant.

What can change for an operator of the stand-alone DL/I server
`oliviadb serve` ([who can reach it](operations.md#dli-server-tcp)):

* **`--listen` off loopback** (`0.0.0.0`, `::`, a network address, a host name that resolves to
  one) now stops the server at start: the protocol has no authentication. If programs on other
  machines connect to it, move them to `oliviadb-server` (`dli.programs`, keys and TLS), or, where
  only trusted programs reach the network, add `--allow-remote-unauthenticated`. This includes a
  server in a container whose port is published.
* **New limits** over TCP: a request line of 4 MiB, 1024 open connections (`--max-connections`),
  60 s for a connection's first request.
* For a program that embeds the server (`oliviadb_ops::server::Config`): the struct has the new
  fields `allow_remote_unauthenticated`, `max_connections` and `first_request_timeout`;
  `Config::new` sets them.

## From 0.6.9 to 0.6.10

No conversion of data. What can change for a client or an operator:

* **Values built by SQL expressions** count against `statement_memory_bytes`. One value built by an
  expression (`replace`, `||`, `concat`, `string_agg`, arrays) is at most a quarter of it (128 MiB by
  default) and under 1 GiB; more is refused with SQLSTATE 53200 ([Limits](limits.md)).
* **Connections that have not authenticated yet** (native, Redis protocol, SQL). With all the places for
  them taken (Redis protocol 100; native and SQL three quarters of `max_connections`), a newcomer waits
  for one to free itself. After 1 s a newcomer from an address that holds fewer takes the oldest place
  of the address that holds the most (at once if 128 newcomers already wait); a newcomer is refused
  after 2 s. No address has a limit of its own unless `max_unauthenticated_per_address` is set
  ([Limits](limits.md)).
* **SQL `replace()`** on a `character(n)` value answers the replaced text; it answered NULL.

## From 0.6.8 to 0.6.9

No conversion of data. What can change for a client or an operator:

* **SQL memory.** A statement that holds more than 512 MiB, or statements that together hold more than
  1 GiB, are refused with SQLSTATE 53200 (`/v1/memory/query`: 422). Raise `sql.statement_memory_bytes`
  and `sql.sql_memory_bytes` where such statements are meant to run ([SQL](sql.md), [Limits](limits.md)).
* **Erasure over MCP** runs only when the repeated request answers with `inputResponses.confirm.action`
  `"accept"`; a `decline`, a `cancel` or no answer erases nothing. A repeat of the native erase with
  `confirm: false` or `inputResponses` is refused ([MCP](mcp.md)).
* **Image with `OLIVIADB_AUTH=external`.** `server.json` names the file (`identities_file`) and holds no
  copy; a reload reads it again; a member given both in the file and in the configuration is refused at
  the start; a changed `jwt` block answers `"restart_needed": ["jwt"]`. If you removed a key from the
  file under 0.6.8, restart once. Mount the directory that holds `auth.json`, not the file
  ([Docker](docker.md)).
* **Starts that are refused now**, where 0.6.8 made something new and empty: a log or table that the
  manifest names is missing; a directory with a store's files but no `CURRENT`; a tree of the memory
  directory that is missing or empty (`memory/TREES`); a server started on a tree that `restore --store`
  restored alone ([Operations](operations.md)).
* **DL/I commit answers.** A failed log sync at the commit point is answered "outcome unknown" (504
  `outcome-unknown`, SQLSTATE 40003, `LOST` from the C ABI's sync and term): read before you repeat. A
  failure after the commit is durable answers success ([Operations](operations.md)).
* **Backup directories** and the DL/I point-in-time baseline are created with mode 0700: a job that reads
  backups as another account or group needs another way.
* **Scripts.** `oliviadb upgrade --server-dir` on a missing directory exits 3; a SQL Bind with a wrong
  number of values is refused with 08P01; a refused SQL connection gets SQLSTATE 53300 instead of a reset.
  The start message about a cut log end names the log and no longer says the bytes were never
  acknowledged: change a script that looks for that text.
* **Retired write-ahead logs** found without `RETAIN-WAL` are kept, not deleted, and reported at each
  start, so a directory can use more disk; `oliviadb pitr end` removes them.
* **A half demo bank** that an earlier image left is not detected: remove `demo/` from the volume and
  start again.
* **`scanned` and `limit` under `rows` rules.** A listing with `where`, `count=true` or `aggregate` counts
  toward `limit` and `scanned` only the nodes the rule admits. Page until `next` is `null`; do not compare
  `scanned` with `limit`, or add `scanned` up as the size of a listing.
* **Idempotency keys after an erasure.** A repeat whose stored values were erased answers 200 with
  `"replayed": true`, `"erased": true`, `"results_omitted": true` and results without `value` and `values`:
  the request was committed, do not send it under a new key, and read the data back for any value. A
  client that reads a bound value of such an answer is told it is not there. This includes, once, any key
  stored by 0.6.8 when an erasure follows the upgrade.
* **`/v1/changes`** needs the `read` scope.
* **Redis listener.** A client authenticates within `handshake_timeout_ms` of connecting; a command is at
  most 8 MiB.
* **`audit_fail: "closed"`** refuses Redis commands and SQL statements too.
* **`rows` rules with `!=`** admit nothing when the field or the caller's attribute is absent.
* **DL/I databases in several stores.** If a 0.6.8 or earlier server had a failed write and was
  unfrozen with `oliviadb unfreeze` without a restart, a refused unit of work may be half there.
  If it has taken no write since, restart it: the restart backs the unit out. If it has taken writes
  since, do not restart it and do not run its `oliviadb check`: both put the old values back over
  the later writes. Take `oliviadb backup --online` beside the running server, stop it once, start
  0.6.9 and run `oliviadb check`: the later writes are there, and `unit-not-backed-out` marks the
  unit that is half there.
* **Agent-memory change stream.** A record that is not the last of its commit now has a position of
  its own, `mem_<version>_<ordinal>`. Treat a position as opaque and pass it back as it is. A
  position stored by 0.6.8 or earlier is accepted. A consumer that had acknowledged only some
  records of a commit gets the others (again) after the upgrade: delivery is at least once, and
  the records' `key` tells repeats.
* **The way back.** 0.6.8 refuses a position of the new form (`invalid change-stream position`);
  it does not skip anything silently. After going back, resume from a position `mem_<version>`
  you stored earlier.

## From 0.6.7 to 0.6.8

* **Data.** Nothing is converted: replace the binaries or the image and start on the same directory.
  0.6.8 adds an entry to the marker of an orderly stop and members to a backup's `BACKUP.json`, which
  older releases pass over.
* **The way back.** 0.6.7 opens and serves a directory that 0.6.8 wrote, after an orderly stop and after
  a kill, and 0.6.8 starts on it again afterwards. `restore` of 0.4.0, 0.5.5 and 0.6.7 reads a backup
  that 0.6.8 took.
* **Restore and start.** A restore that 0.6.7 accepted may be refused now, and a store that was damaged
  unnoticed may be refused at the first start after an orderly stop of 0.6.8; the message names the file
  and the ways on ([operations](operations.md)). Backups made by 0.6.7 or earlier cannot be verified in full.
* **Free space.** Opening a store needs free space for one copy of its largest log or manifest; on a
  full disk the server does not start and names the file and the bytes ([what a restart may
  trust](operations.md#after-a-failed-sync)).
* **High availability (Enterprise).** In a rolling upgrade, upgrade the standby first: a primary on
  0.6.8 whose standby runs 0.6.7 or earlier refuses reads while the witness is away
  ([when a node answers](ha.md#when-a-node-answers)).
* **Short keys and passwords.** The image starts with an API key, operator key or SQL password under
  16 characters and warns about it; 0.7.0 refuses short API and operator keys. Replace them now
  ([docker](docker.md)).
* **Requests.** Some that 0.6.7 took are refused now, whatever client sends them: the table below.

## From 0.6.6 to 0.6.7

* **Data.** Nothing is converted: replace the binaries or the image and start on the same directory.
  The server checks secondary indexes in the background and adds what is missing
  ([indexes](indexes.md#an-index-added-by-an-earlier-release)); if you changed an index of a schema,
  see [secondary indexes](#067-secondary-indexes-of-a-schema-you-changed).
* **DL/I programs.** A call that leaves out SSAs, or uses command code `U` or `V`, may have reached
  another database record before: check your data
  ([DL/I calls that could reach another record](#067-dli-calls-that-could-reach-another-database-record)).
* **Copybooks.** Generate every mapping file and all code made from copybooks again, and compare
  ([below](#067-generate-every-mapping-and-code-made-from-copybooks-again)).
* **Java.** Records the mapping wrote in an ASCII runtime may need to be rewritten once:
  [zoned numbers](#067-zoned-numbers-the-java-mapping-wrote-in-an-ascii-runtime) first, then
  [binary numbers](#067-binary-numbers-the-java-mapping-wrote-in-runtimeascii_le).
* **Requests.** SQL nested deeper than 128 levels, or with more than 1,000 chained operators other
  than `AND` and `OR`, is refused with SQLSTATE 54001.

## 0.6.9: damaged and incomplete data directories

A server that met a damaged table or a lost data key used to answer with what was left. Now:

* A listing or search that meets a damaged table block fails; the message names the file. Stop the
  server, run `oliviadb check` and restore from a backup ([A damaged file](operations.md#a-damaged-file)).
* A lost or damaged data key file is named. Listings and searches of agent memory keep the records it
  protects, with `[unreadable: ...]` naming the file where the text would be; a read of one record of a
  native aggregate, a listing that reaches it and a read of agent state under it fail. Put the file
  back from a backup. Erased subjects read as before.
* A write that needs such a key answers 503 with `retryable: false`: do not repeat it by itself.
* The start does not create a new `master.key` next to existing data.

## 0.6.8: requests that are refused now

Releases up to 0.6.7 answered each of these with a success that did not do what was asked. From 0.6.8
they are refused, so an application that sends one sees an error where it saw an answer. Before you
upgrade, look in your code for them.

| What was sent | Up to 0.6.7 | From 0.6.8 | What to do |
|---|---|---|---|
| an argument of another type or out of its range to agent state, memory or the Mem0-compatible routes (`ttl_ms` or `limit` as text, `ttl_ms: 0`, `top_k: 0`) | taken as not given | 422 naming the member (Mem0 routes: 400) | send numbers as numbers and booleans as booleans; leave a member out to get its default. Documents written with a `ttl_ms` given as text are kept for ever: look for them |
| `state_delete` with `prefix: true` and no `namespace` | deleted every document of the caller | 422 naming `namespace` | name the subtree; `"namespace": []` deletes everything of yours on purpose. Look for calls that build the body from a variable that can be unset |
| `state_delete` with `prefix: true` and a `key` | dropped the key and deleted the whole subtree | 422 naming `key` | to delete one document leave `prefix` out; to delete the subtree leave `key` out |
| an aggregate path with a trailing or a doubled slash (`/v1/aggregates/Customer/c1/`, an empty child id), on every aggregate route, in transactions, Redis keys and native paths | trimmed: that `DELETE` removed the customer and its records | 422 | remove the slashes your client adds; one leading slash is still accepted |
| `DELETE /v1/memories/` (Mem0-compatible) with a filter it does not know (`run_idx`) | ignored: all of the user's memories were deleted | 400 | the filters are `user_id`, `agent_id`, `app_id`, `run_id`, `org_id` and `project_id` |
| `oliviadb load --replace` with an extract that holds no segment | emptied the database, exit 0 | exit code 3 | add `--allow-empty` where emptying is meant |
| `confirm: false` on the call that repeats a confirmed subject erasure | erased the subject | 422 naming `confirm`; nothing is erased | send `confirm: true` to run it, or do not make the call |
| a member of `POST /v1/txn` that it does not take (a misspelled `idempotency_key`) | committed without it | 422 naming the member, nothing written | correct the name: the members are `ops` and `idempotency_key` |
| a `state_search` filter with an unknown operator or an operand of another type | 200 with no items | 422 naming the operator | use the operators in [Searching agent state](mcp.md) |
| a key or search value with a character the data's code page cannot hold (DL/I data over HTTP and SQL) | "not found", no rows, or a refused write that named nothing | 422 or SQLSTATE 22P05, naming field, character and code page | check the input before the call |
| a time the server did not understand (`valid_at`, `known_at`, `valid_from`, `min_ts`) | the present state, or nothing | 422 naming the member | send milliseconds, `2026-05-08` or `2026-05-08T14:30:00Z`; `min_ts` is the `wts` of a write. Write again the facts whose `valid_from` was text |
| `oliviadb migrate --allow-breaking` of a step that changes stored data | recorded it; the server then did not start | the step is refused, nothing is recorded | keep stored keys, types and node types: [schema steps](migrations.md) |
| a Mem0 `timestamp` outside the years 1 to 9999; an `expiration_date`, `start_date` or `end_date` of another type or form (Mem0-compatible routes) | taken | 400 | send `timestamp` as Unix seconds and the dates in the form of the Mem0 API |
| a copybook mapping with `SIGN LEADING` on a group over a signed DISPLAY item, or with a record longer than `BYTES=` | a mapping | refused, naming the item | correct the copybook or the segment's entry ([copybooks](dli-codegen.md#copybooks)) |
| reading, withdrawing, approving or rejecting a proposal that touches records the user may not read | done; the list showed it | 404, and the list leaves it out | let a user who may read the records decide it |
| `oliviadb schema plan --against` with a schema version older than the deployed one, or with an index that becomes `unique` over records that share a value | "plan accepted"; the server then did not start | the plan is refused, naming the versions or the two records | plan the deployed version or a later one; remove the duplicates first |
| a change-stream position ahead of the server, or a name it does not stream | an empty stream | 400 `position-ahead`, or 422 | after a restore, reset the stored position of each consumer |
| a container variable value the image does not take (`OLIVIADB_NATIVE=true` was read as off) | started with something else than asked | the container stops at its start, naming the variable | correct the variable |
| a SQL statement with more than 128 tables and joins (subqueries included), more than 32,767 result columns or more than 65,535 parameters | answered, or for very large ones the connection or the server ended | SQLSTATE 54001, 54011 or 54000 | write it as several statements |
| a SQL statement that evaluates longer than `timeout_ms` / `statement_timeout` | answered late | SQLSTATE 57014 at the limit | raise the limit for that user, or make the statement cheaper |
| SQL: `READ ONLY` (`BEGIN`, `SET TRANSACTION`, `default_transaction_read_only`) on a server that takes writes | accepted, and writes were committed | a write is SQLSTATE 25006 | if the session means to write, stop asking for read-only; check what such sessions wrote |
| SQL: `ROLLBACK TO SAVEPOINT` in a transaction that has written since the savepoint (for example a nested transaction of an ORM) | accepted; nothing was undone | SQLSTATE 0A000, and the transaction commits nothing | do not roll back a part of a writing transaction; run it again as a whole |
| SQL: a clause that is not SQL (`BEGIN READ zzz`, `COMMIT zzz`) | accepted | SQLSTATE 42601 | correct it |
| `oliviadb schema fmt --write` on a file with `//` comments | removed the comments | exit code 2, the file is not written | run without `--write` to see the result, or remove the comments first |

0.7.0 will refuse what 0.6.8 takes with a WARNING in SQL: an isolation level stronger than `READ COMMITTED`,
a parameter PostgreSQL does not have, and settings that are not provided ([Settings and transaction
modes](sql.md#settings-and-transaction-modes)). Look for the warnings in your client's log now.

Also changed: the SQL view `memory.facts` has one row for each scope that has a current value, so a
count over it can be higher than before. Filter on `visibility` to count one scope.

## 0.6.7: DL/I calls that could reach another database record

**A program that never uses command code `U` or `V` is affected only by a call that leaves out the SSAs
of two or more levels from the root down while the current position reached only part of those levels**
(the root only, or another branch under it). For example, on `ROOT > PAR > MID > LEAF`: a `GU` for `ROOT`,
then an `ISRT` with a qualified SSA for `MID` and an SSA for `LEAF`. Releases up to 0.6.6 searched from the
start of the database, so the segment could go into another database record, and a Get could return one
of another record that a following `DLET` or `REPL` then changed. No status code told. Every release from
0.1.0 up to and including 0.6.6 does this.

**How to find out whether your program is concerned.** In the source, look for `ISRT` and Get calls whose
SSA list starts on the third level or lower: a `CALL 'CBLTDLI'` whose first SSA names neither the root nor
a child of the root, or an `EXEC DLI` whose first `SEGMENT` does. Such a call is concerned when, at that
point, the position reaches the root but not the whole path above that first segment. For a database
`CUSTOMER > ACCOUNT > TXN > NOTE`:

```cobol
*    Concerned: only the customer is positioned; CUSTOMER and ACCOUNT are left out.
     CALL 'CBLTDLI' USING GU   DB-PCB IO-AREA CUSTOMER-SSA.
     CALL 'CBLTDLI' USING ISRT DB-PCB IO-AREA TXN-SSA NOTE-SSA.

*    Workaround, on every release: an SSA for every level from the root.
     CALL 'CBLTDLI' USING ISRT DB-PCB IO-AREA CUSTOMER-SSA ACCOUNT-SSA
                                               TXN-SSA NOTE-SSA.
```

`CUSTOMER-SSA` qualifies on the customer's key; `ACCOUNT-SSA` and `TXN-SSA` are unqualified or qualified
as the program means them.

With `U` or `V`, releases up to 0.6.6 also:

1. returned, on a GU, GN or their hold forms with a qualified SSA naming another segment than the position
   is on and `U` or `V` below it, a segment under the position and not under the segment named (a `GHU`
   with `DLET` or `REPL` then changed another record);
2. put the segment of an `ISRT` into another record when a level with `U` had no position
   ([#911](https://github.com/OliviaDB/oliviadb/issues/911));
3. let `U` hold the position although `F` or `L` on a parent SSA puts `U` aside.

**What to do.** Look at what your programs inserted, replaced or deleted with such calls, and compare with
what they were meant to reach. Until you upgrade, give an SSA for every level from the root and use no `U`
or `V`; for an insert you can also read down to the parent (`GU`, `GNP`) and then `ISRT` with the segment's
own SSA alone.

## 0.6.7: generate every mapping and code made from copybooks again

**Everybody who generated a mapping file or code with `oliviadb codegen` from copybooks: generate it
again with 0.6.7 and compare.** If the generated files are in version control, `git diff` shows whether
an offset or a length changed. If one changed, data written through the old mapping or code is suspect:
reads were wrong and writes changed other bytes than meant, without an error.

What was wrong before:

* a `USAGE` or `SIGN` clause on a group was not applied to the items under it (`05 G COMP-3.` with
  `10 A PIC S9(5).` mapped `A` as 5 zoned bytes, not 3 packed ones, and moved everything after it);
* `SYNCHRONIZED` on a level-01 group was ignored;
* a tab counted as one column; a word continued on the next line got a blank inside it;
* `COPY REPLACING ==...==` with other blanks than the copybook's replaced nothing;
* `PICTURE P` was ignored in the value; `SIGN LEADING` without `SEPARATE` was treated as a trailing sign.

`oliviadb codegen` of 0.6.7 refuses or warns of what it does not honour (the [list](dli-codegen.md#copybooks)).
A copybook shorter than its segment's `BYTES=` is a warning now and **an error from 0.7.0**: add the missing
`FILLER`, or `"shorter": true` to the segment's entry in the copybook map.

## 0.6.7: secondary indexes of a schema you changed

**Who is affected:** stores on which a schema deployed on 0.6.6 or earlier, over existing
records, added an ordinary or `unique` index, changed an index and kept its name (`async`
too), or removed an index and added it back. Lookups on such an index missed records or
returned records that do not match, and a `unique` one accepted a value twice or refused a
free one.

**What you do:**

1. Upgrade in a quiet hour, or keep the programs that write stopped. The server checks such
   indexes in the background after its first start of 0.6.7, without a command; until the
   check of a `unique` index ends, it can accept a value that an older record already has.
2. In the server's log, each check has a JSON line with `"index_check":"NAME"` and
   `"state":"started"` (members are written in alphabetical order; a `unique` index's line has a
   `note` between them) and at its end `{"duplicates":N,"index_check":"NAME","state":"finished"}`.
   Wait for the `finished` line of every
   `unique` index before you start the writers again. Until then lookups on a checked index
   can answer 503.
3. Look at `GET /v1/admin/check`. A finding `index-conflict` names two records with one
   value: change or delete one of them.
4. Verify what your applications did with the wrong answers of before (records a lookup
   returned, the `existing` path of a 409).

[Details](indexes.md#an-index-added-by-an-earlier-release).

## 0.6.7: zoned numbers the Java mapping wrote in an ASCII runtime

**Who is affected:** applications that use the Java mapping (`oliviadb-dli-mapping` or `spring-data-oliviadb`) with
`Runtime.ASCII_BE` or `Runtime.ASCII_LE` and wrote `PIC 9(n)` or `PIC S9(n)` DISPLAY items with 0.6.6 or earlier.
Those releases wrote EBCDIC zones (`42` as `F0 F0 F0 F4 F2`, not `30 30 30 34 32`). The values still read, but **a
record whose key is such a number is not found** by a lookup, without an error, and an insert of the same number makes
a second record, also in a unique sequence field. Before your application writes with 0.6.7, rewrite those records
once: the tested example is on the [DL/I code generation page](dli-codegen.md#numbers-written-with-ebcdic-zones-by-066-and-earlier).

## 0.6.7: binary numbers the Java mapping wrote in `Runtime.ASCII_LE`

**Who is affected:** applications that use the Java mapping (`oliviadb-dli-mapping` or
`spring-data-oliviadb`) with `Runtime.ASCII_LE`, on segments with `COMP`, `COMP-4` or `BINARY`
fields. Java releases up to 0.6.6 wrote those big-endian; GnuCOBOL with little-endian binary, the
server's mapping and the Java library from 0.6.7 read them little-endian. A value the old library
wrote therefore reads as another number after the upgrade, and the bytes do not tell which order
they are in: only you know which records Java wrote. Records that COBOL wrote must not be touched.

Stop the programs that write the database, take a backup, upgrade the library, and rewrite once
(running it twice reverses the bytes back). **When keys are zoned numbers, run the
[zoned rewrite](dli-codegen.md#numbers-written-with-ebcdic-zones-by-066-and-earlier) first:** the example picks
records by their key's text, and a key with EBCDIC zones matches none, so nothing would be rewritten. Check the number
it prints:

```java
Set<String> writtenByJava = Set.of("00001"); // from your own records: the bytes cannot tell
List<SegmentRecord> records = new ArrayList<>();
int changed = 0;
for (SegmentRecord r : system.exportRecords("ITEMDB")) {
    byte[] image = r.image().clone();
    if (writtenByJava.contains(new String(image, 0, 5))) {
        // QTY, S9(9) COMP at offset 5: read in the old order, written in the new one.
        BigDecimal qty = Codecs.decodeBinary(image, 5, 4, 0, true);
        Codecs.encodeBinary(qty, image, 5, 4, 0, true, Runtime.ASCII_LE);
        changed++;
    }
    records.add(new SegmentRecord(r.segment(), image));
}
System.out.println(changed + " of " + records.size() + " segments rewritten");
system.replaceRecords("ITEMDB", records, Runtime.ASCII_LE); // all or nothing; run it once
```

`exportRecords` and `replaceRecords` work in process, not against a server. For a server's
databases: stop the server, open the directory its `dli.store` names with
`OliviaDbSystem.open(store, false)`, rewrite, close, and start the server again. The example is a test
of the Java repository (`RewriteBinaryAsciiLeTest`).

## From 0.6.5 to 0.6.6

Everybody should upgrade. In every version up to and including 0.6.5, a power loss or an
operating-system crash can leave a store that no longer opens (`No such file or directory`); a
crash or a kill of the server process alone does not.

1. **Take a backup first** ([back up and restore](operations.md#back-up-and-restore)), as before any
   upgrade.
2. The storage format does not change. Nothing is converted: stop the server, replace the binaries
   or the image, start it. To go back, do the same with 0.6.5 (which has the power-loss defect).
3. A store already damaged by a power loss is not repaired by upgrading: it still fails to open.
   Restore it from a backup.
4. **Check data written with `ISRT` and command code `U` or `V`.** Up to and including 0.6.5, when
   the current parent was not the first one of its type, the segment could go under the first one
   without an error: with `U` or `V` on a parent's SSA, also with a qualified higher level (what
   `EXEC DLI ... CURRENT` below a `WHERE` produces), with `V` on the inserted segment itself, and
   with a position held only on the upper levels. Look at where those segments are; upgrading does
   not move them.
5. **Rebuild `EXEC DLI` programs** with the 0.6.6 `oliviadb-cobc` or `oliviadb-dlipp`. A module or
   translated source built before keeps the old behaviour: ended by an error status, its changes
   since the last commit point are committed instead of backed out.
6. Clients: 0.6.6 has no functional change; 0.6.5 clients work with a 0.6.6 server.
7. macOS: replace the binaries from the 0.6.6 archive to run COBOL modules with `oliviadb-dlirun`.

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

Generated clients are unchanged by this default: the generated code reads the key from the schema, and a
`unique` child has no ordinal in its paths. Other changes of 0.6.0 to generated code are listed
under [Generated code of 0.6](#generated-code-of-06-what-changes-for-the-code-you-compile).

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

A member of a known key with a value of the wrong JSON type is refused the same way since 0.6.1 (`"audit_log": true`
started a server with no audit log; `"http_limits": "x"` ran on the default rates): `audit_log: a path (a string) is
required, not true`. `null` is not "unset" for these members: leave the member out.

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

## The HTTP API is stricter

The items of this section are what 0.6.0 refuses or answers differently from 0.5.x, so that a client
that worked before is changed on purpose. Nothing in a data directory changes for them.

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

The 403 for a key whose principal no access profile names says so (`principal "..." has no access profile in the schema`).

## One name for the scope that permits writes, for the state counter and for the window counts

The key scope `memory` permitted every write, to aggregates as well as to agent memory. It is now called `write`. The other naming decisions of the glossary are made too. Each old name is still accepted for one release (a request that gives both names of one setting is refused), and answers carry the new name beside the old one.

| Before | From 0.6.0 |
|---|---|
| scope `memory` in `api_keys[].scopes`, `--scopes` | `write` |
| token scope `oliviadb.memory` | `oliviadb.write` |
| the error text `writes need the memory scope (oliviadb.memory)` of a write to aggregates (`POST /v1/txn`, the node routes) | `writes need the write scope (oliviadb.write)`: an application that matches the text must match the new one. The memory and state calls (`memory_remember`, `state_put`, ...) of a key without the scope answer `TOOL is not granted to this caller`. A key with the old `"profiles": ["read", "memory"]` writes as before, and the server sends no `Deprecation` or `Warning` header for the old name |
| `version` of a state document (`state_put`, `state_get`, ...) | `revision` (answers carry both) |
| `expected_version` of `state_put` | `expected_revision` |
| `memory_read` arguments `before`, `after` | `before_count`, `after_count` (`after` is a cursor everywhere else) |
| `as_of` of an export, bulk export or a DL/I read: a version only | a version or an RFC 3339 time, as for an aggregate read |

`expected_version` of `memory_assert` is unchanged: it is the length of the attribute's history, not the state counter.

A request that gives both names of one setting is refused, with the status of the call: `state_put` with `expected_revision` and
`expected_version` answers 409 (`give expected_revision or its deprecated alias expected_version, not both`; the
detail of a version conflict that follows names `expected_revision` and the actual revision, whichever name was sent, and the problem document has them as the members `expected_revision` and `actual_revision`), and `memory_read` with
`before` and `before_count` answers 422. `state_update` and `state_delete` take neither name.

What to do: change `memory` to `write` in your key configuration when you next edit it; read `revision` instead of `version` from state answers. The OpenAPI document lists the scope `oliviadb.write`; a token that carries `oliviadb.memory` is still accepted.

## LangGraph.js: threads written by 0.6.0

`@olivia-db/langgraph` 0.6.1 gives a fork its own channel versions, so a fork no longer overwrites the original branch.
A thread written by 0.6.0 keeps integer versions, so it cannot be forked: the `put` of a fork is refused with
`LegacyThreadForkError` (reading and continuing work). Start a new thread to use time travel on it
([LangGraph.js](framework-adapters/langgraph.md#langgraph-js-checkpointer)).

## Rolling back from 0.6.1 with lz4 tables

`compression: "lz4"` in the configuration (or `OLIVIADB_TABLE_COMPRESSION=lz4`) writes tables in format 4. A
0.6.0 server cannot read them, and its message reads like damage, not like a version problem:

```
oliviadb-server WARNING: the last orderly stop was by version 0.6.1; this is 0.6.0
oliviadb-server: fatal: memory: invalid: agent state: engine: corruption: table 18: bad magic
```

The data is healthy: do not restore a backup or run repairs over it. Start 0.6.1 again with `compression`
`none` (compaction rewrites the tables in format 3 over time) or keep running 0.6.1. A value that is not a
codec (`zstd` is reserved, not offered) stops the start; the start log says `table compression: lz4 (from ...)`.

## Rolling back to 0.5.x

Nothing in a data directory is converted, so 0.5.5 can be started on a directory 0.6.0 has run on, and
the data is intact (a trial of 0.6.0 to 0.5.5 compared dumps before and after). Three things to expect, and
to do before the start:

* **The first 0.5.5 start reports a cut record.** `recovered N/M commits from the write-ahead log after a stop
  that did not flush; ~3.37 MB of an incomplete last record were cut (never acknowledged)`. This is expected: the
  logs of 0.6.0 keep 4 MiB of zero-filled space ahead of the data ([preallocated write-ahead
  logs](operations.md#after-a-stop-that-did-not-flush)), and 0.5.5 reads that space as an incomplete record and cuts it.
  Nothing acknowledged is lost.
* **Rename `scopes` back to `profiles`** in the `api_keys` of the configuration before the start. 0.5.5 ignores
  a key it does not know, so a configuration with `scopes` starts, and every key then has no scope and is
  answered 403: it fails closed, but it looks like a broken server.
* **A schema file that uses 0.6.0 syntax is refused by 0.5.5**, for example a partial index's `where`
  (`indexes[3]: unknown member where`). The refusal is safe, but it comes after the log replay and the cut
  have rewritten files. Run `oliviadb schema check FILE` of 0.5.5 on the schema file first.

A start of 0.5.x, even one that fails, removes the stop marker (`clean-shutdown`), so the next 0.6.0 start
does not warn that another version stopped last; it says only `recovered ... after a stop that did not flush`.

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
  `spring-data-oliviadb`; before, it wrote none and printed a line naming the missing grant (for
  example, ``--spring: no repository for Merchant: the profile has no `insert` grant on it``).
  Regenerate with the same version as the library.
* `AggregateTemplate` outside a transaction throws Spring's `DataAccessException`s, as it does at a
  commit; 0.5.x threw the client's `OliviaDbException` subtypes there. The code compiles unchanged,
  but a `catch (OliviaDbException e)` or `catch (OliviaDbException.NotFoundException e)` around a
  template call no longer runs: catch the Spring exception instead (409 `DuplicateKeyException`,
  404 `DataRetrievalFailureException`, 412 `OptimisticLockingFailureException`, 403
  `PermissionDeniedDataAccessException`, 400/413/422 `InvalidDataAccessApiUsageException`, 503
  `TransientDataAccessResourceException`, 504 `OutcomeUnknownDataAccessException`); the
  `OliviaDbException` is its `getCause()`. `find` still answers empty for a 404. The full table is
  in the [Spring page](spring.md) and in the Java repository's `docs/spring-aggregates.md`.
* The generated `<Schema>Repositories` configuration is registered from `oliviadb.client.db-class`
  without an `@Import`. A bean of the name of any of its bean methods (`customerMapping`: your own
  `@Configuration class CustomerMapping` is that bean too) clashes with it, and excluding the
  generated package from component scanning no longer keeps it out. With the Spring Data module
  after 0.6.0 the generated configuration is then not registered and a warning names the beans; with
  0.6.0 itself the start fails with `BeanDefinitionOverrideException`: rename yours, or set
  `oliviadb.client.aggregate-mappings=off` (it replaces the scan exclusion) and register the
  mappings you want yourself.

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

Before 0.6.0 a profile with no `txn scope` line was `aggregate`: a transaction that wrote two aggregates (a transfer between two accounts, an order and its stock) was refused with 403 even though each write was granted. A **service** profile with no `txn scope` line whose direct writes (`update`, `insert`, `delete`, not `propose`) name more than one aggregate is now `txn scope cross`, with no `max` and no `on`, so the transaction is atomic instead of refused. With no `max`, the bound is the server's default of **16 records** (`txn_limits.default_records`, `OLIVIADB_TXN_DEFAULT_RECORDS` in the container; see [Limits](limits.md)): a transaction that writes more answers 413 `txn-too-large` ("one transaction writes more than 16 records; its bound is the server's default of 16 records (txn scope cross without max)") and nothing is applied, so a `saveAll` of 50 items fails on a profile with no `txn scope` line. Raise it by writing `txn scope cross max N records on (A, B)` in the profile (up to the server's ceiling `txn_limits.max_records`, 256), or the default itself with `txn_limits.default_records`. Agent and DL/I program profiles are not inferred; a stored (canonical) schema keeps the scope it has.

What to do:

1. Run `oliviadb profile check schema.olv`: each inferred scope is listed as `profile NAME: txn scope cross (inferred ...)`.
2. A profile that must stay to one aggregate record: write `txn scope aggregate`. A profile that should bound its transactions, or write more than 16 records at once: write `txn scope cross max N records on (A, B)`.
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

## TypeScript: two changes the compiler reports

Both are marked "Breaking" in the notes of `@olivia-db/client` 0.6.0, and a source file that compiled on
0.5.5 can stop compiling:

* **`PlainDate` has a private constructor.** `new PlainDate(2026)` took raw days since 1970-01-01 (it was
  1975-07-20). It is now a compile error (`TS2673`, the constructor is private), and at run time a
  `TypeError` ("PlainDate has no public constructor: use PlainDate.of(y, m, d), PlainDate.parse(text) or
  PlainDate.fromEpochDays(n)"). Use `PlainDate.of(year, month, day)` or `PlainDate.parse("2026-12-16")`
  (both check the date), and `PlainDate.fromEpochDays(n)` for raw days.
* **`Cmp<T>` refuses what the server answers with 422:** an empty `{}`, and `gt`/`ge`/`lt`/`le` on a
  reference or a boolean field. Give at least one comparison, and use `eq`/`ne` for references and flags.
  This is a compile-time check only: a file that relied on `// @ts-expect-error` for the old behaviour
  reports `TS2578: Unused '@ts-expect-error' directive`.

The other TypeScript change, `ref.key` to `ref.keyParts`, is in the section above.

## Generated code of 0.6: what changes for the code you compile

Code generated by `oliviadb codegen` 0.6.0 differs from the 0.5 output in places an application can notice.
Regenerate, then:

* **Rust:** the comparison method of a field named like a keyword is `ref_cmp`, not `ref__cmp`
  (`PostingWhere::ref_cmp`); the `_range` method of an index is named the same way. A call to the old
  name no longer compiles.
* **TypeScript:** the properties of `New<Type>Schema` (the JSON Schema of the insert model) are the wire
  names of the fields (`reg_no`), not the camel-case names (`regNo`), and `required` follows. Code that
  validates a `New<Type>` object against the schema (with ajv, say) must build the object with
  `new<Type>Json(node)`, which makes the form the schema describes, or use the wire names.
* **TypeScript, Python, Java:** `node()` of a typed path (and `requireKey` in TypeScript) refuses a model
  whose `path` names another key than the model's own, so code that took a model of one node and wrote
  it to the path of another is refused before anything is sent.
* **Java and Python:** the generated model type lists the fields of the profile's update grant
  (`granted`), and `updateChecked` / `update_checked` refuse any other field on the client, before a
  request, where 0.5 code left it to the server's 403.

**Newer generated code needs the matching SDK.** Code generated by 0.6.0 does not run on the 0.5.5
packages, and fails with errors that do not name the cause: the Python `ModelType.__init__() got an
unexpected keyword argument 'granted'`, the TypeScript `TS2314` ("Ref<T> requires 1 type argument").
Upgrade the client package and regenerate in the same step (the generated code of 0.5, the other way
round, keeps working: see [Moving to the 0.6 typed API](migration-0.6.md)).

## Java and TypeScript clients: no 0.6 write features yet

The server of 0.6.0 takes conditions in a write (`where`, `after`), `if_version`, `returning`, an
idempotency key on a transaction, `+` inserts and `as_of` by time ([typed
clients](typed-clients.md#version-2-writes-and-reads-rust-and-python)). The Rust client has typed calls for
them. **The Java client (and the Spring starter) and the TypeScript client of 0.6.0 have none of them**: to
use one from Java or TypeScript, send the JSON through the untyped transport (the Java client has
`unchangedSince` and `unchangedSinceAggregate`, and `updateAs` with a `Bound` for a numeric `add`).
`asOf` takes a version, not a time, in both. The Python package has part of them, and not every name of
the typed-clients page is in the 0.6.0 release; the state is in OliviaDB/oliviadb#556 (fixed in 0.6.1), and for Java and
TypeScript in OliviaDB/oliviadb#561.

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
