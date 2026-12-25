# SPDX-License-Identifier: Apache-2.0
"""Include of API 2 (spec sdk-dsl 3.7) against a server; the same steps and expectations, worked out
by hand from the data of dsl_server::start_include, as include.ts, include.rs and Include.java."""

from __future__ import annotations

import os

import books_lister_v2 as lister
import books_plain_v2 as plain
from oliviadb import ForbiddenError, NotFoundError, OliviaDbClient, v2
from oliviadb.native import NativeClient

url = os.environ["OLIVIADB_URL"]
host, port = os.environ["OLIVIADB_NATIVE_ADDR"].split(":")
db = v2.Db(OliviaDbClient(url, api_key="k-ops"))
other = v2.Db(OliviaDbClient(url, api_key="k-poster"))
loader = OliviaDbClient(url, api_key="k-loader")


def names(got: v2.Included[lister.Account, lister.Customer] | v2.Included[plain.Account, plain.Customer]) -> dict[str, str]:
    return {k: c.name for k, c in got.targets.items()}


def rename(name: str) -> None:
    loader._request("PATCH", "/v1/aggregates/Customer/K1", {"fields": {"name": name}})


a = lister.list_accounts().limit(5)
page = db.list(a)
got = db.include(page, lister.AccountInclude.owner)
assert names(got) == {"K1": "Ann", "K2": "Bob"} and got.one_state
assert list(got.failed) == ["K3"] and isinstance(got.failed["K3"], NotFoundError)
first, fourth = page.items[0], page.items[3]
ann = got.get(first.owner)
assert ann is not None and ann.name == "Ann" and got.get(fourth.owner) is None
# A target of a child type: the reference names both levels.
last = db.include(page, lister.AccountInclude.last)
txn = last.get(first.last)
assert txn is not None and txn.note == "first" and list(last.targets) == ["A2/1"] and not last.failed

# Over the native protocol.
native = v2.Db(NativeClient.connect_tcp(host, int(port), "token", "k-ops"))
assert names(native.include(native.list(a), lister.AccountInclude.owner)) == names(got)

# The targets are read at the page's version, or as they are now when the profile has no as_of.
old = other.list(plain.list_accounts().limit(5))
page = db.list(a)
rename("Zed")
assert names(db.include(page, lister.AccountInclude.owner))["K1"] == "Ann"
now = other.include(old, plain.AccountInclude.owner)
assert names(now)["K1"] == "Zed" and not now.one_state
rename("Ann")

# A page whose items name nothing is one state also without as_of.
empty = other.list(plain.list_accounts().from_(plain.AccountKey(id="A4")).to(plain.AccountKey(id="A4")))
none = other.include(empty, plain.AccountInclude.owner)
assert not none.targets and not none.failed and none.one_state

# `snapshot` required: no include without as_of.
strict = other.list(plain.list_accounts().limit(2).snapshot("required"))
try:
    other.include(strict, plain.AccountInclude.owner)
    raise AssertionError("a profile without as_of cannot promise one state")
except ForbiddenError:
    pass

# More targets than one batchGet takes.
many = db.include(db.list(lister.list_accounts().from_(lister.AccountKey(id="B100")).limit(200)), lister.AccountInclude.owner)
assert len(many.page.items) == 105 and len(many.targets) == 105 and many.targets["C204"].name == "n204"
print("python include ok")
