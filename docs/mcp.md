<!-- SPDX-License-Identifier: Apache-2.0 -->
# MCP server

The **Model Context Protocol** (MCP) is how AI agents and the apps that host them (coding
agents, desktop assistants, agent runtimes) call tools. OliviaDB speaks it: an agent connected
to OliviaDB gets tools to remember and recall ([Agent memory](agent-memory.md)), to navigate
memory by path, to watch for changes and, with an administrator's profile, to export or erase a
person. Nothing to write in the agent: the tools describe themselves.

## What it is for

* **A coding agent or desktop assistant with a long memory**: it remembers decisions and
  preferences across sessions and recalls them by question.
* **Agents in your services** that share one memory: each with its own key or OAuth token,
  each limited by its profiles.
* **Agents over the server's data**: on `oliviadb-server`, an agent reads (and, where its
  profile grants writes, changes) the data described by an OliviaDB schema (DDL) and reads the
  data described by a DBD/PSB, under its access profile or view PSB, exactly as the network
  API and the native protocol serve them to it ([Data of the server](#data-of-the-server)).
* **Agents over replicated IMS data** (Enterprise): the same tools read IMS databases replicated
  into OliviaDB through an agent PSB ([Agent data access](agent-data.md)).

## How it works

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/mcp.svg"

<figcaption>One agent on a machine uses the stdio server; agents over the network use
<code>POST /mcp</code> on <code>oliviadb-server</code>. The caller's profiles decide which tools it is
offered.</figcaption>
</figure>

Two servers offer the same tools:

* **`oliviadb-mcp`** runs beside one agent and talks over standard input and output. It opens a
  memory directory itself and serves one tenant and one principal, fixed when it starts.
* **`oliviadb-server`** serves MCP at `POST /mcp` (the Streamable HTTP transport) to many
  callers, each identified by its API key or OAuth token, beside the REST routes that do the
  same.

Tools are grouped by profile: `read` (recall, expand, path, agent state reads, and on
`oliviadb-server` the data reads `aggregate_read`, `aggregate_lookup`, `aggregate_search`,
`dli_read`), `memory` (remember, assert, feedback, retract, watch, agent state writes,
`aggregate_txn`) and `admin` (export, erase, purge, consolidate). A caller is offered, and may
call, only the tools of its profiles; what a data tool returns is then decided by the caller's
access profile or view PSB. The protocol revision is
**2026-07-28**.

## Start

**Over the network.** With the server of the [agent memory start](agent-memory.md#start-remember-recall-correct-ask-the-past-forget)
running, one MCP call is a JSON-RPC request with three headers the transport requires: the
protocol version, the method, and for `tools/call` the tool's name, each equal to the body:

<!-- test: guide-memory/09-mcp.sh -->
```sh
. ./memory.env
# mcp METHOD [TOOL] BODY: one MCP request over HTTP.
mcp() { curl -fsS -H "Authorization: Token $OLIVIADB_KEY" -H 'Content-Type: application/json' \
  -H 'MCP-Protocol-Version: 2026-07-28' -H "Mcp-Method: $1" ${3:+-H "Mcp-Name: $2"} \
  "$OLIVIADB_URL/mcp" -d "${3:-$2}"; }
META='"_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28"}'
# The tools this key may call.
mcp tools/list "{\"jsonrpc\": \"2.0\", \"id\": 1, \"method\": \"tools/list\", \"params\": {$META}}" \
  | python3 -c 'import json,sys; print(" ".join(t["name"] for t in json.load(sys.stdin)["result"]["tools"]))'
# Remember, then recall, as an agent would.
mcp tools/call memory_remember "{\"jsonrpc\": \"2.0\", \"id\": 2, \"method\": \"tools/call\", \"params\": {$META,
  \"name\": \"memory_remember\", \"arguments\": {\"step_id\": \"mcp-1\", \"thread\": \"mcp\",
  \"text\": \"Dee Park works at Acme.\", \"entities\": [\"Dee Park\"],
  \"facts\": [{\"entity\": \"Dee Park\", \"attr\": \"employer\", \"value\": \"Acme\"}]}}}" > /dev/null
mcp tools/call memory_recall "{\"jsonrpc\": \"2.0\", \"id\": 3, \"method\": \"tools/call\", \"params\": {$META,
  \"name\": \"memory_recall\", \"arguments\": {\"query\": \"Where does Dee Park work?\", \"budget\": 200}}}" \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)["result"]["content"][0]["text"])' | tee mcp.txt
grep -q 'Dee Park employer: Acme' mcp.txt
```

An MCP client does all of this for you: configure it with the URL `https://<server>/mcp` and the
header `Authorization: Token <key>` (or an OAuth bearer token), and it lists and calls the tools.
A request whose `Origin` header does not name the server is refused (403), so browsers on other
sites cannot reach it.

**On one machine.** A client that starts its MCP servers as processes runs `oliviadb-mcp`:

```text
oliviadb-mcp --dir DIR --tenant T --principal P [--teams a,b] [--profiles read,memory,admin] [--models] [--no-rerank]
```

| Flag | Means |
|---|---|
| `--dir` | the memory's directory (created when absent) |
| `--tenant`, `--principal` | whose memory this is and who writes |
| `--teams` | the principal's teams (for records visible to a team) |
| `--profiles` | the tool groups offered (`read`, `memory`, `admin`) |
| `--models`, `--no-rerank` | load the [built-in models](models.md) (a build with the `models` feature), without the reranker |

In a client's configuration that is a command and its arguments, for example
`{"command": "oliviadb-mcp", "args": ["--dir", "/home/me/.oliviadb-memory", "--tenant", "me",
"--principal", "me", "--profiles", "read,memory"]}`. One directory is opened by one process at
a time. Subject erasure needs a confirmation route the stdio server does not have: erase on
`oliviadb-server`.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, connect my agent to OliviaDB over MCP: add the server
    https://<host>/mcp with an API key that has the read and memory profiles, list its tools,
    then remember a decision of this session with memory_remember and check that a new session
    recalls it with memory_recall.
    ```

## Reference

### Catalogue


| profile | tool | annotations |
|---|---|---|
| read | `memory_recall` (context under a budget; returns a sealed pack handle and refs) | read-only, idempotent |
| read | `memory_expand` (one ref of a pack) | read-only |
| read | `oliviadb_path` (path language) | read-only |
| memory | `memory_remember` (episode + facts, idempotent per step) | not destructive, idempotent |
| memory | `memory_assert` (fact with evidence, expected_version; private unless `visibility` is `tenant`) | not destructive |
| memory | `memory_feedback` (used refs or answer, outcome) | not destructive |
| memory | `memory_retract` | destructive |
| memory | `watch_create` (returns a watch resource link) | not destructive |
| read | `state_get`, `state_list`, `state_namespaces`, `state_search` (agent state: one document; a namespace in key order; namespaces under a prefix; filter and ranked search; the three lists answer `next`, an opaque cursor, to pass back as `after`) | read-only, idempotent |
| memory | `state_put` (a JSON document under a namespace and key; TTL, `expected_version`, `index`, `vector`, `visibility`), `state_append` (a fresh key above every key of the namespace), `state_update` (operations applied atomically) | not destructive |
| memory | `state_delete` (one document, or every document under a namespace with `prefix`) | destructive |
| admin | `memory_export_subject` | read-only |
| admin | `memory_erase_subject` (needs out-of-band confirmation; `purge`: then the recall index's purge) | destructive |
| admin | `memory_index_purge` (flush and full compaction: no deleted recall-index entry left in live files) | not destructive |
| admin | `memory_consolidate` | not destructive |

`destructiveHint: false` is set explicitly on non-destructive writers (the protocol's
default is true). Resources: `oliviadb://<tenant>/ENTITY`, `…/ENTITY=<name>[/ATTR=<attr>][?history=true]`,
`…/PRINCIPAL=<id>[/THREAD=<t>]`, `…/watch/<id>` (templates listed); prompt `dossier`;
completion offers only catalogue names (path types), never values.

### Data of the server

For MCP over HTTP, a request with an `Origin` header must match the scheme, host and
port of the server's `public_url`. Set `public_url` to the browser-facing URL when using
a reverse proxy. Non-browser clients can omit `Origin`; authentication still applies.

On `oliviadb-server` an MCP session reads the server's data through tools named after the
network API's operations (`spec/oliviadb-api.openapi.json`: the arguments of a tool are the
route's path parameter and its query parameters or body). Each call runs the route's own
handler for the caller, so rights, `rows`, `fields(...)`, `except`, masks, `pii masked`,
consistency, as-of reads, quotas and observe mode are exactly those of the network API and the
native protocol, and the result (`structuredContent`, and the same JSON as text) is the route's
JSON answer.

| profile | tool | route | arguments |
|---|---|---|---|
| read | `aggregate_read` | `GET /v1/aggregates/{path}` | `path`, `as_of`, `limit`, `after`, `prefix`, `to`, `tree`, `each` |
| read | `aggregate_lookup` | `GET /v1/lookup/{index}` | `index`, `key`, `limit` |
| read | `aggregate_search` | `POST /v1/search/{aggregate}` | `aggregate`, `query`, `budget`, `limit` |
| memory | `aggregate_txn` | `POST /v1/txn` | `ops` (insert, update, put, delete, unchanged) |
| read | `dli_read` | `GET /v1/dli/{path}` | `path`, `tree`, `limit`, `after` |

* **What a session can read.** The aggregates of the server's `schema` (data described by an
  OliviaDB schema) under the caller's access profile: a path the profile does not grant, or an
  aggregate it names nothing of, is refused; nodes its `rows` exclude are not found (404). The
  DL/I databases of the `dli` section (data described by a DBD/PSB) under the caller's view
  PSB: only its sensitive segments and fields, its `ROWS`, its `MASK`s. A caller without a
  profile (or view PSB) reads nothing. Writes: `aggregate_txn` with the profile's `insert`,
  `update` and `delete` grants and its `txn scope`; `propose` grants are not writes; DL/I
  databases are read only.
* **Errors.** A refused or failed call is a tool error (`isError`) whose text is
  `<status> <kind>: <detail>` and whose `structuredContent` is the route's problem document
  (`status`, `type`, `detail`, `retryable`): 403 refused by the profile, 404 not found, 429
  quota used (retryable), 503 consistency the node cannot give (retryable), 400 an argument the
  tool does not have.
* **Turn it on and off.** On whenever the server serves data (a `schema` that declares
  aggregates, or a `dli` section); `"mcp_data": false` in the server's configuration keeps the
  data out of MCP sessions (they offer memory and agent state only) while the routes and the
  native protocol go on serving it. Per caller: the `read` profile (and `memory` for
  `aggregate_txn`) offers the tools; the access profile or view PSB decides what they return.
* **Not offered over MCP**: the change stream (`/v1/changes`, an event stream), the erasure of
  a data subject (`/v1/admin/aggregates/erase`) and the admin layouts.

Tests: `oliviadb-server/tests/mcp_data.rs` (the schema language's bank example and its
profiles: fields, rows, masks, tokens, `pii masked`, as-of reads, lookups, search, writes,
refusals, the quota, the switch) and `tests/dli.rs` (`dli_read` under view PSBs).

### Operational data (layer 1)

`Server::with_data(AgentView)` adds a system of record, read-only, through an agent view
(`oliviadb_memory::operational`): an `OperationalSource` (collections of hierarchical records:
types with parent, key field and typed fields; reads at a version; the changes it
applied) under one `Policy` per collection, the model memory uses: row predicates over the
fields of a node and its ancestors (`TYPE.FIELD`, user attributes substituted), visibility
of types (`TYPE`) and fields, masks, derived fields (shown only with their sources,
redacted when a source is masked), the personal-data class. Paths:
`CATALOG`, `<collection>`, `<collection>/<type>` (a listing, sealed `page` cursor),
`<collection>/<type>=<key>/...` (a node), `<type>[n]` for twins by position, `=~<name>` for
nodes whose key is hidden (raw hidden keys are refused as addresses); `?as_of=<source
time>`. Search (`data_recall`) runs over an index built only from what the view shows;
watches (`data_watch`) report a change only when what the agent sees changed; their
cursors are source positions (`OperationalSource::position`), equal on every copy of the
source. Tests:
`oliviadb-memory/tests/operational.rs`. Sources for particular systems of record, and the
compilation of their access definitions into these policies, are in the enterprise part.

### Watches and events

`watch_create` makes `oliviadb://<tenant>/watch/<id>` with a cursor at the current transaction
time; `subscriptions/listen` with that URI in `resourceSubscriptions` is acknowledged
(only watch URIs are honoured, the acknowledgement says so) and gets
`notifications/resources/updated` when memory about the watched entities changes; the
events are read from the resource (node ids and transaction times since the cursor).
`notifications/cancelled` for the listen request ends the stream with its result.

### Security

* The stdio server serves one tenant and principal fixed at launch; the profiles granted
  decide the tools listed and accepted. Over the network the same tools serve many
  principals with OAuth 2.1 tokens (scopes per profile, token exchange RFC 8693) or API
  keys: [`network-api.md`](network-api.md).
* Handles (`pk_…` context packs, `rs_…` request state) are XChaCha20-Poly1305 sealed with a
  per-process key, bound to the principal and an expiry; forged or foreign handles fail.
* Subject erasure: the first call returns `input_required` with a URL-mode elicitation and
  sealed request state; the retry succeeds only after the confirmation nonce was approved
  on the server side, never on the client's `accept` alone; each confirmation is single
  use. On `oliviadb-server` the URL is its own route
  `<public_url>/v1/admin/confirmations/<nonce>`, confirmed (POST) by another principal with
  the admin profile; embedding code approves with `Core::approve` (spec `memory-index.md`,
  "Erasure").
* All data results are `cacheScope: private`; discovery is public.
* Agent policies (`Server::with_policy`): recall, path navigation and expansion are
  filtered (row predicates, attribute visibility) and masked (values, personal-data
  class) by the same policy.
* Untrusted episode text flagged by the injection guard is withheld from recall and from
  path reads, shown only through `memory_expand` with a warning.

### Conformance

`oliviadb-mcp/tests/conformance.rs` validates every message of a scripted session (35
messages: every tool, resources, prompts, completion, listen/updated/cancel, errors
-32022/-32602/-32601) and the specification's own example requests (10 replayed) against
the JSON Schema of revision 2026-07-28 (`tools/fetch-mcp-spec.sh`, pinned commit and
checksum), plus a check that the validator rejects a malformed result.

### HTTP transport

`oliviadb-server` (and `oliviadb-agent-server`) serve the Streamable HTTP transport of the same
revision at `POST /mcp`, behind the network API's authentication (API keys or OAuth
bearer tokens: the caller's identity and profiles, as for the REST routes). The
revision has no sessions: every request is a session of the caller over the shared core,
answered with one JSON object. The transport's rules are enforced: `MCP-Protocol-Version`
and `Mcp-Method` on every request and `Mcp-Name` on `tools/call`, `resources/read` and
`prompts/get`, each equal to the body (the `=?base64?...?=` form decoded), else 400 with
`HeaderMismatch` (-32020); another version 400 (-32022, listing the supported one); an
unknown method 404 (-32601); a notification 202; GET and DELETE 405; an `Origin` that does
not name the server 403. `subscriptions/listen` is not served over HTTP (watches have
their server-sent events at `/v1/watches/{id}/events`). Test:
`oliviadb-server/tests/mcp_http.rs` (results equal the stdio server's for the same identity).

Not built: OAuth on stdio, tasks extension, `oliviadb_translate`, per-tool output
schemas beyond `memory_recall`, pagination (lists are small), the server's data on the stdio
server (`oliviadb-mcp` opens a memory directory only).
