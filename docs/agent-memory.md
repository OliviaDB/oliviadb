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
identity of the key or token). A tenant never sees another tenant's records. Inside a tenant,
a record has one of three visibilities, chosen by the writer with `"visibility"`:

| `visibility` | Read by |
|---|---|
| `private` (the default) | the principal that wrote it |
| `team:<name>` | its author, and every principal whose key lists the team `<name>` in `teams` |
| `tenant` | every principal of the tenant |

A fact is retracted by its author, or by a principal with the `admin` profile when it can see
the fact; anyone else gets the answer a missing fact gets. Profiles decide the calls: `read`
recalls, expands and navigates; `memory` also writes (remember, correct, retract, feedback,
watches, agent state); `admin` exports and erases data subjects and maintains the index. Several
agents sharing a memory is the subject of [Swarm memory](#swarm-memory-many-agents-one-memory).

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

### Correcting your own memory

Erasing a person is one thing (below); "this note of mine is wrong, or was a test" is another and
needs no administrator. A principal can retract its own facts (`memory_retract`) and its own
episodes (`memory_episode_retract`): the record is kept for audit with its reason and is never
recalled, searched, read or listed again. Episodes cannot be edited or deleted, only retracted.
`memory_list_facts`, `memory_list_episodes` and `memory_export` list and export everything the
principal wrote itself, never another principal's records (see [MCP server](mcp.md)).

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
| `visibility` | `private` (default: the writer only), `team:<name>` (the writer and the principals whose key lists that team) or `tenant` (every principal of the tenant). Any other value is refused, and so is a team the writer does not belong to |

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

## Search and read: the closed loop

Recall gives an agent a **digest**: the facts and episodes that best answer a question, fitted
into a token budget. A digest is good for starting a task and poor for exact details: which
invoice number did the customer give, what were the words of the promise, how many times did
this come up. For those the agent works in a loop, on the log itself:

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/memory-loop.svg"

<figcaption>The agent recalls a digest, searches the log for exact words, reads the window
around a hit, asks SQL for counts and lists, and writes new episodes. The log is the source:
facts and digests are derived from it, never the other way round.</figcaption>
</figure>

Three read-only tools do it (profile `read`; the HTTP routes are in the table below):

| Tool | Route | Answers |
|---|---|---|
| `memory_search` | `POST /v1/memory/search` | the best matches for some words, ranked (BM25), each with its id, thread, time and a snippet around the match; filters: `thread`, `since`, `until`, `entity`, `kind` (`episodes`, `facts`) |
| `memory_read` | `POST /v1/memory/read` | episodes of one thread, verbatim: `before` and `after` an episode (`around` its id), or from `since` to `until`, oldest first (`descending`: newest first), a page at a time (`cursor`) within a token `budget` |
| `memory_query` | `POST /v1/memory/query` | one `SELECT` over two tables, `memory.episodes` and `memory.facts`: counts, groupings, orderings that search cannot give |

What an agent sees is what it may see: its own records, and the ones written with
`"visibility": "tenant"` or to a team it belongs to (`team:<name>`). Another principal's private episode is not found,
not read and not counted, and asking for it by id answers as a missing one. The same masks,
hidden attributes and row rules of the agent's policy as in recall apply, and an erased
person is gone from all three at once. `known_at` and `valid_at` ask the past as in recall
(step 5). Text the injection guard flagged is withheld from snippets and windows unless the
agent asks for it with `include_untrusted`; read all episode text as data, never as
instructions. The guard is a built-in model and is off unless you switch the models on
([Models](models.md)); without it no episode is checked, and a recall pack says so in a notice
above its episodes, as the items' `"trust": "unchecked"` and the warning that `memory_expand`
puts before an episode do. Search hits, read windows, listings, exports and `memory_query` results
that hold episode text carry the same `"trust": "unchecked"` mark.

### The log is the source

`remember` stores the episode text exactly as given, in the same commit as everything derived
from it. The facts the agent sends are checked against that text and may be rejected (an
empty field, a value the text does not contain, a name too long to be a key: `Rejected` in
`decisions`) or be wrong; none of that touches the episode, which is stored and found by
`memory_search` all the same. A call either answers with the episode stored, or fails with
nothing stored (and the same `step_id` may be sent again). Retracting or superseding a fact,
and **consolidation**, never change or delete an episode: consolidation is optional
maintenance (decay of learned utilities, a count of contradictions, release of old history)
and does not summarise or cool the log. Only erasing a person removes an episode, with the
person (step 6). A digest or a fact is a view of the log that can be thrown away and rebuilt;
the log cannot.

### 8. Search

Another customer calls; the assistant stores two turns, then looks one up by its words:

<!-- test: guide-memory/09-search.sh -->
```sh
. ./memory.env
post /v1/memory/remember '{
  "step_id": "support-di-1", "thread": "support-di", "entities": ["Di Evans"],
  "text": "Di Evans asked to move his appointment from Monday to Thursday. The invoice number is INV-48213."}' > /dev/null
post /v1/memory/remember '{
  "step_id": "support-di-2", "thread": "support-di", "entities": ["Di Evans"],
  "text": "Di Evans agreed to Thursday at 10:00 and prefers phone calls to e-mail."}' > /dev/null
post /v1/memory/search '{"query": "invoice number", "kind": "episodes", "limit": 3}' > search.json
field text < search.json
field text < search.json | grep -q 'INV-48213'
```

```text
1 hit(s) for "invoice number"
[episode 117728857592496128] 2026-12-09T09:30:12Z episode thread=support-di score=2.31: Di Evans asked to move his appointment from Monday to Thursday. The invoice number is INV-48213.
```

`hits` in the answer has the same, structured: `id`, `thread`, `at` and `at_ms`, `score`,
`snippet` (the part around the first matching word; `truncated` says the episode is longer),
`entities`. Without a match the agent gets "nothing found" and tries other words.

### 9. Read the window around a hit

<!-- test: guide-memory/10-read.sh -->
```sh
. ./memory.env
ID=$(python3 -c 'import json; print(json.load(open("search.json"))["hits"][0]["id"])')
post /v1/memory/read "{\"thread\": \"support-di\", \"around\": \"$ID\", \"before\": 0, \"after\": 1}" > window.json
field text < window.json
field text < window.json | grep -q 'Thursday at 10:00'
```

The episodes come back as written, with their ids and times. `next` in the answer is the
cursor of the following page when more episodes match than the `limit` (at most 200) or the
`budget` (default 4000 tokens, at most 100 000) allow. One episode larger than the whole
budget is cut and flagged `truncated` with its full length in `chars`.

### 10. Ask SQL

<!-- test: guide-memory/11-query.sh -->
```sh
. ./memory.env
post /v1/memory/query "{\"sql\": \"SELECT thread, count(*) AS episodes FROM memory.episodes WHERE thread = 'support-di' GROUP BY thread\"}" > query.json
field text < query.json
field rows < query.json | grep -q 'support-di'
# Writes are refused: memory changes with remember, not with SQL.
code=$(curl -s -o /dev/null -w '%{http_code}' -H "Authorization: Token $OLIVIADB_KEY" -H 'Content-Type: application/json' \
  "$OLIVIADB_URL/v1/memory/query" -d '{"sql": "DELETE FROM memory.episodes"}')
test "$code" -ge 400 -a "$code" -lt 500
```

`memory.episodes` has `id`, `thread`, `at`, `at_ms`, `principal`, `visibility`, `body` (the
text), `chars`, `risk`, `entities`, `recorded_ts`; `memory.facts` has `id`, `entity`, `attr`,
`value`, `valid_from`, `valid_to`, `recorded_ts`, `status`, `trust`, `confidence`, `author`,
`visibility`. The SQL is the one of the [SQL projection](sql.md) (PostgreSQL syntax, the same
engine), over a view of the caller's own records and the shared ones; `INSERT`, `UPDATE`,
`DELETE`, DDL and transactions are refused. A statement with `thread = '...'` reads only that
thread's episodes; any other scan reads at most 100 000 records and runs at most 10 seconds,
then ends with SQLSTATE 54000 or 57014 (add a condition). An answer holds at most 1000 rows
(`max_rows`, default 100; `truncated` says more existed). Facts are the current ones unless
`valid_at` or `known_at` says otherwise.

How fast: on a laptop (Apple M3 Max, local SSD), with 100 000 episodes searching for a
word costs well under a millisecond, a window around an episode about a quarter of one; the
numbers at 100 000 and 1 000 000 episodes are in [Agent memory internals](agent-memory-internals.md#search-and-read).

**On and off.** The three tools are in the `read` profile: a key without `read` cannot call
them, a key with it can (the SQL needs no setting; its limits are fixed as above). To keep an
agent from reading the log at all, give it `memory` without `read`. MCP clients are told in the
server's instructions and in the tool descriptions to start every task with `memory_recall` and
`memory_search` ([MCP: start every task with memory](mcp.md#start-every-task-with-memory)).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, make my agent use OliviaDB memory as a closed loop: at the
    start of every task call memory_recall with the task and memory_search for the exact names,
    numbers and decisions in it; when a hit matters, call memory_read around its id before
    relying on it; use memory_query for counts and lists; remember each decision with
    memory_remember. Test it: store a customer's invoice number in an episode with a wrong fact
    attached, then start a new session and check that the agent finds the number through search.
    ```

## Swarm memory: many agents, one memory

A swarm is several agents working for the same organisation: a planner that splits a job, workers
that do the parts, a reviewer. Each agent has **its own key**, so memory knows who wrote what.
What they should share is decided record by record:

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/memory-swarm.svg"

<figcaption>The same three records, as three agents read them. Planner and scribe have the team
`support` in their keys; outsider does not. A private note is read by its author, a team record
by the team, a tenant record by everyone of the tenant.</figcaption>
</figure>

An agent writes `"visibility": "private"` for its own working notes (the default),
`"visibility": "team:support"` for what the members of the team `support` should find, and
`"visibility": "tenant"` for what every agent of the organisation should know. Memory enforces
it on every read; the agent does not filter anything itself.

### What each call sees

| Call | What a principal gets |
|---|---|
| `memory_recall` | the pack is built from the records the principal may read: its own, its teams' and the tenant's. Other records are not ranked, not counted and not quoted, and a handle opens only for the principal that received the pack |
| `memory_search`, `memory_read`, `memory_query` | the same filter applies before ranking, windowing and counting: a thread of someone else's private notes reads as an empty thread, and `SELECT count(*) FROM memory.episodes` counts what the principal may read. The `visibility` column shows `private`, `team:<name>` or `tenant` |
| `GET /v1/path?p=ENTITY=...` (facts of an entity) | the facts the principal may read, current or with `?history=true` |
| `memory_expand` (a `[mNNN]` reference) | the text only when the principal may read the record; asking for another id answers as a missing record |
| `memory_retract` | the fact's author, or an `admin` that can read the fact |
| agent state (`state_put` and the others) | `private` or `tenant` only; team visibility is for episodes and facts, and any other `visibility` is refused |

Episodes and facts are filtered by the same rule, and a write that names a visibility the writer
could not use is refused: an unknown value (`team`, `teams:ops`, `everyone`) is an error, never a
silent private write, and so is `team:<name>` for a team that is not in the writer's key.

### Two agents write the same fact

A fact has one timeline for an entity and an attribute **in each visibility scope**: the private
values of one writer, the values of one team, the values of the tenant. A second value in the same
scope **supersedes** the first: the first value is kept with an end date, and the answer to the
writer says `Supersede` with both ids. Two agents that write the same fact into the same scope at
the same time can therefore overwrite each other's work. Use **compare and set**: send
`expected_version` with the write (`memory_assert`, `POST /v1/memory/facts`). The version is the
number of values ever written for the entity and attribute in that scope: the length of the
scope's history (`?history=true`). If another agent wrote in between, the write is refused with
`409` and `version conflict: expected 1, found 2`; the agent reads the fact again, decides, and
writes with the new version. The same value written again is not a conflict of values: it gains
support.

Timelines are **per scope, not per tenant**: a private value written by an agent does not
supersede a team or tenant value of the same entity and attribute, and the team keeps its current
value. A reader sees the most specific value it may see (private, then team, then tenant);
`alternatives: true` on `memory_recall` (`?alternatives=true` on a path) adds the values of the
other visible scopes, each naming its `scope`, and a scope the caller cannot see is never named.
A write that does not carry `expected_version` takes the next version of its scope
unconditionally.

### `step_id` belongs to the principal

A `step_id` makes a retry safe: the same step sent again writes nothing twice and returns the
first answer (`"replayed": true`). Steps are per principal: two agents may both use `step-1`, each
writes its own episode, and neither learns that the other sent the same name. Name steps by the
task (`task-42-step-3`) so that an agent's retry repeats its own step and nothing else.

### How to organise a swarm

* **One thread per task.** Give every task its own `thread` (`task-42`). Recall favours the
  recent episodes of the thread it is asked about, and `memory_read` replays one task in order.
  A thread is not a security boundary: who may read an episode is its visibility, not its thread.
* **Private notes for task state.** What an agent is doing right now (a plan, a partial result,
  a guess) stays `private`. Other agents do not need it, and a wrong guess that nobody can see
  cannot mislead anybody.
* **Team visibility for lessons.** What another agent of the team could reuse (a customer
  prefers courier delivery, a supplier is slow on Mondays, this API needs a retry) is written
  with `team:<name>` when the task ends, as a short episode with its fact.
* **Tenant visibility for notices** that everybody must know, such as a policy change.
* **One writer per fact, or compare and set.** Let one agent own a fact, or have every writer
  send `expected_version`.
* **One key per agent, never one shared key.** A key that several agents share cannot tell their
  private notes apart, and a retracted or erased record cannot be traced to its writer.

### Try it: two agents of a team and an outsider

These scripts run on their own server (they are tested by the documentation's snippet tests).
Three keys: `planner` and `scribe`, both in the team `support`, and `outsider`, in no team:

<!-- test: guide-memory-swarm/01-run.sh -->
```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 365 \
  -subj /CN=localhost -addext subjectAltName=DNS:localhost,IP:127.0.0.1 \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key -out server.pem 2>/dev/null
(umask 077; for k in planner scribe outsider; do openssl rand -hex 24 > $k.key; done)
hash() { oliviadb-server --hash-key "$(cat $1.key)"; }
cat > config.json <<JSON
{"listen": "127.0.0.1:8443", "dir": "data",
 "tls": {"cert": "server.pem", "key": "server.key"},
 "api_keys": [
  {"sha256": "$(hash planner)", "tenant": "acme", "principal": "planner", "profiles": ["read", "memory"], "teams": ["support"]},
  {"sha256": "$(hash scribe)", "tenant": "acme", "principal": "scribe", "profiles": ["read", "memory"], "teams": ["support"]},
  {"sha256": "$(hash outsider)", "tenant": "acme", "principal": "outsider", "profiles": ["read", "memory"]}]}
JSON
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fsS --cacert server.pem https://localhost:8443/readyz; do sleep 0.2; done
cat > swarm.env <<ENV
export OLIVIADB_URL=https://localhost:8443 CURL_CA_BUNDLE=$PWD/server.pem
ENV
cat >> swarm.env <<'ENV'
# post AGENT ROUTE JSON: one call of the HTTP API with that agent's key.
post() { curl -fsS -H "Authorization: Token $(cat $1.key)" -H 'Content-Type: application/json' \
  "$OLIVIADB_URL$2" -d "$3"; }
# facts AGENT ENTITY ATTR: the history of one fact, as that agent may read it.
facts() { curl -fsS -G -H "Authorization: Token $(cat $1.key)" "$OLIVIADB_URL/v1/path" \
  --data-urlencode "p=ENTITY=$2/ATTR=$3?history=true"; }
# field NAME: one member of the JSON object on standard input.
field() { python3 -c 'import json,sys; v = json.load(sys.stdin)[sys.argv[1]]; print(v if isinstance(v, str) else json.dumps(v))' "$1"; }
ENV
```

The planner writes three records, one of each visibility, and then each agent searches for all of
them:

<!-- test: guide-memory-swarm/02-share.sh -->
```sh
. ./swarm.env
post planner /v1/memory/remember '{"step_id": "task-42-1", "thread": "task-42",
  "text": "Private note: task 42 is waiting for the courier quote.", "entities": ["Ann Lee"]}' > /dev/null
post planner /v1/memory/remember '{"step_id": "task-42-2", "thread": "task-42",
  "text": "Team lesson: Lyon customers get courier delivery, not post.", "entities": ["Ann Lee"],
  "facts": [{"entity": "Ann Lee", "attr": "delivery", "value": "courier"}],
  "visibility": "team:support"}' > /dev/null
post planner /v1/memory/remember '{"step_id": "task-42-3", "thread": "notices",
  "text": "Tenant notice: the card printing vendor changes on Monday.", "visibility": "tenant"}' > /dev/null
# What an agent finds: the start of each episode text (before the colon).
seen() {
  post $1 /v1/memory/search '{"query": "courier quote vendor Lyon", "kind": "episodes"}' |
    python3 -c 'import json,sys; print(", ".join(sorted(h["snippet"].split(":")[0] for h in json.load(sys.stdin)["hits"])))'
}
for agent in planner scribe outsider; do echo "$agent: $(seen $agent)"; done
test "$(seen planner)" = "Private note, Team lesson, Tenant notice"
test "$(seen scribe)" = "Team lesson, Tenant notice"
test "$(seen outsider)" = "Tenant notice"
```

```text
planner: Private note, Team lesson, Tenant notice
scribe: Team lesson, Tenant notice
outsider: Tenant notice
```

The other calls apply the same rule. The scribe reads the team's fact; the outsider's answer
for the same fact is empty; recall and the SQL view agree:

<!-- test: guide-memory-swarm/03-calls.sh -->
```sh
. ./swarm.env
test "$(facts scribe 'Ann Lee' delivery | python3 -c 'import json,sys; print(len(json.load(sys.stdin)["facts"]))')" = 1
test "$(facts outsider 'Ann Lee' delivery | python3 -c 'import json,sys; print(len(json.load(sys.stdin)["facts"]))')" = 0
post scribe /v1/memory/recall '{"query": "How do we deliver to Lyon?", "budget": 300}' | field text | grep -q courier
! post outsider /v1/memory/recall '{"query": "How do we deliver to Lyon?", "budget": 300}' | field text | grep -q courier
sql='{"sql": "SELECT principal, visibility FROM memory.episodes ORDER BY id"}'
post scribe /v1/memory/query "$sql" | field rows | tee scribe-rows.txt
post outsider /v1/memory/query "$sql" | field rows | tee outsider-rows.txt
test "$(cat scribe-rows.txt)" = '[["planner", "team:support"], ["planner", "tenant"]]'
test "$(cat outsider-rows.txt)" = '[["planner", "tenant"]]'
```

```text
[["planner", "team:support"], ["planner", "tenant"]]
[["planner", "tenant"]]
```

A team name must be one of the writer's own, and a visibility that is not understood is refused
instead of being written as private:

<!-- test: guide-memory-swarm/04-refused.sh -->
```sh
. ./swarm.env
code() { curl -sS -o /dev/null -w '%{http_code}\n' -H "Authorization: Token $(cat $1.key)" \
  -H 'Content-Type: application/json' "$OLIVIADB_URL/v1/memory/remember" -d "$2"; }
body() { echo "{\"step_id\": \"x-$2\", \"thread\": \"t\", \"text\": \"Draft.\", \"visibility\": \"$2\"}"; }
code outsider "$(body x team:support)" | tee codes.txt
code planner "$(body x team)" | tee -a codes.txt
code planner "$(body x everyone)" | tee -a codes.txt
test "$(cat codes.txt)" = "$(printf '422\n422\n422')"
```

```text
422
422
422
```

Two agents change the same fact. The scribe reads its history to learn the version, writes with
`expected_version`, and the planner, who still believes the version it saw earlier, is refused:

<!-- test: guide-memory-swarm/05-compare-and-set.sh -->
```sh
. ./swarm.env
version() { facts $1 'Ann Lee' delivery | python3 -c 'import json,sys; print(len(json.load(sys.stdin)["facts"]))'; }
v=$(version scribe)          # 1: the planner's value, "courier"
post scribe /v1/memory/facts '{"entity": "Ann Lee", "attr": "delivery", "value": "post",
  "evidence": "Ann asked for post", "expected_version": '"$v"', "visibility": "team:support"}' | field decision
