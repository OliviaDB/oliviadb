<!-- SPDX-License-Identifier: Apache-2.0 -->
# A tour of OliviaDB

This page walks through the main capabilities on one running server, in order, with scripts you
can run. Each stop says what it shows, gives the script and its output, and names the switch
that turns the feature on or off. For the full list of features and every switch, see
[Features](features.md); for the words, the [glossary](glossary.md).

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/tour.svg"

<figcaption>Seven stops on one server, then the features that need more setup</figcaption>
</figure>

You need `oliviadb` and `oliviadb-server` ([run the server](run.md)), `openssl`, `curl` and
`python3`. Nothing is installed on the way and one server serves all stops.

## The schema and the server

One aggregate, `Customer`, with `Account` children; a synchronous index on the name; an
asynchronous vector index on the name (`using lexical` so it runs without downloading model
weights); and two access profiles: `app` (reads, searches and writes the tree, reads as of a past
version or timestamp) and `support` (reads the tree, with the tax number masked).

<!-- test: guide-tour/tour.olv -->
```text
schema tour version 1

aggregate Customer {
  key id: string(12)
  name:   string(80)
  tax_id: string(12)

  child Account [number: string(20)] unique {
    balance: decimal(18,2)
  }
}

index customer_by_name on Customer(name)
index customer_vec vector on Customer(name) using lexical

profile app for service "app" {
  consistency strong, as_of allowed

  get    Customer/{id}/**
  insert Customer
  insert Customer/{id}/Account
  update Customer/{id}/Account/{n} fields(balance)
  lookup customer_by_name -> Customer
  search Customer by text budget 2000 tokens
}

profile support for service "support" {
  mask Customer.tax_id partial(4)
  get  Customer/{id}/**
}
```

The server takes the schema in its configuration (`"schema": "tour.olv"`), and two keys: `app` may
read and write (key scopes `read` and `write`), `support` only read. The script also writes a
small helper, `api.sh`, the later stops use.

<!-- test: guide-tour/01-start.sh -->
```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 365 \
  -subj /CN=localhost -addext subjectAltName=DNS:localhost,IP:127.0.0.1 \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key -out server.pem 2>/dev/null
for k in app support; do (umask 077; openssl rand -hex 24 > $k.key); done
cat > config.json <<EOF2
{"listen": "127.0.0.1:8443", "dir": "data", "schema": "tour.olv",
 "tls": {"cert": "server.pem", "key": "server.key"},
 "api_keys": [
   {"sha256": "$(oliviadb-server --hash-key - < app.key)", "tenant": "demo", "principal": "app", "scopes": ["read", "write"]},
   {"sha256": "$(oliviadb-server --hash-key - < support.key)", "tenant": "demo", "principal": "support", "scopes": ["read"]}]}
EOF2
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fsS --cacert server.pem https://localhost:8443/readyz; do sleep 0.2; done
# One helper for the later steps: api KEY METHOD PATH [BODY]
cat > api.sh <<'EOF2'
api() {
  curl -fsS --cacert server.pem -H "authorization: Token $(cat $1.key)" -H 'content-type: application/json' \
    -X "$2" "https://localhost:8443$3" ${4:+-d "$4"}
}
# Print a tree: one line per node, its path and fields.
tree() {
  python3 -c '
import json, sys
def walk(n):
    print(n["path"], json.dumps(n["fields"], sort_keys=True))
    for kids in n.get("children", {}).values():
        for k in kids:
            walk(k)
walk(json.load(sys.stdin))'
}
EOF2
```

**Switches.** A key left out of `api_keys` cannot connect; an access profile left out of the schema
gives its principal no access at all ([Identity and access](identity-access.md)).

## 1. One read returns the tree

Write a customer and an account, then read the customer with everything under it in one call
(`?tree=true`). The answer is the tree, nested as it is stored, and the script prints each node's
path and fields ([How OliviaDB stores data](concepts.md)).

<!-- test: guide-tour/02-write.sh -->
```sh
. ./api.sh
api app POST /v1/aggregates/Customer/C1 '{"fields": {"name": "Ada Lee", "tax_id": "123-45-6789"}}' > /dev/null
api app POST /v1/aggregates/Customer/C1/Account/1001 '{"fields": {"balance": "100.00"}}' > /dev/null
api app GET '/v1/aggregates/Customer/C1?tree=true' | tree
```

<!-- test: guide-tour/02-write.out -->
```text
Customer/C1 {"name": "Ada Lee", "tax_id": "123-45-6789"}
Customer/C1/Account/1001 {"balance": "100.00"}
```

