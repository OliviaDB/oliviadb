# CoMem: memory control against OliviaDB

OliviaDB/oliviadb#440. The benchmark is *Beyond Source Records: Benchmarking Memory Control in LLM
Agents* (arXiv 2612.06827). Its public release is the 240-scenario subset "Compare240" with the
methods Full History (FH) and Record Control (RC): <https://github.com/Nemophilist117/CoMem>.

The benchmark has no licence, so **nothing of it is in this repository**: no scenario, no code, no
prompt. This directory holds only our adapter and runner. They import the benchmark from a
checkout that you fetch yourself:

```sh
git clone https://github.com/Nemophilist117/CoMem.git ~/comem
export COMEM_DIR=~/comem
python3 -m pip install -r $COMEM_DIR/requirements-evaluation.txt
python3 $COMEM_DIR/scripts/validate.py
```

## What is here

| File | Does |
|---|---|
| `oliviadb_method.py` | the method `oliviadb` next to `full_history` and `record_control`, on a running OliviaDB server over the HTTP API; what it does and does not do for each operation is in its header |
| `run.py` | runs the first N scenes for the three methods on one endpoint with the benchmark's own client and engine; the key comes from `OPENROUTER_API_KEY` and is never written |
| `test_offline.py` | no model: the adapter through the benchmark's own engine and input audit (needs a server) |
| `openrouter.json` | an endpoint profile for the benchmark's client (`MODEL_ID` is replaced by `--model`) |

## Run

```sh
# A server on a temporary store (no TLS, loopback only), one key.
K=$(openssl rand -hex 16)
cat > /tmp/comem-oliviadb.json <<JSON
{"listen": "127.0.0.1:18443", "dir": ":memory:", "ephemeral": true,
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key - <<<"$K")", "tenant": "comem", "principal": "assistant", "scopes": ["read", "write", "admin"]}]}
JSON
oliviadb-server --config /tmp/comem-oliviadb.json &
export OLIVIADB_URL=http://127.0.0.1:18443 OLIVIADB_KEY=$K
python3 tools/bench/comem/test_offline.py
python3 tools/bench/comem/run.py --config tools/bench/comem/openrouter.json \
  --model google/gemma-4-31b-it:free --limit-scenes 20 --output ../comem-run
```

Judging and the metrics C, V, T and J are the benchmark's own
(`scripts/evaluate.py prepare|judge|import|aggregate`, its `docs/evaluation.md`). Use one judge
for all three methods and report it.

## How to read the results

* **Reproduced, never quoted.** FH, RC and OliviaDB run on the same endpoint, model and scenes. The
  paper's numbers were measured on other endpoints and models and are not comparable; they are not
  repeated here.
* **A subset.** `--limit-scenes N` runs the first N of the 240. Report the intervals of the
  proportions (Wilson, 95%) and the number of determinate items, and the numbers per operation:
  OliviaDB acts on DELETE only; INVALIDATE, SUPERSEDE and ISOLATE are RC's record rules plus the
  adapter's storage, and the delivery record says `derived_cleanup: UNSUPPORTED` for them.
* **What is missing in OliviaDB for those three** (open): a call that marks an episode without an
  extracted fact as superseded or invalid, and a grant by branch and purpose. They are not worked
  around in the adapter with the benchmark's answers.
