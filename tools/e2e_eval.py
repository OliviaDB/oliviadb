#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""End-to-end answer accuracy of memory contexts, judged by an LLM (Claude Code headless).

Input: the JSONL written by `cargo run --release -p oliviadb-models --example eval_contexts`
(per question: item indices chosen by each system and budget, item dates and texts).
For each (question, system, budget) and for the full conversation it builds the
benchmark's own answer prompt, asks the model, asks the model to judge with the
benchmark's judge prompt, and writes one result line.

Prompts are the published ones, copied verbatim (see docs/e2e-eval.md for sources):
  LoCoMo   answer: snap-research/locomo task_eval/gpt_utils.py (QA_PROMPT, CONV_START_PROMPT,
           the category-2 date hint, the RAG context line format of task_eval/rag_utils.py)
           judge:  mem0ai/mem0 evaluation/metrics/llm_judge.py (ACCURACY_PROMPT, the "J" metric)
  LongMemEval answer and judge: xiaowu0162/LongMemEval src/generation/run_generation.py
           (no-CoT, natural-language history) and src/evaluation/evaluate_qa.py
           (get_anscheck_prompt, per question type).

Model calls: `claude -p --model haiku --output-format json` with prompt on stdin, no tools,
no settings, no session files, run from an empty directory. Every call is cached under
private/eval-cache by the SHA-256 of (model tag, prompt); a rerun costs nothing. At most
`--jobs` calls run at once (default 2); rate limits back off; a usage-limit message stops the run.

  e2e_eval.py estimate --ctx F.jsonl [--full]
  e2e_eval.py run      --ctx F.jsonl --out DIR [--systems ..] [--budgets ..] [--full] [--jobs N]
                       [--judge single|none|batchN]
  e2e_eval.py report   DIR [DIR ...]
  e2e_eval.py rejudge  DIR --batch N --out DIR2      (batched judging against cached single verdicts)
  e2e_eval.py batch-answer --ctx F.jsonl --cell SYS@B --first N --batch N --out DIR

Batched judging (`--judge batchN`) sends N (question, gold, answer) items per call under the
benchmark's own judge instructions (one judge type per batch) and asks for one label per line;
an item whose label is missing is judged singly. See docs/e2e-eval.md for when it is used.
"""
import argparse, collections, tempfile, hashlib, json, math, os, pathlib, re, subprocess, sys, threading, time
from concurrent.futures import ThreadPoolExecutor

ROOT = pathlib.Path(__file__).resolve().parent.parent
CACHE = ROOT / "private" / "eval-cache"
EVAL_DIR = pathlib.Path(os.environ.get("HOME", "/")) / ".cache" / "oliviadb-eval"
MODEL = "haiku"
SYSTEM_PROMPT = "You are a helpful assistant."
CLI = ["claude", "-p", "--model", MODEL, "--output-format", "json", "--tools", "", "--no-session-persistence",
       "--disable-slash-commands", "--strict-mcp-config", "--setting-sources", "", "--system-prompt", SYSTEM_PROMPT]
CALL_TAG = f"{MODEL}|{SYSTEM_PROMPT}|v1"

# ---------------------------------------------------------------- published prompts
# snap-research/locomo @ 3eb6f2c585f5e1699204e3c3bdf7adc5c28cb376, task_eval/gpt_utils.py
LOCOMO_QA_PROMPT = """
Based on the above context, write an answer in the form of a short phrase for the following question. Answer with exact words from the context whenever possible.

Question: {} Short answer:
"""
LOCOMO_CONV_START = "Below is a conversation between two people: {} and {}. The conversation takes place over multiple days and the date of each conversation is wriiten at the beginning of the conversation.\n\n"
LOCOMO_CAT2_HINT = " Use DATE of CONVERSATION to answer with an approximate date."

# mem0ai/mem0 @ b3ede5b7c0ac0e847b03786a603c107ac943b3ee (parent of the commit that moved
# evaluation/ to mem0ai/memory-benchmarks), evaluation/metrics/llm_judge.py
MEM0_ACCURACY_PROMPT = """
Your task is to label an answer to a question as ’CORRECT’ or ’WRONG’. You will be given the following data:
    (1) a question (posed by one user to another user),
    (2) a ’gold’ (ground truth) answer,
    (3) a generated answer
