<!-- SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial -->
# Built-in models

[Agent memory](agent-memory.md) works without any machine-learning model: it finds facts by the
entities and words a question names. The **built-in models** are four small open models that
OliviaDB can load into the server to do more: find episodes by meaning, order the best
candidates better, flag prompt injection in stored text, and detect personal data. They run on
the CPU, inside the server process, and never send anything anywhere. They are off until you
switch them on.

## What each model is for

| Role | Model | What it gives you | Without it |
|---|---|---|---|
| **embedder** | BAAI/bge-small-en-v1.5 (default) or sentence-transformers/all-MiniLM-L6-v2 | recall by meaning: "In which city is Caroline employed?" finds "Caroline works at the Lisbon office" | word hashing: only shared words and the entities named connect a question to a record |
| **reranker** | cross-encoder/ms-marco-MiniLM-L6-v2 | reads the question with each of the best 80 candidates and reorders them: better packs for hard questions | candidates ranked by the fused search alone |
| **guard** | protectai/deberta-v3-base-prompt-injection-v2 | scores each episode's text for prompt injection when it is written; text with a risk of 0.5 or more is withheld from recall (shown only by an explicit expand, labelled untrusted) | stored text is recalled as written |
| **masker** | rules (e-mail, phone, card with Luhn, IBAN, IP address, URL, dates) plus dslim/bert-base-NER | detects personal data for the `pii masked` setting of profiles, and finds people named in episodes so that erasing them reaches those episodes too | rules only; erasure reaches the episodes that declared the person as an entity |

Everything else (remember, correct, valid and transaction time, erasure, profiles) works the
same with or without models.

## How they fit in

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/models-recall.svg"

<figcaption>The guard and the masker act when text is written; the embedder turns both stored text
and questions into vectors; the reranker reorders the best candidates at the end of recall.</figcaption>
</figure>

## Switch them on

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
docker run -p 8443:8443 -v oliviadb-data:/data -v "$PWD/models:/models:ro" \
  -e OLIVIADB_MODELS=/models ghcr.io/oliviadb/oliviadb:main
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
server takes `oliviadb-mcp --models` (and `--no-rerank`) instead of a block.

## Switch off or replace

* **One model off**: set its key to `false` (`0` in the image). The guard and the reranker
  can be turned off or on at any restart; the embedder and the masker are recorded in the
  recall index, so changing either needs a re-index (below).
* **Another embedder**: change `embedder`, stop the server, run `memory-index reindex`, start
  it. The same for going back to `lexical`.
* **All off**: remove the block (unset `OLIVIADB_MODELS`), stop the server and re-index, since
  the embedder and the masker change.
* **Another model than these**: not configurable. Library users of `oliviadb-memory` can plug
  in their own `Embedder`, `TextGuard` and masker; [evaluation](models-evaluation.md) lists the
  candidates tried.

## Resources

| | Disk | Memory | CPU time |
|---|---:|---:|---|
| bge-small-en-v1.5 | 134 MB | not measured (the file is memory-mapped) | 8 ms per sentence, 20 ms per paragraph, on each remember and recall |
| all-MiniLM-L6-v2 | 91 MB | about 100 MB | about half of bge-small's |
| reranker | 91 MB | not measured | about 1.1 s per recall (80 pairs at about 14 ms) |
| guard | 746 MB | about 560 MB | about 100 ms per episode written |
| masker (NER) | 434 MB | about 480 MB | about 40-60 ms per paragraph written |

Measured on an Apple M3 Max, one core per call ([evaluation](models-evaluation.md)). With all
four the server needs about 1.4 GB more memory. The reranker dominates recall time: switch it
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
