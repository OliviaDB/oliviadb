<!-- SPDX-License-Identifier: Apache-2.0 -->
# Python: change and deploy the schema

The schema file comes from your classes. Keep the deployed one under version control: the next change
is planned against it.

```sh
python3 -m oliviadb.schema shop:SHOP --out schema.olv          # write the file
oliviadb schema check schema.olv
python3 -m oliviadb.schema shop:SHOP --plan deployed.olv       # what a change does to the data
```

Then write the lock file and commit it with the schema ([field numbers](#commit-the-field-numbers)).
It keeps the number each field is stored under, the discriminator of a variant included:

```sh
oliviadb schema lock schema.olv
```

A change needs a higher version in `olv.Schema`. Here a new optional field, `phone`, is added to
`Customer` of the [model](model.md) and the version becomes 2. The `sed` and `awk` lines only make
that edit in a copy, `shop_next.py`; in your project you edit your classes:

<!-- test: guide-model-python-classes/05-plan.sh -->
```sh
python3 -m oliviadb.schema shop:SHOP --out deployed.olv
sed 's/    credit: Decimal = olv.field("decimal(12,2)")/&\
    phone: str | None = olv.field("string(20)")/' shop.py |
    awk '/"shop",/ { print; getline; print "    2,"; next } { print }' > shop_next.py
python3 -m oliviadb.schema shop_next:SHOP --plan deployed.olv --out next.olv
```

With Docker only, the image has the command:

```sh
docker run --rm -v "$PWD:/w:ro" -w /w --entrypoint oliviadb ghcr.io/oliviadb/oliviadb:0.7.1 \
  schema plan schema.olv --against deployed.olv
```

The plan says what each change costs and ends with `plan accepted`. A change that would break stored
data (another type for a field, a removed aggregate) is refused with the reason, and the exit code is
3. Then deploy `next.olv` as [any schema](../../schemas.md#check-it-and-deploy-it): name it in the
server's configuration and restart.

For a development server only, `SHOP.deploy_dev(path)` writes the file when
`OLIVIADB_DEV_AUTO_DEPLOY=1` is set and the plan accepts it; restart the server to serve it.

## Rename a field

Say which name the field had, so that the stored data follows:

```python
    full_name: str = olv.field("string(120)", renamed_from="name")
```

Raise the version, plan against the deployed schema and deploy, as above. Records already stored
need no rewrite: a field keeps its number, and the server answers every record under the new name,
and filters, orders and finds records by it. Code that still uses the old name no longer sees the
field, so deploy it together with the schema. The change stream shows a version written before the
rename under the name it was written with. A server of release 0.7.0 or earlier answers older records under the
old name: renaming needs server 0.7.1, and on 0.7.0 do not rename a field of a type that has
records. After a rename, an index on the field is built again at the first start, and the requests
that need it answer 503 `index-building` until it is complete
([upgrading](../../upgrade-0.7.1.md#records-stored-before-a-field-was-renamed-or-removed)).

### Old records after a rename

A whole run: a product is stored, the field `name` is renamed, and the record is read, updated and
found through the index under the new name.

<!-- test: guide-rename-python/v1.py -->
```python
from dataclasses import dataclass
from decimal import Decimal

from oliviadb import schema as olv


@olv.aggregate()
@dataclass
class Product:
    id: str = olv.key("string(8)")
    name: str = olv.field("string(80)")
    price: Decimal = olv.field("decimal(12,2)")


SCHEMA = olv.Schema(
    "products",
    1,
    Product,
    indexes=[olv.Index("product_by_name", Product, ["name"], unique=True)],
    profiles=[
        olv.Profile(
            "app",
            [
                "get Product/{id}",
                "insert Product",
                "update Product/{id}",
                "lookup product_by_name -> Product",
            ],
            service="dev",
            settings=[
                "consistency strong",
                "idempotency keep 1d",
                "txn scope aggregate",
            ],
        )
    ],
)
```

<!-- test: guide-rename-python/seed.py -->
```python
import os

from oliviadb import OliviaDbClient
from oliviadb.model import EntityDb

client = OliviaDbClient(os.environ.get("OLIVIADB_URL", "http://127.0.0.1:8443"), api_key=os.environ["OLIVIADB_API_KEY"])
from decimal import Decimal

from v1 import SCHEMA, Product

db = EntityDb.open(client, SCHEMA)
db.insert(Product("p1", "Desk lamp", Decimal("10.00")))
```

<!-- test: guide-rename-python/01-server.sh -->
```sh
python3 -m oliviadb.schema v1:SCHEMA --out products.olv
oliviadb dev products.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

<!-- test: guide-rename-python/02-seed.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) python3 seed.py
```

Then the class says the new name, and the schema version goes up:

<!-- test: guide-rename-python/v2.py -->
```python
from dataclasses import dataclass
from decimal import Decimal

from oliviadb import schema as olv


@olv.aggregate()
@dataclass
class Product:
    id: str = olv.key("string(8)")
    full_name: str = olv.field("string(80)", renamed_from="name")
    price: Decimal = olv.field("decimal(12,2)")


SCHEMA = olv.Schema(
    "products",
    2,
    Product,
    indexes=[olv.Index("product_by_name", Product, ["full_name"], unique=True)],
    profiles=[
        olv.Profile(
            "app",
            [
                "get Product/{id}",
                "insert Product",
                "update Product/{id}",
                "lookup product_by_name -> Product",
            ],
            service="dev",
            settings=[
                "consistency strong",
                "idempotency keep 1d",
                "txn scope aggregate",
            ],
        )
    ],
)
```

<!-- test: guide-rename-python/read.py -->
```python
import os

from oliviadb import OliviaDbClient
from oliviadb.model import EntityDb

client = OliviaDbClient(os.environ.get("OLIVIADB_URL", "http://127.0.0.1:8443"), api_key=os.environ["OLIVIADB_API_KEY"])
from decimal import Decimal

from v2 import SCHEMA, Product

db = EntityDb.open(client, SCHEMA)
old = db.repository(Product).get(db.ref(Product, "p1"))  # written before the rename
print(old.full_name, old.price)
old.price = Decimal("12.00")
db.save(old)
print("updated:", db.repository(Product).get(db.ref(Product, "p1")).price)
found = db.repository(Product).find_by(lambda p: p.full_name, "Desk lamp")
assert found is not None
print("found by the new name:", found.id)
```

<!-- test: guide-rename-python/03-rename.sh -->
```sh
kill "$(cat oliviadb.pid)"
# the new server opens the store after the old one has ended
while kill -0 "$(cat oliviadb.pid)" 2>/dev/null; do sleep 0.2; done
python3 -m oliviadb.schema v2:SCHEMA --out products.olv
oliviadb dev products.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

<!-- test: guide-rename-python/04-read.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) python3 read.py
```

<!-- test: guide-rename-python/04-read.out -->
```text
Desk lamp 10.00
updated: 12.00
found by the new name: p1
```

## Commit the field numbers

`--out` writes the schema and no lock file. The lock file keeps the number each field is stored under;
write it from the schema and commit both (where `.gitignore` excludes `*.lock`, add `!schema.lock`):

```sh
oliviadb schema lock schema.olv     # writes or updates schema.lock
git add schema.olv schema.lock
```

Run it again after every change of the classes. Without it the server and the embedded database
report at each open that no lock file states the field numbers
([field numbers](../../schemas.md#field-numbers)).


!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add <field> to our <class>: raise the schema version, show me
    the output of the plan against the deployed schema, and tell me what old clients will see.
    ```
