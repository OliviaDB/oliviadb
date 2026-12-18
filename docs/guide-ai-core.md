<!-- SPDX-License-Identifier: Apache-2.0 -->
# Runbook: AI in the core

OliviaDB keeps its AI features — vector search over aggregate fields, semantic embeddings,
cross-encoder reranking, personal-data masking, and prompt-injection detection — inside the
database core behind explicit, auditable switches. Nothing phones home, nothing downloads
weights at runtime, and every feature defaults to off until you turn it on.

This runbook shows how to turn each capability on or off **per field, per profile, per query,
and server-wide**, size disk and memory resources, and deploy models in an offline or
air-gapped environment. Steps 1 and 2 run live against `oliviadb-server` and `oliviadb` in CI
(`tools/docs-snippets.py`, groups `schema-ai-core` and `guide-ai-core`).

## The features in plain words

* **Embedding**: turning text into a list of numbers so that texts with similar meaning get
  similar lists. The built-in default (`lexical`) only counts words, so it finds shared words,
  not paraphrases; a real model (`bge-small-en-v1.5`) also finds "car" for "automobile".
* **Vector search**: finding the records whose embeddings are closest to the embedding of a
  query. It needs an `index ... vector on ...` declaration in the schema.
* **Reranker**: a second, slower model that reads the query together with each candidate and
  puts the best candidates first.
* **PII masker**: hides personal data (names, email addresses) in text. Declared `pii(...)`
  fields are masked by schema and profile rules alone; the optional model also finds personal
  data in free text.
* **Prompt-injection guard**: scores text an agent is about to store for instructions aimed at
  a later reader model ("ignore previous instructions").

## What each capability does and where it is switched

| Capability | Granularity | Exact switch | Default | When off |
|---|---|---|---|---|
| **Aggregate embeddings & vector search** | Per field & per index in `.olv`; per query; server HNSW env vars | `index <name> vector on <Type>(f1, f2 [pii]) [using lexical\|<model>]`; query `exact: true`, `ef_search`; `OLIVIADB_VECTOR_*` | No vector indexes | Standard key reads, listings, and BM25 text search only |
| **Embedding model** | Server-wide (`config.json` / container) or per vector index (`using lexical`) | `"models": {"embedder": "bge-small-en-v1.5" \| "all-MiniLM-L6-v2" \| "lexical" \| {"provider": "openai", ...}}`; Docker `OLIVIADB_MODELS_EMBEDDER` / `OLIVIADB_MODELS_BLOCK` | `lexical` (`oliviadb-hash-v1`, 256-dim word hashing) | Word hashing only; no semantic paraphrasing |
| **Reranker** | Server-wide (`models.reranker`); **per query** on aggregate vector search (`rerank: true`); automatic on memory recall | `"models": {"reranker": true \| false \| {"provider": "cohere", ...}}`; Docker `OLIVIADB_MODELS_RERANKER=1\|0`; stdio `oliviadb-mcp --models --no-rerank`; vector search body `"rerank": true` | `false` without `models` block (`true` inside a `models` block) | Candidates stay in fused / cosine order |
| **PII masker** | **Per field** (`pii(...)`), **per profile** (`mask`, `pii masked`), and **server-wide** NER model (`models.masker`) | `.olv` `pii(class)`, `mask T.f redact\|token\|partial(N)\|partial(N, fixed)`, `pii masked [on Agg]`; server `"models": {"masker": true \| false}`; Docker `OLIVIADB_MODELS_MASKER=1\|0`; external `"send_masked": true` | Schema/profile rules always active; NER model off without `models` block | Deterministic profile masks still apply to aggregate fields; free-text NER masking and undeclared-mention erasure detection are off |
| **Prompt-injection detector (guard)** | **Server-wide** on agent-memory episodes (`memory_remember`) | `"models": {"guard": true \| false}`; Docker `OLIVIADB_MODELS_GUARD=1\|0`; stdio `oliviadb-mcp --models` | `false` without `models` block (`true` inside a `models` block) | Episode text is not scored; every memory tool marks episodes `"trust": "unchecked"` and recall adds an unchecked notice |

