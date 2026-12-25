# SPDX-License-Identifier: Apache-2.0
"""The listings of API 2 (spec sdk-dsl 3.2, OliviaDB/oliviadb#353) against a server; the same
steps and hand-worked expectations as listing.ts, listing.rs and Listing.java."""

from __future__ import annotations

import datetime as dt
import os
from decimal import Decimal

import shop_lister as lister1
import shop_lister_v2 as lister
import shop_plain as plain1
import shop_plain_v2 as plain
import shop_small_v2 as small
from oliviadb import ForbiddenError, OliviaDbClient, OliviaDbError, v2
from oliviadb.native import NativeClient

url = os.environ["OLIVIADB_URL"]
host, port = os.environ["OLIVIADB_NATIVE_ADDR"].split(":")
db = v2.Db(OliviaDbClient(url, api_key="k-ops"))
other = v2.Db(OliviaDbClient(url, api_key="k-poster"))
c1 = lister.CustomerKey(id="C1")
p1 = plain.CustomerKey(id="C1")
p2 = plain.CustomerKey(id="C2")


def seqs(page: v2.Page[lister.Order] | v2.Page[plain.Order]) -> list[int]:
    return [o.key.seq for o in page.items]


orders = lister.list_customer_orders(c1).limit(2)
assert [o.key.seq for o in db.all(orders)] == [1, 2, 3, 4, 5]
assert [o.key.seq for o in db.all(orders.descending())] == [5, 4, 3, 2, 1]
ends = orders.from_(lister.OrderKey(seq=2)).to(lister.OrderKey(seq=4))
assert [o.key.seq for o in db.all(ends)] == [2, 3, 4]
assert [o.key.seq for o in db.all(ends.descending())] == [4, 3, 2]

branch = lister.list_customers_by_branch().from_("B1").to("B1").limit(1)
assert [h.path for h in db.all(branch)] == ["Customer/C1", "Customer/C2", "Customer/C4"]
hits = db.list(branch)
assert hits.one_state and hits.cursor is not None
again = db.list(branch.after(v2.Cursor(str(hits.cursor))))
assert [h.path for h in again.items] == ["Customer/C2"]

# sdk-dsl 3.6: a node with what is under it, from one state; a cut goes on as a listing.
whole = db.get_tree(lister.CustomerSubtree, c1)
assert whole.value.node.branch == "B1" and [o.key.seq for o in whole.value.orders] == [1, 2, 3, 4, 5]
assert whole.complete and whole.rest(lister.list_customer_orders(c1)) is None
cut = db.get_tree(lister.CustomerSubtree, c1, each=2)
assert [o.key.seq for o in cut.value.orders] == [1, 2] and not cut.complete
rest = cut.rest(lister.list_customer_orders(c1))
assert rest is not None
tail = db.list(rest.limit(2))
assert seqs(tail) == [3, 4] and tail.one_state and tail.version == cut.version
last = db.next(tail)
assert last is not None and seqs(last) == [5] and last.one_state and not last.has_more
assert db.get_tree(lister.CustomerSubtree, c1, as_of=whole.version).value == whole.value
over_native = v2.Db(NativeClient.connect_tcp(host, int(port), "token", "k-ops")).get_tree(lister.CustomerSubtree, c1, each=2)
assert over_native.value == cut.value and over_native.cuts == cut.cuts and cut.cuts
# Without as_of the rest is read as it is now, and the page says so.
now = other.get_tree(plain.CustomerSubtree, p1, each=2)
later = now.rest(plain.list_customer_orders(p1))
assert later is not None
tail2 = other.list(later)
assert seqs(tail2) == [3, 4, 5] and not tail2.one_state

# Without as_of a deletion shows; the key the page ended at may be the one deleted.
up = other.list(plain.list_customer_orders(p1).limit(2))
assert seqs(up) == [1, 2] and up.has_more and up.one_state
pinned = db.list(orders.snapshot("required"))
assert seqs(pinned) == [1, 2] and pinned.one_state
other.delete(p1, plain.OrderKey(seq=2))
other.delete(p1, plain.OrderKey(seq=3))
up2 = other.next(up)
assert up2 is not None and seqs(up2) == [4, 5] and not up2.one_state
# The pinned listing still shows the state of its first page.
second = db.next(pinned)
assert second is not None and seqs(second) == [3, 4] and second.one_state