**Switches.** The shape is the schema: nothing to turn on. A tree over 1,000 nodes is cut, with
a cursor to continue ([network API](network-api.md#native-aggregates)).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add a child type Card under Customer in my schema,
    with a number and a status. Insert one card and read the customer's tree again.
    ```

## 2. The same data, masked for another principal

The `support` access profile says `mask Customer.tax_id partial(4)` and grants only `get`. The same
read shows the tax number masked, and an insert is refused (403). The server enforces this, not the
client.

<!-- test: guide-tour/03-mask.sh -->
```sh
. ./api.sh
# The same tree for the principal "support": its access profile masks tax_id.
api support GET '/v1/aggregates/Customer/C1?tree=true' | tree
# What it may not do: its profile has no insert grant.
echo "support insert: $(curl -s -o /dev/null -w '%{http_code}' --cacert server.pem -H "authorization: Token $(cat support.key)" \
  -H 'content-type: application/json' -X POST https://localhost:8443/v1/aggregates/Customer/C2 -d '{"fields": {"name": "x", "tax_id": "y"}}')"
```

<!-- test: guide-tour/03-mask.out -->
```text
Customer/C1 {"name": "Ada Lee", "tax_id": "*******6789"}
Customer/C1/Account/1001 {"balance": "100.00"}
support insert: 403
```

**Switches.** `mask FIELD redact | token | partial(N)`, `fields(...)` and `except` on a grant, `rows
... where` for row rules, and `pii masked` for agents ([access profiles and masking](features.md#access-profiles-and-masking)).
Remove the `mask` line and the profile shows the full value.

## 3. An index that is there when the write answers

`customer_by_name` is written in the same transaction as the customer. The first lookup after the write
finds it; there is nothing to wait for.

<!-- test: guide-tour/04-lookup.sh -->
```sh
. ./api.sh
api app GET '/v1/lookup/customer_by_name?key=Ada%20Lee' | python3 -c 'import json, sys; print([h["path"] for h in json.load(sys.stdin)["results"]])'
```

<!-- test: guide-tour/04-lookup.out -->
```text
['Customer/C1']
```

**Switches.** `index ... async` writes the index afterwards, from the change journal, and the
lookup then says `pending` until it has caught up ([what is searchable
when](features.md#what-is-searchable-when)). Leave `async` out for a synchronous index.

## 4. Read as of a past version or time

`app` has `consistency strong, as_of allowed`. The script reads an account's version, changes the
balance with a relative update (`add`), and reads the account again at that earlier version. A
version is the commit clock; `as_of` accepts either a version or an RFC 3339 timestamp (such as
`2026-12-18T12:00:00Z`), returning the newest state at or before that millisecond.

<!-- test: guide-tour/05-asof.sh -->
```sh
. ./api.sh
V=$(api app GET /v1/aggregates/Customer/C1/Account/1001 | python3 -c 'import json, sys; print(json.load(sys.stdin)["version"])')
api app PATCH /v1/aggregates/Customer/C1/Account/1001 '{"add": {"balance": "-12.50"}}' > /dev/null
now=$(api app GET /v1/aggregates/Customer/C1/Account/1001 | python3 -c 'import json, sys; print(json.load(sys.stdin)["fields"]["balance"])')
then=$(api app GET "/v1/aggregates/Customer/C1/Account/1001?as_of=$V" | python3 -c 'import json, sys; print(json.load(sys.stdin)["fields"]["balance"])')
echo "balance now $now, as of the earlier version $then"
```

<!-- test: guide-tour/05-asof.out -->
```text
balance now 87.50, as of the earlier version 100.00
```

**Switches.** `as_of allowed` in the profile; without it `?as_of=` is refused. How far back it
reaches is the history the server keeps ([operations](operations.md)).

## 5. A transaction is all or none

`POST /v1/txn` runs several writes as one. The second write names an account that does not exist,
so the call is refused, and the first write, which was valid, is undone with it.

<!-- test: guide-tour/06-txn.sh -->
```sh
. ./api.sh
# Two writes, all or none: the second names an account that does not exist, so the first is undone too.
api app POST /v1/txn '{"ops": [
  {"op": "update", "path": "Customer/C1/Account/1001", "add": {"balance": "-50.00"}},
  {"op": "update", "path": "Customer/C1/Account/9999", "add": {"balance": "50.00"}}]}' > /dev/null 2>&1 || echo "refused"
api app GET /v1/aggregates/Customer/C1/Account/1001 | python3 -c 'import json, sys; print("balance", json.load(sys.stdin)["fields"]["balance"])'
```

<!-- test: guide-tour/06-txn.out -->
```text
refused
balance 87.50
```

**Switches.** What one transaction may touch is the profile's `txn scope`: `aggregate` (the
default, one aggregate record) or `cross` (a transfer between two customers, bounded by the
server's `txn_limits`; `"cross_txn": false` refuses profiles that ask for it) ([features](features.md#transactions-across-records)).

## 6. Agent memory in the same server

The key of `app` can also remember and recall for an AI agent: an episode with facts, and a
recall for a question within a token budget. Nothing to install and no separate store
([Agent memory](agent-memory.md)).

<!-- test: guide-tour/07-memory.sh -->
```sh
. ./api.sh
api app POST /v1/memory/remember '{"thread": "t1", "text": "Ada Lee prefers paper statements.", "step_id": "t1-1",
  "entities": ["Ada Lee"], "facts": [{"entity": "Ada Lee", "attr": "statements", "value": "paper"}]}' > /dev/null
api app POST /v1/memory/recall '{"query": "How does Ada Lee want her statements?", "budget": 300}' \
  | python3 -c 'import json, sys; r = json.load(sys.stdin); print("recalled" if "paper" in json.dumps(r) else "nothing found")'
