<!-- SPDX-License-Identifier: Apache-2.0 -->
# Public long-term memory benchmarks: retrieval against labelled evidence

**In short.** These are the lab notes behind the published numbers: every run, including
the ones that went against OliviaDB, and what was changed after each.

**Raw records.** `bench/published/` holds those of the PostgreSQL, DL/I and protocol comparisons.
The runs of memory recall (first part), the block-size comparison and the profiles have no raw file
in the repository: their tables rest on this page and the named commands.

**Which builds.** Each section names its date. None was measured on 0.7.0 and none was repeated
on it. By date: up to 2026-12-03, builds before 0.1.0; 2026-12-05, builds between 0.1.3 and
0.2.0; 2026-12-08, the build that became 0.3.0; 2026-12-12 and 2026-12-13, builds between 0.4.0
and 0.5.0; 2026-12-14, builds about 0.5.0; 2026-12-17, builds between 0.5.5 and 0.6.0. A section
that names its release or commit is of that one.

* **0.6.0 benchmark series (2026-12-17):** [tree workloads against PostgreSQL's four tree patterns](benchmarks-trees.md),
  [write-time deduplication of agent memory on a labelled set](benchmarks-dedup.md) and [LongMemEval-V2:
  what can be run here, and what was](benchmarks-longmemeval-v2.md). Where each of the benchmark issues of the series
  stands is in [the status table](#status-of-the-benchmark-issues-of-060) below.
* **Latest numbers (2026-12-08):** [final measurements](#final-measurements-of-2026-12-08-protocols-dli-and-postgresql): native protocol and MCP first, every other protocol, DL/I against the adapter, native and HTTP against PostgreSQL, with the losses. The older sections below are the history of how each number moved.
* **Agent memory recall** (LoCoMo, LongMemEval-S): with short turns (LoCoMo) OliviaDB's
  recall equals hybrid retrieval at every budget (0.70 of the evidence at 1,000 tokens, 0.87
  at 4,000). With long rounds (LongMemEval) its full-text context is far below the baselines
  at small budgets; its wide "any form" coverage is pointers an agent must expand, not
  evidence. Recall takes 0.7 ms at the median.
* **Against PostgreSQL**: the summary with its chart is [OliviaDB against
  PostgreSQL](performance.md): a customer's whole dossier twice as fast, payments 1.4 times,
  pages, ranges and lookups level. The runs that led there are in the second part below.
* **To rerun**: `cargo run --release -p oliviadb-models --example memory_bench -- locomo`
  (the memory benchmarks) and `bench/run.sh` (both databases in containers, about an hour).

This page has four parts: recall quality on public memory benchmarks (first),
[OliviaDB and PostgreSQL: the same workloads in two containers](#oliviadb-and-postgresql-the-same-workloads-in-two-containers)
(second; it opens with how to read its tables), and
[DL/I calls on every call path, checked against PostgreSQL](#dli-calls-on-every-call-path-checked-against-postgresql)
(third), and [DL/I programs and a DL/I-to-JDBC adapter on PostgreSQL](#dli-programs-and-a-dli-to-jdbc-adapter-on-postgresql)
(fourth).

`cargo run --release -p oliviadb-models --example memory_bench -- locomo|lme`
(datasets in `~/.cache/oliviadb-eval`: `locomo10.json` from snap-research/locomo,
`longmemeval_s.json` = xiaowu0162/longmemeval-cleaned `longmemeval_s_cleaned.json`, MIT).

## Status of the benchmark issues of 0.6.0

Numbers on these pages are measured ones, with their conditions on the page that gives them; nothing is
estimated. The comparison page has no numbers. Timing runs started only with the host's one-minute load
average below 12 and record it.

| issue | what | state |
|---|---|---|
| [#185](https://github.com/OliviaDB/oliviadb/issues/185) | DL/I server against a DL/I-to-JDBC adapter on PostgreSQL | published before this series: [DL/I programs through the server, 100 M segments](performance.md#dli-programs-through-the-server-100-m-segments) and [in their own process](performance.md#dli-programs-in-their-own-process-against-a-dli-to-jdbc-adapter-on-postgresql) (summary), with every round, the losses and the load in the second and third parts of this page. Not repeated here |
| [#194](https://github.com/OliviaDB/oliviadb/issues/194) | LongMemEval-V2 | [not run to an accuracy](benchmarks-longmemeval-v2.md): the benchmark needs a reader model, a judge and screenshots that are not available here; the ingest, latency and answer-phrase presence on the small tier are measured |
| [#209](https://github.com/OliviaDB/oliviadb/issues/209) | write-time deduplication | [measured on a published labelled set of 920 pairs](benchmarks-dedup.md) |
| [#211](https://github.com/OliviaDB/oliviadb/issues/211) | SQL, embedded, agent memory and page comparisons | not done in this series: (1) OliviaDB's SQL projection is measured by `bench/protocols` ("Every protocol of one server", 2026-12-08), but the same statements against PostgreSQL over its own protocol are not (the extension of the harness to PostgreSQL targets is not finished); (2) embedded mode against SQLite needs the same program on both sides in one language, which is not written; (3) agent memory against a pgvector store needs the pgvector image and a shared embedding set, not available here; (4) the throughput of the SQL and MCP page after 0.5.0 is the protocol harness again |
| [#245](https://github.com/OliviaDB/oliviadb/issues/245) | tree workloads against PostgreSQL patterns | [measured](benchmarks-trees.md) |

## Method

* What is measured: whether the context OliviaDB RECALL assembles within a token budget
  contains the labelled evidence (LoCoMo: evidence dialogue turns; LongMemEval: answer
  sessions). **No answers are generated and no answer accuracy is claimed**: that needs a
  language model to answer and to judge, which OliviaDB does not run.
* Ingestion: every LoCoMo turn (`speaker: text`, plus the caption of a shared photo) and
  every LongMemEval user–assistant round is one episode, with its session time; no
  entities or facts are declared (plain conversational memory), session durability class.
* Query: the question text; for LongMemEval `valid_at` = the question date.
* Budgets 1000, 2000, 4000 tokens (approximate tokenizer, 4 characters per token), the
  same for every system. Baselines over the same turns/rounds fill the budget with full
  texts in rank order: BM25 (OliviaDB's implementation), vector (MiniLM, cosine), hybrid
  (reciprocal rank fusion of the two, k = 60).
* OliviaDB items count "in any form" (an episode may enter as its first sentence when the
  budget is tight) and "full text" separately.
* Embedder: sentence-transformers/all-MiniLM-L6-v2 for OliviaDB and the vector baselines. (The tables up to the
  development rounds were run with MiniLM, the default then; the default is bge-small-en-v1.5 since
  2026-12-01, see the end of this file.)
* Excluded by the benchmarks' own definitions: LoCoMo category 5 (adversarial,
  unanswerable), LongMemEval abstention questions (no evidence).
* All settings were fixed before the first run and not changed after seeing results;
  nothing was tuned on these sets.

## LoCoMo (10 conversations, 5882 turns, 1536 questions of categories 1–4)

Evidence recall (share of evidence turns in the context) / all evidence present:

| system | 1000 tokens | 2000 tokens | 4000 tokens |
|---|---|---|---|
| OliviaDB RECALL, any form | 0.701 / 0.637 | 0.798 / 0.732 | 0.866 / 0.804 |
| OliviaDB RECALL, full text | 0.570 / 0.514 | 0.733 / 0.666 | 0.845 / 0.780 |
| BM25 | 0.670 / 0.608 | 0.731 / 0.665 | 0.782 / 0.714 |
| vector | 0.585 / 0.525 | 0.687 / 0.618 | 0.792 / 0.727 |
| hybrid RRF | 0.706 / 0.641 | 0.799 / 0.732 | 0.864 / 0.802 |

OliviaDB RECALL latency p50 0.7 ms, p99 2.1 ms per call (~600 turns per conversation).

## LongMemEval-S (470 questions with evidence, 116 715 rounds, ~53 sessions each)

recall_any (some answer session in the context) / recall_all (every answer session):

| system | 1000 tokens | 2000 tokens | 4000 tokens |
|---|---|---|---|
| OliviaDB RECALL, any form | 0.955 / 0.887 | 0.962 / 0.904 | 0.962 / 0.906 |
| OliviaDB RECALL, full text | 0.032 / 0.032 | 0.168 / 0.089 | 0.626 / 0.298 |
| BM25 | 0.881 / 0.411 | 0.926 / 0.653 | 0.966 / 0.809 |
| vector | 0.896 / 0.404 | 0.947 / 0.651 | 0.972 / 0.802 |
| hybrid RRF | 0.917 / 0.436 | 0.955 / 0.691 | 0.968 / 0.843 |

OliviaDB RECALL latency p50 0.7 ms, p99 1.3 ms per call (~250 rounds per question). The run
took 78 minutes, most of it embedding the rounds.

## Reading the numbers

* **"Any form" flatters OliviaDB on LongMemEval.** Rounds there are long (assistant answers),
  so within a budget OliviaDB includes most rounds as their first sentence. An answer session
  then counts as "in the context" even when its first sentence does not carry the
  evidence. That is a pointer the agent can expand (`memory_expand`), not evidence in a
  single-shot context. The comparable metric is "full text", and there OliviaDB is far below
  the baselines at 1000–2000 tokens.
* **On LoCoMo**, where turns are short, OliviaDB in any form equals hybrid RRF (0.701 vs 0.706
  at 1000 tokens, 0.866 vs 0.864 at 4000), and full text trails it at small budgets.
* **Conclusion, by the design's own test** ("if levels of detail bring no gain over plain
  hybrid retrieval at the same budget, they are not needed"): as built, with first-sentence
  summaries, level of detail does not beat plain hybrid retrieval for one-shot context.
  It gives wide coverage of pointers for agents that navigate. Next steps:
  * summaries that carry query-relevant content (extractive by relevance, not position);
  * a switch to plain ranked full text when expansion is not available;
  * any change judged first on data other than these test sets (e.g. LongMemEval-M or a
    held-out split), to keep the test sets untouched.

## Recall quality: selection protocol (fixed before any development run)

Candidates (`SummaryMode`): `first` (first sentence; the version measured above),
`query` (the sentence sharing most terms with the query), `full` (whole episodes only,
ranked), `hybrid` (whole episodes while 40 % of the budget would remain, then
query-relevant sentences).

* Development set: the first 30 non-abstention questions of LongMemEval-M
  (`longmemeval_m_cleaned.json` in file order; ids 7161e7e2, c4f10528, 89527b6b, e9327a54,
  4c36ccef, 6ae235be, 7e00a6cb, 1903aded, ceb54acb, f523d9fe, 0e5e2d1a, fea54f57, cc539528,
  dc439ea3, 18dcd5a5, 488d3006, 58470ed2, 8cf51dda, 1d4da289, 8464fc84, 8aef76bc, 71a3fd6b,
  2bf43736, 70b3e69b, 8752c811, 3249768e, 1b9b7252, 1568498a, 6222b6eb, e8a79c70), with
  their ~500-session haystacks. LongMemEval-M asks the same questions as S, so S is also
  reported without these 30 ids (440 questions): that number has no selection in it.
* Criterion: OliviaDB "evidence-bearing" recall_all (an answer session counts when its round
  is in full text, or the sentence shown comes from a message labelled `has_answer`),
  averaged over the 1000/2000/4000-token budgets. On a tie (within 0.01) the simpler mode
  wins: full, first, query, hybrid.
* The chosen mode becomes the default and is run once on LoCoMo and LongMemEval-S with
  this harness. No further changes after that run.

### Development results (LongMemEval-M, 30 questions) and the choice

OliviaDB evidence-bearing recall_all at 1000 / 2000 / 4000 tokens, and the protocol's average:

| mode | 1000 | 2000 | 4000 | average |
|---|---:|---:|---:|---:|
| first | 0.400 | 0.700 | 0.867 | 0.656 |
| query | 0.800 | 0.933 | 0.933 | 0.889 |
| full | 1.000 | 1.000 | 1.000 | **1.000** |
| hybrid | 0.967 | 1.000 | 1.000 | 0.989 |

`full` (whole episodes only, ranked) is chosen and is now the default. A caveat about the
development set: these 30 questions (the first in file order) are easy. The plain
baselines also reach 1.000 on them, so the set separates the modes, but it says little
about absolute quality.

### Final numbers with the chosen mode (one run each, 2026-11-30)

LoCoMo, 1536 questions, evidence recall / all evidence (OliviaDB items are whole episodes now,
so its three OliviaDB rows coincide):

| system | 1000 tokens | 2000 tokens | 4000 tokens |
|---|---|---|---|
| OliviaDB RECALL (`full`) | 0.646 / 0.587 | 0.768 / 0.704 | 0.856 / 0.793 |
| BM25 | 0.670 / 0.608 | 0.731 / 0.665 | 0.782 / 0.714 |
| vector | 0.585 / 0.525 | 0.687 / 0.618 | 0.792 / 0.727 |
| hybrid RRF | 0.706 / 0.641 | 0.799 / 0.732 | 0.864 / 0.802 |

LongMemEval-S without the 30 development ids (440 questions, no selection involved),
recall_any / recall_all:

| system | 1000 tokens | 2000 tokens | 4000 tokens |
|---|---|---|---|
| OliviaDB RECALL (`full`) | 0.870 / 0.366 | 0.911 / 0.609 | 0.927 / 0.750 |
| BM25 | 0.873 / 0.370 | 0.920 / 0.630 | 0.964 / 0.795 |
| vector | 0.889 / 0.364 | 0.943 / 0.627 | 0.970 / 0.789 |
| hybrid RRF | 0.911 / 0.398 | 0.952 / 0.670 | 0.966 / 0.832 |

All 470: OliviaDB 0.879 / 0.406, 0.917 / 0.634, 0.932 / 0.766 (hybrid 0.917 / 0.436,
0.955 / 0.691, 0.968 / 0.843). RECALL p50 0.3–0.6 ms.

Reading:
* **What improved.** Compared with the first measurement, whole-episode ranking removes
  the context that only looked complete (pointers counted as evidence). OliviaDB's full-text
  recall_all at 1000 tokens went from 0.032 to 0.406 on LongMemEval-S and from 0.570 to
  0.646 evidence recall on LoCoMo.
* **Where OliviaDB stands.** Its ranking is still slightly below the plain hybrid baseline on
  both sets (−0.03 to −0.08). So OliviaDB's own channel mix and scoring (recency, trust,
  utility, the structural channel unused here) cost a little on pure conversational
  retrieval with no entities or facts declared. What the hybrid baseline does is
  available to OliviaDB as a configuration, so this is a weighting question, not a missing
  capability.
* **Next step.** Making the default fusion match the hybrid baseline when no structure is
  present is the next step. It will be judged on development data only, as above.

## Recall quality: development set, second round (2026-11-30)

Judged on development data only: LoCoMo conversations 0, 1, 2 (383 questions with evidence;
split fixed in docs/e2e-eval.md before any result) and LongMemEval-M development questions.
`OLIVIADB_VARIANT=<spec> memory_bench locomo 3` / `memory_bench lmdev N`; spec = `oliviadb` plus options
(`bge-small`, `granite-base`, `harrier`, `ce6`, `cegte`, `topN`, `replace`, `old`, `nodedupe`).

* **LongMemEval-M development questions cannot separate anything.** The first 10 of the 30
  (embedding all 63 149 distinct rounds of the 30 haystacks on CPU was not affordable for the
  comparison of models) give recall_any = recall_all = 1.000 at 1000, 2000 and 4000 tokens for OliviaDB
  (with and without the new ranking) and for BM25, vector and hybrid. They are the easy
  questions of the file's head; no change below was selected on them, and none can be shown to
  regress on them. Differences below are LoCoMo development only.
* **Plain-hybrid ranking when no structure is present** (`Config::plain_hybrid`, default on: no
  entity in the query, no claim among the candidates, no thread; score = fused BM25 + vector rank
  only): all-evidence 0.627 / 0.744 / 0.851 at 1000 / 2000 / 4000 tokens, identical to the
  old score (age decay, trust, confidence) to three decimals. The ranking was never the gap; the
  remaining gap to the plain baselines in the tables above is the `YYYY-MM-DD user: ` head OliviaDB
  adds to every item and counts in its budget (about 5 tokens an item; the retrieval baselines
  of `memory_bench` are not charged for it, the baselines of the end-to-end export are).
* **Embedder and reranker** (all-evidence recall, LoCoMo development, same OliviaDB configuration;
  MiniLM without reranker = 0.627 / 0.744 / 0.851, mean 0.741):

| configuration | 1000 | 2000 | 4000 | mean |
|---|---:|---:|---:|---:|
| bge-small + ce6, top 100 | 0.757 | 0.815 | 0.849 | 0.807 |
| **bge-small + ce6, top 80** | 0.755 | 0.815 | 0.851 | 0.807 |
| bge-small + gte-reranker-modernbert, top 40 | 0.757 | 0.796 | 0.851 | 0.801 |
| bge-small + ce6, cross-encoder order alone, top 40 | 0.744 | 0.791 | 0.849 | 0.795 |
| bge-small + ce6, top 40 (fused) | 0.736 | 0.794 | 0.851 | 0.794 |
| Harrier-0.6B | 0.692 | 0.791 | 0.875 | 0.786 |
| granite-base + ce6, top 40 | 0.708 | 0.778 | 0.867 | 0.784 |
| bge-small + ce6, top 20 / gte reranker top 20 / top 10 | 0.684 / 0.689 / 0.676 | 0.783 | 0.851 | 0.773 / 0.774 / 0.770 |
| bge-small (no reranker; near-duplicate removal off gives the same) | 0.676 | 0.783 | 0.851 | 0.770 |
| gte-reranker-modernbert alone (MiniLM) | 0.702 | 0.752 | 0.851 | 0.768 |
| granite-base | 0.674 | 0.760 | 0.867 | 0.767 |
| bge-base | 0.671 | 0.762 | 0.859 | 0.764 |
| ms-marco-MiniLM-L6 alone (MiniLM) | 0.687 | 0.749 | 0.851 | 0.762 |
| granite-small (+ ce6) | 0.645 (0.679) | 0.736 (0.739) | 0.828 | 0.736 (0.749) |

Reading: on short conversational turns the newest and largest embedders did not win. bge-small
(2023, 33M) is the best embedder (+0.05 at 1000 tokens over MiniLM); Granite R2 base ties it at 4000
tokens, Harrier-0.6B (14x slower, verified against transformers) is best only at 4000. A reranker
adds up to +0.08 at 1000 tokens and only when it sees a deep list (40 candidates: +0.06,
80: +0.08, 100: no more); the 149M ModernBERT reranker is not better than the 22.7M MiniLM one
at the same depth once depth is the limit, and costs 4.6x per pair (66 vs 14 ms), so it is not
the default. Candidate for the default: `bge-small + ce6, top 80`. Per query that is 80 pairs at
about 14 ms = about 1.1 s of CPU when the reranker is on.

**Decision (2026-12-01).** The default embedder is bge-small-en-v1.5 (MIT). After the partial
test-set run the owner turned the ms-marco-MiniLM-L6 cross-encoder over the best 80 candidates
(`Config::rerank_top` default 80) on by default, at about 1.1 s of CPU per recall. In the
benchmark examples `oliviadb` now means this default (bge-small with the reranker), `oliviadb+norerank`
the default without the reranker, and `oliviadb+old` the default before (MiniLM, no plain-hybrid
ranking, no reranker). Results recorded before this change call the configuration without the
reranker `oliviadb` and the one with it `oliviadb+ce6` (the same as today's `oliviadb`).

**Test sets, end to end (2026-12-01, docs/e2e-eval.md "Test sets").** LLM-judged accuracy with Claude
Haiku as answerer and judge (not GPT-4o), on a seeded random sample of each test split judged before
the usage limit stopped the run: LoCoMo conversations 3-9, at 1000 / 2000 tokens, OliviaDB default 0.692 /
0.759, OliviaDB + reranker 0.741 / 0.782, hybrid 0.665 / 0.742, full conversation 0.833; LongMemEval-S
held-out at 1000 / 2000 / 4000 tokens, OliviaDB default 0.326 / 0.494 / 0.623, OliviaDB + reranker 0.345 / 0.542
/ 0.671, hybrid 0.358 / 0.523 / 0.658. Sample sizes, intervals and paired differences are in that file.

## Time in questions: a synthetic development set (2026-12-01)

The LongMemEval-S temporal-reasoning gap (docs/e2e-eval.md) has no development questions:
the 30 LongMemEval-S questions outside the held-out 440 are all single-session-assistant, and
LoCoMo's development temporal questions are already answered by OliviaDB's context (evidence in the
context 0.967 / 0.989 / 0.989). Recall changes for time were therefore chosen on a **synthetic
development set**, written by a generator in this repository
(`open/crates/oliviadb-models/examples/temporal_gen`, seed 20261201, 12 users, 203 questions).
**It is synthetic and only selects candidates; its numbers are not benchmark results.** Each user
has 36-47 dated sessions with an assistant (everyday filler rounds) in which they mention dated
events relative to the session date ("yesterday", "last Tuesday", "two weeks ago", "on the 14th",
"two weeks after the move"), several per session, with events of the same kind on nearby dates as
distractors; questions are asked days to weeks after the last session and name events by
paraphrase, not by the words of the mention. Types: `order` (which first), `interval` (days
between), `ago` (which one about N weeks ago), `count` (how many in a named month), `when` (the
date), `after` (the first of a kind after a milestone). Measured: all evidence sessions in the
context (`cargo run --release -p oliviadb-models --example temporal_bench`), the same budgets and
baselines as above.

The change (`Config::temporal`, on by default; `crate::temporal`): episodes are indexed by the
days they were written and the days they speak of; a question's time phrases ("about two weeks
ago", "in March 2023", "last month") give day windows whose episodes join the fusion as a channel;
a comparing question ("which happened first, A or B", "between A and B", "X first after Y") has
each event searched on its own, and "after Y" adds the days following the best match of Y.

| all evidence in the context (1000 / 2000 / 4000 tokens) | all 203 | count | after | interval | order | ago |
|---|---|---|---|---|---|---|
| OliviaDB without the change (reranker on) | 0.729 / 0.833 / 0.916 | 0.415 / 0.683 / 0.854 | 0.514 / 0.657 / 0.829 | 0.696 / 0.870 / 0.913 | 0.880 / 0.880 / 0.920 | 0.895 / 0.921 / 0.974 |
| OliviaDB with it (reranker on) | 0.892 / 0.931 / 0.975 | 0.829 / 0.902 / 0.976 | 0.714 / 0.800 / 0.914 | 0.870 / 0.913 / 0.957 | 0.960 / 0.960 / 1.000 | 0.974 / 1.000 / 1.000 |
| OliviaDB with it, no reranker | 0.877 / 0.956 / 0.980 | 0.732 / 0.976 / 0.976 | 0.743 / 0.914 / 0.943 | 0.826 / 0.826 / 0.957 | 0.960 / 0.960 / 1.000 | 1.000 / 1.000 / 1.000 |
| vector (bge-small) | 0.916 / 0.961 / 0.980 | 0.902 / 0.976 / 1.000 | 0.743 / 0.800 / 0.886 | 0.913 / 1.000 / 1.000 | 1.000 / 1.000 / 1.000 | 0.947 / 1.000 / 1.000 |
| hybrid RRF | 0.749 / 0.823 / 0.941 | 0.439 / 0.585 / 0.951 | 0.571 / 0.743 / 0.771 | 0.696 / 0.739 / 0.957 | 0.880 / 0.880 / 0.960 | 0.947 / 0.974 / 1.000 |

(`when` questions: 1.000 for every system.) No regression on the LoCoMo development
conversations: the 383 questions give the same numbers with and without the change (0.806 / 0.864
/ 0.894 evidence in the context). Whether it closes the LongMemEval-S gap is measured only in a
judged run, which the owner decides on; the held-out questions were not used. On this set plain
vector search still leads OliviaDB at 1000 tokens (BM25 brings in same-kind distractors); that is a
finding about the set, not yet a change.

# OliviaDB and PostgreSQL: the same workloads in two containers

## How to read this

Two databases run the same application workloads side by side, each in its own container
with the same limits, and a load generator on the host sends them requests over TLS. Each
workload is written the way an application would write it for that database (an SQL
statement for PostgreSQL, a call of OliviaDB's HTTP API), so what is compared is the work
one application operation costs on each side.

### The workloads

| workload | id | what PostgreSQL runs | what OliviaDB runs | 1 operation is |
|---|---|---|---|---|
| Read a customer with its accounts, the last 100 transactions of each, and its card | `dossier` | one SELECT: accounts and their newest 100 transactions (`LATERAL ... LIMIT 100`) `UNION ALL` the cards (`LIMIT 100`) | 1 HTTP GET: the customer with its subtree, at most 100 of each listing (`tree=true&each=100`) | one customer's dossier: 2 accounts, 200 transactions, 1 card |
| The same without the card, as separate requests (the dossier up to 2026-12-02) | `dossier-calls` | one SELECT: a join with a `LATERAL` subquery per account | 4 HTTP GETs: the customer, its accounts, each of its 2 accounts' newest 100 transactions | one customer's dossier without the card |
| Payment: insert a transaction and update the balance, in one transaction | `payment` | `BEGIN; UPDATE ... SET balance = balance - x; INSERT ...; COMMIT` | 1 POST `/v1/txn`: a relative update (`"add"`) and the insert, atomically | one committed payment |
| List customers, 50 per page | `page` | `SELECT ... WHERE id > $1 ORDER BY id LIMIT 50` (keyset paging) | 1 GET: the customer listing, `limit=50` after an id | one page of 50 customers |
| Find a customer by card number (unique index) | `lookup` | a SELECT joining through the unique index on the card number | 1 GET `/v1/lookup/card_by_pan` (a unique index) | one customer found |
| An account's transactions for one week (time range) | `range` | a SELECT through the index on (customer, account, posted date) | GETs of the account's transactions newest first, from after the week's end (`after`) through its first day (`to`, the leading key part), pages of 16 followed by `next` until the listing ends (before `to` existed: pages of 16 until one was older than the week's start; 100 in the results of 0ab022c and before) | one week of one account (about 8 transactions) |
| Increment a shared counter under contention | `counter` | `INSERT ... ON CONFLICT DO UPDATE SET n = n + 1` on one of 16 counters | 1 POST `/v1/state/update` with an `inc` operation on one of 16 counters | one committed increment |
| AI-agent memory: search the stored episodes for two words | `recall` | an emulation: a full-text match ranked by `ts_rank`, 10 rows | 1 POST `/v1/memory/recall`: a ranked context within 500 tokens | one search answered |
| AI-agent memory: store an episode with one fact | `remember` | an emulation: an episode row (with a generated `tsvector`) and a fact row, one transaction | 1 POST `/v1/memory/remember` | one episode stored |
| Change data capture: read the change stream, one consumer | `cdc` | logical decoding (a `test_decoding` slot), the changed rows counted | GET `/v1/changes`, 1000 changes per call | one change (a row on PostgreSQL, a node on OliviaDB) |

The two AI-agent memory workloads are not the same function on both sides: PostgreSQL's is
what an application would build with full-text search, while OliviaDB's RECALL also ranks by
recency and facts and assembles a context within a token budget. They show the cost, not an
equivalence. The exact statements are in `bench/postgres/schema.sql` and
`open/crates/oliviadb-bench/src/main.rs`.

### The numbers

| metric | unit | better | what it is |
|---|---|---|---|
| ops/s (16 clients) | operations per second | higher | throughput of a closed loop: 16 clients, each sending its next request as soon as the last one is answered, for 20 s |
| p50, p99, p99.9, max | milliseconds | lower | latency of one operation as the client sees it: half, 99 %, 99.9 % of the operations, and all of them, finished within this time |
| max rate, p99 ≤ 10 ms (or 50 ms) | operations per second | higher | the highest fixed request rate (an open loop, latency counted from when each request was due, so falling behind counts) at which 99 % of the operations still finished within 10 ms (50 ms); `–`: no rate tried held it |
| CPU % | percent of one CPU | lower for the same work | the container's average CPU during the closed loop; 400 % is all of its 4 CPUs |
| mem MiB | mebibytes | lower | the container's highest memory sample, page cache included |
| written MiB | mebibytes | lower for the same work | the container's block writes during the 20 s closed loop |
| host load | load average, 1 minute | lower is a quieter machine | the host's load right before that workload's runs; above about 10 the host was busy with other work and the numbers are less reliable |
| who is faster | ratio of throughputs | – | the higher ops/s divided by the lower, both averaged over the rounds; "about equal" below 5 %, which is within the noise between rounds |

### The setup

* **Machine**: one Apple M3 Max laptop (14 cores, macOS), Docker's Linux VM with 14 CPUs and
  7.7 GiB. The load generator runs on the host, outside both containers. The host also ran
  the owner's desktop applications and macOS's background services (file indexing,
  malware scans); their load before each workload is in the "host load" column.
* **Limits**: each container 4 CPUs and 2 GiB of memory (`bench/compose.yml`).
* **Durability on, on both**: PostgreSQL with `fsync`, `synchronous_commit` and
  `full_page_writes` on; OliviaDB acknowledges a write after its log is synced.
* **TLS on, on both**: each server's own certificate; one connection per client
  (PostgreSQL's protocol with prepared statements; HTTP/1.1 with keep-alive).
* **Data**: 10 000 customers, each with 2 accounts of 100 transactions and one card;
  20 000 agent-memory episodes. After a whole run PostgreSQL's database is 815 MB (most of it
  the transaction table, 488 MB, and the episodes, 313 MB with facts) and OliviaDB's store
  1.5 GB (the memory workloads' episodes, sessions and keys included); the customers,
  accounts and transactions the read workloads use are about 0.5 GB on PostgreSQL.
* **Cache, warm**: PostgreSQL's `shared_buffers` is 512 MB, OliviaDB's block cache 512 MB
  (`OLIVIADB_CACHE_MB`); in both containers the rest of the 2 GiB is the kernel's page cache.
  The read workloads' data fit in memory, and every workload runs after the data were loaded
  and after the workloads before it, so these are warm-cache numbers. Larger-than-memory
  (cold) runs are a planned measurement, not in these tables.
* **Run length**: 20 s per closed loop; the open-loop search tries up to 8 rates of 20 s
  each. Two full rounds: the first with PostgreSQL first in the order
  `dossier payment page lookup range counter recall remember`, the second with OliviaDB first
  and the workloads in the order `counter range lookup page payment dossier recall remember`
  (`ORDER=alt bench/run.sh`), so neither side always runs on a fresher or a fuller store
  (`recall` always runs before `remember`, which adds episodes).
* **Builds**: PostgreSQL 16.6 (the official image, tuned as in `bench/postgres/postgresql.conf`);
  OliviaDB the core image of main at 0ab022c (`oliviadb:bench-0ab022c`).

## Latest results: main 0ab022c, two rounds in a quiet window (2026-12-02)

Raw records: `bench/published/2026-12-02/window-3-round{1,2}.{env,jsonl,load.jsonl}`
(the `.load.jsonl` files hold the host's load average before each run; the harness now also
records `other_cpu_pct`, the summed CPU % of all processes outside the benchmark's containers,
and no process names). The tables below come from them: `bench/table.py --summary <rounds>` and
`bench/table.py <rounds> <load files>`.

### Who is faster

Throughput of each round (round 1 / round 2), and the winner on the mean of the two:

| workload | id | what PostgreSQL runs | what OliviaDB runs | PostgreSQL ops/s | OliviaDB ops/s | who is faster (throughput) | PostgreSQL p99 ms | OliviaDB p99 ms |
|---|---|---|---|---:|---:|---|---:|---:|
| Read a customer with its accounts and the last 100 transactions of each | `dossier` | one SELECT: join with a LATERAL subquery per account | 4 HTTP GETs: the customer, its accounts, each account's newest 100 transactions | 7,634 / 6,728 | 1,280 / 1,338 | PostgreSQL 5.5× faster | 5.35 / 6.71 | 47.49 / 47.30 |
| Payment: insert a transaction and update the balance, in one transaction | `payment` | BEGIN; UPDATE balance = balance - x; INSERT; COMMIT | 1 POST /v1/txn: a relative update ("add") and the insert | 6,797 / 6,711 | 7,505 / 9,546 | OliviaDB 1.3× faster | 3.59 / 3.68 | 5.56 / 2.96 |
| List customers, 50 per page | `page` | SELECT ... WHERE id > $1 ORDER BY id LIMIT 50 (keyset) | 1 GET: listing limit=50 after an id | 25,067 / 24,914 | 5,461 / 6,627 | PostgreSQL 4.1× faster | 1.41 / 1.35 | 41.15 / 36.57 |
| Find a customer by card number (unique index) | `lookup` | SELECT with a join through the unique index on the card number | 1 GET /v1/lookup/card_by_pan (unique index) | 29,161 / 28,304 | 21,031 / 20,569 | PostgreSQL 1.4× faster | 0.97 / 0.99 | 1.43 / 1.45 |
| An account's transactions for one week (time range) | `range` | SELECT through the index on (customer, account, posted date) | GET listing pages of 100, newest first from the week's end, until older than its start | 27,872 / 25,481 | 5,094 / 4,174 | PostgreSQL 5.8× faster | 1.08 / 1.16 | 39.94 / 35.31 |
| Increment a shared counter under contention (16 counters) | `counter` | INSERT ... ON CONFLICT DO UPDATE SET n = n + 1 | 1 POST /v1/state/update with an "inc" operation | 18,065 / 17,519 | 12,113 / 11,890 | PostgreSQL 1.5× faster | 2.15 / 2.24 | 2.50 / 2.23 |
| AI-agent memory: search the stored episodes for two words | `recall` | an emulation: full-text match ranked by ts_rank, 10 rows | 1 POST /v1/memory/recall (ranked context within 500 tokens) | 2,111 / 2,070 | 2,724 / 2,614 | OliviaDB 1.3× faster | 65.63 / 67.96 | 63.23 / 61.86 |
| AI-agent memory: store an episode with one fact | `remember` | an emulation: insert an episode row (generated tsvector) and a fact row, one transaction | 1 POST /v1/memory/remember | 6,937 / 6,509 | 6,813 / 6,857 | about equal (within 5 %) | 3.60 / 3.77 | 7.38 / 6.82 |
| Change data capture: read the change stream (1 consumer) (changes/s) | `cdc` | logical decoding (test_decoding slot), changes counted | GET /v1/changes, 1000 changes per call | 24,568 / 25,127 | 64,243 / 56,643 | OliviaDB 2.4× faster | – | – |

### Every measurement

| workload | id | database | round | ops/s (16 clients) | p50 ms | p99 ms | p99.9 ms | max ms | CPU % | mem MiB | written MiB | max rate, p99 ≤ 10 ms | p99 ≤ 50 ms | host load |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Read a customer with its accounts and the last 100 transactions of each | `dossier` | PostgreSQL | 1 | 7,634 | 1.83 | 5.35 | 8.71 | 12.5 | 227 | 529 | 95.4 | 4,294 | 6,441 | 9.13 |
| Read a customer with its accounts and the last 100 transactions of each | `dossier` | PostgreSQL | 2 | 6,728 | 2.02 | 6.71 | 10.29 | 19.5 | 257 | 696 | 0.0 | 3,784 | 5,677 | 11.60 |
| Read a customer with its accounts and the last 100 transactions of each | `dossier` | OliviaDB | 1 | 1,280 | 8.21 | 47.49 | 53.34 | 62.8 | 361 | 582 | 0.0 | 720 | 1,080 | 11.16 |
| Read a customer with its accounts and the last 100 transactions of each | `dossier` | OliviaDB | 2 | 1,338 | 8.08 | 47.30 | 55.99 | 102.0 | 364 | 1,102 | 0.0 | 502 | 1,129 | 8.63 |
| Payment: insert a transaction and update the balance, in one transaction | `payment` | PostgreSQL | 1 | 6,797 | 2.31 | 3.59 | 6.85 | 21.2 | 132 | 564 | 639.0 | 5,735 | 5,735 | 12.58 |
| Payment: insert a transaction and update the balance, in one transaction | `payment` | PostgreSQL | 2 | 6,711 | 2.34 | 3.68 | 7.78 | 21.9 | 136 | 621 | 715.3 | 3,775 | 5,662 | 7.87 |
| Payment: insert a transaction and update the balance, in one transaction | `payment` | OliviaDB | 1 | 7,505 | 1.82 | 5.56 | 19.31 | 120.8 | 188 | 687 | 324.2 | 4,222 | 4,222 | 10.59 |
| Payment: insert a transaction and update the balance, in one transaction | `payment` | OliviaDB | 2 | 9,546 | 1.63 | 2.96 | 9.03 | 57.6 | 230 | 1,081 | 581.7 | 3,580 | 8,055 | 11.05 |
| List customers, 50 per page | `page` | PostgreSQL | 1 | 25,067 | 0.61 | 1.41 | 3.61 | 15.5 | 177 | 608 | 0.0 | 21,151 | 21,151 | 8.08 |
| List customers, 50 per page | `page` | PostgreSQL | 2 | 24,914 | 0.61 | 1.35 | 2.71 | 11.2 | 178 | 593 | 9.5 | 21,021 | 21,021 | 11.63 |
| List customers, 50 per page | `page` | OliviaDB | 1 | 5,461 | 1.67 | 41.15 | 49.57 | 53.8 | 362 | 879 | 0.0 | 4,608 | 4,608 | 13.35 |
| List customers, 50 per page | `page` | OliviaDB | 2 | 6,627 | 1.45 | 36.57 | 40.64 | 45.9 | 363 | 896 | 0.0 | 5,592 | 5,592 | 8.50 |
| Find a customer by card number (unique index) | `lookup` | PostgreSQL | 1 | 29,161 | 0.53 | 0.97 | 1.56 | 18.3 | 126 | 612 | 0.0 | 24,605 | 24,605 | 8.06 |
| Find a customer by card number (unique index) | `lookup` | PostgreSQL | 2 | 28,304 | 0.55 | 0.99 | 1.65 | 12.3 | 130 | 594 | 0.0 | 10,614 | 10,614 | 10.99 |
| Find a customer by card number (unique index) | `lookup` | OliviaDB | 1 | 21,031 | 0.73 | 1.43 | 2.33 | 48.9 | 255 | 883 | 0.0 | 11,830 | 17,745 | 8.48 |
| Find a customer by card number (unique index) | `lookup` | OliviaDB | 2 | 20,569 | 0.74 | 1.45 | 2.05 | 57.5 | 232 | 884 | 0.0 | 7,713 | 17,355 | 8.85 |
| An account's transactions for one week (time range) | `range` | PostgreSQL | 1 | 27,872 | 0.55 | 1.08 | 1.86 | 14.2 | 149 | 626 | 66.8 | 23,517 | 23,517 | 10.75 |
| An account's transactions for one week (time range) | `range` | PostgreSQL | 2 | 25,481 | 0.60 | 1.16 | 2.13 | 18.0 | 150 | 600 | 0.0 | 21,499 | 21,499 | 10.37 |
| An account's transactions for one week (time range) | `range` | OliviaDB | 1 | 5,094 | 1.91 | 39.94 | 46.02 | 52.0 | 365 | 885 | 0.0 | 4,298 | 4,298 | 11.48 |
| An account's transactions for one week (time range) | `range` | OliviaDB | 2 | 4,174 | 2.45 | 35.31 | 41.41 | 46.1 | 366 | 882 | 0.0 | 3,522 | 3,522 | 11.19 |
| Increment a shared counter under contention (16 counters) | `counter` | PostgreSQL | 1 | 18,065 | 0.80 | 2.15 | 3.66 | 18.4 | 155 | 610 | 867.8 | 10,161 | 15,242 | 7.10 |
| Increment a shared counter under contention (16 counters) | `counter` | PostgreSQL | 2 | 17,519 | 0.83 | 2.24 | 3.68 | 19.3 | 153 | 582 | 820.2 | 9,854 | 14,782 | 9.95 |
| Increment a shared counter under contention (16 counters) | `counter` | OliviaDB | 1 | 12,113 | 1.31 | 2.50 | 6.61 | 55.4 | 170 | 896 | 457.8 | 3,028 | 3,028 | 8.93 |
| Increment a shared counter under contention (16 counters) | `counter` | OliviaDB | 2 | 11,890 | 1.34 | 2.23 | 6.10 | 55.8 | 173 | 740 | 343.3 | – | 10,032 | 11.22 |
| AI-agent memory: search the stored episodes for two words | `recall` | PostgreSQL | 1 | 2,111 | 3.07 | 65.63 | 69.65 | 74.4 | 359 | 611 | 0.0 | 1,781 | 1,781 | 6.19 |
| AI-agent memory: search the stored episodes for two words | `recall` | PostgreSQL | 2 | 2,070 | 3.22 | 67.96 | 73.31 | 78.3 | 360 | 680 | 0.0 | 1,747 | 1,747 | 13.68 |
| AI-agent memory: search the stored episodes for two words | `recall` | OliviaDB | 1 | 2,724 | 2.56 | 63.23 | 68.35 | 98.9 | 361 | 1,125 | 66.8 | 2,298 | 2,298 | 6.17 |
| AI-agent memory: search the stored episodes for two words | `recall` | OliviaDB | 2 | 2,614 | 2.71 | 61.86 | 67.03 | 71.9 | 363 | 1,162 | 66.8 | 2,206 | 2,206 | 12.54 |
| AI-agent memory: store an episode with one fact | `remember` | PostgreSQL | 1 | 6,937 | 2.26 | 3.60 | 8.01 | 40.6 | 141 | 634 | 762.9 | 3,902 | 5,853 | 4.01 |
| AI-agent memory: store an episode with one fact | `remember` | PostgreSQL | 2 | 6,509 | 2.41 | 3.77 | 8.91 | 36.3 | 144 | 698 | 762.9 | 3,661 | 5,492 | 9.10 |
| AI-agent memory: store an episode with one fact | `remember` | OliviaDB | 1 | 6,813 | 2.17 | 7.38 | 19.06 | 56.3 | 147 | 2,024 | 3,080.4 | – | – | 9.51 |
| AI-agent memory: store an episode with one fact | `remember` | OliviaDB | 2 | 6,857 | 2.20 | 6.82 | 13.41 | 57.4 | 147 | 1,916 | 3,147.1 | – | – | 8.81 |

Change data capture: read the change stream (1 consumer), PostgreSQL: 491,640 changes in 20.0 s = 24,568 changes/s (batches of 1000), CPU 89 %, host load 7.08

Change data capture: read the change stream (1 consumer), PostgreSQL: 503,880 changes in 20.1 s = 25,127 changes/s (batches of 1000), CPU 89 %, host load 8.18

Change data capture: read the change stream (1 consumer), OliviaDB: 1,285,000 changes in 20.0 s = 64,243 changes/s (batches of 1000), CPU 62 %, host load 6.19

Change data capture: read the change stream (1 consumer), OliviaDB: 1,133,000 changes in 20.0 s = 56,643 changes/s (batches of 1000), CPU 65 %, host load 10.40

### What the numbers say

* **OliviaDB is faster on writes and on its own workloads**: payment 1.3× (7 505 and 9 546
  against 6 797 and 6 711 per second, writing half to four fifths of PostgreSQL's
  bytes), the change stream 2.4×, and agent-memory search 1.3× (OliviaDB's RECALL against
  PostgreSQL's full-text emulation). Storing an episode is about equal in throughput, with
  OliviaDB's p99 about twice PostgreSQL's and no open-loop rate held p99 10 ms on OliviaDB.
* **PostgreSQL is faster on reads, by a lot**: the dossier 5.5×, an account's week of
  transactions 5.8×, a page of customers 4.1×, and the card lookup 1.4×. On the three big
  reads OliviaDB is at its 4 CPUs (CPU 361-366 %) while PostgreSQL uses 1.5-2.6 of its
  CPUs, so OliviaDB's reads cost several times more CPU per operation (the lookup: 2.3-2.6
  CPUs against 1.3). Its p99 on the three big
  reads is 35-47 ms against PostgreSQL's 1-7 ms: requests queue behind the busy CPUs.
* **Counters under contention**: PostgreSQL 1.5× (about 18 000 against 12 000 per second),
  equal p99; OliviaDB writes less than half the bytes (343-458 MiB against 820-868 MiB).
* **Memory**: OliviaDB's container sits near its 2 GiB limit after the memory workloads
  (page cache of its larger store); PostgreSQL's stays near 600-700 MiB.
* **The two rounds keep the same winner on every workload.** Most values agree within
  10 %; the widest spreads are OliviaDB's payment (7 505 and 9 546 per second) and range
  (5 094 and 4 174). The host load before the runs varied between 4 and 14.

Why the reads are slower, and what to do about it: the next section.

## Why reads are slower (profile of 2026-12-02)

The server of the results above (image `oliviadb:bench-0ab022c`), profiled in its container
under each read workload with 16 clients: `perf record -F 499 --call-graph dwarf` from a
sidecar container in the server's PID namespace, 12 s per workload, on a store loaded fresh
with the benchmark's data (450 MB, the server at 400 MB resident), as the read workloads saw
it. The host was busy with other work during the profile, so its throughputs are not
results; the shares of CPU time below are what the profile is for.

### Where the CPU goes

Share of the server's CPU samples. The allocator row counts glibc's `malloc`, `free` and
their internal functions wherever they are called from (time spent in them, at least; libc
addresses outside the allocator's code are counted elsewhere). The other rows count whole
call stacks by the layer they run in; the remainder (to 100 %) is in frames the profiler
could not attribute.

| | Read a customer with its accounts and last 100 transactions (`dossier`) | List customers, 50 per page (`page`) | An account's transactions for one week (`range`) | Find a customer by card number (`lookup`) |
|---|---:|---:|---:|---:|
| glibc allocator (`malloc`, `free`, internals) | 32 % | 27 % | 34 % | 9 % |
| LSM reads: seeks, block decoding, the block cache | 20 % | 35 % | 19 % | 14 % |
| rendering stored nodes into a `serde_json::Value` | 15 % | 9 % | 15 % | 3 % |
| writing that `Value` out as JSON text | 9 % | 8 % | 10 % | 5 % |
| TLS | 7 % | 6 % | 6 % | 26 % |
| handing each request to the blocking thread pool (futex wake-ups) | 5 % | 5 % | 4 % | 19 % |
| HTTP and TCP | 3 % | 3 % | 3 % | 11 % |
| path parsing, access checks | 5 % | 3 % | 5 % | 5 % |

Per operation, from the throughput of the results above (4 CPUs busy): a dossier costs
about 3.1 ms of CPU for about 203 nodes (the customer, 2 accounts, 2 × 100 transactions),
about 15 µs per node; a page of 50 customers about 0.7 ms, 15 µs per customer; a week of
one account about 0.8 ms for the 100 nodes OliviaDB reads (below), 8 µs per node; a card
lookup about 0.19 ms (2.3-2.6 CPUs at 20 000-21 000 per second), against PostgreSQL's
about 0.05 ms.

### The hypotheses, confirmed or refuted

1. **Cache misses: refuted.** During a 15 s dossier run the container read 0 bytes from its
   disk (cgroup `io.stat`), and `pread` is below 0.1 % of the profile: every block came from
   OliviaDB's block cache. The data fit in memory (above), and the cost is CPU per record.
2. **Per-node LSM work: confirmed, with a specific cause.** A listing (`keys::children`) seeks
   after every child it returns, to the successor of the child's key, so that it skips the
   child's subtree. For a type with no children of its own (a transaction) the next key is
   already the next child: the seek repeats an index search and a block decode in every
   table for nothing. In the page listing each customer's subtree has to be skipped, but most
   of those seeks land in the same block, where stepping forward would be cheaper than
   searching the index again.
3. **Lock contention: refuted for these reads.** Lock and futex-wait frames are below 3 % on
   the three large reads, and the server is at its 4 CPUs: its threads are running, not
   waiting. The card lookup spends 19 % in waking the thread that runs the request (each
   request goes from the async worker to the blocking pool and back).
4. **Building the answer as a `serde_json::Value`: confirmed**, 23-25 % of a large read:
   each node becomes a tree of maps and strings, then that tree is written out as text.
5. **The protocol: a fixed cost per request, which matters for small reads.** TLS, HTTP and
   the hand-off are about 55 % of a card lookup but about 15 % of a dossier.

Not in the coordinator's list, and the largest single item: **the allocator**. glibc's
`malloc` and `free` take a quarter to a third of the CPU of a large read, called from every
layer (key and value copies in the listing, the `Value` tree, strings). Many threads
allocating and freeing small objects is a known weak spot of glibc's allocator. The
in-process measurement that gave about 2.8 µs per node ran on macOS's allocator with one
thread, and none of the HTTP, TLS or hand-off cost. That explains much of the gap between
2.8 µs in process and 8-15 µs per node in the container.

Two things in the comparison itself:

* **The range workload reads 12 times what it needs.** PostgreSQL returns the 7-8
  transactions of the week; OliviaDB's request asks for a page of 100 from the week's end,
  and renders and sends all of them, most of them older than the week. A smaller page, or an
  upper bound on a listing, makes the two do the same work.
* **The dossier is 4 requests on OliviaDB and one statement on PostgreSQL**: 4 TLS records,
  hand-offs and HTTP exchanges against one.

And one finding outside the read path: after the agent-memory workloads, the server holds
1.4 GB of anonymous memory right after a restart, close to the container's 2 GiB. The read
workloads ran before those workloads in both rounds, so this did not affect the results
above, but it will matter in a mixed run. It is an open item.

### The fix plan, ranked by expected effect on these reads

1. **A faster allocator for the server**: mimalloc (MIT) as the global allocator, then
   fewer allocations per node: the listing copies every key and value into new vectors, and
   each rendered node allocates its maps and strings. Expected: a large part of the 25-30 %.
2. **No seek per child where stepping forward is enough**: for a child type with no
   children, `next()`; for one with children, step forward a few entries before seeking (the
   idea behind RocksDB's `max_sequential_skip_in_iterations`), or seek within the current
   block before going back to the index. Expected: most of the listing's seek cost, which is
   about a third of the page listing.
3. **Write JSON straight from the stored node into the response**, with no `Value` tree in
   between (the serde writer, or hand-written output as in sonic-rs's approach). Expected: most
   of the 23-25 %.
4. **The range workload made equal**: a page size that fits a week (16), or an upper key bound
   for listings (`until`), so that OliviaDB reads about what PostgreSQL reads.
5. **Small reads without the hand-off**: run short reads on the async worker, or on a pool
   that does not wake a thread per request. Expected: up to 19 % of a lookup.
6. **The dossier in one request**: the customer's subtree with a per-type limit
   (`tree=true` with limits), or several reads in one request. Expected: three requests' fixed
   cost of four.

Each fix is measured in a quiet window against the image before it, one fix at a time.



## Fixes 1, 2 and 4, each measured alone (2026-12-02)

Four images of the same code apart from the fixes: the base (`oliviadb:bench-0ab022c`, the
published results), fix 2 alone (listings step over a child's subtree before they seek past
it, `bench-fix2`), fix 1 alone (mimalloc on the base, `bench-mimalloc`), and both
(`bench-fix12`). Each one started from empty volumes with the usual data; OliviaDB only (its
container ran alone; PostgreSQL's numbers are those of the published rounds); 16 clients,
20 s, then the open-loop search. Round 1 in the order base, fix 2, mimalloc, both; round 2
in the reverse order. All four use the harness with fix 4 (the range workload in pages of
16). Raw records: `bench/published/2026-12-02/fixes/`. Host load before the runs 5.5-13.5
(1 min); the busiest other processes were macOS's `mediaanalysisd`, `textunderstandingd` and
`spotlightknowledged`, at times about one core.

| workload | measure | base | fix 2: no seek per child | fix 1: mimalloc | fixes 1 + 2 |
|---|---|---:|---:|---:|---:|
| Read a customer with its accounts and the last 100 transactions of each (`dossier`) | ops/s (16 clients), round 1 / 2 | 1,299 / 1,272 | 2,045 / 2,088 | 1,432 / 1,421 | 2,494 / 2,490 |
| Read a customer with its accounts and the last 100 transactions of each (`dossier`) | p99 ms, round 1 / 2 | 50.35 / 51.14 | 24.92 / 25.66 | 47.05 / 46.82 | 11.37 / 11.46 |
| Read a customer with its accounts and the last 100 transactions of each (`dossier`) | max rate at p99 ≤ 10 ms, round 1 / 2 | 731 / 716 | 1,151 / 783 | 1,209 / 799 | 935 / 934 |
| List customers, 50 per page (`page`) | ops/s (16 clients), round 1 / 2 | 5,273 / 5,031 | 4,935 / 4,686 | 5,681 / 5,492 | 4,956 / 5,043 |
| List customers, 50 per page (`page`) | p99 ms, round 1 / 2 | 44.17 / 44.63 | 46.79 / 46.78 | 42.29 / 42.17 | 45.09 / 43.28 |
| List customers, 50 per page (`page`) | max rate at p99 ≤ 10 ms, round 1 / 2 | 4,449 / 4,245 | 4,164 / 3,954 | 4,794 / 4,634 | 4,182 / 4,255 |
| An account's transactions for one week (`range`) | ops/s (16 clients), round 1 / 2 | 12,399 / 12,173 | 15,587 / 15,734 | 13,975 / 13,904 | 14,047 / 16,502 |
| An account's transactions for one week (`range`) | p99 ms, round 1 / 2 | 14.04 / 13.76 | 2.29 / 2.24 | 5.13 / 5.33 | 2.50 / 2.26 |
| An account's transactions for one week (`range`) | max rate at p99 ≤ 10 ms, round 1 / 2 | 10,462 / 6,847 | 8,768 / 8,850 | 11,791 / 7,821 | 11,852 / 9,282 |
| Find a customer by card number (`lookup`) | ops/s (16 clients), round 1 / 2 | 20,024 / 20,109 | 20,105 / 20,226 | 20,513 / 20,489 | 20,694 / 20,525 |
| Find a customer by card number (`lookup`) | p99 ms, round 1 / 2 | 1.47 / 1.50 | 1.45 / 1.45 | 1.45 / 1.45 | 1.43 / 1.44 |
| Find a customer by card number (`lookup`) | max rate at p99 ≤ 10 ms, round 1 / 2 | 16,896 / 11,311 | 11,309 / 11,377 | 11,539 / 11,525 | 11,640 / 11,546 |

| workload | fix 2: no seek per child | fix 1: mimalloc | fixes 1 + 2 |
|---|---:|---:|---:|
| Read a customer with its accounts and the last 100 transactions of each (`dossier`) | 1.61× | 1.11× | 1.94× |
| List customers, 50 per page (`page`) | 0.93× | 1.08× | 0.97× |
| An account's transactions for one week (`range`) | 1.27× | 1.13× | 1.24× |
| Find a customer by card number (`lookup`) | 1.00× | 1.02× | 1.03× |

Throughput of each build against the base (mean of the two rounds):

**Fix 4 alone** (the harness; base image both times): the range workload with pages of 100
made 4 655 and 4 582 operations per second (p99 43 ms), with pages of 16 12 399 and 12 173
(p99 14 ms): 2.7 times, from no longer reading and sending 12 times the week.

### What the numbers say

* **Fix 2, no seek per child, is the large one where children are leaves**: the dossier
  1.6× (its 200 transactions), the week range 1.27× with p99 from 14 to 2.3 ms. **It costs
  the page listing about 7 %**: a customer's subtree is about 200 entries, so the 8 steps
  before the seek are wasted there. The next version decides by the child type: a type
  without child types steps (nothing to skip), a type with child types seeks at once as
  before.
* **Fix 1, mimalloc, is worth 2-13 %** (dossier 1.11×, page 1.08×, range 1.13×, lookup 1.02×),
  less than the 27-34 % glibc's allocator held in the profile: part of that time moves to
  mimalloc, and the rest of the request did not get faster. It stays: it helps every
  workload and costs nothing measurable.
* **Both together**: the dossier 1.9× (1 299 and 1 272 → 2 494 and 2 490 per second, p99 from
  50 to 11 ms); the week range 3.3× over pages of 100 (fix 4 counted); the page
  listing and the lookup about unchanged.
* **Against PostgreSQL** (its published rounds, same settings): the dossier from 5.5× slower
  to about 2.9× slower; the week range from 5.8× slower to about 1.7× slower; the page
  listing and the lookup unchanged (4.1× and 1.4× slower). Next: the type-based skip (above),
  JSON without the `Value` tree (fix 3), then the dossier in one request (fix 6).

## Fix 2 v2, fix 3 and fix 6, each measured alone; PostgreSQL afresh (2026-12-02)

Images, each on the one before it: `bench-fix12` (mimalloc and fix 2's first version, the
"both" above), `bench-v2` (fix 2 decided by the child type), `bench-fix3` (reads write their
JSON straight out), `bench-fix6` (`tree=true&each=N`: the dossier in one request, tree reads
written straight out). Two rounds in opposite order, from empty volumes each, 16 clients,
20 s, then the open-loop search. The `bench-fix6` runs measured PostgreSQL too, with the
dossier statement that returns what OliviaDB's one-request dossier returns (the customer,
at most 100 accounts, each one's newest 100 transactions, its cards: one statement, see
"The workloads"). `dossier-calls` is the former dossier on both sides (OliviaDB's four
requests, PostgreSQL's former statement, no card). Raw records:
`bench/published/2026-12-02/fixes-2/`. Host load before the runs 5.3-16.3 (1 min).

**Both dossiers hold the same data.** `oliviadb-bench check-dossier` compared 8 customers
after each round's `bench-fix6` run: on both sides 2 accounts, 200 transactions with the same
amounts in the same order, 1 card with the same number, for every one
(`check-dossier-r{1,2}.txt`).

| workload | measure | fixes 1 + 2 v1 (last window) | + fix 2 v2: skip by child type | + fix 3: JSON written straight out | + fix 6: each (tree reads written out) | PostgreSQL (fresh) |
|---|---|---:|---:|---:|---:|---:|
| Read a customer with its accounts, the last 100 transactions of each and its card, one request (`dossier`) | ops/s (16 clients), round 1 / 2 | – | – | – | 3,653 / 3,542 | 6,906 / 7,150 |
| Read a customer with its accounts, the last 100 transactions of each and its card, one request (`dossier`) | p99 ms, round 1 / 2 | – | – | – | 44.16 / 44.23 | 6.20 / 5.70 |
| Read a customer with its accounts, the last 100 transactions of each and its card, one request (`dossier`) | max rate at p99 ≤ 10 ms, round 1 / 2 | – | – | – | – / – | 5,827 / 4,022 |
| The same without the card, as four requests (`dossier-calls`) | ops/s (16 clients), round 1 / 2 | 2,510 / 2,457 | 2,072 / 2,479 | 2,726 / 2,654 | 2,715 / 2,411 | 7,826 / 6,462 |
| The same without the card, as four requests (`dossier-calls`) | p99 ms, round 1 / 2 | 11.25 / 12.04 | 15.67 / 11.03 | 10.46 / 10.72 | 10.36 / 12.04 | 4.92 / 6.32 |
| The same without the card, as four requests (`dossier-calls`) | max rate at p99 ≤ 10 ms, round 1 / 2 | 1,412 / 921 | 1,165 / 1,395 | 1,533 / 1,493 | 1,527 / 1,356 | 6,603 / 5,453 |
| List customers, 50 per page (`page`) | ops/s (16 clients), round 1 / 2 | 5,368 / 4,910 | 5,813 / 5,496 | 6,658 / 6,275 | 6,227 / 6,202 | 24,803 / 24,305 |
| List customers, 50 per page (`page`) | p99 ms, round 1 / 2 | 43.96 / 44.32 | 41.70 / 42.38 | 36.69 / 37.29 | 37.57 / 38.24 | 1.31 / 1.37 |
| List customers, 50 per page (`page`) | max rate at p99 ≤ 10 ms, round 1 / 2 | 4,529 / 4,143 | 4,905 / 4,637 | 5,617 / 5,294 | 5,254 / 5,233 | 20,928 / 20,507 |
| An account's transactions for one week (`range`) | ops/s (16 clients), round 1 / 2 | 16,504 / 16,069 | 16,511 / 16,139 | 16,767 / 16,741 | 16,524 / 16,537 | 27,062 / 27,323 |
| An account's transactions for one week (`range`) | p99 ms, round 1 / 2 | 2.13 / 2.23 | 2.15 / 2.15 | 2.03 / 2.00 | 2.04 / 2.10 | 1.08 / 1.09 |
| An account's transactions for one week (`range`) | max rate at p99 ≤ 10 ms, round 1 / 2 | 9,283 / 9,039 | 13,932 / 13,617 | 14,147 / 9,417 | 13,942 / 13,953 | 22,833 / 15,369 |
| Find a customer by card number (`lookup`) | ops/s (16 clients), round 1 / 2 | 20,268 / 20,207 | 20,304 / 20,282 | 20,264 / 20,270 | 19,927 / 20,244 | 28,277 / 28,678 |
| Find a customer by card number (`lookup`) | p99 ms, round 1 / 2 | 1.45 / 1.48 | 1.45 / 1.45 | 1.46 / 1.46 | 1.48 / 1.47 | 0.97 / 0.97 |
| Find a customer by card number (`lookup`) | max rate at p99 ≤ 10 ms, round 1 / 2 | 11,400 / 11,367 | 17,132 / 11,409 | 11,399 / 7,601 | 11,209 / 17,081 | 23,859 / 24,197 |

| workload | + fix 2 v2: skip by child type | + fix 3: JSON written straight out | + fix 6: each (tree reads written out) | OliviaDB (all fixes) against PostgreSQL |
|---|---:|---:|---:|---:|
| Read a customer with its accounts, the last 100 transactions of each and its card, one request (`dossier`) | – | – | – | PostgreSQL 2.0× faster |
| The same without the card, as four requests (`dossier-calls`) | 0.92× | 1.18× | 0.95× | PostgreSQL 2.8× faster |
| List customers, 50 per page (`page`) | 1.10× | 1.14× | 0.96× | PostgreSQL 4.0× faster |
| An account's transactions for one week (`range`) | 1.00× | 1.03× | 0.99× | PostgreSQL 1.6× faster |
| Find a customer by card number (`lookup`) | 1.00× | 1.00× | 0.99× | PostgreSQL 1.4× faster |

Each column against the one before it (mean of the two rounds); the last column is
OliviaDB with every fix against PostgreSQL measured in the same window.

**Fix 6 alone** (same build): the dossier in one request made 3 653 and 3 542 per second,
the same data in four requests (without the card) 2 715 and 2 411: 1.40 times.

### What the numbers say

* **The dossier, OliviaDB's own case, is now 2.0× slower than PostgreSQL** (3 598 against
  7 028 per second, means of the rounds), from 5.5× in the published results: 2.8 times
  faster than the published build. Its p99 stays high (44 ms against 6 ms): the container
  is at its CPUs and requests queue; no open-loop rate held p99 10 ms.
* **Fix 2 v2 removes the page regression** (page 1.10× over the first version) and keeps
  the gains on leaves; **fix 3 is worth 14-18 % on the dossier and the page listing**, less
  than the 23-25 % the `Value` tree held in the profile.
* **The week range** is 1.6× slower than PostgreSQL, the **card lookup** 1.4×, the **page
  listing** 4.0×: per-request costs (TLS, HTTP, the hand-off) dominate the first two, the
  cost per node the last two.
* The gap that remains is the cost per node, not the model: the dossier is one contiguous
  range of keys on OliviaDB, while PostgreSQL probes indexes on three tables. Next is a
  breakdown of that cost per stage, in process, against RocksDB on the same keys, before
  further fixes.

## The cost per node, stage by stage (2026-12-02)

The dossier is one contiguous range of keys on OliviaDB (the customer's subtree in
pre-order), while PostgreSQL probes indexes on three tables, yet PostgreSQL answers it with
about 0.34 ms of CPU for 201 rows (1.7 µs a row, its protocol included) and OliviaDB with
about 1.1 ms for 204 nodes. The gap is a constant cost per node, not the layout. It is also
why the one-request dossier's p99 is 44 ms: the server is at its CPUs and requests queue,
so the same per-node work fixes the tail too.

### In process, by stage

`cargo test --release -p oliviadb-server --lib probe -- --ignored --nocapture`
(`src/native/probe.rs`): the benchmark's schema and data shape (2 000 customers, each with
2 accounts of 100 transactions and a card: 204 nodes), 200 customers sampled, 20 passes,
each stage measured on its own and including the stages before it; no HTTP, no TLS.

| stage | ns per node, as loaded (9 tables and a memtable) | ns per node, compacted (8 tables) |
|---|---:|---:|
| 1. the iterator: seek to the customer, step through its subtree (the merge over every source) | 110 | 70 |
| 2. copying each key and value out (what a listing returns) | 15 | 16 |
| 3. parsing the key into its path (`steps_of`) | 365 | 366 |
| 4. decoding the value by its layout (`open_value`: a `Vec` of named `Json` fields) | 649 | 642 |
| 5. writing the JSON (`render_into`: path text, key object, fields with the profile's checks), net of the decode it repeats | 834 | 817 |
| 6. the rest of the request (`handle_reply`: access checks, the tree walk, `children()` vectors, per-node buffers) | 417 | 374 |
| **the whole read** | **2 390** | **2 285** |

### The same data in RocksDB

The probe's store dumped (414 013 entries, 84 MB) and loaded into RocksDB 0.23 (rust-rocksdb,
block cache 512 MB, compacted), the same 200 customers' ranges scanned 20 times on the same
machine: **99 ns per entry** for the iterator, **123 ns** with key and value copied out.
OliviaDB's own iterator is at 70 and 86 ns: **the storage layer is not where the time goes**.
Stages 3 to 6, above the storage, are 2.2 µs of the 2.3 µs.

### The answer's size and TLS

A dossier as OliviaDB answers it is **65 915 bytes** of JSON (323 bytes per node: every node
carries its full path, its type, its key object and its layout's 71-character hash beside
its fields). PostgreSQL's 201 rows for the same data are **28 522-29 263 bytes** of DataRow
messages in the text format (computed from the protocol's DataRow layout: a type byte, a
length, a column count, a length and the bytes of each column), 2.3 times fewer. TLS was
6-7 % of the server's CPU in the profile above; it grows with the bytes, so the size of the
answer matters, though less than the work per node.

### Budget and plan

Budget: **at most 1 µs per node in process, 1.5 µs all-in in the server** (the dossier at
about 0.3 ms of CPU, PostgreSQL's level). Where it has to come from, ranked by size:

1. **Writing the JSON straight from the stored bytes** (stages 4 and 5, 1.46 µs): decode each
   field from the stored record into the answer, with no `Vec<(String, Json)>`, no
   `BTreeMap` of fields and no per-field `String`; a type's field order, names and the
   profile's per-field decisions (masks, fields shown) computed once per request and type,
   not per node; the fast path when a type has no masks and no field filter.
2. **The path once per parent, not parsed per node** (stage 3, 0.37 µs): children of one
   parent share its path; parse only the last segment, and write the path text from the
   parent's text plus that segment.
3. **No copies and buffers in the tree walk** (stage 6, 0.37-0.42 µs): borrow keys and values
   from the block (`Arc<Block>` through the iterator) instead of `children()` vectors of
   copies; write each node once into the answer, with `children` after the node's own
   fields, so no node is buffered and copied (JSON object members have no order, so this
   changes no value, only the text); one pass over the subtree for a tree read, instead of a
   listing per type per node.
4. **A single-source fast path** when the whole range lies in one table (no merge), and
   **no blocking-pool hand-off** for reads that finish in microseconds (19 % of a card lookup).
5. **A compact answer, optional** (`format=compact` or a binary type): per type its field
   names and layout once, then rows of values; about the size of PostgreSQL's rows. To be
   specified in oliviadb-spec first.

Each step is measured alone, in process with this probe and in the containers in a quiet
window, before the next.

## Plan steps 1 to 4, each measured alone in process (2026-12-02)

The probe of "The cost per node, stage by stage" (`src/native/probe.rs`), now also counting
heap allocations per node and stage (a counting allocator in the test build), run on the
tree before the plan (`470c52b`) and after each step, every tree built in its own worktree,
two rounds in alternating order on an otherwise idle machine (single-threaded; no HTTP,
no TLS, no containers). The whole read is `handle_reply` of
`GET Customer/{c}?tree=true&each=100`: 204 nodes, 65 915 bytes of JSON each, the same
bytes after every step.

| tree | whole read, ns per node, as loaded (9 tables and a memtable), round 1 / 2 | compacted (8 tables), round 1 / 2 | allocations per node |
|---|---:|---:|---:|
| before the plan (`470c52b`) | 2 381 / 2 341 | 2 302 / 2 266 | 73.9 |
| step 1: fields written from the stored bytes by a plan per type and layout (`26b21de`) | 1 655 / 1 602 | 1 551 / 1 526 | 46.5 |
| step 2: the path once per parent (`9300bbd`) | 1 308 / 1 287 | 1 234 / 1 203 | 33.6 |
| step 3: one pass over the subtree, borrowed keys and values (`a73549d`) | 915 / 904 | 872 / 863 | 18.4 |
| step 4: upper bounds, the merge over the sources that hold the range (`0d663a4`) | 884 / 885 | 868 / 869 | 18.4 |

Steps 1 to 3 together: **2.6 times less CPU per node** in process, from 2.3 µs to 0.87 µs,
under the budget of 1 µs. Step 4 shows only where the range is spread over several sources
(as loaded: 3 %); its second part, one-node reads and full-key lookups of a unique index
run on the receiving task instead of the blocking pool, is not in this probe (no HTTP): it
is for the containers to measure.

**Where step 1's time went (coordinator's question: 650 ns to decode three fields).** The
allocations per stage answer it. `open_value` made 26.8 allocations per node: 15.9 of
them, and about 380 ns, were a second parse of the whole key (`steps_of`, for the type of
the last level and the subject's root, which the caller already had), and the other 11
were the decode itself: the `Vec` of fields, a `String` per field name, one to three per
value (a string trimmed into a new `String`; a decimal through `to_string` and two
`format!`s), and a copy of the 71-character layout id. The general writer then decoded
again, built a map, asked the profile per field and wrote: 39.7 allocations and 1.4 µs per
node for the two stages. The planned writer does the same work in 0.7 µs with 11.9
allocations, the rest of which were the key object and the path (step 2) and the buffers of
the tree walk (step 3).

What the steps change, and how each is checked:

1. `native/fast.rs`: per request, node type, writer layout and grant, the fields shown in
   output order with their places in the data, masks and names as JSON text, and the
   defaults of fields added since the writer's layout, written once; each node's fields
   written from its bytes (`Codec::write_json`). Types with row rules and layouts with
   variant cases keep the general writer. Test: the two writers on the same stored nodes,
   byte for byte (every logical type, every character serde_json escapes, masks, PII, field
   grants, rows, variants, a later schema version's defaults).
2. `pathkey::comp_at`, `Agg::child_step`, `Agg::child_path`: a child's own level decoded and
   its path text written from the parent's. Test: equal to `steps_of` and `path_text` for
   every stored node.
3. `Native::tree_into`: one iterator over the subtree, each leaf written once into the
   answer, skipped listings and subtrees with one seek; the answer byte for byte the nested
   writer's, member order included (so no change of `oliviadb-spec`: neither the spec nor the
   SDKs promise a member order, and RFC 8259 section 4 makes objects unordered, but the
   order is kept). Test: both writers on every root, profile, `each` and node budget.
4. `DbIter::set_upper_bound`, `TxnIter::set_upper_bound`, `native::small_read`. Tests: the
   bounded iteration is the unbounded one cut at the bound (40 random histories); which
   requests skip the pool.

Next: these four in the containers in a quiet window (dossier, page, range, lookup against
PostgreSQL), then step 5 (a compact answer, specified in oliviadb-spec first).

## Plan steps 1 to 4 in the containers, each alone; PostgreSQL afresh (2026-12-02)

The images of the four steps (`oliviadb:bench-s1` to `-s4`, built from `26b21de`, `9300bbd`,
`a73549d` and `0d663a4`) against the image before them (`oliviadb:bench-fix6`, the server code
of main `470c52b`), in a quiet window: 16 clients, 20 s, then the open-loop search; 4 CPUs
and 2 GiB per container; each run from empty volumes with the usual data. Round 1 in the
order before, 1, 2, 3, 4; round 2 reversed. PostgreSQL ran with the "before" image in each
round. Raw records: `bench/published/2026-12-02/plan-1-4/` (`.env` names each image; `.load.jsonl`
has the host's load average and `other_cpu_pct`). That field leaves out the containers, the
Docker VM, the harness and its load generator, and it is measured before each run, when no
generator runs. What remains here (up to about two cores at times) is macOS system services,
on-device model services among them, which the window could not stop. Two rounds in opposite
order spread that noise over the steps.

| workload | measure | before | step 1 | step 2 | step 3 | step 4 | PostgreSQL |
|---|---|---:|---:|---:|---:|---:|---:|
| `dossier` (a customer with its accounts, the last 100 transactions of each and its card, one request) | ops/s, round 1 / 2 | 3,610 / 3,512 | 3,628 / 3,674 | 3,783 / 3,765 | 3,841 / 3,741 | 3,203 / 3,796 | 7,454 / 7,140 |
| | server CPU per op, µs (round 1 / 2) | 624 / 636 | 465 / 470 | 407 / 409 | 325 / 330 | 399 / 317 | 258 / 349 |
| `page` (50 customers) | ops/s | 6,358 / 6,395 | 7,043 / 6,609 | 6,637 / 6,720 | 6,962 / 7,086 | 6,627 / 6,614 | 24,959 / 24,506 |
| | server CPU per op, µs | 569 / 565 | 513 / 549 | 545 / 541 | 526 / 513 | 550 / 551 | 72 / 72 |
| `range` (an account's week of transactions) | ops/s | 16,930 / 16,457 | 17,019 / 17,096 | 16,943 / 16,984 | 17,151 / 16,812 | 17,019 / 17,148 | 27,767 / 26,913 |
| | server CPU per op, µs | 145 / 148 | 129 / 129 | 125 / 124 | 124 / 126 | 124 / 124 | 53 / 57 |
| `lookup` (a customer by card number) | ops/s | 20,521 / 20,260 | 20,299 / 20,310 | 20,225 / 20,543 | 20,482 / 18,747 | **27,676 / 27,690** | 29,000 / 28,685 |
| | server CPU per op, µs | 117 / 118 | 117 / 117 | 118 / 116 | 116 / 112 | **48 / 48** | 44 / 43 |

Server CPU per op is the container's average CPU (`cpu_pct_avg`) divided by the throughput.
p99 and the open-loop rates are in the raw records. A check after the runs
(`check-dossier`, both databases loaded alongside step 4) found the dossiers equal for 8
customers (`check-dossier-s4.txt`).

### What the numbers say

* **The dossier's server CPU halved** (624-636 µs to 317-330 µs per dossier, PostgreSQL 258-349 µs; step 4's first round, 399 µs, ran beside the most host noise),
  as the probe predicted, **but its throughput did not move** (3.5-3.8k/s). The server is no
  longer what limits it. It runs at 120-128 % of its 4 CPUs while PostgreSQL's dossier runs at
  190-250 %. Each answer is 65,915 bytes of JSON, against PostgreSQL's 28.5-29.3 KB of rows,
  and the load generator parses it over TLS through the Docker VM's network. That is the cost
  the binary row format of plan step 5 (`spec/native-protocol.md`) removes: about 17.5 KB per
  dossier, with no JSON on either side.
* **`lookup` is level with PostgreSQL** after step 4: the one-node read runs on the receiving
  task instead of the blocking pool, which takes server CPU per lookup from 117 µs to 48 µs
  (PostgreSQL 44 µs) and throughput from 20.3k/s to 27.7k/s (PostgreSQL 28.7-29.0k/s).
* **`page` is CPU-bound (about 3.6 of 4 CPUs) at about 11 µs per listed customer**, and the
  steps did not change it: listing roots seeks past each customer's subtree, and each seek
  repositions every source of the merge. This is the next read item. A forward seek can keep
  the sources that are already at or past the target, since those are already correct for a
  forward seek. A target inside the current block can be found without the table's index.
* **`range`** gained 15 % of server CPU (145 to 124 µs) but not throughput, for the same reason
  as the dossier: the server runs at 2.1 of 4 CPUs.

## OliviaDB over its native protocol, PostgreSQL over its own (2026-12-02)

The same reads and payment as above, on one server image (`oliviadb:bench-native`, core
`native-bench`), measured three ways: PostgreSQL through its wire protocol, OliviaDB through
HTTP and JSON, and OliviaDB through its native protocol (`spec/native-protocol.md`). Fair
terms:

* **Transport security:** TLS on all three. The PostgreSQL client uses `sslmode=require`,
  and the HTTP and native clients use the same rustls client settings (TLS 1.3).
* **Decoding:** the native client turns every key part and every shown field of every node
  into text (strings without padding, decimals, timestamps, integers), and the HTTP client
  parses the whole JSON answer. *Correction (2026-12-03):* this section said that was the
  work the PostgreSQL client does for its rows. It was not: the PostgreSQL client of these
  runs called `query()` and kept each row's undecoded DataRow, reading no column. So the
  native client did more work per row than the PostgreSQL client in this section and in the
  three that follow (`page-fast`, block search, listing index). Their numbers stay as
  measured under that client. From the run after them the PostgreSQL client reads every
  column of every row as text with the same per-row allocations
  ("Equal client work", below).
* **One connection per client**, 16 clients, 20 s each, then the open-loop search. 4 CPUs
  and 2 GiB per container.
* **Not run natively:** agent memory and state (`counter`, `recall`, `remember`) are HTTP
  APIs, so they have no native run.

Raw records: `bench/published/2026-12-02/native/`. Round 1 ran in the order PostgreSQL,
HTTP, native; round 2 reversed it. From 20:25 in round 2 the host was disturbed by something
outside the benchmark: the 1-min load reached 50 to 76 and other_cpu_pct reached 202, as the
`.load.jsonl` records show. Round 2's dossier, page and change-stream runs, and PostgreSQL's
range, are therefore left out below. A rerun in the next window stopped at once on the same
symptom (load 27).

| workload | measure | PostgreSQL | OliviaDB, HTTP/JSON | OliviaDB, native |
|---|---|---:|---:|---:|
| `dossier` | ops/s (round 1) | 7,210 | 3,735 | **11,158** |
| | p99 ms | 5.41 | 44.05 | **3.74** |
| | server CPU per op, µs | 270 | 313 | **181** |
| | max rate, p99 ≤ 10 ms | 4,056 | – | **6,276** |
| | bytes per answer | 28,522-29,263 (DataRow text) | 65,759-65,959 | **17,046** |
| `page` | ops/s (round 1) | **24,303** | 6,513 | 6,488 |
| | p99 ms | **1.36** | 35.91 | 40.83 |
| | server CPU per op, µs | **73** | 557 | 559 |
| `range` | ops/s, round 1 / 2 | **27,310** / – | 17,024 / 17,038 | 19,634 / 19,591 |
| | p99 ms | **1.06** / – | 1.90 / 1.83 | 1.50 / 1.50 |
| | server CPU per op, µs | **53** / – | 126 / 127 | 114 / 115 |
| `lookup` | ops/s, round 1 / 2 | **28,822 / 28,691** | 27,651 / 27,613 | 28,534 / 28,484 |
| | p99 ms | 0.96 / 0.95 | 1.04 / 1.03 | 0.99 / 0.98 |
| | max rate, p99 ≤ 10 ms | 24,319 / 24,208 | 15,554 / 15,532 | 24,076 / 24,034 |
| `payment` | ops/s, round 1 / 2 | 6,858 / 6,838 | 8,357 / 9,564 | **9,220 / 9,639** |
| | p99 ms | 3.56 / 3.59 | 4.45 / 2.91 | **3.04 / 2.85** |
| `cdc` | records/s (round 1) | 24,458 | 74,483 | **101,831** |

The dossiers are equal over both front ends: for 8 customers on freshly loaded data, the
native answer has PostgreSQL's accounts, transactions (amounts in order) and cards
(`check-dossier.txt`).

### What the numbers say

* **The dossier, the aggregate read in one request, is now OliviaDB's.** Over the native
  protocol it runs at 1.55 times PostgreSQL's throughput, with a p99 of 3.7 ms against 5.4 ms,
  and two thirds of PostgreSQL's server CPU per answer. It is 3 times its own HTTP/JSON
  rate. The answer is 17 KB of stored bytes, against 66 KB of JSON and 29 KB of PostgreSQL
  rows, and the server writes it with one copy per node.
* **lookup** is level with PostgreSQL. Over the native protocol it holds PostgreSQL's
  maximum rate under p99 10 ms, which HTTP did not (15.5k).
* **payment** and the change stream are ahead of PostgreSQL in both front ends.
* **page** is 3.7 times behind, and the protocol does not change it. The server is at its CPUs
  with a seek per listed customer (about 11 µs each), which is the next item: a forward seek
  that leaves alone the sources already past the target.
* **range** is 1.4 times behind. Native improves on HTTP by 15 %.

## Reads without the blocking pool, and ranges with an end (2026-12-03)

The native bench again, on core `page-fast` (image `oliviadb:bench-fast`): small listings
(a limit of at most 64) are read on the task that received them, under a budget of nodes
read, instead of being handed to the blocking pool; the block cache and table iterators no
longer write shared memory on every lookup; and the range workload reads its week as a key
range (`after` the week's end, `to` its first day, pages followed by `next`; the listing
bound `to` is new, `docs/network-api.md`). Same terms as the section above (TLS on all
three, the native client decodes every field to text and the PostgreSQL client decodes none,
see the correction there; 16 clients with one connection each,
20 s per run, 4 CPUs and 2 GiB per container). Round 1 ran PostgreSQL, HTTP, native; round 2
reversed the order of targets and workloads. The host's 1-min load was 5 to 13 before the
runs and the CPU of processes outside the benchmark 40 to 135 % (`.load.jsonl`).

Raw records: `bench/published/2026-12-03/fast/`.

| workload | measure | PostgreSQL | OliviaDB, HTTP/JSON | OliviaDB, native |
|---|---|---:|---:|---:|
| `dossier` | ops/s, round 1 / 2 | 7,238 / 7,239 | 3,780 / 3,654 | **11,335 / 11,159** |
| | p99 ms | 5.50 / 5.47 | 44.02 / 10.68 | **3.86 / 3.87** |
| | server CPU per op, µs | 333 / 309 | 302 / 313 | **173 / 181** |
| `page` | ops/s, round 1 / 2 | **24,980 / 24,747** | 16,296 / 15,865 | 20,526 / 19,750 |
| | p99 ms | **1.32 / 1.38** | 2.60 / 2.62 | 1.82 / 1.95 |
| | server CPU per op, µs | **70 / 72** | 136 / 162 | 113 / 136 |
| `range` | ops/s, round 1 / 2 | **27,900** / 27,738 | 24,945 / 25,136 | 27,772 / 27,710 |
| | p99 ms | 1.03 / 1.05 | 1.32 / 1.31 | 1.04 / 1.05 |
| | server CPU per op, µs | 51 / 53 | 49 / 48 | **39 / 38** |
| `lookup` | ops/s, round 1 / 2 | **29,093 / 29,104** | 27,884 / 28,003 | 28,921 / 28,892 |
| | p99 ms | **0.95 / 0.95** | 1.05 / 1.04 | 0.98 / 0.98 |
| | max rate, p99 ≤ 10 ms | 16,365 / 16,371 | 23,527 / 15,752 | **24,402 / 24,378** |
| `payment` | ops/s, round 1 / 2 | 6,903 / 6,849 | 8,523 / 9,654 | **9,035 / 9,838** |
| | p99 ms | 3.61 / 3.68 | 4.36 / 3.27 | **3.51 / 2.97** |
| `cdc` | records/s, round 1 / 2 | 24,658 / 25,003 | 73,046 / 83,487 | **98,959 / 119,949** |

On freshly loaded data the dossiers are equal over both front ends for 8 customers
(`check-dossier.txt`), and the range weeks are equal to PostgreSQL's for 40 account weeks,
311 transactions, over HTTP and native (`oliviadb-bench check-range`, `check-range.txt`).

* **Range now matches PostgreSQL** (0.995 and 0.999 of its throughput, p99 1.01 and 1.00
  of its p99) with three quarters of its CPU per operation. Before: 0.72 of its throughput,
  114 µs of CPU per operation. Most of that was the hand-off to the blocking pool (about 60
  of 90 µs on a local server), the rest reading 16 transactions where the week holds about 8.
* **Page tripled** (6,488 to 20,526 per second, CPU per operation 559 to 113 µs) but is
  still behind: 0.80 to 0.82 of PostgreSQL's throughput, p99 1.38 to 1.41 times its p99.
  What remains is a seek past each customer's subtree, over every level of tables, 50 per
  page; PostgreSQL reads 50 consecutive rows of its customer table.
* **Lookup** is level: 0.99 of PostgreSQL's throughput, p99 1.03 times. All three targets
  stop at 28,000 to 29,000 lookups and ranges per second, which points at the client side
  (16 clients, TLS) rather than at either server.

### Page after the block-search work (2026-12-03)

Core `block-search` (main 4de166b, image `oliviadb:bench-block`): restart entries and index
partitions decoded once when a block enters the cache, a restart point every 8 entries, and
row-form listings that decode each child's type only. Page only, PostgreSQL, HTTP and native,
two rounds in opposite order (host 1-min load 6 to 12; records in
`bench/published/2026-12-03/block/`, range weeks checked equal to PostgreSQL's again):

| `page` | ops/s, round 1 / 2 | p99 ms | server CPU per op, µs |
|---|---:|---:|---:|
| PostgreSQL | **24,862 / 24,977** | **1.34 / 1.31** | **74 / 70** |
| OliviaDB, native | 20,827 / 20,850 | 1.83 / 1.81 | 100 / 100 |
| OliviaDB, HTTP/JSON | 16,223 / 16,199 | 2.57 / 2.63 | 145 / 144 |
| OliviaDB, native, before (above) | 20,526 / 19,750 | 1.82 / 1.95 | 113 / 136 |

CPU per page fell by 12 to 26 %, throughput barely moved: 0.84 of PostgreSQL's, p99 1.37
times its p99. What remains is one seek per listed customer: each customer's subtree is about
as long as a table block, so the next customer is always in another block (counted in
process: 50 table seeks and 50 block fetches per page of 50, no other level searched).
Changing the order of the stored keys was considered and set aside (`docs/considered.md`);
a covering index a schema declares on the listed type is the next step.

### A listing index on the listed type (2026-12-03)

Core `listing-index` (built from 49f4465, the same change before its rebase onto main as 52d522a; image `oliviadb:bench-li`): the bench schema declares
`listing index include (name, branch)` on `Customer` (`spec/schema.md` 4.8), so a page of
customers is one range of index entries instead of one seek per customer. Page, dossier and
payment, PostgreSQL, HTTP and native, two rounds in opposite order; page again with the same
image and `bench/bench-noindex.olv` (the schema without the index) for comparison (host
1-min load 3.5 to 13; records in `bench/published/2026-12-03/li/`; dossiers equal for 8
customers and range weeks equal for 40 account weeks, HTTP and native):

| ops/s, round 1 / 2 | PostgreSQL | OliviaDB, native | OliviaDB, HTTP/JSON |
|---|---:|---:|---:|
| `page` | **24,924 / 24,872** | 22,047 / 22,193 | 17,344 / 17,295 |
| `page`, schema without the index | | 21,073 / 20,983 | 16,578 / 16,391 |
| `dossier` | 7,361 / 6,707 | **11,262 / 11,025** | 3,695 / 3,040 |
| `payment` | 6,991 / 6,956 | **9,751 / 10,073** | 8,412 / 9,355 |

| p99 ms, server CPU per op µs | PostgreSQL | OliviaDB, native |
|---|---:|---:|
| `page` | 1.33 / 1.33, 74 / 71 | 1.64 / 1.55, 51 / 43 |
| `page`, without the index | | 1.78 / 1.81, 94 / 98 |
| `dossier` | 5.54 / 6.11 | 4.01 / 4.15 |
| `payment` | 3.71 / 3.56 | 3.29 / 2.90 |

The index halves the server's CPU per page (94-98 µs to 43-51, below PostgreSQL's 71-74),
but throughput rises by 5 % only: 0.89 of PostgreSQL's, p99 1.16 to 1.23 times its p99.
Native page is now bounded by something other than the server's read path; that is being
measured (bytes, frames and client CPU per page on both sides). Dossier and payment, which
write and read the same aggregates, did not lose anything to the index's upkeep.

Write amplification and space, measured in process on the same data (10,000 customers,
two loads each, `GET /v1/admin/stats` and the store's size after the load settled):

| | without the index | with the index |
|---|---:|---:|
| bytes logged by the load | 478.2 MB | 479.4 MB (+0.26 %) |
| bytes compacted by the load | 1,259-1,268 MB | 1,257 MB |
| store after the load | 429,056-429,060 KiB | 430,116-430,120 KiB (+1,060 KiB, +0.25 %) |
| bytes logged per payment | 359 | 359 |

An index entry is written with its customer and again only when an included field changes;
payments change neither `name` nor `branch`, so their writes are the same. A schema that
does not declare the index (`bench/bench-noindex.olv`) reads pages as before.

### Equal client work (2026-12-03)

From this point every client turns everything it receives into text. The PostgreSQL client
reads every column of every row with `Row::get` into a `String`, character columns without
trailing pad blanks and numbers in decimal (decimals and timestamps arrive as text, cast by
the statements on the server). Each row becomes one node of field names and values, the
same structure and the same per-row allocations as the native client's nodes
(`oliviadb-bench` `pgtext.rs`, `native.rs`). Before this, the PostgreSQL client kept the
undecoded rows (see the correction under "OliviaDB over its native protocol"). Every record
also carries the client's CPU per operation and its socket traffic (`client_cpu_us_per_op`,
`wire_per_op`; "Measures").

## Earlier runs and the method in detail


Harness: `bench/` (`compose.yml`, `run.sh`, the schemas) and the load generator
`open/crates/oliviadb-bench`. One command runs every number below:

```sh
bench/run.sh            # builds both containers from empty volumes, loads, measures (about an hour)
```

Results of 2026-12-02 are below; their raw records are in `bench/published/2026-12-02/`
(`after.*`: this build against PostgreSQL; `before.*`: OliviaDB at 398d332, before the
profiling fixes; `ab.jsonl`: the short rerun that compares the two). Tables are made from
them with `bench/table.py <file>.jsonl`.

## Setup

* **Two containers side by side**, the same limits: 4 CPUs and 2 GiB each (`cpus`,
  `mem_limit` in `bench/compose.yml`), data on named Docker volumes, published on
  127.0.0.1 only. Each `run.sh` records the host, Docker's VM, both versions and the host's
  load average before the runs (`bench/results/<date>.env`).
* **PostgreSQL 16.6** (the official image), `bench/postgres/postgresql.conf`: shared_buffers
  512 MB, effective_cache_size 1.5 GB, wal_buffers 16 MB, max_wal_size 4 GB, checkpoints
  every 15 min, `fsync`, `synchronous_commit` and `full_page_writes` on, `wal_level =
  logical` (the change stream). Schema `bench/postgres/schema.sql`: normalized tables with
  foreign keys and the indexes the queries need; queries prepared once per connection, no ORM.
* **OliviaDB**: the core image (`docker/Dockerfile`) serving `bench/bench.olv` natively
  (`OLIVIADB_SCHEMA`), one API key whose principal names the schema's `bench` profile.
  Writes are acknowledged after the log sync (group commit), as PostgreSQL's with
  `synchronous_commit = on`.
* **Both over TLS** (each server's self-signed certificate; the load generator does not
  verify it), one connection per worker on either side (PostgreSQL protocol; HTTP/1.1 with
  keep-alive), the load generator on the host outside both containers.
* **Data**: 10 000 customers, each with 2 accounts of 100 transactions over 90 days and one
  card; 20 000 agent-memory episodes about 5 000 subjects (`--customers --accounts --txns
  --episodes`).

## Workloads (each side's own idiom)

| workload | PostgreSQL | OliviaDB |
|---|---|---|
| `dossier`: a customer, its accounts, the newest 100 transactions of each | one statement (join with a `LATERAL` subquery per account) | `GET` the customer, list its accounts, list each account's transactions (`limit=100`, newest first by the key) |
| `payment`: a transaction inserted and the balance changed, atomically | `BEGIN; UPDATE ... balance = balance - x; INSERT ...; COMMIT` | `POST /v1/txn`: an update with `"add": {"balance": "-1.25"}` and the insert (since 5255025; the results of 2026-12-02 above "Payments with a relative update" used the former form, now `payment-cas`: read the account, then `POST /v1/txn` with `unchanged since <version>`, the new balance and the insert, read again on 412) |
| `page`: 50 customers after a random one | keyset `WHERE id > $1 ORDER BY id LIMIT 50` | listing `limit=50&after=<id>` |
| `lookup`: card number to customer | join through the unique index on `pan` | `GET /v1/lookup/card_by_pan` (unique synchronous index) |
| `range`: an account's transactions of one week | index range on (customer, account, posted) | listing from after the week's end, newest first, until older than its start |
| `counter`: increments of 16 shared counters | `INSERT ... ON CONFLICT DO UPDATE SET n = n + 1` | `POST /v1/state/update` with an `inc` operation |
| `remember`: an episode with one fact | an emulation: `episode` row (generated `tsvector`) and `fact` row in one transaction | `POST /v1/memory/remember` |
| `recall`: two words | an emulation: full-text match ranked by `ts_rank`, 10 rows | `POST /v1/memory/recall`, budget 500 tokens |
| `cdc`: drain the change stream, one consumer | logical decoding (`test_decoding` slot), rows of tables counted | `GET /v1/changes?path=Customer&from=start`, 1000 per call |

`remember` and `recall` on PostgreSQL are what an application would build with it, not the
same function: RECALL also ranks by recency and facts, assembles a context within a token
budget and applies policies. They are there to show the cost, not to claim equivalence.
The SQL projection of OliviaDB (PostgreSQL wire) is read only and was not part of this
comparison when it was measured.

## Measures

* **Throughput at fixed concurrency**: a closed loop of 16 workers for 20 s (`run`).
* **Highest sustainable rate**: an open loop at a fixed rate (`run --rate`, latency
  counted from each request's intended start, so falling behind is charged), from a quarter
  of the closed loop's throughput up by half each step (at most 8 steps of 20 s); reported per p99 target (10 ms,
  50 ms) is the highest rate whose p99 held it with at least 95 % of the rate achieved and
  no errors (`sweep`).
* **Latency** p50, p99, p99.9 (and the maximum); **CPU** (average of `docker stats`
  samples, 100 % = one CPU), **memory** (the highest sample), **bytes written** (the
  container's block I/O during the run).
* **Client side, per operation**: the client's CPU (`client_cpu_us_per_op`, the bench
  process's own CPU time over the run), and what moved over its sockets (`wire_per_op`: bytes
  received and sent, TLS records included, and the socket reads and writes that moved data,
  counted by one wrapper under TLS on every connection of PostgreSQL, HTTP and native alike;
  native frames received as well). The wrapper only counts; each client does the work it did.

## Results (2026-12-02)

Host: Apple M3 Max (14 cores), macOS, Docker 29.8.2 (its Linux VM: 14 CPUs, 7.7 GiB), each
container limited to 4 CPUs and 2 GiB. The host was not idle: its load average before the
runs was 20.7 / 25.8 / 36.1 (1, 5, 15 min) for the PostgreSQL-and-OliviaDB run and 6.5 / 9.2
/ 12.3 for the "before" run, from the owner's applications (a Docker VM with an emulator
using about one core, file indexing, a browser, device simulators); nothing else of ours
ran. Read single-digit differences as noise. OliviaDB is the build of commit 3d8d43e (image
`oliviadb:bench`), PostgreSQL 16.6. Data: 10 000 customers, 20 000 episodes, as above;
`remember` runs last because it adds episodes.

| workload | target | ops/s (16 clients) | p50 ms | p99 ms | p99.9 ms | CPU % | mem MiB | written MiB | max rate, p99 ≤ 10 ms | p99 ≤ 50 ms |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Read a customer with its accounts and the last 100 transactions of each (`dossier`) | PostgreSQL | 6,869 | 1.97 | 6.18 | 8.77 | 219 | 607 | 0.0 | 3,864 | 5,796 |
| Read a customer with its accounts and the last 100 transactions of each (`dossier`) | OliviaDB | 1,224 | 9.95 | 40.53 | 50.44 | 367 | 606 | 0.0 | 459 | 1,033 |
| Payment: insert a transaction and update the balance, in one transaction (`payment`) | PostgreSQL | 6,326 | 2.46 | 4.24 | 11.14 | 141 | 635 | 562.7 | 3,558 | 5,338 |
| Payment: insert a transaction and update the balance, in one transaction (`payment`) | OliviaDB | 3,949 | 3.22 | 13.63 | 22.22 | 157 | 655 | 248.0 | 1,481 | 1,481 |
| List customers, 50 per page (`page`) | PostgreSQL | 23,475 | 0.64 | 1.68 | 4.13 | 185 | 675 | 0.0 | 19,807 | 19,807 |
| List customers, 50 per page (`page`) | OliviaDB | 1,652 | 5.75 | 55.01 | 60.74 | 369 | 707 | 0.0 | 2,090 | 2,090 |
| Find a customer by card number (unique index) (`lookup`) | PostgreSQL | 27,941 | 0.55 | 1.07 | 2.10 | 137 | 680 | 0.0 | 15,717 | 23,575 |
| Find a customer by card number (unique index) (`lookup`) | OliviaDB | 19,086 | 0.80 | 1.61 | 3.25 | 293 | 714 | 0.0 | 16,104 | 16,104 |
| An account's transactions for one week (time range) (`range`) | PostgreSQL | 26,492 | 0.58 | 1.26 | 2.54 | 155 | 692 | 19.1 | 14,902 | 14,902 |
| An account's transactions for one week (time range) (`range`) | OliviaDB | 3,211 | 3.00 | 44.51 | 52.49 | 373 | 714 | 0.0 | 2,709 | 2,709 |
| Increment a shared counter under contention (16 counters) (`counter`) | PostgreSQL | 16,514 | 0.87 | 2.47 | 4.67 | 156 | 678 | 782.0 | 13,934 | 13,934 |
| Increment a shared counter under contention (16 counters) (`counter`) | OliviaDB | 9,342 | 1.58 | 4.34 | 10.04 | 226 | 728 | 295.6 | – | – |
| AI-agent memory: search the stored episodes for two words (`recall`) | PostgreSQL | 2,252 | 3.10 | 63.77 | 69.89 | 361 | 683 | 9.5 | 1,900 | 1,900 |
| AI-agent memory: search the stored episodes for two words (`recall`) | OliviaDB | 472 | 13.95 | 87.30 | 92.87 | 360 | 828 | 0.0 | – | 399 |
| AI-agent memory: store an episode with one fact (`remember`) | PostgreSQL | 6,342 | 2.44 | 4.43 | 14.47 | 148 | 699 | 762.9 | 3,567 | 5,351 |
| AI-agent memory: store an episode with one fact (`remember`) | OliviaDB | 2,811 | 5.00 | 11.48 | 353.43 | 118 | 1,229 | 1,001.4 | – | – |

cdc PostgreSQL: 479,400 changes in 20.1 s = 23,875 changes/s (1 consumer, batches of 1000), CPU 88 %

cdc OliviaDB: 1,068,000 changes in 20.0 s = 53,366 changes/s (1 consumer, batches of 1000), CPU 64 %

CPU is the container's average (400 % = its 4 CPUs), memory the highest sample, "written"
the container's block writes during the 20 s run. "–" in the rate columns: no open-loop rate
held that p99 (see below).

### What the numbers say

* **PostgreSQL wins most of this suite**, by a lot on reads: a page of customers (14x),
  a week of an account's transactions (8x) and the dossier (5.6x; OliviaDB makes 4 requests
  for it, PostgreSQL one statement). OliviaDB's reads are CPU-bound at the container's 4 CPUs
  (360-370 %): about half of a read is rendering the JSON answer (paths, key segments,
  timestamps), the rest the tree's seeks; these are the next things to make cheaper.
* **Point lookup through a unique index**: OliviaDB at 68 % of PostgreSQL's throughput,
  p99 1.6 ms against 1.1 ms; both hold 16 000 lookups per second with p99 under 10 ms.
* **Writes**: payments 62 % and counters 57 % of PostgreSQL's throughput, writing half as
  many bytes or less (248 MiB against 563, 296 against 782); REMEMBER 44 % of the
  emulation's throughput. A payment is two requests on OliviaDB (read the balance, then a
  conditional write): an update had no relative form yet (it has since: see "Payments with
  a relative update").
* **Write stalls**: OliviaDB's tail latency under writes is bad. In the open loop a counter
  at 2 335/s had p99 817 ms, and REMEMBER's p99.9 in the closed loop is 353 ms, while the
  median stays at 1.6 and 5 ms. The cause is in the engine: a commit that fills the memtable
  flushes it and runs the compactions that follow in the committing thread, under the
  tree's lock (`Db::commit_at`, `Db::maybe_compact`), so every writer waits for them. Moving
  flushes and compactions to a background thread is the fix (done since, see "Write
  stalls" below). Until then whether a write
  rate holds p99 10 ms depends on whether a compaction falls into the 20 s (the counter held
  2 331/s in the "before" run, not 2 335/s in this one).
* **RECALL** against a full-text query on PostgreSQL (an emulation, see above): 21 % of its
  throughput. RECALL scores every vector of the tenant on each call (brute force, bound by
  memory bandwidth) besides its BM25 and the other channels; a vector index is the fix.
* **Change stream**: OliviaDB drained 53 400 changes per second with one consumer, 2.2x
  PostgreSQL's logical decoding (23 900 per second through `test_decoding`).

### Before and after the profiling fixes

Profiling (perf in the container, `sample` on a native server) found four costs, fixed in
d2da45a (one mutex in front of every block read: now 16 shards, hits under a shared lock),
10e453c (one 512 MiB block cache for every tree instead of 64 MiB each), d57c344 (BM25
removal swept the whole vocabulary on every REMEMBER; id-keyed maps; an 8-lane dot product)
and bfa7aac (every API call built the whole tool catalogue's JSON to check one name).

| workload | target | ops/s (16 clients) | p50 ms | p99 ms | p99.9 ms | CPU % | mem MiB | written MiB | max rate, p99 ≤ 10 ms | p99 ≤ 50 ms |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Read a customer with its accounts and the last 100 transactions of each (`dossier`) | OliviaDB at 398d332 | 1,190 | 10.00 | 47.99 | 54.98 | 372 | 505 | 0.0 | – | 1,004 |
| Payment: insert a transaction and update the balance, in one transaction (`payment`) | OliviaDB at 398d332 | 5,838 | 2.60 | 4.84 | 11.04 | 235 | 715 | 305.2 | 1,459 | 1,459 |
| List customers, 50 per page (`page`) | OliviaDB at 398d332 | 1,659 | 5.80 | 55.67 | 61.95 | 371 | 713 | 0.0 | 1,399 | 2,099 |
| Find a customer by card number (unique index) (`lookup`) | OliviaDB at 398d332 | 19,016 | 0.80 | 1.63 | 2.68 | 293 | 722 | 0.0 | 7,131 | 16,045 |
| An account's transactions for one week (time range) (`range`) | OliviaDB at 398d332 | 3,170 | 3.00 | 47.96 | 64.21 | 366 | 722 | 0.0 | 2,674 | 2,674 |
| Increment a shared counter under contention (16 counters) (`counter`) | OliviaDB at 398d332 | 9,324 | 1.56 | 4.35 | 10.06 | 217 | 829 | 429.2 | 2,331 | 3,496 |
| AI-agent memory: search the stored episodes for two words (`recall`) | OliviaDB at 398d332 | 479 | 13.81 | 88.75 | 93.57 | 362 | 880 | 0.0 | – | 404 |
| AI-agent memory: store an episode with one fact (`remember`) | OliviaDB at 398d332 | 3,133 | 4.44 | 11.67 | 312.34 | 133 | 1,246 | 1,230.2 | – | – |

cdc OliviaDB: 1,069,000 changes in 20.0 s = 53,409 changes/s (1 consumer, batches of 1000), CPU 63 %

On this suite the closed-loop numbers barely moved. Payments read 5 838/s before and 3 949/s
after in the full runs, but the "after" run had the busier host (load 20-25 against 6-12);
rerun side by side on the same data (`ab.jsonl`) they are equal within noise: 5 757 before,
5 533/s after (so payments are nearer 90 % of PostgreSQL's 6 326/s than the 62 % above). The page of customers gained 75 % once the store
had grown (1 116 against 1 934/s in `ab.jsonl`, after the full runs had added payments and
episodes). Lookup's open-loop rate at p99 10 ms went from 7 131 to 16 104/s, measured under
the two runs' different host loads. The REMEMBER
fix matters as the vocabulary grows (on a loaded development machine, with some 50 000
episodes, REMEMBER went from about 400 to 3 500 per second); the suite's 20 000 episodes are
not enough to show it.

### Open items found by this benchmark

1. ~~Flushes and compactions in the committing thread: write stalls of hundreds of
   milliseconds.~~ Background flushes and compactions (below, "Write stalls"). Left: a
   memtable switch still creates the next log (a file and a directory sync) and an
   install still syncs the manifest under the tree's lock, 10-20 ms each in the Docker VM.
2. JSON rendering and per-node seeks make native reads CPU-bound. Path and time text are
   now written without the formatting machinery (below, "Native read rendering"); building
   the answer as a JSON value tree and opening each stored value remain.
3. RECALL's vector channel is a brute-force scan. Exact still, but about 15 times faster
   (below, "Vector search"); an approximate index for millions of vectors is open.
4. ~~No relative update (`balance = balance - x`) in native transactions: a payment is a
   read and a conditional write.~~ `"add"` in an update (below, "Payments with a relative
   update").
5. The SQL projection does not serve native aggregates.
6. The open loop at a quarter of the closed loop's throughput sometimes falls behind by
   seconds (median latency in seconds at low CPU), for counters most often, with the
   engine of either build (below). Not explained yet; a commit waiting at the engine's
   limits is ruled out for the runs traced.

## Write stalls: flushes and compactions in the background (2026-12-02)

The engine (`Options::background`, on by default; `open/crates/oliviadb-core/src/db.rs`)
now turns a full memtable into an immutable one that readers still see while a background
thread writes it as a table; compactions run on a second thread. The committing thread
only switches to a new memtable and log. Finished work is installed in the manifest by the
next commit. A writer waits only at two documented limits: two memtables waiting for their
flush (`max_immutable_memtables`), or twelve tables on level 0 (`l0_stop_trigger`).
Crashes during a background flush, after its table is written but before it is installed,
and during a compaction are tested (`open/crates/oliviadb-core/tests/background.rs`).

**The engine alone** (`cargo bench -p oliviadb-core --bench commit_latency`): one tree,
1 000 000 payment-like commits (two keys, about 200 bytes) without a per-commit sync, on the
host's file system (APFS; the host's load average 21 to 34). Two runs each:

| mode | commits/s | p50 ms | p99.9 ms | p99.99 ms | max ms | commits over 10 ms | over 100 ms |
|---|---:|---:|---:|---:|---:|---:|---:|
| in the committing thread (before) | 168 307 / 165 333 | 0.003 | 0.013 / 0.015 | 0.042 / 0.044 | 408.5 / 410.1 | 30 / 30 | 6 / 7 |
| background (after) | 232 139 / 231 403 | 0.003 | 0.017 / 0.019 | 4.653 / 4.414 | 17.2 / 19.0 | 6 / 3 | 0 / 0 |

Every flush (30) cost a commit over 10 ms before; after, what is left over 10 ms are the
syncs a memtable switch and an install still make under the lock (open item 1). The
p99.99 rose from 0.04 to 4-5 ms: those same syncs, and the background threads competing
with the writer for the CPU.

**In the containers** (`bench/run.sh` with `WORKLOADS="payment-cas counter remember"
TARGETS=olivia`, the image before, 3d8d43e, and after, d20cc03, run alternately twice; raw
records `bench/published/2026-12-02/stalls-{1,2}-{before,after}.*`). The host was busy and
its load changed between runs (load average before each run in the table):

| workload | round | build | host load (1, 5, 15 min) | ops/s (16 clients) | p50 ms | p99 ms | p99.9 ms | max ms | max rate, p99 ≤ 10 ms | p99 ≤ 50 ms |
|---|---|---|---|---:|---:|---:|---:|---:|---:|---:|
| Payment, read-then-conditional-write form (`payment-cas`) | 1 | before | 31.8 19.9 23.6 | 5,191 | 2.72 | 10.34 | 38.47 | 458 | 1,298 | 1,298 |
| Payment, read-then-conditional-write form (`payment-cas`) | 1 | after | 9.3 15.0 23.7 | 5,959 | 2.58 | 5.56 | 14.01 | 53 | – | – |
| Payment, read-then-conditional-write form (`payment-cas`) | 2 | before | 11.7 19.3 22.2 | 5,803 | 2.63 | 4.49 | 13.06 | 426 | – | 1,451 |
| Payment, read-then-conditional-write form (`payment-cas`) | 2 | after | 28.1 22.9 23.9 | 5,699 | 2.71 | 4.97 | 15.07 | 54 | 1,425 | 1,425 |
| Increment a shared counter under contention (16 counters) (`counter`) | 1 | before | 31.8 19.9 23.6 | 8,105 | 1.75 | 6.95 | 14.97 | 332 | – | – |
| Increment a shared counter under contention (16 counters) (`counter`) | 1 | after | 9.3 15.0 23.7 | 10,317 | 1.50 | 3.40 | 10.02 | 45 | 2,579 | 2,579 |
| Increment a shared counter under contention (16 counters) (`counter`) | 2 | before | 11.7 19.3 22.2 | 7,882 | 1.71 | 8.18 | 21.88 | 339 | – | – |
| Increment a shared counter under contention (16 counters) (`counter`) | 2 | after | 28.1 22.9 23.9 | 5,664 | 1.74 | 26.07 | 49.37 | 94 | – | – |
| AI-agent memory: store an episode with one fact (`remember`) | 1 | before | 31.8 19.9 23.6 | 776 | 15.30 | 65.32 | 434.33 | 441 | – | – |
| AI-agent memory: store an episode with one fact (`remember`) | 1 | after | 9.3 15.0 23.7 | 3,255 | 2.75 | 36.30 | 61.84 | 186 | – | – |
| AI-agent memory: store an episode with one fact (`remember`) | 2 | before | 11.7 19.3 22.2 | 3,104 | 4.64 | 9.62 | 290.30 | 417 | – | – |
| AI-agent memory: store an episode with one fact (`remember`) | 2 | after | 28.1 22.9 23.9 | 5,800 | 2.36 | 10.81 | 50.74 | 161 | – | 1,450 |

What holds across both rounds: the longest wait of the closed loop fell from 330-460 ms to
45-190 ms, and REMEMBER's p99.9 from 290-434 ms to 51-62 ms. Throughput and p99 moved with
the host's load more than with the build (the counter's worst p99, 26 ms, is the "after"
run at the higher load). The open-loop rates are not a reliable comparison on this host:
several steps fell behind by seconds with either build (open item 6), and which steps did
changed from run to run. With a tracing build (not published) no commit waited 20 ms or
more at the engine's limits during these workloads.

## Payments with a relative update (2026-12-02)

An update takes `"add"` now (`docs/network-api.md`): `{"op": "update", "path": ..., "add":
{"balance": "-1.25"}}` adds to the current value inside the transaction, as PostgreSQL's
`balance = balance - x`. The workload `payment` is one request (the update and the new
transaction's insert); `payment-cas` is the former two-request form (read, then a write
conditional on the version read). One run of `bench/run.sh` with `WORKLOADS="payment
payment-cas counter remember"`, build 5255025, the host's load average 13.6 / 30.7 / 30.2
before it; raw records `bench/published/2026-12-02/relative.*` (on PostgreSQL the two
payment workloads are the same transaction):

| workload | target | ops/s (16 clients) | p50 ms | p99 ms | p99.9 ms | CPU % | mem MiB | written MiB | max rate, p99 ≤ 10 ms | p99 ≤ 50 ms |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Payment: insert a transaction and update the balance, in one transaction (`payment`) | PostgreSQL | 6,162 | 2.51 | 4.84 | 9.65 | 146 | 599 | 562.7 | – | – |
| Payment: insert a transaction and update the balance, in one transaction (`payment`) | OliviaDB | 6,854 | 2.12 | 5.10 | 11.33 | 202 | 934 | 305.2 | – | – |
| Payment, read-then-conditional-write form (`payment-cas`) | PostgreSQL | 5,494 | 2.57 | 9.07 | 13.96 | 131 | 622 | 429.2 | 4,636 | 4,636 |
| Payment, read-then-conditional-write form (`payment-cas`) | OliviaDB | 6,167 | 2.53 | 4.40 | 12.80 | 236 | 948 | 267.0 | – | 1,542 |
| Increment a shared counter under contention (16 counters) (`counter`) | PostgreSQL | 15,920 | 0.90 | 2.57 | 5.39 | 155 | 643 | 734.3 | 3,980 | 3,980 |
| Increment a shared counter under contention (16 counters) (`counter`) | OliviaDB | 10,254 | 1.48 | 3.75 | 14.68 | 167 | 1,068 | 495.9 | – | – |
| AI-agent memory: store an episode with one fact (`remember`) | PostgreSQL | 5,097 | 2.88 | 7.02 | 23.53 | 170 | 666 | 581.7 | 1,911 | 1,911 |
| AI-agent memory: store an episode with one fact (`remember`) | OliviaDB | 864 | 15.54 | 59.48 | 81.43 | 36 | 1,276 | 228.9 | – | – |

* **Payments**: in one request OliviaDB posted 6 854 payments per second against
  PostgreSQL's 6 162 in the same run (111 %), with p99 5.1 against 4.8 ms, writing about
  half the bytes (305 against 563 MiB). The two-request form did 6 167 per second.
* The open-loop columns show this host's noise on both sides: PostgreSQL's `payment` failed
  p99 50 ms at its first step (1 541/s, p99 300 ms) while the same transaction as
  `payment-cas` held 4 636/s; OliviaDB's `payment` failed at 1 713/s (p99 142 ms).
* **REMEMBER** varies between runs far more than the others (776 to 5 800 per second over
  the runs of this page, CPU 36 % in this one: it waited, not computed). Not explained yet
  (open item 6 may be the same cause).

## Vector search: contiguous vectors, an 8-bit scan, exact results (2026-12-02)

RECALL's vector channel (and agent state's vector search) scored every vector of the
tenant in floats, the vectors being separate allocations in a hash map. Now
(`open/crates/oliviadb-memory/src/text.rs`, `VecIndex`) the vectors lie back to back, with an
8-bit copy and a scale per vector. A search quantizes the query too, scans the 8-bit copies
with integer dot products, then scores in floats, in the order of the approximate scores,
until no remaining vector can reach the k-th exact score. The bound
|q·x − q̃·x̃| ≤ |q|·s·√d/2 + t·√d/2·|x̃| (s, t the scales of vector and query) makes the
result the exact one: the same ids, scores and order as scoring every vector, which a unit
test checks with filters, ties, removals, replacements, near-duplicates closer than the
quantization error and vectors of another length, and the benchmark checks for every query.

`cargo bench -p oliviadb-memory --bench vector_search` (90 000 random unit vectors of 384
dimensions, top 100, 50 queries; the host loaded by other builds):

| layout | per query |
|---|---:|
| map of vectors, floats (before) | 21.5 ms |
| contiguous, floats (exact scan) | 3.0 ms |
| contiguous, 8-bit scan and exact rescoring (now) | 1.4 ms |

The earlier container measurement (RECALL about 60 per second at about 90 000 episodes and
claims, 16 clients) was bound by that scan; the container runs below ("In the containers:
vector search and native reads") measure this build. What is left open: the scan is still linear in the number of vectors; for millions
an approximate index (with its recall measured against this exact search) is the next step.

## Native read rendering (2026-12-02)

`cargo bench -p oliviadb-server --bench native_read` reads in process, without HTTP or
TLS (`native::handle`), and serializes each answer as the server sends it: a page of 100
customers, and one customer's subtree of 111 nodes (10 accounts of 10 transactions, whose
keys hold a timestamp). A profile of the subtree read (macOS `sample`) showed about 40 % of
the time in allocation and copying; per node, the path text (with each key's timestamp
written by `format!`) was the largest single part of rendering, then opening the stored
value (decryption, decoding by layout), then the JSON value tree and its serialization.

Path text is now written into one string (`push_seg`, `pct_encode_into`), and dates and
timestamps digit by digit (`codec::push_date`, `timestamp_text`), each tested to give
exactly the earlier text (every byte value for the percent-encoding; years before 0 and
after 9999, the ends of a day for the times). Before and after, interleaved, three runs
each (2 000 customers; the host loaded by other builds):

| read | before | after |
|---|---:|---:|
| page of 100 records | 292 / 257 / 259 µs | 251 / 267 / 243 µs |
| subtree of 111 nodes | 422 / 376 / 381 µs | 310 / 355 / 309 µs |

About a sixth off a subtree read, little off a page. What is left is structural: the
answer is built as a `serde_json::Value` tree (a map per node, keys as owned strings) and
then serialized; writing the JSON directly from the decoded fields, and opening only the
values a profile shows, are the next steps. The container runs below show no gain from it
at the client.

## In the containers: vector search and native reads (2026-12-02)

`bench/run.sh` with `TARGETS=olivia WORKLOADS="recall dossier page"`, the image before
(build 5255025, the last one without the two changes above) and after (build 1128eb1,
with both), run alternately twice in a window when nothing else of ours ran; the host
still carried the owner's applications and an emulator using about one core. Each run
started from empty volumes with the usual data (10 000 customers, 20 000 episodes). Raw
records: `bench/published/2026-12-02/window-{1,2}-{before,after}.*` (their `checkout` line
names the harness's checkout, not the image's build). Host load average before each run in
the table:

| workload | round | build | host load (1, 5, 15 min) | ops/s (16 clients) | p50 ms | p99 ms | p99.9 ms | CPU % | max rate, p99 ≤ 10 ms | p99 ≤ 50 ms |
|---|---|---|---|---:|---:|---:|---:|---:|---:|---:|
| AI-agent memory: search the stored episodes for two words (`recall`) | 1 | before | 10.46 24.89 33.09 | 662 | 10.07 | 83.31 | 88.58 | 366 | – | 558 |
| AI-agent memory: search the stored episodes for two words (`recall`) | 1 | after | 11.47 14.30 23.90 | 2,870 | 2.72 | 55.76 | 65.10 | 367 | 2,422 | 2,422 |
| AI-agent memory: search the stored episodes for two words (`recall`) | 2 | before | 10.41 12.14 18.79 | 656 | 10.17 | 82.17 | 96.81 | 365 | – | 553 |
| AI-agent memory: search the stored episodes for two words (`recall`) | 2 | after | 14.38 18.37 19.84 | 2,851 | 2.74 | 57.59 | 64.95 | 359 | 1,604 | 2,405 |
| Read a customer with its accounts and the last 100 transactions of each (`dossier`) | 1 | before | 10.46 24.89 33.09 | 1,279 | 8.68 | 47.78 | 56.13 | 365 | – | 1,079 |
| Read a customer with its accounts and the last 100 transactions of each (`dossier`) | 1 | after | 11.47 14.30 23.90 | 1,295 | 8.69 | 46.32 | 54.03 | 363 | – | 1,092 |
| Read a customer with its accounts and the last 100 transactions of each (`dossier`) | 2 | before | 10.41 12.14 18.79 | 1,288 | 9.03 | 44.58 | 50.24 | 362 | – | 1,086 |
| Read a customer with its accounts and the last 100 transactions of each (`dossier`) | 2 | after | 14.38 18.37 19.84 | 1,346 | 8.64 | 43.59 | 49.56 | 363 | – | 757 |
| List customers, 50 per page (`page`) | 1 | before | 10.46 24.89 33.09 | 5,231 | 1.83 | 39.38 | 48.30 | 365 | 4,414 | 4,414 |
| List customers, 50 per page (`page`) | 1 | after | 11.47 14.30 23.90 | 5,041 | 1.86 | 39.89 | 47.56 | 365 | 4,254 | 4,254 |
| List customers, 50 per page (`page`) | 2 | before | 10.41 12.14 18.79 | 5,254 | 1.84 | 37.55 | 48.33 | 362 | 2,956 | 2,956 |
| List customers, 50 per page (`page`) | 2 | after | 14.38 18.37 19.84 | 5,404 | 1.83 | 36.03 | 44.49 | 364 | 4,560 | 4,560 |

* **RECALL**: 656-662 per second before, 2 851-2 870 after, in both rounds (about 4.3
  times), p50 from 10.1 to 2.7 ms, p99 from 82-83 to 56-58 ms. The container is at its
  4 CPUs in both builds, so the 8-bit scan freed CPU that now goes to more requests.
  Before, no open-loop rate held p99 10 ms; after, 1 604 and 2 422 per second did.
* **Native reads** (`dossier`: one customer's subtree; `page`: a page of customers):
  no change beyond the noise between rounds (dossier 1 279-1 346, page 5 041-5 404 per
  second, both builds at 4 CPUs). The sixth taken off a subtree's rendering in process
  (above) is not where the time goes behind HTTP and TLS with 16 clients. Profiling the
  server in the container under this load is the next step; until then the JSON tree and
  value decoding work above is not justified by these numbers.
* The open-loop columns again moved with the run more than with the build (dossier's
  `p99 ≤ 50 ms` rate 757 in one "after" run, 1 079-1 092 in the others; page's 2 956 in
  one "before" run).

# DL/I calls on every call path, checked against PostgreSQL

**In short.** Data described by a DBD/PSB, read and written by DL/I calls on the four ways a
program reaches OliviaDB, and the same calls mapped to SQL on PostgreSQL (first run,
2026-12-05, one host):

* **Every call gave the same status code and the same I/O area** on all four paths as on the
  PostgreSQL mapping: 335 001 calls per path with one program, 1 010 016 with 16.
* **Reads**: one program's GU of a root takes 1.9 µs in process, 2.5 µs through the local call
  path (poll), 7 µs (wake), 33 µs over TCP; PostgreSQL's SELECT of the same row 200-300 µs
  (its container, through Docker's network). With 16 programs the local call path (poll)
  answers 376 000 GUs a second, PostgreSQL 28 700.
* **Writes are bound by the flush, and OliviaDB's sync points are not grouped**: every
  sync point waits for its own `F_FULLFSYNC` (4 ms on this machine), so OliviaDB commits
  about 248 units of work a second **whatever the number of programs**; PostgreSQL, whose
  flush inside Docker's VM costs 67 µs and which groups commits, 800-2 000 with one program and
  7 700-10 400 with 16. The flushes do not give the same guarantee (below), so the write rows
  compare two durability settings as much as two engines. Grouping DL/I sync points is open.
* **To rerun**: `docker compose -f bench/compose.yml up -d --wait postgres`, then
  `OLIVIADB_BENCH_PG=postgres://bench:bench@127.0.0.1:55432/bench cargo bench -p oliviadb-ops --bench dli_workloads`
  (about 13 minutes; it exits 1 and names the call when any call differs).

## What is measured

The data: a HIDAM database (a root of 60 bytes, two orders of 40 under each root, three items
of 24 under each order) with a secondary index on a root field (`XDFLD`, through a PCB with
`PROCSEQ`), and an HDAM database of roots placed by OliviaDB's own randomizing module
`OLVHASH1`; 5 000 roots in each, 50 000 segments in all. The program's PSB has `PROCOPT=AP`
on the HIDAM database, so path calls are allowed.

| workload | the calls of one operation |
|---|---|
| GU root (HIDAM), GU root (HDAM) | GU with the root's key |
| GU path `*D` (3 levels) | GU with `D` on the root and the order: the three segments in one I/O area |
| GU root + GNP to GE | GU of a root, then unqualified GNP until GE: 10 calls |
| GN pass, GU to GB | GU of the first root, then unqualified GN until GB: the whole database, each call timed |
| GU via XDFLD | GU with the indexed field, through the index PCB |
| GHU+REPL+sync | GHU of an item, REPL, sync point |
| ISRT+sync | ISRT of a new item under a given order, sync point |
| GHU+DLET+sync | GHU of that item, DLET, sync point (the database is as loaded again) |

Each workload runs 20 000 operations (the three that end in a sync point 2 000), split over
the programs; programs pick random roots of their own share, so that concurrent updates give
the same results everywhere. After the REPL workload every item is put back as loaded,
outside the measurement, so each path starts each workload from the same data. Each
operation is timed; the table gives its p50, p99 and p99.9 and the operations a second over
the workload's wall time.

The four paths: **in process** (the program's calls go straight to the engine of the server
process); **TCP** (`oliviadb serve`'s DL/I protocol over loopback); **local, wake** and
**local, poll** (the local call path's shared-memory slot, the server woken by a semaphore or
polling it; [operations](operations.md#the-local-call-path)).

**The PostgreSQL mapping** (`bench/compose.yml`'s container): one table per segment type,
the concatenated key as primary key, a foreign key to the parent's row, a unique index on the
indexed field; each DL/I call is one SQL statement (a `BEGIN` goes in the same round trip as
the first statement of a unit of work), each sync point a `COMMIT`. GN is the next row in the
order of the concatenated key over the three tables, GNP the same bounded by the parent's key,
the path call a join that concatenates the three rows.

**The checker.** Every call's status code and I/O area, on each path, must equal the
mapping's. The mapping's status codes and order are taken from the manuals, not from
OliviaDB: GE when a GU or GNP finds nothing, GB when GN reaches the end of the database, GA
when an unqualified GN or GNP crosses into a higher level, DA when a REPL or DLET changes the
key field, II for an existing segment; roots of a HIDAM database in ascending key sequence,
dependents in hierarchic sequence, a path call's segments concatenated in the I/O area
(Application Programming APIs, SC19-3647-04, "GN/GHN call", "GNP/GHNP call", "ISRT call",
"DLET call", "D command code"; Messages and Codes, Volume 4, GC19-4243-03, "DL/I status
codes"; pages in the bench's source). The first trial runs found two mistakes in the mapping
(no GA, a DLET with an empty I/O area); OliviaDB answered both as the manuals say (GA; DA,
nothing deleted), and the mapping was corrected.

## The setup

* **Machine**: one Apple M3 Max laptop (14 cores, 36 GiB, macOS). OliviaDB's server runs in
  the benchmark's process on the host; PostgreSQL 16.6 in its container (4 CPUs, 2 GiB,
  `bench/postgres/postgresql.conf`, `fsync` and `synchronous_commit` on), reached over
  Docker's port forwarding without TLS. The PostgreSQL rows therefore include Docker's
  network hop, which the OliviaDB rows do not; compare the TCP row with them, not the
  in-process one.
* **Durability**: both flush at each sync point, but not alike. OliviaDB syncs its log with
  `F_FULLFSYNC`, which on macOS asks the drive to write its cache to stable storage: 4.04 ms
  an 8 kB write here (248 a second, a 2-second loop of `pwrite` and `fcntl(F_FULLFSYNC)`).
  PostgreSQL's `fdatasync` inside Docker's Linux VM takes 67 µs (`pg_test_fsync` in the
  container); what reaches the Mac's drive by then is up to the VM's disk.
* **Load**: the host's 1-minute load average was 3.3 when the run started; three other
  containers used 11 % of one core together. A test run outside the benchmark started
  during the 16-program runs of the local call path (load 14.7 at the end): those rows,
  the write rows above all, carry it.
* **Build**: core `fd9d07c` (main `3741df8` and the benchmark), release profile. Raw output:
  `bench/published/2026-12-05/dli-run1.txt` and `.env`.

## The numbers (first run, 2026-12-05)

One program (p50 / p99 in µs; operations a second):

| workload | in process | local, poll | local, wake | TCP | PostgreSQL |
|---|---|---|---|---|---|
| GU root (HIDAM) | 1.9 / 6.6; 393 885 | 2.5 / 3.7; 383 847 | 7.1 / 12.8; 134 463 | 32.8 / 69.0; 28 518 | 284 / 7 698; 1 921 |
| GU root (HDAM) | 1.7 / 2.4; 557 013 | 2.2 / 3.4; 423 030 | 6.9 / 12.7; 137 987 | 31.9 / 63.5; 29 907 | 297 / 14 721; 1 007 |
| GU path `*D` | 3.2 / 7.9; 273 978 | 3.7 / 5.0; 262 956 | 9.0 / 18.2; 101 280 | 37.1 / 78.3; 25 634 | 1 154 / 28 350; 285 |
| GU root + GNP to GE (10 calls) | 14.2 / 21.2; 66 247 | 18.6 / 26.8; 50 519 | 73.8 / 118; 13 375 | 317 / 477; 3 053 | 2 083 / 53 602; 286 |
| GN pass (per call) | 1.4 / 2.1; 677 004 | 1.8 / 3.3; 522 424 | 7.4 / 15.5; 132 606 | 30.2 / 49.8; 31 822 | 208 / 304; 4 927 |
| GU via XDFLD | 5.3 / 7.2; 180 913 | 5.9 / 9.4; 163 623 | 11.9 / 21.5; 80 865 | 36.4 / 58.8; 26 473 | 199 / 370; 4 965 |
| GHU+REPL+sync | 16 963 / 35 035; 59 | 3 997 / 5 066; 248 | 7 946 / 28 374; 133 | 11 941 / 29 842; 84 | 674 / 7 035; 807 |
| ISRT+sync | 18 947 / 69 569; 46 | 4 002 / 4 584; 248 | 7 927 / 9 984; 155 | 12 189 / 24 993; 78 | 477 / 714; 2 027 |
| GHU+DLET+sync | 17 036 / 35 900; 56 | 4 122 / 8 663; 172 | 7 923 / 9 990; 155 | 7 999 / 22 196; 118 | 773 / 1 091; 1 250 |

16 programs (operations a second, all programs together; p99 in µs):

| workload | in process | local, poll | local, wake | TCP | PostgreSQL |
|---|---|---|---|---|---|
| GU root (HIDAM) | 200 986; 1 586 | 376 015; 377 | 149 851; 892 | 83 225; 666 | 28 681; 949 |
| GU root (HDAM) | 184 365; 1 282 | 404 562; 284 | 158 287; 799 | 87 128; 664 | 28 845; 965 |
| GU path `*D` | 128 509; 3 390 | 200 273; 601 | 93 081; 425 | 73 338; 791 | 28 772; 956 |
| GU root + GNP to GE | 23 382; 2 339 | 36 064; 2 140 | 18 599; 2 206 | 9 884; 8 041 | 2 907; 7 614 |
| GN pass (per call) | 250 989; 808 | 417 228; 187 | 149 590; 644 | 100 422; 602 | 26 905; 1 029 |
| GU via XDFLD | 88 781; 17 | 99 982; 362 | 52 316; 611 | 55 312; 1 110 | 26 291; 1 091 |
| GHU+REPL+sync | 248; 1 084 892 | 73; 297 112 | 94; 615 547 | 247; 96 024 | 7 745; 2 847 |
| ISRT+sync | 246; 632 032 | 89; 304 941 | 55; 609 812 | 247; 92 797 | 10 373; 2 770 |
| GHU+DLET+sync | 238; 849 098 | 67; 587 004 | 55; 662 111 | 227; 174 069 | 7 944; 2 676 |

## What the numbers say

* **The hop is the cost of a read.** The engine's own work for a GU is 1.5-2 µs; the local
  call path adds under 1 µs when the server polls and about 5 µs when it is woken, TCP
  about 30 µs. Through any path a one-program read is faster than the same
  row read from PostgreSQL (5 to 150 times), whose rows include Docker's network.
* **Sixteen programs in process contend for the engine**: the in-process path holds one
  lock per call, so its p99 rises to 1-3 ms and it answers fewer GUs than the local call
  path (poll), where the server's threads take the calls.
* **Sync points are serialized.** A DL/I sync point commits under the engine's lock and
  waits for its own flush: about 248 a second (one `F_FULLFSYNC` each) with one program or
  sixteen; with sixteen, each program waits for the others' flushes (p99 up to a second).
  PostgreSQL groups the commits of concurrent sessions into one flush. Grouping sync points
  (one flush for the units of work that are ready) is the change these rows ask for; it is
  open.
* **The one-program write rows vary between paths (4 to 19 ms a sync point) more than the
  paths differ**: the same flush, on a drive other processes were using. They need a second
  run in a quiet window before any of them is quoted alone.
* **PostgreSQL's first three one-program workloads have tails of 8-30 ms** that the later
  ones do not; the run started right after other work ended, and these rows are the first
  PostgreSQL ran. A second run will show whether they stay.

# DL/I programs and a DL/I-to-JDBC adapter on PostgreSQL

**In short.** The same Java program, the same calls and the same bank database described by a
DBD, on OliviaDB in the program's process, on OliviaDB's DL/I server, and on a DL/I-to-JDBC
adapter over PostgreSQL (2026-12-05, two rounds, the second in the reverse order):

* **Every call agreed**: the CRC of every program's status codes and I/O areas was the same on
  the three targets in both rounds.
* **In process OliviaDB wins with one program**: GU 24 times, dossier 4.4 times, GN sweep 1.5
  times, batch update 13 times as fast as the adapter. With 16 programs only GU (2.5-2.8 times)
  and nothing else.
* **Through the DL/I server the adapter wins everything**: one round trip per DL/I call
  against batched keyset reads, and about twice PostgreSQL's server CPU per call.
* **To rerun**: `bench/dli-jdbc/run.sh` (its README; about 45 minutes).

## The adapter

No DL/I-to-relational product we know of publishes its SQL mapping, so this is OliviaDB's own
reference adapter (`bench/dli-jdbc/src/main/java/bench/DliJdbc.java`, `schema.sql`), built as a
migration team would build it:

| DL/I | the adapter's SQL |
|---|---|
| segment types | one table each, with its parents' keys; the primary key is the hierarchic path; keys in the C collation |
| GU | a prepared `SELECT data` by the full key |
| GHU | the same `FOR UPDATE`, which opens the transaction |
| unqualified GN | a keyset read in hierarchic order over the three tables (`UNION ALL`, each `WHERE (keys) > (position) ORDER BY` the path), 64 rows per round trip, the next GNs served from them |
| GN/GHN on a segment type | the same keyset read on that table |
| GNP | the keyset read bounded by the parent the last GU set, 64 rows per round trip |
| REPL | a prepared `UPDATE` by the held segment's key |
| sync point | `COMMIT` |
| connections | one per program from a HikariCP pool |

Its status codes follow the manuals (GE, GB, GA; IMS Messages and Codes, Volume 4,
GC19-4243-03, "DL/I status codes"; Application Programming APIs, SC19-3647-04, "GN/GHN call",
"GNP/GHNP call").

## The setup

* **Data**: `bench/dli-jdbc/lib/BANKDB.dbd`, HIDAM: 50 000 customers (200 bytes), 2 accounts
  each (120), 10 transactions per account (80): 1 150 000 segments, about 100 MB.
* **Workloads**: `gu` (40 000 GUs), `gn-sweep` (unqualified GN through the database, each
  program its share, each call timed), `gnp-dossier` (10 000 times a GU and GNP to GE: 24
  calls), `online-mix` (20 000: 60 % GU, 20 % dossier, 20 % GHU + REPL + sync point),
  `batch-update` (one program: GHN through all 100 000 accounts, REPL, sync point every 1 000).
  Each target first made one untimed GN pass (warm caches).
* **Targets**: `olivia-local`, the Java binding with `liboliviadb_dli` built from main
  `01a469c` in the program's JVM, the store on the host; `olivia-server`, the image
  `oliviadb:bench-01a469c` (4 CPUs, 2 GiB, 512 MB cache), the binding in client mode, one
  connection per program, native protocol with TLS; `pg`, PostgreSQL 16.6 with the same
  limits and `bench/postgres/postgresql.conf`, TLS. The driver runs on the host; both
  containers are reached through Docker's port forwarding.
* **Durability**: on for all. `olivia-local` syncs with `F_FULLFSYNC` on the host's drive
  (4 ms); the containers sync inside Docker's VM (PostgreSQL's `fdatasync` 67 µs there).
* **Host**: Apple M3 Max, 14 cores; load average 1.4 at the start, four other containers
  using 9-10 % of one core together (59 % before the last target of round 2).
* **Raw records**: `bench/published/2026-12-05/dli-jdbc.{jsonl,env,load.jsonl}`;
  `python3 bench/dli-jdbc/compare.py` prints the full table.

## The numbers

Round 1 / round 2, operations a second; p50 and p99 in µs (round 1); server CPU per
operation (µs, `docker stats`) and the driving process's CPU per operation (µs; in process it
holds the engine).

| workload | programs | target | ops/s r1 / r2 | p50 / p99 | server CPU | process CPU |
|---|---|---|---|---|---|---|
| gu | 1 | in process | 111 516 / 99 992 | 8.0 / 15.5 | | 10.6 |
| gu | 1 | DL/I server | 3 442 / 3 447 | 280 / 413 | 62.8 | 33.4 |
| gu | 1 | adapter | 4 584 / 4 254 | 214 / 339 | 31.3 | 28.7 |
| gu | 16 | in process | 70 219 / 77 181 | 15.1 / 3 607 | | 18.4 |
| gu | 16 | DL/I server | 18 994 / 18 997 | 801 / 1 594 | 140.9 | 29.0 |
| gu | 16 | adapter | 28 128 / 27 700 | 553 / 977 | | 31.3 |
| gnp-dossier | 1 | in process | 8 460 / 8 410 | 119 / 148 | | 132.0 |
| gnp-dossier | 1 | DL/I server | 151 / 151 | 6 478 / 8 613 | 1 436 | 630.6 |
| gnp-dossier | 1 | adapter | 1 934 / 1 901 | 501 / 750 | 90.2 | 77.0 |
| gnp-dossier | 16 | in process | 4 760 / 5 496 | 3 229 / 6 085 | | 290.9 |
| gnp-dossier | 16 | DL/I server | 828 / 831 | 19 167 / 23 360 | 2 875 | 594.0 |
| gnp-dossier | 16 | adapter | 12 539 / 13 189 | 1 200 / 3 233 | | 59.6 |
| gn-sweep (calls) | 1 | in process | 219 620 / 219 323 | 4.4 / 6.3 | | 4.7 |
| gn-sweep (calls) | 1 | DL/I server | 3 634 / 3 604 | 265 / 397 | 58.9 | 26.0 |
| gn-sweep (calls) | 1 | adapter | 148 165 / 144 141 | 0.0 / 392 | 2.3 | 1.3 |
| gn-sweep (calls) | 16 | in process | 120 672 / 142 993 | 7.9 / 896 | | 11.7 |
| gn-sweep (calls) | 16 | DL/I server | 19 926 / 20 055 | 765 / 1 556 | 118.1 | 24.2 |
| gn-sweep (calls) | 16 | adapter | 991 559 / 981 383 | 0.0 / 840 | | 1.0 |
| online-mix | 1 | in process | 1 113 / 1 105 | 59 / 4 793 | | 159.6 |
| online-mix | 1 | DL/I server | 878 / 867 | 226 / 5 724 | 285.5 | 81.5 |
| online-mix | 1 | adapter | 2 796 / 3 427 | 224 / 875 | 54.9 | 54.7 |
| online-mix | 16 | in process | 1 042 / 1 074 | 4 648 / 93 688 | | 266.5 |
| online-mix | 16 | DL/I server | 2 960 / 2 910 | 1 177 / 25 454 | 641.9 | 140.8 |
| online-mix | 16 | adapter | 17 175 / 17 261 | 611 / 2 485 | | 42.0 |
| batch-update | 1 | in process | 56 480 / 51 086 | 12.0 / 22.4 | | 14.4 |
| batch-update | 1 | DL/I server | 1 790 / 1 764 | 541 / 782 | 120.2 | 55.9 |
| batch-update | 1 | adapter | 4 155 / 4 126 | 228 / 583 | 39.1 | 27.2 |

(Blank server CPU: the 16-program run ended before `docker stats` returned a sample.)

## What the numbers say

* **The hop decides.** In process a GU costs 8 µs of the JVM's time; through either
  container it costs 210-280 µs, most of it Docker's port forwarding and TLS. The adapter
  hides the hop for GN and GNP by reading 64 rows per round trip (a GN served from its
  buffer takes under 1 µs, hence p50 0.0); OliviaDB's client mode sends every call alone,
  so a dossier is 24 round trips (151 a second against 1 934). Prefetching for unqualified
  GN and GNP in the client is the change these rows ask for; it is open.
* **The DL/I server's CPU per call is about twice PostgreSQL's per statement** (GU: 63 µs
  against 31 µs of server CPU; GN: 59 µs per call against 2.3 µs per row of a batch). Where
  that time goes is not yet profiled.
* **Sixteen programs in one process contend for the engine's lock**: p99 of a GU 3.6 ms, and
  sweeps and dossiers slower than with one program. Sixteen separate programs through the
  server do scale (GU 3 442 to 18 994).
* **Updates with a commit each favour PostgreSQL**: OliviaDB's sync points are flushed one at
  a time (the DL/I part above: about 248 a second on this drive), PostgreSQL groups commits.
  The batch run, one commit per 1 000 updates, shows the engine itself: 56 480 updates a
  second in process against the adapter's 4 155.
* **The hypothesis "OliviaDB reads are about 8 times as fast as a DL/I-to-JDBC adapter"**
  holds for one program in process (24 times for GU, 4.4 for a dossier) and does not hold
  through the server or for sweeps and dossiers with 16 programs.

# Final measurements of 2026-12-08: protocols, DL/I and PostgreSQL

The last full series, on `main` after release 0.3.0 plus the benchmark commits of branch
`bench-final` (HTTP rate limits switch for the image, SQL targets and MCP data reads in the
protocol harness, `bench/quiet.sh`). Every number of [OliviaDB against
PostgreSQL](performance.md) comes from here. Raw records: `bench/published/2026-12-08/`.

## The machine and what else ran

* Apple M3 Max (14 CPUs given to Docker's VM, 8 GiB); macOS host; the load generator, the
  in-process DL/I runs and the protocol server run on the host, PostgreSQL and the OliviaDB
  container in Docker's VM (4 CPUs, 2 GiB each, named volumes on the same VM disk).
* Other things on the machine: three unrelated containers (about 10 to 65 % of a core between
  them) and, during the day, another job's builds (rustc, 10 to 12 cores for tens of minutes).
  A first attempt of the series ran into those builds (load averages up to 185) and was thrown
  away whole. In the final series every measured run waited for the rest of the machine to be
  quiet (under 1.5 cores in three samples 5 s apart: `bench/quiet.sh`, longest wait 97 s); the
  waits and the load averages are in the `.load.jsonl` files.
* **Sync cost of the data volumes** (the fsync probe: 300 writes of 8 KiB with `oflag=dsync`
  on each volume, the same for both): 0.80 s PostgreSQL and 0.90 s OliviaDB before the DL/I
  run; 0.19 and 0.14 s before round 1 and 0.08 and 0.09 s before round 2 of the PostgreSQL
  comparison. The two volumes always agree with each other and move together over the day by a
  factor of 10, which is why round 1 of `payment` (PostgreSQL 1,233 a second, OliviaDB over
  HTTP 487) is not comparable with round 2 (6,549 and 9,246) and both are shown.
* The host's own full flush (`F_FULLFSYNC`, what Rust's `sync_data` does on macOS) takes 4.9 ms
  an 8 KiB write; a plain `fsync` 0.09 ms. In-process and host-side runs therefore pay 50
  times the sync cost of the containers per commit. The comparison tables say where this
  matters.

## The fair commit comparison

Both engines in containers on the same Linux VM disk, PostgreSQL with
`wal_sync_method=fdatasync` (stated in `bench/postgres/postgresql.conf`; the Linux default)
and OliviaDB syncing its log with `sync_data` (fdatasync on Linux), the probe above recorded
in each `.env`. The rows that carry it are the committed writes of the PostgreSQL comparison
(`payment`, `remember`, `counter`) and the DL/I server against the adapter (`online-mix`,
`batch-update`). Round 2, where both volumes synced fast (0.09 s probe), is the clean one:
native `payment` 7,297 a second against PostgreSQL's 6,549 (1.1 times, p99 4.8 against 3.7 ms),
HTTP 9,246 (1.4 times); `remember` over HTTP 5,247 against 6,507 (0.8 times); through the DL/I
server `online-mix` at 16 programs 11,166 against the adapter's 17,196 (0.65 times) and
`batch-update` 1,907 against 4,005 (0.5 times). Group commit of sync points is in `main`
(5bd2f63); this series does not isolate its effect. The batch update commits once per 1,000
updates, so its loss is not the commit: it is the round trips of the calls (probable, see
below).

## Native protocol and HTTP against PostgreSQL

`bench/run.sh` with `TARGETS="pg olivia olivia-native"` (round 1) and again with `ORDER=alt`
(round 2: targets and workloads reversed), 10,000 customers, 16 clients, 20 s closed loops and
the open-loop sweep, image `oliviadb:bench-6e810d2`. The headline is the native protocol; the
summary and chart are in [OliviaDB against PostgreSQL](performance.md). All closed-loop
rows (round 1 then round 2): `bench/published/2026-12-08/native-http-vs-pg-r1.jsonl`, `-r2.jsonl`
(`python3 bench/table.py --summary` prints them).

Notes on the comparison:

* **HTTP `dossier` ran at 3.4 to 3.9 thousand reads a second** and HTTP `page` at 14.3 to
  16.4 thousand. The 2 December figures previously cited as a baseline were from the
  native-protocol column, not HTTP, so they do not show an HTTP regression. The native
  protocol ran the dossier at 10.4 to 13.0 thousand reads a second in this series.
* The HTTP dossier's 44 ms p99 came from Nagle's algorithm interacting with delayed ACKs
  when the server wrote the response head and body separately. Commit `76fe70f` enabled
  `TCP_NODELAY` on accepted HTTP connections. In a separate A/B rerun, dossier p99 fell to
  11.7–12.7 ms; dossier throughput and the page read were unchanged.
* Over the native protocol the `remember` and `counter` workloads do not exist (agent state and
  memory are HTTP and MCP APIs).

## DL/I programs and the adapter, second run (2026-12-08)

`bench/dli-jdbc/run.sh`: 50,000 customers, programs 1 and 16, two rounds, image
`oliviadb:bench-6e810d2`, JNI library from the same source, all call checksums equal on the
three targets. Every row, with the server CPU per operation where the harness can read
the server's process (one program):

| Round | Workload | Programs | Target | ops/s | p50 µs | p99 µs | p99.9 µs | server CPU µs/op | client process CPU µs/op | calls/op |
|---|---|---:|---|---:|---:|---:|---:|---:|---:|---:|
| 1 | batch-update | 1 | olivia-local | 58,337 | 11.8 | 22.6 | 4047.8 |  | 14.6 | 2.0 |
| 1 | batch-update | 1 | olivia-server | 1,910 | 506.5 | 743.3 | 2502.2 | 95.0 | 56.0 | 2.0 |
| 1 | batch-update | 1 | pg | 3,910 | 239.5 | 844.9 | 1181.2 | 38.6 | 38.3 | 2.0 |
| 1 | gn-sweep | 1 | olivia-local | 215,549 | 4.4 | 6.7 | 15.8 |  | 4.8 | 1.0 |
| 1 | gn-sweep | 1 | olivia-server | 73,426 | 4.3 | 543.1 | 678.6 | 3.7 | 6.2 | 1.0 |
| 1 | gn-sweep | 1 | pg | 88,177 | 0.1 | 656.2 | 1132.3 | 2.4 | 5.7 | 1.0 |
| 1 | gn-sweep | 16 | olivia-local | 1,323,757 | 7.6 | 18.7 | 753.1 |  | 9.0 | 1.0 |
| 1 | gn-sweep | 16 | olivia-server | 252,061 | 1.6 | 2627.6 | 8329.7 | 5.2 | 2.4 | 1.0 |
| 1 | gn-sweep | 16 | pg | 852,794 | 0.0 | 987.8 | 1723.5 |  | 3.1 | 1.0 |
| 1 | gnp-dossier | 1 | olivia-local | 8,430 | 119.5 | 146.9 | 177.5 |  | 131.9 | 24.0 |
| 1 | gnp-dossier | 1 | olivia-server | 1,403 | 683.8 | 1045.0 | 1773.4 | 176.4 | 151.9 | 24.0 |
| 1 | gnp-dossier | 1 | pg | 1,568 | 618.9 | 982.5 | 1673.2 | 93.7 | 181.3 | 24.0 |
| 1 | gnp-dossier | 16 | olivia-local | 50,718 | 233.7 | 1068.6 | 3754.0 |  | 244.8 | 24.0 |
| 1 | gnp-dossier | 16 | olivia-server | 5,341 | 2691.5 | 7414.0 | 9304.0 |  | 100.2 | 24.0 |
| 1 | gnp-dossier | 16 | pg | 12,309 | 1247.5 | 2416.0 | 5718.0 |  | 117.9 | 24.0 |
| 1 | gu | 1 | olivia-local | 112,679 | 8.0 | 16.6 | 22.8 |  | 10.4 | 1.0 |
| 1 | gu | 1 | olivia-server | 4,052 | 240.1 | 359.0 | 612.0 | 34.5 | 31.3 | 1.0 |
| 1 | gu | 1 | pg | 4,047 | 240.7 | 359.5 | 604.6 | 38.8 | 46.0 | 1.0 |
| 1 | gu | 16 | olivia-local | 600,451 | 17.0 | 235.3 | 1001.3 |  | 18.6 | 1.0 |
| 1 | gu | 16 | olivia-server | 22,181 | 687.7 | 1338.7 | 1734.2 |  | 29.1 | 1.0 |
| 1 | gu | 16 | pg | 27,508 | 563.0 | 1012.6 | 1636.7 |  | 35.2 | 1.0 |
| 1 | online-mix | 1 | olivia-local | 1,110 | 54.5 | 4678.8 | 7424.8 |  | 160.5 | 5.8 |
| 1 | online-mix | 1 | olivia-server | 2,163 | 242.0 | 1553.6 | 2896.9 | 82.6 | 67.0 | 5.8 |
| 1 | online-mix | 1 | pg | 2,500 | 242.1 | 966.3 | 1324.7 | 59.1 | 90.4 | 5.8 |
| 1 | online-mix | 16 | olivia-local | 3,566 | 186.4 | 25780.0 | 36055.5 |  | 241.2 | 5.8 |
| 1 | online-mix | 16 | olivia-server | 10,866 | 865.2 | 5158.0 | 6575.2 |  | 46.4 | 5.8 |
| 1 | online-mix | 16 | pg | 17,061 | 622.6 | 2476.1 | 3958.3 |  | 59.4 | 5.8 |
| 2 | batch-update | 1 | olivia-local | 50,345 | 13.7 | 23.5 | 4285.5 |  | 18.8 | 2.0 |
| 2 | batch-update | 1 | olivia-server | 1,907 | 509.3 | 734.8 | 2479.5 | 102.5 | 54.9 | 2.0 |
| 2 | batch-update | 1 | pg | 4,005 | 235.6 | 832.9 | 1242.3 | 37.5 | 37.3 | 2.0 |
| 2 | gn-sweep | 1 | olivia-local | 209,223 | 4.5 | 6.5 | 14.9 |  | 4.9 | 1.0 |
| 2 | gn-sweep | 1 | olivia-server | 77,627 | 3.5 | 523.8 | 659.0 | 3.5 | 5.5 | 1.0 |
| 2 | gn-sweep | 1 | pg | 83,868 | 0.1 | 646.3 | 1182.5 | 2.4 | 6.1 | 1.0 |
| 2 | gn-sweep | 16 | olivia-local | 1,578,178 | 6.3 | 65.1 | 170.2 |  | 8.4 | 1.0 |
| 2 | gn-sweep | 16 | olivia-server | 298,565 | 1.8 | 2185.5 | 6879.8 | 4.7 | 2.4 | 1.0 |
| 2 | gn-sweep | 16 | pg | 862,978 | 0.0 | 967.0 | 1745.2 |  | 3.2 | 1.0 |
| 2 | gnp-dossier | 1 | olivia-local | 8,027 | 123.7 | 152.5 | 200.2 |  | 143.3 | 24.0 |
| 2 | gnp-dossier | 1 | olivia-server | 1,350 | 696.7 | 1088.5 | 1817.2 | 177.4 | 170.1 | 24.0 |
| 2 | gnp-dossier | 1 | pg | 1,620 | 608.4 | 840.7 | 1603.8 | 97.3 | 184.4 | 24.0 |
| 2 | gnp-dossier | 16 | olivia-local | 66,972 | 175.8 | 699.8 | 1294.2 |  | 192.7 | 24.0 |
| 2 | gnp-dossier | 16 | olivia-server | 5,883 | 2484.5 | 6571.4 | 8523.5 |  | 97.3 | 24.0 |
| 2 | gnp-dossier | 16 | pg | 12,242 | 1252.2 | 2717.1 | 4752.3 |  | 115.6 | 24.0 |
| 2 | gu | 1 | olivia-local | 89,861 | 11.0 | 23.1 | 43.7 |  | 23.2 | 1.0 |
| 2 | gu | 1 | olivia-server | 4,004 | 241.6 | 360.9 | 612.5 | 38.3 | 38.6 | 1.0 |
| 2 | gu | 1 | pg | 4,089 | 235.8 | 361.0 | 593.0 | 37.5 | 48.0 | 1.0 |
| 2 | gu | 16 | olivia-local | 715,770 | 16.6 | 144.4 | 399.5 |  | 18.0 | 1.0 |
| 2 | gu | 16 | olivia-server | 22,033 | 687.7 | 1425.8 | 2457.8 |  | 28.5 | 1.0 |
| 2 | gu | 16 | pg | 27,675 | 560.5 | 1014.8 | 1513.7 |  | 36.5 | 1.0 |
| 2 | online-mix | 1 | olivia-local | 1,088 | 60.0 | 4728.0 | 5623.8 |  | 166.7 | 5.8 |
| 2 | online-mix | 1 | olivia-server | 2,209 | 238.8 | 1362.3 | 2559.6 | 85.4 | 63.7 | 5.8 |
| 2 | online-mix | 1 | pg | 2,859 | 224.5 | 935.8 | 1361.3 | 58.4 | 84.0 | 5.8 |
| 2 | online-mix | 16 | olivia-local | 2,028 | 177.4 | 67903.2 | 102973.4 |  | 225.7 | 5.8 |
| 2 | online-mix | 16 | olivia-server | 11,166 | 832.4 | 4984.0 | 6874.5 |  | 47.9 | 5.8 |
| 2 | online-mix | 16 | pg | 17,196 | 614.2 | 2427.4 | 3794.0 |  | 56.7 | 5.8 |

Reading it:

* One program: server CPU per GU is 38 µs (PostgreSQL 38 µs; it was 63 against 31 µs on
  2026-12-05). A dossier costs the server 177 µs against 97 µs of PostgreSQL's: the read-ahead
  batches cost more CPU than the adapter's keyset query. A batch-update record costs the
  server 102 µs (two calls) against 38 µs.
* In process, 16 programs: dossiers 5 to 7 times the adapter's, sweeps 1.7 times, GU 24 times;
  the online mix with commits 0.2 times (the host's full flush, above).
* Where the adapter still wins and why: through the server, `batch-update`, `online-mix`
  and the dossier at 16 programs. Probable causes in order (to be confirmed by profiling, none
  of the three is measured yet): a round trip per held read (GHN and REPL are not read ahead),
  the CPU of read-ahead batches for GNP, and the engine's single lock at 16 programs. The next
  fixes are in the handoff notes of this branch.

## DL/I server: retrievals and read-aheads share the system (host measurement, 2026-12-08)

The DL/I server held its whole `System` behind one mutex, so 16 programs made their calls
one at a time, and a dossier's read-ahead batch (up to 64 calls) ran with everything else
locked out. The profile of 16 programs through the server showed 30 % of the server threads'
samples waiting for that mutex (`run_call`, `settle_ahead`), against a few percent of
samples doing DL/I work. The change (core, `oliviadb-dli-serve`): GU, GN, GNP and their hold
forms, and the calls a read-ahead runs ahead, hold the system shared (as the in-process
library already did, `Program::call_shared`); the lock table keeps each program's read-ahead
state apart so several read aheads run at once; a call that waits for a lock no longer
sleeps on the system mutex's condition variable. Program isolation is the lock table's and
unchanged (a call takes its record's lock before it gives the segment, or waits having
changed nothing; committed data changes only at a commit point, which holds the system
alone).

**What was measured, and what was not.** The Docker daemon of this host stopped answering
while the image for the Docker comparison was building (the host disk was full), so the
Docker series of `bench/dli-jdbc/run.sh` with PostgreSQL could not be repeated. The same
harness was run with the server as a process on the host (loopback, TLS, the same
`BANKPSB`, 20,000 customers, `BENCH_NO_DOCKER=1`, `BENCH_WORKLOADS`), the base commit
(`origin/main` 3732094) and this change alternately, two rounds each, every run behind
`bench/quiet.sh`. Every call checksum is equal between the two. There is **no adapter column
here** and the numbers are not comparable with the tables above: the round trip is a loopback
hop, not Docker's network. Raw records: `bench/published/2026-12-08-shared-hold/`.

| Workload | Programs | Base (round 1 / 2) | Shared hold (round 2 / 1) | Change |
|---|---:|---:|---:|---:|
| GU of a customer | 1 | 32,617 / 30,826 | 32,664 / 32,653 | level |
| GU of a customer | 16 | 90,496 / 91,490 | 138,348 / 141,778 | 1.5 times |
| Dossier (GU and 23 GNP) | 1 | 5,499 / 5,374 | 5,403 / 5,554 | level |
| Dossier | 16 | 11,386 / 11,575 | 18,102 / 17,915 | 1.6 times |
| Online mix with commits | 1 | 985 / 1,010 | 970 / 979 | level (host full flush) |
| Online mix with commits | 16 | 2,539 / 2,546 | 2,702 / 2,707 | level (host full flush) |
| Batch update | 1 | 13,214 / 11,884 | 12,982 / 12,904 | level |

Sharing the system lock did not cut round trips: the batch update still sent each GHN and
REPL separately, while the adapter fetched 64 held rows at once. The measurement above
predates ordered call groups; the 16-program commit path remains a separate question.

## DL/I server: ordered call groups

The server can run a REPL or DLET followed by the next get hold in one request. It returns
both results before the application makes another call, and does not run the get hold if
the update fails. This avoids preserving a speculative position or replacing a get-hold
lock with a share lock. Ordinary synchronous calls and the online mix are unchanged: the
online update needs its GHU result to compute the replacement, then commits before the
next operation. See [DL/I programs §3.7](spec/dli-programs.md#37-ordered-database-call-groups).

In the 2,000-customer fixture, a batch sweep of 4,000 accounts has 8,005 database calls
(including the repositioning GUs and the terminal GHN), of which 3,996 pairs fit in groups.
That is 4,009 database-call requests rather than 8,005, excluding sync and scheduling
frames. The adapter sends one update per account plus the keyset reads. For fixture load,
46,000 ISRTs take 24 grouped insert requests instead of 46,000 individual requests, at the
same 500-customer sync cadence. A separate PgJDBC trace counted 185 frontend Syncs, 176 of
them forced drains, during the same fixture load: six `executeBatch` invocations do not
mean six wire round trips.

## Every protocol of one server (2026-12-08)

`bench/protocols/run.sh`: one server on the host (`oliviadb-server`, every front end on
loopback with TLS), the bank loaded over HTTP (10,000 customers, native aggregates) and as a
DL/I database (BANKDB, 10,000 customers), 16 clients, 20 s per run, durability on. Round 1:
every group in one server, in the order native, MCP, DL/I (TCP, Unix socket), SQL, HTTP,
Redis, Mem0. Round 2: one fresh server per group, groups in the opposite order. The SQL
group was measured with the users' `scan_rows` at `"unlimited"` (a separate run of the same
harness, `SQL_SCAN_ROWS='"unlimited"'`), because at the default limit of 100,000 rows the
statements below that scan are refused: SQLSTATE 54000, "the scan without a key read more than
100000 rows (the profile's limit)" (`protocols-r1-sql-default-limit.jsonl`). The operations,
and which protocol has which, are in `bench/protocols/README.md`.

| protocol | operation | ops/s | p50 ms | p99 ms | p99.9 ms | server CPU µs/op | client CPU µs/op | errors |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| native protocol | get by key (a customer) | 159,464 (157,802 / 161,126) | 0.097 | 0.171 | 0.208 | 25.4 | 18.7 | 0 |
| native protocol | page (50 customers after one) | 112,691 (115,728 / 109,654) | 0.137 | 0.251 | 0.309 | 42.6 | 37.4 | 0 |
| native protocol | unique-index lookup (card number) | 126,634 (153,166 / 100,101) | 0.107 | 0.466 | 1.990 | 33.1 | 15.4 | 0 |
| native protocol | single write (an account), committed | 504 (864 / 145) | 60.889 | 146.383 | 200.423 | 430.8 | 57.4 | 0 |
| native protocol | small transaction (balance and a new transaction) | 482 (794 / 171) | 43.462 | 396.094 | 535.597 | 425.6 | 62.1 | 0 |
| MCP (tools/call on POST /mcp) | get by key (a customer) | 84,308 (84,645 / 83,971) | 0.179 | 0.374 | 0.601 | 97.9 | 30.4 | 0 |
| MCP (tools/call on POST /mcp) | page (50 customers after one) | 34,720 (33,836 / 35,604) | 0.433 | 0.861 | 1.484 | 214.6 | 145.4 | 0 |
| MCP (tools/call on POST /mcp) | unique-index lookup (card number) | 82,903 (82,128 / 83,677) | 0.184 | 0.355 | 0.492 | 101.1 | 32.8 | 0 |
| MCP (tools/call on POST /mcp) | agent state: write a document | 723 (714 / 731) | 19.958 | 66.577 | 106.611 | 350.5 | 97.0 | 0 |
| MCP (tools/call on POST /mcp) | agent state: read a document | 76,673 (67,890 / 85,457) | 0.196 | 0.469 | 0.705 | 108.8 | 35.9 | 0 |
| MCP (tools/call on POST /mcp) | agent state: atomic increment | 850 (802 / 898) | 17.869 | 45.918 | 62.741 | 372.1 | 94.7 | 0 |
| MCP (tools/call on POST /mcp) | memory: remember an episode | 735 (797 / 674) | 17.992 | 80.820 | 116.189 | 461.0 | 75.8 | 0 |
| MCP (tools/call on POST /mcp) | memory: recall within 500 tokens | 4,416 (7,864 / 968) | 8.091 | 28.496 | 60.695 | 1,248.6 | 58.5 | 0 |
| DL/I through the server, TCP | get by key (a customer) | 98,215 (97,505 / 98,925) | 0.118 | 0.620 | 0.933 | 65.2 | 18.8 | 0 |
| DL/I through the server, TCP | page (50 customers after one) | 1,697 (1,691 / 1,703) | 9.342 | 13.376 | 15.166 | 2,832.4 | 807.3 | 0 |
| DL/I through the server, TCP | single write (an account), committed | 1,070 (1,064 / 1,076) | 14.047 | 27.690 | 35.783 | 418.9 | 130.3 | 0 |
| DL/I through the server, TCP | small transaction (balance and a new transaction) | 937 (913 / 961) | 16.761 | 32.014 | 41.517 | 511.6 | 159.5 | 0 |
| DL/I through the server, Unix socket | get by key (a customer) | 92,686 (92,247 / 93,125) | 0.052 | 1.183 | 1.887 | 45.2 | 10.7 | 0 |
| DL/I through the server, Unix socket | page (50 customers after one) | 1,419 (1,409 / 1,430) | 11.121 | 17.860 | 20.394 | 1,982.0 | 416.3 | 0 |
| DL/I through the server, Unix socket | single write (an account), committed | 1,198 (1,189 / 1,207) | 12.921 | 26.461 | 39.303 | 351.8 | 74.2 | 0 |
| DL/I through the server, Unix socket | small transaction (balance and a new transaction) | 1,034 (1,013 / 1,056) | 14.396 | 30.216 | 36.888 | 468.2 | 96.4 | 0 |
| SQL projection, data described by an OliviaDB schema | get by key (a customer) | 87,468 (84,460 / 90,476) | 0.159 | 0.377 | 0.749 | 119.8 | 16.7 | 0 |
| SQL projection, data described by an OliviaDB schema | page (50 customers after one) | 11 (10 / 11) | 1,351.945 | 2,530.174 | 2,549.021 | 1,082,977.6 | 67.5 | 0 |
| SQL projection, data described by an OliviaDB schema | unique-index lookup (card number) | 12 (11 / 12) | 1,330.883 | 1,908.112 | 2,030.224 | 1,003,631.6 | 41.5 | 0 |
| SQL projection, data described by a DBD/PSB | get by key (a customer) | 108,520 (107,806 / 109,233) | 0.128 | 0.416 | 0.582 | 53.6 | 18.7 | 0 |
| SQL projection, data described by a DBD/PSB | page (50 customers after one) | 106 (107 / 106) | 148.319 | 176.248 | 295.636 | 11,302.3 | 37.5 | 0 |
| HTTP API | get by key (a customer) | 146,621 (147,479 / 145,763) | 0.104 | 0.194 | 0.236 | 33.8 | 21.9 | 0 |
| HTTP API | page (50 customers after one) | 79,451 (81,707 / 77,194) | 0.191 | 0.358 | 0.455 | 68.1 | 73.6 | 0 |
| HTTP API | unique-index lookup (card number) | 134,584 (136,842 / 132,327) | 0.113 | 0.214 | 0.266 | 44.4 | 22.1 | 0 |
| HTTP API | single write (an account), committed | 853 (862 / 844) | 19.119 | 33.659 | 40.287 | 470.3 | 94.3 | 0 |
| HTTP API | small transaction (balance and a new transaction) | 789 (763 / 815) | 20.135 | 35.724 | 42.876 | 503.0 | 98.0 | 0 |
| HTTP API | agent state: write a document | 761 (754 / 769) | 20.199 | 46.113 | 62.575 | 351.0 | 86.6 | 0 |
| HTTP API | agent state: read a document | 80,782 (90,098 / 71,466) | 0.182 | 0.484 | 0.748 | 109.2 | 26.9 | 0 |
| HTTP API | agent state: atomic increment | 832 (827 / 837) | 19.635 | 37.763 | 46.948 | 409.2 | 86.8 | 0 |
| HTTP API | memory: remember an episode | 917 (1,026 / 808) | 15.454 | 45.566 | 56.751 | 451.7 | 55.2 | 0 |
| HTTP API | memory: recall within 500 tokens | 7,283 (6,306 / 8,261) | 1.932 | 7.418 | 28.470 | 1,660.6 | 52.9 | 0 |
| Redis facade | get by key (a customer) | 87,859 (86,633 / 89,084) | 0.161 | 0.487 | 0.757 | 105.2 | 18.5 | 0 |
| Redis facade | single write (an account), committed | 879 (880 / 879) | 17.344 | 32.435 | 38.731 | 405.9 | 64.2 | 0 |
| Redis facade | small transaction (balance and a new transaction) | 796 (776 / 815) | 20.147 | 33.480 | 40.185 | 575.5 | 180.5 | 0 |
| Mem0-compatible routes | add a memory | 259 (246 / 271) | 63.596 | 99.762 | 118.820 | 1,000.4 | 118.7 | 0 |
| Mem0-compatible routes | search memories | 217 (214 / 220) | 73.165 | 104.272 | 152.889 | 5,877.2 | 53.9 | 0 |

Column notes: ops/s is the mean of the two rounds with each round in brackets; server CPU is
the server process's CPU time over the run per operation (user and system, all threads), client
CPU the load generator's.

What the table shows, in the project's order:

* **Native protocol**: 159,000 gets a second at 25 µs of server CPU, p99 0.17 ms; page of 50
  at 113,000 and 43 µs; lookup at 127,000. Its committed writes are 145 to 864 a second: the
  host's full flush (4.9 ms) and, in round 2, other work on the disk (p99 146 ms).
* **MCP**: 84,000 gets, 35,000 pages (an envelope costs about 75 µs of server CPU against the
  native protocol's and the page's 50-node JSON result 170 µs), 83,000 lookups; agent state
  reads 77,000, writes 723; recall 7,864 in round 1 and 968 in round 2 (the second was run
  with the disk busy; not explained further).
* **DL/I through the server**: get 98,000 (TCP) and 93,000 (Unix socket); page 1,700 and
  1,400 (50 round trips: 2.8 and 2.0 ms of server CPU); writes about 1,070 and 1,200.
* **SQL**: get by key 87,000 (OliviaDB schema) and 109,000 (DBD/PSB). **Page and lookup are
  full scans**: 11 and 12 statements a second at about 1 s of server CPU each on the
  OliviaDB-schema tables, 106 a second on BANKDB. `docs/sql.md` states why: a table is read by
  key only when equalities fix its leading key columns, and lookup indexes are not used by
  plans. This is a loss and it is open.
* **HTTP**: 147,000 gets and 79,000 pages (native: 159,000 and 113,000), lookup 135,000.
* **Redis facade**: 88,000 gets, 880 writes. **Mem0-compatible routes**: 260 adds and 217
  searches a second (search costs 5.9 ms of server CPU).

# DL/I server: where the time went, and what changed (2026-12-12)

**In short.** Against the adapter on PostgreSQL the DL/I server is now level on GU (1 and 16
programs: within the run-to-run spread) and has closed most of the gap on dossiers and
sweeps; it still loses the dossier (slightly), the sweep at 16 programs (about half), the
online mix and the batch update. **The goal "faster than the adapter on every workload" is
not reached**; the rows below say by how much.

## Where the time went (evidence)

* **A read-ahead was a task on the blocking pool.** A call that asked for read-ahead
  (`DLI_CALL_AHEAD`, up to 64 GN or GNP results) was not answered where it was received: it
  went to `spawn_blocking`, which costs a task, a pool thread and two wake-ups per request,
  and its batch of calls ran while other calls were queued behind the pool. A CPU profile of
  the server over a whole-database GN pass (samply, 2 kHz, host, `oliviadb-server` with
  debug symbols) put 51 % of the samples under `read_ahead`, run from blocking-pool threads,
  and 62 % of them under `call_shared` on those threads, with the pool's wake-ups visible
  as kernel samples; the same call run on the receiving task is what the change does.
  The profile of a GU load showed no such cost: 40 % of the server's samples in the engine
  (`Table::get` 28 %), 45 % in TLS and the two socket calls, nothing in locks.
* **Batch updates cost one round trip per call.** 200 101 calls for 100 000 records; the
  adapter updates a row per statement but fetches 64 held rows at once.
* **The engine's cost per GN is the limit at 16 programs.** A GN served from a read-ahead costs
  3.3 µs of server CPU with one program and 7 µs with 16 (`docker stats`, same table below),
  against the adapter's 2.1 µs per row; the container has 4 CPUs, so 465 000 GNs a second
  use about 3 of them. Each GN opens a cursor and seeks (`Program::next_any`,
  `DbIter::seek`: 33 % of the samples of a sweep). **Not changed** (a cursor kept across the
  calls of a read-ahead needs the engine's lifetimes reworked); it is the next fix.
* The Docker comparison of 2026-12-05 had the server at 63 µs CPU per GU; at the base of this
  work it was 34-41 µs (PostgreSQL 30), and it is 36-38 µs now: the GU path is the socket,
  TLS and one engine lookup, and the single-program GU rate is bound by the hop.

## What changed

1. `frame_now` answers a call that asks for read-ahead on the receiving task
   (`Engine::try_read_ahead`: nothing happens when another call holds the system).
2. The earlier commits of this branch (shared hold for retrievals and read-aheads, ordered
   call groups, round-trip counts) are measured here together with it: the base is the image
   built from `48223a74` (those commits, without 1.), the new one adds 1. Groups are used
   in the new series (`BENCH_CALL_GROUPS=1`, ABI 17 JNI library, Java binding `Pcb.callGroup`).

## Method

`bench/dli-jdbc/run.sh`, 50 000 customers, programs 1 and 16, two rounds (the second in the
reverse order of targets), Docker containers of 4 CPUs and 2 GiB, TLS. One measuring window
on a machine whose other jobs were held: series 1 `TARGETS="pg olivia-server"` with image
`oliviadb:dliperf-new` and call groups; series 2 `TARGETS=olivia-server` with image
`oliviadb:dliperf-base` and no groups. Every run waited for `bench/quiet.sh`.
Machine load (1-minute average) when each run started: series 1 round 1 pg 12.8, olivia
4.8; round 2 olivia 6.1, pg 3.7; series 2 round 1 4.0, round 2 3.1. Other jobs' CPU at the
start (quiet.sh): 25 to 60 %, and 140 % before series 2 round 2. The call checksum
(CRC) agreed between targets in `compare.py` for both series.
Raw records: `bench/published/2026-12-12-dli-perf/`.

## Results

Operations a second, round 1 / round 2; server CPU per operation in µs (one program only).

| workload | programs | server, base | server, new | adapter | CPU base | CPU new | CPU adapter |
|---|---|---|---|---|---|---|---|
| gu | 1 | 4,309 / 4,266 | 4,736 / 4,235 | 4,817 / 4,718 | 36 / 36 | 38 / 36 | 30 / 29 |
| gu | 16 | 22,639 / 22,863 | 27,718 / 27,901 | 27,886 / 27,840 |  |  |  |
| gn-sweep | 1 | 83,279 / 85,105 | 95,060 / 93,182 | 93,915 / 96,425 | 4 / 4 | 3 / 3 | 2 / 2 |
| gn-sweep | 16 | 250,668 / 296,397 | 445,591 / 465,406 | 864,838 / 841,184 | 5 / 5 | 8 / 7 |  |
| gnp-dossier | 1 | 1,460 / 1,476 | 1,572 / 1,570 | 1,660 / 1,668 | 171 / 161 | 131 / 132 | 88 / 87 |
| gnp-dossier | 16 | 5,397 / 5,919 | 11,002 / 10,852 | 12,337 / 12,563 |  |  |  |
| online-mix | 1 | 2,411 / 2,337 | 2,338 / 2,331 | 3,368 / 3,229 | 78 / 75 | 68 / 72 | 53 / 53 |
| online-mix | 16 | 11,366 / 11,467 | 11,974 / 12,262 | 17,297 / 17,474 |  |  |  |
| batch-update | 1 | 1,978 / 1,967 | 3,471 / 3,442 | 4,559 / 4,510 | 96 / 95 | 62 / 73 | 36 / 34 |

Reading it: GU and the 1-program sweep are level with the adapter. The dossier at 16
programs doubled (5 400-5 900 to 10 900-11 000) and is at 0.88 of the adapter's; the 16-program
sweep rose by 1.7 times and is at 0.53; the batch update rose by 1.75 times and is at 0.76;
the online mix is level with the base at one program (its time is the commit) and 1.05 times at
16, 0.70 of the adapter. Nothing got worse beyond the spread of the two rounds
(the 1-program online mix: 2 411 / 2 337 before, 2 338 / 2 331 now). The batch update at
16 programs does not exist in the harness.

## Not done

* A cursor kept across the calls of a read-ahead (the sweep at 16 programs, the dossier CPU:
  131 µs against 88 µs).
* The batch update's call group still runs on the blocking pool (the profile shows its
  frames at 21 % of the samples); answering it on the receiving task when the system's lock
  is free is the next step for that row, with the online mix's GHU + REPL + sync.

## Docker measurement of dli-perf-2 against the adapter (2026-12-12, quiet window)

Image `oliviadb:dliperf2-fix` (core `dli-perf-2` at 812d2714: one forward scan per read-ahead, the
lock table without its global mutex, and the native session writer that flushes after every frame,
which is what stopped the load phase with call groups from hanging). The adapter is the DL/I-to-JDBC
adapter over PostgreSQL 16 in a second container. Same Java program, data (50,000 customers) and
calls for both; call groups on; 1 and 16 programs; 20,000 operations per row; two rounds, the
second in the opposite target order (round 1: adapter, then OliviaDB; round 2: OliviaDB, then
adapter). Docker VM: 14 CPUs, 8.3 GB; host Apple M3 Max. Raw records: `bench/published/2026-12-12-dli-perf-2/`
(`new.jsonl`, `new.load.jsonl`, `new.env`, `new.log`).

Operations per second, round 1 / round 2 (OliviaDB through its DL/I server; ratio = OliviaDB over
the adapter, both rounds summed):

| workload | programs | OliviaDB | adapter | ratio |
|---|---|---|---|---|
| gu | 1 | 6,308 / 5,685 | 6,156 / 4,738 | 1.10 |
| gu | 16 | 30,513 / 29,327 | 30,830 / 28,161 | 1.01 |
| gn-sweep | 1 | 130,652 / 121,734 | 123,324 / 104,593 | 1.11 |
| gn-sweep | 16 | 840,906 / 822,844 | 890,157 / 893,810 | 0.93 |
| gnp-dossier | 1 | 2,500 / 2,004 | 1,890 / 1,698 | 1.26 |
| gnp-dossier | 16 | 12,153 / 12,002 | 13,085 / 12,613 | 0.94 |
| online-mix | 1 | 2,136 / 621 | 2,129 / 3,604 | 0.48 |
| online-mix | 16 | 5,847 / 10,940 | 10,280 / 16,984 | 0.62 |
| batch-update | 1 | 4,026 / 4,404 | 5,126 / 4,683 | 0.86 |

Load during each run (host one-, five-, fifteen-minute averages before the run; CPU % of
everything else on the machine as `quiet.sh` measured it, limit 150; other containers: 0 % in
every run):

| round | target | host load before | other CPU % | waited |
|---|---|---|---|---|
| 1 | adapter | 15.10 24.49 37.88 | 27 | 185 s |
| 1 | OliviaDB | 7.55 19.23 34.41 | 29 | 10 s |
| 2 | OliviaDB | 5.65 15.29 31.19 | 66 | 10 s |
| 2 | adapter | 4.85 12.02 27.97 | 118 | 10 s |

The one-minute averages were still falling from a build storm that ended just before the window
(42 at its start, 5 at its end), so the first runs had other work behind them; the second
round's adapter run had the most other CPU (118 %). The outlier is the 1-program online mix of
round 2 on OliviaDB (621 ops/s, p99 11 ms against 2,136 in round 1): one round shows it, so it is
not read as a result until it repeats. The commit path (group commit, one fsync per sync point) is
what that row measures; the data volumes' sync-write probe gave 6.1 and 6.2 MB/s for the adapter's
and OliviaDB's volume.

## Bank-scale data set: sizes at 10 M segments, and the plan for 100 M (2026-12-12)

A deeper and wider hierarchy than the one above (`bench/bank-scale`): seven segment types,
four levels. A CUSTOMER has 1 to 2 ADDRESS, 1 to 3 CARD and 1 to 5 ACCOUNT children; an
ACCOUNT has 4 to 12 TXN (each with 1 to 3 TXNLEG) and 2 STMT. One customer is 85.7 segments on
average (10,013,916 segments for 116,900 customers), 58.6 bytes of segment data on average (the
segments are 40 to 200 bytes). The generator (`gen.py`) is streaming and a pure function of the
customer number, so ranges can be generated by separate processes (about 190,000 segments per
second per process); it writes DL/I bulk-load records (`ndjson`), `oliviadb load` text extracts
(`extract`) and the rows of the seven PostgreSQL tables (`csvall`, through FIFOs: nothing but
the database touches the disk).

Sizes (store directory, and heap plus indexes of the seven tables), taken on a machine whose
load average was 90 to 100 during every row (other jobs), so the load times are upper bounds
(`bench/published/2026-12-12-dli-perf-6-bank-scale`):

| segments | OliviaDB bytes per segment | PostgreSQL bytes per segment | OliviaDB load | PostgreSQL COPY + foreign keys |
|---|---|---|---|---|
| 171,123 | 83 | 189 | 1.2 s | 1 s + 1 s |
| 1,715,744 | 90 | 178 | 13 s | 9 s + 3 s |
| 10,013,916 | 80.3 (785 MB) | 177 (1.78 GB) | 62 s | 60 s + 16 s |

**Plan for 100 M segments (about 1.17 M customers).** OliviaDB about 8.0 GB, PostgreSQL about
17.7 GB, the disk (about 190 GB free) holds both and the NDJSON (17 GB) if it is written; the
generator is piped instead. The offline loader (`oliviadb load`) is not the way at that size: it
builds the whole unload in memory (3.1 GB resident at 10 M, so about 31 GB at 100 M). The
streaming path is `oliviadb bulk load` into a running server (batches of 256, one durable commit
each, 5,600 segments per second in the 2026-12 rehearsal of `docs/operations.md`, which is 5 hours
for 100 M and 30 minutes for 10 M); the container image of this repository does not open the bulk
Unix socket, so that loader needs a server started with its own configuration. Both servers get
the same memory limit (1 GB; the data at 10 M is 0.8 and 1.8 GB, at 100 M 8 and 18 GB).

**Not done, and why.** The cold and warm runs at 0, 0.5 and 1 ms with 1 and 16 programs, the
per-operation server CPU and pages read, and the dossier page reads of one database record were
not measured: no quiet window came (load average 90 to 185 from other jobs for the whole
session), and a measurement taken under that load would be a number about the machine. The
database record is one contiguous key range by construction (the path key has one component per
level, so hierarchic sequence is key order, `store.rs` header); that is a design fact, not a
page-read measurement. `bench/bank-scale/load_pg.sh` and `gen.py` are ready for the runs.

## Bank-scale matrix and the 100 M load (2026-12-12, quiet window)

Raw rows with the load average of each: `bench/published/2026-12-12-dli-perf-8` (one JSON line per cell: `load_before`, `load_after`,
server CPU, bytes and I/Os read). The harness is `bench/bank-scale/harness` (`Bank2.java`, `matrix.sh`, `compose.yml`); both servers
run the same Java program through the binding (OliviaDB) or the reference adapter (PostgreSQL 16.6), and the CRC of every status, segment
name and I/O area agrees between the two (gu, gn-sweep, gnp-dossier, batch-update checked).

**Load, 100,081,873 segments (1,170,000 customers).** Streaming `oliviadb load --sorted`: 338 s (296,000 segments/s), 7.78 GB on
disk (77.7 bytes per segment), 599 MB resident at most (bounded: chunks of at most 50,181 segments), load average 111 at the start and
13 at the end. PostgreSQL `COPY` through FIFOs: 308 s, foreign keys 108 s, 17.8 GB (177 bytes per segment). The 10 M set: OliviaDB
29.6 s, PostgreSQL 42 s + 11 s.

**Bulk load A/B** (`dli_bulk_throughput`, online DL/I bulk load of 40,000 segments, load average 97 to 103, two runs each, base =
origin/main a990f068): base 0.8 and 0.6 MB/s, branch 0.8 and 0.8 MB/s (`bulk-ab.log`). The lineage cache and the rights check once per
segment type do not show in this number: the batch commits dominate. The conversion steps of the same test went from 46 and 69 MB/s to 63
and 68 MB/s (ndjson to unload) and export from 8.2 and 9.1 to 7.7 and 8.6 MB/s: within noise. Not a result.

**Matrix.** 10,013,916 segments, both servers 4 CPUs, 384 MB memory limit, 128 MB buffers (the data is 0.78 GB and 1.78 GB, so 2 and 5
times the limit). Cold: the container restarted and the Docker VM's page cache dropped before each workload, which then runs once. Warm: one
untimed pass of the same operations first. Round trip: a netem delay on each server's replies (0.5 ms adds 0.5 ms per request/reply).
Server CPU is the container's cgroup `usage_usec` per operation; bytes read are the cgroup's block-device `rbytes` per operation (page-cache
hits are not counted, and OliviaDB's own cache is inside its memory limit). An operation of gn-sweep is one GN call; of gnp-dossier a GU and
all the GNPs of a customer (about 85 calls); of online-mix one of 60 % GU, 20 % dossier, 20 % GHU + REPL + sync point (`callGroupSync`
for OliviaDB); reads2 two independent GUs through `Pcb.callReads` (one request), reads2-seq the same two as separate calls. Host load
average (one minute, at the start of each run) 0.98 to 6.26.


cold, added round trip 0 ms

| programs | workload | OliviaDB ops/s | PG ops/s | OliviaDB p50 / p99 us | PG p50 / p99 us | OliviaDB srv CPU us/op | PG srv CPU us/op | OliviaDB read B/op | PG read B/op | load (before) |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | batch-update | 2,353 | 3,627 | 394 / 856 | 219 / 1,310 | 74 | 80 | 6,914 | 20,811 | 4.63 |
| 1 | gn-sweep | 103,414 | 51,294 | 2 / 18 | 0 / 837 | 5 | 16 | 679 | 6,782 | 4.98 |
| 1 | gnp-dossier | 981 | 525 | 962 / 2,880 | 1,772 / 4,287 | 300 | 685 | 59,253 | 217,014 | 4.74 |
| 1 | gu | 3,730 | 3,279 | 230 / 578 | 294 / 577 | 58 | 66 | 23,948 | 15,000 | 5.53 |
| 1 | online-mix | 2,146 | 1,500 | 356 / 1,387 | 310 / 3,152 | 120 | 207 | 34,469 | 47,755 | 4.95 |
| 1 | reads2 | 2,829 | 1,627 | 310 / 745 | 581 / 1,166 | 104 | 132 | 48,963 | 29,348 | 4.34 |
| 1 | reads2-seq | 1,882 | 1,652 | 506 / 979 | 568 / 1,087 | 108 | 130 | 47,543 | 30,468 | 3.75 |
| 16 | gn-sweep | 387,084 | 459,266 | 11 / 111 | 0 / 1,481 | 3 | 8 | 557 | 2,026 | 3.15 |
| 16 | gnp-dossier | 3,192 | 2,535 | 4,010 / 31,472 | 5,395 / 26,712 | 482 | 1,140 | 58,946 | 218,599 | 3.22 |
| 16 | gu | 17,747 | 17,656 | 800 / 2,076 | 853 / 1,903 | 69 | 99 | 23,896 | 15,710 | 3.17 |
| 16 | online-mix | 7,745 | 7,057 | 1,344 / 9,935 | 1,260 / 8,112 | 264 | 340 | 29,884 | 47,384 | 3.04 |
| 16 | reads2 | 11,265 | 8,958 | 1,259 / 2,846 | 1,693 / 3,131 | 186 | 196 | 46,688 | 29,088 | 2.88 |
| 16 | reads2-seq | 9,189 | 8,997 | 1,537 / 3,578 | 1,697 / 2,974 | 134 | 194 | 46,105 | 29,198 | 3.13 |

cold, added round trip 0.5 ms

| programs | workload | OliviaDB ops/s | PG ops/s | OliviaDB p50 / p99 us | PG p50 / p99 us | OliviaDB srv CPU us/op | PG srv CPU us/op | OliviaDB read B/op | PG read B/op | load (before) |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | batch-update | 482 | 886 | 2,008 / 3,946 | 1,025 / 3,836 | 78 | 109 | 13,681 | 20,700 | 2.90 |
| 1 | gn-sweep | 78,381 | 34,342 | 2 / 20 | 0 / 1,497 | 5 | 15 | 679 | 6,796 | 3.35 |
| 1 | gnp-dossier | 407 | 250 | 2,615 / 4,554 | 4,012 / 7,640 | 330 | 740 | 76,341 | 217,227 | 3.07 |
| 1 | gu | 952 | 941 | 1,020 / 1,494 | 1,028 / 1,577 | 70 | 80 | 23,873 | 15,008 | 3.29 |
| 1 | online-mix | 610 | 494 | 1,244 / 3,809 | 1,137 / 5,932 | 137 | 220 | 30,235 | 46,476 | 2.99 |
| 1 | reads2 | 808 | 475 | 1,222 / 1,784 | 2,024 / 2,945 | 140 | 161 | 48,962 | 29,338 | 2.61 |
| 1 | reads2-seq | 477 | 478 | 2,025 / 2,832 | 2,021 / 2,955 | 138 | 156 | 47,542 | 30,458 | 2.53 |
| 16 | gn-sweep | 431,389 | 402,055 | 9 / 111 | 0 / 1,733 | 3 | 7 | 557 | 1,780 | 4.45 |
| 16 | gnp-dossier | 2,903 | 1,971 | 4,345 / 39,320 | 6,309 / 25,921 | 475 | 1,159 | 59,144 | 177,491 | 4.10 |
| 16 | gu | 13,007 | 13,378 | 1,129 / 1,989 | 1,146 / 1,990 | 69 | 82 | 23,392 | 13,221 | 3.04 |
| 16 | online-mix | 6,974 | 5,983 | 1,524 / 10,454 | 1,410 / 7,798 | 197 | 267 | 26,316 | 41,532 | 4.35 |
| 16 | reads2 | 9,281 | 6,802 | 1,544 / 3,454 | 2,241 / 3,963 | 181 | 153 | 46,440 | 24,271 | 4.16 |
| 16 | reads2-seq | 6,581 | 6,338 | 2,251 / 4,157 | 2,251 / 6,467 | 149 | 161 | 45,743 | 24,204 | 6.15 |

cold, added round trip 1 ms

| programs | workload | OliviaDB ops/s | PG ops/s | OliviaDB p50 / p99 us | PG p50 / p99 us | OliviaDB srv CPU us/op | PG srv CPU us/op | OliviaDB read B/op | PG read B/op | load (before) |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | batch-update | 302 | 551 | 3,216 / 5,182 | 1,708 / 5,685 | 92 | 114 | 13,749 | 19,775 | 1.96 |
| 1 | gn-sweep | 68,944 | 26,264 | 2 / 23 | 0 / 2,010 | 5 | 16 | 679 | 6,779 | 1.85 |
| 1 | gnp-dossier | 288 | 169 | 3,886 / 5,485 | 5,928 / 9,962 | 344 | 894 | 76,341 | 217,227 | 2.04 |
| 1 | gu | 559 | 569 | 1,795 / 2,211 | 1,756 / 2,213 | 81 | 98 | 23,873 | 15,120 | 2.29 |
| 1 | online-mix | 386 | 310 | 1,960 / 5,345 | 1,931 / 8,975 | 153 | 266 | 30,212 | 46,511 | 1.87 |
| 1 | reads2 | 516 | 287 | 1,962 / 2,301 | 3,419 / 4,300 | 159 | 191 | 48,962 | 29,564 | 1.96 |
| 1 | reads2-seq | 285 | 288 | 3,453 / 4,151 | 3,419 / 4,188 | 155 | 193 | 47,542 | 30,684 | 1.75 |
| 16 | gn-sweep | 382,746 | 389,024 | 11 / 129 | 0 / 1,951 | 3 | 7 | 557 | 1,780 | 2.44 |
| 16 | gnp-dossier | 2,594 | 1,938 | 5,078 / 38,558 | 7,211 / 30,069 | 443 | 1,092 | 57,815 | 178,845 | 2.39 |
| 16 | gu | 9,448 | 9,570 | 1,605 / 2,327 | 1,580 / 2,974 | 69 | 79 | 24,964 | 13,225 | 2.13 |
| 16 | online-mix | 5,950 | 4,642 | 1,817 / 9,818 | 1,808 / 10,360 | 164 | 254 | 28,956 | 41,573 | 2.28 |
| 16 | reads2 | 7,838 | 4,672 | 1,838 / 4,073 | 3,255 / 5,170 | 172 | 158 | 46,381 | 24,075 | 2.47 |
| 16 | reads2-seq | 4,644 | 4,644 | 3,242 / 5,317 | 3,293 / 5,758 | 146 | 153 | 47,711 | 24,206 | 2.43 |

warm, added round trip 0 ms

| programs | workload | OliviaDB ops/s | PG ops/s | OliviaDB p50 / p99 us | PG p50 / p99 us | OliviaDB srv CPU us/op | PG srv CPU us/op | OliviaDB read B/op | PG read B/op | load (before) |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | batch-update | 2,763 | 4,923 | 377 / 606 | 187 / 774 | 65 | 67 | 0 | 0 | 3.22 |
| 1 | gn-sweep | 211,130 | 105,806 | 2 / 5 | 0 / 538 | 5 | 12 | 0 | 0 | 3.32 |
| 1 | gnp-dossier | 1,346 | 1,002 | 801 / 1,531 | 999 / 1,724 | 236 | 415 | 0 | 0 | 3.32 |
| 1 | gu | 4,092 | 4,396 | 239 / 349 | 225 / 335 | 43 | 41 | 0 | 225 | 3.32 |
| 1 | online-mix | 2,647 | 2,152 | 264 / 1,150 | 239 / 1,496 | 88 | 124 | 1,113 | 1,504 | 3.22 |
| 1 | reads2 | 2,459 | 2,386 | 400 / 635 | 399 / 650 | 125 | 82 | 49,389 | 569 | 3.20 |
| 1 | reads2-seq | 1,691 | 2,332 | 572 / 946 | 429 / 602 | 120 | 83 | 45,337 | 8 | 3.18 |
| 16 | gn-sweep | 1,081,954 | 802,715 | 2 / 5 | 0 / 989 | 3 | 6 | 0 | 0 | 2.96 |
| 16 | gnp-dossier | 7,850 | 6,679 | 1,870 / 4,340 | 2,183 / 5,255 | 395 | 541 | 0 | 809 | 2.96 |
| 16 | gu | 27,162 | 27,803 | 565 / 965 | 552 / 1,044 | 49 | 48 | 16 | 2,638 | 2.96 |
| 16 | online-mix | 12,360 | 12,360 | 866 / 5,367 | 756 / 4,117 | 188 | 188 | 970 | 6,872 | 2.96 |
| 16 | reads2 | 13,384 | 14,251 | 1,165 / 1,926 | 1,090 / 1,748 | 180 | 91 | 44,623 | 266 | 2.96 |
| 16 | reads2-seq | 10,671 | 14,086 | 1,449 / 2,382 | 1,098 / 1,847 | 132 | 94 | 43,066 | 65 | 4.09 |

warm, added round trip 0.5 ms

| programs | workload | OliviaDB ops/s | PG ops/s | OliviaDB p50 / p99 us | PG p50 / p99 us | OliviaDB srv CPU us/op | PG srv CPU us/op | OliviaDB read B/op | PG read B/op | load (before) |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | batch-update | 488 | 923 | 2,008 / 3,741 | 1,018 / 3,017 | 73 | 95 | 0 | 0 | 2.52 |
| 1 | gn-sweep | 170,445 | 48,219 | 2 / 6 | 0 / 1,272 | 7 | 12 | 0 | 0 | 1.93 |
| 1 | gnp-dossier | 427 | 314 | 2,455 / 4,160 | 3,126 / 5,328 | 255 | 434 | 0 | 0 | 2.34 |
| 1 | gu | 977 | 986 | 1,008 / 1,397 | 1,006 / 1,320 | 52 | 52 | 0 | 332 | 2.10 |
| 1 | online-mix | 615 | 526 | 1,177 / 3,838 | 1,109 / 5,114 | 116 | 168 | 1,396 | 1,523 | 2.23 |
| 1 | reads2 | 828 | 496 | 1,200 / 1,664 | 2,004 / 2,447 | 136 | 104 | 46,071 | 382 | 2.76 |
| 1 | reads2-seq | 483 | 494 | 2,014 / 2,751 | 2,003 / 2,520 | 140 | 103 | 43,127 | 6 | 2.73 |
| 16 | gn-sweep | 961,146 | 653,191 | 2 / 20 | 0 / 1,338 | 3 | 5 | 0 | 4 | 6.26 |
| 16 | gnp-dossier | 5,754 | 4,675 | 2,606 / 4,578 | 3,094 / 6,140 | 381 | 483 | 0 | 694 | 6.26 |
| 16 | gu | 14,914 | 14,981 | 1,035 / 1,490 | 1,028 / 1,491 | 42 | 36 | 1,085 | 220 | 6.26 |
| 16 | online-mix | 10,043 | 8,924 | 1,111 / 3,922 | 961 / 4,944 | 147 | 141 | 1,722 | 3,487 | 6.26 |
| 16 | reads2 | 10,825 | 7,516 | 1,411 / 2,782 | 2,076 / 2,801 | 170 | 73 | 47,734 | 338 | 6.26 |
| 16 | reads2-seq | 7,388 | 7,642 | 2,119 / 2,919 | 2,047 / 2,728 | 132 | 81 | 46,164 | 49 | 6.24 |

warm, added round trip 1 ms

| programs | workload | OliviaDB ops/s | PG ops/s | OliviaDB p50 / p99 us | PG p50 / p99 us | OliviaDB srv CPU us/op | PG srv CPU us/op | OliviaDB read B/op | PG read B/op | load (before) |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | batch-update | 304 | 588 | 3,217 / 5,329 | 1,634 / 4,158 | 92 | 94 | 0 | 0 | 0.98 |
| 1 | gn-sweep | 146,164 | 31,980 | 2 / 5 | 0 / 1,938 | 5 | 12 | 0 | 0 | 1.06 |
| 1 | gnp-dossier | 302 | 194 | 3,804 / 5,100 | 5,156 / 8,071 | 281 | 615 | 0 | 49 | 1.21 |
| 1 | gu | 600 | 614 | 1,676 / 2,038 | 1,633 / 2,005 | 59 | 65 | 0 | 220 | 1.25 |
| 1 | online-mix | 398 | 328 | 1,869 / 5,156 | 1,837 / 7,946 | 133 | 200 | 1,207 | 1,827 | 1.17 |
| 1 | reads2 | 520 | 308 | 1,960 / 2,294 | 3,208 / 3,927 | 164 | 125 | 50,042 | 281 | 1.92 |
| 1 | reads2-seq | 284 | 308 | 3,466 / 4,367 | 3,214 / 3,944 | 174 | 139 | 48,306 | 8 | 2.08 |
| 16 | gn-sweep | 986,175 | 496,635 | 2 / 21 | 0 / 1,803 | 3 | 5 | 0 | 4 | 2.13 |
| 16 | gnp-dossier | 4,713 | 3,258 | 3,378 / 5,186 | 4,544 / 8,250 | 364 | 496 | 0 | 677 | 2.13 |
| 16 | gu | 8,965 | 8,927 | 1,787 / 2,161 | 1,771 / 2,280 | 38 | 37 | 16 | 220 | 2.13 |
| 16 | online-mix | 6,980 | 5,292 | 1,551 / 5,476 | 1,751 / 8,050 | 127 | 134 | 1,668 | 3,765 | 2.13 |
| 16 | reads2 | 9,073 | 4,605 | 1,708 / 2,492 | 3,473 / 4,109 | 158 | 84 | 40,354 | 283 | 2.13 |
| 16 | reads2-seq | 4,802 | 4,568 | 3,232 / 4,176 | 3,460 / 4,472 | 123 | 80 | 40,325 | 63 | 2.36 |


**The same three cells at 100,081,873 segments** (cold, one run each, 2,000 operations, same 384 MB limit; the data is 20 and 46 times the
limit):


cold, added round trip 0 ms

| programs | workload | OliviaDB ops/s | PG ops/s | OliviaDB p50 / p99 us | PG p50 / p99 us | OliviaDB srv CPU us/op | PG srv CPU us/op | OliviaDB read B/op | PG read B/op | load (before) |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | gnp-dossier | 881 | 232 | 1,032 / 2,517 | 4,093 / 8,127 | 309 | 770 | 61,473 | 285,966 | 2.65 |
| 1 | gu | 2,471 | 1,897 | 296 / 901 | 484 / 1,182 | 66 | 73 | 32,856 | 23,148 | 2.87 |
| 1 | online-mix | 1,607 | 762 | 543 / 1,783 | 638 / 4,981 | 130 | 220 | 40,063 | 63,001 | 2.76 |
| 16 | gnp-dossier | 2,414 | 1,665 | 4,321 / 33,158 | 7,039 / 35,995 | 486 | 1,910 | 61,798 | 286,754 | 2.89 |
| 16 | gu | 8,616 | 13,718 | 1,760 / 3,487 | 1,087 / 2,650 | 75 | 122 | 30,687 | 23,237 | 2.80 |
| 16 | online-mix | 5,106 | 4,775 | 1,818 / 18,189 | 1,511 / 15,461 | 311 | 364 | 38,601 | 60,656 | 2.74 |

cold, added round trip 1 ms

| programs | workload | OliviaDB ops/s | PG ops/s | OliviaDB p50 / p99 us | PG p50 / p99 us | OliviaDB srv CPU us/op | PG srv CPU us/op | OliviaDB read B/op | PG read B/op | load (before) |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | gnp-dossier | 291 | 161 | 3,835 / 5,160 | 6,157 / 10,266 | 414 | 1,078 | 95,666 | 286,573 | 2.15 |
| 1 | gu | 539 | 551 | 1,883 / 2,262 | 1,826 / 2,238 | 104 | 123 | 32,855 | 23,150 | 2.76 |
| 1 | online-mix | 381 | 300 | 1,995 / 5,211 | 1,967 / 8,914 | 173 | 324 | 38,013 | 63,037 | 2.06 |
| 16 | gnp-dossier | 2,237 | 1,609 | 4,909 / 33,219 | 7,836 / 29,605 | 459 | 1,437 | 61,679 | 204,749 | 2.35 |
| 16 | gu | 8,713 | 8,427 | 1,730 / 2,454 | 1,779 / 2,994 | 89 | 105 | 30,686 | 18,311 | 2.04 |
| 16 | online-mix | 5,524 | 4,233 | 1,906 / 14,301 | 1,987 / 11,157 | 182 | 325 | 32,547 | 50,764 | 2.33 |


**Reading.** Per call, OliviaDB and PostgreSQL are level on GU (within the run-to-run spread; PostgreSQL leads at 16 programs on the 100 M
set: 13,718 against 8,616 ops/s) and OliviaDB leads where a program walks a database record or sweeps: gnp-dossier 1.2 to 1.9 times the
operations per second and 2 to 4 times less server CPU (the cold dossier reads 59 KB against 217 KB per operation at 10 M, 61 KB against
286 KB at 100 M); gn-sweep 2 to 4.6 times at one program (level at 16 programs); online-mix 1.1 to 1.3 times with 1.5 to 2 times less server CPU, and 2.1
times at 100 M with one program. The batch-update (one program) is the other way: PostgreSQL 1.5 to 1.8 times the updates per second,
because each of its REPLs is one round trip and OliviaDB's group of REPL plus sync point is two (GHN, then the group): 394 against 219 us
at p50 without delay. Added round trip scales every one-call-at-a-time cell by the same amount for both servers; `callReads` halves the
round trips of reads2 and is 1.6 times faster at 0.5 and 1 ms (808 against 477 ops/s at 0.5 ms, one program).

**Found, open.** The reads of a second PCB: reads2 and reads2-seq read about 45 to 49 KB per operation from the block device on OliviaDB
even warm (PostgreSQL: under 1 KB), while GU on PCB 1 reads 0. The same keys were read in the untimed pass, so the cache does not hold what a
PCB 2 GU touches, or PCB 2 GU bypasses it. Not diagnosed; the call's server CPU is higher than PostgreSQL's in these two cells for the same
reason (170 against 73 to 82 us). Also found while writing the adapter: unqualified GN/GNP between two segment types of one level gives
status GK, which the harness's adapter reproduces; a loop that stops on the first status other than blank or GA ends after 3 calls.
Not measured: pages (OliviaDB has no page counter; only block reads through the container), the cold 100 M cells at 0.5 ms, gn-sweep,
batch-update and reads2 at 100 M, a second round of anything (one run per cell, so differences under about 10 % are not results).

## Bank-scale losses: causes found, and what is not yet measured (2026-12-12, round 3)

No quiet window came for this round (load average 100 to 300), so there are no new matrix cells; the causes below come from a host reproduction
(`open/crates/oliviadb-dli-serve/tests/bank_reads.rs`: the bank-shaped database on the operating system's file system, a counting file layer, a cache a
few times smaller than the data) and from the earlier matrix.

* **reads2 reads 46 KB per operation, warm.** The DL/I store opened with the engine's defaults: a 64 MiB block cache (the server's `cache_mb` reached only
  the agent-memory trees) and 16 KiB blocks. Repeating the same operations misses on every access when their blocks do not fit the cache (least recently
  used order over a cycle), so warm read as much as cold. Host, 12,000 customers, 20 MiB cache, two retrievals per operation: 16 KiB blocks cold 33.4 KB and
  warm 27.5 KB per operation; 8 KiB 16.6 and 11.6; 4 KiB 9.2 and 0; 2 KiB 5.9 and 0. The stores now use 4 KiB blocks (`oliviadb_dli::store_options`) and the
  server gives them `cache_mb`. A store loaded earlier keeps its 16 KiB tables until compaction rewrites them.
* **GU at 16 programs, 100 M segments, 8,616 against 13,718 ops/s.** A retrieval that needs no lock wait is answered on the connection's own task, so a
  cold block read held a worker of the runtime (4 in a 4-CPU container) for the length of the read: 4 / (66 us CPU + about 340 us I/O) is 9,800 ops/s, the
  matrix's 8,616. Table reads now go through `block_in_place` on a multi-thread runtime (`oliviadb-server/tests/blocking_read.rs`: reads in flight on 2 workers,
  2 before and 8 after). Not re-measured at 100 M (needs the 100 M reload).
* **batch-update.** One round trip per record for the adapter (rows fetched in batches, UPDATE statements batched), two for OliviaDB (GHN, REPL): at 0.5 ms added
  round trip 2,008 against 1,025 us, at 0 ms 377 against 187 us. `OLIVIADB_DLI_DEFER_REPL=1` (client option `defer_repl`) sends a REPL with the next hold call as one
  group: one trip per record. Off by default, because the REPL's status then arrives with the next call (docs/integration.md).
* **Bulk load commits.** One durable commit per batch of 256 segments; on this host a sync is a full flush: 6.1 ms for 20 KB with the machine idle, tens of
  ms under load. A `sync_every` mode (unsynced batch commits, one log sync per N batches and at the job end; the checkpoint is in the batch's record, so a crash
  only moves the resume offset back) is proposed, not built.

## Round 9 cells, and where the GU CPU went (2026-12-12, dli-perf-10)

**Round 9** (quiet window, 10 M segments, 384 MB for both servers, medians of 3, raw lines in
`bench/published/2026-12-12-dli-perf-9/cells.jsonl`):

| cell | OliviaDB | PostgreSQL | server CPU us/op (OliviaDB / PostgreSQL) |
| --- | --- | --- | --- |
| batch-update, 1 program, defer_repl off | 2,572 ops/s | 4,389 | 72.8 / 70.1 |
| batch-update, defer_repl on | 4,909 | 4,389 | 44.6 / 70.1 |
| GU cold, 16 programs | 13,904 | 20,135 | 161.7 / 85.2 |
| reads over a second PCB, cold 1 / 16 | 2,490 / 11,716 | 1,744 / 9,892 | 103.5 / 113.1, 167.8 / 164.8 |
| reads over a second PCB, warm 1 / 16 | 3,387 / 18,774 | 2,287 / 14,126 | 66.0 / 85.9, 128.5 / 94.6 |

**GU CPU at 16 programs.** Bytes read per operation were equal (9.6 KB against 11.1 KB), so the
difference was CPU. Profiled on the host with the same database and the cold pass of
`bench.Bank2 gu` (a server started for each run; `ps` user and system time, and `sample` for the
frames): the server used 108 us per GU, 22 of them user and 86 system. The system part was not the
socket (receive, write and the event loop come to about 40 us of it): it was
`tokio::task::block_in_place`, which every table read went through since dli-perf-5. Entering it
hands the worker's runtime core to another thread (a blocking-pool mutex, a condition-variable signal
and a wake-up) and leaving it takes a core back; the `sample` of that server shows 713 samples waiting
on the pool's mutex and 216 in the signal and wake calls, against 80 in the `pread` that the read is.
With the runtime sized for it the hand-off is not needed for most reads: the server starts
max(2 x CPUs, 16) workers (`OLIVIADB_WORKER_THREADS`), and up to three quarters of them at a time read
in place (`wire::set_inline_reads`); a read beyond that still goes through `block_in_place`, so a
quarter of the workers stay free for the other connections (tests/inline_reads.rs). Host result,
16 programs, cold: 108 and 83 us per GU before (83,000 GU/s), 30, 30 and 28 us after (123,000 to
145,000 GU/s). What is left, by the `sample` of the new server (top frames outside idle waits):
event loop `kevent` 20 %, `recvfrom` 13 %, `writev` 11 %, `pread` 8 %, key comparison 7 %, clock reads
and Mach messages 7 %, allocator 5 %, block search, cache and parse 6 %, lock table 1 %, TLS
(AES-GCM) under 1 %. Frame decode and the DL/I engine are not in the top: the DL/I call itself is
under a tenth of the CPU. The Docker figure of this change is in the round 10 table below.

**Bulk load, one log sync per N batches** (`sync: false`, spec/operational-utilities.md; 40,000
segments in batches of 256, `dli_bulk_sync_every_throughput`): a database in a store of its own (the
test's mapped database) commits each batch in two phases, 4 log syncs a batch: 0.83 MB/s. A database in
the system store (what the Docker image serves) syncs once a batch: 3.73 MB/s; with a sync every 4,
16 and 64 batches 10.1, 18.2 and 21.7 MB/s. A crash loses the unsynced end of the log with the job's
checkpoint, which is in the same record; the job resumes from the `next` it reads again
(`dli_bulk_unsynced_batches_lost_in_a_crash_resume_from_the_checkpoint_left`).

**defer_repl and the manual.** The DL/I status code tables give a REPL the codes DA, RX, DJ, AM and the
unavailable-data codes as its own status (see docs/integration.md, `OLIVIADB_DLI_DEFER_REPL`), so
deferring a REPL answers blank where DL/I answers one of those: it stays opt-in.

**GHN read-ahead with locks taken ahead (round 11).** A held walk is run ahead like GN: the server
takes each next segment's hold lock and returns up to `ahead` results in one reply
(`Engine::read_ahead_with`, GHN and GHNP). A REPL is sent with `ahead = 0xFFFF`: the server
(`Engine::pause_ahead`) records the calls of the results given, puts the program where they leave it,
parks the locks beyond that position (`LockManager::park_ahead`: still held, out of the PCB's
positional locks so the REPL's own move of the PCB does not release them), runs the REPL as an
ordinary call (its status is its own: no deferral), and `resume_ahead` puts the program and the
parked locks back. The answer carries one extra byte, 1 when the read-ahead was kept. A take-back
that arrives while the REPL runs settles the read-ahead at the count the client gave afterwards.
Only a REPL on a physical database is carried across; a DLET, an ISRT and any other call settle as
before (a deleted segment's dependents and inserted segments are part of the sequence read ahead).
Trips per record in batch-update: GHN+REPL 2 -> about 1 (the REPL), the GHN served from the buffer.
Not measured yet. Tests: `read_ahead.rs` (REPL after N results, concurrent writer, take-back during a
REPL, deadlock, lock wait limit, sync point releases the unused locks), `dli_programs.rs`
(`a_repl_keeps_the_read_ahead_of_a_hold_walk`), `hold_walk.c` through the C ABI client.

*Pipelining REPL with the next GHN (considered, not built).* The client could send REPL and the
next GHN together and the server discard the GHN when the REPL fails (the group of spec 3.7, which
`defer_repl` uses). It is sound, but with a read-ahead the GHN after a REPL is already in the
client's buffer, so the group would save a trip only on the one GHN per read-ahead that is not (1 in
`window` records).

*reads2 CPU at 16 programs: not profiled this round* (188 against 172 us/op stands).

## In-network harness, deep dossier, large sweeps (2026-12-13, round 12, exclusive window)

Internal evidence, not a claim. Raw rows (one JSON line per run: server and client CPU, bytes read, TCP counters, the host's
1-minute load in `load1`, the CRC of every call): `bench/published/2026-12-13-dli-perf-12`.

**Set-up.** One machine (Docker Desktop VM). The harness runs as a container on the servers' own bridge network
(`bench/bank-scale/harness/Dockerfile`, `run-net.sh`): no published-port proxy. The round-trip time is added with `tc netem` on the
harness container's eth0 (0, 0.5, 1 ms), the same for both targets. Both servers: 4 CPUs, 384 MB, cold = container restart and the VM's
page cache dropped before every cell. Image of this branch (`dli-perf-7`, GHN read-ahead included; no batch-update cell was run).
PostgreSQL is 16.6 behind the adapter of `Bank2.java`. Data: BANK2 100,081,873 segments (1.17 M customers; OliviaDB 13.6 GB for both
sets together, PostgreSQL 33 GB database for both) and BANK3, the deep-dossier set (`gen3.py`: 12 segment types, 4 levels, 2,628
segments per root, 38,000 roots, 99,919,792 segments). Load: BANK2 284 s (`oliviadb load --sorted`) and 644 s + 149 s foreign keys
(PostgreSQL COPY), BANK3 381 s and 271 s + 270 s. Medians of 3 interleaved runs; the status, segment name and I/O area CRC of every
call is equal between the two targets in every cell. Host load average 2.5 to 7 during the cells (window opened below 15).

**Network checks.** TCP_NODELAY is set on both sides (server `wire.rs`, client `remote.rs`); a frame is one `write_all` of one buffer and a
flush (not a `writev`), one TLS record up to 16 KiB. In the cells a GU is 1.00 to 1.03 TCP segments each way, 0 delayed ACKs, and no
retransmissions in the GU cells (PostgreSQL once had 2 in a deep-dossier cell). No Nagle or delayed-ACK stall was seen.

**Two cell lengths.** The first matrix (`matrix-short.jsonl`: 8,000 GU, 500 dossiers, 16 deep dossiers, 5,001 GN per program) lasts
0.04 to 0.4 s at 16 programs and measures start-up (JIT, 16 TLS sessions: the client used 34 to 59 us CPU per call in cells where
the long runs use 1.5 to 4). It is kept in the raw data and not used below. `matrix-long.jsonl`: 40,000 GU, 2,500 dossiers, 480
deep dossiers (1.25 M calls at 1 program).

**Cold, 100 M, calls/s (median of 3; ratio = OliviaDB / PostgreSQL).**

| workload | programs | RTT 0 | RTT 0.5 ms | RTT 1 ms |
|---|---|---|---|---|
| GU (random key, 1 to 3 levels) | 1 | 3,561 / 4,240 = 0.84 | 705 / 754 = 0.94 | 468 / 487 = 0.96 |
| GU | 16 | 24,213 / 28,551 = 0.85 | 14,942 / 16,992 = 0.88 | 10,285 / 11,161 = 0.92 |
| gnp-dossier (86 calls) | 1 | 129,549 / 34,034 = 3.8 | 42,422 / 17,234 = 2.5 | 25,533 / 12,712 = 2.0 |
| gnp-dossier | 16 | 484,726 / 254,968 = 1.9 | 422,119 / 219,881 = 1.9 | 334,943 / 193,978 = 1.7 |
| deep-dossier (2,650 calls) | 1 | 358,244 / 90,940 = 3.9 | 255,169 / 41,778 = 6.1 | 199,306 / 27,211 = 7.3 |
| deep-dossier | 16 | 739,933 / 395,610 = 1.9 | 767,522 / 408,879 = 1.9 | 787,251 / 428,263 = 1.8 |

**Large cold sweeps (GN through the hierarchy from the program's own key range; `sweep-large.jsonl`).** 1 program: 10,000,001
calls; 16 programs: 2,000,001 each in disjoint ranges, 32,000,016 in all. The adapter reads its whole range with its keyset reads
of 64 rows.

| programs | RTT | calls/s OliviaDB / PostgreSQL | ratio | disk MB/s | server CPU per call | bytes read per call |
|---|---|---|---|---|---|---|
| 1 | 0 | 391,942 / 156,104 | 2.5 | 32.5 / 35.7 | 1.6 / 5.7 us | 83 / 228 |
| 1 | 1 ms | 253,852 / 27,157 | 9.3 | 21.0 / 6.1 | 1.7 / 16.7 us | 83 / 226 |
| 16 | 0 | 754,024 / 631,712 | 1.19 | 386 / 632 | 5.2 / 6.1 us | 514 / 1,001 |
| 16 | 1 ms | 814,747 / 654,638 | 1.24 | 456 / 672 | 4.8 / 5.2 us | 559 / 1,027 |

**Warm GU of a root that does not exist ("ge": the call's path without an engine lookup), 1 program** (`matrix-short.jsonl`): p50 50 / 51 us
at RTT 0, 909 / 916 us at 0.5 ms, 1,461 / 1,465 us at 1 ms; server CPU per call 27.6 / 31.2, 93 / 121, 119 / 144 us. Level.

**Per-call breakdown (GU, 1 program, RTT 0, long cells).** p50 256 us OliviaDB, 224 us PostgreSQL; server CPU per call 48.0 / 45.4 us;
client CPU 32 / 45 us; bytes read from disk per GU 16.9 KB / 15.6 KB. The `ge` call (no segment read) is 50 us at the same RTT,
so about 200 us of a cold GU is the random read of its blocks, and the wire plus dispatch is under 25 us of it. Wire time is the
netem delay (RTT 0.5: p50 909 us less 50 us = 859 us for a 500 us delay and the added scheduling; RTT 1: 1,461 us). There is no
server-side per-call counter (queue time, engine time): they are the difference between cells, not measured directly.

**Where OliviaDB is not clearly ahead, and why.**
* *Cold random GU: 0.84 to 0.96 of PostgreSQL.* One random read per call on both sides (16.9 KB against 15.6 KB from the disk per GU,
  so OliviaDB reads 8 % more), equal server CPU, so the call is the disk's. The engine's speed (24 times in process) has
  nothing to work on here; the cold random GU is bound by I/O, and PostgreSQL's two 8 KiB pages are as good as our 4 KiB blocks plus
  the index levels. At RTT 1 ms the gap is under 5 % (inside the run spread). Not a hop cost: `ge` is level.
* *Dossiers at 16 programs: 1.7 to 1.9.* Ahead, but by less than at 1 program (3.8 to 7.3): at 16 programs both servers are CPU-bound
  (server CPU per call 4 to 5 us against 9 to 10), so the hop saving is not the limit.
* *Large sweep at 16 programs: 1.19 to 1.24.* Same reason: 32 M calls in 40 s are 754 k calls/s on 4 CPUs; OliviaDB reads half
  the bytes per call (514 against 1,001), PostgreSQL's MB/s of disk is higher because it reads twice as much.
* *The short matrix's 16-program losses* (gn-sweep 0.72, deep-dossier 0.70) were start-up and are gone in the long cells.

**Not done in this window.** batch-update (defer_repl off, on, PostgreSQL) of the round-11 change, GU cold 16 and reads2 were not run
(the window went to the matrix and the sweeps); no 0.5 ms large sweep; the reads2 CPU profile at 16 programs (188 against
172 us/op) is not done; the harness's JVM client uses 3 to 4 times the CPU per call of the server for gnp-dossier at 16 programs
(11 to 12 us) and was not profiled.

**batch-update and reads2 (same set-up, RTT 0, second window; `batch-update.jsonl`, `batch-update-short-and-reads2.jsonl`).** batch-update, 1 program, warm, GHN
through the accounts and REPL each, a sync point every 100, 300,000 records per cell (the run is timed after an untimed pass; 11.7 to
19.7 s; host load 2.7 to 3.3; 3 interleaved runs). With the GHN read-ahead of this branch the median is **15,261 updates/s with
defer_repl off** (runs 18,995 / 15,261 / 14,929), **19,199 with defer_repl on** (20,286 / 19,199 / 17,905) and **25,627 for PostgreSQL**
(25,627 / 22,384 / 27,700): OliviaDB is 0.60 of PostgreSQL without defer_repl and 0.75 with it. Not ahead; the goal of beating PostgreSQL
here is not met. Server CPU per update: 44.6 us (off), 34.9 (on), 20.7 PostgreSQL; the client's is 13 to 14 us on all three. The REPL
(its log record, hold lock and the group commit at each sync point) costs more server CPU than the adapter's batched UPDATE; the p50
of a record is 28 us (off) against 26 us (PostgreSQL), so the gap is throughput, not one record's latency, and the GHN is no
longer the cost. An earlier 50,000-record cell (2 s, `batch-update-short-and-reads2.jsonl`) gave 19.1k / 23.7k / 25.1k and is too
short to use. reads2 (two independent GUs per op), cold, 20,000 ops, RTT 0, 3 runs: 1 program 3,743 OliviaDB against 3,932
PostgreSQL ops/s (0.95), 16 programs 12,012 against 15,331 (0.78); server CPU per op 120.6 / 111.8 and 178.1 / 166.1 us; cells of 1.3
to 5.3 s, so the 16-program figure carries start-up and is not a result. The window did not allow a profile of the server CPU
of the REPL or of reads2.

## REPL under a read-ahead: where the server CPU went, and the server counters (round 13, dli-perf-8)

Internal evidence, not a claim, and no Docker measurement: the exclusive window was not opened for this change (see "Not done").

**Profile (host, in process).** `bank_reads.rs` `batch_update_ahead_shape` (ignored; prints) drives the engine as the network server does
for batch-update: a GHN read-ahead of 99 results after the call the program makes, each REPL through `pause_ahead` / call /
`resume_ahead`, a sync point and a GU every 100 (12,000 customers, 36,000 accounts, 64 MB cache). The host was at load average 130 to 215, so
the microseconds below are not a result; the shares of the samples (macOS `sample`, 1 ms, `/tmp` copies not kept) are. Before the change a REPL
inside a read-ahead of 99 results took **more time than the GHNs it was carried across**: `LockManager::park_ahead` 775 of about 3,000
non-sync samples (a rebuild of every lock set beyond the position at every REPL, with quadratic membership tests), `unpark_ahead` 213,
`pause_ahead` itself about 170, against 183 for the REPL's own `Program::repl`. The model's cost per update went from 44 us (without the read-ahead
and its REPLs, 22 us) to 32 us after, with `park_ahead` at 72 samples, `unpark_ahead` 16, `pause_ahead` 106.

**The change.** `LockManager::park_ahead` takes the batch and the number of results given and keeps, per program, how many sets after the position
still hold each record (`Win`, set when the batch begins, dropped when it ends or the locks are set from outside): a park costs the results
passed since the last one, not the results still ahead, and `unpark_ahead` hands the parked records back without a merge. Falls back to the
whole computation whenever something else touched the PCB's positional locks. Test `lock::tests::parking_step_by_step_equals_parking_from_scratch`:
300 random read-aheads (records that come back later, records the program does not hold, calls that moved the PCB's locks and calls that did not)
give the same positional locks, parked records and held records after every park and unpark as parking from scratch.

**What is left in the profile of batch-update (share of the non-sync samples, model).** The read-ahead's own GHNs 45 %: every call of the walk
looks the ancestors of its candidate up again (`Program::search`, program.rs `space.get` of each parent prefix at the two places that verify the
path, 320 of 1,270 samples) and seeks past the dependents of each account (`TxnIter::seek`, 420): an ancestor verified for the previous result of the
same walk could be remembered while no write happens (the walk runs ahead before any REPL, so it is the case here). Not done. The REPL itself is 6 %,
the sync point's wait for the log's sync is not CPU. The wire, TLS and tokio hops of the server are not in this model (Docker server CPU per update 44.6 us
against 22 us here): the next measurement must read them from the counters below.

**Server counters.** `oliviadb_core::srvcount`, sums since the process started (a breakdown is the difference of two readings over the difference of
`calls`), in `GET /v1/admin/stats` as `dli_server`: `calls`, `engine_ns` (time in the engine for those calls, lock waits included), `lock_wait_ns`
(asleep for a record lock to change), `system_wait_ns` (waiting for the system lock), `queued` and `queue_ns` (frames that went to the blocking
pool, and the time between receiving the frame and the job starting), `inline`, `inline_ns` (frames answered on the receiving task: the time includes
the engine's), `commits`, `commit_ns` (sync points and program ends: the group commit wait), `ahead_results`, `ahead_ns` (results run ahead of the
programs), `reads`, `read_bytes`, `read_ns` (table-file block reads: they are inside `engine_ns` or `inline_ns` or `ahead_ns`). Tests:
`oliviadb-dli-serve/tests/counters.rs` (calls, commits, names), `oliviadb-server/tests/http.rs` `storage_reports` (present, never decreasing).

**Not done.** The Docker windows for batch-update, cold GU and reads2 at 16 programs with runs of 10 s or more (the three measurements asked for): the
host carried load 130 to 215 the whole session, and the in-network harness numbers need the quiet window. Cold GU (16.9 against 15.6 KB per GU): not
analysed on the 100 M data; the counters now give reads and bytes per call from the server (`reads`, `read_bytes`), and `BANK_BLOCK` in
`bank_reads.rs` already varies the block size on the host. Cheaper WAL record for REPL, no page read-modify-write and batching inside a sync interval:
not profiled in this model (the commit's cost there is the log sync).

**Checks of this round.** Full core `check.sh` (`OLIVIADB_SPEC` a worktree of spec 5ca9fa6, `oliviadb-dli-lib` built by it) green; enterprise replay
(the enterprise DL/I replay, `tools/replay-core.sh`): 6643/6687, ratchet 6645 of 6645 hold. Sample counts of the model:
`bench/published/2026-12-13-dli-perf-13/batch-update-model-samples.txt`.

## Ancestor cache, page-aligned tables, and the cells of round 14 (dli-perf-9, exclusive window)

Internal evidence, not a claim. Raw rows (one JSON line per run, with `srv_delta`, the change of the server's own counters over the timed
pass): `bench/published/2026-12-13-dli-perf-14/cells.jsonl`. The first rows of the window (`trial-short-cells-not-used.jsonl`) had timed passes under
10 s and were repeated with more operations. Set-up as in round 12 (in-network harness, RTT 0, 4 CPUs, 384 MB, cache 128 MB, PostgreSQL 16.6, data
BANK2 100 M segments); host load 2 to 8; medians of 3 interleaved runs. The OliviaDB data was reloaded for this round (`oliviadb load --sorted`, 712 s
for BANK2, 801 s for BANK3 including generation, 13.9 GB), because tables written before this round do not have the new layout.

**Changes.**
* `Program::search`: the data of an ancestor is kept across the calls of a walk (`anc_data`), keyed by the PCB, the tree's epoch, the read timestamp and the
  program's own buffered writes; a commit by anyone or an update by the program clears it. Test `oliviadb-dli/tests/ancestor_walk.rs` (a three-level
  qualified GN walk; twins, levels, REPL, DLET and ISRT by another program and by the program itself; expected sequences from the GN rules of the IMS manuals).
  Mutation check: with the key reduced to the PCB alone, the own-update test fails.
* Cold GU bytes. Cause found with `bank_reads.rs` `cold_gu_shape` (reads per call by length, and the distinct 4 KiB pages a call touches): the store already used
  4 KiB blocks, but a block of about 4.2 KB at a random offset lies on two or three 4 KiB pages, the Bloom filter partition is a separate read on another page, and
  an index partition (4.1 KB) likewise: 4.06 pages = 16.6 KB per cold GU on the host, the 16.9 KB seen at 100 M. Tables of a block size of 4096 or more are now
  written with every block and index partition at a multiple of 4096, a block's filter right after it, blocks closed before block plus trailer plus filter pass
  the block size, partitions before they pass 4096 bytes: 1.58 pages = 6.5 KB (host; 8 KiB blocks 9.4 KB, 16 KiB 16.4 KB). Readers are unchanged. Test
  `table::tests::aligned_tables_place_blocks_filters_and_partitions_on_pages`; spec `storage-format.md` says so. The cost is about 3 % more table bytes.
  Caching upper index levels was not needed: the index is two-level and its top level is in memory; the partition read is the one miss per GU.

**Cells (median of 3; ratio = OliviaDB / PostgreSQL; server CPU is the container's CPU per operation).**

| cell | OliviaDB | PostgreSQL | ratio | server CPU us/op | read bytes/op |
|---|---|---|---|---|---|
| batch-update, 1 program, defer_repl off | 21,640 /s | 26,932 /s | 0.80 | 33.1 / 18.6 | 5,073 / 116 |
| batch-update, defer_repl on | 22,492 /s | 26,932 /s | 0.84 | 29.8 / 18.6 | 5,957 / 116 |
| GU cold, 1 program | 8,176 /s | 10,805 /s | 0.76 | 37.4 / 36.7 | 7,313 / 14,987 |
| GU cold, 16 programs | 35,758 /s | 36,378 /s | 0.98 | 80.6 / 69.4 | 6,759 / 15,238 |
| reads2 cold, 1 program | 4,111 /s | 5,294 /s | 0.78 | 86.0 / 71.2 | 14,940 / 27,677 |
| reads2 cold, 16 programs | 18,489 /s | 19,243 /s | 0.96 | 158.8 / 134.9 | 14,224 / 27,586 |

Round 12 for comparison: batch-update 15,261 (off), 19,199 (on), PostgreSQL 25,627; cold GU 3,561 / 4,240 (1 program) and 24,213 / 28,551 (16); reads2 3,743 / 3,932
and 12,012 / 15,331 (the 16-program reads2 cell of round 12 was 1.3 to 5.3 s). Bytes read per operation are half of PostgreSQL's in every cold cell now (GU 7.3 against
15.0 KB). Run spread is large: batch-update OliviaDB 20,492 to 21,941, PostgreSQL 26,868 to 31,741; cold GU 1 program PostgreSQL 7,400 to 10,835. One cold GU cell (1 program)
ran 9.6 s, the others 9.5 s or more except PostgreSQL's fastest runs (7.4 to 7.4 s: 40,000 operations at 10.8 k/s); the goal of 10 s per cell is met by the other cells.

**Goal: batch-update beating PostgreSQL without defer_repl is not met (0.80). Where the remaining microseconds are (counters per update, defer off):** 1.03 calls,
server CPU 33.1 us against 18.6; `ahead_ns` 15.9 us (the read-ahead's own GHNs, 1.92 results run ahead per update: the largest part), engine time of the calls
that are not read-ahead 2.9 us, `commit_ns` 2.4 us (group commit waits, not CPU), `lock_wait_ns` 0, `queue_ns` 0.1, block reads 1.8 per update (4.8 KB, 1.4 us) in a "warm" cell
because the working set is larger than the 128 MB cache. With defer_repl on the engine time is 15.4 us for 2.01 calls and the read-ahead is off (0.1 us). So the cost that
remains is `ahead_ns`: the read-ahead walk costs about 8 us per result still (the ancestor lookups are gone; the seek past each account's dependents, `TxnIter::seek`, was
the other 420 samples of the round-13 profile and is next), plus the wire, TLS and tokio part (`inline_ns` 20.3 us less 15.9 + 2.9 leaves under 2 us in the engine path, so
the other 11 us of CPU are outside it: network, TLS, scheduling).

**Cold GU: where the time is.** GU 1 program: 97 us p50, of which 83 us are block reads (`read_ns`; 2.67 reads and 6.3 KB per GU: index partition, filter, block). The filter is a
separate `pread` of a page the block read then finds in the page cache. Reading a block and its filter in one request would remove about 0.7 reads per GU (not done). At 16 programs
both servers are CPU-bound and level (0.98). reads2 at 16 programs 0.96.

**Checks.** Full core `check.sh` green on the merge with main (spec 71d0c33 with the storage-format change, pin moved); enterprise replay 6643/6687, ratchet 6645 of 6645 hold.

# Every protocol, profiled (2026-12-13, proto-perf-1)

**In short.** The DL/I work's gains were carried to the other front ends where the code had the
same cost. Numbers below are **indicative**: taken on a busy host (load 10 to 60, other builds
running), one run per cell, 10 to 14 s, 16 clients, `bench/protocols/run.sh`; the quiet-window
medians of 3 are not yet taken. Per-operation server CPU is less sensitive to load than ops/s.
Raw lines: `bench/published/2026-12-13-proto-perf-1`.

**Baseline** (main 839df686, server CPU us/op): native get 23, page 48, lookup 34; HTTP get 36,
page 88, lookup 50, state read 284; MCP get 79, page 287, lookup 92, state read 312; SQL
(OliviaDB schema) get 35, page 295, lookup 55; SQL (DBD/PSB) get 35.

**What the profiles showed**
* **MCP** ran every call on the blocking pool (a hand-off per call): get 79 against HTTP's 36.
  Calls that read one node, a full-key lookup of a unique index or a listing of at most 64 nodes
  now run on the receiving task under the same node budget as the same HTTP reads
  (`mcp::small_read`). MCP get 79 to 52, page 287 to 206-261, lookup 92 to 60.
* **State reads** (HTTP `/v1/state/get` and MCP `state_get`, 284 to 312 us): a `sample` of the server
  showed the time in `oliviadb_mcp`'s `catalogue_raw`, `describe_params` and JSON value clones,
  not in the store. `unknown_arguments` rebuilt the whole tool catalogue (`Server::tools`) and
  asked the host for its catalogue on every call. The declared arguments are now built once;
  the tool's own check is unchanged (tests/unknown_arguments.rs). MCP state read 312 to 60 us
  (the HTTP route uses the same code).
* **HTTP** already read small nodes on the receiving task (`native::small_read`), not through
  `block_in_place`; only writes and larger reads use the pool.
* **SQL** runs one OS thread per connection, so there is no hand-off to remove.

**Carried over from DL/I**
* The inline-read policy (`wire::configure_reads`) is installed at startup. It was installed by
  the first native-protocol session, so a server with only HTTP, MCP or SQL read cold blocks on
  the receiving worker with no bound (tests/inline_reads_startup.rs).
* Block size and cache of every store kind: the stores read by key (agent memory's durable and
  session trees, the state tree, the standalone state store) use 4 KiB blocks
  (`Options::point_reads`), as the DL/I stores do; the SQL projection's replica and the
  standalone DL/I server (`oliviadb-ops`, new `--cache-mb`) use `oliviadb_dli::store_options`,
  so they take the configured cache. Existing tables keep their block size until compaction.
  Vector indexes keep their own cache (`hnsw::cache_bytes`), not changed.

**Not done:** quiet-window medians of 3 against PostgreSQL (payment, remember, counter), SQL
page profile (295 us against the native 48), HTTP state read on the receiving task, the effect
of 4 KiB blocks on a working set larger than the cache for the aggregate stores.

# Protocol medians, before and after (2026-12-13, proto-perf-2)

**In short.** Medians of 3 interleaved runs (before, after, before, after, ...), 10 s per cell,
16 clients, `bench/protocols/run.sh` on one macOS host with durability on; the PostgreSQL
comparison is `bench/run.sh` (both servers in containers with the same limits), 3 rounds in
alternating order, 15 s per cell. The host's 1-minute load was 7 to 14 at the start of each run
(files `*.env`), so these are quiet-window figures but not an empty host. Raw lines, the
aggregation script and the medians: `bench/published/2026-12-13-proto-perf-2`. "Before" is the
build of main 839df686 (the proto-perf-1 baseline); "after" is f2f885fd.

**What changed between the columns:** MCP small reads on the receiving task, the tool catalogue
built once, the read policy installed at startup, 4 KiB blocks for the state and memory trees
(proto-perf-1); `POST /v1/state/get` and MCP `state_get` on the receiving task, and `ORDER BY` the
key with a `LIMIT`, with key bounds, over a DL/I replica in key order (this branch).

### Server CPU per operation and throughput, before and after (median of 3)

| protocol | operation | before ops/s | before us/op | after ops/s | after us/op |
|---|---|---:|---:|---:|---:|
| native | get | 158,749 | 26.5 | 157,725 | 29.1 |
| native | page (50) | 116,857 | 41.2 | 109,248 | 49.6 |
| native | lookup | 154,506 | 31.6 | 145,116 | 40.2 |
| native | write | 763 | 554.5 | 846 | 467.2 |
| native | payment | 695 | 638.6 | 768 | 545.2 |
| MCP | get | 87,932 | 97.9 | 130,499 | 41.3 |
| MCP | page (50) | 36,509 | 208.2 | 38,191 | 184.1 |
| MCP | lookup | 84,910 | 100.4 | 118,566 | 49.2 |
| MCP | state-put | 591 | 1,390.0 | 703 | 486.7 |
| MCP | state-get | 50,158 | 224.0 | 128,416 | 41.2 |
| MCP | counter | 701 | 1,352.5 | 729 | 601.0 |
| MCP | remember | 689 | 1,583.7 | 636 | 868.1 |
| MCP | recall | 3,266 | 3,874.9 | 3,380 | 3,674.6 |
| SQL (schema) | get | 144,800 | 29.2 | 145,419 | 29.8 |
| SQL (schema) | page (50) | 52,328 | 211.5 | 51,046 | 215.3 |
| SQL (schema) | lookup | 141,987 | 40.2 | 141,256 | 41.2 |
| SQL (DBD/PSB) | get | 118,340 | 38.8 | 118,696 | 38.9 |
| SQL (DBD/PSB) | page (50) | 99 | 12,327.0 | 12,500 | 114.3 |
| HTTP | get | 143,293 | 34.6 | 146,875 | 34.6 |
| HTTP | page (50) | 82,855 | 65.4 | 80,237 | 66.0 |
| HTTP | lookup | 137,993 | 42.3 | 136,160 | 42.8 |
| HTTP | write | 733 | 558.5 | 717 | 529.0 |
| HTTP | payment | 681 | 719.6 | 696 | 690.9 |
| HTTP | state-put | 635 | 1,190.5 | 783 | 472.4 |
| HTTP | state-get | 54,608 | 201.1 | 136,032 | 37.9 |
| HTTP | counter | 694 | 1,308.2 | 748 | 554.4 |
| HTTP | remember | 639 | 1,492.9 | 641 | 817.4 |
| HTTP | recall | 1,737 | 7,609.4 | 1,727 | 7,359.4 |

Not an effect of the change: native get, page and lookup CPU (26.5 to 29.1, 41.2 to 49.6, 31.6 to
40.2 us) differ by amounts within the spread between runs of the same build (the three "after"
runs of native page span 108,806 to 116,757 ops/s). The state reads (HTTP 201 to 38, MCP 224 to 41
us), the MCP reads (get 98 to 41, lookup 100 to 49 us) and the DBD/PSB page (12.3 ms to 114 us)
are far outside it. The write rows' "before" CPU is higher than "after" for the state and memory
writes (1,390 to 487 us for MCP state-put) in part because the before build's tool catalogue was
rebuilt for each call (proto-perf-1); those rows are not a block-size result.

### Against PostgreSQL (containers, same limits; `bench/run.sh`, median of 3)

| workload | OliviaDB (HTTP) ops/s | PostgreSQL ops/s | ratio | OliviaDB us/op | PostgreSQL us/op |
|---|---:|---:|---:|---:|---:|
| payment | 8,665 | 6,572 | 1.32 | 255 | 191 |
| counter | 11,128 | 16,759 | 0.66 | 163 | 90 |
| remember | 5,263 | 6,636 | 0.79 | 323 | 207 |
| page (1 run) | 15,970 | 23,069 | 0.69 | 87 | 78 |
| lookup (1 run) | 26,039 | 27,712 | 0.94 | 57 | 45 |

CPU per operation here is the container's CPU over the run divided by operations (both
servers, same method). The fsync probe in the two containers' `.env` files: PostgreSQL 12.4 MB/s,
OliviaDB 13.8 MB/s on their volumes, so the commits pay the same sync. Page, lookup, range,
dossier, recall and cdc have one run per target in the data; read them as single runs.

### Why the writes cost 470 to 840 us of server CPU and run at about 700 to 850 per second

What the data shows, and what it does not.
* Every write cell is closed-loop with 16 clients, so ops/s is 16 divided by the latency
  (Little's law): 16 / 17.9 ms = 894 against 846 measured for native write; payment 792 against
  777. The latency, 18 to 24 ms at p50 on all protocols, is the commit wait: a write is
  acknowledged after the log sync (the `.env` line "writes acknowledged after the log sync"),
  and this host's sync is slow. Throughput of the write cells is therefore set by the sync, not
  by the protocol: native, HTTP and MCP writes land within 640 to 850 ops/s of each other.
* The ratios 0.37 to 0.76 come from setting these macOS-host runs against PostgreSQL in a
  container. That is not the same condition: the containers' sync goes to a Linux VM's virtual
  disk (probe above), the host process syncs to the host's disk. In the same conditions (both in
  containers) the writes are payment 1.32, remember 0.79, counter 0.66 of PostgreSQL.
* The CPU per write is high because the figure divides the process's whole CPU by few operations:
  at 750 ops/s a cost of 500 us is under 40% of one core, and the cost per commit round (the sync
  call, waking the committers, the log and tree work) is shared by the writes in the round. I did
  **not** profile a write workload, so the split between those parts is not measured. That is the
  next step: `sample` the server during `native write`, `counter` and `remember`, and A/B group
  commit's batch size (the MCP `remember` at 832 us against 467 us for a native write also points
  at per-call work in the memory path beyond the sync).

### Still open from this work

* Schema SQL page (211 to 215 us against the native 41 to 50 us) is not improved: the profile
  showed time in the per-row value path (`open_value`, JSON clones, row encoding) and the store
  walk's seeks; no change made.
* MCP page (184 us against HTTP 66 us): the profile is the JSON envelope (a `Value` built, then
  serialized twice, as `structuredContent` and as the text copy); not changed.
* 4 KiB blocks against a working set larger than the cache, and a per-tree choice for scans:
  measured below (`edge-050`).
* Open edge of the DL/I key order (control characters in `character(n)` keys): closed in
  `edge-050` (`oliviadb-dli::store::is_plain_ascii_key` / `Store::plain_ascii_keys`,
  `oliviadb-sql` `data.rs`, `scan.rs`, `tests/key_order.rs`).

## Adaptive read-ahead windows and the whole record after a GU (2026-12-13, prefetch-050)

*Build: a development build before 0.5.0 (the workspace said 0.4.0); the commit was not recorded and the images are gone.*

What changed (spec `dli-programs.md` 3.6, [the DL/I server page](dli-quickstart.md#fewer-round-trips-read-ahead-and-the-whole-record)):

* The window of a read-ahead is kept per program **and PCB**, one for a walk (GN, GNP, GHN, GHNP) and one for the record after a GU. A walk's window starts at 4, doubles after a
  streak of read-aheads used in full (1 read-ahead; after the program stopped early 2, 4, 8), and after unused results becomes the number of calls the walk made after its first
  (at least 1). A read-ahead that ended with the data (GB, GE) leaves it alone. Before: one window per program, 4 doubling to 4096 and halving on every unused read-ahead; the GU's
  record was a fixed 64 calls.
* The record after a GU is asked for in a window of its own (32 first, up to 1,024 calls) and bounded by bytes on the server (`programs.record_prefetch_bytes`, 256 KiB; the size
  counted is what the results really carry, not the I/O area's length), and not run for a PCB sensitive to one segment type. Switches: `OLIVIADB_DLI_RECORD_PREFETCH=0` or the
  connect option `record_prefetch` (the client never asks), `record_prefetch_bytes` 0 (the server runs none). The walk's read-ahead is `OLIVIADB_DLI_READ_AHEAD`.
* Server counters in `dli_server`: `requests` (DL/I requests received: round trips), `read_aheads`, `ahead_unused` (results sent ahead and not given).

**Host counts (tests, not timings).** `oliviadb-dli-lib/tests/c_abi_client.rs` runs C programs against an in-process server and reads the counters; the numbers are exact.

| program | calls | requests: no read-ahead | walks only (`RECORD_PREFETCH=0`) | with the record prefetch | results sent and not used |
|---|---|---|---|---|---|
| dossier.c: 20 customers, records of 2 to 118 segments (555 segments) | 575 | 577 | 46 | **28** (20 dossiers: 8 more for learning the pattern and the window) | 0 |

| program (sweep.c, 3,000 roots) | requests | results sent and not used |
|---|---|---|
| one sweep to GB | 10 | 0 |
| 60 walks of 10 calls (a GU and 9 GNs), call by call | 600 | 0 |
| the same, adaptive window | 121 (2 a walk) | 61 (about 1 a walk; a fixed window of 1024 leaves up to 1,000 a walk) |

The unit tests of the window policy (`oliviadb-dli-ffi/src/window.rs`) give the same: a sweep of 200,000 calls reaches 1,024 and takes under 200 requests, 100 walks of 10 calls leave
under 200 results unused, a walk that stops at the end of the data does not shrink the window.

**Semantics.** The record's results are what the calls one by one return (`oliviadb-dli-serve/tests/read_ahead.rs`: whole, in part, none; bytes limit; one-type PCB; the record the
program is on still makes another program wait, nothing of it is taken back), and the C programs of the sweep (`basic`, `fixed`, `read_ahead`, `hold_walk`) pass with the prefetch off and
with windows of 1, 2 and 5 (`c_abi_client.rs`).

**Docker cells (gnp-dossier and deep-dossier; RTT 0, 1, 2 ms; 1 and 16 programs; record prefetch on, off, PostgreSQL).** Images `oliviadb:prefetch050` and
`oliviadb-bench:prefetch050` (the harness's JNI library is the client under test), servers at 4 CPUs and 384 MB each, block cache 128 MB, the 100 M-segment bank volumes
(BANK2) and the deep-dossier data (BANK3, 38,000 roots), cold phase before every cell, an exclusive window (CPU idle of the host 74 to 94 % before each cell, in each cell's
JSON as `cpu_idle_pct_before`), 3 interleaved repetitions, medians. Cells: `bench/bank-scale/harness/cells-prefetch.sh` with `WLS="gnp-dossier deep-dossier"`; data in
`bench/published/2026-12-13-prefetch-050/`. "off" is `OLIVIADB_DLI_RECORD_PREFETCH=0` (the walk read-ahead stays on). Each pass is 9.4 to 106 s; the shortest (gnp-dossier, 16
programs, RTT 1, prefetch on, 9.4 s) is a little under the 10 s aim, the op counts were set from a first pass of the matrix (kept in the directory) whose fast cells were shorter.
The first pass agrees with these medians on every row's direction. 133 TCP retransmissions in all 108 cells.

**gnp-dossier** (operations per second, median of 3; p50 latency of one call in ms; requests = round trips per dossier at the server)

| programs | RTT ms | on ops/s | off ops/s | PostgreSQL ops/s | on / off | on / PG | requests per dossier on, off | p50 ms on, off, PG |
|---|---|---|---|---|---|---|---|---|
| 1 | 0 | 2,595 | 2,445 | 425 | 1.06 | 6.1 | 1.0, 2.0 | 0.37, 0.40, 2.29 |
| 1 | 1 | 432 | 255 | 145 | 1.69 | 3.0 | 1.0, 2.0 | 2.16, 3.72, 6.92 |
| 1 | 2 | 261 | 150 | 90 | 1.74 | 2.9 | 1.0, 2.0 | 3.63, 6.54, 11.20 |
| 16 | 0 | 8,876 | 8,134 | 3,960 | 1.09 | 2.2 | 1.0, 2.0 | 1.11, 1.21, 3.68 |
| 16 | 1 | 6,958 | 5,534 | 2,481 | 1.26 | 2.8 | 1.0, 2.0 | 2.06, 2.74, 6.25 |
| 16 | 2 | 4,765 | 3,107 | 1,732 | 1.53 | 2.8 | 1.0, 2.0 | 3.09, 4.99, 9.19 |

**deep-dossier** (operations per second, median of 3; p50 latency of one call in ms; requests = round trips per dossier at the server)

| programs | RTT ms | on ops/s | off ops/s | PostgreSQL ops/s | on / off | on / PG | requests per dossier on, off | p50 ms on, off, PG |
|---|---|---|---|---|---|---|---|---|
| 1 | 0 | 139 | 139 | 35 | 1.00 | 4.0 | 3.0, 4.0 | 7.10, 7.13, 28.73 |
| 1 | 1 | 87 | 78 | 10 | 1.11 | 8.4 | 3.0, 4.0 | 11.36, 12.67, 95.35 |
| 1 | 2 | 64 | 54 | 6 | 1.19 | 10.9 | 3.0, 4.0 | 15.37, 18.37, 168.94 |
| 16 | 0 | 295 | 301 | 148 | 0.98 | 2.0 | 3.1, 4.1 | 59.60, 62.30, 102.86 |
| 16 | 1 | 334 | 339 | 171 | 0.99 | 2.0 | 3.1, 4.1 | 29.18, 27.67, 91.65 |
| 16 | 2 | 379 | 391 | 128 | 0.97 | 3.0 | 3.1, 4.0 | 26.98, 25.78, 123.29 |

What the cells show (the tables hold the numbers):

* The whole record after a GU halves the round trips of a gnp dossier (1 request instead of 2) and takes a deep dossier from 4 to 3. Where a round trip costs something it pays:
  at RTT 1 and 2 ms one program gets 1.7 times the dossiers per second, 16 programs 1.3 to 1.5 times; the p50 call latency drops accordingly.
* **RTT 0 was an ordering artifact, corrected.** The first pass of this matrix showed gnp-dossier at RTT 0 with one program at 1,295 dossiers/s on against 2,408 off. Per
  dossier the server's CPU (240 against 229 us) and the client's (137 against 142 us) were equal and reads per dossier identical; the difference was the wait for block reads
  (81 against 17 us a read), and "on" is the first cell after a restart in every row. Order experiment (one program, RTT 0, off, on, off, on, on, off): 1,254, 2,596, 2,410, 2,599,
  2,586, 2,406 dossiers/s, 83 us a read in the first cell and 17 us in the others: the first cell after a restart reads from the host's cold file cache whatever the VM
  drops, whichever variant it is. Re-measured at RTT 0 (both workloads, 1 and 16 programs, 3 repetitions, a discarded warm-up cell before each row, on and off alternating, host CPU
  idle 72 to 94 %, `rtt0-remeasure.jsonl`): the RTT 0 rows above are those. The prefetch is not slower at RTT 0: 1.06 and 1.09 on gnp-dossier, 1.00 and 0.98 on deep-dossier.
  The RTT 1 and 2 ms rows and the PostgreSQL column come from the first pass, whose "on" cells paid the cold-cache wait: the gain there is, if anything, understated. The PostgreSQL
  cells ran after those and were not repeated warm.
* deep-dossier (about 2,600 calls a dossier, 3 or 4 requests) is bound by the server's reads, not by round trips: on and off are within 2 % at RTT 0 and 3 % at RTT 1 and 2 ms with 16 programs; one program 1.00 at RTT 0 and 1.11 to 1.19 at 1 and 2 ms.
* Against PostgreSQL (one statement per call, a round trip each): OliviaDB with the prefetch is 2.2 to 6.1 times PostgreSQL on gnp-dossier and 2.0 to 10.9 times on deep-dossier,
  the largest at one program and RTT 2 ms (64 against 6 dossiers/s).
* Results sent ahead and not used (`srv_delta.ahead_unused`): 0 in every prefetch-on cell, of 171.7 million results sent ahead in all.

Not run in this window: GU and gn-sweep cells (the harness's first pass of those was left out to fit the window); the host counts above are the only evidence for them.

## Call patterns: a dossier of several segment types in one request (2026-12-14, pattern-050)

*Build: a development build before 0.5.0 (the workspace said 0.4.0); the commit was not recorded and the images are gone.*

What changed (spec `dli-programs.md` 3.6, "Patterns"; [the DL/I server page](dli-quickstart.md)): the library learns, per program and PCB and in memory, the runs of identical GU, GN and
GNP calls a program makes, and from the second occurrence asks the server to run the whole shape ahead in one answer (one request for a GU and the GNPs of three segment types, until
each ends). Switch: `OLIVIADB_DLI_PATTERN=0` or the connect option `pattern`; the server's `programs.pattern_bytes` (256 KiB, 0 off). A run is not run past the longest length the
program was seen to end itself, and a pattern's window is capped (32 calls or four occurrences), so a walk of unknown length does not leave a whole window unused. A GU with another
key is not predictable: each GU dossier is still one request.

**Host counts (tests, not timings).** `oliviadb-dli-lib/tests/c_abi_client.rs`, pattern.c and sweep.c against an in-process server; exact.

| program | requests: call by call | learning off | learning on | results sent and not used (on) |
|---|---|---|---|---|
| pattern.c gu: 60 dossiers (GU, then GNPs of one type until GE) | 359 | 124 | 79 | 0 |
| pattern.c gn: 60 dossiers by GN walk | 360 | 228 | 27 | 13 |
| sweep.c: 60 walks of 10 calls | 600 | 121 | 63 | 5 |

**Docker cells (typed-dossier and deep-dossier; RTT 0 and 1 ms; 1 and 16 programs).** Images `oliviadb:pattern050` and `oliviadb-bench:pattern050`, servers at 4 CPUs and 384 MB each, block cache
128 MB, BANK2 (typed-dossier) and BANK3 (deep-dossier), a **warm** phase (a discarded warm-up cell before each row, on and off alternating), an exclusive window, **2 repetitions, medians**
(3 were planned; the window held 2; deep-dossier had its second repetition after the typed ones). Each pass 10 s or more (10.0 to 92 s). "off" is `OLIVIADB_DLI_PATTERN=0`: the
record prefetch of the previous section stays on. typed-dossier is a GU of a customer, then GNPs of ADDRESS, CARD and ACCOUNT, each until it fails (about 10.6 calls); the PostgreSQL adapter has no
typed workload, so no PostgreSQL column. Data and the cell generator: `bench/published/2026-12-14-pattern-050/`.

**typed-dossier** (dossiers per second; p50 of one call in ms; requests = round trips per dossier at the server)

| programs | RTT ms | on ops/s | off ops/s | on / off | requests per dossier on, off | p50 ms on, off |
|---|---|---|---|---|---|---|
| 1 | 0 | 3,708 | 2,818 | 1.32 | 1.0, 4.0 | 0.20, 0.27 |
| 16 | 0 | 15,859 | 10,391 | 1.53 | 1.0, 4.0 | 0.77, 1.09 |
| 1 | 1 | 504 | 151 | 3.33 | 1.0, 4.0 | 1.92, 6.59 |
| 16 | 1 | 8,540 | 3,033 | 2.82 | 1.0, 4.0 | 1.69, 5.16 |

**deep-dossier** (same columns; the pattern has nothing to learn here: the GU key changes every dossier, and the record prefetch already covers the GNPs)

| programs | RTT ms | on ops/s | off ops/s | PostgreSQL ops/s | on / off | on / PG | requests per dossier on, off | p50 ms on, off, PG |
|---|---|---|---|---|---|---|---|---|
| 1 | 0 | 140 | 142 | 44 | 0.98 | 3.2 | 3.0, 3.0 | 7.09, 6.99, 22.64 |
| 16 | 0 | 298 | 297 | 148 | 1.00 | 2.0 | 3.0, 3.0 | 66.25, 68.09, 102.78 |
| 1 | 1 | 89 | 90 | 10 | 1.00 | 9.0 | 3.0, 3.0 | 11.14, 11.08, 99.38 |
| 16 | 1 | 329 | 331 | 171 | 0.99 | 1.9 | 3.0, 3.0 | 27.74, 28.00, 91.60 |

What the cells show:

* A typed dossier takes 1 request instead of 4 once the pattern is learned. Where a round trip costs something it pays: 3.3 times the dossiers per second at RTT 1 ms with one program, 2.8
  with 16; at RTT 0 the gain is the server and client work per call, 1.3 and 1.5 times.
* deep-dossier is unchanged (0.98 to 1.00): same 3 requests, within the run-to-run spread. Learning costs nothing there, and OliviaDB with learning is 1.9 to 9.0 times PostgreSQL.
* Results sent ahead and not used: 0 in every cell but one (typed-dossier, RTT 0, 16 programs, learning on: 100 a repetition, of 6.2 million sent ahead in it).
* **Cold phase.** A first attempt restarted the server and dropped the page cache before every cell; typed-dossier then read from a cold file cache and on and off were equal
  (2,267 and 2,330 dossiers/s, RTT 0, one program): the cost of the reads hides the round trips. Four cells, kept as `cold-phase-pilot.jsonl`, stopped; the cells above are warm.
  The earlier section's cells (cold phase, a discarded warm-up per row) measured another thing: how the first dossiers after a restart behave.
* Not run: gnp-dossier and RTT 2 ms (time of the window); 3 repetitions (2 were run); PostgreSQL for typed-dossier (no adapter workload); the first dossier of each PCB still costs
  the requests of a call-by-call walk (the pattern is learned from the second occurrence).
# Write path: group commit (2026-12-13, write-path-1)

**In short.** The writes' latency (18 to 24 ms at p50) was the log sync, but not one sync per write.
Counters added to the server (`GET /v1/admin/stats`, section `dli_server`: `gc_waits`, `gc_syncs`,
`gc_sync_ns`, `gc_handle_ns`, `gc_lead_wait_ns`, `wal_*`) showed, on a busy macOS host with 16
clients: **3 to 4 writes per sync**, and log appends of 1.2 to 4.7 ms each. Two causes, both fixed:

* **The first writer back synced alone.** Closed-loop clients released by one sync return one by one;
  the first became the leader and synced at once, covering itself and a few others, and the rest
  waited for the next sync. `oliviadb_core::gcommit::Group` (used by agent memory, state and DL/I sync
  points) makes the leader wait for the group the last sync and the writers that queued during it
  make up, at most a quarter of the smoothed sync time and 2 ms, and stop when no writer arrives for a
  third of that. A lone writer never waits. A write is acknowledged only after a sync that covers it.
* **On macOS a `write()` to a file blocks while another thread syncs it** (measured with a 40-line C
  program: mean 3.6 ms with a sync thread on the same file, 0.014 ms without). A commit appending
  during a sync held the tree's lock the whole time, with every reader and every other commit.
  `wal::BufferedLog` queues a commit's bytes while a sync runs; the syncing thread writes them (before
  its sync and once more after it), in order. A log that is closed writes what it holds.

Measured on a loaded host (load 50 to 100 from other jobs; one 10 to 12 s run per cell, 16 clients,
`STATS=1 bench/protocols/run.sh`; the sync takes 4 to 25 ms depending on what else the host is doing,
so compare writes per sync and the ratio to the sync time, not ops/s across rows):

| cell | writes/sync before | after | ops/s before | after | p50 ms before | after |
|---|---:|---:|---:|---:|---:|---:|
| native write | 3.5 | 13.6 | 502 | 2,312 | 26.6 | 5.8 |
| native payment | 3.6 | 15.8 | 432 | 3,142 | 24.1 | 5.0 |
| MCP state-put | 2.7 | 14.9 | 206 | 1,606 | 80.0 | 5.2 |
| MCP counter | 4.4 | 14.5 | 746 | 1,816 | 16.1 | 5.2 |
| MCP remember | 3.8 | 9.6 | 530 | 875 | 27.4 | 12.3 |

"After" for state-put and counter also has proto-perf-2's catalogue and state fixes (server CPU per op
539 to 185 and 560 to 220 us in the same runs); remember is 790 to 438 us. Raw lines and the
summary script: `bench/published/2026-12-13-write-path-1`.

**Crash tests** (`oliviadb-core/tests/buffered_log.rs`, simulated power loss with torn tails): the power
goes off at a random moment while 8 writers commit and wait on the group; every write whose wait
returned is in the reopened store (12 seeds); what unsynced commits leave is a prefix; and the tests
fail when the log write is removed.

**Open.** remember waits 1 to 2 ms per sync for the durable tree's lock to take a sync handle (a
queued writer blocks readers of the `RwLock`); a handle held outside the tree's lock needs a version
published after the append. The quiet-window medians against PostgreSQL are in the next section when
taken.

## Write path: quiet-window medians (2026-12-13, write-path-1)

Medians of 3, 15 s per cell, 16 clients, in an exclusive window (host 95 % idle by `top`, everything else
paused). Containers with the same limits (4 CPUs, 2 GiB), `bench/run.sh`, three rounds, the middle one in the
other order; image built from this branch. Closed-loop cells; raw lines `bench/published/2026-12-13-write-path-1/window`.

| workload | OliviaDB ops/s | PostgreSQL ops/s | ratio | p50 ms (O / P) | proto-perf-2 ratio |
|---|---:|---:|---:|---|---:|
| payment | 9,231 | 6,456 | 1.43 | 1.59 / 2.41 | 1.32 |
| counter | 10,944 | 16,091 | 0.68 | 1.37 / 0.89 | 0.66 |
| remember | 5,535 | 6,324 | 0.88 | 2.65 / 2.46 | 0.79 |

MCP state-put (OliviaDB alone on the host, durability on, `bench/protocols/run.sh`, HTTP, 3 runs): 2,490 ops/s
(2,368 to 2,572), p50 5.9 ms, 14 writes per sync, 201 us of server CPU per write; the protocol-profile run before
the change had 590 to 780 ops/s.

DL/I batch-update (1 program, warm, 3 runs; the bank-scale container on its previous image against the same
configuration on this branch's image, PostgreSQL between): 17,419 ops/s before, 17,504 after, PostgreSQL 30,403.
Unchanged, as expected: one program has no concurrent committers to share a sync with.

Reading:
* **The group-commit gain is large where the sync is slow and small where it is not.** On the host disk
  (4 to 25 ms syncs) writes per sync went from 3.5 to 14 and throughput several times; in these containers the
  sync is fast (about 0.5 ms by the fsync probe in the .env files), the same sync serves a smaller group, and the cells moved by 0 to 10 %, which is
  inside the spread of two runs of the same build (payment 8,665 to 9,231; counter 11,128 to 10,944;
  remember 5,263 to 5,535). Not claimed as an improvement.
* **counter (0.68) and remember (0.88) are CPU-bound, not sync-bound**: the per-write cost in the server, not
  the log. After proto-perf-2 the profile of an MCP counter write is flat (JSON envelope, key and record
  encoding); remember also waits 1 to 2 ms per sync for the durable tree's lock to take a sync handle
  (see Open above). Neither is closed.
* PostgreSQL's cells here come from the same three rounds, so the ratios are paired.

## Write path: quiet-window medians (2026-12-14, write-path-3)

Changes measured: a read lock on the key-encryption-key cache hit path, StateTx put reusing the get of the same
attempt, and compaction that merges only the next level's tables that overlap the inputs (the rewrite volume fell
in the test: 19 KB instead of 161 KB). Containers, `bench/protocols/run.sh`, 15 s per cell, 16 clients. Two rounds
only (the second with ORDER=alt); the window closed as the third began, so these are medians of 2, not 3
(raw: `bench/published/2026-12-14-write-path-3/window`).

| workload | OliviaDB ops/s (r1, r2) | PostgreSQL ops/s (r1, r2) | ratio | write-path-2 ratio |
|---|---|---|---:|---:|
| payment | 7,849, 10,082 | 6,772, 6,624 | 1.34 | 1.47 |
| counter | 11,782, 11,613 | 17,447, 17,584 | 0.67 | 0.67 |
| remember | 6,086, 5,950 | 6,716, 6,760 | 0.89 | 0.91 |

Reading: no change against write-path-2. The payment difference is inside the spread of its two OliviaDB runs
(7,849 to 10,082). The compaction change cuts rewrite volume but did not move throughput here. Counter and remember
remain CPU-bound; the rest is tracked in OliviaDB/oliviadb#210.
## Cold GU reads and the read-ahead's hash maps (dli-perf-10, host model, not a container measurement)

Internal evidence, not a claim. No cells of round 14 were repeated for this section.

* A cold point lookup (`Table::get`) read an index partition, then the block's filter, then the block: 2.58 reads per GU in `bank_reads.rs` `cold_gu_shape`. The filter
  follows its block on a page-aligned table, so one request now reads both and puts both in the cache (`read_block_and_filter`): 1.58 reads per GU, pages per GU unchanged (1.58).
  Test `table::tests::a_cold_lookup_caches_the_block_and_its_filter_together`.
* Index partitions kept decoded entries of 48 bytes each, so a 4 KiB partition took about 10 KB of cache and did not stay resident at 100 M. They keep 16-byte search keys now
  (the location is decoded from the raw bytes for the one entry found) and have their own cache priority (8, above filters at 4). The first try, searching the raw bytes only,
  put `part_entry` and `get_varint` at 15 % of the warm samples and was dropped.
* batch-update model (`batch_update_ahead_shape`, 40,000 customers): 10.2 to 9.0 us per update after the per-call maps (call statistics, ancestor cache, last-loaded) moved from
  SipHash to Fx hashing. A sample of the steady state (about 650 active samples): `Program::get` 445, of which `search` 162 and `anc_data` 118 (the cached ancestor is cloned out as a `Vec`).
* Not done: reading the cold-GU reads at 100 M (the container cells), the wire/TLS/tokio profile, further cuts in the walk (clone of ancestor data, `comps`/`verified` vectors per search).

**Checks.** Full core `check.sh` green; enterprise replay 6643/6687, ratchet 6645 of 6645. Image `oliviadb:dliperf15`; the table layout is unchanged, so the bank100 volumes need no reload.

## Round 15 cells (dli-perf-10, image dliperf15b, exclusive window)

Internal evidence, not a claim. Same set-up, data and harness as round 14 (`bench/bank-scale/harness/cells15.sh` is `cells14.sh` plus the host's CPU idle % in each row; 3 interleaved
runs, every timed pass 9.3 s or longer, server counters in `srv_delta`). Raw rows: `bench/published/2026-12-13-dli-perf-15/cells.jsonl`. The host was 87 to 93 % idle in every cell
(`top`), the 1-minute load average still decaying (42 at the first cell, 3 to 6 later).

| cell | round 14 OliviaDB / PG, ops/s (ratio) | round 15 OliviaDB / PG, ops/s (ratio) | server CPU us/op r14 -> r15 | read bytes/op r14 -> r15 |
|---|---|---|---|---|
| batch-update, defer off | 21,640 / 26,932 (0.80) | 19,726 / 29,944 (0.66) | 33.1 -> 38.1 | 5,073 -> 7,787 |
| batch-update, defer on | 22,492 / 26,932 (0.84) | 18,835 / 29,944 (0.63) | 29.8 -> 36.2 | 5,957 -> 8,450 |
| GU cold, 1 program | 8,176 / 10,805 (0.76) | 4,867 / 6,015 (0.81) | 37.4 -> 40.2 | 7,313 -> 7,002 |
| GU cold, 16 programs | 35,758 / 36,378 (0.98) | 36,263 / 34,697 (1.05) | 80.6 -> 78.3 | 6,759 -> 6,375 |
| reads2 cold, 1 program | 4,111 / 5,294 (0.78) | 2,696 / 4,161 (0.65) | 86.0 -> 93.7 | 14,940 -> 14,206 |
| reads2 cold, 16 programs | 18,489 / 19,243 (0.96) | 18,756 / 18,826 (1.00) | 158.8 -> 157.9 | 14,224 -> 13,481 |

**What this says.** The 16-program cells are level or ahead (GU 1.05, reads2 1.00); the cold 1-program cells are down for both servers (PostgreSQL's cold GU fell from 10.8 k to 6.0 k /s,
so the disk or the host was slower in this window, and those cells depend on it: ratios, not absolute rates, are comparable, and they moved by 0.05 and 0.13 either way). batch-update
got worse: ratio 0.66 against 0.80, server CPU 38.1 against 33.1 us, read bytes per update 7.8 KB against 5.1 KB. The read bytes point to the cache: the one change that makes the cache hold
different things is the index partitions' higher priority (`PART_PRIO` 8 against filters' 4, 15 k partitions of about 6 KB at 100 M segments, about 90 MB of the 128 MB cache), which leaves less
for the data blocks of a warm walk. The goal (every cell beating PostgreSQL, batch-update without defer_repl) is not met.

## What a warm batch-update reads from disk, and why (dli-perf-10, host model `batch_update_ahead_shape`)

Internal evidence, not a claim. The cells of round 14 and 15 show 5 to 8 KB read from disk per warm update against PostgreSQL's 130 B. The host model (`bank_reads.rs`, 40,000 customers, 64 MB cache,
a counting file layer that labels each read by the call that made it, the file's extension and the read's length) gives, per update, in passes 1 and 2 (identical):

| call | file | reads | bytes |
|---|---|---|---|
| read-ahead GHN | `.sst`, data blocks and index partitions (4 KB) | 0.602 | 2,376 |
| read-ahead GHN | `.sst`, filters (under 512 B) | 0.395 | 26 |
| GHN on the program's own thread | `.sst`, blocks | 0.006 | 23 |
| REPL | `.sst`, filters | 0.009 | 1 |
| sync point | none | 0 | 0 |

Nothing is read by the write path, the log, a flush or a compaction (no read from a background thread). With a 1 GB cache the same passes read 113 and 0 B per update, so the cause is
cache capacity, not an extra read.

**Cause.** Segments are stored in hierarchic key order: an account lies among its transactions and statements (27 segments, about 1.6 KB in the model), so an account walk touches
every 4 KB block of its range, and the range of a pass (the model's 200 MB; at 100 M segments about 480 MB for 300,000 accounts, an estimate) is several times the cache. A cyclic scan over a
range larger than a CLOCK cache evicts each block before its next use. PostgreSQL keeps accounts in a table of their own (about 30 MB for the same accounts), which fits its buffers. A
scan-resistant policy would keep only the cache's share of the range (about a quarter): not 0. Round 15's higher priority for index partitions made it worse (7.8 against 5.1 KB), and is
reverted (priority 4). The remedy is to store the segments of a type apart from their dependents (data set groups, issue #204), so that an account walk reads account blocks only; to be
measured together with that work.

## Data set groups: the cells at 100 M segments (dsg-050b, image oliviadb:dsg50b, exclusive window)

*Build: a development build before 0.5.0 (the workspace said 0.4.0); the commit was not recorded and the images are gone.*

Internal evidence, not a claim. The same 100 M-segment BANK2 data, 384 MB container and 128 MB cache as rounds 14 and 15, loaded twice: clustered (volume `bank100-olv2`) and with
ACCOUNT in a data set group of its own and TXN, TXNLEG and STMT in a third (`bench/bank-scale/BANK2DB-groups.dbd`, a sorted load of 100,081,873 segments in 1,100 s; the grouped
database has 13.9 GB like the clustered one). One image serves both, so the only difference is the layout. PostgreSQL 16.6 on its own volume. Harness:
`bench/bank-scale/harness/cells17.sh` (3 repetitions; per repetition the two layouts in alternating order with the container recreated on each volume, each block opening with a
discarded cold GU cell because the first cell after a switch reads the host's cold file cache; PostgreSQL once per repetition; medians of 3; every timed pass 9.7 s or longer,
11.6 s or longer for all but one cell; the host 76 to 94 % idle by `top -l 2` before each cell). Raw rows: `bench/published/2026-12-14-dsg-050b/cells.jsonl`.

| cell | groups ops/s | clustered ops/s | PostgreSQL ops/s | groups / PG | clustered / PG | groups / clustered |
|---|---|---|---|---|---|---|
| batch-update, defer off, 1 program, warm | 23,501 | 16,301 | 29,048 | 0.81 | 0.56 | 1.44 |
| batch-update, defer on | 24,928 | 17,411 | 29,048 | 0.86 | 0.60 | 1.43 |
| gnp-dossier cold, 1 program | 1,176 | 1,342 | 382 | 3.08 | 3.51 | 0.88 |
| gnp-dossier cold, 16 programs | 7,412 | 8,187 | 3,908 | 1.90 | 2.10 | 0.91 |
| GU cold, 1 program | 8,495 | 5,751 | 5,673 | 1.50 | 1.01 | 1.48 |
| GU cold, 16 programs | 42,582 | 32,303 | 34,390 | 1.24 | 0.94 | 1.32 |

Disk reads per operation (server counter `read_bytes`): batch-update 3.0 KB with groups against 18.5 KB clustered (PostgreSQL's own buffer reads are not comparable, 0.1 KB through the
counter); GU 4.9 against 7.3 KB; gnp-dossier 67 against 69 KB (the whole record is read either way, one range more per group: 11 % slower at 1 program, 9 % at 16). Server CPU per batch-update:
29 us with groups, 48 clustered, 20 PostgreSQL.

**What this says.** Storing ACCOUNT apart cuts what a warm batch-update reads from disk by a factor of six and lifts it from 0.56 to 0.81 of PostgreSQL (0.86 with defer_repl), the
cause found in the round 15 section "What a warm batch-update reads": the walk over accounts no longer touches the blocks of the transactions between them. Cold GU also gains (its
partitioned search no longer shares blocks with the other types: 1.5 and 1.24 of PostgreSQL). The cost is the whole-record read: a dossier takes one more range per group, 9 to 12 % lower
throughput, still 1.9 to 3.1 times PostgreSQL. batch-update is still below PostgreSQL (0.81): the remaining gap is CPU (29 against 20 us per update), not reads. Not measured: groups
on a database that fits the cache (where the manual's advice is not to group), other group layouts, RTT above 0, the deep dossier. The clustered batch-update ratio here (0.56) is below round 15's
0.66 on the same layout; the PostgreSQL rate was similar, the clustered rate was 16.3 k against 19.7 k, so those absolute rates differ between windows by that much.

## Round trips of batch-update on the bench path (dli-cpu-050c): one per update, not two

**Question.** The groups cell of the previous section reports 2.01 calls per update and 42 us per update; was the cost two round trips of about 21 us (read-ahead not
working on the bench path: the grouped DBD, the control connection of the JNI client, the GHN/REPL sequence, or the image's configuration)?

**Answer: no, there is one round trip per update.** The harness's `calls_per_op` counts the program's calls (GHN, REPL), not requests: the GHN is answered from the
results the server ran ahead of the program and the REPL is the only request. On the real path (Java client, JNI library, TLS, `cells17.sh` settings, volume `bank100-olv3g`,
image `dsg50b`) the server's own counters over a timed pass of 100,000 updates (`bench/published/2026-12-14-dli-cpu-050c/round-trips.txt`): `inline` 1.02 per update, `calls` 1.03,
the client's TCP segments to the server 1.05 per update. No condition of the four candidates is false: the control connection watches, `read_ahead_ok` holds on the grouped
database, the sequence is GHN then REPL of the held segment (the case the server carries the read-ahead across), the image runs with the default window.

**Test.** `oliviadb-dli-lib/tests/round_trips.rs` runs a C program through the client library the Java binding calls against a real server and counts the frames the server answers
(`srvcount::INLINE` + `QUEUED`): 612 requests for 600 GHN+REPL updates; with `OLIVIADB_DLI_READ_AHEAD=0`, 1203 and the test fails. It passes without a code change.

**Where the 42 us go, from numbers already in this document (not new measurements).** The timed operation (GHN + REPL, one round trip) has a median of 22.6 us at the cell's
settings; the pass takes 42.6 us per update, so about 20 us per update lie outside the median: the sync point every 100 updates (a keyed GU and a group-commit wait, `commits` 0.01
per update, a millisecond or more each) and the tail (p99 0.7 ms). The server's per-update CPU (29 us) includes 1.92 GHN results run ahead per update, of which 0.92 are not
given to the program (run past the sync point); that is a cost to look at (limit the read-ahead after a keyed GU, or stop at the commit interval a program shows), not a round trip.
Not measured: a warm 100 M run with counters (the volume was cold in this session after the host's disk filled and Docker had to be restarted).

**Checks.** Full core `check.sh` green (spec 25770ac, `oliviadb-dli-lib` built first); enterprise replay 6643/6687, ratchet 6645 of 6645 hold, also with `OLIVIADB_DLI_FORCE_GROUPS=1`;
forced-groups sweep of oliviadb-dli, -dli-serve, -server and -dli-ffi: 663 passed, 0 failed, 13 ignored. Image `oliviadb:dlicpu050c` built from a Dockerfile copy with its own cache ids
(`Compiling oliviadb-dli` and `oliviadb-server` in the log). The cells of this round are not measured yet: they wait for the window (see the next part).

### The read-ahead past each sync point, and what the sync point costs (same round, probes, not cells)

**Unused read-ahead.** `ahead_results` was 1.92 per update on the real path, with 1.00 given: the batch the server ran when the program asked for a GHN grew by the client's window
(4, doubling after a fully used batch) and the last batch of every 100-update cycle ran past the sync point, where the keyed GU ended it (0.92 per update). The client library (the
JNI binding's) now counts the GHN/GHNP calls between two calls that are neither GHN nor REPL and runs the next cycle's read-ahead no further than the cycle before it was long
(`r_cyc_cur`, `r_cyc_prev`, `oliviadb-dli-ffi/src/lib.rs`; hold walks only, GN/GNP walks keep the window rule). On the real path (Java client, image `oliviadb:dlicpu050c3`, bench image with the new
library): `ahead_results` 0.99 per update in all five probe runs. Test `oliviadb-dli-lib/tests/round_trips.rs`: 1000 updates with a sync point and a keyed GU every 100 (the shape of the bench loop);
1013 results run ahead with the bound, 1791 without it (791 unused); the test allows 128 unused for the first cycle (nothing to learn from) and 2 for each of the nine after. Requests: 1038, not more.

**The sync point.** The server now splits `commit_ns` (new counters `commit_settle_ns`, `commit_lock_ns`, `commit_log_ns`, `commit_wait_ns` in `dli_server`). Three probe runs of 25,000 updates
(`bench/published/2026-12-14-dli-cpu-050c/probe-after-bound.jsonl`), per sync point: total 2.1 / 3.6 / 4.5 ms, of which putting the program's read-ahead back 0.0, waiting for the system lock 0.0, the
engine's sync point (log append) 0.3 / 0.8 / 1.7 ms, and the wait for the group commit to be durable (the log's sync) 1.8 / 2.8 / 2.8 ms. So the cost is the log write and its sync, not locks or the read-ahead.
These probes ran with the volume's data not in the cache and the host at load 150, so the milliseconds are not the warm cell's; the earlier container figure for a sync was about 0.5 ms. At one sync point per 100
updates, 2 ms is 20 us per update, the size of the gap between the 22.6 us median and the 42.6 us per update. PostgreSQL commits every 100 updates in the same loop and pays its own WAL sync there.
**Not measured:** the time between calls inside the client (the JNI crossing and the program's own work): the harness's `client_cpu_us_per_op` (13.8 us warm) is its only figure.

### batch-update cells with the bounded read-ahead (dli-cpu-050c, image `dlicpu050c3`, groups volume bank100-olv3g, window of 12 minutes)

3 repetitions, one warm-up per target, alternating order, 300,000 updates per cell, 1 program (the harness runs batch-update at 1 program only), data in `bench/published/2026-12-14-dli-cpu-050c/cells.jsonl`.

| cell | ops/s per repetition | median | PostgreSQL median | ratio |
|---|---|---|---|---|
| defer off | 25,560 / 23,441 / 24,179 | 24,179 | 30,316 (30,316 / 30,614 / 24,503) | 0.80 |
| defer on | 23,553 / 23,081 / 23,695 | 23,553 | same | 0.78 |

`ahead_results` 0.99 per update (297,000 per 300,000) with defer off. Against the previous section (0.81 and 0.86, image `dsg50b`): defer off is unchanged within the spread (the spread of the PostgreSQL
rate alone, 24.5 to 30.6 k, is larger than the change) and defer on is lower (its p50 is 35 us against 23 us: a sync-point cost shows there, not analysed). The bound removes work and disk reads the server did for
nothing (server CPU 27 to 31 us per update, as before) but does not move the throughput: the gap to PostgreSQL stays the sync point and the one round trip per update. Disk reads per update here (8 to 15 KB)
are higher than in the previous section (3 KB): the volume's cache was cold after the host's disk incident and the cells did not re-warm it, so these cells are not comparable on reads. Cold GU and gnp-dossier not run.
# 4 KiB vs 16 KiB blocks under memory pressure (2026-12-13, edge-050)

**Internal evidence, not a claim.** Host benchmark in process
(`open/crates/oliviadb-memory/tests/block_size_pressure.rs`, ignored by default; run in release
mode with `PRESSURE_DATA_MB=200 PRESSURE_CACHE_MB=16 PRESSURE_ROUNDS=3`). Each store is built
once and cloned via `Db::bulk_load_disjoint` into identical single-level 4 KiB and 16 KiB SST
trees so both block sizes hold the exact same keys, values and timestamps with zero L0 overlap.
Medians of 3 interleaved rounds (4 KiB, 16 KiB, ...), each opening a fresh 16 MiB block cache
over `CountVfs` (wrapping `OsVfs` to count every table-file `read_at` call, bytes read, and
distinct 4 KiB pages touched per op). Taken on a loaded macOS host (1-minute load 44 to 75,
reads served from the OS page cache rather than a cold disk), so wall times reflect host load
while the VFS read, byte, 4 KiB page and block-cache hit counts are deterministic.

### Raw `Db` (391,259 entries × ~512 B, 16 MiB cache, SST 220.2 MiB at 4 KiB vs 204.3 MiB at 16 KiB)

| workload | 4 KiB us/op | 4 KiB reads | 4 KiB bytes | 4 KiB pages | 4 KiB hit | 16 KiB us/op | 16 KiB reads | 16 KiB bytes | 16 KiB pages | 16 KiB hit | 4K/16K time | 4K/16K bytes |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `Db::get` (uniform 200M) | 13.5 | 1.91 | 3,726 | 1.00 | 61.7% | 15.7 | 1.74 | 14,770 | 3.73 | 65.3% | 0.86x | 0.25x |
| `Db::get` (scattered hot, 3k keys) | 4.5 | 0.01 | 24 | 0.01 | 99.9% | 15.6 | 0.90 | 10,846 | 2.74 | 82.0% | 0.29x | 0.002x |
| `Db::iter` (scan 200) | 199.2 | 28.64 | 106,081 | 28.64 | 7.6% | 54.5 | 7.43 | 114,439 | 28.98 | 15.0% | 3.66x | 0.93x |
| `Db::iter` (scan 1000) | 787.6 | 133.84 | 495,127 | 133.84 | 8.5% | 698.7 | 33.23 | 518,151 | 131.13 | 7.1% | 1.13x | 0.96x |
| `Db::iter` (full scan) | 406,825 | 56,382 | 208.5 MB | 56,382 | 0.0% | 273,371 | 13,194 | 206.7 MB | 52,317 | 0.2% | 1.49x | 1.01x |

### `StateStore` (`state` tree: 349,520 items in 40 namespaces, 16 MiB cache, SST 239.9 MiB at 4 KiB vs 228.0 MiB at 16 KiB)

| workload | 4 KiB us/op | 4 KiB reads | 4 KiB bytes | 4 KiB pages | 4 KiB hit | 16 KiB us/op | 16 KiB reads | 16 KiB bytes | 16 KiB pages | 16 KiB hit | 4K/16K time | 4K/16K bytes |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `state::get` (uniform 200M) | 24.6 | 3.05 | 6,531 | 1.70 | 69.5% | 20.8 | 2.40 | 21,218 | 5.38 | 76.0% | 1.18x | 0.31x |
| `state::get` (scattered hot, 2k keys) | 19.2 | 0.94 | 3,379 | 0.88 | 90.6% | 25.3 | 1.45 | 17,056 | 4.34 | 85.5% | 0.76x | 0.20x |
| `state::list` (limit 100) | 726.4 | 20.34 | 71,932 | 18.86 | 96.1% | 560.6 | 6.82 | 89,340 | 22.58 | 98.7% | 1.30x | 0.81x |
| `state::list` (limit 1000) | 5,936 | 173.46 | 634,769 | 167.06 | 96.6% | 5,361 | 42.64 | 625,651 | 158.73 | 99.2% | 1.11x | 1.01x |

### `Memory` (`durable` tree: 21,000 remembers, 500 entities, 200 threads, 16 MiB cache + 16 MiB index budget, SST 246.7 MiB at 4 KiB vs 185.1 MiB at 16 KiB)

| workload | 4 KiB us/op | 4 KiB reads | 4 KiB bytes | 4 KiB pages | 4 KiB hit | 16 KiB us/op | 16 KiB reads | 16 KiB bytes | 16 KiB pages | 16 KiB hit | 4K/16K time | 4K/16K bytes |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `memory::entity_facts` | 481.7 | 27.99 | 83,700 | 21.64 | 91.3% | 550.5 | 9.95 | 120,766 | 30.10 | 96.8% | 0.88x | 0.69x |
| `memory::episodes` (thread scan) | 48,280 | 300.6 | 896,770 | 300.6 | 92.6% | 85,089 | 127.7 | 1,446,251 | 366.6 | 90.9% | 0.57x | 0.62x |
| `memory::recall` (hybrid) | 3,913,670 | 77,691 | 213.2 MB | 51,287 | 67.6% | 4,239,515 | 31,743 | 286.7 MB | 36,553 | 86.6% | 0.92x | 0.74x |

### Takeaway and block-size choice

* **Point reads under memory pressure** strongly favor 4 KiB: uniform random reads pull 0.25x to
  0.31x as many bytes and 4 KiB pages (1.00 vs 3.73 pages on raw `Db::get`; 1.70 vs 5.38 on
  `state::get`). When a scattered hot working set fits in the cache at 4 KiB (~12 MiB) but
  overflows at 16 KiB (~48 MiB), 4 KiB hits 99.9% vs 82.0% on raw `Db::get` (0.29x time, 24 B vs
  10.8 KB/op) and 90.6% vs 85.5% on `state::get` (0.76x time, 0.20x bytes and pages).
* **Pure sequential `Db::iter` scans** clearly lose with 4 KiB (1.13x to 3.66x slower, ~4x as
  many `read_at` calls), so `Options::default().block_size` stays 16 KiB for scan-heavy trees.
* **Application-level scans (`state::list`, `memory::episodes`, `memory::recall`)** do not clearly
  lose with 4 KiB because decryption, JSON decoding, per-item lookups and scoring dominate wall
  time: `state::list` is 1.11x to 1.30x time and 0.81x to 1.01x bytes; `memory::episodes` is 0.57x
  time and 0.62x bytes; `memory::recall` is 0.92x time and 0.74x bytes (though page-aligned 4 KiB
  blocks add +33% SST size for ~1.5 KiB episodes + 1 KiB vectors and touch 1.40x more distinct
  4 KiB pages with 2.45x more `read_at` calls on full-index recall). The `state`, `durable` and
  `session` trees therefore stay on 4 KiB (`Options::point_reads`, verified by
  `shared_cache::trees_use_point_read_blocks`).

# IMS operational scenarios (work counts and times)

The maintenance patterns an IMS shop runs, as tests (`open/crates/oliviadb-dli/tests/ops_scenarios.rs`,
issue 370): unload and reload into a reinitialised database, reorganisation after churn, an initial
load that interleaves ISRT with qualified GU of the previous root, deletion of a key range followed
by reads and inserts into the gap, and checkpoint and restart in the middle of a batch (symbolic
CHKP, a program that ends with ROLL, XRST on the last checkpoint). Each runs at two sizes eight
times apart. **Work** is `iterator_work::visits()`, the keys the iterators examine, and the tests
bound it per call or per segment, so a quadratic path fails. **Time** is of one run.

**Conditions.** In process, on the simulated in-memory file system (no disk), the DL/I engine
only (no network, no language binding), a debug build of OliviaDB 0.5.5 plus the 0.6.0 branch, one
run, on a laptop that was running another build at the same time. The times show the shape (linear
in size), not a speed to quote; the release-build and per-binding timings (C ABI, Python, Java) are
not measured yet. Reproduce with
`cargo test -p oliviadb-engine-dli --test ops_scenarios -- --nocapture --test-threads=1`.

| scenario | size (segments or roots) | work | time |
|---|---|---|---|
| unload | 600 / 4800 segments | 600 / 4800 | 0.5 / 4.2 ms |
| reload (then the unload is byte-equal) | 600 / 4800 segments | the loader does not use the iterators | 1.9 / 21 ms |
| reorganisation (reload, then a full GN walk) | 900 / 7200 segments | 900 / 7200 | 12.6 / 102 ms |
| load with lookups (2 GU per root) | 200 / 1600 roots | 398 / 3198 | 21 / 374 ms |
| delete a range, read, insert into the gap | 200 / 1600 roots | 600 / 4800 (final walk) | 8.9 / 74 ms |
| checkpoint every 25 roots, ROLL, XRST, finish | 200 / 1600 roots | 400 / 3200 (final walk) | 9.4 / 76 ms |

The work grows eightfold with the eightfold size in every row (about one visit per live segment), and the most one call
visits in the load and the range-delete scenarios does not grow with the database.

!!! agent "Ask your agent"
    ```text
    Run the ops_scenarios tests with --nocapture and --release on this machine, add the table to
    docs/benchmarks.md with the machine and build stated, and say which scenario's work grew faster
    than its size.
The maintenance patterns an IMS shop runs, as tests (issue 370): unload and reload into a
reinitialised database, reorganisation after churn, an initial load that interleaves ISRT with
qualified GU of the previous root, deletion of a key range followed by reads and inserts into
the gap, and checkpoint and restart in the middle of a batch (symbolic CHKP, a program that ends
with ROLL, XRST on the last checkpoint). The engine's tests are
`open/crates/oliviadb-dli/tests/ops_scenarios.rs`: each runs at two sizes eight times apart,
and **work** is `iterator_work::visits()`, the keys the iterators examine, bounded per call or
per segment, so a quadratic path fails. The same load, walk and range-delete scenarios (600 and
4,800 segments) also run from the C ABI (`tests/c/ops_scenarios.c`), the Python binding and the
Java binding, which check their results and print their times.

**Conditions.** A **release build** of the 0.6.0 development branch (commit 21f3585a plus these
tests), Apple M3 Max, macOS 27.2.1, **a machine shared with other builds and test runs**. The
engine rows are one run on the simulated in-memory file system (no disk, no network). The binding
rows run on the real file system without `fsync` (`sync` off), calling the library in process: the
C test through `CBLTDLI`, Python through `ctypes` (CPython 3.14), Java through JNI (OpenJDK 17);
each row is the **best of 2 to 4 runs**, because the same run took up to five times as long when
the machine was busy (the C walk of 1,600 roots: 169 to 493 ms). The times show the shape (about
linear in size) and an order of magnitude, not a speed to quote.

Engine, work and time (`cargo test --release -p oliviadb-engine-dli --test ops_scenarios --
--nocapture --test-threads=1`):

| scenario | size (segments or roots) | work | time |
|---|---|---|---|
| unload | 600 / 4,800 segments | 600 / 4,800 | 0.1 / 0.5 ms |
| reload (then the unload is byte-equal) | 600 / 4,800 segments | the loader does not use the iterators | 0.3 / 1.7 ms |
| reorganisation (reload, then a full GN walk) | 900 / 7,200 segments | 900 / 7,200 | 1.9 / 12.9 ms |
| load with lookups (2 GU per root) | 200 / 1,600 roots | 398 / 3,198 | 2.6 / 27 ms |
| delete a range, read, insert into the gap | 200 / 1,600 roots | 600 / 4,800 (final walk) | 1.4 / 9.5 ms |
| checkpoint every 25 roots, ROLL, XRST, finish | 200 / 1,600 roots | 400 / 3,200 (final walk) | 1.5 / 10.6 ms |

The work grows eightfold with the eightfold size in every row (about one visit per live segment),
and the most one call visits in the load and the range-delete scenarios does not grow with the
database.

The same three scenarios through each binding (200 / 1,600 roots, each with two child segments;
the work is not visible through the API):

| scenario | C ABI (`CBLTDLI`) | Python | Java |
|---|---|---|---|
| load with lookups (about 4 calls per root plus 2 per child) | 41 / 272 ms | 16 / 278 ms | 16 / 60 ms |
| GN walk of every segment | 20 / 169 ms | 3.7 / 86 ms | 3.7 / 24 ms |
| delete a range, read, insert into the gap | 22 / 146 ms | 3.2 / 75 ms | 3.2 / 28 ms |

Reading: with eight times the roots each scenario took 5 to 9 times as long in its best run (the
C walk 8.4 times, Python's load 17 times because its smaller size ran at 16 ms in the best run and
the larger one at 278 ms: the Python figures vary most). The best runs show no scenario growing
faster than its size; the noisy runs are too noisy to say more. Why the bindings differ from each
other, and from the engine's in-process numbers (the engine rows have no file system and no call
boundary), was not measured here.

!!! agent "Ask your agent"
    ```text
    Run the ops_scenarios tests with --nocapture and --release on this machine, and the C, Python
    and Java scenario tests of the bindings, add the tables to docs/benchmarks.md with the machine
    and build stated, and say which scenario's work or time grew faster than its size.
    ```


## Data block compression (LZ4)

Conditions: `cargo bench -p oliviadb-core --bench compression`, 300,000 bank-like records
(`bank/cust/acct/tx` keys, JSON values with names, a random 19-digit number, an amount, a date,
a status and a memo; 53.0 MiB of keys and values), one tree compacted into tables, an 8 MiB
block cache, one client, a laptop that was heavily loaded (load average above 300: the times are
the best of five rounds and still vary by tens of percent; the sizes are exact).

| codec | block | tables MiB | ratio | point read, us (cache miss) | scan MiB/s |
| --- | --- | --- | --- | --- | --- |
| none | 4 KiB | 53.0 | 1.00 | 3.4 to 15 | 220 to 1000 |
| lz4 | 4 KiB | 19.5 | 2.72 | 5.6 to 14 | 220 to 320 |
| none | 16 KiB | 51.0 | 1.04 | 6 to 15 | 170 to 1280 |
| lz4 | 16 KiB | 15.9 | 3.34 | 9.5 to 49 | 70 to 330 |
| none | 32 KiB | 50.7 | 1.05 | 9 to 46 | 200 to 1250 |
| lz4 | 32 KiB | 15.0 | 3.54 | 36 to 66 | 120 to 950 |

Load plus compaction took 5.4 to 7.8 s with lz4 against 2.4 to 4.0 s without. The default stays
`none`: the saving is large, but writes cost up to twice the time, point reads on a cold cache
cost more, and a tree with format 4 tables cannot be opened by a 0.6.0 build. Choose `lz4`
(`compression` option, or `OLIVIADB_TABLE_COMPRESSION=lz4`) when disk, backups or replication
traffic dominate. A table with a codec packs its blocks instead of padding them to 4 KiB; the
block cache holds decompressed blocks, so a hit costs the same as without compression.
Not measured: ZSTD (not offered), a compression level (LZ4 has one fixed setting here).