down = other.list(plain.list_customer_orders(p2).limit(2).descending())
assert seqs(down) == [5, 4]
other.delete(p2, plain.OrderKey(seq=4))
down2 = other.next(down)
assert down2 is not None and seqs(down2) == [3, 2]
down3 = other.next(down2)
assert down3 is not None and seqs(down3) == [1] and not down3.has_more

def refused(read: object) -> None:
    try:
        read()  # type: ignore[operator]
    except ForbiddenError:
        return
    raise AssertionError("a profile without as_of cannot promise one state")


# A read gives the node's version; if_version refuses a write once the node changed (spec 4.11).
k1 = lister.OrderKey(seq=1)
read = db.get_versioned(lister.Order, c1, k1)
assert read.model.note == "C1-1"
db.update(lister.OrderPatch(note=v2.Set("a")), c1, k1, if_version=read.version)
try:
    db.update(lister.OrderPatch(note=v2.Set("b")), c1, k1, if_version=read.version)
    raise AssertionError("the node changed since the version")
except OliviaDbError as e:
    assert e.status == 412, e
assert db.get(lister.Order, c1, k1).note == "a"
# The version of a listing page is one too.
db.update(lister.OrderPatch(note=v2.Set("c")), c1, k1, if_version=db.list(orders).version)
assert db.get(lister.Order, c1, k1).note == "c"
# The stored result of a transaction by its idempotency key, without writing (spec schema.md 6.4).
assert db.txn_result("e21:note") is None
sent = db.transaction(lambda t: t.update(lister.OrderPatch(note=v2.Set("d")), c1, k1), idempotency_key="e21:note")
stored = db.txn_result("e21:note")
assert stored is not None and stored.replayed and stored.version == sent.version
assert db.txn_result("e21:note") is not None and db.get(lister.Order, c1, k1).note == "d"

# A writer of the test moves money between orders 1 and 5 of C4: every state sums to 50.00.
total = Decimal("50.00")
c4 = lister.list_customer_orders(lister.CustomerKey(id="C4")).limit(1)
p4 = plain.list_customer_orders(plain.CustomerKey(id="C4")).limit(1)
for _ in range(10):
    walk = db.all(c4.snapshot("required"))
    assert sum(o.amount for o in walk) == total and walk.one_state
pwalk = other.all(p4)
assert len(list(pwalk)) == 5 and not pwalk.one_state
refused(lambda: list(other.all(p4.snapshot("required"))))

# The same in API 1: totals, and the iteration's sign.
old = lister1.Db(OliviaDbClient(url, api_key="k-ops"))
oldp = plain1.Db(OliviaDbClient(url, api_key="k-poster"))
o4 = lister1.Customer.key("C4").orders()
q4 = plain1.Customer.key("C4").orders()
amount = lister1.Order.Fields.amount
pamount = plain1.Order.Fields.amount
for _ in range(10):
    assert old.sum(o4, amount, limit=1, snapshot="required") == total
    assert old.count(o4, limit=1, snapshot="required") == 5
    w = old.list_all(o4, limit=1, snapshot="required")
    assert sum(o.amount for o in w) == total and w.one_state
w1 = oldp.list_all(q4, limit=1)
assert len(list(w1)) == 5 and not w1.one_state
assert oldp.count(q4, limit=1) == 5
assert oldp.sum(q4, pamount, snapshot="required") == total
refused(lambda: oldp.sum(q4, pamount, limit=1, snapshot="required"))
refused(lambda: oldp.count(q4, limit=1, snapshot="required"))
refused(lambda: oldp.min(q4, pamount, limit=1, snapshot="required"))
refused(lambda: list(oldp.list_all(q4, limit=1, snapshot="required")))
refused(lambda: oldp.list(q4, limit=1, snapshot="required").following())
page = oldp.list(q4, limit=1).following()
assert page is not None and not page.one_state
# Totals (spec sdk-dsl 3.5). The grants say `limit 2`, so a total over more orders is folded from
# pages. C4's orders sum to 50.00 in every state while the writer moves money.
F = lister.OrderFields
c4all = lister.list_customer_orders(lister.CustomerKey(id="C4"))
for _ in range(10):
    assert db.sum(c4all, F.amount) == total
    assert db.count(c4all) == 5
small_db = v2.Db(OliviaDbClient(url, api_key="k-small"))
s4 = small.list_customer_orders(small.CustomerKey(id="C4"))
refused(lambda: small_db.sum(s4, small.OrderFields.amount))
refused(lambda: small_db.count(s4))
assert small_db.count(s4.snapshot("any")) == 5

