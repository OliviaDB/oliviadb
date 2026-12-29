<!-- SPDX-License-Identifier: Apache-2.0 -->
# Runbook: Long-term memory for agents

This runbook walks through OliviaDB's agent memory from start to finish: remembering episodes
and verified facts, querying across two time axes (valid time and transaction time), controlling
token budgets and deduplication, running per-person GDPR export and two-admin erasure, using
the Mem0-compatible API, and wiring framework adapters (LangGraph, LlamaIndex, CrewAI, Vercel
AI SDK, and Spring AI). Every command in steps 1–5 runs against a live `oliviadb-server` in CI
(`tools/docs-snippets.py`, group `guide-agent-memory`).

## Words used on this page

* **Episode**: one piece of text the agent stored, kept exactly as written ("Ann Lee moved to
  Paris today").
* **Fact**: a statement pulled out of an episode as `entity`, `attr`, `value` ("Ann Lee",
  "city", "Paris"). A fact is accepted only if the episode text really contains it.
* **Thread**: the conversation or task an episode belongs to.
* **`step_id`**: a caller-chosen key that makes a write safe to repeat. Sending the same request
  again returns the first answer instead of storing a second copy.
* **Budget**: the maximum number of tokens a recall answer may use, so it fits a prompt.
* **Valid time / transaction time**: when a fact was true in the world, and when memory learned
  it.
* **Subject**: the person a record is about; each subject has its own encryption key.

## What agent memory is for

A stateless language model forgets every decision, preference, and correction when a session
ends. Dumping raw chat history back into the prompt blows past context windows, mixes stale
statements with current ones, and makes per-person deletion impossible.

OliviaDB agent memory solves these together inside the same `oliviadb-server`:

* **Episodes and verified facts**: `remember` stores the episode text verbatim and verifies each
  extracted fact (`entity`, `attr`, `value`) against that text in one commit.
* **Two times per fact**: every fact carries **valid time** (when it held in the world) and
  **transaction time** (when memory recorded it), so an agent can answer what held last year or
  reconstruct exactly what it knew before a later correction.
* **Token-budgeted recall with deduplication**: `recall` fuses five retrieval channels, drops
  near-duplicates above the cosine similarity threshold (`dedupe_cos = 0.97`), and packs the
  result strictly within the `budget` you name.
* **Cryptographic per-person erasure**: every record about a person is sealed under that
  person's key; a two-administrator erasure destroys the key first and shreds facts, episodes,
  Mem0 memories, and `subject`-tagged agent state together.
* **Drop-in compatibility**: use MCP (`POST /mcp`), OliviaDB's HTTP/SDK clients, the built-in
  Mem0-compatible API, or official framework adapters.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/runbook-agent-memory.svg"

<figcaption>MCP, OliviaDB SDKs, framework adapters, and Mem0 clients all persist into the same bitemporal memory and agent-state engine, governed by per-subject keys and two-admin erasure.</figcaption>
</figure>

## Prerequisites

You need `oliviadb-server` on your `PATH` ([Run the server](run.md)), plus `curl`, `openssl`,
and `python3`. Memory requires no extra server setting — it is enabled on every
`oliviadb-server` and controlled by the caller's key's scopes (`read`, `write`, `admin`).

## 1. Start a server with separate assistant and administrator keys

What this step does: starts `oliviadb-server` over TLS with three principals so that daily
agent writes and two-admin GDPR erasure stay separated:

* `assistant`: scopes `["read", "write"]` — remembers, recalls, and uses agent state / Mem0.
* `dpo`: scopes `["read", "write", "admin"]` — exports data subjects and initiates erasure.
* `security`: scopes `["admin"]` — the independent second administrator who confirms erasure.

<!-- test: guide-agent-memory/01-run.sh -->
```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 365 \
  -subj /CN=localhost -addext subjectAltName=DNS:localhost,IP:127.0.0.1 \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key -out server.pem 2>/dev/null

(umask 077; for k in assistant dpo security; do openssl rand -hex 24 > "$k.key"; done)
hash() { oliviadb-server --hash-key - < "$1.key"; }

cat > config.json <<JSON
{
  "listen": "127.0.0.1:8443",
  "public_url": "https://localhost:8443",
  "dir": "data",
  "tls": {"cert": "server.pem", "key": "server.key"},
  "api_keys": [
    {"id": "asst-1", "sha256": "$(hash assistant)", "tenant": "acme", "principal": "assistant",
     "scopes": ["read", "write"]},
    {"id": "dpo-1", "sha256": "$(hash dpo)", "tenant": "acme", "principal": "dpo",
     "scopes": ["read", "write", "admin"]},
    {"id": "sec-1", "sha256": "$(hash security)", "tenant": "acme", "principal": "security",
     "scopes": ["admin"]}
  ]
}
JSON

oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 150); do curl -fsS --cacert server.pem https://localhost:8443/readyz >/dev/null 2>&1 && break; sleep 0.2; done
curl -fsS --cacert server.pem https://localhost:8443/readyz >/dev/null

cat > mem.env <<ENV
export OLIVIADB_URL=https://localhost:8443
export CURL_CA_BUNDLE=$PWD/server.pem
export OLIVIADB_KEY=\$(cat $PWD/assistant.key)
ENV
cat >> mem.env <<'ENV'
post() {
  # KEY=... post ... must not outlive the call (dash, the sh of Debian and Ubuntu, keeps a
  # variable set in front of a function call; the next post would then run as that key)
  k=${KEY:-$OLIVIADB_KEY}; unset KEY
  curl -fsS -H "Authorization: Token $k" \
    -H 'Content-Type: application/json' "$OLIVIADB_URL$1" -d "$2"
}
field() {
  python3 -c 'import json,sys; v=json.load(sys.stdin)[sys.argv[1]]; print(v if isinstance(v,str) else json.dumps(v))' "$1"
}
ENV
```

The server needs no memory-specific setting. Check it with `curl --cacert server.pem
https://localhost:8443/readyz` (HTTP `200`); `mem.env` defines the helpers `post` (an
authenticated JSON `POST`, with the key from `$KEY` or `$OLIVIADB_KEY`) and `field` (prints one
member of a JSON answer) that the later steps use.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, start oliviadb-server over TLS with three API keys: an
    assistant (scopes read, write), a dpo (read, write, admin) and a security officer (admin
    only), each stored with oliviadb-server --hash-key. Verify GET /readyz returns 200 and that
    the assistant key can call POST /v1/memory/remember and POST /v1/memory/recall.
    ```

## 2. Remember, supersede, and query both time axes

What this step does: writes three facts about `Ann Lee` across time — `Lyon`, then a move to
`Paris`, then a belated historical fact (`Nice`, valid from 1 January 2020) — and queries both
time axes.

Request fields on `POST /v1/memory/remember` (identical to MCP `memory_remember`):

| Field | Required | Meaning |
|---|---|---|
| `step_id` | yes | Idempotency key scoped to the calling principal. Re-sending the identical request replays the first answer (`replayed: true`); reusing it with a different payload returns `422`. |
| `thread` | yes | Conversation or task identifier. Recall boosts recent episodes of the named thread. |
| `text` | yes | Verbatim episode text, stored as written and never overwritten by consolidation. |
| `entities` | no | People or things the episode is about (used to link records and target erasure). |
| `facts` | no | List of `{"entity", "attr", "value", "valid_from"?}` objects. Each `value` must appear in `text` (case-insensitive substring or equivalent quantity notation) and each `entity` must appear in `text` or `entities`; otherwise that fact is returned as `Rejected` while the episode is still saved. |
| `visibility` | no | `"private"` (default), `"team:<name>"` (must be one of the caller's `teams`), or `"tenant"`. |
| `durability` | no | `"durable"` (default, synced before replying) or `"session"` (separate tree, not synced per write). |

How the two times work:

* **Valid time** (`valid_from`, `valid_to`, queried with `valid_at` in milliseconds since 1970, or as `2021-01-01` or
  `2021-01-01T00:00:00Z`):
  when the fact held in the real world. Inserting a fact with an older `valid_from` slots it
  into the historical interval before the next fact without replacing the current value.
* **Transaction time** (`wts` returned by each write, queried with `known_at`): when OliviaDB
  committed the record. Pass `known_at` as a decimal string (64-bit integer) to see the world
  as memory knew it at that commit, or as a time in the forms of `valid_at` to see what
  it knew at that moment.
  It shows what was known then, without the records retracted since: a retracted fact or episode
  is in no answer at any `known_at`, and the audit listings show it. So at a moment when a value
  retracted later held, the answer is the value it had replaced.

<!-- test: guide-agent-memory/02-remember-bitemporal.sh -->
```sh
. ./mem.env

# 1. Remember initial city: Lyon. Save wts (transaction time of this commit).
post /v1/memory/remember '{
  "step_id": "ann-1",
  "thread": "support-ann",
  "text": "Ann Lee called: she lives in Lyon and prefers email receipts.",
  "entities": ["Ann Lee"],
  "facts": [{"entity": "Ann Lee", "attr": "city", "value": "Lyon"}]
}' > lyon.json
WTS1=$(field wts < lyon.json)

