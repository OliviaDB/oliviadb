<!-- SPDX-License-Identifier: Apache-2.0 -->
# Agent memory: write-time deduplication, measured

**In short.** Before the 0.6 matching rules, OliviaDB's write-time decision merged what it should keep
apart in **40 of 360** different pairs (11.1 %) and kept **360 of 560** duplicate pairs twice
(64.3 %) on a labelled set of 920 pairs of claims: the decision was an exact comparison after case,
spacing and punctuation were folded, plus a short built-in table of attribute names. With write-time
entity matching and identity disambiguation ([#424](https://github.com/OliviaDB/oliviadb/issues/424)),
the same set gives **0 of 360** false merges (0.0 %) and **83 of 560** missed duplicates (14.8 %).
What is left is what the rules do not claim to know: a synonym of an attribute that is not in
the table or configured (40 pairs), another notation of a value (40), and three misspellings in
names of four letters (the rule for swapped letters starts at five). The rates describe this set, not
agent memory in general: its categories are chosen to show where each rule stops, and it has no pair
whose two names a rule would join although they are two people (the guard against that is the
rule's own limits, below, and tests, not this set).

This page is part of the lab notes ([benchmarks](benchmarks.md)) and answers
[#209](https://github.com/OliviaDB/oliviadb/issues/209). The rules themselves are in
[Long-term memory for agents](guide-agent-memory.md#how-deduplication-works-exact-rules-and-thresholds).

## What is measured

A claim says *entity, attribute, value* and arrives with the sentence it was taken from (the
episode text; `remember` checks that the value and the entity occur in it). Two claims are written one
after the other, each pair in a tenant of its own, through `Memory::remember` (the call
`POST /v1/memory/remember` and the MCP tool `memory_remember` end in). The decision of the second call is
read from the result:

| label of the pair | meaning | decision that is right |
|---|---|---|
| `duplicate` | the same fact, however it is written | `Reinforce` (the first claim's support grows; nothing new is stored) |
| `update` | the same entity and attribute, another value | `Supersede` (the old claim is closed, the new one becomes current) |
| `distinct` | another entity, or another attribute | `New` |

* **Missed duplicate**: a `duplicate` pair whose second call is anything but `Reinforce`. The fact is
  then kept twice: as a second slot (another entity or attribute) or as a replacement of itself that
  leaves the history with two entries.
* **False merge**: a `distinct` pair whose second call is anything but `New` (two entities or two
  attributes became one slot), or an `update` pair whose second call is `Reinforce` (two values
  became one).
* Rates: missed duplicates over `duplicate` pairs; false merges over `distinct` and `update` pairs.

The decision is separate from answer quality after retrieval, which is
[measured elsewhere](benchmarks.md) and not changed by this page.

## The set

`bench/dedup/pairs.json`: 920 pairs, 560 `duplicate`, 280 `distinct`, 80 `update`, in 23
categories of 40 pairs. It is built by `tools/bench/dedup/make_set.py` (seed 209) from short word
lists (given names, family names, company stems, cities) and templates written for this purpose; it
is not taken from another benchmark, and it contains no real person or company. Each pair carries
its category and label; the harness never reads the labels, the scorer does. The set is published
so that it can be criticised: a different mix of categories gives different overall rates, which is
why the table below is the result and the two overall rates are only its sum.

## Results before (exact matching)

Machine: Apple M3 Max, macOS 27.2.1, rustc 1.100.1, checkout `62f521c8` (core, version 0.5.5 before
the 0.6.0 changes). The decisions are deterministic (no clock, no randomness, no load dependence):
two runs give the same table.

| category | label | pairs | second call: decisions | wrong |
|---|---|---|---|---|
| entity: case, spacing, trailing punctuation | duplicate | 40 | Reinforce 40 | 0 (missed duplicate) |
| entity: diacritics | duplicate | 40 | New 40 | 40 (missed duplicate) |
| entity: family name first | duplicate | 40 | New 40 | 40 (missed duplicate) |
| entity: initial for the given name | duplicate | 40 | New 40 | 40 (missed duplicate) |
| entity: nickname | duplicate | 40 | New 40 | 40 (missed duplicate) |
| entity: title or suffix added | duplicate | 40 | New 40 | 40 (missed duplicate) |
| entity: company form (Corp, Corporation, Inc.) | duplicate | 40 | New 40 | 40 (missed duplicate) |
| entity: one-letter misspelling | duplicate | 40 | New 40 | 40 (missed duplicate) |
| different entity: same family name | distinct | 40 | New 40 | 0 (false merge) |
| different entity: same given name | distinct | 40 | New 40 | 0 (false merge) |
| different entity: names one letter apart | distinct | 40 | New 40 | 0 (false merge) |
| different entity: generational suffix | distinct | 40 | New 40 | 0 (false merge) |
| different entity: same full name, other person (the text says so) | distinct | 40 | Supersede 40 | 40 (false merge) |
| different entity: companies sharing a first word | distinct | 40 | New 40 | 0 (false merge) |
| attribute: case, spacing, separators | duplicate | 40 | Reinforce 40 | 0 (missed duplicate) |
| attribute: synonym in the built-in table | duplicate | 40 | Reinforce 40 | 0 (missed duplicate) |
| attribute: synonym not in the table | duplicate | 40 | New 40 | 40 (missed duplicate) |
| different attribute: related but not the same | distinct | 40 | New 40 | 0 (false merge) |
| value: case and punctuation | duplicate | 40 | Reinforce 40 | 0 (missed duplicate) |
| value: same fact, another notation | duplicate | 40 | Supersede 40 | 40 (missed duplicate) |
| value: a new value (an update) | update | 40 | Supersede 40 | 0 (false merge) |
| value: update that differs by one digit or word | update | 40 | Supersede 40 | 0 (false merge) |
| exact repeat | duplicate | 40 | Reinforce 40 | 0 (missed duplicate) |

missed-duplicate rate: 360 of 560 duplicate pairs = 64.3%
false-merge rate: 40 of 360 different pairs (distinct 280, update 80) = 11.1%

## Results after (entity matching, default settings)

Same machine and set, the branch with `match_threshold` 0.85 (the default), no setting changed. The
decisions are deterministic. Only the rows that changed are different from the table above:

| category | label | pairs | second call: decisions | wrong |
|---|---|---|---|---|
| entity: diacritics | duplicate | 40 | Reinforce 40 | 0 (was 40) |
| entity: family name first | duplicate | 40 | Reinforce 40 | 0 (was 40) |
| entity: initial for the given name | duplicate | 40 | Reinforce 40 | 0 (was 40) |
| entity: nickname | duplicate | 40 | Reinforce 40 | 0 (was 40) |
| entity: title or suffix added | duplicate | 40 | Reinforce 40 | 0 (was 40) |
| entity: company form (Corp, Corporation, Inc.) | duplicate | 40 | Reinforce 40 | 0 (was 40) |
| entity: one-letter misspelling | duplicate | 40 | New 3, Reinforce 37 | 3 (was 40) |
| different entity: same full name, other person (the text says so) | distinct | 40 | New 40 | 0 (was 40) |
| attribute: synonym not in the table | duplicate | 40 | New 40 | 40 (unchanged: not configured here) |
| value: same fact, another notation | duplicate | 40 | Supersede 40 | 40 (unchanged) |

Every other row is as before (all 0 wrong). Totals:

| | before | after |
|---|---|---|
| missed duplicates | 360 of 560 = **64.3 %** | 83 of 560 = **14.8 %** |
| false merges | 40 of 360 = **11.1 %** | 0 of 360 = **0.0 %** |

`memory_matching.attribute_aliases` adds names to the attribute table (for the six synonyms the set uses:
`employed_by`, `works_for`, `current_employer`, `based_in`, `current_city`, `home_city`); the set is
run without it, so that the default is what is measured, and the setting is checked by a test
(`attribute_aliases_are_a_setting`), not by a re-run of the set.

### The trade-off: the threshold

`match_threshold` is the score a rule must reach for a new name to join an existing entity (the
rules and their scores are in [the guide](guide-agent-memory.md#how-deduplication-works-exact-rules-and-thresholds)).
Each step down lets one more kind of difference join, and a lower threshold can only join more:

| `match_threshold` | rules that join | missed duplicates | false merges |
|---|---|---|---|
| above 1.0 (`DEDUP_MATCH=1.5`) | the exact alias only (the 0.5 rule; the same-name rule stays) | 360 of 560 = 64.3 % | 0 of 360 = 0.0 % |
| 1.0 | equal after folding case, marks, spacing, punctuation | 320 of 560 = 57.1 % | 0 of 360 = 0.0 % |
| 0.96 | + title, company form, "Family, Given" | 200 of 560 = 35.7 % | 0 of 360 = 0.0 % |
| 0.92 | + nickname | 160 of 560 = 28.6 % | 0 of 360 = 0.0 % |
| 0.89 | + initial | 120 of 560 = 21.4 % | 0 of 360 = 0.0 % |
| **0.85 (default)** | (the swap rule scores 0.80 since 0.6.1 and is no longer in this row) | **83 of 560 = 14.8 %** | **0 of 360 = 0.0 %** |

(Every row was run with `DEDUP_MATCH=<threshold> tools/bench/dedup/run.sh`; the first row is the 0.5
matching plus the same-name rule, which removes the 40 false merges alone.) What the table does not show is what each
step risks, because the set has no pair that tempts it: **an initial or a nickname joins two
people when only one of them is in memory** (`J. Smith` is `John Smith` until a `Jane Smith` is
written; from then on the name is ambiguous and a new entity is made, never a guess), and a title
or a company form joins `Dr. Maria Lopez` with a `Maria Lopez` who is another person. The guards
are: a name joins only when **exactly one** entity matches; at most one word of a name may differ
by a rule below the first; a one-word name is not matched by the lower rules; a generational suffix
(`Jr`, `Sr`, `III`) is a word of the name, so it never joins; names one letter apart (`Mario` and `Maria`) and companies
sharing a first word never join (as long as the threshold is a real one: a `match_threshold` of 0, which the server
accepts, is reached by a score of 0, "no rule matched", and then any name joins the tenant's only entity). A deployment that would rather keep two entities and join them
with `memory_add_alias` sets 1.0, or above, and loses the matches in the table.

The 0 % holds for this set only. In a labelled set with transposed real names (`Elisa` and `Elias`, `Brian` and `Brain`) the 0.6.0 swap rule joined 13 of 43 different pairs at the default; since 0.6.1 the swap rule scores 0.80 and joins only below the default threshold. Known open: an apposition (`Cleo Park, the engineer` and `Cleo Park, the pianist`) is not a qualifier. The titles Mr and Mrs, Ms, Miss are told apart since 0.6.4 (`Mr. John Smith` and `Mrs. John Smith` are two entities).

The same-name rule is separate from the threshold: `Ada Fox (the pianist, not the engineer)` after
`Ada Fox (the engineer)`, or a different `date_of_birth`, makes a second entity of the same name; a
call that carries neither goes to the first one. That removes the 40 false merges of the set; the cost is that a person
described in two different ways by two writers (`(the engineer)` and `(the developer)`) becomes two
entities, to be joined with `memory_add_alias`.

## Reading the table (before)

This section describes the checkout before the 0.6 matching rules, not the current behaviour.


* **Folding of case, spacing and punctuation works** for names (40 of 40), attributes (40 of 40)
  and values (40 of 40), and exact repeats are always reinforced.
* **The built-in attribute table works for the names it lists** (`works_at`, `company`, `workplace`
  fold to `employer`; `lives_in`, `city`, `residence` to `location`) and for nothing else: `employed_by`,
  `works_for`, `based_in` and `current_city` open a second attribute (40 of 40 missed). The table is
  fixed in the code (`canonical_attr`, eight names); a deployment could not add synonyms to it then (now `memory_matching.attribute_aliases` does)
  (`POST /v1/memory/attributes` sets the cardinality of an attribute, not its names). An agent that
  writes facts should keep to one name per attribute.
* **Names are matched exactly after folding.** Diacritics, family-name-first order, an initial, a
  nickname, a title and a company suffix each create a second entity (40 of 40 missed in each
  category). `Memory::add_alias` of the library, and `POST /v1/admin/memory/aliases` (`memory_add_alias`) of the server,
  join two names deliberately, and the entities named in `entities` of a call are resolved the same way. The merge in the other direction is deliberate too: two people with the
  same full name are one entity (40 of 40 false merges), because the name is the key.
* **Names one letter apart are never merged** at any threshold above 0 (no false merge among 40 + 40 + 40 + 40 + 40 pairs of
  similar but different names and companies). The price is the missed duplicates above: with an
  exact key, precision costs recall, and there is no setting that trades them.
* **A value in another notation replaces the old one** (`Supersede`, 40 of 40): `30 seconds` and `30s`
  are two values, so the history holds both and the newer is current. The fact is not lost; it is
  stored twice in the history, which is what "missed duplicate" counts here.
* **Updates are never mistaken for repeats** (80 of 80 `Supersede`), including values that differ
  by one digit (`60 seconds`, `600 seconds`).

## Thresholds, and what can be configured

| decision | rule | threshold | configurable |
|---|---|---|---|
| same entity at write time | the name's alias, else the one entity whose name matches by the rules above | `match_threshold`, default 0.85 | `memory_matching.match_threshold`; `add_alias` through `POST /v1/admin/memory/aliases` (admin) and the library |
| two entities of one name | a qualifier after the name in the text, or an identity attribute value that differs | none | `memory_matching.identity_attrs` |
| same attribute at write time | the folded name, after the built-in table of 8 names and the configured aliases | none | `memory_matching.attribute_aliases` |
| same value at write time | `normalize(value)` equal | none | no |
| near-duplicate items in a recall pack | cosine of the embeddings above `dedupe_cos` | 0.97 | `memory_matching.dedupe_cos` (and the library's `Config::dedupe_cos`) |

The value rule is the part of the missed duplicates that matching does not touch
(`30 seconds` and `30s` stay two values, `Supersede` in the history). `dedupe_cos` acts when a pack
is built, not when a fact is written, so it cannot merge or lose a stored fact (what a pack leaves out as a near-duplicate is counted in the recall answer as `deduped`, and texts that differ in a number, a date or an identifier are never dropped for each other); it is not
measured here (a labelled set for it needs paraphrased episodes and an embedder).

## To rerun

The set and the programs are in the repository; the output of the runs above is not.

```sh
tools/bench/dedup/run.sh                # builds the harness, runs the 920 pairs, prints the table
REGEN=1 tools/bench/dedup/run.sh        # also rebuilds bench/dedup/pairs.json first
DEDUP_MATCH=0.96 tools/bench/dedup/run.sh   # another match_threshold (the 0.5 matching: above 1.0)
```

`open/crates/oliviadb-memory/examples/dedup_bench.rs` writes the decisions, `tools/bench/dedup/score.py` scores them.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, write 30 pairs of our own customers' names and attribute
    names in the format of bench/dedup/pairs.json, add them to a copy of the file, run
    tools/bench/dedup/run.sh on it, and show me which of them are missed duplicates or false merges.
    ```
