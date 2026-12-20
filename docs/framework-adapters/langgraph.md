<!-- SPDX-License-Identifier: Apache-2.0 -->
# LangGraph: checkpointer and store

`oliviadb-langgraph` gives [LangGraph](https://www.langchain.com/langgraph) two pieces of
persistence in OliviaDB:

| | Class | LangGraph interface | What it keeps |
| --- | --- | --- | --- |
| [Checkpointer](#langgraph-checkpointer) | `OliviaDBSaver` | `BaseCheckpointSaver` | The state of every thread after every step, pending writes, the history of a thread |
| [Store](#langgraph-store) | `OliviaDBStore` | `BaseStore` | Long-term memories shared across threads: JSON documents by namespace and key, with filters, ranked search and TTL |

Use the checkpointer so a graph run can be resumed, inspected and forked; use the store for what
the agent should remember beyond one thread. They are independent: compile a graph with either
or both. Both keep their data as OliviaDB [agent state](../agent-memory.md#agent-state), under the
API key's access profile. This page is part of the [framework adapters](../framework-adapters.md)
(start there to run OliviaDB and set the three variables `OLIVIADB_URL`, `OLIVIADB_KEY` and
`OLIVIADB_CA_FILE` every example reads).

```sh
python -m pip install oliviadb-langgraph
```

Python 3.10 or later, with no upper bound; langgraph 1.3 and langgraph-checkpoint 4.4 themselves
need Python 3.11 or later, so on 3.10 pip installs the newest older releases (langgraph 1.2.x,
langgraph-checkpoint 4.3.x). The package declares `langgraph>=1.2,<2` and
`langgraph-checkpoint>=4.3,<5` (langgraph 1.1 does not resolve); the examples on this page run in
CI against langgraph 1.3.4 and langgraph-checkpoint 4.4.1.
Source and README:
[`adapters/langgraph`](https://github.com/OliviaDB/oliviadb-python/tree/main/adapters/langgraph)
(PyPI: `oliviadb-langgraph`).

## Checkpointer: `OliviaDBSaver` {#langgraph-checkpointer}

A LangGraph *checkpoint* is a snapshot of a graph's state after a step. A checkpointer saves
them, so a thread of conversation can be continued by another process, looked at step by step,
and replayed or forked from an earlier step.

```python
OliviaDBSaver(client, *, root=("langgraph", "default"), serde=None, single_writer=False)
```

* `client`: an `OliviaDbClient` (URL, API key, CA file).
* `root`: the namespace the saver keeps everything under. Give each application its own.
* `serde`: LangGraph's serializer (default: the checkpointer's own).
* `single_writer`: refuse a second run that continues the same checkpoint (below).

### Compile, run, resume {#checkpointer-resume}

Compile the graph with the saver and give every call the **thread id**. The first program runs a
one-node graph on the thread `ticket-1`:

<!-- test: adapters/langgraph/1-run.py -->
```python
import operator
import os
from typing import Annotated, TypedDict

from langgraph.graph import END, START, StateGraph
from oliviadb import OliviaDbClient
from oliviadb_langgraph import OliviaDBSaver


class State(TypedDict):
    said: Annotated[list[str], operator.add]  # the reducer appends what each run adds
    reply: str


def answer(state: State) -> dict:
    return {"reply": f"{len(state['said'])} message(s) in this thread"}


client = OliviaDbClient(
    os.environ["OLIVIADB_URL"],
    api_key=os.environ["OLIVIADB_KEY"],
    ca_file=os.environ["OLIVIADB_CA_FILE"],
)
saver = OliviaDBSaver(client, root=("langgraph", "docs"))
builder = StateGraph(State)
builder.add_node("answer", answer)
builder.add_edge(START, "answer")
builder.add_edge("answer", END)
app = builder.compile(checkpointer=saver)

config = {"configurable": {"thread_id": "ticket-1"}}
saver.delete_thread("ticket-1")  # start clean when you run this page again
print(app.invoke({"said": ["Please invoice Acme in EUR."]}, config)["reply"])
```

<!-- test: adapters/langgraph/1-run.py.out -->
```text
1 message(s) in this thread
```

A **fresh process** builds the same graph over the same `root` and continues the thread. It
reads the saved state, runs another turn, lists the thread's history, and forks it:

<!-- test: adapters/langgraph/2-resume.py -->
```python
import operator
import os
from typing import Annotated, TypedDict

from langgraph.graph import END, START, StateGraph
from oliviadb import OliviaDbClient
from oliviadb_langgraph import OliviaDBSaver


class State(TypedDict):
    said: Annotated[list[str], operator.add]
    reply: str


def answer(state: State) -> dict:
    return {"reply": f"{len(state['said'])} message(s) in this thread"}


client = OliviaDbClient(
    os.environ["OLIVIADB_URL"],
    api_key=os.environ["OLIVIADB_KEY"],
    ca_file=os.environ["OLIVIADB_CA_FILE"],
)
saver = OliviaDBSaver(client, root=("langgraph", "docs"))  # the same root as the first run
builder = StateGraph(State)
builder.add_node("answer", answer)
builder.add_edge(START, "answer")
builder.add_edge("answer", END)
app = builder.compile(checkpointer=saver)

config = {"configurable": {"thread_id": "ticket-1"}}
print(app.get_state(config).values["said"])  # what the first process saved
print(app.invoke({"said": ["And send a receipt."]}, config)["reply"])

# Every step of the thread, newest first: the checkpoint before a node runs has it in `next`.
for snap in app.get_state_history(config):
    print(snap.metadata["step"], snap.next, len(snap.values.get("said", [])))

# Time travel: fork the thread from its first checkpoint that waits for "answer".
before_answer = [s for s in app.get_state_history(config) if s.next == ("answer",)][-1]
forked = app.update_state(before_answer.config, {"said": ["Actually, use USD."]})
print(app.invoke(None, forked)["said"])
```

<!-- test: adapters/langgraph/2-resume.py.out -->
```text
['Please invoice Acme in EUR.']
2 message(s) in this thread
4 () 2
3 ('answer',) 2
2 ('__start__',) 1
1 () 1
0 ('answer',) 1
-1 ('__start__',) 0
['Please invoice Acme in EUR.', 'Actually, use USD.']
```

What each part does:

* **`thread_id`** (`config["configurable"]["thread_id"]`, required) names the conversation or
  run. Every checkpoint of a thread is kept under it; a different id is a different, empty
  thread.
* **`checkpoint_ns`** (optional, default `""`) names the graph inside the thread: `""` is the
  root graph, and LangGraph gives each subgraph its own namespace. The saver keeps them apart,
  so you rarely set it yourself.
* **`checkpoint_id`** (optional) selects one checkpoint of the thread. Without it LangGraph uses
  the newest. `get_state_history(config)` lists the checkpoints newest first, each with
  `config` (which carries its `checkpoint_id`), `values`, `next` (the nodes that run next) and
  `metadata` (`step`, `source`, `parents`).
* **Time travel.** Pass a snapshot's `config` to `invoke(None, config)` to replay from it, or
  `update_state(config, values)` to fork a new branch from it, as the last line above does. The
  original branch stays in the history. By default forks are allowed (see `single_writer`).
* **Pending writes.** When some tasks of a step finish and another fails or the process dies,
  LangGraph saves the finished tasks' output with `put_writes`. The saver stores each write by
  task id and index; on resume only the unfinished tasks run again. A retried task keeps its
  first write. They are part of each checkpoint tuple (`pending_writes`).
* **`list`** (what `get_state_history` calls) takes LangGraph's `filter` (equality on metadata
  keys), `before` (a config: only older checkpoints) and `limit`; with no thread in the config it
  lists every thread under the root. **Order:** newest first (by checkpoint id) within a graph
  namespace of a thread; with no thread, the streams of all threads are merged by checkpoint id, so
  `limit=3` gives the 3 newest checkpoints over all threads, as PostgresSaver does (0.6.0; 0.5.5
  gave the newest of the first thread by name). The
  graph namespaces of one thread follow in the order of their stored names: the root graph first,
  then the subgraphs by name.

### Async {#checkpointer-async}

Every method has its async twin (`aget_tuple`, `alist`, `aput`, `aput_writes`,
`adelete_thread`, and those of [the operations below](#checkpointer-operations)), so `ainvoke`,
`astream` and `aget_state` work. The async methods run on an asynchronous HTTP client (httpx) of the
same server, with the credentials, nodes and trust of the `OliviaDbClient` you gave the saver and
the same retry rules: no worker thread is started per call, so many calls can be in flight on one event
loop. The synchronous methods are the same code over the blocking client.

<!-- test: adapters/langgraph/3-async-delete.py -->
```python
import asyncio
import operator
import os
from typing import Annotated, TypedDict

from langgraph.graph import END, START, StateGraph
from oliviadb import OliviaDbClient
from oliviadb_langgraph import OliviaDBSaver


class State(TypedDict):
    said: Annotated[list[str], operator.add]
    reply: str


def answer(state: State) -> dict:
    return {"reply": f"{len(state['said'])} message(s) in this thread"}


client = OliviaDbClient(
    os.environ["OLIVIADB_URL"],
    api_key=os.environ["OLIVIADB_KEY"],
    ca_file=os.environ["OLIVIADB_CA_FILE"],
)
saver = OliviaDBSaver(client, root=("langgraph", "docs"))
builder = StateGraph(State)
builder.add_node("answer", answer)
builder.add_edge(START, "answer")
builder.add_edge("answer", END)
app = builder.compile(checkpointer=saver)


async def main():
    config = {"configurable": {"thread_id": "ticket-2"}}
    print((await app.ainvoke({"said": ["hello"]}, config))["reply"])
    print((await app.aget_state(config)).values["said"])
    await saver.adelete_thread("ticket-2")  # every checkpoint, write and piece of the thread
    print((await app.aget_state(config)).values)


asyncio.run(main())
```

<!-- test: adapters/langgraph/3-async-delete.py.out -->
```text
1 message(s) in this thread
['hello']
{}
```

### Large values {#checkpointer-large-values}

OliviaDB limits a state document to 1 MiB. A channel value, a pending write, a checkpoint or its
metadata whose base64 text passes 256 K characters is split into pieces in the `parts`
namespace of the thread, and the document that names the pieces is written last, so a reader
never sees a checkpoint whose pieces are missing. A retried `put` writes the same pieces again.
You do not do anything; the example saves a 600,000-character message:

<!-- test: adapters/langgraph/4-large.py -->
```python
import operator
import os
from typing import Annotated, TypedDict

from langgraph.graph import END, START, StateGraph
from oliviadb import OliviaDbClient
from oliviadb_langgraph import OliviaDBSaver


class State(TypedDict):
    said: Annotated[list[str], operator.add]


client = OliviaDbClient(
    os.environ["OLIVIADB_URL"],
    api_key=os.environ["OLIVIADB_KEY"],
    ca_file=os.environ["OLIVIADB_CA_FILE"],
)
root = ("langgraph", "docs-large")
saver = OliviaDBSaver(client, root=root)
builder = StateGraph(State)
builder.add_node("noop", lambda state: {})
builder.add_edge(START, "noop")
builder.add_edge("noop", END)
app = builder.compile(checkpointer=saver)

config = {"configurable": {"thread_id": "big"}}
app.invoke({"said": ["x" * 600_000]}, config)  # more than one 1 MiB document can hold as base64
print(len(app.get_state(config).values["said"][0]))
print("pieces:", len(client.state_namespaces(prefix=[*root, "parts"])) > 0)
saver.delete_thread("big")
print("after delete:", len(client.state_namespaces(prefix=list(root))))
```

<!-- test: adapters/langgraph/4-large.py.out -->
```text
600000
pieces: True
after delete: 0
```

### Concurrent runs: `single_writer` {#checkpointer-single-writer}

LangGraph does not serialize the runs of one thread: two runs that start from the same
checkpoint both save a child of it, and one run's input is lost from the thread's history.
With `single_writer=True` a checkpoint takes one child: the first `put` after a parent wins
(a compare-and-set on a claim document) and the second raises `ConcurrentRunError` (`from oliviadb_langgraph import ConcurrentRunError`) before it
writes anything. A retried `put` of the same checkpoint is not a second run. The cost is that
forking from an older checkpoint (time travel) is refused too, which is why it is off by default.

With `durability="exit"` LangGraph saves only when the run ends, so the losing run executes all
its nodes, with their side effects, and fails at that final save; with `"sync"` and `"async"` it
fails at the first save.

### Delete by run, copy, prune, transcripts {#checkpointer-operations}

The operations of `langgraph-checkpoint` 4.4 (the base class raises `NotImplementedError` for them),
each with an `a...` twin:

* `delete_for_runs(run_ids)` deletes the checkpoints whose metadata has one of those `run_id`s, with
  their pending writes and pieces. A checkpoint written by an earlier version of the adapter has no run
  id in its document and is not found.
* `copy_thread(source_thread_id, target_thread_id)` copies every namespace of a thread: all the
  checkpoints with their parents, channel values, writes, pieces and transcripts. The data goes
  first and the checkpoints last, so a half-copied thread shows no checkpoint whose values are missing.
* `prune(thread_ids, strategy="keep_latest")` keeps the newest checkpoint of each namespace with
  its writes and values and deletes the rest (and the values only they used); `strategy="delete"` removes
  the threads' checkpoints. For a `DeltaChannel` (listed in the kept checkpoint's
  `counters_since_delta_snapshot`) that holds no value in the kept checkpoint, the ancestors back to the
  nearest one that holds a snapshot are kept too, with their writes, so the channel can still be rebuilt.
  Transcripts are not pruned.
* `get_transcript` and the `_TranscriptWrite` rules of `put` (entries with their message ids, forks,
  conflicts) and `get_delta_channel_history` (the walk up the parent chain) are implemented on the layout
  below.

Each operation changes several documents; the server has no transaction over documents, so they run
in an order that never shows a half-written state to a reader, but a process that dies in the middle
leaves work for a second call (every one of them can be repeated). The adapter passes all ten capabilities
of `langgraph-checkpoint-conformance`.

### Cleanup and deletion {#checkpointer-delete}

`saver.delete_thread(thread_id)` (`await saver.adelete_thread(...)`) removes everything of the
thread in every graph namespace: checkpoints, channel values, pending writes, pieces and claims
(the last lines of the programs above). Checkpoints do not expire by themselves: delete a thread
when its conversation is over. Deleting a thread is not
[erasure of a person's data](../agent-memory.md#what-an-erasure-reaches).

### What it stores, and the limits {#checkpointer-layout}

Under `root` (default `["langgraph", "default"]`), one namespace per kind and thread:

| Namespace | Key | Value |
| --- | --- | --- |
| `ckpt/<thread>/<ns>` | checkpoint id | the checkpoint without channel values, its metadata, its parent, its run id |
| `blobs/<thread>/<ns>` | `[channel, version]` | one channel value, stored once per version |
| `writes/<thread>/<ns>/<checkpoint id>` | `[task id, index]` | a pending write |
| `parts/<thread>/<ns>` | `[what, ..., i]` | piece `i` of a value too large for one document |
| `claims/<thread>/<ns>` | parent checkpoint id | its one child (only with `single_writer`) |
| `tr/<thread>/<ns>` | transcript id | where the transcript was forked from |
| `te/<thread>/<ns>/<transcript id>` | sequence number (12 digits) | one entry of a transcript, with its message id |

`<ns>` is `-` for the root graph and `~` plus the name for a subgraph. Values are LangGraph's
serialized form, base64 in JSON.

* **Not supported:** there is no checkpoint TTL (delete threads, or `prune`). A `DeltaChannel` that
  has not written its first snapshot and is not listed in the checkpoint's `counters_since_delta_snapshot`
  is not recognised by `prune`.
* **Requests.** Reading a checkpoint takes 3 requests however many channels it has: the newest
  checkpoint (or the one asked for), its channel values with one `POST /v1/state/get_many` (up to
  100 keys a request; a server before 0.6 has no such route and is read key by key, the refusal paid
  once per client), and its pending writes with one listing. In one measured run (a loop of 50 steps
  with three channels, 102 checkpoints on a local server) `get_state_history` took 106 requests
  against 359 before, and `get_state` 3 against 8. Writing a step is one request per changed channel
  plus one for the checkpoint, and one compare-and-set per pending write (a value in pieces is read
  first). A `list` with no thread still reads every thread's stream (its requests grow with the number of
  threads), though it now merges them by checkpoint id.
* **Limits:** a document is at most 1 MiB (values are split as above); the server's [limits](../limits.md) apply.
* **Access:** the key's profile applies: it needs `read` and `write`. State written by one
  principal is private to it ([Agent state](../agent-memory.md#agent-state)).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, compile our LangGraph graph with OliviaDBSaver under the root
    ("langgraph", "<our app>"), run it with a thread_id, and write a test that starts a second
    Python process, reads app.get_state for that thread, continues it, lists get_state_history,
    forks from an earlier checkpoint with update_state and finally calls delete_thread.
    ```

## Store: `OliviaDBStore` {#langgraph-store}

A LangGraph *store* keeps long-term memory that is not tied to one thread: what the agent
learned about a user, preferences, facts. Items live under a **namespace** (a tuple of strings,
for example `("users", "ann")`) with a **key**; the value is a JSON object.

```python
OliviaDBStore(client, *, root=("langgraph-store",), index=None, search_mode="hybrid", min_score=None, ttl=None)
```

* `client`: an `OliviaDbClient`.
* `search_mode`: how the server ranks a search `query` (below): `"hybrid"` (default), `"semantic"`
  or `"lexical"`. `min_score`: leave out hits that score less, on the scale of the mode.
* `ttl`: a `TTLConfig` as PostgresStore takes it, such as `ttl={"default_ttl": 60}`: the TTL in minutes of a
  `put` that gives none (`put(..., ttl=None)` still means no expiry). `default_ttl` must be positive (`0` is a
  `ValueError`: "default_ttl is in minutes and must be positive"); `refresh_on_read` in the config is honoured
  by `get` and `search` (see `refresh_ttl` below). Of `TTLConfig` only these two keys are read.
* `root`: the OliviaDB namespace the store keeps everything under; a LangGraph namespace is
  appended to it. Give each application its own, and use a root that is not the checkpointer's
  own root (a sub-root of it is fine, as in the examples: the saver writes only its own namespaces
  below its root, `ckpt`, `blobs`, `writes`, `parts`, `claims`, `tr` and `te`, and with equal roots
  `list_namespaces()` would return those).

### Put, get, delete, search {#store-operations}

<!-- test: adapters/langgraph/5-store.py -->
```python
import asyncio
import os

from langgraph.store.base import GetOp, PutOp, SearchOp
from oliviadb import OliviaDbClient
from oliviadb_langgraph import OliviaDBStore

client = OliviaDbClient(
    os.environ["OLIVIADB_URL"],
    api_key=os.environ["OLIVIADB_KEY"],
    ca_file=os.environ["OLIVIADB_CA_FILE"],
)
store = OliviaDBStore(client, root=("langgraph", "docs", "store"))

# put, get: a namespace is a tuple of strings, a key a string, a value a JSON object
store.put(("users", "ann"), "prefs", {"text": "Invoices in EUR, sent on the 1st.", "topic": "billing"})
store.put(("users", "ann"), "diet", {"text": "Allergic to peanuts.", "topic": "health"}, index=["text"])
store.put(("users", "bob"), "prefs", {"text": "Invoices in USD.", "topic": "billing", "n": 7})
item = store.get(("users", "ann"), "prefs")
print(item.namespace, item.key, item.value["topic"])

# search: under a namespace prefix, with a filter, with a query that ranks the items, paged
print(sorted(h.key + "@" + "/".join(h.namespace) for h in store.search(("users",), filter={"topic": "billing"})))
print([h.key for h in store.search(("users",), filter={"n": {"$gt": 5}})])
best = store.search(("users",), query="peanut allergy", limit=1)[0]
print(best.key, best.score is not None)

# namespaces
print(store.list_namespaces(prefix=("users",)))
print(store.list_namespaces(prefix=("users",), max_depth=1))

# batch: several operations in one call, answered in order
got, _, found = store.batch(
    [GetOp(("users", "bob"), "prefs"), PutOp(("users", "bob"), "city", {"text": "Lisbon"}), SearchOp(("users", "bob"), limit=5)]
)
print(got.value["text"], len(found))

# TTL in minutes: gone after it passes
store.put(("sessions",), "s1", {"open": True}, ttl=0.001)

# delete
store.delete(("users", "bob"), "prefs")
print(store.get(("users", "bob"), "prefs"))


async def main():
    await store.aput(("users", "cy"), "prefs", {"text": "Invoices weekly."})
    print((await store.aget(("users", "cy"), "prefs")).value)
    await store.adelete(("users", "cy"), "prefs")  # start clean when you run this page again


asyncio.run(main())
```

<!-- test: adapters/langgraph/5-store.py.out -->
```text
('users', 'ann') prefs billing
['prefs@users/ann', 'prefs@users/bob']
['prefs']
diet True
[('users', 'ann'), ('users', 'bob')]
[('users',)]
Invoices in USD. 2
None
{'text': 'Invoices weekly.'}
```

* **Namespaces.** A namespace is a tuple of non-empty strings. `search` takes a namespace
  *prefix*: `("users",)` covers `("users", "ann")` and `("users", "bob")`.
* **put.** `store.put(namespace, key, value)` replaces the whole document at the key. A
  `PutOp` whose value is `None` is a delete. `index=["text"]` names the fields to index for
  ranked search, `index=False` keeps the item out of the search index, and leaving it out uses
  OliviaDB's default.
* **get / delete.** `get` returns an `Item` (`namespace`, `key`, `value`, `created_at`,
  `updated_at`) or `None`; `delete` removes one item.
* **Search with a filter.** `limit` (default 10) and `offset` page the results; the adapter
  follows the server's cursors, so any offset and limit work. Without a query the hits come in
  the order of namespace, then key (the order callers can rely on; not newest first as in
  LangGraph's PostgresStore). The filter is OliviaDB's, not LangGraph's: see
  [Filters](#store-filters).
* **Ranked search.** `query="peanut allergy"` **ranks every item under the prefix** that passes
  the filter and sets each hit's `score`; it does not leave out the items that share no word
  with the query (`query="zebra"` returns the same items, in some order), and there is no
  threshold. Use `limit`, or `filter` for what must hold, and do not assume that
  `hits[0]` is a match. Without the store's own embedding function (`index`, below) the ranking
  fuses two rankings by reciprocal rank (the sum of 1/(60 + rank) over word matching, BM25, and
  the server's embedder), so a score is small (about 0.01 to 0.05; the best possible is about
  0.033) and is not a cosine similarity; a server without a configured embedder
  ([models](../models.md)) ranks meaning with a lexical embedder that finds little beyond shared
  words. With `index`, a search ranks by cosine similarity of your embedder only, and only items
  with a positive cosine come back. A filter and a query can be combined.

  **`search_mode`** (for a store without `index`): `"hybrid"` is the fused ranking above.
  `"semantic"` ranks by the server embedder's cosine similarity only, so scores are cosines
  (about -1 to 1) as in InMemoryStore and PostgresStore, and `min_score` works like a similarity
  threshold; with a real embedder it ranks paraphrased queries better than the fusion (in one
  measured set of 80 short documents and 24 paraphrase queries with a `bge-small` embedder: MRR
  0.92 against 0.82, the same as LangGraph's stores with that model), because one incidental
  shared word cannot outrank the match in meaning. `"lexical"` ranks by word matching (BM25) alone,
  with no embedder, and returns only the items that share a word with the query; its scores are BM25
  scores (above 0; the fusion's stay below 0.04), so `min_score` cuts on them. It needs a server from
  0.6 (an older one answers 422 for the `lexical` member of `state_search`). Without a
  configured embedder keep `"hybrid"`: the server's default lexical embedder gives `"semantic"`
  little to add. `min_score` is not applied to a search without a query. An item put with
  `index=False` is not in the ranking and is never returned by a search that has a query.

* **`list_namespaces`** takes `prefix`, `suffix`, `max_depth`, `limit` and `offset`, with `"*"`
  as a wildcard component (`prefix=("users", "*", "prefs")`), and returns the distinct
  namespaces (truncated to `max_depth`) sorted as tuples of strings.
* **TTL.** `ttl=` is in minutes; the item is gone after it passes, and a get, a search and a
  list stop returning it at once (PostgresStore shows an expired item until its sweeper runs;
  OliviaDB has no `sweep_ttl()`, the server expires), and `list_namespaces()` lists a namespace
  only while it holds a live item. `store.supports_ttl` is `True`. `ttl=` must be positive:
  `ttl=0` or a negative value raises `ValueError` before any request.
* **Keys.** A key and every namespace component must be a non-empty string without NUL and
  U+0001; otherwise `ValueError` is raised before any request (LangGraph's own stores accept
  `""`). The same holds for a checkpointer's `thread_id`.
* **Batch.** `store.batch([...])` takes LangGraph's `GetOp`, `PutOp`, `SearchOp` and
  `ListNamespacesOp` and answers in order. The operations run one after another, they are not one
  transaction.
* **Async.** `aget`, `aput`, `asearch`, `adelete`, `alist_namespaces` and `abatch` exist; they run on
  the asynchronous HTTP client, no worker thread per call (as for the
  [checkpointer](#checkpointer-async)).
* **`refresh_ttl`.** A `get` or `search` extends the TTL of the items it returns to their whole TTL
  again (LangGraph's default; `refresh_ttl=False` turns it off, and so does
  `store.ttl_config = {"refresh_on_read": False}` for a read that does not say: as in LangGraph's own
  stores, the argument wins, then `ttl_config["refresh_on_read"]`, then refresh). Each refresh is a write,
  so a store of items with TTLs that are read often should set `refresh_on_read` to `False` and refresh
  where it matters. The server has no call for it, so the
  item is written again, compare-and-set on the version read, with the index choice and vector of its
  first `put`, which the adapter keeps for items that have a TTL in a small document under
  `<root[0]>-put`. An item someone else changed in between is left alone. `updated_at` of a refreshed
  item is the time of the refresh.
* **Your own embeddings: `index`.** `OliviaDBStore(client, index={"embed": fn, "dims": 1536,
  "fields": ["text"]})` embeds the indexed fields of each item with your function (a LangChain
  `Embeddings`, a function, an async function or a provider string; a batch of puts is one call),
  stores the vector with the item, and embeds a search `query` with the same function and ranks by
  cosine similarity (only items with a positive cosine come back). `index=["field"]` or `index=False` on
  a `put` choose the fields per item. An item has one vector: the texts of its fields (a path such as
  `"memories[*]"` can give several) are joined by a newline and embedded together. A vector of the wrong
  length is an error. Without `index` the server's embedder is used, as before.

### Use it inside a node {#store-in-a-node}

Compile the graph with `store=` and a node that has a parameter named `store` gets it injected.
Items outlive the thread, so a different thread finds what an earlier one saved:

<!-- test: adapters/langgraph/6-store-node.py -->
```python
import os

from langgraph.graph import END, START, MessagesState, StateGraph
from langgraph.store.base import BaseStore
from oliviadb import OliviaDbClient
from oliviadb_langgraph import OliviaDBSaver, OliviaDBStore

client = OliviaDbClient(
    os.environ["OLIVIADB_URL"],
    api_key=os.environ["OLIVIADB_KEY"],
    ca_file=os.environ["OLIVIADB_CA_FILE"],
)


def reply(state: MessagesState, *, store: BaseStore) -> dict:  # `store` is injected by name
    text = state["messages"][-1].content
    if text.startswith("I live in "):
        store.put(("users", "ann"), "home", {"text": text, "city": text[10:].strip(".")})
        return {"messages": [("assistant", "Noted.")]}
    # A query ranks every item under the prefix, so keep the items that hold a city.
    hits = store.search(("users", "ann"), query="where does the user live", filter={"city": {"$exists": True}}, limit=1)
    return {"messages": [("assistant", f"You live in {hits[0].value['city']}." if hits else "I do not know yet.")]}


builder = StateGraph(MessagesState)
builder.add_node("reply", reply)
builder.add_edge(START, "reply")
builder.add_edge("reply", END)
app = builder.compile(
    checkpointer=OliviaDBSaver(client, root=("langgraph", "docs-node")),
    store=OliviaDBStore(client, root=("langgraph", "docs-node", "store")),
)

# Two different threads: the checkpointer keeps each thread's messages, the store is shared.
app.invoke({"messages": [("user", "I live in Lisbon.")]}, {"configurable": {"thread_id": "monday"}})
out = app.invoke({"messages": [("user", "Where do I live?")]}, {"configurable": {"thread_id": "tuesday"}})
print(out["messages"][-1].content)
```

<!-- test: adapters/langgraph/6-store-node.py.out -->
```text
You live in Lisbon.
```

### Filters {#store-filters}

`filter` is a JSON object whose members are all required (AND). It is evaluated by the server
(the [agent state](../agent-memory.md#agent-state) search), and it differs in places from
`InMemoryStore` and `PostgresStore`:

| Member | Meaning |
| --- | --- |
| `{"topic": "billing"}` | The member equals the value. Equality is JSON equality of the whole value. |
| `{"addr": {"city": "Lisbon"}}` | A **nested object means exact equality** of the whole object `addr`, not containment: an `addr` with another member too does not match. |
| `{"addr.city": "Lisbon"}` | A dotted path addresses a member inside (`a.b.c`; a path that starts with `/` is a JSON pointer). A member of an array is addressed by its index (`items.0.sku`). |
| `{"n": {"$gt": 5}}` | An operator object. Operators: `$eq`, `$ne`, `$gt`, `$gte`, `$lt`, `$lte`, `$in`, `$nin` (a list), `$exists` (true or false), `$contains` and `$icontains` (a substring of a string member, the second ignoring case), `$has` (an array member holds the value). Several operators in one object must all hold. An unknown operator matches nothing. |
| `{"$or": [{...}, {...}]}` | `$and`, `$or` (lists of filters) and `$not` (a filter) combine sub-filters. |

Comparisons `$gt`, `$gte`, `$lt` and `$lte` are **type-strict**: they hold only between two
numbers (compared as numbers) or two strings (compared by code point), so `{"n": {"$gt": 5}}`
does not match the string `"12"` (InMemoryStore converts it with `float()`, PostgresStore
compares text). **A missing member is the same as `null`**: `{"vip": None}` matches an item
whose `vip` is `null` and one that has no `vip`; `{"vip": {"$ne": 1}}` matches an item that has
no `vip` (as InMemoryStore does; PostgresStore does not); `{"vip": {"$exists": False}}` matches a
missing or `null` member.

### What it stores, and the limits {#store-limits}

Each item is one OliviaDB state document: namespace `root + namespace`, key `key`, the value as
JSON, with its creation and update times.

* **Not supported:** of `TTLConfig` only `default_ttl` and `refresh_on_read` are read (the store takes
  `ttl=` in its constructor, above; set `ttl=` on a `put` to override it for one item). Values must be JSON objects
  (dicts). `index` takes one vector per item (above).
* **Limits:** a value is at most 1 MiB (HTTP 413 `body-too-large`). A search sees only what the
  key's profile lets it see; masked values come back masked
  ([Agent state](../agent-memory.md#agent-state)). State written by one principal is private to it.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, compile our LangGraph graph with OliviaDBStore under its own
    root, store each user's preferences in a node through the injected store with a TTL, and write
    a test that a second thread of the same user finds them with search (a filter and a query) and
    that list_namespaces shows the user's namespace.
    ```

## LangGraph.js: `@olivia-db/langgraph` {#langgraph-js}

The same two pieces for [LangGraph.js](https://langchain-ai.github.io/langgraphjs/), in a Node.js package, with
the **storage layout of the Python package**: a thread written by one language is read by the other
([below](#langgraph-js-python)).

```sh
npm install @olivia-db/langgraph @olivia-db/client @langchain/langgraph
```

Node.js 22.18 or later. The package uses `@langchain/langgraph-checkpoint` 1.2.3; the examples on this page run
in CI against `@langchain/langgraph` 1.8.1. Source and README:
[`adapters/langgraph`](https://github.com/OliviaDB/oliviadb-js/tree/main/adapters/langgraph) of the JavaScript
client's repository (npm: `@olivia-db/langgraph`). The checkpointer passes LangGraph.js's own validation suite,
`@langchain/langgraph-checkpoint-validation` (720 tests).

| | Class | Interface | Options |
| --- | --- | --- | --- |
| Checkpointer | `OliviaDBSaver` | `BaseCheckpointSaver` | `root` (default `["langgraph", "default"]`), `serde`, `singleWriter` |
| Store | `OliviaDBStore` | `BaseStore` | `root` (default `["langgraph-store"]`), `searchMode` (`"hybrid"`, `"semantic"`, `"lexical"`), `minScore`, `defaultTtl` (minutes, applied to every put; 0, negative and NaN are refused in the constructor) |

Notes on the JavaScript package (0.6.0):

* `@langchain/core` (1.5.6) and `@langchain/langgraph-checkpoint` (1.2.3) are regular dependencies of the
  package, at exact versions, not peer dependencies: an application on another `@langchain/core` version gets a
  second copy under `node_modules/@olivia-db/langgraph/node_modules`. The examples work with two copies; keep
  the application's `@langchain/core` at the version the package names, to have one.
* `checkpointer.list()` with no thread orders by checkpoint id over all threads, as the Python one does.
* The store passes `limit` and `offset` to the server's search as they are: a `limit` over 1000 is refused
  with 422 (`limit must be 1 to 1000`), where the Python store follows the server's cursors. Page with `offset`
  in steps of at most 1000.
* The package's README lists `@langchain/langgraph-checkpoint` and `@langchain/core` in its install line and
  omits `@langchain/langgraph`; use the line above. The README example reads `OLIVIADB_API_KEY`, where this page
  reads `OLIVIADB_URL`, `OLIVIADB_KEY` and `OLIVIADB_CA_FILE`. The published package contains `dist`, `src` and the
  README, not its tests.

### Checkpointer: run, resume, history {#langgraph-js-checkpointer}

Compile the graph with the saver and give every run a `thread_id`:

<!-- test: adapters-js/1-run.ts -->
```ts
import { Annotation, END, START, StateGraph } from "@langchain/langgraph";
import { OliviaDbClient } from "@olivia-db/client";
import { OliviaDBSaver } from "@olivia-db/langgraph";

const State = Annotation.Root({
  said: Annotation<string[]>({ reducer: (a, b) => a.concat(b), default: () => [] }), // appends what each run adds
  reply: Annotation<string>(),
});

const client = new OliviaDbClient({
  baseUrl: process.env.OLIVIADB_URL!,
  apiKey: process.env.OLIVIADB_KEY,
  caFile: process.env.OLIVIADB_CA_FILE,
});
const saver = new OliviaDBSaver(client, { root: ["langgraph-js", "docs"] });
const app = new StateGraph(State)
  .addNode("answer", (s) => ({ reply: `${s.said.length} message(s) in this thread` }))
  .addEdge(START, "answer")
  .addEdge("answer", END)
  .compile({ checkpointer: saver });

const config = { configurable: { thread_id: "ticket-1" } };
await saver.deleteThread("ticket-1"); // start clean when you run this page again
console.log((await app.invoke({ said: ["Please invoice Acme in EUR."] }, config)).reply);
```

<!-- test: adapters-js/1-run.ts.out -->
```text
1 message(s) in this thread
```

A **fresh process** builds the same graph over the same `root`, continues the thread, and lists its history
(`saver.list(config)`, newest first; `step` is `-1` for the input checkpoint):

<!-- test: adapters-js/2-resume.ts -->
```ts
import { Annotation, END, START, StateGraph } from "@langchain/langgraph";
import { OliviaDbClient } from "@olivia-db/client";
import { OliviaDBSaver } from "@olivia-db/langgraph";

const State = Annotation.Root({
  said: Annotation<string[]>({ reducer: (a, b) => a.concat(b), default: () => [] }),
  reply: Annotation<string>(),
});

// A fresh process: the same graph over the same root continues the thread.
const client = new OliviaDbClient({
  baseUrl: process.env.OLIVIADB_URL!,
  apiKey: process.env.OLIVIADB_KEY,
  caFile: process.env.OLIVIADB_CA_FILE,
});
const saver = new OliviaDBSaver(client, { root: ["langgraph-js", "docs"] });
const app = new StateGraph(State)
  .addNode("answer", (s) => ({ reply: `${s.said.length} message(s) in this thread` }))
  .addEdge(START, "answer")
  .addEdge("answer", END)
  .compile({ checkpointer: saver });

const config = { configurable: { thread_id: "ticket-1" } };
console.log((await app.invoke({ said: ["And send it today."] }, config)).reply);

// The history of the thread, newest first.
for await (const t of saver.list(config)) console.log(t.metadata?.step, JSON.stringify(t.checkpoint.channel_values.said));
```

<!-- test: adapters-js/2-resume.ts.out -->
```text
2 message(s) in this thread
4 ["Please invoice Acme in EUR.","And send it today."]
3 ["Please invoice Acme in EUR.","And send it today."]
2 ["Please invoice Acme in EUR."]
1 ["Please invoice Acme in EUR."]
0 ["Please invoice Acme in EUR."]
-1 undefined
```

Values over 256 KiB of base64 are stored in pieces under `parts/` (as in Python). `singleWriter: true` lets a
checkpoint take one child: a second run that continues from the same parent gets `ConcurrentRunError` before it
writes anything. `deleteThread(id)` removes every document of the thread. Not in the JavaScript package, because
LangGraph.js's interfaces have no counterpart: transcripts, delete by run, copy, prune, a TTL per put (the store has one `defaultTtl` for all puts), and the
client-side embedding function of the Python store (the server's search ranks a `query`).

**A thread written by 0.6.0 or earlier cannot be forked.** Those releases numbered channel versions with
integers, so a fork from an older checkpoint (`updateState`) repeated the version numbers of the original branch's
later steps and overwrote its values. From 0.6.1 new threads use strings that are their own on each fork; a thread
that already has integer versions goes on with integers (the two kinds do not compare), and a `put` whose parent is
not the thread's newest checkpoint is refused with `LegacyThreadForkError`. Reading and continuing such a thread work
as before. To fork, start a new thread (copy the state into it with `getTuple` and `put`).

### Store {#langgraph-js-store}

<!-- test: adapters-js/3-store.ts -->
```ts
import { OliviaDbClient } from "@olivia-db/client";
import { OliviaDBStore } from "@olivia-db/langgraph";

const client = new OliviaDbClient({
  baseUrl: process.env.OLIVIADB_URL!,
  apiKey: process.env.OLIVIADB_KEY,
  caFile: process.env.OLIVIADB_CA_FILE,
});
const store = new OliviaDBStore(client, { root: ["langgraph-js-store", "docs"] });

await store.delete(["users", "u1"], "pref"); // start clean when you run this page again
await store.put(["users", "u1"], "pref", { text: "prefers invoices in EUR", channel: "email" });
console.log((await store.get(["users", "u1"], "pref"))?.value);
const hits = await store.search(["users"], { filter: { channel: "email" } });
console.log(hits.map((h) => `${h.namespace.join("/")}/${h.key}`));
console.log(await store.listNamespaces({ prefix: ["users"] }));
```

<!-- test: adapters-js/3-store.ts.out -->
```text
{ channel: 'email', text: 'prefers invoices in EUR' }
[ 'users/u1/pref' ]
[ [ 'users', 'u1' ] ]
```

### One thread, two languages {#langgraph-js-python}

Both packages write the documents of the [layout above](#checkpointer-layout), keys included (a key that is a
list is its JSON text as Python's `json.dumps` writes it). The values are the serde's: LangGraph.js writes and
reads the type `json`; the default serde of the Python package writes `msgpack`, which LangGraph.js does not read.
For threads that both languages use, give the Python checkpointer `JsonSerde`, which writes `json` (plain data:
the message classes of the two languages serialize differently):

A thread can be continued by the other language. Channel versions are strings in both (the integer part plus one
and a random fraction); a thread whose versions are integers (written by `@olivia-db/langgraph` 0.6.0) goes on with
integers in Python and in JavaScript, because the two kinds do not compare with each other. `JsonSerde` writes `None`
as the type `json` (the text `null`; LangGraph.js does not read the type `null`, as `@olivia-db/langgraph` now does for
data of Python's default serde), an `Interrupt` as LangChain's constructor envelope (`{"lc": 2, "type": "constructor",
"id": ["langgraph", "types", "Interrupt"], "kwargs": {"value", "id"}}`: Python reads it back as an `Interrupt`, so a
graph that calls `interrupt()` is resumed with `Command(resume=...)`; LangGraph.js reads plain data) and the exception
of a failed node, the pending write `__error__`, as `{"error": class name, "message"}` (read back as a dict; the node
runs again when the thread is continued). Other LangGraph objects (messages,
dataclasses) are still a `TypeError` at the write. A thread written with Python's default serde is refused by
JavaScript with a message that names `JsonSerde`.

```python
from oliviadb_langgraph import JsonSerde, OliviaDBSaver

saver = OliviaDBSaver(client, root=("langgraph", "shared"), serde=JsonSerde())   # Python
```

```ts
const saver = new OliviaDBSaver(client, { root: ["langgraph", "shared"] }); // JavaScript: the same root
```

The package's tests do it in both directions against one server: Python writes a thread (with a value in pieces, a
subgraph namespace, a non-ASCII thread id, pending writes) and a store item and JavaScript reads them; JavaScript
writes and Python reads.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, compile our LangGraph.js graph with OliviaDBSaver from
    @olivia-db/langgraph under the root ["langgraph", "<our app>"], run it with a thread_id, and
    write a test that starts a second Node.js process, continues the thread and lists saver.list
    for it. Then read the same thread from our Python service with JsonSerde.
    ```

## Both together

The compile line of the examples above, with a root for each:

```python
app = builder.compile(
    checkpointer=OliviaDBSaver(client, root=("langgraph", "support")),
    store=OliviaDBStore(client, root=("langgraph", "support", "store")),
)
```

Anchors for links to this page: [`#langgraph-checkpointer`](#langgraph-checkpointer),
[`#langgraph-store`](#langgraph-store), [`#langgraph-js`](#langgraph-js) (the JavaScript package),
[`#langgraph-js-checkpointer`](#langgraph-js-checkpointer), [`#langgraph-js-store`](#langgraph-js-store) and
[`#langgraph-js-python`](#langgraph-js-python) (one thread in two languages).