# 2. Ann moves to Paris: Supersede closes Lyon and makes Paris active.
post /v1/memory/remember '{
  "step_id": "ann-2",
  "thread": "support-ann",
  "text": "Ann Lee moved from Lyon to Paris today.",
  "entities": ["Ann Lee"],
  "facts": [{"entity": "Ann Lee", "attr": "city", "value": "Paris"}]
}' | python3 -c 'import json,sys; d=json.load(sys.stdin)["decisions"][0]; assert "Supersede" in d, d'

# 3. Late fact about the past: Nice starting 2020-01-01T00:00:00Z (1577836800000 ms).
post /v1/memory/remember '{
  "step_id": "ann-3",
  "thread": "support-ann",
  "text": "Ann Lee mentioned she lived in Nice from 2020 before moving to Lyon.",
  "entities": ["Ann Lee"],
  "facts": [{"entity": "Ann Lee", "attr": "city", "value": "Nice", "valid_from": 1577836800000}]
}' >/dev/null

# 4. Current recall -> Paris (attribute "city" folds to canonical "location").
post /v1/memory/recall '{"query": "Where does Ann Lee live?", "budget": 300}' \
  | field text | grep -q 'Ann Lee location: Paris'

# 5. Transaction time (known_at = WTS1) -> Lyon, never Paris.
post /v1/memory/recall "{\"query\": \"Where does Ann Lee live?\", \"budget\": 300, \"known_at\": \"$WTS1\"}" \
  | field text > as-known.txt
grep -q 'Ann Lee location: Lyon' as-known.txt
! grep -q 'Paris' as-known.txt

# 6. Valid time (2021-01-01 = 1609459200000 ms) -> Nice; current stays Paris.
post /v1/memory/recall '{"query": "Where does Ann Lee live?", "budget": 300, "valid_at": 1609459200000}' \
  | field text | grep -q 'Ann Lee location: Nice'

# 7. Full history shows all three intervals in order: Nice, Lyon, Paris.
curl -fsS -G -H "Authorization: Token $OLIVIADB_KEY" "$OLIVIADB_URL/v1/path" \
  --data-urlencode 'p=ENTITY=Ann Lee/ATTR=location?history=true' \
  | python3 -c '
import json, sys
facts = json.load(sys.stdin)["facts"]
assert [(f["value"], f["status"]) for f in facts] == [("Nice", "Superseded"), ("Lyon", "Superseded"), ("Paris", "Active")], facts
print("bitemporal history ok:", [(f["value"], f["status"]) for f in facts])
'
```

Reading the results: `Supersede` in `decisions` means the new value closed the previous
interval; the recall for `known_at` returning Lyon shows that nothing is ever overwritten, only
closed; the history lists every interval with its status.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add to our assistant a remember call per turn (deterministic
    step_id, thread, entities and facts with valid_from when the user mentions a past date) and
    a "what did we know on <date>" feature using recall with known_at. Write a test that stores
    Lyon then Paris and asserts known_at=<first wts> returns Lyon while the current recall returns
    Paris, and that valid_at in 2021 returns the historical value.
    ```

