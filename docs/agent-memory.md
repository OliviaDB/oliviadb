<!-- SPDX-License-Identifier: Apache-2.0 -->
# Agent memory

**Agent memory** is the part of OliviaDB that remembers for an AI agent. The agent tells it
what happened in a conversation (an **episode**) and the facts it took from it ("Ann Lee lives
in Lyon"); later it asks a question and gets back, within a token budget it names, the facts
and episodes that answer it, as text ready to put into the model's prompt. Memory keeps every
version of every fact with two times (when it held, and when memory learned it), and it can
forget one person completely when the law asks for it.

It is part of every `oliviadb-server`: there is nothing to install or switch on. A key with
the `memory` profile writes, a key with the `read` profile recalls.

## What it is for

* **An assistant that remembers a customer across sessions.** A support agent talks to Ann on
  Monday and again on Friday, maybe in another process or on another machine. On Friday it
  recalls what Ann said on Monday, instead of asking again.
* **Corrections that keep their history.** Ann moves from Lyon to Paris. Memory answers
  "Paris" from then on, and still knows she lived in Lyon, and since when.
* **"What did we know on date X?"** A complaint says the agent sent a card to the wrong city
  last week. Recall *as memory knew it then* shows what the agent had in front of it at the
  time, even though the fact was corrected since.
* **Erasing one person.** Ann asks to be forgotten (GDPR article 17). One erasure, confirmed by
  a second administrator, makes everything about her unreadable: facts, episodes, index
  entries, and the copies in logs and backups.
* **Agents limited by profiles.** A summarising agent may only read; a support agent may read
  and write; only administrators export or erase. Each API key or OAuth token carries its
  profiles.

## How it works

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/memory-flow.svg"

<figcaption>Remember writes the episode, its facts and their index entries in one commit; recall
searches the index and returns a pack of text with references.</figcaption>
</figure>

**Remember.** A call carries the text of an episode, the people or things it is about
(`entities`) and the facts the agent took from it (`facts`: entity, attribute, value). Memory
checks each fact against the text (its value and entity must appear in it), then decides: a
new fact, the same value again (it gains support), or a new value (it **supersedes** the old
one, which is kept with an end date). The episode, the facts and their entries in the recall
index are written in one commit. A call names a `step_id`: sending the same step again (a retry
after a timeout) writes nothing twice and returns the first answer. Steps are the caller's own:
another principal sending the same `step_id` writes its own step and learns nothing of the
first.

**Recall.** A question and a budget in tokens. Memory searches five ways at once: by the
entities the question names, by its words, by meaning (vectors), by the recent episodes of the
same conversation thread, and one hop through related entities. It ranks what it finds, fits the
best of it into the budget, and returns a **pack**: text in which each item carries a reference
such as `[m151488]`, the list of items, and a handle for the pack. An agent that tells memory
which references its answer used (`feedback`) makes the next recall rank better.

**Who sees what.** Every record belongs to a tenant and is written by a principal (the
identity of the key or token). Episodes and facts are private to the principal that wrote
them unless written with `"visibility": "tenant"` (every principal of the tenant then reads
them). A fact is retracted by its author, or by a principal with the `admin` profile when it
can see the fact; anyone else gets the answer a missing fact gets. Profiles decide the calls: `read` recalls, expands
and navigates; `memory` also writes (remember, correct, retract, feedback, watches, agent state);
`admin` exports and erases data subjects and maintains the index.

### Two times of every fact

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/memory-time.svg"

<figcaption>Valid time says when a fact held; transaction time says when memory recorded it. A fact
told late about the past fills its place in valid time without replacing the current one.</figcaption>
</figure>

* **Valid time** is when a fact held in the world. A fact holds from its `valid_from` (by
  default, the moment it was remembered) until the next fact about the same attribute starts.
  A fact told late about the past (`valid_from` in 2020) takes its place in that history and
  does not replace the current value. Ask with `valid_at`: what held at that moment.
* **Transaction time** is when memory recorded a fact. Every write answers its `wts`, a
  timestamp of the commit (milliseconds since 1970 times 65 536, plus a counter). Ask with
  `known_at`: what memory knew at that moment, as it knew it then.

### Forgetting a person

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/memory-erasure.svg"

<figcaption>An erasure cannot be undone, so a second administrator confirms it at the server's own
link before it runs.</figcaption>
</figure>

Everything memory writes about a person is encrypted under that person's own key. Erasing the
person destroys the key first, so every copy (in the log, in tables, in backups) becomes
unreadable at once; then the records and their index entries are deleted, and with `purge` the
storage is compacted so no live file still holds them. Because this cannot be undone, the first
request only answers `202` with a confirmation link on the server (`public_url`
`/v1/admin/confirmations/<nonce>`, valid 15 minutes). Another principal of the same tenant with
the `admin` profile reads it (GET) and confirms it (POST); then the requester repeats the request
with the `request_state` it got, and the erasure runs. A data subject's export (GDPR articles
15 and 20) is one call too.