!!! note "Where the injection detector applies"
    The prompt-injection guard scores **agent-memory episodes and facts** at write time
    (`POST /v1/memory/remember`, `POST /v1/memory/facts` and MCP `memory_remember`, `memory_assert`):
    a fact is scored on its value and on its entity and attribute names, and a fact written with a
    flagged episode is flagged with it. There is no per-field injection
    detector on native aggregate fields: protect aggregate fields with access profiles
    (`fields(...)`, `except`, `rows`, `mask`, `pii masked`) and always treat retrieved text as
    untrusted data rather than instructions.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/runbook-ai-core.svg"

<figcaption>Schema and profile declarations decide per-field vector indexing and masking; the server's <code>models</code> block chooses lexical defaults, offline CPU weights, or an external OpenAI/Cohere service.</figcaption>
</figure>

## Prerequisites

You need `oliviadb-server` and `oliviadb` on your `PATH` ([Run the server](run.md)), plus
`curl`, `openssl`, and `python3`. Steps 1–2 run with the standard build (no model weights
required); step 3 onward shows how to enable the built-in CPU models or external services.

## 1. Declare per-field vector search and PII masking (`catalog.olv`)

What this step does: writes a schema that indexes only public text fields (`title`, `body`) into
a vector index, marks `author_email` as `pii(email)`, and defines two profiles — `editor` (full
access) and `reader` (every `pii` field masked on `Knowledge`).

<!-- test: guide-ai-core/catalog.olv -->
```text
schema catalog version 1

aggregate Knowledge {
  key id: string(12)

  child Article [no: int32] unique {
    1 title:        string(80)
    2 body:         text
    3 author_email: string(80)  pii(email)
    4 topic:        string(16)
  }
}

index articles_vec vector on Knowledge/Article(title, body) using lexical

profile editor for service "editor" {
  consistency strong
  get    Knowledge/{id}/**
  insert Knowledge
  insert Knowledge/{id}/Article
  search Knowledge by text budget 2000 tokens
}

profile reader for agent "reader" {
  consistency strong
  pii masked on Knowledge
  get    Knowledge/{id}/**
  search Knowledge by text budget 1000 tokens
}
```

Every syntax element in `catalog.olv`:

* `schema catalog version 1`: schema name and version.
* `aggregate Knowledge { key id: string(12) ... }`: root aggregate with a 12-character key.
* `child Article [no: int32] unique`: child record under `Knowledge`, uniquely keyed by `no`
  (`Knowledge/<id>/Article/<no>`).
* `1 title: string(80)`, `2 body: text`, `3 author_email: string(80) pii(email)`,
  `4 topic: string(16)`: numbered fields. Field numbers (`1`–`4`) identify fields across schema
  revisions; `pii(email)` classifies `author_email` as personal data.
* `index articles_vec vector on Knowledge/Article(title, body) using lexical`: turns vector
  indexing **on** for `title` and `body` only (`author_email` and `topic` are not embedded).
  `using lexical` pins this index to the built-in 256-dimension hashing embedder
  (`oliviadb-hash-v1`) so it works without downloading weights; omit `using lexical` (or name
  the configured model) to use `models.embedder`. To turn vector indexing **off** for a field,
  remove that field from the parentheses; to turn the index off completely, remove the `index`
  declaration.
* `pii masked on Knowledge`: masks every `pii`-annotated field on `Knowledge` for the `reader`
  profile (`[masked]`), without requiring any ML model. Use `pii masked` (without `on ...`) to
  mask `pii` fields across every aggregate in the schema.
* `search Knowledge by text budget 1000 tokens`: required alongside `get` for both BM25 text
  search and `POST /v1/vector-search/<index>`.

### Safety check: `pii` fields are refused from vector indexes unless opted in

A field marked `pii` cannot be embedded accidentally. `oliviadb schema check` rejects a vector
index over a `pii` field unless you explicitly write `pii` next to that field in the index
declaration (for example `index dir_vec vector on Directory(summary, display_name pii)`):

<!-- test: schema-ai-core/01-pii-refused.bad.olv -->
```text
schema catalog version 1

aggregate Knowledge {
  key id: string(12)
  child Article [no: int32] unique {
    1 title:        string(80)
    2 author_email: string(80)  pii(email)
  }
}

index bad_vec vector on Knowledge/Article(title, author_email) using lexical
```

