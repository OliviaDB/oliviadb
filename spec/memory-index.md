<!-- SPDX-License-Identifier: Apache-2.0 -->
# Agent memory: the recall index on disk, format 1 (draft)

Agent memory keeps its records (entities, aliases, claims, episodes, ...) in two LSM trees,
`durable` and `session` (`storage-format.md`), under order-preserving tuple keys whose
first component is the tenant. Until this format, the structures RECALL searches (term
postings, vectors, the mention, thread and day lists, per-record metadata) were built in
process memory from the records at every open and held whole; their size grew with every
record, without a bound. Format 1 stores them as entries of the same trees, next to the
records they describe, and holds in memory only what a configured budget allows.

This document says what the entries are, when they are written, what a reader may keep in
memory, how an existing store gets them, and what erasure leaves behind.

## Requirements this format meets

1. **Bounded memory.** The process memory the index uses (outside the trees' block cache and
   memtables, which have their own bounds) is at most the configured index budget, whatever
   the number of records. The budget has a documented default (256 MiB) and is a server
   setting (`recall_index_mb`); the server reports the budget and the bytes held
   (`GET /v1/admin/stats`, section `memory.index`).
2. **Same answers.** RECALL, and every call that reads the index, returns what it returned
   with the whole index in memory: the same candidates, scores, order and context. The
   budget changes speed only.
3. **One commit.** A record and its index entries are written in one commit (one
   write-ahead log record) of the record's tree. A crash leaves both or neither; nothing is
   rebuilt at open.
4. **Erasure.** Erasing a subject leaves no index entry of the erased records, and no
   readable content of them in any file, log or backup (section "Erasure").
5. **Explicit upgrade.** A store written before this format is not indexed silently at open:
   opening it fails with an error that names the build tool (section "Upgrade").

## Keys

Components are encoded as in the memory record keys: each component's bytes with `00`
escaped as `00 FF`, closed by `00 01`, so that byte order is component-wise order. `T` is
the tenant, `id` a record id as 8 bytes big-endian, `tok` a term token (below), `eid` an
entity id, `th` a thread name. Every index key's second component starts with `Q`; record
keys never do.

| entry | key | tree | value |
|---|---|---|---|
| document | `T / QD / id` | the record's | document entry (below) |
| posting | `T / QP / tok / id` | the record's | `tf:varint dl:varint` |
| masked posting | `T / QN / tok / id` | the record's | `tf:varint dl:varint` |
| vector | `T / QV / id` | the record's | sealed vector entry (below) |
| mention | `T / QM / eid / id` | the record's | empty |
| active claim | `T / QA / eid / attr / id` | durable | empty |
| thread | `T / QT / th / inv_at:u64 BE / id` | the record's | empty |
| day | `T / QY / day:u32 BE / id` | the record's | empty |
| statistics delta | `T / QS / ts:u64 BE` | the record's | statistics (below) |
| format marker | `FF FF 51` (no tenant) | each tree | format marker (below) |
| feature record | `FF` then `format:` and the feature's name, not encoded (no tenant) | the data's | `1`; written in the commit of the first data of that feature. Whoever takes the tree (replication, snapshot, restore) puts the name into the `FORMAT` mark of its memory directory |

* A **document** is a claim (durable tree) or an episode (durable or session tree, as the
  episode). Its document entry, postings, vector, mentions and days are in the same tree.
* `tf` is how often the term occurs in the document's indexed text, `dl` how many terms
  that text has (BM25 needs both for each posting; keeping `dl` beside the posting saves a
  read per posting).