## Start: remember, recall, correct, ask the past, forget

An agent reaches its memory through the [MCP server](mcp.md): give its MCP client the URL
`https://<server>/mcp` and the header `Authorization: Token <key>`, and it calls the tools
`memory_remember`, `memory_recall` and the others itself ([MCP: start](mcp.md#start) runs
remember and recall that way). The steps below make the same calls over HTTP, one at a time,
so you can see what each does and check your agent's work; step 7 makes them from Python and
TypeScript.

These steps run on your machine in a few minutes. You need `oliviadb-server` on your `PATH`
([Run the server](run.md)), `curl`, `openssl` and `python3`.

### 1. Run a server with three keys

One key for the assistant (`read`, `memory`), one for the data protection officer
(`read`, `admin`), one for a second administrator who confirms erasures (`admin`):

<!-- test: guide-memory/01-run.sh -->
```sh
# A certificate for localhost, as in Get started step 1.
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 365 \
  -subj /CN=localhost -addext subjectAltName=DNS:localhost,IP:127.0.0.1 \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key -out server.pem 2>/dev/null
# Three API keys: the assistant, the data protection officer, a second administrator.
(umask 077; for k in assistant dpo security; do openssl rand -hex 24 > $k.key; done)
hash() { oliviadb-server --hash-key "$(cat $1.key)"; }
cat > config.json <<JSON
{"listen": "127.0.0.1:8443", "dir": "data",
 "tls": {"cert": "server.pem", "key": "server.key"},
 "api_keys": [
  {"sha256": "$(hash assistant)", "tenant": "acme", "principal": "assistant", "profiles": ["read", "memory"]},
  {"sha256": "$(hash dpo)", "tenant": "acme", "principal": "dpo", "profiles": ["read", "admin"]},
  {"sha256": "$(hash security)", "tenant": "acme", "principal": "security", "profiles": ["admin"]}]}
JSON
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fsS --cacert server.pem https://localhost:8443/readyz; do sleep 0.2; done
# The settings and two helpers every later step reads.
cat > memory.env <<ENV
export OLIVIADB_URL=https://localhost:8443 OLIVIADB_CA_FILE=$PWD/server.pem
export CURL_CA_BUNDLE=$PWD/server.pem SSL_CERT_FILE=$PWD/server.pem NODE_EXTRA_CA_CERTS=$PWD/server.pem
export OLIVIADB_KEY=\$(cat $PWD/assistant.key)
ENV
cat >> memory.env <<'ENV'
# post ROUTE JSON: one call of the HTTP API with the key in $KEY (default: the assistant's).
post() { curl -fsS -H "Authorization: Token ${KEY:-$OLIVIADB_KEY}" -H 'Content-Type: application/json' \
  "$OLIVIADB_URL$1" -d "$2"; }
# field NAME: one member of the JSON object on standard input.
field() { python3 -c 'import json,sys; v = json.load(sys.stdin)[sys.argv[1]]; print(v if isinstance(v, str) else json.dumps(v))' "$1"; }
ENV
```

Memory needs no setting of its own: its data lives in `dir` with everything else. The
members of `api_keys` are explained in [Run the server](run.md#start-the-binary-with-a-configuration).

### 2. Remember

The assistant writes what Ann said, and the fact it took from it:

<!-- test: guide-memory/02-remember.sh -->
```sh
. ./memory.env
post /v1/memory/remember '{
  "step_id": "support-ann-1",
  "thread": "support-ann",
  "text": "Ann Lee called: she moved to Lyon and wants her card sent there.",
  "entities": ["Ann Lee"],
  "facts": [{"entity": "Ann Lee", "attr": "city", "value": "Lyon"}]}' > lyon.json
cat lyon.json
```

| Member | Means |
|---|---|
| `step_id` | the agent's step: the same step sent again is not written twice (required) |
| `thread` | the conversation (required); recall favours the recent episodes of the thread you name |
| `text` | the episode, as said or written |
| `entities` | who or what the episode is about: memory links the episode to them (and erases it with them) |
| `facts` | what the agent took from the text: `entity`, `attr`, `value`, optional `valid_from` (ms since 1970). The value must appear in the text |
| `durability` | `durable` (default; synced to disk before the answer) or `session` (no sync per write: a machine crash may lose the last moments) |
| `visibility` | `private` (default: the writer only) or `tenant` (every principal of the tenant) |

The answer names the decision for each fact (`New`, `Reinforce`, `Supersede`, `Dispute`), the
episode's id and `wts`, the transaction time of the write:

```json
{"decisions":[{"New":"117728857593151488"}],"episode":"117728857592496128",
 "replayed":false,"wts":"117728857593151488", "text":"remembered episode ..."}
```

Ids and times are 64-bit numbers, sent as decimal strings so that JavaScript keeps them exact.

### 3. Recall

<!-- test: guide-memory/03-recall.sh -->
```sh
. ./memory.env
post /v1/memory/recall '{"query": "Where does Ann Lee live?", "budget": 300}' > recall.json
field text < recall.json
field text < recall.json | grep -q 'Ann Lee location: Lyon'
```

```text
## Memory
[m830848] Ann Lee location: Lyon [since 2026-12-04]
[m306560] 2026-12-04 assistant: Ann Lee called: she moved to Lyon and wants her card sent there.
```

`text` is what you put into the model's prompt. Each line starts with its reference; ask the
model to cite them, and pass the answer to `POST /v1/memory/feedback` with the pack handle
(`pack`) so that memory learns what helped. A few attribute names are folded into one
(`city`, `home`, `residence`, `lives_in` become `location`; `company`, `workplace`, `works_at`
become `employer`), so the same fact told in different words stays one fact. `budget` is
a number of tokens (at least 16); the pack never exceeds it.

### 4. Correct

Ann moves again. The new value supersedes the old one:

<!-- test: guide-memory/04-correct.sh -->
```sh
. ./memory.env
post /v1/memory/remember '{
  "step_id": "support-ann-2",
  "thread": "support-ann",
  "text": "Ann Lee wrote that she has moved again, to Paris.",
  "entities": ["Ann Lee"],
  "facts": [{"entity": "Ann Lee", "attr": "city", "value": "Paris"}]}' | field decisions
post /v1/memory/recall '{"query": "Where does Ann Lee live?", "budget": 300}' | field text | tee now.txt
grep -q 'Ann Lee location: Paris' now.txt
```

The decision is `Supersede` with the old and the new fact's ids; recall now answers Paris. A
fact that was simply wrong (not a change in the world) is retracted instead:
`POST /v1/memory/facts/retract` with `fact_id` and `reason` (by the fact's author, or an
`admin` that can see it) keeps it for audit and never
recalls it again.

### 5. Ask the past

<!-- test: guide-memory/05-as-of.sh -->
```sh
. ./memory.env
# What memory knew right after the first call: its wts is that moment in transaction time.
WTS=$(field wts < lyon.json)
post /v1/memory/recall "{\"query\": \"Where does Ann Lee live?\", \"budget\": 300, \"known_at\": \"$WTS\"}" \
  | field text | tee then.txt
grep -q 'Ann Lee location: Lyon' then.txt && ! grep -q Paris then.txt
# A fact about the past: Ann lived in Nice from 1 January 2020 (valid_from, ms since 1970).
post /v1/memory/remember '{
  "step_id": "support-ann-3",
  "thread": "support-ann",
  "text": "Ann Lee mentioned she lived in Nice from 2020 before Lyon.",
  "entities": ["Ann Lee"],
  "facts": [{"entity": "Ann Lee", "attr": "city", "value": "Nice", "valid_from": 1577836800000}]}' >/dev/null
# What held on 1 January 2021 (valid time), and what holds now.
post /v1/memory/recall '{"query": "Where does Ann Lee live?", "budget": 300, "valid_at": 1609459200000}' \
  | field text | tee 2021.txt
grep -q 'Ann Lee location: Nice' 2021.txt
post /v1/memory/recall '{"query": "Where does Ann Lee live?", "budget": 300}' | field text | grep 'location'
# Every version of the fact, with its valid time:
curl -fsS -G -H "Authorization: Token $OLIVIADB_KEY" "$OLIVIADB_URL/v1/path" \
  --data-urlencode 'p=ENTITY=Ann Lee/ATTR=location?history=true' \
  | python3 -c 'import json,sys
for f in json.load(sys.stdin)["facts"]: print(f["value"], f["status"], f["valid_from"], f["valid_to"])'
```

`known_at` shows Lyon and no Paris: at that moment memory knew nothing else. `valid_at` 2021
shows Nice; without it, Paris still holds, because a fact about the past never replaces a
later one. The history lists all three, each with the interval it held (`valid_to` empty:
until further notice):

```text
Nice Superseded 1577836800000 1796399904210
Lyon Superseded 1796399904210 1796399922689
Paris Active 1796399922689 None
```

`known_at` and `valid_at` combine: what memory knew at one moment about another.

### 6. Erase and confirm

<!-- test: guide-memory/06-erase.sh -->
```sh
. ./memory.env
# 1. The DPO asks; the server answers 202 with a confirmation link and a request state.
KEY=$(cat dpo.key) post /v1/admin/subjects/erase '{"entity": "Ann Lee", "purge": true}' > erase.json
URL=$(python3 -c 'import json,sys; print(json.load(sys.stdin)["input_required"]["confirm"]["params"]["url"])' < erase.json)
echo "$URL"
# 2. Another admin reads what waits at the link, then confirms it (POST).
curl -fsS -H "Authorization: Token $(cat security.key)" "$URL"; echo
curl -fsS -X POST -H "Authorization: Token $(cat security.key)" "$URL" | field confirmed_by
# 3. The DPO repeats the request with the request state: now it is done.
RS=$(field request_state < erase.json)
KEY=$(cat dpo.key) post /v1/admin/subjects/erase "{\"entity\": \"Ann Lee\", \"request_state\": \"$RS\"}" \
  | python3 -c 'import json,sys; r=json.load(sys.stdin); print(r["key_destroyed"], r["claims_deleted"], r["episodes_shredded"])'
# Memory has nothing about Ann any more.
test -z "$(post /v1/memory/recall '{"query": "Where does Ann Lee live?", "budget": 300}' | field text)"
```

The link is built from the server's `public_url` (default: its `listen` address). The
confirmation is refused for the requester itself, for a key without `admin`, and for another
tenant; it is used once. `"purge": true` (given with the first request) also compacts the
storage afterwards. Before erasing, `POST /v1/admin/subjects/export` with `{"entity": ...}`
gives everything memory holds about the person.

### 7. The same from Python and TypeScript

The clients ([Client libraries](sdks.md)) have one method per call. A second customer, from
each language: remember, correct, and recall now and as memory knew it after the first write.

=== "Python"

    <!-- test: guide-memory/memory.py -->
    ```python
    import os

    from oliviadb import OliviaDbClient

    db = OliviaDbClient(os.environ["OLIVIADB_URL"], api_key=os.environ["OLIVIADB_KEY"],
                        ca_file=os.environ.get("OLIVIADB_CA_FILE"))
    question = "Which plan is Bo Chen on?"

    # Remember: an episode (what was said) and the fact taken from it.
    first = db.remember(thread="support-bo", step_id="support-bo-1",
                        text="Bo Chen signed up for the Basic plan.", entities=["Bo Chen"],
                        facts=[{"entity": "Bo Chen", "attr": "plan", "value": "Basic"}])
    # Correct: a new value for the same fact supersedes the old one, which is kept.
    db.remember(thread="support-bo", step_id="support-bo-2",
                text="Bo Chen upgraded to the Pro plan.", entities=["Bo Chen"],
                facts=[{"entity": "Bo Chen", "attr": "plan", "value": "Pro"}])

    now = db.recall(question, budget=300)
    then = db.recall(question, budget=300, known_at=first["wts"])
    print("now: ", [line for line in now["text"].splitlines() if "plan:" in line][0].split("] ")[1])
    print("then:", [line for line in then["text"].splitlines() if "plan:" in line][0].split("] ")[1])
    ```

    <!-- test: guide-memory/07-python.sh -->
    ```sh
    . ./memory.env
    python3 memory.py
    ```

=== "TypeScript"

    <!-- test: guide-memory/memory.ts -->
    ```typescript
    import { OliviaDbClient } from "@olivia-db/client";

    const db = new OliviaDbClient({ baseUrl: process.env.OLIVIADB_URL!, apiKey: process.env.OLIVIADB_KEY! });
    const question = "Which plan is Cy Diaz on?";
    const planLine = (text: string) => text.split("\n").find((l) => l.includes("plan:"))!.split("] ")[1];

    // Remember: an episode (what was said) and the fact taken from it.
    const first = await db.remember({
      thread: "support-cy", step_id: "support-cy-1", text: "Cy Diaz signed up for the Basic plan.",
      entities: ["Cy Diaz"], facts: [{ entity: "Cy Diaz", attr: "plan", value: "Basic" }],
    });
    // Correct: a new value for the same fact supersedes the old one, which is kept.
    await db.remember({
      thread: "support-cy", step_id: "support-cy-2", text: "Cy Diaz upgraded to the Pro plan.",
      entities: ["Cy Diaz"], facts: [{ entity: "Cy Diaz", attr: "plan", value: "Pro" }],
    });

    const now = await db.recall({ query: question, budget: 300 });
    const then = await db.recall({ query: question, budget: 300, known_at: first.wts as string });
    console.log("now: ", planLine(now.text));
    console.log("then:", planLine(then.text));
    ```

    <!-- test: guide-memory/08-typescript.sh -->
    ```sh
    . ./memory.env
    node memory.ts
    ```

    Node.js 23.6 or later runs TypeScript directly; the client trusts the test certificate
    through `NODE_EXTRA_CA_CERTS` from `memory.env`.

Both print:

```text
now:  ... plan: Pro [since ...]
then: ... plan: Basic [since ...]
```

Stop the server with `kill $(cat oliviadb.pid)`; its memory stays in `data/`.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, give my support assistant long-term memory in OliviaDB:
    after each turn call remember with a step id, the turn's text, the customer as entity and
    the facts you extracted; before each answer recall with the question and a 1000-token
    budget, put the pack's text into the prompt and report the refs the answer cites with
    feedback. Check it by remembering a fact, correcting it, and recalling as of the first
    write's wts: the old value must come back.
    ```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add a GDPR erasure flow for agent memory: an admin endpoint
    that exports a customer with /v1/admin/subjects/export, then requests the erasure, shows the
    confirmation link to a second administrator, and completes the erasure with the request state
    after the confirmation. Test that the requester cannot confirm its own request and that recall
    finds nothing about the customer afterwards.
    ```

## The ways in

| Way | For | Where |
|---|---|---|
| **MCP** | agents that speak the Model Context Protocol: Claude Code, desktop apps, agent runtimes | `oliviadb-mcp` (stdio) or `POST /mcp` on the server: [MCP server](mcp.md) |
| **Framework adapters** | an agent framework you already use keeps its memory and history in OliviaDB | the table below |
| **The plain API** | any language, scripts, your own agent loop | HTTP routes below; the Python, TypeScript, Java and Rust clients ([Client libraries](sdks.md)) |

| Framework | Package | What it stores in OliviaDB | Install (0.3.0) |
|---|---|---|---|
| LangGraph | `oliviadb-langgraph` (Python) | a checkpointer (`OliviaDBSaver`) and a store (`OliviaDBStore`: long-term memories with TTL, filters, ranked search) | PyPI |
| LlamaIndex | `oliviadb-llamaindex` (Python) | a chat store (`OliviaDBChatStore`) and a memory block (`OliviaDBMemoryBlock`: flushed messages remembered, recalled for the latest one) | PyPI |
| CrewAI | `oliviadb-crewai` (Python) | memory storage (`OliviaDBStorage`) for CrewAI's unified `Memory` | PyPI |
| Microsoft Agent Framework | `oliviadb-agent-framework` (Python) | session history (`OliviaDBHistoryProvider`) and long-term memory recalled before a run, remembered after it | PyPI |
| Google ADK | `oliviadb-google-adk` (Python) | sessions with events and state (`OliviaDBSessionService`), long-term memory (`OliviaDBMemoryService`) | PyPI |
| OpenAI Agents SDK | `oliviadb-openai-agents` (Python) | a session (`OliviaDBSession`): a conversation's items in order | PyPI |
| Vercel AI SDK | `@olivia-db/ai-sdk` (TypeScript) | memory tools the model calls (`oliviaDbMemoryTools`) and a middleware that recalls into the system prompt and remembers each exchange (`withOliviaDbMemory`) | npm |
| Mastra | `@olivia-db/mastra` (TypeScript) | Mastra's `MemoryStorage` (`OliviaDBMemoryStorage`): threads, messages, resources, working memory | npm |
| Spring AI | `com.olivia-db:oliviadb-spring-ai` (Java) | a chat memory repository (`OliviaDbChatMemoryRepository`) and a vector store (`OliviaDbVectorStore`) | Maven Central |
| LangChain4j | `com.olivia-db:oliviadb-langchain4j` (Java) | a chat memory store (`OliviaDbChatMemoryStore`) and an embedding store (`OliviaDbEmbeddingStore`) | Maven Central |

Each adapter's README, in the `adapters/` directory of its client repository, has a worked
example. Adapters that keep histories, sessions and checkpoints use the **agent state** calls
(`/v1/state/...`: JSON documents under a namespace and key, with versions, TTL and search; the
internals page has the details).

**Reading everything: cursors.** A page of `/v1/state/list`, `/namespaces` or `/search` holds
at most 1000 items (`limit`). Each answer has `next`: pass it back as `after`, with the rest of
the request unchanged, until `next` is `null`. That reads a namespace of any size, and every
item that is there for the whole reading is returned exactly once, even while other agents
write. `offset` works too, but only up to 10 000; a cursor works only for the caller and the
request that got it (anything else is 422 `invalid cursor`).

<!-- test: http/06-state-cursor.sh -->
```sh
# 25 conversation items of one thread...
for i in $(seq -w 1 25); do
  curl -fsS -o /dev/null -X POST "$OLIVIADB_URL/v1/state/put" \
    -H "Authorization: Token $OLIVIADB_KEY" -H 'content-type: application/json' \
    -d "{\"namespace\": [\"chat\", \"t-42\"], \"key\": \"m$i\", \"value\": {\"text\": \"message $i\"}}"
done
# ...read back 10 at a time (use up to 1000), following next until it is null.
body='{"namespace": ["chat", "t-42"], "limit": 10}'
n=0
while :; do
  page=$(curl -fsS -X POST "$OLIVIADB_URL/v1/state/list" \
    -H "Authorization: Token $OLIVIADB_KEY" -H 'content-type: application/json' -d "$body")
  n=$((n + $(echo "$page" | jq '.items | length')))
  next=$(echo "$page" | jq -r '.next')
  [ "$next" = null ] && break
  body=$(echo "$body" | jq -c --arg c "$next" '.after = $c')
done
echo "read $n items"   # read 25 items
test "$n" = 25
```

The memory routes of the HTTP API (all `POST`, JSON in and out; the tool of the same name in
MCP takes the same members):

| Route | MCP tool | Profile | Does |
|---|---|---|---|
| `/v1/memory/remember` | `memory_remember` | memory | write an episode and its facts |
| `/v1/memory/recall` | `memory_recall` | read | a pack for a question within a budget; `valid_at`, `known_at`, `thread`, `already` (refs the agent has), `min_ts` (a `wts` the recall must include: a node that has not applied it yet answers 412 `not-yet-visible`, for example a standby or follower right after the write; ask again) |
| `/v1/memory/expand` | `memory_expand` | read | the full text of one ref of a pack |
| `/v1/memory/feedback` | `memory_feedback` | memory | the refs an answer used and its outcome |
| `/v1/memory/facts` | `memory_assert` | memory | a fact without an episode, with evidence; `expected_version` for compare-and-set; private to the caller unless `"visibility": "tenant"` |
| `/v1/memory/facts/retract` | `memory_retract` | memory | mark a fact as wrong (kept, never recalled) |
| `/v1/memory/consolidate` | `memory_consolidate` | admin | maintenance: decay, cooling of old episodes |
| `/v1/admin/subjects/export` | `memory_export_subject` | admin | everything about a person |
| `/v1/admin/subjects/erase` | `memory_erase_subject` | admin | erase a person (confirmed, above) |
| `/v1/admin/confirmations/{nonce}` | | admin | GET what waits, POST to confirm |
| `/v1/admin/memory/index/purge` | `memory_index_purge` | admin | compact deleted index entries out of the live files |
| `GET /v1/path?p=ENTITY=<name>[/ATTR=<attr>][?history=true]` | `oliviadb_path` | read | navigate memory by entity and attribute |

The full list with every member: [Network API](network-api.md).

## Settings

| Setting | Where | Default | Effect |
|---|---|---|---|
| profiles `read`, `memory`, `admin` | `api_keys[].profiles` or the token's scopes | | which calls a caller may make (above); a key without `memory` cannot write |
| `recall_index_mb` | server configuration | 256 | memory for the recall index's caches, in MiB; answers do not depend on it, only speed |
| `models` | server configuration | none: lexical search | the built-in models (search by meaning, reranking, injection guard, personal-data detector), or an embedder and reranker behind a service: [Models](models.md) |
| `public_url` | server configuration | the `listen` address | the address in confirmation links |
| `cache_mb` | server configuration | 64 MiB per tree | one block cache for all trees |

In the container image the same settings are environment variables ([The container
image](docker.md)). Memory itself cannot be switched off; a server whose keys have neither
`read` nor `memory` serves no memory calls.

## Limits and what is not built

* One node (or a high-availability pair, Enterprise). Recall searches every record of the
  tenant; vector search is an exact scan.
* Facts come from the caller: memory does not extract them from text with a language model.
  "Verified" means the value and the entity appear in the episode's text.
* Without the built-in models, search by meaning is word hashing: "Which city?" finds "Lyon"
  only through the entity and the fact, not by meaning. Switch the models on for that.
* Entities are the ones the caller declares, unless the personal-data detector of the built-in
  models is on: then people named in an episode are found too, and erased with it.
* The stdio MCP server (`oliviadb-mcp`) has no confirmation route: subject erasure is completed
  on `oliviadb-server`.

How it is built (keys, trees, the recall index, locks, measurements): [Agent memory
internals](agent-memory-internals.md). The format of the recall index: [Memory
index](spec/memory-index.md).