# C2 has the orders 1, 2, 3 and 5 (4 was deleted above), each of 10.00; order 1 becomes 10.01:
# 40.01 over 4 orders is 10.0025.
c2 = lister.CustomerKey(id="C2")
db.update(lister.OrderPatch(amount=v2.Set(Decimal("10.01"))), c2, k1)
two = lister.list_customer_orders(c2)
assert db.count(two) == 4
assert db.sum(two, F.amount) == Decimal("40.01")
assert db.min(two, F.amount) == Decimal("10.00") and db.max(two, F.amount) == Decimal("10.01")
assert db.min(two, F.note) == "C2-1" and db.max(two, F.note) == "C2-5"
assert str(db.avg(two, F.amount, 2, "half-even")) == "10.00"
assert str(db.avg(two, F.amount, 2, "up")) == "10.01"
assert str(db.avg(two, F.amount, 3, "half-up")) == "10.003"
assert str(db.avg(two, F.amount, 3, "half-even")) == "10.002"
assert str(db.avg(two, F.amount, 4, "exact")) == "10.0025"
try:
    db.avg(two, F.amount, 2, "exact")
    raise AssertionError("10.0025 does not end at 2 places")
except v2.V2Error:
    pass
groups = db.group_by(two, F.amount, sum=F.amount)
assert sorted((g.key["amount"], g.count, g.sum) for g in groups) == [
    (Decimal("10.00"), 3, Decimal("30.00")),
    (Decimal("10.01"), 1, Decimal("10.01")),
]
some = two.from_(lister.OrderKey(seq=2)).to(lister.OrderKey(seq=3))
assert db.count(some) == 2 and db.sum(some, F.amount) == Decimal("20.00")
none = two.from_(lister.OrderKey(seq=6))
assert db.count(none) == 0 and db.sum(none, F.amount) is None and db.group_by(none, F.amount) == []
assert db.min(none, F.note) is None and db.avg(none, F.amount, 2, "up") is None
for bad in (two.limit(1), two.descending()):
    try:
        db.count(bad)
        raise AssertionError("a total is of the whole listing")
    except v2.V2Error:
        pass
try:
    db.count(branch.to("B1"))
    raise AssertionError("an index listing has no totals")
except v2.V2Error:
    pass
# Group keys of a date (order n is placed on 2024-0n-15), a condition, and the native protocol: C2 has
# the orders 1, 2, 3 and 5, 40.01 in all. Every listing is longer than the grant's `limit 2`.
assert db.min(two, F.placed) == dt.date(2024, 1, 15) and db.max(two, F.placed) == dt.date(2024, 5, 15)
years = db.group_by(two, v2.year(F.placed), sum=F.amount)
assert [(g.key["year(placed)"], g.count, g.sum) for g in years] == [(dt.date(2024, 1, 1), 4, Decimal("40.01"))]
months = db.group_by(two, v2.month(F.placed))
assert sorted((g.key["month(placed)"].month, g.count) for g in months) == [(1, 1), (2, 1), (3, 1), (5, 1)]
both = db.group_by(two, v2.year(F.placed), F.amount)
assert sorted((g.key["amount"], g.count) for g in both) == [(Decimal("10.00"), 3), (Decimal("10.01"), 1)]
third = two.where(lister.OrderCond(note="C2-3"))
assert db.count(third) == 1 and db.sum(third, F.amount) == Decimal("10.00")
nat = v2.Db(NativeClient.connect_tcp(host, int(port), "token", "k-ops"))
assert nat.count(two) == 4 and nat.sum(two, F.amount) == Decimal("40.01")
assert nat.max(two, F.placed) == dt.date(2024, 5, 15)
assert len(nat.group_by(two, v2.month(F.placed))) == 4
# Rounding of a negative average, by the definitions of java.math.RoundingMode: -40.01 / 4 = -10.0025.
for seq, new_amount in ((1, "-10.01"), (2, "-10.00"), (3, "-10.00"), (5, "-10.00")):
    db.update(lister.OrderPatch(amount=v2.Set(Decimal(new_amount))), c2, lister.OrderKey(seq=seq))
assert str(db.avg(two, F.amount, 2, "floor")) == "-10.01"
assert str(db.avg(two, F.amount, 2, "ceiling")) == "-10.00"
assert str(db.avg(two, F.amount, 2, "down")) == "-10.00"
assert str(db.avg(two, F.amount, 2, "up")) == "-10.01"
assert str(db.avg(two, F.amount, 3, "half-up")) == "-10.003"
assert str(db.avg(two, F.amount, 3, "half-even")) == "-10.002"
print("python listings ok")