`oliviadb schema check` refuses this schema with:

<!-- test: schema-ai-core/01-pii-refused.bad.err -->
```text
author_email: personal data; add pii to this index part to allow embedding
```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, write a .olv schema for our knowledge base with a vector
    index over the title and body fields only, author_email as pii(email), a service profile and
    an agent profile with "pii masked on" our aggregate. Run oliviadb schema check and profile
    check, and confirm that adding author_email to the index is refused unless it is written with
    the pii opt-in.
    ```

## 2. Run vector search, verify per-field masking, and inspect active models

What this step does: validates `catalog.olv`, starts `oliviadb-server` with an explicit HNSW
cache allowance (`OLIVIADB_VECTOR_CACHE_MIB=64`), inserts two articles, runs filtered vector
search waiting for the write's `min_version`, verifies `reader` sees `[masked]` for
`author_email`, and queries MCP `server/discover` + `memory_recall` to confirm how the server
reports inactive models and unchecked episodes.

<!-- test: guide-ai-core/01-run.sh -->
```sh
oliviadb schema check catalog.olv
oliviadb profile check catalog.olv

openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 365 \
  -subj /CN=localhost -addext subjectAltName=DNS:localhost,IP:127.0.0.1 \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key -out server.pem 2>/dev/null

(umask 077; openssl rand -hex 24 > editor.key; openssl rand -hex 24 > reader.key)
hash() { oliviadb-server --hash-key "$(cat "$1.key")"; }

cat > config.json <<JSON
{
  "listen": "127.0.0.1:8443",
  "dir": "data",
  "tls": {"cert": "server.pem", "key": "server.key"},
  "schema": "catalog.olv",
  "api_keys": [
    {"id": "ed-1", "sha256": "$(hash editor)", "tenant": "acme", "principal": "editor",
     "scopes": ["read", "write"]},
    {"id": "rd-1", "sha256": "$(hash reader)", "tenant": "acme", "principal": "reader",
     "scopes": ["read", "write"]}
  ]
}
JSON

OLIVIADB_VECTOR_CACHE_MIB=64 oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 150); do curl -fsS --cacert server.pem https://localhost:8443/readyz >/dev/null 2>&1 && break; sleep 0.2; done
curl -fsS --cacert server.pem https://localhost:8443/readyz >/dev/null

cat > core.env <<ENV
export OLIVIADB_URL=https://localhost:8443
export CURL_CA_BUNDLE=$PWD/server.pem
export EDITOR_KEY=\$(cat $PWD/editor.key)
export READER_KEY=\$(cat $PWD/reader.key)
ENV
```

<!-- test: guide-ai-core/02-vector-and-masking.sh -->
```sh
. ./core.env

# 1. Insert Knowledge/K1 and two articles as editor; capture the latest commit version.
curl -fsS -X POST "$OLIVIADB_URL/v1/aggregates/Knowledge/K1" \
  -H "Authorization: Token $EDITOR_KEY" -H 'Content-Type: application/json' \
  -d '{"fields":{}}' >/dev/null

curl -fsS -X POST "$OLIVIADB_URL/v1/aggregates/Knowledge/K1/Article/1" \
  -H "Authorization: Token $EDITOR_KEY" -H 'Content-Type: application/json' \
  -d '{"fields":{"title":"Ice safety","body":"Check lake ice thickness before walking across.","author_email":"ada@example.com","topic":"outdoors"}}' >/dev/null

VER=$(curl -fsS -X POST "$OLIVIADB_URL/v1/aggregates/Knowledge/K1/Article/2" \
  -H "Authorization: Token $EDITOR_KEY" -H 'Content-Type: application/json' \
  -d '{"fields":{"title":"Tax filing","body":"Submit annual tax returns before April.","author_email":"ben@example.com","topic":"finance"}}' \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)["version"])')

