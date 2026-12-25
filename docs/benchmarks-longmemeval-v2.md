<!-- SPDX-License-Identifier: Apache-2.0 -->
# LongMemEval-V2: what can be run here, and what was

**In short.** OliviaDB has **no published LongMemEval-V2 accuracy**, and this page says why. The
benchmark scores the answers of a fixed reader language model and, for 156 of its 451 questions,
a language-model judge; the repository's own runs use a GPU-served 9-billion-parameter reader, an
8-billion-parameter embedding model and a hosted judge with an API key. None of these runs on the
machine of these measurements, and OliviaDB itself runs no reader. What is measured instead is the
part that needs none: how much of the benchmark's history OliviaDB takes in and how fast it answers
a query, and, for the questions whose reference answer is a set of phrases, whether those phrases
are in the context it returns. That last number is **not accuracy** and is not comparable with any
leaderboard entry. Results of other systems, from their authors, are not repeated here.

This page is part of the lab notes ([benchmarks](benchmarks.md)) and is the answer to
[#194](https://github.com/OliviaDB/oliviadb/issues/194), as far as it can be answered today.

## The benchmark, from its public definition

Source: the project page (xiaowu0162.github.io/longmemeval-v2), the paper (arXiv 2605.12493), the
code (github.com/xiaowu0162/LongMemEval-V2) and the data
(huggingface.co/datasets/xiaowu0162/longmemeval-v2, Apache-2.0, 1.2 GB of trajectories plus
screenshot archives), as of 2026-12-17.

* **Task.** A memory system implements `Insert(trajectory)` and `Query(question) -> context`. The
  trajectories of a haystack are inserted in order; for each question the system returns a
  length-bounded, possibly multimodal, context; a fixed reader answers from that context; the
  answer is scored. Reported: answer accuracy and query latency.
* **Questions.** 451, in two domains (web 240, enterprise 211), five abilities (static state
  recall, dynamic state tracking, workflow knowledge, environment gotchas, premise awareness; in the
  data as `static-environment`, `dynamic-environment`, `procedure`, `errors-gotchas`, and the `-abs`
  variants that test abstention). 29 questions carry a screenshot.
* **Scoring.** By `eval_function`: `norm_phrase_set_match` 200 questions (and 26 ordered),
  `mc_choice_match` 68, `llm_abstention_checker` 128 and `llm_gotchas_checker` 28 (these two need a
  judge model).
* **Haystacks.** Small tier: 100 trajectories per question, one haystack per domain; medium tier:
  up to 500 trajectories, up to 115 million tokens. A trajectory is a sequence of states, each with
  a URL, an action, a thought, an accessibility tree and a screenshot.
* **The data has no evidence labels**: a question has its answer and its evaluator, not the
  trajectories or states that hold the evidence. Evidence recall, as in the LoCoMo and LongMemEval-S
  runs of these notes, cannot be computed.

## What stops a full run

| needed | for | here |
|---|---|---|
| a reader model behind an OpenAI-compatible endpoint (the paper: Qwen3.5-9B, GPU) | every question | none; OliviaDB runs no reader and this machine has no accelerator endpoint |
| an LLM judge and its API key (default: a hosted model) | 156 questions | no key; a key is not used for this |
| screenshots (two tar.gz archives) and a multimodal context | 29 question images, state images | not used: OliviaDB memory stores text |
| a stale-fact measure | the share of answers that use a superseded fact | needs the answers; the benchmark has no label for it |
| other memory layers run the same way | the comparison | each needs the same reader; not run |

None of these is something OliviaDB's memory is missing; they are what the evaluation needs around
it. A run needs a reader and a judge supplied by the person who runs it; the harness below
is the OliviaDB half of that run.

## What was run

The raw output of these runs is not in the repository; the script below runs them again.

`tools/bench/lme2/run.sh` downloads the data (checksums verified against the dataset's `checksums.sha256`),
waits for a host load below 12, and runs `open/crates/oliviadb-memory/examples/lme2_probe.rs`: the small tier's two haystacks
(100 trajectories each) go into OliviaDB memory as one episode per state (URL, action, thought and
accessibility tree as text; session durability; the library's default hash embedder, **not** the
bge-small model of the other memory runs), and each question's text is a recall with a 4,000-token
budget. Host Apple M3 Max, macOS 27.2.1, checkout `62f521c8`, one process, load 11.4 before and 8.9
(one-minute) after, **one run**, no repetition.

| domain | trajectories / episodes / text | ingest | recall latency: median / p95 / max | phrase questions | phrases all in the recalled context | phrases all anywhere in the haystack |
|---|---|---|---|---|---|---|
| web | 100 / 1,737 / 66.6 M chars | 22.4 s | 18.8 / 167.7 / 3,239 ms | 118 | 24 | 116 |
| enterprise | 100 / 3,358 / 83.1 M chars | 22.9 s | 15.7 / 63.6 / 3,767 ms | 108 | 34 | 108 |

"Phrase questions" are those scored by `norm_phrase_set_match` whose answer is a set of phrases; a question counts when every
phrase (lower-cased, punctuation folded) occurs in the text. The last column is the ceiling for any memory layer on these
questions. Reading it:

* **This is not accuracy.** Presence of the phrases is necessary for a reader to answer and says nothing about whether it does.
* **The recalled context is often empty.** The median context is 2,623 tokens for web and 0 for enterprise: a state
  of this benchmark is an accessibility tree of tens of thousands of characters, and an episode that does not fit the
  budget is not shown (the recall then reports the budget it would need; it does not substitute a weaker item). Ingesting every state as one
  episode is the simplest choice, not the best one; splitting a state, or a larger budget, is the obvious next measurement (made below for splitting).
* The maximum latencies (3.2 and 3.8 s) are single recalls; the p95 is the figure to read.
* Stale facts: the benchmark has no label for a superseded fact, and no claims are written here, so the share of answers that use one is not measured.

## After splitting large states ([#425](https://github.com/OliviaDB/oliviadb/issues/425))

Recall shows an episode that is larger than the budget by its best-matching parts instead of leaving it out
([Large episodes](guide-agent-memory.md#large-episodes)). The same probe, same data, same 4,000-token budget,
the branch of this change, **one run** at a one-minute load of 14 to 17 (the first run was at 9 to 11, so latencies
are not comparable):

| domain | median context | phrases all in the recalled context, before | after | phrases all anywhere in the haystack | recall latency median / p95 / max, after |
|---|---|---|---|---|---|
| web | 2,623 -> 3,768 tokens | 24 of 118 | **32 of 118** | 116 | 34.5 / 150.9 / 3,274 ms |
| enterprise | 0 -> 3,748 tokens | 34 of 108 | **57 of 108** | 108 | 29.1 / 77.9 / 6,588 ms |

The contexts are no longer empty for enterprise (median 0 to 3,748 tokens) and the share of phrase questions whose
phrases are all in the context rose from 20 % to 27 % (web) and from 31 % to 53 % (enterprise). It is still
**not accuracy**: a reader may or may not use what is there. The pieces are chosen by the number of distinct query
terms they hold, so a question whose phrases sit in a state the ranking does not put first stays out of reach; ranking and
the larger budget are the other two levers and were not changed. The median latency is higher than in the first run;
the load differs, and cutting and scoring pieces of a 60 KB state is work the first run did not do, so this run does
not show how much of it is which.

## Not done

Accuracy with a fixed reader and judge; the medium tier (500 trajectories, up to 115 M tokens); embeddings
from a model; comparisons with other memory layers run the same way (results published by other authors are
not reproduced here and would be reported separately).

```sh
tools/bench/lme2/run.sh [DATA_DIR]     # 1.2 GB download on first use
```