* `inv_at` is `u64::MAX - at_ms`, so a thread lists its episodes newest first.
* `day` is the day number (days since 1970-01-01, UTC) plus 2^31. An episode has a day
  entry for the day it was written, and for each day its text speaks of (at most 41 days
  from the start of each span named in the text, the rule of the memory's time parser).
* Thread and day entries exist for episodes only; claims have a mention entry for their
  entity, episodes one per declared and per detected entity.
* An active-claim entry exists exactly while a claim's status is active (`attr` as in the
  claim's record key): a write decides against the active claims of its attribute without
  reading the attribute's history.

### Term tokens

The indexed text of a claim is `<entity name> <attribute with "_" as " ">: <value>`; of an
episode its text (stores written by versions that cooled episodes may hold a summary in place of the text; no version cools any more). Its terms are its words (maximal runs of
Unicode letters and digits, lower-cased; apostrophes are dropped, any other character ends
a word), without the stop words of the analyzer `oliviadb-terms-v1`, each with one suffix
removed (the first of `ing`, `ed`, `es`, `s` that ends the word, when at least three
characters remain). The stop word list is part of the analyzer and is given in
appendix A.

A term's token is the first 16 bytes of HMAC-SHA-256 under the tenant's key (the key that
also makes alias pseudonyms), of the bytes `"Q" 00` followed by the term's UTF-8 bytes. The
`"Q" 00` prefix keeps tokens apart from alias pseudonyms of the same words. No term appears
in plain text in any key or value.

The masked class (policies that mask personal data) indexes the text after the configured
masker has replaced the personal data it finds; its postings are the `QN` entries, its
vector the second vector of the vector entry.

### Document entry

```
doc = version:u8 (1) kind:u8 (0 claim, 1 episode) lp(record key)
      lp(author) visibility:u8 (0 private, 1 team, 2 tenant) lp(team)
      lp(thread) at_ms:u64 recorded_ts:u64
      superseded_ts:opt_u64 valid_from:u64 valid_to:opt_u64
      status:u8 (0 active, 1 superseded, 2 disputed, 3 retracted) lp(retraction reason)
      trust:f32 conf:f32 lp(attribute) cold:u8 risk:f32
      n:varint lp(eid)*n          ; declared entities
      m:varint lp(eid)*m          ; detected entities (mentions)
      dl:varint t:varint tok*t    ; indexed length, distinct term tokens
      mdl:varint mt:varint tok*mt ; the same for the masked text (mt = 0 without a masker)
opt_u64 = 0:u8 | 1:u8 u64
```

Integers are little-endian unless the key says big-endian; `lp` is a LEB128 length and
the bytes. The fields are the record's own unsealed fields (the record key holds the same
author, thread and times); the entry holds no text. The token lists let a document's
postings be deleted when its text can no longer be read (after its subject key is
destroyed).

### Vector entry

Only for an embedder whose vectors are stored. The built-in embedder `oliviadb-hash-v1`
(feature hashing of terms and trigrams, microseconds per text) is not: a store indexed with
it has no vector entries, and a reader that needs a document's vector embeds the
document's indexed text, opened from its record, again. Every other embedder's vectors are
stored, because computing them again would cost a model run per document, or a request to
a service.

The model id names the embedder and its version: `oliviadb-hash-v1`, the Hugging Face name
of a built-in model (`BAAI/bge-small-en-v1.5`), or, for a model behind a network service,
`<provider>:<model>` as the server's configuration names them (`openai:text-embedding-3-small`),
followed by `+masked` when the text is masked before it is sent (its vectors are those of
the masked text). A model behind a service may fail to answer; the write or recall that
needed it is then refused as unavailable (retryable) with nothing written, and no vector is
ever made up in place of the one the service did not return. Every vector has `dims`
components; an answer with another number is such a failure.

The value is sealed exactly as the record's text: under a fresh data key, wrapped so that
every key the record's text needs (each subject's key and, for an episode, the thread key)
is needed to open it, with the record id as associated data (the memory's sealing:
XChaCha20-Poly1305, XOR shares). The plain bytes are

```
vec = version:u8 (1) lp(model id) dims:u32
      x:f32*dims                                ; the text's vector
      has_masked:u8 [x:f32*dims]                ; the masked text's
```

