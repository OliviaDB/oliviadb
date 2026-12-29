---
title: Integrations
hide:
  - navigation
  - toc
---

<!-- SPDX-License-Identifier: Apache-2.0 -->
# Integrations

Every library, adapter, plugin and tool that comes with OliviaDB. A tile's title and its Guide link lead to our page about it. Maven artifacts take the version of your OliviaDB release.

<nav class="olv-jump" aria-label="Groups" markdown>
[Client libraries](#client-libraries) [AI agent frameworks](#ai-agent-frameworks) [MCP server, coding agents, plugins and skills](#mcp-server-coding-agents-plugins-and-skills) [DL/I and mainframe](#dli-and-mainframe) [Spring, testing and migrations](#spring-testing-and-migrations) [Data and messaging](#data-and-messaging) [Deployment](#deployment) [Observability](#observability) [Embedded database](#embedded-database) [Editors](#editors)
</nav>

## :material-code-braces: Client libraries { #client-libraries }

Each library also reads and writes [objects of your own classes](sdk2/index.md), with guides for Spring Boot, Quarkus, FastAPI, Django, Flask, Next.js, NestJS, Express, Fastify, axum, Actix Web and more.

<div class="olv-tiles" markdown>

<div class="olv-tile" markdown>

[Python client](sdks.md){ .olv-tile__link }

Calls the server from Python 3.10 or later, with blocking clients or asyncio ones, using only the standard library. You get records and transactions, agent memory and state, and change streams, over HTTP or over one native connection.

<span class="olv-tile__kind">Python</span>

<div class="highlight"><pre><code><span class="olv-w">pip</span> <span class="olv-w">install</span> <span class="olv-w">oliviadb</span></code></pre></div>

[Guide](sdks.md){ aria-label="Guide: Python client" } [PyPI](https://pypi.org/project/oliviadb/){ aria-label="PyPI: Python client" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[TypeScript client](sdks.md){ .olv-tile__link }

Calls the server from Node.js 22.18 or later, as ES modules or CommonJS. The HTTP client takes any fetch and the native one carries many requests on one connection; code generated from your schema adds typed records and transactions.

<span class="olv-tile__kind">TypeScript</span>

<div class="highlight"><pre><code><span class="olv-w">npm</span> <span class="olv-w">install</span> <span class="olv-w">@olivia-db/client</span></code></pre></div>

[Guide](sdks.md){ aria-label="Guide: TypeScript client" } [npm](https://www.npmjs.com/package/@olivia-db/client){ aria-label="npm: TypeScript client" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Java client](sdks.md){ .olv-tile__link }

Calls the server from Java 17 or later, thread-safe, with blocking calls or `CompletableFuture` ones. A native pool reconnects after a restart and moves between its nodes, and code generated from your schema gives typed records and transactions.

<span class="olv-tile__kind">Java</span>

<div class="highlight"><pre><code><span class="olv-w">com.olivia-db:</span><wbr><span class="olv-w">oliviadb-client</span></code></pre></div>

[Guide](sdks.md){ aria-label="Guide: Java client" } [Maven Central](https://central.sonatype.com/artifact/com.olivia-db/oliviadb-client){ aria-label="Maven Central: Java client" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Rust client](sdks.md){ .olv-tile__link }

Blocking calls over rustls, and an async native client for tokio. It is also the runtime of the code `oliviadb codegen` writes, where an operation your profile does not grant does not compile.

<span class="olv-tile__kind">Rust</span>

<div class="highlight"><pre><code><span class="olv-w">cargo</span> <span class="olv-w">add</span> <span class="olv-w">oliviadb</span></code></pre></div>

[Guide](sdks.md){ aria-label="Guide: Rust client" } [crates.io](https://crates.io/crates/oliviadb){ aria-label="crates.io: Rust client" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Network API](network-api.md){ .olv-tile__link }

The server's HTTPS interface, JSON in and out, for records, agent memory and state, change streams and reports. Any language with an HTTP client can use it, through an ordinary HTTPS proxy.

Part of the server
{ .olv-tile__note }

[Guide](network-api.md){ aria-label="Guide: Network API" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Redis protocol](facades.md){ .olv-tile__link }

Lets `redis-cli` and Redis client libraries read and write your records, each a hash under its path, within your access profile. You reuse Redis code without an OliviaDB library; it is not a full Redis server.

Part of the server, off by default
{ .olv-tile__note }

[Guide](facades.md){ aria-label="Guide: Redis protocol" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Rust derive](code-first.md){ .olv-tile__link }

`#[derive(oliviadb::Node)]` turns your structs into an OliviaDB schema; the macro crate `oliviadb-derive` comes with the client's `derive` feature. You describe records in Rust and review the `.olv` text it writes before you deploy it.

<span class="olv-tile__kind">Rust</span>

<div class="highlight"><pre><code><span class="olv-w">cargo</span> <span class="olv-w">add</span> <span class="olv-w">oliviadb</span></code></pre></div>

[Guide](code-first.md){ aria-label="Guide: Rust derive" } [crates.io](https://crates.io/crates/oliviadb-derive){ aria-label="crates.io: Rust derive" }
{ .olv-tile__links }

</div>

</div>

## :material-robot-outline: AI agent frameworks { #ai-agent-frameworks }

Each adapter stores a framework's sessions, checkpoints or memories in OliviaDB ([Framework adapters](framework-adapters.md)).

<div class="olv-tiles" markdown>

<div class="olv-tile" markdown>

[LangGraph](framework-adapters.md#langgraph){ .olv-tile__link }

Keeps every step of a graph run in OliviaDB, so that a run survives a restart and goes on in another process. The store holds long-term data under namespaces, found by filter or by meaning.

<span class="olv-tile__kind">Python</span>

<div class="highlight"><pre><code><span class="olv-w">pip</span> <span class="olv-w">install</span> <span class="olv-w">oliviadb-langgraph</span></code></pre></div>

[Guide](framework-adapters.md#langgraph){ aria-label="Guide: LangGraph" } [LangChain docs](https://docs.langchain.com/oss/python/integrations/checkpointers){ aria-label="LangChain docs: LangGraph" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[LangChain](framework-adapters.md#langchain){ .olv-tile__link }

A vector store whose metadata filters run in the server, and a chat history kept one document per message. A conversation reads back from any process, in the order it was written.

<span class="olv-tile__kind">Python</span>

<div class="highlight"><pre><code><span class="olv-w">pip</span> <span class="olv-w">install</span> <span class="olv-w">langchain-oliviadb</span></code></pre></div>

[Guide](framework-adapters.md#langchain){ aria-label="Guide: LangChain" } [PyPI](https://pypi.org/project/langchain-oliviadb/){ aria-label="PyPI: LangChain" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[OpenAI Agents SDK](framework-adapters.md#openai-agents-sdk){ .olv-tile__link }

Implements the SDK's session protocol, so the runner reads the history before a turn and appends to it afterwards. A conversation outlives the process, and items can expire after a time you set.

<span class="olv-tile__kind">Python</span>

<div class="highlight"><pre><code><span class="olv-w">pip</span> <span class="olv-w">install</span> <span class="olv-w">oliviadb-openai-agents</span></code></pre></div>

[Guide](framework-adapters.md#openai-agents-sdk){ aria-label="Guide: OpenAI Agents SDK" } [PyPI](https://pypi.org/project/oliviadb-openai-agents/){ aria-label="PyPI: OpenAI Agents SDK" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[LlamaIndex](framework-adapters.md#llamaindex){ .olv-tile__link }

Keeps a session's chat history, and adds a memory block that stores the messages pushed out of the short-term window. What is relevant to the latest message is recalled back into the prompt.

<span class="olv-tile__kind">Python</span>

<div class="highlight"><pre><code><span class="olv-w">pip</span> <span class="olv-w">install</span> <span class="olv-w">oliviadb-llamaindex</span></code></pre></div>

[Guide](framework-adapters.md#llamaindex){ aria-label="Guide: LlamaIndex" } [PyPI](https://pypi.org/project/oliviadb-llamaindex/){ aria-label="PyPI: LlamaIndex" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[CrewAI](framework-adapters.md#crewai){ .olv-tile__link }

The storage of CrewAI's unified Memory: one document per memory with its embedding, scopes as namespaces. A crew finds by meaning what it learned in earlier runs, with the embedder you give it.

<span class="olv-tile__kind">Python</span>

<div class="highlight"><pre><code><span class="olv-w">pip</span> <span class="olv-w">install</span> <span class="olv-w">oliviadb-crewai</span></code></pre></div>

[Guide](framework-adapters.md#crewai){ aria-label="Guide: CrewAI" } [PyPI](https://pypi.org/project/oliviadb-crewai/){ aria-label="PyPI: CrewAI" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Vercel AI SDK](framework-adapters.md#vercel-ai-sdk){ .olv-tile__link }

Memory tools the model can call, a model wrapper that recalls and remembers around each exchange, and saving of chat UI messages. Reloading a chat by its id brings the messages back.

<span class="olv-tile__kind">TypeScript</span>

<div class="highlight"><pre><code><span class="olv-w">npm</span> <span class="olv-w">install</span> <span class="olv-w">@olivia-db/ai-sdk</span></code></pre></div>

[Guide](framework-adapters.md#vercel-ai-sdk){ aria-label="Guide: Vercel AI SDK" } [npm](https://www.npmjs.com/package/@olivia-db/ai-sdk){ aria-label="npm: Vercel AI SDK" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Claude Agent SDK](framework-adapters.md#claude-agent-sdk){ .olv-tile__link }

A session store the SDK mirrors each session transcript to, subagent transcripts included. A session can be resumed on another host that reaches the server.

<span class="olv-tile__kind">Python</span>

<div class="highlight"><pre><code><span class="olv-w">pip</span> <span class="olv-w">install</span> <span class="olv-w">oliviadb-claude-agent-sdk</span></code></pre></div>

[Guide](framework-adapters.md#claude-agent-sdk){ aria-label="Guide: Claude Agent SDK" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Google ADK](framework-adapters.md#google-adk){ .olv-tile__link }

A session service for sessions, events and user and app state, and a memory service with ranked search. Give both to the Runner, and an agent keeps them across restarts.

<span class="olv-tile__kind">Python</span>

<div class="highlight"><pre><code><span class="olv-w">pip</span> <span class="olv-w">install</span> <span class="olv-w">oliviadb-google-adk</span></code></pre></div>

[Guide](framework-adapters.md#google-adk){ aria-label="Guide: Google ADK" } [PyPI](https://pypi.org/project/oliviadb-google-adk/){ aria-label="PyPI: Google ADK" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Microsoft Agent Framework](framework-adapters.md#microsoft-agent-framework){ .olv-tile__link }

Two context providers: one keeps a session's messages, the other recalls memories before a run and passes them as a user message marked as data. The exchange is remembered after the run.

<span class="olv-tile__kind">Python</span>

<div class="highlight"><pre><code><span class="olv-w">pip</span> <span class="olv-w">install</span> <span class="olv-w">oliviadb-agent-framework</span></code></pre></div>

[Guide](framework-adapters.md#microsoft-agent-framework){ aria-label="Guide: Microsoft Agent Framework" } [PyPI](https://pypi.org/project/oliviadb-agent-framework/){ aria-label="PyPI: Microsoft Agent Framework" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[LangGraph.js](framework-adapters.md#langgraph){ .olv-tile__link }

A checkpointer and a long-term store for graphs written in JavaScript or TypeScript. The storage layout is the Python adapter's, so a thread written by one language is read by the other.

<span class="olv-tile__kind">TypeScript</span>

<div class="highlight"><pre><code><span class="olv-w">npm</span> <span class="olv-w">install</span> <span class="olv-w">@olivia-db/langgraph</span></code></pre></div>

[Guide](framework-adapters.md#langgraph){ aria-label="Guide: LangGraph.js" } [npm](https://www.npmjs.com/package/@olivia-db/langgraph){ aria-label="npm: LangGraph.js" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Spring AI](framework-adapters/spring-ai.md){ .olv-tile__link }

A chat memory repository that replaces a conversation as one step, and a vector store that uses your embedding model. Parallel saves leave one complete conversation, not a mix.

<span class="olv-tile__kind">Java</span>

<div class="highlight"><pre><code><span class="olv-w">com.olivia-db:</span><wbr><span class="olv-w">oliviadb-spring-ai</span></code></pre></div>

[Guide](framework-adapters/spring-ai.md){ aria-label="Guide: Spring AI" } [Maven Central](https://central.sonatype.com/artifact/com.olivia-db/oliviadb-spring-ai){ aria-label="Maven Central: Spring AI" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[LangChain4j](framework-adapters/langchain4j.md){ .olv-tile__link }

A chat memory store that writes only the messages that changed, and an embedding store searched by cosine similarity. Plug them into LangChain4j's memory and retrieval as they are.

<span class="olv-tile__kind">Java</span>

<div class="highlight"><pre><code><span class="olv-w">com.olivia-db:</span><wbr><span class="olv-w">oliviadb-langchain4j</span></code></pre></div>

[Guide](framework-adapters/langchain4j.md){ aria-label="Guide: LangChain4j" } [Maven Central](https://central.sonatype.com/artifact/com.olivia-db/oliviadb-langchain4j){ aria-label="Maven Central: LangChain4j" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Mastra](framework-adapters.md#mastra){ .olv-tile__link }

The memory storage of Mastra: threads, messages, resources and working memory. Every instance that reaches the server shares them, and a concurrent change is reported instead of lost.

<span class="olv-tile__kind">TypeScript</span>

<div class="highlight"><pre><code><span class="olv-w">npm</span> <span class="olv-w">install</span> <span class="olv-w">@olivia-db/mastra</span></code></pre></div>

[Guide](framework-adapters.md#mastra){ aria-label="Guide: Mastra" } [npm](https://www.npmjs.com/package/@olivia-db/mastra){ aria-label="npm: Mastra" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Pydantic AI](framework-adapters.md#pydantic-ai){ .olv-tile__link }

A conversation store that writes only the messages a run added, and a capability that recalls memory and passes it as a user message marked as data. Two workers that change one conversation get a conflict instead of losing a turn.

<span class="olv-tile__kind">Python</span>

<div class="highlight"><pre><code><span class="olv-w">pip</span> <span class="olv-w">install</span> <span class="olv-w">oliviadb-pydantic-ai</span></code></pre></div>

[Guide](framework-adapters.md#pydantic-ai){ aria-label="Guide: Pydantic AI" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Mem0](framework-adapters.md#mem0){ .olv-tile__link }

A vector store for Mem0's open-source Memory class, registered as the provider `oliviadb`. Cosine search and Mem0's filters run in the server, and keyword search uses BM25.

<span class="olv-tile__kind">Python</span>

<div class="highlight"><pre><code><span class="olv-w">pip</span> <span class="olv-w">install</span> <span class="olv-w">oliviadb-mem0</span></code></pre></div>

[Guide](framework-adapters.md#mem0){ aria-label="Guide: Mem0" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[n8n](n8n.md){ .olv-tile__link }

A community node that remembers, recalls and stores documents from a workflow, or serves an AI Agent as a tool. A retried item is not remembered twice.

<span class="olv-tile__kind">TypeScript</span>

<div class="highlight"><pre><code><span class="olv-w">n8n-nodes-oliviadb</span></code></pre></div>

[Guide](n8n.md){ aria-label="Guide: n8n" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Haystack](framework-adapters.md#haystack){ .olv-tile__link }

A document store with BM25 and embedding retrievers for your pipelines, synchronous and asynchronous. A store made from a URL and a key is saved with the pipeline's YAML.

<span class="olv-tile__kind">Python</span>

<div class="highlight"><pre><code><span class="olv-w">pip</span> <span class="olv-w">install</span> <span class="olv-w">oliviadb-haystack</span></code></pre></div>

[Guide](framework-adapters.md#haystack){ aria-label="Guide: Haystack" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Strands Agents](framework-adapters.md#strands-agents){ .olv-tile__link }

A snapshot storage that saves the agent's conversation after each call, and a memory store its memory manager searches. A new agent with the same session id resumes where the last one stopped.

<span class="olv-tile__kind">Python</span>

<div class="highlight"><pre><code><span class="olv-w">pip</span> <span class="olv-w">install</span> <span class="olv-w">oliviadb-strands</span></code></pre></div>

[Guide](framework-adapters.md#strands-agents){ aria-label="Guide: Strands Agents" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Agno](framework-adapters.md#agno){ .olv-tile__link }

An Agno database for the sessions, user memories, knowledge content and traces of agents, teams and workflows. Every database method stays Agno's own code, with its tables kept as documents.

<span class="olv-tile__kind">Python</span>

<div class="highlight"><pre><code><span class="olv-w">pip</span> <span class="olv-w">install</span> <span class="olv-w">oliviadb-agno</span></code></pre></div>

[Guide](framework-adapters.md#agno){ aria-label="Guide: Agno" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[AG2](framework-adapters.md#ag2){ .olv-tile__link }

A knowledge store, the file system where an AG2 agent keeps what it knows, and the storage of a stream's events. Several processes can append without overwriting each other, and a conversation resumes in another one.

<span class="olv-tile__kind">Python</span>

<div class="highlight"><pre><code><span class="olv-w">pip</span> <span class="olv-w">install</span> <span class="olv-w">oliviadb-ag2</span></code></pre></div>

[Guide](framework-adapters.md#ag2){ aria-label="Guide: AG2" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Memori](framework-adapters.md#memori){ .olv-tile__link }

Lets Memori use OliviaDB as your own database for conversations, facts and its knowledge graph. A later session gets earlier turns back; no transaction spans several records.

<span class="olv-tile__kind">Python</span>

<div class="highlight"><pre><code><span class="olv-w">pip</span> <span class="olv-w">install</span> <span class="olv-w">oliviadb-memori</span></code></pre></div>

[Guide](framework-adapters.md#memori){ aria-label="Guide: Memori" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Letta Code](framework-adapters.md#letta-code){ .olv-tile__link }

A mod that gives a Letta Code agent two tools, to insert into and to search an archival memory. The passages stay in OliviaDB; Letta's own memory files and conversations stay with Letta.

<span class="olv-tile__kind">TypeScript</span>

<div class="highlight"><pre><code><span class="olv-w">letta</span> <span class="olv-w">install</span> <span class="olv-w">npm:@olivia-db/letta-code</span></code></pre></div>

[Guide](framework-adapters.md#letta-code){ aria-label="Guide: Letta Code" }
{ .olv-tile__links }

</div>

</div>

## :material-robot-happy-outline: MCP server, coding agents, plugins and skills { #mcp-server-coding-agents-plugins-and-skills }

<div class="olv-tiles" markdown>

<div class="olv-tile" markdown>

[MCP server](mcp.md){ .olv-tile__link }

Gives any MCP client tools to remember, recall and walk through memory, and, under an access profile, to read your data. The agent needs no code of yours: the tools describe themselves.

`oliviadb-mcp` for stdio is also in the release archives
{ .olv-tile__note }

<div class="highlight"><pre><code><span class="olv-w">docker</span> <span class="olv-w">pull</span> <span class="olv-w">ghcr.io/oliviadb/oliviadb-mcp</span></code></pre></div>

[Guide](mcp.md){ aria-label="Guide: MCP server" } [Glama](https://glama.ai/mcp/servers/OliviaDB/oliviadb){ aria-label="Glama: MCP server" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Agent skills](skills.md){ .olv-tile__link }

Three skills that teach a coding agent to develop against OliviaDB, to migrate to it and to operate it. The agent follows decision rules and exact commands instead of guessing them.

In `skills/` of the repository
{ .olv-tile__note }

[Guide](skills.md){ aria-label="Guide: Agent skills" } [GitHub](https://github.com/OliviaDB/oliviadb/tree/main/skills){ aria-label="GitHub: Agent skills" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Plugin package](guide-coding-agent.md#plugin-packages){ .olv-tile__link }

Installs the three skills, a setup command and a memory MCP server in a coding agent in one step. The memory lives in a Docker volume on your machine.

From the repository
{ .olv-tile__note }

[Guide](guide-coding-agent.md#plugin-packages){ aria-label="Guide: Plugin package" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Runbook for coding agents](guide-coding-agent.md){ .olv-tile__link }

Takes you from nothing to a checked schema, a generated client and a passing test against a live server, with a coding agent doing the work. Its commands are run by a test.

[Guide](guide-coding-agent.md){ aria-label="Guide: Runbook for coding agents" }
{ .olv-tile__links }

</div>

</div>

## :material-server-network: DL/I and mainframe { #dli-and-mainframe }

DL/I is the call interface of IMS, IBM's hierarchical database on mainframes: a program reads and changes the records of a hierarchy one call at a time. These packages make the same calls on data in OliviaDB, for teams that move COBOL programs step by step and write new parts in Java, Python, Node.js or Rust on the same data, or that test a migration. A new application without IMS history takes an ordinary [client library](#client-libraries).

<div class="olv-tiles" markdown>

<div class="olv-tile" markdown>

[DL/I client for Java](dli-quickstart.md){ .olv-tile__link }

Makes the DL/I calls of an IMS program from Java, through the PCBs of a scheduled PSB. `oliviadb codegen` adds a record per segment, a Spring Data repository per root and a class per PSB, from your DBDs, PSBs and copybooks.

<span class="olv-tile__kind">Java</span>

<div class="highlight"><pre><code><span class="olv-w">com.olivia-db:</span><wbr><span class="olv-w">oliviadb-dli</span></code></pre></div>

[Guide](dli-quickstart.md){ aria-label="Guide: DL/I client for Java" } [Typed classes](dli-codegen.md){ aria-label="Typed classes: DL/I client for Java" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[DL/I client for Python](dli-quickstart.md){ .olv-tile__link }

Makes the DL/I calls of an IMS program (GU, GN, ISRT, REPL, DLET) from Python, with builders for search arguments. `oliviadb codegen` adds a dataclass per segment and a class per PSB, from your DBDs, PSBs and copybooks.

<span class="olv-tile__kind">Python</span>

<div class="highlight"><pre><code><span class="olv-w">pip</span> <span class="olv-w">install</span> <span class="olv-w">oliviadb-dli</span></code></pre></div>

[Guide](dli-quickstart.md){ aria-label="Guide: DL/I client for Python" } [Typed classes](dli-codegen.md){ aria-label="Typed classes: DL/I client for Python" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[DL/I client for Node.js](dli-quickstart.md){ .olv-tile__link }

Makes DL/I calls from Node.js with promises; the package carries the native library for Linux and macOS. `oliviadb codegen typescript` adds an interface per segment and a class per PSB, from your DBDs, PSBs and copybooks.

<span class="olv-tile__kind">TypeScript</span>

<div class="highlight"><pre><code><span class="olv-w">npm</span> <span class="olv-w">install</span> <span class="olv-w">@olivia-db/dli</span></code></pre></div>

[Guide](dli-quickstart.md){ aria-label="Guide: DL/I client for Node.js" } [Typed classes](dli-codegen.md){ aria-label="Typed classes: DL/I client for Node.js" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[DL/I client for Rust](dli-quickstart.md){ .olv-tile__link }

Makes the calls of an IMS program from Rust, and backs out a program dropped without `terminate()`. `oliviadb codegen` adds a struct per segment and a type per PSB, from your DBDs, PSBs and copybooks.

<span class="olv-tile__kind">Rust</span>

<div class="highlight"><pre><code><span class="olv-w">cargo</span> <span class="olv-w">add</span> <span class="olv-w">oliviadb-dli</span></code></pre></div>

[Guide](dli-quickstart.md){ aria-label="Guide: DL/I client for Rust" } [Typed classes](dli-codegen.md){ aria-label="Typed classes: DL/I client for Rust" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[DL/I segment mapping](dli-codegen-java.md){ .olv-tile__link }

Annotations that map Java records to IMS segments, with offsets, packed decimals and child lists. The records read and write a segment's bytes by the layout they declare.

<span class="olv-tile__kind">Java</span>

<div class="highlight"><pre><code><span class="olv-w">com.olivia-db:</span><wbr><span class="olv-w">oliviadb-dli-mapping</span></code></pre></div>

[Guide](dli-codegen-java.md){ aria-label="Guide: DL/I segment mapping" } [Maven Central](https://central.sonatype.com/artifact/com.olivia-db/oliviadb-dli-mapping){ aria-label="Maven Central: DL/I segment mapping" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Maven plugin, segment records](dli-codegen-java.md){ .olv-tile__link }

Generates Java records and repositories from your DBDs, PSBs and copybooks as a step of the Maven build. Nobody types a segment layout twice.

<span class="olv-tile__kind">Java</span>

<div class="highlight"><pre><code><span class="olv-w">com.olivia-db:</span><wbr><span class="olv-w">oliviadb-codegen-maven-plugin</span></code></pre></div>

[Guide](dli-codegen-java.md){ aria-label="Guide: Maven plugin, segment records" } [Maven Central](https://central.sonatype.com/artifact/com.olivia-db/oliviadb-codegen-maven-plugin){ aria-label="Maven Central: Maven plugin, segment records" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[GnuCOBOL](dli-gnucobol.md){ .olv-tile__link }

Shows the three ways a GnuCOBOL program's `CALL 'CBLTDLI'` reaches OliviaDB, on one sample program. Your program's source stays as it is.

The library is in the release archives
{ .olv-tile__note }

<span class="olv-tile__kind">COBOL</span>

[Guide](dli-gnucobol.md){ aria-label="Guide: GnuCOBOL" } [GnuCOBOL](https://gnucobol.sourceforge.io/){ aria-label="GnuCOBOL: GnuCOBOL" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[COBOL Check](cobol-check.md){ .olv-tile__link }

Runs COBOL Check unit tests with the DL/I calls made for real instead of mocked. Each test case finds the database as the suite loaded it.

A sample in `samples/cobol-check`
{ .olv-tile__note }

<span class="olv-tile__kind">COBOL</span>

[Guide](cobol-check.md){ aria-label="Guide: COBOL Check" } [COBOL Check](https://github.com/openmainframeproject/cobol-check){ aria-label="COBOL Check: COBOL Check" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[opensource COBOL 4J](cobol4j.md){ .olv-tile__link }

Runs COBOL compiled to Java on an OliviaDB store: `CALL 'CBLTDLI'` resolves to a Java class. Neither the compiler nor the program changes.

Build `dli/oliviadb-cobol4j` from the Java repository
{ .olv-tile__note }

<span class="olv-tile__kind">COBOL, Java</span>

[Guide](cobol4j.md){ aria-label="Guide: opensource COBOL 4J" } [COBOL 4J](https://github.com/opensourcecobol/opensourcecobol4j){ aria-label="COBOL 4J: opensource COBOL 4J" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Cobrix](cobrix.md){ .olv-tile__link }

Reads multi-segment mainframe files by their copybook with Spark, then loads them as hierarchies into DL/I databases. EBCDIC text and packed decimals come out right.

A sample in `samples/cobrix-dli`
{ .olv-tile__note }

<span class="olv-tile__kind">Scala, Python</span>

[Guide](cobrix.md){ aria-label="Guide: Cobrix" } [Cobrix](https://github.com/AbsaOSS/cobrix){ aria-label="Cobrix: Cobrix" }
{ .olv-tile__links }

</div>

</div>

## :material-test-tube: Spring, testing and migrations { #spring-testing-and-migrations }

<div class="olv-tiles" markdown>

<div class="olv-tile" markdown>

[Spring Boot starter](spring.md){ .olv-tile__link }

Configures a typed template, repositories and `@Transactional` from `application.properties`, or DL/I databases in process. Health indicators and timers appear in Actuator.

<span class="olv-tile__kind">Java</span>

<div class="highlight"><pre><code><span class="olv-w">com.olivia-db:</span><wbr><span class="olv-w">oliviadb-spring-boot-starter</span></code></pre></div>

[Guide](spring.md){ aria-label="Guide: Spring Boot starter" } [Maven Central](https://central.sonatype.com/artifact/com.olivia-db/oliviadb-spring-boot-starter){ aria-label="Maven Central: Spring Boot starter" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Spring Data](spring.md){ .olv-tile__link }

Spring Data repositories over typed records on the server, or over whole DL/I database records in process. You get CRUD, cursor paging and derived queries as with other Spring Data modules.

Boot 3.5: `spring-data-oliviadb-boot3`
{ .olv-tile__note }

<span class="olv-tile__kind">Java</span>

<div class="highlight"><pre><code><span class="olv-w">com.olivia-db:</span><wbr><span class="olv-w">spring-data-oliviadb</span></code></pre></div>

[Guide](spring.md){ aria-label="Guide: Spring Data" } [Maven Central](https://central.sonatype.com/artifact/com.olivia-db/spring-data-oliviadb){ aria-label="Maven Central: Spring Data" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Testcontainers](testcontainers.md){ .olv-tile__link }

Starts a real server in a container, with certificate, keys and schema prepared for the test. With `@ServiceConnection`, Spring Boot connects to it without properties of your own.

<span class="olv-tile__kind">Java</span>

<div class="highlight"><pre><code><span class="olv-w">com.olivia-db:</span><wbr><span class="olv-w">oliviadb-testcontainers</span></code></pre></div>

[Guide](testcontainers.md){ aria-label="Guide: Testcontainers" } [Maven Central](https://central.sonatype.com/artifact/com.olivia-db/oliviadb-testcontainers){ aria-label="Maven Central: Testcontainers" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Starter templates](templates.md){ .olv-tile__link }

Small FastAPI, Spring Boot and Next.js applications, each with a schema, a typed client, a transaction and tests. Copy one directory and start from a running application.

In `templates/` of the repository
{ .olv-tile__note }

<span class="olv-tile__kind">Python, Java, TypeScript</span>

[Guide](templates.md){ aria-label="Guide: Starter templates" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Flyway](flyway.md){ .olv-tile__link }

Runs schema deploys and data backfills as Flyway Java migrations. A breaking schema change is refused unless the migration says it allows it.

<span class="olv-tile__kind">Java</span>

<div class="highlight"><pre><code><span class="olv-w">com.olivia-db:</span><wbr><span class="olv-w">oliviadb-flyway</span></code></pre></div>

[Guide](flyway.md){ aria-label="Guide: Flyway" } [Maven Central](https://central.sonatype.com/artifact/com.olivia-db/oliviadb-flyway){ aria-label="Maven Central: Flyway" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Liquibase](liquibase.md){ .olv-tile__link }

Versions `.olv` schemas and runs guarded backfills from Liquibase changelogs. The changelog lock and the execution history are kept inside OliviaDB.

<span class="olv-tile__kind">Java</span>

<div class="highlight"><pre><code><span class="olv-w">com.olivia-db:</span><wbr><span class="olv-w">oliviadb-liquibase</span></code></pre></div>

[Guide](liquibase.md){ aria-label="Guide: Liquibase" } [Maven Central](https://central.sonatype.com/artifact/com.olivia-db/oliviadb-liquibase){ aria-label="Maven Central: Liquibase" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Spring test support](spring.md){ .olv-tile__link }

`@OliviaDbTest` gives each test class a fresh store. Tests of repositories and services start without a server or a container.

Boot 3.5: `oliviadb-spring-boot3-starter-test`
{ .olv-tile__note }

<span class="olv-tile__kind">Java</span>

<div class="highlight"><pre><code><span class="olv-w">com.olivia-db:</span><wbr><span class="olv-w">oliviadb-spring-boot-starter-test</span></code></pre></div>

[Guide](spring.md){ aria-label="Guide: Spring test support" } [Maven Central](https://central.sonatype.com/artifact/com.olivia-db/oliviadb-spring-boot-starter-test){ aria-label="Maven Central: Spring test support" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Spring Boot 3.5 starter](spring.md){ .olv-tile__link }

The same sources and packages as the starter, built for applications that are still on Spring Boot 3.5. You can use OliviaDB without moving to Spring Boot 4 first.

<span class="olv-tile__kind">Java</span>

<div class="highlight"><pre><code><span class="olv-w">com.olivia-db:</span><wbr><span class="olv-w">oliviadb-spring-boot3-starter</span></code></pre></div>

[Guide](spring.md){ aria-label="Guide: Spring Boot 3.5 starter" } [Maven Central](https://central.sonatype.com/artifact/com.olivia-db/oliviadb-spring-boot3-starter){ aria-label="Maven Central: Spring Boot 3.5 starter" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Maven plugin, code-first](maven-plugin.md){ .olv-tile__link }

The `schema` goal writes the `.olv` schema from your annotated Java classes during the build. Against the deployed schema, a breaking change fails the build.

<span class="olv-tile__kind">Java</span>

<div class="highlight"><pre><code><span class="olv-w">com.olivia-db:</span><wbr><span class="olv-w">oliviadb-maven-plugin</span></code></pre></div>

[Guide](maven-plugin.md){ aria-label="Guide: Maven plugin, code-first" } [Maven Central](https://central.sonatype.com/artifact/com.olivia-db/oliviadb-maven-plugin){ aria-label="Maven Central: Maven plugin, code-first" }
{ .olv-tile__links }

</div>

</div>

## :material-swap-horizontal: Data and messaging { #data-and-messaging }

<div class="olv-tiles" markdown>

<div class="olv-tile" markdown>

[SQL over the PostgreSQL protocol](sql.md){ .olv-tile__link }

`psql`, JDBC and ODBC connect to the SQL projection and see each record type as a table. Analysts report on live data under their access profile; it is read-only unless you allow DL/I writes.

`oliviadb-sql-server`, part of the release
{ .olv-tile__note }

<span class="olv-tile__kind">SQL</span>

[Guide](sql.md){ aria-label="Guide: SQL over the PostgreSQL protocol" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Kafka Connect sink](kafka.md){ .olv-tile__link }

Writes the records of Kafka topics into aggregates, and the source connector in the same module publishes the change stream on topics. Delivery is at least once and resumes after a dropped stream.

The plugin ZIP is on the GitHub release
{ .olv-tile__note }

<span class="olv-tile__kind">Java</span>

<div class="highlight"><pre><code><span class="olv-w">com.olivia-db:</span><wbr><span class="olv-w">oliviadb-kafka-connect</span></code></pre></div>

[Guide](kafka.md){ aria-label="Guide: Kafka Connect sink" } [Maven Central](https://central.sonatype.com/artifact/com.olivia-db/oliviadb-kafka-connect){ aria-label="Maven Central: Kafka Connect sink" }
{ .olv-tile__links }

</div>

</div>

## :material-server-outline: Deployment { #deployment }

<div class="olv-tiles" markdown>

<div class="olv-tile" markdown>

[Container image](docker.md){ .olv-tile__link }

One container with the network API, native protocol, MCP, web console and SQL projection, everything in one volume. Try OliviaDB in a minute, or run it so in production.

<div class="highlight"><pre><code><span class="olv-w">docker</span> <span class="olv-w">pull</span> <span class="olv-w">ghcr.io/oliviadb/oliviadb</span></code></pre></div>

[Guide](docker.md){ aria-label="Guide: Container image" } [Docker Hub](https://hub.docker.com/r/oliviadb/oliviadb){ aria-label="Docker Hub: Container image" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Helm chart](kubernetes.md){ .olv-tile__link }

Runs one server node as a StatefulSet on Kubernetes or OpenShift, as a non-root user with a read-only root file system. Probes, a graceful stop and a network policy are set up for you.

In the OCI registry and in `deploy/helm/oliviadb`
{ .olv-tile__note }

[Guide](kubernetes.md){ aria-label="Guide: Helm chart" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Homebrew](run.md){ .olv-tile__link }

Installs the release binaries on macOS and Linux from our tap. `brew upgrade` brings the next release.

<div class="highlight"><pre><code><span class="olv-w">brew</span> <span class="olv-w">tap</span> <span class="olv-w">oliviadb/tap</span> <span class="olv-w">&amp;&amp;</span> <span class="olv-w">brew</span> <span class="olv-w">install</span> <span class="olv-w">oliviadb</span></code></pre></div>

[Guide](run.md){ aria-label="Guide: Homebrew" } [Tap](https://github.com/OliviaDB/homebrew-tap){ aria-label="Tap: Homebrew" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Release archives](run.md){ .olv-tile__link }

The server, the command-line tool, the DL/I library and the editor language server for your platform. Every archive can be checked against signed checksums.

[Guide](run.md){ aria-label="Guide: Release archives" } [Releases](https://github.com/OliviaDB/oliviadb/releases){ aria-label="Releases: Release archives" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Minimal image](docker.md){ .olv-tile__link }

The same server on a distroless base without a package manager, the Kubernetes chart's default. It starts with no credential of its own and waits for the one you mount.

<div class="highlight"><pre><code><span class="olv-w">docker</span> <span class="olv-w">pull</span> <span class="olv-w">ghcr.io/oliviadb/oliviadb-minimal</span></code></pre></div>

[Guide](docker.md){ aria-label="Guide: Minimal image" } [Docker Hub](https://hub.docker.com/r/oliviadb/oliviadb-minimal){ aria-label="Docker Hub: Minimal image" }
{ .olv-tile__links }

</div>

</div>

## :material-chart-bar: Observability { #observability }

<div class="olv-tiles" markdown>

<div class="olv-tile" markdown>

[OpenTelemetry export](observability.md){ .olv-tile__link }

Sends the server's traces and metrics to your collector over OTLP. A trace shows where one request spent its time, and continues the caller's `traceparent`.

Part of the server, off by default
{ .olv-tile__note }

[Guide](observability.md){ aria-label="Guide: OpenTelemetry export" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Metrics](observability.md){ .olv-tile__link }

The server's `/metrics` endpoint for Prometheus: requests by route and status, requests in flight and transaction counts. It is for administrators only.

Part of the server
{ .olv-tile__note }

[Guide](observability.md){ aria-label="Guide: Metrics" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Trace context, Java](opentelemetry.md){ .olv-tile__link }

Opens a client span for each request of a typed `Db` and passes it on to the server. The server's spans then appear as children in your application's trace.

<span class="olv-tile__kind">Java</span>

<div class="highlight"><pre><code><span class="olv-w">com.olivia-db:</span><wbr><span class="olv-w">oliviadb-otel</span></code></pre></div>

[Guide](opentelemetry.md){ aria-label="Guide: Trace context, Java" } [Maven Central](https://central.sonatype.com/artifact/com.olivia-db/oliviadb-otel){ aria-label="Maven Central: Trace context, Java" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Grafana & Prometheus](runbooks/monitoring.md){ .olv-tile__link }

Single-node Grafana dashboard JSON, Prometheus alert rules linked to the runbooks, and a local Compose stack that scrapes `/metrics` over HTTPS with a key file.

In `deploy/monitoring/` of the repository
{ .olv-tile__note }

[Guide](runbooks/monitoring.md){ aria-label="Guide: Grafana & Prometheus" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Datadog](monitoring/datadog.md){ .olv-tile__link }

Scrapes `/metrics` with the Datadog Agent OpenMetrics check using a file-based bearer token and CA verification, and receives OTLP traces and metrics locally.

[Guide](monitoring/datadog.md){ aria-label="Guide: Datadog" } [Datadog docs](https://docs.datadoghq.com/integrations/openmetrics/){ aria-label="Datadog docs: Datadog" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Elastic](monitoring/elastic.md){ .olv-tile__link }

Scrapes `/metrics` and receives OTLP traces through an OpenTelemetry Collector (or Elastic Agent) exporting to Elasticsearch `/_otlp` or Elastic Cloud.

[Guide](monitoring/elastic.md){ aria-label="Guide: Elastic" } [Elastic docs](https://www.elastic.co/docs/manage-data/ingest/otlp-endpoint){ aria-label="Elastic docs: Elastic" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[New Relic](monitoring/new-relic.md){ .olv-tile__link }

Sends OTLP traces and scraped `/metrics` counters to New Relic over OTLP/HTTP with delta temporality conversion and license key authentication from an environment secret.

[Guide](monitoring/new-relic.md){ aria-label="Guide: New Relic" } [New Relic docs](https://docs.newrelic.com/docs/opentelemetry/best-practices/opentelemetry-otlp/){ aria-label="New Relic docs: New Relic" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Dynatrace](monitoring/dynatrace.md){ .olv-tile__link }

Forwards scraped `/metrics` series and OTLP traces to the Dynatrace `/api/v2/otlp` endpoint with `Api-Token` authentication from an environment secret.

[Guide](monitoring/dynatrace.md){ aria-label="Guide: Dynatrace" } [Dynatrace docs](https://docs.dynatrace.com/latest/ingest/opentelemetry/otlp-api){ aria-label="Dynatrace docs: Dynatrace" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Honeycomb](monitoring/honeycomb.md){ .olv-tile__link }

Exports OliviaDB request traces and scraped `/metrics` series to Honeycomb over OTLP/HTTP using an `x-honeycomb-team` key from an environment secret.

[Guide](monitoring/honeycomb.md){ aria-label="Guide: Honeycomb" } [Honeycomb docs](https://docs.honeycomb.io/send-data/opentelemetry){ aria-label="Honeycomb docs: Honeycomb" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Splunk Observability](monitoring/splunk.md){ .olv-tile__link }

Collects `/metrics` and OTLP traces with an OpenTelemetry Collector exporting to your Splunk Observability Cloud realm with an `X-SF-Token` ingest token.

[Guide](monitoring/splunk.md){ aria-label="Guide: Splunk Observability" } [Splunk docs](https://help.splunk.com/en/splunk-observability-cloud/manage-data/other-data-ingestion-methods/other-data-ingestion-methods/send-traces-to-splunk-observability-cloud-using-the-grpc-endpoint){ aria-label="Splunk docs: Splunk Observability" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Amazon CloudWatch](monitoring/cloudwatch.md){ .olv-tile__link }

Scrapes `/metrics` with the CloudWatch Agent Prometheus configuration or forwards metrics and traces to the CloudWatch and X-Ray OTLP endpoints signed with SigV4.

[Guide](monitoring/cloudwatch.md){ aria-label="Guide: Amazon CloudWatch" } [AWS docs](https://docs.aws.amazon.com/AmazonCloudWatch/latest/monitoring/CloudWatch-Agent-PrometheusEC2.html){ aria-label="AWS docs: Amazon CloudWatch" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Google Cloud Monitoring](monitoring/google-cloud-monitoring.md){ .olv-tile__link }

Scrapes `/metrics` with the Google Cloud Ops Agent Prometheus receiver or forwards traces and metrics to the Telemetry API (`telemetry.googleapis.com`) using Workload Identity.

[Guide](monitoring/google-cloud-monitoring.md){ aria-label="Guide: Google Cloud Monitoring" } [Google Cloud docs](https://docs.cloud.google.com/monitoring/agent/ops-agent/prometheus){ aria-label="Google Cloud docs: Google Cloud Monitoring" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[PagerDuty](monitoring/pagerduty.md){ .olv-tile__link }

Routes OliviaDB Prometheus alerts to PagerDuty Events API v2 through Alertmanager using `routing_key_file`, with severity and runbook links attached.

[Guide](monitoring/pagerduty.md){ aria-label="Guide: PagerDuty" } [Alertmanager docs](https://prometheus.io/docs/alerting/latest/configuration/){ aria-label="Alertmanager docs: PagerDuty" }
{ .olv-tile__links }

</div>

</div>

## :material-memory: Embedded database { #embedded-database }

Embedded means that the engine runs inside your process, with no server to start. It is meant for tests and tools, not for serving an application: no TLS, no high availability, no network listener, and records only, without agent memory, agent state or change streams ([Embedded aggregates](embedded-aggregates.md)).

<div class="olv-tiles" markdown>

<div class="olv-tile" markdown>

[Embedded for Python](embedded-aggregates.md){ .olv-tile__link }

Runs the engine inside your test's Python process through a native library that comes as its own package. Your generated typed code runs unchanged, and each test can take a fresh tenant.

<span class="olv-tile__kind">Python</span>

<div class="highlight"><pre><code><span class="olv-w">pip</span> <span class="olv-w">install</span> <span class="olv-w">oliviadb-embedded</span></code></pre></div>

[Guide](embedded-aggregates.md){ aria-label="Guide: Embedded for Python" } [PyPI](https://pypi.org/project/oliviadb-embedded/){ aria-label="PyPI: Embedded for Python" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Embedded for TypeScript](embedded-aggregates.md){ .olv-tile__link }

Runs the engine inside the Node.js process of your tests, as a native addon. Each test opens a fresh tenant and loads its seed data from NDJSON, with no port and no Docker.

<span class="olv-tile__kind">TypeScript</span>

<div class="highlight"><pre><code><span class="olv-w">npm</span> <span class="olv-w">install</span> <span class="olv-w">@olivia-db/embedded</span></code></pre></div>

[Guide](embedded-aggregates.md){ aria-label="Guide: Embedded for TypeScript" } [npm](https://www.npmjs.com/package/@olivia-db/embedded){ aria-label="npm: Embedded for TypeScript" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Embedded for Java](embedded-aggregates.md){ .olv-tile__link }

Runs the engine inside the JVM through a JNI library, as H2 does for relational code. Your JUnit tests start without a container, and the typed `Db` works unchanged.

<span class="olv-tile__kind">Java</span>

<div class="highlight"><pre><code><span class="olv-w">com.olivia-db:</span><wbr><span class="olv-w">oliviadb-embedded</span></code></pre></div>

[Guide](embedded-aggregates.md){ aria-label="Guide: Embedded for Java" } [Maven Central](https://central.sonatype.com/artifact/com.olivia-db/oliviadb-embedded){ aria-label="Maven Central: Embedded for Java" }
{ .olv-tile__links }

</div>

<div class="olv-tile" markdown>

[Embedded for Rust](embedded-aggregates.md){ .olv-tile__link }

Runs the server's handlers on a temporary directory inside your test binary, with no C library in between. Stores and sessions are plain Rust values, so a test needs neither Docker nor a port.

<span class="olv-tile__kind">Rust</span>

<div class="highlight"><pre><code><span class="olv-w">cargo</span> <span class="olv-w">add</span> <span class="olv-w">oliviadb-embedded</span></code></pre></div>

[Guide](embedded-aggregates.md){ aria-label="Guide: Embedded for Rust" } [crates.io](https://crates.io/crates/oliviadb-embedded){ aria-label="crates.io: Embedded for Rust" }
{ .olv-tile__links }

</div>

</div>

## :material-file-code-outline: Editors { #editors }

<div class="olv-tiles" markdown>

<div class="olv-tile" markdown>

[Language server](editors.md){ .olv-tile__link }

Checks `.olv` schemas and profiles while you type, with the messages of `oliviadb schema check`. Any editor with an LSP client gets completion, hover help and formatting.

`oliviadb-lsp`, in the release archives
{ .olv-tile__note }

[Guide](editors.md){ aria-label="Guide: Language server" }
{ .olv-tile__links }

</div>

</div>

<p class="olv-owners">Product names belong to their owners.</p>
