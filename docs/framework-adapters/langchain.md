<!-- SPDX-License-Identifier: Apache-2.0 -->
# LangChain: vector store and chat history

`langchain-oliviadb` gives [LangChain](https://www.langchain.com/) two components on OliviaDB
[agent state](../agent-memory.md#agent-state), under the API key's access profile:

| | Class | LangChain interface | What it keeps |
| --- | --- | --- | --- |
| [Vector store](#langchain-vectorstore) | `OliviaDBVectorStore` | `VectorStore` | Documents with their embeddings; cosine search with metadata filters run by the server |
| [Chat history](#langchain-history) | `OliviaDBChatMessageHistory` | `BaseChatMessageHistory` | The messages of a session, in the order they were added |

They are independent. This page is part of the [framework adapters](../framework-adapters.md) (start there
to run OliviaDB and set the three variables `OLIVIADB_URL`, `OLIVIADB_KEY` and `OLIVIADB_CA_FILE` every
example reads).

```sh
python -m pip install langchain-oliviadb
```

Python 3.10 or later; the package accepts `langchain-core` 1.x. The examples on this page run in CI against
langchain-core 1.9.5 (on Python 3.10 the resolver installs langchain-core 1.7.7, because 1.8 and later need 3.11;
the examples pass there too, and the package's `test` extra, which needs `langchain-tests` 1.2, cannot be installed
on 3.10). The package's own tests read `OLIVIADB_SERVER_URL` and `OLIVIADB_API_KEY` and pass no CA file, where
this page reads `OLIVIADB_URL`, `OLIVIADB_KEY` and `OLIVIADB_CA_FILE`. Source and README:
[`adapters/langchain`](https://github.com/OliviaDB/oliviadb-python/tree/main/adapters/langchain)
(PyPI: `langchain-oliviadb`). Both classes have asynchronous methods (`aadd_texts`,
`asimilarity_search`, `aadd_messages`, ...) that run on the event loop with an `httpx` client, no thread per call.

## Vector store: `OliviaDBVectorStore` {#langchain-vectorstore}

`OliviaDBVectorStore(client, embedding, namespace=("langchain", "vectors"))` takes any LangChain `Embeddings`. A
document is one state document under `namespace` (`{"page_content", "metadata"}`, its id is the key) with the
embedding stored as its vector. A search embeds the query with the same object and ranks by cosine similarity in
OliviaDB; the score `similarity_search_with_score` returns is the similarity (higher is closer). The class passes
LangChain's `langchain-tests` vector store suite.

<!-- test: adapters/langchain/1-vectorstore.py -->
```python
import os
import zlib

from langchain_core.embeddings import Embeddings
from langchain_oliviadb import OliviaDBVectorStore
from oliviadb import OliviaDbClient


class WordEmbeddings(Embeddings):
    """A toy embedding for the example: words hashed into 64 buckets. Use your model's instead."""

    def embed_documents(self, texts: list[str]) -> list[list[float]]:
        out = []
        for t in texts:
            v = [0.0] * 64
            for w in t.lower().split():
                v[zlib.crc32(w.encode()) % 64] += 1.0
            out.append(v)
        return out

    def embed_query(self, text: str) -> list[float]:
        return self.embed_documents([text])[0]


client = OliviaDbClient(
    os.environ["OLIVIADB_URL"],
    api_key=os.environ["OLIVIADB_KEY"],
    ca_file=os.environ["OLIVIADB_CA_FILE"],
)
store = OliviaDBVectorStore(client, WordEmbeddings(), namespace=("langchain-docs", "notes"))
store.delete(ids=[d.id for d in store.similarity_search("anything", k=100) if d.id])  # start clean

ids = store.add_texts(
    [
        "the invoice for Acme is due in March",
        "the customer is allergic to peanuts",
        "the contract renews every January",
    ],
    metadatas=[{"kind": "billing", "year": 2026}, {"kind": "health", "year": 2025}, {"kind": "billing", "year": 2025}],
)

# Ranked by cosine similarity in OliviaDB; the score is the similarity (higher is closer).
for doc, score in store.similarity_search_with_score("invoice due March", k=2):
    print(f"{score:.2f} {doc.page_content}")

# A filter is applied by the server inside the search, so a selective one still returns k results.
print([d.page_content for d in store.similarity_search("the", k=5, filter={"kind": "billing", "year": {"$gt": 2025}})])

# Documents by id, and as a retriever.
print(store.get_by_ids([ids[1]])[0].metadata)
print(store.as_retriever(search_kwargs={"k": 1}).invoke("peanuts allergic")[0].page_content)
```

<!-- test: adapters/langchain/1-vectorstore.py.out -->
```text
0.61 the invoice for Acme is due in March
0.24 the customer is allergic to peanuts
['the invoice for Acme is due in March']
{'kind': 'health', 'year': 2025}
the customer is allergic to peanuts
```

* **Filters** are dicts over the metadata fields, run by the server inside the search, so a selective filter still
  returns `k` results: `{"kind": "pet"}`, `{"n": {"$gt": 1}}`, `{"$or": [...]}` (the operators of
  `/v1/state/search`).
* **Also:** `from_texts`, `get_by_ids`, `delete(ids)`, `add_documents`, `as_retriever`, and the async twins.
* **Not supported:** max marginal relevance search: `max_marginal_relevance_search`,
  `amax_marginal_relevance_search` and `as_retriever(search_type="mmr")` raise `NotImplementedError`
  (LangChain's `InMemoryVectorStore` has them), so code that uses `"mmr"` breaks when it switches to this store.
  The vector indexes a schema declares for typed aggregates; this store works on agent-state
  documents. Use those indexes through the SDK's typed queries.
* **Limits:** a document is at most 1 MiB; the server's [limits](../limits.md) apply.
* **Relevance scores are the cosine as it is**, from -1 to 1, not mapped to [0, 1]:
  `similarity_search_with_relevance_scores` can return a negative value (with a fake embedding: -0.131 to 1.0),
  and LangChain then warns "Relevance scores must be between 0 and 1". A `similarity_score_threshold`
  retriever works on the cosine scale; choose its threshold on that scale.
* **Input checks are the server's, not the adapter's.** `add_texts` with `metadatas` or `ids` shorter than
  `texts` raises a bare `IndexError` (`InMemoryVectorStore` raises `ValueError`): pass lists of the same
  length. An id with NUL or U+0001 is refused by the server (422 "key must be non-empty and without control
  bytes 0 and 1"; `oliviadb-langgraph` refuses it before any request). Metadata must be JSON (a `datetime` is a
  `TypeError`: convert it), and a NaN in a query vector is a 400 `malformed-json`. A metadata key that holds a dot
  (`"a.b"`) cannot be filtered on: the filter `{"a.b": 1}` reads the path `metadata.a.b` and finds nothing.
* **A batch is one transaction on a 0.6.4 server.** `add_texts` / `add_documents` check every document against the
  request limit (about 1 MiB with the vector; a `ValueError`, nothing stored) and send the batch as one `state_put`
  with `items` (up to 1,000 documents): all are stored or none, a document of the call that replaces an id that was
  stored stays as it was when the call fails. Against an earlier server, which answers 422 `unknown argument`, the
  adapter writes the documents one by one and, when a write fails, deletes the documents of that call that did not
  exist before; there a replaced document is not restored and a connection that drops during the cleanup can leave
  some. More than 1,000 documents in one call is a 422 from the server: split the call.
* **Async clients are not closed.** Each event loop gets its own `httpx.AsyncClient`, and the store has no
  `aclose()`: a script that ends an `asyncio.run(...)` of many concurrent calls prints `ResourceWarning: unclosed
  transport` lines at exit. They are warnings; nothing is lost.

## Chat history: `OliviaDBChatMessageHistory` {#langchain-history}

`OliviaDBChatMessageHistory(client, session_id, root=("langchain", "history"))` keeps one document per message
under `root + session_id`, under increasing keys, so a session reads back in the order it was written, from any
process. `clear()` deletes the session in one request (`state_delete` with `all`, 0.6.4 and later; one request
per message on an earlier server). `add_messages` / `aadd_messages` check every message against the request limit
first (a `ValueError`, nothing stored) and store the messages of one call in one transaction (`state_put` with
`items`, 0.6.4 and later, up to 1,000 messages): all or none, in one run of keys, whatever other processes write at
the same time. Against an earlier server the adapter appends them one after the other under a lock per session
(two calls of one process do not interleave, a second process can add messages between them) and deletes the ones
stored when a write fails. Use it as the `get_session_history` of `RunnableWithMessageHistory`. Both are deprecated by LangChain
(`BaseChatMessageHistory` since langchain-core 1.6.4, removal in 2.0: `RunnableWithMessageHistory` warns "Use
LangGraph's built-in persistence instead"); for new code use the [LangGraph checkpointer](langgraph.md#langgraph-checkpointer).
A session id with NUL or U+0001 gets the server's 422.

<!-- test: adapters/langchain/2-history.py -->
```python
import os

from langchain_core.messages import AIMessage, HumanMessage
from langchain_oliviadb import OliviaDBChatMessageHistory
from oliviadb import OliviaDbClient

client = OliviaDbClient(
    os.environ["OLIVIADB_URL"],
    api_key=os.environ["OLIVIADB_KEY"],
    ca_file=os.environ["OLIVIADB_CA_FILE"],
)
history = OliviaDBChatMessageHistory(client, session_id="user-1", root=("langchain-docs", "history"))
history.clear()  # start clean when you run this page again
history.add_messages([HumanMessage("Hi, I need an invoice."), AIMessage("For which customer?")])
history.add_user_message("Acme.")

# Another object, as another process would make it, reads the session in the order it was written.
again = OliviaDBChatMessageHistory(client, session_id="user-1", root=("langchain-docs", "history"))
for m in again.messages:
    print(f"{m.type}: {m.content}")
```

<!-- test: adapters/langchain/2-history.py.out -->
```text
human: Hi, I need an invoice.
ai: For which customer?
human: Acme.
```

The asynchronous methods are the same code on the event loop:

<!-- test: adapters/langchain/3-async.py -->
```python
import asyncio
import os

from langchain_core.messages import HumanMessage
from langchain_oliviadb import OliviaDBChatMessageHistory
from oliviadb import OliviaDbClient

client = OliviaDbClient(
    os.environ["OLIVIADB_URL"],
    api_key=os.environ["OLIVIADB_KEY"],
    ca_file=os.environ["OLIVIADB_CA_FILE"],
)


async def main() -> None:
    history = OliviaDBChatMessageHistory(client, session_id="async-1", root=("langchain-docs", "history"))
    await history.aclear()
    await history.aadd_messages([HumanMessage("first"), HumanMessage("second")])  # on the event loop, no thread
    print([m.content for m in await history.aget_messages()])


asyncio.run(main())
```

<!-- test: adapters/langchain/3-async.py.out -->
```text
['first', 'second']
```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, give our LangChain RAG chain an OliviaDBVectorStore with our
    embeddings under the namespace ("langchain", "<our app>"), load our documents with their metadata,
    retrieve with a metadata filter, and back RunnableWithMessageHistory with OliviaDBChatMessageHistory.
    Show that a second process reads the same session.
    ```

Anchors for links to this page: [`#langchain-vectorstore`](#langchain-vectorstore) and
[`#langchain-history`](#langchain-history).