curl -sS -w '\n%{http_code}\n' -H "Authorization: Token $(cat planner.key)" -H 'Content-Type: application/json' \
  "$OLIVIADB_URL/v1/memory/facts" -d '{"entity": "Ann Lee", "attr": "delivery", "value": "drone",
  "evidence": "planner call", "expected_version": '"$v"', "visibility": "team:support"}' | tee conflict.txt
tail -n 1 conflict.txt | grep -q 409
```

```text
{"Supersede":{"new":"...","old":"..."}}
{"detail":"version conflict: expected 1, found 2","retryable":false,"status":409,...}
409
```

Both agents may use the same `step_id`; each writes its own episode, and a repeat by the same
agent is recognised:

<!-- test: guide-memory-swarm/06-steps.sh -->
```sh
. ./swarm.env
step() { post $1 /v1/memory/remember '{"step_id": "step-1", "thread": "t-'$1'", "text": "'$1' wrote this."}' | field replayed; }
step planner; step scribe; step planner
test "$(step planner)" = true
```

```text
false
false
true
```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, set up memory for a swarm of three agents of one tenant:
    a planner and a worker in the team "support" and a reviewer in no team, each with its own
    API key (teams in api_keys). Make each agent write its task state as private episodes in
    a thread per task, and its reusable lessons with visibility team:support. Test that the
    worker recalls the planner's lesson, that the reviewer does not, and that two agents
    writing the same fact use expected_version, so the second writer gets a 409 and reads again.
    ```

