<!-- SPDX-License-Identifier: Apache-2.0 -->
# Glossary: one name per concept

Some words in OliviaDB mean more than one thing, and some things have more than one name. The
documentation uses **one name per concept**, listed here, and says which names in the
configuration, the HTTP API, the tools and the command line belong to it. **The names in the code
and on the wire are not changed** by this page (a rename would break existing clients and
configurations); the page documents the mapping. Where an issue is open to rename one in a later
release, the release notes say so.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/identity-access.svg"

<figcaption>The words of the first table, in the order a call meets them</figcaption>
</figure>

## "Profile": three meanings

| The docs say | Where you meet it | Wire or code name |
|---|---|---|
| **key scope** | what kind of call a key may make: `read`, `write`, `admin` | the member `scopes` of a key in the server configuration (`api_keys[].scopes`, `profiles` before 0.6.0); `oliviadb-mcp --scopes` (`--profiles` before 0.6.0); `oliviadb.read`, `oliviadb.write`, `oliviadb.admin` as token scopes |
| **access profile** | the grants of a principal: verbs on paths, fields, masks, rows | `profile NAME for service "PRINCIPAL"` (or `for agent`) in the schema; `oliviadb profile check`; `oliviadb codegen --profile NAME`; the page "Access profiles" |
| **query plan** (profiling) | asking a read to explain itself | the query parameter `explain=plan` or `explain=stats` on HTTP (`profile=explain` and `profile=stats` before 0.6.0), and the `explain` argument of MCP `aggregate_read` (`profile` before 0.6.0); it needs the `admin` scope |

When a page says just "profile" it means the **access profile**, because that is what the
schema language calls it. The other two are always written as "key scope" and "query plan". If
you read a configuration file written for 0.5, `profiles` in an API key is the list of scopes: it is now called `scopes`, and the old name is still accepted ([upgrading to 0.6.0](upgrade-0.6.md#one-name-for-key-scopes-and-for-query-plans)).

## Identity and access

<a id="key-scope"></a>

**Key scope.** One of `read`, `write`, `admin`. `read` reads; `write` also permits writes (to
aggregates as well as to agent memory; it was called `memory` before 0.6.0, and that name is still accepted); `admin` is for operator calls,
erasure and query plans. The error text for a key without it reads `writes need the write scope
(oliviadb.write)` (and what to give the key): "the write scope" is the same thing as `write` in `scopes`, and
`oliviadb.write` is the same scope in a token. See [Identity and access](identity-access.md).

**Principal.** Who a key or token is: the string in the key's `principal` (a token's claim).
It selects the access profile whose `for service "..."` carries the same string.

**Tenant.** A namespace inside one database: every key names one, and two tenants each have their
own `Customer/42` ([databases and tenants](databases.md)).

**Access profile.** What a principal may do: grants per path, with fields, masks, row rules,
`txn scope` and `consistency`. Anything not granted is refused with 403. A key whose principal
no profile names gets `refused by access profile: principal "..." has no access profile in the schema`:
that is the "no profile is declared for this principal" case.

**Transaction scope** (`txn scope aggregate | cross`). How many aggregate records one transaction
of this access profile may write: one (the default), or several. It is not a key scope.

**Consistency** (`consistency strong | follower ...`). How current a read of this profile is; not
the same as a transaction's isolation, which is always serializable.

## Data

| The docs say | Also called | Notes |
|---|---|---|
| **database** | the data directory, `dir`, "a store" | one server serves one database; created by starting on an empty directory |
| **aggregate** | tree, a root and its children | the declared type (`aggregate Customer`), and the data under one root key |
| **node type** | record type, child type, segment (IMS) | `child Account` declares a node type |
| **node** | record, segment occurrence | one stored record at a path |
| **path** | path key (storage), the address | `Customer/C1/Account/1001`; the key components, root first |
| **key** | key parts, sequence field (IMS) | what identifies a node among the children of one parent |
| **twin** | duplicate key | a second node with the same key under one parent; its path ends `~02` |
| **index** | secondary index | declared with `index`; synchronous unless `async` |
| **listing index** | | `listing index`: a range read of one type's nodes |
| **reference** | `ref`, logical relationship | a field that holds another node's key, with an `on delete` rule |

## Time and versions

There is **one clock for commits**. A write's **version** is the commit time in milliseconds
since 1970, shifted left by 16 bits, with a counter in the low bits. Agent memory calls the same
number a **`wts`** (write timestamp) because it labels memory writes; both come from the same clock, so a `wts` is a point on the same time line as a
version (a memory write and the next aggregate insert, read one after the other, give
increasing numbers of the same kind).

<!-- test: guide-glossary/01-version.sh -->
```sh
# A version is the commit time in milliseconds since 1970 shifted left by 16 bits, with a counter
# in the low bits. The newest version at or before a time is (ms << 16) | 0xFFFF.
python3 - <<'PY'
import datetime
t = datetime.datetime(2026, 12, 15, 8, 0, tzinfo=datetime.timezone.utc)
ms = int(t.timestamp() * 1000)
version = (ms << 16) | 0xFFFF
print("as_of for", t.isoformat(), "=", version)
print("time of that version =", datetime.datetime.fromtimestamp((version >> 16) / 1000, datetime.timezone.utc).isoformat())
PY
```

<!-- test: guide-glossary/01-version.out -->
```text
as_of for 2026-12-15T08:00:00+00:00 = 117789268377665535
time of that version = 2026-12-15T08:00:00+00:00
```

The names for **points in time**, by what they hold:

| Concept | The docs say | Names you will meet |
|---|---|---|
| The commit clock | **version** | `version` (node reads and writes, answers), `wts` (agent memory writes) |
| Read as the data was | **as of a version** | `as_of` (a version, or an RFC 3339 time, which means the newest version at or before it), `--at VERSION` (check, restore, extract, layouts), `--as-of VERSION` (export, bulk export), `--timestamp-ms` (point-in-time restore: a time in ms) |
| What memory knew, as it knew it | **known at** | `known_at` (a `wts`) in memory recall, search and query |
| What was true in the world | **valid at** | `valid_at` (ms since 1970) |
| A read must include a write | **minimum version** | `min_ts` (a `wts`), `min_version`; a node that has not applied it answers 412 `not-yet-visible` |
| Unchanged since | **since a version** | `since` in a transaction's `unchanged` precondition (a version) |
| A change a proposal was made against | | `base_version` |
| A window in memory search and read | **time window** | `since` and `until` (ms or RFC 3339) |
| Absolute times in answers | **expiry, creation time** | `created_ms`, `expires_ms` (absolute ms in a proposal answer) |

Three names look alike and are not the same thing:

* **`since`** is a version in a transaction's `unchanged` precondition, and a time (ms or RFC
  3339) in `memory_search` and `memory_read`.
