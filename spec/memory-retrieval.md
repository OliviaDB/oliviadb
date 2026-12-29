<!-- SPDX-License-Identifier: Apache-2.0 -->
# Agent memory: retrieval over the log (draft)

What a server answers to `memory_search`, `memory_read` and `memory_query` (MCP tools; HTTP
`POST /v1/memory/search`, `/v1/memory/read`, `/v1/memory/query`; the request and response
schemas are in `oliviadb-api.openapi.json`), and the guarantee they rest on. The recall index
they read is [`memory-index.md`](memory-index.md). Key words MUST, SHOULD, MAY as in RFC 2119.

## 1. The log is the source

1. A REMEMBER (`memory_remember`) that answers success has stored the episode text, byte for
   byte as given, in the same commit as the entries derived from it. A claim of the call that
   cannot be stored (empty entity, attribute or value; an entity or attribute longer than 512
   bytes; a value longer than 65 536 bytes; a value or entity the text does not contain and
   that is not marked inferred; an error while writing the claim) MUST be answered as a
   `Rejected` decision and MUST NOT prevent the episode from being stored. A call that fails
   stores nothing; sending the same step id again is safe.
2. No operation except erasure of a data subject changes or deletes an episode: not the
   retraction or supersession of a fact, not consolidation. Consolidation is optional
   maintenance (decay of learned utilities, a count of contradictions, release of tree history
   older than the history window); it MUST NOT replace an episode's text by a summary.
3. Digests (recall packs, entity digests) and facts are derived views: a server MAY drop and
   rebuild them; it MUST NOT do so with the episodes.

## 2. What a caller sees

All three operations read the records the caller may read for RECALL, and no others: records
of the caller's tenant; private records only of their author; team records of the author's
team; no record about an entity restricted at this time or excluded by the caller's row
predicates; no retracted claim; no claim of an attribute the caller's policy hides; values
and text as the policy masks them. With `known_at` (a transaction time) a record written
after it is not visible and claims have the validity the claims recorded by then give them;
with `valid_at` claims are those valid at that moment (facts: now by default). A record of
an erased subject is in none of the answers. A request for an episode the caller may not see
answers as a request for a missing one.

**Times.** A time (`since`, `until`, `valid_at`, `valid_from`) is milliseconds since 1970 (a
number or its decimal string), `YYYY-MM-DD` (00:00:00 UTC of that day) or
`YYYY-MM-DDTHH:MM[:SS[.fraction]]` with `Z` or an offset `+HH:MM` (RFC 3339; digits past the
milliseconds are dropped; `T` and `Z` may be lowercase, RFC 3339 5.6); a time of day without `Z` or an offset is not a time, and neither is a day that the calendar does not have. A transaction
time (`wts`) is milliseconds since 1970 times 65 536 plus a counter. `known_at` takes a `wts`
or a time: a number below 10^14 and a date are a time, and the server reads as of the last
transaction time of that millisecond. `min_ts` takes a `wts` only. A server MUST refuse any
other value of one of these members with an invalid-request error (HTTP 422) that names the
member; it MUST NOT ignore it, and MUST NOT compare a time in milliseconds with transaction
times.

Visibility is one of three values, written by the caller with `visibility` on a memory write
(`memory_remember`, `memory_assert`): `private` (the default; the author), `team:<name>` (the
author and every principal whose credential lists the team `<name>`), `tenant` (every principal
of the tenant). A server MUST refuse any other value, and a `team:<name>` whose team is not one
of the writer's own, with an invalid-request error (HTTP 422); it MUST NOT store an unknown
value as private. The `visibility` column of `memory.episodes` and `memory.facts` shows
`private`, `team:<name>` or `tenant`. Agent state items have two visibilities, `private` and
`tenant`; a server MUST refuse `team:<name>` for them.

A record's visibility holds in every status (active, superseded, disputed, retracted) and in
every answer that could carry it: search, read, browse, history, watch events, the change stream
and marks on other records. A reader the visibility does not admit, one who was admitted earlier
included (the team list of the credential changed), gets none of its text, attribute or entity.
The change stream leaves such a record out; only the delete record of an erasure, which holds the
record's kind and id and nothing else, goes to every reader of the tenant.

A subject under legal hold gives a normal reader nothing, from the moment the hold is set until
it ends: no fact in any status, no episode that is about it, not its name in a listing or in a
matched name, no watch event and no change record. Only the administrator's subject export shows
what is kept.

A name that name matching or an alias joined to an entity leads to that entity only for a writer
or reader who sees a record of it (or when it has none). A write is never joined to an entity the
writer sees nothing of: a similar name makes no match, and the joined name itself, used by such a
writer, names an entity of its own under what was written. The entity's own name is shared by the
tenant.

Episode text flagged by the injection guard (risk 0.5 or more) MUST be withheld from snippets
and windows ("withheld" placeholder with its length) unless the request sets
`include_untrusted`, and then is preceded by a warning line.

## 3. `memory_search`