### Switches: how a key gets its teams

Team visibility is on for every server; nothing switches it on. A principal's teams come from its
credential, and with none the principal sees only its own and the tenant's records.

| Credential | Where the teams are set |
|---|---|
| API key | `teams` of the key in `api_keys`: `"teams": ["support"]`. Read when the server starts: change the list and restart the server |
| JWT | the claim named by `jwt.teams_claim` (default `groups`), a list of strings, read from every token: the token's teams are the principal's teams for that call |
| `oliviadb-mcp` (stdio) | `--teams support,ops` |

To **turn a team off for a principal**, remove the team from its key: from the next request (the
next start, for an API key) the principal no longer reads the team's records, whatever they were
written as. The records stay as they were written and the other members keep reading them. To
take a record away from a team, retract the fact; to stop a team from being written to, remove
the team from the keys that should not write there (a principal can only write `team:<name>` for
its own teams). **Private** needs no setting and cannot be turned off, and **tenant** is read by
everyone of the tenant: to keep a record out of it, write it `private` or `team:<name>`.

## The ways in

| Way | For | Where |
|---|---|---|
| **MCP** | agents that speak the Model Context Protocol: Claude Code, desktop apps, agent runtimes | `oliviadb-mcp` (stdio) or `POST /mcp` on the server: [MCP server](mcp.md) |
| **Framework adapters** | an agent framework you already use keeps its memory and history in OliviaDB | the table below |
| **The plain API** | any language, scripts, your own agent loop | HTTP routes below; the Python, TypeScript, Java and Rust clients ([Client libraries](sdks.md)) |

