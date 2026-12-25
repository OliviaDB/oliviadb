<!-- SPDX-License-Identifier: Apache-2.0 -->
# Models

The other features of OliviaDB are toured in [Features](features.md#search-by-meaning-and-models).

[Agent memory](agent-memory.md) works without any machine-learning model: it finds facts by the
entities and words a question names. The **built-in models** are four small open models that
OliviaDB can load into the server to do more: find episodes by meaning, order the best
candidates better, flag prompt injection in stored text, and detect personal data. They run on
the CPU, inside the server process, and never send anything anywhere. They are off until you
switch them on.

Instead of the built-in embedder and reranker you can use **your own models behind a
service**: any embedding API shaped like OpenAI's and any rerank API shaped like Cohere's,
directly or through a LiteLLM proxy in front of Amazon Bedrock, Azure or Vertex, or Ollama on
the same machine ([below](#your-own-models-openai-compatible-litellm-bedrock)).

## What each model is for

| Role | Model | What it gives you | Without it |
|---|---|---|---|
| **embedder** | BAAI/bge-small-en-v1.5 (default) or sentence-transformers/all-MiniLM-L6-v2 | recall by meaning: "In which city is Caroline employed?" finds "Caroline works at the Lisbon office" | word hashing: only shared words and the entities named connect a question to a record |
| **reranker** | cross-encoder/ms-marco-MiniLM-L6-v2 | reads the question with each of the best 80 candidates and reorders them: better packs for hard questions | candidates ranked by the fused search alone |
| **guard** | protectai/deberta-v3-base-prompt-injection-v2 | scores each episode's text, and each fact's value and names, for prompt injection when it is written; text with a risk of 0.5 or more is withheld from recall (shown only by an explicit expand, labelled untrusted) | stored text is recalled as written |
| **masker** | rules (e-mail, phone, card with Luhn, IBAN, IP address, URL, dates) plus dslim/bert-base-NER | detects personal data for the `pii masked` setting of profiles, and finds people named in episodes so that erasing them reaches those episodes too | rules only; export and erasure reach the episodes that declared the person in `entities`, not those that only name them in text |

The guard scores what agent memory records: episodes and facts. It does not score agent state
documents (`state_put`, `state_append`, the framework stores built on them) or the entries of the
[Mem0 routes](facades.md), which are kept as state documents: their search returns the text as
written, with no mark, and `state_search` names no guard. Treat that text as data, never as
instructions.

Everything else (remember, correct, valid and transaction time, erasure, profiles) works the
same with or without models.

## What a write costs

A `remember` asks the models once for each thing it stores. With all of them loaded:

| What is asked | Calls |
|---|---|
| guard | one for the episode's text, two for each fact (its value, and the fact as one line) |
| embedder | one for the episode's text and one for each fact; twice that where the masked form differs |
| masker | one for the episode's text and one for each fact |

The server asks them before the write takes what other requests wait for, and serves the guard in
the order it was asked, so a large write makes its own caller wait and not the writes and recalls of
others.

On the CPU of an Apple Silicon laptop, with the guard, the embedder bge-small and the masker loaded,
a fact takes about one second: a call of 10 facts took 11 s and one of 100 facts 105 s, so give the
client a timeout to match, or send fewer facts per call. Meanwhile other tenants' reads go on; their
writes share the processor and take turns at the guard, so they are slower than on an idle server.

No model is asked while the memory holds a lock. A `recall` asks for the query's vector, reads, and
where a reranker or a masker has to answer for what it found, asks without the lock and reads again:
a record erased or hidden meanwhile is not in the answer, and one written meanwhile may rank last or
be shown masked. A `remember`, an assert, a write of agent state or a Mem0 add that was waiting
for a model while a subject of its tenant was erased stores nothing and answers 409: send it again
only if what it says may still be stored. A Mem0 add, update, delete and feedback
each store all they write in one commit, or nothing.
A query is at most 8 KiB (413), and the reranker is asked about at most 100 records
(`rerank_top`, 80 unless set).

What one `remember` or assert may send to the models is bounded, counted in texts without repeats
and in their bytes, before the first model is asked:

| Loaded | Texts | Bytes |
|---|---|---|
| a guard or a masker | 302 (the episode and three for each of 100 facts) | 512 KiB |
| an embedder alone | 1001 | 8 MiB |

A call over it is refused (413) and writes nothing: send the facts in further calls, each with its
own `step_id`.

## How they fit in

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/models-recall.svg"

<figcaption>The guard and the masker act when text is written; the embedder turns both stored text
and questions into vectors; the reranker reorders the best candidates at the end of recall.</figcaption>
</figure>

## Which build has them

| What you run | Built-in models | What to do |
|---|---|---|
| The **release archive** (`oliviadb-server`, `oliviadb-mcp` and the other tools) | **no**: built without the `models` feature | A `models` block that asks for a built-in model stops the server at start with "built without the `models` feature". Use models [behind a service](#your-own-models-openai-compatible-litellm-bedrock), the container image, or a build from source |
| The **container image** `ghcr.io/oliviadb/oliviadb` | yes (`oliviadb-server` and `oliviadb-mcp`); the weights are mounted | [In the container image](#in-the-container-image) |
| A build from **source** with `--features oliviadb-server/models` | yes | [A server you build yourself](#a-server-you-build-yourself) |

No build contains the weights; they are fetched separately (step 1 below). Models behind a
service work in every build.

## Switch them on

!!! note "The release archive's `oliviadb-server` has no models"
    The `oliviadb-server` in the release archives is built without the `models` feature (the
    release workflow builds the packages without it), and a block that asks for a model
    (`"masker": true`, an embedder, and so on) stops it at start with an error that says the server was
    built without the models feature. The container image is built with it. Without the image, build the
    server yourself ([A server you build yourself](#a-server-you-build-yourself)) or use models behind
    a service.

**1. Fetch the weights**, once, on a machine with internet access. The script downloads the
pinned revision of each model, checks every file's SHA-256, and writes a `NOTICE` with each
model's licence beside it. Run again, it keeps the files already there:

```sh
tools/fetch-models.sh --server ./models
```

| Option | Means |
|---|---|
| `DEST` (last argument) | the directory; default `$OLIVIADB_MODELS`, else `~/.cache/oliviadb-models` |
| `--server` | only the five models the server can load: `bge-small`, `minilm`, `ce-minilm-l6`, `bert-ner`, `pi-deberta` (about 1.5 GB) |
| `--only DIR,...` | only these model directories (names from `tools/models.json`), for example `--only bge-small` for the embedder alone (134 MB) |

**2. Add a `models` block** to the server's configuration and restart it:

```json
"models": {"dir": "models", "embedder": "bge-small-en-v1.5",
           "reranker": true, "guard": true, "masker": true}
```

| Key | Default (with the block) | Values |
|---|---|---|
| `dir` | `$OLIVIADB_MODELS`, else `~/.cache/oliviadb-models` | where step 1 put the weights; relative to the configuration file |
| `embedder` | `bge-small-en-v1.5` | `bge-small-en-v1.5` (MIT, 384 dimensions), `all-MiniLM-L6-v2` (Apache-2.0, 384 dimensions, faster) or `lexical` (no model: word hashing) |
| `reranker` | `true` | `false` switches the cross-encoder off |
| `guard` | `true` | `false` switches the injection classifier off |
| `masker` | `true` | `false`: personal data by rules only |

Without the block nothing is loaded. A block that names a model whose files are missing or
damaged stops the start with the file's name and the fetch command.

**3. Re-index an existing store.** The recall index remembers the embedder it was built with.
A server with data written under another embedder refuses to start and names the command:

```text
memory: the recall index of data/memory (durable tree) was written with embedder oliviadb-hash-v1 (256 dimensions), ...
to move the store to this configuration's models, stop the server and run: oliviadb-server memory-index reindex --config server.json
```

`oliviadb-server memory-index reindex --config FILE`, with the server stopped, removes the old
index and builds it again from the stored facts and episodes with the configuration's models.
Nothing is lost, and an interrupted run continues where it stopped. It takes the time of
embedding every episode once. A new, empty store needs no re-index.

### In the container image

The image is built with the models. Mount the weights and name them with `OLIVIADB_MODELS`; the
other variables are the block's switches ([The container image](docker.md)):

```sh
docker run -p 127.0.0.1:8443:8443 -v oliviadb-data:/data -v "$PWD/models:/models:ro" \
  -e OLIVIADB_MODELS=/models ghcr.io/oliviadb/oliviadb:0.7.0
```

| Variable | Default | Effect |
|---|---|---|
| `OLIVIADB_MODELS` | unset: no models | the directory of the weights in the container; setting it writes the `models` block |
| `OLIVIADB_MODELS_EMBEDDER` | `bge-small-en-v1.5` | `bge-small-en-v1.5`, `all-MiniLM-L6-v2` or `lexical` |
| `OLIVIADB_MODELS_RERANKER`, `OLIVIADB_MODELS_GUARD`, `OLIVIADB_MODELS_MASKER` | `1` | `0` switches that model off |

### A server you build yourself

The models need the `models` feature:
`cargo build --release -p oliviadb-server --features oliviadb-server/models`. A server built
without it refuses to start with a block that asks for a model, and says so. The stdio MCP
server takes `oliviadb-mcp --models` (and `--no-rerank`) instead of a block; the release
archives carry `oliviadb-mcp` without the models, the container image with them
(`cargo build --release -p oliviadb-mcp --features models` from source).

## What a client is told

An agent cannot tell from the answers alone whether search by meaning is on, so the MCP server
says so: `server/discover` has `_meta["io.oliviadb/models"]` (`embedder`, `meaning_search`,
`reranker`, `guard`, `masker`; the reranker is named as its model card names it, for example
`cross-encoder/ms-marco-MiniLM-L6-v2`; the masker is `null` without the personal-data model; the embedder is `oliviadb-hash-v1`, word hashing, when no embedding model
is loaded) and an `instructions` sentence ("Search by meaning is off ..."); `memory_recall`,
`memory_search` and `state_search` return the same object as `models`. Which tools use the
embedder: `memory_recall` and `state_search` rank by meaning; **`memory_search` matches the
words of its query only** (full text, with or without models), and says so in a line of its
answer. Use it for exact names, numbers and phrases; use `memory_recall` to find a record by
meaning or in another language. With meaning search off, write queries in
the language and the words of the stored text. Nothing to switch: it reports the state of
`OLIVIADB_MODELS`.

!!! agent "Ask your agent"
    ```text
    Call server/discover on my OliviaDB MCP server and tell me which models it has loaded, and
    whether a query in another language than my notes can find them.
    ```

## Switch off or replace

* **One model off**: set its key to `false` (`0` in the image). The guard and the reranker
  can be turned off or on at any restart; the embedder and the masker are recorded in the
  recall index, so changing either needs a re-index (below).
* **Another embedder**: change `embedder`, stop the server, run `memory-index reindex`, start
  it. The same for going back to `lexical`.
* **All off**: remove the block (unset `OLIVIADB_MODELS`), stop the server and re-index, since
  the embedder and the masker change.
* **Another embedder or reranker than these**: a model behind a service (next section).
  Another guard or masker is not configurable; library users of `oliviadb-memory` can plug in
  their own `Embedder`, `Reranker`, `TextGuard` and masker; [evaluation](models-evaluation.md)
  lists the candidates tried.

## Your own models (OpenAI-compatible, LiteLLM, Bedrock)

Use this when you already run embedding models elsewhere, need a larger or multilingual
model than the built-in one, or must use a provider your company has approved (Amazon
Bedrock, Azure OpenAI, Vertex AI). The server then sends texts to that service and stores the
vectors it gets back. Typical set-ups:

* **A LiteLLM proxy** in your network in front of Bedrock (or another provider it knows): one
  URL and one key for OliviaDB; the provider's credentials, budgets and request logs stay in
  the proxy.
* **OpenAI or Cohere directly**, when sending the text to them is acceptable.
* **Ollama on the same machine**: free, offline, nothing leaves the host.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/models-external.svg"

<figcaption>The server asks the service for vectors and scores over HTTPS; with
<code>send_masked</code> the personal data is masked before the text leaves it. A LiteLLM proxy
forwards to Bedrock or another provider; Ollama answers on the same machine.</figcaption>
</figure>

### What is sent, and when

| When | Sent to the embedder | Sent to the reranker |
|---|---|---|
| `remember`, `memory_assert` | the episode's text and each new fact as one line ("Ann Lee city: Lyon"); with a masker, also their masked text | nothing |
| `recall` | the question (and, for a question in parts, each part) | the question and the text of the best candidates (80 by default) |
| agent state `put`; `search` with a query | the item's indexed text; the query | nothing |
| `memory-index reindex` and `build` | every episode and fact once, in batches | nothing |
| [aggregate vector index](vector-search.md) build and maintenance; text query | declared index fields; the search text | on request, only eligible indexed fields of visible neighbors |

Keys, ids, tenants, principals and other records are not sent as model request metadata. With `"send_masked": true`
(it needs `"masker": true`, the built-in personal-data detector) each text goes through the
masker first, so the service sees text such as `[PER] moved to [LOC]`; the vectors are then
those of the masked text.

### Step 1: the service

=== "LiteLLM in front of Bedrock"

    LiteLLM reads its models from a file. This one offers Amazon Titan Text Embeddings V2 (1024
    dimensions) and Cohere Rerank 3.5, both on Bedrock, under short names. The proxy's own key
    (`master_key`) is what OliviaDB uses; the AWS credentials stay with the proxy:

    ```yaml
    # litellm.yaml
    model_list:
      - model_name: titan-embed-v2
        litellm_params:
          model: bedrock/amazon.titan-embed-text-v2:0
          aws_region_name: eu-central-1
      - model_name: cohere-rerank
        litellm_params:
          model: bedrock/arn:aws:bedrock:eu-central-1::foundation-model/cohere.rerank-v3-5:0
          aws_region_name: eu-central-1
    general_settings:
      master_key: os.environ/LITELLM_MASTER_KEY
    ```

    ```sh
    export LITELLM_MASTER_KEY=sk-$(openssl rand -hex 16)
    docker run -d --name litellm -p 4000:4000 -v "$PWD/litellm.yaml:/app/config.yaml:ro" \
      -e LITELLM_MASTER_KEY -e AWS_ACCESS_KEY_ID -e AWS_SECRET_ACCESS_KEY \
      ghcr.io/berriai/litellm:main-stable --config /app/config.yaml
    ```

    The proxy then answers `POST http://127.0.0.1:4000/v1/embeddings` and
    `POST http://127.0.0.1:4000/v1/rerank`. Which models and regions your AWS account may use is
    in the Bedrock console; LiteLLM's documentation lists the other providers and their
    `model:` strings.

=== "Ollama on the same machine"

    ```sh
    ollama pull nomic-embed-text      # 768 dimensions
    ```

    Ollama answers the OpenAI embeddings API at `http://localhost:11434/v1/embeddings`, with
    no key. It has no rerank API: keep the built-in reranker, or none.

### Step 2: the `models` block

The embedder and the reranker each become an object with a `provider` instead of a name. The
example starts a server against the LiteLLM proxy of step 1 (in CI a stand-in with the same
API, `tools/models-mock.py`, listens there):

<!-- test: guide-models/01-start.sh -->
```sh
export LITELLM_KEY=change-me-proxy-key   # the proxy's key; in production from your secret store
(umask 077; openssl rand -hex 24 > api-key)
cat > config.json <<EOF
{"listen": "127.0.0.1:8080", "dir": "data",
 "models": {"guard": false, "masker": false,
   "embedder": {"provider": "openai", "url": "http://127.0.0.1:4000/v1/embeddings",
                "model": "titan-embed-v2", "dims": 1024, "api_key_env": "LITELLM_KEY"},
   "reranker": {"provider": "cohere", "url": "http://127.0.0.1:4000/v1/rerank",
                "model": "cohere-rerank", "api_key_env": "LITELLM_KEY"}},
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key - < api-key)",
               "tenant": "acme", "principal": "agent-a", "scopes": ["read", "write"]}]}
EOF
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 150); do curl -fsS http://127.0.0.1:8080/readyz >/dev/null 2>&1 && break; sleep 0.2; done
grep -c 'embedder openai:titan-embed-v2 at http://127.0.0.1:4000/v1/embeddings (key from $LITELLM_KEY' server.log
grep -c "$LITELLM_KEY" server.log || true
```

The start-up line names the models and where the key comes from (1 line), never the key (0
lines):

<!-- test: guide-models/01-start.out -->
```text
1
0
```

Remember and recall as usual; the vectors and the reranker's scores now come from the
service. A recall answer carries the pack's `text` and, again, each item's text in `items`,
so the example reads the pack's `text` alone:

<!-- test: guide-models/02-use.sh -->
```sh
api() { curl -fsS -H "Authorization: Bearer $(cat api-key)" -H 'Content-Type: application/json' \
  "http://127.0.0.1:8080$1" -d "$2"; }
api /v1/memory/remember '{"thread": "t1", "step_id": "s1", "entities": ["Caroline"],
  "text": "Caroline works at the Lisbon office of Acme."}' >/dev/null
api /v1/memory/recall '{"query": "Which office does Caroline work at?", "budget": 300}' \
  | jq -r .text | grep -o 'Lisbon office'
kill "$(cat oliviadb.pid)"
```

<!-- test: guide-models/02-use.out -->
```text
Lisbon office
```

For Ollama the block is shorter: no `api_key_env` (no key is sent), 768 dimensions, and the
reranker off:

<!-- test: guide-models/03-ollama.sh -->
```sh
cat > config-ollama.json <<EOF
{"listen": "127.0.0.1:8081", "dir": "data-ollama",
 "models": {"guard": false, "masker": false, "reranker": false,
   "embedder": {"provider": "openai", "url": "http://localhost:11434/v1/embeddings",
                "model": "nomic-embed-text", "dims": 768}},
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key - < api-key)",
               "tenant": "acme", "principal": "agent-a", "scopes": ["read", "write"]}]}
EOF
oliviadb-server --config config-ollama.json >> server.log 2>&1 &
pid=$!
for i in $(seq 150); do curl -fsS http://127.0.0.1:8081/readyz >/dev/null 2>&1 && break; sleep 0.2; done
curl -fsS -H "Authorization: Bearer $(cat api-key)" -H 'Content-Type: application/json' \
  http://127.0.0.1:8081/v1/memory/remember \
  -d '{"thread": "t1", "step_id": "s1", "text": "Ann Lee moved to Lyon.", "entities": ["Ann Lee"]}' >/dev/null
kill "$pid"
```

Every key of an `embedder` or `reranker` object:

| Key | Default | Meaning |
|---|---|---|
| `provider` | required | `openai` for an embedder (the OpenAI embeddings API: OpenAI, Azure OpenAI, LiteLLM, Ollama, vLLM, text-embeddings-inference); `cohere` for a reranker (the Cohere rerank API: Cohere, LiteLLM, Jina, text-embeddings-inference) |
| `url` | required | the full URL of the API, `http://` or `https://` |
| `model` | required | the model's name at the service |
| `dims` | required (embedder only) | the number of components of the model's vectors; an answer with another number is refused |
| `api_key_env` | none: no `Authorization` | the environment variable that holds the key, sent as `Authorization: Bearer` |
| `batch` | 64 texts; 100 passages | texts (or passages) in one request, 1 to 2048 |
| `timeout_ms` | 10000 | for one request: connecting, sending and reading |
| `budget_ms` | 20000 | the most one request takes in all, every try and wait included (1000 to 600000); below the 30 s of most agent frameworks' HTTP clients, so the agent sees an answer, not its own timeout |
| `retries` | 2 | tries again after no connection, a timeout, 408, 429, 500, 502, 503 or 504, waiting 250 ms, 500 ms, 1 s ... or the answer's `Retry-After`, as far as `budget_ms` allows |
| `max_input_chars` | 6000 (embedder only) | the longest text sent as one input, 64 to 1000000. Embedding services refuse an input over the model's context (8,191 tokens for OpenAI's models), so a longer text (an episode, a state value) is embedded **by parts** of this size, the first 48,000 characters of it, and its vector is the mean of the parts' vectors. When the service still answers 400, 413 or 422 the parts are halved (down to 128 characters) and the request is made again, so a model with a small context works without a setting; set the value to your model's limit to save the extra requests. The whole text is stored either way, and recall finds what lies past the embedded part by its words |
| `concurrency` | 4 | requests to the service at a time; more wait up to `timeout_ms` |
| `send_masked` | `false` | mask personal data before sending (needs `"masker": true`) |
| `insecure_http` | `false` | allow a key over plain `http` to a host other than this machine |
| `ca_file` | none | certificates (PEM) to trust besides the system's, for a service with a private CA (`SSL_CERT_FILE` works too) |

The exact limits are in the specification (server limits, section 11).

* **The key** is read once at start from the variable and never written to the log, an
  error or an answer; an answer of the service that repeats it has it replaced by
  `[redacted]`. A missing variable stops the start, naming the variable.
* **Plain HTTP** is fine to `localhost` and `127.0.0.1` (a proxy or Ollama on the same
  machine). With a key to any other host the server refuses to start unless
  `"insecure_http": true`. Use `https` across a network.
* **In the container image**, give the whole block as JSON in `OLIVIADB_MODELS_BLOCK` and the
  key with `-e` ([the container image](docker.md)). Each built-in model the block leaves on
  (`reranker`, `guard`, `masker` are on unless `false`) needs its weights in the block's `dir`;
  without them the server stops naming the model, so turn off what you do not mount:

    ```sh
    docker run -p 127.0.0.1:8443:8443 -v oliviadb-data:/data -e LITELLM_KEY \
      -e OLIVIADB_MODELS_BLOCK='{"guard": false, "masker": false, "reranker": false, "embedder": {"provider": "openai",
        "url": "https://litellm.internal/v1/embeddings", "model": "titan-embed-v2", "dims": 1024,
        "api_key_env": "LITELLM_KEY"}}' \
      ghcr.io/oliviadb/oliviadb:0.7.0
    ```

### When the service fails

A remember, recall or agent-state request that needs the model while the service is down or
slow is answered **503** with `"retryable": true` after the retries, never later than
`budget_ms` (the batches of one call share it, not one budget each), and nothing of it is written: the agent sends it again later. A service that
**refuses** the request in a way retrying cannot change (a wrong key or model name, any 4xx
other than 408 and 429, vectors of another number of dimensions than `dims`) is answered
**502** `model-refused` with `"retryable": false` and a text that names the cause: a client
that retries on `retryable` stops, and the operator fixes the `models` block. Recall never falls back to another model,
because vectors of different models cannot be compared. At start the server asks for one
vector: a wrong `dims`, a refused key or an unknown model stop the start with the service's
answer; a service that does not answer yet is only logged.

**Watching the service.** `GET /v1/admin/stats` has `models.embedder` and `models.reranker`
(only for a model behind a service) with `calls`, `failures`, `consecutive_failures`,
`last_error`, `last_error_at_ms` and `last_ok_at_ms`. `/healthz` and `/readyz` stay 200,
because requests that need no model still work, and add `models_failing` while a model's last
3 or more requests failed. Alert on `models_failing` being present for more than a few
minutes, or on `consecutive_failures` above 3 in the stats.

### Switching models needs a re-index

The recall index records the model it was built with: `<provider>:<model>` (plus `+masked`
with `send_masked`) and `dims`. After a change of the provider, the model, `dims` or
`send_masked` the server refuses to start until you run
`oliviadb-server memory-index reindex --config FILE` with the server stopped, which sends every
stored episode and fact to the new model once. A change of the URL alone (the same model
through a proxy) needs nothing. Agent state keeps each item's vector and asks the new model
for the others at the next start.

### Cost and latency

* **Latency**: every remember waits for one embedding request (the episode and its facts in
  one batch), every recall for one or two (the question), plus one rerank request with a
  reranker. A provider in another region adds its round trip, typically 50 to 300 ms per
  request; a proxy on the same network or Ollama on the same machine adds a few milliseconds
  plus the model's own time. Writes to one memory wait for each other while a request is out,
  so a slow service slows writers.
* **Cost**: providers charge per token sent; about four characters make a token. Remembering
  10,000 episodes of 400 characters sends about a million tokens, and a re-index sends the
  whole store again. A rerank request is billed per search at Cohere's prices. Look up your
  provider's current prices; LiteLLM records the spend per key.
* **Throughput**: `concurrency` and `batch` bound what the server asks at once. Raise them
  only as far as the provider's rate limits allow (429 answers are tried again, then 503).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, switch my OliviaDB server's embedder to Amazon Titan Text
    Embeddings V2 on Bedrock through a LiteLLM proxy: write litellm.yaml and the models block
    (provider openai, dims 1024, api_key_env LITELLM_KEY), stop the server, run
    oliviadb-server memory-index reindex --config, start it, and check that a recall by meaning
    finds an episode remembered before the switch. Show me the start-up line and confirm that
    the key is not in the log.
    ```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, estimate what my agent memory would cost on a hosted
    embedding model: count the episodes and facts in my store and the characters of a typical
    day's remembers and recalls, apply the provider's price per million tokens, and compare
    with Ollama's nomic-embed-text on this machine (latency of 100 remembers and recalls).
    ```

## Resources

| | Disk | Memory | CPU time |
|---|---:|---:|---|
| bge-small-en-v1.5 | 134 MB | the file is memory-mapped | 8 ms per sentence, 20 ms per paragraph, on each remember and recall |
| all-MiniLM-L6-v2 | 91 MB | about 100 MB | about half of bge-small's |
| reranker | 91 MB | the file is memory-mapped | about 1.1 s per recall (80 pairs at about 14 ms) |
| guard | 746 MB | about 560 MB | about 100 ms per episode written |
| masker (NER) | 434 MB | about 480 MB | about 40-60 ms per paragraph written |

Measured on an Apple M3 Max, one core per call ([evaluation](models-evaluation.md)). With all
four the weights are about 1.4 GB on disk. Resident memory is more than the resident
column adds up to (activations and buffers come on top): a 0.4.0 server measured about 2.5 GiB
with all four loaded, against 75 MiB without models. Plan for 2.5 GiB; switching the guard or
the masker off (`"guard": false`, `"masker": false`) saves its row. The reranker dominates recall time: switch it
off where latency matters more than the order of the pack.

## Offline use

The server never downloads anything. Fetch the weights on a connected machine, copy the
directory (with its `NOTICE` files) to the server or into a volume, and point `dir` or
`OLIVIADB_MODELS` at it. The checksums are checked when the models load.

## Licences

The weights are not part of OliviaDB; they come from their authors under these licences, which
`fetch-models.sh` writes into the `NOTICE` files:

| Model | Licence | Revision pinned in |
|---|---|---|
| BAAI/bge-small-en-v1.5 | MIT | `tools/models.json` |
| sentence-transformers/all-MiniLM-L6-v2 | Apache-2.0 | `tools/models.json` |
| cross-encoder/ms-marco-MiniLM-L6-v2 | Apache-2.0 | `tools/models.json` |
| protectai/deberta-v3-base-prompt-injection-v2 | Apache-2.0 | `tools/models.json` |
| dslim/bert-base-NER | MIT | `tools/models.json` |

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, switch my OliviaDB server's agent memory to the built-in
    models: fetch the weights with tools/fetch-models.sh --server, add the models block to the
    server configuration, stop the server and run oliviadb-server memory-index reindex --config,
    start it again, and check that a recall by meaning ("In which city is Caroline employed?")
    finds an episode that says "Caroline works at the Lisbon office".
    ```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, measure whether the reranker is worth its latency for my
    agent: run my recall questions with the models block's reranker true and false, compare
    the p50 and p99 recall times and whether the expected fact is in the pack, and recommend a
    setting.
    ```

How the models were chosen, what they score on public test sets, and their latencies:
[Built-in models: evaluation and choice](models-evaluation.md).