`x` is the embedder's unit vector of the indexed text. A reader derives its 8-bit copy
(`scale = max|x_i| / 127`, `q_i = round(x_i / scale)` clamped to ±127; `scale = 1` for a
zero vector, and `qnorm = scale · |q|`); the 8-bit copy is what a search scans first; the
exact score of a candidate is computed from `x`, so the search's result is that of an exact
scan (the bound that proves it is the one documented with the memory's vector index).

### Statistics delta

BM25 needs, per tenant, the number of documents and their total length. Rewriting one
counter per commit would leave a version per commit in the tree's history, so each commit
that adds or removes documents writes a new key instead:

```
stats = version:u8 (1) docs:svarint len:svarint mdocs:svarint mlen:svarint
        max_id:u64 max_time:u64
```

`docs` and `len` are the commit's change of the document count and total indexed length
(signed, zigzag LEB128), `mdocs`, `mlen` the same for the masked text, `max_id` the largest
record id and `max_time` the latest `at_ms` or `valid_from` the commit wrote (0 when none).
A reader sums all deltas of a tenant in both trees. A writer may fold a tenant's deltas
into one (in one commit: delete the folded keys, write their sum under the newest of their
timestamps); the sum is unchanged by folding.

### Format marker

```
marker = magic:"OLVQ" format:u16 (1) state:u8 (0 building, 1 complete)
         lp(embedder model id) dims:u32 lp(masker id) lp(analyzer "oliviadb-terms-v1")
         cursor:lp            ; building: the last record key indexed in this tree
```

A tree whose marker is `complete` holds the index entries of every record in it. The
embedder, masker and analyzer recorded in the marker are the ones every entry was written
with; opening the store with another embedder, masker or analyzer is refused, with an error
naming both and the build tool (vectors and tokens of different models do not compare).
For a model behind a service the id carries the provider, the model and the masking, and
`dims` its vectors' size: a change of any of them is refused the same way, while a change of
the service's address alone (the same model through a proxy) is not.

## Writes

Every call that writes a record writes, in the same commit, the index entries that follow
from it:

| record change | index change (same commit) |
|---|---|
| a claim or episode is written | document entry, postings, masked postings, vector entry, mentions; for an episode thread and day entries; a statistics delta |
| a claim is superseded, disputed or retracted, an episode retracted or its risk changed | the document entry rewritten (postings unchanged); a claim's active-claim entry deleted or written with its status |
| an episode is cooled (older versions only: its text replaced by its summary) | document entry, postings, masked postings, vector entry and day entries replaced (old ones deleted by the old entry's token list and days); a statistics delta. Current versions never write this change |
| a record is deleted (erasure, consolidation) | every entry of the document deleted (the token lists, mentions, thread and days found from its document entry); a statistics delta |

No index entry is written in any other commit, except by the build tool (below).

## What a reader keeps in memory

Anything it likes within the budget: decoded document entries, posting lists of tokens,
the 8-bit copies and scales of vectors, the per-tenant statistics. A cached item is
updated or dropped by the commit that changes its entries, before that commit's writer is
answered, so a reader never sees a cached state older than the trees. What is not cached
is read from the trees. The result of every call is independent of what is cached
(requirement 2); the reported resident bytes count every cached item.

### The listing of own records

A page of a principal's own records (`memory_list_facts`, `memory_list_episodes`,
`memory_export` and the HTTP list routes) starts at its cursor, `(recorded time, id)`, and
reads about as many records as it returns. For that a reader keeps, per tenant and within
the budget, each author's record ids in that order, with each record's kind and a hash of an
episode's thread. It is built from the document entries by the first listing of the tenant
after a start, and kept by every commit. It is not stored. A tenant whose order does not fit
is scanned by every page, with the same result. A page with another filter (status, time,
entity, attribute) also reads the records it passes over.

Entity tables (names, aliases, operational attributes, restrictions) are not part of this
index: they stay in memory as before, one entry per entity and alias.

## Reads and snapshots

A call that reads the index (RECALL and the navigation calls) reads the latest state: it
takes one read version `r` of each tree when it starts (the newest commit applied there)
and reads every index entry and every record it uses at `r`. Index entries and records
of a tree are written in the same commits, so at `r` they agree. "As of" questions
(`valid_at`, `known_at`) are answered from the times stored in the records and document
entries (claims keep every version as its own record), never by reading the trees at an
older version; there is no call that reads the index at a version older than its start.

### Valid time and transaction time

A claim has two times (the two axes of a bitemporal store: valid time, when a fact held in
the world, and transaction time, when the store recorded it; R. T. Snodgrass, *Developing
Time-Oriented Database Applications in SQL*, 1999, chapters 2 and 10; the application-time
and system-versioned tables of SQL:2011, ISO/IEC 9075-2). `valid_from` is the moment the
fact starts to hold (the caller's, or when it was told), `recorded_ts` the commit that
wrote it.

* **Timeline.** The claims of one entity's attribute that are neither disputed nor
  retracted form its timeline: each holds from its `valid_from` until the next claim's
  `valid_from` (until further notice when none follows); of two claims valid from the
  same moment the one recorded later holds. `valid_to` is that end as memory knows it now,
  `superseded_ts` the commit that set it (a claim that already has a successor when it is
  written is closed by its own commit). The claim with the latest `valid_from` is the only
  active one.
* **Writing.** A claim valid from `f` closes the claim that holds at `f` (its `valid_to`
  becomes `f`) and holds until the next claim's `valid_from`. Claims valid after `f` are not
  changed: a fact told late about the past never replaces the current one. A write with the
  same value as the claim that holds at `f` reinforces it; one from a source less trusted
  than that claim's is disputed (it holds nothing in the timeline).
* **`valid_at` v** (alone): the claims whose `[valid_from, valid_to)` holds `v`, episodes
  written at `v` or earlier.
* **`known_at` k**: only records with `recorded_ts <= k`, whoever wrote them; each claim's
  validity is the one the timeline of the claims recorded by `k` gives it (a claim closed
  after `k` was open at `k`). With `valid_at` v as well, the claims of that timeline that
  hold at `v`; without it, those that hold now.
* Retracted claims are hidden at every `known_at` (the retraction keeps no time).
* **Retraction.** The claim leaves the timeline, and in the same commit every claim it had
  ended holds again: until the next claim of the timeline, or until further notice (then it is
  the active claim) when none follows. A claim retracted by a release before 0.7.1 left the
  claims it had ended as they were; writing the value again makes it current.
* **Attributes with several values (cardinality `many`).** A tenant may declare an attribute
  `many` (the route `POST /v1/memory/attributes`, the tool `memory_attribute`; Datomic's
  `:db.cardinality/many`, docs.datomic.com, "Schema Reference", "Attribute Cardinality"; the
  properties of RDF and the statements of Wikidata are multi-valued the same way). The declaration is
  per attribute name (canonical) for the whole tenant, may be made at any time and is permanent:
  the values that hold when it is made stay, each as one of the set. For such an attribute the
  timeline above is per distinct value (compared as for reinforcement): a write of a value
  holds that value from its `valid_from` and never closes, supersedes or disputes a claim of
  another value; a write of a value that holds at `f` reinforces it. Retracting a claim removes
  that one value. The attribute's version counter is still one per attribute and scope (the
  number of decisions on it). A current read shows every value of every scope the reader sees
  (a more specific scope's values do not hide the others'); a read `as of` a transaction time
  closes a claim only by its own recorded closing, since claims of other values do not bound it.

Index keys keep a short history (section "Erasure"); the short watermark never passes a
read version in use: the writer moves it to the oldest read version of the calls still
running (the newest commit when none runs), so no running call loses a version it reads.
A transaction over memory records (agent state's optimistic transactions do not read the
index) gets the same rule if it ever reads index entries: its read version holds the
watermark back while it runs.

A test runs RECALL calls that hold their read version while other writers add, supersede
and erase records and compactions run with the short watermark advancing, and checks that
each call's answer is the one an index at its read version gives.

## Erasure

**Confirmation.** Subject erasure cannot be undone, so it needs a confirmation completed
outside the channel that asked for it. The first request (`POST /v1/admin/subjects/erase`,
the MCP tool `memory_erase_subject`) answers 202 / `input_required` with a URL-mode
elicitation and a sealed `request_state` (valid 15 minutes). The URL is
`<public_url>/v1/admin/confirmations/<nonce>` of the server that answered (`public_url` of
its configuration, by default its listen address). `GET` on it shows the waiting request
(tenant, `requested_by`, action, entity, purge, `expires_ms`, `confirmed`); `POST` confirms
it. Both need the admin scope of the same tenant; the principal that made the request
cannot confirm it (403): a second credential with the admin scope is the step-up. An
unknown, expired, used or other tenant's nonce is 404. The request is then repeated with
its `request_state` and runs once. A process that serves no confirmation route (in-process
use of the MCP core) gives `https://oliviadb.invalid/confirm/<nonce>`, which only its
embedding code can approve.

**Answer.** A subject the store holds nothing about is refused with 404 by the first request,
before a second administrator is asked to confirm. The erase answer (200) has, besides the
counts of what was deleted, `state_items_deleted` (the agent-state documents removed: those with
a top-level `subject` equal to the name, and the Mem0-compatible memories of that `user_id`) and
`not_reached`, the list of what the erasure did not and could not reach (episodes that only name
the person in their text when no personal-data detector found them, exports and backups already
taken, the audit log, the change stream, an index in an external vector store); a subject under
legal hold keeps its state documents and says so there. `finished_interrupted` is true when
the call also completed an earlier erasure of the subject that had not ended.

**Interrupted erasure.** An erasure is recorded durably before it deletes anything, as the
tenant and the subject's ids (no name), outside the tenants' keys; the record is removed when
the erasure is complete. Whoever opens the store to serve it completes every recorded erasure
first (a node that takes over as primary too). The record replicates and is in backups. A
version that does not know it ignores it.

The subject export
(`POST /v1/admin/subjects/export`) has `agent_state` and the same `not_reached`.

Subject erasure destroys the subject's key first, then deletes the subject's records and
every index entry of those records (by their document entries), in the same commits as the
records.

* **Vector entries** are sealed under the erased key: from the moment it is destroyed, no
  copy of them in any table, log or backup can be opened, as for the records' text.
* **Document entries and postings** hold no text. A posting shows that record `id`
  contained a term with token `tok`; a token can be tested against a guessed term only with
  the tenant's key, the same protection alias pseudonyms (`T / A / HMAC(name) / eid`) have.
  Destroying the tenant's key ends both. How long a deleted entry can still be found:
  * **Write-ahead log**: until the memtable holding the entry or its deletion is flushed;
    a flush removes the log files it covers.
  * **Live table files**: index entries keep no history. The tree's history window (the
    versions kept for "as of" reads of records) does not apply to keys whose second
    component starts with `Q`: a compaction drops every overwritten version of such a key,
    and a deleted one with its deletion marker when it writes the last level. A deleted
    index entry is therefore gone from the live files once each level that holds a version
    of it has been compacted once (at most one compaction per level of the tree, 7 by
    default), independent of the history window.
  * **On demand**: `oliviadb-server memory-index purge --dir <dir>` (and the admin call
    `POST /v1/admin/memory/index/purge`) flushes both trees and compacts them to the last
    level, after which no live file and no log of the store holds a deleted index entry.
    `POST /v1/admin/subjects/erase` with `"purge": true` runs it after the erasure.
  * **Backups** taken before the erasure keep the entries until the backup's own
    retention ends; they are never rewritten.
