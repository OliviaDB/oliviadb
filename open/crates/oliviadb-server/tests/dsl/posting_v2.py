# SPDX-License-Identifier: Apache-2.0
"""Reads, a check, a bound key and the rerun inside a transaction of API 2 (spec sdk-dsl 3) against a
server, on both transports. The expected values follow from the steps by hand."""

from __future__ import annotations

import os
from typing import Any

import bank_poster_v2 as bank
from oliviadb import OliviaDbClient, OliviaDbError, v2
from oliviadb.native import NativeClient

url = os.environ["OLIVIADB_URL"]
host, port = os.environ["OLIVIADB_NATIVE_ADDR"].split(":")


def refused(f: Any) -> OliviaDbError:
    try:
        f()
    except OliviaDbError as e:
        assert e.status == 412, e
        return e
    raise AssertionError("not refused")


def run(db: v2.Db, name: str) -> None:
    key = bank.LedgerKey(id=name)
    db.insert(bank.LedgerDraft(status="open", next_seq=0), key)
    plus_one = bank.LedgerPatch(add_next_seq=1)
    is_open = bank.LedgerCond(status="open")
    bound: list[v2.Bound] = []

    def post(t: v2.Txn) -> None:
        t.check(key, where=is_open)
        bound.append(t.update_as(plus_one, "s", "next_seq", key))
        t.insert_bound(bank.EntryDraft(memo="posted"), bound[-1], bank.EntryKey, key)

    w = db.run_txn(post)
    assert int(bound[-1].value_in(w)) == 1 and w.results[2].path == f"Ledger/{name}/Entry/1", w
    assert db.get(bank.Entry, key, bank.EntryKey(seq=1)).memo == "posted"

    # A failed check names the field and is not run again.
    db.update(bank.LedgerPatch(status=v2.Set("closed")), key)
    runs: list[int] = []

    def checked(t: v2.Txn) -> None:
        runs.append(t.attempt)
        t.check(key, where=is_open)
        t.update(plus_one, key)

    assert refused(lambda: db.run_txn(checked)).problem.get("field") == "status"
    assert runs == [1] and db.get(bank.Ledger, key).next_seq == 1

    # A node the run read and another writer changed: the run is repeated.
    def reopen(t: v2.Txn) -> None:
        runs.append(t.attempt)
        assert t.read(bank.Ledger, key).model.next_seq == t.attempt
        if t.attempt == 1:
            db.update(plus_one, key)
        t.update(bank.LedgerPatch(status=v2.Set("open")), key)

    runs.clear()
    db.run_txn(reopen)
    assert runs == [1, 2] and db.get(bank.Ledger, key).next_seq == 2

    # A version read outside the transaction is as stale in the next run: raised at once.
    old = db.get_versioned(bank.Ledger, key).version
    db.update(plus_one, key)

    def stale(t: v2.Txn) -> None:
        runs.append(t.attempt)
        t.unchanged_since(key, version=old)
        t.update(plus_one, key)

    runs.clear()
    refused(lambda: db.run_txn(stale))
    assert runs == [1] and db.get(bank.Ledger, key).next_seq == 3

    def ten_more(model: bank.Ledger) -> bank.LedgerPatch:
        if len(runs) == 1:
            db.update(plus_one, key)
        return bank.LedgerPatch(next_seq=v2.Set(model.next_seq + 10))

    def checked_update(t: v2.Txn) -> None:
        runs.append(t.attempt)
        t.update_checked(bank.Ledger, ten_more, key)

    runs.clear()
    db.run_txn(checked_update)
    assert runs == [1, 2] and db.get(bank.Ledger, key).next_seq == 14

    # retries=0 runs once, and so does transaction().
    for send in (lambda f: db.run_txn(f, retries=0), db.transaction):

        def once(t: v2.Txn) -> None:
            runs.append(t.attempt)
            t.read(bank.Ledger, key)
            db.update(plus_one, key)
            t.update(plus_one, key)

        runs.clear()
        refused(lambda: send(once))
        assert runs == [1]
    assert db.get(bank.Ledger, key).next_seq == 16


run(v2.Db(OliviaDbClient(url, api_key="k-poster")), "H")
with NativeClient.connect_tcp(host, int(port), "token", "k-poster") as native:
    run(v2.Db(native), "N")