Request: `query` (required), `kind` (`any`, `episodes`, `facts`), `thread`, `since`, `until`
(a time: ms since 1970, a decimal string, `YYYY-MM-DD` or one of the date forms of section 2; inclusive),
`entity` (a name), `limit` (1 to 100, default 10), `known_at`, `valid_at`, `min_ts` (the
request fails with `not-yet-visible` unless every write up to it is applied), `alternatives`
(a boolean, default false).

**Current values of several scopes.** An attribute may hold a current value in several scopes
the caller sees (private, team, tenant). `memory_search` and recall give the most specific one,
and with `alternatives` the others too; a fact hit of a search with `alternatives` names its
`scope`, and of hits with an equal score the one of the more specific scope comes first (private,
then team, then tenant). `memory.facts` (section 5) holds a row for each of them. No scope the caller does not
see is given or named.

In a recall with `alternatives`, where the values of one (entity, attribute) that the caller
sees come from more than one scope, the line of each value names its scope after the value:
`(tenant)`, `(team:<name>)`, `(private)`. In a current read (neither `known_at` nor `valid_at`)
of an attribute that is not `many`, a value the caller gets without `alternatives` is marked
`holds for you` inside the same parentheses (`(private, holds for you)`), and each such fact of
the item has `holds_for_you` (a boolean). Without `alternatives`, and where one scope holds all
the values, the text and the items are as before.

Ranking: BM25 with k1 = 1.2 and b = 0.75 over the index's term tokens of the query
(`memory-index.md`, "Term tokens"), the index of the masked class when the policy masks
personal data. The filters (kind, thread, time, entity, visibility, policy) apply before the
limit: the answer holds the `limit` best records that pass them. `thread` leaves out facts.
`since` and `until` compare with an episode's time, and with a fact's `valid_from`. A fact
whose attribute the policy masks is not found by its value. Hits are in decreasing score,
ties by id.

Response: `hits`, each with `kind` (`episode`, `fact`), `id`, `score`, `thread`, `at_ms`
(an episode's time, a fact's `valid_from`), `principal` (the author), `entities` (names),
`snippet` (at most 240 characters around the first query word in the text as the policy shows
it, ellipses at cut ends), `truncated` (the text is longer), `untrusted`, `attr` (facts).
Ids and times above 2^53 are decimal strings in JSON.

## 4. `memory_read`

Request: `thread` (required) and one of `around` (an episode id of that thread, with `before`
and `after`, default 5 each, `before + after + 1` at most 200) or a time range `since` and
`until` (inclusive). `descending` (default false) reads newest first. `cursor` continues
after a page. `limit` (1 to 200, default 20), `budget` (16 to 100 000 tokens, default 4000),
`include_untrusted`, `known_at`.

Response: `episodes` in reading order (around: oldest first), each with `id`, `at_ms`,
`principal`, `thread`, `text` (verbatim as the policy shows it), `truncated`, `chars` (the
full length), `untrusted`; `next` (an opaque cursor, `null` at the end); `tokens`; `cut` (a
window `around` an episode was cut to the budget). Episodes are ordered by (time, id). A page
holds at most `limit` episodes and at most `budget` tokens, but always at least one episode:
one larger than the whole budget is cut and flagged `truncated`. Reading all pages from the
start with one cursor chain gives every visible episode of the range exactly once. An
`around` episode not visible to the caller, or not in the thread, is `not-found`.

## 5. `memory_query`

Request: `sql` (one statement), `max_rows` (1 to 1000, default 100), `known_at`, `valid_at`.
Only `SELECT` and `EXPLAIN` are accepted; `INSERT`, `UPDATE`, `DELETE` fail with SQLSTATE
25006, anything else with 42601. The statement reads two tables of schema `memory` (the
schema may be left out), as views of the caller (section 2):

* `episodes`: `id` int8, `thread` text, `at` timestamptz, `at_ms` int8, `principal` text,
  `visibility` text (`private`, `tenant`, `team:<name>`), `body` text (the episode as the
  policy shows it; withheld placeholder when flagged), `chars` int4, `risk` float8, `entities`
  text (names, comma separated), `recorded_ts` int8 (the commit timestamp).
* `facts`: `id` int8, `entity` text, `attr` text, `value` text (as the policy masks it),
  `valid_from` and `valid_to` timestamptz, `recorded_ts` int8, `status` text, `trust` and
  `confidence` float8, `author` text, `visibility` text. One row for each visible scope that
  has a current value (section 3): a more specific value does not take out the others.

Limits: a statement MAY read at most `scan_rows` records without a key (default 100 000) and
run at most `timeout_ms` (default 10 000); over them it fails with SQLSTATE 54000 or 57014.
A condition `thread = '...'` on `episodes` is a key: the statement reads the thread's
episodes only. The answer holds at most `max_rows` rows; `truncated` says more existed.
Response: `columns` (`name`, `type`), `rows`, `row_count`, `truncated`.

## 6. Profiles and errors

The three operations need the `read` scope. `memory_query` is offered only by a server that
has the SQL engine. Errors are problem documents (`oliviadb-api.openapi.json`); statement
errors carry their SQLSTATE in the text.