* **Memory**: cached items of the erased records are dropped before the erasure returns.

A model test checks the requirement: after random sequences of writes, deletions and
erasures, the trees hold no index entry of an erased or deleted record, no file holds a
readable vector of an erased record, and RECALL answers as the in-memory index answers.
A second test erases a subject, purges, and finds no `QD`, `QP`, `QN`, `QV`, `QM`, `QA`, `QT`
or `QY` key of an erased record in the bytes of any file of the store.

## Upgrade

A tree without a marker that holds memory records was written before this format. Opening
memory over it fails with

```
the recall index of <dir> is not on disk yet (store written before index format 1):
run `oliviadb-server memory-index build --dir <dir>` (resumable) and open again
```

The build tool indexes each tree in record-key order, in commits of at most 1024 records,
each commit also writing the marker with `state = building` and the cursor; run again
after an interruption it continues after the cursor. When a tree is done it writes the
marker `complete`. An empty tree (a new store) gets a `complete` marker at its first open.
Opening memory while any marker says `building` fails with the same error.

## Appendix A: stop words of `oliviadb-terms-v1`

a, an, the, and, or, of, to, in, on, at, for, with, is, are, was, were, be, been, it,
that, this, as, by, from, do, did, does, what, when, where, who, how, which, i, you, he,
she, they, we, my, your, his, her, their, our, me, him, them, have, has, had, not, but,
so, if, about, would, could, should, will, can, there, any, all, some
