#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""A workload for Elle (Kingsbury and Alvaro, "Elle: Inferring Isolation Anomalies from
Experimental Observations", VLDB 2020) against a running server: many clients run
transactions over 1 to 4 aggregate records each through `POST /v1/txn`, and the history is
written in Elle's EDN format for `elle-cli` (github.com/ligurio/elle-cli).

Each Elle key is one record `Reg/<key>` of the schema in tools/elle/elle.olv (one text field
`val`). A transaction of micro-operations runs as the network API offers it: every record it
touches is read with `GET` (its value and the version read at), then one `POST /v1/txn` holds
an `unchanged` precondition since that version for each of them and the writes. The server
commits it only if none of those records changed between the read and the commit, so the
values read are the values at the commit: the commit is the transaction's point in the order.

* list-append: `[:append k v]` sets `val` to the list read with `v` added (values separated by
  spaces), `[:r k nil]` gives the list read.
* rw-register: `[:w k v]` sets `val` to `v`, `[:r k nil]` gives the value read (nil when empty).

Outcomes: 200 is `:ok`; 4xx (409, 412 and the others: nothing was written) is `:fail`; a
timeout, a lost connection, 5xx and 504 `outcome-unknown` are `:info` (it may have committed).

    workload.py --url http://127.0.0.1:8080 --key KEY --model list-append --out h.edn
"""

import argparse
import http.client
import json
import random
import sys
import threading
import time
import urllib.parse


def edn(v):
    if v is None:
        return "nil"
    if isinstance(v, bool):
        return "true" if v else "false"
    if isinstance(v, int):
        return str(v)
    if isinstance(v, str):
        return v if v.startswith(":") else json.dumps(v)
    if isinstance(v, (list, tuple)):
        return "[" + " ".join(edn(x) for x in v) + "]"
    if isinstance(v, dict):
        return "{" + ", ".join(f"{edn(k)} {edn(x)}" for k, x in v.items()) + "}"
    raise TypeError(v)


class Client:
    def __init__(self, url, key, timeout):
        u = urllib.parse.urlsplit(url)
        self.host, self.port, self.key, self.timeout = u.hostname, u.port or 80, key, timeout
        self.conn = None

    def call(self, method, path, body=None):
        if self.conn is None:
            self.conn = http.client.HTTPConnection(self.host, self.port, timeout=self.timeout)
        data = None if body is None else json.dumps(body).encode()
        headers = {"authorization": f"Token {self.key}", "content-type": "application/json"}
        try:
            self.conn.request(method, path, body=data, headers=headers)
            r = self.conn.getresponse()
            text = r.read()
        except Exception:
            self.conn.close()
            self.conn = None
            raise
        return r.status, (json.loads(text) if text else None)


def record(k):
    return f"Reg/k{k}"


def run_txn(c, model, ops):
    """Returns (type, completed micro-operations)."""
    keys = sorted({k for _, k, _ in ops})
    seen = {}
    for k in keys:
        st, node = c.call("GET", f"/v1/aggregates/{record(k)}")
        if st != 200:
            return ":fail", ops
        seen[k] = (node["fields"].get("val", ""), node["version"])
    body = [{"op": "unchanged", "path": record(k), "since": seen[k][1]} for k in keys]
    now = {k: seen[k][0] for k in keys}
    done = []
    for f, k, v in ops:
        if f == ":r":
            cur = now[k]
            if model == "list-append":
                done.append([f, k, [int(x) for x in cur.split()]])
            else:
                done.append([f, k, int(cur) if cur else None])
        elif f == ":append":
            now[k] = f"{now[k]} {v}".strip()
            done.append([f, k, v])
        else:
            now[k] = str(v)
            done.append([f, k, v])
    for k in keys:
        if now[k] != seen[k][0]:
            body.append({"op": "update", "path": record(k), "fields": {"val": now[k]}})
    st, _ = c.call("POST", "/v1/txn", {"ops": body})
    if st == 200:
        return ":ok", done
    if 400 <= st < 500:
        return ":fail", ops
    return ":info", ops


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--url", required=True)
    ap.add_argument("--key", required=True)
    ap.add_argument("--model", choices=["list-append", "rw-register"], required=True)
    ap.add_argument("--clients", type=int, default=16)
    ap.add_argument("--txns", type=int, default=3000, help="transactions in all")
    ap.add_argument("--keys", type=int, default=12, help="records the transactions choose from")
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--timeout", type=float, default=10.0)
    ap.add_argument("--base", type=int, default=0, help="first key: separate runs on one server use separate records")
    ap.add_argument("--out", required=True)
    a = ap.parse_args()

    base = a.base
    setup = Client(a.url, a.key, a.timeout)
    for k in range(a.keys):
        st, v = setup.call("POST", f"/v1/aggregates/{record(base + k)}", {"fields": {"val": ""}})
        if st not in (201, 409):
            sys.exit(f"workload: creating {record(base + k)}: {st} {v}")

    lock = threading.Lock()
    history = []
    counter = [0]
    t0 = time.monotonic_ns()

    def log(op):
        with lock:
            op[":index"] = len(history)
            op[":time"] = time.monotonic_ns() - t0
            history.append(op)

    def next_value():
        with lock:
            counter[0] += 1
            return counter[0]

    per = a.txns // a.clients

    def worker(p):
        rng = random.Random(a.seed * 1000 + p)
        c = Client(a.url, a.key, a.timeout)
        for _ in range(per):
            recs = rng.sample(range(a.keys), rng.randint(1, 4))
            ops = []
            for k in recs:
                for _ in range(rng.randint(1, 2)):
                    if rng.random() < 0.5:
                        ops.append([":r", base + k, None])
                    elif a.model == "list-append":
                        ops.append([":append", base + k, next_value()])
                    else:
                        ops.append([":w", base + k, next_value()])
            rng.shuffle(ops)
            log({":type": ":invoke", ":f": ":txn", ":value": [list(o) for o in ops], ":process": p})
            try:
                typ, val = run_txn(c, a.model, ops)
            except Exception:
                typ, val = ":info", ops
            log({":type": typ, ":f": ":txn", ":value": val, ":process": p})

    ts = [threading.Thread(target=worker, args=(p,)) for p in range(a.clients)]
    for t in ts:
        t.start()
    for t in ts:
        t.join()
    with open(a.out, "w") as f:
        for op in history:
            f.write(edn(op) + "\n")
    count = {}
    for op in history:
        if op[":type"] != ":invoke":
            count[op[":type"]] = count.get(op[":type"], 0) + 1
    print(f"workload {a.model}: {len(history) // 2} transactions, " + ", ".join(f"{k[1:]} {n}" for k, n in sorted(count.items())))


if __name__ == "__main__":
    main()
