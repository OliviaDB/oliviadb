#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Sends the requests of model-operations.json to a running server and compares the answers.

The server serves the file's `schema`; OLIVIADB_URL is its address and OLIVIADB_API_KEY a key of
the service `app` with the read and write scopes, OLIVIADB_READ_API_KEY one with the read scope only. The records C1 to C3 are deleted before a case.
"""
import json, os, sys, urllib.error, urllib.request, uuid

URL = os.environ["OLIVIADB_URL"].rstrip("/")
KEY = os.environ["OLIVIADB_API_KEY"]


def send(method, path, body=None, key=KEY, idempotency=None):
    r = urllib.request.Request(URL + path, method=method, data=None if body is None else json.dumps(body).encode(),
                               headers={"Authorization": f"Token {key}", "Content-Type": "application/json"})
    if idempotency is not None:
        r.add_header("Idempotency-Key", idempotency)
    try:
        with urllib.request.urlopen(r, timeout=30) as a:
            return a.status, json.load(a)
    except urllib.error.HTTPError as e:
        return e.code, json.load(e)


def differs(want, got, versions, at):
    """The first member of `want` that `got` does not have, or None."""
    if isinstance(want, str) and want[:1] == "V" and want[1:].isdigit():
        return None if versions.setdefault(want, got) == got else f"{at}: {got!r}, not {want}"
    if isinstance(want, dict) and isinstance(got, dict):
        for k, v in want.items():
            if k not in got:
                return f"{at}.{k}: absent"
            d = differs(v, got[k], versions, f"{at}.{k}")
            if d:
                return d
        return None
    if isinstance(want, list) and isinstance(got, list) and len(want) == len(got):
        return next((d for i, (w, g) in enumerate(zip(want, got)) if (d := differs(w, g, versions, f"{at}[{i}]"))), None)
    return None if want == got else f"{at}: {got!r}, not {want!r}"


def bind(v, versions):
    if isinstance(v, dict):
        return {k: bind(x, versions) for k, x in v.items()}
    if isinstance(v, list):
        return [bind(x, versions) for x in v]
    return versions.get(v, v) if isinstance(v, str) else v


def main():
    with open(os.path.join(os.path.dirname(__file__), "model-operations.json")) as f:
        data = json.load(f)
    assert data["version"] == 1
    failed = 0
    for case in data["cases"]:
        for i in ("C1", "C2", "C3"):
            send("DELETE", f"/v1/aggregates/Customer/{i}")
        for s in data["seed"]:
            status, got = send(s["method"], s["path"], s["body"])
            assert status == s["answer"]["status"], (status, got)
        versions, keys, wrong = {}, {}, None
        for n, req in enumerate(case["requests"]):
            body = bind(req.get("body"), versions)
            if "key" in req:
                body["idempotency_key"] = keys.setdefault(req["key"], uuid.uuid4().hex)
            key = os.environ["OLIVIADB_READ_API_KEY"] if req.get("key_scopes") == "read" else KEY
            header = keys.setdefault(req["header_key"], uuid.uuid4().hex) if "header_key" in req else None
            status, got = send(req["method"], req["path"], body, key, header)
            want = req["answer"]
            wrong = (f"status {status}, not {want['status']}: {got}" if status != want["status"]
                     else differs(want["body"], got, versions, "body"))
            if wrong:
                wrong = f"request {n}: {wrong}"
                break
        print(("FAIL " if wrong else "ok   ") + case["name"] + (f"\n     {wrong}" if wrong else ""))
        failed += bool(wrong)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
