<!-- SPDX-License-Identifier: Apache-2.0 -->
# AI agents

OliviaDB gives an AI agent two things, through one server and one set of keys:

* **Memory.** The agent's own long-term memory: the facts it learned about a person or a
  project and the episodes they came from, recalled for a question within a token budget.
  Every fact has two times (when it was true, when it was recorded), so the agent can answer
  as it knew things on an earlier date; one person's data can be erased completely
  ([Agent memory](agent-memory.md)).
* **Data access.** The agent reads the business's own records (customers, accounts, orders)
  under its profile: only the granted types and fields, masked values (a tax id shown as its
  last four characters) and row rules (only the branch of the person it acts for). A change
  it wants is a `propose` grant: the agent proposes, a person or a service applies
  ([Proposals](proposals.md), [schema language](schema-language.md)). Over IMS data, a view PSB with masks and row rules is
  in the open core; search, watches and reads as of a past time over a replica are OliviaDB Enterprise
  ([Agent data access](agent-data.md#open-core-and-enterprise)).

The agent comes in through the **MCP server**, the way in for AI agents and the one to use
first: Claude, ChatGPT, IDE agents and agent runtimes list its tools and call them, with the
URL `https://<server>/mcp` and a key ([MCP server](mcp.md)). An agent framework you already
use keeps its memory in OliviaDB through a **framework adapter** (LangGraph, LlamaIndex,
CrewAI, the AI SDK, Spring AI and others); your own services use the **native client**
(typed, over the binary protocol) or the HTTP API. Its key's profile is checked on every
call, for memory and for data alike. The **built-in models** are optional: an embedder and a reranker for
better recall, a detector that masks personal data and one that flags prompt injection.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/ai-agents.svg"

<figcaption>One way in, one profile check, two uses: the agent's memory and the business's records; the models are optional</figcaption>
</figure>

## End-to-end runbooks

Start with the runbook that matches what you are building — every command and test runs against
a live server in CI:

| Runbook | What you build and verify |
|---|---|
| [Give an AI agent access to your data safely](guide-agent-access.md) | `POST /mcp` and `oliviadb-mcp` stdio setup, RFC 8693 OAuth token exchange (`sub` + `act.sub`), an agent profile with row rules and field masks, leak tests, propose-then-approve writes, and `audit.jsonl` |
| [Long-term memory for agents](guide-agent-memory.md) | Remember and recall, valid time and transaction time, token budgets, write-time and recall-time (`dedupe_cos`) deduplication, per-person export and two-admin erasure, the Mem0-compatible API, and framework adapters (LangGraph, LlamaIndex, CrewAI, Vercel AI SDK, Spring AI) |
| [AI in the core](guide-ai-core.md) | Turning embeddings, per-field vector search, reranking, PII masking, and prompt-injection guarding on and off, built-in vs external models, resource sizing, and offline deployment |
| [Build with a coding agent](guide-coding-agent.md) | Installing `oliviadb-develop`, `oliviadb-migrate`, and `oliviadb-operate` plus MCP in a coding agent, going from zero to a validated `.olv` schema, a generated typed client, and a passing live-server test |

## Reference pages

| I want to | Page |
|---|---|
| Connect Claude, ChatGPT, an IDE agent or an agent runtime | [MCP server](mcp.md) |
| Read the full agent memory reference (closed-loop search, swarms, operator view) | [Agent memory](agent-memory.md) |
| Review every framework adapter and limit | [Framework adapters](framework-adapters.md) |
| Serve IMS DL/I data to agents under a view PSB (open core); serve a replica with search and watches (Enterprise) | [Agent data access](agent-data.md) |
| Read the proposals reference | [Proposals](proposals.md) |
| Configure built-in or external models in detail | [Models](models.md) |

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, give my support agent memory of each customer and read
    access to the customer's accounts under a support profile that masks the tax id; test it
    against a local server.
    ```