## 3. Control token budgets and deduplication thresholds

What this step does: exercises token-budgeted recall, strict matching (`only_matches`),
delta recall (`already`), feedback idempotency, write-time deduplication, and recall-time
near-duplicate suppression.

### How deduplication works (exact rules and thresholds)

OliviaDB deduplicates at **these layers** (verified in
`open/crates/oliviadb-memory/src/memory.rs`):

| Layer | Mechanism | Exact threshold / rule | Where configured |
|---|---|---|---|
| **1. Step idempotency** | `(principal, step_id)` + request hash | Exact match on request hash replays the first result (`replayed: true`); a different payload under the same `step_id` fails with HTTP `422`. | Always on (per call `step_id`). |
| **2a. Entity matching** (write time) | The name of a claim's entity against the tenant's entities | A name that no entity has joins the one entity with a record the writer can read whose name matches it with a score of at least `match_threshold` (default **0.85**): the same words after folding case, marks, punctuation, a title (Dr, Prof, Mr, Ms) and a company form (Corp, Inc, Ltd, LLC) or after "Family, Given" is turned round (0.98 to 1.0); a nickname of the same given name, from a table of about 40 (`Bob` and `Robert`, 0.95); an initial for a given name (`J. Smith`, 0.90); two letters swapped in a word of five or more (0.80, below the default, so it joins only where an operator lowers the threshold: `Elisa` and `Elias`, `Brian` and `Brain` are two real names). At most one word of a name may differ by a rule below the first, a one-word name is not matched by the lower rules, a generational suffix (Jr, Sr, II) is a word of the name, and when **two or more** entities match, none is chosen: a new one is made. The new form becomes an alias of the entity, so reads under it find it. | `match_threshold` of `memory_matching` in the server configuration, `Config::match_threshold` in the library; `1.0` keeps only the equal-after-folding names, above `1.0` (for example `1.5`) only the exact alias. `POST /v1/admin/memory/aliases` (`memory_add_alias`, admin) joins names the rules cannot (an empty or blank entity or alias, an alias equal after folding to the entity's own name, and a name over 512 bytes are refused with 422; an entity that does not exist yet is created, so check its spelling); `POST /v1/admin/memory/aliases/remove` (`memory_remove_alias`, admin) takes a wrong join back (matching does not join the name to that entity again; the claims written under the joined name move to the entity of that name, and the claim of the old entity that each had replaced holds again. A claim records the name it came in under; claims written before 0.7.0 have none and stay, so retract or rectify those). Export and erasure of a name reach every entity filed under it (two people of one name); `Name [value]` addresses the one told apart by that value, in the subject routes and `GET /v1/path`. The erasure confirmation says when the name is another name of an entity and which entities it takes. A write that a rule joined to an existing entity says so: `memory_remember` and `memory_assert` answer `matched` (`name`, `entity`, `rule`: `folded`, `nickname`, `initial` or `swapped letters`, `score`) and the text "Kathy Hales was filed under Katherine Hales"; a repeated step answers `matched: []`. |
| **2b. Same name, other person** | The qualifier after a name in the episode text, and identity attributes | `Ada Fox (the pianist, not the engineer) lives in Rome.` names a person by the first clause of the parenthesis after the name; a claim about `date_of_birth`, `employee_id` and the other identity attributes names one by its value. An entity found by name that already has a **different** value of the same kind is another entity of that name: a new one is made, filed under the name and that value, and the first keeps the bare name. A call that gives neither goes to the first entity, as before. | `identity_attrs` of `memory_matching` (default `date_of_birth`, `birth_date`, `birthdate`, `employee_id`, `national_id`, `passport_number`, `tax_id`). |
| **2c. Fact claim deduplication** | `(tenant, entity, canonical_attr, visibility scope)` at the covering valid-time interval | Normalized value match (`normalize(value)`, case/whitespace folded) triggers **`Reinforce`** instead of creating a new fact: `support_n += 1` and `conf = min(1.0, conf + (1.0 - conf) * 0.3)`. Common attribute aliases fold automatically (`city`/`home`/`residence`/`lives_in` -> `location`; `company`/`workplace`/`works_at` -> `employer`), and `attribute_aliases` adds more. A different value with equal or higher trust triggers **`Supersede`**; lower trust triggers **`Dispute`**. Multi-valued attributes (`cardinality: "many"`) deduplicate per distinct normalized value in the set. | Always on; `attribute_aliases` of `memory_matching`; use `POST /v1/memory/attributes` (`cardinality: "many"`, admin scope) for set-valued attributes. |
| **3. Recall near-duplicate suppression** | Embedding cosine similarity between candidate items in one recall pack | After ranking and packing, any candidate whose embedding vector has **`cosine(kept, candidate) > dedupe_cos`** with an already-kept higher-ranked item is dropped from the pack, **unless the two texts hold different numbers, dates or identifiers** (words with a digit: `Order 1001` and `Order 1002`, two birth dates are two items however alike their vectors are); an episode's text is compared without its date and author. The pack and the recall answer count what was left out (`deduped`). Default **`dedupe_cos = 0.97`**. | `dedupe_cos` of `memory_matching` in the server configuration (0 to 1), or `oliviadb_memory::Config::dedupe_cos` (above `1.0`, e.g. `2.0`, disables it). |

**What the rules cover, exactly, and what they do not.**

* *Titles* (dropped before the name): Dr, Prof, Professor, Mr, Mrs, Ms, Mx, Miss, Sir, Dame. Titles that tell
  the sex of a person are not folded against each other: Mr and Sir are men, Mrs, Ms, Miss and Dame are women,
  so `Mr. John Smith` and `Mrs. John Smith` are two names (`Mrs.` and `Ms.` are one); a title against no title,
  and Dr, Prof and Mx, still match. *Company forms*
  (dropped as the last word): Corp, Corporation, Inc, Incorporated, Ltd, Limited, LLC, GmbH, Co, Company, PLC,
  AG, SA; written with dots (`L.L.C.`, `S.A.`) a form is the same form, so `Initech, L.L.C.` is `Initech LLC` and
  `Soylent S.A.` joins `Soylent` (0.6.4; they were not joined in 0.6.0). A suffix after a person's name
  (`Alan Reed PhD`) is a word of the name, so it is not joined to the bare name: use `memory_add_alias`.
* *Nicknames* are the short forms of the table, each for the given names it is common for: Bob, Rob, Bobby (Robert); Bill,
  Will, Billy (William); Liz, Beth, Betty (Elizabeth); Dick, Rick (Richard); Peggy, Meg, Maggie (Margaret);
  Jim, Jimmy (James); Kate, Kathy, Katie (Katherine); Alex (Alexander, Alexandra); Tom, Tommy (Thomas); Ted (Edward, Theodore), Ed, Eddie
  (Edward); Mike (Michael); Dave (David); Joe (Joseph); Jack, Johnny (John); Steve (Stephen); Chris
  (Christopher); Nick (Nicholas); Sam (Samuel, Samantha); Tony (Anthony); Andy (Andrew); Dan (Daniel); Matt (Matthew);
  Pat (Patrick, Patricia); Sue (Susan); Jen (Jennifer). Another short form (`Teddy`, `Betsy`, `Sasha`) is not joined:
  join it with `memory_add_alias`. A short form of two given names matches the entities of both, so with
  `Theodore Moore` and `Edward Moore` known, `Ted Moore` is a new entity. The guard does not depend on the
  order of the writes in one case: a name that matches an entity only through an initial (`Jane Smith` for an
  entity named `J. Smith`) is not joined when the entity is also known under another full given name (`John
  Smith`); the names an entity was joined under are kept for that. It does depend on the order when the
  entities do not exist yet: `J. Smith` written after both `John Smith` and `Jane Smith` is a new entity, and
  before `Jane Smith` it joins John (open).
* *Marks* are folded from a table of Latin letters with diacritics (`Søren` and `Łukasz` are in it, and since 0.6.4 the
  Vietnamese letters: `ễ`, `ơ`, `ư`, `ạ` and the rest of U+1EA0 to U+1EF9, so `Nguyễn Văn An` joins `Nguyen Van An`), and a
  combining mark typed after its letter is dropped. A letter that is not in the table stays as it is (Greek,
  Cyrillic and non-Latin scripts are compared as written).
* *Two people of one name* are told apart by a qualifier in a **parenthesis** right after the name, or by an
  identity attribute. An apposition between commas (`Cleo Park, the engineer, works at Zentrix.`) is not read as a
  qualifier, so two people introduced that way are one entity.
* *`match_threshold` must be above 0.* A score of 0 means that no rule matched, and a threshold of 0 would be
  reached by it: any name would join the one entity of the tenant, `Maria Rossi` after `Mario Rossi`. The server
  refuses 0 at start (`memory_matching.match_threshold: a number above 0`). The lowest score of a rule is 0.80 (swapped letters).
* *`memory_matching.attribute_aliases`* maps an attribute name to another, **once**: the name is first reduced
  to its canonical form (`works_at`, `workplace`, `company` and `job_company` are `employer`; `lives_in`, `home`,
  `residence` and `city` are `location`), then the first alias that matches is applied, and the result is not
  looked up again. So a chain (`employed_by` to `employer` to `location`) stops after one step, a cycle
  (`a` to `b`, `b` to `a`) swaps the two names, and an alias that names a built-in canonical attribute
  (`employer` to `location`) moves every fact of it: the server refuses these at start (a chain or a cycle, and an
  alias whose name is `employer`, `location` or a built-in name of them). Map each alias straight to the name you
  want to keep; an alias may still name `employer` or `location` as its target (`employed_by` to `employer`).

What the rules do and do not catch, with the numbers of a labelled set of 920 pairs, is on
[Write-time deduplication, measured](benchmarks-dedup.md): the trade is that a lower
`match_threshold` finds more duplicates and, by the same rules, more chances to join two
people.

### Large episodes

An episode larger than the budget (a page of an accessibility tree, a log, a document) used
to be left out whole, and the pack was empty. Now a recall that cannot fit it shows **the
parts that best match the query**: the text is cut at line ends into pieces of about half the
room, each piece scored by how many distinct terms of the query it holds, and the best are taken
in reading order, joined by `…`, under a `[N of M parts; memory_expand reads all]` marker.
`memory_expand` of the ref reads the whole text. The pack still fits `budget`. Switch it off
with `split_large: false` in `memory_matching` (the pack is then empty and `needs_budget` says
what the episode needs, as in 0.5). A part is shown only when at least 80 tokens are left for it
(half of what is left when other items are already in the pack); the room counts the marker line and the date and author prefix
as well as the text. When that room is not there the pack is empty and `needs_budget` is the smallest `budget` at which a part is
shown (about 80 tokens above the overhead), not the size of the whole episode. When the best piece is longer than the room (small
budgets), the part starts at the line of the piece that holds most terms of the query, so the line that answers is in it (0.6.4;
before, it was cut from the start of the piece and could hold no query word).

With an external embedder the same episode is embedded by parts (the first 48,000 characters of it, in parts of `models.embedder.max_input_chars`), so its size does not decide whether it can be written; see [Your own models](models.md).

### How token budgets work on `recall`

* `budget` (tokens, minimum `16`): the server guarantees the packed response fits inside
  `budget` (`tokens <= budget`).
* At tight budgets, the best-ranked item shrinks before lower-ranked items are added: an
  episode too large for the budget is shown by its best-matching parts
  ([Large episodes](#large-episodes)). If even that does not fit, `items` is empty and
  `needs_budget` reports how many tokens the best item requires — a weaker item is never
  substituted just because it is shorter.
* `only_matches: true` drops items that share no query entity or query term (unrelated queries
  return an empty pack); `min_score` drops items below a score floor.
* `already: ["m..."]` omits references the agent already placed in its prompt (delta recall).

<!-- test: guide-agent-memory/03-budget-and-dedup.sh -->
```sh
. ./mem.env

# 1. Recall strictly within a 120-token budget, then verify delta mode and feedback.
post /v1/memory/recall '{"query": "Where does Ann Lee live?", "budget": 120}' > pack.json
python3 - <<'PY'
import json
p = json.load(open("pack.json"))
assert p["tokens"] <= 120, p
assert len(p["items"]) >= 1, p
print("pack ok: tokens =", p["tokens"], "refs =", [i["ref"] for i in p["items"]])
PY

FIRST_REF=$(python3 -c 'import json; print(json.load(open("pack.json"))["items"][0]["ref"])')
PACK_HANDLE=$(field pack < pack.json)

# Delta mode: omit the reference already in context.
post /v1/memory/recall "{\"query\": \"Where does Ann Lee live?\", \"budget\": 120, \"already\": [\"$FIRST_REF\"]}" \
  | python3 -c 'import json,sys; refs=[i["ref"] for i in json.load(sys.stdin)["items"]]; assert sys.argv[1] not in refs' "$FIRST_REF"

# Feedback counts once per pack handle.
post /v1/memory/feedback "{\"pack\": \"$PACK_HANDLE\", \"used_refs\": [\"$FIRST_REF\"], \"outcome\": \"success\"}" \
  | python3 -c 'import json,sys; r=json.load(sys.stdin); assert r["already_applied"] is False and r["credited"] >= 1, r'
post /v1/memory/feedback "{\"pack\": \"$PACK_HANDLE\", \"used_refs\": [\"$FIRST_REF\"], \"outcome\": \"success\"}" \
  | python3 -c 'import json,sys; r=json.load(sys.stdin); assert r["already_applied"] is True, r'

# 2. only_matches: true returns empty on an unrelated query.
post /v1/memory/recall '{"query": "zebra quantum helicopter", "budget": 200, "only_matches": true}' \
  | python3 -c 'import json,sys; assert json.load(sys.stdin)["items"] == []'

# 3. Write-time dedup: step_id replay, step_id conflict (422), and claim Reinforce.
post /v1/memory/remember '{
  "step_id": "ann-1",
  "thread": "support-ann",
  "text": "Ann Lee called: she lives in Lyon and prefers email receipts.",
  "entities": ["Ann Lee"],
  "facts": [{"entity": "Ann Lee", "attr": "city", "value": "Lyon"}]
}' | python3 -c 'import json,sys; assert json.load(sys.stdin)["replayed"] is True'

conflict=$(curl -sS -o /dev/null -w '%{http_code}' -H "Authorization: Token $OLIVIADB_KEY" \
  -H 'Content-Type: application/json' "$OLIVIADB_URL/v1/memory/remember" \
  -d '{"step_id": "ann-1", "thread": "support-ann", "text": "Different text under reused step_id."}')
test "$conflict" = "422"

post /v1/memory/remember '{
  "step_id": "ann-4",
  "thread": "support-ann",
  "text": "Ann Lee confirmed her city is still Paris.",
  "entities": ["Ann Lee"],
  "facts": [{"entity": "Ann Lee", "attr": "city", "value": "Paris"}]
}' | python3 -c 'import json,sys; d=json.load(sys.stdin)["decisions"][0]; assert "Reinforce" in d, d'

# 4. Recall-time near-duplicate suppression (dedupe_cos = 0.97):
# two identical episode bodies under different step_ids collapse to one item in recall.
for s in bo-1 bo-2; do
  post /v1/memory/remember "{\"step_id\": \"$s\", \"thread\": \"support-bo\",
    \"text\": \"Bo Chen requested quarterly PDF invoices for project Atlas.\",
    \"entities\": [\"Bo Chen\"]}" >/dev/null
done
post /v1/memory/recall '{"query": "What invoices did Bo Chen request for project Atlas?", "budget": 400, "only_matches": true}' \
  | python3 -c '
import json, sys
eps = [i for i in json.load(sys.stdin)["items"] if i["kind"] == "episode"]
assert len(eps) == 1, f"expected near-duplicate episode dropped (dedupe_cos=0.97), got {len(eps)}: {eps}"
print("recall near-duplicate suppression ok: 2 identical episodes -> 1 item")
'
```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, wire our assistant's turn loop to OliviaDB memory:
    remember each turn with a deterministic step_id, recall with a 1000-token budget and
    only_matches=true, pass already-included refs in delta mode on follow-up turns, and send
    memory_feedback for cited refs. Write a test verifying step_id replay, claim Reinforce,
    and that recall tokens never exceed the budget.
    ```

## 4. Use the Mem0-compatible API on the same server

What this step does: exercises the built-in Mem0 platform routes (`/v3/memories/add/`,
`/v3/memories/search/`, `/v1/memories/{id}/`, `/v1/memories/{id}/history/`) on the same
listener and stores a `subject`-tagged agent-state document for `Ann Lee` so step 5 can prove
that per-person erasure clears all of them together.

Key behavioral differences from hosted Mem0 (verified in
`open/crates/oliviadb-server/src/mem0.rs`):

* No server-side LLM extraction (`infer`) runs: each `user` or `assistant` message becomes one
  memory as written (system messages are skipped), and the response returns immediately with an
  `event_id` whose status is `SUCCEEDED`.
* Memories live in the caller's private agent state (encrypted and masked by the caller's
  policy). Search ranks by cosine similarity using the server's configured embedder (with
  `threshold` applied to that cosine).
* Supported filter operators: `AND`, `OR`, `NOT`, `in`, `gte`, `lte`, `gt`, `lt`, `ne`,
  `contains`, `icontains`, and `*` on entity IDs (`user_id`, `agent_id`, `app_id`, `run_id`,
  `session_id`), `created_at`, `updated_at`, `categories`, and `metadata`. Unsupported fields
  or operators fail loudly with `400`.
* Hosted-only features (exports, summaries, profiles, projects, webhooks) answer `501`.

<!-- test: guide-agent-memory/04-mem0.sh -->
```sh
. ./mem.env

# 1. Add a Mem0 memory for user_id "Ann Lee" (same person as in agent memory).
MID=$(post /v3/memories/add/ '{
  "user_id": "Ann Lee",
  "messages": [{"role": "user", "content": "Ann prefers morning phone callbacks."}],
  "metadata": {"channel": "voice"},
  "infer": false
}' | python3 -c 'import json,sys; print(json.load(sys.stdin)["results"][0]["id"])')
echo "$MID" > mem0.id

# 2. Search and read back by id.
post /v3/memories/search/ '{"query": "morning phone callbacks", "filters": {"user_id": "Ann Lee"}}' \
  | python3 -c 'import json,sys; r=json.load(sys.stdin); assert any(m["id"] == sys.argv[1] for m in r["results"]), r' "$MID"

curl -fsS -H "Authorization: Token $OLIVIADB_KEY" "$OLIVIADB_URL/v1/memories/$MID/" \
  | python3 -c 'import json,sys; assert json.load(sys.stdin)["memory"] == "Ann prefers morning phone callbacks."'

# 3. Update the memory and check its history (ADD then UPDATE).
curl -fsS -X PUT -H "Authorization: Token $OLIVIADB_KEY" -H 'Content-Type: application/json' \
  "$OLIVIADB_URL/v1/memories/$MID/" -d '{"text": "Ann prefers afternoon phone callbacks."}' >/dev/null

curl -fsS -H "Authorization: Token $OLIVIADB_KEY" "$OLIVIADB_URL/v1/memories/$MID/history/" \
  | python3 -c '
import json, sys
events = [h["event"] for h in json.load(sys.stdin)]
assert events == ["ADD", "UPDATE"], events
print("mem0 history ok:", events)
'

# 4. Also store an agent-state document tagged with subject "Ann Lee" for step 5 erasure.
post /v1/state/put '{
  "namespace": ["support", "prefs"],
  "key": "ann-ticket-9",
  "value": {"subject": "Ann Lee", "callback": "afternoon"}
}' >/dev/null
```

A `namespace` is always a list of strings (`["support", "prefs"]`, `[]` for the root). Any
other type, or a list with a non-string element, is refused with 422 and nothing is written; a
bare string such as `"tenant-a"` is not read as `["tenant-a"]`.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, point our existing Mem0 client at oliviadb-server
    (base URL and an API key with the write scope), add a memory with user_id, search it,
    update it and read its history. Verify history lists ADD then UPDATE, and that infer is not
    expected to extract facts because OliviaDB stores each message as written.
    ```


## 5. Export and cryptographically erase a person (two-admin flow)

What this step does: exports all stored memory for `Ann Lee` (GDPR articles 15 and 20), then
runs the two-administrator confirmed erasure flow (GDPR article 17) with `"purge": true` and
verifies that facts, episodes, Mem0 memories, and `subject`-tagged state are all gone.

<!-- test: guide-agent-memory/05-export-erase.sh -->
```sh
. ./mem.env
MID=$(cat mem0.id)

# 1. Export everything held for Ann Lee as the DPO.
KEY=$(cat dpo.key) post /v1/admin/subjects/export '{"entity": "Ann Lee"}' > export.json
python3 - <<'PY'
import json
ex = json.load(open("export.json"))
assert len(ex["claims"]) >= 3, ex
assert len(ex["episodes"]) >= 1, ex
print("export ok: claims =", len(ex["claims"]), "episodes =", len(ex["episodes"]))
PY

# 2. DPO initiates erasure -> HTTP 202 with confirmation URL and request_state.
KEY=$(cat dpo.key) post /v1/admin/subjects/erase '{"entity": "Ann Lee", "purge": true}' > erase-req.json
CONFIRM_URL=$(python3 -c 'import json; print(json.load(open("erase-req.json"))["input_required"]["confirm"]["params"]["url"])')
REQ_STATE=$(field request_state < erase-req.json)

# 3. The requester (dpo) cannot confirm its own erasure (403).
self_code=$(curl -sS -o /dev/null -w '%{http_code}' -X POST \
  -H "Authorization: Token $(cat dpo.key)" "$CONFIRM_URL")
test "$self_code" = "403"

# 4. Independent second admin (security) inspects and confirms the link.
curl -fsS -H "Authorization: Token $(cat security.key)" "$CONFIRM_URL" >/dev/null
curl -fsS -X POST -H "Authorization: Token $(cat security.key)" "$CONFIRM_URL" \
  | python3 -c 'import json,sys; assert json.load(sys.stdin)["confirmed_by"] == "security"'

# 5. DPO completes the erasure with request_state.
KEY=$(cat dpo.key) post /v1/admin/subjects/erase "{\"entity\": \"Ann Lee\", \"request_state\": \"$REQ_STATE\"}" \
  | python3 -c '
import json, sys
r = json.load(sys.stdin)
assert r["key_destroyed"] is True, r
assert r["claims_deleted"] >= 3, r
assert r["episodes_shredded"] >= 1, r
assert r["state_items_deleted"] >= 2, r   # tagged state doc + Mem0 memory/history/event docs
print("erasure ok:", {k: r[k] for k in ("key_destroyed", "claims_deleted", "episodes_shredded", "state_items_deleted")})
'

# 6. Verify Ann Lee is gone from recall and from Mem0.
# Recall returns the nearest items of the other people stored here (Bo Chen) whatever the
# question, so check that nothing of Ann Lee comes back, not that nothing does.
recalled=$(post /v1/memory/recall '{"query": "Where does Ann Lee live?", "budget": 300}' | field text)
case "$recalled" in *Ann*|*Lyon*|*Paris*) echo "Ann Lee is still recalled: $recalled"; exit 1;; esac
mem0_code=$(curl -sS -o /dev/null -w '%{http_code}' -H "Authorization: Token $OLIVIADB_KEY" \
  "$OLIVIADB_URL/v1/memories/$MID/")
test "$mem0_code" = "404"
```

What export and erasure reach (and what they cannot reach):

| Data location | Reached by `/v1/admin/subjects/erase`? | Requirement / note |
|---|---|---|
| Facts, aliases, and episodes declaring the person in `entities` | yes | Always reached; subject KEK is destroyed first. |
| Episodes mentioning the person only in free text | only with `"masker": true` in `models` | Without the NER masker, tag the person in `entities`. |
| Mem0 memories (`/v3/memories/add/`) | yes | Matched by `user_id` across all principals (along with history and add events). |
| Agent-state documents | only if top-level `"subject"` matches | Documents without `"subject"` are not reached automatically; find and delete them via `state_search` / `state_delete`. |
| Native aggregate rows | separate route | Use `POST /v1/admin/aggregates/erase` (also two-admin confirmed). |
| Audit log, prior backups, change streams | no | Listed in the response's `not_reached` array so gaps are never silent. |

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, run the two-admin erasure for one data subject: export first
    with POST /v1/admin/subjects/export, start the erasure as the DPO, confirm it with the
    security key's link (the requester must get 403 if it tries), complete it with request_state,
    and verify that recall, Mem0 search and tagged agent state no longer return the person and that
    the response's not_reached list is recorded in the ticket.
    ```

## 6. Wire framework adapters

Use [MCP](mcp.md) when your agent runtime calls MCP tools directly. Use an adapter when an
agent framework expects its own checkpointer, chat store, or memory backend. All five adapters
below exist in the OliviaDB SDK repositories (`oliviadb-python`, `oliviadb-js`, `oliviadb-java`)
and talk to `oliviadb-server` over HTTPS using an API key with `read` and `write` scope.

### Client lifecycle and concurrency rules

* **Create one client per process and share it**: `OliviaDbClient` in Python, TypeScript, and
  Java is thread-safe (in Java, register it as a singleton bean). Never construct a new client
  or pool per request; close it on shutdown.
* **Namespaces isolate applications**: pass a dedicated `root` tuple/list (e.g.
  `("langgraph", "support")`) per application and keep it stable across restarts to resume
  sessions.
* **Framework deletion is not GDPR erasure**: deleting a chat thread in an adapter removes
  that conversation's state documents, not bitemporal facts or subject keys. Always run
  `/v1/admin/subjects/erase` for data-subject erasure.

=== "LangGraph (Python)"

    Package `oliviadb-langgraph` (`pip install oliviadb-langgraph`, Python 3.11+). Provides
    `OliviaDBSaver` (checkpointer: thread state, channel blobs, pending writes; values over
    256 K base64 characters are split across `parts` automatically) and `OliviaDBStore`
    (long-term store with TTL, filters, and ranked search).

    ```python
    import os
    from typing import TypedDict

    from langgraph.graph import END, START, StateGraph
    from oliviadb import OliviaDbClient
    from oliviadb_langgraph import OliviaDBSaver, OliviaDBStore

    class State(TypedDict):
        text: str
        reply: str

    client = OliviaDbClient(
        os.environ["OLIVIADB_URL"],
        api_key=os.environ["OLIVIADB_KEY"],
        ca_file=os.environ["OLIVIADB_CA_FILE"],
    )
    graph = StateGraph(State)
    graph.add_node("echo", lambda s: {"reply": s["text"]})
    graph.add_edge(START, "echo")
    graph.add_edge("echo", END)
    app = graph.compile(
        checkpointer=OliviaDBSaver(client, root=("langgraph", "support")),
        store=OliviaDBStore(client, root=("langgraph", "support", "store")),
    )
    print(app.invoke({"text": "hello"}, {"configurable": {"thread_id": "demo"}})["reply"])
    ```

=== "LlamaIndex (Python)"

    Package `oliviadb-llamaindex` (`pip install oliviadb-llamaindex`, Python 3.10+). Provides
    `OliviaDBChatStore` (active and archived chat history in agent state) and
    `OliviaDBMemoryBlock` (flushed messages remembered via `/v1/memory/remember` and recalled
    via `/v1/memory/recall`).

    ```python
    import asyncio
    import os

    from llama_index.core.base.llms.types import ChatMessage
    from llama_index.core.memory import Memory
    from oliviadb import OliviaDbClient
    from oliviadb_llamaindex import OliviaDBChatStore, OliviaDBMemoryBlock

    client = OliviaDbClient(
        os.environ["OLIVIADB_URL"],
        api_key=os.environ["OLIVIADB_KEY"],
        ca_file=os.environ["OLIVIADB_CA_FILE"],
    )

    async def main():
        memory = Memory.from_defaults(
            session_id="user-1",
            chat_store=OliviaDBChatStore(client, root=("llamaindex", "assistant")),
            memory_blocks=[OliviaDBMemoryBlock(client=client, thread="assistant")],
        )
        await memory.aput(ChatMessage(role="user", content="I play the cello on Sundays."))
        print(await memory.aget())

    asyncio.run(main())
    ```

=== "CrewAI (Python)"

    Package `oliviadb-crewai` (`pip install oliviadb-crewai`, Python 3.10–3.13). Provides
    `OliviaDBStorage` implementing CrewAI's unified `Memory` storage backend (scoped state
    documents + vector search with CrewAI's embedder).

    ```python
    import os

    from crewai.memory.unified_memory import Memory
    from oliviadb import OliviaDbClient
    from oliviadb_crewai import OliviaDBStorage

    client = OliviaDbClient(
        os.environ["OLIVIADB_URL"],
        api_key=os.environ["OLIVIADB_KEY"],
        ca_file=os.environ["OLIVIADB_CA_FILE"],
    )
    memory = Memory(
        storage=OliviaDBStorage(client, root=("crewai", "crew")),
        embedder=my_embedder,
        llm="none",
    )
    memory.remember("Customer Acme prefers invoices in EUR.", scope="/customers/acme", categories=["billing"])
    for match in memory.recall("which currency for Acme invoices", depth="shallow"):
        print(match.score, match.record.content)
    ```

=== "Vercel AI SDK (TypeScript)"

    Package `@olivia-db/ai-sdk` (`npm install @olivia-db/ai-sdk @olivia-db/client ai`). Provides
    `oliviaDbMemoryTools` (`remember`/`recall` model tools), `withOliviaDbMemory` (middleware
    that recalls before a model call and remembers completed exchanges — cancelled or errored
    streams are not remembered), and `saveChat` / `loadChat` / `deleteChat` (chats over 256 K
    characters of JSON split automatically by messages).

    ```typescript
    import { OliviaDbClient } from "@olivia-db/client";
    import { oliviaDbMemoryTools, withOliviaDbMemory } from "@olivia-db/ai-sdk";
    import { generateText, stepCountIs } from "ai";
    import { openai } from "@ai-sdk/openai";

    const client = new OliviaDbClient({
      baseUrl: process.env.OLIVIADB_URL!,
      apiKey: process.env.OLIVIADB_KEY!,
    });
    const thread = "support-42";
    const result = await generateText({
      model: withOliviaDbMemory(openai(process.env.OPENAI_MODEL!), { client, thread }),
      tools: oliviaDbMemoryTools({ client, thread }),
      stopWhen: stepCountIs(3),
      prompt: "Where does Ann work?",
    });
    console.log(result.text);
    ```

=== "Spring AI (Java)"

    Artifact `com.olivia-db:oliviadb-spring-ai` (Maven Central, JDK 17+). Provides
    `OliviaDbChatMemoryRepository` (atomic generation-swap `saveAll` so concurrent writers never
    leave a mixed conversation list) and `OliviaDbVectorStore` (implements Spring AI's
    `VectorStore` with filter expressions over agent state).

    ```java
    import com.oliviadb.client.OliviaDbClient;
    import com.oliviadb.springai.OliviaDbChatMemoryRepository;
    import com.oliviadb.springai.OliviaDbVectorStore;
    import java.net.URI;
    import java.util.List;
    import org.springframework.ai.chat.memory.ChatMemory;
    import org.springframework.ai.chat.memory.MessageWindowChatMemory;
    import org.springframework.ai.embedding.EmbeddingModel;

    OliviaDbClient client = OliviaDbClient.builder(URI.create(System.getenv("OLIVIADB_URL")))
            .apiKey(System.getenv("OLIVIADB_KEY"))
            .build();

    OliviaDbChatMemoryRepository repo =
            new OliviaDbChatMemoryRepository(client, List.of("spring-ai", "support"));
    ChatMemory memory = MessageWindowChatMemory.builder()
            .chatMemoryRepository(repo)
            .maxMessages(20)
            .build();

    OliviaDbVectorStore vectorStore =
            new OliviaDbVectorStore(client, List.of("spring-ai", "docs"), embeddingModel);
    ```

Additional adapters in the same repositories (`oliviadb-openai-agents`, `oliviadb-google-adk`,
`oliviadb-agent-framework`, `@olivia-db/mastra`, and `oliviadb-langchain4j`) are listed in
[Framework adapters](framework-adapters.md).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, wire our agent framework (LangGraph, LlamaIndex, CrewAI,
    Vercel AI SDK, or Spring AI) to OliviaDB using one shared OliviaDbClient per process under
    a dedicated root namespace, and add an integration test proving a fresh process resumes the
    session and that deleting a chat does not substitute for /v1/admin/subjects/erase.
    ```

## A summary that goes stale

Say what a summary or a plan was written from (`derived_from`), and recall marks it when that
source is superseded ([Agent memory](agent-memory.md#summaries-plans-and-state-that-go-stale)).

<!-- test: guide-agent-memory/045-outdated.sh -->
```sh
. ./mem.env

post /v1/memory/remember '{"step_id": "stale-1", "thread": "support-mira",
  "text": "Mira Sol starts work at 09:00.", "entities": ["Mira Sol"],
  "facts": [{"entity": "Mira Sol", "attr": "start time", "value": "09:00"}]}' > start.json
FACT=$(python3 -c 'import json; d=json.load(open("start.json")); print(d["episode"])')

post /v1/memory/remember "{\"step_id\": \"stale-2\", \"thread\": \"support-mira\",
  \"text\": \"Plan for Mira Sol: send the daily summary at 08:45.\", \"entities\": [\"Mira Sol\"],
  \"derived_from\": [\"$FACT\"]}" >/dev/null

post /v1/memory/remember '{"step_id": "stale-3", "thread": "support-mira",
  "text": "Mira Sol now starts work at 10:00.", "entities": ["Mira Sol"],
  "facts": [{"entity": "Mira Sol", "attr": "start time", "value": "10:00"}]}' >/dev/null

# The plan's text is as written; the mark says what replaced its source.
post /v1/memory/recall '{"query": "When do we send Mira Sol the daily summary?", "budget": 600}' \
  | field text | tee stale.txt
grep -q 'send the daily summary at 08:45. \[outdated: superseded by ' stale.txt
```


## Next steps

* [Agent memory reference](agent-memory.md): closed-loop log retrieval (`memory_search`,
  `memory_read`, `memory_query`), multi-agent swarms (`team:<name>`, `swarm_claim`), and
  operator `memory_audit`.
* [AI in the core](guide-ai-core.md): switch on semantic embeddings, reranking, PII NER
  detection, and prompt-injection guarding.
* [Agent memory internals](agent-memory-internals.md): key layout, recall scoring formula, and
  index memory budget (`recall_index_mb`).
