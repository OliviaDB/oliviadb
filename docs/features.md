<!-- SPDX-License-Identifier: Apache-2.0 -->
# Features

This page is a tour of everything OliviaDB does, in one place. For each feature group it
says what the feature is, why you would use it, how it works, how to switch it on and off
(the exact configuration key, environment variable or flag), and, where a model is involved,
how to put your own in its place. Every group links to the page that has the details.

OliviaDB is **one engine**. Data is stored as trees (an *aggregate*: a customer, an order, a
policy, with its children right after it) and is **described either by a DBD/PSB** (an IMS
definition) **or by an OliviaDB schema** (the schema language, DDL). Every protocol below
reaches the same store, under the caller's access profile.

!!! note "Open core and Enterprise"
    Everything here is in the open core except where a heading says Enterprise: high
    availability, Fast Path and HALDB, and agent data access over IMS replicas
    ([what each edition has](enterprise.md#what-each-edition-has)).

## All features, and their switches

| Feature | Switch (on / off) | Details |
|---|---|---|
| Native binary protocol | `native_listen` (image: `OLIVIADB_NATIVE=1`) / leave out | [Protocols](#protocols) |
| MCP | on with the server (`POST /mcp`); stdio: `oliviadb-mcp`; data tools `mcp_data` (server or `api_keys[].mcp_data`) | [Agents](#agents-memory-state-and-mcp) |
| DL/I | the library (in process), or the `dli` section (server); field names from copybooks: `dli.mapping` | [DL/I](#dli) |
| Running COBOL DL/I programs: `oliviadb-cobc` (with `EXEC DLI`; `-x --psb` for an executable), `oliviadb-dlirun` (the PSB runner), COBOL Check, opensource COBOL 4J | the commands in the release archives; nothing to configure on the server | [DL/I](#dli) |
| Multi-segment mainframe files (Cobrix to Parquet) | `oliviadb bulk load --format parquet` | [DL/I](#dli) |
| SQL projection | the `sql` section; writes as DL/I calls: `"writes": true`; columns from the copybook: the server's `dli.mapping` | [SQL](#the-sql-projection) |
| HTTP and JSON | always on (`listen`) | [Protocols](#protocols) |
| Redis facade | `resp_listen` / leave out | [Protocols](#protocols) |
| Mem0-compatible routes | on with the HTTP API; no separate switch | [Protocols](#protocols) |
| Aggregates, indexes, partial indexes, as-of reads, change stream | the `schema` file; `async` on an index; `where` for a partial index | [Stored data](#stored-data-indexes-and-what-eventually-means) |
| Aggregate vector indexes (asynchronous) | `index ... vector on ... [using MODEL]`; `OLIVIADB_VECTOR_*` / remove from schema | [Search and models](#search-by-meaning-and-models) |
| Aggregate full-text indexes | `index ... text on ... [language en\|none]` / remove from schema | [Stored data](#stored-data-indexes-and-what-eventually-means) |
| Rules and lifetime in the schema: check rules, named conditions, acyclic references, expiry, read-only views | declarations in the `schema` file / remove them | [The schema language](schema-language.md#check-rules) |
| A node with chosen children at one version (`?fetch=`) | per request; no switch | [Network API](network-api.md#native-aggregates) |
| Layouts in the database | always on; registration `oliviadb_set_layout_registration` | [Layouts](#layouts-in-the-database) |
| Recall index (agent memory and state) | always on in agent memory and agent state; `recall_index_mb` | [Search and models](#search-by-meaning-and-models) |
| Built-in models | the `models` block (image: `OLIVIADB_MODELS`) / set keys to `false` or remove it | [Search and models](#search-by-meaning-and-models) |
| Models behind a service | `embedder` / `reranker` as objects with a `provider` | [Search and models](#search-by-meaning-and-models) |
| Access profiles, field masks (also on copybook fields of a DBD/PSB store), `pii masked`, tokens | `schema` file or view PSB (`SENFLD`, `MASK`); `environment` | [Access](#access-profiles-and-masking) |
| Proposals (propose and approve) | `proposals` (default `true`) / `"proposals": false`; `audit_proposal_text` | [Access](#access-profiles-and-masking) |
| Agent memory (two times, matching, erasure) | always on; `recall_index_mb`, `memory_matching` | [Agents](#agents-memory-state-and-mcp) |
| Agent state and cursors | always on (`state_*`, `/v1/state/...`) | [Agents](#agents-memory-state-and-mcp) |
| Transactions across records | `txn scope cross`; server `txn_limits`, `cross_txn` | [Transactions](#transactions-across-records) |
| High availability pair, streamed snapshots (Enterprise) | `oliviadb-ha-node` / run one `oliviadb-server` | [HA](#high-availability-enterprise) |
| Run on Kubernetes or OpenShift | the Helm chart `deploy/helm/oliviadb`; `image.variant` `debian`, `minimal` or `ubi`; `platform: openshift`, `route.enabled` | [Kubernetes and OpenShift](kubernetes.md) |
| Backup, audit log, change-stream sinks, console, metrics, ephemeral | `oliviadb backup`, `audit_log`, `audit_fail`, `cdc_sinks`, `/console`, `/metrics`, `ephemeral` | [Operating](#operating-a-server) |

How to read a switch: a **configuration key** is a member of the server's JSON
configuration file (`oliviadb-server --config FILE`); the **container image** builds that
file from environment variables ([The container image](docker.md)); a flag belongs to a
command. A key left out means the feature is off or at its default.

## Protocols

**What.** Seven ways in, one server, in four groups: the first choice, for IMS programs, for SQL
tools and any language, and the compatibility facades. **Why.** Each client uses the way that suits it, and
none of them bypasses the access profile.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/features-protocols.svg"

<figcaption>Seven protocols in four groups, from the first choice (olive) to the compatibility
facades (dashed). The groups are a recommendation, not steps; all seven end in one server and one
access profile.</figcaption>
</figure>

| Group | Protocol | For | Switch on | Switch off |
|---|---|---|---|---|
| First choice | **Native binary protocol** ([spec](spec/native-protocol.md)): length-prefixed frames on one TLS connection, rows decoded per field | services in Rust, Java, Node.js, Python (typed clients) | `"native_listen": "0.0.0.0:7655"`; a Unix socket: `"native_socket"`; plain text off loopback only with `"native_plaintext_remote": true`; limits `native_limits`; image `OLIVIADB_NATIVE=1` | leave `native_listen` out |
| First choice | **MCP** ([MCP server](mcp.md)): `POST /mcp`, or stdio | AI agents | always with the server; stdio: run `oliviadb-mcp` | do not give keys the `read` or `write` scope; data tools: `"mcp_data": false` |
| For IMS programs | **DL/I** ([quick start](dli-quickstart.md)): `CBLTDLI`, `AIBTDLI`, `PLITDLI`, `ASMTDLI` | IMS programs | in process: link `liboliviadb_dli`; through the server: a `dli` section, `OLIVIADB_DLI_SERVER` in the program | leave out the `dli` section |
| For SQL tools and any language | **SQL** ([SQL projection](sql.md)): PostgreSQL wire protocol | psql, JDBC, BI tools | an `sql` section with `listen` and `users`; image: on with the demo or custom SQL paths | leave out `sql` |
| For SQL tools and any language | **HTTP and JSON** ([network API](network-api.md)) | any language; scripts; browsers | always (`listen`, `tls`, `api_keys` or `jwt`) | not available; listen on `127.0.0.1` or publish no port |
| Compatibility facades | **Redis protocol** ([facades](facades.md)) | applications written for Redis | `"resp_listen": "0.0.0.0:6380"` | leave out |
| Compatibility facades | **Mem0-compatible routes** ([network API](network-api.md#mem0-compatible-api)) | agent frameworks written against Mem0 | on with the HTTP API; no separate switch | give the keys no `write` scope |

What to use when: [Protocols](protocols.md) compares them (what each reads, writes, latency,
default port). The native protocol read whole aggregates at the highest rate in the [measurements](performance.md); MCP is the agent's way;
DL/I keeps IMS programs unchanged; SQL and HTTP are for reports and other languages.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, look at my application (language, how it talks to its
    database today) and tell me which OliviaDB protocol to use for each of its parts: the
    native protocol for services, MCP for agents, DL/I for IMS programs, SQL for reports.
    Then show the server configuration keys that turn each one on and nothing else.
    ```

## Stored data, indexes, and what "eventually" means

**What.** An *aggregate* is stored as one ordered key range: the root and its children, each
child type with a code in the key. The schema (`schema` in the configuration, a `.olv` file)
declares the types, keys, `index` entries, references, `history` and `subject`. **Why.** One
read gives a whole customer; a transaction on it is serializable; any past state can be read
with `?as_of=<version-or-timestamp>` when the profile says `as_of allowed`. A change stream follows
every commit ([Concepts](concepts.md), [The schema language](schema-language.md)).

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/features-data.svg"

<figcaption>A commit holds the record and its synchronous indexes. An async index or aggregate
vector index is written afterwards from the change journal and reports how far it has got.</figcaption>
</figure>

### What is searchable when

| Written | Visible when | Waiting |
|---|---|---|
| a record, a node | in the commit that wrote it | none |
| an index without `async`, a `unique` index, a partial index (`where ...`) | in the same commit | none |
| a **full-text index** (`index ... text`) | brought up to the latest committed version from the change journal when a query arrives | none: a text search right after a write sees it ([Full-text search](full-text-search.md)) |
| the **recall index of agent memory and agent state**: words, entities, days and the **vector** of the text | in the same commit as the episode, fact or item: the vector is computed before the commit, and a model that fails refuses the write (503, retryable) and nothing is stored | none: a recall after `remember` has answered finds it |
| an `async` ordered index (`index ... async`) | after the server's maintenance pass (about every second) has applied the change journal | repeat the lookup until `pending` is `false`, or `applied_through` is at least the `version` your write answered |
| an **aggregate vector index** (`index ... vector`) | after the background worker embeds declared fields and commits the vectors with a checkpoint; writes never wait for the model or HNSW graph | pass the write's `version` as `min_version` with `wait_ms` (up to 5,000 ms; default 2,000 ms when `min_version` is set) or check `applied_through` ([Aggregate vector search](vector-search.md)) |
| a read on a follower or the standby | when that node holds the commit (`consistency follower max_lag 2s`) | for memory: `min_ts` (below) |
| a store written before the recall index existed, or with another embedder | after `oliviadb-server memory-index build` or `reindex` (the server refuses to start meanwhile) | stop the server, run it, start |

So **"eventually searchable" applies to `async` ordered indexes, aggregate vector indexes and
replicas, not to synchronous aggregate indexes or the recall index of agent memory and state**:
those are written with the record, so a read or recall made after the write's answer on the same
node includes it. To be sure on another node (a standby, a follower), pass the write's `wts` as
`min_ts` to `memory_recall`: a node that has not applied it yet answers `412 not-yet-visible`
(retry after a moment). For an `async` ordered aggregate index:

```text
GET /v1/lookup/order_by_status?key=OPEN
-> {"index": "order_by_status", "results": [...], "version": 4720,
    "async": true, "applied_through": 4711, "pending": true}
```

`applied_through` is the version the index has applied; `pending` is `true` while newer
changes wait. Repeat the lookup until `pending` is `false` when a program needs the index to
include its own write (or compare `applied_through` with the `version` the write answered). A `unique`
`async` index does not check uniqueness yet; use a synchronous `unique` index for that.

**Switch.** `async` is a word on the index declaration; leaving it out makes the index
synchronous (written in the transaction, a little slower writes, no lag). `listing index
[include (...)]` on a type keeps a ranged listing in one read and is always synchronous.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, make my order_by_status index synchronous or async
    deliberately: measure the write latency of 1000 inserts both ways, then write a test that
    inserts an order and waits until the lookup's pending is false before it asserts the
    order is found through the index.
    ```

## Search by meaning, and models

**What.** Two kinds of search by meaning share the server's embedder and reranker:

* **Agent memory and agent state** search five ways at once (entities, words, vectors, the
  conversation's recent episodes, one hop of related entities) and fit the best into a token
  budget; their vectors commit synchronously with the write.
* **Aggregate vector indexes** (`index ... vector on ...`) embed declared text fields of
  aggregate records asynchronously in a background worker and serve cosine nearest-neighbor
  search (HNSW for large sets, exact scan for small or restricted sets) over HTTP, the native
  protocol, MCP (`aggregate_vector_search`) and SQL (`SELECT vector_search(...)`).

**Why.** An agent asks "In which city is Caroline employed?" and finds "Caroline works at the
Lisbon office", and an application finds matching passages or product descriptions without
copying records into a separate vector database. Ordinary aggregate text search (`search ... by
text`) and [full-text indexes](full-text-search.md) use BM25 and need no model.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/features-models.svg"

<figcaption>The embedder turns text into vectors when it is written and when it is asked; the
reranker reorders the best candidates. Each is built in or a service you name.</figcaption>
</figure>

### Aggregate vector indexes (asynchronous)

An aggregate vector index keeps one vector per declared text field per record, committed alongside
a durable checkpoint by a background worker. Writes never block on the model or graph. Search
enforces the caller's access profile, row rules and field masks: hidden or masked fields never
affect scores, and `pii` fields are refused unless the index explicitly opts in (`field pii`).
Pass `min_version` and `wait_ms` to read your own write ([Aggregate vector
search](vector-search.md)).

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/aggregate-vectors.svg"

<figcaption>The background worker reads committed changes, embeds declared fields, and publishes
vectors with a checkpoint; each query checks the caller's profile before returning neighbors.</figcaption>
</figure>

| Switch | Effect |
|---|---|
| `index NAME vector on TYPE(FIELDS) [using MODEL]` | turns on an async vector index; `using lexical` keeps it independent of `models.embedder`; removing the line drops the index |
| `rerank: true`, `exact: true`, `ef_search` (per query) | rerank up to `max(80, limit)` candidates with the configured reranker; force an exact scan; set fixed HNSW search breadth (1–4096) |
| `OLIVIADB_VECTOR_M`, `OLIVIADB_VECTOR_EF_CONSTRUCTION`, `OLIVIADB_VECTOR_EF_SEARCH` | HNSW graph degree (4–64, default 32), build breadth (M–1024, default 128), and adaptive search ceiling (1–16384, default 8192) |
| `OLIVIADB_VECTOR_FALLBACK_ROWS`, `OLIVIADB_VECTOR_CACHE_MIB` | max indexed records for exact fallback on selective filters (default 250,000; `0` never scans), and total HNSW RAM allowance across vector indexes (default 3072 MiB; `0` disables HNSW) |

### The built-in models

Four small open models run on the CPU **inside the server process**; nothing is sent anywhere,
and they are off until you switch them on.

| Role | Model | Gives you |
|---|---|---|
| embedder | BAAI/bge-small-en-v1.5 (default) or sentence-transformers/all-MiniLM-L6-v2 | recall by meaning |
| reranker | cross-encoder/ms-marco-MiniLM-L6-v2 | the best 80 candidates read together with the question |
| guard | protectai/deberta-v3-base-prompt-injection-v2 | stored text with injection risk 0.5 or more is withheld from recall |
| masker | rules plus dslim/bert-base-NER | personal data for `pii masked`; people named in an episode found, so erasure reaches them |

Switch on:

```sh
tools/fetch-models.sh --server ./models        # once, with internet: pinned revisions, SHA-256 checked
```

```json
"models": {"dir": "models", "embedder": "bge-small-en-v1.5", "reranker": true, "guard": true, "masker": true}
```

then restart. In the image: mount the weights and set `OLIVIADB_MODELS=/models`
(`OLIVIADB_MODELS_EMBEDDER`, `OLIVIADB_MODELS_RERANKER`, `OLIVIADB_MODELS_GUARD`,
`OLIVIADB_MODELS_MASKER`: `0` switches one off). A server you build yourself needs
`--features oliviadb-server/models`; the stdio server takes `oliviadb-mcp --models`.

Switch off: set a model's key to `false` (the guard and reranker at any restart), or remove
the block. **A change of the embedder or masker needs a re-index**, with the server stopped:

```sh
oliviadb-server memory-index reindex --config server.json
```

It rebuilds the recall index from the stored episodes and facts; nothing is lost and an
interrupted run continues. The server refuses to start on an index written with another
embedder and prints this command.

### Your own models

Use a model behind a service when you need a larger or multilingual model, or a provider your
company approved. Any **OpenAI-compatible embeddings API** (OpenAI, Azure OpenAI, a LiteLLM
proxy in front of Amazon Bedrock or Vertex, Ollama, vLLM, text-embeddings-inference) can be the
embedder; any **Cohere-compatible rerank API** (Cohere, LiteLLM, Jina) the reranker:

```json
"models": {"guard": false, "masker": false,
  "embedder": {"provider": "openai", "url": "http://127.0.0.1:4000/v1/embeddings",
               "model": "titan-embed-v2", "dims": 1024, "api_key_env": "LITELLM_KEY"},
  "reranker": {"provider": "cohere", "url": "http://127.0.0.1:4000/v1/rerank",
               "model": "cohere-rerank", "api_key_env": "LITELLM_KEY"}}
```

Here a LiteLLM proxy serves Titan Text Embeddings V2 and Cohere Rerank 3.5 from Bedrock; the
AWS credentials stay with the proxy and OliviaDB holds only the proxy's key, read from the
variable named in `api_key_env` and never logged. For Ollama give a 768-dimension
`nomic-embed-text` embedder with no key and `"reranker": false`. Further keys: `batch`,
`timeout_ms` (default 10,000), `budget_ms` (default 20,000, shared across all retries and batches
of one call), `retries` (default 2), `concurrency` (default 4), `send_masked` (personal data is
masked before the text leaves the server), `insecure_http`, `ca_file`. Transient failures answer
`503` (retryable, nothing written); non-retryable `4xx` responses or dimension mismatches answer
`502 model-refused`; recall never falls back to another model. After changing provider, model or
`dims` run `memory-index reindex`. The image takes the whole block as JSON in
`OLIVIADB_MODELS_BLOCK`. The full walk-through, with a runnable proxy stand-in, is on
[Models](models.md#your-own-models-openai-compatible-litellm-bedrock). The guard and masker are
not configurable; library users of `oliviadb-memory` can plug in their own `Embedder`,
`Reranker`, `TextGuard` and masker.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, set up my OliviaDB server to use my company's LiteLLM
    proxy for embeddings and reranking (URL and model names below), keep the key in an
    environment variable, run memory-index reindex with the server stopped, and show with one
    remember and one recall that a question by meaning finds the episode.
    ```

## Access profiles and masking

**What.** A *profile* says what one service, agent or program may do: grants per path, which
fields it sees, which rows, how values are masked, how big a transaction may be. Everything not
granted is refused (403). **Why.** The same data serves a support screen, a KYC agent and an
auditor, each seeing only its part, whichever protocol it uses.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/features-access.svg"

<figcaption>The caller's key or token names its profile; the profile bounds every read and write,
and refusals go to the audit log.</figcaption>
</figure>

<!-- test: schema-features/shop.olv -->
```text
schema shop version 1

aggregate Customer {
  key id: string(12)
  subject id
  name:   string(80)  pii(name)
  tax_id: string(12)  pii(tax_id)
  region: string(4)
  balance: decimal(18,2)

  child Order [placed: timestamp desc, seq: int32] unique {
    status: string(8)
    total:  decimal(18,2)
    note:   text
  }
}

index order_by_status on Customer/Order(status, placed desc) async

profile teller for service "teller" {
  txn scope cross max 2 records on (Customer)
  rows Customer where region in ($user.regions)
  mask Customer.tax_id partial(4)
  get    Customer/{id}
  update Customer/{id} fields(balance)
  lookup order_by_status -> Customer
}

profile assistant for agent "assistant" {
  pii masked
  mask Customer.name token
  get  Customer/{id} except Customer/Order.note
  search Customer by text budget 2000 tokens
}
```

| What you write | Effect |
|---|---|
| `get`, `list`, `range`, `lookup`, `search`, `watch`, `insert`, `update`, `delete` + a path | the call is allowed on those paths, else 403; `propose` before a write: the principal proposes it for someone to approve |
| `fields(a, b)` / `except Type.field` | only these fields are shown (or changed) / these are taken out |
| `rows Type where field in (...)` | only matching records exist for the caller (404 otherwise); values may be `$user.attribute` from the key's `attrs` or the token's claims |
| `mask Type.field redact\|token\|partial(N)\|partial(N, fixed)` | hide the value / replace it with a keyed pseudonym (equal values give equal tokens, so joins still work; the key is derived per tenant from the master key) / show only the last N characters, the rest as one `*` each (the length of the value shows; `partial(N, fixed)` puts a fixed `***` before them instead, [schema language](schema-language.md)) |
| `pii masked [on Aggregate]` | every field tagged `pii(...)` is masked |
| `quota N calls/s`, `purpose "..."`, `consistency ...`, `as_of allowed` | rate limit (429), the reason written to the audit log, where reads may come from, reads of past versions |
| `mode observe` | refused calls pass and are recorded (staging only; a production server refuses to start with it) |

For data described by a DBD/PSB the same controls are the view PSB: `SENFLD` grants fields and
`MASK` masks one (`HOW=(PARTIAL,4)`), and with the server's `dli.mapping` both may name a field of the
copybook, so a card number reads `************2871` over HTTP, MCP, native and SQL while the DL/I
programs read the stored bytes ([CardDemo](carddemo-ims.md), [SQL](sql.md#columns-from-the-copybook)).
A key left out of `SENFLD` still stands in the node's path, as DL/I returns it in the key feedback area;
to withhold it, `MASK` it.

Masks hold on every path: search ranks masked text, SQL and MCP return masked values, the change
stream shows masked fields, and a change that only touched hidden fields is not reported.
`oliviadb schema check` and `oliviadb profile check` validate a file. A search grant uses a
BM25 scan; other grants that would scan a whole aggregate must say `scan`:

<!-- test: schema-features/01-check.sh -->
```sh
oliviadb schema lock shop.olv > /dev/null   # shop.lock: the field numbers, committed with shop.olv
oliviadb schema check shop.olv
oliviadb profile check shop.olv
```

<!-- test: schema-features/01-check.out -->
```text
shop.olv: ok, 1 aggregates, 1 indexes, 2 profiles
profile teller: txn scope cross on (Customer) max 2 records
ok   teller: get Customer/{id} -> key
ok   teller: update Customer/{id} fields(balance) -> key
ok   teller: lookup order_by_status -> Customer -> index order_by_status
ok   assistant: get Customer/{id} except Customer/Order.note -> key
ok   assistant: search Customer by text budget 2000 tokens -> BM25 scan (at most 100 000 nodes of the aggregate; 501 beyond)
5 paths, all with a cheap plan, a search grant or a declared scan
```

**Switch.** Profiles are enforced when the configuration has `"schema": "shop.olv"`; the key's
`scopes` (`read`, `write`, `admin`) and the profile `for service|agent|program "ID"`
select who is under which. `"environment": "production"` (default) gives a caller without a
profile no data; `"staging"` honours `mode observe` and lets callers without a profile through,
recording each call a profile would have refused. API keys are stored as SHA-256
(`oliviadb-server --hash-key`); `jwt` takes OAuth tokens (`tenant_claim`, `teams_claim`,
`attr_claims`). Write `attr_claims` as an object from JWT claim name to profile attribute
name, for example `"attr_claims": {"department": "branch"}` makes the string claim
`department` available to a row rule as `$user.branch`. A list or a non-string value
stops startup. An empty tenant claim is refused with 401; only an absent claim can use
`default_tenant`. `audit_log` writes each refusal and each several-record transaction as a
JSON line (`"audit_fail": "closed"` refuses requests while the log cannot be written; default
`"open"`). `"proposals": false` turns off the propose-and-approve routes and MCP proposal tools,
and `"audit_proposal_text": "redacted"` keeps proposal free text out of the audit log (default
`"full"`). Reference: [The schema language](schema-language.md#profiles), [Proposals](proposals.md).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, write an access profile for a support agent on my schema:
    it may read a customer's name, region and orders but not the tax id, only for its own
    region, with names tokenised and a quota of 100 calls a minute. Check it with
    oliviadb profile check, then call the API as that agent and show that the tax id and
    another region's customer are not there.
    ```

## Agents: memory, state and MCP

**What.** Three things an AI agent needs, served over MCP (and HTTP, and the native clients):

* **Memory**: episodes and facts. A fact holds from its `valid_from` until the next fact about
  the same attribute (valid time); every write answers its `wts` (transaction time). `valid_at`
  asks what held then; `known_at` asks what memory knew then, as it knew it. A new value
  **supersedes** the old one, which is kept.
* **Erasure of a person**: everything memory writes about a person is encrypted under that
  person's key. Erasing destroys the key first, so every copy in the log and the tables, and in backups made after
  the erasure, becomes unreadable (backups of the keys taken earlier still hold the key: expire them on
  your retention schedule), then deletes the records and index entries; `purge` compacts storage. Because it
  cannot be undone, the first request answers `202` with a link; another administrator confirms
  it at `/v1/admin/confirmations/<nonce>`, and the requester repeats the request.
* **State**: namespaced JSON documents with versions, optional TTL, compare-and-set,
  filters and ranked search (`state_put`, `state_append`, `state_update`, `state_get`,
  `state_get_many` (up to 100 keys in one call), `state_delete`, `state_list`, `state_namespaces`, `state_search`). Pages end with `next`; pass
  it back as `after` to read the next page with no depth bound; each item that stays in place is
  returned exactly once while others write.

**Why.** An agent that forgets, or that remembers the wrong value, or that cannot forget on
request, is a liability; and its checkpoints and chat history need a home that is as safe as
the rest of the data.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/features-agents.svg"

<figcaption>One MCP endpoint offers memory, state and data tools; the caller's profile decides
which tools exist for it and what each returns.</figcaption>
</figure>

### MCP data tools

On `oliviadb-server` an MCP session also reads and writes the server's data through
`aggregate_read`, `aggregate_lookup`, `aggregate_search`, `aggregate_txn` (data described by an
OliviaDB schema) and `dli_read` (data described by a DBD/PSB, under the caller's view PSB).
Each runs the network API route's handler, so rights, rows, fields, masks, `pii masked`,
as-of reads and quotas are exactly the API's. Not offered over MCP: the change stream, subject
erasure of aggregates, the admin layouts.

| Feature | Switch on | Switch off |
|---|---|---|
| MCP endpoint | `POST /mcp` with the server; stdio `oliviadb-mcp` | do not publish the port; keys without `read`/`write` offer no tools |
| Data tools | on while the server serves data (a `schema`, or a `dli` section) | `"mcp_data": false` (image: `OLIVIADB_MCP_DATA=0`), or per-key `"mcp_data": false` in `api_keys[]` |
| Proposals | on by default (`"proposals": true`) | `"proposals": false` (routes return 404; proposal tools hidden from MCP) |
| Memory visibility | `"visibility": "tenant"` on `memory_remember` / `memory_assert` | the default is private to the writer |
| Write-time entity matching and recall splitting | `memory_matching` (`match_threshold`, `dedupe_cos`, `identity_attrs`, `attribute_aliases`, `split_large`) | defaults apply (`match_threshold` 0.85, `split_large` true); `"split_large": false` disables splitting |
| Recall index cache | `recall_index_mb` (default 256) | not a switch: only speed |
| Models | [Search and models](#search-by-meaning-and-models) | remove the block: word hashing |

Reference and tool catalogue: [MCP server](mcp.md), [Agent memory](agent-memory.md),
[Agent memory internals](agent-memory-internals.md). Models for recall: [Search and
models](#search-by-meaning-and-models). Memory is private to its writer by default (it was the
whole tenant before 0.2.0).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, connect my agent to OliviaDB over MCP, remember a fact
    with a valid_from in the past, correct it, and show with valid_at and known_at what the
    agent believed on two dates. Then erase the person as a data protection officer and show
    that a second administrator must confirm it first.
    ```

## Transactions across records

**What.** By default a transaction writes inside **one aggregate record** (`txn scope
aggregate`). `txn scope cross` lets a profile write **several records** in one transaction:
all or none, serializable. A transfer between two customers is one transaction.
**Why.** Money and inventory move between records; an application should not need a saga.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/features-txn.svg"

<figcaption>Aggregate scope writes one record. Cross scope writes several, bounded by
<code>max N records</code> and the aggregates it names; the server can forbid it.</figcaption>
</figure>

| Where | Setting | Meaning |
|---|---|---|
| a profile | `txn scope cross [max N records] [on (A, B)]` | services may say it; agents only through `propose` |
| the server | `"txn_limits": {"default_records": 100, "max_records": 256, "max_bytes": 4194304}` | the cross-scope default without `max` (not written: 100, or the ceiling when that is smaller), the server's record ceiling, and the buffered write bytes per transaction. An explicit profile maximum above the ceiling prevents startup. Transactions over their record or byte limits fail with 413 `txn-too-large` |
| the server | `"cross_txn": false` | **kill switch**: the server refuses to start with a service or agent profile that says `txn scope cross` |
| the clients | `Db.txn` / `txn`; `POST /v1/txn`; MCP `aggregate_txn` | the same transaction |

A committed several-record transaction writes an audit entry and counts in the
`oliviadb_txn_*` metrics. `POST /v1/txn` also takes `put`, `delete` with `if_exists`, `as` (the new value of an added field, `$name` in a later path) and
`unchanged` with `since` (precondition, 412), `check` with `where` (a precondition on field values, 412) and `PATCH` with `add` is a relative update.
Details: [Network API](network-api.md#native-aggregates), [A banking application](guide-bank.md).
In the container image, set `OLIVIADB_CROSS_TXN=0` to disable cross-record transactions,
or set `OLIVIADB_TXN_DEFAULT_RECORDS`, `OLIVIADB_TXN_MAX_RECORDS` and
`OLIVIADB_TXN_MAX_BYTES` to change the bounds ([image variables](docker.md#every-variable)).

## The SQL projection

**What.** The store's data as SQL tables over the PostgreSQL wire protocol. **Why.** Reports
and BI tools read it with the tools they have, without a copy and without loading the
primary.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/features-sql.svg"

<figcaption>One projection, two kinds of described data: schemas are read only; data described by
a DBD/PSB can also be written as DL/I calls, beside the programs that use it.</figcaption>
</figure>

* **Data described by an OliviaDB schema**: each aggregate is a SQL schema, each node type a
  table with its ancestors' key parts and typed columns. Read only. Rights as on the network
  API (list or get grants, `fields`/`except`, rows, masks, erased subjects).
* **Data described by a DBD/PSB**: each segment is a table. Users carry a profile PSB. The
  statements read the databases of the `dli` section from the DL/I system the server holds for
  its programs, each statement at one committed version, never waiting for the programs' locks.
* **Columns from the copybook.** With the server's `dli.mapping`, a PSB user's tables have one
  column per elementary copybook field, typed by the PICTURE (a packed `S9(7)V99` reads `25000.00`),
  and `INSERT`/`UPDATE` encode with the same layout ([SQL: columns from the
  copybook](sql.md#columns-from-the-copybook)). Without a mapping the columns are the DBD's FIELD
  statements.
* **Writes as DL/I calls** (off by default; [details](sql.md#writes-as-dli-calls)): INSERT is ISRT, UPDATE is GHU and REPL, DELETE is
  GHU and DLET of the subtree, under the user's PSB, with program isolation. A statement, or
  `BEGIN ... COMMIT`, is one unit of work; `ROLLBACK` backs it out.

| Where | On | Off |
|---|---|---|
| `oliviadb-server` | `"sql": {"listen": "127.0.0.1:5433", "users": [...]}` | leave out `sql` |
| SQL writes | `"sql": {..., "writes": true}`; image `OLIVIADB_SQL_WRITES=1` | `"writes": false` (default): SQLSTATE 25006 |
| copybook columns | the server's `dli.mapping` (a file written by `oliviadb codegen java --emit-json`) | leave `mapping` out: the DBD's FIELD statements; `oliviadb-sql-server` has no mapping setting |
| a store no server holds | `oliviadb-sql-server --config sql.json` | stop the process |
| the image | on with the demo or custom SQL paths, port 5432 (`OLIVIADB_SQL_USER`, `OLIVIADB_SQL_PASSWORD`) | `OLIVIADB_SQL=0` |
| an HA pair (Enterprise) | `oliviadb-ha-node ... --sql sql.json` | leave out `--sql` |

Reference and the first session: [The SQL projection](sql.md).

## DL/I

**What.** IMS DL/I calls for programs written for IMS: COBOL, PL/I-style, C, Rust, Java,
Python, through `CBLTDLI`, `AIBTDLI`, `PLITDLI`, `ASMTDLI`. Databases described by a DBD, programs by a PSB: HDAM, HIDAM, HISAM, SHISAM,
HSAM, SHSAM, GSAM, secondary indexes, logical relationships. **Why.** Existing programs run
unchanged, then the same data is reached from the other protocols
([status code coverage](dli-coverage.md)).

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/features-dli.svg"

<figcaption>The library either opens the store itself, or, in client mode, sends each call to the
server over the native protocol.</figcaption>
</figure>

| Mode | How | Switch |
|---|---|---|
| **In process** | `liboliviadb_dli` opens the store itself: the fastest path, one process per store | the program uses `oliviadb_open(dir, sync)` |
| **Through the server** | the same library in client mode: many programs share the databases with program isolation | the server's `dli` section (`store`, `library`, `databases`, `runtime`, `views`, `randomizers`, `mapping`, `programs` with `unix`, `lock_timeout_s`, `grants`); the program sets `OLIVIADB_DLI_SERVER` (`host:port` or `unix:/path`), `OLIVIADB_DLI_KEY` or `OLIVIADB_DLI_KEY_FILE`, `OLIVIADB_DLI_CA_FILE`, `OLIVIADB_DLI_SERVER_NAME`, `OLIVIADB_DLI_STORE`; image: `OLIVIADB_DLI_STORE`, `OLIVIADB_DLI_LIBRARY`, `OLIVIADB_DLI_PROGRAMS` ...; `oliviadb serve` for a stand-alone server |
| **Read-ahead** | the server runs a program's next GN or GNP calls ahead and sends the results with the answer; another program never waits for a record read ahead beyond the first program's position | `OLIVIADB_DLI_READ_AHEAD` (the window follows the program, up to 1024; `0` off), `OLIVIADB_DLI_RECORD_PREFETCH=0` (the whole record after a GU off), `OLIVIADB_DLI_PATTERN=0` (call patterns off: a dossier of several segment types in one request once its shape is learned), or the connect options `read_ahead`, `record_prefetch`, `pattern` |
| **Group commit** | a sync point writes its unit of work to the log without syncing; one log sync makes every commit before it durable; a DL/I sync point returns, and its program-isolation locks go, only once its commit is durable. Native aggregates and agent state also group their syncs, and their readers and change streams do not see a commit until it is durable: while a write of the store is in flight, a read is at the newest version that a finished sync covers (or the version the oldest write in flight started from), so it reads the state before the writes in flight and never waits for them; the writer is told it succeeded only after it is durable, and reads its write after that. Agent memory (recall, facts, episodes) also groups its syncs, but its readers do not wait: a memory commit is visible to other readers as soon as it is appended, up to one group-commit interval (at most 2 ms of waiting, plus the log sync itself) before it is durable, and a crash in that window can lose a memory write that another reader has already seen, whose writer was never answered (`docs/limits.md`) | always on, in process and through the server; there is no switch |

### Running COBOL DL/I programs

| What | How | Switch |
|---|---|---|
| **PSB runner and `EXEC DLI`** | `oliviadb-dlirun` does what the IMS region controller does for a `DLI` or `BMP` step (opens the store, schedules the PSB, calls the GnuCOBOL module with its PCBs, commits at a normal end, backs out at an abnormal one); `oliviadb-cobc` is `cobc` with the translation of `EXEC DLI` commands built in, and with `-x --psb PSB` builds an executable that does the runner's work itself; `oliviadb-dlipp` only translates ([Run a DL/I program](dli-run.md)) | the commands of the release archives (`oliviadb-dlirun`: Linux glibc and macOS, needs GnuCOBOL's `libcob` 3.2 or later); `OLIVIADB_DLI_SERVER` for a server |
| **GnuCOBOL** | `CALL 'CBLTDLI'` is an entry point of `liboliviadb_dli`; three ways to resolve it ([GnuCOBOL and DL/I](dli-gnucobol.md)); worked example: [AWS CardDemo's IMS module](carddemo-ims.md) | no switch |
| **COBOL Check** | unit tests with the DL/I calls real: a store restored between test cases ([COBOL Check](cobol-check.md)) | a recipe in `samples/cobol-check` |
| **opensource COBOL 4J** | a Java class `CBLTDLI` of `oliviadb-dli` receives the calls of the JVM program ([COBOL 4J](cobol4j.md)) | built when you name `libcobj.jar` |
| **Cobrix** | multi-segment mainframe files read by Spark with the copybook, written as Parquet, loaded by `oliviadb bulk load` ([Cobrix](cobrix.md)) | not a server feature |
| **Field names from copybooks** | `oliviadb codegen java` reads the DBD, PSB and copybooks; the server's `dli.mapping` shows every copybook field over HTTP and native, and SENFLD and MASK of a view PSB name them ([Java records and the mapping](dli-codegen.md#the-server-shows-every-field)) | `mapping` in the `dli` section; leave it out for the DBD's fields |

Retrievals (GU, GN, GNP and their hold forms) run with the DL/I system shared rather than
under one lock, on a lock table sharded by record. Fast Path and HALDB are Enterprise. Details:
[DL/I quick start](dli-quickstart.md), [Embedding the DL/I layer](integration.md),
[Migrate from the mainframe](guide-mainframe.md).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, take my COBOL program that calls CBLTDLI and run it twice
    against the same DBD and PSB: in process, and through a server with
    OLIVIADB_DLI_SERVER. Compare the output and the time, then repeat with
    OLIVIADB_DLI_READ_AHEAD=0 and tell me what read-ahead gained.
    ```

## High availability (Enterprise)

**What.** Two data nodes hold the same data: the **primary** serves reads and writes and ships
every commit to the **standby**; a small **witness** decides who is primary. **Why.** The
standby takes over in about six seconds with every write the primary acknowledged, as long as the
disks [keep what they confirmed](ha.md#lost-log-end); reports can run on the standby.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/features-ha.svg"

<figcaption>Commits go from the primary to the standby over mutual TLS; the witness grants the
lease; a standby that fell behind is sent a snapshot while the primary goes on serving.</figcaption>
</figure>

* **Streaming snapshots.** A standby that was away longer than the primary keeps commits for (a
  restart, a long cut, a new standby) is sent every stored version of every key, streamed from
  the primary's disk in chunks of about 1 MiB. Memory stays bounded on both nodes (at most four
  chunks in flight); the standby switches to the new tree only when the last chunk is in.
  Until then durable writes are refused (503 `standby behind`, retryable).
* **Guarantees.** A write is answered only once the standby has it on disk; one not confirmed in
  time is `504 outcome-unknown`, never "done". A primary writes only while it holds the
  witness's lease; other principals never read a durable write that a failover could lose.

Switch on: run `oliviadb-ha-node --role data|witness --id ID --listen ADDR --peer ID=ADDR
--witness ID=ADDR --dir DIR --ca --cert --key --memory --master-key FILE --serve server.json
--peer-url URL [--sql sql.json] [--initial] [--timing SYNC,LEASE,FAIL,MARGIN]`. Off: run a single
`oliviadb-server`. Not built yet: a second standby, a forced promotion, certificate rotation
without a restart. [High availability](ha.md), [internals](ha-internals.md).

## Layouts in the database

**What.** A layout says which field sits at which offset and how it is encoded (code page,
packed decimal, binary). OliviaDB keeps the layouts of your data in a registry **inside the
database**, each with its source text (the COBOL copybook, the Java class, the schema
declaration), and every stored version of a record names its layout. **Why.** The change
stream, the JSON export and the SQL projection decode old and new versions correctly, and a
program can get a copybook for data it did not write.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/features-layouts.svg"

<figcaption>Programs, clients and the schema register layouts with their source text; the
registry keeps them in the store; the readers decode with them.</figcaption>
</figure>

| What | On | Off |
|---|---|---|
| the registry | always: part of every store | cannot be turned off |
| registration on a node | on | `oliviadb_set_layout_registration(sys, 0)` (C ABI); a standby refuses always |
| a call site's layout | the host calls `oliviadb_call_layout` before the call (ABI 16) | do not call it: the write records the program's binding |
| reading over the API | `GET /v1/admin/layouts`, the console's Layouts tab (admin scope) | keys without `admin`: 403 |
| reading a store | `oliviadb layouts list`, `show`, `copybook` | |

[Layouts](layouts.md), [Semantic catalog from COBOL](semantic-catalog.md).

## Operating a server

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/features-operate.svg"

<figcaption>Health and metrics out, audit and change sinks to files, backup while the server
writes, and a read-only console.</figcaption>
</figure>

| Feature | On | Off | Details |
|---|---|---|---|
| Health, metrics, type stats | `/healthz`, `/readyz`; `/metrics` and `/v1/admin/stats` need `admin`; `type_stats_interval_secs` (default 300) | `"type_stats_interval_secs": 0` turns periodic type counting off | [Operations](operations.md#monitor) |
| Audit log | `"audit_log": "audit.jsonl"`; `"audit_fail": "closed"` (fail closed on write error); `"audit_proposal_text": "redacted"` | leave out `audit_log`; defaults `"audit_fail": "open"`, `"audit_proposal_text": "full"` | [Operations](operations.md#the-audit-log) |
| Change stream | `GET /v1/changes` (JSON batches or SSE; native binary); file sink `"cdc_sinks": [{"tenant", "principal", "paths", "file", "from", "interval_ms"}]` | leave out the sink | [Network API](network-api.md#change-stream-cdc) |
| Backup | `oliviadb backup --server-dir DIR --out DIR`, `oliviadb restore --backup DIR --server-dir NEWDIR` while the server writes | | [Operations](operations.md#back-up-and-restore) |
| Kubernetes, OpenShift | the Helm chart (StatefulSet, volume on `/data`, probes, drain, optional Ingress or Route, NetworkPolicy); credentials by reference to Secrets | an install without a Secret waits and does not serve | [Kubernetes and OpenShift](kubernetes.md) |
| Integrity check | `oliviadb check`; `GET /v1/admin/check` | | [Operations](operations.md#integrity-check-oliviadb-check) |
| Console | `GET /console` (read-only; the key you type stays in the tab) | do not publish the port | [Container image](docker.md) |
| Memory, cache and limits | `http_limits`, `native_limits`, `watch_limits`, `stream_limits`, `change_interval_ms`, `txn_limits`, `memory_query`, `cache_mb`, `memtable_mb`, `recall_index_mb`, `shutdown_grace_ms`, `shutdown_linger_ms` | defaults apply when left out | [Limits](limits.md) |
| Format upgrades | `"upgrade_format": true` (or `--upgrade-format`), `upgrade_backup`, `upgrade_without_backup` | leave out (older directory format is refused untouched) | [Upgrading to 0.5.x](upgrade-0.5.md), [Upgrading to 0.6.0](upgrade-0.6.md) |
| Ephemeral test server | `"ephemeral": true` (or `--ephemeral`) with `"dir": ":memory:"` | omit for normal durable storage | [Testing](testing.md) |
| TLS, keys | `tls`, `api_keys`, `jwt`, `public_url` | plain text only on loopback | [Network API](network-api.md#turn-it-on-change-it-turn-it-off) |

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, list which of these OliviaDB features my server has
    turned on (native_listen, resp_listen, sql, dli, models, mcp_data, cross_txn, audit_log,
    cdc_sinks) from its configuration file, and for each one that is off tell me the key that
    would turn it on and what it exposes.
    ```

## Where to read next

[Get started](get-started.md) builds an application step by step. [Concepts](concepts.md)
explains aggregates and keys. [Limits](limits.md) lists what an application meets. [Status](status.md)
shows what works today by area and edition, the releases and what is not built yet.
