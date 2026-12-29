<!-- SPDX-License-Identifier: Apache-2.0 -->
# Framework adapters

Every integration of OliviaDB, adapters included, is on one page: [Integrations](integrations.md).

An adapter plugs OliviaDB into an agent framework's own persistence interface, so the
framework keeps its sessions, checkpoints and memories in OliviaDB instead of in process
memory or a file. What that gives an agent framework:

* **Durable sessions and checkpoints.** A conversation or a graph run survives a restart and
  can be resumed by another process that reaches the same server.
* **A state store with filters and TTL.** JSON documents under a namespace and key, found by
  filter or ranked search, optionally expiring.
* **Agent memory.** `remember` and `recall` for frameworks that have a memory interface
  ([Agent memory](agent-memory.md)).
* **Access control.** Every call runs under the API key's access profile: which namespaces,
  which fields, what is masked ([Agent state](agent-memory.md#agent-state)).
* **One database** for the application's data (native protocol) and for the agents' state.

The adapters use the SDKs' HTTP clients; no extra server port is needed. They do not make a
model faster or better, and they do not replace the framework: you keep writing your agent in
the framework, and only where it stores things changes.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/framework-adapters.svg"

<figcaption>The framework calls its adapter, the adapter calls the SDK client, the server checks the key's profile before it touches state or memory</figcaption>
</figure>

## Start in two minutes {#start}

**1. Run OliviaDB.** Either the container image or Homebrew:

=== "Container image"

    ```sh
    docker run -d --name oliviadb -p 127.0.0.1:8443:8443 -v oliviadb-data:/data ghcr.io/oliviadb/oliviadb:0.7
    until [ "$(docker inspect -f '{{.State.Health.Status}}' oliviadb)" = healthy ]; do sleep 1; done
    docker exec oliviadb cat /data/api-key > api-key        # the application's key
    docker cp oliviadb:/data/tls/server.pem server.pem       # the self-signed certificate (the CA to trust)
    ```

    The generated key has the `read` and `write` scope, which is what the adapters need
    ([the container image](docker.md)).

=== "Homebrew"

    ```sh
    brew tap oliviadb/tap
    brew trust --formula oliviadb/tap/oliviadb   # Homebrew 7 and later
    brew install oliviadb
    ```

    Then write the configuration and start the server as in
    [Start the binary with a configuration](run.md#start-the-binary-with-a-configuration):
    it creates `server.pem` (the certificate) and `api-key` (the key, with the `read` and
    `write` scope) in the directory where you run it.

**2. Tell your program where it is.** Every example on this page reads three variables:

```sh
export OLIVIADB_URL=https://localhost:8443
export OLIVIADB_KEY="$(cat api-key)"
export OLIVIADB_CA_FILE="$PWD/server.pem"
```

**3. Install the adapter of your framework** (a section below) and run its example. Python
adapters need Python 3.10 or later, with no upper bound, except LangGraph, Google ADK, Microsoft Agent
Framework, Pydantic AI, Haystack and AG2 (3.11 or later, what the frameworks themselves require) and CrewAI
(3.10 to 3.13, what CrewAI itself supports); install each in its own virtual environment, because the frameworks' own requirements
often conflict. Node.js adapters need Node.js 22.18 or later (the adapter packages declare it):
the examples are `.mts` files that Node runs directly, and Node strips TypeScript types by
default only from 22.18 (on 22.6 to 22.17 run them with `--experimental-strip-types`). Java
adapters Java 17 or later. Every example creates its client the same way: the URL, the API key
and the certificate to trust. Make one client per process and share it.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, start OliviaDB (the container image ghcr.io/oliviadb/oliviadb:0.7),
    save its API key and certificate, set OLIVIADB_URL, OLIVIADB_KEY and OLIVIADB_CA_FILE, then wire
    our framework's persistence interface to OliviaDB with its adapter from the Framework adapters
    page. Show that a second process resumes what the first one saved.
    ```

## Users and tenants {#users}

What an adapter does with a framework's user, session or thread argument. A **filter** is chosen
by your program on each call: it keeps data apart, it is not access control. Access control is the
API key: records are private to its `principal` unless written otherwise.

| Adapter | Argument | What it does |
|---|---|---|
| LlamaIndex memory block (`thread` given), Microsoft Agent Framework memory, Vercel AI SDK | `thread` or session id | Filters episodes by default; facts carry no thread and are then not recalled. `thread_only=False` / `threadOnly: false` recalls every thread and fact of the key |
| Pydantic AI memory, Strands memory store, n8n Memory | `thread`, session or conversation id | **Does not separate.** It ranks recall; every thread and fact of the key can be recalled. `thread_only`, where offered, leaves out other threads and all facts |
| LangGraph, n8n State | namespace | Filters |
| LangChain, OpenAI Agents SDK, LlamaIndex chat store, Microsoft Agent Framework history | session id | Filters: one history per id |
| Claude Agent SDK | `project_key`, `session_id` | Filters |
| Google ADK | `app_name`, `user_id` | Filters sessions and memory search |
| Agno | `user_id` | Filters when given; without it you get every user's memories |
| CrewAI | `scope` | Filters to the scope and below; without it, everything |
| Mem0 | `user_id`, `agent_id`, `run_id` | Filters when given in `filters` |
| Memori | `entity_id` | Filters facts by entity |
| Mastra | `resourceId` | Filters thread lists; a read by thread id alone returns the thread whoever's it is |
| AG2, Haystack, Letta Code | none | No per-user separation: use a key per person |


## LangGraph {#langgraph}

```sh
python -m pip install oliviadb-langgraph
```

Two parts, each with its own page section: a **checkpointer** (`OliviaDBSaver`: the state of a
thread after every step, pending writes, time travel) and a **store** (`OliviaDBStore`:
long-term memories by namespace, with filters, ranked search and TTL). Compile a graph with
either or both:

```python
app = builder.compile(checkpointer=OliviaDBSaver(client), store=OliviaDBStore(client))
```

* [Checkpointer: `OliviaDBSaver`](framework-adapters/langgraph.md#langgraph-checkpointer):
  `thread_id` and `checkpoint_ns`, resuming in a fresh process, state history and forking,
  async, large values, deleting a thread, [delete by run, copy and prune](framework-adapters/langgraph.md#checkpointer-operations).
* [Store: `OliviaDBStore`](framework-adapters/langgraph.md#langgraph-store): put, get, delete,
  search, TTL (also on read), your own embedding function, namespaces, batch, use inside a node, async.

Both sections have complete examples that run in CI against a server. Source and README:
[`adapters/langgraph`](https://github.com/OliviaDB/oliviadb-python/tree/main/adapters/langgraph)
(Python 3.11 or later; the package accepts langgraph 1.3 up to 2 and langgraph-checkpoint 4.4.1 up
to 5; the examples run against langgraph 1.3.4 and langgraph-checkpoint 4.4.1).

**LangGraph.js** has the same two pieces in `@olivia-db/langgraph` (`npm install @olivia-db/langgraph
@olivia-db/client @langchain/langgraph`), in the same storage layout, so a thread written by Python is read
by Node.js and the reverse: [LangGraph.js](framework-adapters/langgraph.md#langgraph-js),
[one thread in two languages](framework-adapters/langgraph.md#langgraph-js-python).

## LangChain {#langchain}

```sh
python -m pip install langchain-oliviadb
```

A **vector store** (`OliviaDBVectorStore`, cosine search with metadata filters run by the server) and a **chat
message history** (`OliviaDBChatMessageHistory`), both over agent state, sync and async:

```python
store = OliviaDBVectorStore(client, embeddings)                       # any LangChain Embeddings
history = OliviaDBChatMessageHistory(client, session_id="user-1")
```

* [Vector store](framework-adapters/langchain.md#langchain-vectorstore): add, search with a score, filters,
  get by id, retriever.
* [Chat history](framework-adapters/langchain.md#langchain-history): one session across processes, async.

Complete examples that run in CI against a server. Source and README:
[`adapters/langchain`](https://github.com/OliviaDB/oliviadb-python/tree/main/adapters/langchain)
(PyPI: `langchain-oliviadb`).

## CrewAI {#crewai}

```sh
python -m pip install oliviadb-crewai   # Python 3.10 to 3.13: CrewAI does not support 3.14
```

The storage of CrewAI's unified `Memory` (`OliviaDBStorage`). Install, example, options, errors, limits
and versions: [CrewAI](framework-adapters/crewai.md).

## LlamaIndex {#llamaindex}

```sh
python -m pip install oliviadb-llamaindex
```

A chat store and a memory block for LlamaIndex's `Memory`. Install, example, options, errors, limits
and versions: [LlamaIndex](framework-adapters/llamaindex.md).

## Google ADK {#google-adk}

```sh
python -m pip install oliviadb-google-adk
```

An ADK session service and memory service. Install, example, options, errors, limits
and versions: [Google ADK](framework-adapters/google-adk.md).

## OpenAI Agents SDK {#openai-agents-sdk}

```sh
python -m pip install oliviadb-openai-agents
```

The OpenAI Agents SDK's session (`OliviaDBSession`). Install, example, options, errors, limits
and versions: [OpenAI Agents SDK](framework-adapters/openai-agents.md).

## Microsoft Agent Framework {#microsoft-agent-framework}

```sh
python -m pip install oliviadb-agent-framework
```

A history provider and a memory provider for Microsoft Agent Framework. Install, example, options, errors, limits
and versions: [Microsoft Agent Framework](framework-adapters/agent-framework.md).

## Pydantic AI {#pydantic-ai}

```sh
pip install oliviadb-pydantic-ai
```

Pydantic AI's `ConversationStore` and a memory capability. Install, example, options, errors, limits
and versions: [Pydantic AI](framework-adapters/pydantic-ai.md).

## Haystack {#haystack}

```sh
pip install oliviadb-haystack
```

A Haystack document store with embedding and BM25 retrievers. Install, example, options, errors, limits
and versions: [Haystack](framework-adapters/haystack.md).

## Strands Agents {#strands-agents}

```sh
pip install oliviadb-strands
```

A Strands `Storage` for session snapshots and a `MemoryStore`. Install, example, options, errors, limits
and versions: [Strands Agents](framework-adapters/strands.md).

## Claude Agent SDK {#claude-agent-sdk}

```sh
pip install oliviadb-claude-agent-sdk
```

The Claude Agent SDK's `SessionStore`. Install, example, options, errors, limits
and versions: [Claude Agent SDK](framework-adapters/claude-agent-sdk.md).

## Agno {#agno}

```sh
pip install oliviadb-agno
```

An Agno database (`db=`) for sessions, memories, metrics, knowledge and traces. Install, example, options, errors, limits
and versions: [Agno](framework-adapters/agno.md).

## AG2 (AutoGen) {#ag2}

```sh
pip install oliviadb-ag2
```

AG2's knowledge store and history storage. Install, example, options, errors, limits
and versions: [AG2 (AutoGen)](framework-adapters/ag2.md).

## Mem0 {#mem0}

```sh
pip install oliviadb-mem0
```

A vector store of the open-source Mem0 `Memory`. Install, example, options, errors, limits
and versions: [Mem0](framework-adapters/mem0.md).

## Memori {#memori}

```sh
pip install oliviadb-memori
```

A storage connection for Memori with your own database. Install, example, options, errors, limits
and versions: [Memori](framework-adapters/memori.md).

## Letta Code {#letta-code}

```sh
letta install npm:@olivia-db/letta-code
```

A Letta Code mod that gives agents archival memory. Install, example, options, errors, limits
and versions: [Letta Code](framework-adapters/letta-code.md).

## Vercel AI SDK {#vercel-ai-sdk}

```sh
npm install @olivia-db/ai-sdk @olivia-db/client ai
```

Memory tools, a memory model wrapper and chat persistence for the AI SDK. Install, example, options, errors, limits
and versions: [Vercel AI SDK](framework-adapters/ai-sdk.md).

## Mastra {#mastra}

```sh
npm install @olivia-db/mastra @olivia-db/client @mastra/core @mastra/memory
```

The memory domain of a Mastra storage. Install, example, options, errors, limits
and versions: [Mastra](framework-adapters/mastra.md).

## LangChain4j {#langchain4j}

`com.olivia-db:oliviadb-langchain4j` has `OliviaDbChatMemoryStore`, LangChain4j's `ChatMemoryStore`, and
`OliviaDbEmbeddingStore`, an `EmbeddingStore<TextSegment>` with metadata filters.
**[The LangChain4j page](framework-adapters/langchain4j.md)** has installation, a complete example (chat
memory, embedding store, agent memory), every option, errors, limits and supported versions.

## Spring AI {#spring-ai}

`com.olivia-db:oliviadb-spring-ai` has `OliviaDbChatMemoryRepository`, Spring AI's `ChatMemoryRepository`,
`OliviaDbSessionRepository`, its `SessionRepository`, and `OliviaDbVectorStore`, a `VectorStore` with metadata
filters. **[The Spring AI page](framework-adapters/spring-ai.md)** has installation, a complete example (chat
memory, sessions, vector store, agent memory), every option, errors, limits and supported versions. For Spring
repositories over business records, see the separate [Spring Boot integration](spring.md).

## Choosing MCP or an adapter {#mcp-or-adapter}

!!! tip "Which one?"
    * **Your agent calls tools** (Claude, ChatGPT, an IDE agent, any MCP client): use the
      [MCP server](mcp.md). The model sees `memory_remember`, `memory_recall` and the data tools
      and decides when to call them. Nothing to install in the agent.
    * **Your framework asks for a session, a checkpointer, a chat store or a vector store**
      (it will call that interface itself, on every turn, whether or not a model asks): use the
      adapter of the framework.
    * **Application records** (customers, orders): keep them on the
      [native protocol](protocols.md) with a typed client; the adapters keep agent state only.

    The two can share one server and one key's profile: an adapter keeps the framework's state,
    MCP gives the same agent the memory tools.

## Switches and limits

* Enable or remove the adapter in the framework's own configuration. No new server
  listener is needed. Changing adapters does not migrate old state; keep the same
  application namespace to reconnect the same adapter, not to interchange different
  frameworks' document formats.
* The limit is on the **request body**: 1 MiB (1,048,576 bytes), HTTP 413 `body-too-large`, see
  [limits](limits.md). The body is the JSON of the whole request, so the value's JSON encoding
  counts (quotes and backslashes are escaped, and a JSON string inside a document is escaped
  twice); before 0.6.0 the Python client also wrote every non-ASCII character as a `\uXXXX` escape (6 bytes for a character in
  the Basic Multilingual Plane, 12 for an emoji); 0.6.0 sends UTF-8 over HTTP, so a character counts as its 2 to 4
  UTF-8 bytes and the adapters are no longer affected. What the adapters do about it:

  | Adapter | Large values |
  | --- | --- |
  | LangGraph (`OliviaDBSaver`) | A channel value, a pending write, a checkpoint or its metadata over 256 K characters of base64 is split into pieces in the `parts` namespace of the thread; the document that names them is written last. |
  | Vercel AI SDK (`saveChat`) | A chat over 256 K characters of JSON is split by messages into pieces next to the chat document, replaced as a whole. One message over 1 MiB is refused with the server's 413. |
  | LangChain4j (`OliviaDbChatMemoryStore`) | One document per message, in the namespace of the chat (a counter key); `updateMessages` writes only what changed (an added message is one write, a window that drops the oldest is one delete and one write, as long as the list keeps its first messages: a `SystemMessage` kept at the front, as `MessageWindowChatMemory` does by default, makes every add once the window is full rewrite the whole window, because the list no longer matches the stored one from its front; the result is the same, the cost is a write per message). A single message over 1 MiB is refused with 413. A chat stored as one document by versions before 0.6 is still read and replaced at the next update. |
  | Other adapters | One document per value, message or item (the Spring AI repository, one per message, as the LangChain4j store now): a single item over 1 MiB is refused with 413 (the Python client raises `OliviaDbError` with status 413, not `OutcomeUnknownError`, also for a body of several MiB). |

* The AI SDK middleware (`withOliviaDbMemory`) remembers each exchange of `generateText` and of
  `streamText`; a stream that ends with an error part, or that the caller cancels, is not remembered.
* Server [limits](limits.md) apply. A search over framework-supplied embeddings
  needs a consistent embedding model and vector dimension. It is not the memory
  recall and reranking pipeline.
* **`saveAll` of the Spring AI chat memory replaces a conversation as one step** (see
  [its page](framework-adapters/spring-ai.md)).
* These interfaces do not grant aggregate access, fact assertion and retraction,
  watches or subject erasure. Use the [MCP tools](mcp.md) or an appropriate SDK for
  those, with their own rights. Do not treat deleting a framework chat as subject
  erasure.

## Troubleshooting

| You see | Cause and fix |
| --- | --- |
| `CERTIFICATE_VERIFY_FAILED`, `unable to verify the first certificate`, `PKIX path building failed` | The client does not trust the server's certificate. Pass the certificate file as the CA: `ca_file=` (Python), `caFile` (Node.js), `.caFile(Path.of(...))` on the Java builder. A server behind a certificate from a public authority needs none. Use the host name the certificate names (`localhost` for the examples). The Python client does not retry a certificate failure: it ends at once with `UnavailableError` (status 503, `retryable=False`) whose text is `... localhost: [SSL: CERTIFICATE_VERIFY_FAILED] ... (the request did not reach the server: its certificate is not trusted; pass ca_file=)`: the status 503 and the exception type say "server unavailable", but the server was never reached; read the text after the colon. |
| `403` (`ForbiddenError`; the server's text is `state_append is not granted to this caller`, or the same with the operation's name, `state_put` and so on) | The key's profile does not allow the call: writing state and memory needs the `write` scope, reading `read`; an agent policy may also limit namespaces and fields. Create a key with the profiles the adapter needs ([the container image](docker.md), [Agent state](agent-memory.md#agent-state)). |
| `401 https://olivia-db.com/problems/unauthorized: unknown API key` (Python: `OliviaDbError`, no subclass) | The key is missing or wrong: check `OLIVIADB_KEY` (the file's content, no trailing text) and that the server has the hash of that key. The answer can take up to 5 s after earlier failures from the same address (the anti-guessing back-off; a success does not reset it): a test of a wrong key should not assert a short time. |
| A second process, or another application, sees nothing the first saved | State is private to the principal that wrote it. Use the same key (or one of the same principal) and the same `root` namespace and the same session, thread or memory id. A different `root` is a different, empty space. |
| Two frameworks overwrite each other's data | They share a root. Give each application and each framework its own root (`["langgraph", "support"]`, `["crewai", "support"]`); their document formats differ. |
| `413 body-too-large` (`request bodies are limited to 1048576 bytes`) | One request body passed 1 MiB: see the limits table above. |
| `ConcurrentRunError` (LangGraph) | `single_writer=True` and two runs continued the same checkpoint; see the [checkpointer](framework-adapters/langgraph.md#langgraph-checkpointer). |
| `ConflictError` or `OliviaDbConflictError` | Another process changed the same document at the same time; retry the step. |
| `pip` cannot resolve two adapters together | Install each adapter in its own virtual environment. |

## LangChain's integrations catalog {#langchain-catalog}

LangChain's integrations catalog lists `OliviaDBSaver` on its
[checkpointers](https://docs.langchain.com/oss/python/integrations/checkpointers) page and
`OliviaDBStore` on its [stores](https://docs.langchain.com/oss/python/integrations/stores)
page. The entries (class name, PyPI name and a link) open this framework adapters overview, which
leads to the LangGraph page, where
[the checkpointer](framework-adapters/langgraph.md#langgraph-checkpointer) and
[the store](framework-adapters/langgraph.md#langgraph-store) have a section each, with the setup,
every method the adapter implements, what is not supported, and runnable examples. The source is
in [`adapters/langgraph`](https://github.com/OliviaDB/oliviadb-python/tree/main/adapters/langgraph)
of the Python client's repository (PyPI: `oliviadb-langgraph`).

LangChain's [vector stores](https://docs.langchain.com/oss/python/integrations/vectorstores) page has no OliviaDB
entry yet; the catalog does not list
message histories, so the chat history is documented here only: [the vector store](framework-adapters/langchain.md#langchain-vectorstore)
and [the chat history](framework-adapters/langchain.md#langchain-history) have a section each.