# 2. Vector search waiting for min_version, filtered by topic="outdoors".
curl -fsS -X POST "$OLIVIADB_URL/v1/vector-search/articles_vec" \
  -H "Authorization: Token $EDITOR_KEY" -H 'Content-Type: application/json' \
  -d "{\"query\":\"Ice safety\",\"filter\":{\"topic\":\"outdoors\"},\"limit\":2,\"min_version\":\"$VER\",\"wait_ms\":4000}" \
  | python3 -c '
import json, sys
r = json.load(sys.stdin)
assert r["results"][0]["path"] == "Knowledge/K1/Article/1", r
assert r["results"][0]["fields"]["author_email"] == "ada@example.com", r
assert r["search_method"] in ("exact", "hnsw"), r
print("editor vector search ok:", r["results"][0]["path"], "method =", r["search_method"])
'

# 3. Same vector search over MCP as reader (pii masked on Knowledge): author_email is redacted.
curl -fsS "$OLIVIADB_URL/mcp" \
  -H "Authorization: Token $READER_KEY" -H 'Content-Type: application/json' \
  -H 'MCP-Protocol-Version: 2026-07-28' -H 'Mcp-Method: tools/call' -H 'Mcp-Name: aggregate_vector_search' \
  -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{
        \"_meta\":{\"io.modelcontextprotocol/protocolVersion\":\"2026-07-28\"},
        \"name\":\"aggregate_vector_search\",
        \"arguments\":{\"index\":\"articles_vec\",\"query\":\"Ice safety\",\"filter\":{\"topic\":\"outdoors\"},\"limit\":2,\"min_version\":\"$VER\",\"wait_ms\":4000}}}" \
  | python3 -c '
import json, sys
r = json.load(sys.stdin)["result"]["structuredContent"]
fields = r["results"][0]["fields"]
assert fields["author_email"] == "[masked]", fields
assert "ada@example.com" not in json.dumps(r)
print("reader masked vector search ok: author_email =", fields["author_email"])
'

# 4. Inspect active models through MCP server/discover.
curl -fsS "$OLIVIADB_URL/mcp" \
  -H "Authorization: Token $READER_KEY" -H 'Content-Type: application/json' \
  -H 'MCP-Protocol-Version: 2026-07-28' -H 'Mcp-Method: server/discover' \
  -d '{"jsonrpc":"2.0","id":2,"method":"server/discover","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}}' \
  | python3 -c '
import json, sys
m = json.load(sys.stdin)["result"]["_meta"]["io.oliviadb/models"]
assert m["embedder"] == "oliviadb-hash-v1" and m["meaning_search"] is False, m
assert m["reranker"] is None and m["guard"] is None and m["masker"] is None, m
print("models status ok:", m)
'

# 5. With guard off (default), remembered episodes are marked trust: "unchecked".
curl -fsS -X POST "$OLIVIADB_URL/v1/memory/remember" \
  -H "Authorization: Token $READER_KEY" -H 'Content-Type: application/json' \
  -d '{"step_id":"g-1","thread":"t1","text":"Winter safety guide published."}' >/dev/null
curl -fsS -X POST "$OLIVIADB_URL/v1/memory/recall" \
  -H "Authorization: Token $READER_KEY" -H 'Content-Type: application/json' \
  -d '{"query":"Winter safety guide","budget":300,"only_matches":true}' \
  | python3 -c '
import json, sys
r = json.load(sys.stdin)
assert any(i.get("trust") == "unchecked" for i in r["items"]), r
print("unchecked episode notice verified")
'
```

Equality `filter` is the simple case. `where` takes the conditions of a listing (`eq`, `ne`,
`gt`, `ge`, `lt`, `le`, `and`, `or`, `not`) and applies them inside the search, so a selective
condition still returns `limit` results when that many match. The answer's `examined` and
`matched` say how many candidates were tested and how many passed.

<!-- test: guide-ai-core/02a-where.sh -->
```sh
. ./core.env

curl -fsS -X POST "$OLIVIADB_URL/v1/vector-search/articles_vec" \
  -H "Authorization: Token $EDITOR_KEY" -H 'Content-Type: application/json' \
  -d '{"query":"Ice safety","where":{"or":[{"topic":"outdoors"},{"topic":"travel"}],"not":{"topic":"finance"}},"limit":2,"wait_ms":4000}' \
  | python3 -c '
import json, sys
r = json.load(sys.stdin)
assert [x["path"] for x in r["results"]] == ["Knowledge/K1/Article/1"], r
assert r["matched"] == 1 and r["examined"] >= 1, r
print("where search ok: matched =", r["matched"])
'
```

### Tuning or disabling HNSW on aggregate vector indexes

Every HNSW parameter is controlled by environment variables read at startup (verified in
`open/crates/oliviadb-server/src/native/vector/hnsw.rs`):

| Environment variable | Range | Default | Effect |
|---|---|---|---|
| `OLIVIADB_VECTOR_CACHE_MIB` | `0`–`32768` | `3072` | Estimated in-memory graph allowance (MiB), split equally across vector indexes. Set `0` to disable HNSW graphs and always run exact scans. |
| `OLIVIADB_VECTOR_M` | `4`–`64` | `32` | Outgoing links per vertex in upper layers (base layer allows `2 * M`). |
| `OLIVIADB_VECTOR_EF_CONSTRUCTION` | `M`–`1024` | `128` | Graph build search breadth. |
| `OLIVIADB_VECTOR_EF_SEARCH` | `1`–`16384` | `8192` | Maximum adaptive search breadth when a query omits `ef_search`. |
| `OLIVIADB_VECTOR_FALLBACK_ROWS` | `0`–`1000000` | `250000` | Largest tenant size that falls back to an exact scan if a filtered HNSW traversal finds too few matches (`0` disables fallback and returns `"complete": false`). |

Per-query overrides on `POST /v1/vector-search/<index>` (and MCP `aggregate_vector_search`):
`"exact": true` forces an exact scan; `"ef_search": N` (`1`–`4096`, cannot combine with `exact`)
pins breadth; `"rerank": true` asks the configured reranker to reorder up to `max(80, limit)`
eligible candidates (returning `rerank_score` alongside `distance`).

Sets of at most 1024 records per tenant, `subject`-sealed aggregates, indexes with explicit
`pii` opt-ins, and callers with field restrictions or row rules automatically use exact scans
so hidden vectors never influence graph traversal.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add a vector index on the non-PII description fields of
    our product aggregate, verify with oliviadb schema check that PII fields are excluded, and
    write a test calling POST /v1/vector-search/<index> with min_version to confirm read-your-
    writes freshness and masked output under a restricted agent profile.
    ```

## 3. Switch built-in CPU models on and off

To move from lexical hashing to in-process CPU models, build with `--features
oliviadb-server/models` (already compiled into the container image `ghcr.io/oliviadb/oliviadb`),
fetch the weights once, and add a `models` block to `config.json`.

### Fetch the pinned weights

```sh
tools/fetch-models.sh --server ./models
```

Options verified in `tools/fetch-models.sh`:

* Last argument (`DEST`): destination directory (default `$OLIVIADB_MODELS`, else
  `~/.cache/oliviadb-models`).
* `--server`: downloads all five server-supported models (`bge-small`, `minilm`,
  `ce-minilm-l6`, `bert-ner`, `pi-deberta`), checks every file's SHA-256 against
  `tools/models.json`, and writes a `NOTICE` licence file beside each model.
* `--only DIR,...`: downloads only selected models (for example `--only bge-small` for the
  embedder alone).

### Configure `config.json` (or container environment variables)

Exact keys of the `models` block (verified in `open/crates/oliviadb-server/src/models.rs`):

```json
{
  "models": {
    "dir": "./models",
    "embedder": "bge-small-en-v1.5",
    "reranker": true,
    "guard": true,
    "masker": true
  }
}
```

| Key | Default inside `models` | Values |
|---|---|---|
| `dir` | `$OLIVIADB_MODELS` or `~/.cache/oliviadb-models` | Path to fetched weights (relative to `config.json`). |
| `embedder` | `"bge-small-en-v1.5"` | `"bge-small-en-v1.5"` (384 dims), `"all-MiniLM-L6-v2"` (384 dims), `"lexical"`, or an external provider object (step 4). |
| `reranker` | `true` | `true` (`ms-marco-MiniLM-L6-v2`), `false`, or an external `cohere` provider object. |
| `guard` | `true` | `true` (`deberta-v3-base-prompt-injection-v2`, scores episodes on write; risk `>= 0.5` flags `"flagged": true` and withholds text), or `false`. |
| `masker` | `true` | `true` (PII rules + `dslim/bert-base-NER` for free-text masking, undeclared-person erasure mentions at confidence `>= 0.8`, and `send_masked`), or `false`. |

In the container image (`docker/entrypoint.sh`), the same switches are environment variables:

```sh
docker run -d --name oliviadb -p 8443:8443 \
  -v oliviadb-data:/data \
  -v "$PWD/models:/models:ro" \
  -e OLIVIADB_MODELS=/models \
  -e OLIVIADB_MODELS_EMBEDDER=bge-small-en-v1.5 \
  -e OLIVIADB_MODELS_RERANKER=1 \
  -e OLIVIADB_MODELS_GUARD=1 \
  -e OLIVIADB_MODELS_MASKER=1 \
  ghcr.io/oliviadb/oliviadb:main
```

Set any of `OLIVIADB_MODELS_RERANKER`, `OLIVIADB_MODELS_GUARD`, or `OLIVIADB_MODELS_MASKER` to
`0` to switch that model off without mounting its files.

### Re-indexing when you switch embedder or masker

* Turning **`reranker`** or **`guard`** on or off takes effect on restart with no re-index.
* Changing **`embedder`** or **`masker`** changes what the agent-memory recall index stores.
  With existing memory data, `oliviadb-server` refuses to start until you re-index while the
  server is stopped:

```sh
oliviadb-server memory-index reindex --config config.json
```

The command is resumable and leaves all stored episodes and facts intact. Aggregate vector
indexes record their model fingerprint automatically and rebuild in the background on startup
after a model change.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, switch our server from lexical hashing to the built-in
    bge-small embedder: build or use the image with the models feature, run tools/fetch-models.sh
    --only bge-small ./models, set models.dir, embedder, and reranker/guard/masker false in
    config.json (or the OLIVIADB_MODELS_* variables in the container), run oliviadb-server
    memory-index reindex --config config.json while stopped, restart, and verify with MCP
    server/discover that meaning_search is true.
    ```

## 4. Replace the embedder or reranker with an external service

When you need a larger or multilingual embedder, Ollama on the same host, or a company-approved
provider (Amazon Bedrock, Azure OpenAI, Vertex AI via a LiteLLM proxy), replace `embedder`
and/or `reranker` with a provider object (no `--features models` build required unless you also
enable `guard` or `masker` for `send_masked`):

```json
{
  "models": {
    "guard": false,
    "masker": true,
    "dir": "./models",
    "embedder": {
      "provider": "openai",
      "url": "https://litellm.internal/v1/embeddings",
      "model": "titan-embed-v2",
      "dims": 1024,
      "api_key_env": "LITELLM_KEY",
      "send_masked": true,
      "batch": 64,
      "timeout_ms": 10000,
      "budget_ms": 20000,
      "retries": 2,
      "concurrency": 4
    },
    "reranker": {
      "provider": "cohere",
      "url": "https://litellm.internal/v1/rerank",
      "model": "cohere-rerank",
      "api_key_env": "LITELLM_KEY",
      "send_masked": true
    }
  }
}
```

Verified rules (`open/crates/oliviadb-server/src/models_external.rs`):

* `api_key_env` names an environment variable read once at startup and never logged.
* Plain `http://` with a key to a non-loopback host is refused at startup unless
  `"insecure_http": true`; supply `"ca_file"` for a private TLS CA.
* `"send_masked": true` masks personal data locally before sending text to the external service
  and requires `"masker": true`.
* In the container image, pass the full JSON block via `OLIVIADB_MODELS_BLOCK` (mutually
  exclusive with `OLIVIADB_MODELS`).
* Monitor health via `GET /v1/admin/stats` (`models.embedder` / `models.reranker`: `calls`,
  `failures`, `consecutive_failures`, `last_error`) and `/healthz` / `/readyz` (`models_failing`
  appears after 3 consecutive failures; it names the role, the model id and the count only, since the
  probes need no authentication). An error to a caller names the service by its role ("the embedder
  model service answered 400"), never its address or its answer; the address and the first 300
  bytes of the answer go to the server's log.

For complete runnable LiteLLM and Ollama examples tested in CI (`guide-models`), see
[Models: your own models](models.md#your-own-models-openai-compatible-litellm-bedrock).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, point models.embedder at our OpenAI-compatible endpoint
    (provider "openai", url, model, dims, api_key_env, send_masked true with masker on). Start the
    server with the key in the environment, and verify with GET /v1/admin/stats that
    models.embedder.calls increases and failures stays 0 after a remember and a recall.
    ```

## 5. Models, resources, and offline / air-gapped use

### Built-in server models (`tools/models.json`)

| Role | Directory | Model | Licence | Parameters | Weights on disk |
|---|---|---|---|---:|---:|
| Embedder (default) | `bge-small` | `BAAI/bge-small-en-v1.5` | MIT | 33.4M | ~134 MB |
| Embedder (smaller) | `minilm` | `sentence-transformers/all-MiniLM-L6-v2` | Apache-2.0 | 22.7M | ~91 MB |
| Reranker | `ce-minilm-l6` | `cross-encoder/ms-marco-MiniLM-L6-v2` | Apache-2.0 | 22.7M | ~91 MB |
| PII NER masker | `bert-ner` | `dslim/bert-base-NER` | MIT | 108M | ~434 MB |
| Injection guard | `pi-deberta` | `protectai/deberta-v3-base-prompt-injection-v2` | Apache-2.0 | 184M | ~746 MB |

### Memory and disk planning

* **Disk**: fetching `--server` downloads all five directories (~1.5 GB total). Fetch only the
  models you enable (`--only bge-small,bert-ner`) to keep images and volumes small.
* **RAM**: the weights of the loaded models are held in memory, with activations and buffers on
  top. With all four models active (embedder + reranker + NER masker + injection guard), plan
  for **at least 2.5 GiB of RAM** ([Models: resources](models.md#resources)). Switching
  `"guard": false` or `"masker": false` frees the largest shares; switching
  `"reranker": false` removes the cross-encoder step from recall.
* **Vector index RAM**: bound aggregate HNSW graph memory separately with
  `OLIVIADB_VECTOR_CACHE_MIB` (default `3072` MiB; `0` disables in-memory graphs).

### Offline and air-gapped deployment checklist

`oliviadb-server` and `oliviadb-mcp` **never** download models over the network. To deploy in
an air-gapped environment:

1. **On a connected staging machine**, fetch only the models you plan to run:
   ```sh
   tools/fetch-models.sh --only bge-small,ce-minilm-l6,bert-ner,pi-deberta ./models-bundle
   ```
   The script verifies every file's SHA-256 against `tools/models.json` and writes `NOTICE`
   files for compliance.
2. **Transfer `./models-bundle`** (including `NOTICE` files) into your air-gapped environment
   or bake it into an internal artifact volume.
3. **Mount read-only** (`-v /srv/oliviadb/models:/models:ro` or set `"models": {"dir":
   "/srv/oliviadb/models", ...}` in `config.json`). Set any model you did not bundle to
   `false` (`0` in container env vars), because a missing or corrupted file intentionally stops
   startup.
4. **Verify after startup** by calling `POST /mcp` `server/discover` and confirming
   `_meta["io.oliviadb/models"]` lists the exact loaded models and `meaning_search: true`. If
   you migrated an existing memory store from lexical hashing, run
   `oliviadb-server memory-index reindex --config config.json` while the server is stopped first.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, prepare an offline model bundle with only bge-small and
    bert-ner (guard and reranker off), update config.json with the models block, run
    oliviadb-server memory-index reindex --config config.json while stopped, restart the
    server, and confirm via MCP server/discover that bge-small-en-v1.5 and the masker are
    active while reranker and guard are null.
    ```

## Next steps

* [Models reference](models.md): detailed LiteLLM, Bedrock, and Ollama examples, plus error
  handling (`502` vs `503`).
* [Built-in models: evaluation](models-evaluation.md): public dataset scores and model selection
  notes.
* [Aggregate vector search reference](vector-search.md): SQL `vector_search()`, native route
  `0x09`, and HNSW fallback details.
