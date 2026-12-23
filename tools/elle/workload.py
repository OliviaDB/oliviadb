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
timeout, a lost connection after the request was sent, 5xx other than 503 and 504
`outcome-unknown` are `:info` (it may have committed).

429 and 503 are not outcomes: the network API documents that on them "the request was **not
done**" and that sending it again after `Retry-After` cannot apply it twice
(docs/network-api.md, "Errors"; spec/server-limits.md 8 for 429). So unavailability (a
failover of a high-availability pair, a restart, the request rate) is waited out:

* a read (`GET`) or a commit answered 429 or 503, or whose connection could not even be
  opened (nothing was sent), is sent again after `Retry-After` or an exponential backoff
  with jitter (50 ms doubling to 1 s), whichever is longer; a read is also sent again after
  a connection lost on the way (reads change nothing);
* after `--retry-for` seconds of that the transaction is `:fail`: no write was done;
* after an `:info` the client waits one backoff step before its next transaction.

A commit the server answered 429 or 503 but did carry out would show as a value read from a
`:fail` transaction, which Elle reports (G1a, aborted read): the documented guarantee is
checked, not assumed.

A client whose transaction ended `:info` goes on as a new process (`:process` p + the number
of clients). An `:info` operation may take effect at any later time, so it stays concurrent
with everything after it; Jepsen gives the thread a new process for this reason (the
interpreter's completion step: "Threads that crash (other than the nemesis) ... should be
assigned new process identifiers", jepsen-io/jepsen
jepsen/src/jepsen/generator/interpreter.clj; the new identifier is the old one plus the thread
count, `with-next-process` in jepsen-io/generator src/jepsen/generator/context.clj). Without it
the next transaction of the same process would overlap an operation that never completed,
which a history of single-threaded processes does not allow.

    workload.py --url http://127.0.0.1:8080 --key KEY --model list-append --out h.edn