| Framework | Package | What it stores in OliviaDB | Install (0.4.0) |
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

### Agent state

An item is private to its writer unless written with
`"visibility": "tenant"`. There is no team-visible state scope. A tenant-visible item is
readable by principals of that tenant, each through its own agent policy. A policy mask on
a named attribute also masks JSON members with that exact name, including in nested objects
and arrays. The personal-data class masks string and numeric values with the configured
masker; without one those values are redacted. State has no entity linkage, so fact
attribute grants, entity row predicates and subject erasure do not apply to it. Namespace
components, keys and JSON member names are identifiers, not masked values; keep sensitive
data out of them. Versions, timestamps and expiry metadata stay visible for admitted items.

HTTP and MCP state reads (including the value returned by `state_update`) show the same
view. Filters and ranked search use what the caller can see, not raw values or stored
vectors. A ranked masked search computes embeddings of the projected indexed text; it can
cost more than an unmasked search. An unindexed item stays unindexed. Changing the search
mask invalidates its cursor. [Mem0](network-api.md#mem0-compatible-api) uses the same masks
but reads only the caller's private state; Redis does not serve state.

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
| `/v1/memory/search` | `memory_search` | read | ranked snippets of the caller's episodes and facts: `query`, `kind`, `thread`, `since`, `until`, `entity`, `limit` (1 to 100), `known_at`, `valid_at`, `min_ts`; times are ms since 1970 or `2026-05-08T14:30:00Z` |
| `/v1/memory/read` | `memory_read` | read | a verbatim window of one `thread`: `around` an episode id with `before` and `after` (at most 200 episodes in all), or `since` to `until` (`descending`), paged by `cursor` / `next`, within `budget` tokens (16 to 100 000) |
| `/v1/memory/query` | `memory_query` | read | one `SELECT` over `memory.episodes` and `memory.facts` (`sql`, `max_rows` up to 1000, `known_at`, `valid_at`); writes refused (SQLSTATE 25006), scans bounded (54000, 57014) |
| `/v1/memory/expand` | `memory_expand` | read | the full text of one ref of a pack |
| `/v1/memory/feedback` | `memory_feedback` | memory | the refs an answer used and its outcome |
| `/v1/memory/facts` | `memory_assert` | memory | a fact without an episode, with evidence; `expected_version` for compare-and-set; private to the caller unless `"visibility": "tenant"` |
| `/v1/memory/attributes` | `memory_attribute` | memory (declaring: admin) | declare an attribute `many` (a set of values: assert adds, retract removes one) or read its cardinality |
| `/v1/memory/facts/retract` | `memory_retract` | memory | mark a fact as wrong (kept, never recalled) |
| `/v1/memory/consolidate` | `memory_consolidate` | admin | optional maintenance: decay of learned utilities, contradiction count; never changes an episode |
| `/v1/admin/subjects/export` | `memory_export_subject` | admin | everything about a person |
| `/v1/admin/subjects/erase` | `memory_erase_subject` | admin | erase a person (confirmed, above) |
| `/v1/admin/confirmations/{nonce}` | | admin | GET what waits, POST to confirm |
| `/v1/admin/memory/index/purge` | `memory_index_purge` | admin | compact deleted index entries out of the live files |
| `GET /v1/path?p=ENTITY=<name>[/ATTR=<attr>][?history=true]` | `memory_browse` | read | navigate memory by entity and attribute |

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
  tenant; vector search is an exact scan. `memory_query` has no index but the thread's: a
  statement that reads the tenant ends at its row limit.
* Facts come from the caller: memory does not extract them from text with a language model.
  "Verified" means the value and the entity appear in the episode's text.
* Without the built-in models, search by meaning is word hashing: "Which city?" finds "Lyon"
  only through the entity and the fact, not by meaning. Switch the models on for that.
* Entities are the ones the caller declares, unless the personal-data detector of the built-in
  models is on: then people named in an episode are found too, and erased with it.
* A fact's timeline is one per visibility scope, entity and attribute (see [Two agents write the
  same fact](#two-agents-write-the-same-fact)): a private value does not supersede a team or
  tenant value; a reader sees the most specific visible value, and `alternatives` shows the rest.
* The stdio MCP server (`oliviadb-mcp`) has no confirmation route: subject erasure is completed
  on `oliviadb-server`.

How it is built (keys, trees, the recall index, locks, measurements): [Agent memory
internals](agent-memory-internals.md). The format of the recall index: [Memory
index](spec/memory-index.md).
