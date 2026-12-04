# SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
"""Code generated from a bank.olv whose Account balance has another scale under the same field
number (a change ``schema plan`` refuses) reads an account written under the schema the server
serves: the two layouts conflict on that field, so SchemaMismatchError naming it and both types,
never a guess. The same as mismatch.rs."""

from __future__ import annotations

import os

from bank_conflict import Customer, Db, SchemaMismatchError
from oliviadb import OliviaDbClient
from oliviadb.native import NativeClient

key = os.environ["OLIVIADB_KEY"]
host, port = os.environ["OLIVIADB_NATIVE_ADDR"].split(":")
native = NativeClient.connect_tcp(host, int(port), "token", key)
try:
    for db in (Db(OliviaDbClient(os.environ["OLIVIADB_URL"], api_key=key)), Db(native)):
        try:
            db.get(Customer.key("C1").account("A1"))
            raise AssertionError("expected SchemaMismatchError, the read succeeded")
        except SchemaMismatchError as e:
            for want in ("Customer/Account", "balance", "field 2", "decimal(18,2)", "decimal(18,3)"):
                assert want in str(e), (want, str(e))
        # A type whose layout did not change reads as before.
        assert db.get(Customer.key("C1")).name == "Ada Lovelace"
finally:
    native.close()
print("dsl mismatch.py: SchemaMismatchError naming the field over HTTP and the native protocol")