* **`revision`** on state routes (`/v1/state/put`) is the **document's own counter**, not the
  commit clock (`version` before 0.6.0, still given beside it); `expected_revision` is that
  counter on `state_put` (`expected_version` before 0.6.0). When a write is refused with an
  actual revision, the server waits until that revision is durable and readable before
  answering, so a read starting after the refusal sees at least that revision.
  `expected_version` on `memory_assert` is the length of the attribute's history.
* **`after`** is a cursor (a key or a `next` token) on aggregates, agent state and `memory_read`;
  the number of episodes `memory_read` returns after the one named is `after_count` (`before_count`
  likewise; `after` and `before` before 0.6.0, still accepted).

To read as of a date, turn the date into a version. The newest version at or before a time is
what a date means, and the arithmetic above gives it. SQL's `AS OF TIMESTAMP` does this for you
([SQL projection](sql.md)).

### Durations

| The docs say | Names | Unit |
|---|---|---|
| time to live, lease | `ttl_ms`, `lease_ms` | milliseconds |
| expiry of a proposal | `expires_in` | seconds as a number, or a string such as `2d` |
| expiry in `memory_watch` | `expires_ms` | a duration here, but an absolute time in a proposal answer |

### Paging

A page of results is continued with a **cursor**: the page's `next`, passed back as `after`
(aggregates and lookups). Agent state also accepts `offset` (at most 10,000; past
that, the cursor). The meaning of `after` in `memory_read` is the exception listed above.

## Rules for the documentation

1. A page uses the name in the first column of the tables above, and gives the wire name once,
   in code font, where the reader types it.
2. "Profile" alone means the access profile; scopes are "key scopes", profiling is a "query plan".
3. A point in time is a "version" when it is the commit clock, `valid_at` when it is the world's
   time, and `known_at` when it is memory's time.
4. A rename in the code is announced in the release notes, never by this page alone.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, read my application's OliviaDB configuration and code and
    say, for each use of "profile", "version", "since" and "after", which of the meanings in the
    OliviaDB glossary it has. Flag any place where a version is treated as a date, or a key
    scope as an access profile. Do not change anything.
    ```
