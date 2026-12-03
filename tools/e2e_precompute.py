#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Precompute for the end-to-end harness on a GPU (PyTorch, MPS or CPU): bge-small-en-v1.5
embeddings and ms-marco-MiniLM-L6-v2 cross-encoder scores, written into the caches of the
benchmark examples (`OLIVIADB_EMB_CACHE`: `bge-small-cache.bin`, `ce-minilm-l6-rr-cache.bin`), so that
`eval_contexts` finds them instead of computing them on the CPU. The BERT forward pass is written
here in plain torch from the model files of `tools/fetch-models.sh` (no transformers needed);
`check` compares it with the reference values of `oliviadb-models/tests/retrieval_models.rs`
(transformers, float32), which the candle models match to 2e-4.

  e2e_precompute.py check
  e2e_precompute.py embed-lme CACHE.bin        # LongMemEval-S held-out rounds, as eval_contexts builds them
  e2e_precompute.py embed-locomo CACHE.bin     # LoCoMo turns
  e2e_precompute.py score PAIRS.jsonl CACHE.bin   # pairs recorded with OLIVIADB_RR_RECORD=PAIRS.jsonl
  e2e_precompute.py merge OUT.jsonl IN.jsonl...    # union of eval_contexts exports of the same questions

Reranker pairs: run `eval_contexts` once with `OLIVIADB_RR_RECORD=pairs.jsonl` (the pairs the
cross-encoder would score are written out, scores are zeros), score them here, run again.
"""
import json, math, os, struct, sys, time

os.environ.setdefault("KMP_DUPLICATE_LIB_OK", "TRUE")
import numpy as np, torch
from tokenizers import Tokenizer

MODELS = os.path.expanduser(os.environ.get("OLIVIADB_MODELS", "~/.cache/oliviadb-models"))
DEV = torch.device("mps" if torch.backends.mps.is_available() else "cpu")
DT = {"F32": np.float32, "I64": np.int64}


def load_st(path):
    b = open(path, "rb").read()
    n = struct.unpack("<Q", b[:8])[0]
    h = json.loads(b[8:8 + n])
    out = {}
    for k, v in h.items():
        if k == "__metadata__":
            continue
        s, e = v["data_offsets"]
        out[k] = torch.from_numpy(np.frombuffer(b, dtype=DT[v["dtype"]], count=(e - s) // np.dtype(DT[v["dtype"]]).itemsize, offset=8 + n + s).reshape(v["shape"]).copy()).to(DEV)
    return out


class Bert:
    def __init__(self, sub, prefix, maxlen):
        d = os.path.join(MODELS, sub)
        self.cfg = json.load(open(os.path.join(d, "config.json")))
        w = load_st(os.path.join(d, "model.safetensors"))
        self.w = {k[len(prefix):] if k.startswith(prefix) else k: v for k, v in w.items()}
        self.tok = Tokenizer.from_file(os.path.join(d, "tokenizer.json"))
        self.tok.enable_truncation(maxlen)
        self.tok.no_padding()

    def ln(self, x, p):
        return torch.nn.functional.layer_norm(x, (x.shape[-1],), self.w[p + ".weight"], self.w[p + ".bias"], self.cfg["layer_norm_eps"])

    def lin(self, x, p):
        return x @ self.w[p + ".weight"].T + self.w[p + ".bias"]

    @torch.no_grad()
    def forward(self, encs):
        n = max(len(e.ids) for e in encs)
        ids = torch.tensor([e.ids + [0] * (n - len(e.ids)) for e in encs], device=DEV)
        tt = torch.tensor([e.type_ids + [0] * (n - len(e.ids)) for e in encs], device=DEV)
        mask = torch.tensor([e.attention_mask + [0] * (n - len(e.ids)) for e in encs], device=DEV, dtype=torch.float32)
        w = self.w
        pos = torch.arange(n, device=DEV)
        x = w["embeddings.word_embeddings.weight"][ids] + w["embeddings.position_embeddings.weight"][pos][None] + w["embeddings.token_type_embeddings.weight"][tt]
        x = self.ln(x, "embeddings.LayerNorm")
        H = self.cfg["num_attention_heads"]
        B, T, D = x.shape
        bias = (1.0 - mask)[:, None, None, :] * -1e9
        for i in range(self.cfg["num_hidden_layers"]):
            p = f"encoder.layer.{i}."
            q = self.lin(x, p + "attention.self.query").view(B, T, H, D // H).transpose(1, 2)
            k = self.lin(x, p + "attention.self.key").view(B, T, H, D // H).transpose(1, 2)
            v = self.lin(x, p + "attention.self.value").view(B, T, H, D // H).transpose(1, 2)
            a = torch.softmax(q @ k.transpose(-1, -2) / math.sqrt(D // H) + bias, -1) @ v
            a = a.transpose(1, 2).reshape(B, T, D)
            x = self.ln(self.lin(a, p + "attention.output.dense") + x, p + "attention.output.LayerNorm")
            h = torch.nn.functional.gelu(self.lin(x, p + "intermediate.dense"))
            x = self.ln(self.lin(h, p + "output.dense") + x, p + "output.LayerNorm")
        return x


BGE_QUERY = "Represent this sentence for searching relevant passages: "


class Bge(Bert):
    def __init__(self):
        super().__init__("bge-small", "", 256)

    def embed(self, texts, bs=64):
        out = []
        order = sorted(range(len(texts)), key=lambda i: len(texts[i]))
        res = [None] * len(texts)
        for s in range(0, len(order), bs):
            idx = order[s:s + bs]
            encs = self.tok.encode_batch([texts[i] for i in idx])
            h = self.forward(encs)[:, 0]
            h = torch.nn.functional.normalize(h, dim=-1).float().cpu().numpy()
            for j, i in enumerate(idx):
                res[i] = h[j]
        return res


class CE(Bert):
    def __init__(self):
        super().__init__("ce-minilm-l6", "bert.", 512)

    def score(self, pairs, bs=32):
        order = sorted(range(len(pairs)), key=lambda i: len(pairs[i][0]) + len(pairs[i][1]))
        res = [None] * len(pairs)
        for s in range(0, len(order), bs):
            idx = order[s:s + bs]
            encs = self.tok.encode_batch([pairs[i] for i in idx])
            h = self.forward(encs)[:, 0]
            pooled = torch.tanh(self.lin(h, "pooler.dense"))
            logit = self.lin(pooled, "classifier")[:, 0].float().cpu().numpy()
            for j, i in enumerate(idx):
                res[i] = float(logit[j])
        return res


def fnv(s):
    h = 0xCBF29CE484222325
    for x in s.encode():
        h = ((h ^ x) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h




def append_vectors(cache, texts, dims=384):
    raw = open(cache, "rb").read() if os.path.exists(cache) else b""
    rec = 8 + dims * 4
    have = {int.from_bytes(raw[i:i + 8], "little") for i in range(0, len(raw), rec)}
    todo = [(k, t) for k, t in texts.items() if k not in have]
    print(len(texts), "texts,", len(todo), "to embed", flush=True)
    out = bytearray(raw)
    b = Bge()
    t0 = time.time()
    for s in range(0, len(todo), 4096):
        part = todo[s:s + 4096]
        for (k, _), v in zip(part, b.embed([t for _, t in part])):
            out += k.to_bytes(8, "little") + np.asarray(v, dtype="<f4").tobytes()
        print(s + len(part), "done", round(time.time() - t0), "s", flush=True)
    write(cache, out)


def write(cache, data):
    if os.path.islink(cache):
        os.remove(cache)
    open(cache + ".tmp", "wb").write(data)
    os.replace(cache + ".tmp", cache)


def lme_texts():
    ev = os.path.expanduser("~/.cache/oliviadb-eval")
    dev = {q["question_id"] for q in json.load(open(os.path.join(ev, "longmemeval_m_dev30.json")))}
    texts = {}
    for q in json.load(open(os.path.join(ev, "longmemeval_s.json"))):
        if q["question_id"].endswith("_abs") or q["question_id"] in dev:
            continue
        for s in q["haystack_sessions"]:
            for j in range(0, len(s), 2):
                t = "\n".join(f"{x.get('role') or ''}: {x.get('content') or ''}" for x in s[j:j + 2])
                texts[fnv(t)] = t
    return texts


def locomo_texts():
    texts = {}
    for conv in json.load(open(os.path.expanduser("~/.cache/oliviadb-eval/locomo10.json"))):
        c = conv["conversation"]
        for k in range(1, 100):
            for t in c.get(f"session_{k}") or []:
                text = f"{t.get('speaker') or ''}: {t.get('text') or ''}"
                if isinstance(t.get("blip_caption"), str):
                    text += f" [shares a photo: {t['blip_caption']}]"
                texts[fnv(text)] = text
    return texts


def score(pairs_file, cache):
    pairs = {}
    for l in open(pairs_file):
        r = json.loads(l)
        pairs[fnv(r["q"] + "\x01" + r["p"])] = (r["q"], r["p"])
    raw = open(cache, "rb").read() if os.path.exists(cache) else b""
    have = {int.from_bytes(raw[i:i + 8], "little") for i in range(0, len(raw), 12)}
    todo = [(k, v) for k, v in pairs.items() if k not in have]
    print(len(pairs), "pairs,", len(todo), "to score", flush=True)
    ce = CE()
    out = bytearray(raw)
    for s in range(0, len(todo), 4096):
        part = todo[s:s + 4096]
        for (k, _), x in zip(part, ce.score([v for _, v in part])):
            out += k.to_bytes(8, "little") + struct.pack("<f", x)
    write(cache, out)


def merge(out, ins):
    m, order = {}, []
    for f in ins:
        for l in open(f):
            r = json.loads(l)
            k = (r["bench"], str(r["key"]))
            if k not in m:
                m[k] = r
                order.append(k)
            else:
                m[k]["sel"].update(r["sel"])
                m[k]["items"].update(r["items"])
    with open(out, "w") as f:
        for k in order:
            f.write(json.dumps(m[k]) + "\n")


def check():
    Q = "Where did Caroline adopt her dog?"
    DOCS = ["Caroline: We adopted Max from the shelter downtown last spring.", "Melanie: I painted a sunset yesterday, it was relaxing.", "Caroline: The weather in Boston has been awful this week."]
    b = Bge()
    v = b.embed([BGE_QUERY + Q] + DOCS)
    print("bge", [round(float(np.dot(v[0], d)), 5) for d in v[1:]], "want [0.71367, 0.43649, 0.49987]")
    c = CE()
    print("ce", [round(x, 4) for x in c.score([(Q, d) for d in DOCS])], "want [5.1878, -11.3129, -7.8963]")


if __name__ == "__main__":
    cmd = sys.argv[1]
    if cmd == "check":
        check()
    elif cmd == "embed-lme":
        append_vectors(sys.argv[2], lme_texts())
    elif cmd == "embed-locomo":
        append_vectors(sys.argv[2], locomo_texts())
    elif cmd == "score":
        score(sys.argv[2], sys.argv[3])
    elif cmd == "merge":
        merge(sys.argv[2], sys.argv[3:])
    else:
        sys.exit(__doc__)