```

<!-- test: guide-tour/07-memory.out -->
```text
recalled
```

**Switches.** Always on; the recall index is sized by `recall_index_mb`, and write-time entity
matching is tuned with `memory_matching`. A key without the `read` and `write` scope cannot use
it; MCP tools are given to keys by their scopes ([MCP server](mcp.md)).

## 7. Asynchronous vector search on an aggregate

An aggregate vector index (`index ... vector on ...`) is built in the background by a worker that
follows committed changes: writes never wait for the embedder or HNSW graph. To read your own
write, pass its `version` as `min_version` with `wait_ms`; the search waits until the worker's
checkpoint (`applied_through`) catches up, then returns the nearest records the caller's profile
allows ([Aggregate vector search](vector-search.md)).

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/aggregate-vectors.svg"

<figcaption>The background worker embeds declared fields and publishes vectors with a checkpoint;
queries enforce the caller's access profile and row rules.</figcaption>
</figure>

<!-- test: guide-tour/08-vector.sh -->
```sh
. ./api.sh
V=$(api app POST /v1/aggregates/Customer/C2 '{"fields": {"name": "Ben Park", "tax_id": "987-65-4321"}}' \
  | python3 -c 'import json, sys; print(json.load(sys.stdin)["version"])')
api app POST /v1/vector-search/customer_vec "{\"query\": \"Ben Park\", \"min_version\": $V, \"wait_ms\": 5000, \"limit\": 2}" \
  | python3 -c 'import json, sys; r = json.load(sys.stdin); print(r["results"][0]["path"], r["search_method"], int(r["applied_through"]) >= int("'"$V"'"))'
```

<!-- test: guide-tour/08-vector.out -->
```text
Customer/C2 exact True
```

**Switches.** `index NAME vector on TYPE(FIELDS) [using MODEL]` turns on an aggregate vector index;
removing the line drops it. `using lexical` needs no model weights; leave `using lexical` out and
configure a `models` block (built-in or your own service) for semantic vectors. Per-query switches
are `rerank: true`, `exact: true` and `ef_search`; HNSW tuning uses `OLIVIADB_VECTOR_M`,
`OLIVIADB_VECTOR_EF_CONSTRUCTION`, `OLIVIADB_VECTOR_EF_SEARCH`, `OLIVIADB_VECTOR_FALLBACK_ROWS` and
`OLIVIADB_VECTOR_CACHE_MIB` ([Aggregate vector search](vector-search.md#switches-limits-and-cost)).
Stop the server with `kill $(cat oliviadb.pid)`.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, take the tour's server and, as a second principal called
    "assistant" with an access profile that may only get Customer, give an agent memory: remember
    that a customer prefers paper statements, then recall it, and show that the agent cannot
    write a customer.
    ```

## Features that need more setup

These need a model, a second server or a client library, so they are not in the script above.
Each has its page and its switch.

| Feature | What it gives | Switch on | Switch off | Page |
|---|---|---|---|---|
| Built-in embedder, reranker, guard and masker | semantic recall and aggregate vector search, cross-encoder reranking, prompt-injection guard and PII detection inside the server process | the `models` block (image: `OLIVIADB_MODELS`) | set individual keys to `false` or remove the block | [Models](models.md), [Features: models](features.md#the-built-in-models) |
| Your own models | an OpenAI-compatible embedder or Cohere-compatible reranker behind your own service (OpenAI, Cohere, LiteLLM / Bedrock, Ollama) | `embedder` / `reranker` objects with a `provider` | back to the built-in or remove the block | [Features: your own models](features.md#your-own-models), [Models](models.md#your-own-models-openai-compatible-litellm-bedrock) |
| Full-text indexes | BM25 ranked search with phrases and prefix matching on declared aggregate fields | `index NAME text on ...` | remove the index from the schema | [Full-text search](full-text-search.md) |
| SQL projection | the same data to psql, JDBC and BI tools, read only or with writes | an `sql` section; `"writes": true` | leave `sql` out | [SQL projection](sql.md) |
| DL/I | IMS programs against OliviaDB data | `liboliviadb_dli`, or a `dli` section | leave it out | [DL/I quick start](dli-quickstart.md) |
| Change stream, audit, proposals | follow every commit; a JSONL audit log; propose-and-approve writes | `cdc_sinks`, `audit_log`, `proposals` | leave out; `"proposals": false` | [Network API](network-api.md#change-stream-cdc), [Proposals](proposals.md) |
| Native binary protocol | typed clients in Rust, Java, TypeScript and Python | `native_listen` | leave out | [Typed clients](typed-clients.md) |
| High availability (Enterprise) | a pair of nodes with failover and streamed snapshots | `oliviadb-ha-node` | run one `oliviadb-server` | [High availability](ha.md) |
| Schema changes and layouts | evolve a schema in place; copybook layouts in the database | `oliviadb schema` commands | n/a | [Data migrations](migrations.md), [Layouts](layouts.md) |

Then: the [full list of switches](features.md#all-features-and-their-switches), or build a real
application with [the banking guide](guide-bank.md).
