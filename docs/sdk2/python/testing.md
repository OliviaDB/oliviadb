<!-- SPDX-License-Identifier: Apache-2.0 -->
# Python: testing

Test against a real server: the rules that matter (conditions, guards, indexes) run in the server,
so a mock would test nothing. `oliviadb.testing` starts one for you.

| Way | Needs | Use it for |
|---|---|---|
| `OliviaDbServer` | the `oliviadb-server` binary (`binary=` or `OLIVIADB_SERVER_BIN`) and `openssl` | fast tests; the data are in memory |
| `OliviaDbContainer(image)` | Docker | CI and tests of a released image |
| `oliviadb dev` | the `oliviadb` command | your own machine, by hand ([start](start.md)) |

Each starts an empty store with your schema and a key of its own. `principal=` must be the service
your profile names.

`test_orders.py`, for the classes of [the model](model.md):

<!-- test: guide-model-python-classes/test_orders.py -->
```python
import os
import unittest
from decimal import Decimal

from oliviadb.model import EntityDb
from oliviadb.testing import OliviaDbServer
from shop import SHOP, CreditExceeded, Customer, Email, Order, Segment


class CreditTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        SHOP.write("test-schema.olv")
        cls.server = OliviaDbServer(schema="test-schema.olv", principal="dev").start()
        cls.db = EntityDb.open(cls.server.http(), SHOP)

    @classmethod
    def tearDownClass(cls):
        cls.server.stop()

    def test_an_order_over_the_limit_changes_nothing(self):
        ann = self.db.ref(Customer, "c1")
        self.db.insert(Customer("c1", Email("ann@example.com"), Segment.RETAIL, None, Decimal("0"), Decimal("50"), None))

        def place(tx):
            tx.increment(ann, lambda c: c.owed, Decimal("60"))
            tx.require(ann, lambda c: c.within_credit)
            tx.insert_under(ann, Order("o-1", Decimal("60")))

        with self.assertRaises(CreditExceeded):
            self.db.run_txn(place)
        customer = self.db.repository(Customer).get(ann, fetch=lambda c: [c.orders])
        self.assertEqual((customer.owed, list(customer.orders)), (Decimal("0"), []))


if __name__ == "__main__":
    unittest.main()
```

<!-- test: guide-model-python-classes/06-test.sh -->
```sh
OLIVIADB_SERVER_BIN=$(command -v oliviadb-server) python3 -m unittest test_orders
```

One server per test class is enough: give each test keys of its own. With pytest, the package
registers the session fixtures `oliviadb_server` and `oliviadb_container`; give them a schema and a
principal by overriding `oliviadb_server_options`:

```python
@pytest.fixture(scope="session")
def oliviadb_server_options():
    return {"schema": "test-schema.olv", "principal": "dev"}
```

[Testing](../../testing.md) has the container's options, fixtures and tenants.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add tests with OliviaDbServer for each rule our model must
    keep: one that breaks the rule and checks that nothing changed, and one with two writers at
    once. Run them and show me the output.
    ```

## With Docker only

`OliviaDbContainer` takes the place of `OliviaDbServer`: no binary and no `openssl`. The rest of the
test is the same.

```python
from oliviadb.testing import OliviaDbContainer

cls.server = OliviaDbContainer("ghcr.io/oliviadb/oliviadb:0.7.1", schema="test-schema.olv",
                               keys={"dev": {}}).start()
cls.db = EntityDb.open(cls.server.http("dev"), SHOP)
```

## Options

| `OliviaDbServer(..)` option | Default | Effect |
|---|---|---|
| `binary` | `OLIVIADB_SERVER_BIN` | the `oliviadb-server` file |
| `schema` | none | the `.olv` file the server loads |
| `name` | `oliviadb-test` | names the temporary directory and the log, so that a CI tells its servers apart |
| `port_range` | `(20000, 29999)` | both ports are picked free in this range, both bounds included |
| `principal` | `tester` | the principal of the key: for a typed schema, the service its profile is written for |
| `scopes` | `("read", "write")` | the scopes of the key: `read`, `write`, `admin`; `profiles` is the deprecated name |
| `ready_timeout` | 20.0 | seconds `start()` waits for the ports |

| `OliviaDbContainer(image, ..)` option | Default | Effect |
|---|---|---|
| `schema` | none | the `.olv` file the server enforces |
| `tenant` | `test` | the tenant of keys added without one |
| `keys` | none | principals, each with its attributes, that get a key before the start |
| `startup_timeout` | 120.0 | seconds the server may take to be ready |
| `ephemeral` | `False` | a store that is not synced and is thrown away, for faster tests |
| `ports` | free ports | the host ports `(http, native)` |
| `port_range` | `(20000, 29999)` | both host ports are picked free in this range; not with `ports` |
| `name` | Docker's | the container's name |
