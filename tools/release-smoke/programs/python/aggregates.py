# SPDX-License-Identifier: Apache-2.0
"""Release smoke: the PyPI client `oliviadb` against a running server with bank.olv.

Expected results come from the Get started pages and the network API (spec): 201 on an
insert, 409 when the node exists, 403 for a call the profile does not grant, a transaction
all or none, listings in pages with `next`, a unique index lookup naming the record.
"""

import os
import sys

from oliviadb import OliviaDbClient, OliviaDbError
from oliviadb.native import NativeClient

env = os.environ
ID = env["SMOKE_ID"] + "PY"
A, B = f"{ID}-A", f"{ID}-B"
C = f"Customer/{ID}"


def check(cond, what):
    if not cond:
        sys.exit(f"FAIL python: {what}")
    print(f"ok   python: {what}")


def call(f, *a):
    """(status, body): a refusal is raised as OliviaDbError, which carries the status."""
    try:
        return f(*a)
    except OliviaDbError as e:
        return e.status, e.problem


def bal(db, acct):
    for n in db.get(f"{C}/Account/{acct}").nodes():
        return n.json(n.desc.field("balance"))


with NativeClient.connect_tls(env["OLIVIADB_NATIVE_HOST"], int(env["OLIVIADB_NATIVE_PORT"]), "token",
                              env["OLIVIADB_KEY"], ca_file=env["OLIVIADB_CA_FILE"]) as db:
    st, body = call(db.write, "POST", C, {"fields": {"name": "Grace Hopper", "branch": "B1"}})
    check(st == 201, f"insert customer -> 201 ({st} {body})")
    for a in (A, B):
        st, body = call(db.write, "POST", f"{C}/Account/{a}", {"fields": {"currency": "EUR", "balance": "100.00", "status": "open"}})
        check(st == 201, f"insert account {a} -> 201 ({st})")
    st, body = call(db.write, "POST", C, {"fields": {"name": "again", "branch": "B1"}})
    check(st == 409, f"insert existing customer -> 409 ({st})")

    types = [n.desc.type_name for n in db.get(C, {"tree": "true"}).nodes()]
    check(types == ["Customer", "Account", "Account"], f"tree read {types}")

    p1 = db.get(f"{C}/Account", {"limit": "1"})
    k1 = [n.segment() for n in p1.nodes()]
    check(k1 == [A] and p1.next is not None, f"list page 1 {k1} next={p1.next}")
    p2 = db.get(f"{C}/Account", {"limit": "1", "after": p1.next})
    k2 = [n.segment() for n in p2.nodes()]
    # spec native-protocol.md, rows: `next` is present on a full page; the end is a page
    # that is not full.
    check(k2 == [B], f"list page 2 {k2} next={p2.next}")
    p3 = db.get(f"{C}/Account", {"limit": "1", "after": p2.next}) if p2.next else None
    check(p3 is None or (p3.nodes() == [] and p3.next is None), "list page 3 empty, no next")

    hits = db.lookup("account_by_number", {"key": B}).nodes()
    check(len(hits) == 1 and hits[0].desc.type_name == "Customer" and hits[0].segment() == ID,
          f"lookup account_by_number {B} -> customer {[h.segment() for h in hits]}")

    st, body = call(db.write, "PATCH", f"{C}/Account/{A}", {"fields": {"balance": "90.00"}})
    check(st == 200 and bal(db, A) == "90.00", f"update balance -> 90.00 ({st} {bal(db, A)})")

    st, body = call(db.txn, {"ops": [
        {"op": "insert", "path": f"{C}/Account/{A}/Entry/2026-12-01T10:00:00Z,1", "fields": {"amount": "-12.50", "memo": "beans"}},
        {"op": "update", "path": f"{C}/Account/{A}", "add": {"balance": "-12.50"}},
    ]})
    check(st == 200 and bal(db, A) == "77.50", f"transaction -> 200, balance 77.50 ({st} {bal(db, A)})")
    st, body = call(db.txn, {"ops": [
        {"op": "update", "path": f"{C}/Account/{A}", "add": {"balance": "-1.00"}},
        # Account is `unique` (Entry is not: equal Entry keys are twins), so this insert is a 409.
        {"op": "insert", "path": f"{C}/Account/{B}", "fields": {"currency": "EUR", "balance": "1.00", "status": "open"}},
    ]})
    check(st == 409 and bal(db, A) == "77.50", f"failing transaction -> 409, nothing applied ({st} {bal(db, A)})")

    st, body = call(db.write, "DELETE", C, {})
    check(st == 403, f"delete (not granted) -> 403 ({st})")
    st, body = call(db.write, "PATCH", f"{C}/Account/{A}", {"fields": {"currency": "USD"}})
    check(st == 403, f"update of a field not granted -> 403 ({st})")
    try:
        db.get("Customer/NO-SUCH-ONE")
        check(False, "get of a missing node raises")
    except OliviaDbError as e:
        check(e.status == 404, f"get of a missing node -> 404 ({e.status})")

http = OliviaDbClient(env["OLIVIADB_URL"], api_key=env["OLIVIADB_KEY"], ca_file=env["OLIVIADB_CA_FILE"])
try:
    http.remember(thread=f"{ID}-t", step_id=f"{ID}-1", text="Ann works at Acme.",
                  facts=[{"entity": f"Ann{ID}", "attr": "employer", "value": "Acme"}])
    pack = http.recall(f"Where does Ann{ID} work?", budget=300)
    check("Acme" in pack["text"], "memory remember/recall over HTTP")
except OliviaDbError as e:
    check(False, f"memory over HTTP: {e}")
print("PASS python")
