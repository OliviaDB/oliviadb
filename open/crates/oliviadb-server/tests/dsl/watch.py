# SPDX-License-Identifier: Apache-2.0
"""Watching in API 2 (spec sdk-dsl 3.8) against a server; the same writes and expected changes, worked out
by hand, as watch.ts, watch.rs and Watch.java."""

from __future__ import annotations

import os

import books_lister_v2 as lister
from oliviadb import OliviaDbClient, v2
from oliviadb.native import NativeClient

url = os.environ["OLIVIADB_URL"]
host, port = os.environ["OLIVIADB_NATIVE_ADDR"].split(":")
db = v2.Db(OliviaDbClient(url, api_key="k-ops"))
native = v2.Db(NativeClient.connect_tcp(host, int(port), "token", "k-ops"))
loader = OliviaDbClient(url, api_key="k-loader")


def write(method: str, path: str, body: dict[str, object] | None = None) -> None:
    loader._request(method, f"/v1/aggregates/{path}", body)


def brief(c: object) -> str:
    if isinstance(c, lister.Account):
        return f"Account {c.key.id} {c.owner.text if c.owner else '-'}"
    assert isinstance(c, lister.Txn), c
    return f"Txn {c.key.seq} {c.note}"


with (
    db.changes(lister.watch_accounts()) as every,
    native.changes(lister.watch_accounts()) as other,
    db.changes(lister.watch_accounts(lister.AccountKey(id="A7"))) as one,
):
    write("POST", "Account/A6", {"fields": {"owner": "K1"}})
    write("POST", "Account/A7", {"fields": {"owner": "K2"}})
    write("POST", "Account/A6/Txn/1", {"fields": {"note": "t"}})
    write("PATCH", "Account/A6", {"fields": {"owner": "K2"}})
    write("DELETE", "Account/A6/Txn/1")
    expected = [
        ("insert", "Account", None, "Account A6 K1"),
        ("insert", "Account", None, "Account A7 K2"),
        ("insert", "Txn", None, "Txn 1 t"),
        ("replace", "Account", "Account A6 K1", "Account A6 K2"),
        ("delete", "Txn", "Txn 1 t", None),
    ]
    for stream in (every, other):
        got = []
        for _ in expected:
            c = next(stream)
            got.append(
                (c.op, c.type, None if c.before is None else brief(c.before), None if c.after is None else brief(c.after))
            )
        assert got == expected, got
    seen = next(one)
    assert (seen.op, seen.path) == ("insert", "Account/A7") and seen.after is not None
    assert brief(seen.after) == "Account A7 K2"
    # A stream goes on from its position: nothing is left of the writes above.
    position = every.position
    assert position is not None
    write("PATCH", "Account/A7", {"fields": {"owner": "K1"}})
    with db.changes(lister.watch_accounts(), from_=position) as again:
        c = next(again)
        assert (c.op, c.path) == ("replace", "Account/A7"), c
print("python watch ok")