which you will score as CORRECT/WRONG.

The point of the question is to ask about something one user should know about the other user based on their prior conversations.
The gold answer will usually be a concise and short answer that includes the referenced topic, for example:
Question: Do you remember what I got the last time I went to Hawaii?
Gold answer: A shell necklace
The generated answer might be much longer, but you should be generous with your grading - as long as it touches on the same topic as the gold answer, it should be counted as CORRECT.

For time related questions, the gold answer will be a specific date, month, year, etc. The generated answer might be much longer or use relative time references (like "last Tuesday" or "next month"), but you should be generous with your grading - as long as it refers to the same date or time period as the gold answer, it should be counted as CORRECT. Even if the format differs (e.g., "May 7th" vs "7 May"), consider it CORRECT if it's the same date.

Now it's time for the real question:
Question: {question}
Gold answer: {gold_answer}
Generated answer: {generated_answer}

First, provide a short (one sentence) explanation of your reasoning, then finish with CORRECT or WRONG.
Do NOT include both CORRECT and WRONG in your response, or it will break the evaluation script.

Just return the label CORRECT or WRONG in a json format with the key as "label".
"""

# xiaowu0162/LongMemEval @ 9e0b455f4ef0e2ab8f2e582289761153549043fc
# src/generation/run_generation.py (retriever_type != no-retrieval, cot false, history_format nl)
LME_ANSWER_PROMPT = "I will give you several history chats between you and a user. Please answer the question based on the relevant chat history.\n\n\nHistory Chats:\n\n{}\n\nCurrent Date: {}\nQuestion: {}\nAnswer:"
# src/evaluation/evaluate_qa.py get_anscheck_prompt
LME_JUDGE = {
    "default": "I will give you a question, a correct answer, and a response from a model. Please answer yes if the response contains the correct answer. Otherwise, answer no. If the response is equivalent to the correct answer or contains all the intermediate steps to get the correct answer, you should also answer yes. If the response only contains a subset of the information required by the answer, answer no. \n\nQuestion: {}\n\nCorrect Answer: {}\n\nModel Response: {}\n\nIs the model response correct? Answer yes or no only.",
    "temporal-reasoning": "I will give you a question, a correct answer, and a response from a model. Please answer yes if the response contains the correct answer. Otherwise, answer no. If the response is equivalent to the correct answer or contains all the intermediate steps to get the correct answer, you should also answer yes. If the response only contains a subset of the information required by the answer, answer no. In addition, do not penalize off-by-one errors for the number of days. If the question asks for the number of days/weeks/months, etc., and the model makes off-by-one errors (e.g., predicting 19 days when the answer is 18), the model's response is still correct. \n\nQuestion: {}\n\nCorrect Answer: {}\n\nModel Response: {}\n\nIs the model response correct? Answer yes or no only.",
    "knowledge-update": "I will give you a question, a correct answer, and a response from a model. Please answer yes if the response contains the correct answer. Otherwise, answer no. If the response contains some previous information along with an updated answer, the response should be considered as correct as long as the updated answer is the required answer.\n\nQuestion: {}\n\nCorrect Answer: {}\n\nModel Response: {}\n\nIs the model response correct? Answer yes or no only.",
    "single-session-preference": "I will give you a question, a rubric for desired personalized response, and a response from a model. Please answer yes if the response satisfies the desired response. Otherwise, answer no. The model does not need to reflect all the points in the rubric. The response is correct as long as it recalls and utilizes the user's personal information correctly.\n\nQuestion: {}\n\nRubric: {}\n\nModel Response: {}\n\nIs the model response correct? Answer yes or no only.",
}

FULL_FIRST = 10**9  # full-context runs for the first N questions only (--full-first)
LOCOMO_CATS = {1: "multi-hop", 2: "temporal", 3: "open-domain", 4: "single-hop"}


# ---------------------------------------------------------------- model calls
class Stop(Exception):
    pass


STATS = collections.Counter()
STATS_LOCK = threading.Lock()
SEM = threading.Semaphore(2)
JOBS = 2
STOP = threading.Event()
CWD = None


def cwd():
    global CWD
    if CWD is None:
        CWD = pathlib.Path(os.environ.get("EVAL_CWD") or (pathlib.Path(tempfile.gettempdir()) / "oliviadb-eval-cwd"))
        CWD.mkdir(parents=True, exist_ok=True)
    return CWD


def call(prompt, kind):
    """One cached model call; returns the stored record (key `result` is the model's text)."""
    key = hashlib.sha256((CALL_TAG + "\0" + prompt).encode()).hexdigest()
    path = CACHE / key[:2] / (key + ".json")
    if path.exists():
        with STATS_LOCK:
            STATS["cached"] += 1
        return json.loads(path.read_text())
    delay = 20
    for attempt in range(40):
        if STOP.is_set():
            raise Stop()
        with SEM:
            t0 = time.time()
            try:
                p = subprocess.run(CLI, input=prompt, capture_output=True, text=True, cwd=cwd(), timeout=900)
                out, err, rc = p.stdout, p.stderr, p.returncode
            except subprocess.TimeoutExpired:
                out, err, rc = "", "timeout", 124
            dt = time.time() - t0
        data = None
        try:
            data = json.loads(out)
        except Exception:
            pass
        if data is not None and not data.get("is_error") and rc == 0 and isinstance(data.get("result"), str) and data["result"].strip():
            rec = {"result": data["result"], "usage": data.get("usage"), "cost_usd": data.get("total_cost_usd"),
                   "model": list((data.get("modelUsage") or {}).keys()), "duration_ms": data.get("duration_ms"),
                   "kind": kind, "wall_s": round(dt, 2)}
            path.parent.mkdir(parents=True, exist_ok=True)
            tmp = path.with_suffix(".tmp%d" % threading.get_ident())
            tmp.write_text(json.dumps(rec))
            tmp.rename(path)
            with STATS_LOCK:
                STATS["calls"] += 1
                STATS["wall_s"] += dt
                STATS["in_tokens"] += sum((rec["usage"] or {}).get(k, 0) for k in ("input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"))
            return rec
        msg = ((data or {}).get("result") or "") + " " + err + " " + out[:300]
        low = msg.lower()
        with STATS_LOCK:
            STATS["errors"] += 1
        if "weekly" in low or "usage limit" in low or "limit reached" in low or "out of extra usage" in low:
            STOP.set()
            print("USAGE LIMIT: " + msg[:400], file=sys.stderr)
            raise Stop()
        print(f"call failed (attempt {attempt}, rc {rc}): {msg[:200]!r}; sleeping {delay}s", file=sys.stderr)
        time.sleep(delay)
        delay = min(delay * 2, 900)
    raise RuntimeError("giving up on a call")


# ---------------------------------------------------------------- contexts
def lme_sort_key(date):
    return tuple(int(x) for x in re.findall(r"\d+", date))


def locomo_turn(text, date):
    sp, _, body = text.partition(": ")
    m = re.search(r" \[shares a photo: (.*)\]$", body, re.S)
    cap = ""
    if m:
        body, cap = body[: m.start()], "[shares %s]\n" % m.group(1)
    return '(%s) %s said, "%s"\n%s' % (date, sp, body, cap)


def retrieved_context(rec, ids):
    items = rec["items"]
    if rec["bench"] == "locomo":
        return "\n".join(locomo_turn(items[str(i)]["text"], items[str(i)]["date"]) for i in sorted(ids))
    chunks = sorted(((items[str(i)]["date"], items[str(i)]["text"]) for i in ids), key=lambda x: lme_sort_key(x[0]))
    return "".join("\n### Session %d:\nSession Date: %s\nSession Content:\n%s\n" % (n + 1, d, "\n\n" + t) for n, (d, t) in enumerate(chunks))


_LOCOMO = None
_LME = {}


def locomo_data():
    global _LOCOMO
    if _LOCOMO is None:
        _LOCOMO = json.loads((EVAL_DIR / "locomo10.json").read_text())
    return _LOCOMO


def lme_haystack(rec):
    f = "longmemeval_s.json" if rec["bench"] == "lme" else "longmemeval_m_dev30.json"
    if f not in _LME:
        _LME[f] = {q["question_id"]: q for q in json.loads((EVAL_DIR / f).read_text())}
    return _LME[f][rec["key"]]


def full_context(rec):
    if rec["bench"] == "locomo":
        c = locomo_data()[rec["conv"]]["conversation"]
        ks = sorted(int(k.split("_")[-1]) for k in c if k.startswith("session_") and "date_time" not in k)
        out = ""
        for i in ks:
            out += "\n\n"
            conv = ""
            for d in c["session_%d" % i]:
                conv += d["speaker"] + ' said, "' + d["text"] + '"' + "\n"
                if "blip_caption" in d:
                    conv += " and shared %s." % d["blip_caption"]
                conv += "\n"
            out += "DATE: " + c["session_%d_date_time" % i] + "\n" + "CONVERSATION:\n" + conv
        return out
    q = lme_haystack(rec)
    sess = sorted(zip(q["haystack_dates"], q["haystack_sessions"]), key=lambda x: lme_sort_key(x[0]))
    s = ""
    for n, (d, turns) in enumerate(sess):
        body = "".join("\n\n{}: {}".format(t["role"], t["content"].strip()) for t in turns)
        s += "\n### Session %d:\nSession Date: %s\nSession Content:\n%s\n" % (n + 1, d, body)
    return s


def answer_prompt(rec, context):
    if rec["bench"] == "locomo":
        q = rec["question"] + (LOCOMO_CAT2_HINT if rec["category"] == 2 else "")
        return LOCOMO_CONV_START.format(rec["speakers"][0], rec["speakers"][1]) + context + "\n\n" + LOCOMO_QA_PROMPT.format(q)
    return LME_ANSWER_PROMPT.format(context, rec["qdate"], rec["question"])


def judge_prompt(rec, response):
    ans = str(rec["answer"])
    if rec["bench"] == "locomo":
        return MEM0_ACCURACY_PROMPT.format(question=rec["question"], gold_answer=ans, generated_answer=response)
    t = LME_JUDGE.get(rec["category"], LME_JUDGE["default"])
    return t.format(rec["question"], ans, response)


def parse_judge(rec, text):
    if rec["bench"] == "locomo":
        m = re.search(r'"label"\s*:\s*"?\s*([A-Za-z]+)', text)
        word = m.group(1).upper() if m else None
        if word not in ("CORRECT", "WRONG"):
            found = re.findall(r"CORRECT|WRONG", text.upper())
            word = found[-1] if found else None
        return None if word is None else int(word == "CORRECT")
    return int("yes" in text.lower())


def tokens(s):
    return len(s) // 4


def jobs(recs, systems, budgets, full):
    for n, rec in enumerate(recs):
        for sysname in systems:
            for b in budgets:
                k = "%s@%d" % (sysname, b)
                if k in rec["sel"]:
                    yield rec, sysname, b, k
        if full and n < FULL_FIRST:
            yield rec, "full", 0, "full"


def build(rec, k):
    ctx = full_context(rec) if k == "full" else retrieved_context(rec, rec["sel"][k])
    return ctx, answer_prompt(rec, ctx)


def load(path):
    return [json.loads(l) for l in open(path)]


# ---------------------------------------------------------------- commands
def cmd_estimate(a):
    recs = load(a.ctx)
    systems = a.systems.split(",")
    budgets = [int(x) for x in a.budgets.split(",")]
    uniq = {}
    total = 0
    toks = 0
    for rec, s, b, k in jobs(recs, systems, budgets, a.full):
        ctx, p = build(rec, k)
        total += 1
        uniq.setdefault(hashlib.sha256(p.encode()).hexdigest(), tokens(p))
    toks = sum(uniq.values())
    print(f"{len(recs)} questions, {total} (question, system, budget) cells, {len(uniq)} distinct answer prompts")
    print(f"calls: {len(uniq)} answers + up to {len(uniq)} judgements = {2 * len(uniq)}; context tokens to send: {toks / 1e6:.2f} M (approx 4 chars/token)")


def cmd_run(a):
    recs = load(a.ctx)
    if a.shuffle is not None:
        # Question order fixed by the seed, so that a run stopped early has judged a uniform
        # random sample of the questions, with every system on the same questions.
        import random
        recs.sort(key=lambda r: (r["bench"], str(r["key"])))
        random.Random(a.shuffle).shuffle(recs)
    systems = a.systems.split(",")
    budgets = [int(x) for x in a.budgets.split(",")]
    out = pathlib.Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    lock = threading.Lock()
    done = collections.Counter()
    t0 = time.time()
    resf = open(out / "results.jsonl", "w")
    allj = list(jobs(recs, systems, budgets, a.full))
    jmode = a.judge
    pending = []

    def work(job):
        rec, s, b, k = job
        if STOP.is_set():
            return
        try:
            ctx, p = build(rec, k)
            ans = call(p, "answer")
            if jmode == "single":
                jp = judge_prompt(rec, ans["result"].strip())
                jr = call(jp, "judge")
                label = parse_judge(rec, jr["result"])
                jtext = jr["result"]
            else:
                label, jtext = None, ""
        except Stop:
            return
        row = {"bench": rec["bench"], "key": rec["key"], "category": rec["category"], "system": s, "budget": b,
               "ctx_tokens": tokens(ctx), "prompt_tokens": tokens(p), "n_items": len(rec["sel"][k]) if k != "full" else rec["n_items"],
               "question": rec["question"], "gold": str(rec["answer"]), "answer": ans["result"], "judge": jtext, "label": label}
        with lock:
            if jmode.startswith("batch"):
                pending.append((rec, row))
                done["n"] += 1
                return
            resf.write(json.dumps(row) + "\n")
            resf.flush()
            done["n"] += 1
            if done["n"] % 25 == 0:
                with STATS_LOCK:
                    st = dict(STATS)
                print(f"{done['n']}/{len(allj)} cells, {time.time() - t0:.0f} s, calls {st.get('calls', 0)} new / {st.get('cached', 0)} cached, errors {st.get('errors', 0)}", file=sys.stderr, flush=True)

    # Distinct prompts first would help the cache; plain order keeps partial results balanced.
    with ThreadPoolExecutor(max_workers=JOBS) as ex:
        list(ex.map(work, allj))
    if jmode.startswith("batch") and not STOP.is_set():
        order = {id(r): n for n, (_, r) in enumerate(pending)}
        pending.sort(key=lambda x: order[id(x[1])])
        for rec, row in judge_batched(pending, int(jmode[5:])):
            resf.write(json.dumps(row) + "\n")
    resf.close()
    with STATS_LOCK:
        st = dict(STATS)
    summary = {"cells": len(allj), "done": done["n"], "wall_s": round(time.time() - t0), "calls_new": st.get("calls", 0), "calls_cached": st.get("cached", 0),
               "errors": st.get("errors", 0), "model_wall_s": round(st.get("wall_s", 0)), "input_tokens_new": st.get("in_tokens", 0), "stopped": STOP.is_set()}
    (out / "summary.json").write_text(json.dumps(summary))
    print(json.dumps(summary))
    if STOP.is_set():
        sys.exit(3)


# ---------------------------------------------------------------- batched judging
def judge_instructions(rec):
    """The benchmark's judge prompt with the item removed (everything before the item fields),
    and the word pair it answers with."""
    if rec["bench"] == "locomo":
        head = MEM0_ACCURACY_PROMPT.split("Now it's time for the real question:")[0]
        return head.strip(), ("CORRECT", "WRONG")
    t = LME_JUDGE.get(rec["category"], LME_JUDGE["default"])
    return t.split("\n\nQuestion: {}")[0].strip(), ("yes", "no")


def batch_judge_prompt(items):
    """items: [(rec, response)], all with the same judge instructions."""
    instr, (pos, neg) = judge_instructions(items[0][0])
    gold = "Rubric" if items[0][0]["category"] == "single-session-preference" else ("Gold answer" if items[0][0]["bench"] == "locomo" else "Correct Answer")
    resp = "Generated answer" if items[0][0]["bench"] == "locomo" else "Model Response"
    body = "".join(f"\n[Item {n + 1}]\nQuestion: {r['question']}\n{gold}: {r['answer']}\n{resp}: {x}\n" for n, (r, x) in enumerate(items))
    return (f"{instr}\n\nYou will grade {len(items)} items, each on its own: apply the instructions above to every item"
            f" independently of the others.\n{body}\nOutput exactly {len(items)} lines, one per item in order, each"
            f" `<item number>: {pos}` or `<item number>: {neg}`, and nothing else.")


def parse_batch(text, n, pos, neg):
    out = {}
    for m in re.finditer(r"(?im)^\W*(?:item\s*)?(\d+)\W*[:.)\-]\W*(%s|%s)\b" % (pos, neg), text):
        k = int(m.group(1))
        if 1 <= k <= n and k not in out:
            out[k] = int(m.group(2).lower() == pos.lower())
    return out


def judge_batched(pending, size, jobs=None):
    """pending: [(rec, row)] with row["answer"]; fills row label/judge; yields (rec, row)."""
    groups = collections.defaultdict(list)
    for rec, row in pending:
        groups[judge_instructions(rec)[0]].append((rec, row))
    batches = [g[i:i + size] for g in groups.values() for i in range(0, len(g), size)]

    def one(batch):
        p = batch_judge_prompt([(rec, row["answer"].strip()) for rec, row in batch])
        try:
            r = call(p, "judge-batch")
        except Stop:
            return
        _, (pos, neg) = judge_instructions(batch[0][0])
        got = parse_batch(r["result"], len(batch), pos, neg)
        for n, (rec, row) in enumerate(batch):
            if n + 1 in got:
                row["label"], row["judge"], row["judge_mode"] = got[n + 1], f"batch{size}", f"batch{size}"
            else:
                with STATS_LOCK:
                    STATS["batch_missing"] += 1
                try:
                    jr = call(judge_prompt(rec, row["answer"].strip()), "judge")
                except Stop:
                    return
                row["label"], row["judge"], row["judge_mode"] = parse_judge(rec, jr["result"]), jr["result"], "single-fallback"

    with ThreadPoolExecutor(max_workers=jobs or JOBS) as ex:
        list(ex.map(one, batches))
    for rec, row in pending:
        if row.get("judge_mode"):
            yield rec, row


def ctx_index(paths):
    idx = {}
    for path in paths:
        for rec in load(path):
            idx[(rec["bench"], rec["key"])] = rec
    return idx


def cmd_rejudge(a):
    """Re-judge the rows of earlier runs in batches; compare with their single verdicts."""
    rows = load(pathlib.Path(a.dir) / "results.jsonl")
    recs = ctx_index(a.ctx)
    pending = [(recs[(r["bench"], r["key"])], dict(r)) for r in rows]
    out = pathlib.Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    res = list(judge_batched(pending, a.batch))
    with open(out / "results.jsonl", "w") as f:
        for _, row in res:
            f.write(json.dumps(row) + "\n")
    old = {(r["key"], r["system"], r["budget"]): r["label"] for r in rows}
    agree = sum(old[(r["key"], r["system"], r["budget"])] == r["label"] for _, r in res)
    print(f"batch {a.batch}: {len(res)} of {len(rows)} rows re-judged; agreement with single verdicts {agree}/{len(res)} = {agree / max(len(res), 1):.4f}; stats {dict(STATS)}")
    per = collections.defaultdict(lambda: [0, 0, 0])
    for _, r in res:
        g = per[(r["system"], r["budget"])]
        g[0] += 1
        g[1] += old[(r["key"], r["system"], r["budget"])] or 0
        g[2] += r["label"] or 0
    worst = 0
    for g, (n, k1, k2) in sorted(per.items(), key=lambda x: (x[0][0], x[0][1])):
        d = (k2 - k1) / n
        worst = max(worst, abs(d))
        print(f"  {g[0]}@{g[1]}: n {n} single {k1 / n:.3f} batch {k2 / n:.3f} diff {d:+.3f}")
    print(f"  largest per-system difference {worst:.3f}")


BATCH_ANSWER = """Below are {n} separate tasks. Each task has its own conversation excerpt and one question about it. Answer each question from its own excerpt only.
{body}
Output exactly {n} lines, one per task in order, each `<task number>: <short answer>`, and nothing else."""


def cmd_batch_answer(a):
    """Answers of the first N questions in batches (one prompt per batch), each judged singly."""
    recs = [r for r in load(a.ctx) if a.cell in r["sel"]][: a.first]
    out = pathlib.Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    rows = []
    for i in range(0, len(recs), a.batch):
        chunk = recs[i:i + a.batch]
        body = ""
        for n, rec in enumerate(chunk):
            ctx, p = build(rec, a.cell)
            body += f"\n=== Task {n + 1} ===\n{p.strip()}\n"
        r = call(BATCH_ANSWER.format(n=len(chunk), body=body), "answer-batch")
        got = {}
        for m in re.finditer(r"(?m)^\W*(?:task\s*)?(\d+)\W*[:.)]\s*(.+)$", r["result"]):
            got.setdefault(int(m.group(1)), m.group(2).strip())
        for n, rec in enumerate(chunk):
            single = call(build(rec, a.cell)[1], "answer")["result"].strip()
            rows.append((rec, got.get(n + 1, ""), single))

    def judge(item):
        rec, b, s = item
        jb = parse_judge(rec, call(judge_prompt(rec, b), "judge")["result"]) if b else 0
        js = parse_judge(rec, call(judge_prompt(rec, s), "judge")["result"])
        return rec, b, s, jb, js

    with ThreadPoolExecutor(max_workers=JOBS) as ex:
        res = list(ex.map(judge, rows))
    with open(out / f"batch{a.batch}.jsonl", "w") as f:
        for rec, b, s, jb, js in res:
            f.write(json.dumps({"key": rec["key"], "question": rec["question"], "gold": str(rec["answer"]), "batched": b, "single": s, "label_batched": jb, "label_single": js}) + "\n")
    n = len(res)
    kb, ks = sum(x[3] or 0 for x in res), sum(x[4] or 0 for x in res)
    miss = sum(1 for x in res if not x[1])
    print(f"batch {a.batch}, {n} questions, cell {a.cell}: single {ks / n:.3f}, batched {kb / n:.3f}, diff {(kb - ks) / n:+.3f}; missing batched answers {miss}; stats {dict(STATS)}")


REWRITE_PROMPT = """Below is a question about a past conversation (between two people, or between a user and an assistant). The conversation will be searched with keyword and semantic search over single messages. Write one search query for it: the key names, objects, topics, and words the message that answers it is likely to contain. At most 30 words. Output only the query.

Question: {}
Query:"""


def cmd_rewrite(a):
    """Search queries written by the model for the development questions (cached calls)."""
    qs = []
    if a.set in ("locomo-dev", "locomo"):
        for ci, conv in enumerate(locomo_data()):
            if a.set == "locomo-dev" and ci >= 3:
                break
            qs += [qa["question"] for qa in conv["qa"] if qa.get("category") != 5]
    else:
        f = {"lmdev": "longmemeval_m_dev30.json", "lme": "longmemeval_s.json"}[a.set]
        qs += [q["question"] for q in json.loads((EVAL_DIR / f).read_text()) if not q["question_id"].endswith("_abs")]
    qs = sorted(set(qs))
    out = {}
    lock = threading.Lock()

    def one(q):
        r = call(REWRITE_PROMPT.format(q), "rewrite")
        with lock:
            out[q] = r["result"].strip().splitlines()[0].strip()

    with ThreadPoolExecutor(max_workers=2) as ex:
        list(ex.map(one, qs))
    path = pathlib.Path(a.out)
    old = json.loads(path.read_text()) if path.exists() else {}
    old.update(out)
    path.write_text(json.dumps(old, indent=0))
    print(f"{len(out)} queries written to {path}; calls {dict(STATS)}")


def wilson(k, n):
    if n == 0:
        return 0, 0
    z = 1.96
    p = k / n
    d = 1 + z * z / n
    c = (p + z * z / (2 * n)) / d
    h = z * math.sqrt(p * (1 - p) / n + z * z / (4 * n * n)) / d
    return c - h, c + h


def cat_name(bench, c):
    return LOCOMO_CATS.get(c, str(c)) if bench == "locomo" else c


def cmd_report(a):
    rows = []
    for d in a.dirs:
        rows += load(pathlib.Path(d) / "results.jsonl")
    if a.keys:
        keep = set(open(a.keys).read().split())
        rows = [r for r in rows if r["key"] in keep]
    if a.complete:
        # Only questions on which every (system, budget) cell of their benchmark has a verdict,
        # so that the systems are compared on the same questions (a run stopped early).
        cells = collections.defaultdict(set)
        per = collections.defaultdict(set)
        for r in rows:
            if r["label"] is not None:
                cells[r["bench"]].add((r["system"], r["budget"]))
                per[(r["bench"], r["key"])].add((r["system"], r["budget"]))
        rows = [r for r in rows if per[(r["bench"], r["key"])] == cells[r["bench"]]]
        for bench in sorted(cells):
            print(f"{bench}: {len({r['key'] for r in rows if r['bench'] == bench})} questions with all {len(cells[bench])} cells")
    seen = set()
    uniq = []
    for r in rows:
        k = (r["bench"], r["key"], r["system"], r["budget"])
        if k not in seen:
            seen.add(k)
            uniq.append(r)
    rows = uniq
    for bench in sorted({r["bench"] for r in rows}):
        rs = [r for r in rows if r["bench"] == bench]
        cats = sorted({cat_name(bench, r["category"]) for r in rs}, key=str)
        groups = collections.defaultdict(list)
        for r in rs:
            groups[(r["system"], r["budget"])].append(r)
        order = sorted(groups, key=lambda g: (g[0] == "full", g[1], g[0]))
        order = [g for g in sorted(groups, key=lambda g: (g[0] == "full", g[1], ["oliviadb", "bm25", "vector", "hybrid"].index(g[0]) if g[0] in ("oliviadb", "bm25", "vector", "hybrid") else 9, g[0]))]
        print(f"\n### {bench}: LLM-judged accuracy (answerer and judge: Claude Haiku via Claude Code headless)\n")
        print("| system | budget | n | accuracy (95% CI) | ctx tokens | " + " | ".join(str(c) for c in cats) + " |")
        print("|---|---:|---:|---|---:|" + "---:|" * len(cats))
        for g in order:
            rr = groups[g]
            ok = [r for r in rr if r["label"] is not None]
            k = sum(r["label"] for r in ok)
            lo, hi = wilson(k, len(ok))
            tok = sum(r["ctx_tokens"] for r in rr) / len(rr)
            cc = []
            for c in cats:
                x = [r["label"] for r in ok if cat_name(bench, r["category"]) == c]
                cc.append(f"{sum(x) / len(x):.3f} ({len(x)})" if x else "-")
            print(f"| {g[0]} | {g[1] if g[1] else 'all'} | {len(ok)} | {k / max(len(ok), 1):.3f} ({lo:.3f}-{hi:.3f}) | {tok:.0f} | " + " | ".join(cc) + " |")
        bad = [r for r in rs if r["label"] is None]
        if bad:
            print(f"\n{len(bad)} judge outputs could not be parsed")


def main():
    ap = argparse.ArgumentParser()
    sp = ap.add_subparsers(dest="cmd", required=True)
    for name in ("estimate", "run"):
        p = sp.add_parser(name)
        p.add_argument("--jobs", type=int, default=2)
        p.add_argument("--judge", default="single")
        p.add_argument("--shuffle", type=int)
        p.add_argument("--ctx", required=True)
        p.add_argument("--systems", default="oliviadb,bm25,vector,hybrid")
        p.add_argument("--budgets", default="1000,2000,4000")
        p.add_argument("--full", action="store_true")
        p.add_argument("--full-first", type=int, default=10**9)
        if name == "run":
            p.add_argument("--out", required=True)
    p = sp.add_parser("rewrite")
    p.add_argument("--set", required=True, choices=["locomo-dev", "locomo", "lmdev", "lme"])
    p.add_argument("--out", required=True)
    p = sp.add_parser("rejudge")
    p.add_argument("dir")
    p.add_argument("--ctx", action="append", required=True)
    p.add_argument("--batch", type=int, required=True)
    p.add_argument("--out", required=True)
    p.add_argument("--jobs", type=int, default=2)
    p = sp.add_parser("batch-answer")
    p.add_argument("--ctx", required=True)
    p.add_argument("--cell", required=True)
    p.add_argument("--first", type=int, default=50)
    p.add_argument("--batch", type=int, required=True)
    p.add_argument("--out", required=True)
    p.add_argument("--jobs", type=int, default=2)
    p = sp.add_parser("report")
    p.add_argument("dirs", nargs="+")
    p.add_argument("--keys")
    p.add_argument("--complete", action="store_true")
    a = ap.parse_args()
    global FULL_FIRST, SEM, JOBS
    FULL_FIRST = getattr(a, "full_first", FULL_FIRST)
    JOBS = getattr(a, "jobs", 2)
    SEM = threading.Semaphore(JOBS)
    {"estimate": cmd_estimate, "run": cmd_run, "report": cmd_report, "rewrite": cmd_rewrite, "rejudge": cmd_rejudge,
     "batch-answer": cmd_batch_answer}[a.cmd](a)


if __name__ == "__main__":
    main()
