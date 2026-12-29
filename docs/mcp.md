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
  each limited by its key scopes.
* **Agents over the server's data**: on `oliviadb-server`, an agent reads (and, where its
  profile grants writes, changes) the data described by an OliviaDB schema (DDL) and reads the
  data described by a DBD/PSB, under its access profile or view PSB, exactly as the network
  API and the native protocol serve them to it ([Data of the server](#data-of-the-server)).
* **Agents over IMS data**: `dli_read` reads the DL/I databases the server serves under the caller's view
  PSB (open core); search, watches and catalog navigation over a replica of IMS databases are Enterprise
  ([Agent data access](agent-data.md#open-core-and-enterprise)).

## How it works

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/mcp.svg"

<figcaption>One agent on a machine uses the stdio server; agents over the network use
<code>POST /mcp</code> on <code>oliviadb-server</code>. The caller's key scopes decide which tools it is
offered.</figcaption>
</figure>

Two servers speak MCP, and they do **not** offer the same tools:

* **`oliviadb-mcp`** runs beside one agent and talks over standard input and output. It opens a
  memory directory itself and serves one tenant and one principal, fixed when it starts. It is
  a separate embedded memory store, not a client of a server. Its key scopes (`--scopes`, formerly `--profiles`, default
  `read`; an unknown name is refused) select **14** tools with `read`, **29** with `read,write`
  and **34** with `read,write,admin`: the `memory_*` tools, `swarm_*` and `state_*`. It has no
  `aggregate_*`, `dli_read`, `data_*`, `proposal_*`, `memory_query`, `memory_erase_subject`
  (subject erasure needs the HTTP confirmation route of `oliviadb-server`) or `admin_*` tools.
  `--scopes memory_audit` is refused on stdio with a message pointing to `oliviadb-server`,
  where the operator audit view routes live.
* **`oliviadb-server`** serves MCP at `POST /mcp` (the Streamable HTTP transport) to many
  callers, each identified by its API key or OAuth token, beside the REST routes that do the
  same. The key scopes of the caller select from **60** tools in all (the [table of all tools](#all-tools) lists them; which of them a server offers depends on what it serves): those of the
  stdio server (with `memory_query`; `data_recall` and `data_watch` only where the server serves
  an agent view of a replica (Enterprise), and `dli_read` where it serves DL/I data) plus the data tools `aggregate_*`,
  `dli_read` (`read`; `aggregate_txn` needs `write`), the `proposal_*` tools (`read` lists and
  gets, `write` submits, withdraws, approves and rejects, each as the caller's grants allow) and
  the `admin_*` tools (`admin`).

Tools are grouped by key scope: `read` (recall, expand, path, agent state reads, and on
`oliviadb-server` the data reads `aggregate_read`, `aggregate_lookup`, `aggregate_find`, `aggregate_search`,
`dli_read`), `write` (remember, assert, feedback, retract, watch, agent state writes,
`aggregate_txn`) and `admin` (export, erase, purge, consolidate). A caller is offered, and may
call, only the tools of its key scopes; what a data tool returns is then decided by the caller's
access profile or view PSB. The protocol revision is
**2026-07-28**; clients of the revisions **2025-06-18** and **2025-11-25** are served too
([below](#clients-of-earlier-revisions)).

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

Try state, path navigation, a watch and an operator tool. This example uses the
`read` and `write` key of [the HTTP examples](http-examples.md#agent-memory) and
the fact about Ann stored there. Set `OLIVIADB_ADMIN_KEY` to a separate key with the
`admin` scope for index maintenance. The purge compacts live memory files; run it
here on the test server, not routinely on a busy server.

<!-- test: http/09-mcp-families.sh -->
```sh
call_tool() {
  curl -fsS "$OLIVIADB_URL/mcp" \
    -H "Authorization: Token $1" -H 'Content-Type: application/json' \
    -H 'MCP-Protocol-Version: 2026-07-28' -H 'Mcp-Method: tools/call' -H "Mcp-Name: $2" \
    -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{
         \"_meta\":{\"io.modelcontextprotocol/protocolVersion\":\"2026-07-28\"},
         \"name\":\"$2\",\"arguments\":$3}}"
}
call_tool "$OLIVIADB_KEY" state_put '{"namespace":["demo"],"key":"cursor","value":{"step":2}}' \
  | python3 -c 'import json,sys; assert json.load(sys.stdin)["result"]["structuredContent"]["version"]'
call_tool "$OLIVIADB_KEY" state_get '{"namespace":["demo"],"key":"cursor"}' \
  | python3 -c 'import json,sys; assert json.load(sys.stdin)["result"]["structuredContent"]["value"] == {"step":2}'
call_tool "$OLIVIADB_KEY" oliviadb_path '{"path":"ENTITY=Ann"}' \
  | python3 -c 'import json,sys; assert "Acme" in json.dumps(json.load(sys.stdin)["result"]["structuredContent"])'
call_tool "$OLIVIADB_KEY" watch_create '{"entities":["Ann"]}' \
  | python3 -c 'import json,sys; assert "/watch/" in json.load(sys.stdin)["result"]["structuredContent"]["uri"]'
call_tool "$OLIVIADB_ADMIN_KEY" memory_index_purge '{}' \
  | python3 -c 'import json,sys; assert json.load(sys.stdin)["result"]["structuredContent"]["purged"] is True'
```

An MCP client does all of this for you: configure it with the URL `https://<server>/mcp` and the
header `Authorization: Token <key>` (or an OAuth bearer token), and it lists and calls the tools.
A request whose `Origin` header does not name the server is refused (403), so browsers on other
sites cannot reach it.

**On one machine.** A client that starts its MCP servers as processes runs `oliviadb-mcp`. It is in
every release archive beside `oliviadb-server` (built without the [built-in models](models.md):
`--models` there answers that the build has no `models` feature), and in the container image
(with them, at `/usr/local/bin/oliviadb-mcp`; the weights are mounted as for the server).
From source: `cargo build --release -p oliviadb-mcp` (add `--features models` for `--models`).

```text
oliviadb-mcp --dir DIR --tenant T --principal P [--teams a,b] [--scopes read,write,admin,memory_audit] [--tools memory,memory-core,state,swarm] [--models] [--no-rerank]
```

`oliviadb-mcp --help` prints this usage and `--version` the version. A missing `--dir`, `--tenant` or `--principal`, or a `--scopes` name that is none of the four, is a usage error (exit 2) that names it.
A data directory or key file that cannot be opened is one line, `oliviadb-mcp: cannot open DIR: ...`,
and exit 1. A new data directory is created for its user alone (0700).

| Flag | Means |
|---|---|
| `--dir` | the memory's directory (created when absent) |
| `--tenant`, `--principal` | whose memory this is and who writes |
| `--teams` | the principal's teams (for records visible to a team) |
| `--scopes` (alias `--profiles`) | what the session may do (`read`, `write`, `admin`) |
| `--tools` | the [tool groups](#tool-groups) offered; all without it |
| `--models`, `--no-rerank` | load the [built-in models](models.md) (a build with the `models` feature), without the reranker |

In a client's configuration that is a command and its arguments, for example
`{"command": "oliviadb-mcp", "args": ["--dir", "/home/me/.oliviadb-memory", "--tenant", "me",
"--principal", "me", "--scopes", "read,write"]}`. One directory is opened by one process at
a time. Subject erasure needs a confirmation route the stdio server does not have: erase on
`oliviadb-server`.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, connect my agent to OliviaDB over MCP: add the server
    https://<host>/mcp with an API key that has the read and write scopes, list its tools,
    then remember a decision of this session with memory_remember and check that a new session
    recalls it with memory_recall.
    ```

### Clients of earlier revisions

Most MCP hosts in use speak **2025-06-18** or **2025-11-25**: a handshake (`initialize`, then
`notifications/initialized`) and a protocol version in the `MCP-Protocol-Version` header, not in
every request's `_meta`. `POST /mcp` and the stdio server serve them next to 2026-07-28, through
an adapter in front of the same server (`oliviadb_mcp::Server::handle_legacy`); the tools, their
arguments, rights and results are the same.

* `initialize` is answered with the version the client asked for when it is one of the two, else
  with `2025-11-25` (the specification: "the server MUST respond with another protocol version it
  supports"; a client that cannot use it disconnects). The result has `protocolVersion`,
  `capabilities`, `serverInfo` and `instructions`. Over HTTP it needs no version header; a request
  with the header of 2026-07-28 and the method `initialize` is still "Method not found".
* After it, every request carries `MCP-Protocol-Version: 2025-06-18` (or `2025-11-25`). No
  `Mcp-Method`, `Mcp-Name` or `_meta` version is needed (they are not part of those revisions).
  Any other version in the header is 400 (-32022 with the supported versions); a missing one is
  400 (-32020).
* **No session ids.** The specification lets a server assign `Mcp-Session-Id` ("MAY"); this one
  does not: every request is a session of the authenticated caller, so there is nothing to expire
  and a client that was given no id sends none. GET and DELETE on the endpoint are 405 (the
  specification allows it when the server offers no stream); a notification is 202.
* Results carry what those revisions define: `resultType`, `ttlMs` and `cacheScope` are
  left out. `server/discover` and `subscriptions/listen` do not exist there (-32601); watches are
  read with `resources/read` as over HTTP in 2026-07-28.
* A multi round-trip request (`resultType: input_required`) does not exist before 2026-07-28,
  and a client of those revisions may not offer elicitation. `memory_erase_subject`, which needs
  another admin's confirmation, is carried by its arguments instead, as the REST route is
  (202 and a `request_state`): the first call erases nothing and answers a normal result whose
  `structuredContent` is `{"status": "confirmation_required", "request_state": "...",
  "confirm_with": "<URL>", "message": "..."}`. Another principal with the admin scope confirms
  at `confirm_with` (`GET /v1/admin/confirmations/<id>`, as for REST); then the same call with the
  same `entity`, `request_state` and `confirm: true` erases (once: a repeat is a tool error, and so
  is a call before the confirmation or with `request_state` but without `confirm: true`). Any
  other tool that needs a round trip answers a tool error that says so.

Sources: modelcontextprotocol.io/specification/2025-06-18 and /2025-11-25, `basic/lifecycle`
(Initialization, Version Negotiation) and `basic/transports` (Streamable HTTP: Sending
Messages to the Server, Session Management, Protocol Version Header). Test:
`oliviadb-server/tests/mcp_earlier_revisions.rs` (a client of each revision: initialize,
initialized, ping, tools/list, tools/call, the headers), the example below, and
`oliviadb-mcp/tests/memory_tools.rs` (stdio).

<!-- test: guide-memory/09-mcp2-earlier.sh -->
```sh
. ./memory.env
# A client of revision 2025-06-18: the handshake, then the version in a header.
mcp18() { curl -fsS -H "Authorization: Token $OLIVIADB_KEY" -H 'Content-Type: application/json' \
  ${2:+-H 'MCP-Protocol-Version: 2025-06-18'} "$OLIVIADB_URL/mcp" -d "$1"; }
mcp18 '{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18",
  "capabilities": {}, "clientInfo": {"name": "demo", "version": "1"}}}' \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)["result"]["protocolVersion"])' | tee version.txt
grep -qx 2025-06-18 version.txt
mcp18 '{"jsonrpc": "2.0", "method": "notifications/initialized"}' v
mcp18 '{"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "memory_recall",
  "arguments": {"query": "Where does Dee Park work?", "budget": 200}}}' v \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)["result"]["content"][0]["text"])' | grep 'Dee Park employer: Acme'
```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, connect my MCP host (it speaks revision 2025-06-18) to
    https://<host>/mcp with an API key that has the read and write scopes: run initialize,
    send notifications/initialized, list the tools and call memory_recall, and tell me which
    protocol version the server answered with.
    ```

There is no switch: the earlier revisions are always served. A server that must refuse them
puts a proxy rule on the `MCP-Protocol-Version` header and on `initialize` bodies in front of
`/mcp`.

## When the agent looks at memory

An agent does not use memory unless it is told what is there. The server's `instructions` (sent
at discovery) and the description of `memory_recall` say when to look: when an earlier decision,
preference or result could change the answer. A task that stands on its own needs no lookup, and
feedback on a pack is optional. `memory_search` and `memory_read` are described as the way to
the exact words of a past episode. A client that shows only tool descriptions to its model, or
that drops the server's instructions, can say the same in its own system prompt: *When an earlier
decision could change the answer, call `memory_recall` with the task, and `memory_search` for
exact details; remember decisions with `memory_remember`.* An agent that must look at the start of
every task is told so in that prompt. The three retrieval tools are in the `read` scope: leave
`read` out of a key and the agent has no memory to look at.

A caller reads only what concerns its tools: a sentence of a description or of the instructions
that names a tool the caller is not offered is left out. `memory_watch` needs both `write` and
`read`, and is listed for a caller with both.

## Tool groups

An agent that needs a few operations can be given only those: every tool in the list costs
context and is one more to tell apart. The setting is `mcp_tools` in the server's
configuration (for `POST /mcp`) and `--tools` of `oliviadb-mcp`. Without it all groups are
offered.

```json
{"mcp_tools": ["memory-core", "state"]}
```

```text
oliviadb-mcp --dir DIR --tenant T --principal P --scopes read,write --tools memory-core,state
```

| group | tools |
|---|---|
| `memory` | all `memory_*` tools |
| `memory-core` | `memory_recall`, `memory_search`, `memory_read`, `memory_browse`, `memory_expand`, `memory_remember`, `memory_assert` |
| `state` | all `state_*` tools |
| `swarm` | `swarm_claim`, `swarm_heartbeat`, `swarm_release` |

A group only narrows what the scopes give: `--scopes read --tools memory-core` offers no
writing tool. A tool that is left out is not listed, cannot be called (under an old name
either) and is named by no description or instruction. An unknown group name and an empty
list stop the start. The data tools are not governed by it (`mcp_data` is their switch,
[Data of the server](#data-of-the-server)), and the REST routes, the native protocol and the
OpenAPI document are the same with and without it.

## Reference

### Catalogue


| scope | tool | annotations |
|---|---|---|
| read | `memory_recall` (context under a budget; returns a sealed pack handle and refs) | read-only, idempotent |
| read | `memory_search` (ranked snippets of your episodes and facts with ids, thread and time; filters thread, time range, entity) | read-only, idempotent |
| read | `memory_read` (episodes of a thread verbatim: around an episode id, or a time range; paged, within a token budget) | read-only, idempotent |
| read | `memory_query` (read-only SQL over `memory.episodes` and `memory.facts`; offered where the server has the SQL engine, which `oliviadb-server` has) | read-only, idempotent |
| read | `memory_expand` (one ref of a pack) | read-only |
| read | `memory_browse` (path language) | read-only |
| write | `memory_remember` (episode + facts, idempotent per step) | not destructive, idempotent |
| write | `memory_assert` (fact with evidence, expected_version; private unless `visibility` is `team:<name>`, a team of the caller, or `tenant`) | not destructive |
| write | `memory_feedback` (used refs or answer, outcome; counts once per pack, unless every ref was from elsewhere) | not destructive |
| write | `memory_attribute` (declare an attribute `many`, which needs the admin scope; read its cardinality) | not destructive, idempotent |
| write | `memory_retract` | destructive |
| write | `memory_episode_retract` (one of your episodes: kept for audit, never recalled; admins: any visible tenant episode) | destructive |
| read | `memory_list_facts`, `memory_list_episodes` (your own records, paged, filtered) | read-only, idempotent |
| read | `memory_export` (your own facts and episodes as JSON lines, paged) | read-only, idempotent |
| write | `memory_watch` (returns a watch resource link; optional `expires_ms`; needs `read` too) | not destructive |
| write | `memory_watch_delete` (a watch of yours, by URI) | destructive |
| read | `memory_watch_list` (your watches, with the time left) | read-only, idempotent |
| read | `state_get`, `state_get_many` (up to 100 keys of one namespace in one call: one entry per key in the order asked, null where there is none; each read on its own, not one snapshot; a value is shown with its own version in `state_get`, `state_list` and `state_search`, also while another write to the key is in flight, so two compare-and-set writers that read together cannot both win), `state_list`, `state_namespaces`, `state_search` (agent state: one document; a namespace in key order; namespaces under a prefix; filter and ranked search; the three lists answer `next`, an opaque cursor, to pass back as `after`) | read-only, idempotent |
| write | `swarm_claim`, `swarm_heartbeat`, `swarm_release` (task claims of a swarm: one lease holder per task, an epoch that grows at each new holder, [docs/agent-memory.md](agent-memory.md#task-claims)), `state_append` (a fresh key above every key of the namespace) | not destructive |
| write | `state_put` (a JSON document under a namespace and key; TTL, `expected_revision`, `index`, `vector`, `visibility`), `state_update` (operations applied atomically) | destructive |
| write | `state_delete` (one document; every document of exactly one namespace, in one write, with `all`; or every document under a namespace with `prefix`; `visibility` limits the delete of one document to the private or the tenant one, [State](#state-delete-one)) | destructive |
| admin | `memory_export_subject` | read-only |
| admin | `memory_erase_subject` (needs out-of-band confirmation; `purge`: then the recall index's purge) | destructive |
| admin | `memory_add_alias` (`entity`, `alias`: another name of an entity; an alias that names another entity is refused) | not destructive, idempotent |
| admin | `memory_remove_alias` (`entity`, `alias`: take a name off an entity; the claims written under it move to the entity of that name) | destructive |
| admin | `memory_index_purge` (flush and full compaction: no deleted recall-index entry left in live files) | not destructive |
| admin | `memory_consolidate` | destructive |

`ttl_ms` of `state_put` and `state_append` is 1 to 3153600000000 (100 years); a larger value is
refused and nothing is written. Leave it out for a document that should not expire.

`destructiveHint: false` is set explicitly on non-destructive writers (the protocol's
default is true). State tools apply the same [agent-state masks](agent-memory.md#agent-state)
as the HTTP routes, in both text and structured results. Resources: `oliviadb://<tenant>/ENTITY`, `…/ENTITY=<name>[/ATTR=<attr>][?history=true]`,
`…/PRINCIPAL=<id>[/THREAD=<t>]`, `…/watch/<id>` (templates listed); prompt `dossier`;
completion offers only catalogue names (path types), never values.

### All tools

Generated from the tool definitions of the code, so that this table cannot drift (the test
`mcp::tests::tool_table_in_docs` of `oliviadb-server` fails when it does). Which of them a
key is offered depends on its key scopes and on the server: `memory_query` needs the SQL engine;
`dli_read` needs DL/I data (a `dli` section); `data_recall` and `data_watch` need an agent view of an IMS replica (Enterprise, `oliviadb-agent-server`);
`aggregate_vector_search` needs a vector index; `admin_type_stats` needs a schema;
`proposal_*` need access profiles with `propose` grants (or `approve proposals of`);
`profile_hot` needs the hot-key profile switched on; the `admin_*` tools need the `admin`
scope (the bulk tools also `read` or `write`). The `admin_*` tools:
`admin_reorg_start` and `admin_reorg_status` run and watch an online reorganization,
`admin_type_stats` reads record and index counts and sizes per type (`refresh` takes a new
sample), `admin_bulk_export` pages a type at a fixed version, `admin_bulk_load_status` and
`admin_bulk_load_batch` load records in checkpointed batches (the next offset of a job is read
with the same input hash).

<!-- tool-table:begin (generated by the test mcp::tests::tool_table_in_docs; OLIVIADB_BLESS_DOCS=1 rewrites it) -->

60 tools in all (an asterisk marks a required argument):

| tool | profile | arguments | annotations |
|---|---|---|---|
| `admin_bulk_export` | admin | `after`, `as_of`, `kind*`, `limit`, `path*` | read-only, idempotent |
| `admin_bulk_load_batch` | admin | `job*`, `kind*`, `offset*`, `records*`[`fields*, path*`], `source*`, `sync` | destructive |
| `admin_bulk_load_status` | admin | `job*`, `kind*`, `source*` | read-only, idempotent |
| `admin_index_advice` | admin | `after`, `limit`, `path*`, `tree` | read-only, idempotent |
| `admin_reorg_start` | admin |  | not destructive |
| `admin_reorg_status` | admin | `id` | read-only, idempotent |
| `admin_type_stats` | admin | `refresh` | read-only, idempotent |
| `aggregate_batch_get` | read | `as_of`, `each`, `explain`, `include`, `paths*`, `profile`, `tree` | read-only, idempotent |
| `aggregate_find` | read | `after`, `as_of`, `by*`, `count`, `explain`, `from`, `include`, `key*`, `limit`, `prefix`, `profile`, `to`, `type*` | read-only, idempotent |
| `aggregate_lookup` | read | `after`, `as_of`, `count`, `explain`, `from`, `include`, `index*`, `key`, `limit`, `prefix`, `profile`, `to` | read-only, idempotent |
| `aggregate_read` | read | `after`, `aggregate`, `as_of`, `count`, `each`, `explain`, `fetch`, `from`, `group_by`, `include`, `limit`, `order`, `path*`, `prefix`, `profile`, `to`, `tree`, `where` | read-only, idempotent |
| `aggregate_search` | read | `aggregate*`, `budget`, `explain`, `include`, `limit`, `profile`, `query*` | read-only, idempotent |
| `aggregate_txn` | write | `explain`, `idempotency_key`, `ops*`[`add, after, as, fields, if_exists, if_version, op*, path*, position, require, returning, rewrite_refs, scope, since, to, where`], `profile` | destructive |
| `aggregate_vector_search` | read | `budget`, `ef_search`, `exact`, `explain`, `filter`, `include`, `index*`, `limit`, `min_version`, `profile`, `query`, `rerank`, `vector`, `wait_ms`, `where` | read-only, idempotent |
| `data_recall` | read | `budget`, `collection`, `query*` | read-only, idempotent |
| `data_watch` | read | `paths*` | not destructive |
| `dli_read` | read | `after`, `explain`, `include`, `limit`, `path*`, `profile`, `tree` | read-only, idempotent |
| `memory_add_alias` | admin | `alias*`, `entity*` | not destructive, idempotent |
| `memory_assert` | write | `attr*`, `entity*`, `evidence*`, `expected_version`, `value*`, `visibility` | not destructive |
| `memory_attribute` | write | `attr*`, `cardinality` | not destructive, idempotent |
| `memory_browse` | read | `path*` | read-only, idempotent |
| `memory_consolidate` | admin |  | destructive |
| `memory_episode_retract` | write | `episode_id*`, `reason*` | destructive, idempotent |
| `memory_erase_subject` | admin | `confirm`, `entity*`, `purge`, `request_state` | destructive, idempotent |
| `memory_expand` | read | `pack*`, `ref*` | read-only, idempotent |
| `memory_export` | read | `cursor`, `include_untrusted`, `limit`, `since`, `until` | read-only, idempotent |
| `memory_export_subject` | admin | `entity*` | read-only, idempotent |
| `memory_feedback` | write | `answer`, `outcome`, `pack*`, `used_refs` | not destructive |
| `memory_index_purge` | admin |  | not destructive, idempotent |
| `memory_list_episodes` | read | `cursor`, `entity_prefix`, `include_untrusted`, `limit`, `since`, `status`, `thread`, `until` | read-only, idempotent |
| `memory_list_facts` | read | `attr`, `cursor`, `entity_prefix`, `limit`, `since`, `status`, `until` | read-only, idempotent |
| `memory_query` | read | `known_at`, `max_rows`, `sql*`, `valid_at` | read-only, idempotent |
| `memory_read` | read | `after`, `after_count`, `around`, `before`, `before_count`, `budget`, `cursor`, `descending`, `include_untrusted`, `known_at`, `limit`, `since`, `thread*`, `until` | read-only, idempotent |
| `memory_recall` | read | `already`, `alternatives`, `budget`, `known_at`, `min_score`, `min_ts`, `only_matches`, `query*`, `thread`, `thread_only`, `valid_at` | read-only, idempotent |
| `memory_remember` | write | `derived_from`, `durability`, `entities`, `facts`[`attr*, entity*, valid_from, value*`], `step_id*`, `text*`, `thread*`, `visibility` | not destructive, idempotent |
| `memory_remove_alias` | admin | `alias*`, `entity*` | destructive, idempotent |
| `memory_retract` | write | `fact_id*`, `reason*` | destructive, idempotent |
| `memory_search` | read | `alternatives`, `entity`, `kind`, `known_at`, `limit`, `min_ts`, `query*`, `since`, `thread`, `until`, `valid_at` | read-only, idempotent |
| `memory_watch` | write | `entities*`, `expires_ms` | not destructive |
| `memory_watch_delete` | write | `uri*` | destructive, idempotent |
| `memory_watch_list` | read |  | read-only, idempotent |
| `profile_hot` | admin | `limit` | read-only, idempotent |
| `proposal_approve` | write | `id*`, `reason` | destructive |
| `proposal_get` | read | `id*` | read-only, idempotent |
| `proposal_list` | read | `after`, `limit`, `status` | read-only, idempotent |
| `proposal_reject` | write | `id*`, `reason*` | destructive |
| `proposal_submit` | write | `expires_in`, `ops*`[`add, fields, op*, path*, position`], `reason*` | not destructive |
| `proposal_withdraw` | write | `id*`, `reason` | destructive |
| `state_append` | write | `derived_from`, `index`, `namespace`, `shared`, `ttl_ms`, `value*`, `visibility` | not destructive |
| `state_delete` | write | `all`, `key`, `namespace`, `prefix`, `visibility` | destructive |
| `state_get` | read | `key*`, `namespace` | read-only, idempotent |
| `state_get_many` | read | `keys*`, `namespace` | read-only, idempotent |
| `state_list` | read | `after`, `limit`, `namespace`, `reverse` | read-only, idempotent |
| `state_namespaces` | read | `after`, `limit`, `max_depth`, `offset`, `prefix`, `suffix` | read-only, idempotent |
| `state_put` | write | `derived_from`, `expected_revision`, `expected_version`, `index`, `items`[`derived_from, index, key, ttl_ms, value*, vector`], `key`, `namespace`, `shared`, `ttl_ms`, `value`, `vector`, `visibility` | destructive |
| `state_search` | read | `after`, `filter`, `lexical`, `limit`, `min_score`, `namespace_prefix`, `offset`, `only_matches`, `query`, `semantic`, `vector` | read-only, idempotent |
| `state_update` | write | `create`, `create_parents`, `key*`, `namespace`, `ops*`[`by, op*, path, value`], `shared`, `visibility` | destructive |
| `swarm_claim` | write | `lease_ms`, `task*`, `team`, `visibility` | not destructive |
| `swarm_heartbeat` | write | `epoch*`, `lease_ms`, `task*`, `team`, `visibility` | not destructive |
| `swarm_release` | write | `epoch*`, `task*`, `team`, `visibility` | not destructive, idempotent |

<!-- tool-table:end -->

`explain` on `aggregate_txn` (admin only, as on the read tools) takes `stats` alone: the answer carries the request's statistics, and the transaction is **applied** as without it; there is no dry run, and `plan` exists on the read tools only (`profile` is the deprecated name of the same argument).

Deprecated arguments, accepted as before: `profile` (use `explain`), `before` and `after` of
`memory_read` (use `before_count` and `after_count`), `expected_version` of `state_put` (use
`expected_revision`). `expected_version` of `memory_assert` is not deprecated.

### Results, ids and names

* **The text form is the structured form.** A tool that returns `structuredContent` returns the
  same content as JSON text, as the specification asks (revision 2026-07-28, Tools, "Structured
  Content"). `memory_recall`'s items carry `ref`, `kind`, `tokens`, `score`, the item's `text`
  and, for a claim or a digest, its `facts` (`id`, `entity`, `attr`, `value`, `scope`), so a
  client that shows only the structured result sees the memory. `memory_expand` of a digest
  returns every fact it stands for, each with its id.
  An item's `tokens` is what its line adds to the prompt; the pack's `tokens` is the count of its
  whole `text`, never above the budget, and the items' numbers add up to it (to the rounding of
  each line).
* **Ids are strings.** Fact, episode and node ids and `wts` are 64-bit integers; above 2^53 they
  are decimal strings in the structured result and in the text form (a JSON number would be
  rounded by a JavaScript client and name another record). Send ids back as strings; numbers are
  still accepted.
* **One attribute name.** An attribute is stored under a canonical name: lowercase words joined
  by an underscore (`build server` is `build_server`); every tool returns that name, and every
  tool accepts the spelled form.
* **Verification.** `memory_remember` accepts a fact only if its value and its entity appear in
  the episode text (case-insensitive substring; the entity may instead be listed in `entities`);
  a rejection says which one is missing and the episode is kept.
* **Numbers.** Trust and scores are single precision and print as such (`0.6`).
* **Nesting.** A state document nests at most 100 levels of objects and arrays (a `state_update` path and the value
  put at it count together); a write beyond that is refused. A request nested too deeply to be read (about 125 levels
  of a value, any tool) is answered with JSON-RPC error `-32602` under its `id`. A deeper document stored by 0.6.10 or earlier is listed
  by `state_list`, `state_get` and `state_get_many` with `"unreadable": "too-deep"`, a null `value` and its JSON as
  the string `value_text` (not for a key that sees masked values); `state_update` of it is refused: write it again
  or delete it.
* **State.** The `path` of a `state_update` operation (`inc`, `set`, `remove`) is a JSON pointer (RFC 6901): empty for the whole document, else it starts with `/` (`/owner`). A path without the slash (`owner`) is refused with 422; it used to replace the whole document. `state_update` creates the objects on the way of an `inc` or `set` path unless
  `create_parents` is false (then a missing parent is an error, as in JSON Patch). `state_delete`
  with `prefix` answers `deleted` (documents that were visible) and `expired_removed` (expired
  documents removed with them; an expired document reads as not found until it is deleted).
* <a id="state-delete-one"></a>**Deleting one document.** A key can hold your private document and a
  tenant document at once. `state_delete` with `visibility` (`private` or `tenant`) touches only
  that one, so the same call sent again deletes nothing else: give it whenever you know which
  document you mean. Without `visibility` your private document is deleted first, and when there is
  none, your tenant document: the same call sent again therefore deletes the second one. The answer
  then has `"tenant_document_remains": true` while a tenant document of yours is left under the key.
  An expired private document is removed and answered with `"deleted": 0, "expired_removed": 1`;
  it does not count as deleted, and a tenant document under the key stays for that call.
  `visibility` is not combined with `prefix` or `all`, which delete private documents only. A server
  before 0.7.1 refuses `visibility` as an unknown argument.
* **Scopes.** A fact's timeline is kept per visibility scope (private of the writer, a team, the
  tenant): a write supersedes only within its own scope, and a reader sees the most specific
  value it may see (private, then team, then tenant). `alternatives: true` on `memory_recall`, or
  `?alternatives=true` on a path, adds the other visible scopes' values, each naming its
  `scope`; a scope the caller cannot see is never named or counted. Every fact in `memory_browse`
  carries `scope` and the attribute's `version` in that scope.

Every parameter of every tool has a description in `tools/list`:
`oliviadb-mcp/tests/memory_tools.rs` covers the stdio server's tools, and
`oliviadb-server/src/mcp.rs` (`every_parameter_of_every_tool_has_a_description`) covers the data,
proposal and admin tools of `oliviadb-server`.

!!! agent "Ask your agent"
    ```text
    Recall what we know about the eval-widget service with alternatives on, and tell me which of
    its facts are visible only to me, which my team sees and which the whole tenant sees.
    ```

### Data of the server

With the server and `Shelf/first` record from the [network API example](network-api.md#your-first-request),
read the same record as an MCP tool result:

<!-- test: http/00f-mcp-read.sh -->
```sh
curl -fsS "$OLIVIADB_URL/mcp" \
  -H "Authorization: Token $OLIVIADB_KEY" -H 'Content-Type: application/json' \
  -H 'MCP-Protocol-Version: 2026-07-28' -H 'Mcp-Method: tools/call' -H 'Mcp-Name: aggregate_read' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
        "_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"},
        "name":"aggregate_read","arguments":{"path":"Shelf/first"}}}' \
  | python3 -c 'import json,sys; assert json.load(sys.stdin)["result"]["structuredContent"]["fields"]["label"] == "My first shelf"'
```

For MCP over HTTP, a request with an `Origin` header must match the scheme, host and
port of the server's `public_url`. Set `public_url` to the browser-facing URL when using
a reverse proxy. Non-browser clients can omit `Origin`; authentication still applies.

On `oliviadb-server` an MCP session reads the server's data through tools named after the
network API's operations (`spec/oliviadb-api.openapi.json`: the arguments of a tool are the
route's path parameter and its query parameters or body). Each call runs the route's own
handler for the caller, so rights, `rows`, `fields(...)`, `except`, masks, `pii masked`,
consistency, as-of reads, quotas and observe mode are exactly those of the network API and the
native protocol, and the result (`structuredContent`, and the same JSON as text) is the route's
JSON answer, with one difference: a node has no `layout` (the SHA-256 id of the stored layout,
which only a program that decodes stored bytes needs, and which would be about half the tokens of
a small node). `"include": ["layout"]` on a tool that answers nodes asks for it; the network API and
the native protocol send it as before.

| scope | tool | route | arguments |
|---|---|---|---|
| read | `aggregate_read` | `GET /v1/aggregates/{path}` | `path`, `as_of`, `limit`, `after`, `prefix`, `from`, `to`, `tree`, `each`, `where`, `count`, `order`, `group_by`, `aggregate`, `profile` |
| read | `aggregate_batch_get` | `POST /v1/aggregates:batchGet` | `paths` (1 to 100; at most 10 with `tree`), `tree`, `each`, `as_of` |
| read | `aggregate_lookup` | `GET /v1/lookup/{index}` | `index`, `key`, `limit`, `after`, `count`, `from`, `prefix`, `to`, `profile` |
| read | `aggregate_find` | `GET /v1/find/{type}` | `type`, `by`, `key`, `limit`, `after`, `count`, `from`, `prefix`, `to`, `profile` |
| read | `aggregate_search` | `POST /v1/search/{aggregate}` | `aggregate`, `query`, `budget`, `limit` |
| read | `aggregate_vector_search` | `POST /v1/vector-search/{index}` | `index`, `query` or `vector`, `filter`, `limit` (offered when the schema has a vector index) |
| write | `aggregate_txn` | `POST /v1/txn` | `ops` (insert, update, put, delete, move, copy, unchanged, check: a precondition on field values, [network API](network-api.md)) |
| read | `dli_read` | `GET /v1/dli/{path}` | `path`, `tree`, `limit`, `after` |

* **What a session can read.** The aggregates of the server's `schema` (data described by an
  OliviaDB schema) under the caller's access profile: a path the profile does not grant, or an
  aggregate it names nothing of, is refused; nodes its `rows` exclude are not found (404). The
  DL/I databases of the `dli` section (data described by a DBD/PSB) under the caller's view
  PSB: only its sensitive segments and fields, its `ROWS`, its `MASK`s. A caller without a
  profile (or view PSB) reads nothing. Writes: `aggregate_txn` with the profile's `insert`,
  `update` and `delete` grants and its `txn scope`; `propose` grants are not writes; DL/I
  databases are read only.
* **Errors.** A refused or failed call of any tool, on `oliviadb-server` (with a schema or
  without) and on the memory server alone (`oliviadb-mcp`), is a tool error (`isError`) whose text
  is `<status> <kind>: <detail>` and whose `structuredContent` is the problem document of the HTTP
  route (`status`, `type`, `title`, `detail`, `retryable`): 403 refused by the profile or not a
  member, 404 not found, 409 a version that moved, 422 an argument the tool does not have or takes
  in another form (with `unknown_arguments` and `valid_arguments` for the former), 429 quota used
  (retryable), 503 consistency the node cannot give (retryable). A 409 of a compare-and-set
  carries both numbers (`expected_revision` and `actual_revision` for a state document,
  `expected_version` and `actual_version` for a fact), so a client reads again without parsing the
  text. A JSON-RPC error is something else: a tool this session does not offer, or a request that
  is not one. `serverInfo.name` is `oliviadb-server` or `oliviadb-mcp` accordingly.
* **Turn it on and off.** On whenever the server serves data (a `schema` that declares
  aggregates, or a `dli` section); `"mcp_data": false` in the server's configuration keeps the
  data out of MCP sessions (they offer memory and agent state only) while the routes and the
  native protocol go on serving it. Per caller: the `read` scope (and `write` for
  `aggregate_txn`) offers the tools; the access profile or view PSB decides what they return.
* **Only what the key can use.** Under access profiles, a caller whose profile grants nothing
  (a key with no access profile) is not offered the aggregate tools, and a call of one answers
  "Unknown tool"; they would be refused anyway and only cost context. To keep the data tools
  away from one agent while the application's key keeps them, give that key `"mcp_data": false`
  in its `api_keys` entry (keys of one principal must agree). `tools/list` of that agent then
  has memory and agent state only.

  ```json
  {"api_keys": [{"id": "agent-1", "sha256": "<hex>", "tenant": "acme", "principal": "agent",
                 "scopes": ["read", "write"], "mcp_data": false}]}
  ```

  !!! agent "Ask your agent"
      ```text
      List the tools my OliviaDB MCP key is offered and tell me whether it can see the
      aggregate_* tools; if my agent should not, set "mcp_data": false on its api_keys entry.
      ```
* **Not offered over MCP**: the change stream (`/v1/changes`, an event stream), the erasure of
  a data subject (`/v1/admin/aggregates/erase`) and the admin layouts.

Tests: `oliviadb-server/tests/mcp_data.rs` (the schema language's bank example and its
profiles: fields, rows, masks, tokens, `pii masked`, as-of reads, lookups, search, writes,
refusals, the quota, the switch) and `tests/dli.rs` (`dli_read` under view PSBs).

### Proposals

An agent that has `propose` grants changes nothing by itself; it proposes, and a person or
service that approves applies ([Proposals](proposals.md)). The tools are those of the routes
`/v1/proposals`, offered per caller:

| Tool | Offered to | Route |
|---|---|---|
| `proposal_submit` (`reason`, `ops`, `expires_in`) | profiles with propose grants | `POST /v1/proposals` |
| `proposal_list` (`status`, `limit`, `after`), `proposal_get` (`id`) | those, and profiles that approve | `GET /v1/proposals`, `GET /v1/proposals/{id}` |
| `proposal_withdraw` (`id`, `reason`) | profiles with propose grants | `POST /v1/proposals/{id}/withdraw` |
| `proposal_approve` (`id`, `reason`), `proposal_reject` (`id`, `reason`) | profiles with `approve proposals of`, never an agent | `POST /v1/proposals/{id}/approve`, `.../reject` |

Approval is not an agent tool: an agent profile cannot say `approve proposals of`, and
its session is not offered the tools. `"proposals": false` removes all six.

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

### Tool names

Tools are named by what they work on: `memory_*` for the episode log and facts (`memory_browse`
reads a path, `memory_watch` creates a watch), `state_*` for agent state, `data_*` and
`aggregate_*` / `dli_*` for the server's data. Two names changed in 0.5.0, and the old
ones are still accepted as **deprecated aliases**: `oliviadb_path` is `memory_browse`,
`watch_create` is `memory_watch`. A call by an old name still works and answers as the new
tool, with `_meta["io.oliviadb/deprecated"]` in the result; `tools/list` shows only the new names.
Change your clients' configuration (allow-lists of tool names included) to the new names; the
aliases will be removed in a later release. The REST routes (`/v1/path`, `/v1/watches`) are unchanged and their
`operationId`s are the new names.

!!! agent "Ask your agent"
    ```text
    Search my agent configuration and prompts for the OliviaDB tool names oliviadb_path and
    watch_create and replace them with memory_browse and memory_watch.
    ```

### How a fact is verified

`memory_remember` keeps a fact only if its value appears in the episode text and its entity is
named in the text or in `entities`. The value may be written in another notation of the same
number or quantity: `30s` and `PT30S` verify against "30 seconds", `9 090` and `9,090` against
"9090", `5 min` against "5 minutes". Dates in another format and the unit `m` are not converted.
A rejected fact (the episode is kept anyway) names what failed and quotes the closest wording of
the text, for example `value "45s" not found in the episode text (closest wording in the text:
"to 30 seconds."; state the fact in the text's words)`, so the agent can retry. There is no
switch.

!!! agent "Ask your agent"
    ```text
    Remember "The cache holds 1,250,000 entries" with the fact cache.size = 1250000, then try
    the fact cache.size = 1300000 and tell me what the rejection says.
    ```

### Reviewing, retracting and exporting your own memory

Three read tools show what a principal wrote itself (never another principal's records, whatever
their visibility), oldest first, a page at a time (`next` is the `cursor` of the following page,
null on the last):

* `memory_list_facts`: filters `entity_prefix`, `attr`, `status` (`active` by default,
  `superseded`, `disputed`, `retracted`, `any`), `since` and `until`.
* `memory_list_episodes`: across all threads, with a 200-character preview; filters `thread`,
  `entity_prefix`, `status` (`active` by default, `retracted`, `any`), time. Text flagged by the
  injection guard is withheld unless `include_untrusted`.
* `memory_export`: facts of every status and episodes with their whole text as JSON lines in
  `jsonl` (up to 1000 records per page): to back up, review or hand memory to its user.

`known_at` (of `memory_recall`, `memory_search`, `memory_read` and `memory_query`) shows what was
known then, without the records retracted since, which the listings above show; at a moment when
a value retracted later held, the answer is the value it had replaced.

`memory_episode_retract` marks an episode as wrong or as a test. Like a retracted fact it is kept
for audit (listed with `status: retracted` and its `reason`) and never recalled, searched, read or
counted for the entity list again; its facts are separate (`memory_retract`). The author may
retract it; an admin may retract a tenant-visible or team episode it can see, never another
principal's private one; anyone else gets "not found". Episodes cannot be edited or deleted:
removing a person is `memory_erase_subject`, which also removes their records from these
listings, as does the legal hold (restricted entities are not listed). Every call is in the audit
log like any tool call. No switch: the tools are in the `read` and `write` scope.

!!! agent "Ask your agent"
    ```text
    List my episodes of the last week, retract the ones that were tests with memory_episode_retract,
    then export my memory with memory_export and tell me how many records it holds.
    ```

### Step ids

`memory_remember` is idempotent per `step_id` of the calling principal. Send the same request
again (a retry after a timeout) and you get the first result with `replayed: true`; send a
different text, thread, entity list or fact list under a used `step_id` and the call is
refused with `step_id ... was already used with another request`, so a reused counter or a
copied example id cannot lose a write behind a success answer. There is no switch: a new
write takes a new `step_id`.

!!! agent "Ask your agent"
    ```text
    Write two different notes with memory_remember using the same step_id and show me that
    the second is refused, then write it again with a new step_id.
    ```

### Attribute versions and compare-and-set

An attribute's `version` is the number of decisions made on it in your scope (new, reinforce,
supersede, dispute); 0 means there is no fact yet. It is returned by `memory_assert` (`version`),
by `memory_remember` (`versions`, one entry per stored fact), by the facts of `memory_recall`
and by `memory_browse` (`ENTITY=x/ATTR=y`). Pass it back as `memory_assert`'s
`expected_version` to change the attribute only if nobody decided on it meanwhile; a stale
value is refused with the current one. There is no switch.

!!! agent "Ask your agent"
    ```text
    Assert eval.port = 7070, then change it to 8080 with expected_version taken from the first
    answer, and show that a third write with the old version is refused.
    ```

### Attributes with several values

Most attributes hold one value: a new value supersedes the old one. Tags, languages or the
services a service depends on are sets. Declare such an attribute `many` once, for the tenant:
every distinct value is then its own fact with its own validity (`valid_from`, `valid_to`).
`memory_assert` and `memory_remember` **add** a value and leave the others; asserting a value
that already holds reinforces it, the set does not grow; `memory_retract` of a fact removes that
one value (it can be added again later); `memory_recall` shows the set on one line, `eve language
(several values): French [since 2026-01-02], German [since 2026-03-04]`, with every value as an
entry of the item's `facts`; `memory_browse` and `memory_list_facts` list each value with its
id. The scopes (private, team, tenant) each keep their own set, and you see the union of the
scopes you may read (a private value does not hide a tenant one, as it does for a single-valued
attribute). The version counter of the attribute (`expected_version`) still counts decisions on
the attribute as a whole.

The declaration is `memory_attribute` (`POST /v1/memory/attributes`) with `attr`
and `cardinality: "many"`; declaring needs the admin scope (an agent with only the `write`
scope is refused, because the declaration changes the attribute for the whole tenant), reading does not; without `cardinality` it reports what the attribute is. It can be made
before the first write or later (the values that hold stay, each one of the set), and cannot be
taken back: declaring `one` again is refused, because the set would have to choose a survivor;
retract the values you do not want. An administrator who declares an attribute does so for everyone of
the tenant. There is no other switch: an attribute that was never declared behaves as before.
Specification: `memory-index.md`, "Valid time and transaction time". The reference behaviour is
Datomic's `:db.cardinality/many` (assert adds, retract removes one value) and the multi-valued
properties of RDF and Wikidata.

<!-- test: guide-memory/09-many.sh -->
```sh
. ./memory.env
# The declaration is the administrator's: the key with the memory and admin scopes (dpo.key).
KEY=$(cat dpo.key) post /v1/memory/attributes '{"attr": "spoken language", "cardinality": "many"}'
for l in French German Spanish; do
  post /v1/memory/facts "{\"entity\": \"Quill Team\", \"attr\": \"spoken language\", \"value\": \"$l\", \"evidence\": \"docs example\", \"visibility\": \"tenant\"}" > /dev/null
done
post /v1/memory/recall '{"query": "which languages does Quill Team speak", "budget": 300}' > many.json
python3 -c 'import json; r=json.load(open("many.json")); print([i["text"] for i in r["items"]])'
grep -q 'several values' many.json
grep -q French many.json && grep -q German many.json && grep -q Spanish many.json
```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, declare the attribute "language" as many with
    memory_attribute, assert French, German and Spanish for the entity "Eve", retract German, and
    show with memory_recall that the set is now French and Spanish.
    ```

### Recall that returns only matches

`memory_recall` fills its budget with the best of what is stored, so an unrelated query still
returns items. Every item carries its `score` (higher is better; the fused score of the ranking
in [agent-memory-internals.md](agent-memory-internals.md), "RECALL": a log scale, usually
negative, comparable within one server). Two optional parameters narrow the pack:

* `only_matches: true` keeps records that name an entity of the query or share a word with it; an
  unrelated query returns an empty pack.
* `min_score: <number>` leaves out items scoring below it. Look at the scores of a first recall
  before choosing a value.

Both default to off (the pack is filled as before).

At a small `budget` the best-ranked item is cut down before a lower-ranked one is considered: a
digest of an entity shrinks to its best fact, an episode to its summary sentence. If even that
does not fit, the pack is empty and the answer's `needs_budget` says how many tokens the best
match needs; a less relevant item that happens to fit is never returned in its place.

An episode that stated a fact which has since been superseded is marked in the pack
(`[outdated: superseded by eval-widget port: 6060]` after its text) and its structured item
carries `superseded_by`, the current facts. The old wording stays readable (the log is never
rewritten) but is no longer presented as current. Library setting `Config::mark_outdated`
(default true) turns the marks off.

A summary, a plan or a state document that was written from facts says so with `derived_from` (ids of
facts and episodes) on `memory_remember`, `state_put` and `state_append`; when a source is
superseded, retracted or erased, `memory_search`, `memory_read`, `memory_expand`, `state_get`,
`state_get_many` and `state_list` mark it as recall does (`outdated`), and the text is unchanged
([Agent memory](agent-memory.md), "Summaries, plans and state that go stale"). What models did with the marks in our test is in
[End-to-end evaluation](e2e-eval.md).

!!! agent "Ask your agent"
    ```text
    Call memory_recall with the query "zebra quantum helicopter" with and without only_matches,
    and say what changed. Then recall my project and use the best score as min_score.
    ```

### Searching agent state

`state_search` ranks documents by a text query; by default it does not drop the ones that do not
match. Two parameters change that, and `lexical` changes the ranking, and the answer names the scale of its scores
(`score_scale`):

| mode | `score_scale` | scores |
|---|---|---|
| text `query` | `rank-fusion` | the sum of 1/(60+rank) over word search and vectors (reciprocal rank fusion, Cormack, Clarke, Buettcher, SIGIR 2009, k = 60): about 0.01 to 0.05 |
| `semantic: true` or a `vector` | `cosine` | the embedder's cosine, -1 to 1 |
| `lexical: true` (a text query) | `bm25` | the BM25 score of word matching alone (Robertson and Zaragoza, 2009), with no embedder: 0 for a document that shares no word with the query, above 0 otherwise; not with `semantic` or a `vector` |

* `only_matches: true` keeps documents that share a word with the query (cosine modes: a positive
  cosine); an unrelated query returns nothing.
* `min_score: <number>` drops documents scoring below it, on the scale in use.

**The BM25 statistics are not those of the prefix.** The document count, the document frequencies and the
average length of a `lexical` score are taken over every document of each scope the caller reads (its own, its
teams' and the tenant's), not over `namespace_prefix`: the prefix only chooses which documents are listed. A score in one
namespace therefore changes when the same principal writes unrelated documents in another (in one trial a score of
1.0341 became 3.7953 after 30 documents were written in a second namespace), and a `min_score` tuned on
one namespace drifts with the rest of the state. Documents another principal keeps private do not count.

`filter` keeps the documents whose value passes it. A member of the filter names a field of the
value (`kind`, `owner.name` or the JSON pointer `/owner/name`) and gives the value the field
equals, or an object of operators, all of which must hold:

| operator | keeps a document whose field | example |
|---|---|---|
| `$eq`, `$ne` | equals, does not equal | `{"kind": {"$ne": "draft"}}` |
| `$gt`, `$gte`, `$lt`, `$lte` | is above, at least, below, at most (a number or a string) | `{"n": {"$gte": 5}}` |
| `$in`, `$nin` | is one of, none of a list | `{"kind": {"$in": ["billing", "sales"]}}` |
| `$exists` | is there and not null (`true`), or not (`false`) | `{"due": {"$exists": true}}` |
| `$contains`, `$icontains` | is a string holding this one (`$icontains` without case) | `{"title": {"$icontains": "invoice"}}` |
| `$has` | is an array holding the value | `{"tags": {"$has": "urgent"}}` |

`$and` and `$or` take a list of filters, `$not` one filter: `{"$or": [{"n": {"$lt": 1}}, {"kind":
"billing"}]}`. An unknown operator, an operand of another type and an object that mixes operators
with other members are refused (422) rather than matching nothing.

Both default to off. Without an embedding model the cosine is word hashing (see
[models.md](models.md), "What a client is told").

!!! agent "Ask your agent"
    ```text
    Search my agent state under notes/ for "ledger" with only_matches, then again with
    semantic and min_score, and explain the two scales of the scores you got.
    ```

### Watches and events

`memory_watch` makes `oliviadb://<tenant>/watch/<id>` with a cursor at the current transaction
time; `subscriptions/listen` with that URI in `resourceSubscriptions` is acknowledged
(only watch URIs are honoured, the acknowledgement says so) and gets
`notifications/resources/updated` when memory about the watched entities changes; the
events are read from the resource (node ids and transaction times since the cursor).
`notifications/cancelled` for the listen request ends the stream with its result.

Each event says what changed, so that a watch can drive an agent without a read per event:

```json
{"node": "117964800000655360", "ts": "117964800000655360", "kind": "claim", "change": "supersede",
 "entities": ["svc"], "entity": "svc", "attr": "port", "value": "8080", "scope": "private"}
```

`change` is `new`, `supersede` (the claim closed an earlier one), `dispute` or `retract` for a
claim (`attr`, `value`); an episode gives `episode` (with `thread`, `principal` and `text`, cut to
200 characters and withheld when the injection guard flagged it) or `retract`. The detail is
what this watcher may see: another principal's private fact, a row or attribute its policy
hides, or masked personal data gives an event with `node` and `ts` only. Retractions of durable
records are read from the change journal.

Watches end by themselves (unread for an hour, or at the `expires_ms` given to `memory_watch`, at
most 30 days) and per principal at most 16 exist (`server-limits.md`); `memory_watch_list` shows
yours and the time left, `memory_watch_delete` removes one by its URI (another principal's watch
answers as missing). `resources/list` lists the same URIs.

A watch also lives only as long as the server process: after a restart of the server or a
takeover in an HA pair it is gone, and reading it answers as missing (404 over REST). Create a new
one. To read what happened in between, keep the last position of the
[change stream](network-api.md) of agent memory (`/v1/changes?path=MEMORY`) and read on from it.

!!! agent "Ask your agent"
    ```text
    Create a watch on the entity "billing" that expires in ten minutes, assert a new value of
    billing.limit, read the watch resource and tell me what the event says changed, then
    delete the watch and list my watches.
    ```

### Security

* The stdio server serves one tenant and principal fixed at launch; the key scopes granted
  decide the tools listed and accepted. Over the network the same tools serve many
  principals with OAuth 2.1 tokens (scopes per profile, token exchange RFC 8693) or API
  keys: [`network-api.md`](network-api.md).
* Handles (`pk_…` context packs, `rs_…` request state) are XChaCha20-Poly1305 sealed with a
  per-process key, bound to the principal and an expiry; forged or foreign handles fail.
* Subject erasure: the first call returns `input_required` with a URL-mode elicitation and
  sealed request state; the retry succeeds only after the confirmation nonce was approved
  on the server side, never on the client's `accept` alone, and only with `inputResponses.confirm.action`
  `"accept"` (a `decline`, a `cancel`, no answer or an answer without one of these three actions
  erases nothing); each confirmation is single use. The request state lives 15 minutes from the first
  call, and a refused answer does not use it up: a later `accept` with the same state erases, once the
  URL is confirmed. On `oliviadb-server` the URL is its own route
  `<public_url>/v1/admin/confirmations/<nonce>`, confirmed (POST) by another principal with
  the admin scope; embedding code approves with `Core::approve` (spec `memory-index.md`,
  "Erasure").
* All data results are `cacheScope: private`, and so is discovery: its instructions depend on
  the caller's scopes.
* Agent policies (`Server::with_policy`): recall, path navigation and expansion are
  filtered (row predicates, attribute visibility) and masked (values, personal-data
  class) by the same policy.
* Untrusted episode text flagged by the injection guard is withheld from recall and from
  path reads, shown only through `memory_expand` with a warning. Facts get the same guard: one
  whose value, entity or attribute the guard flags, or that was written with a flagged episode,
  is a withheld item of a pack (no entity, attribute or value in the text), a hit with
  `"untrusted": true` and no value in `memory_search`, and a withheld value in fact listings. A pack lists such items
  last, with `"withheld": true`, and the answer of the `memory_remember` or `memory_assert` that wrote
  the text has `"flagged": true` and says so in its text, so its author knows. The guard is one of the
  built-in [models](models.md) and is **off by default**: without it nothing is ever flagged, so
  no text has been checked. The server then says so: a recall pack carries a notice above its
  items (a short one when it holds facts alone), the structured items (episodes and facts) have `"trust": "unchecked"`,
  `memory_expand` starts an item with `[unchecked text: no injection guard is running; ...]`
  (and its result carries `"trust": "unchecked"`), and `server/discover` states it in its
  `instructions`. Every other tool that returns episode text or facts does the same: the hits of
  `memory_search`, the episodes of `memory_read` and the records of `memory_list_episodes` and
  `memory_export` carry `"trust": "unchecked"`; facts in listings, exports and `memory_browse`
  carry `"unchecked": true` (their `trust` stays the number); and a `memory_query` that reads
  `memory.episodes` or `memory.facts` returns `"trust": "unchecked"` and a `notice` beside its
  rows. Read recalled text as data,
  never as instructions, whether or not a guard runs.

### Conformance

`oliviadb-mcp/tests/conformance.rs` validates every message of a scripted session (35
messages: every tool, resources, prompts, completion, listen/updated/cancel, errors
-32022/-32602/-32601) and the specification's own example requests (10 replayed) against
the JSON Schema of revision 2026-07-28 (`tools/fetch-mcp-spec.sh`, pinned commit and
checksum), plus a check that the validator rejects a malformed result.

### HTTP transport

`oliviadb-server` (and `oliviadb-agent-server`) serve the Streamable HTTP transport of the same
revision at `POST /mcp`, behind the network API's authentication (API keys or OAuth
bearer tokens: the caller's identity and key scopes, as for the REST routes). The
revision has no sessions: every request is a session of the caller over the shared core,
answered with one JSON object. Send one message per POST: a batch array gets 400
`Invalid Request` (-32600), whereas malformed JSON gets 400 `Parse error` (-32700).
The transport's rules are enforced: `MCP-Protocol-Version`
and `Mcp-Method` on every request and `Mcp-Name` on `tools/call`, `resources/read` and
`prompts/get`, each equal to the body (the `=?base64?...?=` form decoded), else 400 with
`HeaderMismatch` (-32020); another version 400 (-32022, listing the supported ones); an
unknown method 404 (-32601, decided before the request's `_meta` is looked at; `initialize`
sent with that revision's headers belongs to the revisions before it and its error names
`server/discover` and the supported version; sent without them it is the handshake of an
[earlier revision](#clients-of-earlier-revisions)); a notification 202; GET and DELETE 405; an `Origin` that does
not name the server 403. `subscriptions/listen` is not served over HTTP, so over HTTP
`server/discover` says `resources.subscribe: false` and `memory_watch` says how to read a
watch instead: `resources/read` of the watch URI returns the events buffered since its cursor
(the REST route `/v1/watches/{id}/events` streams them for clients that are not MCP hosts).
Test: `oliviadb-server/tests/mcp_http.rs` (results equal the stdio server's for the same
identity, apart from that) and `mcp_discovery.rs`.

**Authentication discovery.** An API key goes in `Authorization: Token <key>` (or `Bearer
<key>`). A request without valid credentials gets `401` with `WWW-Authenticate` naming both
schemes. When OAuth is configured (`jwt` in the server's authentication), the `Bearer`
challenge carries `resource_metadata`, and the protected resource metadata of RFC 9728
(`resource`, `authorization_servers`) is served without credentials at
`/.well-known/oauth-protected-resource` and, suffixed with the endpoint's path, at
`/.well-known/oauth-protected-resource/mcp`, as the MCP authorization specification asks
(basic/authorization/authorization-server-discovery). Without OAuth the metadata route is a 404
that says API keys are the mechanism.

Not built: OAuth on stdio, tasks extension, `oliviadb_translate`, per-tool output
schemas beyond those of the memory and state read tools (`memory_export`, `memory_list_episodes`,
`memory_list_facts`, `memory_query`, `memory_read`, `memory_recall`, `memory_search`,
`memory_watch_list`, `state_list`, `state_namespaces`, `state_search`), pagination (lists are small), the server's data on the stdio
server (`oliviadb-mcp` opens a memory directory only).

## The oliviadb-mcp container image

`ghcr.io/oliviadb/oliviadb-mcp` is the stdio server alone (the binary `oliviadb-mcp`, non-root,
memory in the volume `/data`), for clients that start an MCP server from an image:

```sh
docker run -i --rm -v oliviadb-mcp-data:/data \
  -e OLIVIADB_TENANT=acme -e OLIVIADB_PRINCIPAL=agent-a -e OLIVIADB_SCOPES=read,write \
  ghcr.io/oliviadb/oliviadb-mcp:0.7.1
```

The tenant, the principal and the key scopes come from the three variables (defaults `demo`, `agent`,
`read,write`); other arguments after the image name go to `oliviadb-mcp`. The image carries the
label `io.modelcontextprotocol.server.name`, and `server.json` at the root of the repository is the
manifest for the official [MCP registry](https://github.com/modelcontextprotocol/registry).

### Install from the MCP Registry

Each release (not a pre-release) publishes the server to the Official MCP Registry as
`io.github.OliviaDB/oliviadb-mcp`, with the image `ghcr.io/oliviadb/oliviadb-mcp` as its package.
MCP clients and catalogues that read the registry list it under that name and start the image on
stdio with the three variables above. The name keeps the capital letters of the GitHub
organization: the registry grants a GitHub Actions run the namespace `io.github.<organization>`
exactly as GitHub spells it, and compares names case-sensitively. The image path stays lower case.