tools/elle/workload_test.py tests the retries and the process numbering against a scripted
server (check.sh runs it).
"""

import argparse
import http.client
import json
import random
import re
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


class NotSent(Exception):
    """The connection could not be opened: the request was not sent."""


class Client:
    def __init__(self, url, key, timeout, retry_for=30.0, rng=None, sleep=time.sleep):
        u = urllib.parse.urlsplit(url)
        self.host, self.port, self.key, self.timeout = u.hostname, u.port or 80, key, timeout
        self.conn = None
        self.retry_for = retry_for
        self.rng = rng or random.Random(0)
        self.sleep = sleep
        self.delay = BACKOFF_MIN

    def backoff(self, at_least=0.0):
        """Waits the current backoff step (with jitter), or `at_least` seconds if longer, and
        doubles the step, up to BACKOFF_MAX."""
        self.sleep(max(self.delay * (0.5 + self.rng.random() / 2), at_least))
        self.delay = min(self.delay * 2, BACKOFF_MAX)

    def call(self, method, path, body=None):
        """Returns (status, JSON body or None, Retry-After seconds or 0)."""
        if self.conn is None:
            self.conn = http.client.HTTPConnection(self.host, self.port, timeout=self.timeout)
            try:
                self.conn.connect()
            except OSError as e:
                self.conn = None
                raise NotSent(e) from e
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
        if r.status not in NOT_DONE:
            self.delay = BACKOFF_MIN
        try:
            v = json.loads(text) if text else None
        except ValueError:
            v = None
        try:
            after = float(r.getheader("retry-after") or 0)
        except ValueError:
            after = 0.0
        return r.status, v, after

    def retrying(self, method, path, body=None, idempotent=True):
        """`call`, sent again while the answer is 429 or 503 or the request was not sent, for
        at most `retry_for` seconds; an idempotent request also after a connection lost on
        the way (for a commit that is an unknown outcome, raised to the caller). Returns
        (status, body), or None when the time ran out."""
        end = time.monotonic() + self.retry_for
        while True:
            after = 0.0
            try:
                st, v, after = self.call(method, path, body)
                if st not in NOT_DONE:
                    return st, v
            except NotSent:
                pass
            except (OSError, http.client.HTTPException):
                if not idempotent:
                    raise
            if time.monotonic() >= end:
                return None
            self.backoff(min(after, max(end - time.monotonic(), 0)))


# Answers that mean "not done, send it again" (docs/network-api.md, "Errors").
NOT_DONE = (429, 503)
BACKOFF_MIN, BACKOFF_MAX = 0.05, 1.0


def record(k):
    return f"Reg/k{k}"


def run_txn(c, model, ops, lone_reads=False):
    """Returns (type, completed micro-operations, error): the error says why a transaction
    did not end :ok (Jepsen's `:error` field of an operation; Elle ignores it)."""
    keys = sorted({k for _, k, _ in ops})
    seen = {}
    for k in keys:
        r = c.retrying("GET", f"/v1/aggregates/{record(k)}")
        if r is None:
            return ":fail", ops, f"GET {record(k)}: unavailable for {c.retry_for} s"
        st, node = r
        if st != 200:
            return ":fail", ops, f"GET {record(k)}: {problem(st, node)}"
        seen[k] = (node["fields"].get("val", ""), node["version"])
    if lone_reads and len(keys) == 1 and all(f == ":r" for f, _, _ in ops):
        # One record, only read: the answer of the one GET is the transaction. A commit would
        # be refused by a node that lost the role, and hide an old answer.
        val = seen[keys[0]][0]
        value = [int(x) for x in val.split()] if model == "list-append" else (int(val) if val else None)
        return ":ok", [[f, k, value] for f, k, _ in ops], None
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
    r = c.retrying("POST", "/v1/txn", {"ops": body}, idempotent=False)
    if r is None:
        return ":fail", ops, f"commit: unavailable for {c.retry_for} s"
    st = r[0]
    if st == 200:
        return ":ok", done, None
    if 400 <= st < 500:
        return ":fail", ops, f"commit: {problem(st, r[1])}"
    return ":info", ops, f"commit: {problem(st, r[1])}"


def problem(st, v):
    """A status with the problem document's type and detail (RFC 9457), if any."""
    if isinstance(v, dict) and ("type" in v or "detail" in v):
        return f"{st} {str(v.get('type', '')).rsplit('/', 1)[-1]}: {v.get('detail', '')}"[:200]
    return str(st)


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
    ap.add_argument("--retry-for", type=float, default=30.0, help="seconds a 429, a 503 or an unopened connection is retried")
    ap.add_argument("--lone-reads", action="store_true", help="a transaction that reads one record ends with its GET")
    ap.add_argument("--base", type=int, default=0, help="first key: separate runs on one server use separate records")
    ap.add_argument("--out", required=True)
    a = ap.parse_args()

    base = a.base
    setup = Client(a.url, a.key, a.timeout, a.retry_for)
    for k in range(a.keys):
        # Creating a record twice is harmless (409), so a lost answer may be retried.
        r = setup.retrying("POST", f"/v1/aggregates/{record(base + k)}", {"fields": {"val": ""}})
        st, v = r if r is not None else (None, f"unavailable for {a.retry_for} s")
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
        c = Client(a.url, a.key, a.timeout, a.retry_for, random.Random(a.seed * 1000 + p + 500))
        process = p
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
            log({":type": ":invoke", ":f": ":txn", ":value": [list(o) for o in ops], ":process": process})
            try:
                typ, val, err = run_txn(c, a.model, ops, a.lone_reads)
            except Exception as e:
                typ, val, err = ":info", ops, f"{type(e).__name__}: {e}"[:200]
            op = {":type": typ, ":f": ":txn", ":value": val, ":process": process}
            if err:
                op[":error"] = err
            log(op)
            if typ == ":info":
                # Jepsen's crashed-process convention (see the module's docstring).
                process += a.clients
                c.backoff()

    errors = []

    def guarded(p):
        # A client that dies leaves a short history: the run fails instead of checking it.
        try:
            worker(p)
        except BaseException as e:
            with lock:
                errors.append(f"client {p}: {e!r}")
            raise

    ts = [threading.Thread(target=guarded, args=(p,)) for p in range(a.clients)]
    for t in ts:
        t.start()
    for t in ts:
        t.join()
    if errors:
        sys.exit("workload: " + "; ".join(errors))
    with open(a.out, "w") as f:
        for op in history:
            f.write(edn(op) + "\n")
    count = {}
    for op in history:
        if op[":type"] != ":invoke":
            count[op[":type"]] = count.get(op[":type"], 0) + 1
    print(f"workload {a.model}: {len(history) // 2} transactions, " + ", ".join(f"{k[1:]} {n}" for k, n in sorted(count.items())))
    # Why transactions did not end :ok, the most frequent reasons first (numbers elided).
    why = {}
    for op in history:
        if ":error" in op:
            r = re.sub(r"\d+", "N", op[":error"])
            why[r] = why.get(r, 0) + 1
    for r, n in sorted(why.items(), key=lambda x: -x[1])[:6]:
        print(f"  {n:6} {r}")


if __name__ == "__main__":
    main()
